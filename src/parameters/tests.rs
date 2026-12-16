// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! パラメーターの単位変換、初期値、変更判定のテスト。

use super::*;

#[test]
fn voice_automation_is_detected_alongside_master_effects_and_eq() {
    let mut post = automation::AutomationMask::default();
    for i in [13, 108]
        .into_iter()
        .chain(34..=41)
        .chain(EFFECT_SLOTS.into_iter().flatten())
    {
        post[i / 64] |= 1 << (i % 64);
    }
    assert!(!ParameterChanges::automation_affects_voices(post));
    for i in 0..HOST_COUNT {
        let mut mixed = post;
        mixed[i / 64] |= 1 << (i % 64);
        assert_eq!(
            ParameterChanges::automation_affects_voices(mixed),
            mixed != post,
            "index={i}"
        );
    }
}

#[test]
fn effect_fields_use_the_same_conversion_in_every_slot() {
    for indices in &EFFECT_SLOTS[1..] {
        for (&first, &other) in EFFECT_SLOTS[0].iter().zip(indices) {
            assert_eq!(control_kind(first), control_kind(other));
            for step in 0..=100 {
                let value = f64::from(step) / 100.0;
                assert_eq!(to_plain(first, value), to_plain(other, value));
            }
        }
    }
}

#[test]
fn change_mask_preserves_float_comparison_and_range_membership() {
    let mut values = [0.0; COUNT];
    let mut previous = values;
    for index in 0..COUNT {
        for (a, b) in [
            (0.0, -0.0),
            (0.0, 0.5),
            (0.5, 0.5),
            (f64::NAN, f64::NAN),
            (f64::INFINITY, f64::INFINITY),
            (-0.5, 0.5),
        ] {
            values[index] = a;
            previous[index] = b;
            let changes = ParameterChanges::new(&values, &previous);
            let mut candidates = [0; COUNT.div_ceil(64)];
            candidates[index / 64] = 1 << (index % 64);
            let selected = ParameterChanges::from_candidates(&values, &previous, candidates);
            assert_eq!(changes.words(), selected.words());
            for position in 0..COUNT {
                assert_eq!(changes.contains(position), index == position && a != b);
            }
            if cfg!(miri) {
                // Miriでは全SIMD laneの読出しを上で検査し、全範囲の総当たりは通常テストで行う。
                assert_eq!(changes.any(0, COUNT), a != b);
                continue;
            }
            for first in 0..COUNT {
                for end in first + 1..=COUNT {
                    assert_eq!(
                        changes.any(first, end),
                        (first..end).contains(&index) && a != b
                    );
                }
            }
        }
        values[index] = 0.0;
        previous[index] = 0.0;
    }
}

#[test]
fn knob_values_increase_and_round_trip_with_exact_defaults() {
    for (index, value) in defaults().into_iter().enumerate() {
        if !choices(index).is_empty() {
            continue;
        }
        let plain = to_plain(index, value);
        let displayed = tick_to_plain(index, to_tick(index, value));
        assert!(
            plain == displayed || (plain - displayed).abs() < plain.abs().max(1.0) * 1e-12,
            "default {index}: {plain} -> {displayed}"
        );
        let mut previous = f64::NEG_INFINITY;
        for tick in 0..=max_tick(index) {
            let plain = tick_to_plain(index, tick);
            assert!(tick == 0 || plain > previous, "order {index}: {tick}");
            assert_eq!(
                to_tick(index, to_normalized(index, plain)),
                tick,
                "round trip {index}"
            );
            previous = plain;
        }
    }
}

#[test]
fn logarithmic_knobs_select_meaningful_values_and_round_host_updates() {
    for (index, values) in [
        (
            35,
            &[
                20.0, 50.0, 100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 5000.0, 10000.0,
                20000.0,
            ][..],
        ),
        (39, &[0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0][..]),
        (63, &[0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0][..]),
        (
            64,
            &[500.0, 1000.0, 2000.0, 5000.0, 6000.0, 10000.0, 20000.0][..],
        ),
        (93, &[100.0, 200.0, 500.0, 1000.0, 2000.0, 4000.0][..]),
    ] {
        for &plain in values {
            let tick = to_tick(index, to_normalized(index, plain));
            assert_eq!(tick_to_plain(index, tick), plain);
        }
        // ホストから届く連続値は対数軸上で最も近い整数tickへ表示する。
        for tick in 0..max_tick(index) {
            let low = tick_to_plain(index, tick);
            let high = tick_to_plain(index, tick + 1);
            for (fraction, expected) in [(0.49, tick), (0.51, tick + 1)] {
                let plain = low * (high / low).powf(fraction);
                assert_eq!(to_tick(index, to_normalized(index, plain)), expected);
            }
        }
    }
}

