// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Сборка: из assets/vibereplay.png делаем
//! * app.ico (16…256 px) — иконка самого exe в Проводнике и на панели задач;
//! * icon32.rgba / icon256.rgba — готовые пиксели для трея и окна
//!   (чтобы не масштабировать картинку при каждом запуске).

use std::path::PathBuf;

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::FilterType;
use image::ExtendedColorType;

const SRC: &str = "assets/vibereplay.png";

fn main() {
    println!("cargo:rerun-if-changed={SRC}");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let img = image::open(SRC).expect("не открыть assets/vibereplay.png").to_rgba8();
    let resize = |s: u32| image::imageops::resize(&img, s, s, FilterType::Lanczos3);

    for s in [32u32, 256] {
        std::fs::write(out.join(format!("icon{s}.rgba")), resize(s).as_raw()).unwrap();
    }

    let frames: Vec<IcoFrame> = [16u32, 20, 24, 32, 40, 48, 64, 128, 256]
        .iter()
        .map(|&s| IcoFrame::as_png(resize(s).as_raw(), s, s, ExtendedColorType::Rgba8).unwrap())
        .collect();
    let ico = out.join("app.ico");
    IcoEncoder::new(std::fs::File::create(&ico).unwrap()).encode_images(&frames).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico.to_str().unwrap());
        res.set("FileDescription", "VibeReplay — запись повторов");
        res.set("ProductName", "VibeReplay");
        res.compile().expect("не удалось встроить иконку (нужен rc.exe из Windows SDK)");
    }
}
