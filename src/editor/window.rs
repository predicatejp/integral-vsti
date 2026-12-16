// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 子ウィンドウの描画、入力イベント、タイマーの処理。

#[cfg(target_os = "windows")]
use super::gl_context;
use super::{Editor, UI_SCALE};
use crate::parameters;
use baseview::{
    Event, EventStatus, HandlerError, MouseButton, MouseEvent, WindowEvent, WindowHandler,
};
use keyboard_types::{Key, KeyState, KeyboardEvent, Modifiers, NamedKey};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

impl Editor {
    fn cancel_interaction(&self) {
        self.end_drag();
        egui::Popup::close_all(&self.context);
        // 取消後の解放を新しいクリックとして処理しない。
        self.context
            .input_mut(|input| input.pointer = egui::PointerState::default());
        self.input
            .borrow_mut()
            .events
            .retain(|event| !matches!(event, egui::Event::PointerButton { .. }));
        self.window.request_redraw();
    }

    fn keyboard_input(&self, event: KeyboardEvent) -> EventStatus {
        if event.state == KeyState::Down
            && event.key == Key::Named(NamedKey::Escape)
            && (self.state.borrow().drag.is_some() || egui::Popup::is_any_open(&self.context))
        {
            self.cancel_interaction();
            return EventStatus::Captured;
        }
        if !self.context.egui_wants_keyboard_input() || event.is_composing {
            return EventStatus::Ignored;
        }
        let modifiers = egui::Modifiers {
            alt: event.modifiers.contains(Modifiers::ALT),
            ctrl: event.modifiers.contains(Modifiers::CONTROL),
            shift: event.modifiers.contains(Modifiers::SHIFT),
            command: event.modifiers.contains(Modifiers::CONTROL),
            mac_cmd: false,
        };
        let key = match &event.key {
            Key::Named(NamedKey::Enter) => Some(egui::Key::Enter),
            Key::Named(NamedKey::Escape) => Some(egui::Key::Escape),
            Key::Named(NamedKey::Tab) => Some(egui::Key::Tab),
            Key::Named(NamedKey::ArrowLeft) => Some(egui::Key::ArrowLeft),
            Key::Named(NamedKey::ArrowRight) => Some(egui::Key::ArrowRight),
            Key::Named(NamedKey::ArrowUp) => Some(egui::Key::ArrowUp),
            Key::Named(NamedKey::ArrowDown) => Some(egui::Key::ArrowDown),
            Key::Named(NamedKey::Home) => Some(egui::Key::Home),
            Key::Named(NamedKey::End) => Some(egui::Key::End),
            _ => None,
        };
        let mut input = self.input.borrow_mut();
        input.events.push(egui::Event::ModifiersChanged(modifiers));
        let pressed = event.state == KeyState::Down;
        if let Some(key) = key {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: event.repeat,
                modifiers,
            });
        }
        self.window.request_redraw();
        EventStatus::Captured
    }
}

