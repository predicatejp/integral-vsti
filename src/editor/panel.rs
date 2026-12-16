// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 操作盤全体と、ロゴ・全体設定・メーターを含む上部バーの配置。

use super::{
    Editor, FONT_SIZE, GAP, HEADER_HEIGHT, KNOB_CELL, KNOB_CENTER_Y, KNOB_INK, TITLE_BAR_HEIGHT,
    UI_SCALE, edits::Edit, fixed::Layer, released_inside,
};
use crate::parameters;
use std::sync::atomic::Ordering;

impl Editor {
    pub(super) fn draw_panel(
        &self,
        ui: &mut egui::Ui,
        [width, height]: [u32; 2],
        selected: &[f64; parameters::COUNT],
        voice_count: u32,
    ) {
        self.fixed
            .borrow()
            .image(ui.painter(), Layer::Base, ui.max_rect());
        self.fixed(ui.painter(), Layer::Base, |painter| {
            self.paint_panel_background(painter, ui.max_rect(), egui::Color32::WHITE)
        });
        let oscillator_width = GAP * 2.0 + KNOB_CELL.x * 4.0;
        let filter_width = GAP * 2.0 + KNOB_CELL.x * 6.0;
        let center_x = GAP + oscillator_width + GAP;
        let effects_x = center_x + filter_width + GAP;
        // 2段配置の最大4ノブと、種類選択・交換ボタンが収まる幅。
        let side_width = GAP * 2.0 + 64.0 * 4.0;
        let title = egui::Rect::from_min_size(
            egui::vec2(GAP, GAP).to_pos2(),
            egui::vec2(width as f32 / UI_SCALE - GAP * 2.0, TITLE_BAR_HEIGHT),
        );
        self.title_bar(
            ui,
            title,
            center_x + filter_width,
            effects_x + (side_width - 254.0) / 2.0,
            selected,
            voice_count,
        );
        let painter = ui.painter().clone();
        let left_top = title.bottom() + GAP;
        let full_height = height as f32 / UI_SCALE - left_top - GAP;
        let eq_height = GAP * 3.0 + HEADER_HEIGHT + KNOB_CELL.y;
        let note_height = GAP * 3.0 + HEADER_HEIGHT + KNOB_CELL.y;
        let amp_top = left_top + note_height + GAP;
        let panel_height = full_height - GAP - eq_height;
        // 各グループを囲まず、共有する余白の中央に一本ずつ溝を置く。
        let top_line = left_top - GAP / 2.0;
        let eq_line = left_top + panel_height + GAP / 2.0;
        let center_line = center_x - GAP / 2.0;
        let effects_line = effects_x - GAP / 2.0;
        for (start, end) in [
            (
                egui::pos2(GAP, top_line),
                egui::pos2(title.right(), top_line),
            ),
            (
                egui::pos2(center_line, top_line),
                egui::pos2(center_line, eq_line),
            ),
            (
                egui::pos2(effects_line, top_line),
                egui::pos2(effects_line, left_top + full_height),
            ),
            (egui::pos2(GAP, eq_line), egui::pos2(effects_line, eq_line)),
        ] {
            self.engraved_line(&painter, start, end);
        }
        for y in [amp_top - GAP / 2.0, amp_top + note_height + GAP / 2.0] {
            self.engraved_line(
                &painter,
                egui::pos2(center_line, y),
                egui::pos2(effects_line, y),
            );
        }
        self.note_group(
            ui,
            egui::Rect::from_min_size(
                egui::pos2(center_x, left_top),
                egui::vec2(filter_width, note_height),
            ),
            selected,
        );
        // NoteとAmpは1行分の同じ高さとし、SensもAHDSRと同じ行へ置く。
        let amp_height = note_height;
        let filter_height = panel_height - note_height - amp_height - GAP * 2.0;
        self.group(
            ui,
            "",
            &[0, 23, 26],
            &[&[6, 7, 20, 22], &[24, 25, 29], &[27, 28, 30]],
            [GAP, left_top, oscillator_width, panel_height],
            selected,
        );
        self.group(
            ui,
            "Amp",
            &[],
            &[&[1, 2, 3, 4, 5, 130]],
            [center_x, amp_top, filter_width, amp_height],
            selected,
        );
        self.group(
            ui,
            "Filter",
            &[9],
            &[&[10, 11, 19, 131], &[14, 15, 16, 17, 18]],
            [
                center_x,
                amp_top + amp_height + GAP,
                filter_width,
                filter_height,
            ],
            selected,
        );
        let effect_height = full_height / 3.0;
        for slot in 0..parameters::EFFECT_SLOTS.len() {
            self.effect_group(
                ui,
                slot,
                [
                    effects_x,
                    left_top + effect_height * slot as f32,
                    side_width,
                    effect_height,
                ],
                selected,
            );
        }
        self.group(
            ui,
            "EQ",
            &[34],
            &[&[35, 36, 37, 38, 39, 40, 41]],
            [
                GAP,
                left_top + panel_height + GAP,
                effects_x - GAP * 2.0,
                eq_height,
            ],
            selected,
        );
        self.fixed.borrow_mut().finish(ui.painter(), ui.max_rect());
    }

