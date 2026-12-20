// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Ручная запись: вторая горячая клавиша — «старт/стоп», независимо от буфера.
//!
//! Отдельный ffmpeg пишет сразу в файл MKV (он остаётся читаемым, даже если
//! программа внезапно закроется) в папку игры. Источник, звук, качество и
//! кодировщик — те же настройки, что и у буфера.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::config::{self, Settings};
use crate::i18n::t;
use crate::recorder::{self, Launched};
use crate::{games, notify, overlay, status, tf};

struct Manual {
    proc: Launched,
    path: PathBuf,
    game: String,
    started: Instant,
    notifications: bool,
    overlay: bool,
}

static MANUAL: Mutex<Option<Manual>> = Mutex::new(None);

/// Сколько уже идёт ручная запись (None — не идёт).
pub fn elapsed() -> Option<f32> {
    MANUAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|m| m.started.elapsed().as_secs_f32())
}

/// Горячая клавиша: начать или остановить (настройки — текущие применённые).
pub fn toggle() {
    if elapsed().is_some() {
        stop();
    } else if let Err(e) = start(&config::current()) {
        status::log(tf!("Ручная запись не началась: {e:#}", "Manual recording failed to start: {e:#}"));
        notify::simple(t("Запись не началась", "Recording did not start"), &format!("{e:#}"));
    }
}

pub fn start(s: &Settings) -> Result<()> {
    if elapsed().is_some() {
        return Ok(());
    }
    if let Some(e) = crate::ffcheck::blocking_error() {
        anyhow::bail!(e);
    }
    // Минимум 2 ГБ под запись (дальше следит сторож ниже).
    recorder::check_space(s.manual_dir(), 2 * 1024 * 1024 * 1024)?;
    let ffmpeg = config::resolve_ffmpeg(&s.ffmpeg);
    let target = recorder::desired_target(s)?;
    let size = recorder::frame_size(s)?;
    let game = games::current_game(s);
    let date = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let base = s.manual_dir().to_path_buf();
    let dir = if s.game_folders { base.join(&game) } else { base };
    std::fs::create_dir_all(&dir)?;
    let name = if s.game_in_name {
        format!("VibeReplay_REC_{}_{date}.mkv", game.replace(' ', "-"))
    } else {
        format!("VibeReplay_REC_{date}.mkv")
    };
    let path = dir.join(name);

    let mut prep = recorder::prepare(s, &ffmpeg, &target, size, false)?;
    // Названия звуковых дорожек — как в повторах.
    for (i, tr) in recorder::track_titles(s).iter().enumerate() {
        prep.cmd.arg(format!("-metadata:s:a:{i}")).arg(format!("title={tr}"));
    }
    prep.cmd.args(["-f", "matroska"]).arg(&path);
    let proc = recorder::launch(prep, &ffmpeg)?;
    recorder::set_preview_spec(true, proc.preview.clone());

    status::log(tf!("Ручная запись: {} → {}", "Manual recording: {} → {}", target.label, path.display()));
    if s.overlay {
        overlay::show(t("● Запись началась", "● Recording started").into(), game.clone(), false);
    }
    *MANUAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Manual {
        proc,
        path,
        game,
        started: Instant::now(),
        notifications: s.notifications,
        overlay: s.overlay,
    });
    repaint();
    // Сторож: место кончается — останавливаем запись, пока файл цел.
    let dir = s.manual_dir().to_path_buf();
    std::thread::spawn(move || {
        while elapsed().is_some() {
            std::thread::sleep(Duration::from_secs(5));
            if recorder::free_space(&dir).is_some_and(|f| f < 500 * 1024 * 1024) && elapsed().is_some() {
                status::log(t("Ручная запись остановлена: на диске почти нет места", "Manual recording stopped: the disk is almost full"));
                notify::simple(t("Мало места на диске", "Low disk space"), t("Ручная запись остановлена, файл сохранён", "Manual recording stopped, file saved"));
                stop();
            }
        }
    });
    Ok(())
}

pub fn stop() {
    let Some(mut m) = MANUAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else { return };
    let secs = m.started.elapsed().as_secs_f32();
    repaint();
    std::thread::spawn(move || {
        // Аккуратно: «q» — ffmpeg дописывает файл и индекс для перемотки.
        if let Some(mut i) = m.proc.stdin.take() {
            let _ = i.write_all(b"q");
            let _ = i.flush();
        }
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(10) {
            if !matches!(m.proc.child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = m.proc.child.kill();
        let _ = m.proc.child.wait();
        recorder::set_preview_spec(true, None);
        for p in &m.proc.pipes {
            crate::pipe::unblock(p);
        }
        let s = secs as u32;
        let len = format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        status::log(tf!("Ручная запись сохранена ({len}): {}", "Manual recording saved ({len}): {}", m.path.display()));
        if m.overlay {
            overlay::show(t("Запись сохранена", "Recording saved").into(), format!("{} · {len}", m.game), false);
        }
        if m.notifications {
            notify::saved(&m.path, secs);
        }
        status::add_save(m.path.clone());
    });
}

fn repaint() {
    if let Some(c) = status::ctx() {
        c.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    /// Полная ручная запись без окна программы — для замеров (частота
    /// кадров, синхронность звука). Пишет окно ffplay.exe (или любое окно
    /// VIBEREPLAY_TEST_EXE) VIBEREPLAY_TEST_SECS секунд в VIBEREPLAY_TEST_OUT:
    /// cargo test --release manual_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn manual_probe() {
        let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        let secs: u64 = env("VIBEREPLAY_TEST_SECS", "60").parse().unwrap();
        let mut s = crate::config::Settings::default();
        s.capture_window = true;
        s.window_exe = env("VIBEREPLAY_TEST_EXE", "ffplay.exe");
        s.window_title = env("VIBEREPLAY_TEST_TITLE", "");
        s.fps = 60;
        s.codec = env("VIBEREPLAY_TEST_CODEC", "h264");
        s.bitrate = 50;
        s.system_audio = env("VIBEREPLAY_TEST_SYS", "1") == "1";
        s.mic = env("VIBEREPLAY_TEST_MIC", "1") == "1";
        s.notifications = false;
        s.overlay = false;
        s.preview = false;
        s.game_folders = false;
        s.manual_dir = env("VIBEREPLAY_TEST_OUT", &std::env::temp_dir().to_string_lossy()).into();
        super::start(&s).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(secs));
        super::stop();
        // stop() дописывает файл в своём потоке.
        std::thread::sleep(std::time::Duration::from_secs(12));
    }
}
