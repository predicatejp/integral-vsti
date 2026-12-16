// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! Note、発振器、Amp、Filter、EQ の見出し・選択欄・ノブの配置。

use super::{
    CHOICE_HEIGHT, Editor, FONT_SIZE, GAP, HEADER_HEIGHT, KNOB_CELL, KNOB_CENTER_Y, KNOB_INK,
    fixed::Layer,
};
use crate::parameters;

/// 各グループの共通見出し。Osc1・Eff 1と同じ小さいスタイル。
pub(super) fn panel_heading(painter: &egui::Painter, rect: egui::Rect, title: &str) {
    if !title.is_empty() {
        painter.text(
            rect.min + egui::vec2(GAP, GAP + HEADER_HEIGHT / 2.0),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(FONT_SIZE),
            KNOB_INK,
        );
    }
}

impl Editor {
    pub(super) fn note_group(
        &self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        selected: &[f64; parameters::COUNT],
    ) {
        self.fixed(ui.painter(), Layer::Base, |painter| {
            panel_heading(painter, rect, "Note")
        });
        let choice_width = 112.0;
        let width = (rect.width() - GAP * 2.0 - choice_width) / 3.0;
        let top = rect.top() + GAP * 2.0 + HEADER_HEIGHT;
        for (column, index) in [12, 8, parameters::PORTAMENTO, parameters::PITCH]
            .into_iter()
            .enumerate()
        {
            let left = rect.left() + GAP;
            let area = if index == 12 {
                egui::Rect::from_min_size(
                    egui::pos2(left, top + KNOB_CENTER_Y - CHOICE_HEIGHT / 2.0 + GAP),
                    egui::vec2(choice_width - GAP, CHOICE_HEIGHT),
                )
            } else {
                egui::Rect::from_min_size(
                    egui::pos2(left + choice_width + (column - 1) as f32 * width, top),
                    egui::vec2(width, KNOB_CELL.y),
                )
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                if index == 12 {
                    self.choice(ui, index, selected[index]);
                } else {
                    self.knob(ui, index, selected[index], width);
                }
            });
        }
    }

    pub(super) fn group(
        &self,
        ui: &mut egui::Ui,
        title: &str,
        choices: &[usize],
        rows: &[&[usize]],
        [x, y, width, height]: [f32; 4],
        selected: &[f64; parameters::COUNT],
    ) {
        // 発振器だけは各行に波形の選択欄を置く。
        let row_header_height = if choices.len() > 1 {
            CHOICE_HEIGHT + GAP
        } else {
            0.0
        };
        let row_height = KNOB_CELL.y + row_header_height;
        let header_height = if title.is_empty() { 0.0 } else { HEADER_HEIGHT };
        let row_gap = (height - GAP - header_height - row_height * rows.len() as f32)
            / (rows.len() + 1) as f32;
        let body_y = if row_header_height > 0.0 {
            GAP
        } else {
            GAP + header_height + row_gap
        };
        let row_step = if row_header_height > 0.0 {
            height / rows.len() as f32
        } else {
            row_height + row_gap
        };
        let knob_offset = if row_header_height > 0.0 {
            (row_step - GAP * 2.0 - row_height) / 2.0
        } else {
            0.0
        };
        let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height));
        let off = choices.iter().any(|&index| {
            matches!(index, 9 | 34) && parameters::to_tick(index, selected[index]) == 0
        });
        let painter = ui.painter().clone();
        self.fixed(&painter, Layer::Base, |painter| {
            panel_heading(painter, rect, title)
        });
        for (row, knobs) in rows.iter().enumerate() {
            if knobs.is_empty() {
                continue;
            }
            let row_top = body_y + row as f32 * row_step;
            if row > 0 && row_header_height > 0.0 {
                self.engraved_line(
                    &painter,
                    egui::pos2(rect.left() + GAP, rect.top() + row_top - GAP),
                    egui::pos2(rect.right() - GAP, rect.top() + row_top - GAP),
                );
            }
            let width = (rect.width() - GAP * 2.0) / knobs.len() as f32;
            let mut left = GAP;
            for &index in *knobs {
                let area = egui::Rect::from_min_size(
                    rect.min + egui::vec2(left, row_top + row_header_height + knob_offset),
                    egui::vec2(width, KNOB_CELL.y),
                );
                // EQのMid・Highの手前で帯域を区切る。
                if matches!(index, 37 | 40) {
                    self.engraved_line(&painter, area.left_top(), area.left_bottom());
                }
                left += width;
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    self.knob(ui, index, selected[index], width);
                });
            }
        }
        let choice_rect = |row: usize| {
            let top = if row_header_height > 0.0 {
                rect.top() + body_y + row as f32 * row_step
            } else {
                rect.top() + GAP + (HEADER_HEIGHT - CHOICE_HEIGHT) / 2.0
            };
            let width = (rect.width() - GAP * 2.0).min(130.0);
            egui::Rect::from_min_size(
                egui::pos2(rect.right() - GAP - width, top),
                egui::vec2(width, CHOICE_HEIGHT),
            )
        };
        for (row, &index) in choices.iter().enumerate() {
            let label = match index {
                0 => "Osc1",
                23 => "Osc2",
                26 => "Osc3",
                _ => continue,
            };
            self.fixed(&painter, Layer::Base, |painter| {
                painter.text(
                    egui::pos2(rect.left() + GAP, choice_rect(row).center().y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::proportional(FONT_SIZE),
                    KNOB_INK,
                );
            });
        }
        if off {
            self.dim_group(&painter, rect);
        }
        for (row, &index) in choices.iter().enumerate() {
            ui.scope_builder(egui::UiBuilder::new().max_rect(choice_rect(row)), |ui| {
                self.choice(ui, index, selected[index])
            });
        }
    }
}
