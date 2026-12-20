// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Что можно записывать: мониторы и окна приложений/игр (WinAPI).

use std::ffi::c_void;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONULL,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE,
    GW_OWNER, WS_EX_TOOLWINDOW,
};

const MONITORINFOF_PRIMARY: u32 = 1;

#[derive(Clone, Debug)]
pub struct Monitor {
    pub handle: u64,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    x: i32,
}

impl Monitor {
    /// «1 · 3440×1440 (основной)»
    pub fn label(&self, idx: usize) -> String {
        format!(
            "{} · {}×{}{}",
            idx + 1,
            self.width,
            self.height,
            if self.primary { crate::i18n::t(" (основной)", " (primary)") } else { "" }
        )
    }
}

/// Мониторы: сначала основной, затем слева направо.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = unsafe { &mut *(data as *mut Vec<Monitor>) };
        let mut mi: MONITORINFOEXW = unsafe { std::mem::zeroed() };
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO) } != 0 {
            let r = mi.monitorInfo.rcMonitor;
            list.push(Monitor {
                handle: h as u64,
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
                primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                x: r.left,
            });
        }
        1
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(cb), &mut list as *mut _ as LPARAM);
    }
    list.sort_by_key(|m| (!m.primary, m.x));
    list
}

/// Монитор по номеру из списка (если такого нет — основной).
pub fn monitor(idx: u32) -> Option<Monitor> {
    let list = monitors();
    list.get(idx as usize).or(list.first()).cloned()
}

#[derive(Clone, Debug)]
pub struct Window {
    pub hwnd: u64,
    pub title: String,
    /// Имя exe, например «cs2.exe».
    pub exe: String,
    pub area: u64,
}

fn exe_of(hwnd: HWND) -> Option<(u32, String)> {
    let (pid, path) = exe_path_of(hwnd)?;
    Some((pid, path.rsplit('\\').next().unwrap_or(&path).to_string()))
}

/// PID и полный путь exe процесса, которому принадлежит окно.
pub fn exe_path_of(hwnd: HWND) -> Option<(u32, String)> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return None;
    }
    Some((pid, String::from_utf16_lossy(&buf[..len as usize])))
}

/// Обычные окна приложений: видимые, с заголовком, не служебные и не наши.
pub fn windows() -> Vec<Window> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let list = unsafe { &mut *(data as *mut Vec<Window>) };
        unsafe {
            if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }
            if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
                return 1;
            }
            // «Спрятанные» окна UWP и других рабочих столов.
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, &mut cloaked as *mut _ as *mut c_void, 4);
            if cloaked != 0 {
                return 1;
            }
            // Свои окна отсеиваем ДО запроса заголовка: для окон своего процесса
            // GetWindowText шлёт сообщение в поток интерфейса и может ждать его.
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == std::process::id() {
                return 1;
            }
            let n = GetWindowTextLengthW(hwnd);
            if n == 0 {
                return 1;
            }
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            let title = String::from_utf16_lossy(&buf[..got as usize]);
            let Some((_, exe)) = exe_of(hwnd) else { return 1 };
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut r);
            let area = ((r.right - r.left).max(0) as u64) * ((r.bottom - r.top).max(0) as u64);
            list.push(Window { hwnd: hwnd as u64, title, exe, area });
        }
        1
    }
    let mut list: Vec<Window> = Vec::new();
    unsafe { EnumWindows(Some(cb), &mut list as *mut _ as LPARAM) };
    list
}

/// Ищет записываемое окно: сначала точное совпадение exe + заголовок,
/// иначе самое большое окно того же exe (заголовки у игр часто меняются).
pub fn find_window(exe: &str, title: &str) -> Option<Window> {
    if exe.is_empty() {
        return None;
    }
    let same_exe: Vec<Window> = windows().into_iter().filter(|w| w.exe.eq_ignore_ascii_case(exe)).collect();
    same_exe
        .iter()
        .find(|w| w.title == title)
        .or_else(|| same_exe.iter().max_by_key(|w| w.area))
        .cloned()
}

/// Если окно развёрнуто на весь свой монитор (полноэкранная игра) — этот
/// монитор и его номер в списке. Захват монитора, в отличие от захвата окна,
/// берёт и эксклюзивный полноэкранный режим.
pub fn fullscreen_monitor(hwnd: u64) -> Option<(u64, usize)> {
    let h = hwnd as HWND;
    unsafe {
        if IsIconic(h) != 0 || IsWindowVisible(h) == 0 {
            return None;
        }
        let mut wr: RECT = std::mem::zeroed();
        if GetWindowRect(h, &mut wr) == 0 {
            return None;
        }
        let hm = MonitorFromWindow(h, MONITOR_DEFAULTTONULL);
        if hm.is_null() {
            return None;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hm, &mut mi) == 0 {
            return None;
        }
        let r = mi.rcMonitor;
        let covers = wr.left <= r.left && wr.top <= r.top && wr.right >= r.right && wr.bottom >= r.bottom;
        if !covers {
            return None;
        }
        let idx = monitors().iter().position(|m| m.handle == hm as u64).unwrap_or(0);
        Some((hm as u64, idx))
    }
}

/// Монитор, на котором окно (HMONITOR).
pub fn monitor_of_window(hwnd: u64) -> u64 {
    use windows_sys::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY;
    unsafe { MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTOPRIMARY) as u64 }
}

pub fn window_alive(hwnd: u64) -> bool {
    unsafe { IsWindow(hwnd as HWND) != 0 }
}

/// Процессы: (PID, PID родителя, имя exe).
pub fn processes() -> Vec<(u32, u32, String)> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

/// Главный процесс приложения по имени exe (тот, чей родитель — другое
/// приложение). Звук его дочерних процессов захватывается вместе с ним.
pub fn root_pid(exe: &str, procs: &[(u32, u32, String)]) -> Option<u32> {
    let same: Vec<&(u32, u32, String)> = procs.iter().filter(|p| p.2.eq_ignore_ascii_case(exe)).collect();
    same.iter()
        .find(|p| !same.iter().any(|q| q.0 == p.1))
        .or(same.first())
        .map(|p| p.0)
}

/// Снимок мониторов (с флагом HDR) и окон — обновляется в фоне раз в 2 с,
/// пока окно программы видно. Окно только читает его (без WinAPI/DXGI в UI).
#[derive(Clone, Default)]
pub struct Snapshot {
    pub monitors: Vec<Monitor>,
    pub hdr: Vec<bool>,
    pub windows: Vec<Window>,
}

static SNAP: std::sync::Mutex<Option<Snapshot>> = std::sync::Mutex::new(None);

fn take_snapshot() -> Snapshot {
    let monitors = monitors();
    let hdr = monitors.iter().map(|m| crate::gpu::is_hdr_monitor(m.handle)).collect();
    Snapshot { monitors, hdr, windows: windows() }
}

pub fn snapshot() -> Snapshot {
    let mut g = SNAP.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.is_none() {
        // Первый раз — сразу (дальше обновляет фон).
        *g = Some(take_snapshot());
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if crate::status::ui_visible() {
                let s = take_snapshot();
                *SNAP.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(s);
            }
        });
    }
    g.clone().unwrap_or_default()
}
