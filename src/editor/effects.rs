// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! エフェクト各段の表示項目、Mix、スロット交換ボタンの配置。

use super::{
    CHOICE_HEIGHT, Editor, GAP, HEADER_HEIGHT, KNOB_CELL, KNOB_CENTER_Y, UI_SCALE, edits::Edit,
    fixed::Layer, group::panel_heading, released_inside, skin,
};
use crate::{effects::EffectType, parameters};

/// 各番号は EFFECT_SLOTS 内の位置。行ごとの左から右への表示順を保持する。
pub(super) struct EffectLayout {
    pub(super) choice: Option<usize>,
    pub(super) rows: &'static [&'static [usize]],
    pub(super) mix: Option<usize>,
}

impl EffectLayout {
    pub(super) fn new(kind: EffectType) -> Self {
        match kind {
            EffectType::Off => Self {
                choice: None,
                rows: &[],
                mix: None,
            },
            EffectType::Chorus => Self {
                choice: None,
                rows: &[&[12, 13, 16], &[14, 15]],
                mix: Some(17),
            },
            EffectType::Compressor => Self {
                choice: None,
                rows: &[&[23, 24, 27], &[25, 26, 28]],
                mix: Some(29),
            },
            EffectType::Delay => Self {
                choice: Some(7),
                rows: &[&[4], &[5]],
                mix: Some(6),
            },
            EffectType::Distortion => Self {
                choice: Some(1),
                rows: &[&[2]],
                mix: Some(3),
            },
            EffectType::Phaser => Self {
                choice: None,
                rows: &[&[18, 19], &[20, 21]],
                mix: Some(22),
            },
            EffectType::Reverb => Self {
                choice: None,
                rows: &[&[10, 8, 9]],
                mix: Some(11),
            },
        }
    }

    fn for_slot(slot: usize, selected: &[f64; parameters::COUNT]) -> Self {
        let index = parameters::EFFECT_SLOTS[slot][0];
        let kind = parameters::to_plain(index, selected[index]) as usize;
        Self::new(parameters::EFFECT_TYPES[kind])
    }

    pub(super) fn shows_knob(&self, position: usize) -> bool {
        self.mix == Some(position) || self.rows.iter().any(|row| row.contains(&position))
    }
}

impl Editor {
    /// 種類切替で非表示になったノブは、次の配置を描く前に編集を終了する。
    pub(super) fn end_hidden_drag(&self, selected: &[f64; parameters::COUNT]) {
        let Some(index) = self.state.borrow().drag.as_ref().map(|drag| drag.index) else {
            return;
        };
        for (slot, indices) in parameters::EFFECT_SLOTS.iter().enumerate() {
            let Some(position) = indices.iter().position(|&id| id == index) else {
                continue;
            };
            if !EffectLayout::for_slot(slot, selected).shows_knob(position) {
                self.end_drag();
            }
            break;
        }
    }

