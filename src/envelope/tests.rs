// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const PARAMETERS: EnvelopeParameters = EnvelopeParameters {
    attack_ms: 100.0,
    hold_ms: 50.0,
    decay_ms: 200.0,
    sustain: 0.4,
    release_ms: 100.0,
};

fn assert_value(parameters: &EnvelopeParameters, time: f64, off: Option<f64>, expected: f64) {
    let actual = value(parameters, time, off, 0.0, 1.0);
    assert!(
        (actual - expected).abs() < 1e-12,
        "time={time}, off={off:?}: {actual} != {expected}"
    );
}

#[test]
fn fractional_sample_rate_preserves_zero_decay_boundary() {
    let rate = 44100.5;
    let parameters = EnvelopeParameters {
        attack_ms: 100.0 * 1000.0 / rate,
        hold_ms: 0.0,
        decay_ms: 0.0,
        sustain: 0.31,
        release_ms: 0.0,
    };
    let mut envelope = Envelope::new();
    envelope.set_input(&parameters, rate, 0.7);
    envelope.note_on();
    for sample in 0..104 {
        let actual = envelope.generate_sample();
        let expected = value(
            &parameters,
            f64::from(sample) / rate * 1000.0,
            None,
            0.0,
            0.7,
        );
        assert!(
            (actual - expected).abs() < 1e-12,
            "sample={sample}: {actual} != {expected}"
        );
        envelope.update_sample();
    }
}

#[test]
fn linear_stages_and_boundaries() {
    for (time, expected) in [
        (0.0, 0.0),
        (25.0, 0.25),
        (50.0, 0.5),
        (100.0, 1.0),
        (125.0, 1.0),
        (150.0, 1.0),
        (200.0, 0.85),
        (250.0, 0.7),
        (350.0, 0.4),
        (10000.0, 0.4),
    ] {
        assert_value(&PARAMETERS, time, None, expected);
        assert_value(&PARAMETERS, time, Some(20000.0), expected);
    }
}

#[test]
fn note_off_releases_from_each_stage_without_jumping() {
    for (off, level) in [
        (0.0, 0.0),
        (50.0, 0.5),
        (100.0, 1.0),
        (125.0, 1.0),
        (150.0, 1.0),
        (250.0, 0.7),
        (350.0, 0.4),
        (1000.0, 0.4),
    ] {
        for (delta, factor) in [
            (0.0, 1.0),
            (25.0, 0.75),
            (50.0, 0.5),
            (100.0, 0.0),
            (10000.0, 0.0),
        ] {
            assert_value(&PARAMETERS, off + delta, Some(off), level * factor);
        }
    }
}

#[test]
fn parameter_endpoints_and_zero_hold() {
    for duration in [1.0, 10000.0] {
        for hold_ms in [0.0, 10000.0] {
            for sustain in [0.0, 1.0] {
                let p = EnvelopeParameters {
                    attack_ms: duration,
                    hold_ms,
                    decay_ms: duration,
                    sustain,
                    release_ms: duration,
                };
                assert!(p.is_valid());
                assert_value(&p, duration / 2.0, None, 0.5);
                assert_value(&p, duration + hold_ms, None, 1.0);
                assert_value(&p, duration * 1.5 + hold_ms, None, (1.0 + sustain) / 2.0);
                let off = duration * 2.0 + hold_ms;
                assert_value(&p, off, None, sustain);
                assert_value(&p, off + duration / 2.0, Some(off), sustain / 2.0);
                assert_value(&p, off + duration, Some(off), 0.0);
            }
        }
    }
}

#[test]
fn retrigger_uses_full_attack_time_and_zero_stages_finish_immediately() {
    for (start, peak) in [(0.0, 1.0), (0.4, 1.0), (1.0, 1.0), (0.8, 0.2), (0.5, 0.0)] {
        assert_eq!(value(&PARAMETERS, 0.0, None, start, peak), start);
        assert!((value(&PARAMETERS, 50.0, None, start, peak) - (start + peak) / 2.0).abs() < 1e-12);
        assert_eq!(value(&PARAMETERS, 100.0, None, start, peak), peak);
        assert!(
            (value(&PARAMETERS, 100.0, Some(50.0), start, peak) - (start + peak) / 4.0).abs()
                < 1e-12
        );
    }
    let mut p = EnvelopeParameters {
        attack_ms: 0.0,
        ..PARAMETERS
    };
    assert!(p.is_valid());
    assert_eq!(value(&p, 0.0, None, 0.2, 1.0), 1.0);
    p.hold_ms = 0.0;
    p.decay_ms = 0.0;
    assert_eq!(value(&p, 0.0, None, 0.2, 1.0), p.sustain);
    p.release_ms = 0.0;
    assert_eq!(value(&p, 50.0, Some(50.0), 0.2, 1.0), 0.0);
    for invalid in [-1.0, 1.1, f64::NAN, f64::INFINITY] {
        assert_eq!(value(&p, 0.0, None, invalid, 1.0), 0.0);
        assert_eq!(value(&p, 0.0, None, 0.0, invalid), 0.0);
    }
}

