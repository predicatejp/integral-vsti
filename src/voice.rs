// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 1 Voice のノートと音高、3発振器、2つのエンベロープ、フィルタの状態を管理する。

use crate::envelope::{DEFAULT_ENVELOPE, Envelope, EnvelopeParameters};
use crate::filter::{Filter, FilterType, MIN_SAMPLE_RATE};
use crate::oscillator::{Oscillator, OscillatorInput, PhaseMode, Tables, Waveform};
use crate::{parameters, volume};

#[path = "voice/samples.rs"]
mod samples;

/// 全波形共通のvelocityが1のときの基準実効値（RMS）。
const BASE_RMS_AMPLITUDE: f64 = 0.5;

#[derive(Clone, Copy)]
pub struct Note {
    /// ホストのnoteId。両ノートにIDがあればこれで照合し、どちらかが-1ならchannelとpitchで照合する。
    pub id: i32,
    /// イベント入力チャンネル（0..=15）。IDが未提供の場合のノート照合に使う。
    pub channel: i16,
    /// 12平均律のノート番号（0..=127）。周波数計算とID未提供時のノート照合に使う。
    pub pitch: i16,
}

/// 同じcent値に対する計算結果。サンプルレートとノート情報から独立する。
#[derive(Clone, Copy)]
struct CutoffRatioCacheState {
    /// 最後に換算した変調量（cent）。
    cents: f64,
    /// 既存のpowf式で得た周波数倍率。
    ratio: f64,
}

/// 親が所有し、同じ時刻のVoice間でカットオフ倍率の計算結果を共用する。
#[derive(Clone, Copy)]
pub(super) struct CutoffRatioCache {
    state: CutoffRatioCacheState,
}

impl CutoffRatioCache {
    #[cfg(any(windows, test))]
    pub fn new() -> Self {
        Self {
            state: CutoffRatioCacheState {
                cents: 0.0,
                ratio: 1.0,
            },
        }
    }

    #[inline]
    fn ratio(&mut self, cents: f64) -> f64 {
        if cents != self.state.cents {
            self.state.cents = cents;
            self.state.ratio = 2.0_f64.powf(cents / 1200.0);
        }
        self.state.ratio
    }
}

/// 同時発音の1枠。入力・内部状態・ノートの対応を他の枠から独立させる。
#[cfg_attr(test, derive(Clone))]
pub struct VoiceState {
    /// Osc1・Osc2・Osc3の定常入力。Osc1だけがユニゾン設定を持つ。
    pub(super) oscillator_inputs: [OscillatorInput; 3],
    /// 発振器ごとに独立した位相・乱数の状態。
    oscillators: [Oscillator; 3],
    /// 各発振器へ定常入力を反映済みなら対応ビットが1。設定・ノート変更時に失効する。
    oscillators_prepared: u8,
    /// Volの線形倍率。−∞ dBでは0。
    oscillator_volumes: [f64; 3],
    /// 波形・ユニゾン補正とVolを合わせた倍率。設定変更時に計算する。
    oscillator_gains: [f64; 3],
    /// Osc2→Osc1、Osc3→Osc2の位相変調量（0〜2周期）。
    phase_depths: [f64; 2],
    /// ノート基音に掛けるOsc2/3のTune倍率。Osc1は1。
    tune_ratios: [f64; 3],
    /// ベンドと各Tuneを適用する前の現在のノート周波数（Hz）。
    note_hz: f64,
    /// 直近のNote Onで指定された移行先のノート周波数（Hz）。
    target_hz: f64,
    /// Polyphony=1のときだけ親が設定する移行時間（ms）。0は即時変更。
    portamento_ms: f64,
    /// 進行中の移行の残り時間（ms）。0なら周波数を保持する。
    glide_remaining_ms: f64,
    /// cent上の線形移行を表す1サンプルの周波数倍率。
    glide_ratio: f64,
    /// ホストのピッチベンドとPitch幅から親が換算した全発振器共通の倍率。
    pitch_ratio: f64,
    /// ノートを保持している間true。Note Offでは共通AHDSRのreleaseへ移る。
    pub(super) gate: bool,
    /// Note Onの世代。3発振器へ同じ番号を渡す。
    note_generation: u64,
    /// 両Envelopeへ反映済みの有効なレート。生成時に変わった場合だけ再検証する。
    sample_rate: f64,
    /// ベロシティを反映した共通AHDSRの目標実効振幅。
    amplitude: f64,
    /// 現在のノートのベロシティ（0〜1）。release中も保持する。
    velocity: f64,
    /// 音量・カットオフAmountそれぞれのベロシティ感度（0〜1）。
    velocity_sensitivity: [f64; 2],
    /// 発振器の加算出力へ適用する音量AHDSRの設定。
    pub(super) envelope_parameters: EnvelopeParameters,
    /// 3発振器に共通の音量AHDSRと時間履歴。
    envelope: Envelope,
    /// Note Offの照合対象。発振器へノート情報を渡さない。
    note: Option<Note>,
    /// Voiceの最終段のフィルタ。ノートオフ後も残響を処理する。
    filter: Filter,
    /// 選択中の応答と段数。Noneでは完全にバイパスする。
    filter_type: FilterType,
    /// ノート周波数に乗じる倍率。centからの換算は設定変更時に行う。
    cutoff_ratio: f64,
    /// 各段へ渡す現在のQ。積分器の履歴とは独立した入力。
    resonance_q: f64,
    /// 音量から独立したカットオフ用AHDSRの設定。
    cutoff_envelope_parameters: EnvelopeParameters,
    /// このVoiceのカットオフ用正規化エンベロープと時間履歴。
    cutoff_envelope: Envelope,
    /// エンベロープ値1に対応するカットオフ変化量（−4800〜4800 cent）。
    cutoff_amount_cents: f64,
    /// ベロシティと感度を反映したAmount。ノート・設定変更時だけ計算する。
    velocity_cutoff_amount: f64,
    /// 直近の変調量centと周波数倍率。同じ値では指数計算を省く。
    cutoff_modulation: (f64, f64),
}

