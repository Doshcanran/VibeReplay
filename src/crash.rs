// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Отчёт о сбое: паника в любом потоке записывается в файл
//! %LOCALAPPDATA%\VibeReplay\crash-<время>.log (причина, место, трассировка,
//! последние строки журнала), а пользователь получает уведомление.

use std::backtrace::Backtrace;
use std::io::Write;
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("VibeReplay")
}

pub fn install() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("<без имени>").to_string();
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "?".into());
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let path = dir().join(format!("crash-{}.log", chrono::Local::now().format("%Y%m%d-%H%M%S")));
        let _ = std::fs::create_dir_all(dir());
        if let Ok(mut f) = std::fs::File::create(&path) {
            let _ = writeln!(f, "VibeReplay {} crash", env!("CARGO_PKG_VERSION"));
            let _ = writeln!(f, "thread: {thread}\npanic: {msg}\nat: {place}\n");
            let _ = writeln!(f, "backtrace:\n{}\n", Backtrace::force_capture());
            let _ = writeln!(f, "log:");
            for l in crate::status::log_lines() {
                let _ = writeln!(f, "{l}");
            }
        }
        crate::status::log(format!("CRASH [{thread}] {msg} @ {place} → {}", path.display()));
        // Уведомление — не должно само уронить обработчик.
        let _ = std::panic::catch_unwind(|| {
            crate::notify::simple(
                crate::i18n::t("VibeReplay: внутренняя ошибка", "VibeReplay: internal error"),
                &crate::tf!("Отчёт сохранён: {}", "Report saved: {}", path.display()),
            )
        });
        prev(info);
    }));
}
