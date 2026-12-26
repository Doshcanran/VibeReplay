// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Запись в кольцевой буфер из кусков `.ts` и «надзиратель» за ней.
//!
//! Видео: gfxcapture (захват в видеопамять) → NVENC/AMF, без копирования через CPU.
//! Звук: каждый источник идёт в ffmpeg через свой именованный канал,
//! ffmpeg выравнивает частоты/каналы и сводит их в одну стерео-дорожку.
//!
//! «Сессия» записи живёт от «Начать» до «Остановить». Внутри неё ffmpeg
//! может перезапускаться (упал, сменилось аудиоустройство) — буфер при этом
//! сохраняется: новый ffmpeg продолжает нумерацию кусков и метки времени.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::audio::{self, Streams};
use crate::config::Settings;
use crate::gpu::{self, Encoder};
use crate::membuf::MemBuf;
use crate::{appaudio, games, notify, overlay, pipe, replays, saver, sources, status};
use crate::{i18n::t, tf};

mod ffmpeg;
mod layout;
mod preview;
mod supervise;

pub(crate) use ffmpeg::*;
pub(crate) use layout::*;
pub(crate) use preview::*;
pub(crate) use supervise::*;

/// Длина одного куска кольцевого буфера, секунд.
pub const SEGMENT_SECS: u32 = 2;

/// Не открывать консольные окна для ffmpeg.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Что именно захватывать.
pub(crate) struct Target {
    /// Монитор, на котором источник (для HDR).
    pub monitor: u64,
    /// Аргумент gfxcapture: `hwnd=…` или `hmonitor=…`.
    pub arg: String,
    /// Окно, за которым следим (и в полноэкранном режиме тоже).
    pub window: Option<u64>,
    pub label: String,
}

/// Один запущенный ffmpeg со своими аудиопотоками.
pub(crate) struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    started: Instant,
    /// Поколение: куски этого процесса называются seg_<generation>_<n>.ts.
    generation: u32,
    /// Метка времени первого кадра (-output_ts_offset), секунд.
    offset: f64,
    /// На сколько метки этого процесса опережают время сессии (узнаём,
    /// когда появляется первый кусок). Нужно, чтобы следующий процесс
    /// продолжил метки без наложения.
    shift: Option<f64>,
    target: String,
    pipes: Vec<String>,
    _streams: Vec<Streams>,
    /// Какое окно сейчас пишется (None — пишется монитор).
    window: Option<u64>,
    /// Устройства, с которых сейчас пишется звук (None — источник выключен/недоступен).
    sys_dev: Option<String>,
    mic_dev: Option<String>,
    /// PID записываемых приложений (None — не было запущено).
    app_pids: Vec<Option<u32>>,
}

impl Proc {
    /// Ждёт завершения ffmpeg — под нагрузкой это секунды (драйвер видеокарты
    /// не сразу отпускает процесс). Не вызывать из потока окна и под SESSION.
    fn kill(mut self) {
        let _ = self.child.kill();
        self._streams.clear(); // захват звука останавливаем сразу, не дожидаясь ffmpeg
        let _ = self.child.wait();
        for p in &self.pipes {
            pipe::unblock(p);
        }
    }

    /// Аккуратная остановка командой «q»: ffmpeg дописывает последний кусок
    /// целиком (без битого кадра). Если не успел за 3 с — принудительно.
    fn stop_gracefully(mut self) {
        if let Some(mut i) = self.stdin.take() {
            let _ = i.write_all(b"q");
            let _ = i.flush();
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            if !matches!(self.child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.kill();
    }

    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

/// Появился ли первый кусок у процесса этого поколения.
pub(crate) fn has_segment(dir: &Path, generation: u32) -> bool {
    let prefix = format!("seg_{generation:05}_");
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&prefix)))
        .unwrap_or(false)
}

