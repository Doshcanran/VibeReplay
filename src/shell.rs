// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Безопасное открытие файлов и папок.
//!
//! Файлы открываются через ShellExecuteW («открыть» — как двойной щелчок в
//! Проводнике), без `cmd /C start`: командная строка интерпретирует `&`, `|`
//! и т. п. в имени файла. Для ссылок извне (`vibereplay:` из уведомлений)
//! дополнительно проверяется, что это наше видео из наших папок.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Открывает файл программой по умолчанию.
pub fn open_file(p: &Path) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let r = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
    };
    // По документации успех — значение больше 32.
    r as usize > 32
}

/// Открывает Проводник с выделенным файлом.
pub fn show_in_folder(p: &Path) {
    // explorer.exe сам разбирает аргумент (это не командная оболочка).
    let _ = Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
}

/// Открывает папку в Проводнике.
pub fn open_folder(p: &Path) {
    let _ = std::fs::create_dir_all(p);
    let _ = Command::new("explorer").arg(p).spawn();
}

/// Видео VibeReplay (.mp4/.mkv), которое действительно лежит внутри одной из
/// разрешённых папок (с учётом `..`, ссылок и регистра — после нормализации).
pub fn is_safe_media(p: &Path, allowed_dirs: &[PathBuf]) -> bool {
    let ext_ok = p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("mkv"));
    if !ext_ok {
        return false;
    }
    let Ok(real) = std::fs::canonicalize(p) else { return false };
    if !real.is_file() {
        return false;
    }
    allowed_dirs.iter().filter_map(|d| std::fs::canonicalize(d).ok()).any(|d| real.starts_with(&d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_must_be_inside_allowed_dirs() {
        let dir = std::env::temp_dir().join(format!("vr_shell_test_{}", std::process::id()));
        let inside = dir.join("Game");
        std::fs::create_dir_all(&inside).unwrap();
        let ok = inside.join("clip.mp4");
        let bad_ext = inside.join("evil.exe");
        let bat = inside.join("evil.mp4.bat");
        for f in [&ok, &bad_ext, &bat] {
            std::fs::write(f, b"x").unwrap();
        }
        let outside = std::env::temp_dir().join(format!("vr_shell_out_{}.mp4", std::process::id()));
        std::fs::write(&outside, b"x").unwrap();
        let allowed = vec![dir.clone()];

        assert!(is_safe_media(&ok, &allowed));
        assert!(!is_safe_media(&bad_ext, &allowed), "не видео");
        assert!(!is_safe_media(&bat, &allowed), "двойное расширение");
        assert!(!is_safe_media(&outside, &allowed), "вне разрешённых папок");
        assert!(!is_safe_media(&inside.join("..").join("..").join(outside.file_name().unwrap()), &allowed), "выход через ..");
        assert!(!is_safe_media(&inside.join("missing.mp4"), &allowed), "файла нет");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
    }
}
