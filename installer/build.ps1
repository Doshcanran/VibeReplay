# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Собирает установщик: installer\out\VibeReplay-Setup-<версия>.exe
#   powershell -ExecutionPolicy Bypass -File installer\build.ps1 [-FfmpegDir C:\ffbuild\out] [-FfmpegSrc C:\ffbuild\ffmpeg-9.1]
# Нужны: Rust, Inno Setup 6 (winget install JRSoftware.InnoSetup) и урезанный
# ffmpeg из tools\ffmpeg\build.sh (ffmpeg.exe + ffprobe.exe).
param(
    [string]$FfmpegDir = 'C:\ffbuild\out',
    [string]$FfmpegSrc = 'C:\ffbuild\ffmpeg-9.1'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
cargo build --release
if ($LASTEXITCODE) { throw 'cargo build failed' }
# CARGO_TARGET_DIR — собрать в отдельную папку (например, пока запущена
# программа из target\release и её exe занят).
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }

$stage = Join-Path $PSScriptRoot 'out\stage'
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$stage\licenses" | Out-Null

Copy-Item (Join-Path $target 'release\vibereplay.exe') $stage
foreach ($f in 'ffmpeg.exe', 'ffprobe.exe') { Copy-Item (Join-Path $FfmpegDir $f) $stage }
# Иконка, которую build.rs собрал для exe (берём самую свежую).
Get-ChildItem (Join-Path $target 'release\build') -Recurse -Filter app.ico | Sort-Object LastWriteTime -Descending |
    Select-Object -First 1 | Copy-Item -Destination "$stage\app.ico"
Copy-Item LICENSE "$stage\LICENSE.txt"
Copy-Item (Join-Path $FfmpegSrc 'COPYING.GPLv3') "$stage\licenses\ffmpeg-COPYING.GPLv3.txt"

# Сведения об исходниках ffmpeg (требование GPL при раздаче сборки).
$ffver = (& (Join-Path $FfmpegDir 'ffmpeg.exe') -hide_banner -version | Select-Object -First 1)
$ffcfg = (& (Join-Path $FfmpegDir 'ffmpeg.exe') -hide_banner -version | Select-String '^configuration:').Line
@"
VibeReplay comes with a trimmed build of FFmpeg (ffmpeg.exe, ffprobe.exe).
FFmpeg is licensed under the GNU GPL version 3 (see ffmpeg-COPYING.GPLv3.txt),
because it is built with libx264 and libx265.

$ffver
$ffcfg

Source code: https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz
Build script: https://github.com/Doshcanran/vibereplay/blob/main/tools/ffmpeg/build.sh
x264: https://code.videolan.org/videolan/x264 · x265: https://bitbucket.org/multicoreware/x265_git
"@ | Out-File -Encoding utf8 "$stage\licenses\FFMPEG-SOURCE.txt"

$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 не найден: winget install JRSoftware.InnoSetup' }
& $iscc /Qp "/DAppVersion=$version" (Join-Path $PSScriptRoot 'vibereplay.iss')
if ($LASTEXITCODE) { throw 'ISCC failed' }
Get-Item (Join-Path $PSScriptRoot "out\VibeReplay-Setup-$version.exe")