pub(crate) struct Session {
    s: Settings,
    ffmpeg: String,
    buf_dir: PathBuf,
    started: Instant,
    /// С какого момента копится буфер: старт сессии или последнее сохранение.
    buffer_from: Instant,
    proc: Option<Proc>,
    /// Новый ffmpeg, который уже запущен, но ещё не начал писать: как только
    /// появится его первый кусок, старый остановится (бесшовная смена).
    pending: Option<(Proc, String)>,
    /// Последнее поколение процессов.
    generation: u32,
    /// Сколько секунд проходит от запуска ffmpeg до первого куска.
    latency: f64,
    /// Размер кадра — один на всю сессию, чтобы куски склеивались при смене источника.
    out_size: (u32, u32),
    /// Названия звуковых дорожек (их число не меняется внутри сессии).
    tracks: Vec<String>,
    /// Что сейчас пишется — для окна программы.
    source_label: String,
    restarts: Vec<Instant>,
    /// Буфер в оперативной памяти (None — куски на диске в buf_dir).
    mem: Option<Arc<MemBuf>>,
    /// Уже предупредили о нехватке места (чтобы не повторять каждые 5 с).
    disk_warned: bool,
    /// «Совместимый режим» видео: кадры через обычную память (если аппаратный
    /// путь видеокарта → кодировщик не заработал).
    safe_video: bool,
    saving: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

pub(crate) static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// То, что показывает окно программы. Хранится отдельно от SESSION и
/// никогда не держится долго — интерфейс не ждёт надзирателя.
pub(crate) struct Info {
    /// С какого момента копится буфер (Session::buffer_from).
    buffer_from: Instant,
    label: String,
}

pub(crate) static INFO: Mutex<Option<Info>> = Mutex::new(None);

pub(crate) fn set_info(buffer_from: Instant, label: &str) {
    *INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Info { buffer_from, label: label.to_string() });
}

pub(crate) static FAILED: AtomicBool = AtomicBool::new(false);

/// Понятная причина, по которой запись остановилась сама.
pub(crate) static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn last_error() -> Option<String> {
    LAST_ERROR.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Свободное место на диске меньше этого — запись останавливается сама.
pub(crate) const DISK_STOP: u64 = 500 * 1024 * 1024;

/// Меньше этого — предупреждение.
pub(crate) const DISK_WARN: u64 = 2 * 1024 * 1024 * 1024;

pub(crate) fn gb(b: u64) -> String {
    format!("{:.1}", b as f64 / 1_073_741_824.0)
}

/// Хватит ли места под файл размером `need` байт в папке `dir`.
pub fn check_space(dir: &Path, need: u64) -> Result<()> {
    if let Some(free) = free_space(dir) {
        if free < need + DISK_STOP {
            anyhow::bail!(tf!(
                "на диске {} свободно {} ГБ, а нужно ≈ {} ГБ",
                "{} has {} GB free, ≈ {} GB is needed",
                dir.display(),
                gb(free),
                gb(need + DISK_STOP)
            ));
        }
    }
    Ok(())
}

#[derive(PartialEq, Clone, Copy)]
pub enum State {
    Stopped,
    Recording,
    Failed,
}

pub fn state() -> State {
    if INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some() {
        State::Recording
    } else if FAILED.load(Ordering::SeqCst) {
        State::Failed
    } else {
        State::Stopped
    }
}

/// Что сейчас записывается («Монитор 1», «Окно: cs2.exe»…).
pub fn source_label() -> Option<String> {
    INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|i| i.label.clone())
}

/// Сколько секунд уже записано в буфер (со старта записи или последнего сохранения).
pub fn recorded_secs() -> Option<f32> {
    INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|i| i.buffer_from.elapsed().as_secs_f32())
}

/// Папка буфера. В выбранной пользователем папке всегда создаётся своя
/// подпапка — очищаем только её, а не то, что лежит рядом.
pub fn buf_root(buffer_dir: &Path) -> PathBuf {
    if buffer_dir.as_os_str().is_empty() {
        std::env::temp_dir().join("vibereplay")
    } else {
        buffer_dir.join("VibeReplayBuffer")
    }
}

