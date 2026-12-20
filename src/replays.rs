// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Сохранённые повторы: список, длительность и превью (в фоне), удаление в
//! корзину и автоочистка старых.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::SystemTime;

use crate::config::Settings;
use crate::recorder::CREATE_NO_WINDOW;
use crate::status;

/// Размер превью (RGBA), 16:9.
pub const THUMB_W: u32 = 192;
pub const THUMB_H: u32 = 108;

pub struct Item {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

#[derive(Default)]
struct Meta {
    /// NaN — длительность узнать не удалось.
    duration: f32,
    /// RGBA THUMB_W×THUMB_H; None — превью не получилось.
    thumb: Option<Vec<u8>>,
}

static META: Mutex<Option<HashMap<PathBuf, Meta>>> = Mutex::new(None);
static PROBING: AtomicBool = AtomicBool::new(false);

/// Видео в папке, от новых к старым (не больше `limit`).
pub fn scan(dir: &Path, limit: usize) -> Vec<Item> {
    let mut v = all_videos(dir);
    v.truncate(limit);
    v
}

/// Все видео в папке повторов и её подпапках (папки игр), от новых к старым.
pub fn all_videos(dir: &Path) -> Vec<Item> {
    fn collect(dir: &Path, depth: u32, out: &mut Vec<Item>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if depth > 0 {
                    collect(&p, depth - 1, out);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4") || x.eq_ignore_ascii_case("mkv")) {
                if let Ok(modified) = m.modified() {
                    out.push(Item { path: p, size: m.len(), modified });
                }
            }
        }
    }
    let mut v = Vec::new();
    collect(dir, 1, &mut v);
    v.sort_by(|a, b| b.modified.cmp(&a.modified));
    v
}

/// Переименовывает повтор в той же папке. Возвращает новый путь.
pub fn rename(p: &Path, new_name: &str) -> anyhow::Result<PathBuf> {
    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_else(|| "mp4".into());
    let stem = crate::games::sanitize(new_name.trim().trim_end_matches(&format!(".{ext}")));
    anyhow::ensure!(!stem.is_empty(), crate::i18n::t("пустое имя", "empty name"));
    let to = p.with_file_name(format!("{stem}.{ext}"));
    anyhow::ensure!(!to.exists(), crate::i18n::t("файл с таким именем уже есть", "a file with this name already exists"));
    std::fs::rename(p, &to)?;
    if let Some(m) = META.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        if let Some(v) = m.remove(p) {
            m.insert(to.clone(), v);
        }
    }
    Ok(to)
}

/// Сколько места занимают повторы VibeReplay и сколько их.
pub fn usage(dir: &Path) -> (u64, usize) {
    // Повторы и ручные записи VibeReplay (MKV тоже).
    let v: Vec<Item> = all_videos(dir)
        .into_iter()
        .filter(|i| i.path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("VibeReplay_") || n.to_string_lossy().starts_with("Replay_")))
        .collect();
    (v.iter().map(|i| i.size).sum(), v.len())
}

pub fn duration(p: &Path) -> Option<f32> {
    META.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref()?.get(p).map(|m| m.duration).filter(|d| d.is_finite())
}

/// Превью кадра (RGBA THUMB_W×THUMB_H), если уже готово.
pub fn thumb(p: &Path) -> Option<Vec<u8>> {
    META.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref()?.get(p)?.thumb.clone()
}

/// Узнаёт длительность и делает превью для новых файлов — в одном фоновом потоке.
pub fn probe_missing(items: &[Item], ffmpeg: &str) {
    let missing: Vec<(PathBuf, u64, SystemTime)> = {
        let g = META.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        items
            .iter()
            .filter(|i| g.as_ref().is_none_or(|m| !m.contains_key(&i.path)))
            .map(|i| (i.path.clone(), i.size, i.modified))
            .collect()
    };
    if missing.is_empty() || PROBING.swap(true, Ordering::SeqCst) {
        return;
    }
    let ffmpeg = ffmpeg.to_string();
    let ffprobe = sibling(&ffmpeg, "ffprobe");
    std::thread::spawn(move || {
        for (p, size, modified) in missing {
            let duration = Command::new(&ffprobe)
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
                .arg(&p)
                .stdin(Stdio::null())
                .output()
                .ok()
                .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f32>().ok())
                .unwrap_or(f32::NAN);
            let thumb = make_thumb(&ffmpeg, &p, size, modified, duration);
            META.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(p, Meta { duration, thumb });
            if let Some(c) = status::ctx() {
                c.request_repaint();
            }
        }
        PROBING.store(false, Ordering::SeqCst);
    });
}

