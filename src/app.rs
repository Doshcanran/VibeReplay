// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Окно VibeReplay на egui: тёмная тема, своя шапка, карточка статуса,
//! вкладки и встроенный плеер (отдельное окно). Все строки — на двух языках.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke,
    Vec2,
};

use crate::config::{self, Settings};
use crate::gpu::{self, Encoder};
use crate::hotkey::Hotkey;
use crate::i18n::{self, t};
use crate::player::Player;
use crate::recorder::{self, State};
use crate::config::{AppTrack, Profile};
use crate::{appaudio, audio, autostart, games, hotkey, manual, profiles, ptt, replays, sources, stats, status, tf, tray};

// ── Палитра ────────────────────────────────────────────────────────────────
const BG: Color32 = Color32::from_rgb(0x17, 0x19, 0x1F);
const CARD: Color32 = Color32::from_rgb(0x22, 0x25, 0x2D);
const CONTROL: Color32 = Color32::from_rgb(0x2C, 0x30, 0x39);
const CONTROL_HOVER: Color32 = Color32::from_rgb(0x36, 0x3B, 0x46);
const ACCENT: Color32 = Color32::from_rgb(0x8B, 0x5C, 0xF6);
const RED: Color32 = Color32::from_rgb(0xEF, 0x44, 0x44);
const ORANGE: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
const GREEN: Color32 = Color32::from_rgb(0x22, 0xC5, 0x5E);
const TEXT: Color32 = Color32::from_rgb(0xEE, 0xEF, 0xF3);
const MUTED: Color32 = Color32::from_rgb(0x8A, 0x8F, 0x9C);

fn tabs() -> [&'static str; 4] {
    [t("Запись", "Capture"), t("Звук", "Audio"), t("Повторы", "Replays"), t("⚙ Настройки", "⚙ Settings")]
}

