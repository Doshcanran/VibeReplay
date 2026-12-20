// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Нагрузка от VibeReplay (сама программа + её ffmpeg): CPU, RAM, GPU.
//! Считается в фоне раз в секунду.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

#[derive(Clone, Copy, Default)]
pub struct Stats {
    /// Доля всего процессора, %.
    pub cpu: f32,
    pub ram_mb: f32,
    /// Загрузка видеокарты: 3D/захват и видеокодер, %.
    pub gpu_3d: f32,
    pub gpu_enc: f32,
    pub gpu_ok: bool,
}

static CURRENT: Mutex<Option<Stats>> = Mutex::new(None);

pub fn get() -> Option<Stats> {
    *CURRENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn start() {
    std::thread::spawn(|| {
        let mut gpu = GpuCounters::new();
        let mut prev: HashMap<u32, u64> = HashMap::new();
        let mut last = Instant::now();
        let ncpu = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            // Окно скрыто — счётчики никто не видит, не опрашиваем.
            if !crate::status::ui_visible() {
                prev.clear();
                last = Instant::now();
                continue;
            }
            let mut pids = vec![std::process::id()];
            pids.extend(crate::recorder::ffmpeg_pids());

            let dt = last.elapsed().as_secs_f64();
            last = Instant::now();
            let (mut cpu, mut ram) = (0.0f64, 0u64);
            let mut now_times = HashMap::new();
            for &pid in &pids {
                if let Some((t, ws)) = proc_info(pid) {
                    if let Some(p) = prev.get(&pid) {
                        cpu += t.saturating_sub(*p) as f64 / 1e7 / dt / ncpu * 100.0;
                    }
                    now_times.insert(pid, t);
                    ram += ws;
                }
            }
            prev = now_times;
            let (g3d, genc, ok) = gpu.as_mut().map_or((0.0, 0.0, false), |g| g.sample(&pids));
            *CURRENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Stats {
                cpu: cpu as f32,
                ram_mb: ram as f32 / 1_048_576.0,
                gpu_3d: g3d,
                gpu_enc: genc,
                gpu_ok: ok,
            });
        }
    });
}

/// Процессорное время (в 100-нс) и рабочий набор памяти процесса.
fn proc_info(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        let t = (GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0).then(|| ft(k) + ft(u));
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ws = if K32GetProcessMemoryInfo(h, &mut m, m.cb) != 0 { m.WorkingSetSize as u64 } else { 0 };
        CloseHandle(h);
        t.map(|t| (t, ws))
    }
}

/// Счётчики «GPU Engine(*)\Utilization Percentage» — те же, что в Диспетчере задач.
struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

// Дескрипторы PDH используются только в потоке статистики.
unsafe impl Send for GpuCounters {}

impl GpuCounters {
    fn new() -> Option<Self> {
        unsafe {
            let mut query: PDH_HQUERY = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage".encode_utf16().chain(Some(0)).collect();
            let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query); // первый замер — точка отсчёта
            Some(Self { query, counter })
        }
    }

    /// (3D/захват %, видеокодер %) для наших процессов.
    fn sample(&mut self, pids: &[u32]) -> (f32, f32, bool) {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (0.0, 0.0, false);
            }
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
            if size == 0 {
                return (0.0, 0.0, true);
            }
            // Буфер выровнен под структуры (u64).
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return (0.0, 0.0, false);
            }
            let tags: Vec<String> = pids.iter().map(|p| format!("pid_{p}_")).collect();
            // Загрузка по движкам: сумма по нашим процессам, берём самый занятый движок.
            let mut by_engine: HashMap<String, f64> = HashMap::new();
            for i in 0..count as usize {
                let it = &*items.add(i);
                let name = pwstr(it.szName);
                if !tags.iter().any(|t| name.starts_with(t.as_str())) {
                    continue;
                }
                let v = it.FmtValue.Anonymous.doubleValue;
                // «pid_1234_luid_…_phys_0_eng_3_engtype_VideoEncode» → «luid_…_eng_3_engtype_…»
                let engine = name.splitn(3, '_').nth(2).and_then(|r| r.split_once('_')).map_or(name.clone(), |(_, e)| e.to_string());
                *by_engine.entry(engine).or_default() += v;
            }
            let max_of = |kind: &str| {
                by_engine.iter().filter(|(k, _)| k.ends_with(kind)).map(|(_, v)| *v).fold(0.0, f64::max).min(100.0) as f32
            };
            (max_of("engtype_3D"), max_of("engtype_VideoEncode"), true)
        }
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

unsafe fn pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}