/// Свободное место на диске, где лежит путь (байты).
pub fn free_space(path: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    // Поднимаемся до существующей папки (выбранная может быть ещё не создана).
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let wide: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// Горячая клавиша буфера: включить или выключить (настройки — применённые).
pub fn toggle() {
    let s = crate::config::current();
    let (title, text, error) = if state() == State::Recording {
        stop();
        (t("Буфер выключен", "Buffer off"), String::new(), false)
    } else {
        match start(&s) {
            Ok(()) => (t("● Буфер включён", "● Buffer on"), source_label().unwrap_or_default(), false),
            Err(e) => {
                status::log(tf!("Не удалось начать запись: {e:#}", "Failed to start recording: {e:#}"));
                if s.notifications {
                    notify::simple(t("Запись не началась", "Recording did not start"), &format!("{e:#}"));
                }
                (t("Буфер не включился", "Buffer did not start"), t("Подробности — в журнале", "See the log for details").into(), true)
            }
        }
    };
    if s.overlay {
        overlay::show(title.into(), text, error);
    }
    repaint();
}

/// Запускает запись. Предыдущая (если была) останавливается.
pub fn start(s: &Settings) -> Result<()> {
    // Старт бывает из окна, трея и потока горячей клавиши — строго по одному,
    // иначе второй затёр бы сессию первого вместе с работающим ffmpeg.
    static STARTING: Mutex<()> = Mutex::new(());
    let _one = STARTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    stop();
    FAILED.store(false, Ordering::SeqCst);
    *LAST_ERROR.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    if let Some(e) = crate::ffcheck::blocking_error() {
        anyhow::bail!(e);
    }
    // Буферу нужно место под всю длину повтора + запас.
    let need = s.bitrate as u64 * 125_000 * (s.seconds as u64 + 20);
    if s.buffer_in_ram {
        // Буфер в памяти: нужна свободная RAM под всю длину + 1 ГБ системе.
        if let Some(free) = crate::membuf::available_ram() {
            if free < need + (1 << 30) {
                anyhow::bail!(tf!(
                    "для буфера в памяти нужно ≈ {} ГБ RAM, свободно {} ГБ — уменьшите длину/битрейт или храните буфер на диске",
                    "an in-memory buffer needs ≈ {} GB of RAM, {} GB is free — reduce length/bitrate or keep the buffer on disk",
                    gb(need + (1 << 30)),
                    gb(free)
                ));
            }
        }
    } else {
        check_space(&buf_root(&s.buffer_dir), need)?;
    }
    std::fs::create_dir_all(&s.out_dir)
        .with_context(|| tf!("не удалось создать {}", "failed to create {}", s.out_dir.display()))?;
    let root = buf_root(&s.buffer_dir);
    let buf_dir = root.join(format!(
        "{}_{}",
        std::process::id(),
        chrono::Local::now().format("%H%M%S%3f")
    ));
    std::fs::create_dir_all(&buf_dir)
        .with_context(|| tf!("не удалось создать папку буфера {}", "failed to create buffer folder {}", buf_dir.display()))?;
    // Предупреждаем, если буфер может не поместиться на диск.
    let need = s.bitrate as u64 * 1_000_000 / 8 * (s.seconds as u64 + 20);
    if let Some(free) = free_space(&root) {
        if free < need {
            status::log(tf!(
                "Внимание: на диске буфера свободно {:.1} ГБ, а буферу нужно ≈ {:.1} ГБ",
                "Warning: {:.1} GB free on the buffer disk, the buffer needs ≈ {:.1} GB",
                free as f64 / 1e9,
                need as f64 / 1e9
            ));
        }
    }

    let out_size = frame_size(s)?;

    let mut sess = Session {
        s: s.clone(),
        out_size,
        tracks: track_titles(s),
        source_label: String::new(),
        ffmpeg: crate::config::resolve_ffmpeg(&s.ffmpeg),
        buf_dir,
        started: Instant::now(),
        buffer_from: Instant::now(),
        proc: None,
        pending: None,
        generation: 0,
        latency: 1.5,
        restarts: Vec::new(),
        safe_video: false,
        disk_warned: false,
        mem: s.buffer_in_ram.then(|| Arc::new(MemBuf::default())),
        saving: Arc::new(AtomicBool::new(false)),
        stop: Arc::new(AtomicBool::new(false)),
    };
    match spawn_proc(&sess, 0, None) {
        Ok((p, label)) => {
            sess.proc = Some(p);
            sess.source_label = label;
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&sess.buf_dir);
            return Err(e);
        }
    }
    let stop_flag = sess.stop.clone();
    set_info(sess.buffer_from, &sess.source_label);
    *SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sess);
    audio::take_invalidated(); // ошибки старых потоков нас уже не касаются
    std::thread::spawn(move || supervise(stop_flag));
    status::log(tf!(
        "Запись в буфер: {} с, {} fps, {} Мбит/с, {}",
        "Buffer recording: {} s, {} fps, {} Mbps, {}",
        s.seconds, s.fps, s.bitrate, s.codec
    ));
    Ok(())
}

