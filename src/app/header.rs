// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Шапка окна, карточка статуса и вкладки.

use super::*;

impl App {
    // ── Шапка окна ──────────────────────────────────────────────────────────
    pub(super) fn title_bar(&self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Перетаскивание окна за шапку (регистрируем до кнопок — кнопки сверху).
        let drag = ui.interact(ui.max_rect(), ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        ui.horizontal_centered(|ui| {
            // Ромб-логотип.
            let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            let c = r.center();
            let d = 7.0;
            ui.painter().add(egui::Shape::convex_polygon(
                vec![c + Vec2::new(0.0, -d), c + Vec2::new(d, 0.0), c + Vec2::new(0.0, d), c + Vec2::new(-d, 0.0)],
                ACCENT,
                Stroke::NONE,
            ));
            ui.label(RichText::new("VibeReplay").size(15.0).strong().color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let close = egui::Button::new(RichText::new("✕").size(14.0))
                    .fill(Color32::TRANSPARENT)
                    .min_size(Vec2::new(36.0, 28.0));
                let hint = if self.applied.close_to_tray {
                    t("Свернуть в трей (запись продолжится)", "Hide to tray (recording continues)")
                } else {
                    t("Закрыть", "Close")
                };
                if ui.add(close).on_hover_text(hint).clicked() {
                    self.hide_or_quit(&ctx);
                }
                let min = egui::Button::new(RichText::new("—").size(14.0))
                    .fill(Color32::TRANSPARENT)
                    .min_size(Vec2::new(36.0, 28.0));
                if ui.add(min).on_hover_text(t("Свернуть", "Minimize")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            });
        });
    }

    // ── Карточка статуса ────────────────────────────────────────────────────
    pub(super) fn status_card(&mut self, ui: &mut egui::Ui, state: State) {
        let manual_secs = manual::elapsed();
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let time = ui.input(|i| i.time) as f32;
            ui.horizontal(|ui| {
                let (color, title) = match state {
                    State::Recording => (RED, t("Запись активна", "Recording")),
                    State::Stopped => (MUTED, t("Запись остановлена", "Recording stopped")),
                    State::Failed => (ORANGE, t("Ошибка записи", "Recording error")),
                };
                // Точка с мягкой пульсацией во время записи.
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                if state == State::Recording {
                    let k = 0.5 + 0.5 * (time * 3.0).sin();
                    ui.painter().circle_filled(r.center(), 5.0 + 3.0 * k, color.gamma_multiply(0.3 * k));
                }
                ui.painter().circle_filled(r.center(), 5.0, color);
                ui.label(RichText::new(title).size(17.0).strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(secs) = manual_secs {
                        // Индикатор ручной записи.
                        let blink = (time * 2.0).sin() > -0.3;
                        let txt = format!("{} REC {}", if blink { "●" } else { " " }, fmt_clock(secs));
                        ui.add(egui::Button::new(RichText::new(txt).strong().color(Color32::WHITE)).fill(RED).sense(Sense::hover()));
                    } else {
                        let a = &self.applied;
                        let res = if a.resolution == 0 { String::new() } else { format!("{}p · ", a.resolution) };
                        let codec = if a.ten_bit { "HEVC 10" } else if a.codec == "hevc" { "HEVC" } else { "H.264" };
                        ui.label(muted(tf!(
                            "{res}{} fps · {codec} · {} Мбит/с",
                            "{res}{} fps · {codec} · {} Mbps",
                            a.fps,
                            a.bitrate
                        )));
                    }
                });
            });

            let total = self.applied.seconds as f32;
            match state {
                State::Recording => {
                    let rec = recorder::recorded_secs().unwrap_or(0.0);
                    let mut text = if rec >= total {
                        tf!("Буфер заполнен · {}", "Buffer full · {}", fmt_len(self.applied.seconds))
                    } else {
                        tf!("Буфер заполняется · {} из {}", "Buffer filling · {} of {}", fmt_clock(rec), fmt_clock(total))
                    };
                    if let Some(src) = recorder::source_label() {
                        text += &format!("  ·  {src}");
                    }
                    ui.add(egui::Label::new(muted(text)).truncate());
                    progress(ui, rec / total, ACCENT);
                }
                State::Stopped => {
                    ui.label(muted(t(
                        "Буфер пуст — включите запись, чтобы сохранять повторы",
                        "Buffer is empty — start recording to save replays",
                    )));
                    progress(ui, 0.0, ACCENT);
                }
                State::Failed => {
                    let why = recorder::last_error().unwrap_or_else(|| {
                        t(
                            "ffmpeg завершился с ошибкой — подробности в журнале (⚙ Настройки)",
                            "ffmpeg exited with an error — see the log (⚙ Settings)",
                        )
                        .into()
                    });
                    ui.label(warn(why));
                    progress(ui, 0.0, ORANGE);
                }
            }

            // Живой предпросмотр того, что пишется.
            if self.applied.preview && (state == State::Recording || manual_secs.is_some()) {
                if let Some((pw, ph, px, seq)) = recorder::preview_frame(self.preview_seq) {
                    let img = egui::ColorImage::from_rgba_unmultiplied([pw as usize, ph as usize], &px);
                    match &mut self.preview_tex {
                        Some(t) if t.resolution() == [pw as usize, ph as usize] => t.set(img, egui::TextureOptions::LINEAR),
                        _ => self.preview_tex = Some(ui.ctx().load_texture("preview", img, egui::TextureOptions::LINEAR)),
                    }
                    self.preview_seq = seq;
                }
                if let Some(tex) = &self.preview_tex {
                    ui.add_space(4.0);
                    let w = ui.available_width();
                    let [tw, th] = tex.resolution();
                    let h = (w * th as f32 / tw.max(1) as f32).min(200.0);
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::new(h * tw as f32 / th.max(1) as f32, h)).corner_radius(8));
                    });
                }
            } else if self.preview_tex.is_some() {
                self.preview_tex = None;
            }

            // ffmpeg не найден или слишком старый — говорим прямо.
            if let Some(e) = crate::ffcheck::blocking_error() {
                ui.add_space(4.0);
                ui.label(warn(format!("⚠ {e}")));
            }

            ui.add_space(6.0);
            let w = ui.available_width();
            let save = egui::Button::new(
                RichText::new(t("💾  Сохранить повтор", "💾  Save replay")).size(16.0).strong().color(Color32::WHITE),
            )
            .fill(ACCENT)
            .corner_radius(10)
            .min_size(Vec2::new(w, 46.0));
            if ui.add_enabled(state == State::Recording, save).clicked() {
                recorder::save_replay();
            }
            ui.vertical_centered(|ui| {
                ui.label(muted(pretty_hotkey(&self.applied.hotkey)));
            });

            // Буфер и ручная запись — две независимые кнопки.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let half = (w - 8.0) / 2.0;
                let label = if state == State::Recording {
                    t("⏹  Остановить буфер", "⏹  Stop buffer")
                } else {
                    t("⏺  Начать буфер", "⏺  Start buffer")
                };
                let b = egui::Button::new(RichText::new(label).color(TEXT)).fill(CONTROL).corner_radius(10).min_size(Vec2::new(half, 34.0));
                let hint = tf!(
                    "Кольцевой буфер для мгновенных повторов · {}",
                    "Ring buffer for instant replays · {}",
                    pretty_hotkey(&self.applied.buffer_hotkey)
                );
                if ui.add(b).on_hover_text(hint).clicked() {
                    if state == State::Recording {
                        self.stop();
                    } else {
                        self.start();
                    }
                }
                let (label, fill) = if manual_secs.is_some() {
                    (t("⏹  Остановить запись", "⏹  Stop recording"), RED)
                } else {
                    (t("⏺  Ручная запись", "⏺  Manual recording"), CONTROL)
                };
                let b = egui::Button::new(RichText::new(label).color(if manual_secs.is_some() { Color32::WHITE } else { TEXT }))
                    .fill(fill)
                    .corner_radius(10)
                    .min_size(Vec2::new(half, 34.0));
                let hint = tf!("Обычная запись в файл · {}", "Regular recording to a file · {}", pretty_hotkey(&self.applied.record_hotkey));
                if ui.add(b).on_hover_text(hint).clicked() {
                    if manual_secs.is_some() {
                        manual::stop();
                    } else if let Err(e) = manual::start(&self.applied) {
                        status::log(tf!("Ручная запись не началась: {e:#}", "Manual recording failed to start: {e:#}"));
                    }
                }
            });

            // Нагрузка от программы.
            if let Some(st) = stats::get() {
                let gpu = if st.gpu_ok {
                    tf!(" · GPU {:.0}% · кодер {:.0}%", " · GPU {:.0}% · encoder {:.0}%", st.gpu_3d, st.gpu_enc)
                } else {
                    String::new()
                };
                ui.label(muted(tf!(
                    "Нагрузка: CPU {:.1}%{gpu} · RAM {}",
                    "Load: CPU {:.1}%{gpu} · RAM {}",
                    st.cpu,
                    fmt_size(st.ram_mb)
                )));
            }
        });
    }

    // ── Вкладки ─────────────────────────────────────────────────────────────
    pub(super) fn tabs(&mut self, ui: &mut egui::Ui) {
        let names = tabs();
        let w = ui.available_width() / names.len() as f32;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (i, name) in names.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
                let sel = self.cfg.ui_tab as usize == i;
                let color = if sel {
                    TEXT
                } else if resp.hovered() {
                    Color32::from_rgb(0xC5, 0xC8, 0xD0)
                } else {
                    MUTED
                };
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, *name, FontId::proportional(14.0), color);
                if sel {
                    let line = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 14.0, rect.bottom() - 3.0),
                        egui::pos2(rect.right() - 14.0, rect.bottom()),
                    );
                    ui.painter().rect_filled(line, 2, ACCENT);
                }
                if resp.clicked() && !sel {
                    // Вкладку запоминаем сразу, не трогая неприменённые настройки.
                    self.cfg.ui_tab = i as u8;
                    self.applied.ui_tab = i as u8;
                    self.save_settings();
                }
            }
        });
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, CONTROL));
        ui.add_space(10.0);
    }

    pub(super) fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), add);
        });
    }
}