/// Voiceの処理を担当し、専用のStateを所有するコンポーネント。
#[cfg_attr(test, derive(Clone))]
pub struct Voice {
    /// このコンポーネントの内部状態。
    pub(super) state: VoiceState,
}

impl Default for Voice {
    fn default() -> Self {
        Self::new(Tables::shared(), &parameters::defaults())
    }
}

impl Voice {
    pub fn new(tables: Tables, defaults: &[f64; parameters::COUNT]) -> Self {
        let mut envelope = Envelope::new();
        envelope.set_input(&DEFAULT_ENVELOPE, MIN_SAMPLE_RATE, 0.0);
        let mut cutoff_envelope = Envelope::new();
        cutoff_envelope.set_input(&DEFAULT_ENVELOPE, MIN_SAMPLE_RATE, 1.0);
        Self {
            state: VoiceState {
                oscillator_inputs: [OscillatorInput {
                    waveform: Waveform::Sine,
                    phase_mode: PhaseMode::Keep,
                    unison_voices: 1,
                    detune_cents: 0.0,
                    frequency_hz: 440.0,
                    phase_modulation: 0.0,
                    phase_modulated: false,
                    active: false,
                    note_generation: 0,
                }; 3],
                oscillators: std::array::from_fn(|_| Oscillator::new(tables)),
                oscillators_prepared: 0,
                oscillator_volumes: [1.0, 0.0, 0.0],
                oscillator_gains: [std::f64::consts::SQRT_2, 0.0, 0.0],
                phase_depths: [0.0; 2],
                tune_ratios: [1.0; 3],
                note_hz: 440.0,
                target_hz: 440.0,
                portamento_ms: 0.0,
                glide_remaining_ms: 0.0,
                glide_ratio: 1.0,
                pitch_ratio: 1.0,
                gate: false,
                note_generation: 0,
                sample_rate: MIN_SAMPLE_RATE,
                amplitude: 0.0,
                velocity: 0.0,
                velocity_sensitivity: [defaults[130], defaults[131]],
                envelope_parameters: DEFAULT_ENVELOPE,
                envelope,
                note: None,
                filter: Filter::new(),
                filter_type: parameters::FILTER_TYPES
                    [parameters::to_plain(9, defaults[9]) as usize],
                cutoff_ratio: 2.0_f64.powf(parameters::to_plain(10, defaults[10]) / 1200.0),
                resonance_q: parameters::to_plain(11, defaults[11]),
                cutoff_envelope_parameters: DEFAULT_ENVELOPE,
                cutoff_envelope,
                cutoff_amount_cents: 0.0,
                velocity_cutoff_amount: 0.0,
                cutoff_modulation: (0.0, 1.0),
            },
        }
    }