impl WindowHandler for Editor {
    fn draw(&self) -> Result<(), HandlerError> {
        // 借用をフレーム全体で保持し、OSやドライバーからの再入は次の描画へ回す。
        // 失敗時の早期returnでもRefMutが解放され、次の描画を受け付けられる。
        let Ok(mut painter) = self.painter.try_borrow_mut() else {
            // 再入側のフレーム終了に再描画要求を消費させず、復帰後に配送する。
            self.window.request_redraw_after(Duration::ZERO);
            return Ok(());
        };
        let size = self.window.size().physical;
        let mut input = self.input.borrow_mut().take();
        input.time = Some(self.start.elapsed().as_secs_f64());
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(UI_SCALE);
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(size.width as f32, size.height as f32) / UI_SCALE,
        ));
        input.max_texture_side = Some(painter.max_texture_side());
        let selected = self.parameters.snapshot();
        self.end_hidden_drag(&selected);
        self.state.borrow_mut().knobs.fill(egui::Rect::NOTHING);
        self.displayed.set(selected);
        let voice_count = self.active_voices.load(Ordering::Relaxed);
        self.displayed_voices.set(voice_count);
        let key = [
            size.width,
            size.height,
            UI_SCALE.to_bits(),
            parameters::to_tick(42, selected[42]),
            parameters::to_tick(43, selected[43]),
            parameters::to_tick(44, selected[44]),
            u32::from(parameters::to_tick(9, selected[9]) == 0),
            u32::from(parameters::to_tick(34, selected[34]) == 0),
        ];
        self.fixed.borrow_mut().begin(key);
        let mut output = self.context.run_ui(input, |ui| {
            self.draw_panel(ui, [size.width, size.height], &selected, voice_count);
        });
        let shapes = self
            .context
            .tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point);
        #[cfg(target_os = "windows")]
        let _restore = gl_context::RestoreContext::capture();
        // SAFETY: GL処理をこの描画呼び出し内に限定する。Windowsでは元の設定を復元する。
        unsafe {
            self.gl.make_current()?;
        }
        painter.clear([size.width, size.height], [0.0, 0.0, 0.0, 1.0]);
        self.fixed.borrow_mut().paint(
            &mut painter,
            &self.context,
            [size.width, size.height],
            &mut output,
            &shapes,
        );
        let result = self.gl.swap_buffers();
        // SAFETY: 上で有効にした同じコンテキスト。
        unsafe {
            self.gl.make_not_current()?;
        }
        result?;
        if self.context.has_requested_repaint() {
            self.window.request_redraw();
        }
        Ok(())
    }

    fn resized(&self, _: baseview::WindowSize) -> Result<(), HandlerError> {
        Ok(())
    }

    fn on_event(&self, event: Event) -> EventStatus {
        let event = match event {
            Event::Keyboard(event) => return self.keyboard_input(event),
            Event::Window(WindowEvent::Focused | WindowEvent::Unfocused) => {
                let focused = matches!(event, Event::Window(WindowEvent::Focused))
                    || (self.state.borrow().drag.is_some() && self.drag_has_focus());
                if !focused {
                    self.cancel_interaction();
                }
                self.input.borrow_mut().focused = focused;
                egui::Event::WindowFocused(focused)
            }
            Event::Window(WindowEvent::WillClose) => {
                self.cancel_interaction();
                return EventStatus::Captured;
            }
            Event::Mouse(MouseEvent::CursorMoved { position, .. }) => {
                if self.state.borrow().drag.is_some() {
                    self.move_drag();
                    return EventStatus::Captured;
                }
                let pos = egui::pos2(position.x as f32 / UI_SCALE, position.y as f32 / UI_SCALE);
                self.pointer.set(pos);
                egui::Event::PointerMoved(pos)
            }
            Event::Mouse(MouseEvent::ButtonPressed {
                button: MouseButton::Left,
                ..
            }) => {
                let index = self
                    .state
                    .borrow()
                    .knobs
                    .iter()
                    .position(|rect| rect.contains(self.pointer.get()));
                if let Some(index) = index.filter(|_| !egui::Popup::is_any_open(&self.context)) {
                    self.begin_drag(index);
                    return EventStatus::Captured;
                }
                egui::Event::PointerButton {
                    pos: self.pointer.get(),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }
            }
            Event::Mouse(MouseEvent::ButtonReleased {
                button: MouseButton::Left,
                ..
            }) => {
                let anchor = self.state.borrow().drag.as_ref().map(|d| d.anchor);
                if let Some(anchor) = anchor {
                    self.warp_drag_pointer(anchor);
                    self.end_drag();
                    return EventStatus::Captured;
                }
                egui::Event::PointerButton {
                    pos: self.pointer.get(),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }
            }
            Event::Mouse(MouseEvent::CursorLeft) => {
                if self.current_drag_position().is_none() {
                    self.end_drag();
                }
                egui::Event::PointerGone
            }
            _ => return EventStatus::Ignored,
        };
        self.input.borrow_mut().events.push(event);
        self.window.request_redraw();
        EventStatus::Captured
    }

    fn on_timer(&self, _: &baseview::TimerHandle) {
        // 描画中のタイマー再入ではホストを呼ばず、編集キューを次の通知まで保持する。
        if self.painter.try_borrow().is_err() {
            return;
        }
        // キーボードフォーカスを取得しないWindowsでは、終了条件もタイマーで確認する。
        #[cfg(target_os = "windows")]
        if self.state.borrow().drag.is_some() && self.current_drag_position().is_none() {
            self.end_drag();
        }
        let peak_changed = {
            let incoming = f32::from_bits(self.output_peak.swap(0, Ordering::Relaxed));
            let mut state = self.state.borrow_mut();
            let now = Instant::now();
            let elapsed = now.duration_since(state.meter_updated).as_secs_f32();
            state.meter_updated = now;
            let peak_db = (20.0 * incoming.max(0.001).log10())
                .min(12.0)
                .max(state.peak_db - 48.0 * elapsed)
                .max(-60.0);
            let changed = peak_db != state.peak_db;
            state.peak_db = peak_db;
            changed
        };
        if peak_changed
            || self.displayed.get() != self.parameters.snapshot()
            || self.displayed_voices.get() != self.active_voices.load(Ordering::Relaxed)
        {
            self.window.request_redraw();
        }
        #[cfg(target_os = "windows")]
        if let Some(view) = self.view.upgrade() {
            // 描画の借用やGL操作が終了した後、ホストのUIスレッドから通知する。
            view.poll();
        }
    }
}
