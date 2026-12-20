// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Сборка команды ffmpeg (захват, звук по именованным каналам, фильтры,
//! кодировщики) и запуск процесса. Общее для буфера и ручной записи.

use super::*;

/// Подготовленная команда ffmpeg: входы (экран/окно + звук), фильтры и
/// кодировщики — всё, кроме выхода. Общая для буфера и ручной записи.
pub(crate) struct Prepared {
    pub cmd: Command,
    pipes: Vec<String>,
    writers: Vec<(std::fs::File, audio::Feed)>,
    streams: Vec<Streams>,
    sys_dev: Option<String>,
    mic_dev: Option<String>,
    app_pids: Vec<Option<u32>>,
    /// Предпросмотр: источник gfxcapture, ширина, высота, 10 бит.
    preview: Option<(String, u32, u32, bool)>,
    pub enc: Encoder,
    pub hdr: bool,
}

/// Запущенный ffmpeg с его звуком.
pub(crate) struct Launched {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub pipes: Vec<String>,
    pub streams: Vec<Streams>,
    pub sys_dev: Option<String>,
    pub mic_dev: Option<String>,
    pub app_pids: Vec<Option<u32>>,
    /// ffmpeg предпросмотра (останавливается вместе с основным).
    /// Что показывать в предпросмотре (если он включён).
    pub preview: Option<PreviewSpec>,
}

/// Размер кадра для настроек: выбранный монитор, а в режиме окна —
/// запасной монитор (окно вписывается в него с полями).
pub(crate) fn frame_size(s: &Settings) -> Result<(u32, u32)> {
    let m = sources::monitor(if s.capture_window { s.fallback_monitor } else { s.monitor })
        .context("не найден ни один монитор")?;
    Ok(scaled_size(m.width, m.height, s.resolution))
}

