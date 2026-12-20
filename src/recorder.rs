// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Запись в кольцевой буфер из кусков `.ts` и «надзиратель» за ней.
//!
//! Видео: ddagrab (захват в видеопамять) → NVENC, без копирования через CPU.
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
use crate::{appaudio, games, notify, overlay, pipe, replays, saver, sources, status};
use crate::{i18n::t, tf};

/// Длина одного куска кольцевого буфера, секунд.
pub const SEGMENT_SECS: u32 = 2;
/// Не открывать консольные окна для ffmpeg.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Больше стольких перезапусков за минуту — сдаёмся (что-то сломано всерьёз).
const MAX_RESTARTS_PER_MIN: usize = 5;

/// Запас между концом записи старого ffmpeg и началом нового при бесшовной
/// смене (лучше крошечная пауза, чем наложение кадров), секунд.
const HANDOVER_MARGIN: f64 = 0.4;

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
struct Proc {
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
    preview: Option<Child>,
}

impl Proc {
    fn kill(mut self) {
        if let Some(mut c) = self.preview.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        for p in &self.pipes {
            pipe::unblock(p);
        }
        // _streams освобождаются здесь — захват звука останавливается.
    }

    /// Аккуратная остановка командой «q»: ffmpeg дописывает последний кусок
    /// целиком (без битого кадра). Если не успел за 3 с — принудительно.
    fn stop_gracefully(mut self) {
        if let Some(mut c) = self.preview.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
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
fn has_segment(dir: &Path, generation: u32) -> bool {
    let prefix = format!("seg_{generation:05}_");
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&prefix)))
        .unwrap_or(false)
}

struct Session {
    s: Settings,
    ffmpeg: String,
    buf_dir: PathBuf,
    started: Instant,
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
    /// «Совместимый режим» видео: кадры через обычную память (если аппаратный
    /// путь видеокарта → кодировщик не заработал).
    safe_video: bool,
    saving: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// То, что показывает окно программы. Хранится отдельно от SESSION и
/// никогда не держится долго — интерфейс не ждёт надзирателя.
struct Info {
    started: Instant,
    label: String,
}
static INFO: Mutex<Option<Info>> = Mutex::new(None);

fn set_info(started: Instant, label: &str) {
    *INFO.lock().unwrap() = Some(Info { started, label: label.to_string() });
}
static FAILED: AtomicBool = AtomicBool::new(false);

#[derive(PartialEq, Clone, Copy)]
pub enum State {
    Stopped,
    Recording,
    Failed,
}

pub fn state() -> State {
    if INFO.lock().unwrap().is_some() {
        State::Recording
    } else if FAILED.load(Ordering::SeqCst) {
        State::Failed
    } else {
        State::Stopped
    }
}

/// Что сейчас записывается («Монитор 1», «Окно: cs2.exe»…).
pub fn source_label() -> Option<String> {
    INFO.lock().unwrap().as_ref().map(|i| i.label.clone())
}

/// Источник звука.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Src {
    System,
    Mic,
    App(usize),
}

impl Src {
    fn title(&self, s: &Settings) -> String {
        match self {
            Src::System => t("Звук системы", "System audio").into(),
            Src::Mic => t("Микрофон", "Microphone").into(),
            Src::App(i) => s.app_tracks[*i].exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string(),
        }
    }
}

/// Дорожка в файле: микс или отдельный источник.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Track {
    Mix,
    Src(usize),
}

/// Раскладка звука: источники, кто входит в микс, какие дорожки в файле.
pub(crate) struct Layout {
    pub sources: Vec<Src>,
    pub mix: Vec<usize>,
    pub tracks: Vec<Track>,
}

pub(crate) fn audio_layout(s: &Settings) -> Layout {
    let mut sources = Vec::new();
    if s.system_audio {
        sources.push(Src::System);
    }
    if s.mic {
        sources.push(Src::Mic);
    }
    for i in 0..s.app_tracks.len() {
        sources.push(Src::App(i));
    }
    if sources.len() == 1 {
        return Layout { sources, mix: vec![], tracks: vec![Track::Src(0)] };
    }
    // В микс: система и микрофон; приложение — если его нет в звуке системы
    // (исключено из него или звук системы выключен).
    let mix: Vec<usize> = sources
        .iter()
        .enumerate()
        .filter(|(_, src)| match src {
            Src::System | Src::Mic => true,
            Src::App(i) => s.app_tracks[*i].exclude || !s.system_audio,
        })
        .map(|(i, _)| i)
        .collect();
    let mut tracks = Vec::new();
    if !sources.is_empty() {
        tracks.push(Track::Mix);
    }
    for (i, src) in sources.iter().enumerate() {
        let separate = match src {
            Src::System | Src::Mic => s.separate_tracks,
            Src::App(_) => true, // приложения — всегда своей дорожкой
        };
        if separate {
            tracks.push(Track::Src(i));
        }
    }
    Layout { sources, mix, tracks }
}

