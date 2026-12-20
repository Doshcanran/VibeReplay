// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Звук отдельного приложения: WASAPI «process loopback» (Windows 10 2004+).
//!
//! Захватывается всё дерево процессов (у Discord, браузеров звук играет не
//! главный процесс, а дочерний). Режим «кроме» даёт весь звук системы без
//! этого приложения — так Discord убирается из общей дорожки.
//!
//! Если приложение молчит, Windows не присылает данных; поток дополняется
//! тишиной по часам, иначе звук разъехался бы с видео.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use windows::core::{implement, Interface, Ref, HRESULT};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::audio::{Feed, Streams};

const RATE: u32 = 48_000;
const CH: u16 = 2;
/// Сколько отставания допускаем, прежде чем подложить тишину (100 мс).
const LAG_FRAMES: u64 = RATE as u64 / 10;

/// Пиковые уровни по приложениям (для индикаторов в окне).
static LEVELS: Mutex<Option<HashMap<String, f32>>> = Mutex::new(None);

pub fn level(exe: &str) -> f32 {
    LEVELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().and_then(|m| m.get(&exe.to_lowercase()).copied()).unwrap_or(0.0)
}

fn set_level(exe: &str, v: f32) {
    LEVELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(exe.to_lowercase(), v);
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(HANDLE);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _op: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        unsafe { SetEvent(self.0) }
    }
}

/// PROPVARIANT с VT_BLOB (раскладка как у настоящего на x64: 24 байта).
#[repr(C)]
struct BlobVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    size: u32,
    data: *const u8,
}
const VT_BLOB: u16 = 65;

/// Начинает захват звука процесса `pid` (вместе с дочерними).
/// `exclude` — наоборот, весь звук системы, кроме этого дерева процессов.
/// `label` — имя для журнала и индикатора (например, «Discord.exe»).
pub fn start(pid: u32, exclude: bool, label: &str) -> Result<(Feed, Streams)> {
    let (tx, rx) = sync_channel::<Vec<u8>>(1000);
    let (ready_tx, ready_rx) = sync_channel::<Result<()>>(1);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let label2 = label.to_string();
    std::thread::spawn(move || {
        if let Err(e) = unsafe { run(pid, exclude, &label2, tx, &ready_tx, &stop2) } {
            let _ = ready_tx.try_send(Err(e));
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(6))
        .map_err(|_| anyhow!("нет ответа от аудиосистемы"))??;
    let name = if exclude { format!("system-except:{label}") } else { label.to_string() };
    Ok((Feed { device: name, sample_rate: RATE, channels: CH, rx }, Streams::stopper(stop)))
}

unsafe fn run(
    pid: u32,
    exclude: bool,
    label: &str,
    tx: SyncSender<Vec<u8>>,
    ready: &SyncSender<Result<()>>,
    stop: &AtomicBool,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        // 1. Активируем виртуальное устройство «process loopback».
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: if exclude {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };
        let var = BlobVariant {
            vt: VT_BLOB,
            r1: 0,
            r2: 0,
            r3: 0,
            size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            data: &params as *const _ as *const u8,
        };
        let done_ev = CreateEventW(None, false, false, None)?;
        let handler: IActivateAudioInterfaceCompletionHandler = Done(done_ev).into();
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&var as *const _ as *const PROPVARIANT),
            &handler,
        )?;
        WaitForSingleObject(done_ev, 5000);
        let _ = CloseHandle(done_ev);
        let mut hr = HRESULT(0);
        let mut unk = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok().context("активация захвата звука приложения")?;
        let client: IAudioClient = unk.context("пустой интерфейс")?.cast()?;

        // 2. Формат выбираем сами: 48 кГц стерео float — Windows пересчитает.
        let wf = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: CH,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * CH as u32 * 4,
            nBlockAlign: CH * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            200_000, // 20 мс
            0,
            &wf,
            None,
        )?;
        let ev = CreateEventW(None, false, false, None)?;
        client.SetEventHandle(ev)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let _ = ready.try_send(Ok(()));

        // 3. Читаем пакеты; если данных нет — досыпаем тишину по часам.
        let t0 = Instant::now();
        let mut sent: u64 = 0;
        let mut peak_t = Instant::now();
        let mut peak = 0f32;
        while !stop.load(Ordering::Relaxed) {
            WaitForSingleObject(ev, 20);
            loop {
                let n = cap.GetNextPacketSize()?;
                if n == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let samples = frames as usize * CH as usize;
                let bytes: Vec<u8> = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    vec![0u8; samples * 4]
                } else {
                    let s = std::slice::from_raw_parts(data as *const f32, samples);
                    peak = s.iter().fold(peak, |m, v| m.max(v.abs()));
                    s.iter().flat_map(|v| v.to_le_bytes()).collect()
                };
                cap.ReleaseBuffer(frames)?;
                let _ = tx.try_send(bytes);
                sent += frames as u64;
            }
            let expect = (t0.elapsed().as_secs_f64() * RATE as f64) as u64;
            if expect > sent + LAG_FRAMES {
                let pad = expect - LAG_FRAMES - sent;
                let _ = tx.try_send(vec![0u8; pad as usize * CH as usize * 4]);
                sent += pad;
            }
            if peak_t.elapsed() > Duration::from_millis(50) {
                set_level(label, peak.min(1.0));
                peak = 0.0;
                peak_t = Instant::now();
            }
        }
        let _ = client.Stop();
        let _ = CloseHandle(ev);
        set_level(label, 0.0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// Играет тихий тон через ffplay и пишет звук только этого процесса:
    /// cargo test app_capture -- --ignored
    #[test]
    #[ignore]
    fn app_capture() {
        // ffplay нужен только этому тесту: в урезанной сборке рядом с ffmpeg
        // его нет, тогда берём из PATH (например, полный ffmpeg из winget).
        let ff = crate::config::resolve_ffmpeg("ffmpeg");
        let near = std::path::Path::new(&ff).with_file_name("ffplay.exe");
        let ffplay = if near.exists() { near } else { "ffplay.exe".into() };
        let mut child = std::process::Command::new(ffplay)
            .args(["-hide_banner", "-loglevel", "quiet", "-nodisp", "-autoexit", "-f", "lavfi", "-i", "sine=f=440:d=4,volume=0.02"])
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let (feed, streams) = super::start(child.id(), false, "ffplay.exe").unwrap();
        let t0 = std::time::Instant::now();
        let (mut frames, mut peak) = (0usize, 0f32);
        while t0.elapsed().as_secs_f32() < 3.0 {
            if let Ok(b) = feed.rx.recv_timeout(std::time::Duration::from_millis(100)) {
                frames += b.len() / 8;
                for c in b.chunks_exact(4) {
                    peak = peak.max(f32::from_le_bytes([c[0], c[1], c[2], c[3]]).abs());
                }
            }
        }
        drop(streams);
        let _ = child.kill();
        println!("captured {frames} frames (~{:.2} s), peak {peak:.4}", frames as f32 / 48000.0);
        assert!(frames as f32 / 48000.0 > 2.5, "поток должен идти непрерывно");
        assert!(peak > 0.0001, "тон должен быть в захвате (только этого процесса)");
    }
}