    pub(super) fn effect_group(
        &self,
        ui: &mut egui::Ui,
        slot: usize,
        [x, y, width, height]: [f32; 4],
        selected: &[f64; parameters::COUNT],
    ) {
        let indices = &parameters::EFFECT_SLOTS[slot];
        let layout = EffectLayout::for_slot(slot, selected);
        let kind = indices[0];
        let off = parameters::to_tick(kind, selected[kind]) == 0;
        let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height));
        let painter = ui.painter().clone();
        if slot > 0 {
            self.engraved_line(
                &painter,
                egui::pos2(rect.left() + GAP, rect.top()),
                egui::pos2(rect.right() - GAP, rect.top()),
            );
        }
        self.fixed(&painter, Layer::Base, |painter| {
            panel_heading(painter, rect, ["Eff 1", "Eff 2", "Eff 3"][slot])
        });

        let choice_width = if layout.choice.is_some() {
            90.0 + GAP
        } else {
            0.0
        };
        let rows = layout.rows.len() as f32;
        let row_gap = (height - GAP - HEADER_HEIGHT - KNOB_CELL.y * rows) / (rows + 1.0);
        for (row, knobs) in layout.rows.iter().enumerate() {
            let top = GAP + HEADER_HEIGHT + row_gap + row as f32 * (KNOB_CELL.y + row_gap);
            let width = (rect.width() - GAP * 2.0 - choice_width - (KNOB_CELL.x + GAP * 2.0))
                / knobs.len() as f32;
            let mut left = GAP + choice_width;
            for &position in *knobs {
                let index = indices[position];
                let area = egui::Rect::from_min_size(
                    rect.min + egui::vec2(left, top),
                    egui::vec2(width, KNOB_CELL.y),
                );
                left += width;
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    self.knob(ui, index, selected[index], width);
                });
            }
        }
        // OffにはMix値の割当がない。共通の目盛り・形状だけを0位置で表示する。
        let mix = indices[layout.mix.unwrap_or(3)];
        let centered_row_y = (height + GAP + HEADER_HEIGHT - KNOB_CELL.y) / 2.0;
        self.effect_mix(ui, rect, centered_row_y, mix, selected[mix], off);
        if off {
            self.dim_group(&painter, rect);
        }
        let width = (rect.width() - GAP * 2.0).min(150.0);
        let selector = egui::Rect::from_min_size(
            egui::pos2(rect.right() - GAP - width - 60.0, rect.top() + GAP),
            egui::vec2(width, CHOICE_HEIGHT),
        );
        let selector = ui
            .scope_builder(egui::UiBuilder::new().max_rect(selector), |ui| {
                self.choice(ui, kind, selected[kind])
            })
            .inner;
        if let Some(position) = layout.choice {
            let index = indices[position];
            let area = egui::Rect::from_min_size(
                rect.min + egui::vec2(GAP, centered_row_y + KNOB_CENTER_Y - CHOICE_HEIGHT / 2.0),
                egui::vec2(choice_width - GAP, CHOICE_HEIGHT),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                self.choice(ui, index, selected[index])
            });
        }
        self.effect_buttons(ui, rect, selector, slot);
    }

    fn effect_mix(
        &self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        centered_row_y: f32,
        index: usize,
        selected: f64,
        off: bool,
    ) {
        let painter = ui.painter().clone();
        let area = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - GAP - KNOB_CELL.x,
                rect.top() + centered_row_y,
            ),
            KNOB_CELL,
        );
        self.engraved_line(
            &painter,
            egui::pos2(area.left() - GAP, rect.top() + HEADER_HEIGHT + GAP * 2.0),
            egui::pos2(area.left() - GAP, rect.bottom() - GAP),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            self.knob(ui, index, if off { 0.0 } else { selected }, KNOB_CELL.x);
        });
        if off {
            let empty = egui::Rect::from_min_max(
                rect.min + egui::vec2(GAP, HEADER_HEIGHT + GAP * 2.0),
                egui::pos2(area.left() - GAP * 2.0, rect.bottom() - GAP),
            );
            self.fixed(&painter, Layer::Base, |painter| {
                let state = self.state.borrow();
                let logo = &state.logo_texture;
                // 透明な余白だけを除き、1pxの彫り込み陰影を物理ピクセル等倍で保つ。
                let crop = egui::Rect::from_min_max(egui::pos2(32.0, 8.0), egui::pos2(226.0, 53.0));
                let size = crop.size() / UI_SCALE;
                let min = ((empty.center() - size / 2.0).to_vec2() * UI_SCALE)
                    .round()
                    .to_pos2()
                    / UI_SCALE;
                painter.image(
                    logo.id(),
                    egui::Rect::from_min_size(min, size),
                    egui::Rect::from_min_max(
                        (crop.min.to_vec2() / logo.size_vec2()).to_pos2(),
                        (crop.max.to_vec2() / logo.size_vec2()).to_pos2(),
                    ),
                    egui::Color32::WHITE,
                );
            });
        }
    }

    fn effect_buttons(
        &self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        selector: egui::Rect,
        slot: usize,
    ) {
        // 端では対応する方向だけ無効化する。選択と内部設定を一緒に移動する。
        for direction in 0..2 {
            let area = egui::Rect::from_min_size(
                egui::pos2(
                    rect.right() - GAP - 52.0 + direction as f32 * 28.0,
                    selector.top(),
                ),
                egui::vec2(24.0, selector.height()),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                let enabled = if direction == 0 { slot > 0 } else { slot < 2 };
                let response = ui
                    .add_enabled_ui(enabled, |ui| self.button(ui, area, "", None))
                    .inner;
                let arrow = |painter: &egui::Painter, center: egui::Pos2| {
                    let sign = if direction == 0 { -1.0 } else { 1.0 };
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            center + egui::vec2(0.0, sign * 5.0),
                            center + egui::vec2(-5.0, -sign * 3.0),
                            center + egui::vec2(5.0, -sign * 3.0),
                        ],
                        if enabled {
                            skin::BUTTON_TEXT
                        } else {
                            egui::Color32::from_gray(115)
                        },
                        egui::Stroke::NONE,
                    ));
                };
                self.fixed(ui.painter(), Layer::Controls, |painter| {
                    arrow(painter, response.rect.center())
                });
                if response.is_pointer_button_down_on() {
                    self.front(ui.painter(), || {
                        arrow(
                            ui.painter(),
                            response.rect.center() + egui::vec2(0.0, 1.0 / UI_SCALE),
                        )
                    });
                }
                if released_inside(&response) {
                    self.edits.push(Edit::SwapEffects(if direction == 0 {
                        slot - 1
                    } else {
                        slot
                    }));
                    response.surrender_focus();
                }
            });
        }
    }
}
