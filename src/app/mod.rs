// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Окно VibeReplay на egui: тёмная тема, своя шапка, карточка статуса,
//! вкладки и встроенный плеер (отдельное окно). Все строки — на двух языках.

use std::path::{Path, PathBuf};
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

mod audio_tab;
mod capture_tab;
mod header;
mod player_window;
mod replays_tab;
mod settings_tab;
mod widgets;

pub use widgets::apply_theme;
use widgets::*;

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

/// Какую клавишу сейчас задаём нажатием.
#[derive(Clone, Copy, PartialEq)]
enum Cap {
    Save,
    Record,
    Buffer,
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
    recorder::stop_and_wait();
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}

pub struct App {
    /// Настройки в редакторе.
    cfg: Settings,
    /// Действующие настройки (с которыми идёт запись).
    applied: Settings,
    hotkey: Option<Hotkey>,
    record_hotkey: Option<Hotkey>,
    buffer_hotkey: Option<Hotkey>,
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
        let snap = sources::snapshot();
        let (monitors, hdr) = (snap.monitors, snap.hdr);
        let mut app = Self {
            cfg: cfg.clone(),
            applied: cfg,
            hotkey: None,
            record_hotkey: None,
            buffer_hotkey: None,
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
        self.buffer_hotkey = None;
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
        if self.applied.buffer_hotkey != self.applied.hotkey && self.applied.buffer_hotkey != self.applied.record_hotkey {
            match Hotkey::register(&self.applied.buffer_hotkey, recorder::toggle) {
                Ok(h) => self.buffer_hotkey = Some(h),
                Err(e) => status::log(tf!("Клавиша буфера не работает: {e:#}", "Buffer hotkey does not work: {e:#}")),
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
        let hotkeys_changed = self.cfg.hotkey != self.applied.hotkey
            || self.cfg.record_hotkey != self.applied.record_hotkey
            || self.cfg.buffer_hotkey != self.applied.buffer_hotkey;
        let restart = self.applied.needs_restart(&self.cfg) && recorder::state() == State::Recording;
        if self.cfg.ffmpeg != self.applied.ffmpeg {
            crate::ffcheck::check_async(&self.cfg.ffmpeg);
        }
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
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // «Окно видно» — по Windows (eframe может рисовать и скрытое окно):
        // от этого зависят предпросмотр, статистика и фоновые опросы.
        if window_visible() {
            status::ui_heartbeat();
        }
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
        } else {
            // Панель занимает один авто-id. Без этого при её появлении менялись id
            // всего, что ниже, и ползунок «застывал» на первом же шаге.
            ui.skip_ahead_auto_ids(1);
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
                    // Отступ снизу: последняя карточка не прилипает к краю окна.
                    ui.add_space(8.0);
                });
            });

        self.player_window(&ctx);

        // Пульсация, REC и индикаторы — плавно; иначе раз в секунду.
        let fast = state == State::Recording || manual::elapsed().is_some();
        ctx.request_repaint_after(if fast { Duration::from_millis(33) } else { Duration::from_secs(1) });
    }
}
