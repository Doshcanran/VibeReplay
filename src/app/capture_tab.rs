// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Вкладка «Запись»: профили, источник, длина и качество.

use super::*;

impl App {
    /// Мониторы и окна — из фонового снимка (без WinAPI/DXGI в потоке окна).
    pub(super) fn scan_sources(&mut self) {
        if self.sources_scanned.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            let s = sources::snapshot();
            self.monitors = s.monitors;
            self.hdr = s.hdr;
            self.windows = s.windows;
            self.sources_scanned = Some(Instant::now());
        }
    }

    pub(super) fn source_card(&mut self, ui: &mut egui::Ui) {
        self.scan_sources();
        let monitors = &self.monitors;
        let windows = &self.windows;
        let hdr = &self.hdr;
        let c = &mut self.cfg;
        let mon_label = |i: u32| {
            monitors
                .get(i as usize)
                .map(|m| {
                    let h = if hdr.get(i as usize).copied().unwrap_or(false) { " · HDR" } else { "" };
                    format!("{}{h}", m.label(i as usize))
                })
                .unwrap_or_else(|| tf!("{} · не подключён", "{} · not connected", i + 1))
        };
        let mon_combo = |ui: &mut egui::Ui, id: &str, val: &mut u32| {
            egui::ComboBox::from_id_salt(id).width(210.0).selected_text(mon_label(*val)).show_ui(ui, |ui| {
                for i in 0..monitors.len() {
                    ui.selectable_value(val, i as u32, mon_label(i as u32));
                }
            });
        };
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Что записывать", "What to capture")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, c.capture_window, t("Окно / игра", "Window / game")) {
                        c.capture_window = true;
                    }
                    if pill(ui, !c.capture_window, t("Монитор", "Monitor")) {
                        c.capture_window = false;
                    }
                });
            });
            if !c.capture_window {
                Self::row(ui, t("Монитор", "Monitor"), |ui| mon_combo(ui, "monitor", &mut c.monitor));
                return;
            }
            Self::row(ui, t("Окно", "Window"), |ui| {
                let shown = if c.window_exe.is_empty() {
                    t("Выберите окно…", "Choose a window…").to_string()
                } else if windows.iter().any(|w| w.exe.eq_ignore_ascii_case(&c.window_exe)) {
                    c.window_exe.clone()
                } else {
                    tf!("{} (не запущено)", "{} (not running)", c.window_exe)
                };
                egui::ComboBox::from_id_salt("window").width(210.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                    ui.set_min_width(320.0);
                    if windows.is_empty() {
                        ui.label(muted(t("Нет открытых окон", "No open windows")));
                    }
                    for w in windows {
                        let sel = w.exe.eq_ignore_ascii_case(&c.window_exe) && w.title == c.window_title;
                        let text = format!("{}  —  {}", w.title, w.exe);
                        if ui.add(egui::Button::selectable(sel, text).truncate()).clicked() {
                            c.window_exe = w.exe.clone();
                            c.window_title = w.title.clone();
                        }
                    }
                });
            });
            if !c.window_title.is_empty() {
                ui.add(egui::Label::new(muted(format!("«{}»", c.window_title))).truncate());
            }
            Self::row(ui, t("Если окна нет", "If window is closed"), |ui| mon_combo(ui, "fallback", &mut c.fallback_monitor));
            ui.label(muted(t(
                "Пока окно не открыто или после его закрытия пишется этот монитор; когда окно появится, запись вернётся к нему. Если игра на весь экран — пишется её монитор.",
                "While the window is not open (or after it closes) this monitor is recorded; recording returns to the window when it appears. Fullscreen games are captured via their monitor.",
            )));
        });
        ui.add_space(4.0);
    }

    /// Включает профиль из окна: сразу применяет (как «Применить»).
    pub(super) fn activate_profile(&mut self, name: &str) {
        let Some(p) = self.cfg.profiles.iter().find(|p| p.name == name).cloned() else { return };
        let tab = self.cfg.ui_tab;
        profiles::apply_to(&mut self.cfg, &p.data);
        self.cfg.active_profile = p.name.clone();
        self.cfg.ui_tab = tab;
        self.apply();
        status::log(tf!("Профиль: {}", "Profile: {}", p.name));
    }

    /// Сохраняет профили (без перезапуска записи).
    pub(super) fn store_profiles(&mut self) {
        self.applied.profiles = self.cfg.profiles.clone();
        self.applied.active_profile = self.cfg.active_profile.clone();
        self.save_settings();
    }

    pub(super) fn profiles_card(&mut self, ui: &mut egui::Ui) {
        let active = self.cfg.profiles.iter().find(|p| p.name == self.cfg.active_profile).cloned();
        let modified = active.as_ref().is_some_and(|p| !profiles::matches(&self.cfg, p));
        let mut pick: Option<String> = None;
        let mut save_to_active = false;
        let mut delete = false;
        let mut commit_name: Option<(bool, String)> = None;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Профиль", "Profile")));
                if modified {
                    ui.label(warn(t("• изменён", "• modified")));
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for p in &self.cfg.profiles {
                    let sel = Some(&p.name) == active.as_ref().map(|a| &a.name);
                    if pill(ui, sel && !modified, &p.name) {
                        pick = Some(p.name.clone());
                    }
                }
            });
            match &mut self.profile_name {
                Some((is_new, name)) => {
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(name).hint_text(t("Название профиля", "Profile name")).desired_width(200.0));
                        r.request_focus();
                        let ok = ui.button(t("✔ Сохранить", "✔ Save")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if ok && !name.trim().is_empty() {
                            commit_name = Some((*is_new, name.trim().to_string()));
                        }
                        if ui.button(t("Отмена", "Cancel")).clicked() {
                            commit_name = Some((false, String::new()));
                        }
                    });
                }
                None => {
                    // С переносом: с кнопкой «Обновить профиль» ряд шире окна и
                    // растягивал все карточки вкладки за его край.
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        if ui.small_button(t("＋ Новый из текущих", "＋ New from current")).clicked() {
                            self.profile_name = Some((true, String::new()));
                        }
                        if let Some(a) = &active {
                            if modified && ui.small_button(t("💾 Обновить профиль", "💾 Update profile")).clicked() {
                                save_to_active = true;
                            }
                            if ui.small_button("✏").on_hover_text(t("Переименовать", "Rename")).clicked() {
                                self.profile_name = Some((false, a.name.clone()));
                            }
                            if ui.small_button("🗑").on_hover_text(t("Удалить профиль", "Delete profile")).clicked() {
                                delete = true;
                            }
                        }
                    });
                }
            }
            ui.label(muted(t(
                "Профиль хранит источник, качество и звук системы (микрофон не трогает). Переключение — здесь или в меню трея.",
                "A profile stores source, quality and system audio (not the microphone). Switch here or from the tray menu.",
            )));
        });
        if let Some(name) = pick {
            self.activate_profile(&name);
        }
        if save_to_active {
            let snap = profiles::snapshot(&self.cfg);
            if let Some(p) = self.cfg.profiles.iter_mut().find(|p| p.name == self.cfg.active_profile) {
                p.data = snap;
            }
            self.apply();
        }
        if delete {
            let n = self.cfg.active_profile.clone();
            self.cfg.profiles.retain(|p| p.name != n);
            self.cfg.active_profile.clear();
            self.store_profiles();
        }
        if let Some((is_new, name)) = commit_name {
            self.profile_name = None;
            if !name.is_empty() {
                if is_new {
                    let data = profiles::snapshot(&self.cfg);
                    match self.cfg.profiles.iter_mut().find(|p| p.name == name) {
                        Some(p) => p.data = data,
                        None => self.cfg.profiles.push(Profile { name: name.clone(), data }),
                    }
                    self.cfg.active_profile = name;
                    self.apply();
                } else {
                    let old = self.cfg.active_profile.clone();
                    if let Some(p) = self.cfg.profiles.iter_mut().find(|p| p.name == old) {
                        p.name = name.clone();
                    }
                    self.cfg.active_profile = name;
                    self.store_profiles();
                }
            }
        }
        ui.add_space(4.0);
    }

    pub(super) fn tab_record(&mut self, ui: &mut egui::Ui) {
        self.profiles_card(ui);
        self.source_card(ui);
        let base_idx = if self.cfg.capture_window { self.cfg.fallback_monitor } else { self.cfg.monitor };
        let base = self.monitors.get(base_idx as usize).cloned();
        let base_hdr = self.hdr.get(base_idx as usize).copied().unwrap_or(false);
        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Длина повтора", "Replay length")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill(ui, c.length_minutes, t("мин", "min")) {
                        c.length_minutes = true;
                        c.seconds = c.seconds.div_ceil(60).clamp(1, 60) * 60;
                    }
                    if pill(ui, !c.length_minutes, t("сек", "sec")) {
                        c.length_minutes = false;
                        c.seconds = c.seconds.clamp(10, 300);
                    }
                    ui.add_space(6.0);
                    let shown = if c.length_minutes {
                        tf!("{} мин", "{} min", c.seconds / 60)
                    } else {
                        tf!("{} сек", "{} s", c.seconds)
                    };
                    ui.label(RichText::new(shown).strong().color(TEXT));
                });
            });
            ui.spacing_mut().slider_width = ui.available_width();
            if c.length_minutes {
                let mut m = (c.seconds / 60).clamp(1, 60);
                if ui.add(egui::Slider::new(&mut m, 1..=60).show_value(false)).changed() {
                    c.seconds = m * 60;
                }
            } else {
                ui.add(egui::Slider::new(&mut c.seconds, 10..=300).step_by(5.0).show_value(false));
            }
        });
        ui.add_space(4.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Качество", "Quality")));
            // Пресеты: подсвечен тот, что совпадает с текущими настройками.
            let list = presets();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let w = (ui.available_width() - 18.0) / list.len() as f32;
                for (name, res, fps, br) in list {
                    let sel = c.resolution == res && c.fps == fps && c.bitrate == br;
                    let b = egui::Button::new(RichText::new(name).size(13.0).color(if sel { Color32::WHITE } else { TEXT }))
                        .fill(if sel { ACCENT } else { CONTROL })
                        .corner_radius(8)
                        .min_size(Vec2::new(w, 30.0));
                    let res_txt = if res == 0 { t("исходное разрешение", "native resolution").to_string() } else { format!("{res}p") };
                    let hint = tf!("{name} · {res_txt} · {fps} fps · {br} Мбит/с", "{name} · {res_txt} · {fps} fps · {br} Mbps");
                    if ui.add(b).on_hover_text(hint).clicked() {
                        c.resolution = res;
                        c.fps = fps;
                        c.bitrate = br;
                    }
                }
            });
            if !list.iter().any(|&(_, r, f, b)| c.resolution == r && c.fps == f && c.bitrate == b) {
                ui.label(muted(t("Свои настройки", "Custom settings")));
            } else {
                // Надпись появляется прямо во время перетаскивания битрейта —
                // id ползунка при этом меняться не должен (иначе он «застывает»).
                ui.skip_ahead_auto_ids(1);
            }
            ui.add_space(2.0);
            Self::row(ui, t("Разрешение", "Resolution"), |ui| {
                let label = |h: u32| -> String {
                    let txt = if h == 0 { t("Исходное", "Native").to_string() } else { format!("{h}p") };
                    match &base {
                        Some(m) => {
                            let (w, hh) = recorder::scaled_size(m.width, m.height, h);
                            format!("{txt} · {w}×{hh}")
                        }
                        None => txt,
                    }
                };
                egui::ComboBox::from_id_salt("res").width(170.0).selected_text(label(c.resolution)).show_ui(ui, |ui| {
                    for h in [0, 2160, 1440, 1080, 720] {
                        // Увеличивать картинку бессмысленно — такие варианты не показываем.
                        if h != 0 && base.as_ref().is_some_and(|m| h >= m.height) {
                            continue;
                        }
                        ui.selectable_value(&mut c.resolution, h, label(h));
                    }
                });
            });
            Self::row(ui, "FPS", |ui| {
                egui::ComboBox::from_id_salt("fps").width(140.0).selected_text(c.fps.to_string()).show_ui(ui, |ui| {
                    for f in [30, 60, 120, 144] {
                        ui.selectable_value(&mut c.fps, f, f.to_string());
                    }
                });
            });
            ui.add_enabled_ui(!c.ten_bit, |ui| {
                Self::row(ui, t("Кодек", "Codec"), |ui| {
                    egui::ComboBox::from_id_salt("codec")
                        .width(140.0)
                        .selected_text(if c.ten_bit || c.codec == "hevc" { "HEVC" } else { "H.264" })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut c.codec, "h264".into(), t("H.264 — совместимость", "H.264 — compatibility"));
                            ui.selectable_value(&mut c.codec, "hevc".into(), t("HEVC — меньше размер", "HEVC — smaller files"));
                        });
                });
            });
            Self::row(ui, t("Битрейт", "Bitrate"), |ui| {
                ui.label(RichText::new(tf!("{} Мбит/с", "{} Mbps", c.bitrate)).color(TEXT));
                ui.spacing_mut().slider_width = 140.0;
                ui.add(egui::Slider::new(&mut c.bitrate, 5..=100).show_value(false));
            });
            Self::row(ui, t("Кодировщик", "Encoder"), |ui| {
                let auto = gpu::auto_encoder();
                let auto_txt = tf!("Авто · {}", "Auto · {}", auto.title());
                let shown = match Encoder::from_key(&c.encoder) {
                    Some(e) => e.title().to_string(),
                    None => auto_txt.clone(),
                };
                let gpus = gpu::gpus().iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(", ");
                egui::ComboBox::from_id_salt("encoder")
                    .width(170.0)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.encoder, "auto".into(), auto_txt);
                        for e in [Encoder::Nvenc, Encoder::Amf, Encoder::Qsv, Encoder::Cpu] {
                            ui.selectable_value(&mut c.encoder, e.key().into(), e.title());
                        }
                    })
                    .response
                    .on_hover_text(tf!(
                        "Видеокарты: {}",
                        "GPUs: {}",
                        if gpus.is_empty() { t("не найдены", "none found").to_string() } else { gpus }
                    ));
            });
            if Encoder::from_key(&c.encoder) == Some(Encoder::Cpu) {
                ui.label(warn(t("⚠ Кодирование процессором заметно нагружает ПК", "⚠ CPU encoding noticeably loads the PC")));
            }
            ui.checkbox(&mut c.ten_bit, t("10 бит / HDR (HEVC Main10)", "10-bit / HDR (HEVC Main10)"));
            ui.add_enabled_ui(!c.ten_bit && matches!(crate::gpu::resolve(&c.encoder), Encoder::Nvenc | Encoder::Cpu), |ui| {
                ui.checkbox(&mut c.chroma444, t("Чёткий цвет (4:4:4)", "Sharp color (4:4:4)")).on_hover_text(t(
                    "Цвет в полном разрешении: цветной текст и мелкие детали не расплываются. Нагрузка та же. \
                     Такие ролики открывают VLC, mpv и встроенный плеер, но не плеер Windows, браузеры и Discord. \
                     Только NVIDIA и запись процессором; с 10 битами не сочетается.",
                    "Full-resolution color: colored text and fine detail stay sharp. Same load. \
                     VLC, mpv and the built-in player open such clips; the Windows player, browsers and Discord do not. \
                     NVIDIA and CPU encoding only; not combined with 10-bit.",
                ));
            });
            ui.checkbox(&mut c.low_memory, t("Экономия памяти (без B-кадров)", "Save memory (no B-frames)")).on_hover_text(t(
                "ffmpeg записи занимает примерно вдвое меньше оперативной и видеопамяти. Качество то же, но ролики на 20–40 % крупнее.",
                "The recording ffmpeg uses about half the RAM and VRAM. Same quality, but clips are 20–40% larger.",
            ));
            if c.ten_bit {
                ui.label(muted(if base_hdr {
                    t(
                        "Монитор в режиме HDR — запись будет в HDR10 (BT.2020, PQ).",
                        "Monitor is in HDR mode — recording will be HDR10 (BT.2020, PQ).",
                    )
                } else {
                    t(
                        "Монитор в режиме SDR — запись 10-битная, без HDR (меньше «ступенек» на градиентах).",
                        "Monitor is in SDR mode — 10-bit recording without HDR (less banding on gradients).",
                    )
                }));
            }
        });
        ui.add_space(2.0);
        let mb = c.bitrate as f32 / 8.0 * c.seconds as f32;
        ui.label(muted(tf!(
            "Буфер на диске · ≈ {}  ·  столько же весит один повтор",
            "Buffer on disk · ≈ {}  ·  same as one replay",
            fmt_size(mb)
        )));
    }
}
