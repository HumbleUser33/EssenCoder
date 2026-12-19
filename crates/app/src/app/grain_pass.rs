//! The grain-table pre-analysis pass (`SvtFgEssential` + `SvtScdEssential`):
//! builds the film-grain table the encoder synthesizes grain from, on top of
//! the pure `essencoder_core::fgtable` argument builders. Runs either before
//! the encode (sequential) or beside the Auto-Boost scoring (overlapped); any
//! failure is only a logged note - the encode continues without grain.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use essencoder_core::filters::FilterSettings;
use essencoder_runner::Cancel;

use super::page_paths::dyn_meta_temp_path;
use super::prep::register_pid;
use super::vs_probe::{lsmas_index_file, vapoursynth_root};
use super::WorkerEvent;

/// Inputs of one grain-table pre-analysis (`essencoder_core::fgtable`).
pub(crate) struct GrainPass<'a> {
    pub svt_fg: &'a Path,
    pub svt_scd: Option<&'a Path>,
    pub ffmpeg: Option<&'a Path>,
    /// (vspipe, encode .vpy) when the filter pipeline is active. Auto
    /// mode does NOT read this script - it analyses a dedicated
    /// geometry-only one (see `render_grain_vpy`: grain must be measured
    /// before the denoiser). Diff mode runs it: its `--target` must be
    /// the denoised copy the encoder will see.
    pub pipeline: Option<(&'a Path, &'a Path)>,
    /// The encode's filter settings: used to render the analysis-only
    /// `.vpy` (crop + resize, never the denoiser).
    pub filters: &'a FilterSettings,
    /// Encoder `--crop` value (`W:H:X:Y`) when a crop is active: ffmpeg
    /// applies it to the analysis stream, so the grain model matches the
    /// coded resolution (grain amplitude scales with resolution).
    pub crop_vf: Option<&'a str>,
    pub source: &'a Path,
    pub grain: &'a essencoder_core::encode::GrainSettings,
    pub frame_count: Option<u64>,
    pub dims: (u32, u32),
    pub encode_out: &'a Path,
    pub dyn_temps: &'a mut Vec<PathBuf>,
    pub cancel: &'a Cancel,
    /// Grain's own pid slot (never the pipeline/scoring one): the two
    /// stages may run concurrently and each drains only its own list.
    pub pids: &'a std::sync::Mutex<Vec<u32>>,
    /// Overlapped run: give the children below-normal priority so the
    /// concurrent scoring keeps the CPU.
    pub low_priority: bool,
    /// Overlapped run: progress events go to `WorkerEvent::GrainProgress`
    /// so they drive the second bar instead of the main one.
    pub grain_lane: bool,
    pub send: &'a (dyn Fn(WorkerEvent) + Send + Sync),
}

impl GrainPass<'_> {
    /// Sends one progress event on this pass' lane (grain bar or main bar).
    fn progress(&self, p: essencoder_core::progress::EncodeProgress) {
        let event = if self.grain_lane {
            WorkerEvent::GrainProgress(p)
        } else {
            WorkerEvent::EncodeProgress(p)
        };
        (self.send)(event);
    }
}