    fn title_bar(
        &self,
        ui: &mut egui::Ui,
        title: egui::Rect,
        controls_right: f32,
        meter_x: f32,
        selected: &[f64; parameters::COUNT],
        voice_count: u32,
    ) {
        let painter = ui.painter().clone();
        self.fixed(&painter, Layer::Base, |painter| {
            let state = self.state.borrow();
            let logo = &state.logo_texture;
            let logo_size = logo.size_vec2() / UI_SCALE;
            let min = title.left_center() + egui::vec2(-GAP, -logo_size.y / 2.0);
            let min = (min.to_vec2() * UI_SCALE).round().to_pos2() / UI_SCALE;
            painter.image(
                logo.id(),
                egui::Rect::from_min_size(min, logo_size),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            let mut version = egui::text::LayoutJob::simple_singleline(
                env!("INTEGRAL_DISPLAY_VERSION").to_owned(),
                egui::FontId::proportional(FONT_SIZE * 0.75),
                KNOB_INK,
            );
            version.halign = egui::Align::RIGHT;
            let version = painter.layout_job(version);
            // 文字列はビルド時に非空へ確定する。ロゴ素材の右端226pxから6px空け、
            // SVGの文字基準線に対応する素材内42pxへフォントのベースラインを揃える。
            let row = &version.rows[0];
            let baseline = row.pos.y + row.glyphs[0].pos.y;
            let position = min
                + egui::vec2(
                    232.0 / UI_SCALE + version.size().x,
                    42.0 / UI_SCALE - baseline,
                );
            painter.galley(position, version, KNOB_INK);
        });
        let button_size = egui::vec2(64.0, 32.0);
        let reset_rect = egui::Rect::from_min_size(
            egui::pos2(
                controls_right - GAP - button_size.x,
                title.center().y - button_size.y / 2.0,
            ),
            button_size,
        );
        let limiter_rect = egui::Rect::from_min_size(
            egui::pos2(reset_rect.left() - GAP - button_size.x, reset_rect.top()),
            button_size,
        );
        // ラベル32pxとノブの間をGAPとし、2組を中央列へ収める。
        let control_width = 32.0 + GAP + KNOB_CELL.x;
        for (column, index) in [13, 21].into_iter().enumerate() {
            let right = limiter_rect.left() - GAP * 2.5 - control_width * (1 - column) as f32;
            let area = egui::Rect::from_min_size(
                egui::pos2(right - KNOB_CELL.x, title.center().y - KNOB_CENTER_Y),
                KNOB_CELL,
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                self.knob(ui, index, selected[index], KNOB_CELL.x);
            });
        }
        let limiter_tick = parameters::to_tick(108, selected[108]);
        let limiter = self.button(ui, limiter_rect, "Limiter", Some(limiter_tick != 0));
        let reset = self.button(ui, reset_rect, "Reset", None);
        // 押したボタンの内側で離したときに確定する。
        if released_inside(&limiter) {
            self.edits.push(Edit::Set(
                108,
                parameters::to_normalized(108, f64::from(1 - limiter_tick)),
            ));
            limiter.surrender_focus();
        }
        if released_inside(&reset) {
            self.reset_requested.store(true, Ordering::Relaxed);
            self.state.borrow_mut().peak_db = -60.0;
            reset.surrender_focus();
        }
        self.draw_meters(
            &painter,
            egui::Rect::from_min_size(
                egui::pos2(meter_x, reset_rect.top()),
                egui::vec2(254.0, button_size.y),
            ),
            voice_count,
        );
    }

    pub(super) fn paint_panel_background(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        tint: egui::Color32,
    ) {
        // 全画面画像を物理pxと等倍で描き、Off表示も同じ位置の模様を使う。
        let texture = &self.state.borrow().panel_texture;
        let scale = egui::Vec2::splat(self.context.pixels_per_point()) / texture.size_vec2();
        let uv = egui::Rect::from_min_max(
            (rect.min.to_vec2() * scale).to_pos2(),
            (rect.max.to_vec2() * scale).to_pos2(),
        );
        painter.image(texture.id(), rect, uv, tint);
    }

    pub(super) fn dim_group(&self, painter: &egui::Painter, rect: egui::Rect) {
        // 同じ位置の背景との50%合成で、影や文字を含む全体を薄くする。
        self.fixed(painter, Layer::Controls, |painter| {
            self.paint_panel_background(
                painter,
                rect.expand(1.0),
                egui::Color32::WHITE.gamma_multiply(0.5),
            );
        });
    }
}
