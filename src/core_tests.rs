// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Тесты ядра: то, что раньше проверялось только вручную.
//! `cargo test --release` — быстрые; склейка буфера требует ffmpeg
//! (если его нет, тест пропускается с сообщением).

use std::path::Path;
use std::process::Command;

use crate::config::{AppTrack, Settings};
use crate::recorder;

// ── Обрезка недописанного кадра ────────────────────────────────────────────

/// Пакет MPEG-TS: PID и флаг «начало кадра» (PUSI).
fn ts_packet(pid: u16, pusi: bool) -> Vec<u8> {
    let mut p = vec![0xFFu8; 188];
    p[0] = 0x47;
    p[1] = ((pid >> 8) as u8 & 0x1F) | if pusi { 0x40 } else { 0 };
    p[2] = pid as u8;
    p[3] = 0x10;
    p
}

#[test]
fn trim_cuts_last_video_frame_and_partial_packet() {
    let (v, a) = (256, 257);
    let mut ts = Vec::new();
    for (pid, pusi) in [(v, true), (v, false), (v, false), (a, true), (v, false), (v, true), (v, false)] {
        ts.extend(ts_packet(pid, pusi));
    }
    let last_frame_start = 5 * 188;
    ts.extend_from_slice(&[0x47, 0x01, 0x00]); // оборванный пакет
    let out = crate::saver::trim_incomplete(&ts);
    assert_eq!(out.len(), last_frame_start, "отрезается последний (недописанный) кадр видео");
}

#[test]
fn trim_keeps_data_without_frame_start() {
    let ts: Vec<u8> = (0..3).flat_map(|_| ts_packet(256, false)).collect();
    assert_eq!(crate::saver::trim_incomplete(&ts).len(), ts.len());
}

// ── Раскладка звука ────────────────────────────────────────────────────────

fn settings(sys: bool, mic: bool, separate: bool, apps: &[(&str, bool)]) -> Settings {
    let mut s = Settings::default();
    s.system_audio = sys;
    s.mic = mic;
    s.separate_tracks = separate;
    s.app_tracks = apps.iter().map(|(e, ex)| AppTrack { exe: e.to_string(), volume: 1.0, exclude: *ex }).collect();
    s
}

#[test]
fn track_layouts() {
    crate::i18n::set("en");
    let t = |s: &Settings| recorder::track_titles(s);
    assert_eq!(t(&settings(true, false, false, &[])), ["System audio"]);
    assert_eq!(t(&settings(true, true, false, &[])), ["Mix"]);
    assert_eq!(t(&settings(true, true, true, &[])), ["Mix", "System audio", "Microphone"]);
    // Приложения — всегда своей дорожкой.
    assert_eq!(t(&settings(true, true, false, &[("Discord.exe", true)])), ["Mix", "Discord"]);
    assert_eq!(t(&settings(false, false, false, &[])), Vec::<String>::new());
}

#[test]
fn excluded_app_goes_to_mix_included_app_does_not() {
    let lay = recorder::audio_layout(&settings(true, true, false, &[("Discord.exe", true), ("brave.exe", false)]));
    // Источники: 0 система, 1 микрофон, 2 Discord (исключён из системы), 3 brave.
    assert_eq!(lay.mix, vec![0, 1, 2], "исключённое приложение нужно в миксе, остальные уже в звуке системы");
}

// ── Размер кадра, настройки, клавиши, порядок кусков ───────────────────────

#[test]
fn scaled_size_keeps_aspect_and_even_sides() {
    assert_eq!(recorder::scaled_size(3440, 1440, 0), (3440, 1440));
    assert_eq!(recorder::scaled_size(3440, 1440, 1080), (2580, 1080));
    assert_eq!(recorder::scaled_size(1366, 768, 720), (1280, 720));
    assert_eq!(recorder::scaled_size(1920, 1080, 2160), (1920, 1080), "не увеличиваем");
    let (w, h) = recorder::scaled_size(1365, 767, 0);
    assert!(w % 2 == 0 && h % 2 == 0);
}

#[test]
fn settings_normalize_and_restart_rules() {
    let mut s = Settings { seconds: 600, ..Default::default() };
    s.normalize();
    assert!(s.length_minutes && s.seconds == 600);
    let mut s = Settings { seconds: 5, ..Default::default() };
    s.normalize();
    assert_eq!(s.seconds, 10);

    let a = Settings::default();
    let mut b = a.clone();
    b.hotkey = "ctrl+f1".into();
    b.buffer_hotkey = "ctrl+f2".into();
    b.cleanup = "count".into();
    assert!(!a.needs_restart(&b), "клавиши и автоочистка — без перезапуска");
    b.bitrate = 40;
    assert!(a.needs_restart(&b), "битрейт — перезапуск буфера");
}

