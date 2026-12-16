// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::f64::consts::{PI, TAU};

// 単体テストの入力例。製品のUI設定の初期値は定義しない。
const TEST_PARAMETERS: FilterParameters = FilterParameters {
    cutoff_hz: 20_000.0,
    resonance_q: std::f64::consts::FRAC_1_SQRT_2,
};

const TYPES: [FilterType; 6] = [
    FilterType::LowPass1,
    FilterType::LowPass2,
    FilterType::HighPass1,
    FilterType::HighPass2,
    FilterType::BandPass1,
    FilterType::BandPass2,
];

#[test]
fn fixed_series_preserves_response_and_history_across_changes() {
    let mut series = Filter::new();
    let mut reference = Filter::new();
    for kind in TYPES {
        let mut samples = [[0.0; 2]; 17];
        samples[1] = [0.25, -0.5];
        samples[5] = [f64::NAN, 1.0];
        let expected =
            samples.map(|s| reference.process_sample(s, kind, &TEST_PARAMETERS, 48_000.0));
        samples[0] = series.process_sample(samples[0], kind, &TEST_PARAMETERS, 48_000.0);
        let prepared = series
            .prepare_fixed(kind, &TEST_PARAMETERS, 48_000.0)
            .unwrap();
        for sample in &mut samples[1..] {
            *sample = series.process_prepared_sample(*sample, &prepared);
        }
        assert_eq!(samples[5], [0.0; 2]);
        let mut signal = 0.0;
        let mut error = 0.0;
        for (value, target) in samples.iter().flatten().zip(expected.iter().flatten()) {
            signal += target * target;
            error += (value - target).powi(2);
        }
        assert!(signal > 0.0 && error <= signal * 1e-8, "{kind:?}");
    }
}

#[test]
fn stereo_channels_share_coefficients_but_not_history() {
    for kind in TYPES {
        let count = 1 + ((kind as usize - 1) & 1);
        let index = (kind as usize - 1) / 2;
        let mut filter = Filter::new();
        let mut reference: [[Svf; 2]; 2] =
            std::array::from_fn(|_| std::array::from_fn(|_| Svf::default()));
        for n in 0..128 {
            let parameters = FilterParameters {
                cutoff_hz: 100.0 + n as f64 * 100.0,
                resonance_q: 0.5 + (n % 7) as f64,
            };
            let samples = [
                if n == 0 { 1.0 } else { 0.0 },
                if n == 32 { -0.5 } else { 0.0 },
            ];
            let actual = filter.process_sample(samples, kind, &parameters, 48000.0);
            for ch in 0..2 {
                let mut expected = samples[ch];
                for stage in &mut reference[ch][..count] {
                    let out = stage.process_sample(expected, &parameters, 48000.0);
                    expected = [out.low, out.high, out.band][index];
                }
                assert!((actual[ch] - expected).abs() < 1e-12);
            }
            if n < 32 {
                assert_eq!(actual[1], 0.0);
            }
        }
        filter.reset();
        assert_eq!(
            filter.process_sample([0.0; 2], kind, &TEST_PARAMETERS, 48000.0),
            [0.0; 2]
        );
    }
}

