// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Общий журнал событий и список сохранённых повторов — их показывает окно.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static SAVES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

pub fn set_ctx(ctx: eframe::egui::Context) {
    let _ = CTX.set(ctx);
}

pub fn ctx() -> Option<&'static eframe::egui::Context> {
    CTX.get()
}

fn repaint() {
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}

pub fn log(msg: impl Into<String>) {
    let line = format!("{}  {}", chrono::Local::now().format("%H:%M:%S"), msg.into());
    eprintln!("{line}"); // видно при запуске из консоли (debug-сборка)
    let mut l = LOG.lock().unwrap();
    l.push_back(line);
    while l.len() > 200 {
        l.pop_front();
    }
    drop(l);
    repaint();
}

pub fn log_lines() -> Vec<String> {
    LOG.lock().unwrap().iter().cloned().collect()
}

pub fn add_save(p: PathBuf) {
    let mut s = SAVES.lock().unwrap();
    s.insert(0, p);
    s.truncate(20);
    drop(s);
    repaint();
}

pub fn saves() -> Vec<PathBuf> {
    SAVES.lock().unwrap().clone()
}
