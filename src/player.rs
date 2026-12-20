// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Встроенный плеер: картинка и звук декодируются двумя ffmpeg в фоне,
//! звук играет через cpal и служит часами, кадры показываются по этим часам.
//! Перемотка = перезапуск декодирования с нужной секунды.

use std::collections::VecDeque;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::recorder::CREATE_NO_WINDOW;

/// Частота кадров предпросмотра (достаточно для просмотра, экономит CPU).
const FPS: f64 = 30.0;

/// Общий буфер звука между ffmpeg и звуковой картой.
struct AudioBuf {
    q: Mutex<VecDeque<f32>>,
    cv: Condvar,
    /// Сколько кадров (сэмплов на канал) уже проиграно с начала декодирования.
    played: AtomicU64,
    /// Через сколько мкс прозвучит конец последнего отданного карте блока:
    /// задержка вывода (у USB-гарнитур с объёмным звуком — десятки мс и больше)
    /// плюс сам блок. Часы вычитают её, иначе картинка опережает звук.
    delay_us: AtomicU64,
    paused: AtomicBool,
    volume: AtomicU32,
    stop: AtomicBool,
    /// Звук в файле кончился (ffmpeg закрыл поток).
    eof: AtomicBool,
}

pub struct Player {
    pub path: PathBuf,
    pub duration: f64,
    /// Названия звуковых дорожек.
    pub tracks: Vec<String>,
    pub track: usize,
    pub size: (u32, u32),
    /// Исходный размер видео.
    native: (u32, u32),
    /// Новый размер под окно и с какого момента он не меняется (см. fit_to).
    pending_size: Option<((u32, u32), Instant)>,
    pub playing: bool,
    pub volume: f32,
    ffmpeg: String,
    /// С какой секунды идёт текущее декодирование.
    base: f64,
    procs: Vec<Child>,
    frames: Option<Receiver<(f64, Vec<u8>)>>,
    next: Option<(f64, Vec<u8>)>,
    /// Последний показанный кадр (новый — `true`, пока UI его не забрал).
    pub frame: Option<(Vec<u8>, bool)>,
    audio: Option<(Arc<AudioBuf>, cpal::Stream, u32)>,
    /// Часы без звука: момент старта и накопленное время.
    wall: Option<Instant>,
    wall_acc: f64,
    ended: bool,
    /// После старта и перемотки часы стоят, пока не придёт первый кадр:
    /// на 3440×1440 ffmpeg декодирует от ключевого кадра до ~1 с, и без
    /// ожидания звук и часы убегали бы вперёд картинки.
    waiting: Option<Instant>,
    /// Диагностика: VIBEREPLAY_PLAYER_LOG=<файл> — раз в секунду пишет часы,
    /// метку показанного кадра и состояние звука.
    debug: Option<(std::fs::File, Instant, Instant, f64)>,
}