#[test]
fn cached_coefficients_match_direct_calculation_during_modulation() {
    for kind in TYPES {
        let mut filter = Filter::new();
        let mut history = [[0.0; 2]; 2];
        let (mut error_energy, mut reference_energy) = (0.0, 0.0);
        let mut parameters = TEST_PARAMETERS;
        let mut rate = 48_000.0;
        for n in 0..256 {
            if n % 7 == 0 {
                // 上下限の内側・境界・外側を往復し、同じ境界内での要求変更も含める。
                parameters.cutoff_hz = [
                    -100.0, 0.0, 19.0, 20.0, 21.0, 1000.0, 19_999.0, 20_000.0, 20_001.0, 30_000.0,
                    40_000.0, 10_000.0,
                ][(n / 7) % 12];
            }
            if n % 11 == 0 {
                parameters.resonance_q = 0.5 + (n % 17) as f64 * 0.5;
            }
            if n % 13 == 0 {
                rate = if rate == 48_000.0 { 96_000.0 } else { 48_000.0 };
            }
            let input = if n % 3 == 0 { 0.5 } else { -0.25 };
            let g = (PI * (parameters.cutoff_hz.clamp(20.0, 20_000.0) / rate).min(0.49)).tan();
            let damping = 1.0 / parameters.resonance_q;
            let count = if matches!(
                kind,
                FilterType::LowPass2 | FilterType::HighPass2 | FilterType::BandPass2
            ) {
                2
            } else {
                1
            };
            let mut expected = input;
            for state in &mut history[..count] {
                let [s1, s2] = *state;
                let high = (expected - (damping + g) * s1 - s2) / (1.0 + g * (g + damping));
                let band = s1 + g * high;
                let low = s2 + g * band;
                *state = [2.0 * band - s1, 2.0 * low - s2];
                expected = match kind {
                    FilterType::LowPass1 | FilterType::LowPass2 => low,
                    FilterType::BandPass1 | FilterType::BandPass2 => band,
                    _ => high,
                };
            }
            let actual = filter.process_sample([input; 2], kind, &parameters, rate)[0];
            assert!(actual.is_finite());
            error_energy += (actual - expected).powi(2);
            reference_energy += expected.powi(2);
        }
        // 応答ごとの256サンプルで、直接除算の参照波形に対する誤差RMSを−80 dB以下とする。
        let relative_error = (error_energy / reference_energy).sqrt();
        assert!(
            relative_error <= 1e-4,
            "{kind:?}: relative RMS error={relative_error:e}"
        );
    }
}

#[test]
#[cfg(not(miri))]
fn stationary_filter_tail_preserves_nonzero_output() {
    let _mode = crate::float_mode::FloatMode::flush_subnormals();
    let mut filter = Filter::new();
    // 第2段の左は両積分器の更新量だけがFTZでゼロになる。右は第2積分器だけに履歴を残す。
    let tail = [2.0 * f64::MIN_POSITIVE, f64::MIN_POSITIVE];
    let history = [[tail[0], 0.0], tail];
    filter.state.stages[1].state.integrators = history;
    let parameters = FilterParameters {
        cutoff_hz: 440.0,
        ..TEST_PARAMETERS
    };
    let mut output = [[0.0; 2]; 32];
    filter.process_tail_samples(&mut output, FilterType::LowPass2, &parameters, 48_000.0);
    assert_eq!(output, [tail; 32]);
    assert_eq!(filter.state.stages[1].state.integrators, history);
}

#[test]
fn silence_keeps_tails_and_clears_unused_stages() {
    let mut filter = Filter::new();
    // 第1段が無音でも、第2段に残った信号は処理する。
    filter.state.stages[1].state.integrators = [[1e-100, 0.0], [2e-100, 0.0]];
    assert_ne!(
        filter.process_sample([0.0; 2], FilterType::LowPass2, &TEST_PARAMETERS, 48_000.0)[0],
        0.0
    );
    assert_ne!(filter.state.stages[1].state.integrators, [[0.0; 2]; 2]);
    filter.process_sample([0.0; 2], FilterType::LowPass1, &TEST_PARAMETERS, 48_000.0);
    assert_eq!(filter.state.stages[1].state.integrators, [[0.0; 2]; 2]);
    assert_eq!(
        filter.process_sample([0.0; 2], FilterType::LowPass2, &TEST_PARAMETERS, 48_000.0)[0],
        0.0
    );
    assert_ne!(
        filter.process_sample([1.0; 2], FilterType::LowPass2, &TEST_PARAMETERS, 48_000.0)[0],
        0.0
    );
}

