// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::distortion::Distortion;

fn settings() -> [f64; parameters::COUNT] {
    let mut p = parameters::sine_preset();
    for (i, v) in [
        (0, 3.0),
        (6, 7.0),
        (7, 25.0),
        (8, 4.0),
        (9, 2.0),
        (10, 1200.0),
        (12, 1.0),
        (42, 4.0),
        (31, 0.0),
        (32, 12.0),
    ] {
        p[i] = parameters::to_normalized(i, v);
    }
    p
}
#[test]
#[cfg_attr(miri, ignore)] // Gain/Mixの数値総当たりは実CPUで照合する。
fn adaa2_keeps_dry_exact_and_mixes_at_the_output_time() {
    for clipper in [0.0, 1.0] {
        let mut mixed = Synthesizer::new();
        let mut wet = Synthesizer::new();
        let mut dry = Synthesizer::new();
        let mut p = settings();
        p[31] = parameters::to_normalized(31, clipper);
        for synth in [&mut mixed, &mut wet, &mut dry] {
            synth.set_parameters(&p);
            for id in 0..4 {
                synth.note_on(
                    Note {
                        id,
                        channel: 0,
                        pitch: 48 + id as i16 * 7,
                    },
                    0.0,
                    1.0,
                );
            }
        }
        let mut bypass = p;
        bypass[42] = 0.0;
        dry.set_parameters(&bypass);
        let mut mixes = std::collections::VecDeque::from(vec![0.0; mixed.latency_samples() - 1]);
        for n in 0..500 {
            // Gainの段差・ランプ、Mixの急変。Mixは遅延前の値を使わない。
            p[32] = (n % 71) as f64 / 70.0;
            wet.set_parameters(&p);
            let mix = if n % 17 < 8 {
                0.0
            } else {
                (n % 31) as f64 / 30.0
            };
            let mut m = p;
            m[33] = mix;
            mixed.set_parameters(&m);
            let dry_sample = dry.generate_sample();
            let wet_sample = wet.generate_sample();
            let actual = mixed.generate_sample();
            mixes.push_back(mix);
            let mix = mixes.pop_front().unwrap();
            for ch in 0..2 {
                let expected = dry_sample[ch] * (1.0 - mix) + wet_sample[ch] * mix;
                assert_eq!(actual[ch], expected);
                assert!(actual[ch].is_finite());
            }
        }
        mixed.stop();
        for _ in 0..150 {
            assert_eq!(mixed.generate_sample(), [0.0; 2]);
        }
    }
}
#[test]
fn native_output_has_fixed_latency_and_stop_clears_history() {
    let mut synth = Synthesizer::new();
    let mut native = Synthesizer::new();
    let mut p = settings();
    p[42] = 0.0;
    synth.set_parameters(&p);
    native.set_parameters(&p);
    let mut expected = std::collections::VecDeque::from(vec![[0.0; 2]; synth.latency_samples()]);
    for n in 0..600 {
        for s in [&mut synth, &mut native] {
            if n == 0 || n == 7 {
                s.note_on(
                    Note {
                        id: n,
                        channel: 0,
                        pitch: 60 + n as i16,
                    },
                    0.0,
                    1.0,
                );
            }
            if n == 60 {
                s.note_off(Note {
                    id: 0,
                    channel: 0,
                    pitch: 60,
                });
            }
        }
        expected.push_back(native.mix_sample());
        assert_eq!(synth.generate_sample(), expected.pop_front().unwrap());
    }
    synth.stop();
    for _ in 0..150 {
        assert_eq!(synth.generate_sample(), [0.0; 2]);
    }
}
#[test]
fn shared_distortion_follows_voice_sum_and_precedes_eq_and_master() {
    for clipper in [0.0, 1.0] {
        let mut synth = Synthesizer::new();
        let mut p = settings();
        p[31] = parameters::to_normalized(31, clipper);
        for (index, value) in [
            (13, -6.0),
            (20, 70.0),
            (21, 25.0),
            (33, 40.0),
            (34, 1.0),
            (36, 6.0),
            (38, -3.0),
            (41, 4.0),
        ] {
            p[index] = parameters::to_normalized(index, value);
        }
        synth.set_parameters(&p);
        let settings = parameters::distortion(&p, 0);
        let mut distortion = Distortion::new();
        let mut eq = Eq::new(44100.0, parameters::eq(&p));
        let gain = 10.0_f64.powf(parameters::to_plain(13, p[13]) / 20.0);
        let mut previous_dry = [0.0; 2];
        let mut padding = std::collections::VecDeque::from([[0.0; 2]; 2]);
        let mut limiter_delay = std::collections::VecDeque::from(vec![
            [0.0; 2];
            synth.latency_samples()
                - crate::effects::LATENCY
        ]);
        let mut error_energy = 0.0;
        let mut signal_energy = 0.0;
        let mut references: [Synthesizer; 4] = std::array::from_fn(|_| {
            let mut s = Synthesizer::new();
            let mut p = p;
            p[8] = 0.0;
            s.set_parameters(&p);
            s
        });
        for (i, s) in references.iter_mut().enumerate() {
            let note = Note {
                id: i as i32,
                channel: 0,
                pitch: 60 + i as i16,
            };
            s.note_on(note, 0.0, 1.0);
            synth.note_on(note, 0.0, 1.0);
        }
        for n in 0..800 {
            if n == 80 {
                let note = Note {
                    id: 1,
                    channel: 0,
                    pitch: 61,
                };
                synth.note_off(note);
                references[1].note_off(note);
            }
            if n == 100 {
                p[8] = 0.0;
                synth.set_parameters(&p);
                for reference in &mut references[1..] {
                    reference.stop();
                }
            }
            if n == 150 {
                p[8] = parameters::to_normalized(8, 4.0);
                synth.set_parameters(&p);
                for (i, reference) in references.iter_mut().enumerate() {
                    let note = Note {
                        id: 10 + i as i32,
                        channel: 0,
                        pitch: 48 + i as i16 * 7,
                    };
                    synth.note_on(note, 0.0, 0.8);
                    reference.note_on(note, 0.0, 0.8);
                }
            }
            // 独立した4音のSVF出力を合成し、共有履歴はPolyphony変更時も継続する。
            let dry = references
                .iter_mut()
                .map(|s| s.mix_sample())
                .fold([0.0; 2], |sum, x| [sum[0] + x[0], sum[1] + x[1]]);
            let wet = distortion.process_sample(dry, &settings);
            let mixed = std::array::from_fn(|ch| {
                previous_dry[ch] * (1.0 - settings.mix) + wet[ch] * settings.mix
            });
            previous_dry = dry;
            padding.push_back(mixed);
            limiter_delay.push_back(eq.process_sample(padding.pop_front().unwrap()));
            let expected = limiter_delay
                .pop_front()
                .unwrap()
                .map(|sample| sample * gain);
            let actual = synth.generate_sample();
            for ch in 0..2 {
                error_energy += (actual[ch] - expected[ch]).powi(2);
                signal_energy += expected[ch].powi(2);
            }
        }
        assert!(signal_energy > 0.0);
        assert!(error_energy / signal_energy < 1e-8);
    }
}
#[test]
fn live_switch_preserves_note_time_and_converges_to_the_requested_clipper() {
    for rate in [44100.0, 48000.0, 96000.0] {
        let mut synth = Synthesizer::new();
        synth.set_sample_rate(rate);
        let mut p = settings();
        synth.set_parameters(&p);
        synth.note_on(
            Note {
                id: 1,
                channel: 0,
                pitch: 69,
            },
            0.0,
            1.0,
        );
        let delay = synth.latency_samples() - crate::effects::LATENCY;
        for target in [1.0, 0.0] {
            for _ in 0..200 + delay {
                synth.generate_sample();
            }
            p[31] = parameters::to_normalized(31, target);
            synth.set_parameters(&p);
            for n in 0..66 + delay {
                let out = synth.generate_sample();
                assert!(out.into_iter().all(f64::is_finite));
                if (34 + delay..36 + delay).contains(&n) {
                    assert_eq!(out, [0.0; 2]);
                }
                assert_eq!(synth.active_voice_count(), 1);
            }
        }
    }
}
#[test]
fn clipper_switches_do_not_fade_or_reset_dry() {
    let mut synth = Synthesizer::new();
    let mut reference = Synthesizer::new();
    let mut p = settings();
    p[33] = 0.0;
    synth.set_parameters(&p);
    let mut bypass = p;
    bypass[42] = 0.0;
    reference.set_parameters(&bypass);
    for s in [&mut synth, &mut reference] {
        s.note_on(
            Note {
                id: 1,
                channel: 0,
                pitch: 69,
            },
            0.0,
            1.0,
        );
    }
    // MiriでもSoft/Hardの切替と66サンプルの遷移を通す。
    for n in 0..if cfg!(miri) { 1200 } else { 3000 } {
        if n % 300 == 0 {
            p[31] = ((n / 300) % 2) as f64;
            synth.set_parameters(&p);
        }
        assert_eq!(synth.generate_sample(), reference.generate_sample());
    }
}
