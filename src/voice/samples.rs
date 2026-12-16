// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 1 Voice の発振・音量エンベロープ・フィルタを、1サンプルまたは連続区間で処理する。

use super::{CutoffRatioCache, Voice};
use crate::filter::{FilterParameters, FilterType};
use crate::oscillator::PanningGains;
use crate::volume;

impl Voice {
    /// Voiceの3発振器・音量AHDSR・SVFまでをホストレートで処理する。
    #[inline(never)] // 大きい1サンプル本体をSynthesizerへ重複展開しない。
    pub fn generate_sample(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
    ) -> [f64; 2] {
        self.generate_one_sample::<false, false>(sample_rate, gains, mono_gains, None)
    }

    /// 親の単サンプル合成で、同じカットオフ変調量の倍率だけを他Voiceと共用する。
    #[cfg(any(windows, test))]
    #[inline(always)]
    pub(crate) fn generate_cached_sample(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
        cache: &mut CutoffRatioCache,
    ) -> [f64; 2] {
        self.generate_one_sample::<false, false>(sample_rate, gains, mono_gains, Some(cache))
    }

    /// 先頭サンプルで停止が反映され、入力もフィルタ係数も変わらない区間。
    #[inline]
    fn tail_only(&self) -> bool {
        !self.state.oscillator_inputs[0].active
            && !self.state.envelope.is_active()
            && !self.state.cutoff_envelope.is_active()
            // 先頭の更新でreleaseが終わった直後は、次のサンプルで変調が0に戻る。
            && (matches!(self.state.filter_type, FilterType::None)
                || self.state.cutoff_modulation.0 == 0.0)
    }

    fn generate_tail_samples(&mut self, sample_rate: f64, output: &mut [[f64; 2]]) {
        if matches!(self.state.filter_type, FilterType::None) {
            output.fill([0.0; 2]);
            return;
        }
        self.state.filter.process_tail_samples(
            output,
            self.state.filter_type,
            &self.filter_parameters(),
            sample_rate,
        );
    }

    fn filter_parameters(&self) -> FilterParameters {
        FilterParameters {
            cutoff_hz: (self.state.oscillator_inputs[0].frequency_hz
                * self.state.cutoff_ratio
                * self.state.cutoff_modulation.1)
                .min(f64::MAX),
            resonance_q: self.state.resonance_q,
        }
    }

    /// 先頭の更新で段が切り替わる場合があるため、先頭に適用した変調量とも照合する。
    fn has_fixed_cutoff(&self, count: usize) -> bool {
        let amount = self.state.velocity_cutoff_amount;
        amount == 0.0
            || self
                .state
                .cutoff_envelope
                .constant_value(count)
                .is_some_and(|level| level * amount == self.state.cutoff_modulation.0)
    }

    /// 定常入力が同じ区間の先頭で必要な準備を済ませ、残りのサンプルを生成する。
    pub fn generate_samples(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
        output: &mut [[f64; 2]],
    ) {
        if let Some((first, rest)) = output.split_first_mut() {
            *first = self.generate_sample(sample_rate, gains, mono_gains);
            if self.tail_only() {
                self.generate_tail_samples(sample_rate, rest);
                return;
            }
            // 移行中は周波数がサンプルごとに変わるため、定常入力専用の経路を使わない。
            if self.state.oscillators_prepared != 0b111 {
                for value in rest {
                    *value = self.generate_sample(sample_rate, gains, mono_gains);
                }
                return;
            }
            if self.state.oscillator_inputs[0].phase_modulated
                || self.state.oscillator_inputs[1].phase_modulated
            {
                self.generate_pipeline_samples(
                    sample_rate,
                    gains,
                    mono_gains,
                    rest,
                    #[cfg(any(windows, test))]
                    None,
                );
                return;
            }
            if self.has_fixed_cutoff(rest.len()) && sample_rate == self.state.sample_rate {
                self.generate_fixed_filter_samples(sample_rate, gains, mono_gains, rest);
                return;
            }
            for value in rest {
                *value =
                    self.generate_one_sample::<true, false>(sample_rate, gains, mono_gains, None);
            }
        }
    }

