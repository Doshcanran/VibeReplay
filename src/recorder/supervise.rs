// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Надзиратель сессии: уборка буфера, место на диске, смерть ffmpeg, смена
//! окна/монитора/устройств/приложений → бесшовная смена процесса.

use super::*;

/// Больше стольких перезапусков за минуту — сдаёмся (что-то сломано всерьёз).
pub(crate) const MAX_RESTARTS_PER_MIN: usize = 5;

/// Запас между концом записи старого ffmpeg и началом нового при бесшовной
/// смене (лучше крошечная пауза, чем наложение кадров), секунд.
pub(crate) const HANDOVER_MARGIN: f64 = 0.4;

/// Запись останавливается сама: понятная причина — в журнал, уведомление
/// и окно (состояние «Ошибка записи»).
pub(crate) fn give_up(mut guard: std::sync::MutexGuard<'_, Option<Session>>, reason: String) {
    let Some(mut sess) = guard.take() else { return };
    drop(guard);
    *INFO.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    set_preview_spec(false, None);
    if let Some(p) = sess.proc.take() {
        p.kill();
    }
    if let Some((p, _)) = sess.pending.take() {
        p.kill();
    }
    remove_buffer(&sess.buf_dir);
    *LAST_ERROR.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason.clone());
    FAILED.store(true, Ordering::SeqCst);
    audio::reset_levels();
    status::log(tf!("Запись остановлена: {reason}", "Recording stopped: {reason}"));
    if sess.s.notifications {
        notify::simple(t("Запись остановлена", "Recording stopped"), &reason);
    }
    repaint();
}

/// Как сменить процесс.
pub(crate) enum Switch {
    /// Старый ffmpeg мёртв (или его окно закрылось) — запускаем новый сразу.
    Immediate { failure: bool, window_closed: bool },
    /// Старый работает: новый стартует параллельно, старый останавливается,
    /// когда новый начал писать, — без паузы и битых кадров.
    Handover,
}

