//! The encode worker: the whole child-process pipeline on a background
//! thread. Started by the Encode page, the queue and `--headless`; talks to
//! the UI only through `WorkerEvent`s, so it never touches egui state. The
//! JobLog below it is its persistent on-disk twin of the UI log.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;
use essencoder_core::encode::{
    build_encode_args_with_zones_cfg, fit_zones_arg, AudioMode, Container, GrainMode, RateControl,
    ZONES_ARG_MAX_CHARS,
};
use essencoder_core::filters::render_vpy;
use essencoder_core::progress::parse_progress_line;

use super::audio_pass::{self, OpusTrack};
use super::encode_tab::{EncodeDoneReport, EncodeRun};
use super::grain_pass::{grain_table_pass, GrainPass};
use super::hdr_extract::{
    extract_dolby_vision, extract_hdr10plus, guard_dovi_crop, run_dovi_tool, DoviExtract,
    DoviOutcome, DoviToolRun, DynCache, Hdr10PlusExtract, LayerOutcome,
};
use super::page_paths::{dyn_meta_temp_path, mux_temp_path, vpy_path_for};
use super::prep::{display_command, note_command, run_prep_tool_lines, Prep};
use super::vs_probe::{
    lsmas_index_file, probe_ffprobe, refresh_vapoursynth_plugins, vapoursynth_paths,
    vapoursynth_root,
};
use super::WorkerEvent;

/// Persistent per-encode log (`data/logs/encode-<epoch>.log`) so a failure
/// that happens while nobody is watching the window can still be read after
/// the fact. Flushed per line: survives a force-quit of the app. A missing
/// log directory is never fatal - logging just silently stays off.
pub(crate) struct JobLog {
    writer: Mutex<Option<std::io::BufWriter<std::fs::File>>>,
    path: Option<PathBuf>,
    started: Instant,
}

impl JobLog {
    fn open(started: Instant) -> Self {
        let dir = essencoder_tools::paths::data_dir().join("logs");
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let path = dir.join(format!("encode-{epoch}.log"));
        let writer = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::File::create(&path))
            .ok()
            .map(std::io::BufWriter::new);
        let logged = writer.is_some();
        Self {
            writer: Mutex::new(writer),
            path: logged.then_some(path),
            started,
        }
    }

    pub(crate) fn line(&self, msg: &str) {
        use std::io::Write;
        if let Some(w) = self.writer.lock().unwrap().as_mut() {
            let _ = writeln!(w, "[{:>7.1}s] {msg}", self.started.elapsed().as_secs_f64());
            let _ = w.flush();
        }
    }
}

