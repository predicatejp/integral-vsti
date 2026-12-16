// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn configured(mask: usize) -> ([f64; parameters::COUNT], Effects) {
    let defaults = parameters::defaults();
    let mut values = defaults;
    for (slot, [kind, clipper, gain, mix, ..]) in EFFECT_SLOTS.into_iter().enumerate() {
        values[kind] = if mask & (1 << slot) != 0 {
            parameters::to_normalized(kind, 4.0)
        } else {
            0.0
        };
        values[clipper] = parameters::to_normalized(clipper, if slot == 1 { 1.0 } else { 0.0 });
        values[gain] = parameters::to_normalized(gain, 6.0 + slot as f64 * 9.0);
        values[mix] = 0.3 + slot as f64 * 0.2;
    }
    let mut effects = Effects::new(&defaults);
    effects.set_parameters(
        &values,
        &parameters::ParameterChanges::new(&values, &defaults),
    );
    (values, effects)
}

#[test]
fn independent_slots_follow_order_with_exact_dry_latency() {
    for mask in 0..8 {
        let (values, mut effects) = configured(mask);
        let mut wet: [Distortion; 3] = std::array::from_fn(|_| Distortion::new());
        let mut dry = [[0.0; 2]; 3];
        let count = mask.count_ones() as usize;
        let mut delay = std::collections::VecDeque::from(vec![[0.0; 2]; LATENCY - count]);
        for n in 0..300 {
            let input = [(n as f64 * 0.19).sin(), (n as f64 * 0.071).cos() * 0.4];
            let mut expected = input;
            for slot in 0..3 {
                if mask & (1 << slot) == 0 {
                    continue;
                }
                let p = parameters::distortion(&values, slot);
                let processed = wet[slot].process_sample(expected, &p);
                let previous = std::mem::replace(&mut dry[slot], expected);
                expected =
                    std::array::from_fn(|ch| previous[ch] * (1.0 - p.mix) + processed[ch] * p.mix);
            }
            delay.push_back(expected);
            assert_eq!(effects.process_sample(input), delay.pop_front().unwrap());
        }
        effects.reset();
        for _ in 0..16 {
            assert_eq!(effects.process_sample([0.0; 2]), [0.0; 2]);
        }
    }
}

#[test]
fn off_skips_processing_and_all_dry_paths_have_three_sample_latency() {
    for mask in 0..8 {
        let (mut p, mut effects) = configured(mask);
        let previous = p;
        for [_, _, _, mix, ..] in EFFECT_SLOTS {
            p[mix] = 0.0;
        }
        effects.set_parameters(&p, &parameters::ParameterChanges::new(&p, &previous));
        for n in 0..16 {
            let input = if n == 0 { [0.75, -0.25] } else { [0.0; 2] };
            let expected = if n == LATENCY {
                [0.75, -0.25]
            } else {
                [0.0; 2]
            };
            assert_eq!(effects.process_sample(input), expected);
        }
        for (i, slot) in effects.state.slots.iter().enumerate() {
            assert_eq!(slot.state.started, mask & (1 << i) != 0);
        }
    }
}

#[test]
fn padding_blocks_preserve_history_at_every_short_length() {
    let (mut values, mut scalar) = configured(0);
    let mut blocks = scalar.clone();
    for mask in [0, 1, 3, 7, 5, 2, 6, 4, 0] {
        let previous = values;
        for (slot, [kind, ..]) in EFFECT_SLOTS.into_iter().enumerate() {
            values[kind] =
                parameters::to_normalized(kind, if mask & (1 << slot) == 0 { 0.0 } else { 4.0 });
        }
        let changes = parameters::ParameterChanges::new(&values, &previous);
        scalar.set_parameters(&values, &changes);
        blocks.set_parameters(&values, &changes);
        for length in [0, 1, 2, 3, 4, 31, 256, 2, 1, 0] {
            let mut samples: Vec<_> = (0..length)
                .map(|n| [(n as f64 * 0.13).sin(), (n as f64 * 0.37).cos()])
                .collect();
            let expected: Vec<_> = samples.iter().map(|&x| scalar.process_sample(x)).collect();
            blocks.process_samples(&mut samples);
            assert_eq!(samples, expected, "mask={mask} length={length}");
        }
    }
}

