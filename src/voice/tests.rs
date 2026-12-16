// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::filter::FilterParameters;

#[test]
fn series_preserves_filter_tail_silence_retrigger_and_modulation() {
    let shape = EnvelopeParameters {
        attack_ms: 0.0,
        release_ms: 0.0,
        ..DEFAULT_ENVELOPE
    };
    let note = Note {
        id: 1,
        channel: 0,
        pitch: 69,
    };
    let gains = [[0.0, 1.0]; 7]; // 右だけに残響を残す。
    let rate = 48_000.0;
    let mut serial = Voice::default();
    serial.set_parameters(Waveform::Sine, shape, 1, 0.0, PhaseMode::Keep);
    serial.set_oscillator(2, Waveform::Noise, 1.0, 0.0);
    // 音量停止の1サンプル後にカットオフのreleaseが終わる。
    serial.set_cutoff_envelope(
        EnvelopeParameters {
            attack_ms: 5.0, // 再発音までの192サンプルを超えるattack。
            release_ms: 1.0 / 48.0,
            ..shape
        },
        1200.0,
    );
    serial.set_filter(FilterType::LowPass2, 1200.0, 2.0);
    let mut series = serial.clone();
    let mut cached = serial.clone();
    for block in 0..22 {
        for voice in [&mut serial, &mut series, &mut cached] {
            match block {
                1 | 8 | 20 => voice.note_off(note),
                2 => {} // 残響だけが続く。
                3 => voice.stop(),
                5 => voice.set_cutoff_amount(0.0),
                6 => voice.set_filter(FilterType::HighPass1, 1200.0, 2.0),
                7 => voice.set_filter(FilterType::BandPass2, 2400.0, 1.0),
                // 固定区間も進んでいたカットオフAHDSRを再び反映する。
                10 => voice.set_cutoff_amount(1200.0),
                // 無変調・消音中に進んだOsc2の位相とOsc3の乱数を変調音で照合する。
                11 | 13 => voice.set_phase_modulation([0.35, 0.25]),
                12 | 14 => {
                    voice.set_phase_modulation([0.0; 2]);
                    voice.set_cutoff_amount(0.0);
                }
                // 変調の再開と同時に再発音し、直前の値からattackを始める。
                15 => {
                    voice.set_cutoff_amount(1200.0);
                    assert!(voice.note_on(note, 0.0, 1.0));
                }
                // 先頭の1サンプルでAttackとReleaseが終わる。音量はRelease後も続く。
                16 => {
                    voice.set_parameters(Waveform::Sine, DEFAULT_ENVELOPE, 1, 0.0, PhaseMode::Keep);
                    voice.set_cutoff_envelope(
                        EnvelopeParameters {
                            attack_ms: 1.0 / 48.0,
                            hold_ms: 1.5,
                            decay_ms: 0.0,
                            sustain: 0.25,
                            release_ms: 1.0 / 48.0,
                        },
                        2400.0,
                    );
                    assert!(voice.note_on(note, 0.0, 1.0));
                }
                17..=19 | 21 => {} // Hold、Sustainへの遷移、Sustain、変調終了後。
                _ => assert!(voice.note_on(note, 0.0, 1.0)),
            }
        }
        let mut a = [[f64::NAN; 2]; 32];
        let mut b = a;
        let mut caches = [CutoffRatioCache::new(); 32];
        series.generate_samples(rate, &gains, &[1.0; 2], &mut a);
        cached.generate_cached_samples(rate, &gains, &[1.0; 2], &mut b, &mut caches);
        let expected: [_; 32] =
            std::array::from_fn(|_| serial.generate_sample(rate, &gains, &[1.0; 2]));
        if block == 10 || block >= 15 {
            let cents = serial.state.cutoff_modulation.0;
            assert_eq!(series.state.cutoff_modulation.0, cents);
            assert_eq!(cached.state.cutoff_modulation.0, cents);
        }
        for output in [a, b] {
            if block == 3 {
                assert_eq!(output, [[0.0; 2]; 32]);
                assert_eq!(output, expected);
                continue;
            }
            let mut energy = 0.0;
            let mut error = 0.0;
            for (sample, reference) in output.into_iter().zip(expected) {
                assert_eq!(sample[0], 0.0);
                energy += reference[1].powi(2);
                error += (sample[1] - reference[1]).powi(2);
            }
            assert!(energy > 0.0 && error <= energy * 1e-8, "block={block}");
        }
    }
}

