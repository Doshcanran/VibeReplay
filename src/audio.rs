// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Захват звука через cpal: звук системы (WASAPI loopback) и микрофон.
//!
//! WASAPI loopback не отдаёт данных, когда ничего не играет, из-за чего звук
//! уезжает относительно видео. Поэтому на том же устройстве параллельно
//! открываем вывод, который играет тишину, — тогда поток идёт непрерывно.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use crate::status;

/// Поток сэмплов f32 (little-endian, в байтах) для ffmpeg.
pub struct Feed {
    /// Имя устройства — чтобы заметить, что устройство по умолчанию сменилось.
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub rx: Receiver<Vec<u8>>,
}

/// Живые cpal-потоки; пока объект существует, звук захватывается.
/// На Windows (WASAPI) потоки можно держать в любом потоке программы.
pub struct Streams {
    _cpal: Vec<Stream>,
    /// Флаги остановки своих потоков захвата (звук приложений).
    stop: Option<std::sync::Arc<AtomicBool>>,
}

impl Streams {
    fn cpal(v: Vec<Stream>) -> Self {
        Self { _cpal: v, stop: None }
    }

    /// Держатель для своего потока захвата: при удалении поток останавливается.
    pub fn stopper(flag: std::sync::Arc<AtomicBool>) -> Self {
        Self { _cpal: Vec::new(), stop: Some(flag) }
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        if let Some(f) = &self.stop {
            f.store(true, Ordering::Relaxed);
        }
    }
}

/// Пиковый уровень (0..1) последнего блока сэмплов — для индикаторов в окне.
pub static SYSTEM_LEVEL: AtomicU32 = AtomicU32::new(0);
pub static MIC_LEVEL: AtomicU32 = AtomicU32::new(0);

pub fn level(l: &AtomicU32) -> f32 {
    f32::from_bits(l.load(Ordering::Relaxed))
}

/// Поднимается, когда аудиопоток сообщил об ошибке устройства
/// (отключили, сменили формат и т.п.) — надзиратель перезапустит запись.
static INVALIDATED: AtomicBool = AtomicBool::new(false);

/// «Нажми, чтобы говорить»: включено ли и зажата ли клавиша сейчас.
pub static PTT_ENABLED: AtomicBool = AtomicBool::new(false);
pub static PTT_OPEN: AtomicBool = AtomicBool::new(false);

pub fn take_invalidated() -> bool {
    INVALIDATED.swap(false, Ordering::SeqCst)
}

fn on_stream_error(e: cpal::Error) {
    let m = e.to_string();
    // Разовый underrun при старте потока безвреден — не шумим.
    if !m.contains("underrun or overrun") {
        status::log(crate::tf!("Аудиопоток: {m}", "Audio stream: {m}"));
        INVALIDATED.store(true, Ordering::SeqCst);
    }
}

pub fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().map(|d| device_name(&d))
}

pub fn default_input_name() -> Option<String> {
    cpal::default_host().default_input_device().map(|d| device_name(&d))
}

pub fn reset_levels() {
    SYSTEM_LEVEL.store(0, Ordering::Relaxed);
    MIC_LEVEL.store(0, Ordering::Relaxed);
}

fn device_name(d: &Device) -> String {
    d.description().map(|d| d.name().to_string()).unwrap_or_default()
}

/// Список микрофонов (имена устройств ввода).
pub fn list_mics() -> Vec<String> {
    cpal::default_host()
        .input_devices()
        .map(|it| it.map(|d| device_name(&d)).filter(|n| !n.is_empty()).collect())
        .unwrap_or_default()
}

pub fn start_system() -> Result<(Feed, Streams)> {
    start_system_ex(true)
}

/// `log` — писать ли в журнал, какое устройство открыто.
pub fn start_system_ex(log: bool) -> Result<(Feed, Streams)> {
    let device = cpal::default_host()
        .default_output_device()
        .context("нет устройства вывода звука")?;
    let cfg = device.default_output_config()?;
    let (sc, fmt) = (cfg.config(), cfg.sample_format());

    // Input-поток на устройстве ВЫВОДА = loopback в cpal на Windows.
    let (capture, rx) = capture_stream(&device, sc.clone(), fmt, &SYSTEM_LEVEL, false)?;
    let silence = match fmt {
        SampleFormat::F32 => silence_stream::<f32>(&device, sc.clone())?,
        SampleFormat::I16 => silence_stream::<i16>(&device, sc.clone())?,
        SampleFormat::I32 => silence_stream::<i32>(&device, sc.clone())?,
        f => bail!(crate::tf!("неподдерживаемый формат вывода: {f:?}", "unsupported output format: {f:?}")),
    };
    silence.play()?;
    capture.play()?;

    if log {
        status::log(crate::tf!(
            "Звук системы: «{}», {} Гц, {} кан.",
            "System audio: “{}”, {} Hz, {} ch",
            device_name(&device),
            sc.sample_rate,
            sc.channels
        ));
    }
    Ok((
        Feed { device: device_name(&device), sample_rate: sc.sample_rate, channels: sc.channels, rx },
        Streams::cpal(vec![capture, silence]),
    ))
}

pub fn start_mic(name: &str) -> Result<(Feed, Streams)> {
    start_mic_ex(name, true)
}