#[test]
fn blocks_match_samples_during_selection_and_clipper_changes() {
    let (mut p, mut scalar) = configured(7);
    let mut blocks = scalar.clone();
    for step in 0..24 {
        let previous = p;
        let [kind, clipper, gain, mix, ..] = EFFECT_SLOTS[step % 3];
        p[kind] = if step % 4 == 0 {
            0.0
        } else {
            parameters::to_normalized(kind, 4.0)
        };
        p[clipper] = (step % 2) as f64;
        p[gain] = (step % 7) as f64 / 6.0;
        p[mix] = (step % 5) as f64 / 4.0;
        scalar.set_parameters(&p, &parameters::ParameterChanges::new(&p, &previous));
        blocks.set_parameters(&p, &parameters::ParameterChanges::new(&p, &previous));
        let len = [0, 1, 2, 31, 32, 33, 127, 256][step % 8];
        let mut samples: Vec<_> = (0..len)
            .map(|n| [(n as f64 * 0.17).sin(), (n as f64 * 0.19).cos()])
            .collect();
        let expected: Vec<_> = samples.iter().map(|&x| scalar.process_sample(x)).collect();
        blocks.process_samples(&mut samples);
        assert_eq!(samples, expected, "step={step}");
    }
}

#[test]
fn delay_slots_match_scalar_across_tempo_kind_and_mix_changes() {
    let (mut p, mut scalar) = configured(7);
    assert!(scalar.prepare(48000.0, &p));
    let mut blocks = scalar.clone();
    for step in 0..30 {
        let previous = p;
        let [kind, _, _, _, beat, feedback, mix, stereo, ..] = EFFECT_SLOTS[step % 3];
        p[kind] = parameters::to_normalized(kind, ((step / 3) % 7) as f64);
        p[stereo] = (step % 4) as f64 / 3.0;
        p[beat] = (step % 14) as f64 / 13.0;
        p[feedback] = (step % 6) as f64 / 5.0;
        p[mix] = (step % 5) as f64 / 4.0;
        for effects in [&mut scalar, &mut blocks] {
            effects.set_parameters(&p, &parameters::ParameterChanges::new(&p, &previous));
            effects.set_tempo(120.0 + step as f64 * 2.0);
        }
        let mut samples: Vec<_> = (0..1024)
            .map(|n| [(n as f64 * 0.17).sin(), (n as f64 * 0.19).cos()])
            .collect();
        let expected: Vec<_> = samples.iter().map(|&x| scalar.process_sample(x)).collect();
        blocks.process_samples(&mut samples);
        assert_eq!(samples, expected);
    }
    let previous = p;
    for [kind, ..] in EFFECT_SLOTS {
        p[kind] = 0.0;
    }
    scalar.set_parameters(&p, &parameters::ParameterChanges::new(&p, &previous));
    scalar.process_samples(&mut [[0.0; 2]; 32]);
    let previous = p;
    for [kind, ..] in EFFECT_SLOTS {
        p[kind] = parameters::to_normalized(kind, 3.0);
    }
    scalar.set_parameters(&p, &parameters::ParameterChanges::new(&p, &previous));
    for _ in 0..24000 {
        assert_eq!(scalar.process_sample([0.0; 2]), [0.0; 2]);
    }
}

fn check_automation(kind: f64, controls: std::ops::Range<usize>) {
    let mut p = parameters::defaults();
    let mut scalar = Effects::new(&p);
    assert!(scalar.prepare(96000.0, &p));
    let mut blocks = scalar.clone();
    for step in 0..40 {
        let previous = p;
        for (slot, indices) in EFFECT_SLOTS.iter().enumerate() {
            p[indices[0]] = parameters::to_normalized(indices[0], kind);
            for (j, &i) in indices[controls.clone()].iter().enumerate() {
                p[i] = ((step + j + slot) % 11) as f64 / 10.0;
            }
        }
        let changes = parameters::ParameterChanges::new(&p, &previous);
        scalar.set_parameters(&p, &changes);
        blocks.set_parameters(&p, &changes);
        let len = [0, 1, 17, 63, 64, 65, 257][step % 7];
        let mut samples: Vec<_> = (0..len)
            .map(|n| [(n as f64 * 0.2).sin(), (n as f64 * 0.07).cos()])
            .collect();
        let expected: Vec<_> = samples.iter().map(|&x| scalar.process_sample(x)).collect();
        blocks.process_samples(&mut samples);
        assert_eq!(samples, expected);
        assert!(samples.iter().flatten().all(|x| x.is_finite()));
    }
    blocks.reset();
    assert_eq!(blocks.process_sample([0.0; 2]), [0.0; 2]);
}