#[test]
fn hotkey_parsing() {
    assert!(crate::hotkey::parse("ctrl+alt+f10").is_ok());
    assert!(crate::hotkey::parse("Ctrl + Shift + S").is_ok());
    assert!(crate::hotkey::parse("ctrl+alt").is_err(), "нет основной клавиши");
    assert!(crate::hotkey::parse("ctrl+banana").is_err());
    assert!(crate::ptt::vk_of("mouse4").is_some());
}

#[test]
fn game_names_are_safe_for_paths() {
    assert_eq!(crate::games::sanitize(r#"Half-Life: Alyx <VR> "Beta"?"#), "Half-Life Alyx VR Beta");
    assert_eq!(crate::games::sanitize("..."), "");
}

#[test]
fn segments_sort_by_generation_then_index() {
    let dir = std::env::temp_dir().join(format!("vr_seg_order_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["seg_00001_000000.ts", "seg_00000_000010.ts", "seg_00000_000002.ts", "other.txt"] {
        std::fs::write(dir.join(n), b"").unwrap();
    }
    let names: Vec<String> = recorder::list_segments(&dir)
        .unwrap()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["seg_00000_000002.ts", "seg_00000_000010.ts", "seg_00001_000000.ts"]);
    let _ = std::fs::remove_dir_all(&dir);
}

// ── Склейка буфера из двух поколений (как при бесшовной смене) ─────────────

fn tool(ffmpeg: &str, name: &str) -> String {
    Path::new(ffmpeg).with_file_name(format!("{name}.exe")).to_string_lossy().into_owned()
}

/// Пишет куски буфера: тестовая картинка + тон, как делает настоящая запись.
fn write_generation(ffmpeg: &str, dir: &Path, generation: u32, secs: u32, offset: Option<f64>) -> bool {
    let mut c = Command::new(ffmpeg);
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30"])
        .args(["-f", "lavfi", "-i", "sine=f=440:sample_rate=48000"])
        .args(["-t", &secs.to_string(), "-map", "0:v", "-map", "1:a"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "60"])
        .args(["-force_key_frames", "expr:gte(t,n_forced*2)", "-c:a", "aac"]);
    if let Some(o) = offset {
        c.args(["-output_ts_offset", &format!("{o:.3}")]);
    }
    c.args(["-f", "segment", "-segment_time", "2", "-segment_format", "mpegts"])
        .arg(dir.join(format!("seg_{generation:05}_%06d.ts")));
    c.status().is_ok_and(|s| s.success())
}

#[test]
fn buffer_save_across_generations_is_clean() {
    let ffmpeg = crate::config::resolve_ffmpeg("ffmpeg");
    if Command::new(&ffmpeg).arg("-version").output().is_err() {
        eprintln!("ffmpeg не найден — тест склейки пропущен");
        return;
    }
    let dir = std::env::temp_dir().join(format!("vr_save_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Поколение 0: 6 с. Поколение 1 продолжает метки после паузы 0,4 с
    // (как при бесшовной смене) и пишет ещё 6 с. Задержку мультиплексора
    // MPEG-TS (~1,4 с) он добавляет к каждому поколению сам — как и в программе.
    assert!(write_generation(&ffmpeg, &dir, 0, 6, None));
    assert!(write_generation(&ffmpeg, &dir, 1, 6, Some(6.0 + 0.4)));
    // Последний кусок «ещё пишется» — обрываем его на середине.
    let last = recorder::list_segments(&dir).unwrap().pop().unwrap();
    let len = std::fs::metadata(&last).unwrap().len();
    let f = std::fs::OpenOptions::new().write(true).open(&last).unwrap();
    f.set_len(len * 2 / 3 + 77).unwrap();
    drop(f);

    let out = dir.join("out.mp4");
    let saved = crate::saver::save(&ffmpeg, &dir, &out, 60, &["Mix".into()]).expect("сохранение");

    let probe = Command::new(tool(&ffmpeg, "ffprobe"))
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(&saved)
        .output()
        .unwrap();
    let dur: f64 = String::from_utf8_lossy(&probe.stdout).trim().parse().unwrap_or(0.0);
    assert!(dur > 10.0 && dur < 13.5, "длительность склейки {dur:.2} с");

    let decode = Command::new(&ffmpeg).args(["-v", "error", "-i"]).arg(&saved).args(["-f", "null", "-"]).output().unwrap();
    let errors = String::from_utf8_lossy(&decode.stderr);
    assert!(errors.trim().is_empty(), "битые кадры:\n{errors}");

    // Метки видео строго растут: нет наложения поколений.
    let pts = Command::new(tool(&ffmpeg, "ffprobe"))
        .args(["-v", "error", "-select_streams", "v", "-show_entries", "packet=dts_time", "-of", "csv=p=0"])
        .arg(&saved)
        .output()
        .unwrap();
    let ts: Vec<f64> = String::from_utf8_lossy(&pts.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect();
    assert!(ts.windows(2).all(|w| w[1] > w[0]), "метки времени должны строго расти");
    let max_gap = ts.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
    assert!(max_gap < 0.6, "пауза на стыке поколений {max_gap:.2} с");

    let _ = std::fs::remove_dir_all(&dir);
}
