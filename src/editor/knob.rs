// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! ノブの描画とドラッグ中の値・吸着位置の更新。

use super::{
    DragState, Editor, FONT_SIZE, GAP, KNOB_BODY_SCALE, KNOB_CELL, KNOB_CENTER_Y,
    KNOB_DETENT_PIXELS, KNOB_INK, KNOB_NAMES, KNOB_PIXELS_PER_TICK, KNOB_SCALE, OVERLAY_BACKGROUND,
    UI_SCALE, edits::Edit, fixed::Layer, is_detent, knob_direction, knob_marks,
};
use crate::parameters::{self, NAMES};

/// 背景の目盛りとラベルの余白を同じ形状から求める。
fn knob_mark_segments(
    index: usize,
    center: egui::Pos2,
) -> impl Iterator<Item = ([egui::Pos2; 2], f32)> {
    let (marks, reference) = knob_marks(index);
    let maximum = parameters::max_tick(index);
    marks.iter().map(move |&mark| {
        let d = knob_direction(mark as f32 / maximum as f32);
        let major = mark == reference || mark == 0 || mark == maximum;
        (
            [
                center + d * (26.0 * KNOB_SCALE),
                center + d * (if major { 32.0 } else { 30.0 } * KNOB_SCALE),
            ],
            if major { 2.0 * KNOB_SCALE } else { KNOB_SCALE },
        )
    })
}

/// 全パラメーターで共通のオーバーレイ寸法（論理ポイント）。
const OVERLAY_SIZE: egui::Vec2 = egui::vec2(224.0, 60.0);

pub(super) fn overlay_rect(knob: egui::Rect, viewport: egui::Rect) -> egui::Rect {
    let above = knob.top() - 6.0 - OVERLAY_SIZE.y;
    let min = egui::pos2(
        knob.center().x - OVERLAY_SIZE.x / 2.0,
        if above < viewport.top() {
            knob.bottom() + 6.0
        } else {
            above
        },
    );
    egui::Rect::from_min_size(
        egui::pos2(
            min.x
                .clamp(viewport.left(), viewport.right() - OVERLAY_SIZE.x),
            min.y
                .clamp(viewport.top(), viewport.bottom() - OVERLAY_SIZE.y),
        ),
        OVERLAY_SIZE,
    )
}

/// 吸着区間の両端から隣のtickへ抜ける。余った移動量は次のtickへ持ち越す。
pub(super) fn move_tick(index: usize, mut tick: u32, mut remainder: f32, dy: f32) -> (u32, f32) {
    let max = parameters::max_tick(index);
    let mut pixels = -dy;
    while pixels != 0.0 {
        let detent = is_detent(index, tick);
        if !detent {
            pixels += remainder;
            remainder = 0.0;
            if (tick == 0 && pixels < 0.0) || (tick == max && pixels > 0.0) {
                return (tick, 0.0);
            }
        }
        let increasing = pixels > 0.0;
        let distance = if detent {
            if increasing {
                KNOB_DETENT_PIXELS as f32 - remainder
            } else {
                remainder
            }
        } else {
            KNOB_PIXELS_PER_TICK[index] as f32
        };
        if pixels.abs() < distance {
            return (tick, remainder + pixels);
        }
        if increasing {
            tick += 1;
            pixels -= distance;
        } else {
            tick -= 1;
            pixels += distance;
        }
        remainder = if is_detent(index, tick) && !increasing {
            KNOB_DETENT_PIXELS as f32
        } else {
            0.0
        };
    }
    (tick, remainder)
}