#[test]
fn phaser_automation_matches_sample_and_block_paths() {
    check_automation(5.0, 18..23);
}

#[test]
fn compressor_automation_matches_sample_and_block_paths() {
    check_automation(2.0, 23..30);
}

#[test]
fn compressors_have_independent_history_and_follow_slot_order() {
    let defaults = parameters::defaults();
    let mut values = defaults;
    for (slot, indices) in EFFECT_SLOTS.iter().enumerate() {
        values[indices[0]] = parameters::to_normalized(indices[0], 2.0);
        for (&index, plain) in indices[23..].iter().zip([
            -24.0 + slot as f64 * 6.0,
            2.0 + slot as f64,
            3.0 + slot as f64 * 7.0,
            50.0,
            6.0,
            slot as f64 * 3.0,
            75.0,
        ]) {
            values[index] = parameters::to_normalized(index, plain);
        }
    }
    let mut effects = Effects::new(&defaults);
    assert!(effects.prepare(48000.0, &values));
    effects.set_parameters(
        &values,
        &parameters::ParameterChanges::new(&values, &defaults),
    );
    let mut reference: [Compressor; 3] = std::array::from_fn(|slot| {
        let mut c = Compressor::new(parameters::compressor(&values, slot));
        assert!(c.prepare(48000.0));
        c
    });
    let mut delayed = [[0.0; 2]; LATENCY];
    for n in 0..4096 {
        let input = [(n as f64 * 0.17).sin(), (n as f64 * 0.11).cos()];
        let expected = reference.iter_mut().fold(input, |x, c| c.process_sample(x));
        assert_eq!(effects.process_sample(input), delayed[n % LATENCY]);
        delayed[n % LATENCY] = expected;
    }
    let before = values;
    parameters::swap_effects(&mut values, 0);
    for (&a, &b) in EFFECT_SLOTS[0].iter().zip(&EFFECT_SLOTS[1]) {
        assert_eq!(values[a], before[b]);
        assert_eq!(values[b], before[a]);
    }
    effects.reset();
    for _ in 0..128 {
        assert_eq!(effects.process_sample([0.0; 2]), [0.0; 2]);
    }
}

#[test]
fn swapping_adjacent_settings_changes_the_processing_order() {
    let (mut p, mut original) = configured(3);
    let previous = p;
    parameters::swap_effects(&mut p, 0);
    let defaults = parameters::defaults();
    let mut reversed = Effects::new(&defaults);
    reversed.set_parameters(&p, &parameters::ParameterChanges::new(&p, &defaults));
    let mut difference = 0.0;
    for n in 0..200 {
        let input = [(n as f64 * 0.1).sin(); 2];
        difference += (original.process_sample(input)[0] - reversed.process_sample(input)[0]).abs();
    }
    assert!(difference > 1.0);
    parameters::swap_effects(&mut p, 0);
    assert_eq!(p, previous);
}

#[test]
fn clipper_transitions_finish_and_do_not_reset_dry() {
    let p = DistortionParameters {
        clipper: ClipperType::None,
        gain: 4.0,
        mix: 0.0,
    };
    let mut effect = Effect::new(&parameters::defaults(), 0);
    effect.set_parameters(EffectType::Distortion, p);
    let mut dry = [0.0; 2];
    for clipper in [ClipperType::Soft, ClipperType::Hard, ClipperType::None] {
        effect.set_parameters(
            EffectType::Distortion,
            DistortionParameters { clipper, ..p },
        );
        for n in 0..100 {
            let input = [n as f64 / 100.0, -(n as f64) / 100.0];
            assert_eq!(effect.process_sample(input), dry);
            dry = input;
        }
        assert_eq!(effect.state.processing, clipper);
        assert_eq!(effect.state.transition, 0);
    }
}