/// Encode pipeline on a background thread, shared by the GUI pages and the
/// `--headless` CLI mode: probe when needed, filter pipeline (.vpy + vspipe),
/// dynamic HDR extraction, encoder, mux. Every step is reported as a
/// `WorkerEvent`, the run honours `EncodeRun::cancel`, and it always ends
/// with an `EncodeDone` report.
pub(crate) fn spawn_worker(
    run: EncodeRun,
    tx: crossbeam_channel::Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let EncodeRun {
            encoder,
            source,
            mut output,
            mut settings,
            sample,
            dims,
            frame_count,
            video_info,
            ffprobe,
            dovi_tool,
            hdr10plus_tool,
            svt_fg,
            svt_scd,
            job_id,
            cancel,
            pids: pid_slot,
            grain_pids: grain_slot,
            audio_pids: audio_pid_slot,
            audio_registry,
        } = run;
        let started = Instant::now();
        let log = Arc::new(JobLog::open(started));
        // Last line of defence, ahead of every use of `output` (mux temp,
        // final file, done report): a persisted queue job or a headless
        // call can carry a name that contradicts its container - the
        // reported bug where an MKV job wrote a `.webm`. The container
        // wins, so the extension always matches what was chosen.
        let fitted = settings.container.fit_path(&output);
        let rename_note = if fitted != output {
            let msg = format!(
                "output name fitted to the {} container: {} -> {}",
                settings.container.label(),
                output.display(),
                fitted.display()
            );
            output = fitted;
            Some(msg)
        } else {
            None
        };
        log.line("=== encode started ===");
        log.line(&format!("source: {}", source.display()));
        log.line(&format!("output: {}", output.display()));
        log.line(&format!("encoder: {}", encoder.display()));
        if let Some(id) = job_id {
            log.line(&format!("queue job #{id}"));
        }
        let log_send = log.clone();
        let send = |event: WorkerEvent| {
            match &event {
                WorkerEvent::EncodeLine(msg) => log_send.line(msg),
                // Command lines belong in the log file too: it is what the
                // field reads back after a run nobody watched.
                WorkerEvent::CommandLine(line) => {
                    log_send.line(&format!("command [final pass]: {line}"));
                }
                WorkerEvent::JobCommand { label, line } => {
                    log_send.line(&format!("command [{label}]: {line}"));
                }
                _ => {}
            }
            tx.send(event).ok();
            ctx.request_repaint();
        };
        if let Some(p) = &log.path {
            send(WorkerEvent::EncodeLine(format!(
                "logging to {}",
                p.display()
            )));
        }
        if let Some(msg) = rename_note {
            send(WorkerEvent::EncodeLine(msg));
        }
        let fail = |why: String, output: &Path| {
            log.line(&format!("FAILED: {why}"));
            send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                cancelled: false,
                ok: false,
                why,
                output: output.to_path_buf(),
                size_bytes: 0,
                secs: 0,
                job_id,
                log_path: log.path.clone().unwrap_or_default(),
                warning: None,
            })));
        };
        // A Cancel click during a preparation stage (HDR extraction, source
        // indexing) ends the job here - the same "Cancelled" report shape
        // the later stages use, so the queue and the page show one story.
        let fail_cancelled = |stage: &str, output: &Path| {
            log.line(&format!("FAILED: cancelled during {stage}"));
            send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                cancelled: true,
                ok: false,
                why: format!("cancelled during {stage}"),
                output: output.to_path_buf(),
                size_bytes: 0,
                secs: started.elapsed().as_secs(),
                job_id,
                log_path: log.path.clone().unwrap_or_default(),
                warning: None,
            })));
        };

        // Queued jobs carry no cached probe: fetch the dimensions
        // (needed by the filters), the frame count (progress total),
        // the color metadata (flags for the y4m pipe) and the HDR
        // profile (dynamic layer extraction).
        let mut dims = dims;
        let mut frame_count = frame_count;
        let mut video = video_info;
        let need_probe = dims.is_none() || frame_count.is_none() || video.is_none();
        if need_probe {
            if let Some(ffprobe) = &ffprobe {
                match probe_ffprobe(ffprobe, &source) {
                    Ok(info) => {
                        if dims.is_none() && info.width > 0 && info.height > 0 {
                            dims = Some((info.width, info.height));
                        }
                        if frame_count.is_none() {
                            frame_count = info.frame_count;
                        }
                        if video.is_none() {
                            video = Some(info);
                        }
                    }
                    Err(err) => send(WorkerEvent::EncodeLine(format!(
                        "probing the source failed: {err}"
                    ))),
                }
            }
        }

        // The optional Opus audio encode (Audio page "Add this audio to
        // the queue" also feeds it): the plan signature is only
        // computable now - it depends on which chosen tracks the source
        // really has. Ask the registry: owner -> start the pass right
        // here beside the encoder (hours of video leave plenty of room
        // for minutes of audio, and the mux mounts the finished files
        // when both are through); joiner -> the mux waits for the
        // already-running pass's result instead of cooking twice.
        let mut audio_rx: Option<std::sync::mpsc::Receiver<Result<Vec<OpusTrack>, String>>> = None;
        let mut audio_why: Option<String> = None;
        if settings.container == Container::Mkv && settings.audio.opus.reencode {
            let ffmpeg = ffprobe
                .as_ref()
                .map(|p| p.with_file_name("ffmpeg.exe"))
                .filter(|p| p.is_file());
            match (ffmpeg, video.as_ref()) {
                (Some(exe), Some(info)) => {
                    if let Some((tracks, sig)) =
                        audio_pass::wanted(true, &source, info, &settings.audio)
                    {
                        let (slot, owned) = audio_registry.claim_or_join(&sig);
                        let (txa, rxa) = std::sync::mpsc::channel();
                        if owned {
                            send(WorkerEvent::AudioStarted);
                            send(WorkerEvent::EncodeLine(format!(
                                "audio: encoding {} track(s) to Opus beside the video \
                                 (FLAC -> measure -> libopus, tracks at once)",
                                tracks.len()
                            )));
                            let req = audio_pass::AudioPassReq {
                                ffmpeg: exe,
                                source: source.clone(),
                                cache_dir: essencoder_core::caches::CacheKind::Opus
                                    .dir(&essencoder_tools::paths::data_dir()),
                                opus: settings.audio.opus.clone(),
                                tracks,
                                sig: sig.clone(),
                                cancel: cancel.clone(),
                                pids: audio_pid_slot.clone(),
                            };
                            let tx_ev = tx.clone();
                            let ctx_ev = ctx.clone();
                            let log_ev = log.clone();
                            let registry = audio_registry.clone();
                            std::thread::spawn(move || {
                                // Same contract as the worker's own `send`
                                // above: every status line lands in the
                                // job's log file, not only in the window.
                                // The audio pass runs beside a video
                                // encode that can take hours, so its
                                // per-track lines are exactly what a field
                                // report needs afterwards.
                                let send: Arc<dyn Fn(WorkerEvent) + Send + Sync> =
                                    Arc::new(move |ev: WorkerEvent| {
                                        match &ev {
                                            WorkerEvent::EncodeLine(msg) => log_ev.line(msg),
                                            WorkerEvent::CommandLine(line) => {
                                                log_ev
                                                    .line(&format!("command [final pass]: {line}"));
                                            }
                                            WorkerEvent::JobCommand { label, line } => {
                                                log_ev.line(&format!("command [{label}]: {line}"));
                                            }
                                            _ => {}
                                        }
                                        tx_ev.send(ev).ok();
                                        ctx_ev.request_repaint();
                                    });
                                let result = audio_pass::run(&req, send.clone());
                                if let Err(why) = &result {
                                    // Through `send`: the file AND the
                                    // window (a failed audio pass must not
                                    // be readable in the file only).
                                    send(WorkerEvent::EncodeLine(format!(
                                        "audio pass ended: {why}"
                                    )));
                                }
                                // The lanes listen to AudioDone to stop
                                // their bar; the registry slot hands the
                                // files to whoever waits on this plan,
                                // then the plan is forgotten (a re-run is
                                // an Opus cache hit, for free).
                                send(WorkerEvent::AudioDone(result.clone()));
                                *slot.result.lock().unwrap() = Some(result.clone());
                                registry.release(&sig);
                                txa.send(result).ok();
                            });
                        } else {
                            send(WorkerEvent::EncodeLine(
                                "audio: joining the Opus encode already running for this audio"
                                    .to_string(),
                            ));
                            // The mux reads one channel shape: a small
                            // waiter relays the running pass's result.
                            std::thread::spawn(move || loop {
                                if let Some(r) = slot.result.lock().unwrap().clone() {
                                    txa.send(r).ok();
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(250));
                            });
                        }
                        audio_rx = Some(rxa);
                    }
                }
                (None, Some(_)) if settings.audio.mode == AudioMode::Select => {
                    // One statement of the fact here; the warning that
                    // rides with the finished job (audio_why) carries
                    // what it cost. Both in the same second used to
                    // say the same sentence twice, in two tenses.
                    send(WorkerEvent::EncodeLine(
                        "audio: ffmpeg not found - the Opus encode is skipped".to_string(),
                    ));
                    audio_why = Some(
                        "the Opus encode could not start (ffmpeg not found) - tracks \
                         were copied instead"
                            .to_string(),
                    );
                }
                _ => {}
            }
        }

        // Crop geometry: the pipeline path (below) crops with core.std.Crop
        // inside the `.vpy`; a direct file input uses the encoder's own
        // --crop. Both sides of Auto-Boost then see the exact same frames.
        // A raw source (.y4m, .ivf, ...) is the exception: the encoder's
        // --crop is refused there, so a crop alone must force the pipe.
        let crop_needs_pipe = settings.filters.crop.is_active()
            && !essencoder_core::crop::encoder_supports_native_crop(&source);
        if crop_needs_pipe && !settings.filters.active() {
            send(WorkerEvent::EncodeLine(
                "crop on a raw video input: using the VapourSynth pipe (std.Crop) - the encoder's own --crop needs a container file"
                    .to_string(),
            ));
        }
        let use_pipe = settings.filters.active() || crop_needs_pipe;
        let crop_arg = if settings.filters.crop.is_active() && !use_pipe {
            match dims {
                Some((w, h)) => match settings.filters.crop.validate(w, h) {
                    Ok(()) => settings.filters.crop.encoder_arg(w, h),
                    Err(why) => {
                        fail(format!("invalid crop: {why}"), &output);
                        return;
                    }
                },
                None => {
                    fail(
                        "a crop is set but the source dimensions are unknown".to_string(),
                        &output,
                    );
                    return;
                }
            }
        } else {
            None
        };

        // Filters: generate the .vpy and feed the encoder from vspipe's y4m.
        let mut pipeline: Option<(PathBuf, PathBuf)> = None;
        let encode_input = if use_pipe {
            let Some((vspipe_exe, vs_root)) = vapoursynth_paths() else {
                fail(
                    "VapourSynth is not set up - run scripts\\install-vapoursynth.ps1".to_string(),
                    &output,
                );
                return;
            };
            let Some((w, h)) = dims else {
                fail(
                    "could not determine the source dimensions (needed by the filters)".to_string(),
                    &output,
                );
                return;
            };
            let vpy_path = vpy_path_for(&output);
            let source_index = lsmas_index_file(&source);
            let script = render_vpy(&source, source_index.as_deref(), &settings.filters, w, h);
            if let Err(err) = std::fs::write(&vpy_path, &script) {
                fail(format!("writing {}: {err}", vpy_path.display()), &output);
                return;
            }
            for note in refresh_vapoursynth_plugins(&vs_root) {
                send(WorkerEvent::EncodeLine(note));
            }
            // Report the exact script the encode runs: the page's
            // "VapourSynth script" tab, and a queued job (settings frozen at
            // add time) tells the same truth the worker really used.
            send(WorkerEvent::VpyScript {
                command: format!("{} -c y4m {} -", vspipe_exe.display(), vpy_path.display()),
                script,
            });
            pipeline = Some((vspipe_exe, vpy_path));
            PathBuf::from("-")
        } else {
            // No filter: the encoder demuxes the source itself. Say so so
            // the tab never looks like it lost the script.
            send(WorkerEvent::VpyScript {
                command: String::new(),
                script: String::new(),
            });
            source.clone()
        };

        // The y4m pipe carries no color metadata: pass what the probe
        // found as explicit encoder flags (direct input needs none).
        // DV Profile 5 is the exception on BOTH paths: its container
        // declares no usable color signalling (ffprobe sees the range
        // only), so the proven three flags (encode::p5_color_stamp) pin
        // BT.2020 + PQ + full range for the DV record to govern. A P5
        // the probe could not see (no DOVI record) is caught below from
        // the extracted RPU's profile instead.
        let mut color = if video.as_ref().is_some_and(|v| v.hdr.dovi_p5()) {
            Some(essencoder_core::encode::p5_color_stamp())
        } else if pipeline.is_some() {
            video.as_ref().map(essencoder_core::encode::color_meta)
        } else {
            None
        };
        // Same reasoning for the HDR10 static metadata (mediainfo would
        // otherwise show the output without HDR mastering/display info).
        let hdr = if pipeline.is_some() {
            video.as_ref().map(essencoder_core::encode::hdr_meta)
        } else {
            None
        };
        if let Some(h) = hdr.as_ref().filter(|h| !h.is_empty()) {
            let shown = h.build_args().join(" ");
            send(WorkerEvent::EncodeLine(format!(
                "HDR flags for the pipe: {shown}"
            )));
        } else if pipeline.is_some()
            && video.as_ref().is_some_and(|v| {
                // DV Profile 5 carries no HDR10 mastering by design (the
                // p5 stamp covers its colors): no reason to call its
                // absence out.
                !v.hdr.dovi_p5()
                    && (v.hdr.hdr10
                        || v.hdr.hlg
                        || v.hdr.hdr10_plus
                        || v.hdr.dovi_rpu_present
                        || v.hdr.dovi_profile.is_some())
            })
        {
            // The frame probe (and its deeper re-reads) found no
            // plausible mastering/CLL block: the flags are omitted on
            // purpose - the picture is unaffected, only the container's
            // HDR summary lines stay empty (the 2026-12-13 fix).
            send(WorkerEvent::EncodeLine(
                "HDR source without plausible mastering-display / content-light metadata: encoding without the HDR10 static flags".to_string(),
            ));
        }
        // MKV container: the encoder writes a temporary WebM; mkvmerge then
        // assembles the final .mkv from it (plus the source's audio and
        // subtitle tracks). Direct WebM output needs no second step.
        let mux_target = (settings.container == Container::Mkv).then(|| output.clone());
        let encode_out = mux_target
            .as_ref()
            .map(|final_out| mux_temp_path(final_out))
            .unwrap_or_else(|| output.clone());
        if mux_target.is_some() {
            // An interrupted earlier run may have left this file behind.
            let _ = std::fs::remove_file(&encode_out);
        }
        // Dynamic HDR layers: extract the per-frame metadata from the
        // HEVC source (dovi_tool / hdr10plus_tool, a few seconds) and
        // let the encoder re-embed it. The layers are independent and a
        // hybrid DV P8 source gets both injected in the same encode (the
        // encoder takes the two flags together, verified). A missing tool
        // or a failed extraction only drops that layer, never the encode.
        let mut dyn_hdr = essencoder_core::encode::DynamicHdr::default();
        let mut dyn_temps: Vec<PathBuf> = Vec::new();
        let hdr_info = video.as_ref().map(|v| v.hdr.clone()).unwrap_or_default();
        let plan = essencoder_core::encode::dynamic_hdr_plan(&hdr_info, sample.is_some());
        // "Embed custom RPU" / custom HDR10+ JSON (HDR page): the user's
        // file replaces the source's layer, so that layer's extraction is
        // skipped entirely (and its cache is never read). A path that is
        // not a readable file falls back to the source - dropping the HDR
        // over a typo would be worse than ignoring the box.
        let custom_layer = |value: &Option<String>, what: &str| -> Option<PathBuf> {
            let text = value.as_deref().unwrap_or_default().trim();
            if text.is_empty() {
                return None;
            }
            let path = PathBuf::from(text);
            if path.is_file() {
                let msg = format!("using the custom {what}: {}", path.display());
                log.line(&msg);
                send(WorkerEvent::EncodeLine(msg));
                Some(path)
            } else {
                let msg = format!(
                    "custom {what} {} does not exist - falling back to the source's layer",
                    path.display()
                );
                log.line(&msg);
                send(WorkerEvent::EncodeLine(msg));
                None
            }
        };
        dyn_hdr.rpu = custom_layer(&settings.hdr.custom_rpu, "Dolby Vision RPU");
        dyn_hdr.hdr10plus_json = custom_layer(&settings.hdr.custom_hdr10plus_json, "HDR10+ JSON");
        if hdr_info.dovi_p5() {
            // Loud and on the record (the Video/Encode pages also say it):
            // the AV1 output carries the untouched P5 RPU (the mkvmerge
            // mux step below adds the container's DV declaration), so
            // correct colors need a Dolby Vision-capable player.
            let msg = "Dolby Vision profile 5 detected: the DV layer is embedded untouched - \
                       play the result on a Dolby Vision-capable player (MPC Video Renderer, \
                       mpv, a DV TV) for correct colors; other players may show a color cast";
            log.line(msg);
            send(WorkerEvent::EncodeLine(msg.to_string()));
        }
        // The extraction lane: the tools print nothing, so the bar says
        // what is running (and Cancel can reach them, `run_prep_tool`).
        let prep = Prep {
            cancel: &cancel,
            pids: &pid_slot,
            report: Some(&send),
            progress: None,
        };
        // A custom RPU's profile is not knowable from the probe (it may not
        // describe this source's DV at all, and a P5 the container hides is
        // exactly why this step exists): read it back with dovi_tool, like
        // the extraction would, so the profile-5 color stamp still lands
        // when it must. The helper registers the child (Cancel reaches it)
        // and announces the command.
        if let (Some(tool), Some(rpu)) = (dovi_tool.as_ref(), dyn_hdr.rpu.clone()) {
            if let DoviToolRun::Done(out) = run_dovi_tool(
                tool,
                &["info", "-f", "0", &rpu.display().to_string()],
                &prep,
            ) {
                if essencoder_core::encode::parse_dovi_profile_info(&String::from_utf8_lossy(
                    &out.stdout,
                )) == Some(5)
                {
                    color = Some(essencoder_core::encode::p5_color_stamp());
                    let msg = "custom RPU is profile 5: forcing the P5 color flags on the encoder";
                    log.line(msg);
                    send(WorkerEvent::EncodeLine(msg.to_string()));
                }
            }
        }
        let hdrcache_dir =
            essencoder_core::caches::CacheKind::Metadata.dir(&essencoder_tools::paths::data_dir());
        let dyn_cache = DynCache {
            dir: &hdrcache_dir,
            source: &source,
        };
        // Only a layer that still needs extracting puts a lane up: a custom
        // file replaced it, so nothing would run under that bar.
        if (plan.extract_rpu && dyn_hdr.rpu.is_none())
            || (plan.extract_hdr10plus && dyn_hdr.hdr10plus_json.is_none())
        {
            send(WorkerEvent::EncodeProgress(
                essencoder_core::progress::stage_start(
                    0,
                    essencoder_core::progress::ProgressStage::HdrExtract,
                ),
            ));
        }
        // ffmpeg next to ffprobe (the DV and HDR10+ Annex-B detours).
        let ffmpeg = ffprobe
            .as_ref()
            .map(|p| p.with_file_name("ffmpeg.exe"))
            .or_else(|| {
                Some(
                    essencoder_tools::paths::tools_dir()
                        .join("ffmpeg")
                        .join("bin")
                        .join("ffmpeg.exe"),
                )
            })
            .filter(|p| p.is_file());
        // MP4/MOV + HEVC: neither dovi_tool nor hdr10plus_tool can open the
        // container; each extraction goes through ffmpeg's Annex-B bitstream.
        let annexb_detour = video.as_ref().is_some_and(|v| {
            essencoder_core::encode::hevc_needs_annexb_detour(&v.format_name, &v.codec)
        });
        if plan.extract_rpu && dyn_hdr.rpu.is_none() {
            let out = dyn_meta_temp_path(&encode_out, "dvtemp.rpu");
            match extract_dolby_vision(
                &DoviExtract {
                    exe: dovi_tool.as_ref(),
                    ffmpeg: ffmpeg.as_ref(),
                    source: &source,
                    out: &out,
                    encode_out: &encode_out,
                    annexb_detour,
                },
                &prep,
                &dyn_cache,
                &send,
            ) {
                DoviOutcome::Layer {
                    file,
                    cached,
                    profile,
                } => {
                    dyn_hdr.rpu = Some(file.clone());
                    if !cached {
                        dyn_temps.push(file);
                    }
                    // Profile 5 often only surfaces here (the container
                    // carries no DOVI record to probe): the three P5
                    // flags must still reach the encoder, or the colors
                    // go unlabelled (measured e2e 2026-12-12).
                    if profile == Some(5) {
                        color = Some(essencoder_core::encode::p5_color_stamp());
                        let msg = "Dolby Vision profile 5 (from the extracted RPU): forcing \
                                   the P5 color flags on the encoder";
                        log.line(msg);
                        send(WorkerEvent::EncodeLine(msg.to_string()));
                    }
                }
                DoviOutcome::Skipped => {}
                DoviOutcome::Cancelled => {
                    clean_dyn_temps(&dyn_temps);
                    fail_cancelled("the HDR metadata extraction", &output);
                    return;
                }
            }
        }
        // Crop guard: the encoder copies RPUs verbatim, so a cropped
        // frame needs the L5 active-area metadata rewritten (and
        // verified) or it would describe the old, uncropped picture.
        // HDR10+ metadata is luminance-only: cropping does not affect it.
        if let Some(rpu) = dyn_hdr.rpu.clone() {
            if settings.filters.crop.is_active() {
                if let Some(tool) = dovi_tool.as_ref() {
                    match guard_dovi_crop(
                        tool,
                        &rpu,
                        &settings.filters.crop,
                        &encode_out,
                        &mut dyn_temps,
                        &prep,
                        &send,
                    ) {
                        Some(updated) => dyn_hdr.rpu = Some(updated),
                        None => dyn_hdr.rpu = None,
                    }
                } else {
                    // Only a custom RPU can get here (the extraction needs
                    // the tool): the guard cannot run, so say plainly that
                    // the layer goes out unverified against the crop.
                    let msg = "crop is active and dovi_tool is not installed: the RPU cannot be \
                               re-verified for the crop - a Dolby Vision player may show the \
                               active area misplaced";
                    log.line(msg);
                    send(WorkerEvent::EncodeLine(msg.to_string()));
                }
            }
            // A click during the guard killed one of its calls, which only
            // dropped the layer: stop rather than ship an encode the user
            // asked to cancel (or one missing the layer they wanted).
            if cancel.is_cancelled() {
                clean_dyn_temps(&dyn_temps);
                fail_cancelled("the Dolby Vision crop check", &output);
                return;
            }
        }
        if plan.extract_hdr10plus && dyn_hdr.hdr10plus_json.is_none() {
            let out = dyn_meta_temp_path(&encode_out, "hdr10plus-temp.json");
            match extract_hdr10plus(
                &Hdr10PlusExtract {
                    exe: hdr10plus_tool.as_ref(),
                    ffmpeg: ffmpeg.as_ref(),
                    source: &source,
                    out: &out,
                    encode_out: &encode_out,
                    annexb_detour,
                },
                &prep,
                &dyn_cache,
                &send,
            ) {
                LayerOutcome::Extracted { file, cached } => {
                    dyn_hdr.hdr10plus_json = Some(file.clone());
                    if !cached {
                        dyn_temps.push(file);
                    }
                }
                LayerOutcome::Skipped => {}
                LayerOutcome::Cancelled => {
                    clean_dyn_temps(&dyn_temps);
                    fail_cancelled("the HDR metadata extraction", &output);
                    return;
                }
            }
        }
        if sample.is_some()
            && (hdr_info.dovi_profile.is_some() || hdr_info.dovi_rpu_present || hdr_info.hdr10_plus)
        {
            send(WorkerEvent::EncodeLine(
                "test encode: the dynamic HDR layer is skipped (--skip would misalign it)"
                    .to_string(),
            ));
        }
        // HDR page: the user's forced values on top of everything
        // computed above (the profile 5 stamp is "auto" too). An invalid
        // mastering / content-light text keeps the probed values and is
        // logged here; the page already shows it in red.
        if let Some(bad) = settings
            .hdr
            .mastering
            .as_deref()
            .filter(|t| essencoder_core::encode::validated_mastering_display(t).is_none())
        {
            let msg = format!(
                "mastering-display text is not valid ({bad:?}) - keeping the source's values"
            );
            log.line(&msg);
            send(WorkerEvent::EncodeLine(msg));
        }
        if let Some(bad) = settings
            .hdr
            .content_light
            .as_deref()
            .filter(|t| essencoder_core::encode::validated_content_light(t).is_none())
        {
            let msg =
                format!("content-light text is not valid ({bad:?}) - keeping the source's values");
            log.line(&msg);
            send(WorkerEvent::EncodeLine(msg));
        }
        let color = essencoder_core::encode::color_with_overrides(color.as_ref(), &settings.hdr);
        let hdr = essencoder_core::encode::hdr_with_overrides(hdr.as_ref(), &settings.hdr);
        // The color flags as they will actually reach the encoder (the
        // profile 5 stamp above replaces the probed ones on both paths).
        if let Some(c) = color.filter(|c| !c.is_empty()) {
            let shown = c.build_args().join(" ");
            send(WorkerEvent::EncodeLine(format!("color flags: {shown}")));
        }
        // Any early failure from here on must not leave the extracted
        // metadata files behind (a function, not a closure: the grain
        // table pass pushes more temp files while these stays usable).
        fn clean_dyn_temps(temps: &[PathBuf]) {
            for p in temps {
                let _ = std::fs::remove_file(p);
            }
        }

        // Auto-Boost-Essential: run the analysis stages (fast pass,
        // metrics, zone maths) before the real encode, then hand the zones
        // to the normal path. CRF rate control only; test samples skip it.
        let boost_runs =
            settings.boost.enabled && settings.rate_control == RateControl::Crf && sample.is_none();
        // Grain under Auto-Boost (Grain page option): the Table-mode
        // pre-analysis runs on a scoped thread beside the whole analysis.
        // `run_stages` starts it at the entry, right after the
        // single-process LSMAS prime, so it never races index creation;
        // a resume on cached scores falls back to the sequential pass.
        // With no FFT3D in the pipeline the analysis is not needed at all
        // (`table_analysis_needed`): the encoder then analyses the frames
        // itself through `--film-grain -1`, like upstream's `-fg`.
        let fft3d = settings.filters.denoise.enabled;
        let grain_analysis_needed = settings.grain.table_analysis_needed(fft3d);
        let overlap_grain =
            boost_runs && svt_fg.is_some() && settings.grain.overlap_scoring_active(true, fft3d);
        let mut grain_table: Option<PathBuf> = None;
        let mut grain_ran_in_overlap = false;
        if boost_runs {
            if let Some(fc) = frame_count {
                send(WorkerEvent::EncodeTotalHint(fc));
            }
            let boost_send = {
                let tx2 = tx.clone();
                let ctx2 = ctx.clone();
                let log2 = log.clone();
                Arc::new(move |event: WorkerEvent| {
                    match &event {
                        WorkerEvent::EncodeLine(msg) => log2.line(msg),
                        WorkerEvent::CommandLine(line) => {
                            log2.line(&format!("command [final pass]: {line}"));
                        }
                        WorkerEvent::JobCommand { label, line } => {
                            log2.line(&format!("command [{label}]: {line}"));
                        }
                        _ => {}
                    }
                    tx2.send(event).ok();
                    ctx2.request_repaint();
                })
            };
            let ctx = super::boost_passes::BoostContext {
                encoder: &encoder,
                ffprobe: ffprobe.as_deref(),
                encode_vpy: pipeline.as_ref().map(|(_, vpy)| vpy.as_path()),
                source: &source,
                output: &output,
                settings: &settings,
                dims: dims.unwrap_or((0, 0)),
                color: color.as_ref().filter(|c| !c.is_empty()),
                hdr: hdr.as_ref().filter(|h| !h.is_empty()),
                cancel: &cancel,
                pids: &pid_slot,
                send: boost_send,
            };
            let boost_outcome = if overlap_grain {
                let mut joined: Option<(Option<PathBuf>, Vec<PathBuf>)> = None;
                // Set by the grain thread as its last act: the join below
                // logs an honest waiting line only when the analysis
                // really is still running (the field case: scoring ends,
                // grain crawls on, and everything looked frozen).
                let grain_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let outcome = std::thread::scope(|s| {
                    let mut handle: Option<
                        std::thread::ScopedJoinHandle<'_, (Option<PathBuf>, Vec<PathBuf>)>,
                    > = None;
                    // Called by run_stages at the analysis entry, right
                    // after the LSMAS prime: from there the grain pass may
                    // read the source. It owns its temp-file list (merged
                    // back after the join) and reports on the grain event
                    // lane at low priority.
                    let mut spawn_grain = || {
                        // Logged only when the overlap really fires: a
                        // resume with cached scores never spawns the
                        // thread, and the log must not claim an overlap
                        // that did not happen.
                        send(WorkerEvent::EncodeLine(
                            "grain table: analysed beside the Auto-Boost fast pass and scoring \
                             (own progress bar)"
                                .to_string(),
                        ));
                        handle = Some(s.spawn(|| {
                            let mut grain_temps: Vec<PathBuf> = Vec::new();
                            let ffmpeg = ffprobe
                                .as_ref()
                                .map(|p| p.with_file_name("ffmpeg.exe"))
                                .filter(|p| p.is_file());
                            // The overlap is only chosen when SvtFgEssential
                            // is present (see overlap_grain), so this is the
                            // same invariant as before - but a missing tool
                            // drops just the grain now, never the encode
                            // (a panic here would abort the whole app).
                            let table = match svt_fg.as_deref() {
                                None => {
                                    send(WorkerEvent::EncodeLine(
                                        "grain table: skipped, SvtFgEssential was not found"
                                            .to_string(),
                                    ));
                                    None
                                }
                                Some(fg) => grain_table_pass(&mut GrainPass {
                                    svt_fg: fg,
                                    svt_scd: svt_scd.as_deref(),
                                    ffmpeg: ffmpeg.as_deref(),
                                    pipeline: pipeline
                                        .as_ref()
                                        .map(|(e, v)| (e.as_path(), v.as_path())),
                                    filters: &settings.filters,
                                    crop_vf: crop_arg.as_deref(),
                                    source: &source,
                                    grain: &settings.grain,
                                    frame_count,
                                    dims: dims.unwrap_or((0, 0)),
                                    encode_out: &encode_out,
                                    dyn_temps: &mut grain_temps,
                                    cancel: &cancel,
                                    pids: &grain_slot,
                                    low_priority: true,
                                    grain_lane: true,
                                    send: &send,
                                }),
                            };
                            grain_done.store(true, std::sync::atomic::Ordering::Relaxed);
                            (table, grain_temps)
                        }));
                    };
                    let outcome = super::boost_passes::run_stages(&ctx, Some(&mut spawn_grain));
                    grain_ran_in_overlap = handle.is_some();
                    if outcome.is_err() {
                        // Scoring failed or was cancelled: cut the grain
                        // children short, or the scope's join would wait
                        // a full analysis out before propagating.
                        for pid in std::mem::take(&mut *grain_slot.lock().unwrap()) {
                            let _ = essencoder_runner::kill_pid(pid);
                        }
                    }
                    if let Some(h) = handle.take() {
                        if !grain_done.load(std::sync::atomic::Ordering::Relaxed) {
                            // The scoring is done and the encode waits on
                            // the grain: say so (this is exactly where a
                            // starved scene-cut detection used to hang the
                            // job with no explanation in the log).
                            send(WorkerEvent::EncodeLine(
                                "final pass: waiting for the grain analysis to finish (the encode starts right after)"
                                    .to_string(),
                            ));
                        }
                        match h.join() {
                            Ok(pair) => joined = Some(pair),
                            Err(_) => send(WorkerEvent::EncodeLine(
                                "grain table: the overlapped analysis panicked - encoding without it"
                                    .to_string(),
                            )),
                        }
                    }
                    outcome
                });
                if let Some((table, temps)) = joined {
                    dyn_temps.extend(temps);
                    grain_table = table;
                }
                outcome
            } else {
                super::boost_passes::run_stages(&ctx, None)
            };
            match boost_outcome {
                Ok(zones) => {
                    // Keep the full-resolution list: build_encode_args_with_zones_cfg
                    // sends long ones through the encoder's `-c` config file
                    // (the CLI value buffer is 2048 bytes, ZONES_ARG_MAX_CHARS).
                    log.line(&format!("Auto-Boost 4/4: applying {} zones", zones.len()));
                    settings.zones = zones;
                }
                Err(why) => {
                    clean_dyn_temps(&dyn_temps);
                    let cancelled = why == super::boost_passes::CANCELLED;
                    let why = if cancelled {
                        "cancelled during the Auto-Boost stages".to_string()
                    } else {
                        why
                    };
                    log.line(&format!("FAILED: {why}"));
                    send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                        cancelled,
                        ok: false,
                        why,
                        output: output.clone(),
                        size_bytes: 0,
                        secs: started.elapsed().as_secs(),
                        job_id,
                        log_path: log.path.clone().unwrap_or_default(),
                        warning: None,
                    })));
                    return;
                }
            }
        }

        // Grain table pre-analysis (Table mode): SvtFgEssential writes an
        // AV1 grain table that the encoder embeds with `--fgs-table`. It
        // analyses every frame, so test encodes (with --skip) skip it, and
        // any problem just drops the grain, never the encode. An analysis
        // that already ran beside the analysis above left its result in
        // `grain_table`; everything else (option off, resume on cached
        // scores, Difference strength) takes this sequential path.
        // `grain_analysis_needed` is false for Table/Auto with no FFT3D:
        // nothing runs here and the encoder's own `--film-grain -1` analysis
        // (already in the args) models the grain, as upstream's `-fg` does.
        if !grain_ran_in_overlap {
            grain_table = if grain_analysis_needed && sample.is_none() {
                match svt_fg.as_ref() {
                    Some(fg) => {
                        let ffmpeg = ffprobe
                            .as_ref()
                            .map(|p| p.with_file_name("ffmpeg.exe"))
                            .filter(|p| p.is_file());
                        let dims_wh = dims.unwrap_or((0, 0));
                        grain_table_pass(&mut GrainPass {
                            svt_fg: fg,
                            svt_scd: svt_scd.as_deref(),
                            ffmpeg: ffmpeg.as_deref(),
                            pipeline: pipeline.as_ref().map(|(e, v)| (e.as_path(), v.as_path())),
                            filters: &settings.filters,
                            crop_vf: crop_arg.as_deref(),
                            source: &source,
                            grain: &settings.grain,
                            frame_count,
                            dims: dims_wh,
                            encode_out: &encode_out,
                            dyn_temps: &mut dyn_temps,
                            cancel: &cancel,
                            pids: &grain_slot,
                            // Sequential: nothing to protect, normal lane.
                            low_priority: false,
                            grain_lane: false,
                            send: &send,
                        })
                    }
                    None => {
                        send(WorkerEvent::EncodeLine(
                            "grain table mode needs SvtFgEssential (install it on the Tools page): encoding without grain"
                                .to_string(),
                        ));
                        None
                    }
                }
            } else if grain_analysis_needed {
                send(WorkerEvent::EncodeLine(
                    "test encode: the grain table pre-analysis is skipped (it reads the whole source)"
                        .to_string(),
                ));
                None
            } else if settings.grain.mode == GrainMode::Table {
                send(WorkerEvent::EncodeLine(
                    // Pinned by scripts/test-grain.ps1 (checks 'no FFT3D
                    // denoise in the pipeline'): the full explanation stays.
                    "grain table (auto): no FFT3D denoise in the pipeline - the encoder \
                     analyses the frames it encodes (--film-grain -1); the external \
                     pre-analysis only earns its keep when a denoiser removes grain"
                        .to_string(),
                ));
                None
            } else {
                None
            };
        }

        // The grain stage is over: its children are reaped, so drop the
        // slots instead of leaving stale pids for a later cancel to hit.
        pid_slot.lock().unwrap().clear();
        grain_slot.lock().unwrap().clear();
        // One cancel click is enough, even during the grain pre-analysis:
        // the killed children made grain_table_pass report "failed -
        // encoding without it", which used to fall through and start the
        // final pass, forcing the user to cancel a second time.
        if cancel.is_cancelled() {
            clean_dyn_temps(&dyn_temps);
            log.line("FAILED: cancelled during the grain table pre-analysis");
            send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                cancelled: true,
                ok: false,
                why: "cancelled during the grain table pre-analysis".to_string(),
                output: output.clone(),
                size_bytes: 0,
                secs: started.elapsed().as_secs(),
                job_id,
                log_path: log.path.clone().unwrap_or_default(),
                warning: None,
            })));
            return;
        }

        // Long zone lists cannot ride the command line (the encoder's
        // option-value buffer is 2048 bytes and overrunning it
        // fastfails the process, see ZONES_ARG_MAX_CHARS): hand them
        // to the encoder through its `-c` config file, next to the
        // other encode temporaries and cleaned up with them. If the
        // write fails, fall back to merging so the command line stays
        // safe.
        let zones_cfg = if essencoder_core::encode::zones_need_config_file(&settings.zones) {
            let path = dyn_meta_temp_path(&encode_out, "essencoder-zones.cfg");
            let written = essencoder_core::encode::zones_config_text(&settings.zones).map_or_else(
                || Err(std::io::Error::other("empty zone list")),
                |text| std::fs::write(&path, text).map(|()| path),
            );
            match written {
                Ok(p) => {
                    log.line(&format!(
                        "auto-boost: {} zones written to the encoder config file {}",
                        settings.zones.len(),
                        p.display()
                    ));
                    dyn_temps.push(p.clone());
                    Some(p)
                }
                Err(err) => {
                    // TODO(upstream#52): drop this merge fallback with
                    // fit_zones_arg once the bundled encoder fixes the
                    // 2048-byte crash (AGENTS.md roadmap 15b).
                    let fitted = fit_zones_arg(&settings.zones, ZONES_ARG_MAX_CHARS);
                    log.line(&format!(
                        "zone config file could not be written ({err}) - {} zones merged into {} for the command line",
                        settings.zones.len(),
                        fitted.len()
                    ));
                    settings.zones = fitted;
                    None
                }
            }
        } else {
            None
        };
        let args = build_encode_args_with_zones_cfg(
            &settings,
            &encode_input,
            &encode_out,
            sample,
            color.filter(|c| !c.is_empty()).as_ref(),
            hdr.filter(|h| !h.is_empty()).as_ref(),
            (!dyn_hdr.is_empty()).then_some(&dyn_hdr),
            crop_arg.as_deref(),
            zones_cfg.as_deref(),
        );
        // Splice `--fgs-table` into the argument list (build_encode_args
        // stays grain-path agnostic - the table is only known here).
        let args = match &grain_table {
            Some(tbl) => {
                let mut a = args;
                a.extend(essencoder_core::fgtable::fgs_table_arg(tbl));
                a
            }
            None => args,
        };

        // Progress fallback: the encoder reports no total for piped
        // input, so estimate from the probed frame count.
        let final_hint = frame_count.map(|fc| match sample {
            Some(s) => {
                let skip = (s.start_seconds * s.fps).round() as u64;
                let frames = ((s.duration_seconds * s.fps).round() as u64).max(1);
                fc.saturating_sub(skip).min(frames)
            }
            None => fc,
        });
        if let Some(hint) = final_hint {
            send(WorkerEvent::EncodeTotalHint(hint));
            log.line(&format!(
                "progress total hint: {hint} frames (probed {})",
                frame_count.unwrap_or(0)
            ));
        }
        // The final pass is about to start: replace whatever the
        // analysis stages left on the bar (their totals differ) so it
        // visibly restarts instead of looking frozen at "analyzing".
        send(WorkerEvent::EncodeProgress(
            essencoder_core::progress::stage_start(
                final_hint.unwrap_or(0),
                essencoder_core::progress::ProgressStage::Encode,
            ),
        ));

        // The raw args stay the log's command line (the e2e suite parses it);
        // the event below is the same command properly quoted, for the card
        // and the file.
        send(WorkerEvent::EncodeLine(args.join(" ")));
        // Fully-quoted headline command of the final pass: the `send` closure
        // writes it to the log file, and the Encode page keeps it in the
        // "Command line" card (the log area scrolls it away).
        send(WorkerEvent::CommandLine(display_command(
            encoder.as_os_str(),
            args.iter().map(OsStr::new),
        )));

        // Start vspipe first when the filter pipeline is active.
        let mut vspipe: Option<essencoder_runner::StreamedChild> = None;
        let mut encoder_stdin: Option<std::process::ChildStdout> = None;
        if let Some((vspipe_exe, vpy)) = &pipeline {
            // Preflight: let vspipe evaluate the script once with --info.
            // A bad source (locked by an encode still running, a stale or
            // corrupt .lwi index) then fails here with a readable message
            // instead of a broken stream reaching the encoder. This call
            // also *builds* the LSMAS index when the source has none, so it
            // gets its own bar (and Cancel, `run_prep_tool`): on a big file
            // that first index is real minutes, and a frozen bar there used
            // to look like a hang.
            // Never two builders on one `.lwi`: if the Video page's
            // pre-warm of this source is still running, wait for it. A
            // finished pre-warm means the index exists, so this
            // preflight stays only the usual warm check.
            if !super::index_prewarm::wait_for_prewarm(&source, &cancel, |line| {
                send(WorkerEvent::EncodeLine(line))
            }) {
                clean_dyn_temps(&dyn_temps);
                fail_cancelled("the source-index pre-warm", &output);
                return;
            }
            let index_first_run = !lsmas_index_file(&source).is_some_and(|p| p.exists());
            if let Some(idx) = lsmas_index_file(&source) {
                send(WorkerEvent::EncodeLine(format!(
                    "source index: {}",
                    idx.display()
                )));
            }
            send(WorkerEvent::EncodeProgress(if index_first_run {
                essencoder_core::progress::stage_start_first_run(
                    0,
                    essencoder_core::progress::ProgressStage::Indexing,
                )
            } else {
                essencoder_core::progress::stage_start(
                    0,
                    essencoder_core::progress::ProgressStage::Indexing,
                )
            }));
            send(WorkerEvent::EncodeLine(
                "checking filter pipeline (vspipe --info, first run builds the source index)..."
                    .to_string(),
            ));
            let mut info_cmd = Command::new(vspipe_exe);
            info_cmd.args(["--info"]);
            info_cmd.arg(vpy);
            let mut path_env = OsString::from(vapoursynth_root());
            path_env.push(";");
            path_env.push(std::env::var_os("PATH").unwrap_or_default());
            info_cmd.env("PATH", path_env);
            // Real progress while the .lwi is built: LSMAS prints one
            // percent line per percent (`filters::lsmas_index_percent`).
            // With the ffprobe frame count (read at file open) the bar
            // also shows frames and a measured fps; without it, the bare
            // percent. A warm index prints nothing and keeps the sweep.
            let idx_total = video
                .as_ref()
                .and_then(|v| v.frame_count)
                .filter(|n| *n > 0);
            let idx_tx = tx.clone();
            let idx_ctx = ctx.clone();
            let idx_first = index_first_run;
            let idx_start = std::time::Instant::now();
            let on_index_line = move |line: String| {
                if let Some(pct) = essencoder_core::filters::lsmas_index_percent(&line) {
                    let fps = match idx_total {
                        Some(total) => {
                            let secs = idx_start.elapsed().as_secs_f64();
                            if secs > 0.05 {
                                (total * u64::from(pct) / 100) as f64 / secs
                            } else {
                                0.0
                            }
                        }
                        None => 0.0,
                    };
                    idx_tx
                        .send(WorkerEvent::EncodeProgress(
                            essencoder_core::progress::indexing_progress(
                                pct, idx_total, fps, idx_first,
                            ),
                        ))
                        .ok();
                    idx_ctx.request_repaint();
                }
            };
            match run_prep_tool_lines(
                &mut info_cmd,
                "pipeline preflight (vspipe --info)",
                &prep,
                on_index_line,
            ) {
                Ok(None) => {
                    clean_dyn_temps(&dyn_temps);
                    fail_cancelled("the source indexing", &output);
                    return;
                }
                Ok(Some(out)) if out.status.success() => {
                    // Log the clip geometry vspipe actually sees: a
                    // mismatch with the ffprobe hint explains odd
                    // progress totals later on.
                    let info = String::from_utf8_lossy(&out.stdout);
                    for key in ["Frames:", "Width:", "Height:", "FPS:"] {
                        if let Some(line) = info.lines().find(|l| l.trim_start().starts_with(key)) {
                            log.line(&format!("vspipe --info: {}", line.trim()));
                        }
                    }
                }
                Ok(Some(out)) => {
                    let err = String::from_utf8_lossy(&out.stderr);
                    let detail = err
                        .lines()
                        .map(str::trim)
                        .filter(|l| {
                            !l.is_empty()
                                && !l.starts_with("Creating lwi index file")
                                && !l.starts_with("VapourSynth version")
                        })
                        .take(6)
                        .collect::<Vec<_>>()
                        .join(" | ");
                    let mut why =
                        format!("VapourSynth could not read the filtered source: {detail}");
                    if err.contains("failed to construct index") {
                        why.push_str(
                            " - hint: clear the Source index cache on the Tools page, make \
                             sure no other encode is still running, then try again",
                        );
                    }
                    clean_dyn_temps(&dyn_temps);
                    fail(why, &output);
                    return;
                }
                Err(err) => {
                    clean_dyn_temps(&dyn_temps);
                    fail(format!("could not run vspipe --info: {err}"), &output);
                    return;
                }
            }
            let mut vs_cmd = Command::new(vspipe_exe);
            vs_cmd.args(["-c", "y4m"]);
            vs_cmd.arg(vpy);
            vs_cmd.arg("-");
            // vspipe needs python312.dll from the VapourSynth root.
            let mut path_env = OsString::from(vapoursynth_root());
            path_env.push(";");
            path_env.push(std::env::var_os("PATH").unwrap_or_default());
            vs_cmd.env("PATH", path_env);
            note_command(&send, "final pass feed", &vs_cmd);
            match essencoder_runner::StreamedChild::spawn(&mut vs_cmd) {
                Ok(mut vp) => {
                    super::prep::register_child(&pid_slot, &cancel, vp.pid());
                    if let Some(err) = vp.take_stderr() {
                        let tx2 = tx.clone();
                        let ctx2 = ctx.clone();
                        let log2 = log.clone();
                        std::thread::spawn(move || {
                            essencoder_core::lineio::for_each_line(err, |line| {
                                let trimmed = line.trim();
                                if !trimmed.is_empty() {
                                    log2.line(&format!("vspipe: {trimmed}"));
                                    tx2.send(WorkerEvent::EncodeLine(format!("vspipe: {trimmed}")))
                                        .ok();
                                    ctx2.request_repaint();
                                }
                            });
                        });
                    }
                    encoder_stdin = vp.take_stdout();
                    vspipe = Some(vp);
                }
                Err(err) => {
                    fail(format!("could not start vspipe: {err}"), &output);
                    return;
                }
            }
        }

        let mut child = match essencoder_runner::StreamedChild::spawn_with_stdin(
            Command::new(&encoder).args(&args),
            encoder_stdin,
        ) {
            Ok(child) => child,
            Err(err) => {
                if let Some(mut vp) = vspipe {
                    let _ = vp.kill();
                    let _ = vp.wait();
                }
                clean_dyn_temps(&dyn_temps);
                fail(format!("could not start the encoder: {err}"), &output);
                return;
            }
        };
        super::prep::register_child(&pid_slot, &cancel, child.pid());
        // The pause control needs the ONE child to freeze: the final-pass
        // encoder. Reported here and nowhere else, so the button stays dead
        // during the fast pass and the scoring (freezing a scoring worker
        // would only slow the analysis, and the grain chain is already
        // below-normal priority).
        send(WorkerEvent::EncoderPid(child.pid()));

        // Drain stdout into the void (the bitstream goes to the file).
        if let Some(stdout) = child.take_stdout() {
            std::thread::spawn(move || {
                let mut sink = Vec::new();
                let _ = stdout.take(64 * 1024 * 1024).read_to_end(&mut sink);
            });
        }
        let Some(stderr) = child.take_stderr() else {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(mut vp) = vspipe {
                let _ = vp.kill();
                let _ = vp.wait();
            }
            fail("the encoder closed without a message".to_string(), &output);
            return;
        };
        // The parser sees every status line, but the UI only gets an
        // update about once every two seconds to keep redraws cheap.
        let mut last_emit = Instant::now();
        // Progress lines go to the log file too, throttled so a two-hour
        // encode does not write hundreds of thousands of them.
        let mut last_log = Instant::now();
        essencoder_core::lineio::for_each_line(stderr, |line| {
            if let Some(progress) = parse_progress_line(line) {
                if last_log.elapsed().as_secs_f64() >= 30.0 {
                    log.line(&format!("progress: {}", line.trim()));
                    last_log = Instant::now();
                }
                if last_emit.elapsed().as_secs_f64() >= 2.0 {
                    send(WorkerEvent::EncodeProgress(progress));
                    last_emit = Instant::now();
                }
            } else {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    log.line(&format!("encoder: {trimmed}"));
                }
                // Status-line artifacts (bare "Encoding" fragments between
                // updates): never worth showing in the log panel.
                if !trimmed.is_empty() && !trimmed.starts_with("Encoding") {
                    send(WorkerEvent::EncodeLine(trimmed.to_string()));
                }
            }
        });
        let status = child.wait();
        let cancelled = cancel.is_cancelled();
        log.line(&format!(
            "encoder exited: {status:?} (cancel requested: {cancelled})"
        ));
        // The process the pause could freeze is gone: the UI's Pause button
        // goes dead and a frozen job cannot outlive its encoder (the mux
        // needs no pause - it is a second of work).
        send(WorkerEvent::EncoderFinished);
        // vspipe is usually done; kill it if it lingers on a full pipe
        // (e.g. the encoder stopped early on --frames).
        if let Some(mut vp) = vspipe {
            let _ = vp.kill();
            let _ = vp.wait();
        }
        // The processes are gone once they exited.
        pid_slot.lock().unwrap().clear();
        // `ok` is never cleared after this point: the mux step (the only
        // stage that used to be able to) keeps the video instead (P2 net).
        let (ok, mut why) = match status {
            Ok(status) if status.success() => (true, String::new()),
            Ok(status) => {
                let mut why = format!("encoder exited with {status}");
                if pipeline.is_some() {
                    why.push_str(
                        " - if the log above has vspipe: errors, the filter pipeline failed",
                    );
                }
                (false, why)
            }
            Err(err) => (false, format!("waiting for the encoder: {err}")),
        };
        // The video failed: the audio pass has nothing to feed anymore.
        // Kill its running ffmpeg (best effort - it also ends the pass on
        // its own; the job's cancel flag is deliberately NOT raised, an
        // encoder failure must not read as a user cancel).
        if !ok {
            for pid in std::mem::take(&mut *audio_pid_slot.lock().unwrap()) {
                let _ = essencoder_runner::kill_pid(pid);
            }
        }
        // The MKV mux (and the WebM privacy strip) with its keep-the-video
        // safety net live in `mux_finalize` (the 0.7 split of the worker):
        // a mux failure is never an encode failure - the finished video
        // comes back as Some(path) under the video-only name (item 28).
        let kept_video = super::mux_finalize::mux_and_finalize(super::mux_finalize::MuxPass {
            send: &send,
            log: log.clone(),
            tx: tx.clone(),
            ctx: ctx.clone(),
            cancel: &cancel,
            pid_slot: &pid_slot,
            prep: &prep,
            settings: &settings,
            source: source.clone(),
            output: output.clone(),
            encode_out: encode_out.clone(),
            ffprobe: ffprobe.clone(),
            video: &video,
            dyn_hdr: &dyn_hdr,
            dyn_temps: &mut dyn_temps,
            audio_rx: &audio_rx,
            ok,
            mux_target: mux_target.clone(),
            why: &mut why,
            audio_why: &mut audio_why,
        });
        let cancelled = cancelled || cancel.is_cancelled();
        // The extracted dynamic-HDR files are done with (the encoder
        // read them during the encode).
        for p in &dyn_temps {
            let _ = std::fs::remove_file(p);
        }
        // The mux safety net left the video under the video-only name:
        // that file IS the result the report and the UI should point at.
        let warning = kept_video
            .as_ref()
            .map(|kept| {
                format!(
                    "the MKV mux failed - video kept (video only) at {}",
                    kept.display()
                )
            })
            // The mux itself worked but the Opus audio pass did not: the
            // MKV carries copied source tracks - say so (the video is
            // complete, only the audio plan changed).
            .or(audio_why.filter(|w| !w.is_empty()));
        let size_source = kept_video.clone().unwrap_or_else(|| output.clone());
        let size_bytes = std::fs::metadata(&size_source)
            .map(|m| m.len())
            .unwrap_or(0);
        log.line(&format!(
            "FINAL ok={ok} size={size_bytes} bytes secs={}",
            started.elapsed().as_secs()
        ));
        if !why.is_empty() {
            log.line(&format!("FINAL reason: {why}"));
        }
        send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
            cancelled,
            ok,
            why,
            size_bytes,
            secs: started.elapsed().as_secs(),
            job_id,
            log_path: log.path.clone().unwrap_or_default(),
            output: size_source,
            warning,
        })));
    });
}
