// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! カテゴリ別のノブ・ドロップダウンとOpenGL描画を接続する。

pub(crate) mod edits;
mod effects;
mod fixed;
#[cfg(target_os = "windows")]
pub(crate) mod gl_context;
mod group;
mod indicator;
mod knob;
mod lcd;
#[cfg(target_os = "windows")]
mod paint;
mod panel;
mod pointer;
mod skin;
mod surfaces;
#[cfg(test)]
mod tests;
mod window;

use crate::parameters::{self, SharedParameters};
use baseview::{HandlerError, WindowContext};
use edits::Edits;
use skin::released_inside;
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

/// ノブの表示名。ホスト公開名とオーバーレイはparameters::NAMESを使う。
const KNOB_NAMES: [&str; parameters::COUNT] = [
    "Waveform", "A", "H", "D", "S", "R", "Uni", "Det", "Poly", "Filter", "F", "Res", "Phase",
    "Vol", "A", "H", "D", "S", "R", "Amt", "Width", "Pan", "Vol", "Waveform", "Tune", "Vol",
    "Waveform", "Tune", "Vol", "Mod", "Mod", "Clipper", "Gain", "Mix", "Enable", "Low F", "Low G",
    "Mid F", "Mid G", "Mid Q", "High F", "High G", "Effect 1", "Effect 2", "Effect 3", "Clipper",
    "Gain", "Mix", "Clipper", "Gain", "Mix", "Time", "Fdbk", "Mix", "Time", "Fdbk", "Mix", "Time",
    "Fdbk", "Mix", "Stereo", "Stereo", "Stereo", "Dec", "Damp", "Size", "Mix", "Dec", "Damp",
    "Size", "Mix", "Dec", "Damp", "Size", "Mix", "Time", "Depth", "Rate", "Det", "Fdbk", "Mix",
    "Time", "Depth", "Rate", "Det", "Fdbk", "Mix", "Time", "Depth", "Rate", "Det", "Fdbk", "Mix",
    "Center", "Depth", "Rate", "Fdbk", "Mix", "Center", "Depth", "Rate", "Fdbk", "Mix", "Center",
    "Depth", "Rate", "Fdbk", "Mix", "Limiter", "Thrs", "Ratio", "A", "R", "Knee", "Gain", "Mix",
    "Thrs", "Ratio", "A", "R", "Knee", "Gain", "Mix", "Thrs", "Ratio", "A", "R", "Knee", "Gain",
    "Mix", "Sens", "Sens", "Porta", "Pitch",
];

/// 各ノブの1tickに必要な上下移動量（物理px、正の整数）。
const KNOB_PIXELS_PER_TICK: [u32; parameters::COUNT] = [
    4, 3, 3, 3, 4, 3, 32, 4, 8, 4, 2, 2, 4, 2, // Osc1 / Amp / Filter / Master
    3, 3, 3, 4, 3, 2, 4, 4, 2, // Cutoff envelope / Amount / Width / Pan / Osc1 Vol
    4, 3, 2, 4, 3, 2, 4, 4, // Osc2 / Osc3
    4, 3, 4, // Distortion
    4, 4, 4, 4, 4, 4, 4, 4, // eq
    4, 4, 4, 4, 3, 4, 4, 3, 4, // Effects
    32, 4, 4, 32, 4, 4, 32, 4, 4, // Delay
    4, 4, 4, // Stereo
    4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, // Reverb
    4, 2, 3, 4, 4, 4, 4, 2, 3, 4, 4, 4, 4, 2, 3, 4, 4, 4, // Chorus
    3, 4, 3, 4, 4, 3, 4, 3, 4, 4, 3, 4, 3, 4, 4, // Phaser
    4, // Limiter
    2, 4, 3, 3, 4, 4, 4, // Compressor
    2, 4, 3, 3, 4, 4, 4, // Compressor
    2, 4, 3, 3, 4, 4, 4, // Compressor
    4, 4, // Velocity sensitivity
    3, 4, // Portamento / Pitch
];

/// 吸着中の内部移動量の幅（物理px）。0で小さい側、80で大きい側へ抜ける。
const KNOB_DETENT_PIXELS: u32 = 80;