/// Каждые 0,25 с: следит за ffmpeg, окном и аудиоустройствами, чистит старые
/// куски, при необходимости меняет процесс (буфер сохраняется).
pub(crate) fn supervise(stop: Arc<AtomicBool>) {
    let mut tick: u64 = 0;
    loop {
        std::thread::sleep(Duration::from_millis(250));
        tick += 1;
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(sess) = guard.as_mut() else { return };
        if !Arc::ptr_eq(&sess.stop, &stop) {
            return; // это уже другая сессия со своим надзирателем
        }
        let now = sess.started.elapsed().as_secs_f64();

        // 0. Узнаём сдвиг меток текущего процесса по его первому куску.
        let cur_gen = sess.proc.as_ref().map(|p| p.generation);
        let cur_has = cur_gen.is_some_and(|g| sess.has_data(g));
        if let Some(p) = sess.proc.as_mut() {
            if p.shift.is_none() && cur_has {
                p.shift = Some(p.offset - now);
                let lat = p.started.elapsed().as_secs_f64();
                sess.latency = lat.max(sess.latency * 0.7 + lat * 0.3);
            }
        }

        // 1. Идёт бесшовная смена: ждём первый кусок нового процесса.
        if let Some((mut np, label)) = sess.pending.take() {
            if sess.has_data(np.generation) {
                np.shift = Some(np.offset - now);
                let lat = np.started.elapsed().as_secs_f64();
                sess.latency = lat.max(sess.latency * 0.7 + lat * 0.3);
                if let Some(old) = sess.proc.replace(np) {
                    std::thread::spawn(move || old.stop_gracefully());
                }
                status::log(tf!("Переключено без паузы: {label}", "Switched seamlessly: {label}"));
                set_info(sess.buffer_from, &label);
                sess.source_label = label;
                audio::take_invalidated();
                repaint();
            } else if np.exited() || np.started.elapsed() > Duration::from_secs(12) {
                status::log(t("Новый источник не запустился — продолжаю запись прежнего", "New source failed to start — keeping the previous one"));
                std::thread::spawn(move || np.kill()); // ждать под SESSION нельзя
                sess.restarts.push(Instant::now());
            } else {
                sess.pending = Some((np, label));
            }
            continue;
        }

        // 1б. Место на диске буфера — раз в 5 с.
        if tick % 20 == 0 && sess.mem.is_none() {
            if let Some(free) = free_space(&sess.buf_dir) {
                if free < DISK_STOP {
                    give_up(
                        guard,
                        tf!(
                            "На диске буфера осталось {} МБ — запись остановлена. Освободите место или выберите другую папку буфера.",
                            "Only {} MB left on the buffer disk — recording stopped. Free up space or pick another buffer folder.",
                            free / 1_048_576
                        ),
                    );
                    return;
                }
                if free < DISK_WARN && !sess.disk_warned {
                    sess.disk_warned = true;
                    let msg = tf!("На диске буфера осталось {} ГБ", "Only {} GB left on the buffer disk", gb(free));
                    status::log(msg.clone());
                    if sess.s.notifications {
                        notify::simple(t("Мало места на диске", "Low disk space"), &msg);
                    }
                } else if free > DISK_WARN * 2 {
                    sess.disk_warned = false;
                }
            }
        }

        // 2. Уборка раз в секунду: оставляем нужное для сохранения + 20 с запаса.
        if tick % 4 == 0 {
            let keep = (sess.s.seconds / SEGMENT_SECS + 1 + 10) as usize;
            if let Some(m) = &sess.mem {
                m.trim(keep);
            } else if let Ok(segs) = list_segments(&sess.buf_dir) {
                if segs.len() > keep {
                    for old in &segs[..segs.len() - keep] {
                        let _ = std::fs::remove_file(old);
                    }
                }
            }
        }

        // 3. Нужна ли смена процесса и какая.
        let mut todo: Option<(String, Switch)> = None;
        match sess.proc.as_mut() {
            None => {
                todo = Some((t("повторная попытка запуска", "retrying start").into(), Switch::Immediate { failure: true, window_closed: false }))
            }
            Some(p) => {
                if p.window.is_some_and(|h| !sources::window_alive(h)) {
                    // Окно закрылось: старый процесс кадров больше не даст —
                    // сразу переходим на запасной монитор, без ожидания.
                    todo = Some((t("записываемое окно закрыто", "captured window closed").into(), Switch::Immediate { failure: false, window_closed: true }));
                } else if p.exited() {
                    let closed = p.window.is_some_and(|h| !sources::window_alive(h));
                    todo = Some(if closed {
                        (t("записываемое окно закрыто", "captured window closed").into(), Switch::Immediate { failure: false, window_closed: true })
                    } else {
                        (t("ffmpeg завершился", "ffmpeg exited").into(), Switch::Immediate { failure: true, window_closed: false })
                    });
                } else if audio::take_invalidated() {
                    todo = Some((t("ошибка аудиоустройства", "audio device error").into(), Switch::Handover));
                } else if tick % 4 == 0 {
                    // Раз в секунду: не сменился ли источник (окно открылось,
                    // закрылось, ушло в полноэкранный режим или вышло из него).
                    if let Ok(tg) = desired_target(&sess.s) {
                        if tg.arg != p.target {
                            let why = if p.window.is_some_and(|h| !sources::window_alive(h)) {
                                t("записываемое окно закрыто", "captured window closed").to_string()
                            } else {
                                tf!("источник → {}", "source → {}", tg.label)
                            };
                            todo = Some((why, Switch::Handover));
                        }
                    }
                    // Раз в 2 с: аудиоустройства по умолчанию.
                    if todo.is_none() && tick % 8 == 0 {
                        let (sys, mic) = wanted_devices(&sess.s);
                        if sys != p.sys_dev {
                            todo = Some((tf!("звук системы → «{}»", "system audio → “{}”", sys.unwrap_or_else(|| t("нет", "none").into())), Switch::Handover));
                        } else if mic != p.mic_dev {
                            todo = Some((tf!("микрофон → «{}»", "microphone → “{}”", mic.unwrap_or_else(|| t("нет", "none").into())), Switch::Handover));
                        } else if !sess.s.app_tracks.is_empty() {
                            let procs = sources::processes();
                            let now_pids: Vec<Option<u32>> =
                                sess.s.app_tracks.iter().map(|a| sources::root_pid(&a.exe, &procs)).collect();
                            if let Some(i) = (0..now_pids.len()).find(|&i| now_pids[i] != p.app_pids.get(i).copied().flatten()) {
                                let exe = &sess.s.app_tracks[i].exe;
                                todo = Some((
                                    if now_pids[i].is_some() {
                                        tf!("{exe} запущен — подключаю его звук", "{exe} started — attaching its audio")
                                    } else {
                                        tf!("{exe} закрыт", "{exe} closed")
                                    },
                                    Switch::Handover,
                                ));
                            }
                        }
                    }
                }
            }
        }
        let Some((reason, switch)) = todo else { continue };

        // 4. Защита от бесконечных перезапусков (считаются только сбои).
        if let Switch::Immediate { failure: true, .. } = switch {
            sess.restarts.retain(|t| t.elapsed() < Duration::from_secs(60));
            if sess.restarts.len() >= MAX_RESTARTS_PER_MIN {
                give_up(
                    guard,
                    t(
                        "ffmpeg несколько раз подряд завершился с ошибкой. Подробности — в журнале.",
                        "ffmpeg failed several times in a row. See the log for details.",
                    )
                    .into(),
                );
                return;
            }
            sess.restarts.push(Instant::now());
            // ffmpeg падает сразу после старта — вероятно, видеокарта не может
            // отдать кадры кодировщику напрямую. Пробуем совместимый режим.
            let early = sess.proc.as_ref().is_none_or(|p| p.started.elapsed() < Duration::from_secs(10));
            if early && !sess.safe_video {
                sess.safe_video = true;
                status::log(t("Видео: включаю совместимый режим (кадры через обычную память)", "Video: enabling compatibility mode (frames via system memory)"));
            }
        }

        status::log(tf!("Смена процесса записи: {reason}", "Switching recording process: {reason}"));
        let old_shift = sess.proc.as_ref().and_then(|p| p.shift).unwrap_or(0.0);
        sess.generation += 1;
        let generation = sess.generation;
        match switch {
            Switch::Handover => {
                // Метки нового процесса начнутся чуть позже, чем закончатся у
                // старого (он остановится, когда новый запишет первый кусок).
                let offset = now + old_shift + sess.latency + HANDOVER_MARGIN;
                match spawn_proc(sess, generation, Some(offset)) {
                    Ok(pair) => sess.pending = Some(pair),
                    Err(e) => status::log(tf!("Не удалось запустить новый источник: {e:#}", "Failed to start the new source: {e:#}")),
                }
            }
            Switch::Immediate { window_closed, .. } => {
                if let Some(p) = sess.proc.take() {
                    // Если ещё жив — аккуратно (без оборванного кадра), в фоне.
                    std::thread::spawn(move || p.stop_gracefully());
                }
                let offset = now + old_shift + 0.15;
                match spawn_proc(sess, generation, Some(offset)) {
                    Ok((p, label)) => {
                        sess.proc = Some(p);
                        status::log(tf!("Запись продолжается ({label}), буфер сохранён", "Recording continues ({label}), buffer kept"));
                        if window_closed && sess.s.notifications {
                            notify::simple(t("Окно закрыто", "Window closed"), &tf!("Продолжаю запись: {label}", "Recording continues: {label}"));
                        }
                        set_info(sess.buffer_from, &label);
                        sess.source_label = label;
                        audio::take_invalidated();
                    }
                    Err(e) => status::log(tf!("Не удалось перезапустить: {e:#}", "Restart failed: {e:#}")),
                }
            }
        }
        repaint();
    }
}

