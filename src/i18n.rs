// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Язык интерфейса: русский или английский.
//!
//! Строки переводятся на месте: `t("Сохранить", "Save")`, а для строк с
//! подстановками — `tf!("Сохранено: {}", "Saved: {}", name)`. Язык можно
//! менять на лету: каждая строка выбирается при отрисовке.

use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(false);

/// "ru", "en" или "auto" (по языку Windows).
pub fn set(code: &str) {
    let en = match code {
        "ru" => false,
        "en" => true,
        _ => !system_is_russian(),
    };
    EN.store(en, Ordering::Relaxed);
}

pub fn en() -> bool {
    EN.load(Ordering::Relaxed)
}

/// Строка на текущем языке.
pub fn t(ru: &'static str, en: &'static str) -> &'static str {
    if self::en() { en } else { ru }
}

/// Русский интерфейс для русского, украинского, белорусского и казахского Windows.
fn system_is_russian() -> bool {
    use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
    let primary = unsafe { GetUserDefaultUILanguage() } & 0x3ff;
    matches!(primary, 0x19 | 0x22 | 0x23 | 0x3f)
}

/// `tf!("Сохранено: {}", "Saved: {}", x)` — format! на текущем языке.
#[macro_export]
macro_rules! tf {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::en() { format!($en $(, $arg)*) } else { format!($ru $(, $arg)*) }
    };
}