    pub fn note_on(&mut self, note: Note, tuning: f32, velocity: f32) -> bool {
        if !(0..16).contains(&note.channel)
            || !(0..128).contains(&note.pitch)
            || !tuning.is_finite()
            || !(0.0..=1.0).contains(&velocity)
        {
            return false;
        }
        let frequency_hz =
            440.0 * 2.0_f64.powf((f64::from(note.pitch) - 69.0 + f64::from(tuning) / 100.0) / 12.0);
        if !frequency_hz.is_finite() {
            return false;
        }
        self.state.oscillators_prepared = 0;
        self.state.note_generation = self.state.note_generation.wrapping_add(1);
        self.state.target_hz = frequency_hz;
        self.state.glide_remaining_ms = if self.is_active()
            && self.state.envelope.is_active()
            && self.state.note_hz > 0.0
            && frequency_hz > 0.0
            && self.state.note_hz != frequency_hz
        {
            self.state.portamento_ms
        } else {
            0.0
        };
        if self.state.glide_remaining_ms == 0.0 {
            self.state.note_hz = frequency_hz;
        } else {
            self.update_glide_ratio();
        }
        self.refresh_pitch();
        for input in &mut self.state.oscillator_inputs {
            input.note_generation = self.state.note_generation;
        }
        self.state.velocity = f64::from(velocity);
        self.refresh_velocity();
        self.state.envelope.note_on();
        self.state.cutoff_envelope.note_on();
        self.state.gate = true;
        self.state.note = Some(note);
        true
    }

    /// 時間は次のNote Onに適用する。無効化時は進行中の移行も直ちに完了する。
    pub fn set_portamento(&mut self, milliseconds: f64) {
        self.state.portamento_ms = milliseconds;
        if milliseconds == 0.0 && self.state.glide_remaining_ms > 0.0 {
            self.state.glide_remaining_ms = 0.0;
            self.state.note_hz = self.state.target_hz;
            self.refresh_pitch();
        }
    }

    pub fn set_pitch_ratio(&mut self, ratio: f64) {
        if self.state.pitch_ratio != ratio {
            self.state.pitch_ratio = ratio;
            self.refresh_pitch();
        }
    }

    fn refresh_pitch(&mut self) {
        let base = (self.state.note_hz * self.state.pitch_ratio).min(f64::MAX);
        for (input, ratio) in self
            .state
            .oscillator_inputs
            .iter_mut()
            .zip(self.state.tune_ratios)
        {
            input.frequency_hz = (base * ratio).min(f64::MAX);
        }
        self.state.oscillators_prepared = 0;
    }

    fn update_glide_ratio(&mut self) {
        let samples = self.state.glide_remaining_ms * self.state.sample_rate / 1000.0;
        self.state.glide_ratio =
            ((self.state.target_hz.log2() - self.state.note_hz.log2()) / samples).exp2();
    }

    fn update_pitch_sample(&mut self) {
        if self.state.glide_remaining_ms > 0.0 {
            self.state.glide_remaining_ms =
                (self.state.glide_remaining_ms - 1000.0 / self.state.sample_rate).max(0.0);
            if self.state.glide_remaining_ms < 1e-9 {
                self.state.glide_remaining_ms = 0.0;
                self.state.note_hz = self.state.target_hz;
            } else {
                self.state.note_hz = (self.state.note_hz * self.state.glide_ratio).min(f64::MAX);
            }
            self.refresh_pitch();
        }
    }

    /// 親が検証した感度を反映し、発音中のノートにも適用する。
    pub fn set_velocity_sensitivity(&mut self, sensitivity: [f64; 2]) {
        self.state.velocity_sensitivity = sensitivity;
        self.refresh_velocity();
    }

    fn refresh_velocity(&mut self) {
        self.state.amplitude = BASE_RMS_AMPLITUDE
            * (1.0 - self.state.velocity_sensitivity[0] * (1.0 - self.state.velocity));
        self.state.envelope.set_input(
            &self.state.envelope_parameters,
            self.state.sample_rate,
            self.state.amplitude,
        );
        self.refresh_cutoff_amount();
    }

    fn refresh_cutoff_amount(&mut self) {
        self.state.velocity_cutoff_amount = self.state.cutoff_amount_cents
            * (1.0 - self.state.velocity_sensitivity[1] * (1.0 - self.state.velocity));
    }

    pub fn note_off(&mut self, note: Note) {
        if self.state.note.is_some_and(|current| {
            if current.id != -1 && note.id != -1 {
                current.id == note.id
            } else {
                current.channel == note.channel && current.pitch == note.pitch
            }
        }) {
            self.state.gate = false;
            self.state.envelope.note_off();
            self.state.cutoff_envelope.note_off();
            self.state.note = None;
        }
    }

    /// ノート保持中または音量AHDSRのrelease中のVoiceを数える。
    pub fn is_active(&self) -> bool {
        self.state.gate || self.state.oscillator_inputs[0].active
    }