#[test]
#[cfg_attr(miri, ignore)] // 長いインパルス応答のDFTは通常のRustテストで検証する。
fn responses_match_analog_transfer_with_bilinear_warping() {
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for filter_type in TYPES {
            for q in [0.5, std::f64::consts::FRAC_1_SQRT_2, 4.0, 10.0] {
                let parameters = FilterParameters {
                    cutoff_hz: 1000.0,
                    resonance_q: q,
                };
                let mut state = Filter::new();
                let impulse: Vec<_> = (0..8192)
                    .map(|n| {
                        state.process_sample(
                            [if n == 0 { 1.0 } else { 0.0 }; 2],
                            filter_type,
                            &parameters,
                            rate,
                        )[0]
                    })
                    .collect();
                for hz in [125.0, 500.0, 1000.0, 2000.0, 8000.0] {
                    let (mut real, mut imaginary) = (0.0, 0.0);
                    for (n, sample) in impulse.iter().enumerate() {
                        let angle = TAU * hz * n as f64 / rate;
                        real += sample * angle.cos();
                        imaginary -= sample * angle.sin();
                    }
                    // H(s)の分母はs²+s/Q+1。BLTの周波数写像から独立に期待利得を求める。
                    let r = (PI * hz / rate).tan() / (PI * parameters.cutoff_hz / rate).tan();
                    let numerator = match filter_type {
                        FilterType::LowPass1 | FilterType::LowPass2 => 1.0,
                        FilterType::HighPass1 | FilterType::HighPass2 => r * r,
                        FilterType::BandPass1 | FilterType::BandPass2 => r,
                        FilterType::None => unreachable!(),
                    };
                    let mut gain = numerator / (1.0 - r * r).hypot(r / q);
                    if matches!(
                        filter_type,
                        FilterType::LowPass2 | FilterType::HighPass2 | FilterType::BandPass2
                    ) {
                        gain *= gain;
                    }
                    assert!(
                        (real.hypot(imaginary) - gain).abs() < 1e-7,
                        "{filter_type:?}, rate={rate}, Q={q}, hz={hz}"
                    );
                }
            }
        }
    }
}

#[test]
fn state_survives_parameter_changes_and_unused_stage_is_cleared() {
    let mut parameters = TEST_PARAMETERS;
    let mut filter_type = FilterType::LowPass1;
    let mut state = Filter::new();
    assert_eq!(
        state.process_sample([0.0; 2], filter_type, &parameters, 48_000.0)[0],
        0.0
    );
    state.process_sample([1.0; 2], filter_type, &parameters, 48_000.0);
    parameters.cutoff_hz = 1000.0;
    parameters.resonance_q = 10.0;
    filter_type = FilterType::BandPass2;
    assert_ne!(
        state.process_sample([0.0; 2], filter_type, &parameters, 48_000.0)[0],
        0.0
    );
    assert_ne!(state.state.stages[1].state.integrators, [[0.0; 2]; 2]);
    filter_type = FilterType::BandPass1;
    state.process_sample([0.0; 2], filter_type, &parameters, 48_000.0);
    assert_eq!(state.state.stages[1].state.integrators, [[0.0; 2]; 2]);
    state.reset();
    assert_eq!(
        state.process_sample([0.0; 2], filter_type, &parameters, 48_000.0)[0],
        0.0
    );
}

#[test]
fn extremes_and_modulation_remain_finite() {
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        for filter_type in TYPES {
            let mut state = Filter::new();
            for n in 0..256 {
                let parameters = FilterParameters {
                    cutoff_hz: if n % 2 == 0 { 1.0 } else { 100_000.0 },
                    resonance_q: if n % 3 == 0 { 0.5 } else { 10.0 },
                };
                assert!(
                    state.process_sample(
                        [if n % 7 == 0 { 16.0 } else { 0.0 }; 2],
                        filter_type,
                        &parameters,
                        rate
                    )[0]
                    .is_finite()
                );
            }
        }
    }
}

#[test]
fn frequencies_are_clamped_inside_filter_without_changing_input() {
    for rate in [44_100.0_f64, 48_000.0, 96_000.0, 192_000.0] {
        for filter_type in TYPES {
            for requested in [
                -f64::MAX,
                -1.0,
                0.0,
                19.0,
                20.0,
                21.0,
                1000.0,
                19_999.0,
                20_000.0,
                20_001.0,
                f64::MAX,
            ] {
                let parameters = FilterParameters {
                    cutoff_hz: requested,
                    ..TEST_PARAMETERS
                };
                assert!(parameters.is_valid());
                let boundary = FilterParameters {
                    cutoff_hz: requested.clamp(20.0, 20_000.0),
                    ..TEST_PARAMETERS
                };
                let mut limited = Filter::new();
                let mut explicit = Filter::new();
                for n in 0..16 {
                    let sample = if n == 0 { 1.0 } else { 0.0 };
                    let actual =
                        limited.process_sample([sample; 2], filter_type, &parameters, rate)[0];
                    let expected =
                        explicit.process_sample([sample; 2], filter_type, &boundary, rate)[0];
                    assert!(
                        actual.is_finite() && (actual - expected).abs() < 1e-12,
                        "{filter_type:?}, rate={rate}, requested={requested}, sample={n}"
                    );
                }
                assert_eq!(parameters.cutoff_hz, requested);
            }
        }
    }
}