/// 吸着対象のノブは描画と同じ目盛りを使う。最大・最小値は除外する。
fn is_detent(index: usize, tick: u32) -> bool {
    if tick == 0 || tick == parameters::max_tick(index) {
        return false;
    }
    match parameters::control_kind(index) {
        10 | 19 | 24 | 27 | 13 | 22 | 25 | 28 | 36 | 38 | 41 | 114 => {
            knob_marks(index).0.contains(&tick)
        }
        21 => tick == knob_marks(index).1, // Pan: 中央
        _ => false,
    }
}

/// ノブごとの目盛りと中立値（整数tick）。中立値のない軸は端点0を返す。
fn knob_marks(index: usize) -> (&'static [u32], u32) {
    match parameters::control_kind(index) {
        // 時間: 0 / 10 / 100 / 1000 / 10000 ms。0と隣接する1 msは省く。
        1 | 2 | 3 | 5 | 14 | 15 | 16 | 18 => (&[0, 101, 201, 301, 401], 0),
        4 | 17 => (&[0, 25, 50, 75, 100], 0), // Sustain: 0〜1
        6 => (&[0, 1, 2, 3, 4, 5, 6], 0),     // Unison: 1〜7
        7 | 20 | 33 | 52 | 130 | 131 => (&[0, 25, 50, 75, 100], 0), // Detune / Width / Mix
        parameters::PITCH => (&[0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120], 0),
        8 => (&[0, 7, 15, 23, 31], 0), // Polyphony: 1/8/16/24/32
        // Cutoff: −2〜+8 oct、0 centを強調。
        10 => (
            &[0, 120, 240, 360, 480, 600, 720, 840, 960, 1080, 1200],
            240,
        ),
        11 => (&[0, 50, 150, 450, 950], 0), // Q: 0.5/1/2/5/10
        // −∞と−54〜+12 dBの6 dB刻み。全ての吸着位置に目盛りを置く。
        13 | 22 | 25 | 28 => (
            &[0, 60, 120, 180, 240, 300, 360, 420, 480, 540, 600, 660, 720],
            600,
        ),
        19 => (&[0, 120, 240, 360, 480, 600, 720, 840, 960], 480), // Amount: −4〜+4 oct
        21 => (&[0, 50, 100, 150, 200], 100),                      // Pan: 中央を強調
        24 | 27 => (&[0, 120, 240, 360, 480], 240),                // Tune: −2〜+2 oct
        29 | 30 => (&[0, 50, 100, 150, 200], 0),                   // 位相変調: 0〜2回転、半回転刻み
        32 => (&[0, 60, 120, 180, 240, 300, 360, 420, 480], 0),    // Gain: 6 dB刻み
        35 | 37 | 40 => (&[0, 40, 70, 100, 140, 170, 200, 240, 270, 300], 0),
        36 | 38 | 41 => (&[0, 60, 120, 180, 240, 300, 360], 180),
        39 | 63 => (&[0, 30, 70, 100, 130, 170, 200], 0), // Q / 秒: 1・2・5系列
        109 => (&[0, 60, 120, 180, 240, 300, 360, 420, 480, 540, 600], 0), // Threshold: 6 dB
        110 => (&[0, 10, 30, 70, 190], 0),                // Ratio: 1/2/4/8/20
        113 | 114 => (&[0, 60, 120, 180, 240], 0),        // Knee / Makeup: 6 dB
        93 => (&[0, 75, 175, 250, 325, 400], 0),          // Center: 100/200/500/1000/2000/4000 Hz
        94 => (&[0, 120, 240], 0),                        // Depth: 1200 cent刻み
        75 => (&[0, 49, 99, 199, 399], 0), // Time: 0.1/5/10/20/40 ms。近接する1/2 msは省く。
        76 => (&[0, 100, 200, 500, 1000], 0),
        77 => (&[0, 45, 95, 195, 495], 0),
        78 => (&[0, 50, 100, 150, 200], 100),
        79 => (&[0, 45, 95, 145, 190], 95),
        64 => (&[0, 56, 113, 187, 244, 300], 0), // Damping: 500/1000/2000/5000/10000/20000 Hz
        65 => (&[0, 50, 100, 150], 50),          // Size: 100%
        51 => (&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13], 0), // Delay Time: 全音価。
        _ => (&[], 0),
    }
}