    pub fn stop(&mut self) {
        self.state.glide_remaining_ms = 0.0;
        self.state.oscillators_prepared = 0;
        // releaseとは区別し、次サンプルで即時消音する。位相は保持する。
        self.state.gate = false;
        self.state.envelope.stop();
        self.state.cutoff_envelope.stop();
        self.state.note = None;
        self.state.filter.reset();
        for input in &mut self.state.oscillator_inputs {
            input.active = false;
        }
    }

    /// 通常の停止で保持する位相と乱数列を、明示的なDSPリセットで初期化する。
    pub fn reset_oscillators(&mut self) {
        self.state.oscillators_prepared = 0;
        for oscillator in &mut self.state.oscillators {
            oscillator.reset();
        }
    }

    pub fn set_filter(&mut self, filter_type: FilterType, cutoff_cents: f64, resonance_q: f64) {
        self.state.filter_type = filter_type;
        self.state.cutoff_ratio = 2.0_f64.powf(cutoff_cents / 1200.0);
        self.state.resonance_q = resonance_q;
    }

    /// Qだけが変わるときは、カットオフの指数換算と書込みを省く。
    pub fn set_resonance(&mut self, resonance_q: f64) {
        self.state.resonance_q = resonance_q;
    }

    pub fn set_cutoff_envelope(&mut self, parameters: EnvelopeParameters, amount_cents: f64) {
        self.state.cutoff_envelope_parameters = parameters;
        self.state
            .cutoff_envelope
            .set_input(&parameters, self.state.sample_rate, 1.0);
        self.set_cutoff_amount(amount_cents);
    }

    /// Amountだけの変更では、AHDSRの入力と時間履歴を保持する。
    pub fn set_cutoff_amount(&mut self, amount_cents: f64) {
        self.state.cutoff_amount_cents = amount_cents;
        self.refresh_cutoff_amount();
    }

    /// 親の差分換算に使う、適用済みの音量・カットオフAHDSR設定。
    pub fn envelope_parameters(&self) -> [EnvelopeParameters; 2] {
        [
            self.state.envelope_parameters,
            self.state.cutoff_envelope_parameters,
        ]
    }

    pub fn set_parameters(
        &mut self,
        waveform: Waveform,
        envelope: EnvelopeParameters,
        unison: u32,
        detune: f64,
        phase_mode: PhaseMode,
    ) {
        let input = &self.state.oscillator_inputs[0];
        if input.phase_mode != phase_mode {
            self.state.oscillators_prepared = 0;
        } else if input.waveform != waveform
            || input.unison_voices != unison
            || input.detune_cents != detune
        {
            self.state.oscillators_prepared &= !1;
        }
        self.state.oscillator_inputs[0].waveform = waveform;
        self.state.envelope_parameters = envelope;
        self.state
            .envelope
            .set_input(&envelope, self.state.sample_rate, self.state.amplitude);
        self.state.oscillator_inputs[0].unison_voices = unison;
        self.state.oscillator_inputs[0].detune_cents = detune;
        self.refresh_volume(0);
        for input in &mut self.state.oscillator_inputs {
            input.phase_mode = phase_mode;
        }
    }

    /// 設定変更時だけ親が換算したTune倍率・音量を配送する。
    pub fn set_oscillator(&mut self, index: usize, waveform: Waveform, tune_ratio: f64, gain: f64) {
        self.state.oscillator_volumes[index] = gain;
        self.state.tune_ratios[index] = tune_ratio;
        let base_hz = self.state.oscillator_inputs[0].frequency_hz;
        let frequency_hz = (base_hz * tune_ratio).min(f64::MAX);
        let input = &mut self.state.oscillator_inputs[index];
        if input.waveform != waveform || input.frequency_hz != frequency_hz {
            self.state.oscillators_prepared &= !(1 << index);
        }
        input.waveform = waveform;
        input.frequency_hz = frequency_hz;
        self.refresh_volume(index);
    }

    fn refresh_volume(&mut self, index: usize) {
        let input = &self.state.oscillator_inputs[index];
        self.state.oscillator_gains[index] = volume::gain(
            input.waveform,
            input.rendered_voices(),
            self.state.oscillator_volumes[index],
        );
    }

    /// 親が検証したOsc2・Osc3のMod設定を配送する。
    pub fn set_phase_modulation(&mut self, depths: [f64; 2]) {
        for (i, (&old, &new)) in self.state.phase_depths.iter().zip(&depths).enumerate() {
            self.state.oscillator_inputs[i].phase_modulated = new != 0.0;
            if (old != 0.0) != (new != 0.0) {
                self.state.oscillators_prepared &= !(1 << i);
            }
        }
        self.state.phase_depths = depths;
    }
}

#[cfg(test)]
#[path = "voice/tests.rs"]
mod tests;
