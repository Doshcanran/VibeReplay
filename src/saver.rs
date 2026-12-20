// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Сохранение повтора: склейка последних кусков буфера в один .mp4 без перекодирования.

use std::fs::File;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Result};

use crate::recorder::{list_segments, CREATE_NO_WINDOW, SEGMENT_SECS};

/// Склеивает последние `seconds` из буфера в файл `out`.
pub fn save(ffmpeg: &str, buf_dir: &Path, out: &Path, seconds: u32, tracks: &[String]) -> Result<PathBuf> {
    let segs = list_segments(buf_dir)?;
    if segs.is_empty() {
        bail!(crate::i18n::t("буфер ещё пуст", "the buffer is still empty"));
    }
    // Последний кусок ещё пишется — он тоже идёт в дело (mpegts читается и
    // недописанным), поэтому берём на один кусок больше.
    let n = (seconds.div_ceil(SEGMENT_SECS) + 1) as usize;
    let take = &segs[segs.len().saturating_sub(n)..];

    // Открываем все куски сразу: открытый файл остаётся читаемым, даже если
    // уборщик буфера удалит его, пока идёт долгое сохранение.
    let files: Vec<File> = take.iter().filter_map(|p| File::open(p).ok()).collect();

    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let out = out.to_path_buf();

    // Куски mpegts с непрерывными метками времени склеиваются побайтно —
    // подаём их подряд в stdin ffmpeg (список файлов в командной строке
    // для часового повтора не поместился бы в лимит Windows).
    let mut cmd = Command::new(ffmpeg);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "mpegts", "-i", "pipe:0"])
        .args(["-map", "0", "-c", "copy", "-avoid_negative_ts", "make_zero"]);
    // Названия звуковых дорожек — их видно в плеерах и монтажных программах.
    for (i, t) in tracks.iter().enumerate() {
        cmd.arg(format!("-metadata:s:a:{i}")).arg(format!("title={t}"));
        cmd.arg(format!("-metadata:s:a:{i}")).arg(format!("handler_name={t}"));
    }
    if seconds <= 600 {
        // faststart переписывает файл второй раз — для длинных повторов незачем.
        cmd.args(["-movflags", "+faststart"]);
    }
    let mut child = cmd
        .arg(&out)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take().unwrap();
    let feeder = std::thread::spawn(move || {
        let n = files.len();
        for (i, mut f) in files.into_iter().enumerate() {
            let ok = if i + 1 == n {
                // Последний кусок ещё пишется — без его недописанного кадра.
                let mut b = Vec::new();
                use std::io::{Read, Write};
                f.read_to_end(&mut b).is_ok() && stdin.write_all(trim_incomplete(&b)).is_ok()
            } else {
                std::io::copy(&mut f, &mut stdin).is_ok()
            };
            if !ok {
                break; // ffmpeg завершился с ошибкой — она будет в stderr
            }
        }
        // stdin закрывается здесь — ffmpeg видит конец потока.
    });
    let o = child.wait_with_output()?;
    let _ = feeder.join();
    if !o.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(out)
}

/// Обрезает недописанный хвост MPEG-TS: оставляет целые пакеты по 188 байт
/// и отрезает последний кадр видео (он может быть оборван на середине).
/// Видео — поток с наибольшим числом пакетов.
fn trim_incomplete(b: &[u8]) -> &[u8] {
    const P: usize = 188;
    let b = &b[..b.len() / P * P];
    let pid = |i: usize| ((b[i + 1] as u16 & 0x1f) << 8) | b[i + 2] as u16;
    let mut counts = std::collections::HashMap::<u16, usize>::new();
    for i in (0..b.len()).step_by(P) {
        if b[i] == 0x47 {
            *counts.entry(pid(i)).or_default() += 1;
        }
    }
    let Some((&video, _)) = counts.iter().max_by_key(|(_, c)| **c) else { return b };
    // Последний пакет, с которого начинается новый кадр видео (флаг PUSI).
    let last_start = (0..b.len())
        .step_by(P)
        .rev()
        .find(|&i| b[i] == 0x47 && pid(i) == video && b[i + 1] & 0x40 != 0);
    match last_start {
        Some(i) if i > 0 => &b[..i],
        _ => b,
    }
}

pub fn beep() {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::MB_OK;
    unsafe { MessageBeep(MB_OK) };
}