    /// 最大32サンプルについて、同じ時刻のカットオフ倍率を他Voiceと共用する。
    #[cfg(any(windows, test))]
    pub(crate) fn generate_cached_samples(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
        output: &mut [[f64; 2]],
        caches: &mut [CutoffRatioCache; 32],
    ) {
        let caches = &mut caches[..output.len()];
        if let Some((first, rest)) = output.split_first_mut() {
            let (first_cache, rest_caches) = caches.split_first_mut().unwrap();
            *first = self.generate_cached_sample(sample_rate, gains, mono_gains, first_cache);
            if self.tail_only() {
                self.generate_tail_samples(sample_rate, rest);
                return;
            }
            if self.state.oscillators_prepared != 0b111 {
                for (value, cache) in rest.iter_mut().zip(rest_caches) {
                    *value = self.generate_cached_sample(sample_rate, gains, mono_gains, cache);
                }
                return;
            }
            if self.state.oscillator_inputs[0].phase_modulated
                || self.state.oscillator_inputs[1].phase_modulated
            {
                self.generate_pipeline_samples(
                    sample_rate,
                    gains,
                    mono_gains,
                    rest,
                    Some(rest_caches),
                );
                return;
            }
            if self.has_fixed_cutoff(rest.len()) && sample_rate == self.state.sample_rate {
                self.generate_fixed_filter_samples(sample_rate, gains, mono_gains, rest);
                return;
            }
            for (value, cache) in rest.iter_mut().zip(rest_caches) {
                *value = self.generate_one_sample::<true, false>(
                    sample_rate,
                    gains,
                    mono_gains,
                    Some(cache),
                );
            }
        }
    }

    /// 先頭で音程と変調量を反映済み。途中の値を使わないカットオフ用AHDSRを先に進める。
    fn generate_fixed_filter_samples(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
        output: &mut [[f64; 2]],
    ) {
        if output.is_empty() {
            return;
        }
        self.state.cutoff_envelope.advance_samples(output.len());
        let filter_type = self.state.filter_type;
        let prepared =
            self.state
                .filter
                .prepare_fixed(filter_type, &self.filter_parameters(), sample_rate);
        for sample in output {
            let input =
                self.generate_one_sample::<true, true>(sample_rate, gains, mono_gains, None);
            *sample = match &prepared {
                Some(filter) => self.state.filter.process_prepared_sample(input, filter),
                None if matches!(filter_type, FilterType::None) => input,
                None => [0.0; 2],
            };
        }
    }

