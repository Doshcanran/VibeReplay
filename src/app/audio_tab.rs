// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Вкладка «Звук»: система, микрофон, приложения, дорожки, индикаторы.

use super::*;

impl App {
    /// Слушает выбранный микрофон и звук системы только ради индикаторов —
    /// чтобы проверить микрофон, не включая запись.
    pub(super) fn ensure_monitor(&mut self) {
        let dev = self.cfg.mic_device.clone();
        if self.monitor.as_ref().is_some_and(|(d, _)| *d == dev) {
            return;
        }
        self.monitor = None; // закрываем прежний
        let mut streams = Vec::new();
        if let Ok((_, st)) = audio::start_system_ex(false) {
            streams.push(st);
        }
        match audio::start_mic_ex(&dev, false) {
            Ok((_, st)) => {
                streams.push(st);
                self.monitor_err = None;
            }
            Err(e) => self.monitor_err = Some(format!("{e:#}")),
        }
        self.monitor = Some((dev, streams));
    }

    pub(super) fn tab_audio(&mut self, ui: &mut egui::Ui, recording: bool) {
        let live = recording || manual::elapsed().is_some();
        if live {
            self.monitor = None;
        } else {
            self.ensure_monitor();
        }
        let monitoring = self.monitor.is_some();
        // Сглаживание: быстрый подъём, плавный спад.
        for (i, l) in [&audio::SYSTEM_LEVEL, &audio::MIC_LEVEL].into_iter().enumerate() {
            let v = audio::level(l);
            self.levels[i] = if v > self.levels[i] { v } else { self.levels[i] * 0.88 };
        }
        let levels = self.levels;
        let monitor_err = self.monitor_err.clone();
        let applied_sys = self.applied.system_audio;
        let applied_mic = self.applied.mic;
        let ptt_on = self.applied.ptt;
        let ptt_key = self.applied.ptt_key.clone();
        let mics = self.mics.clone();
        let mut capture_ptt = false;
        let c = &mut self.cfg;

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.checkbox(&mut c.system_audio, RichText::new(t("🔊  Звук системы", "🔊  System audio")).color(TEXT).strong());
            meter(ui, levels[0], (live && applied_sys) || monitoring);
            ui.add_enabled_ui(c.system_audio, |ui| {
                Self::row(ui, t("Громкость", "Volume"), |ui| {
                    ui.label(RichText::new(format!("{:.0}%", c.system_volume * 100.0)).color(TEXT));
                    ui.spacing_mut().slider_width = 200.0;
                    ui.add(egui::Slider::new(&mut c.system_volume, 0.0..=2.0).show_value(false));
                });
            });
        });
        ui.add_space(4.0);

        let mut refresh = false;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.mic, RichText::new(t("🎤  Микрофон", "🎤  Microphone")).color(TEXT).strong());
                if ptt_on && applied_mic {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ptt::is_open() {
                            ui.label(RichText::new(t("● говорите", "● talking")).color(GREEN).strong());
                        } else {
                            ui.label(muted(tf!("заглушен · держите {}", "muted · hold {}", pretty_hotkey(&ptt_key))));
                        }
                    });
                }
            });
            meter(ui, levels[1], (live && applied_mic) || monitoring);
            if let Some(e) = &monitor_err {
                ui.label(warn(tf!("⚠ Микрофон не открывается: {e}", "⚠ Can't open the microphone: {e}")));
            } else if monitoring && !c.mic {
                ui.label(muted(t(
                    "Индикатор работает для проверки, но микрофон не записывается — отметьте галочку и нажмите «Применить».",
                    "The meter works for testing, but the mic is not recorded — tick the box and press Apply.",
                )));
            }
            ui.add_enabled_ui(c.mic, |ui| {
                Self::row(ui, t("Устройство", "Device"), |ui| {
                    if ui.button("🔄").on_hover_text(t("Обновить список", "Refresh list")).clicked() {
                        refresh = true;
                    }
                    let shown = if c.mic_device.is_empty() { t("По умолчанию", "Default").to_string() } else { c.mic_device.clone() };
                    egui::ComboBox::from_id_salt("mic").width(220.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.mic_device, String::new(), t("По умолчанию", "Default"));
                        for m in &mics {
                            ui.selectable_value(&mut c.mic_device, m.clone(), m);
                        }
                    });
                });
                Self::row(ui, t("Громкость", "Volume"), |ui| {
                    ui.label(RichText::new(format!("{:.0}%", c.mic_volume * 100.0)).color(TEXT));
                    ui.spacing_mut().slider_width = 200.0;
                    ui.add(egui::Slider::new(&mut c.mic_volume, 0.0..=3.0).show_value(false));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.ptt, t("Нажми, чтобы говорить", "Push to talk"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(c.ptt, egui::Button::new(t("Изменить", "Change"))).clicked() {
                            capture_ptt = true;
                        }
                        chip(ui, pretty_hotkey(&c.ptt_key), TEXT);
                    });
                });
                ui.checkbox(&mut c.noise_suppression, t("Шумоподавление (вентиляторы, фон, гул)", "Noise suppression (fans, hum, background)"));
            });
        });
        if refresh {
            self.mics = audio::list_mics();
        }
        if capture_ptt {
            self.begin_capture(Cap::Ptt);
        }
        ui.add_space(4.0);
        self.apps_card(ui, live);
        ui.add_space(4.0);
        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let both = c.system_audio && c.mic;
            ui.add_enabled_ui(both, |ui| {
                ui.checkbox(&mut c.separate_tracks, RichText::new(t("Отдельные дорожки для монтажа", "Separate tracks for editing")).color(TEXT).strong());
            });
            let tracks = recorder::track_titles(c);
            let list = tracks.iter().enumerate().map(|(i, t)| format!("{}. {t}", i + 1)).collect::<Vec<_>>().join("   ");
            ui.label(muted(if tracks.is_empty() {
                t("Звук не записывается", "No audio is recorded").to_string()
            } else {
                tf!("В файле: {list}", "In the file: {list}")
            }));
            ui.label(muted(if !both {
                t("Включите и звук системы, и микрофон, чтобы разделить их.", "Enable both system audio and microphone to split them.")
            } else if c.separate_tracks {
                t(
                    "Обычный плеер играет «Микс»; в монтажной программе можно приглушить микрофон отдельно.",
                    "Regular players play “Mix”; in an editor you can mute the microphone separately.",
                )
            } else {
                t("Система и микрофон сведены в одну дорожку.", "System audio and microphone are mixed into one track.")
            }));
        });
        ui.add_space(2.0);
        ui.label(muted(if live {
            t("Индикаторы показывают уровень того, что попадает в запись.", "Meters show the level of what goes into the recording.")
        } else {
            t(
                "Запись не идёт: индикаторы показывают, что слышат устройства (для проверки).",
                "Not recording: meters show what the devices hear (for testing).",
            )
        }));
    }

    /// Отдельные дорожки приложений (Discord, браузер, музыка…).
    pub(super) fn apps_card(&mut self, ui: &mut egui::Ui, live: bool) {
        self.scan_sources();
        let running: Vec<String> = {
            let mut v: Vec<String> = self.windows.iter().map(|w| w.exe.clone()).collect();
            v.sort_by_key(|e| e.to_lowercase());
            v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            v
        };
        let applied_apps = self.applied.app_tracks.clone();
        let c = &mut self.cfg;
        let mut remove: Option<usize> = None;
        let mut add: Option<String> = None;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(t("🎧  Приложения — своей дорожкой", "🎧  Apps on their own track")).color(TEXT).strong());
            if c.app_tracks.is_empty() {
                ui.label(muted(t(
                    "Например, Discord: голоса друзей отдельно от игры — при монтаже их можно приглушить.",
                    "E.g. Discord: friends' voices separate from the game — mute them when editing.",
                )));
            }
            let mut exclude_pick: Option<usize> = None;
            for (i, a) in c.app_tracks.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(a.exe.trim_end_matches(".exe")).color(TEXT).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("🗑").on_hover_text(t("Убрать дорожку", "Remove track")).clicked() {
                            remove = Some(i);
                        }
                        ui.label(RichText::new(format!("{:.0}%", a.volume * 100.0)).color(TEXT));
                        ui.spacing_mut().slider_width = 110.0;
                        ui.add(egui::Slider::new(&mut a.volume, 0.0..=2.0).show_value(false));
                    });
                });
                let applied = applied_apps.iter().any(|x| x.exe.eq_ignore_ascii_case(&a.exe));
                meter(ui, appaudio::level(&a.exe), live && applied);
                let mut ex = a.exclude;
                if ui.checkbox(&mut ex, t("Убрать из дорожки «Звук системы»", "Remove from the “System audio” track")).changed() {
                    if ex {
                        exclude_pick = Some(i);
                    } else {
                        a.exclude = false;
                    }
                }
                ui.add_space(2.0);
            }
            // Исключить из системного звука Windows позволяет только одно приложение.
            if let Some(i) = exclude_pick {
                for (j, a) in c.app_tracks.iter_mut().enumerate() {
                    a.exclude = j == i;
                }
            }
            // С переносом: в один ряд не помещалось и растягивало карточки.
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("newapp")
                    .width(170.0)
                    .truncate()
                    .selected_text(if self.new_app.is_empty() { t("Выберите приложение…", "Choose an app…").to_string() } else { self.new_app.clone() })
                    .show_ui(ui, |ui| {
                        for e in &running {
                            if !c.app_tracks.iter().any(|a| a.exe.eq_ignore_ascii_case(e)) {
                                ui.selectable_value(&mut self.new_app, e.clone(), e);
                            }
                        }
                    });
                ui.add(egui::TextEdit::singleline(&mut self.new_app).hint_text("Discord.exe").desired_width(110.0));
                if ui.add_enabled(!self.new_app.trim().is_empty(), egui::Button::new(t("Добавить", "Add"))).clicked() {
                    add = Some(self.new_app.trim().to_string());
                }
            });
            if c.app_tracks.iter().any(|a| a.exclude) {
                ui.label(muted(t(
                    "Убрать из системного звука Windows позволяет только одно приложение.",
                    "Windows can remove only one app from the system audio.",
                )));
            }
        });
        if let Some(i) = remove {
            c.app_tracks.remove(i);
        }
        if let Some(mut exe) = add {
            if !exe.to_lowercase().ends_with(".exe") {
                exe.push_str(".exe");
            }
            if !c.app_tracks.iter().any(|a| a.exe.eq_ignore_ascii_case(&exe)) {
                c.app_tracks.push(AppTrack { exe, ..Default::default() });
            }
            self.new_app.clear();
        }
    }
}
