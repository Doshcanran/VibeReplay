// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Автозапуск вместе с Windows: значение в HKCU\...\Run.
//! При автозапуске программа стартует с ключом --tray (сразу в трее).

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use anyhow::{bail, Result};

use crate::recorder::CREATE_NO_WINDOW;

const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "VibeReplay";
/// Имя значения из версий до переименования — удаляем при изменении.
const OLD_NAME: &str = "Replay";
pub const TRAY_ARG: &str = "--tray";

pub(crate) fn reg(args: &[&str]) -> Result<bool> {
    let st = Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(st.success())
}

pub fn is_enabled() -> bool {
    reg(&["query", KEY, "/v", NAME]).unwrap_or(false)
}

pub fn set(on: bool) -> Result<()> {
    let _ = reg(&["delete", KEY, "/v", OLD_NAME, "/f"]);
    let ok = if on {
        let exe = std::env::current_exe()?;
        let cmd = format!("\"{}\" {TRAY_ARG}", exe.display());
        reg(&["add", KEY, "/v", NAME, "/t", "REG_SZ", "/d", &cmd, "/f"])?
    } else {
        reg(&["delete", KEY, "/v", NAME, "/f"])?
    };
    if !ok {
        bail!(crate::i18n::t("reg.exe вернул ошибку", "reg.exe returned an error"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Пишет в реестр, поэтому запускается только явно: cargo test -- --ignored
    #[test]
    #[ignore]
    fn roundtrip() {
        super::set(true).unwrap();
        assert!(super::is_enabled());
        let out = std::process::Command::new("reg")
            .args(["query", super::KEY, "/v", super::NAME])
            .output()
            .unwrap();
        println!("{}", String::from_utf8_lossy(&out.stdout));
        super::set(false).unwrap();
        assert!(!super::is_enabled());
    }
}
