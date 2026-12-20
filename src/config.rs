// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Настройки программы, хранятся в %APPDATA%\VibeReplay\settings.json.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Отдельная звуковая дорожка приложения (например, Discord).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct AppTrack {
    /// Имя exe, например «Discord.exe».
    pub exe: String,
    pub volume: f32,
    /// Убрать это приложение из дорожки «Звук системы» (можно только одно).
    pub exclude: bool,
}

impl Default for AppTrack {
    fn default() -> Self {
        Self { exe: String::new(), volume: 1.0, exclude: false }
    }
}

/// Профиль: имя и сохранённые настройки записи (часть полей Settings).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub data: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// Сколько последних секунд сохранять.
    pub seconds: u32,
    /// Показывать длину повтора в минутах (до 60), а не в секундах.
    pub length_minutes: bool,
    pub fps: u32,
    /// Битрейт видео, Мбит/с.
    pub bitrate: u32,
    /// "h264" или "hevc".
    pub codec: String,
    /// Кодировщик: "auto", "nvenc", "amf", "qsv", "cpu".
    pub encoder: String,
    /// Высота кадра (720, 1080, 1440, 2160); 0 — как у источника.
    pub resolution: u32,
    /// Номер монитора в списке (0 — основной).
    pub monitor: u32,
    /// Записывать окно приложения/игры вместо монитора.
    pub capture_window: bool,
    /// Какое окно: имя exe и последний заголовок.
    pub window_exe: String,
    pub window_title: String,
    /// Какой монитор писать, пока выбранного окна нет (закрыто/не запущено).
    pub fallback_monitor: u32,
    /// Отдельные звуковые дорожки: микс + система + микрофон.
    pub separate_tracks: bool,
    pub hotkey: String,
    pub out_dir: PathBuf,
    /// Где держать кольцевой буфер; пусто — временная папка Windows.
    pub buffer_dir: PathBuf,

    pub system_audio: bool,
    pub system_volume: f32,
    pub mic: bool,
    /// Имя микрофона; пусто — устройство по умолчанию.
    pub mic_device: String,
    pub mic_volume: f32,

    /// Показывать уведомления Windows (сохранение, ошибки).
    pub notifications: bool,
    /// Начинать запись сразу при запуске программы.
    pub record_on_start: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub ffmpeg: String,
    /// Автоочистка папки повторов: "off", "count" (последние N), "size" (не больше N ГБ).
    pub cleanup: String,
    pub cleanup_count: u32,
    pub cleanup_gb: u32,
    /// Язык интерфейса: "auto", "ru", "en".
    pub language: String,
    /// Раскладывать повторы по папкам игр: Replays\cs2\…
    pub game_folders: bool,
    /// Имя игры в названии файла: VibeReplay_cs2_<дата>.mp4
    pub game_in_name: bool,
    /// Надпись «Повтор сохранён» поверх игры.
    pub overlay: bool,
    /// Папка для ручных записей; пусто — та же, что для повторов.
    pub manual_dir: PathBuf,
    /// Горячая клавиша ручной записи (старт/стоп).
    pub record_hotkey: String,
    /// 10-битное видео (HEVC Main10); на HDR-мониторе — с HDR-метками.
    pub ten_bit: bool,
    /// «Нажми, чтобы говорить»: микрофон пишется только пока зажата клавиша.
    pub ptt: bool,
    /// Клавиша PTT: буква/F-клавиша или mouse4 / mouse5 / mouse3.
    pub ptt_key: String,
    /// Шумоподавление микрофона.
    pub noise_suppression: bool,
    /// Отдельные дорожки приложений.
    pub app_tracks: Vec<AppTrack>,
    /// Живой предпросмотр того, что пишется (маленькая картинка в окне).
    pub preview: bool,
    /// Профили настроек и активный профиль.
    pub profiles: Vec<Profile>,
    pub active_profile: String,
    /// Последняя открытая вкладка окна (не считается изменением настроек).
    pub ui_tab: u8,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
        Self {
            seconds: 60,
            length_minutes: false,
            fps: 60,
            bitrate: 20,
            codec: "h264".into(),
            encoder: "auto".into(),
            resolution: 0,
            monitor: 0,
            capture_window: false,
            window_exe: String::new(),
            window_title: String::new(),
            fallback_monitor: 0,
            separate_tracks: false,
            hotkey: "ctrl+alt+f10".into(), // Alt+F10 обычно занят оверлеем NVIDIA
            out_dir: PathBuf::from(home).join("Videos").join("Replays"),
            buffer_dir: PathBuf::new(),
            system_audio: true,
            system_volume: 1.0,
            mic: false,
            mic_device: String::new(),
            mic_volume: 1.0,
            notifications: true,
            record_on_start: false,
            start_minimized: false,
            close_to_tray: true,
            ffmpeg: "ffmpeg".into(),
            cleanup: "off".into(),
            cleanup_count: 50,
            cleanup_gb: 20,
            language: "auto".into(),
            game_folders: true,
            game_in_name: true,
            overlay: true,
            manual_dir: PathBuf::new(),
            record_hotkey: "ctrl+alt+f9".into(),
            ten_bit: false,
            ptt: false,
            ptt_key: "mouse4".into(),
            noise_suppression: false,
            app_tracks: Vec::new(),
            preview: true,
            profiles: Vec::new(),
            active_profile: String::new(),
            ui_tab: 0,
        }
    }
}