#[test]
fn invalid_parameters_and_times_return_zero() {
    for invalid in [-1.0, 10000.1, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for p in [
            EnvelopeParameters {
                attack_ms: invalid,
                ..PARAMETERS
            },
            EnvelopeParameters {
                hold_ms: invalid,
                ..PARAMETERS
            },
            EnvelopeParameters {
                decay_ms: invalid,
                ..PARAMETERS
            },
            EnvelopeParameters {
                release_ms: invalid,
                ..PARAMETERS
            },
        ] {
            assert!(!p.is_valid());
            assert_eq!(value(&p, 50.0, None, 0.0, 1.0), 0.0);
        }
    }
    for sustain in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
        let p = EnvelopeParameters {
            sustain,
            ..PARAMETERS
        };
        assert!(!p.is_valid());
        assert_eq!(value(&p, 50.0, None, 0.0, 1.0), 0.0);
    }
    for time in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(value(&PARAMETERS, time, None, 0.0, 1.0), 0.0);
        assert_eq!(value(&PARAMETERS, 50.0, Some(time), 0.0, 1.0), 0.0);
    }
    assert_eq!(
        value(&PARAMETERS, f64::MAX, None, 0.0, 1.0),
        PARAMETERS.sustain
    );
    assert_eq!(value(&PARAMETERS, f64::MAX, Some(50.0), 0.0, 1.0), 0.0);
}

#[test]
fn signed_zero_and_subnormal_durations_have_exact_boundaries() {
    for zero in [0.0, -0.0] {
        let p = EnvelopeParameters {
            attack_ms: zero,
            hold_ms: zero,
            decay_ms: zero,
            sustain: 0.25,
            release_ms: zero,
        };
        for time in [0.0, 1.0] {
            assert_eq!(value(&p, time, None, 0.5, 1.0), 0.25);
            assert_eq!(value(&p, time, Some(0.0), 0.5, 1.0), 0.0);
        }
    }
    let p = EnvelopeParameters {
        attack_ms: f64::from_bits(1),
        ..PARAMETERS
    };
    assert_eq!(value(&p, 0.0, None, 0.25, 1.0), 0.25);
    assert_eq!(value(&p, p.attack_ms, None, 0.25, 1.0), 1.0);
}

#[test]
fn tiny_positive_decay_does_not_hold_the_peak_past_the_boundary() {
    for rate in [1000.0, 44_100.0, 48_000.0, 96_000.0] {
        for decay_ms in [f64::from_bits(1), 1e-14] {
            let p = EnvelopeParameters {
                decay_ms,
                ..PARAMETERS
            };
            let mut envelope = Envelope::new();
            envelope.set_input(&p, rate, 1.0);
            envelope.note_on();
            for sample in 0..(rate as u32 / 5) {
                let time = f64::from(sample) / rate * 1000.0;
                let actual = envelope.generate_sample();
                assert!((actual - value(&p, time, None, 0.0, 1.0)).abs() < 1e-11);
                envelope.update_sample();
            }
        }
    }
}

#[test]
fn linear_updates_follow_exact_formula_across_fractional_boundaries() {
    for rate in [44_100.0, 96_000.0] {
        for off in [0, 81, 6789] {
            let p = EnvelopeParameters {
                attack_ms: 10.125,
                hold_ms: 2.0625,
                decay_ms: 19.125,
                sustain: 0.3,
                release_ms: 43.333,
            };
            let mut envelope = Envelope::new();
            envelope.set_input(&p, rate, 0.8);
            envelope.note_on();
            for sample in 0..12_000 {
                let time = f64::from(sample) / rate * 1000.0;
                let off_ms = (sample >= off).then_some(f64::from(off) / rate * 1000.0);
                let expected = value(&p, time, off_ms, 0.0, 0.8);
                if sample == off {
                    envelope.note_off();
                }
                let actual = envelope.generate_sample();
                assert!((actual - expected).abs() < 1e-11);
                envelope.update_sample();
            }
        }
    }
}