// 操作盤・選択欄・ノブ・オーバーレイで共通の配色。
const PANEL: egui::Color32 = egui::Color32::from_rgb(248, 249, 245);
const INK: egui::Color32 = egui::Color32::from_rgb(23, 43, 38);
const OVERLAY_BACKGROUND: egui::Color32 =
    egui::Color32::from_rgba_unmultiplied_const(23, 43, 38, 204);
const KNOB_INK: egui::Color32 = egui::Color32::from_rgb(28, 34, 39);
const LINE: egui::Color32 = egui::Color32::from_rgb(143, 160, 147);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(20, 96, 76);

/// 外周・グループ間・枠内の左右余白と、基本の縦間隔。
const GAP: f32 = 8.0;
/// 見出し行と選択欄の高さ。選択欄は見出し行の中央に置く。
const HEADER_HEIGHT: f32 = 28.0;
const CHOICE_HEIGHT: f32 = 28.0;
/// 製品名・全体コントロール・メーターを表示する上部バー。
const TITLE_BAR_HEIGHT: f32 = KNOB_CELL.y - GAP;
/// ノブとラベルの高さ。横幅は各行で均等に割り当てる。
const KNOB_CELL: egui::Vec2 = egui::vec2(56.0, 64.0);
const KNOB_CENTER_Y: f32 = 28.0;
const FONT_SIZE: f32 = 16.0;
const HEADING_FONT_SIZE: f32 = 22.0;
/// 目盛りの描画倍率。
const KNOB_SCALE: f32 = 0.82;
/// 銀面・黒い外周・指針・発光線の描画倍率。
const KNOB_BODY_SCALE: f32 = 0.92;

fn knob_direction(position: f32) -> egui::Vec2 {
    let angle = std::f32::consts::PI * (0.75 + 1.5 * position);
    egui::vec2(angle.cos(), angle.sin())
}

/// 1論理ポイント当たりの物理px。描画とポインター座標の換算に共用する。
const UI_SCALE: f32 = 1.2;

struct EditorState {
    /// 画面全体の生成済み金属テクスチャ。画面を開くときに一度だけ読み込む。
    panel_texture: egui::TextureHandle,
    /// SVGの輪郭から生成した透過の彫り込みロゴ。
    logo_texture: egui::TextureHandle,
    /// LCD選択欄のベゼル・表示面・影。端を固定して可変幅へ描く。
    lcd_texture: egui::TextureHandle,
    /// ラバーボタンの固定面・面取り・影。点灯バーは操作状態に応じて重ねる。
    button_texture: egui::TextureHandle,
    /// ノブの固定面と影。配置変更時だけ固定表示へ描く。
    knob_texture: egui::TextureHandle,
    /// 現在操作しているノブ。終了時にtakeして二重終了を防ぐ。
    drag: Option<DragState>,
    /// 最後の描画で配置したノブ。OffスロットのMixは表示専用。
    knobs: [egui::Rect; parameters::COUNT],
    /// 表示中のサンプルピーク（−60〜＋12 dBFS）。操作値ではない。
    peak_db: f32,
    /// ピーク表示の減衰を実時間で計算する直前の更新時刻。
    meter_updated: Instant,
}

struct DragState {
    #[cfg(target_os = "windows")]
    /// 操作開始時のキー入力先と前面ウィンドウ。所有せず変化の検知だけに使う。
    keyboard_focus: [usize; 2],
    /// 操作対象のパラメーター。
    index: usize,
    /// 操作中の整数tick。ホストへの配送遅延で巻き戻さない。
    tick: u32,
    /// 通常時は未消費の符号付き移動量、吸着中は0〜80の内部位置（物理px）。
    remainder: f32,
    /// 入力開始時のクライアント座標。
    anchor: egui::Pos2,
    /// ホストからの連続値を押下だけで丸めないための変更フラグ。
    changed: bool,
}