#[test]
fn note_controls_use_envelope_time_axis_and_ten_cent_ticks() {
    for tick in 0..=401 {
        let time = tick_to_plain(PORTAMENTO, tick);
        assert_eq!(time, tick_to_plain(1, tick));
        assert_eq!(to_tick(PORTAMENTO, to_normalized(PORTAMENTO, time)), tick);
    }
    for tick in 0..=120 {
        let cents = tick_to_plain(PITCH, tick);
        assert!((cents - f64::from(tick) * 10.0).abs() < 1e-10);
        assert_eq!(to_tick(PITCH, to_normalized(PITCH, cents)), tick);
    }
    assert!(!valid_plain(PITCH, -1.0));
    assert!(!valid_plain(PITCH, 1201.0));
    assert!(!valid_plain(PORTAMENTO, 10001.0));
    assert_eq!(defaults()[PORTAMENTO], 0.0);
    assert_eq!(to_plain(PITCH, defaults()[PITCH]), 200.0);
    assert_eq!(to_plain(PITCH, sine_preset()[PITCH]), 200.0);
}

#[test]
fn controls_cover_all_steps_and_defaults() {
    let values = defaults();
    assert_eq!(to_plain(9, values[9]), 1.0);
    assert_eq!(to_plain(10, values[10]), 4800.0);
    assert_eq!(to_plain(11, values[11]), 1.0);
    assert_eq!(to_plain(13, values[13]), 0.0);
    assert_eq!(to_plain(19, values[19]), 0.0);
    assert_eq!(to_plain(130, values[130]), 100.0);
    assert_eq!(to_plain(131, values[131]), 0.0);
    // 対数換算した正規化値は、演算の丸め誤差を許容して比較する。
    for i in 0..5 {
        assert!((values[14 + i] - values[1 + i]).abs() < 1e-12);
    }
    for (index, max) in [
        (9, 6),
        (10, 1200),
        (11, 950),
        (13, 720),
        (22, 720),
        (25, 720),
        (28, 720),
        (24, 480),
        (27, 480),
        (19, 960),
        (20, 100),
        (21, 200),
        (29, 200),
        (30, 200),
        (31, 1),
        (32, 480),
        (33, 100),
    ] {
        for tick in 0..=max {
            let plain = tick_to_plain(index, tick);
            let normalized = to_normalized(index, plain);
            assert!(valid_plain(index, plain));
            assert!(
                to_plain(index, normalized) == plain
                    || (to_plain(index, normalized) - plain).abs() < 2e-12
            );
            assert_eq!((normalized * f64::from(max)).round() as u32, tick);
            if choices(index).is_empty() {
                assert_eq!(max_tick(index), max);
                assert_eq!(to_tick(index, normalized), tick);
            }
        }
    }
}

#[test]
fn delay_triplet_and_dotted_names_match_their_durations() {
    for (name, samples_at_120_bpm) in [
        ("1/16 T", 4000.0),
        ("1/16 D", 9000.0),
        ("1/2 T", 32000.0),
        ("1/2 D", 72000.0),
    ] {
        let index = DELAY_BEATS.iter().position(|&label| label == name).unwrap();
        for (slot, indices) in EFFECT_SLOTS.iter().enumerate() {
            let mut values = defaults();
            let time = indices[4];
            values[time] = to_normalized(time, index as f64);
            let p = delay(&values, slot);
            assert_eq!(
                crate::delay::DIVISIONS[p.division] * 24000.0,
                samples_at_120_bpm
            );
        }
    }
}

#[test]
fn effect_ticks_round_trip_and_preset_bypasses() {
    assert_eq!(sine_preset()[34], 0.0);
    assert_eq!(defaults()[34], 0.0);
    for index in 34..COUNT {
        for tick in 0..=max_tick(index) {
            let plain = tick_to_plain(index, tick);
            assert!(valid_plain(index, plain), "{index}: {plain}");
            let value = to_normalized(index, plain);
            assert_eq!(to_tick(index, value), tick);
            assert!((to_plain(index, value) - plain).abs() < 1e-8);
        }
    }
}

#[test]
fn volume_minimum_is_silence_and_next_tick_is_minus_59_9_db() {
    for index in [13, 22, 25, 28] {
        assert_eq!(to_normalized(index, -60.0), 0.0);
        assert_eq!(to_plain(index, 0.0), f64::NEG_INFINITY);
        assert_eq!(tick_to_plain(index, 0), f64::NEG_INFINITY);
        assert_eq!(tick_to_plain(index, 1), -59.9);
        assert_eq!(tick_to_plain(index, 600), 0.0);
        assert_eq!(tick_to_plain(index, 720), 12.0);
        assert_eq!(10.0_f64.powf(to_plain(index, 0.0) / 20.0), 0.0);
    }
}