/// Runs the `SvtFgEssential` pre-analysis pass before the encode.
/// Returns the table path, or None to encode without grain synthesis:
/// a missing tool or a failed analysis is logged and never fails the
/// encode (same policy as the dynamic HDR layers).
pub(crate) fn grain_table_pass(g: &mut GrainPass) -> Option<PathBuf> {
    use essencoder_core::fgtable as fgt;
    // A cancel raised while the earlier stages ran (or while a
    // non-killable `run_capture` step was starting): do not even spin
    // the analysis up.
    if g.cancel.is_cancelled() {
        return None;
    }
    let line = |m: String| (g.send)(WorkerEvent::EncodeLine(m));
    let kill_pid_ok = |pid: u32| essencoder_runner::kill_pid(pid).is_ok();
    // Persistent analysis cache (Auto only, see `essencoder_core::graincache`):
    // a still-valid entry skips the whole scene-cut + analysis chain. The
    // key is the source, both analysis tools, and a signature covering the
    // exact feed (geometry) plus the estimation settings - temp paths and
    // output names never enter it, so any re-encode with the same feed hits.
    let cache_dir =
        essencoder_core::caches::CacheKind::Grain.dir(&essencoder_tools::paths::data_dir());
    let grain_sig = if g.grain.table_diff {
        None // Difference depends on the filtered video: never cached.
    } else {
        let feed = match g.pipeline {
            Some(_) => format!(
                "vpy:{}",
                essencoder_core::graincache::feed_vpy_hash(
                    &essencoder_core::filters::render_grain_vpy(
                        g.source,
                        lsmas_index_file(g.source).as_deref(),
                        g.filters,
                        g.dims.0,
                        g.dims.1,
                    )
                )
            ),
            // ffmpeg streams the exact (possibly cropped) frames; with no
            // producer at all the tool reads the file itself (FFMS2).
            None if g.ffmpeg.is_some() => format!("ffmpeg:{}", g.crop_vf.unwrap_or("")),
            None => "ffms2".to_string(),
        };
        Some(essencoder_core::graincache::analysis_signature(
            &feed,
            g.grain.fgs_multiplier,
            g.grain.table_scene_cuts,
        ))
    };
    let cache_tools: Vec<&Path> = match g.svt_scd {
        Some(scd) => vec![g.svt_fg, scd],
        None => vec![g.svt_fg],
    };
    if let Some(sig) = &grain_sig {
        if let Some(hit) =
            essencoder_core::graincache::lookup(&cache_dir, g.source, &cache_tools, sig)
        {
            line(format!(
                "grain table: reusing the cached film-grain analysis ({})",
                hit.display()
            ));
            return Some(hit);
        }
    }
    // The frames to analyse arrive as a y4m pipe whenever a producer exists:
    // the analysis must see exactly what gets encoded (crop and filters
    // included), and the pipe is also the only place a frame counter lives -
    // `SvtFgEssential` prints nothing before its final summary (verified with
    // v1.1.0). With no producer the tool reads the file itself (FFMS2) and
    // the bar can only say "reading every frame".
    let use_pipe = g.ffmpeg.is_some() || g.pipeline.is_some() || g.grain.table_diff;
    // The stage starts with what has no counter yet (scene-cut detection, the
    // Diff-mode raw copy); counting begins with the analysis itself.
    g.progress(essencoder_core::progress::stage_start(
        0,
        essencoder_core::progress::ProgressStage::GrainTable,
    ));
    let table = dyn_meta_temp_path(g.encode_out, "grain-temp.tbl");
    g.dyn_temps.push(table.clone());

    // 1. Auto mode: the scene-cut list lets the estimator restart per
    // scene ("substantially better", SvtFgEssential's own README). The
    // detector reads the SOURCE - one cheap decode pass, never the
    // filter chain - and crop, resize and FFT3D all preserve the frame
    // count and order, so the list stays aligned with the analysed
    // stream. Since 2026-12-19 the frames reach it through the app's
    // raw-LSMAS y4m pipe whenever VapourSynth is set up (same decoder
    // as the grain feed and the encode); the tool's own FFMS2 file
    // reader is the fallback. Measured over five real titles
    // (`Test-samples/bench/scd-pipe-probe.md`): identical lists on
    // clean files, 10-25% faster, and on the one stream with damaged
    // GOP references the pipe list is the one aligned with the frames
    // the encoder actually receives.
    let scenes = if !g.grain.table_diff && g.grain.table_scene_cuts {
        match g.svt_scd {
            Some(scd) => {
                // The list depends on the source, the detector and the
                // frame feed only, so a re-analysis forced by other
                // settings (a new multiplier, a cleared table cache)
                // skips this extra full decode pass.
                let mut feed = if g.pipeline.is_some() { "pipe" } else { "file" };
                if let Some(hit) =
                    essencoder_core::graincache::scenes_lookup(&cache_dir, g.source, scd, feed)
                {
                    line(format!(
                        "grain table: reusing the cached scene-cut list ({})",
                        hit.display()
                    ));
                    Some(hit)
                } else {
                    let cfg = dyn_meta_temp_path(g.encode_out, "grain-scenes-temp.cfg");
                    g.dyn_temps.push(cfg.clone());
                    line("grain table: detecting scene cuts (SvtScdEssential)...".to_string());
                    // The raw-source `.vpy` for the pipe feed (written
                    // once, reused by a retry - a file-mode run simply
                    // never reads it).
                    let scd_vpy = if feed == "pipe" {
                        let vpy = dyn_meta_temp_path(g.encode_out, "scd-feed-temp.vpy");
                        let script = essencoder_core::filters::render_scd_vpy(
                            g.source,
                            lsmas_index_file(g.source).as_deref(),
                        );
                        match std::fs::write(&vpy, &script) {
                            Ok(()) => {
                                g.dyn_temps.push(vpy.clone());
                                Some(vpy)
                            }
                            Err(err) => {
                                line(format!(
                                    "scene cuts: could not write the pipe script ({err}) - \
                                     using the detector's own file reader"
                                ));
                                feed = "file";
                                None
                            }
                        }
                    } else {
                        None
                    };
                    let mut r = detect_scene_cuts(g, scd, &cfg, scd_vpy.as_deref(), &kill_pid_ok);
                    if feed == "pipe" && !matches!(r, Ok(true)) && !g.cancel.is_cancelled() {
                        // A spawn error rides here; a tool/feed failure
                        // was already detailed by the helper's own line.
                        let why = match &r {
                            Err(err) => format!(" ({err})"),
                            _ => String::new(),
                        };
                        line(format!(
                            "scene cuts: the pipe feed failed{why} - retrying with the \
                             detector's own file reader"
                        ));
                        feed = "file";
                        r = detect_scene_cuts(g, scd, &cfg, None, &kill_pid_ok);
                    }
                    match r {
                        Ok(true) => {
                            let kept = match essencoder_core::graincache::scenes_store(
                                &cache_dir, g.source, scd, &cfg, feed,
                            ) {
                                Ok(p) => Some(p),
                                Err(err) => {
                                    line(format!(
                                        "grain table: could not cache the scene-cut list ({err})"
                                    ));
                                    None
                                }
                            };
                            if kept.is_some() {
                                line(
                                    "grain table: scene-cut list cached (a re-analysis skips the detection pass)"
                                        .to_string(),
                                );
                            }
                            // Analyse from the cached copy when it exists:
                            // the job's temp list removes the original.
                            Some(kept.unwrap_or(cfg))
                        }
                        Ok(false) => {
                            if g.cancel.is_cancelled() {
                                line(
                                    "grain table: cancelled during scene-cut detection".to_string(),
                                );
                                return None;
                            }
                            line(
                                "scene-cut detection failed - the grain table will estimate \
                                 the cuts itself"
                                    .to_string(),
                            );
                            None
                        }
                        Err(err) => {
                            line(format!(
                                "scene-cut detection failed ({err}) - the grain table will \
                                 estimate the cuts itself"
                            ));
                            None
                        }
                    }
                }
            }
            None => {
                line(
                    "SvtScdEssential is not installed - the grain table will estimate the \
                     cuts itself"
                        .to_string(),
                );
                None
            }
        }
    } else {
        None
    };

    // 2. Diff mode (upstream semantics): `--source` is the GRAINY
    // original the user selected, `--target` is the denoised video = the
    // file being encoded. The target must be a `.y4m` FILE (the only
    // target form SvtFgEssential reads correctly - see fgtable.rs), so
    // the encode input is converted first, under a disk-space guard.
    let grainy = if g.grain.table_diff {
        match g.grain.table_reference.as_deref() {
            Some(r) if Path::new(r).is_file() => Some(PathBuf::from(r)),
            Some(r) => {
                line(format!(
                    "grain table (difference): grainy source not found ({r}) - encoding without the table"
                ));
                return None;
            }
            None => {
                line(
                    "grain table (difference): pick the original grainy video on the Grain page - \
              encoding without the table"
                        .to_string(),
                );
                return None;
            }
        }
    } else {
        None
    };
    let denoised_y4m = if grainy.is_some() {
        if let (Some(fc), (w, h)) = (g.frame_count, g.dims) {
            // 2 bytes/sample: a conservative guess (10-bit storage); the
            // guard only needs to stop the absurd cases.
            let est = fgt::reference_y4m_bytes(fc, w as u64, h as u64, 2);
            if est > fgt::DIFF_REFERENCE_MAX_BYTES {
                line(format!(
                    "grain table (difference): the raw copy of the encoded video would need ~{} GB (limit {} GB) - use the Auto mode for long videos",
                    est / 1024 / 1024 / 1024,
                    fgt::DIFF_REFERENCE_MAX_BYTES / 1024 / 1024 / 1024
                ));
                return None;
            }
        }
        let out = dyn_meta_temp_path(g.encode_out, "grain-dn-temp.y4m");
        g.dyn_temps.push(out.clone());
        // The denoised copy only exists as the filtered stream while the
        // pipeline is active; with plain settings ffmpeg converts it.
        let r = match g.pipeline {
            Some((vspipe, vpy)) => {
                line(
                    "grain table (difference): writing the filtered copy (vspipe) to a raw stream..."
                        .to_string(),
                );
                let mut c = std::process::Command::new(vspipe);
                c.args(["-c", "y4m"]).arg(vpy).arg(&out);
                let mut path_env = OsString::from(vapoursynth_root());
                path_env.push(";");
                path_env.push(std::env::var_os("PATH").unwrap_or_default());
                c.env("PATH", path_env);
                super::prep::note_command(g.send, "grain diff: filtered copy", &c);
                essencoder_runner::run_capture(&mut c)
            }
            None => {
                let Some(ffmpeg) = g.ffmpeg else {
                    line("grain table (difference): ffmpeg is needed to convert the denoised video - encoding without the table".to_string());
                    return None;
                };
                line(
                    "grain table (difference): converting the denoised video to a raw stream..."
                        .to_string(),
                );
                let mut ff = std::process::Command::new(ffmpeg);
                ff.args(fgt::reference_y4m_args(g.source, &out, g.crop_vf));
                super::prep::note_command(g.send, "grain diff: raw copy", &ff);
                essencoder_runner::run_capture(&mut ff)
            }
        };
        match &r {
            Ok(o) if o.status.success() && out.is_file() => {}
            Ok(o) => {
                line(format!(
                    "grain table (difference): creating the denoised copy failed ({}) - \
                     encoding without the table",
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .last()
                        .unwrap_or("?")
                ));
                return None;
            }
            Err(err) => {
                line(format!(
                    "grain table (difference): creating the denoised copy failed ({err}) - \
                     encoding without the table"
                ));
                return None;
            }
        }
        Some(out)
    } else {
        None
    };

    if g.cancel.is_cancelled() {
        return None;
    }

    // 3. The analysis itself. Auto with direct (uncropped) input and no
    // ffmpeg reads the file itself (FFMS2); everything else streams the exact
    // frames on stdin, where the producer's frame counter also drives the bar.
    let fg_args = match denoised_y4m {
        Some(dn_y4m) => fgt::fg_diff_args(dn_y4m.as_path(), &table),
        None => fgt::fg_auto_args(
            if use_pipe { Path::new("-") } else { g.source },
            &table,
            g.grain.fgs_multiplier,
            scenes.as_deref(),
        ),
    };
    line(format!(
        "grain table analysis: SvtFgEssential {}",
        fg_args.join(" ")
    ));

    // The analysis proper begins now: restart the bar with a real total
    // whenever the frames are piped - they are then counted as they flow
    // through (core::y4m), because neither tool reports reliably per frame:
    // `SvtFgEssential` prints nothing before its summary, vspipe prints
    // only with -p, and both stderr counters sit in block buffers.
    let feed_total = g.frame_count.unwrap_or(0);
    g.progress(essencoder_core::progress::stage_start(
        if use_pipe { feed_total } else { 0 },
        essencoder_core::progress::ProgressStage::GrainTable,
    ));

    // Producer of the stdin y4m stream. Diff mode: the grainy original
    // (`--source -`; SvtFgEssential allows only one pipe reader, and the
    // denoised side already went to a file). Auto + filters: the frames
    // at coded resolution, straight from a geometry-only pipeline.
    let mut producer: Option<essencoder_runner::StreamedChild> = None;
    let mut feed_stdout: Option<std::process::ChildStdout> = None;
    if use_pipe {
        let spawned = match (&grainy, g.pipeline) {
            (None, Some((vspipe, _))) => {
                // Analysis-only chain: crop/resize, but never the
                // denoiser - the grain has to be measured before it is
                // removed (and the GPU detour costs ~4x the time,
                // measured 31.6 vs 124 fps at 1080p, 2026-12-07).
                let vpy = dyn_meta_temp_path(g.encode_out, "grain-analysis-temp.vpy");
                g.dyn_temps.push(vpy.clone());
                let script = essencoder_core::filters::render_grain_vpy(
                    g.source,
                    lsmas_index_file(g.source).as_deref(),
                    g.filters,
                    g.dims.0,
                    g.dims.1,
                );
                if let Err(err) = std::fs::write(&vpy, &script) {
                    line(format!(
                        "grain table: could not write the analysis script ({err}) - encoding without the table"
                    ));
                    return None;
                }
                let mut c = std::process::Command::new(vspipe);
                c.args(["-c", "y4m"]).arg(&vpy).arg("-");
                let mut path_env = OsString::from(vapoursynth_root());
                path_env.push(";");
                path_env.push(std::env::var_os("PATH").unwrap_or_default());
                c.env("PATH", path_env);
                line(format!(
                    "grain feed: vspipe -c y4m {} -{}",
                    vpy.display(),
                    if g.filters.denoise.enabled {
                        "  (the denoiser is excluded on purpose: grain is measured before it)"
                    } else {
                        ""
                    }
                ));
                super::prep::note_command(g.send, "grain feed", &c);
                essencoder_runner::StreamedChild::spawn(&mut c)
            }
            _ => match g.ffmpeg {
                Some(ffmpeg) => {
                    let args = fgt::reference_y4m_args(
                        grainy.as_deref().unwrap_or(g.source),
                        Path::new("-"),
                        g.crop_vf,
                    );
                    line(format!("grain feed: ffmpeg {}", args.join(" ")));
                    let mut c = std::process::Command::new(ffmpeg);
                    c.args(&args);
                    super::prep::note_command(g.send, "grain feed", &c);
                    essencoder_runner::StreamedChild::spawn(&mut c)
                }
                None => {
                    line("grain table: ffmpeg is needed to stream the analysis input - encoding without the table".to_string());
                    return None;
                }
            },
        };
        let mut prod = match spawned {
            Ok(p) => p,
            Err(err) => {
                line(format!(
                    "could not start the y4m feed for SvtFgEssential ({err}) - encoding without the table"
                ));
                return None;
            }
        };
        if g.low_priority {
            prod.set_below_normal_priority();
        }
        if register_pid(g.pids, g.cancel, prod.pid(), &kill_pid_ok) {
            let _ = prod.kill();
            line("grain table: cancelled before the analysis could start".to_string());
            return None;
        }
        feed_stdout = prod.take_stdout();
        producer = Some(prod);
    }

    // The tool runs with a stdin the app writes to (not the raw producer
    // pipe) so the frames can be framed and counted on their way through.
    let mut fg_stdin: Option<std::process::ChildStdin> = None;
    let mut fg_cmd = std::process::Command::new(g.svt_fg);
    fg_cmd.args(&fg_args);
    super::prep::note_command(g.send, "grain analysis", &fg_cmd);
    let mut child = match if use_pipe {
        essencoder_runner::StreamedChild::spawn_with_writable_stdin(&mut fg_cmd).map(
            |(c, stdin)| {
                fg_stdin = Some(stdin);
                c
            },
        )
    } else {
        essencoder_runner::StreamedChild::spawn_with_stdin(&mut fg_cmd, None)
    } {
        Ok(c) => c,
        Err(err) => {
            line(format!(
                "could not start SvtFgEssential ({err}) - encoding without the table"
            ));
            if let Some(mut p) = producer {
                let _ = p.kill();
            }
            return None;
        }
    };
    if g.low_priority {
        child.set_below_normal_priority();
    }
    if register_pid(g.pids, g.cancel, child.pid(), &kill_pid_ok) {
        let _ = child.kill();
        if let Some(mut p) = producer {
            let _ = p.kill();
        }
        line("grain table: cancelled before the analysis could start".to_string());
        return None;
    }
    // stdout is not used by SvtFgEssential here - drain so it cannot block.
    let mut feed_stdout_unused = child.take_stdout();

    // All four pipes in one scoped block: the y4m pump (with the frame
    // counter feeding the progress bar) on its own thread, the feed's
    // stderr drained on another, and the analysis' stderr read here -
    // that is what its verdict is built from.
    let send = g.send;
    let grain_lane = g.grain_lane;
    let began = std::time::Instant::now();
    let mut pumped = essencoder_core::y4m::Pumped::default();
    let mut feed_error: Option<String> = None;
    let mut err_text = String::new();
    // A feed that never delivers a single frame is the failure users
    // experience as a frozen 0% (the 2026-12-18 field report): until now
    // the producer's stderr was drained into the void, so the log showed
    // nothing. Count the pumped frames where they are counted, keep the
    // feed's last stderr lines, and let a watchdog say so when frame 0
    // never arrives - a slow middle frame is normal, no frame at all is
    // the anomaly.
    let fed = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let feed_tail: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let feed_children_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let status = std::thread::scope(|scope| {
        let counter = match (feed_stdout.take(), fg_stdin.take()) {
            (Some(out), Some(stdin)) => Some(scope.spawn({
                let fed = fed.clone();
                move || {
                    let mut out = out;
                    let mut stdin = stdin;
                    essencoder_core::y4m::pump_frames(&mut out, &mut stdin, |n| {
                        fed.store(n, std::sync::atomic::Ordering::Relaxed);
                        let secs = began.elapsed().as_secs_f64().max(0.05);
                        let p = essencoder_core::progress::EncodeProgress {
                            frames_done: n,
                            frames_total: feed_total,
                            fps: n as f64 / secs,
                            kbps: 0.0,
                            size_mb: 0.0,
                            is_analysis: true,
                            stage: essencoder_core::progress::ProgressStage::GrainTable,
                            first_run: false,
                        };
                        (send)(if grain_lane {
                            WorkerEvent::GrainProgress(p)
                        } else {
                            WorkerEvent::EncodeProgress(p)
                        });
                    })
                }
            })),
            _ => None,
        };
        // Producer stderr: chatter (and errors the tool itself reports
        // better), drained so a full pipe buffer cannot stall it, and
        // kept in a small ring so the watchdog can quote it.
        if let Some(prod) = producer.as_mut() {
            if let Some(err) = prod.take_stderr() {
                let tail = feed_tail.clone();
                scope.spawn(move || {
                    essencoder_core::lineio::for_each_line(err, |l| {
                        let trimmed = l.trim();
                        if trimmed.is_empty() {
                            return;
                        }
                        let mut q = tail.lock().unwrap_or_else(|p| p.into_inner());
                        q.push_back(trimmed.to_string());
                        while q.len() > 12 {
                            q.pop_front();
                        }
                    });
                });
            }
        }
        if use_pipe {
            let fed = fed.clone();
            let tail = feed_tail.clone();
            let done = feed_children_done.clone();
            let send_watch = g.send;
            scope.spawn(move || {
                const QUIET_LIMIT: std::time::Duration = std::time::Duration::from_secs(180);
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let live = fed.load(std::sync::atomic::Ordering::Relaxed);
                    let over = done.load(std::sync::atomic::Ordering::Relaxed);
                    if live > 0 || over || began.elapsed() >= QUIET_LIMIT {
                        if live == 0 && !over {
                            let q = tail.lock().unwrap_or_else(|p| p.into_inner());
                            let why = if q.is_empty() {
                                "the feed process printed nothing".to_string()
                            } else {
                                let last: Vec<&str> =
                                    q.iter().rev().take(4).map(String::as_str).collect();
                                format!("last feed output: {}", last.join(" | "))
                            };
                            (send_watch)(WorkerEvent::EncodeLine(format!(
                                "grain feed: no frame after {} s - the analysis is stuck before \
                                 frame 0 ({why}) - Cancel drops the grain and starts the encode \
                                 without it",
                                QUIET_LIMIT.as_secs()
                            )));
                        }
                        return;
                    }
                }
            });
        }
        if let Some(out) = feed_stdout_unused.take() {
            scope.spawn(move || {
                essencoder_core::lineio::for_each_line(out, |_| {});
            });
        }
        // SvtFgEssential writes its progress and the completion line to
        // stderr; collect it for the verdict.
        if let Some(err) = child.take_stderr() {
            essencoder_core::lineio::for_each_line(err, |l| {
                err_text.push_str(l);
                err_text.push('\n');
            });
        }
        let status = child.wait();
        // The children are gone: the watchdog must not warn on a fast
        // failed run, it watches the live pipe only.
        feed_children_done.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(counter) = counter {
            match counter.join() {
                Ok(Ok(p)) => pumped = p,
                Ok(Err(err)) => feed_error = Some(err.to_string()),
                Err(_) => feed_error = Some("the frame counter panicked".to_string()),
            }
        }
        status
    });
    if use_pipe && !pumped.counted {
        line(
            "grain table: the y4m layout is unknown to the counter - the bar may not move"
                .to_string(),
        );
    }
    if use_pipe && feed_total > 0 {
        // The counter is a live guess until the end: close the stage at
        // exactly 100% with the measured average speed.
        let secs = began.elapsed().as_secs_f64().max(0.05);
        g.progress(essencoder_core::progress::EncodeProgress {
            frames_done: feed_total,
            frames_total: feed_total,
            fps: feed_total as f64 / secs,
            kbps: 0.0,
            size_mb: 0.0,
            is_analysis: true,
            stage: essencoder_core::progress::ProgressStage::GrainTable,
            first_run: false,
        });
    }

    // Drop the producer handle explicitly (its process ends with the pipe).
    drop(producer);

    if g.cancel.is_cancelled() {
        // The killed children make the exit status look like an analysis
        // failure, and the last stderr line is often an unrelated warning:
        // say plainly what happened, and let the caller end the job.
        line("grain table analysis cancelled".to_string());
        return None;
    }
    let ok = matches!(&status, Ok(s) if s.success()) && table.is_file();
    if !ok {
        if let Some(err) = &feed_error {
            line(format!("grain table feed error: {err}"));
        }
        let why = err_text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty() && !l.contains("Initialized video source"))
            .unwrap_or("SvtFgEssential exited with an error")
            .to_string();
        // The status keeps the verdict honest when the stderr tail is a
        // warning rather than the cause (SvtFgEssential prints advice).
        let exit = match &status {
            Ok(s) => format!("exit {s}"),
            Err(err) => err.to_string(),
        };
        line(format!(
            "grain table analysis failed ({why} [{exit}]) - encoding without it"
        ));
        return None;
    }
    let out = match fgt::parse_processed_line(&err_text) {
        Some((_, 0)) => {
            line(
                "grain table analysis found no film grain in these frames - encoding without it"
                    .to_string(),
            );
            None
        }
        Some((frames, produced)) => {
            // The pipe saw every frame: the elapsed time of the stage is
            // real throughput data - keep it in the log (it is what made
            // a wrong analysis chain visible at all).
            let speed = if use_pipe && feed_total > 0 {
                let secs = began.elapsed().as_secs_f64().max(0.05);
                format!(" ({secs:.1} s, {:.1} fps)", feed_total as f64 / secs)
            } else {
                String::new()
            };
            line(format!(
                "grain table ready: {produced}/{frames} frames carry grain parameters{speed}"
            ));
            Some(table)
        }
        None => {
            line("grain table written (analysis reported no frame summary)".to_string());
            Some(table)
        }
    };
    // A fresh table goes into the cache so the next encode of this source
    // with this feed and settings skips the analysis (Auto mode only).
    // The "no grain found" verdict is deliberately NOT cached: it stays
    // cheap to revisit, and caching None-verdicts risks freezing a state
    // that changed with the source.
    if let (Some(sig), Some(table)) = (&grain_sig, out.as_deref()) {
        match essencoder_core::graincache::store(&cache_dir, g.source, &cache_tools, sig, table) {
            Ok(_) => line("film-grain analysis cached (re-encodes reuse it)".to_string()),
            Err(err) => line(format!("could not cache the film-grain analysis ({err})")),
        }
    }
    out
}