#[test]
fn invalid_values_do_not_poison_state() {
    let mut state = Svf::default();
    state.process_sample(1.0, &TEST_PARAMETERS, 48_000.0);
    let previous = state.state.stage.state.integrators;
    let silent = |output: SvfOutput| {
        assert_eq!([output.low, output.band, output.high], [0.0; 3]);
    };
    for rate in [1.0, 22_050.0, 32_000.0, MIN_SAMPLE_RATE.next_down()] {
        silent(state.process_sample(1.0, &TEST_PARAMETERS, rate));
        assert_eq!(state.state.stage.state.integrators, previous);
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0] {
        silent(state.process_sample(1.0, &TEST_PARAMETERS, bad));
        silent(state.process_sample(
            1.0,
            &FilterParameters {
                resonance_q: bad,
                ..TEST_PARAMETERS
            },
            48_000.0,
        ));
        assert_eq!(state.state.stage.state.integrators, previous);
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        silent(state.process_sample(bad, &TEST_PARAMETERS, 48_000.0));
        silent(state.process_sample(
            1.0,
            &FilterParameters {
                cutoff_hz: bad,
                ..TEST_PARAMETERS
            },
            48_000.0,
        ));
        assert_eq!(state.state.stage.state.integrators, previous);
    }
    for q in [0.499, 10.1] {
        assert!(
            !FilterParameters {
                resonance_q: q,
                ..TEST_PARAMETERS
            }
            .is_valid()
        );
    }
    // ノート周波数の上下オクターブ変換は呼び出し側で行う。固定Hz範囲で拒否しない。
    for hz in [-100.0, 0.0, 1.0, 100_000.0] {
        assert!(
            FilterParameters {
                cutoff_hz: hz,
                ..TEST_PARAMETERS
            }
            .is_valid()
        );
    }
    silent(state.process_sample(f64::MAX, &TEST_PARAMETERS, 48_000.0));
    assert_eq!(state.state.stage.state.integrators, [0.0; 2]);
    assert!(
        state
            .process_sample(1.0, &TEST_PARAMETERS, 48_000.0)
            .low
            .is_finite()
    );
}

#[test]
fn svf_outputs_share_state_and_accept_samplewise_modulation() {
    let mut state = Svf::default();
    for n in 0..128 {
        let parameters = FilterParameters {
            cutoff_hz: 200.0 * 2.0_f64.powf(n as f64 / 32.0),
            resonance_q: 0.5 + 9.5 * n as f64 / 127.0,
        };
        let input = if n == 0 { 1.0 } else { 0.0 };
        let output = state.process_sample(input, &parameters, 48_000.0);
        // 回路の帰還式。各出力を得るために状態が複数回更新されていないことも確認する。
        assert!(
            (output.high + output.band / parameters.resonance_q + output.low - input).abs() < 1e-12
        );
        assert_ne!(output.band, 0.0); // 係数変更で積分器をリセットしない。
    }
}

#[test]
fn bypass_is_exact_and_drops_old_tail() {
    let mut state = Filter::new();
    state.process_sample([1.0; 2], FilterType::LowPass2, &TEST_PARAMETERS, 48_000.0);
    for sample in [
        -2.0,
        -0.0,
        0.0,
        0.25,
        3.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let output =
            state.process_sample([sample; 2], FilterType::None, &TEST_PARAMETERS, 48_000.0);
        assert_eq!(output.map(f64::to_bits), [sample.to_bits(); 2]);
    }
    assert_eq!(
        state.process_sample([0.0; 2], FilterType::LowPass2, &TEST_PARAMETERS, 48_000.0)[0],
        0.0
    );
    // Noneでは使用しない周波数・Q・レートで信号を遮断しない。
    assert_eq!(
        state.process_sample(
            [0.25; 2],
            FilterType::None,
            &FilterParameters {
                cutoff_hz: f64::NAN,
                resonance_q: f64::NAN
            },
            f64::NAN
        )[0],
        0.25
    );
}
