// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Общие элементы окна: форматирование, карточки, индикаторы, тема.

use super::*;

pub(super) fn tabs() -> [&'static str; 4] {
    [t("Запись", "Capture"), t("Звук", "Audio"), t("Повторы", "Replays"), t("⚙ Настройки", "⚙ Settings")]
}

/// Пресеты качества: название, высота кадра (0 — как у источника), fps, Мбит/с.
pub(super) fn presets() -> [(&'static str, u32, u32, u32); 4] {
    [
        (t("Экономный", "Economy"), 720, 30, 6),
        (t("Стандарт", "Standard"), 1080, 60, 15),
        (t("Высокое", "High"), 1440, 60, 30),
        (t("Максимум", "Maximum"), 0, 60, 50),
    ]
}

pub(super) fn fmt_size(mb: f32) -> String {
    if mb >= 1024.0 {
        tf!("{:.1} ГБ", "{:.1} GB", mb / 1024.0)
    } else {
        tf!("{:.0} МБ", "{:.0} MB", mb)
    }
}

pub(super) fn fmt_bytes(b: u64) -> String {
    fmt_size(b as f32 / 1_048_576.0)
}

pub(super) fn fmt_len(secs: u32) -> String {
    if secs < 60 {
        tf!("{} сек", "{} s", secs)
    } else if secs % 60 == 0 {
        tf!("{} мин", "{} min", secs / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

pub(super) fn fmt_clock(secs: f32) -> String {
    let s = secs.max(0.0) as u32;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// "ctrl+alt+f10" → "Ctrl + Alt + F10", "mouse4" → "Mouse 4"
pub(super) fn pretty_hotkey(s: &str) -> String {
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

pub(super) fn card() -> egui::Frame {
    egui::Frame::new().fill(CARD).corner_radius(12).inner_margin(Margin::same(14))
}

pub(super) fn muted(t: impl Into<String>) -> RichText {
    RichText::new(t).color(MUTED).size(12.5)
}

pub(super) fn warn(t: impl Into<String>) -> RichText {
    RichText::new(t).color(ORANGE).size(12.5)
}

pub(super) fn heading(t: &str) -> RichText {
    RichText::new(t).color(TEXT)
}

/// Тонкая полоса прогресса.
pub(super) fn progress(ui: &mut egui::Ui, frac: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2, CONTROL);
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
    p.rect_filled(fill, 2, color);
}

/// Индикатор громкости: пик в дБ, шкала −60…0 дБ, зелёный → жёлтый → красный.
pub(super) fn meter(ui: &mut egui::Ui, level: f32, active: bool) {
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
pub(super) fn pill(ui: &mut egui::Ui, selected: bool, text: &str) -> bool {
    let b = egui::Button::new(RichText::new(text).size(12.5).color(if selected { TEXT } else { MUTED }))
        .fill(if selected { ACCENT } else { CONTROL })
        .corner_radius(8)
        .min_size(Vec2::new(40.0, 24.0));
    ui.add(b).clicked() && !selected
}

/// Плашка с текстом (например, текущая клавиша).
pub(super) fn chip(ui: &mut egui::Ui, text: String, color: Color32) {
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

/// Видно ли главное окно: не скрыто в трей и не свёрнуто.
pub(super) fn window_visible() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, IsWindowVisible};
    static HWND: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let h = *HWND.get_or_init(|| {
        let title: Vec<u16> = tray::TITLE.encode_utf16().chain(Some(0)).collect();
        let cls: Vec<u16> = "Window Class".encode_utf16().chain(Some(0)).collect();
        unsafe { FindWindowW(cls.as_ptr(), title.as_ptr()) as usize }
    });
    h == 0 || unsafe { IsWindowVisible(h as _) != 0 && IsIconic(h as _) == 0 }
}

pub(super) fn fmt_date(t: std::time::SystemTime) -> String {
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