pub(super) struct Editor {
    #[cfg(target_os = "windows")]
    _paint_completion: paint::PaintCompletion,
    /// 描画スレッド内のノブ操作状態。
    state: RefCell<EditorState>,
    /// 描画スレッド内だけで使う子ウィンドウの操作口。
    window: WindowContext,
    /// この子ウィンドウのOpenGLコンテキスト。
    gl: baseview::gl::GlContext,
    /// eguiのテクスチャ・描画資源。破棄時にもglを有効にする。
    painter: RefCell<egui_glow::Painter>,
    /// 配置が変わるときだけ作り直す固定表示。
    fixed: RefCell<fixed::FixedDisplay>,
    /// 値が変わるノブだけ更新する指針・発光弧。
    indicators: RefCell<indicator::KnobIndicators>,
    /// パラメーター行の配置と操作状態。
    context: egui::Context,
    /// 次フレームへ渡すマウスイベント。
    input: RefCell<egui::RawInput>,
    /// ボタンイベントへ付与する直近の論理ポイント座標。
    pointer: Cell<egui::Pos2>,
    /// eguiへ渡す単調増加時刻の起点。
    start: Instant,
    /// X11の定期コールバックを有効に保つため、画面と同じ寿命で保持する。
    _timer: baseview::TimerHandle,
    /// Controllerと共有する表示値。
    parameters: Arc<SharedParameters>,
    /// 音声ブロック末尾の発音数。描画側は読み取りだけ行う。
    active_voices: Arc<AtomicU32>,
    /// GUIが受け取るまでの左右最大サンプルピーク。非負f32のビット表現。
    output_peak: Arc<AtomicU32>,
    /// 描画側から音声側へ渡すDSPリセット要求。
    reset_requested: Arc<AtomicBool>,
    /// 最後に描画した発音数。変化した場合だけ再描画する。
    displayed_voices: Cell<u32>,
    /// 最後に描画した正規化値。ホスト更新時だけ再描画する。
    displayed: Cell<[f64; parameters::COUNT]>,
    /// ホストUIスレッドへの編集キュー。描画中にはホストを呼ばない。
    edits: Arc<Edits>,
    #[cfg(target_os = "windows")]
    /// Windowsでは同じUIスレッドのウィンドウタイマーから編集を配送する。
    view: std::rc::Weak<super::gui::EditorView>,
}

