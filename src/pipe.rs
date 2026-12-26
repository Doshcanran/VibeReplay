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

/// Непредсказуемая часть имени канала (без внешних зависимостей: случайный
/// ключ RandomState + время + счётчик).
fn random_tag() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.write_u32(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.finish()
}

/// Создаёт канал и возвращает (путь для ffmpeg, серверный конец).
/// Имя случайное; FILE_FLAG_FIRST_PIPE_INSTANCE — чужой процесс не мог
/// создать канал с этим именем раньше нас; удалённые клиенты запрещены.
pub fn create() -> Result<(String, File)> {
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    let path = format!(r"\\.\pipe\vibereplay_{}_{:016x}", std::process::id(), random_tag());
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let h = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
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

/// В отдельном потоке ждёт подключения ffmpeg (процесс `client_pid`) и
/// перекачивает в канал звук. Подключился кто-то другой — канал закрывается.
pub fn spawn_writer(mut pipe: File, feed: Feed, client_pid: u32) {
    std::thread::spawn(move || {
        let h = pipe.as_raw_handle() as _;
        unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) };
        let mut pid = 0u32;
        let ok = unsafe { GetNamedPipeClientProcessId(h, &mut pid) } != 0;
        if ok && pid == std::process::id() {
            return; // это наш unblock(): ffmpeg остановлен, так и не открыв канал
        }
        if !ok || pid != client_pid {
            crate::status::log(crate::tf!(
                "Канал звука: подключился чужой процесс ({pid}) — отключаю",
                "Audio pipe: unexpected client process ({pid}) — disconnecting"
            ));
            unsafe { DisconnectNamedPipe(h) };
            return;
        }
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
