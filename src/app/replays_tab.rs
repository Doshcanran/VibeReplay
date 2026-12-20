// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Вкладка «Повторы»: карточки, превью, переименование, автоочистка.

use super::*;

impl App {
    pub(super) fn rescan_replays(&mut self) {
        let mut items = replays::scan(&self.applied.out_dir, 40);
        let mdir = self.applied.manual_dir().to_path_buf();
        if mdir != self.applied.out_dir {
            items.extend(replays::scan(&mdir, 40));
            items.sort_by(|a, b| b.modified.cmp(&a.modified));
            items.truncate(40);
        }
        self.replays = items;
        let (mut bytes, mut count) = replays::usage(&self.applied.out_dir);
        if mdir != self.applied.out_dir {
            let (b, n) = replays::usage(&mdir);
            bytes += b;
            count += n;
        }
        self.storage = (bytes, count, recorder::free_space(&self.applied.out_dir));
        self.replays_scanned = Some(Instant::now());
        replays::probe_missing(&self.replays, &config::resolve_ffmpeg(&self.applied.ffmpeg));
    }

    pub(super) fn tab_replays(&mut self, ui: &mut egui::Ui) {
        // Пересканируем папку раз в 2 с или сразу после нового сохранения.
        let saves = status::saves().len();
        if self.replays_scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) || saves != self.saves_seen {
            self.saves_seen = saves;
            self.rescan_replays();
        }