/// Названия звуковых дорожек для настроек и метаданных файла.
pub fn track_titles(s: &Settings) -> Vec<String> {
    let lay = audio_layout(s);
    lay.tracks
        .iter()
        .map(|tr| match tr {
            Track::Mix => t("Микс", "Mix").to_string(),
            Track::Src(i) => lay.sources[*i].title(s),
        })
        .collect()
}

/// Последний кадр предпросмотра: ширина, высота, RGBA, номер кадра.
static PREVIEW: Mutex<Option<(u32, u32, Vec<u8>, u64)>> = Mutex::new(None);

fn set_preview(w: u32, h: u32, px: &[u8]) {
    let mut g = PREVIEW.lock().unwrap();
    let seq = g.as_ref().map_or(0, |p| p.3) + 1;
    *g = Some((w, h, px.to_vec(), seq));
    drop(g);
    repaint();
}

/// Кадр предпросмотра, если он новее `after`.
pub fn preview_frame(after: u64) -> Option<(u32, u32, Vec<u8>, u64)> {
    PREVIEW.lock().unwrap().as_ref().filter(|p| p.3 > after).cloned()
}

pub fn clear_preview() {
    *PREVIEW.lock().unwrap() = None;
}

/// Сколько секунд уже записано в буфер (с момента старта записи).
pub fn recorded_secs() -> Option<f32> {
    INFO.lock().unwrap().as_ref().map(|i| i.started.elapsed().as_secs_f32())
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

/// Запускает запись. Предыдущая (если была) останавливается.
pub fn start(s: &Settings) -> Result<()> {
    stop();
    FAILED.store(false, Ordering::SeqCst);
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
        proc: None,
        pending: None,
        generation: 0,
        latency: 1.5,
        restarts: Vec::new(),
        safe_video: false,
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
    set_info(sess.started, &sess.source_label);
    *SESSION.lock().unwrap() = Some(sess);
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
    let g = SESSION.lock().unwrap();
    let Some(s) = g.as_ref() else { return Vec::new() };
    s.proc.iter().chain(s.pending.iter().map(|(p, _)| p)).map(|p| p.child.id()).collect()
}

/// Сколько сейчас занимает буфер на диске.
pub fn buffer_bytes() -> u64 {
    let dir = SESSION.lock().unwrap().as_ref().map(|s| s.buf_dir.clone());
    dir.and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Применяет настройки, не требующие перезапуска (папка, длина, автоочистка…).
pub fn update_live(s: &Settings) {
    if let Some(sess) = SESSION.lock().unwrap().as_mut() {
        sess.s = s.clone();
    }
}

/// Останавливает запись и удаляет буфер.
pub fn stop() {
    // Сначала забираем из-под замка, потом останавливаем (замок не держим).
    let taken = SESSION.lock().unwrap().take();
    *INFO.lock().unwrap() = None;
    clear_preview();
    audio::reset_levels();
    if let Some(mut sess) = taken {
        sess.stop.store(true, Ordering::SeqCst);
        if let Some(p) = sess.proc.take() {
            p.kill();
        }
        if let Some((p, _)) = sess.pending.take() {
            p.kill();
        }
        remove_buffer(&sess.buf_dir);
        status::log(t("Запись остановлена", "Recording stopped"));
    }
}

fn remove_buffer(buf_dir: &Path) {
    let _ = std::fs::remove_dir_all(buf_dir);
    // Пустую подпапку VibeReplayBuffer тоже убираем (remove_dir не трогает непустые).
    if let Some(root) = buf_dir.parent() {
        let _ = std::fs::remove_dir(root);
    }
}

/// Сохраняет повтор в фоне (можно звать из любого потока).
pub fn save_replay() {
    let job = SESSION.lock().unwrap().as_ref().map(|s| {
        (
            s.ffmpeg.clone(),
            s.buf_dir.clone(),
            s.s.clone(),
            s.saving.clone(),
            s.started.elapsed().as_secs_f32(),
            s.tracks.clone(),
        )
    });
    let Some((ffmpeg, buf_dir, settings, saving, recorded, tracks)) = job else {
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
    std::thread::spawn(move || {
        let started = Instant::now();
        let (seconds, notifications) = (settings.seconds, settings.notifications);
        match saver::save(&ffmpeg, &buf_dir, &out_path, seconds, &tracks) {
            Ok(path) => {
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

/// Как сменить процесс.
enum Switch {
    /// Старый ffmpeg мёртв (или его окно закрылось) — запускаем новый сразу.
    Immediate { failure: bool, window_closed: bool },
    /// Старый работает: новый стартует параллельно, старый останавливается,
    /// когда новый начал писать, — без паузы и битых кадров.
    Handover,
}

/// Каждые 0,25 с: следит за ffmpeg, окном и аудиоустройствами, чистит старые
/// куски, при необходимости меняет процесс (буфер сохраняется).
fn supervise(stop: Arc<AtomicBool>) {
    let mut tick: u64 = 0;
    loop {
        std::thread::sleep(Duration::from_millis(250));
        tick += 1;
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = SESSION.lock().unwrap();
        let Some(sess) = guard.as_mut() else { return };
        if !Arc::ptr_eq(&sess.stop, &stop) {
            return; // это уже другая сессия со своим надзирателем
        }
        let now = sess.started.elapsed().as_secs_f64();

        // 0. Узнаём сдвиг меток текущего процесса по его первому куску.
        if let Some(p) = sess.proc.as_mut() {
            if p.shift.is_none() && has_segment(&sess.buf_dir, p.generation) {
                p.shift = Some(p.offset - now);
                let lat = p.started.elapsed().as_secs_f64();
                sess.latency = lat.max(sess.latency * 0.7 + lat * 0.3);
            }
        }

        // 1. Идёт бесшовная смена: ждём первый кусок нового процесса.
        if let Some((mut np, label)) = sess.pending.take() {
            if has_segment(&sess.buf_dir, np.generation) {
                np.shift = Some(np.offset - now);
                let lat = np.started.elapsed().as_secs_f64();
                sess.latency = lat.max(sess.latency * 0.7 + lat * 0.3);
                if let Some(old) = sess.proc.replace(np) {
                    std::thread::spawn(move || old.stop_gracefully());
                }
                status::log(tf!("Переключено без паузы: {label}", "Switched seamlessly: {label}"));
                set_info(sess.started, &label);
                sess.source_label = label;
                audio::take_invalidated();
                repaint();
            } else if np.exited() || np.started.elapsed() > Duration::from_secs(12) {
                status::log(t("Новый источник не запустился — продолжаю запись прежнего", "New source failed to start — keeping the previous one"));
                np.kill();
                sess.restarts.push(Instant::now());
            } else {
                sess.pending = Some((np, label));
            }
            continue;
        }

        // 2. Уборка раз в секунду: оставляем нужное для сохранения + 20 с запаса.
        if tick % 4 == 0 {
            let keep = (sess.s.seconds / SEGMENT_SECS + 1 + 10) as usize;
            if let Ok(segs) = list_segments(&sess.buf_dir) {
                if segs.len() > keep {
                    for old in &segs[..segs.len() - keep] {
                        let _ = std::fs::remove_file(old);
                    }
                }
            }
        }

        // 3. Нужна ли смена процесса и какая.
        let mut todo: Option<(String, Switch)> = None;
        match sess.proc.as_mut() {
            None => {
                todo = Some((t("повторная попытка запуска", "retrying start").into(), Switch::Immediate { failure: true, window_closed: false }))
            }
            Some(p) => {
                if p.window.is_some_and(|h| !sources::window_alive(h)) {
                    // Окно закрылось: старый процесс кадров больше не даст —
                    // сразу переходим на запасной монитор, без ожидания.
                    todo = Some((t("записываемое окно закрыто", "captured window closed").into(), Switch::Immediate { failure: false, window_closed: true }));
                } else if p.exited() {
                    let closed = p.window.is_some_and(|h| !sources::window_alive(h));
                    todo = Some(if closed {
                        (t("записываемое окно закрыто", "captured window closed").into(), Switch::Immediate { failure: false, window_closed: true })
                    } else {
                        (t("ffmpeg завершился", "ffmpeg exited").into(), Switch::Immediate { failure: true, window_closed: false })
                    });
                } else if audio::take_invalidated() {
                    todo = Some((t("ошибка аудиоустройства", "audio device error").into(), Switch::Handover));
                } else if tick % 4 == 0 {
                    // Раз в секунду: не сменился ли источник (окно открылось,
                    // закрылось, ушло в полноэкранный режим или вышло из него).
                    if let Ok(tg) = desired_target(&sess.s) {
                        if tg.arg != p.target {
                            let why = if p.window.is_some_and(|h| !sources::window_alive(h)) {
                                t("записываемое окно закрыто", "captured window closed").to_string()
                            } else {
                                tf!("источник → {}", "source → {}", tg.label)
                            };
                            todo = Some((why, Switch::Handover));
                        }
                    }
                    // Раз в 2 с: аудиоустройства по умолчанию.
                    if todo.is_none() && tick % 8 == 0 {
                        let (sys, mic) = wanted_devices(&sess.s);
                        if sys != p.sys_dev {
                            todo = Some((tf!("звук системы → «{}»", "system audio → “{}”", sys.unwrap_or_else(|| t("нет", "none").into())), Switch::Handover));
                        } else if mic != p.mic_dev {
                            todo = Some((tf!("микрофон → «{}»", "microphone → “{}”", mic.unwrap_or_else(|| t("нет", "none").into())), Switch::Handover));
                        } else if !sess.s.app_tracks.is_empty() {
                            let procs = sources::processes();
                            let now_pids: Vec<Option<u32>> =
                                sess.s.app_tracks.iter().map(|a| sources::root_pid(&a.exe, &procs)).collect();
                            if let Some(i) = (0..now_pids.len()).find(|&i| now_pids[i] != p.app_pids.get(i).copied().flatten()) {
                                let exe = &sess.s.app_tracks[i].exe;
                                todo = Some((
                                    if now_pids[i].is_some() {
                                        tf!("{exe} запущен — подключаю его звук", "{exe} started — attaching its audio")
                                    } else {
                                        tf!("{exe} закрыт", "{exe} closed")
                                    },
                                    Switch::Handover,
                                ));
                            }
                        }
                    }
                }
            }
        }
        let Some((reason, switch)) = todo else { continue };

        // 4. Защита от бесконечных перезапусков (считаются только сбои).
        if let Switch::Immediate { failure: true, .. } = switch {
            sess.restarts.retain(|t| t.elapsed() < Duration::from_secs(60));
            if sess.restarts.len() >= MAX_RESTARTS_PER_MIN {
                let mut sess = guard.take().unwrap();
                drop(guard);
                *INFO.lock().unwrap() = None;
                if let Some(p) = sess.proc.take() {
                    p.kill();
                }
                remove_buffer(&sess.buf_dir);
                FAILED.store(true, Ordering::SeqCst);
                audio::reset_levels();
                status::log(t("Запись остановлена: ffmpeg слишком часто завершается с ошибкой", "Recording stopped: ffmpeg keeps failing"));
                if sess.s.notifications {
                    notify::simple(
                        t("Запись остановлена", "Recording stopped"),
                        t("ffmpeg несколько раз подряд завершился с ошибкой. Подробности — в журнале.", "ffmpeg failed several times in a row. See the log for details."),
                    );
                }
                repaint();
                return;
            }
            sess.restarts.push(Instant::now());
            // ffmpeg падает сразу после старта — вероятно, видеокарта не может
            // отдать кадры кодировщику напрямую. Пробуем совместимый режим.
            let early = sess.proc.as_ref().is_none_or(|p| p.started.elapsed() < Duration::from_secs(10));
            if early && !sess.safe_video {
                sess.safe_video = true;
                status::log(t("Видео: включаю совместимый режим (кадры через обычную память)", "Video: enabling compatibility mode (frames via system memory)"));
            }
        }

        status::log(tf!("Смена процесса записи: {reason}", "Switching recording process: {reason}"));
        let old_shift = sess.proc.as_ref().and_then(|p| p.shift).unwrap_or(0.0);
        sess.generation += 1;
        let generation = sess.generation;
        match switch {
            Switch::Handover => {
                // Метки нового процесса начнутся чуть позже, чем закончатся у
                // старого (он остановится, когда новый запишет первый кусок).
                let offset = now + old_shift + sess.latency + HANDOVER_MARGIN;
                match spawn_proc(sess, generation, Some(offset)) {
                    Ok(pair) => sess.pending = Some(pair),
                    Err(e) => status::log(tf!("Не удалось запустить новый источник: {e:#}", "Failed to start the new source: {e:#}")),
                }
            }
            Switch::Immediate { window_closed, .. } => {
                if let Some(p) = sess.proc.take() {
                    // Если ещё жив — аккуратно (без оборванного кадра), в фоне.
                    std::thread::spawn(move || p.stop_gracefully());
                }
                let offset = now + old_shift + 0.15;
                match spawn_proc(sess, generation, Some(offset)) {
                    Ok((p, label)) => {
                        sess.proc = Some(p);
                        status::log(tf!("Запись продолжается ({label}), буфер сохранён", "Recording continues ({label}), buffer kept"));
                        if window_closed && sess.s.notifications {
                            notify::simple(t("Окно закрыто", "Window closed"), &tf!("Продолжаю запись: {label}", "Recording continues: {label}"));
                        }
                        set_info(sess.started, &label);
                        sess.source_label = label;
                        audio::take_invalidated();
                    }
                    Err(e) => status::log(tf!("Не удалось перезапустить: {e:#}", "Restart failed: {e:#}")),
                }
            }
        }
        repaint();
    }
}

fn repaint() {
    if let Some(c) = status::ctx() {
        c.request_repaint();
    }
}

/// Что сейчас нужно захватывать по настройкам: окно, монитор полноэкранного
/// окна или монитор.
pub(crate) fn desired_target(s: &Settings) -> Result<Target> {
    if s.capture_window {
        if let Some(w) = sources::find_window(&s.window_exe, &s.window_title) {
            if let Some((mon, idx)) = sources::fullscreen_monitor(w.hwnd) {
                return Ok(Target {
                    monitor: mon,
                    arg: format!("hmonitor={mon}"),
                    window: Some(w.hwnd),
                    label: tf!("{} на весь экран → монитор {}", "{} fullscreen → monitor {}", w.exe, idx + 1),
                });
            }
            return Ok(Target {
                monitor: sources::monitor_of_window(w.hwnd),
                arg: format!("hwnd={}", w.hwnd),
                window: Some(w.hwnd),
                label: tf!("Окно: {}", "Window: {}", w.exe),
            });
        }
    }
    let idx = if s.capture_window { s.fallback_monitor } else { s.monitor };
    let m = sources::monitor(idx).context(t("монитор не найден", "monitor not found"))?;
    let label = if s.capture_window {
        tf!("Монитор {} (окно {} не открыто)", "Monitor {} ({} not running)", idx + 1, s.window_exe)
    } else {
        tf!("Монитор {}", "Monitor {}", idx + 1)
    };
    Ok(Target { monitor: m.handle, arg: format!("hmonitor={}", m.handle), window: None, label })
}

/// С каких устройств должен сейчас идти звук согласно настройкам.
fn wanted_devices(s: &Settings) -> (Option<String>, Option<String>) {
    let sys = if s.system_audio { audio::default_output_name() } else { None };
    let mic = if !s.mic {
        None
    } else if s.mic_device.is_empty() {
        audio::default_input_name()
    } else {
        audio::list_mics().into_iter().find(|m| *m == s.mic_device)
    };
    (sys, mic)
}

/// Подготовленная команда ffmpeg: входы (экран/окно + звук), фильтры и
/// кодировщики — всё, кроме выхода. Общая для буфера и ручной записи.
pub(crate) struct Prepared {
    pub cmd: Command,
    pipes: Vec<String>,
    writers: Vec<(std::fs::File, audio::Feed)>,
    streams: Vec<Streams>,
    sys_dev: Option<String>,
    mic_dev: Option<String>,
    app_pids: Vec<Option<u32>>,
    /// Предпросмотр: источник gfxcapture, ширина, высота, 10 бит.
    preview: Option<(String, u32, u32, bool)>,
    pub enc: Encoder,
    pub hdr: bool,
}

/// Запущенный ffmpeg с его звуком.
pub(crate) struct Launched {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub pipes: Vec<String>,
    pub streams: Vec<Streams>,
    pub sys_dev: Option<String>,
    pub mic_dev: Option<String>,
    pub app_pids: Vec<Option<u32>>,
    /// ffmpeg предпросмотра (останавливается вместе с основным).
    pub preview: Option<Child>,
}

impl Launched {
    pub fn kill_preview(&mut self) {
        if let Some(mut c) = self.preview.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Крошечный ffmpeg для живого предпросмотра: 4 кадра/с, ~384 px, кадры в stdout.
fn spawn_preview(ffmpeg: &str, p: &(String, u32, u32, bool)) -> Option<Child> {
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

/// Размер кадра для настроек: выбранный монитор, а в режиме окна —
/// запасной монитор (окно вписывается в него с полями).
pub(crate) fn frame_size(s: &Settings) -> Result<(u32, u32)> {
    let m = sources::monitor(if s.capture_window { s.fallback_monitor } else { s.monitor })
        .context("не найден ни один монитор")?;
    Ok(scaled_size(m.width, m.height, s.resolution))
}

pub(crate) fn prepare(
    s: &Settings,
    ffmpeg: &str,
    target: &Target,
    out_size: (u32, u32),
    safe_video: bool,
) -> Result<Prepared> {
    let lay = audio_layout(s);
    let procs = sources::processes();
    // PID приложений (None — не запущено) и приложение, исключённое из системы.
    let app_pids: Vec<Option<u32>> = s.app_tracks.iter().map(|a| sources::root_pid(&a.exe, &procs)).collect();
    let excluded = s
        .app_tracks
        .iter()
        .zip(&app_pids)
        .find(|(a, p)| a.exclude && p.is_some())
        .map(|(a, p)| (a.exe.clone(), p.unwrap()));

    let mut streams = Vec::new();
    let (mut sys_dev, mut mic_dev) = (None, None);
    // Для каждого источника — поток сэмплов или None (тогда тишина).
    let mut feeds: Vec<Option<audio::Feed>> = Vec::new();
    for src in &lay.sources {
        let r = match src {
            Src::System => match &excluded {
                // Весь звук системы, кроме исключённого приложения.
                Some((exe, pid)) => appaudio::start(*pid, true, exe),
                None => audio::start_system(),
            }
            .map(|(f, st)| {
                sys_dev = Some(audio::default_output_name().unwrap_or_else(|| f.device.clone()));
                (f, st)
            }),
            Src::Mic => audio::start_mic(&s.mic_device).map(|(f, st)| {
                mic_dev = Some(f.device.clone());
                (f, st)
            }),
            Src::App(i) => match app_pids[*i] {
                Some(pid) => appaudio::start(pid, false, &s.app_tracks[*i].exe),
                None => Err(anyhow::anyhow!(t("не запущено", "not running"))),
            },
        };
        match r {
            Ok((f, st)) => {
                feeds.push(Some(f));
                streams.push(st);
            }
            Err(e) => {
                let name = src.title(s);
                match src {
                    Src::App(_) => status::log(tf!("Дорожка «{name}»: {e:#} — пишу тишину", "Track “{name}”: {e:#} — recording silence")),
                    _ => status::log(tf!("«{name}» отключён: {e:#}", "“{name}” disabled: {e:#}")),
                }
                feeds.push(None);
            }
        }
    }

    // 10 бит: HEVC Main10. HDR-метки (BT.2020 / PQ) — только если монитор
    // источника сейчас в режиме HDR, иначе это 10-битное SDR (меньше «ступенек»).
    let ten_bit = s.ten_bit;
    let hdr = ten_bit && gpu::is_hdr_monitor(target.monitor);
    let codec = if ten_bit { "hevc" } else { s.codec.as_str() };

    let mut cmd = Command::new(ffmpeg);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped()) // для команды «q» — аккуратной остановки
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostats", "-y"]);

    // Вход 0: экран или окно через Windows Graphics Capture. Размер кадра
    // фиксирован: окно вписывается с сохранением пропорций.
    let (w, h) = out_size;
    cmd.args(["-f", "lavfi", "-i"]).arg(format!(
        "gfxcapture={}:max_framerate={}:width={w}:height={h}:resize_mode=scale_aspect:capture_cursor=1{}",
        target.arg,
        s.fps,
        if ten_bit { ":output_fmt=10bit" } else { "" }
    ));

    // Входы 1..: звук. Каждый источник из настроек даёт вход — именованный
    // канал или тишину (устройство недоступно, приложение не запущено). Так
    // число дорожек не меняется при перезапусках и буфер остаётся склеиваемым.
    let mut pipes = Vec::new();
    let mut writers = Vec::new();
    let mut chains: Vec<String> = Vec::new();
    for (src, feed) in lay.sources.iter().zip(feeds) {
        match feed {
            Some(f) => {
                let (path, server) = pipe::create()?;
                cmd.args(["-f", "f32le"])
                    .args(["-ar", &f.sample_rate.to_string(), "-ac", &f.channels.to_string()])
                    .args(["-i", &path]);
                pipes.push(path);
                writers.push((server, f));
            }
            None => {
                cmd.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
            }
        }
        let (vol, denoise) = match src {
            Src::System => (s.system_volume, ""),
            // Шумоподавление микрофона: срез гула ниже 80 Гц + спектральное
            // подавление постоянного шума (вентиляторы, фон).
            Src::Mic => (s.mic_volume, if s.noise_suppression { "highpass=f=80,afftdn=nr=14:nf=-40:tn=1," } else { "" }),
            Src::App(i) => (s.app_tracks[*i].volume, ""),
        };
        chains.push(format!("{denoise}volume={vol:.2}"));
    }

    let mut agraph: Option<String> = None;
    let mut amaps: Vec<String> = Vec::new();
    if !chains.is_empty() {
        // Каждый источник → 48 кГц стерео [s<i>], затем раздаём его в микс
        // [m<i>] и/или на отдельную дорожку [t<i>].
        let mut graph = String::new();
        for (i, c) in chains.iter().enumerate() {
            graph += &format!(
                "[{}:a]{c},aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[s{i}];",
                i + 1
            );
            let mut outs = Vec::new();
            if lay.mix.contains(&i) {
                outs.push(format!("[m{i}]"));
            }
            if lay.tracks.contains(&Track::Src(i)) {
                outs.push(format!("[t{i}]"));
            }
            match outs.len() {
                2 => graph += &format!("[s{i}]asplit=2{}{};", outs[0], outs[1]),
                1 => graph += &format!("[s{i}]anull{};", outs[0]),
                _ => graph += &format!("[s{i}]anullsink;"),
            }
        }
        if lay.tracks.contains(&Track::Mix) {
            let ins: String = lay.mix.iter().map(|i| format!("[m{i}]")).collect();
            if lay.mix.len() == 1 {
                graph += &format!("{ins}anull[mix];");
            } else {
                graph += &format!("{ins}amix=inputs={}:duration=longest:normalize=0[mix];", lay.mix.len());
            }
        }
        agraph = Some(graph.trim_end_matches(';').to_string());
        for tr in &lay.tracks {
            amaps.push(match tr {
                Track::Mix => "[mix]".to_string(),
                Track::Src(i) => format!("[t{i}]"),
            });
        }
    }

    // Кадры из gfxcapture лежат в видеопамяти (D3D11). NVENC и AMF берут их
    // напрямую; QSV — через отображение в свой формат; процессорному
    // кодировщику и совместимому режиму их нужно скачать в обычную память.
    let enc = gpu::resolve(&s.encoder);
    let vf = if safe_video || enc == Encoder::Cpu {
        Some(match (ten_bit, enc) {
            (true, Encoder::Cpu) => "hwdownload,format=x2bgr10le,format=yuv420p10le",
            (true, _) => "hwdownload,format=x2bgr10le,format=p010le",
            (false, _) => "hwdownload,format=bgra,format=nv12",
        })
    } else if enc == Encoder::Qsv {
        Some("hwmap=derive_device=qsv,format=qsv")
    } else {
        None
    };
    // Предпросмотр делает отдельный крошечный ffmpeg (см. launch): тот же
    // источник сразу в 384 px и 4 кадра/с. Основную запись он не трогает.
    let preview = s.preview.then(|| {
        let pw = 384u32;
        let ph = ((pw as u64 * h as u64 / w.max(1) as u64) as u32).max(2) & !1;
        (target.arg.clone(), pw, ph, ten_bit)
    });
    let mut graphs: Vec<String> = Vec::new();
    if let Some(vf) = vf {
        cmd.args(["-filter:v", vf]);
    }
    let vmap = "0:v".to_string();
    if let Some(a) = agraph {
        graphs.push(a);
    }
    if !graphs.is_empty() {
        cmd.args(["-filter_complex", &graphs.join(";")]);
    }
    cmd.args(["-map", &vmap]);
    for m in &amaps {
        cmd.args(["-map", m]);
    }
    if !amaps.is_empty() {
        cmd.args(["-c:a", "aac", "-b:a", "192k"]);
    }
    cmd.args(["-c:v", &enc.ffmpeg_name(codec)]);
    match enc {
        Encoder::Nvenc => cmd.args(["-preset", "p4", "-tune", "hq", "-rc", "vbr", "-forced-idr", "1"]),
        Encoder::Amf => cmd.args(["-quality", "balanced", "-rc", "vbr_peak"]),
        Encoder::Qsv => cmd.args(["-preset", "medium"]),
        Encoder::Cpu => cmd.args(["-preset", "veryfast"]),
    };
    if ten_bit {
        cmd.args(["-profile:v", "main10"]);
        if hdr {
            cmd.args(["-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc"]);
        } else {
            cmd.args(["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709"]);
        }
    }
    let gop = s.fps * SEGMENT_SECS;
    cmd.args(["-b:v", &format!("{}M", s.bitrate)])
        .args(["-maxrate", &format!("{}M", s.bitrate * 3 / 2)])
        .args(["-bufsize", &format!("{}M", s.bitrate * 2)])
        .args(["-g", &gop.to_string()])
        .args(["-force_key_frames", &format!("expr:gte(t,n_forced*{SEGMENT_SECS})")]);

    Ok(Prepared { cmd, pipes, writers, streams, sys_dev, mic_dev, app_pids, preview, enc, hdr })
}

/// Запускает подготовленный ffmpeg: Job Object, журнал ошибок, звук в каналы.
pub(crate) fn launch(p: Prepared, ffmpeg: &str) -> Result<Launched> {
    let Prepared { mut cmd, pipes, writers, streams, sys_dev, mic_dev, app_pids, preview, .. } = p;

    let mut child = cmd
        .spawn()
        .with_context(|| tf!("не удалось запустить «{ffmpeg}» — установлен ли ffmpeg?", "failed to start “{ffmpeg}” — is ffmpeg installed?"))?;
    kill_with_parent(&child);
    let stdin = child.stdin.take();

    let preview_child = preview.and_then(|p| spawn_preview(ffmpeg, &p));

    // Ошибки ffmpeg — в журнал окна.
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            status::log(format!("ffmpeg: {line}"));
        }
    });

    for (server, feed) in writers {
        pipe::spawn_writer(server, feed);
    }
    Ok(Launched { child, stdin, pipes, streams, sys_dev, mic_dev, app_pids, preview: preview_child })
}

/// Запускает звук и ffmpeg для сессии. `offset` — метка времени первого
/// кадра (продолжение буфера). Возвращает процесс и подпись источника.
fn spawn_proc(sess: &Session, generation: u32, offset: Option<f64>) -> Result<(Proc, String)> {
    let s = &sess.s;
    let target = desired_target(s)?;
    let mut prep = prepare(s, &sess.ffmpeg, &target, sess.out_size, sess.safe_video)?;
    let (enc, hdr) = (prep.enc, prep.hdr);

    // Продолжение буфера: метки времени идут дальше, куски — с номером
    // поколения в имени, чтобы порядок файлов совпадал с хронологией.
    if let Some(off) = offset {
        prep.cmd.args(["-output_ts_offset", &format!("{off:.3}")]);
    }
    // Куски по SEGMENT_SECS. Метки времени НЕ сбрасываем — тогда куски
    // потом склеиваются простой конкатенацией.
    prep.cmd
        .args(["-f", "segment", "-segment_time", &SEGMENT_SECS.to_string()])
        .args(["-segment_format", "mpegts"])
        .arg(sess.buf_dir.join(format!("seg_{generation:05}_%06d.ts")));

    let l = launch(prep, &sess.ffmpeg)?;
    let label = format!(
        "{} · {}{}{}",
        target.label,
        enc.title(),
        if hdr { " · HDR" } else if s.ten_bit { " · 10 bit" } else { "" },
        if sess.safe_video { t(" (совм.)", " (compat)") } else { "" }
    );
    let proc = Proc {
        child: l.child,
        stdin: l.stdin,
        started: Instant::now(),
        generation,
        offset: offset.unwrap_or(0.0),
        shift: None,
        target: target.arg,
        pipes: l.pipes,
        _streams: l.streams,
        window: target.window,
        sys_dev: l.sys_dev,
        mic_dev: l.mic_dev,
        app_pids: l.app_pids,
        preview: l.preview,
    };
    Ok((proc, label))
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

/// Кладёт ffmpeg в Job Object с KILL_ON_JOB_CLOSE: если наша программа
/// завершится как угодно (закрыли, убили процесс), ffmpeg умрёт тоже.
fn kill_with_parent(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        );
        AssignProcessToJobObject(job, child.as_raw_handle() as _);
        // Хэндл job намеренно не закрываем: он закроется вместе с процессом.
    }
}
