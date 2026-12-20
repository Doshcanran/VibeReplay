// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Проверка ffmpeg: найден ли, какая версия, есть ли фильтр `gfxcapture`
//! (Windows Graphics Capture, появился в ffmpeg 8). Без него запись не
//! заработает — лучше сказать об этом прямо, чем показывать ошибки ffmpeg.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::recorder::CREATE_NO_WINDOW;
use crate::{status, tf};

#[derive(Clone, PartialEq, Debug)]
pub enum Ff {
    Checking,
    Ok(String),
    NotFound,
    /// Найден, но без gfxcapture (слишком старый).
    TooOld(String),
}

static STATUS: Mutex<Ff> = Mutex::new(Ff::Checking);

pub fn status() -> Ff {
    STATUS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Проверяет ffmpeg в фоне (при запуске и после смены пути в настройках).
pub fn check_async(setting: &str) {
    *STATUS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Ff::Checking;
    let setting = setting.to_string();
    std::thread::spawn(move || {
        let r = check(&crate::config::resolve_ffmpeg(&setting));
        match &r {
            Ff::NotFound => status::log(tf!("ffmpeg не найден: {setting}", "ffmpeg not found: {setting}")),
            Ff::TooOld(v) => status::log(tf!(
                "ffmpeg {v} без фильтра gfxcapture — нужен ffmpeg 8 или новее",
                "ffmpeg {v} has no gfxcapture filter — ffmpeg 8 or newer is required"
            )),
            _ => {}
        }
        *STATUS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = r;
        if let Some(c) = status::ctx() {
            c.request_repaint();
        }
    });
}

pub fn check(ffmpeg: &str) -> Ff {
    let run = |arg: &str| {
        Command::new(ffmpeg)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-hide_banner", arg])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    };
    let Ok(v) = run("-version") else { return Ff::NotFound };
    // «ffmpeg version 9.1-full_build-www.gyan.dev Copyright …» → «9.1-full_build-…»
    let version = String::from_utf8_lossy(&v.stdout)
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("ffmpeg version "))
        .map(|l| l.split_whitespace().next().unwrap_or("").to_string())
        .unwrap_or_else(|| "?".into());
    let filters = run("-filters").map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    if filters.split_whitespace().any(|w| w == "gfxcapture") {
        Ff::Ok(version)
    } else {
        Ff::TooOld(version)
    }
}

/// Ошибка для старта записи, если ffmpeg точно не годится.
pub fn blocking_error() -> Option<String> {
    match status() {
        Ff::NotFound => Some(tf!(
            "ffmpeg не найден — установите его (winget install Gyan.FFmpeg) или укажите путь в «⚙ Настройки»",
            "ffmpeg not found — install it (winget install Gyan.FFmpeg) or set the path in “⚙ Settings”"
        )),
        Ff::TooOld(v) => Some(tf!(
            "ffmpeg {v} слишком старый: нужен 8.0+ с фильтром gfxcapture",
            "ffmpeg {v} is too old: 8.0+ with the gfxcapture filter is required"
        )),
        _ => None,
    }
}
