// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! Voice合成後、EQ前に置く3つの独立した直列エフェクタ。

use crate::chorus::Chorus;
use crate::compressor::Compressor;
use crate::delay::{DEFAULT_TEMPO, Delay};
use crate::distortion::{ClipperType, Distortion, DistortionParameters};
use crate::parameters::{self, EFFECT_SLOTS};
use crate::phaser::Phaser;
use crate::reverb::Reverb;

/// 各Distortionの1サンプル遅延を含む、系列全体の固定遅延。
pub const LATENCY: usize = 3 * crate::distortion::LATENCY;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EffectType {
    Off,
    Distortion,
    Delay,
    Reverb,
    Chorus,
    Phaser,
    Compressor,
}

#[cfg_attr(test, derive(Clone))]
struct EffectState {
    /// Offではこのスロットをそのまま通過する。
    kind: EffectType,
    /// テンポ同期ディレイの設定と左右の履歴。
    delay: Delay,
    /// スロットごとに独立した8本のFDN履歴。
    reverb: Reverb,
    /// 可変遅延・帰還・左右LFOの独立した履歴。
    chorus: Chorus,
    /// 左右独立の6段allpassと共通LFO。
    phaser: Phaser,
    /// 左右共通の減衰dBを保持するコンプレッサー。
    compressor: Compressor,
    /// このスロットだけの設定と左右独立のADAA履歴。
    parameters: DistortionParameters,
    distortion: Distortion,
    /// 適用中のClipper。設定との差をフェード付きで切り替える。
    processing: ClipperType,
    /// fade-out 32、履歴充填2、fade-in 32サンプルの残り。
    transition: u8,
    /// 処理開始前のClipper変更は即時反映する。
    started: bool,
    /// 平均化を掛けないDryの1サンプル純遅延。
    previous_dry: [f64; 2],
}

#[cfg_attr(test, derive(Clone))]
struct Effect {
    state: EffectState,
}

impl Effect {
    fn new(defaults: &[f64; parameters::COUNT], slot: usize) -> Self {
        let distortion = parameters::distortion(defaults, slot);
        Self {
            state: EffectState {
                kind: EffectType::Off,
                delay: Delay::new(parameters::delay(defaults, slot)),
                reverb: Reverb::new(parameters::reverb(defaults, slot)),
                chorus: Chorus::new(parameters::chorus(defaults, slot)),
                phaser: Phaser::new(parameters::phaser(defaults, slot)),
                compressor: Compressor::new(parameters::compressor(defaults, slot)),
                parameters: distortion,
                distortion: Distortion::new(),
                processing: distortion.clipper,
                transition: 0,
                started: false,
                previous_dry: [0.0; 2],
            },
        }
    }

    fn set_parameters(&mut self, kind: EffectType, parameters: DistortionParameters) {
        let changed = kind != self.state.kind;
        self.state.parameters = parameters;
        self.state.kind = kind;
        // Off中は設定だけ更新し、種類の選択時または有効スロットの処理開始前に初期化する。
        if changed || (!self.state.started && kind != EffectType::Off) {
            self.reset();
        }
    }