        ui.horizontal(|ui| {
            let (bytes, count, free) = self.storage;
            let mut s = tf!("Повторов: {count} · {}", "Replays: {count} · {}", fmt_bytes(bytes));
            if let Some(f) = free {
                s += &tf!(" · свободно {}", " · {} free", fmt_bytes(f));
            }
            let w = ui.available_width() - 150.0;
            ui.allocate_ui(Vec2::new(w, 24.0), |ui| {
                ui.add(egui::Label::new(muted(s)).truncate()).on_hover_text(self.applied.out_dir.display().to_string());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t("📂 Открыть папку", "📂 Open folder")).clicked() {
                    crate::shell::open_folder(&self.applied.out_dir);
                }
            });
        });

        if self.replays.is_empty() {
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(t("Пока нет повторов", "No replays yet")).color(TEXT).size(15.0));
                    ui.label(muted(tf!(
                        "Включите буфер и нажмите {}",
                        "Start the buffer and press {}",
                        pretty_hotkey(&self.applied.hotkey)
                    )));
                    ui.add_space(12.0);
                });
            });
            ui.add_space(4.0);
            self.cleanup_card(ui);
            return;
        }

        // Превью: как только фоновый поток сделал кадр — загружаем в текстуру.
        for it in &self.replays {
            if !self.thumbs.contains_key(&it.path) {
                if let Some(px) = replays::thumb(&it.path) {
                    let img = egui::ColorImage::from_rgba_unmultiplied([replays::THUMB_W as usize, replays::THUMB_H as usize], &px);
                    let tex = ui.ctx().load_texture(it.path.to_string_lossy(), img, egui::TextureOptions::LINEAR);
                    self.thumbs.insert(it.path.clone(), tex);
                }
            }
        }

        enum Act {
            Play(PathBuf),
            Delete(PathBuf),
            StartRename(PathBuf, String),
            Rename,
            CancelRename,
        }
        let mut act: Option<Act> = None;
        let out_dir = self.applied.out_dir.clone();
        let manual_dir = self.applied.manual_dir().to_path_buf();
        for it in &self.replays {
            let is_rec = it.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
            let game = games::game_of(&it.path, &out_dir).or_else(|| games::game_of(&it.path, &manual_dir));
            card().inner_margin(Margin::symmetric(10, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let size = Vec2::new(96.0, 54.0);
                    match self.thumbs.get(&it.path) {
                        Some(tex) => {
                            let r = ui.add(egui::Image::new(tex).fit_to_exact_size(size).corner_radius(6).sense(Sense::click()));
                            if r.on_hover_text(t("Смотреть", "Watch")).clicked() {
                                act = Some(Act::Play(it.path.clone()));
                            }
                        }
                        None => {
                            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                            ui.painter().rect_filled(r, 6, CONTROL);
                        }
                    }
                    let renaming = self.renaming.as_mut().filter(|(p, _)| *p == it.path);
                    if let Some((_, name)) = renaming {
                        // Переименование прямо в карточке.
                        ui.vertical(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(name).desired_width(200.0));
                            r.request_focus();
                            ui.horizontal(|ui| {
                                if ui.small_button(t("✔ Сохранить", "✔ Save")).clicked()
                                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                {
                                    act = Some(Act::Rename);
                                }
                                if ui.small_button(t("Отмена", "Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                    act = Some(Act::CancelRename);
                                }
                            });
                        });
                        return;
                    }
                    // Текст — в ширину, оставшуюся после кнопок справа.
                    let text_w = (ui.available_width() - 4.0 * 40.0 - 12.0).max(60.0);
                    ui.allocate_ui(Vec2::new(text_w, 54.0), |ui| ui.vertical(|ui| {
                        ui.set_max_width(text_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let name = it.path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                        let custom = !name.starts_with("VibeReplay_");
                        let title = if custom { name.clone() } else { fmt_date(it.modified) };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if is_rec {
                                ui.label(RichText::new("REC").size(11.0).strong().color(RED));
                            }
                            ui.add(egui::Label::new(RichText::new(title).color(TEXT).strong()).truncate());
                        });
                        let dur = replays::duration(&it.path).map(fmt_clock).unwrap_or_else(|| "…".into());
                        let mut sub = format!("{dur}  ·  {}", fmt_bytes(it.size));
                        if let Some(g) = &game {
                            sub += &format!("  ·  {g}");
                        }
                        ui.add(egui::Label::new(muted(sub)).truncate());
                    }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if ui.button("🗑").on_hover_text(t("Удалить в корзину", "Move to Recycle Bin")).clicked() {
                            act = Some(Act::Delete(it.path.clone()));
                        }
                        if ui.button("✏").on_hover_text(t("Переименовать", "Rename")).clicked() {
                            let stem = it.path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                            act = Some(Act::StartRename(it.path.clone(), stem));
                        }
                        if ui.button("📁").on_hover_text(t("Показать в папке", "Show in folder")).clicked() {
                            crate::shell::show_in_folder(&it.path);
                        }
                        let play = egui::Button::new(RichText::new("▶").color(Color32::WHITE)).fill(ACCENT);
                        if ui.add(play).on_hover_text(t("Смотреть", "Watch")).clicked() {
                            act = Some(Act::Play(it.path.clone()));
                        }
                    });
                });
            });
            ui.add_space(2.0);
        }
        match act {
            Some(Act::Play(p)) => self.open_player(&p),
            Some(Act::Delete(p)) => {
                if self.player.as_ref().is_some_and(|pl| pl.path == p) {
                    self.player = None;
                }
                if replays::recycle(&[&p]) {
                    status::log(tf!("В корзину: {}", "Moved to Recycle Bin: {}", p.file_name().unwrap_or_default().to_string_lossy()));
                } else {
                    status::log(t("Не удалось удалить файл (он открыт в плеере?)", "Could not delete the file (is it open in a player?)"));
                }
                self.thumbs.remove(&p);
                self.replays_scanned = None;
            }
            Some(Act::StartRename(p, stem)) => self.renaming = Some((p, stem)),
            Some(Act::Rename) => {
                if let Some((p, name)) = self.renaming.take() {
                    match replays::rename(&p, &name) {
                        Ok(to) => {
                            if let Some(tex) = self.thumbs.remove(&p) {
                                self.thumbs.insert(to, tex);
                            }
                        }
                        Err(e) => status::log(tf!("Не удалось переименовать: {e:#}", "Rename failed: {e:#}")),
                    }
                    self.replays_scanned = None;
                }
            }
            Some(Act::CancelRename) => self.renaming = None,
            None => {}
        }
        ui.add_space(4.0);
        self.cleanup_card(ui);
    }

    pub(super) fn cleanup_card(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(t("Автоочистка", "Auto-cleanup")));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (key, name) in [("off", t("Выкл", "Off")), ("count", t("По количеству", "By count")), ("size", t("По размеру", "By size"))] {
                    if pill(ui, c.cleanup == key, name) {
                        c.cleanup = key.into();
                    }
                }
            });
            match c.cleanup.as_str() {
                "count" => Self::row(ui, t("Хранить последние", "Keep the latest"), |ui| {
                    ui.add(egui::DragValue::new(&mut c.cleanup_count).range(1..=10000).suffix(t(" шт.", "")));
                }),
                "size" => Self::row(ui, t("Не больше", "At most"), |ui| {
                    ui.add(egui::DragValue::new(&mut c.cleanup_gb).range(1..=10000).suffix(t(" ГБ", " GB")));
                }),
                _ => {}
            }
            ui.label(muted(if c.cleanup == "off" {
                t("Повторы хранятся, пока вы не удалите их сами.", "Replays are kept until you delete them.")
            } else {
                t(
                    "Самые старые повторы VibeReplay уходят в корзину после каждого сохранения. Ручные записи и другие файлы не трогаются.",
                    "The oldest VibeReplay replays go to the Recycle Bin after each save. Manual recordings and other files are not touched.",
                )
            }));
        });
    }
}