#[test]
fn shared_cutoff_series_preserves_prepared_and_modulated_audio() {
    for modulation in [0.0, 0.5] {
        for glide in [0.0, 1.0] {
            let mut voices: [Voice; 3] = std::array::from_fn(|i| {
                let mut voice = Voice::default();
                voice.set_parameters(
                    Waveform::Sawtooth,
                    DEFAULT_ENVELOPE,
                    3,
                    25.0,
                    PhaseMode::Zero,
                );
                voice.set_filter(FilterType::LowPass2, 1200.0, 3.0);
                voice.set_cutoff_envelope(DEFAULT_ENVELOPE, 4800.0);
                voice.set_phase_modulation([modulation; 2]);
                voice.set_portamento(glide);
                assert!(voice.note_on(
                    Note {
                        id: i as i32,
                        channel: 0,
                        pitch: 48 + i as i16 * 7
                    },
                    0.0,
                    0.8
                ));
                voice
            });
            let mut reference = voices.clone();
            for pass in 0..12 {
                for length in [0, 1, 7, 31, 32] {
                    let mut caches = [CutoffRatioCache::new(); 32];
                    for i in 0..3 {
                        if pass == 3 && length == 7 {
                            for voice in [&mut voices[i], &mut reference[i]] {
                                assert!(voice.note_on(
                                    Note {
                                        id: i as i32,
                                        channel: 0,
                                        pitch: 60 + i as i16 * 7
                                    },
                                    0.0,
                                    0.6
                                ));
                            }
                        }
                        if pass == 5 && length == 7 {
                            for voice in [&mut voices[i], &mut reference[i]] {
                                voice.set_cutoff_envelope(
                                    DEFAULT_ENVELOPE,
                                    -2400.0 + i as f64 * 800.0,
                                );
                            }
                        }
                        if pass == 8 && length == 7 {
                            for voice in [&mut voices[i], &mut reference[i]] {
                                voice.note_off(Note {
                                    id: i as i32,
                                    channel: 0,
                                    pitch: 60 + i as i16 * 7,
                                });
                            }
                        }
                        let rate = if pass < 6 { 48000.0 } else { 96000.0 };
                        let mut actual = [[0.0; 2]; 32];
                        let mut expected = actual;
                        voices[i].generate_cached_samples(
                            rate,
                            &[[1.0; 2]; 7],
                            &[1.0; 2],
                            &mut actual[..length],
                            &mut caches,
                        );
                        reference[i].generate_samples(
                            rate,
                            &[[1.0; 2]; 7],
                            &[1.0; 2],
                            &mut expected[..length],
                        );
                        assert_eq!(
                            actual.map(|v| v.map(f64::to_bits)),
                            expected.map(|v| v.map(f64::to_bits))
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn shared_cutoff_ratios_preserve_independent_voice_audio() {
    let mut voices: [Voice; 4] = std::array::from_fn(|i| {
        let mut voice = Voice::default();
        voice.set_filter(FilterType::LowPass2, 1200.0, 3.0);
        voice.set_cutoff_envelope(DEFAULT_ENVELOPE, 4800.0);
        assert!(voice.note_on(
            Note {
                id: i as i32,
                channel: 0,
                pitch: 48 + i as i16 * 7
            },
            0.0,
            0.8
        ));
        voice
    });
    let mut reference = voices.clone();
    let mut cache = CutoffRatioCache::new();
    for n in 0..1600 {
        for i in 0..4 {
            if n == 700 + i * 19 {
                let note = Note {
                    id: i as i32,
                    channel: 0,
                    pitch: 48 + i as i16 * 7,
                };
                voices[i].note_off(note);
                reference[i].note_off(note);
            }
            if n == 900 {
                let amount = -2400.0 + i as f64 * 800.0;
                voices[i].set_cutoff_envelope(DEFAULT_ENVELOPE, amount);
                reference[i].set_cutoff_envelope(DEFAULT_ENVELOPE, amount);
            }
            let actual =
                voices[i].generate_cached_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2], &mut cache);
            let expected = reference[i].generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2]);
            assert_eq!(actual.map(f64::to_bits), expected.map(f64::to_bits));
        }
    }
}

#[test]
fn portamento_tracks_cents_retargets_and_starts_silent_notes_immediately() {
    for rate in [44100.0, 48000.0, 96000.0] {
        let mut voice = Voice::default();
        voice.set_parameters(
            Waveform::Sine,
            EnvelopeParameters {
                attack_ms: 0.0,
                hold_ms: 0.0,
                decay_ms: 0.0,
                sustain: 1.0,
                release_ms: 1.0,
            },
            1,
            0.0,
            PhaseMode::Keep,
        );
        voice.set_portamento(10.0);
        voice.set_pitch_ratio(2.0);
        voice.set_oscillator(1, Waveform::Sine, 0.5, 1.0);
        voice.set_oscillator(2, Waveform::Sine, 4.0, 1.0);
        let note = Note {
            id: 1,
            channel: 0,
            pitch: 69,
        };
        let next = Note {
            id: 2,
            pitch: 81,
            ..note
        };
        assert!(voice.note_on(note, 0.0, 1.0));
        assert_eq!(voice.state.note_hz, 440.0);
        voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
        assert!(voice.note_on(next, 0.0, 1.0));
        let count = (rate * 0.01).round() as usize;
        for i in 0..=count {
            let expected = 440.0 * 2.0_f64.powf(i as f64 / count as f64);
            assert!((voice.state.note_hz / expected - 1.0).abs() < 1e-10);
            for (input, ratio) in voice.state.oscillator_inputs.iter().zip([2.0, 1.0, 8.0]) {
                assert!((input.frequency_hz / (expected * ratio) - 1.0).abs() < 1e-10);
            }
            voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
        }
        assert_eq!(voice.state.glide_remaining_ms, 0.0);
        voice.note_off(next);
        assert!(voice.note_on(note, 0.0, 1.0)); // release中からの移行。
        for _ in 0..count / 2 {
            voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
        }
        let current = voice.state.note_hz;
        assert!(voice.note_on(next, 0.0, 1.0));
        assert_eq!(voice.state.note_hz, current);
        voice.set_portamento(0.0);
        assert_eq!(voice.state.note_hz, 880.0);
        voice.set_portamento(10.0);
        voice.note_off(next);
        for _ in 0..count {
            voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
        }
        assert!(voice.note_on(note, 0.0, 1.0));
        assert_eq!(voice.state.note_hz, 440.0);
        assert_eq!(voice.state.glide_remaining_ms, 0.0);
        voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
        voice.stop();
        assert!(voice.note_on(next, 0.0, 1.0));
        assert_eq!(voice.state.note_hz, 880.0);
        assert_eq!(voice.state.glide_remaining_ms, 0.0);
    }
}

#[test]
fn portamento_series_matches_samples_with_unison_modulation_and_filter() {
    for rate in [44100.0, 96000.0] {
        for modulation in [0.0, 0.5] {
            let mut voice = Voice::default();
            voice.set_parameters(
                Waveform::Sawtooth,
                DEFAULT_ENVELOPE,
                7,
                25.0,
                PhaseMode::Zero,
            );
            voice.set_filter(FilterType::LowPass2, 1200.0, 1.0);
            voice.set_phase_modulation([modulation; 2]);
            voice.set_portamento(1.0);
            let note = Note {
                id: 1,
                channel: 0,
                pitch: 69,
            };
            assert!(voice.note_on(note, 0.0, 1.0));
            voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
            assert!(voice.note_on(
                Note {
                    id: 2,
                    pitch: 81,
                    ..note
                },
                0.0,
                1.0
            ));
            let mut reference = voice.clone();
            for length in [1, 3, 32, 65, 512] {
                let mut output = vec![[0.0; 2]; length];
                voice.generate_samples(rate, &[[1.0; 2]; 7], &[1.0; 2], &mut output);
                let mut error = 0.0;
                let mut energy = 0.0;
                for actual in output {
                    let expected = reference.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
                    error += (actual[0] - expected[0]).powi(2);
                    energy += expected[0].powi(2);
                }
                assert!(error <= energy * 1e-8, "{error}/{energy}");
            }
        }
    }
}

#[test]
fn velocity_response_matches_scaled_inputs_in_sample_and_series_paths() {
    let shape = EnvelopeParameters {
        attack_ms: 0.0,
        hold_ms: 0.0,
        decay_ms: 0.0,
        sustain: 1.0,
        release_ms: 1.0,
    };
    let note = Note {
        id: 1,
        channel: 0,
        pitch: 69,
    };
    for rate in [44100.0, 48000.0, 96000.0] {
        for velocity in [0.0_f32, 0.25, 1.0] {
            for amp in [0.0, 0.5, 1.0] {
                for filter in [0.0, 0.5, 1.0] {
                    for amount in [-2400.0, 2400.0] {
                        for depth in [0.0, 0.3] {
                            let mut actual = Voice::default();
                            let mut reference = Voice::default();
                            let amp_gain = (1.0 - amp) + amp * f64::from(velocity);
                            let cutoff_gain = (1.0 - filter) + filter * f64::from(velocity);
                            for voice in [&mut actual, &mut reference] {
                                voice.set_parameters(
                                    Waveform::Sine,
                                    shape,
                                    1,
                                    0.0,
                                    PhaseMode::Zero,
                                );
                                voice.set_filter(FilterType::LowPass2, 0.0, 1.0);
                                voice.set_phase_modulation([depth, depth]);
                            }
                            actual.set_cutoff_envelope(shape, amount);
                            actual.set_velocity_sensitivity([amp, filter]);
                            reference.set_cutoff_envelope(shape, amount * cutoff_gain);
                            assert!(actual.note_on(note, 0.0, velocity));
                            assert!(reference.note_on(note, 0.0, amp_gain as f32));
                            let mut single = actual.clone();
                            for block in 0..4 {
                                if block == 2 {
                                    for voice in [&mut actual, &mut single, &mut reference] {
                                        voice.note_off(note);
                                    }
                                }
                                let mut output = [[0.0; 2]; 65];
                                actual.generate_samples(
                                    rate,
                                    &[[1.0; 2]; 7],
                                    &[1.0; 2],
                                    &mut output,
                                );
                                for sample in output {
                                    let expected =
                                        reference.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
                                    let one =
                                        single.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
                                    for ch in 0..2 {
                                        assert!((sample[ch] - expected[ch]).abs() < 1e-12);
                                        assert!((one[ch] - expected[ch]).abs() < 1e-12);
                                    }
                                    if amp == 1.0 && velocity == 0.0 {
                                        assert_eq!(sample, [0.0; 2]);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn sensitivity_updates_keep_attack_time_and_retrigger_from_current_level() {
    let shape = EnvelopeParameters {
        attack_ms: 4.0,
        hold_ms: 0.0,
        decay_ms: 0.0,
        sustain: 1.0,
        release_ms: 4.0,
    };
    let note = Note {
        id: 1,
        channel: 0,
        pitch: 69,
    };
    let mut voice = Voice::default();
    voice.set_parameters(Waveform::Sine, shape, 1, 0.0, PhaseMode::Zero);
    voice.set_cutoff_envelope(shape, 2400.0);
    voice.note_on(note, 0.0, 0.0);
    voice.generate_sample(1000.0, &[[1.0; 2]; 7], &[1.0; 2]);
    voice.set_velocity_sensitivity([0.0, 1.0]);
    // 1 ms経過したattackを継続する。フィルタAmountだけはゼロになる。
    assert_eq!(voice.state.envelope.generate_sample(), 0.125);
    assert_eq!(voice.state.velocity_cutoff_amount, 0.0);
    for _ in 1..4 {
        voice.generate_sample(1000.0, &[[1.0; 2]; 7], &[1.0; 2]);
    }
    voice.set_velocity_sensitivity([1.0, 0.5]);
    voice.note_on(note, 0.0, 0.5);
    // 現在値0.5から新しい目標0.25へ、attack全4 msを使う。
    for value in [0.5, 0.4375, 0.375, 0.3125, 0.25] {
        assert_eq!(voice.state.envelope.generate_sample(), value);
        voice.generate_sample(1000.0, &[[1.0; 2]; 7], &[1.0; 2]);
    }
    assert_eq!(voice.state.velocity_cutoff_amount, 1800.0);
    voice.note_off(note);
    voice.set_cutoff_envelope(shape, -4800.0);
    assert_eq!(voice.state.velocity_cutoff_amount, -3600.0);
    for _ in 0..5 {
        voice.generate_sample(1000.0, &[[1.0; 2]; 7], &[1.0; 2]);
    }
    assert!(!voice.state.envelope.is_active());
}

fn audio_values(oscillator: &mut Oscillator, input: &OscillatorInput, rate: f64) -> [f64; 7] {
    oscillator.generate_sample(input, rate).values
}

#[test]
fn invalid_series_rate_preserves_voice_state() {
    let mut reference = Voice::default();
    let note = Note {
        id: 1,
        channel: 0,
        pitch: 69,
    };
    reference.set_phase_modulation([0.5, 0.3]);
    reference.note_on(note, 0.0, 1.0);
    for _ in 0..64 {
        reference.generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2]);
    }
    // 独立した初期計算の丸め差を除き、同じ状態から不正入力の影響だけを比較する。
    let mut series = reference.clone();
    for rate in [0.0, -1.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        let mut output = [[7.0; 2]; 33];
        series.generate_samples(rate, &[[1.0; 2]; 7], &[1.0; 2], &mut output);
        assert_eq!(output, [[0.0; 2]; 33]);
    }
    for _ in 0..128 {
        assert_eq!(
            series.generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2]),
            reference.generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2]),
        );
    }
}

#[test]
#[cfg_attr(miri, ignore)] // 全波形・深度のFourier照合は通常のCPUテストで行う。
fn phase_modulation_chain_matches_same_sample_raw_waveforms() {
    for rate in [44100.0, 48000.0, 96000.0] {
        for wave in [
            Waveform::Sine,
            Waveform::Triangle,
            Waveform::Square,
            Waveform::Sawtooth,
        ] {
            for depths in [
                [0.0, 0.0],
                [0.0, 1.0],
                [1.0, 0.0],
                [0.37, 0.61],
                [1.0, 1.0],
                [1.5, 2.0],
                [2.0, 2.0],
            ] {
                let mut voice = Voice::default();
                let shape = EnvelopeParameters {
                    attack_ms: 0.0,
                    hold_ms: 0.0,
                    decay_ms: 0.0,
                    sustain: 1.0,
                    release_ms: 0.0,
                };
                voice.set_parameters(Waveform::Sine, shape, 3, 25.0, PhaseMode::Zero);
                voice.set_filter(FilterType::None, 4800.0, 1.0);
                voice.set_oscillator(1, wave, 2.0, 0.0);
                voice.set_oscillator(2, wave, 0.5, 0.0);
                voice.set_phase_modulation(depths);
                let note = Note {
                    id: 1,
                    channel: 0,
                    pitch: 69,
                };
                voice.note_on(note, 0.0, 1.0);
                let mut carrier = [0.0_f64; 3];
                let mut modulators = [0.0_f64; 2];
                let mut histories = [[0.0; 2]; 4];
                for n in 0..256 {
                    if n == 127 {
                        // Phase=Zeroの再トリガーを全段へ適用する。
                        voice.note_on(note, 0.0, 1.0);
                        carrier.fill(0.0);
                        modulators.fill(0.0);
                    }
                    let m3 = crate::oscillator::reference::raw_sample(
                        wave,
                        modulators[1].rem_euclid(1.0),
                        220.0 / rate,
                    );
                    // Reference uses analytic Fourier antiderivatives, not production tables.
                    let mut smoothed = |slot: usize, wave, q: f64, inc: f64, enabled: bool| {
                        let [b, c] = if n == 0 || n == 127 {
                            [q - inc, q - 2.0 * inc]
                        } else {
                            histories[slot]
                        };
                        histories[slot] = [q, b];
                        if enabled {
                            crate::oscillator::reference::antialiased_sample(wave, [q, b, c], inc)
                        } else {
                            crate::oscillator::reference::raw_sample(wave, q.rem_euclid(1.0), inc)
                        }
                    };
                    let m2 = smoothed(
                        3,
                        wave,
                        modulators[0] + depths[1] * m3,
                        880.0 / rate,
                        depths[1] != 0.0,
                    );
                    let expected = carrier
                        .iter()
                        .zip([-25.0_f64, 0.0, 25.0])
                        .enumerate()
                        .map(|(i, (p, cents))| {
                            smoothed(
                                i,
                                Waveform::Sine,
                                p + depths[0] * m2,
                                440.0 * 2.0_f64.powf(cents / 1200.0) / rate,
                                depths[0] != 0.0,
                            )
                        })
                        .sum::<f64>()
                        * 0.5
                        * std::f64::consts::SQRT_2
                        / 3.0_f64.sqrt();
                    let actual = voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
                    // 2段の位相変調では正弦波LUTの誤差も最大4π倍ずつ増幅される。
                    let tolerance = 7e-5;
                    assert!(
                        (actual[0] - expected).abs() < tolerance,
                        "rate={rate}, wave={wave:?}, depths={depths:?}, n={n}, actual={actual:?}, expected={expected}"
                    );
                    assert_eq!(actual[0], actual[1]);
                    for (p, cents) in carrier.iter_mut().zip([-25.0_f64, 0.0, 25.0]) {
                        *p += 440.0 * 2.0_f64.powf(cents / 1200.0) / rate;
                    }
                    modulators[0] += 880.0 / rate;
                    modulators[1] += 220.0 / rate;
                    assert_eq!(
                        voice.state.oscillator_inputs.map(|i| i.frequency_hz),
                        [440.0, 880.0, 220.0]
                    );
                }
                voice.note_off(note);
                assert_eq!(
                    voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]),
                    [0.0; 2]
                );
            }
        }
    }
}

#[test]
fn square_modulator_retains_amplitude_above_one() {
    for rate in [44100.0, 48000.0, 96000.0] {
        let mut voice = Voice::default();
        let shape = EnvelopeParameters {
            attack_ms: 0.0,
            hold_ms: 0.0,
            decay_ms: 0.0,
            sustain: 1.0,
            release_ms: 0.0,
        };
        voice.set_parameters(Waveform::Sine, shape, 1, 0.0, PhaseMode::Zero);
        voice.set_filter(FilterType::None, 4800.0, 1.0);
        voice.set_oscillator(1, Waveform::Square, 4.0, 0.0);
        voice.set_phase_modulation([2.0, 0.0]);
        voice.note_on(
            Note {
                id: 1,
                channel: 0,
                pitch: 108,
            },
            0.0,
            1.0,
        );
        let frequency = voice.state.oscillator_inputs[0].frequency_hz;
        let (mut carrier, mut modulator, mut max_offset) = (0.0_f64, 0.0_f64, 0.0_f64);
        let mut history = [-frequency / rate, -2.0 * frequency / rate];
        for _ in 0..256 {
            // この音程の矩形波は全レートで基音だけが残り、振幅は4/π。
            let offset =
                2.0 * (4.0 / std::f64::consts::PI) * (std::f64::consts::TAU * modulator).sin();
            let q = carrier + offset;
            let expected = 0.5
                * std::f64::consts::SQRT_2
                * crate::oscillator::reference::antialiased_sample(
                    Waveform::Sine,
                    [q, history[0], history[1]],
                    frequency / rate,
                );
            history = [q, history[0]];
            let actual = voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
            assert!((actual[0] - expected).abs() < 2e-6);
            assert_eq!(actual[0], actual[1]);
            max_offset = max_offset.max(voice.state.oscillator_inputs[0].phase_modulation.abs());
            carrier += frequency / rate;
            modulator = (modulator + frequency * 4.0 / rate).fract();
        }
        assert!(max_offset > 2.5);
    }
}

#[test]
fn three_oscillators_share_envelope_and_phase_and_sum_before_filter() {
    for rate in [44100.0, 48000.0, 96000.0] {
        for tune in [-2400.0, 0.0, 2400.0] {
            let mut voice = Voice::default();
            let shape = EnvelopeParameters {
                attack_ms: 1.0,
                hold_ms: 0.0,
                decay_ms: 1.0,
                sustain: 0.6,
                release_ms: 2.0,
            };
            voice.set_parameters(Waveform::Sine, shape, 1, 0.0, PhaseMode::Zero);
            let ratio = 2.0_f64.powf(tune / 1200.0);
            for (i, r) in [1.0, ratio, 1.0 / ratio].into_iter().enumerate() {
                voice.set_oscillator(i, Waveform::Sine, r, 1.0);
            }
            voice.set_filter(FilterType::LowPass2, 1200.0, 1.0);
            let note = Note {
                id: 1,
                channel: 0,
                pitch: 69,
            };
            assert!(voice.note_on(note, 0.0, 1.0));
            let mut filter = Filter::new();
            let mut phase = [0.0_f64; 3];
            for n in 0..600 {
                if n == 200 {
                    voice.note_off(note);
                }
                let level = crate::envelope::value(
                    &shape,
                    n as f64 * 1000.0 / rate,
                    (n >= 200).then_some(200.0 * 1000.0 / rate),
                    0.0,
                    0.5,
                );
                let sum = phase
                    .iter()
                    .map(|p| std::f64::consts::SQRT_2 * (2.0 * std::f64::consts::PI * p).sin())
                    .sum::<f64>()
                    * level;
                let expected = filter.process_sample(
                    [sum; 2],
                    FilterType::LowPass2,
                    &FilterParameters {
                        cutoff_hz: 880.0,
                        resonance_q: 1.0,
                    },
                    rate,
                );
                let actual = voice.generate_sample(rate, &[[1.0; 2]; 7], &[1.0; 2]);
                assert!(
                    (actual[0] - expected[0]).abs() < 6e-7,
                    "rate={rate}, tune={tune}, n={n}"
                );
                assert_eq!(actual[0], actual[1]);
                for (p, r) in phase.iter_mut().zip([1.0, ratio, 1.0 / ratio]) {
                    *p = (*p + 440.0 * r / rate).rem_euclid(1.0);
                }
            }
            assert_eq!(
                voice.state.oscillator_inputs.map(|i| i.phase_mode),
                [PhaseMode::Zero; 3]
            );
        }
    }
}

#[test]
fn muted_oscillators_keep_phase_and_tune_changes_do_not_restart_it() {
    let mut muted = Voice::default();
    let mut reference = Voice::default();
    let shape = EnvelopeParameters {
        attack_ms: 0.0,
        hold_ms: 0.0,
        decay_ms: 0.0,
        sustain: 1.0,
        release_ms: 0.0,
    };
    let note = Note {
        id: 1,
        channel: 0,
        pitch: 69,
    };
    for voice in [&mut muted, &mut reference] {
        voice.set_filter(FilterType::None, 4800.0, 1.0);
        voice.set_parameters(Waveform::Sine, shape, 7, 25.0, PhaseMode::Keep);
        voice.set_oscillator(0, Waveform::Sine, 1.0, 0.0);
        voice.set_oscillator(1, Waveform::Sine, 2.0, 1.0);
        voice.set_oscillator(2, Waveform::Triangle, 0.5, 0.5);
        voice.note_on(note, 0.0, 1.0);
    }
    muted.set_oscillator(1, Waveform::Sine, 2.0, 0.0);
    muted.set_oscillator(2, Waveform::Triangle, 0.5, 0.0);
    for n in 0..128 {
        if n == 64 {
            muted.set_oscillator(1, Waveform::Sine, 2.0, 1.0);
            muted.set_oscillator(2, Waveform::Triangle, 0.5, 0.5);
        }
        if n == 96 {
            for voice in [&mut muted, &mut reference] {
                voice.set_oscillator(1, Waveform::Sine, 4.0, 1.0);
            }
        }
        let actual =
            muted.generate_sample(48000.0, &[[1.0; 2]; 7], &[0.0, std::f64::consts::SQRT_2]);
        let expected =
            reference.generate_sample(48000.0, &[[1.0; 2]; 7], &[0.0, std::f64::consts::SQRT_2]);
        if n < 64 {
            assert_eq!(actual, [0.0; 2]);
        } else {
            assert_eq!(actual, expected);
        }
        assert_eq!(actual[0], 0.0); // Osc2/3はOsc1のWidthではなく共通Panに従う。
    }
    assert_eq!(muted.state.oscillator_inputs[1].unison_voices, 1);
    assert_eq!(muted.state.oscillator_inputs[2].detune_cents, 0.0);
    muted.stop();
    assert_eq!(
        muted.generate_sample(48000.0, &[[1.0; 2]; 7], &[1.0; 2]),
        [0.0; 2]
    );
}

#[test]
fn enabling_filter_uses_the_envelope_advanced_during_bypass() {
    let mut bypassed = Voice::default();
    let mut reference = Voice::default();
    let note = Note {
        id: 1,
        channel: 0,
        pitch: 69,
    };
    bypassed.set_filter(FilterType::None, 1200.0, 2.0);
    reference.set_filter(FilterType::LowPass2, 1200.0, 2.0);
    for voice in [&mut bypassed, &mut reference] {
        voice.set_cutoff_envelope(DEFAULT_ENVELOPE, 2400.0);
        voice.note_on(note, 0.0, 1.0);
    }
    for n in 0..96 {
        if n == 32 {
            bypassed.note_off(note);
            reference.note_off(note);
        }
        if n == 48 {
            bypassed.note_on(note, 0.0, 1.0);
            reference.note_on(note, 0.0, 1.0);
        }
        bypassed.generate_sample(48000.0, &[[1.0; 2]; 7], &[1.0; 2]);
        reference.generate_sample(48000.0, &[[1.0; 2]; 7], &[1.0; 2]);
    }
    // 有効中に進めた参照側も、バイパス解除時と同じ無履歴から比較する。
    reference.state.filter.reset();
    bypassed.set_filter(FilterType::LowPass2, 1200.0, 2.0);
    for _ in 0..128 {
        assert_eq!(
            bypassed.generate_sample(48000.0, &[[1.0; 2]; 7], &[1.0; 2])[0],
            reference.generate_sample(48000.0, &[[1.0; 2]; 7], &[1.0; 2])[0]
        );
    }
}

#[test]
fn cutoff_envelope_modulates_cents_and_retriggers_from_its_current_value() {
    let shape = EnvelopeParameters {
        attack_ms: 4.0,
        hold_ms: 2.0,
        decay_ms: 4.0,
        sustain: 0.25,
        release_ms: 4.0,
    };
    let levels = [
        0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0, 0.8125, 0.625, 0.46875, 0.3125, 0.484375, 0.65625,
        0.828125, 1.0, 1.0, 1.0, 0.8125, 0.625, 0.4375, 0.328125, 0.21875, 0.109375, 0.0,
    ];
    for kind in parameters::FILTER_TYPES {
        for amount in [-4800.0, 0.0, 4800.0] {
            let mut voice = Voice::default();
            voice.state.envelope_parameters = EnvelopeParameters {
                attack_ms: 0.0,
                hold_ms: 0.0,
                decay_ms: 0.0,
                sustain: 1.0,
                release_ms: 0.0,
            };
            voice.set_filter(kind, -1200.0, 1.0);
            voice.set_cutoff_envelope(shape, amount);
            let mut oscillator = Oscillator::default();
            let mut filter = Filter::new();
            for (n, level) in levels.into_iter().enumerate() {
                let note = Note {
                    id: 1,
                    channel: 0,
                    pitch: 57,
                };
                if n == 0 || n == 10 {
                    assert!(voice.note_on(note, 0.0, if n == 0 { 1.0 } else { 0.5 }));
                }
                if n == 8 || n == 19 {
                    voice.note_off(note);
                }
                let mut input = voice.state.oscillator_inputs[0];
                input.active = voice.state.gate;
                let expected = filter.process_sample(
                    volume::process_sample(
                        &audio_values(&mut oscillator, &input, 1000.0)[..input.rendered_voices()],
                        &[[1.0; 2]; 7],
                        voice.state.amplitude
                            * volume::gain(input.waveform, input.rendered_voices(), 1.0),
                    ),
                    kind,
                    &FilterParameters {
                        cutoff_hz: 220.0 * 2.0_f64.powf((-1200.0 + amount * level) / 1200.0),
                        resonance_q: 1.0,
                    },
                    1000.0,
                )[0];
                assert!(
                    (voice.generate_sample(1000.0, &[[1.0; 2]; 7], &[1.0; 2])[0] - expected).abs()
                        < 1e-12,
                    "sample={n}, amount={amount}, type={kind:?}"
                );
            }
            voice.stop();
            assert_eq!(
                voice.generate_sample(1000.0, &[[1.0; 2]; 7], &[1.0; 2])[0],
                0.0
            );
            assert_eq!(voice.state.cutoff_modulation.0, 0.0);
        }
    }
}

#[test]
fn cutoff_tracks_note_tuning_and_filters_after_unison() {
    for filter_type in parameters::FILTER_TYPES {
        for cents in [-2400.0, 1200.0, 9600.0] {
            let mut voice = Voice::default();
            voice.set_parameters(
                Waveform::Sawtooth,
                EnvelopeParameters {
                    attack_ms: 0.0,
                    hold_ms: 0.0,
                    decay_ms: 0.0,
                    sustain: 1.0,
                    release_ms: 0.0,
                },
                3,
                37.0,
                PhaseMode::Keep,
            );
            voice.set_filter(filter_type, cents, 2.0);
            assert!(voice.note_on(
                Note {
                    id: 1,
                    channel: 0,
                    pitch: 69
                },
                100.0,
                1.0
            ));
            let mut input = voice.state.oscillator_inputs[0];
            input.active = true;
            let mut oscillator = Oscillator::default();
            let mut reference = Filter::new();
            let settings = FilterParameters {
                cutoff_hz: 440.0 * 2.0_f64.powf(100.0 / 1200.0) * 2.0_f64.powf(cents / 1200.0),
                resonance_q: 2.0,
            };
            for _ in 0..64 {
                let expected = reference.process_sample(
                    volume::process_sample(
                        &audio_values(&mut oscillator, &input, 48_000.0)[..input.rendered_voices()],
                        &[[1.0; 2]; 7],
                        voice.state.amplitude
                            * volume::gain(input.waveform, input.rendered_voices(), 1.0),
                    ),
                    filter_type,
                    &settings,
                    48_000.0,
                )[0];
                assert!(
                    (voice.generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2])[0] - expected)
                        .abs()
                        < 1e-12
                );
            }
            voice.note_off(Note {
                id: 1,
                channel: 0,
                pitch: 69,
            });
            input.active = false;
            for _ in 0..16 {
                let expected = reference.process_sample(
                    volume::process_sample(
                        &audio_values(&mut oscillator, &input, 48_000.0)[..input.rendered_voices()],
                        &[[1.0; 2]; 7],
                        voice.state.amplitude
                            * volume::gain(input.waveform, input.rendered_voices(), 1.0),
                    ),
                    filter_type,
                    &settings,
                    48_000.0,
                )[0];
                assert!(
                    (voice.generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2])[0] - expected)
                        .abs()
                        < 1e-12
                );
            }
            voice.stop();
            assert_eq!(
                voice.generate_sample(48_000.0, &[[1.0; 2]; 7], &[1.0; 2])[0],
                0.0
            );
        }
    }
}