pub fn start_mic_ex(name: &str, log: bool) -> Result<(Feed, Streams)> {
    let host = cpal::default_host();
    let device = if name.is_empty() {
        host.default_input_device().context("нет микрофона по умолчанию")?
    } else {
        host.input_devices()?
            .find(|d| device_name(d) == name)
            .with_context(|| crate::tf!("микрофон «{name}» не найден", "microphone “{name}” not found"))?
    };
    let cfg = device.default_input_config()?;
    let (sc, fmt) = (cfg.config(), cfg.sample_format());
    let (capture, rx) = capture_stream(&device, sc.clone(), fmt, &MIC_LEVEL, true)?;
    capture.play()?;

    if log {
        status::log(crate::tf!(
            "Микрофон: «{}», {} Гц, {} кан.",
            "Microphone: “{}”, {} Hz, {} ch",
            device_name(&device),
            sc.sample_rate,
            sc.channels
        ));
    }
    Ok((
        Feed { device: device_name(&device), sample_rate: sc.sample_rate, channels: sc.channels, rx },
        Streams::cpal(vec![capture]),
    ))
}

fn capture_stream(
    device: &Device,
    sc: StreamConfig,
    fmt: SampleFormat,
    level: &'static AtomicU32,
    gated: bool,
) -> Result<(Stream, Receiver<Vec<u8>>)> {
    // ~10 секунд запаса, чтобы колбэк никогда не блокировался.
    let (tx, rx) = sync_channel::<Vec<u8>>(1000);
    let s = match fmt {
        SampleFormat::F32 => input::<f32>(device, sc, tx, level, gated)?,
        SampleFormat::I16 => input::<i16>(device, sc, tx, level, gated)?,
        SampleFormat::I32 => input::<i32>(device, sc, tx, level, gated)?,
        SampleFormat::U8 => input::<u8>(device, sc, tx, level, gated)?,
        f => bail!(crate::tf!("неподдерживаемый формат звука: {f:?}", "unsupported audio format: {f:?}")),
    };
    Ok((s, rx))
}

fn input<T>(
    device: &Device,
    sc: StreamConfig,
    tx: SyncSender<Vec<u8>>,
    level: &'static AtomicU32,
    gated: bool,
) -> Result<Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let mut gain = 1.0f32;
    // Часы устройства. Под нагрузкой (игра грузит процессор) WASAPI теряет
    // пакеты, и звук отстаёт от реального времени всё сильнее (замер: 0,4 с за
    // 4 мин, 3,7 с за 17 мин). ffmpeg не пускает видео вперёд звука и
    // придерживает захват, а тот хранит лишь 2 кадра — в ролике 45 → 4 кадра/с
    // к 10-й минуте. Поэтому пропавшее время досыпаем тишиной.
    //
    // Считаем по метке времени захвата каждого пакета (QPC от WASAPI), а не по
    // моменту колбэка: под нагрузкой пакеты часто приходят с опозданием пачкой,
    // и по времени колбэка опоздание принималось за потерю — досыпанная тишина
    // плюс пришедший потом звук сдвигали весь звук на секунды позже картинки.
    // И не у канала в ffmpeg: там простой самого ffmpeg приняли бы за потерю.
    let channels = sc.channels.max(1) as usize;
    let rate = sc.sample_rate as f64;
    let mut c0: Option<cpal::StreamInstant> = None;
    let mut sent: u64 = 0; // кадров (сэмплов на канал) с начала
    let lag = (0.06 * rate) as u64; // дрожание меток — не потеря
    let ahead = (0.25 * rate) as u64;
    Ok(device.build_input_stream(
        sc,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            // Затвор PTT: плавно (≈10 мс) открываем/закрываем, без щелчков.
            let target = if gated && PTT_ENABLED.load(Ordering::Relaxed) && !PTT_OPEN.load(Ordering::Relaxed) { 0.0 } else { 1.0 };
            let mut peak = 0f32;
            let frames = (data.len() / channels) as u64;
            let cap = info.timestamp().capture;
            let start = *c0.get_or_insert(cap);
            // Где должен начинаться этот пакет по времени его захвата.
            let at = (cap.duration_since(start).as_secs_f64() * rate) as u64;
            let pad = at.saturating_sub(sent + lag);
            if sent > at + ahead {
                // Звука больше, чем прошло времени (сбой меток) — пакет лишний.
                return;
            }
            sent += pad + frames;
            let mut bytes = Vec::with_capacity((pad as usize * channels + data.len()) * 4);
            bytes.resize(pad as usize * channels * 4, 0);
            for s in data {
                gain += (target - gain).clamp(-0.0005, 0.0005);
                let v = <f32 as FromSample<T>>::from_sample_(*s) * gain;
                peak = peak.max(v.abs());
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            level.store(peak.min(1.0).to_bits(), Ordering::Relaxed);
            let _ = tx.try_send(bytes);
        },
        on_stream_error,
        None,
    )?)
}

fn silence_stream<T: SizedSample + Sample + Send + 'static>(
    device: &Device,
    sc: StreamConfig,
) -> Result<Stream> {
    Ok(device.build_output_stream(
        sc,
        |data: &mut [T], _: &cpal::OutputCallbackInfo| data.fill(T::EQUILIBRIUM),
        on_stream_error,
        None,
    )?)
}

#[cfg(test)]
mod tests {
    /// cargo test mic_level -- --ignored --nocapture
    #[test]
    #[ignore]
    fn mic_level() {
        println!("default input: {:?}", super::default_input_name());
        let (feed, _st) = super::start_mic_ex("", true).unwrap();
        let t0 = std::time::Instant::now();
        let (mut n, mut peak) = (0usize, 0f32);
        while t0.elapsed().as_secs() < 2 {
            if let Ok(b) = feed.rx.recv_timeout(std::time::Duration::from_millis(100)) {
                n += b.len() / 4;
                for c in b.chunks_exact(4) {
                    peak = peak.max(f32::from_le_bytes([c[0], c[1], c[2], c[3]]).abs());
                }
            }
            print!("level={:.4} ", super::level(&super::MIC_LEVEL));
        }
        println!("\nsamples {n}, peak {peak:.5} ({:.1} dB)", 20.0 * peak.max(1e-9).log10());
    }
}