/// Пресеты качества: название, высота кадра (0 — как у источника), fps, Мбит/с.
fn presets() -> [(&'static str, u32, u32, u32); 4] {
    [
        (t("Экономный", "Economy"), 720, 30, 6),
        (t("Стандарт", "Standard"), 1080, 60, 15),
        (t("Высокое", "High"), 1440, 60, 30),
        (t("Максимум", "Maximum"), 0, 60, 50),
    ]
}

/// Какую клавишу сейчас задаём нажатием.
#[derive(Clone, Copy, PartialEq)]
enum Cap {
    Save,
    Record,
    Ptt,
}

/// Полный выход из программы. Процесс завершается принудительно: обычный
/// выход из обработчика меню трея может не сработать. ffmpeg умрёт вместе
/// с нами (Job Object), настройки уже сохранены при «Применить».
pub fn quit() -> ! {
    if manual::elapsed().is_some() {
        manual::stop();
        std::thread::sleep(Duration::from_millis(1500)); // дать дописать MKV
    }
    recorder::stop();
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}

fn fmt_size(mb: f32) -> String {
    if mb >= 1024.0 {
        tf!("{:.1} ГБ", "{:.1} GB", mb / 1024.0)
    } else {
        tf!("{:.0} МБ", "{:.0} MB", mb)
    }
}

fn fmt_bytes(b: u64) -> String {
    fmt_size(b as f32 / 1_048_576.0)
}

fn fmt_len(secs: u32) -> String {
    if secs < 60 {
        tf!("{} сек", "{} s", secs)
    } else if secs % 60 == 0 {
        tf!("{} мин", "{} min", secs / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

fn fmt_clock(secs: f32) -> String {
    let s = secs.max(0.0) as u32;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// "ctrl+alt+f10" → "Ctrl + Alt + F10", "mouse4" → "Mouse 4"
fn pretty_hotkey(s: &str) -> String {
    if s.trim().is_empty() {
        return t("не задана", "not set").into();
    }
    s.split('+')
        .map(|p| match p.trim().to_lowercase().as_str() {
            "ctrl" | "control" => "Ctrl".to_string(),
            "alt" => "Alt".into(),
            "shift" => "Shift".into(),
            "win" => "Win".into(),
            m if m.starts_with("mouse") => format!("Mouse {}", &m[5..]),
            other => other.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn card() -> egui::Frame {
    egui::Frame::new().fill(CARD).corner_radius(12).inner_margin(Margin::same(14))
}

fn muted(t: impl Into<String>) -> RichText {
    RichText::new(t).color(MUTED).size(12.5)
}

fn warn(t: impl Into<String>) -> RichText {
    RichText::new(t).color(ORANGE).size(12.5)
}

fn heading(t: &str) -> RichText {
    RichText::new(t).color(TEXT)
}

/// Тонкая полоса прогресса.
fn progress(ui: &mut egui::Ui, frac: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2, CONTROL);
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
    p.rect_filled(fill, 2, color);
}

/// Индикатор громкости: пик в дБ, шкала −60…0 дБ, зелёный → жёлтый → красный.
fn meter(ui: &mut egui::Ui, level: f32, active: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4, CONTROL);
    if !active {
        return;
    }
    let db = 20.0 * level.max(1e-6).log10();
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let color = if db > -3.0 {
        RED
    } else if db > -12.0 {
        ORANGE
    } else {
        GREEN
    };
    let mut fill = rect;
    fill.set_width(rect.width() * frac);
    p.rect_filled(fill, 4, color);
}

/// «Таблетка» выбора; true — если её только что выбрали.
fn pill(ui: &mut egui::Ui, selected: bool, text: &str) -> bool {
    let b = egui::Button::new(RichText::new(text).size(12.5).color(if selected { TEXT } else { MUTED }))
        .fill(if selected { ACCENT } else { CONTROL })
        .corner_radius(8)
        .min_size(Vec2::new(40.0, 24.0));
    ui.add(b).clicked() && !selected
}

/// Плашка с текстом (например, текущая клавиша).
fn chip(ui: &mut egui::Ui, text: String, color: Color32) {
    ui.add(egui::Button::new(RichText::new(text).strong().color(color)).fill(CONTROL).sense(Sense::hover()));
}

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = Color32::from_rgb(0x15, 0x17, 0x1C);
    v.faint_bg_color = CARD;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = ACCENT;
    v.slider_trailing_fill = true; // пройденная часть ползунка — акцентом
    let r = CornerRadius::same(8);
    for (w, fill) in [
        (&mut v.widgets.noninteractive, CARD),
        (&mut v.widgets.inactive, CONTROL),
        (&mut v.widgets.hovered, CONTROL_HOVER),
        (&mut v.widgets.active, ACCENT),
        (&mut v.widgets.open, CONTROL_HOVER),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = r;
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.5, TEXT);
    v.widgets.active.fg_stroke = Stroke::new(2.0, Color32::WHITE);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x2E, 0x32, 0x3B));
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        use egui::TextStyle::*;
        s.text_styles.insert(Body, FontId::proportional(14.0));
        s.text_styles.insert(Button, FontId::proportional(14.0));
        s.text_styles.insert(Small, FontId::proportional(12.0));
        s.text_styles.insert(Heading, FontId::proportional(18.0));
    });
}

pub struct App {
    /// Настройки в редакторе.
    cfg: Settings,
    /// Действующие настройки (с которыми идёт запись).
    applied: Settings,
    hotkey: Option<Hotkey>,
    record_hotkey: Option<Hotkey>,
    mics: Vec<String>,
    tray: Option<tray::Tray>,
    /// Что последний раз показано в трее: состояние, ручная запись, язык.
    tray_key: Option<(State, bool, bool)>,
    /// Спрятать окно в трей на первом кадре («запускать свёрнутым»).
    hide_on_start: bool,
    /// Включён ли автозапуск (читается из реестра при старте).
    autostart: bool,
    /// Сглаженные уровни звука для индикаторов.
    levels: [f32; 2],
    replays: Vec<replays::Item>,
    replays_scanned: Option<Instant>,
    saves_seen: usize,
    /// Место: повторы (байты, штук) и свободно на диске повторов.
    storage: (u64, usize, Option<u64>),
    /// Списки мониторов и окон для выбора источника (обновляются раз в 2 с).
    monitors: Vec<sources::Monitor>,
    /// Включён ли HDR на каждом мониторе.
    hdr: Vec<bool>,
    windows: Vec<sources::Window>,
    sources_scanned: Option<Instant>,
    /// Превью повторов, загруженные в видеопамять.
    thumbs: std::collections::HashMap<PathBuf, egui::TextureHandle>,
    /// Ждём нажатия новой клавиши.
    capturing: Option<Cap>,
    hotkey_hint: Option<String>,
    /// Переименование: файл и вводимое имя.
    renaming: Option<(PathBuf, String)>,
    player: Option<Player>,
    player_tex: Option<egui::TextureHandle>,
    seek_drag: Option<f32>,
    /// Живой предпросмотр.
    preview_tex: Option<egui::TextureHandle>,
    preview_seq: u64,
    /// Настройки, изменённые снаружи окна (профиль из трея).
    external_seen: u64,
    /// Что показано в подменю профилей трея.
    tray_profiles: String,
    /// Имя нового профиля / переименования (None — не вводим).
    profile_name: Option<(bool, String)>,
    /// Приложение для новой дорожки.
    new_app: String,
    /// Прослушивание для индикаторов, пока запись не идёт: какой микрофон
    /// открыт и живые потоки (закрываются при уходе с вкладки «Звук»).
    monitor: Option<(String, Vec<audio::Streams>)>,
    monitor_err: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: Settings, from_autostart: bool) -> Self {
        status::set_ctx(cc.egui_ctx.clone());
        apply_theme(&cc.egui_ctx);
        stats::start();
        config::set_current(&cfg);
        ptt::configure(cfg.ptt, &cfg.ptt_key);
        let tray = match tray::create(cc.egui_ctx.clone()) {
            Ok(t) => Some(t),
            Err(e) => {
                status::log(tf!("Не удалось создать иконку в трее: {e:#}", "Failed to create tray icon: {e:#}"));
                None
            }
        };
        let monitors = sources::monitors();
        let hdr = monitors.iter().map(|m| gpu::is_hdr_monitor(m.handle)).collect();
        let mut app = Self {
            cfg: cfg.clone(),
            applied: cfg,
            hotkey: None,
            record_hotkey: None,
            mics: audio::list_mics(),
            tray,
            tray_key: None,
            hide_on_start: false,
            autostart: autostart::is_enabled(),
            levels: [0.0; 2],
            replays: Vec::new(),
            replays_scanned: None,
            saves_seen: 0,
            storage: (0, 0, None),
            monitors,
            hdr,
            windows: Vec::new(),
            sources_scanned: None,
            thumbs: Default::default(),
            capturing: None,
            hotkey_hint: None,
            renaming: None,
            player: None,
            player_tex: None,
            seek_drag: None,
            preview_tex: None,
            preview_seq: 0,
            external_seen: config::external_gen(),
            tray_profiles: String::new(),
            profile_name: None,
            new_app: String::new(),
            monitor: None,
            monitor_err: None,
        };
        app.hide_on_start = (app.applied.start_minimized || from_autostart) && app.tray.is_some();
        app.register_hotkeys();
        replays::auto_cleanup(&app.applied, None);
        if app.applied.record_on_start {
            app.start();
        } else {
            status::log(t(
                "Запись не запущена (можно включить «Начинать запись при запуске» в настройках)",
                "Recording is off (enable “Start recording on launch” in Settings)",
            ));
        }
        app
    }

    fn register_hotkeys(&mut self) {
        self.hotkey = None; // снимаем старые
        self.record_hotkey = None;
        match Hotkey::register(&self.applied.hotkey, recorder::save_replay) {
            Ok(h) => self.hotkey = Some(h),
            Err(e) => status::log(tf!("Клавиша сохранения не работает: {e:#}", "Save hotkey does not work: {e:#}")),
        }
        if self.applied.record_hotkey != self.applied.hotkey {
            match Hotkey::register(&self.applied.record_hotkey, manual::toggle) {
                Ok(h) => self.record_hotkey = Some(h),
                Err(e) => status::log(tf!("Клавиша ручной записи не работает: {e:#}", "Recording hotkey does not work: {e:#}")),
            }
        }
    }

    fn start(&mut self) {
        if let Err(e) = recorder::start(&self.applied) {
            status::log(tf!("Не удалось начать запись: {e:#}", "Failed to start recording: {e:#}"));
        }
    }

    fn stop(&mut self) {
        recorder::stop();
    }

    fn apply(&mut self) {
        let hotkeys_changed =
            self.cfg.hotkey != self.applied.hotkey || self.cfg.record_hotkey != self.applied.record_hotkey;
        let restart = self.applied.needs_restart(&self.cfg) && recorder::state() == State::Recording;
        self.applied = self.cfg.clone();
        self.save_settings();
        if hotkeys_changed {
            self.register_hotkeys();
        }
        if restart {
            self.start(); // перезапуск с новыми настройками (буфер очищается)
        } else {
            recorder::update_live(&self.applied); // без перезапуска, буфер цел
        }
        replays::auto_cleanup(&self.applied, None);
        self.replays_scanned = None;
    }

    /// Сохраняет применённые настройки на диск и раздаёт их другим потокам.
    fn save_settings(&self) {
        config::set_current(&self.applied);
        ptt::configure(self.applied.ptt, &self.applied.ptt_key);
        if let Err(e) = config::save(&self.applied) {
            status::log(tf!("Не удалось сохранить настройки: {e:#}", "Failed to save settings: {e:#}"));
        }
    }

    fn hide_or_quit(&self, ctx: &egui::Context) {
        if self.applied.close_to_tray && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            quit();
        }
    }

    // ── Шапка окна ──────────────────────────────────────────────────────────
    fn title_bar(&self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Перетаскивание окна за шапку (регистрируем до кнопок — кнопки сверху).
        let drag = ui.interact(ui.max_rect(), ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        ui.horizontal_centered(|ui| {
            // Ромб-логотип.
            let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            let c = r.center();
            let d = 7.0;
            ui.painter().add(egui::Shape::convex_polygon(
                vec![c + Vec2::new(0.0, -d), c + Vec2::new(d, 0.0), c + Vec2::new(0.0, d), c + Vec2::new(-d, 0.0)],
                ACCENT,
                Stroke::NONE,
            ));
            ui.label(RichText::new("VibeReplay").size(15.0).strong().color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let close = egui::Button::new(RichText::new("✕").size(14.0))
                    .fill(Color32::TRANSPARENT)
                    .min_size(Vec2::new(36.0, 28.0));
                let hint = if self.applied.close_to_tray {
                    t("Свернуть в трей (запись продолжится)", "Hide to tray (recording continues)")
                } else {
                    t("Закрыть", "Close")
                };
                if ui.add(close).on_hover_text(hint).clicked() {
                    self.hide_or_quit(&ctx);
                }
                let min = egui::Button::new(RichText::new("—").size(14.0))
                    .fill(Color32::TRANSPARENT)
                    .min_size(Vec2::new(36.0, 28.0));
                if ui.add(min).on_hover_text(t("Свернуть", "Minimize")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            });
        });
    }

    // ── Карточка статуса ────────────────────────────────────────────────────
    fn status_card(&mut self, ui: &mut egui::Ui, state: State) {
        let manual_secs = manual::elapsed();
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let time = ui.input(|i| i.time) as f32;
            ui.horizontal(|ui| {
                let (color, title) = match state {
                    State::Recording => (RED, t("Запись активна", "Recording")),
                    State::Stopped => (MUTED, t("Запись остановлена", "Recording stopped")),
                    State::Failed => (ORANGE, t("Ошибка записи", "Recording error")),
                };
                // Точка с мягкой пульсацией во время записи.
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                if state == State::Recording {
                    let k = 0.5 + 0.5 * (time * 3.0).sin();
                    ui.painter().circle_filled(r.center(), 5.0 + 3.0 * k, color.gamma_multiply(0.3 * k));
                }
                ui.painter().circle_filled(r.center(), 5.0, color);
                ui.label(RichText::new(title).size(17.0).strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(secs) = manual_secs {
                        // Индикатор ручной записи.
                        let blink = (time * 2.0).sin() > -0.3;
                        let txt = format!("{} REC {}", if blink { "●" } else { " " }, fmt_clock(secs));
                        ui.add(egui::Button::new(RichText::new(txt).strong().color(Color32::WHITE)).fill(RED).sense(Sense::hover()));
                    } else {
                        let a = &self.applied;
                        let res = if a.resolution == 0 { String::new() } else { format!("{}p · ", a.resolution) };
                        let codec = if a.ten_bit { "HEVC 10" } else if a.codec == "hevc" { "HEVC" } else { "H.264" };
                        ui.label(muted(tf!(
                            "{res}{} fps · {codec} · {} Мбит/с",
                            "{res}{} fps · {codec} · {} Mbps",
                            a.fps,
                            a.bitrate
                        )));
                    }
                });
            });

            let total = self.applied.seconds as f32;
            match state {
                State::Recording => {
                    let rec = recorder::recorded_secs().unwrap_or(0.0);
                    let mut text = if rec >= total {
                        tf!("Буфер заполнен · {}", "Buffer full · {}", fmt_len(self.applied.seconds))
                    } else {
                        tf!("Буфер заполняется · {} из {}", "Buffer filling · {} of {}", fmt_clock(rec), fmt_clock(total))
                    };
                    if let Some(src) = recorder::source_label() {
                        text += &format!("  ·  {src}");
                    }
                    ui.add(egui::Label::new(muted(text)).truncate());
                    progress(ui, rec / total, ACCENT);
                }
                State::Stopped => {
                    ui.label(muted(t(
                        "Буфер пуст — включите запись, чтобы сохранять повторы",
                        "Buffer is empty — start recording to save replays",
                    )));
                    progress(ui, 0.0, ACCENT);
                }
                State::Failed => {
                    ui.label(muted(t(
                        "ffmpeg завершился с ошибкой — подробности в журнале (⚙ Настройки)",
                        "ffmpeg exited with an error — see the log (⚙ Settings)",
                    )));
                    progress(ui, 0.0, ORANGE);
                }
            }

            // Живой предпросмотр того, что пишется.
            if self.applied.preview && (state == State::Recording || manual_secs.is_some()) {
                if let Some((pw, ph, px, seq)) = recorder::preview_frame(self.preview_seq) {
                    let img = egui::ColorImage::from_rgba_unmultiplied([pw as usize, ph as usize], &px);
                    match &mut self.preview_tex {
                        Some(t) if t.resolution() == [pw as usize, ph as usize] => t.set(img, egui::TextureOptions::LINEAR),
                        _ => self.preview_tex = Some(ui.ctx().load_texture("preview", img, egui::TextureOptions::LINEAR)),
                    }
                    self.preview_seq = seq;
                }
                if let Some(tex) = &self.preview_tex {
                    ui.add_space(4.0);
                    let w = ui.available_width();
                    let [tw, th] = tex.resolution();
                    let h = (w * th as f32 / tw.max(1) as f32).min(200.0);
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::new(h * tw as f32 / th.max(1) as f32, h)).corner_radius(8));
                    });
                }
            } else if self.preview_tex.is_some() {
                self.preview_tex = None;
            }

            ui.add_space(6.0);
            let w = ui.available_width();
            let save = egui::Button::new(
                RichText::new(t("💾  Сохранить повтор", "💾  Save replay")).size(16.0).strong().color(Color32::WHITE),
            )
            .fill(ACCENT)
            .corner_radius(10)
            .min_size(Vec2::new(w, 46.0));
            if ui.add_enabled(state == State::Recording, save).clicked() {
                recorder::save_replay();
            }
            ui.vertical_centered(|ui| {
                ui.label(muted(pretty_hotkey(&self.applied.hotkey)));
            });

            // Буфер и ручная запись — две независимые кнопки.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let half = (w - 8.0) / 2.0;
                let label = if state == State::Recording {
                    t("⏹  Остановить буфер", "⏹  Stop buffer")
                } else {
                    t("⏺  Начать буфер", "⏺  Start buffer")
                };
                let b = egui::Button::new(RichText::new(label).color(TEXT)).fill(CONTROL).corner_radius(10).min_size(Vec2::new(half, 34.0));
                if ui.add(b).on_hover_text(t("Кольцевой буфер для мгновенных повторов", "Ring buffer for instant replays")).clicked() {
                    if state == State::Recording {
                        self.stop();
                    } else {
                        self.start();
                    }
                }
                let (label, fill) = if manual_secs.is_some() {
                    (t("⏹  Остановить запись", "⏹  Stop recording"), RED)
                } else {
                    (t("⏺  Ручная запись", "⏺  Manual recording"), CONTROL)
                };
                let b = egui::Button::new(RichText::new(label).color(if manual_secs.is_some() { Color32::WHITE } else { TEXT }))
                    .fill(fill)
                    .corner_radius(10)
                    .min_size(Vec2::new(half, 34.0));
                let hint = tf!("Обычная запись в файл · {}", "Regular recording to a file · {}", pretty_hotkey(&self.applied.record_hotkey));
                if ui.add(b).on_hover_text(hint).clicked() {
                    if manual_secs.is_some() {
                        manual::stop();
                    } else if let Err(e) = manual::start(&self.applied) {
                        status::log(tf!("Ручная запись не началась: {e:#}", "Manual recording failed to start: {e:#}"));
                    }
                }
            });

            // Нагрузка от программы.
            if let Some(st) = stats::get() {
                let gpu = if st.gpu_ok {
                    tf!(" · GPU {:.0}% · кодер {:.0}%", " · GPU {:.0}% · encoder {:.0}%", st.gpu_3d, st.gpu_enc)
                } else {
                    String::new()
                };
                ui.label(muted(tf!(
                    "Нагрузка: CPU {:.1}%{gpu} · RAM {}",
                    "Load: CPU {:.1}%{gpu} · RAM {}",
                    st.cpu,
                    fmt_size(st.ram_mb)
                )));
            }
        });
    }

    // ── Вкладки ─────────────────────────────────────────────────────────────
    fn tabs(&mut self, ui: &mut egui::Ui) {
        let names = tabs();
        let w = ui.available_width() / names.len() as f32;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (i, name) in names.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
                let sel = self.cfg.ui_tab as usize == i;
                let color = if sel {
                    TEXT
                } else if resp.hovered() {
                    Color32::from_rgb(0xC5, 0xC8, 0xD0)
                } else {
                    MUTED
                };
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, *name, FontId::proportional(14.0), color);
                if sel {
                    let line = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 14.0, rect.bottom() - 3.0),
                        egui::pos2(rect.right() - 14.0, rect.bottom()),
                    );
                    ui.painter().rect_filled(line, 2, ACCENT);
                }
                if resp.clicked() && !sel {
                    // Вкладку запоминаем сразу, не трогая неприменённые настройки.
                    self.cfg.ui_tab = i as u8;
                    self.applied.ui_tab = i as u8;
                    self.save_settings();
                }
            }
        });
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, CONTROL));
        ui.add_space(10.0);
    }

    fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), add);
        });
    }

    fn scan_sources(&mut self) {
        if self.sources_scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.monitors = sources::monitors();
            self.hdr = self.monitors.iter().map(|m| gpu::is_hdr_monitor(m.handle)).collect();
            self.windows = sources::windows();
            self.sources_scanned = Some(Instant::now());
        }
    }

    fn source_card(&mut self, ui: &mut egui::Ui) {
        self.scan_sources();
        let monitors = &self.monitors;
        let windows = &self.windows;
        let hdr = &self.hdr;
        let c = &mut self.cfg;
        let mon_label = |i: u32| {
            monitors
                .get(i as usize)
                .map(|m| {
                    let h = if hdr.get(i as usize).copied().unwrap_or(false) { " · HDR" } else { "" };
                    format!("{}{h}", m.label(i as usize))
                })
                .unwrap_or_else(|| tf!("{} · не подключён", "{} · not connected", i + 1))
        };
        let mon_combo = |ui: &mut egui::Ui, id: &str, val: &mut u32| {
            egui::ComboBox::from_id_salt(id).width(210.0).selected_text(mon_label(*val)).show_ui(ui, |ui| {
                for i in 0..monitors.len() {
                    ui.selectable_value(val, i as u32, mon_label(i as u32));
                }
            });
        };
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Что записывать", "What to capture")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, c.capture_window, t("Окно / игра", "Window / game")) {
                        c.capture_window = true;
                    }
                    if pill(ui, !c.capture_window, t("Монитор", "Monitor")) {
                        c.capture_window = false;
                    }
                });
            });
            if !c.capture_window {
                Self::row(ui, t("Монитор", "Monitor"), |ui| mon_combo(ui, "monitor", &mut c.monitor));
                return;
            }
            Self::row(ui, t("Окно", "Window"), |ui| {
                let shown = if c.window_exe.is_empty() {
                    t("Выберите окно…", "Choose a window…").to_string()
                } else if windows.iter().any(|w| w.exe.eq_ignore_ascii_case(&c.window_exe)) {
                    c.window_exe.clone()
                } else {
                    tf!("{} (не запущено)", "{} (not running)", c.window_exe)
                };
                egui::ComboBox::from_id_salt("window").width(210.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                    ui.set_min_width(320.0);
                    if windows.is_empty() {
                        ui.label(muted(t("Нет открытых окон", "No open windows")));
                    }
                    for w in windows {
                        let sel = w.exe.eq_ignore_ascii_case(&c.window_exe) && w.title == c.window_title;
                        let text = format!("{}  —  {}", w.title, w.exe);
                        if ui.add(egui::Button::selectable(sel, text).truncate()).clicked() {
                            c.window_exe = w.exe.clone();
                            c.window_title = w.title.clone();
                        }
                    }
                });
            });
            if !c.window_title.is_empty() {
                ui.add(egui::Label::new(muted(format!("«{}»", c.window_title))).truncate());
            }
            Self::row(ui, t("Если окна нет", "If window is closed"), |ui| mon_combo(ui, "fallback", &mut c.fallback_monitor));
            ui.label(muted(t(
                "Пока окно не открыто или после его закрытия пишется этот монитор; когда окно появится, запись вернётся к нему. Если игра на весь экран — пишется её монитор.",
                "While the window is not open (or after it closes) this monitor is recorded; recording returns to the window when it appears. Fullscreen games are captured via their monitor.",
            )));
        });
        ui.add_space(4.0);
    }

    /// Включает профиль из окна: сразу применяет (как «Применить»).
    fn activate_profile(&mut self, name: &str) {
        let Some(p) = self.cfg.profiles.iter().find(|p| p.name == name).cloned() else { return };
        let tab = self.cfg.ui_tab;
        profiles::apply_to(&mut self.cfg, &p.data);
        self.cfg.active_profile = p.name.clone();
        self.cfg.ui_tab = tab;
        self.apply();
        status::log(tf!("Профиль: {}", "Profile: {}", p.name));
    }

    /// Сохраняет профили (без перезапуска записи).
    fn store_profiles(&mut self) {
        self.applied.profiles = self.cfg.profiles.clone();
        self.applied.active_profile = self.cfg.active_profile.clone();
        self.save_settings();
    }

    fn profiles_card(&mut self, ui: &mut egui::Ui) {
        let active = self.cfg.profiles.iter().find(|p| p.name == self.cfg.active_profile).cloned();
        let modified = active.as_ref().is_some_and(|p| !profiles::matches(&self.cfg, p));
        let mut pick: Option<String> = None;
        let mut save_to_active = false;
        let mut delete = false;
        let mut commit_name: Option<(bool, String)> = None;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Профиль", "Profile")));
                if modified {
                    ui.label(warn(t("• изменён", "• modified")));
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for p in &self.cfg.profiles {
                    let sel = Some(&p.name) == active.as_ref().map(|a| &a.name);
                    if pill(ui, sel && !modified, &p.name) {
                        pick = Some(p.name.clone());
                    }
                }
            });
            match &mut self.profile_name {
                Some((is_new, name)) => {
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(name).hint_text(t("Название профиля", "Profile name")).desired_width(200.0));
                        r.request_focus();
                        let ok = ui.button(t("✔ Сохранить", "✔ Save")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if ok && !name.trim().is_empty() {
                            commit_name = Some((*is_new, name.trim().to_string()));
                        }
                        if ui.button(t("Отмена", "Cancel")).clicked() {
                            commit_name = Some((false, String::new()));
                        }
                    });
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui.small_button(t("＋ Новый из текущих", "＋ New from current")).clicked() {
                            self.profile_name = Some((true, String::new()));
                        }
                        if let Some(a) = &active {
                            if modified && ui.small_button(t("💾 Обновить профиль", "💾 Update profile")).clicked() {
                                save_to_active = true;
                            }
                            if ui.small_button("✏").on_hover_text(t("Переименовать", "Rename")).clicked() {
                                self.profile_name = Some((false, a.name.clone()));
                            }
                            if ui.small_button("🗑").on_hover_text(t("Удалить профиль", "Delete profile")).clicked() {
                                delete = true;
                            }
                        }
                    });
                }
            }
            ui.label(muted(t(
                "Профиль хранит источник, качество и звук. Переключение — здесь или в меню трея.",
                "A profile stores source, quality and audio. Switch here or from the tray menu.",
            )));
        });
        if let Some(name) = pick {
            self.activate_profile(&name);
        }
        if save_to_active {
            let snap = profiles::snapshot(&self.cfg);
            if let Some(p) = self.cfg.profiles.iter_mut().find(|p| p.name == self.cfg.active_profile) {
                p.data = snap;
            }
            self.apply();
        }
        if delete {
            let n = self.cfg.active_profile.clone();
            self.cfg.profiles.retain(|p| p.name != n);
            self.cfg.active_profile.clear();
            self.store_profiles();
        }
        if let Some((is_new, name)) = commit_name {
            self.profile_name = None;
            if !name.is_empty() {
                if is_new {
                    let data = profiles::snapshot(&self.cfg);
                    match self.cfg.profiles.iter_mut().find(|p| p.name == name) {
                        Some(p) => p.data = data,
                        None => self.cfg.profiles.push(Profile { name: name.clone(), data }),
                    }
                    self.cfg.active_profile = name;
                    self.apply();
                } else {
                    let old = self.cfg.active_profile.clone();
                    if let Some(p) = self.cfg.profiles.iter_mut().find(|p| p.name == old) {
                        p.name = name.clone();
                    }
                    self.cfg.active_profile = name;
                    self.store_profiles();
                }
            }
        }
        ui.add_space(4.0);
    }

    fn tab_record(&mut self, ui: &mut egui::Ui) {
        self.profiles_card(ui);
        self.source_card(ui);
        let base_idx = if self.cfg.capture_window { self.cfg.fallback_monitor } else { self.cfg.monitor };
        let base = self.monitors.get(base_idx as usize).cloned();
        let base_hdr = self.hdr.get(base_idx as usize).copied().unwrap_or(false);
        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Длина повтора", "Replay length")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, c.length_minutes, t("мин", "min")) {
                        c.length_minutes = true;
                        c.seconds = c.seconds.div_ceil(60).clamp(1, 60) * 60;
                    }
                    if pill(ui, !c.length_minutes, t("сек", "sec")) {
                        c.length_minutes = false;
                        c.seconds = c.seconds.clamp(10, 300);
                    }
                    ui.add_space(6.0);
                    let shown = if c.length_minutes {
                        tf!("{} мин", "{} min", c.seconds / 60)
                    } else {
                        tf!("{} сек", "{} s", c.seconds)
                    };
                    ui.label(RichText::new(shown).strong().color(TEXT));
                });
            });
            ui.spacing_mut().slider_width = ui.available_width();
            if c.length_minutes {
                let mut m = (c.seconds / 60).clamp(1, 60);
                if ui.add(egui::Slider::new(&mut m, 1..=60).show_value(false)).changed() {
                    c.seconds = m * 60;
                }
            } else {
                ui.add(egui::Slider::new(&mut c.seconds, 10..=300).step_by(5.0).show_value(false));
            }
        });
        ui.add_space(4.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Качество", "Quality")));
            // Пресеты: подсвечен тот, что совпадает с текущими настройками.
            let list = presets();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let w = (ui.available_width() - 18.0) / list.len() as f32;
                for (name, res, fps, br) in list {
                    let sel = c.resolution == res && c.fps == fps && c.bitrate == br;
                    let b = egui::Button::new(RichText::new(name).size(13.0).color(if sel { Color32::WHITE } else { TEXT }))
                        .fill(if sel { ACCENT } else { CONTROL })
                        .corner_radius(8)
                        .min_size(Vec2::new(w, 30.0));
                    let res_txt = if res == 0 { t("исходное разрешение", "native resolution").to_string() } else { format!("{res}p") };
                    let hint = tf!("{name} · {res_txt} · {fps} fps · {br} Мбит/с", "{name} · {res_txt} · {fps} fps · {br} Mbps");
                    if ui.add(b).on_hover_text(hint).clicked() {
                        c.resolution = res;
                        c.fps = fps;
                        c.bitrate = br;
                    }
                }
            });
            if !list.iter().any(|&(_, r, f, b)| c.resolution == r && c.fps == f && c.bitrate == b) {
                ui.label(muted(t("Свои настройки", "Custom settings")));
            }
            ui.add_space(2.0);
            Self::row(ui, t("Разрешение", "Resolution"), |ui| {
                let label = |h: u32| -> String {
                    let txt = if h == 0 { t("Исходное", "Native").to_string() } else { format!("{h}p") };
                    match &base {
                        Some(m) => {
                            let (w, hh) = recorder::scaled_size(m.width, m.height, h);
                            format!("{txt} · {w}×{hh}")
                        }
                        None => txt,
                    }
                };
                egui::ComboBox::from_id_salt("res").width(170.0).selected_text(label(c.resolution)).show_ui(ui, |ui| {
                    for h in [0, 2160, 1440, 1080, 720] {
                        // Увеличивать картинку бессмысленно — такие варианты не показываем.
                        if h != 0 && base.as_ref().is_some_and(|m| h >= m.height) {
                            continue;
                        }
                        ui.selectable_value(&mut c.resolution, h, label(h));
                    }
                });
            });
            Self::row(ui, "FPS", |ui| {
                egui::ComboBox::from_id_salt("fps").width(140.0).selected_text(c.fps.to_string()).show_ui(ui, |ui| {
                    for f in [30, 60, 120, 144] {
                        ui.selectable_value(&mut c.fps, f, f.to_string());
                    }
                });
            });
            ui.add_enabled_ui(!c.ten_bit, |ui| {
                Self::row(ui, t("Кодек", "Codec"), |ui| {
                    egui::ComboBox::from_id_salt("codec")
                        .width(140.0)
                        .selected_text(if c.ten_bit || c.codec == "hevc" { "HEVC" } else { "H.264" })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut c.codec, "h264".into(), t("H.264 — совместимость", "H.264 — compatibility"));
                            ui.selectable_value(&mut c.codec, "hevc".into(), t("HEVC — меньше размер", "HEVC — smaller files"));
                        });
                });
            });
            Self::row(ui, t("Битрейт", "Bitrate"), |ui| {
                ui.label(RichText::new(tf!("{} Мбит/с", "{} Mbps", c.bitrate)).color(TEXT));
                ui.spacing_mut().slider_width = 140.0;
                ui.add(egui::Slider::new(&mut c.bitrate, 5..=100).show_value(false));
            });
            Self::row(ui, t("Кодировщик", "Encoder"), |ui| {
                let auto = gpu::auto_encoder();
                let auto_txt = tf!("Авто · {}", "Auto · {}", auto.title());
                let shown = match Encoder::from_key(&c.encoder) {
                    Some(e) => e.title().to_string(),
                    None => auto_txt.clone(),
                };
                let gpus = gpu::gpus().iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(", ");
                egui::ComboBox::from_id_salt("encoder")
                    .width(170.0)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.encoder, "auto".into(), auto_txt);
                        for e in [Encoder::Nvenc, Encoder::Amf, Encoder::Qsv, Encoder::Cpu] {
                            ui.selectable_value(&mut c.encoder, e.key().into(), e.title());
                        }
                    })
                    .response
                    .on_hover_text(tf!(
                        "Видеокарты: {}",
                        "GPUs: {}",
                        if gpus.is_empty() { t("не найдены", "none found").to_string() } else { gpus }
                    ));
            });
            if Encoder::from_key(&c.encoder) == Some(Encoder::Cpu) {
                ui.label(warn(t("⚠ Кодирование процессором заметно нагружает ПК", "⚠ CPU encoding noticeably loads the PC")));
            }
            ui.checkbox(&mut c.ten_bit, t("10 бит / HDR (HEVC Main10)", "10-bit / HDR (HEVC Main10)"));
            if c.ten_bit {
                ui.label(muted(if base_hdr {
                    t(
                        "Монитор в режиме HDR — запись будет в HDR10 (BT.2020, PQ).",
                        "Monitor is in HDR mode — recording will be HDR10 (BT.2020, PQ).",
                    )
                } else {
                    t(
                        "Монитор в режиме SDR — запись 10-битная, без HDR (меньше «ступенек» на градиентах).",
                        "Monitor is in SDR mode — 10-bit recording without HDR (less banding on gradients).",
                    )
                }));
            }
        });
        ui.add_space(2.0);
        let mb = c.bitrate as f32 / 8.0 * c.seconds as f32;
        ui.label(muted(tf!(
            "Буфер на диске · ≈ {}  ·  столько же весит один повтор",
            "Buffer on disk · ≈ {}  ·  same as one replay",
            fmt_size(mb)
        )));
    }

    /// Слушает выбранный микрофон и звук системы только ради индикаторов —
    /// чтобы проверить микрофон, не включая запись.
    fn ensure_monitor(&mut self) {
        let dev = self.cfg.mic_device.clone();
        if self.monitor.as_ref().is_some_and(|(d, _)| *d == dev) {
            return;
        }
        self.monitor = None; // закрываем прежний
        let mut streams = Vec::new();
        if let Ok((_, st)) = audio::start_system_ex(false) {
            streams.push(st);
        }
        match audio::start_mic_ex(&dev, false) {
            Ok((_, st)) => {
                streams.push(st);
                self.monitor_err = None;
            }
            Err(e) => self.monitor_err = Some(format!("{e:#}")),
        }
        self.monitor = Some((dev, streams));
    }

    fn tab_audio(&mut self, ui: &mut egui::Ui, recording: bool) {
        let live = recording || manual::elapsed().is_some();
        if live {
            self.monitor = None;
        } else {
            self.ensure_monitor();
        }
        let monitoring = self.monitor.is_some();
        // Сглаживание: быстрый подъём, плавный спад.
        for (i, l) in [&audio::SYSTEM_LEVEL, &audio::MIC_LEVEL].into_iter().enumerate() {
            let v = audio::level(l);
            self.levels[i] = if v > self.levels[i] { v } else { self.levels[i] * 0.88 };
        }
        let levels = self.levels;
        let monitor_err = self.monitor_err.clone();
        let applied_sys = self.applied.system_audio;
        let applied_mic = self.applied.mic;
        let ptt_on = self.applied.ptt;
        let ptt_key = self.applied.ptt_key.clone();
        let mics = self.mics.clone();
        let mut capture_ptt = false;
        let c = &mut self.cfg;

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.checkbox(&mut c.system_audio, RichText::new(t("🔊  Звук системы", "🔊  System audio")).color(TEXT).strong());
            meter(ui, levels[0], (live && applied_sys) || monitoring);
            ui.add_enabled_ui(c.system_audio, |ui| {
                Self::row(ui, t("Громкость", "Volume"), |ui| {
                    ui.label(RichText::new(format!("{:.0}%", c.system_volume * 100.0)).color(TEXT));
                    ui.spacing_mut().slider_width = 200.0;
                    ui.add(egui::Slider::new(&mut c.system_volume, 0.0..=2.0).show_value(false));
                });
            });
        });
        ui.add_space(4.0);

        let mut refresh = false;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.mic, RichText::new(t("🎤  Микрофон", "🎤  Microphone")).color(TEXT).strong());
                if ptt_on && applied_mic {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ptt::is_open() {
                            ui.label(RichText::new(t("● говорите", "● talking")).color(GREEN).strong());
                        } else {
                            ui.label(muted(tf!("заглушен · держите {}", "muted · hold {}", pretty_hotkey(&ptt_key))));
                        }
                    });
                }
            });
            meter(ui, levels[1], (live && applied_mic) || monitoring);
            if let Some(e) = &monitor_err {
                ui.label(warn(tf!("⚠ Микрофон не открывается: {e}", "⚠ Can't open the microphone: {e}")));
            } else if monitoring && !c.mic {
                ui.label(muted(t(
                    "Индикатор работает для проверки, но микрофон не записывается — отметьте галочку и нажмите «Применить».",
                    "The meter works for testing, but the mic is not recorded — tick the box and press Apply.",
                )));
            }
            ui.add_enabled_ui(c.mic, |ui| {
                Self::row(ui, t("Устройство", "Device"), |ui| {
                    if ui.button("🔄").on_hover_text(t("Обновить список", "Refresh list")).clicked() {
                        refresh = true;
                    }
                    let shown = if c.mic_device.is_empty() { t("По умолчанию", "Default").to_string() } else { c.mic_device.clone() };
                    egui::ComboBox::from_id_salt("mic").width(220.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.mic_device, String::new(), t("По умолчанию", "Default"));
                        for m in &mics {
                            ui.selectable_value(&mut c.mic_device, m.clone(), m);
                        }
                    });
                });
                Self::row(ui, t("Громкость", "Volume"), |ui| {
                    ui.label(RichText::new(format!("{:.0}%", c.mic_volume * 100.0)).color(TEXT));
                    ui.spacing_mut().slider_width = 200.0;
                    ui.add(egui::Slider::new(&mut c.mic_volume, 0.0..=3.0).show_value(false));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.ptt, t("Нажми, чтобы говорить", "Push to talk"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(c.ptt, egui::Button::new(t("Изменить", "Change"))).clicked() {
                            capture_ptt = true;
                        }
                        chip(ui, pretty_hotkey(&c.ptt_key), TEXT);
                    });
                });
                ui.checkbox(&mut c.noise_suppression, t("Шумоподавление (вентиляторы, фон, гул)", "Noise suppression (fans, hum, background)"));
            });
        });
        if refresh {
            self.mics = audio::list_mics();
        }
        if capture_ptt {
            self.begin_capture(Cap::Ptt);
        }
        ui.add_space(4.0);
        self.apps_card(ui, live);
        ui.add_space(4.0);
        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let both = c.system_audio && c.mic;
            ui.add_enabled_ui(both, |ui| {
                ui.checkbox(&mut c.separate_tracks, RichText::new(t("Отдельные дорожки для монтажа", "Separate tracks for editing")).color(TEXT).strong());
            });
            let tracks = recorder::track_titles(c);
            let list = tracks.iter().enumerate().map(|(i, t)| format!("{}. {t}", i + 1)).collect::<Vec<_>>().join("   ");
            ui.label(muted(if tracks.is_empty() {
                t("Звук не записывается", "No audio is recorded").to_string()
            } else {
                tf!("В файле: {list}", "In the file: {list}")
            }));
            ui.label(muted(if !both {
                t("Включите и звук системы, и микрофон, чтобы разделить их.", "Enable both system audio and microphone to split them.")
            } else if c.separate_tracks {
                t(
                    "Обычный плеер играет «Микс»; в монтажной программе можно приглушить микрофон отдельно.",
                    "Regular players play “Mix”; in an editor you can mute the microphone separately.",
                )
            } else {
                t("Система и микрофон сведены в одну дорожку.", "System audio and microphone are mixed into one track.")
            }));
        });
        ui.add_space(2.0);
        ui.label(muted(if live {
            t("Индикаторы показывают уровень того, что попадает в запись.", "Meters show the level of what goes into the recording.")
        } else {
            t(
                "Запись не идёт: индикаторы показывают, что слышат устройства (для проверки).",
                "Not recording: meters show what the devices hear (for testing).",
            )
        }));
    }

    /// Отдельные дорожки приложений (Discord, браузер, музыка…).
    fn apps_card(&mut self, ui: &mut egui::Ui, live: bool) {
        self.scan_sources();
        let running: Vec<String> = {
            let mut v: Vec<String> = self.windows.iter().map(|w| w.exe.clone()).collect();
            v.sort_by_key(|e| e.to_lowercase());
            v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            v
        };
        let applied_apps = self.applied.app_tracks.clone();
        let c = &mut self.cfg;
        let mut remove: Option<usize> = None;
        let mut add: Option<String> = None;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(t("🎧  Приложения — своей дорожкой", "🎧  Apps on their own track")).color(TEXT).strong());
            if c.app_tracks.is_empty() {
                ui.label(muted(t(
                    "Например, Discord: голоса друзей отдельно от игры — при монтаже их можно приглушить.",
                    "E.g. Discord: friends' voices separate from the game — mute them when editing.",
                )));
            }
            let mut exclude_pick: Option<usize> = None;
            for (i, a) in c.app_tracks.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(a.exe.trim_end_matches(".exe")).color(TEXT).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("🗑").on_hover_text(t("Убрать дорожку", "Remove track")).clicked() {
                            remove = Some(i);
                        }
                        ui.label(RichText::new(format!("{:.0}%", a.volume * 100.0)).color(TEXT));
                        ui.spacing_mut().slider_width = 110.0;
                        ui.add(egui::Slider::new(&mut a.volume, 0.0..=2.0).show_value(false));
                    });
                });
                let applied = applied_apps.iter().any(|x| x.exe.eq_ignore_ascii_case(&a.exe));
                meter(ui, appaudio::level(&a.exe), live && applied);
                let mut ex = a.exclude;
                if ui.checkbox(&mut ex, t("Убрать из дорожки «Звук системы»", "Remove from the “System audio” track")).changed() {
                    if ex {
                        exclude_pick = Some(i);
                    } else {
                        a.exclude = false;
                    }
                }
                ui.add_space(2.0);
            }
            // Исключить из системного звука Windows позволяет только одно приложение.
            if let Some(i) = exclude_pick {
                for (j, a) in c.app_tracks.iter_mut().enumerate() {
                    a.exclude = j == i;
                }
            }
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("newapp")
                    .width(200.0)
                    .truncate()
                    .selected_text(if self.new_app.is_empty() { t("Выберите приложение…", "Choose an app…").to_string() } else { self.new_app.clone() })
                    .show_ui(ui, |ui| {
                        for e in &running {
                            if !c.app_tracks.iter().any(|a| a.exe.eq_ignore_ascii_case(e)) {
                                ui.selectable_value(&mut self.new_app, e.clone(), e);
                            }
                        }
                    });
                ui.add(egui::TextEdit::singleline(&mut self.new_app).hint_text("Discord.exe").desired_width(110.0));
                if ui.add_enabled(!self.new_app.trim().is_empty(), egui::Button::new(t("Добавить", "Add"))).clicked() {
                    add = Some(self.new_app.trim().to_string());
                }
            });
            if c.app_tracks.iter().any(|a| a.exclude) {
                ui.label(muted(t(
                    "Убрать из системного звука Windows позволяет только одно приложение.",
                    "Windows can remove only one app from the system audio.",
                )));
            }
        });
        if let Some(i) = remove {
            c.app_tracks.remove(i);
        }
        if let Some(mut exe) = add {
            if !exe.to_lowercase().ends_with(".exe") {
                exe.push_str(".exe");
            }
            if !c.app_tracks.iter().any(|a| a.exe.eq_ignore_ascii_case(&exe)) {
                c.app_tracks.push(AppTrack { exe, ..Default::default() });
            }
            self.new_app.clear();
        }
    }

    fn rescan_replays(&mut self) {
        let mut items = replays::scan(&self.applied.out_dir, 40);
        let mdir = self.applied.manual_dir().to_path_buf();
        if mdir != self.applied.out_dir {
            items.extend(replays::scan(&mdir, 40));
            items.sort_by(|a, b| b.modified.cmp(&a.modified));
            items.truncate(40);
        }
        self.replays = items;
        let (mut bytes, mut count) = replays::usage(&self.applied.out_dir);
        if mdir != self.applied.out_dir {
            let (b, n) = replays::usage(&mdir);
            bytes += b;
            count += n;
        }
        self.storage = (bytes, count, recorder::free_space(&self.applied.out_dir));
        self.replays_scanned = Some(Instant::now());
        replays::probe_missing(&self.replays, &config::resolve_ffmpeg(&self.applied.ffmpeg));
    }

    fn tab_replays(&mut self, ui: &mut egui::Ui) {
        // Пересканируем папку раз в 2 с или сразу после нового сохранения.
        let saves = status::saves().len();
        if self.replays_scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) || saves != self.saves_seen {
            self.saves_seen = saves;
            self.rescan_replays();
        }

        ui.horizontal(|ui| {
            let (bytes, count, free) = self.storage;
            let mut s = tf!("Повторов: {count} · {}", "Replays: {count} · {}", fmt_bytes(bytes));
            if let Some(f) = free {
                s += &tf!(" · свободно {}", " · {} free", fmt_bytes(f));
            }
            let w = ui.available_width() - 150.0;
            ui.allocate_ui(Vec2::new(w, 24.0), |ui| {
                ui.add(egui::Label::new(muted(s)).truncate()).on_hover_text(self.applied.out_dir.display().to_string());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t("📂 Открыть папку", "📂 Open folder")).clicked() {
                    let _ = std::fs::create_dir_all(&self.applied.out_dir);
                    let _ = Command::new("explorer").arg(&self.applied.out_dir).spawn();
                }
            });
        });

        if self.replays.is_empty() {
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(t("Пока нет повторов", "No replays yet")).color(TEXT).size(15.0));
                    ui.label(muted(tf!(
                        "Включите буфер и нажмите {}",
                        "Start the buffer and press {}",
                        pretty_hotkey(&self.applied.hotkey)
                    )));
                    ui.add_space(12.0);
                });
            });
            ui.add_space(4.0);
            self.cleanup_card(ui);
            return;
        }

        // Превью: как только фоновый поток сделал кадр — загружаем в текстуру.
        for it in &self.replays {
            if !self.thumbs.contains_key(&it.path) {
                if let Some(px) = replays::thumb(&it.path) {
                    let img = egui::ColorImage::from_rgba_unmultiplied([replays::THUMB_W as usize, replays::THUMB_H as usize], &px);
                    let tex = ui.ctx().load_texture(it.path.to_string_lossy(), img, egui::TextureOptions::LINEAR);
                    self.thumbs.insert(it.path.clone(), tex);
                }
            }
        }

        enum Act {
            Play(PathBuf),
            Delete(PathBuf),
            StartRename(PathBuf, String),
            Rename,
            CancelRename,
        }
        let mut act: Option<Act> = None;
        let out_dir = self.applied.out_dir.clone();
        let manual_dir = self.applied.manual_dir().to_path_buf();
        for it in &self.replays {
            let is_rec = it.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
            let game = games::game_of(&it.path, &out_dir).or_else(|| games::game_of(&it.path, &manual_dir));
            card().inner_margin(Margin::symmetric(10, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let size = Vec2::new(96.0, 54.0);
                    match self.thumbs.get(&it.path) {
                        Some(tex) => {
                            let r = ui.add(egui::Image::new(tex).fit_to_exact_size(size).corner_radius(6).sense(Sense::click()));
                            if r.on_hover_text(t("Смотреть", "Watch")).clicked() {
                                act = Some(Act::Play(it.path.clone()));
                            }
                        }
                        None => {
                            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                            ui.painter().rect_filled(r, 6, CONTROL);
                        }
                    }
                    let renaming = self.renaming.as_mut().filter(|(p, _)| *p == it.path);
                    if let Some((_, name)) = renaming {
                        // Переименование прямо в карточке.
                        ui.vertical(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(name).desired_width(200.0));
                            r.request_focus();
                            ui.horizontal(|ui| {
                                if ui.small_button(t("✔ Сохранить", "✔ Save")).clicked()
                                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                {
                                    act = Some(Act::Rename);
                                }
                                if ui.small_button(t("Отмена", "Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                    act = Some(Act::CancelRename);
                                }
                            });
                        });
                        return;
                    }
                    // Текст — в ширину, оставшуюся после кнопок справа.
                    let text_w = (ui.available_width() - 4.0 * 40.0 - 12.0).max(60.0);
                    ui.allocate_ui(Vec2::new(text_w, 54.0), |ui| ui.vertical(|ui| {
                        ui.set_max_width(text_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let name = it.path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                        let custom = !name.starts_with("VibeReplay_");
                        let title = if custom { name.clone() } else { fmt_date(it.modified) };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if is_rec {
                                ui.label(RichText::new("REC").size(11.0).strong().color(RED));
                            }
                            ui.add(egui::Label::new(RichText::new(title).color(TEXT).strong()).truncate());
                        });
                        let dur = replays::duration(&it.path).map(fmt_clock).unwrap_or_else(|| "…".into());
                        let mut sub = format!("{dur}  ·  {}", fmt_bytes(it.size));
                        if let Some(g) = &game {
                            sub += &format!("  ·  {g}");
                        }
                        ui.add(egui::Label::new(muted(sub)).truncate());
                    }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if ui.button("🗑").on_hover_text(t("Удалить в корзину", "Move to Recycle Bin")).clicked() {
                            act = Some(Act::Delete(it.path.clone()));
                        }
                        if ui.button("✏").on_hover_text(t("Переименовать", "Rename")).clicked() {
                            let stem = it.path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                            act = Some(Act::StartRename(it.path.clone(), stem));
                        }
                        if ui.button("📁").on_hover_text(t("Показать в папке", "Show in folder")).clicked() {
                            let _ = Command::new("explorer").arg(format!("/select,{}", it.path.display())).spawn();
                        }
                        let play = egui::Button::new(RichText::new("▶").color(Color32::WHITE)).fill(ACCENT);
                        if ui.add(play).on_hover_text(t("Смотреть", "Watch")).clicked() {
                            act = Some(Act::Play(it.path.clone()));
                        }
                    });
                });
            });
            ui.add_space(2.0);
        }
        match act {
            Some(Act::Play(p)) => self.open_player(&p),
            Some(Act::Delete(p)) => {
                if self.player.as_ref().is_some_and(|pl| pl.path == p) {
                    self.player = None;
                }
                if replays::recycle(&[&p]) {
                    status::log(tf!("В корзину: {}", "Moved to Recycle Bin: {}", p.file_name().unwrap_or_default().to_string_lossy()));
                } else {
                    status::log(t("Не удалось удалить файл (он открыт в плеере?)", "Could not delete the file (is it open in a player?)"));
                }
                self.thumbs.remove(&p);
                self.replays_scanned = None;
            }
            Some(Act::StartRename(p, stem)) => self.renaming = Some((p, stem)),
            Some(Act::Rename) => {
                if let Some((p, name)) = self.renaming.take() {
                    match replays::rename(&p, &name) {
                        Ok(to) => {
                            if let Some(tex) = self.thumbs.remove(&p) {
                                self.thumbs.insert(to, tex);
                            }
                        }
                        Err(e) => status::log(tf!("Не удалось переименовать: {e:#}", "Rename failed: {e:#}")),
                    }
                    self.replays_scanned = None;
                }
            }
            Some(Act::CancelRename) => self.renaming = None,
            None => {}
        }
        ui.add_space(4.0);
        self.cleanup_card(ui);
    }

    fn cleanup_card(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Автоочистка", "Auto-cleanup")));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (key, name) in [("off", t("Выкл", "Off")), ("count", t("По количеству", "By count")), ("size", t("По размеру", "By size"))] {
                    if pill(ui, c.cleanup == key, name) {
                        c.cleanup = key.into();
                    }
                }
            });
            match c.cleanup.as_str() {
                "count" => Self::row(ui, t("Хранить последние", "Keep the latest"), |ui| {
                    ui.add(egui::DragValue::new(&mut c.cleanup_count).range(1..=10000).suffix(t(" шт.", "")));
                }),
                "size" => Self::row(ui, t("Не больше", "At most"), |ui| {
                    ui.add(egui::DragValue::new(&mut c.cleanup_gb).range(1..=10000).suffix(t(" ГБ", " GB")));
                }),
                _ => {}
            }
            ui.label(muted(if c.cleanup == "off" {
                t("Повторы хранятся, пока вы не удалите их сами.", "Replays are kept until you delete them.")
            } else {
                t(
                    "Самые старые повторы VibeReplay уходят в корзину после каждого сохранения. Ручные записи и другие файлы не трогаются.",
                    "The oldest VibeReplay replays go to the Recycle Bin after each save. Manual recordings and other files are not touched.",
                )
            }));
        });
    }

    // ── Горячие клавиши ─────────────────────────────────────────────────────
    fn begin_capture(&mut self, what: Cap) {
        // Снимаем глобальные клавиши, иначе Windows перехватит их до окна.
        self.hotkey = None;
        self.record_hotkey = None;
        self.capturing = Some(what);
        self.hotkey_hint = None;
    }

    fn end_capture(&mut self) {
        self.capturing = None;
        self.register_hotkeys();
    }

    /// Ловит нажатие нового сочетания (клавиатура; для PTT — и кнопки мыши).
    fn handle_capture(&mut self, ui: &egui::Ui) {
        let Some(what) = self.capturing else { return };
        let events = ui.input(|i| i.events.clone());
        for e in events {
            let spec = match e {
                egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } => {
                    self.hotkey_hint = None;
                    self.end_capture();
                    return;
                }
                egui::Event::PointerButton { button, pressed: true, .. } if what == Cap::Ptt => match button {
                    egui::PointerButton::Middle => "mouse3".to_string(),
                    egui::PointerButton::Extra1 => "mouse4".to_string(),
                    egui::PointerButton::Extra2 => "mouse5".to_string(),
                    _ => continue,
                },
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    let name = key.name().to_lowercase();
                    if what == Cap::Ptt {
                        // PTT — одна клавиша, без модификаторов (её держат).
                        if ptt::vk_of(&name).is_none() {
                            self.hotkey_hint = Some(tf!("Клавишу «{}» использовать нельзя", "Key “{}” cannot be used", key.name()));
                            continue;
                        }
                        name
                    } else {
                        let mut parts = Vec::new();
                        if modifiers.ctrl {
                            parts.push("ctrl".to_string());
                        }
                        if modifiers.alt {
                            parts.push("alt".into());
                        }
                        if modifiers.shift {
                            parts.push("shift".into());
                        }
                        let is_fkey = name.starts_with('f') && name.len() > 1 && name[1..].chars().all(|c| c.is_ascii_digit());
                        if parts.is_empty() && !is_fkey {
                            self.hotkey_hint = Some(
                                t("Добавьте Ctrl, Alt или Shift (без них можно только F1–F24)", "Add Ctrl, Alt or Shift (only F1–F24 work alone)").into(),
                            );
                            continue;
                        }
                        parts.push(name);
                        let spec = parts.join("+");
                        if hotkey::parse(&spec).is_err() {
                            self.hotkey_hint = Some(tf!("Клавишу «{}» использовать нельзя", "Key “{}” cannot be used", key.name()));
                            continue;
                        }
                        spec
                    }
                }
                _ => continue,
            };
            // Клавиши применяются сразу — без кнопки «Применить».
            match what {
                Cap::Save => {
                    self.cfg.hotkey = spec.clone();
                    self.applied.hotkey = spec;
                }
                Cap::Record => {
                    self.cfg.record_hotkey = spec.clone();
                    self.applied.record_hotkey = spec;
                }
                Cap::Ptt => {
                    self.cfg.ptt_key = spec.clone();
                    self.applied.ptt_key = spec;
                }
            }
            self.hotkey_hint = None;
            self.save_settings();
            self.end_capture();
            return;
        }
    }

    fn hotkeys_card(&mut self, ui: &mut egui::Ui) {
        let rows = [
            (Cap::Save, t("Сохранить повтор", "Save replay"), self.applied.hotkey.clone(), self.hotkey.is_some()),
            (Cap::Record, t("Ручная запись (старт/стоп)", "Manual recording (start/stop)"), self.applied.record_hotkey.clone(), self.record_hotkey.is_some()),
            (Cap::Ptt, t("Нажми, чтобы говорить (держать)", "Push to talk (hold)"), self.applied.ptt_key.clone(), true),
        ];
        let mut start: Option<Cap> = None;
        let mut cancel = false;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Горячие клавиши", "Hotkeys")));
            for (what, label, spec, ok) in &rows {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(*label).color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.capturing == Some(*what) {
                            if ui.button(t("Отмена", "Cancel")).clicked() {
                                cancel = true;
                            }
                            ui.label(RichText::new(t("Нажмите…", "Press…")).color(ACCENT).strong());
                        } else {
                            if ui.add_enabled(self.capturing.is_none(), egui::Button::new(t("Изменить", "Change"))).clicked() {
                                start = Some(*what);
                            }
                            let busy = self.capturing.is_none() && !ok;
                            chip(ui, pretty_hotkey(spec), if busy { ORANGE } else { TEXT });
                        }
                    });
                });
            }
            if let Some(h) = &self.hotkey_hint {
                ui.label(warn(h.clone()));
            } else if self.capturing == Some(Cap::Ptt) {
                ui.label(muted(t("Клавиша или кнопка мыши (колесо, боковые) · Esc — отмена", "A key or mouse button (wheel, side buttons) · Esc to cancel")));
            } else if self.capturing.is_some() {
                ui.label(muted(t("Esc — отмена", "Esc to cancel")));
            } else if self.applied.hotkey == self.applied.record_hotkey {
                ui.label(warn(t("⚠ У сохранения и ручной записи одна клавиша — задайте разные", "⚠ Save and manual recording use the same key — set different ones")));
            } else if self.hotkey.is_none() || self.record_hotkey.is_none() {
                ui.label(warn(t("⚠ Оранжевое сочетание занято другой программой — выберите другое", "⚠ The orange combination is taken by another app — pick another")));
            }
        });
        if cancel {
            self.hotkey_hint = None;
            self.end_capture();
        }
        if let Some(w) = start {
            self.begin_capture(w);
        }
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        self.hotkeys_card(ui);
        ui.add_space(4.0);

        // Язык меняется сразу.
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Язык", "Language")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (code, name) in [("en", "English"), ("ru", "Русский"), ("auto", t("Как в Windows", "System"))] {
                        if pill(ui, self.applied.language == code, name) {
                            self.cfg.language = code.into();
                            self.applied.language = code.into();
                            i18n::set(code);
                            self.save_settings();
                        }
                    }
                });
            });
        });
        ui.add_space(4.0);

        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Папка для повторов", "Replays folder")));
            ui.horizontal(|ui| {
                let mut s = c.out_dir.to_string_lossy().to_string();
                let w = ui.available_width() - 44.0;
                if ui.add(egui::TextEdit::singleline(&mut s).desired_width(w)).changed() {
                    c.out_dir = s.into();
                }
                if ui.button("…").on_hover_text(t("Выбрать папку", "Choose folder")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_directory(&c.out_dir).pick_folder() {
                        c.out_dir = p;
                    }
                }
            });
            ui.add_space(4.0);
            ui.label(heading(t("Папка для ручных записей", "Manual recordings folder")));
            ui.horizontal(|ui| {
                let mut s = c.manual_dir.to_string_lossy().to_string();
                let w = ui.available_width() - 44.0;
                let edit = egui::TextEdit::singleline(&mut s).hint_text(t("Как у повторов", "Same as replays")).desired_width(w);
                if ui.add(edit).changed() {
                    c.manual_dir = s.into();
                }
                if ui.button("…").on_hover_text(t("Выбрать папку", "Choose folder")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_directory(c.manual_dir()).pick_folder() {
                        c.manual_dir = p;
                    }
                }
            });
            if !c.manual_dir.as_os_str().is_empty() && ui.small_button(t("Как у повторов", "Same as replays")).clicked() {
                c.manual_dir = PathBuf::new();
            }
            ui.add_space(4.0);
            ui.checkbox(&mut c.game_folders, t("Раскладывать по папкам игр (Replays\\Игра\\…)", "Sort into game folders (Replays\\Game\\…)"));
            ui.checkbox(&mut c.game_in_name, t("Название игры в имени файла", "Game name in the file name"));
            ui.checkbox(&mut c.overlay, t("Надпись «Повтор сохранён» поверх игры", "“Replay saved” overlay on top of the game"));
            let example = games::replay_path(c, "Counter-Strike 2");
            let rel = example.strip_prefix(&c.out_dir).map(|p| p.display().to_string()).unwrap_or_default();
            ui.add(egui::Label::new(muted(tf!("Пример: {rel}", "Example: {rel}"))).truncate());
        });
        ui.add_space(4.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Папка буфера", "Buffer folder")));
            ui.horizontal(|ui| {
                let mut s = c.buffer_dir.to_string_lossy().to_string();
                let w = ui.available_width() - 44.0;
                let edit = egui::TextEdit::singleline(&mut s).hint_text(t("Временная папка Windows", "Windows temp folder")).desired_width(w);
                if ui.add(edit).changed() {
                    c.buffer_dir = s.into();
                }
                if ui.button("…").on_hover_text(t("Выбрать папку", "Choose folder")).clicked() {
                    let start = if c.buffer_dir.as_os_str().is_empty() { std::env::temp_dir() } else { c.buffer_dir.clone() };
                    if let Some(p) = rfd::FileDialog::new().set_directory(start).pick_folder() {
                        c.buffer_dir = p;
                    }
                }
            });
            let root = recorder::buf_root(&c.buffer_dir);
            let need = c.bitrate as f32 / 8.0 * (c.seconds as f32 + 20.0);
            match recorder::free_space(&root) {
                Some(free) => {
                    let free_mb = free as f32 / 1_048_576.0;
                    let text = tf!("Свободно {} · буферу нужно ≈ {}", "{} free · buffer needs ≈ {}", fmt_size(free_mb), fmt_size(need));
                    if free_mb < need {
                        ui.label(warn(tf!("⚠ {text} — не хватит места", "⚠ {text} — not enough space")));
                    } else {
                        ui.label(muted(text));
                    }
                }
                None => {
                    ui.label(warn(t("⚠ Папка недоступна", "⚠ Folder is not accessible")));
                }
            }
            ui.horizontal(|ui| {
                if !c.buffer_dir.as_os_str().is_empty() && ui.small_button(t("По умолчанию", "Default")).clicked() {
                    c.buffer_dir = PathBuf::new();
                }
                // Длинный путь обрезаем, чтобы карточка не вылезала за окно.
                ui.add(egui::Label::new(muted(tf!("Файлы: {}", "Files: {}", root.display()))).truncate())
                    .on_hover_text(root.display().to_string());
            });
            ui.label(muted(t("Лучше SSD: буфер постоянно перезаписывается.", "An SSD is better: the buffer is rewritten constantly.")));
        });
        ui.add_space(4.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Запуск", "Startup")));
            ui.checkbox(&mut c.record_on_start, t("Начинать запись при запуске программы", "Start recording on launch"));
            // Автозапуск применяется сразу (это запись в реестре, а не в settings.json).
            if ui.checkbox(&mut self.autostart, t("Запускать вместе с Windows (сразу в трей)", "Start with Windows (in the tray)")).changed() {
                match autostart::set(self.autostart) {
                    Ok(()) => status::log(if self.autostart {
                        t("Автозапуск включён", "Autostart enabled")
                    } else {
                        t("Автозапуск выключен", "Autostart disabled")
                    }),
                    Err(e) => {
                        status::log(tf!("Не удалось изменить автозапуск: {e:#}", "Failed to change autostart: {e:#}"));
                        self.autostart = autostart::is_enabled();
                    }
                }
            }
            ui.checkbox(&mut c.start_minimized, t("Запускать свёрнутым в трей", "Start minimized to tray"));
            ui.checkbox(&mut c.close_to_tray, t("Крестик сворачивает в трей", "Close button hides to tray"));
            ui.checkbox(&mut c.notifications, t("Уведомления Windows о сохранении и ошибках", "Windows notifications for saves and errors"));
            ui.checkbox(&mut c.preview, t("Живой предпросмотр в окне", "Live preview in the window"))
                .on_hover_text(t("Выключите, чтобы ffmpeg не делал уменьшенную копию кадра", "Turn off so ffmpeg doesn't produce a downscaled copy"));
        });
        ui.add_space(4.0);

        // Статистика.
        let (bytes, count, free) = self.storage;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Статистика", "Statistics")));
            Self::row(ui, t("Повторы и записи", "Replays & recordings"), |ui| {
                ui.label(muted(format!("{count} · {}", fmt_bytes(bytes))));
            });
            if let Some(f) = free {
                Self::row(ui, t("Свободно на диске", "Free disk space"), |ui| {
                    ui.label(muted(fmt_bytes(f)));
                });
            }
            Self::row(ui, t("Буфер сейчас", "Buffer now"), |ui| {
                ui.label(muted(fmt_bytes(recorder::buffer_bytes())));
            });
            match stats::get() {
                Some(st) => {
                    Self::row(ui, t("Процессор", "CPU"), |ui| {
                        ui.label(muted(format!("{:.1}%", st.cpu)));
                    });
                    Self::row(ui, t("Видеокарта", "GPU"), |ui| {
                        ui.label(muted(if st.gpu_ok {
                            tf!("{:.0}% · кодер {:.0}%", "{:.0}% · encoder {:.0}%", st.gpu_3d, st.gpu_enc)
                        } else {
                            t("нет данных", "no data").into()
                        }));
                    });
                    Self::row(ui, t("Память", "Memory"), |ui| {
                        ui.label(muted(fmt_size(st.ram_mb)));
                    });
                }
                None => {
                    ui.label(muted(t("Собираю данные…", "Collecting data…")));
                }
            }
            ui.label(muted(t("Нагрузка — сама программа и её ffmpeg.", "Load includes the app and its ffmpeg processes.")));
        });
        ui.add_space(4.0);

        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            Self::row(ui, "ffmpeg", |ui| {
                ui.add(egui::TextEdit::singleline(&mut c.ffmpeg).desired_width(200.0)).on_hover_text(t(
                    "«ffmpeg» — найти автоматически, или полный путь к ffmpeg.exe",
                    "“ffmpeg” finds it automatically, or set a full path to ffmpeg.exe",
                ));
            });
        });
        ui.add_space(4.0);
        egui::CollapsingHeader::new(heading(t("Журнал", "Log"))).default_open(false).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("log").max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                for l in status::log_lines() {
                    ui.label(RichText::new(l).monospace().size(11.0).color(MUTED));
                }
            });
        });
        ui.add_space(8.0);
        let exit = egui::Button::new(RichText::new(t("✖  Выйти из VibeReplay", "✖  Quit VibeReplay")).color(TEXT))
            .fill(CONTROL)
            .corner_radius(10)
            .min_size(Vec2::new(ui.available_width(), 34.0));
        if ui.add(exit).on_hover_text(t("Остановить запись и закрыть программу", "Stop recording and close the app")).clicked() {
            quit();
        }
    }

    fn apply_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new(t("Изменения не применены", "Changes not applied")).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let apply = egui::Button::new(RichText::new(t("Применить", "Apply")).strong().color(Color32::WHITE)).fill(ACCENT).corner_radius(8);
                let hint = if self.applied.needs_restart(&self.cfg) {
                    t("Буфер перезапустится и очистится", "The buffer will restart and be cleared")
                } else {
                    t("Применится без перезапуска записи", "Applies without restarting the recording")
                };
                if ui.add(apply).on_hover_text(hint).clicked() {
                    self.apply();
                }
                if ui.button(t("Отменить", "Revert")).clicked() {
                    let tab = self.cfg.ui_tab;
                    self.cfg = self.applied.clone();
                    self.cfg.ui_tab = tab;
                }
            });
        });
    }

    // ── Встроенный плеер ────────────────────────────────────────────────────
    fn open_player(&mut self, p: &Path) {
        match Player::open(p, &config::resolve_ffmpeg(&self.applied.ffmpeg)) {
            Ok(pl) => {
                self.player = Some(pl);
                self.player_tex = None;
                self.seek_drag = None;
            }
            Err(e) => status::log(tf!("Не удалось открыть видео: {e:#}", "Failed to open video: {e:#}")),
        }
    }

    fn player_window(&mut self, ctx: &egui::Context) {
        let Some(pl) = self.player.as_mut() else { return };
        let tex = &mut self.player_tex;
        let seek_drag = &mut self.seek_drag;
        let mut close = false;
        let name = pl.path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let icon = egui::IconData { rgba: tray::ICON_256.to_vec(), width: 256, height: 256 };
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("vibereplay-player"),
            egui::ViewportBuilder::default()
                .with_title(format!("VibeReplay — {name}"))
                .with_inner_size([1000.0, 640.0])
                .with_min_inner_size([480.0, 320.0])
                .with_icon(std::sync::Arc::new(icon)),
            |ui, _| {
                let ctx = ui.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
                // Клавиши: пробел — пауза, стрелки — ±5 с.
                if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    pl.toggle();
                }
                if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                    let p = pl.position();
                    pl.seek(p - 5.0);
                }
                if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                    let p = pl.position();
                    pl.seek(p + 5.0);
                }
                pl.tick();
                if let Some((px, fresh)) = pl.frame.as_mut() {
                    if *fresh {
                        *fresh = false;
                        let img = egui::ColorImage::from_rgba_unmultiplied([pl.size.0 as usize, pl.size.1 as usize], px);
                        match tex {
                            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                            None => *tex = Some(ctx.load_texture("player", img, egui::TextureOptions::LINEAR)),
                        }
                    }
                }

                egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ui, |ui| {
                    let full = ui.max_rect();
                    let controls_h = 56.0;
                    let video = egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, full.max.y - controls_h));
                    // Картинка вписывается с сохранением пропорций; клик — пауза.
                    let (vw, vh) = (pl.size.0 as f32, pl.size.1 as f32);
                    let k = (video.width() / vw).min(video.height() / vh);
                    let r = egui::Rect::from_center_size(video.center(), Vec2::new(vw * k, vh * k));
                    let resp = ui.interact(video, ui.scope_id().with("video"), Sense::click());
                    if resp.clicked() {
                        pl.toggle();
                    }
                    match tex {
                        Some(t) => {
                            ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        None => {
                            ui.painter().text(video.center(), Align2::CENTER_CENTER, t("Загрузка…", "Loading…"), FontId::proportional(16.0), MUTED);
                        }
                    }

                    // Панель управления.
                    let bar = egui::Rect::from_min_max(egui::pos2(full.min.x, full.max.y - controls_h), full.max);
                    ui.painter().rect_filled(bar, 0, CARD);
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(12.0, 10.0))).layout(Layout::left_to_right(Align::Center)));
                    let ui = &mut child;
                    let play_txt = if pl.ended() { "⟲" } else if pl.playing { "⏸" } else { "▶" };
                    if ui.add(egui::Button::new(RichText::new(play_txt).size(16.0).color(Color32::WHITE)).fill(ACCENT).min_size(Vec2::new(40.0, 32.0))).clicked() {
                        pl.toggle();
                    }
                    let pos = pl.position() as f32;
                    let dur = pl.duration.max(0.1) as f32;
                    ui.label(RichText::new(format!("{} / {}", fmt_clock(seek_drag.unwrap_or(pos)), fmt_clock(dur))).color(TEXT).monospace());
                    // Справа: громкость, дорожка, внешние действия.
                    let right_w = 300.0 + if pl.tracks.len() > 1 { 150.0 } else { 0.0 };
                    ui.spacing_mut().slider_width = (ui.available_width() - right_w).max(80.0);
                    let mut v = seek_drag.unwrap_or(pos);
                    let r = ui.add(egui::Slider::new(&mut v, 0.0..=dur).show_value(false));
                    if r.dragged() {
                        *seek_drag = Some(v);
                    }
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        pl.seek(v as f64);
                        *seek_drag = None;
                    }
                    if pl.tracks.len() > 1 {
                        let mut tr = pl.track;
                        egui::ComboBox::from_id_salt("player-track").width(130.0).selected_text(pl.tracks[tr].clone()).show_ui(ui, |ui| {
                            for (i, name) in pl.tracks.iter().enumerate() {
                                ui.selectable_value(&mut tr, i, name);
                            }
                        });
                        if tr != pl.track {
                            pl.set_track(tr);
                        }
                    }
                    ui.label(RichText::new("🔊").color(TEXT));
                    ui.spacing_mut().slider_width = 80.0;
                    let mut vol = pl.volume;
                    if ui.add(egui::Slider::new(&mut vol, 0.0..=1.5).show_value(false)).changed() {
                        pl.set_volume(vol);
                    }
                    if ui.button("📁").on_hover_text(t("Показать в папке", "Show in folder")).clicked() {
                        let _ = Command::new("explorer").arg(format!("/select,{}", pl.path.display())).spawn();
                    }
                    if ui.button("↗").on_hover_text(t("Открыть в плеере Windows", "Open in the Windows player")).clicked() {
                        let _ = Command::new("cmd").args(["/C", "start", ""]).arg(&pl.path).spawn();
                    }
                });
                if pl.playing {
                    ctx.request_repaint_after(Duration::from_millis(15));
                }
            },
        );
        if close {
            self.player = None;
            self.player_tex = None;
            self.seek_drag = None;
        }
    }
}