fn thumbs_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("VibeReplay").join("thumbs")
}

/// Кадр из середины первых секунд ролика, вписанный в 16:9 с полями.
/// Кэшируется на диске (ключ — путь, размер и время изменения файла).
fn make_thumb(ffmpeg: &str, p: &Path, size: u64, modified: SystemTime, duration: f32) -> Option<Vec<u8>> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (p, size, modified).hash(&mut h);
    let cache = thumbs_dir().join(format!("{:016x}.rgba", h.finish()));
    let need = (THUMB_W * THUMB_H * 4) as usize;
    if let Ok(b) = std::fs::read(&cache) {
        if b.len() == need {
            return Some(b);
        }
    }
    let at = if duration.is_finite() { (duration * 0.3).min(3.0) } else { 0.0 };
    let o = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-v", "error", "-ss", &format!("{at:.2}"), "-i"])
        .arg(p)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "scale={THUMB_W}:{THUMB_H}:force_original_aspect_ratio=decrease,pad={THUMB_W}:{THUMB_H}:(ow-iw)/2:(oh-ih)/2"
        ))
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if o.stdout.len() != need {
        return None;
    }
    let _ = std::fs::create_dir_all(thumbs_dir());
    let _ = std::fs::write(&cache, &o.stdout);
    Some(o.stdout)
}

/// ffprobe лежит рядом с ffmpeg.
fn sibling(ffmpeg: &str, name: &str) -> String {
    let p = Path::new(ffmpeg);
    if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe")) {
        p.with_file_name(format!("{name}.exe")).to_string_lossy().into_owned()
    } else {
        name.into()
    }
}

/// Перемещает файлы в корзину (их можно восстановить).
pub fn recycle(paths: &[&Path]) -> bool {
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };
    if paths.is_empty() {
        return true;
    }
    // Список путей через \0, в конце двойной \0.
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.as_os_str().to_string_lossy().encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as _;
    let ok = unsafe { SHFileOperationW(&mut op) } == 0;
    if let Some(m) = META.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        for p in paths {
            m.remove(*p);
        }
    }
    ok
}

/// Только наши файлы: автоочистка не трогает чужие видео в той же папке.
fn is_ours(p: &Path) -> bool {
    let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    (n.starts_with("VibeReplay_") || n.starts_with("Replay_")) && n.to_lowercase().ends_with(".mp4")
}

/// Автоочистка по настройкам: оставляет последние N повторов или не больше
/// N ГБ; лишние (самые старые) уходят в корзину. `keep` — не трогать этот файл.
pub fn auto_cleanup(s: &Settings, keep: Option<&Path>) {
    if s.cleanup == "off" {
        return;
    }
    let ours: Vec<Item> = all_videos(&s.out_dir).into_iter().filter(|i| is_ours(&i.path)).collect();
    let mut remove: Vec<&Path> = Vec::new();
    match s.cleanup.as_str() {
        "count" => {
            let n = s.cleanup_count.max(1) as usize;
            remove.extend(ours.iter().skip(n).map(|i| i.path.as_path()));
        }
        "size" => {
            let limit = s.cleanup_gb.max(1) as u64 * 1024 * 1024 * 1024;
            let mut total = 0u64;
            for i in &ours {
                total += i.size;
                if total > limit {
                    remove.push(&i.path);
                }
            }
        }
        _ => {}
    }
    remove.retain(|p| Some(*p) != keep);
    if remove.is_empty() {
        return;
    }
    let n = remove.len();
    if recycle(&remove) {
        status::log(crate::tf!("Автоочистка: старых повторов в корзину — {n}", "Auto-cleanup: {n} old replay(s) moved to the Recycle Bin"));
    } else {
        status::log(crate::i18n::t("Автоочистка: не удалось переместить файлы в корзину", "Auto-cleanup: failed to move files to the Recycle Bin"));
    }
}