impl Editor {
    pub(super) fn new(
        window: WindowContext,
        parameters: Arc<SharedParameters>,
        active_voices: Arc<AtomicU32>,
        output_peak: Arc<AtomicU32>,
        reset_requested: Arc<AtomicBool>,
        edits: Arc<Edits>,
        #[cfg(target_os = "windows")] view: std::rc::Weak<super::gui::EditorView>,
    ) -> Result<Self, HandlerError> {
        let gl = window
            .gl_context()
            .ok_or_else(|| std::io::Error::other("OpenGL unavailable"))?;
        #[cfg(target_os = "windows")]
        let paint_completion = paint::PaintCompletion::new(&window)?;
        let timer = window.create_timer(Duration::from_millis(16))?;
        // SAFETY: baseviewの描画スレッドで、このウィンドウのGLだけを使用する。
        let (painter, fixed) = unsafe {
            gl.make_current()?;
            let context =
                egui_glow::glow::Context::from_loader_function_cstr(|s| gl.get_proc_address(s));
            let result =
                egui_glow::Painter::new(Arc::new(context), "", None, false).map(|mut painter| {
                    let size = window.size().physical;
                    let fixed = fixed::FixedDisplay::new(&mut painter, [size.width, size.height]);
                    (painter, fixed)
                });
            // Painter作成の成否にかかわらず、この描画コンテキストを解除する。
            gl.make_not_current()?;
            result?
        };
        let context = egui::Context::default();
        let panel_image =
            egui::ColorImage::from_rgb([1076, 768], include_bytes!("editor/panel-metal.rgb"));
        let panel_texture =
            context.load_texture("panel-metal", panel_image, egui::TextureOptions::NEAREST);
        let knob_texture = context.load_texture(
            "knob-body",
            egui::ColorImage::from_rgba_unmultiplied(
                [72, 72],
                include_bytes!("editor/knob-body.rgba"),
            ),
            egui::TextureOptions::NEAREST,
        );
        let logo_texture = context.load_texture(
            "logo-engraved",
            egui::ColorImage::from_rgba_unmultiplied(
                [256, 60],
                include_bytes!("editor/logo-engraved.rgba"),
            ),
            egui::TextureOptions::NEAREST,
        );
        let lcd_texture = context.load_texture(
            "lcd-display",
            egui::ColorImage::from_rgba_unmultiplied(
                [96, 40],
                include_bytes!("editor/lcd-display.rgba"),
            ),
            egui::TextureOptions::NEAREST,
        );
        let button_texture = context.load_texture(
            "button-rubber",
            egui::ColorImage::from_rgba_unmultiplied(
                [96, 40],
                include_bytes!("editor/button-rubber.rgba"),
            ),
            egui::TextureOptions::NEAREST,
        );
        output_peak.store(0, Ordering::Relaxed);
        let editor = Self {
            #[cfg(target_os = "windows")]
            _paint_completion: paint_completion,
            state: RefCell::new(EditorState {
                panel_texture,
                logo_texture,
                lcd_texture,
                button_texture,
                knob_texture,
                drag: None,
                knobs: [egui::Rect::NOTHING; parameters::COUNT],
                peak_db: -60.0,
                meter_updated: Instant::now(),
            }),
            window,
            gl,
            painter: RefCell::new(painter),
            fixed: RefCell::new(fixed),
            indicators: RefCell::new(indicator::KnobIndicators::default()),
            context,
            input: RefCell::new(egui::RawInput::default()),
            pointer: Cell::new(egui::Pos2::ZERO),
            start: Instant::now(),
            _timer: timer,
            parameters,
            active_voices,
            output_peak,
            reset_requested,
            displayed_voices: Cell::new(u32::MAX),
            displayed: Cell::new([f64::NAN; parameters::COUNT]),
            edits,
            #[cfg(target_os = "windows")]
            view,
        };
        editor.context.set_theme(egui::Theme::Light);
        // ボタンは解放位置で確定する。移動距離・押下時間を取消条件にしない。
        editor.context.options_mut(|options| {
            options.input_options.max_click_dist = f32::INFINITY;
            options.input_options.max_click_duration = f64::INFINITY;
        });
        editor.context.style_mut_of(egui::Theme::Light, |style| {
            for (text_style, font) in &mut style.text_styles {
                font.size = if *text_style == egui::TextStyle::Heading {
                    HEADING_FONT_SIZE
                } else {
                    FONT_SIZE
                };
            }
            // 全テキストへ同じ被覆率補正を使い、暗い表示面でも細線を読める濃さにする。
            style.visuals.text_options.color_transfer_function =
                egui::epaint::FontColorTransferFunction::TwoCoverageMinusCoverageSq;
            style.spacing.button_padding = egui::vec2(10.0, 3.0);
            style.animation_time = 0.0;
            style.visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, INK);
            style.visuals.panel_fill = egui::Color32::from_rgb(232, 237, 231);
            style.visuals.window_fill = PANEL;
            style.visuals.selection.bg_fill = ACCENT;
            style.visuals.selection.stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
            for widget in [
                &mut style.visuals.widgets.inactive,
                &mut style.visuals.widgets.hovered,
                &mut style.visuals.widgets.active,
                &mut style.visuals.widgets.open,
            ] {
                widget.corner_radius = egui::CornerRadius::same(4);
                widget.bg_stroke = egui::Stroke::new(1.0, LINE);
                widget.fg_stroke = egui::Stroke::new(1.0, INK);
            }
            style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(235, 241, 234);
            style.visuals.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(219, 232, 222);
            style.visuals.widgets.active.weak_bg_fill = egui::Color32::from_rgb(207, 225, 215);
        });
        Ok(editor)
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.end_drag();
        #[cfg(target_os = "windows")]
        let _restore = gl_context::RestoreContext::capture();
        // SAFETY: baseviewは描画スレッドでhandlerを破棄する。GL資源も同じ場所で解放する。
        unsafe {
            if self.gl.make_current().is_ok() {
                self.fixed.get_mut().destroy(self.painter.get_mut());
                self.painter.get_mut().destroy();
                let _ = self.gl.make_not_current();
            }
        }
    }
}
