// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Видеокарты в системе и выбор аппаратного кодировщика.

use std::sync::OnceLock;

use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6, DXGI_ADAPTER_FLAG_SOFTWARE};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Encoder {
    Nvenc,
    Amf,
    Qsv,
    Cpu,
}

impl Encoder {
    pub fn from_key(k: &str) -> Option<Self> {
        Some(match k {
            "nvenc" => Self::Nvenc,
            "amf" => Self::Amf,
            "qsv" => Self::Qsv,
            "cpu" => Self::Cpu,
            _ => return None,
        })
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Nvenc => "nvenc",
            Self::Amf => "amf",
            Self::Qsv => "qsv",
            Self::Cpu => "cpu",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Nvenc => "NVIDIA NVENC",
            Self::Amf => "AMD AMF",
            Self::Qsv => "Intel Quick Sync",
            Self::Cpu => crate::i18n::t("Процессор (x264)", "CPU (x264)"),
        }
    }

    /// Имя кодировщика ffmpeg для кодека h264/hevc.
    pub fn ffmpeg_name(self, codec: &str) -> String {
        match self {
            Self::Nvenc => format!("{codec}_nvenc"),
            Self::Amf => format!("{codec}_amf"),
            Self::Qsv => format!("{codec}_qsv"),
            Self::Cpu => if codec == "hevc" { "libx265".into() } else { "libx264".into() },
        }
    }
}

pub struct Gpu {
    pub name: String,
    pub vendor: u32,
}

/// Аппаратные видеокарты (без программного «Microsoft Basic Render»).
pub fn gpus() -> &'static [Gpu] {
    static LIST: OnceLock<Vec<Gpu>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut out = Vec::new();
        unsafe {
            let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
            let mut i = 0;
            while let Ok(a) = f.EnumAdapters1(i) {
                i += 1;
                let Ok(d) = a.GetDesc1() else { continue };
                if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
                out.push(Gpu { name: String::from_utf16_lossy(&d.Description[..n]), vendor: d.VendorId });
            }
        }
        out
    })
}

/// Лучший кодировщик для этого компьютера: NVIDIA → AMD → Intel → процессор.
pub fn auto_encoder() -> Encoder {
    let has = |v: u32| gpus().iter().any(|g| g.vendor == v);
    if has(0x10DE) {
        Encoder::Nvenc
    } else if has(0x1002) {
        Encoder::Amf
    } else if has(0x8086) {
        Encoder::Qsv
    } else {
        Encoder::Cpu
    }
}

/// Кодировщик по настройке ("auto" — автоопределение).
pub fn resolve(setting: &str) -> Encoder {
    Encoder::from_key(setting).unwrap_or_else(auto_encoder)
}

/// Включён ли сейчас HDR на мониторе (HMONITOR): цветовое пространство
/// вывода — BT.2020 с кривой PQ (HDR10).
pub fn is_hdr_monitor(hmonitor: u64) -> bool {
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                j += 1;
                let Ok(d) = o.GetDesc() else { continue };
                if d.Monitor.0 as u64 != hmonitor {
                    continue;
                }
                return o
                    .cast::<IDXGIOutput6>()
                    .and_then(|o6| o6.GetDesc1())
                    .is_ok_and(|d1| d1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
            }
        }
        false
    }
}