impl Player {
    pub fn open(path: &Path, ffmpeg: &str) -> anyhow::Result<Self> {
        let ffprobe = Path::new(ffmpeg)
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe"))
            .then(|| Path::new(ffmpeg).with_file_name("ffprobe.exe").to_string_lossy().into_owned())
            .unwrap_or_else(|| "ffprobe".into());
        let probe = |args: &[&str]| -> String {
            Command::new(&ffprobe)
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-v", "error"])
                .args(args)
                .arg(path)
                .stdin(Stdio::null())
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default()
        };
        let duration: f64 = probe(&["-show_entries", "format=duration", "-of", "csv=p=0"]).parse().unwrap_or(0.0);
        let dims = probe(&["-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"]);
        let (vw, vh) = dims.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))).unwrap_or((1920, 1080));
        // Начальный размер — под окно плеера по умолчанию; дальше его
        // подгоняет fit_to под фактический размер картинки на экране.
        let size = fit((vw, vh), 1000.0, 584.0);
        let tracks: Vec<String> = probe(&["-select_streams", "a", "-show_entries", "stream_tags=title", "-of", "csv=p=0"])
            .lines()
            .enumerate()
            .map(|(i, l)| if l.trim().is_empty() { format!("{} {}", crate::i18n::t("Дорожка", "Track"), i + 1) } else { l.trim().to_string() })
            .collect();
        let mut p = Player {
            path: path.to_path_buf(),
            duration,
            tracks,
            track: 0,
            size,
            native: (vw, vh),
            pending_size: None,
            playing: true,
            volume: 1.0,
            ffmpeg: ffmpeg.to_string(),
            base: 0.0,
            procs: Vec::new(),
            frames: None,
            next: None,
            frame: None,
            audio: None,
            wall: None,
            wall_acc: 0.0,
            ended: false,
            waiting: None,
            debug: std::env::var_os("VIBEREPLAY_PLAYER_LOG")
                .and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok())
                .map(|f| (f, Instant::now(), Instant::now(), 0.0)),
        };
        p.start(0.0);
        Ok(p)
    }

    /// Текущая позиция, секунд.
    pub fn position(&self) -> f64 {
        let t = match &self.audio {
            Some((buf, _, rate)) => {
                let played = buf.played.load(Ordering::Relaxed) as f64 / *rate as f64;
                let delay = buf.delay_us.load(Ordering::Relaxed) as f64 / 1e6;
                self.base + (played - delay).max(0.0)
            }
            None => self.base + self.wall_acc + self.wall.map_or(0.0, |w| w.elapsed().as_secs_f64()),
        };
        t.min(self.duration.max(0.0))
    }

    /// Подгоняет размер декодируемых кадров под картинку на экране
    /// (`w`×`h` физических пикселей). Кадры крупнее экрана только тратят
    /// процессор: 3440×1440 в окне не успевали декодироваться, и картинка
    /// отставала от звука на секунду. Мельче — мыло (так было при 1280×720).
    /// Новый размер применяется, когда окно не меняется 0,3 с.
    pub fn fit_to(&mut self, w: f32, h: f32) {
        let want = fit(self.native, w, h);
        let close = |a: u32, b: u32| (a as f32 - b as f32).abs() <= (b as f32 * 0.05).max(8.0);
        if close(want.0, self.size.0) && close(want.1, self.size.1) {
            self.pending_size = None;
            return;
        }
        match self.pending_size {
            Some((p, since)) if p == want => {
                if since.elapsed().as_secs_f64() >= 0.3 {
                    self.pending_size = None;
                    self.size = want;
                    let t = self.position();
                    self.start(t);
                }
            }
            _ => self.pending_size = Some((want, Instant::now())),
        }
    }

    pub fn toggle(&mut self) {
        if self.ended {
            self.seek(0.0);
            self.set_playing(true);
        } else {
            self.set_playing(!self.playing);
        }
    }

    pub fn set_playing(&mut self, on: bool) {
        self.playing = on;
        if self.waiting.is_some() {
            return; // часы запустит первый кадр (tick)
        }
        if let Some((buf, _, _)) = &self.audio {
            buf.paused.store(!on, Ordering::Relaxed);
        }
        if on {
            self.wall.get_or_insert_with(Instant::now);
        } else if let Some(w) = self.wall.take() {
            self.wall_acc += w.elapsed().as_secs_f64();
        }
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v;
        if let Some((buf, _, _)) = &self.audio {
            buf.volume.store(v.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn set_track(&mut self, i: usize) {
        self.track = i;
        let t = self.position();
        self.seek(t);
    }

    pub fn seek(&mut self, t: f64) {
        let t = t.clamp(0.0, (self.duration - 0.05).max(0.0));
        self.ended = false;
        self.start(t);
    }

    /// Вызывается каждый кадр UI: берёт кадр, соответствующий часам.
    pub fn tick(&mut self) {
        if let Some(since) = self.waiting {
            let got = match self.frames.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok((_, px))) => {
                    self.frame = Some((px, true));
                    true
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) => since.elapsed().as_secs() >= 3,
                _ => true,
            };
            if !got {
                return;
            }
            self.waiting = None;
            let on = self.playing;
            self.set_playing(on);
        }
        if !self.playing {
            return;
        }
        // Звук кончился раньше видео (бывает короче на доли секунды, в старых
        // записях — на секунды): часы шли по звуку и вставали, картинка
        // застывала, ролик не доигрывался. Дальше — по обычному таймеру.
        let drained = self.audio.as_ref().is_some_and(|(b, _, _)| {
            b.eof.load(Ordering::Relaxed) && b.q.lock().map(|q| q.is_empty()).unwrap_or(true)
        });
        if drained {
            let pos = self.position();
            self.audio = None;
            self.base = pos;
            self.wall_acc = 0.0;
            self.wall = Some(Instant::now());
        }
        let now = self.position();
        let Some(rx) = &self.frames else { return };
        loop {
            if self.next.is_none() {
                match rx.try_recv() {
                    Ok(f) => self.next = Some(f),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        // Кадры кончились — конец ролика.
                        if now >= self.duration - 0.2 || self.audio.is_none() {
                            self.ended = true;
                            self.set_playing(false);
                        }
                        break;
                    }
                }
            }
            match self.next.take() {
                Some((ts, px)) if ts <= now => {
                    if let Some(d) = self.debug.as_mut() {
                        d.3 = ts;
                    }
                    self.frame = Some((px, true))
                }
                Some(f) => {
                    self.next = Some(f);
                    break;
                }
                None => break,
            }
        }
        if let Some((f, opened, last, shown)) = self.debug.as_mut() {
            if last.elapsed().as_secs_f64() >= 1.0 {
                *last = Instant::now();
                use std::io::Write;
                let (played, delay, queued) = match &self.audio {
                    Some((b, _, rate)) => (
                        b.played.load(Ordering::Relaxed) as f64 / *rate as f64,
                        b.delay_us.load(Ordering::Relaxed) as f64 / 1e6,
                        b.q.lock().map(|q| q.len()).unwrap_or(0),
                    ),
                    None => (-1.0, 0.0, 0),
                };
                let _ = writeln!(
                    f,
                    "t={:.2} base={:.2} pos={:.3} shown_frame={:.3} played={:.3} delay={:.3} queued={} playing={} audio={}",
                    opened.elapsed().as_secs_f64(),
                    self.base,
                    now,
                    shown,
                    played,
                    delay,
                    queued,
                    self.playing,
                    self.audio.is_some()
                );
            }
        }
        if now >= self.duration && self.duration > 0.0 {
            self.ended = true;
            self.set_playing(false);
        }
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    fn stop_decoders(&mut self) {
        if let Some((buf, _, _)) = self.audio.take() {
            buf.stop.store(true, Ordering::Relaxed);
            buf.cv.notify_all();
        }
        for mut c in self.procs.drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.frames = None;
        self.next = None;
    }

    fn start(&mut self, at: f64) {
        self.stop_decoders();
        self.base = at;
        self.wall_acc = 0.0;
        self.wall = None;
        self.waiting = Some(Instant::now());

        // Видео: сырые RGBA-кадры фиксированного размера.
        let (w, h) = self.size;
        if let Ok(mut c) = Command::new(&self.ffmpeg)
            .creation_flags(CREATE_NO_WINDOW)
            // Аппаратное декодирование: HEVC 4:4:4 3440×1440@60 процессор
            // декодирует лишь ~1,5× реального времени — в окне плеера картинка
            // отставала от звука. NVDEC (NVIDIA) или D3D11; что карта не умеет
            // (H.264 4:4:4 — никто), ffmpeg сам декодирует процессором.
            .args(["-v", "error", "-hwaccel", hwaccel(), "-ss", &format!("{at:.3}"), "-i"])
            .arg(&self.path)
            .args(["-map", "0:v:0", "-vf", &format!("fps={FPS},scale={w}:{h}:threads=0"), "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            let mut out = c.stdout.take().unwrap();
            let (tx, rx) = sync_channel::<(f64, Vec<u8>)>(6);
            let frame_len = (w * h * 4) as usize;
            std::thread::spawn(move || {
                let mut n = 0u64;
                loop {
                    let mut px = vec![0u8; frame_len];
                    if out.read_exact(&mut px).is_err() {
                        break;
                    }
                    if tx.send((at + n as f64 / FPS, px)).is_err() {
                        break;
                    }
                    n += 1;
                    if let Some(c) = crate::status::ctx() {
                        c.request_repaint();
                    }
                }
            });
            self.frames = Some(rx);
            self.procs.push(c);
        }

        // Звук: в формате устройства вывода (ffmpeg сам пересчитает частоту и каналы).
        if self.tracks.is_empty() {
            return;
        }
        let Some(dev) = cpal::default_host().default_output_device() else { return };
        let Ok(cfg) = dev.default_output_config() else { return };
        let (rate, ch) = (cfg.sample_rate(), cfg.channels());
        let buf = Arc::new(AudioBuf {
            q: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            played: AtomicU64::new(0),
            delay_us: AtomicU64::new(0),
            paused: AtomicBool::new(true), // до первого кадра (см. waiting)
            volume: AtomicU32::new(self.volume.to_bits()),
            stop: AtomicBool::new(false),
            eof: AtomicBool::new(false),
        });
        let Ok(mut c) = Command::new(&self.ffmpeg)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-v", "error", "-ss", &format!("{at:.3}"), "-i"])
            .arg(&self.path)
            .args(["-map", &format!("0:a:{}", self.track), "-ar", &rate.to_string(), "-ac", &ch.to_string()])
            .args(["-f", "f32le", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let mut out = c.stdout.take().unwrap();
        let feed = buf.clone();
        let limit = rate as usize * ch as usize; // ≤ 1 с в очереди
        std::thread::spawn(move || {
            let mut chunk = vec![0u8; 16384];
            loop {
                let Ok(n) = out.read(&mut chunk) else { break };
                if n == 0 || feed.stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut q = feed.q.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                while q.len() > limit && !feed.stop.load(Ordering::Relaxed) {
                    q = feed.cv.wait(q).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                q.extend(chunk[..n / 4 * 4].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
            }
            feed.eof.store(true, Ordering::Relaxed);
        });
        let play = buf.clone();
        let chn = ch as usize;
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => dev.build_output_stream(
                cfg.config(),
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    let ts = info.timestamp();
                    let latency = ts.playback.duration_since(ts.callback);
                    let block = std::time::Duration::from_secs_f64((data.len() / chn.max(1)) as f64 / rate as f64);
                    play.delay_us.store((latency + block).as_micros() as u64, Ordering::Relaxed);
                    fill(&play, data, chn)
                },
                |_| {},
                None,
            ),
            _ => {
                // Редкий случай: устройство не во float — без звука, часы по таймеру.
                let _ = c.kill();
                return;
            }
        };
        let Ok(stream) = stream else { return };
        let _ = stream.play();
        self.procs.push(c);
        self.audio = Some((buf, stream, rate));
    }
}

fn hwaccel() -> &'static str {
    if crate::gpu::auto_encoder() == crate::gpu::Encoder::Nvenc { "cuda" } else { "d3d11va" }
}

/// Размер кадров: вписанный в `w`×`h` с сохранением пропорций, не больше
/// исходного, чётные стороны.
fn fit(native: (u32, u32), w: f32, h: f32) -> (u32, u32) {
    let (vw, vh) = (native.0.max(2) as f64, native.1.max(2) as f64);
    let k = (w.max(64.0) as f64 / vw).min(h.max(36.0) as f64 / vh).min(1.0);
    ((((vw * k) as u32) & !1).max(2), (((vh * k) as u32) & !1).max(2))
}

/// Колбэк звуковой карты: отдаём сэмплы из очереди и двигаем часы.
fn fill(buf: &AudioBuf, data: &mut [f32], ch: usize) {
    if buf.paused.load(Ordering::Relaxed) {
        data.fill(0.0);
        return;
    }
    let vol = f32::from_bits(buf.volume.load(Ordering::Relaxed));
    let mut q = buf.q.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut taken = 0;
    for s in data.iter_mut() {
        match q.pop_front() {
            Some(v) => {
                *s = v * vol;
                taken += 1;
            }
            None => *s = 0.0,
        }
    }
    drop(q);
    buf.cv.notify_all();
    buf.played.fetch_add((taken / ch.max(1)) as u64, Ordering::Relaxed);
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop_decoders();
    }
}

#[cfg(test)]
mod tests {
    /// Проигрывает файл из VIBEREPLAY_TEST_VIDEO (без звука) и проверяет
    /// кадры, часы и перемотку: cargo test player -- --ignored
    #[test]
    #[ignore]
    fn plays_and_seeks() {
        let path = std::env::var("VIBEREPLAY_TEST_VIDEO").expect("укажите файл");
        let ff = crate::config::resolve_ffmpeg("ffmpeg");
        let mut p = super::Player::open(std::path::Path::new(&path), &ff).unwrap();
        p.set_volume(0.0);
        println!("duration {:.2}, size {:?}, tracks {:?}", p.duration, p.size, p.tracks);
        let delay = |p: &super::Player| p.audio.as_ref().map(|(b, _, _)| b.delay_us.load(std::sync::atomic::Ordering::Relaxed));
        let run = |p: &mut super::Player, ms: u64| {
            let t0 = std::time::Instant::now();
            let mut frames = 0;
            while t0.elapsed().as_millis() < ms as u128 {
                p.tick();
                if let Some((_, fresh)) = p.frame.as_mut() {
                    if *fresh {
                        *fresh = false;
                        frames += 1;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            frames
        };
        let f = run(&mut p, 2000);
        println!("after 2 s: pos {:.2}, frames shown {f}, output delay {:?} us", p.position(), delay(&p));
        assert!(f > 20 && p.position() > 1.0);
        // Первый кадр после перемотки — до ~2 с (3440×1440, HEVC 4:4:4 без
        // аппаратного декодирования); часы всё это время стоят.
        p.seek(6.0);
        let f = run(&mut p, 2500);
        println!("after seek to 6 s + 2.5 s: pos {:.2}, frames {f}", p.position());
        assert!(f > 5 && p.position() > 6.3 && p.position() < 8.6);
        p.set_playing(false);
        let before = p.position();
        run(&mut p, 500);
        println!("paused: {:.2} -> {:.2}", before, p.position());
        assert!((p.position() - before).abs() < 0.05);
        // Последняя дорожка (в ролике их может быть и одна).
        p.set_track(p.tracks.len().saturating_sub(1).min(2));
        p.set_playing(true);
        let f = run(&mut p, 2500);
        println!("other track: pos {:.2}, frames {f}", p.position());
        assert!(f > 5);
    }

    /// Синхронность плеера: ролик со вспышкой и писком раз в секунду
    /// (VIBEREPLAY_TEST_SYNC). Время вспышки — когда плеер выдаёт яркий кадр,
    /// время писка — когда он появляется в loopback-захвате звуковой карты.
    /// cargo test --release player_sync -- --ignored --nocapture
    #[test]
    #[ignore]
    fn player_sync() {
        let path = std::env::var("VIBEREPLAY_TEST_SYNC").expect("укажите файл");
        let ff = crate::config::resolve_ffmpeg("ffmpeg");
        let (feed, _st) = crate::audio::start_system_ex(false).unwrap();
        let mut p = super::Player::open(std::path::Path::new(&path), &ff).unwrap();
        p.set_volume(1.0);
        let t0 = std::time::Instant::now();
        let (mut flashes, mut beeps) = (Vec::new(), Vec::new());
        let (mut bright, mut loud) = (false, false);
        while t0.elapsed().as_secs_f64() < 9.0 {
            p.tick();
            if let Some((px, fresh)) = p.frame.as_mut() {
                if *fresh {
                    *fresh = false;
                    let n = px.len() / 4;
                    let sum: u64 = px.chunks_exact(4).step_by(97).map(|c| c[1] as u64).sum();
                    let b = sum as f64 / (n / 97).max(1) as f64 > 150.0;
                    if b && !bright {
                        flashes.push(t0.elapsed().as_secs_f64());
                    }
                    bright = b;
                }
            }
            while let Ok(chunk) = feed.rx.try_recv() {
                // Доля энергии на 1 кГц (Гёрцель по моно-сумме): посторонние
                // звуки системы писк не путают.
                let ch = feed.channels as usize;
                let mono: Vec<f32> = chunk
                    .chunks_exact(4 * ch)
                    .map(|f| f.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).sum::<f32>())
                    .collect();
                let w = 2.0 * std::f32::consts::PI * 1000.0 / feed.sample_rate as f32;
                let (mut s1, mut s2) = (0f32, 0f32);
                for x in &mono {
                    let s0 = x + 2.0 * w.cos() * s1 - s2;
                    s2 = s1;
                    s1 = s0;
                }
                let tone = (s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2) / (mono.len().max(1) as f32).powi(2);
                let total = mono.iter().map(|x| x * x).sum::<f32>() / mono.len().max(1) as f32;
                let l = tone > 0.3 * total && tone > 1e-7;
                if l && !loud {
                    beeps.push(t0.elapsed().as_secs_f64());
                }
                loud = l;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        println!("flashes {flashes:.2?}");
        println!("beeps   {beeps:.2?}");
        let d: Vec<f64> = flashes.iter().filter_map(|f| beeps.iter().find(|b| (*b - f).abs() < 0.6).map(|b| b - f)).collect();
        println!("beep minus flash: {d:.3?}");
    }


    /// Доигрывает ли плеер до конца: перемотка к концу и ожидание.
    /// cargo test --release plays_to_end -- --ignored --nocapture
    #[test]
    #[ignore]
    fn plays_to_end() {
        let path = std::env::var("VIBEREPLAY_TEST_VIDEO").expect("укажите файл");
        let ff = crate::config::resolve_ffmpeg("ffmpeg");
        let mut p = super::Player::open(std::path::Path::new(&path), &ff).unwrap();
        p.set_volume(0.0);
        let d = p.duration;
        p.seek(d * 0.8);
        let t0 = std::time::Instant::now();
        let mut last_frame = 0.0;
        while t0.elapsed().as_secs_f64() < d * 0.2 + 5.0 && !p.ended() {
            p.tick();
            if let Some((_, fresh)) = p.frame.as_mut() {
                if *fresh {
                    *fresh = false;
                    last_frame = p.position();
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        println!("duration {d:.2}: pos {:.2}, last fresh frame at {last_frame:.2}, ended {}", p.position(), p.ended());
        assert!(p.ended() && p.position() > d - 0.3);
    }

}