pub(crate) fn prepare(
    s: &Settings,
    ffmpeg: &str,
    target: &Target,
    out_size: (u32, u32),
    safe_video: bool,
) -> Result<Prepared> {
    let lay = audio_layout(s);
    let procs = sources::processes();
    // PID приложений (None — не запущено) и приложение, исключённое из системы.
    let app_pids: Vec<Option<u32>> = s.app_tracks.iter().map(|a| sources::root_pid(&a.exe, &procs)).collect();
    let excluded = s
        .app_tracks
        .iter()
        .zip(&app_pids)
        .find(|(a, p)| a.exclude && p.is_some())
        .map(|(a, p)| (a.exe.clone(), p.unwrap()));

    let mut streams = Vec::new();
    let (mut sys_dev, mut mic_dev) = (None, None);
    // Для каждого источника — поток сэмплов или None (тогда тишина).
    let mut feeds: Vec<Option<audio::Feed>> = Vec::new();
    for src in &lay.sources {
        let r = match src {
            Src::System => match &excluded {
                // Весь звук системы, кроме исключённого приложения.
                Some((exe, pid)) => appaudio::start(*pid, true, exe),
                None => audio::start_system(),
            }
            .map(|(f, st)| {
                sys_dev = Some(audio::default_output_name().unwrap_or_else(|| f.device.clone()));
                (f, st)
            }),
            Src::Mic => audio::start_mic(&s.mic_device).map(|(f, st)| {
                mic_dev = Some(f.device.clone());
                (f, st)
            }),
            Src::App(i) => match app_pids[*i] {
                Some(pid) => appaudio::start(pid, false, &s.app_tracks[*i].exe),
                None => Err(anyhow::anyhow!(t("не запущено", "not running"))),
            },
        };
        match r {
            Ok((f, st)) => {
                feeds.push(Some(f));
                streams.push(st);
            }
            Err(e) => {
                let name = src.title(s);
                match src {
                    Src::App(_) => status::log(tf!("Дорожка «{name}»: {e:#} — пишу тишину", "Track “{name}”: {e:#} — recording silence")),
                    _ => status::log(tf!("«{name}» отключён: {e:#}", "“{name}” disabled: {e:#}")),
                }
                feeds.push(None);
            }
        }
    }

    // 10 бит: HEVC Main10. HDR-метки (BT.2020 / PQ) — только если монитор
    // источника сейчас в режиме HDR, иначе это 10-битное SDR (меньше «ступенек»).
    let ten_bit = s.ten_bit;
    let hdr = ten_bit && gpu::is_hdr_monitor(target.monitor);
    let codec = if ten_bit { "hevc" } else { s.codec.as_str() };

    let mut cmd = Command::new(ffmpeg);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped()) // для команды «q» — аккуратной остановки
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // VIBEREPLAY_FFMPEG_LOGLEVEL=verbose — подробный журнал ffmpeg (диагностика).
    let level = std::env::var("VIBEREPLAY_FFMPEG_LOGLEVEL").unwrap_or_else(|_| "error".into());
    cmd.args(["-hide_banner", "-loglevel", &level, "-nostats", "-y"]);

    // Вход 0: экран или окно через Windows Graphics Capture. Размер кадра
    // фиксирован: окно вписывается с сохранением пропорций.
    let (w, h) = out_size;
    // Масштабирование в gfxcapture (scale_aspect) — проход шейдера на каждый
    // кадр: ~16 % 3D-нагрузки на 3440×1440@60 даже при совпадающем размере.
    // Если пишется монитор ровно в его разрешении, масштабировать нечего —
    // режим crop даёт тот же кадр за ~2 % (замер). Полноэкранная игра тоже
    // пишется через свой монитор (hmonitor=…), так что и её это касается.
    let native = target.arg.starts_with("hmonitor=")
        && sources::monitors()
            .iter()
            .find(|m| m.handle == target.monitor)
            .is_some_and(|m| (m.width & !1, m.height & !1) == (w, h));
    let resize = if native { "crop" } else { "scale_aspect" };
    // max_framerate — минимальный интервал между кадрами WGC. Кадры экрана
    // приходят с дрожанием, и при пределе ровно 1/60 с часть из них приходит
    // «раньше срока» и выбрасывается: на мониторе 60 Гц выходило ~46 кадров/с
    // вместо 60. С запасом 25 % — 59–60 (замер: 66 → 57, 75 → 59, 120 → 58).
    let max_fps = s.fps * 5 / 4;
    cmd.args(["-f", "lavfi", "-i"]).arg(format!(
        "gfxcapture={}:max_framerate={}:width={w}:height={h}:resize_mode={resize}:capture_cursor=1{}",
        target.arg,
        max_fps,
        if ten_bit { ":output_fmt=10bit" } else { "" }
    ));

    // Входы 1..: звук. Каждый источник из настроек даёт вход — именованный
    // канал или тишину (устройство недоступно, приложение не запущено). Так
    // число дорожек не меняется при перезапусках и буфер остаётся склеиваемым.
    let mut pipes = Vec::new();
    let mut writers = Vec::new();
    let mut chains: Vec<String> = Vec::new();
    for (src, feed) in lay.sources.iter().zip(feeds) {
        match feed {
            Some(f) => {
                let (path, server) = pipe::create()?;
                cmd.args(["-f", "f32le"])
                    .args(["-ar", &f.sample_rate.to_string(), "-ac", &f.channels.to_string()])
                    .args(["-i", &path]);
                pipes.push(path);
                writers.push((server, f));
            }
            None => {
                cmd.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
            }
        }
        let (vol, denoise) = match src {
            Src::System => (s.system_volume, ""),
            // Шумоподавление микрофона: срез гула ниже 80 Гц + спектральное
            // подавление постоянного шума (вентиляторы, фон).
            Src::Mic => (s.mic_volume, if s.noise_suppression { "highpass=f=80,afftdn=nr=14:nf=-40:tn=1," } else { "" }),
            Src::App(i) => (s.app_tracks[*i].volume, ""),
        };
        chains.push(format!("{denoise}volume={vol:.2}"));
    }

    let mut agraph: Option<String> = None;
    let mut amaps: Vec<String> = Vec::new();
    if !chains.is_empty() {
        // Каждый источник → 48 кГц стерео [s<i>], затем раздаём его в микс
        // [m<i>] и/или на отдельную дорожку [t<i>].
        let mut graph = String::new();
        for (i, c) in chains.iter().enumerate() {
            graph += &format!(
                "[{}:a]{c},aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[s{i}];",
                i + 1
            );
            let mut outs = Vec::new();
            if lay.mix.contains(&i) {
                outs.push(format!("[m{i}]"));
            }
            if lay.tracks.contains(&Track::Src(i)) {
                outs.push(format!("[t{i}]"));
            }
            match outs.len() {
                2 => graph += &format!("[s{i}]asplit=2{}{};", outs[0], outs[1]),
                1 => graph += &format!("[s{i}]anull{};", outs[0]),
                _ => graph += &format!("[s{i}]anullsink;"),
            }
        }
        if lay.tracks.contains(&Track::Mix) {
            let ins: String = lay.mix.iter().map(|i| format!("[m{i}]")).collect();
            if lay.mix.len() == 1 {
                graph += &format!("{ins}anull[mix];");
            } else {
                graph += &format!("{ins}amix=inputs={}:duration=longest:normalize=0[mix];", lay.mix.len());
            }
        }
        agraph = Some(graph.trim_end_matches(';').to_string());
        for tr in &lay.tracks {
            amaps.push(match tr {
                Track::Mix => "[mix]".to_string(),
                Track::Src(i) => format!("[t{i}]"),
            });
        }
    }

    // Кадры из gfxcapture лежат в видеопамяти (D3D11). NVENC и AMF берут их
    // напрямую; QSV — через отображение в свой формат; процессорному
    // кодировщику и совместимому режиму их нужно скачать в обычную память.
    let enc = gpu::resolve(&s.encoder);
    // 4:4:4: цвет в полном разрешении. В 4:2:0 один цветовой отсчёт на 2×2
    // пикселя — мелкий цветной текст (счётчики, интерфейс игр) расплывается.
    // Замер на тексте при 50 Мбит/с: PSNR 26,8 → 47,1 дБ, нагрузка кодера та
    // же. Плеер Windows, браузеры и Discord такое не открывают — поэтому
    // настройка. AMF 4:4:4 не умеет, у QSV зависит от поколения — только NVENC
    // и процессор; 10 бит и совместимый режим остаются 4:2:0.
    let chroma444 = s.chroma444 && !ten_bit && !safe_video && matches!(enc, Encoder::Nvenc | Encoder::Cpu);
    let vf = if safe_video || enc == Encoder::Cpu {
        Some(match (ten_bit, enc) {
            (true, Encoder::Cpu) => "hwdownload,format=x2bgr10le,format=yuv420p10le",
            (true, _) => "hwdownload,format=x2bgr10le,format=p010le",
            (false, Encoder::Cpu) if chroma444 => "hwdownload,format=bgra,format=yuv444p",
            (false, _) => "hwdownload,format=bgra,format=nv12",
        })
    } else if enc == Encoder::Qsv {
        Some("hwmap=derive_device=qsv,format=qsv")
    } else {
        None
    };
    // Предпросмотр делает отдельный крошечный ffmpeg (см. launch): тот же
    // источник сразу в 384 px и 4 кадра/с. Основную запись он не трогает.
    let preview = s.preview.then(|| {
        let pw = 384u32;
        let ph = ((pw as u64 * h as u64 / w.max(1) as u64) as u32).max(2) & !1;
        (target.arg.clone(), pw, ph, ten_bit)
    });
    let mut graphs: Vec<String> = Vec::new();
    if let Some(vf) = vf {
        cmd.args(["-filter:v", vf]);
    }
    let vmap = "0:v".to_string();
    if let Some(a) = agraph {
        graphs.push(a);
    }
    if !graphs.is_empty() {
        cmd.args(["-filter_complex", &graphs.join(";")]);
    }
    cmd.args(["-map", &vmap]);
    for m in &amaps {
        cmd.args(["-map", m]);
    }
    if !amaps.is_empty() {
        cmd.args(["-c:a", "aac", "-b:a", "192k"]);
    }
    cmd.args(["-c:v", &enc.ffmpeg_name(codec)]);
    match enc {
        Encoder::Nvenc => cmd.args(["-preset", "p4", "-tune", "hq", "-rc", "vbr", "-forced-idr", "1"]),
        Encoder::Amf => cmd.args(["-quality", "balanced", "-rc", "vbr_peak"]),
        Encoder::Qsv => cmd.args(["-preset", "medium"]),
        Encoder::Cpu => cmd.args(["-preset", "veryfast"]),
    };
    if s.low_memory {
        // Экономия памяти: B-кадры и задержка вывода держат в памяти очередь
        // кадров. Замер (NVENC, 3440×1440@60): ffmpeg 344 → 145 МБ рабочего
        // набора, 930 → 396 МБ выделенной памяти. Сжатие ~5–10 % хуже.
        cmd.args(["-bf", "0"]);
        if enc == Encoder::Nvenc {
            cmd.args(["-surfaces", "4", "-delay", "0"]);
        }
    }
    if chroma444 && enc == Encoder::Nvenc {
        // NVENC сам переводит BGRA из захвата в YUV; rgb_mode=yuv444 — без
        // прореживания цвета.
        let profile = if codec == "hevc" { "rext" } else { "high444p" };
        cmd.args(["-profile:v", profile, "-rgb_mode", "yuv444"]);
    }
    if ten_bit {
        cmd.args(["-profile:v", "main10"]);
        if hdr {
            cmd.args(["-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc"]);
        } else {
            cmd.args(["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709"]);
        }
    }
    let gop = s.fps * SEGMENT_SECS;
    cmd.args(["-b:v", &format!("{}M", s.bitrate)])
        .args(["-maxrate", &format!("{}M", s.bitrate * 3 / 2)])
        .args(["-bufsize", &format!("{}M", s.bitrate * 2)])
        .args(["-g", &gop.to_string()])
        .args(["-force_key_frames", &format!("expr:gte(t,n_forced*{SEGMENT_SECS})")]);

    Ok(Prepared { cmd, pipes, writers, streams, sys_dev, mic_dev, app_pids, preview, enc, hdr })
}