impl Editor {
    pub(super) fn knob(&self, ui: &mut egui::Ui, index: usize, selected: f64, width: f32) {
        let (area, _) =
            ui.allocate_exact_size(egui::vec2(width, KNOB_CELL.y), egui::Sense::hover());
        let rect = egui::Rect::from_center_size(
            egui::pos2(area.center().x, area.top() + KNOB_CENTER_Y),
            egui::vec2(50.0, 50.0),
        );
        let mut state = self.state.borrow_mut();
        state.knobs[index] = rect;
        let drag = state.drag.as_ref().filter(|d| d.index == index);
        let tick = drag.map_or_else(|| parameters::to_tick(index, selected), |d| d.tick);
        let center = (rect.center().to_vec2() * UI_SCALE).round().to_pos2() / UI_SCALE;
        let painter = ui.painter().clone();
        self.fixed(&painter, Layer::Base, |painter| {
            let size = egui::vec2(72.0, 72.0) / UI_SCALE;
            painter.image(
                state.knob_texture.id(),
                egui::Rect::from_center_size(center, size),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            for (points, width) in knob_mark_segments(index, center) {
                painter.line_segment(points, egui::Stroke::new(width, KNOB_INK));
            }
        });
        self.indicators
            .borrow_mut()
            .draw(&painter, index, tick, center);
        self.fixed(&painter, Layer::Base, |painter| {
            let (label_position, label_align) = if matches!(index, 13 | 21) {
                let marks_left = knob_mark_segments(index, center)
                    .map(|([_, end], width)| end.x - width / 2.0)
                    .fold(center.x - 22.0 * KNOB_BODY_SCALE, f32::min);
                (
                    egui::pos2(marks_left - GAP / 2.0, center.y),
                    egui::Align2::RIGHT_CENTER,
                )
            } else {
                (
                    egui::pos2(center.x, area.top() + 60.0),
                    egui::Align2::CENTER_CENTER,
                )
            };
            painter.text(
                label_position,
                label_align,
                KNOB_NAMES[index],
                egui::FontId::proportional(FONT_SIZE),
                KNOB_INK,
            );
        });
        if let Some(drag) = drag {
            let value = if drag.changed {
                parameters::tick_to_plain(index, tick)
            } else {
                parameters::to_plain(index, selected)
            };
            let value_label = if let Some(label) = parameters::choices(index).get(tick as usize) {
                (*label).to_owned()
            } else if parameters::is_volume(index) && value == f64::NEG_INFINITY {
                "−∞ dB".to_owned()
            } else {
                let number = format!("{value:.3}");
                format!(
                    "{} {}",
                    number.trim_end_matches('0').trim_end_matches('.'),
                    parameters::unit(index)
                )
            };
            let label = format!("{}\n{}", NAMES[index], value_label.trim_end());
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::unique("knob-value"),
            ));
            let mut layout = egui::text::LayoutJob::simple(
                label,
                egui::FontId::proportional(FONT_SIZE),
                egui::Color32::WHITE,
                f32::INFINITY,
            );
            layout.halign = egui::Align::Center;
            let text = painter.layout_job(layout);
            let bounds = overlay_rect(rect, ui.ctx().viewport_rect());
            painter.rect_filled(bounds, 5.0, OVERLAY_BACKGROUND);
            painter.galley(
                egui::pos2(bounds.center().x, bounds.center().y - text.size().y / 2.0),
                text,
                egui::Color32::WHITE,
            );
        }
    }

    pub(super) fn begin_drag(&self, index: usize) {
        if parameters::EFFECT_SLOTS.iter().any(|indices| {
            indices[1..].contains(&index)
                && parameters::to_tick(indices[0], self.parameters.get(indices[0])) == 0
        }) {
            return;
        }
        self.end_drag();
        let Some(anchor) = self.drag_pointer_position() else {
            return;
        };
        let selected = self.parameters.get(index);
        if !self.edits.push(Edit::Begin(index)) {
            return;
        }
        let tick = parameters::to_tick(index, selected);
        self.state.borrow_mut().drag = Some(DragState {
            #[cfg(target_os = "windows")]
            keyboard_focus: self.keyboard_focus(),
            index,
            tick,
            remainder: if is_detent(index, tick) {
                KNOB_DETENT_PIXELS as f32 / 2.0
            } else {
                0.0
            },
            anchor,
            changed: false,
        });
        if !self.begin_drag_input() {
            self.end_drag();
        }
        self.window.request_redraw();
    }

    pub(super) fn move_drag(&self) {
        let Some(position) = self.current_drag_position() else {
            self.end_drag();
            return;
        };
        let anchor = {
            let mut state = self.state.borrow_mut();
            let Some(drag) = state.drag.as_mut() else {
                return;
            };
            let (tick, rest) = move_tick(
                drag.index,
                drag.tick,
                drag.remainder,
                position.y - drag.anchor.y,
            );
            drag.remainder = rest;
            if tick != drag.tick {
                drag.tick = tick;
                drag.changed = true;
                self.edits.push(Edit::Value(parameters::to_normalized(
                    drag.index,
                    parameters::tick_to_plain(drag.index, tick),
                )));
            }
            drag.anchor
        };
        // OSの現在位置を使うため、引き戻しの通知や溜まった移動イベントを二重計上しない。
        if position != anchor && !self.warp_drag_pointer(anchor) {
            self.end_drag();
        }
        self.window.request_redraw();
    }

    pub(super) fn end_drag(&self) {
        let drag = self.state.borrow_mut().drag.take();
        if let Some(drag) = drag {
            self.end_drag_input();
            self.edits.push(Edit::End(drag.changed.then(|| {
                parameters::to_normalized(
                    drag.index,
                    parameters::tick_to_plain(drag.index, drag.tick),
                )
            })));
            self.window.request_redraw();
        }
    }
}
