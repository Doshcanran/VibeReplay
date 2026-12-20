// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Оверлей поверх игры: маленькая плашка «Повтор сохранён» на ~3 секунды.
//!
//! Это отдельное окно Windows: поверх всех, полупрозрачное, клики проходят
//! сквозь него, фокус у игры не забирает. Видно поверх оконных игр и игр
//! в режиме «без рамки»; в эксклюзивном полноэкранном режиме Windows не
//! показывает поверх игры чужие окна — там остаётся уведомление/звук.

use std::cell::RefCell;
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "VibeReplayOverlay";
const SHOW_MS: u32 = 2800;

thread_local! {
    /// Что рисовать: заголовок, подпись, ошибка ли.
    static TEXT: RefCell<(Vec<u16>, Vec<u16>, bool)> = RefCell::new((Vec::new(), Vec::new(), false));
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Показывает плашку в правом верхнем углу монитора, где активное окно.
pub fn show(title: String, subtitle: String, error: bool) {
    std::thread::spawn(move || unsafe { run(&title, &subtitle, error) });
}

unsafe fn run(title: &str, subtitle: &str, error: bool) {
    static REGISTER: Once = Once::new();
    let class = wide(CLASS);
    REGISTER.call_once(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: class.as_ptr(),
            hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
            ..unsafe { std::mem::zeroed() }
        };
        unsafe { RegisterClassW(&wc) };
    });
    TEXT.with(|t| *t.borrow_mut() = (title.encode_utf16().collect(), subtitle.encode_utf16().collect(), error));

    // Монитор, где сейчас игра (активное окно).
    let mon = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) };
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    unsafe { GetMonitorInfoW(mon, &mut mi) };
    let r = mi.rcMonitor;
    // Масштаб по высоте экрана (1080p = 1.0).
    let scale = ((r.bottom - r.top) as f32 / 1080.0).clamp(1.0, 2.5);
    let (w, h) = ((340.0 * scale) as i32, (72.0 * scale) as i32);
    let margin = (24.0 * scale) as i32;

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            wide("VibeReplay overlay").as_ptr(),
            WS_POPUP,
            r.right - w - margin,
            r.top + margin,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return;
    }
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (scale * 100.0) as isize);
        SetLayeredWindowAttributes(hwnd, 0, 238, LWA_ALPHA);
        let radius = (18.0 * scale) as i32;
        SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius), 1);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        SetTimer(hwnd, 1, SHOW_MS, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_PAINT => {
            unsafe { paint(hwnd) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe fn paint(hwnd: HWND) {
    let scale = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as f32 / 100.0;
    let px = |v: f32| (v * scale) as i32;
    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
    let dc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut rc) };

    TEXT.with(|t| unsafe {
        let (title, sub, error) = &*t.borrow();
        // Фон — как карточки в окне программы.
        let bg = CreateSolidBrush(rgb(0x22, 0x25, 0x2D));
        FillRect(dc, &rc, bg);
        DeleteObject(bg as _);

        // Ромб-логотип (фиолетовый) или оранжевый при ошибке.
        let color = if *error { rgb(0xF5, 0x9E, 0x0B) } else { rgb(0x8B, 0x5C, 0xF6) };
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_NULL, 0, 0);
        let old_b = SelectObject(dc, brush as _);
        let old_p = SelectObject(dc, pen as _);
        let (cx, cy, d) = (px(36.0), (rc.bottom / 2), px(13.0));
        let pts = [
            windows_sys::Win32::Foundation::POINT { x: cx, y: cy - d },
            windows_sys::Win32::Foundation::POINT { x: cx + d, y: cy },
            windows_sys::Win32::Foundation::POINT { x: cx, y: cy + d },
            windows_sys::Win32::Foundation::POINT { x: cx - d, y: cy },
        ];
        Polygon(dc, pts.as_ptr(), 4);
        SelectObject(dc, old_b);
        SelectObject(dc, old_p);
        DeleteObject(brush as _);
        DeleteObject(pen as _);

        SetBkMode(dc, TRANSPARENT as _);
        let font = |size: f32, weight: i32| {
            CreateFontW(
                -px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as _, OUT_DEFAULT_PRECIS as _,
                CLIP_DEFAULT_PRECIS as _, CLEARTYPE_QUALITY as _, (DEFAULT_PITCH | FF_SWISS) as _,
                wide("Segoe UI").as_ptr(),
            )
        };
        let f_title = font(19.0, 600);
        let f_sub = font(14.0, 400);
        let left = px(64.0);

        let old_f = SelectObject(dc, f_title as _);
        SetTextColor(dc, rgb(0xEE, 0xEF, 0xF3));
        let mut r1 = RECT { left, top: px(13.0), right: rc.right - px(12.0), bottom: px(40.0) };
        DrawTextW(dc, title.as_ptr(), title.len() as i32, &mut r1, DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);

        SelectObject(dc, f_sub as _);
        SetTextColor(dc, rgb(0x9A, 0x9F, 0xAC));
        let mut r2 = RECT { left, top: px(40.0), right: rc.right - px(12.0), bottom: rc.bottom - px(6.0) };
        DrawTextW(dc, sub.as_ptr(), sub.len() as i32, &mut r2, DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);

        SelectObject(dc, old_f);
        DeleteObject(f_title as _);
        DeleteObject(f_sub as _);
    });
    unsafe { EndPaint(hwnd, &ps) };
}