pub(crate) fn repaint() {
    if let Some(c) = status::ctx() {
        c.request_repaint();
    }
}

/// Что сейчас нужно захватывать по настройкам: окно, монитор полноэкранного
/// окна или монитор.
pub(crate) fn desired_target(s: &Settings) -> Result<Target> {
    if s.capture_window {
        if let Some(w) = sources::find_window(&s.window_exe, &s.window_title) {
            if let Some((mon, idx)) = sources::fullscreen_monitor(w.hwnd) {
                return Ok(Target {
                    monitor: mon,
                    arg: format!("hmonitor={mon}"),
                    window: Some(w.hwnd),
                    label: tf!("{} на весь экран → монитор {}", "{} fullscreen → monitor {}", w.exe, idx + 1),
                });
            }
            return Ok(Target {
                monitor: sources::monitor_of_window(w.hwnd),
                arg: format!("hwnd={}", w.hwnd),
                window: Some(w.hwnd),
                label: tf!("Окно: {}", "Window: {}", w.exe),
            });
        }
    }
    let idx = if s.capture_window { s.fallback_monitor } else { s.monitor };
    let m = sources::monitor(idx).context(t("монитор не найден", "monitor not found"))?;
    let label = if s.capture_window {
        tf!("Монитор {} (окно {} не открыто)", "Monitor {} ({} not running)", idx + 1, s.window_exe)
    } else {
        tf!("Монитор {}", "Monitor {}", idx + 1)
    };
    Ok(Target { monitor: m.handle, arg: format!("hmonitor={}", m.handle), window: None, label })
}

/// С каких устройств должен сейчас идти звук согласно настройкам.
pub(crate) fn wanted_devices(s: &Settings) -> (Option<String>, Option<String>) {
    let sys = if s.system_audio { audio::default_output_name() } else { None };
    let mic = if !s.mic {
        None
    } else if s.mic_device.is_empty() {
        audio::default_input_name()
    } else {
        audio::list_mics().into_iter().find(|m| *m == s.mic_device)
    };
    (sys, mic)
}
