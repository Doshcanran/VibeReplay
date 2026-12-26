// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! VibeReplay — лёгкий рекордер повторов («как ShadowPlay») для Windows.
//!
//! * ffmpeg захватывает экран или окно через Windows Graphics Capture
//!   (`gfxcapture`) прямо в видеопамять и кодирует видеокартой (NVENC, AMF,
//!   QSV) — процессор кадры не трогает.
//! * Звук системы (WASAPI loopback) и микрофон снимаются через cpal и идут в
//!   ffmpeg по именованным каналам; ffmpeg сводит их в одну дорожку.
//! * ffmpeg пишет поток кусками по 2 секунды во временную папку, программа
//!   удаляет старые куски — получается кольцевой буфер на диске.
//! * По горячей клавише (или из окна/трея) последние N секунд склеиваются в
//!   `.mp4` без перекодирования.

// В релизной сборке — без консольного окна.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod appaudio;
mod autostart;
mod audio;
mod config;
#[cfg(test)]
mod core_tests;
mod crash;
mod ffcheck;
mod games;
mod gpu;
mod hotkey;
mod manual;
mod membuf;
mod i18n;
mod notify;
mod overlay;
mod pipe;
mod player;
mod profiles;
mod ptt;
mod recorder;
mod replays;
mod saver;
mod shell;
mod sources;
mod stats;
mod status;
mod tray;

use std::sync::Arc;

use eframe::egui;

fn main() -> eframe::Result {
    crash::install();
    // Запуск по кнопке уведомления (vibereplay:open/…): открыть и выйти.
    if let Some(link) = std::env::args().nth(1) {
        if notify::handle_link(&link) {
            return Ok(());
        }
    }
    if already_running() {
        // Вторая копия: просто показываем окно первой.
        let title: Vec<u16> = tray::TITLE.encode_utf16().chain(Some(0)).collect();
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            let h = FindWindowW(std::ptr::null(), title.as_ptr());
            if !h.is_null() {
                ShowWindow(h, SW_SHOW);
                ShowWindow(h, SW_RESTORE);
                SetForegroundWindow(h);
            }
        }
        return Ok(());
    }

    let mut cfg = config::load();
    i18n::set(&cfg.language);
    ffcheck::check_async(&cfg.ffmpeg);
    // Первый запуск: готовые профили.
    if cfg.profiles.is_empty() {
        cfg.profiles = profiles::defaults(&cfg);
    }
    notify::register();
    // Буферы, оставшиеся от прошлых запусков (если программу убили).
    // Удаляются только наши подпапки, не сама выбранная папка.
    let _ = std::fs::remove_dir_all(recorder::buf_root(std::path::Path::new("")));
    let _ = std::fs::remove_dir_all(recorder::buf_root(&cfg.buffer_dir));
    // Запуск из автозагрузки — сразу в трей.
    let from_autostart = std::env::args().any(|a| a == autostart::TRAY_ARG);
    let icon = egui::IconData { rgba: tray::ICON_256.to_vec(), width: 256, height: 256 };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title(tray::TITLE)
            .with_inner_size([460.0, 780.0])
            .with_resizable(false)
            .with_decorations(false)
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };
    let result = eframe::run_native(
        tray::TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, cfg, from_autostart)))),
    );
    recorder::stop_and_wait();
    result
}

/// Именованный мьютекс: не даём запустить вторую копию.
fn already_running() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = "Local\\vibereplay-single-instance".encode_utf16().chain(Some(0)).collect();
    unsafe {
        CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}