#[test]
fn advancing_without_output_preserves_segment_boundaries_and_release() {
    for rate in [1000.0, 1000.5] {
        let mut serial = Envelope::new();
        serial.set_input(&PARAMETERS, rate, 1.0);
        serial.note_on();
        let mut batched = serial;
        // 33サンプルずつ進めると100msの段境界の直前にも止まる。
        for block in 0..17 {
            if block == 12 {
                serial.note_off();
                batched.note_off();
            }
            batched.advance_samples(33);
            for _ in 0..33 {
                serial.generate_sample();
                serial.update_sample();
            }
            assert_eq!(batched.state.current_value, serial.state.current_value);
            assert_eq!(batched.state.elapsed_samples, serial.state.elapsed_samples);
            assert_eq!(batched.state.remaining, serial.state.remaining);
            assert_eq!(batched.is_active(), serial.is_active());
        }
    }
}

#[test]
fn simultaneous_stop_and_note_order_preserves_attack_and_release() {
    for reset_first in [false, true] {
        let mut envelope = Envelope::new();
        envelope.set_input(&PARAMETERS, 1000.0, 1.0);
        if reset_first {
            envelope.stop();
            envelope.note_on();
        } else {
            envelope.note_on();
            envelope.stop();
        }
        assert_eq!(envelope.generate_sample(), 0.0);
        assert_eq!(envelope.is_active(), reset_first);
        envelope.update_sample();
        assert_eq!(
            envelope.generate_sample(),
            if reset_first { 0.01 } else { 0.0 }
        );
    }
    let mut envelope = Envelope::new();
    let parameters = EnvelopeParameters {
        attack_ms: 0.0,
        ..PARAMETERS
    };
    envelope.set_input(&parameters, 1000.0, 1.0);
    envelope.note_on();
    envelope.note_off();
    assert_eq!(envelope.generate_sample(), 1.0);
    envelope.update_sample();
    assert_eq!(envelope.generate_sample(), 0.99);
    let mut unchanged = envelope;
    envelope.note_off();
    assert_eq!(envelope.generate_sample(), unchanged.generate_sample());
}

#[test]
fn cached_value_tracks_parameters_rate_peak_and_note_boundaries() {
    let mut envelope = Envelope::new();
    let mut p = EnvelopeParameters {
        attack_ms: 10.0,
        hold_ms: 0.0,
        decay_ms: 10.0,
        sustain: 0.5,
        release_ms: 10.0,
    };
    assert!(envelope.set_input(&p, 1000.0, 1.0));
    envelope.note_on();
    assert_eq!(envelope.generate_sample(), 0.0);
    envelope.update_sample();
    assert_eq!(envelope.generate_sample(), 0.1);
    p.attack_ms = 20.0;
    envelope.set_input(&p, 1000.0, 1.0);
    assert_eq!(envelope.generate_sample(), 0.05);
    envelope.update_sample();
    envelope.set_input(&p, 1000.0, 0.5);
    assert_eq!(envelope.generate_sample(), 0.05);
    envelope.set_input(&p, 2000.0, 0.5);
    assert_eq!(envelope.generate_sample(), 0.025);
    let invalid = EnvelopeParameters {
        attack_ms: f64::NAN,
        ..p
    };
    assert!(!envelope.set_input(&invalid, 2000.0, 0.5));
    assert_eq!(envelope.generate_sample(), 0.0);
    envelope.note_off();
    envelope.set_input(&p, 2000.0, 0.5);
    assert_eq!(envelope.generate_sample(), 0.025);
    envelope.update_sample();
    let released = envelope.generate_sample();
    assert!((released - 0.02375).abs() < 1e-15);
    envelope.set_input(&p, 2000.0, 0.75);
    envelope.note_on();
    assert_eq!(envelope.generate_sample(), released);
    envelope.update_sample();
    let expected = released * 0.975 + 0.75 * 0.025;
    assert!((envelope.generate_sample() - expected).abs() < 1e-15);
    envelope.stop();
    assert_eq!(envelope.generate_sample(), 0.0);
    assert!(!envelope.is_active());
}
