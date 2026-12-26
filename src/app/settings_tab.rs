// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Вкладка «Настройки»: горячие клавиши, язык, папки, запуск, статистика.

use super::*;

impl App {
    // ── Горячие клавиши ─────────────────────────────────────────────────────
    pub(super) fn begin_capture(&mut self, what: Cap) {
        // Снимаем глобальные клавиши, иначе Windows перехватит их до окна.
        self.hotkey = None;
        self.record_hotkey = None;
        self.buffer_hotkey = None;
        self.capturing = Some(what);
        self.hotkey_hint = None;
    }

    pub(super) fn end_capture(&mut self) {
        self.capturing = None;
        self.register_hotkeys();
    }

    /// Ловит нажатие нового сочетания (клавиатура; для PTT — и кнопки мыши).
    pub(super) fn handle_capture(&mut self, ui: &egui::Ui) {
        let Some(what) = self.capturing else { return };
        let events = ui.input(|i| i.events.clone());
        for e in events {
            let spec = match e {
                egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } => {
                    self.hotkey_hint = None;
                    self.end_capture();
                    return;
                }
                egui::Event::PointerButton { button, pressed: true, .. } if what == Cap::Ptt => match button {
                    egui::PointerButton::Middle => "mouse3".to_string(),
                    egui::PointerButton::Extra1 => "mouse4".to_string(),
                    egui::PointerButton::Extra2 => "mouse5".to_string(),
                    _ => continue,
                },
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    let name = key.name().to_lowercase();
                    if what == Cap::Ptt {
                        // PTT — одна клавиша, без модификаторов (её держат).
                        if ptt::vk_of(&name).is_none() {
                            self.hotkey_hint = Some(tf!("Клавишу «{}» использовать нельзя", "Key “{}” cannot be used", key.name()));
                            continue;
                        }
                        name
                    } else {
                        let mut parts = Vec::new();
                        if modifiers.ctrl {
                            parts.push("ctrl".to_string());
                        }
                        if modifiers.alt {
                            parts.push("alt".into());
                        }
                        if modifiers.shift {
                            parts.push("shift".into());
                        }
                        let is_fkey = name.starts_with('f') && name.len() > 1 && name[1..].chars().all(|c| c.is_ascii_digit());
                        if parts.is_empty() && !is_fkey {
                            self.hotkey_hint = Some(
                                t("Добавьте Ctrl, Alt или Shift (без них можно только F1–F24)", "Add Ctrl, Alt or Shift (only F1–F24 work alone)").into(),
                            );
                            continue;
                        }
                        parts.push(name);
                        let spec = parts.join("+");
                        if hotkey::parse(&spec).is_err() {
                            self.hotkey_hint = Some(tf!("Клавишу «{}» использовать нельзя", "Key “{}” cannot be used", key.name()));
                            continue;
                        }
                        spec
                    }
                }
                _ => continue,
            };
            // Клавиши применяются сразу — без кнопки «Применить».
            match what {
                Cap::Save => {
                    self.cfg.hotkey = spec.clone();
                    self.applied.hotkey = spec;
                }
                Cap::Record => {
                    self.cfg.record_hotkey = spec.clone();
                    self.applied.record_hotkey = spec;
                }
                Cap::Buffer => {
                    self.cfg.buffer_hotkey = spec.clone();
                    self.applied.buffer_hotkey = spec;
                }
                Cap::Ptt => {
                    self.cfg.ptt_key = spec.clone();
                    self.applied.ptt_key = spec;
                }
            }
            self.hotkey_hint = None;
            self.save_settings();
            self.end_capture();
            return;
        }
    }

    pub(super) fn hotkeys_card(&mut self, ui: &mut egui::Ui) {
        let rows = [
            (Cap::Save, t("Сохранить повтор", "Save replay"), self.applied.hotkey.clone(), self.hotkey.is_some()),
            (Cap::Buffer, t("Буфер повторов (старт/стоп)", "Replay buffer (start/stop)"), self.applied.buffer_hotkey.clone(), self.buffer_hotkey.is_some()),
            (Cap::Record, t("Ручная запись (старт/стоп)", "Manual recording (start/stop)"), self.applied.record_hotkey.clone(), self.record_hotkey.is_some()),
            (Cap::Ptt, t("Нажми, чтобы говорить (держать)", "Push to talk (hold)"), self.applied.ptt_key.clone(), true),
        ];
        let a = &self.applied;
        let same = a.hotkey == a.record_hotkey || a.hotkey == a.buffer_hotkey || a.record_hotkey == a.buffer_hotkey;
        let mut start: Option<Cap> = None;
        let mut cancel = false;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Горячие клавиши", "Hotkeys")));
            for (what, label, spec, ok) in &rows {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(*label).color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.capturing == Some(*what) {
                            if ui.button(t("Отмена", "Cancel")).clicked() {
                                cancel = true;
                            }
                            ui.label(RichText::new(t("Нажмите…", "Press…")).color(ACCENT).strong());
                        } else {
                            if ui.add_enabled(self.capturing.is_none(), egui::Button::new(t("Изменить", "Change"))).clicked() {
                                start = Some(*what);
                            }
                            let busy = self.capturing.is_none() && !ok;
                            chip(ui, pretty_hotkey(spec), if busy { ORANGE } else { TEXT });
                        }
                    });
                });
            }
            if let Some(h) = &self.hotkey_hint {
                ui.label(warn(h.clone()));
            } else if self.capturing == Some(Cap::Ptt) {
                ui.label(muted(t("Клавиша или кнопка мыши (колесо, боковые) · Esc — отмена", "A key or mouse button (wheel, side buttons) · Esc to cancel")));
            } else if self.capturing.is_some() {
                ui.label(muted(t("Esc — отмена", "Esc to cancel")));
            } else if same {
                ui.label(warn(t("⚠ Одна клавиша задана для разных действий — задайте разные", "⚠ The same key is used for different actions — set different ones")));
            } else if self.hotkey.is_none() || self.record_hotkey.is_none() || self.buffer_hotkey.is_none() {
                ui.label(warn(t("⚠ Оранжевое сочетание занято другой программой — выберите другое", "⚠ The orange combination is taken by another app — pick another")));
            }
        });
        if cancel {
            self.hotkey_hint = None;
            self.end_capture();
        }
        if let Some(w) = start {
            self.begin_capture(w);
        }
    }

    pub(super) fn tab_settings(&mut self, ui: &mut egui::Ui) {
        self.hotkeys_card(ui);
        ui.add_space(4.0);

        // Язык меняется сразу.
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(heading(t("Язык", "Language")));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (code, name) in [("en", "English"), ("ru", "Русский"), ("auto", t("Как в Windows", "System"))] {
                        if pill(ui, self.applied.language == code, name) {
                            self.cfg.language = code.into();
                            self.applied.language = code.into();
                            i18n::set(code);
                            self.save_settings();
                        }
                    }
                });
            });
        });
        ui.add_space(4.0);

        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Папка для повторов", "Replays folder")));
            ui.horizontal(|ui| {
                let mut s = c.out_dir.to_string_lossy().to_string();
                let w = ui.available_width() - 44.0;
                if ui.add(egui::TextEdit::singleline(&mut s).desired_width(w)).changed() {
                    c.out_dir = s.into();
                }
                if ui.button("…").on_hover_text(t("Выбрать папку", "Choose folder")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_directory(&c.out_dir).pick_folder() {
                        c.out_dir = p;
                    }
                }
            });
            ui.add_space(4.0);
            ui.label(heading(t("Папка для ручных записей", "Manual recordings folder")));
            ui.horizontal(|ui| {
                let mut s = c.manual_dir.to_string_lossy().to_string();
                let w = ui.available_width() - 44.0;
                let edit = egui::TextEdit::singleline(&mut s).hint_text(t("Как у повторов", "Same as replays")).desired_width(w);
                if ui.add(edit).changed() {
                    c.manual_dir = s.into();
                }
                if ui.button("…").on_hover_text(t("Выбрать папку", "Choose folder")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_directory(c.manual_dir()).pick_folder() {
                        c.manual_dir = p;
                    }
                }
            });
            if !c.manual_dir.as_os_str().is_empty() && ui.small_button(t("Как у повторов", "Same as replays")).clicked() {
                c.manual_dir = PathBuf::new();
            }
            ui.add_space(4.0);
            ui.checkbox(&mut c.game_folders, t("Раскладывать по папкам игр (Replays\\Игра\\…)", "Sort into game folders (Replays\\Game\\…)"));
            ui.checkbox(&mut c.game_in_name, t("Название игры в имени файла", "Game name in the file name"));
            ui.checkbox(&mut c.overlay, t("Надпись «Повтор сохранён» поверх игры", "“Replay saved” overlay on top of the game"));
            let example = games::replay_path(c, "Counter-Strike 2");
            let rel = example.strip_prefix(&c.out_dir).map(|p| p.display().to_string()).unwrap_or_default();
            ui.add(egui::Label::new(muted(tf!("Пример: {rel}", "Example: {rel}"))).truncate());
        });
        ui.add_space(4.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Буфер", "Buffer")));
            let ram_need = c.bitrate as f32 / 8.0 * (c.seconds as f32 + 20.0);
            ui.checkbox(&mut c.buffer_in_ram, t("Держать буфер в оперативной памяти (бережёт SSD)", "Keep the buffer in RAM (saves SSD wear)"))
                .on_hover_text(t(
                    "Буфер не пишется на диск постоянно; память нужна под всю длину повтора.",
                    "The buffer is not written to disk constantly; RAM is needed for the whole replay length.",
                ));
            if c.buffer_in_ram {
                let free = crate::membuf::available_ram().map(|b| b as f32 / 1_048_576.0);
                let text = tf!("Нужно ≈ {} RAM", "Needs ≈ {} of RAM", fmt_size(ram_need));
                match free {
                    Some(f) if f < ram_need + 1024.0 => {
                        ui.label(warn(tf!("⚠ {text}, свободно {} — не хватит", "⚠ {text}, {} free — not enough", fmt_size(f))));
                    }
                    Some(f) => {
                        ui.label(muted(tf!("{text} · свободно {}", "{text} · {} free", fmt_size(f))));
                    }
                    None => {
                        ui.label(muted(text));
                    }
                }
            } else {
                let disk_per_day = c.bitrate as f32 / 8.0 * 86_400.0 / 1024.0;
                ui.label(muted(tf!(
                    "На диск пишется ≈ {:.0} ГБ за сутки записи.",
                    "≈ {:.0} GB per day of recording is written to disk.",
                    disk_per_day
                )));
            }
            ui.add_space(4.0);
            ui.label(heading(t("Папка буфера", "Buffer folder")));
            ui.horizontal(|ui| {
                let mut s = c.buffer_dir.to_string_lossy().to_string();
                let w = ui.available_width() - 44.0;
                let edit = egui::TextEdit::singleline(&mut s).hint_text(t("Временная папка Windows", "Windows temp folder")).desired_width(w);
                if ui.add(edit).changed() {
                    c.buffer_dir = s.into();
                }
                if ui.button("…").on_hover_text(t("Выбрать папку", "Choose folder")).clicked() {
                    let start = if c.buffer_dir.as_os_str().is_empty() { std::env::temp_dir() } else { c.buffer_dir.clone() };
                    if let Some(p) = rfd::FileDialog::new().set_directory(start).pick_folder() {
                        c.buffer_dir = p;
                    }
                }
            });
            let root = recorder::buf_root(&c.buffer_dir);
            let need = c.bitrate as f32 / 8.0 * (c.seconds as f32 + 20.0);
            match recorder::free_space(&root) {
                Some(free) => {
                    let free_mb = free as f32 / 1_048_576.0;
                    let text = tf!("Свободно {} · буферу нужно ≈ {}", "{} free · buffer needs ≈ {}", fmt_size(free_mb), fmt_size(need));
                    if free_mb < need {
                        ui.label(warn(tf!("⚠ {text} — не хватит места", "⚠ {text} — not enough space")));
                    } else {
                        ui.label(muted(text));
                    }
                }
                None => {
                    ui.label(warn(t("⚠ Папка недоступна", "⚠ Folder is not accessible")));
                }
            }
            ui.horizontal(|ui| {
                if !c.buffer_dir.as_os_str().is_empty() && ui.small_button(t("По умолчанию", "Default")).clicked() {
                    c.buffer_dir = PathBuf::new();
                }
                // Длинный путь обрезаем, чтобы карточка не вылезала за окно.
                ui.add(egui::Label::new(muted(tf!("Файлы: {}", "Files: {}", root.display()))).truncate())
                    .on_hover_text(root.display().to_string());
            });
            ui.label(muted(t("Лучше SSD: буфер постоянно перезаписывается.", "An SSD is better: the buffer is rewritten constantly.")));
        });
        ui.add_space(4.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Запуск", "Startup")));
            ui.checkbox(&mut c.record_on_start, t("Начинать запись при запуске программы", "Start recording on launch"));
            // Автозапуск применяется сразу (это запись в реестре, а не в settings.json).
            if ui.checkbox(&mut self.autostart, t("Запускать вместе с Windows (сразу в трей)", "Start with Windows (in the tray)")).changed() {
                match autostart::set(self.autostart) {
                    Ok(()) => status::log(if self.autostart {
                        t("Автозапуск включён", "Autostart enabled")
                    } else {
                        t("Автозапуск выключен", "Autostart disabled")
                    }),
                    Err(e) => {
                        status::log(tf!("Не удалось изменить автозапуск: {e:#}", "Failed to change autostart: {e:#}"));
                        self.autostart = autostart::is_enabled();
                    }
                }
            }
            ui.checkbox(&mut c.start_minimized, t("Запускать свёрнутым в трей", "Start minimized to tray"));
            ui.checkbox(&mut c.close_to_tray, t("Крестик сворачивает в трей", "Close button hides to tray"));
            ui.checkbox(&mut c.notifications, t("Уведомления Windows о сохранении и ошибках", "Windows notifications for saves and errors"));
            ui.checkbox(&mut c.preview, t("Живой предпросмотр в окне", "Live preview in the window"))
                .on_hover_text(t("Выключите, чтобы ffmpeg не делал уменьшенную копию кадра", "Turn off so ffmpeg doesn't produce a downscaled copy"));
        });
        ui.add_space(4.0);

        // Статистика.
        let (bytes, count, free) = self.storage;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Статистика", "Statistics")));
            Self::row(ui, t("Повторы и записи", "Replays & recordings"), |ui| {
                ui.label(muted(format!("{count} · {}", fmt_bytes(bytes))));
            });
            if let Some(f) = free {
                Self::row(ui, t("Свободно на диске", "Free disk space"), |ui| {
                    ui.label(muted(fmt_bytes(f)));
                });
            }
            Self::row(ui, t("Буфер сейчас", "Buffer now"), |ui| {
                ui.label(muted(fmt_bytes(recorder::buffer_bytes())));
            });
            match stats::get() {
                Some(st) => {
                    Self::row(ui, t("Процессор", "CPU"), |ui| {
                        ui.label(muted(format!("{:.1}%", st.cpu)));
                    });
                    Self::row(ui, t("Видеокарта", "GPU"), |ui| {
                        ui.label(muted(if st.gpu_ok {
                            tf!("{:.0}% · кодер {:.0}%", "{:.0}% · encoder {:.0}%", st.gpu_3d, st.gpu_enc)
                        } else {
                            t("нет данных", "no data").into()
                        }));
                    });
                    Self::row(ui, t("Память", "Memory"), |ui| {
                        ui.label(muted(fmt_size(st.ram_mb)));
                    });
                }
                None => {
                    ui.label(muted(t("Собираю данные…", "Collecting data…")));
                }
            }
            ui.label(muted(t("Нагрузка — сама программа и её ffmpeg.", "Load includes the app and its ffmpeg processes.")));
        });
        ui.add_space(4.0);

        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            Self::row(ui, "ffmpeg", |ui| {
                ui.add(egui::TextEdit::singleline(&mut c.ffmpeg).desired_width(200.0)).on_hover_text(t(
                    "«ffmpeg» — найти автоматически, или полный путь к ffmpeg.exe",
                    "“ffmpeg” finds it automatically, or set a full path to ffmpeg.exe",
                ));
            });
        });
        ui.add_space(4.0);
        egui::CollapsingHeader::new(heading(t("Журнал", "Log"))).default_open(false).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("log").max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                for l in status::log_lines() {
                    ui.label(RichText::new(l).monospace().size(11.0).color(MUTED));
                }
            });
        });
        ui.add_space(8.0);
        let exit = egui::Button::new(RichText::new(t("✖  Выйти из VibeReplay", "✖  Quit VibeReplay")).color(TEXT))
            .fill(CONTROL)
            .corner_radius(10)
            .min_size(Vec2::new(ui.available_width(), 34.0));
        if ui.add(exit).on_hover_text(t("Остановить запись и закрыть программу", "Stop recording and close the app")).clicked() {
            quit();
        }
    }

    pub(super) fn apply_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new(t("Изменения не применены", "Changes not applied")).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let apply = egui::Button::new(RichText::new(t("Применить", "Apply")).strong().color(Color32::WHITE)).fill(ACCENT).corner_radius(8);
                let hint = if self.applied.needs_restart(&self.cfg) {
                    t("Буфер перезапустится и очистится", "The buffer will restart and be cleared")
                } else {
                    t("Применится без перезапуска записи", "Applies without restarting the recording")
                };
                if ui.add(apply).on_hover_text(hint).clicked() {
                    self.apply();
                }
                if ui.button(t("Отменить", "Revert")).clicked() {
                    let tab = self.cfg.ui_tab;
                    self.cfg = self.applied.clone();
                    self.cfg.ui_tab = tab;
                }
            });
        });
    }
}