    /// 位相変調の一方向の依存関係に従い、発振器ごとに定常区間を生成する。
    #[inline(never)]
    fn generate_pipeline_samples(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
        output: &mut [[f64; 2]],
        #[cfg(any(windows, test))] mut shared_cutoffs: Option<&mut [CutoffRatioCache]>,
    ) {
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            output.fill([0.0; 2]);
            return;
        }
        // この区間で発音する発振器は、呼出し元の通常生成で準備済み。
        for rest in output.chunks_mut(32) {
            let mut amplitudes = [0.0; 32];
            let mut cutoffs = [0.0; 32];
            let mut active_count = 0;
            let mut modulation = [0.0; 32];
            for n in 0..rest.len() {
                amplitudes[n] = self.state.envelope.generate_sample();
                cutoffs[n] = self.state.cutoff_envelope.generate_sample()
                    * self.state.velocity_cutoff_amount;
                active_count += usize::from(self.state.envelope.is_active());
                self.state.envelope.update_sample();
                self.state.cutoff_envelope.update_sample();
            }
            rest.fill([0.0; 2]);
            let mono = std::slice::from_ref(mono_gains);
            let mut values = [0.0; 7];
            let depths = [0.0, self.state.phase_depths[0], self.state.phase_depths[1]];
            // 変調配列をOsc3→Osc2→Osc1の順に上書きし、同じ順で音声へ加算する。
            for i in (0..3).rev() {
                let gain = self.state.oscillator_gains[i];
                let pans: &[[f64; 2]] = if i == 0 { gains } else { mono };
                let input = &mut self.state.oscillator_inputs[i];
                if gain == 0.0 && depths[i] == 0.0 {
                    for phase_modulation in &mut modulation[..active_count] {
                        input.phase_modulation = *phase_modulation;
                        debug_assert!(input.phase_modulated || input.phase_modulation == 0.0);
                        // SAFETY: 区間の先頭で同じ定常入力を反映済み。
                        // activeはtrue→falseだけ、変調は有限のi32範囲内。
                        unsafe {
                            self.state.oscillators[i]
                                .generate_prepared_sample::<false, false, false>(
                                    input,
                                    &mut values,
                                );
                        }
                        *phase_modulation = 0.0;
                    }
                } else {
                    for n in 0..active_count {
                        input.phase_modulation = modulation[n];
                        debug_assert!(input.phase_modulated || input.phase_modulation == 0.0);
                        // SAFETY: 上と同じ準備済みの定常入力と発音期間を使う。
                        let count = unsafe {
                            self.state.oscillators[i]
                                .generate_prepared_sample::<true, false, false>(input, &mut values)
                        };
                        modulation[n] = values[0] * depths[i];
                        if gain != 0.0 {
                            let audio = volume::process_sample(&values[..count], pans, gain);
                            rest[n][0] += audio[0];
                            rest[n][1] += audio[1];
                        }
                    }
                }
                // 定常区間内でactiveはtrue→falseだけ。次Note Onで履歴を再準備する。
                if active_count < rest.len() {
                    input.active = false;
                }
            }
            if matches!(self.state.filter_type, FilterType::None) {
                for (sample, amplitude) in rest.iter_mut().zip(amplitudes) {
                    *sample = sample.map(|value| value * amplitude);
                }
                continue;
            }
            for (n, sample) in rest.iter_mut().enumerate() {
                let cents = cutoffs[n];
                if cents != self.state.cutoff_modulation.0 {
                    #[cfg(any(windows, test))]
                    let ratio = match shared_cutoffs.as_deref_mut() {
                        // 共有入口の区間は32サンプル以下で、先頭分を除いた同じ長さ。
                        Some(caches) => caches[n].ratio(cents),
                        None => 2.0_f64.powf(cents / 1200.0),
                    };
                    #[cfg(not(any(windows, test)))]
                    let ratio = 2.0_f64.powf(cents / 1200.0);
                    self.state.cutoff_modulation = (cents, ratio);
                }
                *sample = self.state.filter.process_sample(
                    sample.map(|value| value * amplitudes[n]),
                    self.state.filter_type,
                    &self.filter_parameters(),
                    sample_rate,
                );
            }
        }
    }

    /// 配送先が固定の3発振器を同じ処理で生成し、次の発振器への変調を返す。
    #[inline(always)]
    fn generate_oscillator_sample<const I: usize, const PREPARED: bool, const FIXED: bool>(
        &mut self,
        sample_rate: f64,
        panning: &[[f64; 2]],
        modulation: f64,
        values: &mut [f64; 7],
        sample: &mut [f64; 2],
    ) -> f64 {
        let depth = if FIXED || I == 0 {
            0.0
        } else {
            self.state.phase_depths[I - 1]
        };
        let input = &mut self.state.oscillator_inputs[I];
        // 固定フィルタの系列では位相変調を除外済み。先頭で反映した入力を使う。
        if !FIXED {
            input.active = true;
            input.phase_modulation = modulation;
            debug_assert!(input.phase_modulated || input.phase_modulation == 0.0);
            if !PREPARED && self.state.oscillators_prepared & (1 << I) == 0 {
                // SAFETY: 定常入力は親とVoiceで検証済み。設定・ノート変更で準備を失効させる。
                unsafe { self.state.oscillators[I].prepare_sample(input, sample_rate) };
            }
        }
        if self.state.oscillator_gains[I] == 0.0 && depth == 0.0 {
            // SAFETY: 同じ定常入力を上記か前サンプルで反映済み。
            unsafe {
                if I == 0 {
                    self.state.oscillators[I]
                        .generate_prepared_sample::<false, false, FIXED>(input, values);
                } else {
                    self.state.oscillators[I]
                        .generate_prepared_sample::<false, true, FIXED>(input, values);
                }
            };
            return 0.0;
        }
        // SAFETY: 上記と同じ準備済み入力。再発音はNote Onを通る。
        // Osc2/3のUnisonは常に1として設定する。
        let count = unsafe {
            if I == 0 {
                self.state.oscillators[I]
                    .generate_prepared_sample::<true, false, FIXED>(input, values)
            } else {
                self.state.oscillators[I]
                    .generate_prepared_sample::<true, true, FIXED>(input, values)
            }
        };
        let modulation = values[0] * depth;
        if self.state.oscillator_gains[I] != 0.0 {
            let audio =
                volume::process_sample(&values[..count], panning, self.state.oscillator_gains[I]);
            sample[0] += audio[0];
            sample[1] += audio[1];
        }
        modulation
    }

    // Windowsの共有入口追加で本体がoutlineされるのを防ぐ。Linuxの既存属性は維持する。
    #[cfg_attr(windows, inline(always))]
    #[cfg_attr(not(windows), inline)]
    fn generate_one_sample<const PREPARED: bool, const FIXED: bool>(
        &mut self,
        sample_rate: f64,
        gains: &PanningGains,
        mono_gains: &[f64; 2],
        shared_cutoff: Option<&mut CutoffRatioCache>,
    ) -> [f64; 2] {
        // 固定区間はレートの一致を確認し、カットオフ用AHDSRを進めてから呼び出す。
        if !FIXED && sample_rate != self.state.sample_rate {
            if !(sample_rate.is_finite() & (sample_rate > 0.0)) {
                return [0.0; 2];
            }
            self.state.oscillators_prepared = 0;
            self.state.sample_rate = sample_rate;
            if self.state.glide_remaining_ms > 0.0 {
                self.update_glide_ratio();
            }
            self.state.envelope.set_input(
                &self.state.envelope_parameters,
                sample_rate,
                self.state.amplitude,
            );
            self.state.cutoff_envelope.set_input(
                &self.state.cutoff_envelope_parameters,
                sample_rate,
                1.0,
            );
        }
        let amplitude = self.state.envelope.generate_sample();
        if !FIXED {
            // バイパス中もEnvelopeは進め、有効化したサンプルで現在値の倍率を求める。
            let level = self.state.cutoff_envelope.generate_sample();
            let cents = level * self.state.velocity_cutoff_amount;
            if !matches!(self.state.filter_type, FilterType::None)
                && cents != self.state.cutoff_modulation.0
            {
                let ratio = match shared_cutoff {
                    Some(cache) => cache.ratio(cents),
                    None => 2.0_f64.powf(cents / 1200.0),
                };
                self.state.cutoff_modulation = (cents, ratio);
            }
        }
        let active = self.state.envelope.is_active();
        let mono = std::slice::from_ref(mono_gains);
        let mut sample = [0.0; 2];
        let mut values = [0.0; 7];
        if active {
            // 同じサンプル時刻の生波形をOsc3→Osc2→Osc1へ渡す。
            let modulation = self.generate_oscillator_sample::<2, PREPARED, FIXED>(
                sample_rate,
                mono,
                0.0,
                &mut values,
                &mut sample,
            );
            let modulation = self.generate_oscillator_sample::<1, PREPARED, FIXED>(
                sample_rate,
                mono,
                modulation,
                &mut values,
                &mut sample,
            );
            self.generate_oscillator_sample::<0, PREPARED, FIXED>(
                sample_rate,
                gains,
                modulation,
                &mut values,
                &mut sample,
            );
            if !PREPARED {
                self.state.oscillators_prepared = 0b111;
            }
        } else {
            // 再発音は必ずNote Onを通り、各Oscillatorの世代変更で履歴を更新する。
            for input in &mut self.state.oscillator_inputs {
                input.active = false;
            }
        }
        let sample = sample.map(|value| value * amplitude);
        let output = if FIXED {
            sample
        } else {
            self.state.filter.process_sample(
                sample,
                self.state.filter_type,
                &self.filter_parameters(),
                sample_rate,
            )
        };
        self.state.envelope.update_sample();
        if !FIXED {
            self.state.cutoff_envelope.update_sample();
        }
        if !PREPARED && active {
            self.update_pitch_sample();
        }
        output
    }
}