    fn apply_parameters<const SLOT: usize>(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: &parameters::ParameterChanges,
    ) -> bool {
        let indices = &EFFECT_SLOTS[SLOT];
        let changed = |first, last| changes.any(first, last + 1);
        let kind_changed = changes.contains(indices[0]);
        let distortion_changed = changed(indices[1], indices[3]);
        let delay_changed = changed(indices[4], indices[6]) | (changes.contains(indices[7]));
        let reverb_changed = changed(indices[8], indices[11]);
        let chorus_changed = changed(indices[12], indices[17]);
        let phaser_changed = changed(indices[18], indices[22]);
        let compressor_changed = changed(indices[23], indices[29]);
        if kind_changed
            | distortion_changed
            | delay_changed
            | reverb_changed
            | chorus_changed
            | phaser_changed
            | compressor_changed
        {
            if reverb_changed {
                let reverb = &mut self.state.reverb;
                if changed(indices[8], indices[10]) {
                    reverb.set_parameters(parameters::reverb(values, SLOT));
                } else {
                    reverb.set_mix(values[indices[11]]);
                }
            }
            if chorus_changed {
                let chorus = &mut self.state.chorus;
                if changes.contains(indices[12]) | changed(indices[14], indices[17]) {
                    chorus.set_parameters(parameters::chorus(values, SLOT));
                } else {
                    chorus.set_depth_ms(parameters::plain_for::<76>(values[indices[13]]));
                }
            }
            if phaser_changed {
                let phaser = &mut self.state.phaser;
                if changed(indices[19], indices[22]) {
                    phaser.set_parameters(parameters::phaser(values, SLOT));
                } else {
                    phaser.set_center_hz(parameters::plain_for::<93>(values[indices[18]]));
                }
            }
            if compressor_changed {
                let compressor = &mut self.state.compressor;
                if changed(indices[24], indices[29]) {
                    compressor.set_parameters(parameters::compressor(values, SLOT));
                } else {
                    compressor.set_threshold_db(parameters::plain_for::<109>(values[indices[23]]));
                }
            }
            // 他のエフェクト設定変更でDistortionのGain換算をやり直さない。
            let distortion = if distortion_changed {
                if changed(indices[1], indices[2]) {
                    parameters::distortion(values, SLOT)
                } else {
                    DistortionParameters {
                        mix: values[indices[3]],
                        ..self.state.parameters
                    }
                }
            } else {
                self.state.parameters
            };
            if delay_changed {
                let delay = &mut self.state.delay;
                if changes.contains(indices[4])
                    | changes.contains(indices[6])
                    | changes.contains(indices[7])
                {
                    delay.set_parameters(parameters::delay(values, SLOT));
                } else {
                    delay.set_feedback(values[indices[5]]);
                }
            }
            let kind = if kind_changed {
                parameters::EFFECT_TYPES
                    [parameters::to_plain(indices[0], values[indices[0]]) as usize]
            } else {
                self.state.kind
            };
            self.set_parameters(kind, distortion);
        }
        kind_changed
    }

    fn reset(&mut self) {
        self.state.distortion.reset();
        self.state.delay.reset();
        self.state.reverb.reset();
        self.state.chorus.reset();
        self.state.phaser.reset();
        self.state.compressor.reset();
        self.state.previous_dry = [0.0; 2];
        self.state.processing = self.state.parameters.clipper;
        self.state.transition = 0;
        self.state.started = false;
    }

    fn process_sample(&mut self, input: [f64; 2]) -> [f64; 2] {
        self.state.started = true;
        if self.state.transition == 0 && self.state.processing != self.state.parameters.clipper {
            self.state.transition = 66;
        }
        if self.state.transition == 34 {
            self.state.processing = self.state.parameters.clipper;
            self.state.distortion.reset();
        }
        let remaining = self.state.transition;
        self.state.transition = remaining.saturating_sub(1);
        let dry = std::mem::replace(&mut self.state.previous_dry, input);
        if self.state.processing == ClipperType::None {
            return dry;
        }
        let mut parameters = self.state.parameters;
        parameters.clipper = self.state.processing;
        let mut wet = self
            .state
            .distortion
            .process_sample(input, &parameters)
            .map(|value| value * parameters.mix);
        if remaining != 0 {
            let fade = match remaining {
                1..=32 => f64::from(32 - remaining) / 32.0,
                33..=34 => 0.0,
                _ => f64::from(remaining - 35) / 32.0,
            };
            wet = wet.map(|value| value * fade);
        }
        std::array::from_fn(|ch| dry[ch] * (1.0 - parameters.mix) + wet[ch])
    }

