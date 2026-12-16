// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 正規化値の差分を実単位に換算し、変化した設定を各 Voice と共通の処理へ反映する。

use super::Synthesizer;
use crate::envelope::DEFAULT_ENVELOPE;
use crate::parameters::{self, ParameterChanges};

impl Synthesizer {
    pub fn set_pitch_bend(&mut self, value: f64) {
        if self.state.pitch_bend != value {
            self.state.pitch_bend = value;
            self.update_pitch_ratio(self.state.parameters[parameters::PITCH]);
        }
    }

    fn update_pitch_ratio(&mut self, pitch: f64) {
        let cents = parameters::to_plain(parameters::PITCH, pitch);
        let ratio = ((self.state.pitch_bend * 2.0 - 1.0) * cents / 1200.0).exp2();
        for voice in &mut self.state.voices[..self.state.polyphony] {
            voice.set_pitch_ratio(ratio);
        }
    }

    pub(super) fn apply_parameters(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: ParameterChanges,
    ) -> bool {
        if !changes.any(0, parameters::COUNT) {
            return false;
        }
        if changes.contains(13) {
            let db = parameters::to_plain(13, values[13]);
            #[cfg(windows)]
            let gain = (db * (std::f64::consts::LN_10 / 20.0)).exp();
            #[cfg(not(windows))]
            let gain = (db * (std::f64::consts::LOG2_10 / 20.0)).exp2();
            self.state.master_gain = gain;
            // 全体の音量だけが変わる場合は、各Voiceへの設定配送を省く。
            if !changes.any(0, 13) && !changes.any(14, parameters::COUNT) {
                self.save_parameters(values, &changes);
                return true;
            }
        }

        self.update_post_mix(values, &changes);
        if changes.affects_voices() {
            // 有効範囲が広がるときは、休止していた枠へ現在の全設定を配送する。
            let expanded = values[8] > self.state.parameters[8];
            self.update_note_controls(values, &changes, expanded);
            self.update_envelopes_and_unison(values, &changes, expanded);
            self.update_oscillators(values, &changes, expanded);
            self.update_panning(values, &changes);
            self.update_filter(values, &changes, expanded);
        }
        self.save_parameters(values, &changes);
        true
    }

    fn update_post_mix(&mut self, values: &[f64; parameters::COUNT], changes: &ParameterChanges) {
        if changes.any(34, 42) {
            let mut eq = self.state.eq.parameters();
            eq.enabled = values[34] >= 0.5;
            for (indices, fields) in [
                ([35, 37, 40], &mut eq.frequencies_hz),
                ([36, 38, 41], &mut eq.gains_db),
            ] {
                for (i, field) in indices.into_iter().zip(fields) {
                    if changes.contains(i) {
                        *field = parameters::to_plain(i, values[i]);
                    }
                }
            }
            if changes.contains(39) {
                eq.mid_q = parameters::to_plain(39, values[39]);
            }
            self.state.eq.set_parameters(eq);
        }
        self.state.limiter.set_enabled(values[108] >= 0.5);
        if changes.any(31, 34) || changes.any(42, 130) {
            self.state.effects.set_parameters(values, changes);
        }
    }

    fn update_note_controls(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: &ParameterChanges,
        expanded: bool,
    ) {
        if changes.contains(8) {
            let count = parameters::to_plain(8, values[8]) as usize;
            for voice in &mut self.state.voices[count..self.state.polyphony.max(count)] {
                voice.stop();
            }
            self.state.unused_pending |= count > self.state.polyphony;
            self.state.polyphony = count;
            self.state.used_voices = self.state.used_voices.min(count);
            self.state.next_oscillator_id %= count;
        }
        if changes.contains(8) || changes.contains(parameters::PORTAMENTO) {
            let time = if self.state.polyphony == 1 {
                parameters::to_plain(parameters::PORTAMENTO, values[parameters::PORTAMENTO])
            } else {
                0.0
            };
            for voice in &mut self.state.voices[..self.state.polyphony] {
                voice.set_portamento(time);
            }
        }
        if expanded || changes.contains(parameters::PITCH) {
            self.update_pitch_ratio(values[parameters::PITCH]);
        }
        if expanded || changes.any(130, 132) {
            for voice in &mut self.state.voices[..self.state.polyphony] {
                voice.set_velocity_sensitivity([values[130], values[131]]);
            }
        }
    }

