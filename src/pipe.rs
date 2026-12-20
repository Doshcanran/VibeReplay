// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Именованные каналы Windows: через них звук идёт в ffmpeg
//! (у процесса один stdin, а звуковых потоков может быть два).

use std::fs::File;
use std::io::Write;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
use windows_sys::Win32::System::Pipes::*;

use crate::audio::Feed;

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Создаёт канал и возвращает (путь для ffmpeg, серверный конец).
pub fn create() -> Result<(String, File)> {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = format!(r"\\.\pipe\vibereplay_{}_{}", std::process::id(), n);
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let h = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_BYTE | PIPE_WAIT,
            1,
            1 << 20,
            1 << 20,
            0,
            std::ptr::null(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        bail!("CreateNamedPipe failed: {}", std::io::Error::last_os_error());
    }
    Ok((path, unsafe { File::from_raw_handle(h as _) }))
}

/// В отдельном потоке ждёт подключения ffmpeg и перекачивает в канал звук.
pub fn spawn_writer(mut pipe: File, feed: Feed) {
    std::thread::spawn(move || {
        unsafe { ConnectNamedPipe(pipe.as_raw_handle() as _, std::ptr::null_mut()) };
        // Всё, что накопилось до подключения ffmpeg, выбрасываем —
        // иначе звук начнётся раньше видео.
        while feed.rx.try_recv().is_ok() {}
        while let Ok(chunk) = feed.rx.recv() {
            if pipe.write_all(&chunk).is_err() {
                break; // ffmpeg завершился
            }
        }
    });
}

/// Разблокирует писателя, который ещё ждёт подключения (если ffmpeg умер раньше).
pub fn unblock(path: &str) {
    let _ = std::fs::OpenOptions::new().read(true).open(path);
}
