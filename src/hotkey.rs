// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Глобальная горячая клавиша через WinAPI RegisterHotKey в отдельном потоке.

use std::sync::mpsc::channel;
use std::thread::JoinHandle;

use anyhow::{bail, Result};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, PostThreadMessageW, MSG, WM_HOTKEY, WM_QUIT,
};

const HOTKEY_ID: i32 = 1;

/// Разбирает строку вида "ctrl+shift+f10" в (модификаторы, виртуальный код клавиши).
pub fn parse(s: &str) -> Result<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods: HOT_KEY_MODIFIERS = MOD_NOREPEAT;
    let mut key: Option<u32> = None;
    for part in s.to_lowercase().split('+').map(str::trim) {
        match part {
            "alt" => mods |= MOD_ALT,
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            p if p.len() == 1 && p.chars().all(|c| c.is_ascii_alphanumeric()) => {
                key = Some(p.to_ascii_uppercase().as_bytes()[0] as u32);
            }
            p if p.starts_with('f') && p[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
                let n: u32 = p[1..].parse()?;
                key = Some(VK_F1 as u32 + n - 1);
            }
            "home" => key = Some(VK_HOME as u32),
            "end" => key = Some(VK_END as u32),
            "insert" => key = Some(VK_INSERT as u32),
            "pause" => key = Some(VK_PAUSE as u32),
            "printscreen" => key = Some(VK_SNAPSHOT as u32),
            other => bail!(crate::tf!("неизвестная клавиша: {other}", "unknown key: {other}")),
        }
    }
    match key {
        Some(k) => Ok((mods, k)),
        None => bail!(crate::tf!("нет основной клавиши: {s}", "no main key: {s}")),
    }
}

/// Зарегистрированный хоткей. При удалении (drop) снимается.
pub struct Hotkey {
    tid: u32,
    join: Option<JoinHandle<()>>,
}

impl Hotkey {
    /// Регистрирует хоткей; `on_press` вызывается в его потоке при каждом нажатии.
    pub fn register(spec: &str, on_press: impl Fn() + Send + 'static) -> Result<Self> {
        let (mods, vk) = parse(spec)?;
        let (tx, rx) = channel();
        let join = std::thread::spawn(move || unsafe {
            let ok = RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, mods, vk) != 0;
            let _ = tx.send(ok.then(|| GetCurrentThreadId()));
            if !ok {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
                    on_press();
                }
            }
            UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        });
        match rx.recv()? {
            Some(tid) => Ok(Self { tid, join: Some(join) }),
            None => bail!(crate::tf!("клавиша {spec} уже занята другой программой", "{spec} is already used by another app")),
        }
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        unsafe { PostThreadMessageW(self.tid, WM_QUIT, 0, 0) };
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}