fn path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("VibeReplay").join("settings.json")
}

/// Путь настроек до переименования (папка «replay»).
fn old_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("replay").join("settings.json")
}

pub fn load() -> Settings {
    let p = if path().exists() { path() } else { old_path() };
    let mut s: Settings = std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    s.normalize();
    s
}

impl Settings {
    /// Куда сохраняются ручные записи.
    pub fn manual_dir(&self) -> &std::path::Path {
        if self.manual_dir.as_os_str().is_empty() { &self.out_dir } else { &self.manual_dir }
    }

    /// Нужно ли перезапускать запись, чтобы применить `other` (буфер при этом
    /// очищается). Остальное — горячая клавиша, папка повторов, автоочистка,
    /// уведомления, длина — применяется на лету.
    pub fn needs_restart(&self, other: &Settings) -> bool {
        let mut a = other.clone();
        a.hotkey = self.hotkey.clone();
        a.out_dir = self.out_dir.clone();
        a.seconds = self.seconds;
        a.length_minutes = self.length_minutes;
        a.notifications = self.notifications;
        a.record_on_start = self.record_on_start;
        a.start_minimized = self.start_minimized;
        a.close_to_tray = self.close_to_tray;
        a.cleanup = self.cleanup.clone();
        a.cleanup_count = self.cleanup_count;
        a.cleanup_gb = self.cleanup_gb;
        a.ui_tab = self.ui_tab;
        a.language = self.language.clone();
        a.game_folders = self.game_folders;
        a.game_in_name = self.game_in_name;
        a.overlay = self.overlay;
        a.record_hotkey = self.record_hotkey.clone();
        a.manual_dir = self.manual_dir.clone();
        a.profiles = self.profiles.clone();
        a.active_profile = self.active_profile.clone();
        a.ptt = self.ptt;
        a.ptt_key = self.ptt_key.clone();
        a != *self
    }

    /// Отличаются ли настройки чем-то, кроме открытой вкладки.
    pub fn differs(&self, other: &Settings) -> bool {
        let mut a = self.clone();
        a.ui_tab = other.ui_tab;
        a != *other
    }

    /// Приводит длину повтора к диапазонам ползунков (10–300 с или 1–60 мин),
    /// иначе ползунок сам поправит значение и настройки «изменятся» на ровном месте.
    pub fn normalize(&mut self) {
        if self.seconds > 300 {
            self.length_minutes = true;
        }
        self.seconds = if self.length_minutes {
            self.seconds.div_ceil(60).clamp(1, 60) * 60
        } else {
            self.seconds.clamp(10, 300)
        };
    }
}

pub fn save(s: &Settings) -> anyhow::Result<()> {
    let p = path();
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(p, serde_json::to_string_pretty(s)?)?;
    Ok(())
}

/// Находит ffmpeg.exe: явный путь из настроек, рядом с программой, в PATH
/// или там, куда его кладёт winget (PATH у уже запущенных процессов может
/// не содержать свежеустановленный ffmpeg).
pub fn resolve_ffmpeg(setting: &str) -> String {
    if setting != "ffmpeg" && !setting.is_empty() {
        return setting.to_string();
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        candidates.push(exe.with_file_name("ffmpeg.exe"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join("ffmpeg.exe")));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let wg = PathBuf::from(local).join("Microsoft").join("WinGet");
        candidates.push(wg.join("Links").join("ffmpeg.exe"));
        // Packages\Gyan.FFmpeg_*\ffmpeg-*\bin\ffmpeg.exe
        if let Ok(pk) = std::fs::read_dir(wg.join("Packages")) {
            for p in pk.flatten().filter(|e| e.file_name().to_string_lossy().contains("FFmpeg")) {
                if let Ok(sub) = std::fs::read_dir(p.path()) {
                    candidates.extend(sub.flatten().map(|e| e.path().join("bin").join("ffmpeg.exe")));
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ffmpeg".into())
}

/// Текущие применённые настройки — для потоков горячих клавиш.
static CURRENT: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

pub fn set_current(s: &Settings) {
    *CURRENT.lock().unwrap() = Some(s.clone());
}

pub fn current() -> Settings {
    CURRENT.lock().unwrap().clone().unwrap_or_default()
}

/// Счётчик изменений настроек «снаружи» окна (профиль из трея): окно
/// перечитывает настройки, когда он меняется.
static EXTERNAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn bump_external() {
    EXTERNAL.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

pub fn external_gen() -> u64 {
    EXTERNAL.load(std::sync::atomic::Ordering::SeqCst)
}
