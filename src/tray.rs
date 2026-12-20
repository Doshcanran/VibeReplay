// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Иконка в трее, её меню и рисование самой иконки.

use anyhow::Result;
use eframe::egui;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
};

use crate::i18n::t;
use crate::recorder::{self, State};

pub const TITLE: &str = "VibeReplay";

/// Иконка приложения (из assets/vibereplay.png, подготовлена в build.rs).
pub static ICON_32: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon32.rgba"));
pub static ICON_256: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon256.rgba"));

/// Иконка трея: иконка приложения + цветная точка состояния в углу
/// (красная — запись, оранжевая — ошибка, без точки — остановлено).
fn tray_rgba(s: State) -> Vec<u8> {
    let mut px = ICON_32.to_vec();
    let dot = match s {
        State::Recording => Some(state_color(s)),
        State::Failed => Some(state_color(s)),
        State::Stopped => None,
    };
    if let Some(color) = dot {
        let (cx, cy, r) = (25.0f32, 25.0f32, 6.0f32);
        for y in 0..32 {
            for x in 0..32 {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                // Тёмная обводка 1.5 px, чтобы точка читалась на любом фоне.
                let (rgb, a) = if d <= r {
                    (color, (r - d + 0.5).clamp(0.0, 1.0))
                } else if d <= r + 1.5 {
                    ([23, 25, 31], (r + 1.5 - d + 0.5).clamp(0.0, 1.0))
                } else {
                    continue;
                };
                let i = (y * 32 + x) * 4;
                for k in 0..3 {
                    px[i + k] = (px[i + k] as f32 * (1.0 - a) + rgb[k] as f32 * a) as u8;
                }
                px[i + 3] = px[i + 3].max((a * 255.0) as u8);
            }
        }
    }
    px
}

pub fn state_color(s: State) -> [u8; 3] {
    match s {
        State::Recording => [220, 40, 40],
        State::Stopped => [120, 120, 120],
        State::Failed => [230, 160, 20],
    }
}

fn icon_for(s: State) -> tray_icon::Icon {
    tray_icon::Icon::from_rgba(tray_rgba(s), 32, 32).expect("иконка")
}

pub fn tooltip_for(s: State) -> String {
    let st = match s {
        State::Recording => t("идёт запись", "recording"),
        State::Stopped => t("остановлено", "stopped"),
        State::Failed => t("ошибка записи", "recording error"),
    };
    let rec = crate::manual::elapsed().map_or(String::new(), |e| format!(" · REC {}:{:02}", e as u32 / 60, e as u32 % 60));
    format!("VibeReplay — {st}{rec}")
}

/// Иконка в трее и пункты её меню (тексты меняются при смене языка).
pub struct Tray {
    pub icon: TrayIcon,
    profiles: Submenu,
    profile_items: std::cell::RefCell<Vec<CheckMenuItem>>,
    show: MenuItem,
    save: MenuItem,
    rec: MenuItem,
    quit: MenuItem,
}

impl Tray {
    /// Переводит меню на текущий язык.
    pub fn retranslate(&self) {
        self.show.set_text(t("Открыть окно", "Open window"));
        self.save.set_text(t("Сохранить повтор", "Save replay"));
        self.rec.set_text(if crate::manual::elapsed().is_some() {
            t("Остановить ручную запись", "Stop manual recording")
        } else {
            t("Начать ручную запись", "Start manual recording")
        });
        self.quit.set_text(t("Выход", "Quit"));
        self.profiles.set_text(t("Профиль", "Profile"));
    }

    /// Перестраивает подменю профилей (галочка — у активного).
    pub fn set_profiles(&self, names: &[String], active: Option<&str>) {
        let mut items = self.profile_items.borrow_mut();
        for it in items.drain(..) {
            let _ = self.profiles.remove(&it);
        }
        let mut map = PROFILE_IDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.clear();
        for n in names {
            let it = CheckMenuItem::new(n, true, Some(n) == active.map(|a| a.to_string()).as_ref(), None);
            let _ = self.profiles.append(&it);
            map.push((it.id().clone(), n.clone()));
            items.push(it);
        }
    }
}

/// Пункт меню → имя профиля.
static PROFILE_IDS: std::sync::Mutex<Vec<(MenuId, String)>> = std::sync::Mutex::new(Vec::new());

fn profile_for(id: &MenuId) -> Option<String> {
    PROFILE_IDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().find(|(i, _)| i == id).map(|(_, n)| n.clone())
}

impl Tray {
}

pub fn create(ctx: egui::Context) -> Result<Tray> {
    let show = MenuItem::new("", true, None);
    let save = MenuItem::new("", true, None);
    let rec = MenuItem::new("", true, None);
    let quit = MenuItem::new("", true, None);
    let profiles = Submenu::new("", true);
    let menu = Menu::new();
    menu.append_items(&[&show, &save, &rec, &PredefinedMenuItem::separator(), &profiles, &PredefinedMenuItem::separator(), &quit])?;

    let (show_id, save_id, rec_id, quit_id) = (show.id().clone(), save.id().clone(), rec.id().clone(), quit.id().clone());
    let ctx_menu = ctx.clone();
    // Обработчики вызываются из цикла сообщений главного потока — даже когда
    // окно скрыто и egui не перерисовывается.
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        if e.id == show_id {
            show_window(&ctx_menu);
        } else if e.id == save_id {
            recorder::save_replay();
        } else if e.id == rec_id {
            crate::manual::toggle();
            ctx_menu.request_repaint();
        } else if e.id == quit_id {
            crate::app::quit();
        } else if let Some(name) = profile_for(&e.id) {
            crate::profiles::activate(&name);
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            show_window(&ctx);
        }
    }));

    let s = recorder::state();
    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(tooltip_for(s))
        .with_icon(icon_for(s))
        .build()?;
    let tray = Tray { icon, profiles, profile_items: Default::default(), show, save, rec, quit };
    tray.retranslate();
    Ok(tray)
}

pub fn update(tray: &TrayIcon, s: State) {
    let _ = tray.set_icon(Some(icon_for(s)));
    let _ = tray.set_tooltip(Some(tooltip_for(s)));
}

/// Показывает окно. Через WinAPI, потому что у скрытого окна egui не
/// обрабатывает команды (нет кадров).
pub fn show_window(ctx: &egui::Context) {
    let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let h = FindWindowW(std::ptr::null(), title.as_ptr());
        if !h.is_null() {
            ShowWindow(h, SW_SHOW);
            ShowWindow(h, SW_RESTORE);
            SetForegroundWindow(h);
        }
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    /// Сохраняет значки трея в PNG, если задана папка в VIBEREPLAY_ICON_DUMP.
    #[test]
    fn tray_icons() {
        use super::*;
        for (s, name) in [(State::Recording, "rec"), (State::Stopped, "stop"), (State::Failed, "fail")] {
            let px = tray_rgba(s);
            assert_eq!(px.len(), 32 * 32 * 4);
            if let Ok(dir) = std::env::var("VIBEREPLAY_ICON_DUMP") {
                let f = std::fs::File::create(format!("{dir}/tray_{name}.png")).unwrap();
                let mut e = png::Encoder::new(f, 32, 32);
                e.set_color(png::ColorType::Rgba);
                e.write_header().unwrap().write_image_data(&px).unwrap();
            }
        }
    }
}
