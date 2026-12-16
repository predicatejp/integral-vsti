// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! ノートを Voice に割り当て、各 Voice の出力を合成して共通のエフェクトを通す。

use crate::effects::Effects;
use crate::eq::Eq;
use crate::filter::{MIN_SAMPLE_RATE, valid_sample_rate};
use crate::limiter::Limiter;
use crate::oscillator::{PanningGains, Tables};
use crate::parameters;
#[cfg(windows)]
use crate::voice::CutoffRatioCache;
use crate::voice::{Note, Voice};

#[path = "synth/controls.rs"]
mod controls;

#[cfg_attr(test, derive(Clone))]
pub struct SynthesizerState {
    tables: Tables,
    /// 最大32枠を初期化時に確保し、音声処理中は確保・解放しない。
    voices: [Voice; 32],
    /// 次の有効なNote Onを割り当てるオシレータID。初期値0、使用枠数で循環する。
    next_oscillator_id: usize,
    /// 現在使用する枠数（1..=32）。範囲外の枠は停止し、位相だけ保持する。
    polyphony: usize,
    /// 停止後に一度でもNote Onを割り当てた枠の上端。未使用枠のサンプル処理を省く。
    used_voices: usize,
    /// 全オシレータに共通のサンプルレート（Hz）。
    sample_rate: f64,
    /// 適用済みの正規化値。変更時だけ実単位へ換算する。
    parameters: [f64; parameters::COUNT],
    /// ホストからの共通ピッチベンド（0〜1、中央0.5）。音色の保存対象ではない。
    pitch_bend: f64,
    /// 共有ディストーション・EQの後に掛ける振幅倍率。Volume変更時だけ再計算する。
    master_gain: f64,
    /// 全Voice共通の定位係数。実発音数・有効なWidth・Panの変更時だけ更新する。
    panning_gains: PanningGains,
    /// ユニゾンを使わないOsc2/3の共通Pan係数。
    mono_gains: [f64; 2],
    /// 停止・使用範囲拡大後の未使用枠を次のサンプルで更新する。
    unused_pending: bool,
    /// Voice合成後の独立した3スロット。
    effects: Effects,
    /// エフェクタ系列の後、Master前のEQ。
    eq: Eq,
    /// EQ後、Master Volume直前の固定5 ms先読みリミッター。
    limiter: Limiter,
}

/// Synthesizerの処理を担当し、専用のStateを所有するコンポーネント。
#[cfg_attr(test, derive(Clone))]
pub struct Synthesizer {
    /// このコンポーネントの内部状態。
    state: Box<SynthesizerState>,
}

