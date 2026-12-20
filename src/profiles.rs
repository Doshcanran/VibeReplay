// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Профили настроек записи: «Турнир 1440p/120», «Экономный» и свои.
//!
//! Профиль хранит только то, что относится к записи (источник, качество,
//! звук системы, дорожки приложений, предпросмотр). Микрофон (включён ли,
//! устройство, громкость, шумоподавление), горячие клавиши, папки, язык и
//! прочие личные настройки от профиля не зависят: раньше встроенные профили
//! с выключенным микрофоном сбрасывали его при каждом переключении.

use serde_json::{Map, Value};

use crate::config::{self, Profile, Settings};
use crate::i18n::t;
use crate::{recorder, status, tf};

/// Поля Settings, которые входят в профиль.
const KEYS: &[&str] = &[
    "seconds", "length_minutes", "fps", "bitrate", "codec", "encoder", "resolution", "ten_bit",
    "capture_window", "window_exe", "window_title", "monitor", "fallback_monitor",
    "system_audio", "system_volume", "separate_tracks", "app_tracks", "preview", "low_memory",
    "chroma444",
];

/// Снимок настроек записи.
pub fn snapshot(s: &Settings) -> Map<String, Value> {
    let Ok(Value::Object(all)) = serde_json::to_value(s) else { return Map::new() };
    all.into_iter().filter(|(k, _)| KEYS.contains(&k.as_str())).collect()
}

/// Накладывает профиль на настройки (остальные поля не трогает).
pub fn apply_to(s: &mut Settings, data: &Map<String, Value>) {
    let Ok(Value::Object(mut all)) = serde_json::to_value(&*s) else { return };
    for (k, v) in data {
        if KEYS.contains(&k.as_str()) {
            all.insert(k.clone(), v.clone());
        }
    }
    if let Ok(mut new) = serde_json::from_value::<Settings>(Value::Object(all)) {
        new.normalize();
        *s = new;
    }
}

/// Совпадают ли настройки с профилем (то есть профиль не изменён).
pub fn matches(s: &Settings, p: &Profile) -> bool {
    let now = snapshot(s);
    // Поля, которых в профиле больше нет (микрофон в старых профилях), не считаем.
    p.data.iter().filter(|(k, _)| KEYS.contains(&k.as_str())).all(|(k, v)| now.get(k) == Some(v))
}

/// Готовые профили для первого запуска.
pub fn defaults(base: &Settings) -> Vec<Profile> {
    let make = |name: &str, res: u32, fps: u32, br: u32, codec: &str| {
        let mut s = base.clone();
        s.resolution = res;
        s.fps = fps;
        s.bitrate = br;
        s.codec = codec.into();
        Profile { name: name.into(), data: snapshot(&s) }
    };
    vec![
        make(t("Турнир 1440p/120", "Tournament 1440p/120"), 1440, 120, 50, "hevc"),
        make(t("Стандарт", "Standard"), 1080, 60, 15, "h264"),
        make(t("Экономный", "Economy"), 720, 30, 6, "h264"),
    ]
}

/// Включает профиль по имени: из окна или из трея (окно может быть скрыто).
/// Если запись идёт и профиль меняет её параметры — она перезапускается.
pub fn activate(name: &str) {
    let mut s = config::current();
    let Some(p) = s.profiles.iter().find(|p| p.name == name).cloned() else { return };
    let old = s.clone();
    apply_to(&mut s, &p.data);
    s.active_profile = p.name.clone();
    if let Err(e) = config::save(&s) {
        status::log(tf!("Не удалось сохранить настройки: {e:#}", "Failed to save settings: {e:#}"));
    }
    config::set_current(&s);
    config::bump_external();
    if old.needs_restart(&s) && recorder::state() == recorder::State::Recording {
        if let Err(e) = recorder::start(&s) {
            status::log(tf!("Не удалось начать запись: {e:#}", "Failed to start recording: {e:#}"));
        }
    } else {
        recorder::update_live(&s);
    }
    status::log(tf!("Профиль: {}", "Profile: {}", p.name));
    if let Some(c) = status::ctx() {
        c.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_apply_matches() {
        let base = Settings::default();
        let profs = defaults(&base);
        let tour = &profs[0];
        let mut s = base.clone();
        s.hotkey = "ctrl+f1".into(); // не входит в профиль — не должно меняться
        assert!(!matches(&s, tour));
        apply_to(&mut s, &tour.data);
        assert_eq!((s.resolution, s.fps, s.bitrate, s.codec.as_str()), (1440, 120, 50, "hevc"));
        assert_eq!(s.hotkey, "ctrl+f1");
        assert!(matches(&s, tour));
        s.bitrate = 40;
        assert!(!matches(&s, tour), "изменённые настройки — профиль «изменён»");
    }
}
