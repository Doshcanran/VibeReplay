// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Уведомления Windows (toast) и протокол `vibereplay:` для их кнопок.
//!
//! Чтобы уведомления шли от имени «VibeReplay», в HKCU регистрируется
//! AppUserModelID (имя и иконка). Кнопки «Открыть» / «Показать в папке»
//! открывают ссылку `vibereplay:open/<путь>` — Windows запускает наш exe с этим
//! аргументом, он открывает файл и сразу завершается.

use std::path::Path;

use anyhow::Result;
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

use crate::autostart::reg;
use crate::status;

const AUMID: &str = "VibeReplay";
const SCHEME: &str = "vibereplay";

/// Регистрирует имя/иконку для уведомлений и протокол vibereplay: (в фоне, при каждом запуске).
pub fn register() {
    std::thread::spawn(|| {
        let Ok(exe) = std::env::current_exe() else { return };
        let icon = write_icon();
        let aumid = format!(r"HKCU\Software\Classes\AppUserModelId\{AUMID}");
        let _ = reg(&["add", &aumid, "/v", "DisplayName", "/t", "REG_SZ", "/d", "VibeReplay", "/f"]);
        if let Some(icon) = icon {
            let _ = reg(&["add", &aumid, "/v", "IconUri", "/t", "REG_SZ", "/d", &icon, "/f"]);
        }
        let proto = format!(r"HKCU\Software\Classes\{SCHEME}");
        let _ = reg(&["add", &proto, "/ve", "/t", "REG_SZ", "/d", "URL:VibeReplay", "/f"]);
        let _ = reg(&["add", &proto, "/v", "URL Protocol", "/t", "REG_SZ", "/d", "", "/f"]);
        let cmd = format!("\"{}\" \"%1\"", exe.display());
        let _ = reg(&["add", &format!(r"{proto}\shell\open\command"), "/ve", "/t", "REG_SZ", "/d", &cmd, "/f"]);
    });
}

/// Сохраняет иконку уведомлений в %APPDATA%\VibeReplay\icon.png.
fn write_icon() -> Option<String> {
    let dir = std::path::PathBuf::from(std::env::var("APPDATA").ok()?).join("VibeReplay");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("icon.png");
    let file = std::fs::File::create(&path).ok()?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 256, 256);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().ok()?;
    w.write_image_data(crate::tray::ICON_256).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// Обрабатывает запуск по ссылке vibereplay:… Возвращает true, если это была она.
pub fn handle_link(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix(SCHEME).and_then(|r| r.strip_prefix(':')) else {
        return false;
    };
    let (action, enc) = rest.split_once('/').unwrap_or((rest, ""));
    let path = decode(enc);
    let _ = match action {
        "open" => std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(&path)
            .creation_flags_no_window()
            .spawn(),
        _ => std::process::Command::new("explorer").arg(format!("/select,{path}")).spawn(),
    };
    true
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}
impl NoWindow for std::process::Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(crate::recorder::CREATE_NO_WINDOW)
    }
}

/// Процентное кодирование: в ссылке остаются только безопасные символы.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn show(xml: &str) -> Result<()> {
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&toast)?;
    Ok(())
}

/// «Повтор сохранён» с кнопками «Открыть» и «Показать в папке».
pub fn saved(path: &Path, secs: f32) {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) as f64 / 1_048_576.0;
    let size = if size >= 1024.0 { crate::tf!("{:.1} ГБ", "{:.1} GB", size / 1024.0) } else { crate::tf!("{size:.0} МБ", "{size:.0} MB") };
    let s = secs.max(0.0) as u32;
    let body = format!("{}:{:02} · {}", s / 60, s % 60, size);
    let enc = encode(&path.to_string_lossy());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let xml = format!(
        r#"<toast activationType="protocol" launch="{SCHEME}:open/{enc}">
  <visual><binding template="ToastGeneric">
    <text>{title}</text>
    <text>{body}</text>
    <text placement="attribution">{name}</text>
  </binding></visual>
  <actions>
    <action content="{open}" activationType="protocol" arguments="{SCHEME}:open/{enc}"/>
    <action content="{folder}" activationType="protocol" arguments="{SCHEME}:folder/{enc}"/>
  </actions>
</toast>"#,
        body = xml_escape(&body),
        title = crate::i18n::t("Повтор сохранён", "Replay saved"),
        open = crate::i18n::t("Открыть", "Open"),
        folder = crate::i18n::t("Показать в папке", "Show in folder"),
        name = xml_escape(&name),
    );
    if let Err(e) = show(&xml) {
        status::log(crate::tf!("Уведомление не показано: {e}", "Notification not shown: {e}"));
        crate::saver::beep();
    }
}

/// Простое уведомление: заголовок и текст.
pub fn simple(title: &str, body: &str) {
    let xml = format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#,
        xml_escape(title),
        xml_escape(body)
    );
    if let Err(e) = show(&xml) {
        status::log(crate::tf!("Уведомление не показано: {e}", "Notification not shown: {e}"));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn link_roundtrip() {
        let p = r"C:\Users\Имя Фамилия\Videos\Replays\VibeReplay_2026-12-20 #1 & 50%.mp4";
        let e = super::encode(p);
        assert!(e.chars().all(|c| c.is_ascii_alphanumeric() || "-_.~%".contains(c)));
        assert_eq!(super::decode(&e), p);
    }
}
