// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Встроенный плеер — отдельное окно (viewport).

use super::*;

impl App {
    // ── Встроенный плеер ────────────────────────────────────────────────────
    pub(super) fn open_player(&mut self, p: &Path) {
        match Player::open(p, &config::resolve_ffmpeg(&self.applied.ffmpeg)) {
            Ok(pl) => {
                self.player = Some(pl);
                self.player_tex = None;
                self.seek_drag = None;
            }
            Err(e) => status::log(tf!("Не удалось открыть видео: {e:#}", "Failed to open video: {e:#}")),
        }
    }

    pub(super) fn player_window(&mut self, ctx: &egui::Context) {
        let Some(pl) = self.player.as_mut() else { return };
        let tex = &mut self.player_tex;
        let seek_drag = &mut self.seek_drag;
        let mut close = false;
        let name = pl.path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let icon = egui::IconData { rgba: tray::ICON_256.to_vec(), width: 256, height: 256 };
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("vibereplay-player"),
            egui::ViewportBuilder::default()
                .with_title(format!("VibeReplay — {name}"))
                .with_inner_size([1000.0, 640.0])
                .with_min_inner_size([480.0, 320.0])
                .with_icon(std::sync::Arc::new(icon)),
            |ui, _| {
                let ctx = ui.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
                // Клавиши: пробел — пауза, стрелки — ±5 с.
                if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    pl.toggle();
                }
                if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                    let p = pl.position();
                    pl.seek(p - 5.0);
                }
                if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                    let p = pl.position();
                    pl.seek(p + 5.0);
                }
                pl.tick();
                if let Some((px, fresh)) = pl.frame.as_mut() {
                    // Кадр от прежнего размера (окно только что изменилось) — пропускаем.
                    if *fresh && px.len() != pl.size.0 as usize * pl.size.1 as usize * 4 {
                        *fresh = false;
                    }
                    if *fresh {
                        *fresh = false;
                        // Кадры непрозрачные (alpha = 255) — байты RGBA и есть Color32,
                        // без попиксельного пересчёта (5 Мпикс × 30 раз в секунду).
                        let bytes = std::mem::take(px);
                        let mut bytes = std::mem::ManuallyDrop::new(bytes);
                        let (ptr, len, cap) = (bytes.as_mut_ptr(), bytes.len(), bytes.capacity());
                        debug_assert!(len % 4 == 0 && cap % 4 == 0);
                        // SAFETY: Color32 — repr(C) [u8; 4] с выравниванием 1; длина и
                        // ёмкость кратны 4 (кадр — w*h*4 байт, vec![0; n]).
                        let pixels = unsafe { Vec::from_raw_parts(ptr as *mut Color32, len / 4, cap / 4) };
                        let img = egui::ColorImage::new([pl.size.0 as usize, pl.size.1 as usize], pixels);
                        match tex {
                            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                            None => *tex = Some(ctx.load_texture("player", img, egui::TextureOptions::LINEAR)),
                        }
                    }
                }

                egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ui, |ui| {
                    let full = ui.max_rect();
                    let controls_h = 56.0;
                    let video = egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, full.max.y - controls_h));
                    // Картинка вписывается с сохранением пропорций; клик — пауза.
                    let ppp = ui.ctx().pixels_per_point();
                    pl.fit_to(video.width() * ppp, video.height() * ppp);
                    let (vw, vh) = (pl.size.0 as f32, pl.size.1 as f32);
                    let k = (video.width() / vw).min(video.height() / vh);
                    let r = egui::Rect::from_center_size(video.center(), Vec2::new(vw * k, vh * k));
                    let resp = ui.interact(video, ui.scope_id().with("video"), Sense::click());
                    if resp.clicked() {
                        pl.toggle();
                    }
                    match tex {
                        Some(t) => {
                            ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        None => {
                            ui.painter().text(video.center(), Align2::CENTER_CENTER, t("Загрузка…", "Loading…"), FontId::proportional(16.0), MUTED);
                        }
                    }

                    // Панель управления.
                    let bar = egui::Rect::from_min_max(egui::pos2(full.min.x, full.max.y - controls_h), full.max);
                    ui.painter().rect_filled(bar, 0, CARD);
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(12.0, 10.0))).layout(Layout::left_to_right(Align::Center)));
                    let ui = &mut child;
                    let play_txt = if pl.ended() { "⟲" } else if pl.playing { "⏸" } else { "▶" };
                    if ui.add(egui::Button::new(RichText::new(play_txt).size(16.0).color(Color32::WHITE)).fill(ACCENT).min_size(Vec2::new(40.0, 32.0))).clicked() {
                        pl.toggle();
                    }
                    let pos = pl.position() as f32;
                    let dur = pl.duration.max(0.1) as f32;
                    ui.label(RichText::new(format!("{} / {}", fmt_clock(seek_drag.unwrap_or(pos)), fmt_clock(dur))).color(TEXT).monospace());
                    // Справа: громкость, дорожка, внешние действия.
                    let right_w = 300.0 + if pl.tracks.len() > 1 { 150.0 } else { 0.0 };
                    ui.spacing_mut().slider_width = (ui.available_width() - right_w).max(80.0);
                    let mut v = seek_drag.unwrap_or(pos);
                    let r = ui.add(egui::Slider::new(&mut v, 0.0..=dur).show_value(false));
                    if r.dragged() {
                        *seek_drag = Some(v);
                    }
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        pl.seek(v as f64);
                        *seek_drag = None;
                    }
                    if pl.tracks.len() > 1 {
                        let mut tr = pl.track;
                        egui::ComboBox::from_id_salt("player-track").width(130.0).selected_text(pl.tracks[tr].clone()).show_ui(ui, |ui| {
                            for (i, name) in pl.tracks.iter().enumerate() {
                                ui.selectable_value(&mut tr, i, name);
                            }
                        });
                        if tr != pl.track {
                            pl.set_track(tr);
                        }
                    }
                    ui.label(RichText::new("🔊").color(TEXT));
                    ui.spacing_mut().slider_width = 80.0;
                    let mut vol = pl.volume;
                    if ui.add(egui::Slider::new(&mut vol, 0.0..=1.5).show_value(false)).changed() {
                        pl.set_volume(vol);
                    }
                    if ui.button("📁").on_hover_text(t("Показать в папке", "Show in folder")).clicked() {
                        crate::shell::show_in_folder(&pl.path);
                    }
                    if ui.button("↗").on_hover_text(t("Открыть в плеере Windows", "Open in the Windows player")).clicked() {
                        crate::shell::open_file(&pl.path);
                    }
                });
                if pl.playing {
                    ctx.request_repaint_after(Duration::from_millis(15));
                }
            },
        );
        if close {
            self.player = None;
            self.player_tex = None;
            self.seek_drag = None;
        }
    }
}
