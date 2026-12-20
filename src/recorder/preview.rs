// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Живой предпросмотр: крошечный отдельный ffmpeg (4 кадра/с, ~384 px),
//! который работает, только пока окно программы видно.

use super::*;

/// Последний кадр предпросмотра: ширина, высота, RGBA, номер кадра.
pub(crate) static PREVIEW: Mutex<Option<(u32, u32, Vec<u8>, u64)>> = Mutex::new(None);

pub(crate) fn set_preview(w: u32, h: u32, px: &[u8]) {
    let mut g = PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let seq = g.as_ref().map_or(0, |p| p.3) + 1;
    *g = Some((w, h, px.to_vec(), seq));
    drop(g);
    repaint();
}

/// Кадр предпросмотра, если он новее `after`.
pub fn preview_frame(after: u64) -> Option<(u32, u32, Vec<u8>, u64)> {
    PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().filter(|p| p.3 > after).cloned()
}

pub fn clear_preview() {
    *PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Предпросмотр: источник gfxcapture, ширина, высота, 10 бит.
pub(crate) type PreviewSpec = (String, u32, u32, bool);

/// Что сейчас показывать: источник буфера, иначе ручной записи.
pub(crate) static PREVIEW_BUF: Mutex<Option<PreviewSpec>> = Mutex::new(None);

pub(crate) static PREVIEW_MAN: Mutex<Option<PreviewSpec>> = Mutex::new(None);

pub(crate) fn set_preview_spec(manual: bool, spec: Option<PreviewSpec>) {
    let slot = if manual { &PREVIEW_MAN } else { &PREVIEW_BUF };
    *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = spec;
    ensure_preview_manager();
}

/// Поток-распорядитель: держит ffmpeg предпросмотра, только пока окно
/// видно, идёт запись и предпросмотр включён. Свернули в трей — закрывает.
pub(crate) fn ensure_preview_manager() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        std::thread::spawn(|| {
            let mut running: Option<(PreviewSpec, Child)> = None;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let want = if status::ui_visible() {
                    PREVIEW_BUF
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone()
                        .or_else(|| PREVIEW_MAN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone())
                } else {
                    None
                };
                let same = match (&running, &want) {
                    (Some((r, c)), Some(w)) => r == w && c.id() != 0,
                    (None, None) => true,
                    _ => false,
                };
                // Упал сам — перезапустим.
                let dead = running.as_mut().is_some_and(|(_, c)| !matches!(c.try_wait(), Ok(None)));
                if same && !dead {
                    continue;
                }
                if let Some((_, mut c)) = running.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                match want {
                    Some(spec) => {
                        let ff = crate::config::resolve_ffmpeg(&crate::config::current().ffmpeg);
                        if let Some(c) = spawn_preview(&ff, &spec) {
                            running = Some((spec, c));
                        }
                    }
                    None => clear_preview(),
                }
            }
        });
    });
}

/// Крошечный ffmpeg для живого предпросмотра: 4 кадра/с, ~384 px, кадры в stdout.
pub(crate) fn spawn_preview(ffmpeg: &str, p: &(String, u32, u32, bool)) -> Option<Child> {
    let (target, pw, ph, ten_bit) = p;
    let down = if *ten_bit { "x2bgr10le" } else { "bgra" };
    let mut child = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-hide_banner", "-loglevel", "quiet", "-f", "lavfi", "-i"])
        .arg(format!(
            "gfxcapture={target}:max_framerate=4:width={pw}:height={ph}:resize_mode=scale_aspect:capture_cursor=0{}",
            if *ten_bit { ":output_fmt=10bit" } else { "" }
        ))
        .args(["-vf", &format!("hwdownload,format={down},format=rgba"), "-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    kill_with_parent(&child);
    let mut out = child.stdout.take()?;
    let (pw, ph) = (*pw, *ph);
    std::thread::spawn(move || {
        use std::io::Read;
        let mut px = vec![0u8; (pw * ph * 4) as usize];
        while out.read_exact(&mut px).is_ok() {
            set_preview(pw, ph, &px);
        }
    });
    Some(child)
}
