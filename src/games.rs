// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Какая игра сейчас записывается — для папок и имён файлов повторов.

use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use crate::config::Settings;
use crate::sources;

/// Программы, которые игрой не считаются (рабочий стол, проводник, мы сами).
const NOT_GAMES: [&str; 5] = ["explorer.exe", "vibereplay.exe", "searchhost.exe", "shellexperiencehost.exe", "startmenuexperiencehost.exe"];

/// Название игры для повтора: окно, которое пишется (режим «Окно»),
/// иначе активное окно. «Рабочий стол», если игры нет.
pub fn current_game(s: &Settings) -> String {
    let exe = s
        .capture_window
        .then(|| sources::find_window(&s.window_exe, &s.window_title))
        .flatten()
        .and_then(|w| sources::exe_path_of(w.hwnd as _).map(|(_, p)| p))
        .or_else(|| {
            let fg = unsafe { GetForegroundWindow() };
            (!fg.is_null()).then(|| sources::exe_path_of(fg).map(|(_, p)| p)).flatten()
        });
    let Some(path) = exe else { return desktop() };
    let file = path.rsplit('\\').next().unwrap_or(&path).to_string();
    if NOT_GAMES.iter().any(|n| file.eq_ignore_ascii_case(n)) {
        return desktop();
    }
    let name = file_description(&path).unwrap_or_else(|| file.trim_end_matches(".exe").trim_end_matches(".EXE").to_string());
    let clean = sanitize(&name);
    if clean.is_empty() { desktop() } else { clean }
}

fn desktop() -> String {
    crate::i18n::t("Рабочий стол", "Desktop").to_string()
}

/// Подходит для имени файла/папки: без запрещённых символов, не длиннее 40.
pub fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c })
        .collect();
    let mut out = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    out = out.trim_end_matches('.').to_string();
    out.chars().take(40).collect::<String>().trim().to_string()
}

/// «Описание файла» из свойств exe (у игр там обычно нормальное название).
fn file_description(path: &str) -> Option<String> {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr() as _) == 0 {
            return None;
        }
        // Язык и кодовая страница первой записи.
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let q: Vec<u16> = "\\VarFileInfo\\Translation".encode_utf16().chain(Some(0)).collect();
        let (lang, cp) = if VerQueryValueW(buf.as_ptr() as _, q.as_ptr(), &mut ptr, &mut len) != 0 && len >= 4 {
            let p = ptr as *const u16;
            (*p, *p.add(1))
        } else {
            (0x0409, 0x04B0)
        };
        let key = format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription");
        let q: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
        if VerQueryValueW(buf.as_ptr() as _, q.as_ptr(), &mut ptr, &mut len) == 0 || len == 0 {
            return None;
        }
        let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
        let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        let d = String::from_utf16_lossy(&s[..n]).trim().to_string();
        // Описание вроде «Game launcher» или пустое — не годится.
        (!d.is_empty() && d.len() <= 60).then_some(d)
    }
}

/// Путь для нового повтора с учётом настроек папок и имён.
pub fn replay_path(s: &Settings, game: &str) -> std::path::PathBuf {
    let date = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let dir = if s.game_folders { s.out_dir.join(game) } else { s.out_dir.clone() };
    let name = if s.game_in_name {
        format!("VibeReplay_{}_{date}.mp4", game.replace(' ', "-"))
    } else {
        format!("VibeReplay_{date}.mp4")
    };
    dir.join(name)
}

/// Игра, к которой относится повтор (по папке), если он лежит в подпапке.
pub fn game_of(path: &Path, out_dir: &Path) -> Option<String> {
    let parent = path.parent()?;
    if parent == out_dir {
        return None;
    }
    Some(parent.file_name()?.to_string_lossy().into_owned())
}