/// Запускает подготовленный ffmpeg: Job Object, журнал ошибок, звук в каналы.
pub(crate) fn launch(p: Prepared, ffmpeg: &str) -> Result<Launched> {
    let Prepared { mut cmd, pipes, writers, streams, sys_dev, mic_dev, app_pids, preview, .. } = p;

    let mut child = cmd
        .spawn()
        .with_context(|| tf!("не удалось запустить «{ffmpeg}» — установлен ли ffmpeg?", "failed to start “{ffmpeg}” — is ffmpeg installed?"))?;
    kill_with_parent(&child);
    let stdin = child.stdin.take();


    // Ошибки ffmpeg — в журнал окна.
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            status::log(format!("ffmpeg: {line}"));
        }
    });

    let ffmpeg_pid = child.id();
    for (server, feed) in writers {
        pipe::spawn_writer(server, feed, ffmpeg_pid);
    }
    Ok(Launched { child, stdin, pipes, streams, sys_dev, mic_dev, app_pids, preview })
}

/// Запускает звук и ffmpeg для сессии. `offset` — метка времени первого
/// кадра (продолжение буфера). Возвращает процесс и подпись источника.
pub(crate) fn spawn_proc(sess: &Session, generation: u32, offset: Option<f64>) -> Result<(Proc, String)> {
    let s = &sess.s;
    let target = desired_target(s)?;
    let mut prep = prepare(s, &sess.ffmpeg, &target, sess.out_size, sess.safe_video)?;
    let (enc, hdr) = (prep.enc, prep.hdr);

    // Продолжение буфера: метки времени идут дальше, куски — с номером
    // поколения в имени, чтобы порядок файлов совпадал с хронологией.
    if let Some(off) = offset {
        prep.cmd.args(["-output_ts_offset", &format!("{off:.3}")]);
    }
    // Куски по SEGMENT_SECS. Метки времени НЕ сбрасываем — тогда куски
    // потом склеиваются простой конкатенацией.
    if sess.mem.is_some() {
        // Буфер в памяти: один поток MPEG-TS в stdout, программа режет его
        // по ключевым кадрам; PAT/PMT у каждого кадра — кусок декодируется с начала.
        prep.cmd.args(["-f", "mpegts", "-mpegts_flags", "+pat_pmt_at_frames", "pipe:1"]).stdout(Stdio::piped());
    } else {
        prep.cmd
            .args(["-f", "segment", "-segment_time", &SEGMENT_SECS.to_string()])
            .args(["-segment_format", "mpegts"])
            .arg(sess.buf_dir.join(format!("seg_{generation:05}_%06d.ts")));
    }

    let mut l = launch(prep, &sess.ffmpeg)?;
    if let (Some(m), Some(out)) = (&sess.mem, l.child.stdout.take()) {
        m.attach(generation, out);
    }
    set_preview_spec(false, l.preview.clone());
    let label = format!(
        "{} · {}{}{}",
        target.label,
        enc.title(),
        if hdr { " · HDR" } else if s.ten_bit { " · 10 bit" } else { "" },
        if sess.safe_video { t(" (совм.)", " (compat)") } else { "" }
    );
    let proc = Proc {
        child: l.child,
        stdin: l.stdin,
        started: Instant::now(),
        generation,
        offset: offset.unwrap_or(0.0),
        shift: None,
        target: target.arg,
        pipes: l.pipes,
        _streams: l.streams,
        window: target.window,
        sys_dev: l.sys_dev,
        mic_dev: l.mic_dev,
        app_pids: l.app_pids,
    };
    Ok((proc, label))
}

/// Кладёт ffmpeg в Job Object с KILL_ON_JOB_CLOSE: если наша программа
/// завершится как угодно (закрыли, убили процесс), ffmpeg умрёт тоже.
pub(crate) fn kill_with_parent(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        );
        AssignProcessToJobObject(job, child.as_raw_handle() as _);
        // Хэндл job намеренно не закрываем: он закроется вместе с процессом.
    }
}
