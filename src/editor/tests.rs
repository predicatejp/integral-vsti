// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! ノブの表示位置、目盛り、ドラッグ操作、エフェクトの表示順を検証する。

use super::{
    knob::{move_tick, overlay_rect},
    *,
};

#[test]
fn overlay_stays_inside_viewport_at_every_edge() {
    let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(784.0, 560.0));
    for x in [0.0, 43.0, 392.0, 784.0] {
        for y in [0.0, 114.0, 280.0, 560.0] {
            let knob = egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(50.0, 50.0));
            let bounds = overlay_rect(knob, viewport);
            assert_eq!(bounds.size(), egui::vec2(224.0, 60.0));
            assert!(viewport.contains_rect(bounds));
            if (112.0..=672.0).contains(&x) {
                assert_eq!(bounds.center().x, x);
            }
            if y >= 91.0 {
                assert_eq!(bounds.bottom(), knob.top() - 6.0);
            } else {
                assert_eq!(bounds.top(), knob.bottom() + 6.0);
            }
            assert!(!bounds.intersects(knob));
        }
    }
}

#[test]
fn knob_marks_round_trip_through_parameter_values() {
    for index in 0..parameters::COUNT {
        let (marks, reference) = knob_marks(index);
        if marks.is_empty() {
            assert!(!parameters::choices(index).is_empty());
            continue;
        }
        assert_eq!(marks.first(), Some(&0));
        assert_eq!(marks.last(), Some(&parameters::max_tick(index)));
        assert!(marks.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(marks.contains(&reference));
        for pair in marks.windows(2) {
            let spacing = (pair[1] - pair[0]) as f32 / parameters::max_tick(index) as f32
                * 1.5
                * std::f32::consts::PI
                * 26.0
                * KNOB_SCALE
                * UI_SCALE;
            assert!(spacing >= 6.0, "{index}: {pair:?}, {spacing} px");
        }
        if reference != 0 {
            let expected = if parameters::control_kind(index) == 65 {
                100.0
            } else {
                0.0
            };
            assert_eq!(
                parameters::tick_to_plain(index, reference),
                expected,
                "neutral {index}"
            );
        }
        for &tick in marks {
            let plain = parameters::tick_to_plain(index, tick);
            let normalized = parameters::to_normalized(index, plain);
            assert_eq!(
                parameters::to_tick(index, normalized),
                tick,
                "{index}: {tick}"
            );
        }
    }
}

#[test]
fn every_knob_tick_is_reachable_in_both_directions() {
    for (index, &pixels) in KNOB_PIXELS_PER_TICK.iter().enumerate().skip(1) {
        if !parameters::choices(index).is_empty() && parameters::control_kind(index) != 51 {
            continue;
        }
        let max = parameters::max_tick(index);
        for tick in 0..=max {
            let initial = if is_detent(index, tick) { 40.0 } else { 0.0 };
            let distance = if is_detent(index, tick) {
                40.0
            } else {
                pixels as f32
            };
            for (dy, next) in [(-distance, tick + 1), (distance, tick.saturating_sub(1))] {
                if (tick == 0 && dy > 0.0) || (tick == max && dy < 0.0) {
                    continue;
                }
                let partial = dy - dy.signum();
                let held = move_tick(index, tick, initial, partial);
                assert_eq!(held, (tick, initial - partial));
                let entry = if is_detent(index, next) && dy > 0.0 {
                    80.0
                } else {
                    0.0
                };
                assert_eq!(move_tick(index, held.0, held.1, dy.signum()), (next, entry));
            }
        }
        assert_eq!(move_tick(index, max, 0.0, -100.0), (max, 0.0));
        assert_eq!(move_tick(index, 0, 0.0, 100.0), (0, 0.0));
    }
}

#[test]
fn detents_are_limited_to_pitch_volume_eq_gain_and_centers() {
    for index in 0..parameters::COUNT {
        for tick in 0..=parameters::max_tick(index) {
            let targets: &[u32] = match index {
                10 => &[120, 240, 360, 480, 600, 720, 840, 960, 1080],
                24 | 27 => &[120, 240, 360],
                13 | 22 | 25 | 28 => &[60, 120, 180, 240, 300, 360, 420, 480, 540, 600, 660],
                19 => &[120, 240, 360, 480, 600, 720, 840],
                21 => &[100],
                36 | 38 | 41 => &[60, 120, 180, 240, 300],
                114 | 121 | 128 => &[60, 120, 180],
                _ => &[],
            };
            if is_detent(index, tick) {
                assert!(
                    knob_marks(index).0.contains(&tick),
                    "missing mark: {index}: {tick}"
                );
            }
            assert_eq!(
                is_detent(index, tick),
                targets.contains(&tick),
                "{index}: {tick}"
            );
        }
    }
}

#[test]
fn detent_position_tracks_entry_direction_and_reversal() {
    assert_eq!(move_tick(21, 99, 0.0, -4.0), (100, 0.0));
    assert_eq!(move_tick(21, 100, 0.0, 0.0), (100, 0.0));
    assert_eq!(move_tick(21, 100, 0.0, -79.0), (100, 79.0));
    assert_eq!(move_tick(21, 100, 79.0, -1.0), (101, 0.0));
    assert_eq!(move_tick(21, 101, 0.0, 4.0), (100, 80.0));
    assert_eq!(move_tick(21, 100, 80.0, 0.0), (100, 80.0));
    assert_eq!(move_tick(21, 100, 80.0, 79.0), (100, 1.0));
    assert_eq!(move_tick(21, 100, 1.0, 1.0), (99, 0.0));
    // 進入した側へすぐ戻す場合、80pxの移動を要求しない。
    assert_eq!(move_tick(21, 100, 0.0, 1.0), (99, -1.0));
    assert_eq!(move_tick(21, 100, 80.0, -1.0), (101, 1.0));
    // 内部で20px進んでから20px戻すと、小さい側へ抜ける。
    assert_eq!(move_tick(21, 100, 0.0, -20.0), (100, 20.0));
    assert_eq!(move_tick(21, 100, 20.0, 19.0), (100, 1.0));
    assert_eq!(move_tick(21, 100, 1.0, 1.0), (99, 0.0));
    // 吸着点から開始する場合は中間の40pxから両方向へ抜ける。
    for dy in [-39.0_f32, 39.0] {
        let held = move_tick(21, 100, 40.0, dy);
        assert_eq!(held, (100, 40.0 - dy));
        assert_eq!(
            move_tick(21, held.0, held.1, dy.signum()),
            (if dy < 0.0 { 101 } else { 99 }, 0.0)
        );
    }
    assert_eq!(move_tick(21, 99, 0.0, -88.0), (102, 0.0));
    for index in [10, 13, 19, 21, 24, 36, 38, 41] {
        for dy in [-700.0_f32, 700.0] {
            let tick = parameters::max_tick(index) / 2;
            let initial = if is_detent(index, tick) { 40.0 } else { 0.0 };
            let whole = move_tick(index, tick, initial, dy);
            let mut split = (tick, initial);
            for _ in 0..700 {
                split = move_tick(index, split.0, split.1, dy.signum());
            }
            assert_eq!(whole, split);
        }
    }
}

#[test]
fn effect_layout_preserves_control_order_and_visible_knobs() {
    use crate::effects::EffectType::*;
    // 配置は全段共通なので、1段目のパラメーター番号で表示順を検証する。
    let indices = parameters::EFFECT_SLOTS[0];
    for (kind, choice, expected) in [
        (Off, None, &[][..]),
        (Chorus, None, &[75, 76, 79, 77, 78, 80]),
        (Compressor, None, &[109, 110, 113, 111, 112, 114, 115]),
        (Delay, Some(60), &[51, 52, 53]),
        (Distortion, Some(31), &[32, 33]),
        (Phaser, None, &[93, 94, 95, 96, 97]),
        (Reverb, None, &[65, 63, 64, 66]),
    ] {
        let layout = effects::EffectLayout::new(kind);
        assert_eq!(layout.choice.map(|p| indices[p]), choice);
        let knobs: Vec<_> = layout
            .rows
            .iter()
            .flat_map(|row| row.iter().copied())
            .chain(layout.mix)
            .map(|p| indices[p])
            .collect();
        assert_eq!(knobs, expected, "{kind:?}");
        for (position, index) in indices.iter().enumerate() {
            assert_eq!(
                layout.shows_knob(position),
                expected.contains(index),
                "{kind:?} {index}"
            );
        }
    }
}