/// Размер кадра: исходный или уменьшенный до заданной высоты (пропорции
/// сохраняются, стороны чётные — этого требуют кодировщики).
pub fn scaled_size(w: u32, h: u32, target_h: u32) -> (u32, u32) {
    if target_h == 0 || target_h >= h {
        return (w & !1, h & !1);
    }
    let nw = (w as u64 * target_h as u64 / h as u64) as u32;
    (nw & !1, target_h & !1)
}

/// PID процессов ffmpeg этой записи (для статистики нагрузки).
pub fn ffmpeg_pids() -> Vec<u32> {
    let g = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(s) = g.as_ref() else { return Vec::new() };
    s.proc.iter().chain(s.pending.iter().map(|(p, _)| p)).map(|p| p.child.id()).collect()
}

/// Сколько сейчас занимает буфер на диске.
pub fn buffer_bytes() -> u64 {
    let g = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(m) = g.as_ref().and_then(|s| s.mem.clone()) {
        return m.bytes();
    }
    let dir = g.as_ref().map(|s| s.buf_dir.clone());
    drop(g);
    dir.and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Применяет настройки, не требующие перезапуска (папка, длина, автоочистка…).
pub fn update_live(s: &Settings) {
    if let Some(sess) = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        sess.s = s.clone();
    }
}

/// Останавливает запись и удаляет буфер. Не ждёт завершения ffmpeg: это
/// делает фоновый поток (окно замирало на 5–8 с при «Применить» под нагрузкой).
pub fn stop() {
    let _ = stop_session();
}

/// То же при выходе из программы: даёт фоновой уборке время удалить буфер.
pub fn stop_and_wait() {
    let Some(h) = stop_session() else { return };
    let t0 = Instant::now();
    while !h.is_finished() && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stop_session() -> Option<std::thread::JoinHandle<()>> {
    // Сначала забираем из-под замка, потом останавливаем (замок не держим).
    let taken = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    *INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    set_preview_spec(false, None);
    audio::reset_levels();
    let mut sess = taken?;
    sess.stop.store(true, Ordering::SeqCst);
    status::log(t("Запись остановлена", "Recording stopped"));
    Some(std::thread::spawn(move || {
        if let Some(p) = sess.proc.take() {
            p.kill();
        }
        if let Some((p, _)) = sess.pending.take() {
            p.kill();
        }
        remove_buffer(&sess.buf_dir);
        if state() != State::Recording {
            audio::reset_levels(); // захват мог успеть записать последний уровень
        }
    }))
}

pub(crate) fn remove_buffer(buf_dir: &Path) {
    let _ = std::fs::remove_dir_all(buf_dir);
    // Пустую подпапку VibeReplayBuffer тоже убираем (remove_dir не трогает непустые).
    if let Some(root) = buf_dir.parent() {
        let _ = std::fs::remove_dir(root);
    }
}

/// Буфер сохранён: следующий повтор копится заново с момента `from`.
fn buffer_cleared(saving: &Arc<AtomicBool>, from: Instant) {
    // Порядок замков (SESSION → INFO) — как у надзирателя.
    let mut g = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(sess) = g.as_mut().filter(|s| Arc::ptr_eq(&s.saving, saving)) else { return };
    sess.buffer_from = from;
    if let Some(i) = INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        i.buffer_from = from;
    }
}