    fn process_samples(&mut self, samples: &mut [[f64; 2]]) {
        if samples.is_empty() {
            return;
        }
        match self.state.kind {
            EffectType::Off => return,
            EffectType::Delay => {
                for sample in samples {
                    *sample = self.state.delay.process_sample(*sample);
                }
                self.state.started = true;
                return;
            }
            EffectType::Reverb => {
                for sample in samples {
                    *sample = self.state.reverb.process_sample(*sample);
                }
                self.state.started = true;
                return;
            }
            EffectType::Chorus => {
                for sample in samples {
                    *sample = self.state.chorus.process_sample(*sample);
                }
                self.state.started = true;
                return;
            }
            EffectType::Phaser => {
                for sample in samples {
                    *sample = self.state.phaser.process_sample(*sample);
                }
                self.state.started = true;
                return;
            }
            EffectType::Compressor => {
                for sample in samples {
                    *sample = self.state.compressor.process_sample(*sample);
                }
                self.state.started = true;
                return;
            }
            EffectType::Distortion => {}
        }
        if self.state.transition != 0 || self.state.processing != self.state.parameters.clipper {
            for sample in samples {
                *sample = self.process_sample(*sample);
            }
            return;
        }
        self.state.started = true;
        if self.state.processing == ClipperType::None {
            for sample in samples {
                std::mem::swap(sample, &mut self.state.previous_dry);
            }
            return;
        }
        let parameters = self.state.parameters;
        for chunk in samples.chunks_mut(32) {
            let mut wet = [[0.0; 2]; 32];
            self.state
                .distortion
                .process_samples(chunk, &mut wet[..chunk.len()], &parameters);
            for (sample, wet) in chunk.iter_mut().zip(wet) {
                let dry = std::mem::replace(&mut self.state.previous_dry, *sample);
                *sample = std::array::from_fn(|ch| {
                    dry[ch] * (1.0 - parameters.mix) + wet[ch] * parameters.mix
                });
            }
        }
    }
}

#[cfg_attr(test, derive(Clone))]
struct EffectsState {
    /// 上から順に処理する固定3スロット。履歴は交換可能な設定とは分離する。
    slots: [Effect; 3],
    /// 有効なDistortion数に応じて補う純遅延の長さ。
    padding: usize,
    /// 最後に受信した有効なホストBPM。取得前は120。
    tempo: f64,
    /// 全スロットOffでも全体を3サンプル遅らせるための固定領域。
    delay: [[f64; 2]; LATENCY],
}

#[cfg_attr(test, derive(Clone))]
pub struct Effects {
    state: EffectsState,
}

impl Effects {
    pub fn new(defaults: &[f64; parameters::COUNT]) -> Self {
        Self {
            state: EffectsState {
                slots: std::array::from_fn(|slot| Effect::new(defaults, slot)),
                padding: LATENCY,
                tempo: DEFAULT_TEMPO,
                delay: [[0.0; 2]; LATENCY],
            },
        }
    }

    /// 全スロットのリングを停止中に準備する。全確保が成功してから置き換える。
    pub fn prepare(&mut self, sample_rate: f64, values: &[f64; parameters::COUNT]) -> bool {
        if self.state.slots[0].state.delay.prepared_for(sample_rate)
            && self.state.slots[0].state.reverb.prepared_for(sample_rate)
            && self.state.slots[0].state.chorus.prepared_for(sample_rate)
        {
            self.reset();
            return true;
        }
        let mut delays: [Delay; 3] =
            std::array::from_fn(|slot| Delay::new(parameters::delay(values, slot)));
        let mut reverbs: [Reverb; 3] =
            std::array::from_fn(|slot| Reverb::new(parameters::reverb(values, slot)));
        let mut choruses: [Chorus; 3] =
            std::array::from_fn(|slot| Chorus::new(parameters::chorus(values, slot)));
        for ((delay, reverb), chorus) in delays.iter_mut().zip(&mut reverbs).zip(&mut choruses) {
            if !delay.prepare(sample_rate)
                || !reverb.prepare(sample_rate)
                || !chorus.prepare(sample_rate)
            {
                return false;
            }
            delay.set_tempo(self.state.tempo);
        }
        for (((slot, delay), reverb), chorus) in self
            .state
            .slots
            .iter_mut()
            .zip(delays)
            .zip(reverbs)
            .zip(choruses)
        {
            slot.state.phaser.prepare(sample_rate);
            slot.state.compressor.prepare(sample_rate);
            slot.state.delay = delay;
            slot.state.reverb = reverb;
            slot.state.chorus = chorus;
        }
        true
    }

