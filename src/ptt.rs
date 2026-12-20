// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! «Нажми, чтобы говорить»: опрашиваем клавишу (или кнопку мыши) 60 раз в
//! секунду через GetAsyncKeyState — работает в любой игре, без хуков.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2};

use crate::audio::{PTT_ENABLED, PTT_OPEN};

/// Виртуальный код клавиши PTT (0 — не задана).
static VK: AtomicU32 = AtomicU32::new(0);

/// Код клавиши: «mouse4», «mouse5», «mouse3» или клавиатура в формате хоткея.
pub fn vk_of(spec: &str) -> Option<u32> {
    match spec.trim().to_lowercase().as_str() {
        "mouse3" => Some(VK_MBUTTON as u32),
        "mouse4" => Some(VK_XBUTTON1 as u32),
        "mouse5" => Some(VK_XBUTTON2 as u32),
        s => crate::hotkey::parse(s).ok().map(|(_, vk)| vk),
    }
}

/// Применяет настройки PTT; поток опроса запускается один раз.
pub fn configure(enabled: bool, key: &str) {
    let vk = if enabled { vk_of(key).unwrap_or(0) } else { 0 };
    VK.store(vk, Ordering::Relaxed);
    PTT_ENABLED.store(vk != 0, Ordering::Relaxed);
    static START: Once = Once::new();
    START.call_once(|| {
        std::thread::spawn(|| loop {
            let vk = VK.load(Ordering::Relaxed);
            let down = vk != 0 && unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0;
            PTT_OPEN.store(down, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(16));
        });
    });
}

pub fn is_open() -> bool {
    PTT_OPEN.load(Ordering::Relaxed)
}