/// Сохраняет повтор в фоне (можно звать из любого потока). После удачного
/// сохранения буфер очищается; при ошибке остаётся, чтобы можно было повторить.
pub fn save_replay() {
    let job = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|s| {
        (
            s.ffmpeg.clone(),
            (s.buf_dir.clone(), s.mem.clone()),
            s.s.clone(),
            s.saving.clone(),
            s.buffer_from.elapsed().as_secs_f32(),
            s.tracks.clone(),
        )
    });
    let Some((ffmpeg, (buf_dir, mem), settings, saving, recorded, tracks)) = job else {
        status::log(t("Запись не идёт — сохранять нечего", "Not recording — nothing to save"));
        return;
    };
    if saving.swap(true, Ordering::SeqCst) {
        status::log(t("Предыдущее сохранение ещё идёт", "Previous save is still in progress"));
        return;
    }
    // Игру определяем сразу при нажатии — пока она ещё на переднем плане.
    let game = games::current_game(&settings);
    let out_path = games::replay_path(&settings, &game);
    let need = settings.bitrate as u64 * 125_000 * settings.seconds as u64;
    if let Err(e) = check_space(&settings.out_dir, need) {
        saving.store(false, Ordering::SeqCst);
        status::log(tf!("Не удалось сохранить: {e:#}", "Failed to save: {e:#}"));
        if settings.notifications {
            notify::simple(t("Не удалось сохранить повтор", "Failed to save replay"), &format!("{e:#}"));
        }
        if settings.overlay {
            overlay::show(t("Повтор не сохранён", "Replay not saved").into(), t("Мало места на диске", "Low disk space").into(), true);
        }
        return;
    }
    std::thread::spawn(move || {
        let started = Instant::now();
        // Последний кусок ещё пишется, его не удаляем: следующий повтор начнётся
        // с него, то есть захватит до 2 с уже сохранённого — зато без пропуска.
        let (seconds, notifications) = (settings.seconds, settings.notifications);
        let pieces = match &mem {
            Some(m) => {
                let (p, upto) = m.take_last(saver::pieces_for(seconds));
                Ok((p, Saved::Mem(m.clone(), upto)))
            }
            None => list_segments(&buf_dir).map_err(anyhow::Error::from).map(|mut segs| {
                let p = saver::open_last(&segs, seconds);
                segs.pop();
                (p, Saved::Disk(segs))
            }),
        };
        match pieces.and_then(|(p, saved)| Ok((saver::save_pieces(&ffmpeg, p, &out_path, seconds, &tracks)?, saved))) {
            Ok((path, saved)) => {
                saved.clear();
                buffer_cleared(&saving, started);
                status::log(tf!(
                    "Сохранено за {:.1} с: {}",
                    "Saved in {:.1} s: {}",
                    started.elapsed().as_secs_f32(),
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
                let secs = recorded.min(seconds as f32);
                if settings.overlay {
                    let s = secs as u32;
                    overlay::show(
                        crate::i18n::t("Повтор сохранён", "Replay saved").into(),
                        format!("{game} · {}:{:02}", s / 60, s % 60),
                        false,
                    );
                }
                if notifications {
                    notify::saved(&path, secs);
                } else {
                    saver::beep();
                }
                status::add_save(path.clone());
                replays::auto_cleanup(&settings, Some(&path));
            }
            Err(e) => {
                status::log(tf!("Не удалось сохранить: {e:#}", "Failed to save: {e:#}"));
                if settings.overlay {
                    overlay::show(t("Повтор не сохранён", "Replay not saved").into(), t("Подробности — в журнале", "See the log for details").into(), true);
                }
                if notifications {
                    notify::simple(t("Не удалось сохранить повтор", "Failed to save replay"), &format!("{e:#}"));
                }
            }
        }
        saving.store(false, Ordering::SeqCst);
    });
}

/// Что из буфера попало в сохранённый повтор (кроме куска, который ещё пишется).
pub(crate) enum Saved {
    Disk(Vec<PathBuf>),
    Mem(Arc<MemBuf>, Option<(u32, u64)>),
}

impl Saved {
    pub(crate) fn clear(self) {
        match self {
            Saved::Disk(files) => files.iter().for_each(|f| {
                let _ = std::fs::remove_file(f);
            }),
            Saved::Mem(m, Some(upto)) => m.drop_through(upto),
            Saved::Mem(_, None) => {}
        }
    }
}

impl Session {
    /// Появились ли данные от процесса этого поколения.
    fn has_data(&self, generation: u32) -> bool {
        match &self.mem {
            Some(m) => m.has_data(generation),
            None => has_segment(&self.buf_dir, generation),
        }
    }
}

/// Все куски буфера, отсортированные от старых к новым.
pub fn list_segments(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "ts"))
        .collect();
    v.sort(); // имена с нулями слева — лексикографический порядок = хронологический
    Ok(v)
}