/// Runs `SvtScdEssential` once for the scene-cut list of the source.
///
/// `scd_vpy` set: the frames reach the tool as a y4m pipe through the
/// raw-source script (`vspipe -c y4m <vpy> - | SvtScdEssential -`),
/// the app's default since 2026-12-19: the same decoder (LSMAS + the
/// shared `.lwi`) as the grain feed and the encode, so the list is
/// aligned with the frames that actually get encoded, and the tool's
/// own FFMS2 index rebuild (minutes, silently) and double decode
/// disappear - measured over five real titles, identical lists on
/// clean files (`Test-samples/bench/scd-pipe-probe.md`). `None`: the
/// tool reads the file with its own FFMS2 reader (no VapourSynth, or
/// the pipe attempt failed - the caller logs the retry).
///
/// The detector reads the whole source (minutes on a movie), so it
/// gets the pass' care: registered pids (Cancel kills both children),
/// below-normal priority when overlapped, and the tool's stderr drives
/// the bar phase. `Ok(true)` means the list was written at `cfg`.
fn detect_scene_cuts(
    g: &GrainPass,
    scd: &Path,
    cfg: &Path,
    scd_vpy: Option<&Path>,
    kill: &(dyn Fn(u32) -> bool + Sync),
) -> std::io::Result<bool> {
    use essencoder_core::fgtable as fgt;
    use essencoder_core::progress::{stage_start, EncodeProgress, ProgressStage};
    let send = g.send;
    g.progress(stage_start(0, ProgressStage::GrainScenes));
    let mut scd_cmd = std::process::Command::new(scd);
    let input: &Path = if scd_vpy.is_some() {
        Path::new("-")
    } else {
        g.source
    };
    scd_cmd.args(fgt::scd_args(input, cfg));
    // The tool only writes its per-frame line to a terminal unless this
    // env var asks for it (see SCD_PROGRESS_ENV): without it a movie-long
    // run is a frozen bar and reads as a hang (the 2026-12-18 field
    // report: 2 h 51 with no output on a 30 GB movie that actually
    // finishes in ~1 h when the machine is free).
    scd_cmd.env(fgt::SCD_PROGRESS_ENV, "1");
    // Pipe mode: vspipe renders the raw source and its stdout is the
    // tool's stdin (the tool accepts `-` for exactly this).
    let mut producer: Option<essencoder_runner::StreamedChild> = None;
    let mut scd_stdin: Option<std::process::ChildStdout> = None;
    if let Some(vpy) = scd_vpy {
        let (vspipe, _) = g
            .pipeline
            .expect("scd_vpy is only Some when a pipeline is set up");
        let mut c = std::process::Command::new(vspipe);
        c.args(["-c", "y4m"]).arg(vpy).arg("-");
        let mut path_env = OsString::from(vapoursynth_root());
        path_env.push(";");
        path_env.push(std::env::var_os("PATH").unwrap_or_default());
        c.env("PATH", path_env);
        send(WorkerEvent::EncodeLine(format!(
            "grain feed: SvtScdEssential - (frames from vspipe {}, no filter)",
            vpy.display()
        )));
        super::prep::note_command(send, "grain feed (scene cuts)", &c);
        let mut prod = essencoder_runner::StreamedChild::spawn(&mut c)?;
        if g.low_priority {
            prod.set_below_normal_priority();
        }
        if register_pid(g.pids, g.cancel, prod.pid(), kill) {
            let _ = prod.kill();
            return Ok(false);
        }
        scd_stdin = prod.take_stdout();
        producer = Some(prod);
    } else {
        send(WorkerEvent::EncodeLine(format!(
            "grain feed: SvtScdEssential {}",
            fgt::scd_args(input, cfg).join(" ")
        )));
    }
    super::prep::note_command(send, "grain: scene cuts", &scd_cmd);
    // The piped feed must go through `spawn_with_stdin`: plain `spawn`
    // forces stdin to null, which silently empties the y4m pipe (caught
    // by e2e 2026-12-19: the tool failed at once and the file fallback
    // took over). File mode passes None = the same null as before.
    let mut child = essencoder_runner::StreamedChild::spawn_with_stdin(&mut scd_cmd, scd_stdin)?;
    if g.low_priority {
        child.set_below_normal_priority();
    }
    if register_pid(g.pids, g.cancel, child.pid(), kill) {
        let _ = child.kill();
        if let Some(mut p) = producer {
            let _ = p.kill();
        }
        return Ok(false);
    }
    // The tool's stderr drives this stage's bar (its own frame counter,
    // `N/?` in pipe mode); the producer's stderr is drained so a full
    // pipe buffer cannot freeze vspipe. Both keep their last lines: on
    // a failed pipe attempt they are the only witness of why.
    let mut scd_err = child.take_stderr();
    let mut vsp_err = producer.as_mut().and_then(|p| p.take_stderr());
    let scd_tail = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let vsp_tail = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    // The y4m feed gives the tool no frame total, so the app's own
    // ffprobe count completes the bar in pipe mode.
    let feed_total = if scd_vpy.is_some() {
        g.frame_count
    } else {
        None
    };
    let grain_lane = g.grain_lane;
    let status = std::thread::scope(|s| {
        if let Some(err) = scd_err.take() {
            let scd_tail = scd_tail.clone();
            s.spawn(move || {
                let mut counted_logged = false;
                essencoder_core::lineio::for_each_line(err, |l| {
                    let Some((done, total, fps)) = fgt::scd_progress_line(l) else {
                        push_tail(&scd_tail, l);
                        return;
                    };
                    let total = total.or(feed_total);
                    // One log line when frame counting becomes visible:
                    // the job log then proves how long the (silent, file
                    // mode) index phase took and what the tool's own
                    // speed estimate is (e2e pins this line).
                    if !counted_logged {
                        if let Some(tot) = total {
                            counted_logged = true;
                            send(WorkerEvent::EncodeLine(format!(
                                "scene-cut detection: frame counting started \
                                 ({tot} frames to read)"
                            )));
                        }
                    }
                    let p = EncodeProgress {
                        frames_done: done,
                        frames_total: total.unwrap_or(0),
                        fps,
                        is_analysis: true,
                        stage: ProgressStage::GrainScenes,
                        ..Default::default()
                    };
                    send(if grain_lane {
                        WorkerEvent::GrainProgress(p)
                    } else {
                        WorkerEvent::EncodeProgress(p)
                    });
                });
            });
        }
        if let Some(err) = vsp_err.take() {
            let vsp_tail = vsp_tail.clone();
            s.spawn(move || {
                // Drain (a full buffer would stall vspipe) and keep the
                // tail: on a failed pipe run these lines explain why.
                essencoder_core::lineio::for_each_line(err, |l| push_tail(&vsp_tail, l));
            });
        }
        child.wait()
    });
    let ok = matches!(&status, Ok(st) if st.success()) && cfg.is_file();
    if let Some(mut p) = producer {
        // The tool read everything (or died): the producer is done
        // writing, or about to see its pipe close - never wait longer.
        if matches!(p.try_wait(), Ok(None)) {
            let _ = p.kill();
        }
        let _ = p.wait();
    }
    if !ok && scd_vpy.is_some() && !g.cancel.is_cancelled() {
        let tail = |t: &std::sync::Mutex<std::collections::VecDeque<String>>| {
            t.lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(" | ")
        };
        let mut why = String::new();
        let scd = tail(&scd_tail);
        if !scd.is_empty() {
            why.push_str(&format!(" (tool: {scd})"));
        }
        let vsp = tail(&vsp_tail);
        if !vsp.is_empty() {
            why.push_str(&format!(" (vspipe: {vsp})"));
        }
        send(WorkerEvent::EncodeLine(format!(
            "scene cuts: the y4m pipe feed produced no list{why}"
        )));
    }
    status.map(|_| ok)
}

/// Keeps the last six non-empty stderr lines (the witness of a failed
/// child run - an old ring the grain feed watchdog uses the same way).
fn push_tail(tail: &std::sync::Mutex<std::collections::VecDeque<String>>, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let mut tail = tail.lock().unwrap_or_else(|p| p.into_inner());
    if tail.len() == 6 {
        tail.pop_front();
    }
    tail.push_back(line.to_string());
}