impl Synthesizer {
    pub fn new() -> Self {
        let tables = Tables::shared();
        let defaults = parameters::defaults();
        Self {
            state: Box::new(SynthesizerState {
                tables,
                voices: std::array::from_fn(|_| Voice::new(tables, &defaults)),
                next_oscillator_id: 0,
                polyphony: 1,
                used_voices: 0,
                sample_rate: MIN_SAMPLE_RATE,
                parameters: defaults,
                pitch_bend: 0.5,
                master_gain: 1.0,
                panning_gains: [[1.0; 2]; 7],
                mono_gains: [1.0; 2],
                unused_pending: false,
                effects: Effects::new(&defaults),
                eq: Eq::new(MIN_SAMPLE_RATE, parameters::eq(&defaults)),
                limiter: Limiter::new(),
            }),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) -> bool {
        if valid_sample_rate(sample_rate)
            && (!self
                .state
                .effects
                .prepare(sample_rate, &self.state.parameters)
                || !self.state.eq.prepare(sample_rate)
                || !self.state.limiter.prepare(sample_rate))
        {
            return false;
        }
        self.state.sample_rate = sample_rate;
        true
    }

    pub fn latency_samples(&self) -> usize {
        crate::effects::LATENCY + self.state.limiter.latency_samples()
    }

    pub fn set_tempo(&mut self, tempo: f64) {
        self.state.effects.set_tempo(tempo);
    }

    pub fn parameters(&self) -> [f64; parameters::COUNT] {
        self.state.parameters
    }

    pub fn pitch_bend(&self) -> f64 {
        self.state.pitch_bend
    }

    /// 設定は呼出し中だけ借用し、有効な枠へ反映する。Polyphony増加時は追加枠も同期する。
    pub fn set_parameters(&mut self, values: &[f64; parameters::COUNT]) -> bool {
        let changes = parameters::ParameterChanges::new(values, &self.state.parameters);
        self.apply_parameters(values, changes)
    }

    /// キューが更新した項目だけ比較する。候補外の設定は既存値から変えないこと。
    pub fn set_automated_parameters(
        &mut self,
        values: &[f64; parameters::COUNT],
        candidates: [u64; parameters::COUNT.div_ceil(64)],
    ) -> bool {
        let changes = parameters::ParameterChanges::from_candidates(
            values,
            &self.state.parameters,
            candidates,
        );
        self.apply_parameters(values, changes)
    }

    pub fn note_on(&mut self, note: Note, tuning: f32, velocity: f32) -> bool {
        // 空き枠探索はせず、指定された循環順で発音中の枠も再使用する。
        if !self.state.voices[self.state.next_oscillator_id].note_on(note, tuning, velocity) {
            return false;
        }
        self.state.used_voices = self
            .state
            .used_voices
            .max(self.state.next_oscillator_id + 1);
        self.state.next_oscillator_id = (self.state.next_oscillator_id + 1) % self.state.polyphony;
        true
    }

    pub fn note_off(&mut self, note: Note) {
        // 同じID、またはID未提供の同チャンネル・同音高が複数あれば全一致をreleaseする。
        for voice in &mut self.state.voices[..self.state.used_voices] {
            voice.note_off(note);
        }
    }

    pub fn stop(&mut self) {
        self.state.effects.reset();
        self.state.eq.reset();
        self.state.limiter.reset();
        self.state.used_voices = 0;
        self.state.unused_pending = true;
        for voice in &mut self.state.voices {
            voice.stop();
        }
    }

    /// 設定・サンプルレート・テンポを保ち、発音と全DSP履歴を初期化する。
    pub fn reset(&mut self) {
        self.stop();
        self.state.next_oscillator_id = 0;
        for voice in &mut self.state.voices {
            voice.reset_oscillators();
        }
    }

    /// 表示用の同時発音数。ブロック末尾で読み、ユニゾンや発振器数は加算しない。
    pub fn active_voice_count(&self) -> u32 {
        self.state.voices[..self.state.used_voices]
            .iter()
            .filter(|voice| voice.is_active())
            .count() as u32
    }

    /// パラメーターとノートが一定の区間を、Voiceごとのサンプル系列で加算する。
    pub fn generate_samples(&mut self, output: &mut [[f64; 2]]) {
        if output.is_empty() {
            return;
        }
        self.mix_samples(output);
        self.state.effects.process_samples(output);
        self.finish_samples(output);
    }

    /// Voiceの入力が一定の区間を合成し、各時刻の後段設定を出力に適用する。
    #[inline(never)] // 出力形式ごとにVoiceの合成処理を展開しない。
    pub fn generate_post_mix_samples(
        &mut self,
        output: &mut [[f64; 2]],
        mut update: impl FnMut(&mut Self, usize),
    ) {
        if output.is_empty() {
            return;
        }
        self.mix_samples(output);
        for (offset, sample) in output.iter_mut().enumerate() {
            update(self, offset);
            *sample = self.finish_sample(*sample);
        }
    }

    #[inline(always)]
    fn mix_samples(&mut self, output: &mut [[f64; 2]]) {
        debug_assert!(!output.is_empty());
        if self.state.unused_pending {
            self.update_unused_sample();
        }
        #[cfg(windows)]
        if self.state.used_voices > 1
            && parameters::plain_for::<9>(self.state.parameters[9]) != 0.0
            && parameters::plain_for::<19>(self.state.parameters[19]) != 0.0
        {
            self.mix_cached_samples(output);
            return;
        }
        if let Some((first, rest)) = self.state.voices[..self.state.used_voices].split_first_mut() {
            // 先頭Voiceは直接出力し、ゼロ埋め・最初の加算・小区間ごとの再準備を省く。
            first.generate_samples(
                self.state.sample_rate,
                &self.state.panning_gains,
                &self.state.mono_gains,
                output,
            );
            for voice in rest {
                let mut voice_output = [[0.0; 2]; 32];
                for chunk in output.chunks_mut(32) {
                    voice.generate_samples(
                        self.state.sample_rate,
                        &self.state.panning_gains,
                        &self.state.mono_gains,
                        &mut voice_output[..chunk.len()],
                    );
                    for (out, value) in chunk.iter_mut().zip(&voice_output) {
                        out[0] += value[0];
                        out[1] += value[1];
                    }
                }
            }
        } else {
            output.fill([0.0; 2]);
        }
    }

    /// 32サンプルごとにVoiceを巡回し、同時刻のカットオフ倍率を共用する。
    #[cfg(windows)]
    fn mix_cached_samples(&mut self, output: &mut [[f64; 2]]) {
        let Some((first, rest)) = self.state.voices[..self.state.used_voices].split_first_mut()
        else {
            output.fill([0.0; 2]);
            return;
        };
        let mut voice_output = [[0.0; 2]; 32];
        for chunk in output.chunks_mut(32) {
            let mut caches = std::array::from_fn(|_| CutoffRatioCache::new());
            first.generate_cached_samples(
                self.state.sample_rate,
                &self.state.panning_gains,
                &self.state.mono_gains,
                chunk,
                &mut caches,
            );
            for voice in &mut *rest {
                voice.generate_cached_samples(
                    self.state.sample_rate,
                    &self.state.panning_gains,
                    &self.state.mono_gains,
                    &mut voice_output[..chunk.len()],
                    &mut caches,
                );
                for (out, value) in chunk.iter_mut().zip(&voice_output) {
                    out[0] += value[0];
                    out[1] += value[1];
                }
            }
        }
    }

    pub fn generate_sample(&mut self) -> [f64; 2] {
        if self.state.unused_pending {
            self.update_unused_sample();
        }
        let sum = self.mix_sample();
        self.finish_sample(sum)
    }

    /// その時刻の設定でVoice合成後の処理を適用する。
    #[inline(always)]
    fn finish_sample(&mut self, sum: [f64; 2]) -> [f64; 2] {
        let processed = self.state.effects.process_sample(sum);
        let equalized = self.state.eq.process_sample(processed);
        self.state
            .limiter
            .process_sample(equalized)
            .map(|value| value * self.state.master_gain)
    }

    /// EQ・Limiter・Masterを系列で適用する。
    #[inline(never)]
    fn finish_samples(&mut self, samples: &mut [[f64; 2]]) {
        if self.state.eq.enabled() {
            for sample in &mut *samples {
                *sample = self.state.eq.process_sample(*sample);
            }
        }
        self.state.limiter.process_samples(samples);
        for sample in samples {
            *sample = sample.map(|value| value * self.state.master_gain);
        }
    }

    /// 未使用枠の遅延停止を消化し、後続ノートと同時刻の停止として残さない。
    #[cold]
    #[inline(never)]
    fn update_unused_sample(&mut self) {
        if !(self.state.sample_rate.is_finite() && self.state.sample_rate > 0.0) {
            return;
        }
        for voice in &mut self.state.voices[self.state.used_voices..self.state.polyphony] {
            voice.generate_sample(
                self.state.sample_rate,
                &self.state.panning_gains,
                &self.state.mono_gains,
            );
        }
        self.state.unused_pending = false;
    }

    /// フィルタまでのVoice出力を加算する。
    fn mix_sample(&mut self) -> [f64; 2] {
        // 単一Voiceには再利用先がないため、共有cacheの照合自体を省く。
        #[cfg(windows)]
        if self.state.used_voices > 1 {
            return self.mix_cached_sample();
        }
        let mut sum = [0.0; 2];
        for voice in &mut self.state.voices[..self.state.used_voices] {
            let sample = voice.generate_sample(
                self.state.sample_rate,
                &self.state.panning_gains,
                &self.state.mono_gains,
            );
            sum[0] += sample[0];
            sum[1] += sample[1];
        }
        sum
    }

    #[cfg(windows)]
    #[inline(never)]
    fn mix_cached_sample(&mut self) -> [f64; 2] {
        // Windows CRTの指数計算を、同じサンプル時刻のVoice間で共用する。
        let mut cache = CutoffRatioCache::new();
        let mut sum = [0.0; 2];
        for voice in &mut self.state.voices[..self.state.used_voices] {
            let sample = voice.generate_cached_sample(
                self.state.sample_rate,
                &self.state.panning_gains,
                &self.state.mono_gains,
                &mut cache,
            );
            sum[0] += sample[0];
            sum[1] += sample[1];
        }
        sum
    }
}

#[cfg(test)]
#[path = "synth/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "synth/distortion_tests.rs"]
mod distortion_tests;