    fn update_envelopes_and_unison(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: &ParameterChanges,
        expanded: bool,
    ) {
        let oscillator_changed = expanded || changes.any(0, 8) || changes.contains(12);
        let envelope_changed = expanded || changes.any(14, 20);
        if !oscillator_changed && !envelope_changed {
            return;
        }
        // Voice 0は常に有効で、適用済みの実単位を保持している。
        let mut envelopes = self.state.voices[0].envelope_parameters();
        let cutoff_shape_changed =
            expanded || changes.any(14, 19) || envelopes[1] == DEFAULT_ENVELOPE;
        for ((update, first), envelope) in [(oscillator_changed, 1), (envelope_changed, 14)]
            .into_iter()
            .zip(&mut envelopes)
        {
            if !update {
                continue;
            }
            // 初期実値と正規化値の往復で丸めが変わるため、初回は従来と同じ全換算。
            if *envelope == DEFAULT_ENVELOPE {
                *envelope = parameters::envelope(values, first);
                continue;
            }
            for (i, field) in [
                &mut envelope.attack_ms,
                &mut envelope.hold_ms,
                &mut envelope.decay_ms,
                &mut envelope.sustain,
                &mut envelope.release_ms,
            ]
            .into_iter()
            .enumerate()
            {
                if changes.contains(first + i) {
                    *field = parameters::to_plain(first + i, values[first + i]);
                }
            }
        }
        if oscillator_changed {
            let waveform = parameters::from_normalized(values[0]).expect("validated values");
            let envelope = envelopes[0];
            let unison_voices = parameters::to_plain(6, values[6]) as u32;
            let detune_cents = parameters::to_plain(7, values[7]);
            let phase_mode = parameters::PHASE_MODES[parameters::to_plain(12, values[12]) as usize];
            for voice in &mut self.state.voices[..self.state.polyphony] {
                voice.set_parameters(waveform, envelope, unison_voices, detune_cents, phase_mode);
            }
        }
        if envelope_changed {
            let cutoff_envelope = envelopes[1];
            let cutoff_amount = parameters::to_plain(19, values[19]);
            for voice in &mut self.state.voices[..self.state.polyphony] {
                if cutoff_shape_changed {
                    voice.set_cutoff_envelope(cutoff_envelope, cutoff_amount);
                } else {
                    voice.set_cutoff_amount(cutoff_amount);
                }
            }
        }
    }

    fn update_oscillators(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: &ParameterChanges,
        expanded: bool,
    ) {
        for (osc, volume) in parameters::OSCILLATOR_VOLUMES.into_iter().enumerate() {
            let wave = [0, 23, 26][osc];
            let tune = [None, Some(24), Some(27)][osc];
            if expanded
                || changes.contains(volume)
                || changes.contains(wave)
                || tune.is_some_and(|i| changes.contains(i))
            {
                let waveform =
                    parameters::from_normalized(values[wave]).expect("validated waveform");
                let ratio = tune.map_or(1.0, |i| {
                    2.0_f64.powf(parameters::to_plain(i, values[i]) / 1200.0)
                });
                let gain = 10.0_f64.powf(parameters::to_plain(volume, values[volume]) / 20.0);
                for voice in &mut self.state.voices[..self.state.polyphony] {
                    voice.set_oscillator(osc, waveform, ratio, gain);
                }
            }
        }
        if expanded || changes.any(29, 31) {
            for voice in &mut self.state.voices[..self.state.polyphony] {
                voice.set_phase_modulation([values[29] * 2.0, values[30] * 2.0]);
            }
        }
    }

    fn update_panning(&mut self, values: &[f64; parameters::COUNT], changes: &ParameterChanges) {
        if changes.contains(21) {
            self.state.mono_gains = self.state.tables.panning_gains(
                1,
                0.0,
                parameters::to_plain(21, values[21]) / 100.0,
            )[0];
        }
        let previous = &self.state.parameters;
        if changes.any(20, 22) || changes.contains(6) || (values[7] == 0.0) != (previous[7] == 0.0)
        {
            let unison_count = |input: &[f64; parameters::COUNT]| {
                if input[7] == 0.0 {
                    1
                } else {
                    parameters::to_plain(6, input[6]) as usize
                }
            };
            let count = unison_count(values);
            let old_count = unison_count(previous);
            if count != old_count || changes.contains(21) || (count > 1 && changes.contains(20)) {
                self.state.panning_gains = self.state.tables.panning_gains(
                    count,
                    parameters::to_plain(20, values[20]) / 100.0,
                    parameters::to_plain(21, values[21]) / 100.0,
                );
            }
        }
    }

    fn update_filter(
        &mut self,
        values: &[f64; parameters::COUNT],
        changes: &ParameterChanges,
        expanded: bool,
    ) {
        if expanded || changes.any(9, 11) {
            let filter_type = parameters::FILTER_TYPES[parameters::to_plain(9, values[9]) as usize];
            let cutoff_cents = parameters::to_plain(10, values[10]);
            let resonance_q = parameters::to_plain(11, values[11]);
            for voice in &mut self.state.voices[..self.state.polyphony] {
                voice.set_filter(filter_type, cutoff_cents, resonance_q);
            }
        } else if changes.contains(11) {
            let resonance_q = parameters::to_plain(11, values[11]);
            for voice in &mut self.state.voices[..self.state.polyphony] {
                voice.set_resonance(resonance_q);
            }
        }
    }

    /// 数値が変わった項目だけを保存する。±0の符号だけなら既存のDSP値を保つ。
    /// VSTの保存値・表示値はPluginが別に保持する。
    #[cfg_attr(windows, inline(never))]
    #[cfg_attr(not(windows), inline)]
    fn save_parameters(&mut self, values: &[f64; parameters::COUNT], changes: &ParameterChanges) {
        for (word, mut pending) in changes.words().into_iter().enumerate() {
            while pending != 0 {
                let index = word * 64 + pending.trailing_zeros() as usize;
                self.state.parameters[index] = values[index];
                pending &= pending - 1;
            }
        }
    }
}
