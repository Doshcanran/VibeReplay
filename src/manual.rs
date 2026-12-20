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
    MANUAL.lock().unwrap().as_ref().map(|m| m.started.elapsed().as_secs_f32())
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

    status::log(tf!("Ручная запись: {} → {}", "Manual recording: {} → {}", target.label, path.display()));
    if s.overlay {
        overlay::show(t("● Запись началась", "● Recording started").into(), game.clone(), false);
    }
    *MANUAL.lock().unwrap() = Some(Manual {
        proc,
        path,
        game,
        started: Instant::now(),
        notifications: s.notifications,
        overlay: s.overlay,
    });
    repaint();
    Ok(())
}

pub fn stop() {
    let Some(mut m) = MANUAL.lock().unwrap().take() else { return };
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
        m.proc.kill_preview();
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
