// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Раскладка звука: источники (система, микрофон, приложения), что входит
//! в микс и какие дорожки попадают в файл.

use super::*;

/// Источник звука.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Src {
    System,
    Mic,
    App(usize),
}

impl Src {
    pub(crate) fn title(&self, s: &Settings) -> String {
        match self {
            Src::System => t("Звук системы", "System audio").into(),
            Src::Mic => t("Микрофон", "Microphone").into(),
            Src::App(i) => s.app_tracks[*i].exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string(),
        }
    }
}

/// Дорожка в файле: микс или отдельный источник.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Track {
    Mix,
    Src(usize),
}

/// Раскладка звука: источники, кто входит в микс, какие дорожки в файле.
pub(crate) struct Layout {
    pub sources: Vec<Src>,
    pub mix: Vec<usize>,
    pub tracks: Vec<Track>,
}

pub(crate) fn audio_layout(s: &Settings) -> Layout {
    let mut sources = Vec::new();
    if s.system_audio {
        sources.push(Src::System);
    }
    if s.mic {
        sources.push(Src::Mic);
    }
    for i in 0..s.app_tracks.len() {
        sources.push(Src::App(i));
    }
    if sources.len() == 1 {
        return Layout { sources, mix: vec![], tracks: vec![Track::Src(0)] };
    }
    // В микс: система и микрофон; приложение — если его нет в звуке системы
    // (исключено из него или звук системы выключен).
    let mix: Vec<usize> = sources
        .iter()
        .enumerate()
        .filter(|(_, src)| match src {
            Src::System | Src::Mic => true,
            Src::App(i) => s.app_tracks[*i].exclude || !s.system_audio,
        })
        .map(|(i, _)| i)
        .collect();
    let mut tracks = Vec::new();
    if !sources.is_empty() {
        tracks.push(Track::Mix);
    }
    for (i, src) in sources.iter().enumerate() {
        let separate = match src {
            Src::System | Src::Mic => s.separate_tracks,
            Src::App(_) => true, // приложения — всегда своей дорожкой
        };
        if separate {
            tracks.push(Track::Src(i));
        }
    }
    Layout { sources, mix, tracks }
}

/// Названия звуковых дорожек для настроек и метаданных файла.
pub fn track_titles(s: &Settings) -> Vec<String> {
    let lay = audio_layout(s);
    lay.tracks
        .iter()
        .map(|tr| match tr {
            Track::Mix => t("Микс", "Mix").to_string(),
            Track::Src(i) => lay.sources[*i].title(s),
        })
        .collect()
}