    pub fn set_tempo(&mut self, tempo: f64) {
        if tempo.is_finite() && tempo > 0.0 && tempo != self.state.tempo {
            self.state.tempo = tempo;
            for slot in &mut self.state.slots {
                slot.state.delay.set_tempo(tempo);
            }
        }
    }

    pub fn set_parameters(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: &parameters::ParameterChanges,
    ) {
        // 共有した変更位置を使う。|は3スロットすべての更新を実行する。
        let changed = self.state.slots[0].apply_parameters::<0>(values, changes)
            | self.state.slots[1].apply_parameters::<1>(values, changes)
            | self.state.slots[2].apply_parameters::<2>(values, changes);
        if !changed {
            return;
        }
        let padding = self
            .state
            .slots
            .iter()
            .filter(|slot| slot.state.kind != EffectType::Distortion)
            .count();
        if padding != self.state.padding {
            self.state.padding = padding;
            self.state.delay.fill([0.0; 2]);
        }
    }

    pub fn reset(&mut self) {
        for slot in &mut self.state.slots {
            slot.reset();
        }
        self.state.delay.fill([0.0; 2]);
    }

    pub fn process_sample(&mut self, mut sample: [f64; 2]) -> [f64; 2] {
        for slot in &mut self.state.slots {
            sample = match slot.state.kind {
                EffectType::Off => sample,
                EffectType::Distortion => slot.process_sample(sample),
                EffectType::Delay => {
                    slot.state.started = true;
                    slot.state.delay.process_sample(sample)
                }
                EffectType::Chorus => {
                    slot.state.started = true;
                    slot.state.chorus.process_sample(sample)
                }
                EffectType::Phaser => {
                    slot.state.started = true;
                    slot.state.phaser.process_sample(sample)
                }
                EffectType::Compressor => {
                    slot.state.started = true;
                    slot.state.compressor.process_sample(sample)
                }
                EffectType::Reverb => {
                    slot.state.started = true;
                    slot.state.reverb.process_sample(sample)
                }
            };
        }
        self.delay_sample(sample)
    }

    pub fn process_samples(&mut self, samples: &mut [[f64; 2]]) {
        for slot in &mut self.state.slots {
            slot.process_samples(samples);
        }
        self.delay_samples(samples);
    }

    fn delay_samples(&mut self, samples: &mut [[f64; 2]]) {
        let padding = self.state.padding;
        if padding == 0 {
            return;
        }
        if samples.len() < padding {
            for sample in samples {
                *sample = self.delay_sample(*sample);
            }
            return;
        }
        let previous = self.state.delay;
        for (delay, input) in self.state.delay[..padding]
            .iter_mut()
            .zip(samples.iter().rev())
        {
            *delay = *input;
        }
        samples.copy_within(..samples.len() - padding, padding);
        for (output, delay) in samples[..padding]
            .iter_mut()
            .zip(previous[..padding].iter().rev())
        {
            *output = *delay;
        }
    }

    #[inline]
    fn delay_sample(&mut self, mut sample: [f64; 2]) -> [f64; 2] {
        for delayed in &mut self.state.delay[..self.state.padding] {
            std::mem::swap(&mut sample, delayed);
        }
        sample
    }
}

#[cfg(test)]
#[path = "effects/tests.rs"]
mod tests;