#[test]
fn waveform_values_round_trip_and_reject_invalid_values() {
    for (index, waveform) in WAVEFORMS.into_iter().enumerate() {
        assert_eq!(waveform_index(waveform) as usize, index);
        assert_eq!(from_normalized(normalized(waveform)), Some(waveform));
    }
    for (value, expected) in [
        (0.199, Waveform::Sine),
        (0.2, Waveform::Triangle),
        (0.4, Waveform::Square),
        (0.6, Waveform::Sawtooth),
        (0.8, Waveform::Noise),
        (1.0, Waveform::Noise),
    ] {
        assert_eq!(from_normalized(value), Some(expected));
    }
    for value in [-1.0, 1.1, f64::NAN, f64::INFINITY] {
        assert_eq!(from_normalized(value), None);
    }
}

#[test]
fn unison_and_detune_integer_controls_round_trip() {
    for tick in 0..=6 {
        let plain = tick_to_plain(6, tick);
        let normalized = to_normalized(6, plain);
        assert_eq!(plain, f64::from(tick + 1));
        assert_eq!(to_plain(6, normalized), plain);
        assert!((canonical(6, normalized) - normalized).abs() < 1e-12);
    }
    for tick in 0..=100 {
        let plain = tick_to_plain(7, tick);
        assert!((to_plain(7, to_normalized(7, plain)) - f64::from(tick)).abs() < 1e-12);
    }
}

#[test]
fn polyphony_integer_control_round_trips_all_values() {
    for tick in 0..=31 {
        let plain = tick_to_plain(8, tick);
        let normalized = to_normalized(8, plain);
        assert_eq!(plain, f64::from(tick + 1));
        assert_eq!(to_plain(8, normalized), plain);
        assert!((canonical(8, normalized) - normalized).abs() < 1e-12);
    }
}

#[test]
fn time_axes_have_zero_endpoint_and_one_decade_per_hundred_ticks() {
    for i in [1, 2, 3, 5, 14, 15, 16, 18] {
        for (tick, ms) in [
            (0.0, 0.0),
            (1.0, 1.0),
            (101.0, 10.0),
            (201.0, 100.0),
            (301.0, 1000.0),
        ] {
            assert!((to_plain(i, tick / f64::from(TIME_TICKS)) - ms).abs() < 1e-10);
            assert!((to_normalized(i, ms) * f64::from(TIME_TICKS) - tick).abs() < 1e-10);
        }
        assert_eq!(to_plain(i, 1.0), 10000.0);
        // GUIで選べる全tickの往復変換・単調性・100tickごとの倍率を確認。
        let mut previous = -1.0;
        for tick in 0..=TIME_TICKS {
            let normalized = f64::from(tick) / f64::from(TIME_TICKS);
            let ms = tick_to_plain(i, tick);
            assert_eq!(to_tick(i, to_normalized(i, ms)), tick);
            assert!(ms > previous && ms <= 10000.0);
            assert!((to_normalized(i, ms) - normalized).abs() < 1e-12);
            assert!(ms == 0.0 || (to_plain(i, to_normalized(i, ms)) / ms - 1.0).abs() < 1e-12);
            if tick > 100 {
                let earlier = to_plain(i, f64::from(tick - 100) / f64::from(TIME_TICKS));
                assert!((ms / earlier - 10.0).abs() < 1e-12);
            }
            previous = ms;
        }
        assert_eq!(tick_to_plain(i, 0), 0.0);
        for (tick, ms) in [(1, 1.0), (101, 10.0), (201, 100.0), (301, 1000.0)] {
            assert!((tick_to_plain(i, tick) / ms - 1.0).abs() < 1e-12);
        }
        assert_eq!(tick_to_plain(i, 401), 10000.0);
        assert_eq!(max_tick(i), 401);
        assert_eq!(to_tick(i, 1.0), 401);
        // ホストの連続オートメーションは0〜1ms区間も線形で扱う。
        assert!((to_plain(i, to_normalized(i, 0.5)) - 0.5).abs() < 1e-12);
    }
    assert_eq!(to_plain(4, 0.35), 0.35);
    assert_eq!(to_normalized(4, 0.35), 0.35);
    for tick in 0..=100 {
        let value = tick_to_plain(4, tick);
        assert_eq!((to_normalized(4, value) * 100.0).round() as u32, tick);
    }
}