fn fmt_date(t: std::time::SystemTime) -> String {
    const RU: [&str; 12] = [
        "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
    ];
    const EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    use chrono::{Datelike, Local};
    let d: chrono::DateTime<Local> = t.into();
    let today = Local::now().date_naive();
    let day = if d.date_naive() == today {
        crate::i18n::t("Сегодня", "Today").to_string()
    } else if Some(d.date_naive()) == today.pred_opt() {
        crate::i18n::t("Вчера", "Yesterday").to_string()
    } else if crate::i18n::en() {
        format!("{} {}", EN[d.month0() as usize], d.day())
    } else {
        format!("{} {}", d.day(), RU[d.month0() as usize])
    };
    format!("{day}, {}", d.format("%H:%M:%S"))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let state = recorder::state();
        // Трей: значок, подсказка и меню — при смене состояния или языка.
        let key = (state, manual::elapsed().is_some(), i18n::en());
        if self.tray_key != Some(key) {
            if let Some(t) = &self.tray {
                tray::update(&t.icon, state);
                t.retranslate();
            }
            self.tray_key = Some(key);
        }
        if self.hide_on_start {
            self.hide_on_start = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        // Alt+F4 и т.п.: ведём себя как кнопка ✕.
        if ctx.input(|i| i.viewport().close_requested()) && self.applied.close_to_tray && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        self.handle_capture(ui);

        // Профиль переключили из трея — перечитываем настройки.
        let ext = config::external_gen();
        if ext != self.external_seen {
            self.external_seen = ext;
            let tab = self.cfg.ui_tab;
            self.applied = config::current();
            self.cfg = self.applied.clone();
            self.cfg.ui_tab = tab;
        }
        // Подменю профилей в трее.
        let unchanged = self.applied.profiles.iter().any(|p| p.name == self.applied.active_profile && profiles::matches(&self.applied, p));
        let key = format!(
            "{}|{}|{unchanged}",
            self.applied.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join("\u{1}"),
            self.applied.active_profile
        );
        if key != self.tray_profiles {
            if let Some(t) = &self.tray {
                let names: Vec<String> = self.applied.profiles.iter().map(|p| p.name.clone()).collect();
                let active = self.applied.profiles.iter().find(|p| p.name == self.applied.active_profile && profiles::matches(&self.applied, p));
                t.set_profiles(&names, active.map(|p| p.name.as_str()));
            }
            self.tray_profiles = key;
        }

        egui::Panel::top("title")
            .exact_size(44.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin { left: 14, right: 6, top: 0, bottom: 0 }))
            .show(ui, |ui| self.title_bar(ui));

        if self.cfg.differs(&self.applied) {
            egui::Panel::bottom("apply")
                .exact_size(52.0)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(CARD).inner_margin(Margin::symmetric(16, 0)))
                .show(ui, |ui| self.apply_bar(ui));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin { left: 16, right: 16, top: 4, bottom: 12 }))
            .show(ui, |ui| {
                self.status_card(ui, state);
                ui.add_space(6.0);
                self.tabs(ui);
                egui::ScrollArea::vertical().id_salt("tab").auto_shrink([false, false]).show(ui, |ui| {
                    // Прослушивание для индикаторов — только на вкладке «Звук».
                    if self.cfg.ui_tab != 1 {
                        self.monitor = None;
                    }
                    match self.cfg.ui_tab {
                        1 => self.tab_audio(ui, state == State::Recording),
                        2 => self.tab_replays(ui),
                        3 => self.tab_settings(ui),
                        _ => self.tab_record(ui),
                    }
                });
            });

        self.player_window(&ctx);

        // Пульсация, REC и индикаторы — плавно; иначе раз в секунду.
        let fast = state == State::Recording || manual::elapsed().is_some();
        ctx.request_repaint_after(if fast { Duration::from_millis(33) } else { Duration::from_secs(1) });
    }
}
