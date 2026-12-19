//! Auto-Boost pipeline stages for the encode worker: fast pass, metrics
//! pass and zone generation, driving the actual child processes. All the
//! maths lives in `essencoder_core::boost`; this file is the I/O edge.
//!
//! Stage files live in a `<output-stem>.abtemp` folder next to the output:
//! `fastpass.ivf`, `metrics.vpy`, `props.json`, `boost-state.json`. An
//! interrupted run keeps them, the next run of the same job resumes where
//! it stopped (upstream `--resume` behaviour).
//!
//! Once an analysis has finished, its samples and scene list go to the
//! shared cache (`data/boostcache`, see [`essencoder_core::boostcache`])
//! and the fast pass file is dropped: the next encode of the same source
//! at the same CRF - another profile or output name - starts straight at
//! the zone maths (the scores are made at the job's CRF, so changing it
//! re-runs the analysis - measured, see boostcache). The `abtemp` folder
//! keeps working as before for interrupted jobs; its state file carries
//! the same cache signature, so a folder
//! left by *different* settings is never silently resumed.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use essencoder_runner::Cancel;

use essencoder_core::boost::{
    generate_zones, median, merge_props_json, parse_keyframe_pts, parse_vspipe_progress,
    sample_chunks, samples_to_frames, scores_from_props_json, scoring_worker_budget, zones_summary,
    BoostState,
};
use essencoder_core::boostcache::{self, Analysis};
use essencoder_core::caches::CacheKind;
use essencoder_core::encode::{
    build_encode_args, use_fast_pass_preset, ColorMeta, EncodeSettings, HdrMeta, Zone,
};
use essencoder_core::filters::render_boost_vpy;
use essencoder_core::ivf::concat_ivf_segments;
use essencoder_core::progress::{parse_progress_line, EncodeProgress, ProgressStage};

use super::vs_probe::vapoursynth_paths;
use super::WorkerEvent;

/// The per-job Auto-Boost temp folder (kept next to the output so the whole
/// set travels with the job and shows up where a user would look).
pub fn temp_dir_for(output: &Path) -> PathBuf {
    let stem = output
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "encode".to_string());
    output
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}.abtemp"))
}

/// The pieces the stages need; mirrors the encode worker's locals.
pub struct BoostContext<'a> {
    pub encoder: &'a Path,
    pub ffprobe: Option<&'a Path>,
    /// The encode `.vpy` when filters are active (the fast pass must score
    /// exactly what the final pass will encode).
    pub encode_vpy: Option<&'a Path>,
    pub source: &'a Path,
    pub output: &'a Path,
    pub settings: &'a EncodeSettings,
    pub dims: (u32, u32),
    pub color: Option<&'a ColorMeta>,
    pub hdr: Option<&'a HdrMeta>,
    pub cancel: &'a Cancel,
    pub pids: &'a Mutex<Vec<u32>>,
    pub send: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
}

fn probe(run: &mut Command, what: &str) -> Result<String, String> {
    essencoder_runner::run_capture(run)
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .map_err(|err| format!("ffprobe {what}: {err}"))
}

fn probe_frame_count(ffprobe: &Path, ivf: &Path) -> Result<u64, String> {
    let out = probe(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_frames",
                "-of",
                "csv=p=0",
            ])
            .arg(ivf),
        "frame count",
    )?;
    out.trim()
        .parse()
        .map_err(|_| format!("ffprobe reported no frame count for {}", ivf.display()))
}

fn probe_keyframes(ffprobe: &Path, ivf: &Path) -> Result<Vec<u64>, String> {
    let out = probe(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-skip_frame",
                "nokey",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=pts",
                "-of",
                "csv=p=0",
            ])
            .arg(ivf),
        "keyframe scan",
    )?;
    let frames = parse_keyframe_pts(&out);
    if frames.is_empty() {
        return Err("the fast pass has no keyframes?".to_string());
    }
    Ok(frames)
}

fn load_state(dir: &Path) -> BoostState {
    std::fs::read_to_string(dir.join("boost-state.json"))
        .ok()
        .and_then(|t| BoostState::from_json(&t))
        .unwrap_or_default()
}

fn save_state(dir: &Path, state: &BoostState) -> Result<(), String> {
    std::fs::write(dir.join("boost-state.json"), state.to_json())
        .map_err(|e| format!("writing boost-state.json: {e}"))
}

/// vspipe needs python312.dll from the VapourSynth root.
fn vspipe_command(exe: &Path, vs_root: &Path) -> Command {
    let mut cmd = Command::new(exe);
    let mut path_env = std::ffi::OsString::from(vs_root);
    path_env.push(";");
    path_env.push(std::env::var_os("PATH").unwrap_or_default());
    cmd.env("PATH", path_env);
    cmd
}

/// Stage 1: encode the whole (filtered) source quickly to an IVF.
///
/// With a `.vpy` chain and the opt-in `fastpass_parallel` setting the
/// pass is split across segment workers: measured 2026-12-08, one
/// process caps at ~30 fps once the GPU driver session has aged while
/// four reach ~120 fps aggregate (`docs/fft3dneocl-diagnostic.md`).
/// Filter-less jobs stay single - there is no per-frame GPU stall to
/// hide there.
fn run_fast_pass(ctx: &BoostContext, fastpass: &Path) -> Result<(), String> {
    let boost = ctx.settings.boost;
    let mut fast_settings = ctx.settings.clone();
    // The encoder rate control of this pass is set from `boost.fast_preset`
    // when the args are built (upstream's `--preset 10` replaces our
    // `--speed` word, see `use_fast_pass_preset`) - the job's own speed is
    // irrelevant here and never reaches the encoder.
    fast_settings.zones.clear();
    fast_settings.two_pass = false;
    // Synthetic grain would only confuse the metric: the analysis pass
    // must show how the encoder handles the (filtered) source itself.
    fast_settings.grain = Default::default();

    let Some(vpy) = ctx.encode_vpy else {
        return run_fast_pass_single(ctx, &fast_settings, None, fastpass);
    };
    let (exe, vs_root) = vapoursynth_paths().ok_or(FASTPASS_NO_VS_MSG)?;
    if !boost.fastpass_parallel {
        // Prime the index first even single-process: inside the pass there
        // is no way to tell "still indexing" from "encoding at 0 fps", and
        // a source seen for the first time spends real minutes there.
        index_prime(ctx, &exe, &vs_root, vpy, true)?;
        return run_fast_pass_single(ctx, &fast_settings, Some((&exe, &vs_root)), fastpass);
    }
    // One `vspipe --info` first: it builds the shared LSMAS index before
    // the workers can race on its creation (the scoring lesson of
    // 4784463) and reports the filtered clip's exact frame count, which
    // is what the frame-range split needs.
    let nframes = vspipe_frame_count(ctx, &exe, &vs_root, vpy)?;
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let gpu_denoise = ctx.settings.filters.denoise.enabled;
    let vram_free_mib = if gpu_denoise {
        essencoder_runner::dedicated_gpu_free_mib()
    } else {
        None
    };
    let (dw, dh) = ctx
        .settings
        .filters
        .denoise_resolution(ctx.dims.0, ctx.dims.1);
    let jobs = boost.fastpass_jobs_resolved(
        cores,
        gpu_denoise,
        vram_free_mib,
        dw as u64 * dh as u64,
        nframes,
    );
    let chunks = sample_chunks(nframes, jobs);
    if chunks.len() > 1 {
        (ctx.send)(WorkerEvent::EncodeLine(format!(
            "fast pass: {nframes} frames in {} segment workers{}",
            chunks.len(),
            if gpu_denoise {
                " (overlapping GPU contexts)"
            } else {
                ""
            }
        )));
        return run_fast_pass_segments(ctx, &fast_settings, &exe, &vs_root, vpy, fastpass, &chunks);
    }
    run_fast_pass_single(ctx, &fast_settings, Some((&exe, &vs_root)), fastpass)
}

/// Runs one `vspipe --info` prime under its own progress lane (the silent
/// index build used to leave the bar frozen at "waiting"), with the pid
/// registered so Cancel reaches it. `quiet` adds the trailing `--`: R82's
/// vspipe then prints no report, which is fine when only the index matters
/// (the fast-pass sizing call must read `Frames:` back, so it passes
/// `false`). A warm source re-checks in about a second; the bar says so.
/// Returns the child's output; `Err(CANCELLED)` when the user cancelled.
fn index_prime(
    ctx: &BoostContext,
    exe: &Path,
    vs_root: &Path,
    vpy: &Path,
    quiet: bool,
) -> Result<std::process::Output, String> {
    // Never two builders on one `.lwi`: the Video page may be
    // pre-warming this very source - let it finish first.
    if !super::index_prewarm::wait_for_prewarm(ctx.source, ctx.cancel, |line| {
        (ctx.send)(WorkerEvent::EncodeLine(line))
    }) {
        return Err(CANCELLED.to_string());
    }
    let first_run = !super::vs_probe::lsmas_index_file(ctx.source).is_some_and(|p| p.exists());
    (ctx.send)(WorkerEvent::EncodeProgress(if first_run {
        essencoder_core::progress::stage_start_first_run(0, ProgressStage::Indexing)
    } else {
        essencoder_core::progress::stage_start(0, ProgressStage::Indexing)
    }));
    let mut cmd = vspipe_command(exe, vs_root);
    cmd.arg("--info").arg(vpy);
    if quiet {
        cmd.arg("--");
    }
    // Real progress while the .lwi builds: LSMAS prints one percent line
    // per percent (`filters::lsmas_index_percent`). The source's frame
    // count comes from ffprobe reading the container header (no decode);
    // without it the bar shows the bare percent. ctx.send repaints.
    let idx_total = ctx
        .ffprobe
        .and_then(|fp| probe_frame_count(fp, ctx.source).ok())
        .filter(|n| *n > 0);
    let idx_send = ctx.send.clone();
    let idx_first = first_run;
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
            (idx_send)(WorkerEvent::EncodeProgress(
                essencoder_core::progress::indexing_progress(pct, idx_total, fps, idx_first),
            ));
        }
    };
    let prep = super::prep::Prep {
        cancel: ctx.cancel,
        pids: ctx.pids,
        report: Some(&*ctx.send),
        progress: None,
    };
    match super::prep::run_prep_tool_lines(
        &mut cmd,
        "index prime (vspipe --info)",
        &prep,
        on_index_line,
    ) {
        Ok(Some(out)) => Ok(out),
        Ok(None) => Err(CANCELLED.to_string()),
        Err(err) => Err(format!(
            "could not run vspipe to build the LSMAS indexes: {err}"
        )),
    }
}

/// `vspipe --info` on the fast-pass `.vpy`: returns the clip's frame
/// count and, as a side effect, builds the LSMAS `.lwi` index
/// single-process so segment workers only read finished indexes
/// (concurrent creation corrupts them - same lesson as the scoring
/// stage's `prime_lsmas_indices`).
fn vspipe_frame_count(
    ctx: &BoostContext,
    exe: &Path,
    vs_root: &Path,
    vpy: &Path,
) -> Result<u64, String> {
    // Note: no trailing `--` here, unlike `prime_lsmas_indices`: this call
    // must read the "Frames:" line back.
    let out = index_prime(ctx, exe, vs_root, vpy, false).map_err(|e| {
        if e == CANCELLED {
            e
        } else {
            format!("could not size the fast pass: {e}")
        }
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("Frame:"))
            .unwrap_or("vspipe exited without a message");
        return Err(format!("could not size the fast pass: {first}"));
    }
    (ctx.send)(WorkerEvent::EncodeLine(
        "LSMAS indexes prepared (single process) for the fast-pass workers".to_string(),
    ));
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("Frames:"))
        .and_then(|n| n.trim().parse::<u64>().ok())
        .ok_or_else(|| "vspipe --info printed no \"Frames:\" line".to_string())
}

/// The single-process fast pass. Same feed as the final pass: vspipe
/// pipe when filters run (`vs` carries the VapourSynth paths), the source
/// file itself otherwise.
fn run_fast_pass_single(
    ctx: &BoostContext,
    fast_settings: &EncodeSettings,
    vs: Option<(&Path, &Path)>,
    fastpass: &Path,
) -> Result<(), String> {
    let mut vspipe: Option<essencoder_runner::StreamedChild> = None;
    let mut encoder_stdin: Option<std::process::ChildStdout> = None;
    let input: PathBuf = if let (Some(vpy), Some((exe, vs_root))) = (ctx.encode_vpy, vs) {
        let mut vs_cmd = vspipe_command(exe, vs_root);
        vs_cmd.args(["-c", "y4m"]);
        vs_cmd.arg(vpy);
        vs_cmd.arg("-");
        super::prep::note_command(&*ctx.send, "fast pass feed", &vs_cmd);
        let mut vp = essencoder_runner::StreamedChild::spawn(&mut vs_cmd)
            .map_err(|e| format!("could not start vspipe for the fast pass: {e}"))?;
        super::prep::register_child(ctx.pids, ctx.cancel, vp.pid());
        if let Some(err) = vp.take_stderr() {
            let send = Arc::clone(&ctx.send);
            std::thread::spawn(move || {
                essencoder_core::lineio::for_each_line(err, |line| {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        send(WorkerEvent::EncodeLine(format!("vspipe: {trimmed}")));
                    }
                });
            });
        }
        encoder_stdin = vp.take_stdout();
        vspipe = Some(vp);
        PathBuf::from("-")
    } else {
        ctx.source.to_path_buf()
    };

    // Direct file input applies the crop with the encoder's own flag;
    // the piped fast pass receives an already-cropped vspipe stream
    // (the metrics `.vpy` uses the same std.Crop, so both sides match).
    let crop = if ctx.encode_vpy.is_some() {
        None
    } else {
        ctx.settings
            .filters
            .crop
            .encoder_arg(ctx.dims.0, ctx.dims.1)
    };
    let args = use_fast_pass_preset(
        &build_encode_args(
            fast_settings,
            &input,
            fastpass,
            None,
            ctx.color.filter(|c| !c.is_empty()),
            ctx.hdr.filter(|h| !h.is_empty()),
            None, // the analysis pass needs no HDR metadata
            crop.as_deref(),
        ),
        fast_settings.boost.fast_preset_clamped(),
    );
    (ctx.send)(WorkerEvent::EncodeLine(args.join(" ")));
    let mut enc_cmd = Command::new(ctx.encoder);
    enc_cmd.args(&args);
    super::prep::note_command(&*ctx.send, "fast pass", &enc_cmd);
    let mut child =
        match essencoder_runner::StreamedChild::spawn_with_stdin(&mut enc_cmd, encoder_stdin) {
            Ok(child) => child,
            Err(err) => {
                if let Some(mut vp) = vspipe {
                    let _ = vp.kill();
                    let _ = vp.wait();
                }
                return Err(format!("could not start the encoder: {err}"));
            }
        };
    super::prep::register_child(ctx.pids, ctx.cancel, child.pid());

    if let Some(stdout) = child.take_stdout() {
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            use std::io::Read;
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
        return Err("the fast-pass encoder closed without a message".to_string());
    };
    let mut last_emit = Instant::now();
    // Last parsed status line: emitted un-throttled when the stage ends,
    // so the bar never stops mid-way on the tail the 2 s throttle skipped
    // (the encoder writes its final updates in the last second).
    let mut last_progress: Option<essencoder_core::progress::EncodeProgress> = None;
    essencoder_core::lineio::for_each_line(stderr, |line| {
        if let Some(mut progress) = parse_progress_line(line) {
            // This is an analysis stage: the (tiny) fast-pass bitrate
            // and size mean nothing, render it as "analyzing".
            progress.is_analysis = true;
            progress.stage = essencoder_core::progress::ProgressStage::FastPass;
            last_progress = Some(progress);
            if last_emit.elapsed().as_secs_f64() >= 2.0 {
                (ctx.send)(WorkerEvent::EncodeProgress(progress));
                last_emit = Instant::now();
            }
        } else {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("Encoding") {
                (ctx.send)(WorkerEvent::EncodeLine(format!("fast pass: {trimmed}")));
            }
        }
    });
    let status = child.wait();
    if let Some(mut p) = last_progress {
        // The encoder just exited: the fast pass is over, show 100%.
        if p.frames_total > 0 {
            p.frames_done = p.frames_total;
        }
        (ctx.send)(WorkerEvent::EncodeProgress(p));
    }
    if let Some(mut vp) = vspipe {
        let _ = vp.kill();
        let _ = vp.wait();
    }
    ctx.pids.lock().unwrap().clear();
    if ctx.cancel.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("fast pass encoder exited with {s}")),
        Err(err) => Err(format!("waiting for the fast pass: {err}")),
    }
}

/// Kills and reaps every spawned segment pipeline after a failed start.
fn kill_fastpass_pipes(
    pipes: &mut [(
        essencoder_runner::StreamedChild,
        essencoder_runner::StreamedChild,
    )],
) {
    for (vp, enc) in pipes.iter_mut() {
        let _ = vp.kill();
        let _ = vp.wait();
        let _ = enc.kill();
        let _ = enc.wait();
    }
}

/// The parallel fast pass: one
/// `vspipe -s start -e end -c y4m | SvtAv1EncApp -b fastpass-seg{i}.ivf`
/// pipeline per chunk, then the IVF segments merge into `fastpass`
/// (`ivf::concat_ivf_segments`). Everything from stage 2 on reads only
/// the merged file, so it is agnostic to the chunking; the one visible
/// difference is a keyframe at each segment start (each segment encodes
/// independently), which only adds zone boundaries whose neighbours carry
/// nearly the same score and therefore nearly the same CRF.
fn run_fast_pass_segments(
    ctx: &BoostContext,
    fast_settings: &EncodeSettings,
    exe: &Path,
    vs_root: &Path,
    vpy: &Path,
    fastpass: &Path,
    chunks: &[(u64, u64)],
) -> Result<(), String> {
    let dir = fastpass.parent().unwrap_or_else(|| Path::new("."));
    let seg_files: Vec<PathBuf> = (0..chunks.len())
        .map(|i| dir.join(format!("fastpass-seg{i}.ivf")))
        .collect();
    for f in &seg_files {
        let _ = std::fs::remove_file(f);
    }

    // Per-worker frame counters summed for the bar; the emit tick is
    // shared so all workers together still update it about every 2 s
    // like the single pass. The bar's total is deliberately NOT the sum
    // of what the workers report: each segment encoder knows only its
    // own segment (vspipe writes `frame n` into the y4m header), so a
    // sum of those under-counts until every worker has emitted its first
    // line - and then `done` exceeds `total` (1206/1130 seen in practice).
    // The chunk table knows the exact frame count upfront, and the only
    // honest fps here is the aggregate, done / wall-clock.
    let expected_total: u64 = chunks.iter().map(|(s, e)| e - s + 1).sum();
    let stage_started = Instant::now();
    let slots = Arc::new(Mutex::new(vec![0u64; chunks.len()]));
    let last_emit = Arc::new(Mutex::new(Instant::now()));
    // vspipe stderr tails for the failure message (the encoder's own
    // stderr is forwarded live; a dying feed explains the exit code).
    let err_bufs: Vec<Arc<Mutex<Vec<String>>>> = (0..chunks.len())
        .map(|_| Arc::new(Mutex::new(Vec::new())))
        .collect();

    let mut pipes: Vec<(
        essencoder_runner::StreamedChild,
        essencoder_runner::StreamedChild,
    )> = Vec::new();
    let mut reader_threads = Vec::new();
    let color = ctx.color.filter(|c| !c.is_empty());
    let hdr = ctx.hdr.filter(|h| !h.is_empty());

    for (i, ((start, end), seg)) in chunks.iter().zip(&seg_files).enumerate() {
        if ctx.cancel.is_cancelled() {
            kill_fastpass_pipes(&mut pipes);
            ctx.pids.lock().unwrap().clear();
            return Err(CANCELLED.to_string());
        }
        let mut vs_cmd = vspipe_command(exe, vs_root);
        vs_cmd.args(["-s", &start.to_string(), "-e", &end.to_string()]);
        vs_cmd.args(["-c", "y4m"]);
        vs_cmd.arg(vpy);
        vs_cmd.arg("-");
        super::prep::note_command(&*ctx.send, &format!("fast pass feed segment {i}"), &vs_cmd);
        let mut vp = match essencoder_runner::StreamedChild::spawn(&mut vs_cmd) {
            Ok(vp) => vp,
            Err(e) => {
                kill_fastpass_pipes(&mut pipes);
                ctx.pids.lock().unwrap().clear();
                return Err(format!(
                    "could not start vspipe for fast-pass segment {i}: {e}"
                ));
            }
        };
        super::prep::register_child(ctx.pids, ctx.cancel, vp.pid());
        if let Some(err) = vp.take_stderr() {
            let send = Arc::clone(&ctx.send);
            let buf = Arc::clone(&err_bufs[i]);
            reader_threads.push(std::thread::spawn(move || {
                essencoder_core::lineio::for_each_line(err, |line| {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        return;
                    }
                    (send)(WorkerEvent::EncodeLine(format!("vspipe#{i}: {trimmed}")));
                    let mut b = buf.lock().unwrap();
                    b.push(trimmed.to_string());
                    if b.len() > 64 {
                        let excess = b.len() - 64;
                        b.drain(..excess);
                    }
                });
            }));
        }
        let args = use_fast_pass_preset(
            &build_encode_args(
                fast_settings,
                &PathBuf::from("-"),
                seg,
                None,
                color,
                hdr,
                None,
                None,
            ),
            fast_settings.boost.fast_preset_clamped(),
        );
        let mut enc_cmd = Command::new(ctx.encoder);
        enc_cmd.args(&args);
        super::prep::note_command(&*ctx.send, &format!("fast pass segment {i}"), &enc_cmd);
        let mut enc = match essencoder_runner::StreamedChild::spawn_with_stdin(
            &mut enc_cmd,
            vp.take_stdout(),
        ) {
            Ok(enc) => enc,
            Err(err) => {
                let _ = vp.kill();
                let _ = vp.wait();
                kill_fastpass_pipes(&mut pipes);
                ctx.pids.lock().unwrap().clear();
                return Err(format!(
                    "could not start the fast-pass segment {i} encoder: {err}"
                ));
            }
        };
        super::prep::register_child(ctx.pids, ctx.cancel, enc.pid());
        if let Some(stdout) = enc.take_stdout() {
            std::thread::spawn(move || {
                let mut sink = Vec::new();
                use std::io::Read;
                let _ = stdout.take(64 * 1024 * 1024).read_to_end(&mut sink);
            });
        }
        let Some(stderr) = enc.take_stderr() else {
            let _ = enc.kill();
            let _ = enc.wait();
            let _ = vp.kill();
            let _ = vp.wait();
            kill_fastpass_pipes(&mut pipes);
            ctx.pids.lock().unwrap().clear();
            return Err(format!(
                "the fast-pass segment {i} encoder closed without a message"
            ));
        };
        let slots = Arc::clone(&slots);
        let last_emit = Arc::clone(&last_emit);
        let send = Arc::clone(&ctx.send);
        reader_threads.push(std::thread::spawn(move || {
            let mut last: Option<EncodeProgress> = None;
            essencoder_core::lineio::for_each_line(stderr, |line| {
                if let Some(mut p) = parse_progress_line(line) {
                    p.is_analysis = true;
                    p.stage = ProgressStage::FastPass;
                    let done: u64 = {
                        let mut s = slots.lock().unwrap();
                        s[i] = p.frames_done;
                        s.iter().sum()
                    };
                    let mut emit = false;
                    {
                        let mut le = last_emit.lock().unwrap();
                        if le.elapsed().as_secs_f64() >= 2.0 {
                            *le = Instant::now();
                            emit = true;
                        }
                    }
                    if emit {
                        let mut agg = p;
                        agg.frames_done = done;
                        agg.frames_total = expected_total;
                        let secs = stage_started.elapsed().as_secs_f64();
                        agg.fps = if secs > 0.0 { done as f64 / secs } else { 0.0 };
                        (send)(WorkerEvent::EncodeProgress(agg));
                    }
                    last = Some(p);
                } else {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with("Encoding") {
                        (send)(WorkerEvent::EncodeLine(format!("fast pass: {trimmed}")));
                    }
                }
            });
            // This worker is done: emit the running aggregate so the bar
            // never stops on a tail the 2 s throttle skipped.
            if let Some(p) = last {
                let done: u64 = slots.lock().unwrap().iter().sum();
                let mut agg = p;
                agg.frames_done = done;
                agg.frames_total = expected_total;
                let secs = stage_started.elapsed().as_secs_f64();
                agg.fps = if secs > 0.0 { done as f64 / secs } else { 0.0 };
                (send)(WorkerEvent::EncodeProgress(agg));
            }
        }));
        pipes.push((vp, enc));
    }

    // Wait for every pipeline; once one failed, kill the rest instead of
    // encoding frames that will never be merged.
    let mut failed: Option<(usize, String)> = None;
    for (i, (mut vp, mut enc)) in pipes.into_iter().enumerate() {
        if failed.is_some() {
            let _ = vp.kill();
            let _ = enc.kill();
        }
        match enc.wait() {
            Ok(s) if s.success() => {}
            Ok(s) => {
                if failed.is_none() {
                    failed = Some((i, format!("fast-pass segment {i} encoder exited with {s}")));
                }
            }
            Err(err) => {
                if failed.is_none() {
                    failed = Some((i, format!("waiting for fast-pass segment {i}: {err}")));
                }
            }
        }
        let _ = vp.kill();
        let _ = vp.wait();
    }
    for t in reader_threads {
        let _ = t.join();
    }
    ctx.pids.lock().unwrap().clear();
    if ctx.cancel.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    if let Some((i, msg)) = failed {
        // The feed's last lines explain the encoder exit code (scoring
        // lesson: the generic message alone misleads).
        let tail = stderr_tail(err_bufs[i].lock().unwrap().as_slice());
        return Err(if tail.is_empty() {
            msg
        } else {
            format!("{msg}: {tail}")
        });
    }

    // Merge the segment IVFs in frame order, then drop them.
    let mut files: Vec<std::fs::File> = Vec::new();
    for f in &seg_files {
        files.push(std::fs::File::open(f).map_err(|e| format!("opening {}: {e}", f.display()))?);
    }
    let mut out = std::fs::File::create(fastpass)
        .map_err(|e| format!("creating {}: {e}", fastpass.display()))?;
    let total = match concat_ivf_segments(&mut files, &mut out) {
        Ok(total) => total,
        Err(err) => {
            drop(files);
            let _ = std::fs::remove_file(fastpass);
            return Err(format!("fast pass segments are not usable: {err}"));
        }
    };
    drop(files);
    for f in &seg_files {
        let _ = std::fs::remove_file(f);
    }
    (ctx.send)(WorkerEvent::EncodeLine(format!(
        "fast pass: {total} frames merged from {} segments",
        seg_files.len()
    )));
    Ok(())
}

/// Stage 2: score every `sample_step`-th frame through vspipe; the
/// per-frame properties land in `props.json` (`vspipe -j`). `vpy` is the
/// generated metrics script. `expected_samples` is the number of scored
/// frames (ceil(nframes/step)); 0 disables the props polling (fallback to
/// the stderr lines only). `jobs` > 1 splits the sampled frame range over
/// that many vspipe processes (`-s`/`-e`); their props files are merged
/// into `props.json` in chunk order.
fn run_metrics(
    ctx: &BoostContext,
    vpy: &Path,
    props: &Path,
    expected_samples: u64,
    jobs: usize,
) -> Result<(), String> {
    let exe_root = vapoursynth_paths().ok_or(METRICS_NO_VS_MSG)?;
    let (exe, vs_root) = exe_root;
    let chunks = sample_chunks(expected_samples, jobs);
    if chunks.len() > 1 {
        return run_metrics_parallel(ctx, &exe, &vs_root, vpy, props, expected_samples, &chunks);
    }
    run_metrics_single(ctx, &exe, &vs_root, vpy, props, expected_samples)
}

/// What to tell the user when the scoring's vs-zip call fails: the metric
/// is XPSNR only since upstream v2.1, so there is a single plugin to ask
/// about (VShip is still installed for the Denoise page's analysis).
const METRICS_PLUGIN_HINT: &str =
    "is the vs-zip plugin installed? (scripts\\install-vapoursynth.ps1)";

/// Build every LSMAS `.lwi` index the scoring workers will share, once,
/// single-process: `vspipe --info` evaluates the metrics script, which
/// instantiates each `LWLibavSource` and builds its index (the user's
/// source in the app's index cache, the job's fast pass next to itself).
/// Afterwards the parallel workers only read finished indexes
/// (concurrent creation corrupts them, see `run_metrics_parallel`). On a
/// resumed run the indexes exist and this is a quick validation.
fn prime_lsmas_indices(
    ctx: &BoostContext,
    exe: &Path,
    vs_root: &Path,
    vpy: &Path,
) -> Result<(), String> {
    let out = index_prime(ctx, exe, vs_root, vpy, true)?;
    if out.status.success() {
        (ctx.send)(WorkerEvent::EncodeLine(
            "LSMAS indexes prepared (single process) for the scoring workers".to_string(),
        ));
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let first = err
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("Frame:"))
        .unwrap_or("vspipe exited without a message");
    Err(format!("could not build the LSMAS indexes: {first}"))
}

/// The informative tail of a failed vspipe's stderr for the worker error
/// message. vspipe prints the reason on its last line ("Python
/// exception: ...", "vapoursynth.Error: ..."); start there when present,
/// never going back further than six lines. Returns "" when nothing was
/// captured, so the caller can fall back to `METRICS_PLUGIN_HINT` - the
/// hint alone misattributed an LSMAS index race to a missing plugin.
fn stderr_tail(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let n = lines.len();
    let informative = lines.iter().rev().position(|l| {
        let lower = l.to_lowercase();
        lower.contains("exception") || lower.contains("error")
    });
    let start = match informative {
        Some(back) => n - back - 1,
        None => n - 1,
    }
    .max(n.saturating_sub(6));
    lines[start..].join(" | ")
}

fn scoring_progress(done: u64, total: u64, started: &Instant) -> WorkerEvent {
    WorkerEvent::EncodeProgress(essencoder_core::progress::EncodeProgress {
        frames_done: done,
        frames_total: total,
        fps: done as f64 / started.elapsed().as_secs_f64().max(0.05),
        kbps: 0.0,
        size_mb: 0.0,
        is_analysis: true,
        stage: essencoder_core::progress::ProgressStage::Scoring,
        first_run: false,
    })
}

fn run_metrics_single(
    ctx: &BoostContext,
    exe: &Path,
    vs_root: &Path,
    vpy: &Path,
    props: &Path,
    expected_samples: u64,
) -> Result<(), String> {
    let mut cmd = vspipe_command(exe, vs_root);
    cmd.args(["-j"]);
    cmd.arg(props);
    cmd.arg("-p");
    cmd.arg(vpy);
    cmd.arg("--");
    super::prep::note_command(&*ctx.send, "scoring", &cmd);
    let mut child = essencoder_runner::StreamedChild::spawn(&mut cmd)
        .map_err(|e| format!("could not start vspipe for the metrics pass: {e}"))?;
    super::prep::register_child(ctx.pids, ctx.cancel, child.pid());
    let Some(stderr) = child.take_stderr() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("vspipe closed without a message".to_string());
    };
    let stage_start = Instant::now();
    // Progress source. vspipe's stderr "Frame: n/m" lines are block
    // buffered when piped: during a slow (GPU-filtered) run they arrive
    // in bursts minutes apart, which froze the bar mid-stage. props.json
    // instead grows one object-line per scored frame as the pass runs,
    // so a poll thread reads the truth directly and drives the bar.
    let props_driven = expected_samples > 0;
    let poll_stop = Arc::new(AtomicBool::new(false));
    let poller = if props_driven {
        let props = props.to_path_buf();
        let stop = Arc::clone(&poll_stop);
        let send = Arc::clone(&ctx.send);
        Some(std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(900));
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let Ok(text) = std::fs::read_to_string(&props) else {
                continue;
            };
            // Hold back true completion: the forced event after
            // child.wait() is the only one allowed to say 100%.
            let done = essencoder_core::boost::count_props_frames(&text)
                .min(expected_samples - 1)
                .max(1);
            (send)(scoring_progress(done, expected_samples, &stage_start));
        }))
    } else {
        None
    };
    let mut last_emit = Instant::now();
    let mut err_lines: Vec<String> = Vec::new();
    essencoder_core::lineio::for_each_line(stderr, |line| {
        if let Some((done, total)) = parse_vspipe_progress(line) {
            if props_driven {
                return; // props.json polling is the progress source
            }
            if last_emit.elapsed().as_secs_f64() >= 0.5 || done >= total {
                (ctx.send)(scoring_progress(done, total, &stage_start));
                last_emit = Instant::now();
            }
        } else {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("Frame:") {
                (ctx.send)(WorkerEvent::EncodeLine(format!("vspipe: {trimmed}")));
                if err_lines.len() < 64 {
                    err_lines.push(trimmed.to_string());
                }
            }
        }
    });
    let status = child.wait();
    if let Some(poller) = poller {
        // Stop the poller and wait for it to finish: it must not emit a
        // stale frame count after the completion event below.
        poll_stop.store(true, Ordering::Relaxed);
        let _ = poller.join();
    }
    if props_driven {
        // The stage is over: whatever the buffering did to the bar, it
        // ends at exactly 100% with the measured average speed.
        (ctx.send)(scoring_progress(
            expected_samples,
            expected_samples,
            &stage_start,
        ));
    }
    ctx.pids.lock().unwrap().clear();
    if ctx.cancel.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => {
            let tail = stderr_tail(&err_lines);
            if tail.is_empty() {
                Err(format!(
                    "metrics pass exited with {s} - {METRICS_PLUGIN_HINT}"
                ))
            } else {
                Err(format!("metrics pass exited with {s}: {tail}"))
            }
        }
        Err(err) => Err(format!("waiting for the metrics pass: {err}")),
    }
}

/// The parallel flavour of the scoring stage: worker `i` scores its
/// inclusive sample range into `props-<i>.json`; the files merge into
/// `props.json` so stage 3 cannot tell the difference. Concurrent LSMAS
/// *reads* of one source are safe, but concurrent *creation* of its
/// `.lwi` index is not: `fastpass.ivf` was written moments ago, and all
/// workers indexing it at once see each other's half-written file
/// (measured 2026-12-08 with 8 workers: "Unexpected end of file while
/// reading index entry", "lsmas: failed to get video track", exit 1).
/// `prime_lsmas_indices` therefore runs first; the workers then only
/// ever read a finished index.
#[allow(clippy::too_many_arguments)] // one vspipe bundle + its stage data
fn run_metrics_parallel(
    ctx: &BoostContext,
    exe: &Path,
    vs_root: &Path,
    vpy: &Path,
    props: &Path,
    expected_samples: u64,
    chunks: &[(u64, u64)],
) -> Result<(), String> {
    let stage_start = Instant::now();
    prime_lsmas_indices(ctx, exe, vs_root, vpy)?;
    let dir = props.parent().unwrap_or_else(|| Path::new("."));
    let chunk_files: Vec<PathBuf> = (0..chunks.len())
        .map(|i| dir.join(format!("props-{i}.json")))
        .collect();
    for f in &chunk_files {
        let _ = std::fs::remove_file(f);
    }

    let mut children = Vec::new();
    for ((start, end), file) in chunks.iter().zip(&chunk_files) {
        let mut cmd = vspipe_command(exe, vs_root);
        cmd.args(["-s", &start.to_string(), "-e", &end.to_string()]);
        cmd.args(["-j"]);
        cmd.arg(file);
        cmd.arg("-p");
        cmd.arg(vpy);
        cmd.arg("--");
        super::prep::note_command(&*ctx.send, "scoring worker", &cmd);
        match essencoder_runner::StreamedChild::spawn(&mut cmd) {
            Ok(child) => {
                super::prep::register_child(ctx.pids, ctx.cancel, child.pid());
                children.push(child);
            }
            Err(e) => {
                for mut c in children {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                ctx.pids.lock().unwrap().clear();
                return Err(format!("could not start vspipe for the metrics pass: {e}"));
            }
        }
    }

    // Forward each worker's stderr (its error text matters on failure);
    // the "Frame: n/m" lines would interleave, so the props poller drives
    // the bar instead. The last lines are kept per worker for the failure
    // message.
    let mut err_threads = Vec::new();
    let err_bufs: Vec<Arc<Mutex<Vec<String>>>> = (0..children.len())
        .map(|_| Arc::new(Mutex::new(Vec::new())))
        .collect();
    for (i, child) in children.iter_mut().enumerate() {
        let Some(stderr) = child.take_stderr() else {
            continue;
        };
        let send = Arc::clone(&ctx.send);
        let buf = Arc::clone(&err_bufs[i]);
        err_threads.push(std::thread::spawn(move || {
            essencoder_core::lineio::for_each_line(stderr, |line| {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with("Frame:") {
                    return;
                }
                (send)(WorkerEvent::EncodeLine(format!("vspipe#{i}: {trimmed}")));
                let mut b = buf.lock().unwrap();
                b.push(trimmed.to_string());
                if b.len() > 64 {
                    let excess = b.len() - 64;
                    b.drain(..excess);
                }
            });
        }));
    }

    // Progress: sum the complete props lines written by all workers so
    // far (same incremental-file trick as the single pass).
    let props_driven = expected_samples > 0;
    let poll_stop = Arc::new(AtomicBool::new(false));
    let poller = if props_driven {
        let files = chunk_files.clone();
        let stop = Arc::clone(&poll_stop);
        let send = Arc::clone(&ctx.send);
        Some(std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(900));
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut done: u64 = 0;
            for f in &files {
                if let Ok(text) = std::fs::read_to_string(f) {
                    done += essencoder_core::boost::count_props_frames(&text);
                }
            }
            // Hold back true completion: the forced event below is the
            // only one allowed to say 100%.
            let done = done.min(expected_samples - 1).max(1);
            (send)(scoring_progress(done, expected_samples, &stage_start));
        }))
    } else {
        None
    };

    // Wait for every worker; once one has failed, kill the rest instead
    // of letting them score frames that will not be used.
    let mut failed: Option<(usize, String)> = None;
    for (i, mut child) in children.into_iter().enumerate() {
        if failed.is_some() {
            let _ = child.kill();
        }
        match child.wait() {
            Ok(s) if s.success() => {}
            Ok(s) => {
                if failed.is_none() {
                    failed = Some((i, format!("metrics worker {i} exited with {s}")));
                }
            }
            Err(err) => {
                if failed.is_none() {
                    failed = Some((i, format!("waiting for metrics worker {i}: {err}")));
                }
            }
        }
    }
    for t in err_threads {
        let _ = t.join();
    }
    // The message is built after the stderr threads drained: vspipe's
    // last lines explain the exit code, the plugin hint only covers the
    // case where the worker left nothing behind.
    let first_error = failed.map(|(i, msg)| {
        let tail = stderr_tail(err_bufs[i].lock().unwrap().as_slice());
        if tail.is_empty() {
            format!("{msg} - {METRICS_PLUGIN_HINT}")
        } else {
            format!("{msg}: {tail}")
        }
    });
    if let Some(poller) = poller {
        poll_stop.store(true, Ordering::Relaxed);
        let _ = poller.join();
    }
    if props_driven {
        (ctx.send)(scoring_progress(
            expected_samples,
            expected_samples,
            &stage_start,
        ));
    }
    ctx.pids.lock().unwrap().clear();
    if ctx.cancel.is_cancelled() {
        return Err(CANCELLED.to_string());
    }
    if let Some(err) = first_error {
        return Err(err);
    }

    // Merge the chunk props in order, then drop the per-worker files.
    let texts = chunk_files
        .iter()
        .map(|f| std::fs::read_to_string(f).map_err(|e| format!("reading {}: {e}", f.display())))
        .collect::<Result<Vec<String>, String>>()?;
    let merged = merge_props_json(texts.into_iter())?;
    std::fs::write(props, merged).map_err(|e| format!("writing props.json: {e}"))?;
    for f in &chunk_files {
        let _ = std::fs::remove_file(f);
    }
    Ok(())
}

/// Run the stages that are not complete yet and return the zones for the
/// final pass. Errors carry `CANCELLED` when the user hit Cancel.
/// `on_scoring_start` (grain-under-scoring overlap) is called exactly once,
/// right before the scoring stage, and only when this run actually enters
/// it: the fast pass file exists and the LSMAS indexes were primed
/// single-process first, so a thread started there can read the source
/// without racing index creation. A resume with cached scores never calls
/// it (there is no scoring to overlap).
/// Zones straight from a cached analysis, logged the way a fresh pass
/// would have logged them (the reuse line first, then the usual summary).
/// `None` for an entry whose numbers produce nothing usable - the caller
/// then simply runs a fresh analysis.
fn zones_from_cache(ctx: &BoostContext, analysis: &Analysis) -> Option<Vec<Zone>> {
    let boost = ctx.settings.boost;
    let frame_scores = samples_to_frames(&analysis.samples, analysis.sample_step.max(1));
    if frame_scores.is_empty() {
        return None;
    }
    let zones = generate_zones(
        &analysis.keyframes,
        analysis.nframes,
        &frame_scores,
        ctx.settings.crf,
        boost.aggressive,
        boost.unshackle,
    );
    if zones.is_empty() {
        return None;
    }
    let global_median =
        median(&frame_scores[..(analysis.nframes as usize).min(frame_scores.len())]);
    (ctx.send)(WorkerEvent::EncodeLine(format!(
        "Auto-Boost: reusing the cached analysis ({} scenes, scored at CRF {} with XPSNR - the fast pass and the scoring are skipped)",
        analysis.keyframes.len(),
        analysis.crf,
    )));
    (ctx.send)(WorkerEvent::EncodeLine(
        "Auto-Boost 3/4: generating CRF zones".to_string(),
    ));
    (ctx.send)(WorkerEvent::EncodeLine(format!(
        "Auto-Boost: {} scenes, {} ({global_median:.2} median score)",
        analysis.keyframes.len(),
        zones_summary(&zones)
    )));
    Some(zones)
}

/// Runs the whole analysis: resume or cache lookup first, then fast pass,
/// scoring, zone maths. `on_analysis_start` (grain-under-Auto-Boost) fires
/// once at the entry, right after the shared source index was prepared
/// single-process and before the fast pass begins - the grain thread then
/// reads nothing but the source, and its result is joined by the worker
/// before the final pass.
pub fn run_stages(
    ctx: &BoostContext,
    mut on_analysis_start: Option<&mut dyn FnMut()>,
) -> Result<Vec<Zone>, String> {
    let boost = ctx.settings.boost;
    // The analysis depends on the source, the encoder and what the fast
    // pass actually saw - never on the final CRF (measured:
    // docs/boost-crf-reuse.md). This signature is both the key of the
    // shared analysis cache and the stamp that says whether a leftover
    // `abtemp` folder may still be resumed.
    let crop_arg = if ctx.encode_vpy.is_some() {
        None // the piped fast pass crops inside the `.vpy`
    } else {
        ctx.settings
            .filters
            .crop
            .encoder_arg(ctx.dims.0, ctx.dims.1)
    };
    let cache_key: Option<String> = match ctx.encode_vpy {
        Some(vpy) => std::fs::read_to_string(vpy)
            .ok()
            .map(|text| boostcache::analysis_signature(ctx.settings, None, Some(&text))),
        None => Some(boostcache::analysis_signature(
            ctx.settings,
            crop_arg.as_deref(),
            None,
        )),
    };
    let cache_dir = CacheKind::Boost.dir(&essencoder_tools::paths::data_dir());
    let dir = temp_dir_for(ctx.output);
    let fastpass = dir.join("fastpass.ivf");
    let props = dir.join("props.json");
    let mut state = load_state(&dir);
    // The Auto-Boost page's one-shot "force a new analysis": ignore both a
    // resumable folder and the shared cache - the fresh run rewrites the
    // cache entry at the end. (The flag itself is consumed by the app when
    // the encode starts, so a resume of this very job runs without it.)
    if boost.force_new {
        (ctx.send)(WorkerEvent::EncodeLine(
            "Auto-Boost: a fresh analysis was forced - ignoring the cached one and any saved state"
                .to_string(),
        ));
        state = BoostState::default();
    }
    if state.stage >= 1 {
        // A resume may only continue an analysis made with today's
        // settings: reusing a folder left by another crop silently fed
        // old scores - the signature closes that hole. A stage-1 resume
        // also needs the fast pass file (cancelled mid-pass = start over).
        let sig_ok = cache_key
            .as_deref()
            .is_some_and(|key| key == state.signature);
        let fastpass_ok = state.stage >= 2 || fastpass.metadata().map(|m| m.len()).unwrap_or(0) > 0;
        if !sig_ok {
            (ctx.send)(WorkerEvent::EncodeLine(
                "Auto-Boost: the saved analysis was made with different settings - starting a fresh one"
                    .to_string(),
            ));
        }
        if !sig_ok || !fastpass_ok {
            state = BoostState::default();
        }
    }
    // Nothing to resume: a cached analysis from any earlier run - other
    // CRF, other profile, other output name - answers with just the
    // (cheap) zone maths.
    if state.stage == 0 && !boost.force_new {
        if let Some(key) = &cache_key {
            if let Some(analysis) = boostcache::lookup(&cache_dir, ctx.source, ctx.encoder, key) {
                if let Some(zones) = zones_from_cache(ctx, &analysis) {
                    return Ok(zones);
                }
                (ctx.send)(WorkerEvent::EncodeLine(
                    "Auto-Boost: the cached analysis produced no usable zones - running a fresh one"
                        .to_string(),
                ));
            }
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    state.signature = cache_key.clone().unwrap_or_default();

    // Overlap hook (2026-12-19): the grain chain - scene-cut detection,
    // then the grain table - depends on nothing this pipeline produces,
    // only on the source file, so it starts HERE, beside the fast pass,
    // instead of waiting for the scoring entry: on a movie the fast pass
    // is tens of minutes of wall time the grain can already be using.
    // It fires only when an analysis stage will really run (`stage < 2`):
    // a resume whose fast pass AND scoring are already done leaves nothing
    // to overlap, and the log must not claim an overlap that did not
    // happen - that job takes the sequential grain path instead.
    // The grain feed reads the source through the same shared LSMAS
    // `.lwi`, and concurrent index *creation* corrupts it (roadmap
    // item 8), so build that index once, single-process, right first -
    // which also warms it for the fast pass feed (its own `--info` prime
    // after this is warm and costs a moment). With no VapourSynth the
    // grain has no pipe either (FFMS2 reads the file directly), so the
    // hook can fire as-is.
    if state.stage < 2 {
        if let Some(spawn) = on_analysis_start.as_mut() {
            if let Some((exe, vs_root)) = vapoursynth_paths() {
                if let Some(vpy) = ctx.encode_vpy {
                    let out = index_prime(ctx, &exe, &vs_root, vpy, true)?;
                    if !out.status.success() {
                        let err = String::from_utf8_lossy(&out.stderr);
                        let first = err
                            .lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty() && !l.starts_with("Frame:"))
                            .unwrap_or("vspipe exited without a message");
                        return Err(format!("could not build the LSMAS indexes: {first}"));
                    }
                    (ctx.send)(WorkerEvent::EncodeLine(
                        "LSMAS source index prepared (single process) - the grain analysis starts beside the fast pass"
                            .to_string(),
                    ));
                }
            }
            spawn();
        }
    }

    if state.stage < 1 {
        let _ = std::fs::remove_file(&fastpass);
        (ctx.send)(WorkerEvent::EncodeLine(format!(
            "Auto-Boost 1/4: fast pass (--preset {} - analysis only, expect fast)",
            boost.fast_preset_clamped()
        )));
        let started = std::time::Instant::now();
        run_fast_pass(ctx, &fastpass)?;
        // The frame count AND the scene list come straight out of the fast
        // pass's own AV1 stream (`ivf::ivf_scenes`, the same OBU walk
        // upstream v2.1 does) - no ffprobe child decoding a multi-gigabyte
        // file. A stream the walk cannot read (or with no keyframe at frame
        // 0, which no real encode produces) falls back to ffprobe, the tool
        // that answered this question for years - an unreadable analysis is
        // worth a slower encode, not a failed one.
        let scenes = match essencoder_core::ivf::ivf_scenes(&fastpass) {
            Ok(s) if s.keyframes.first() == Some(&0) => Some(s),
            Ok(_) => {
                (ctx.send)(WorkerEvent::EncodeLine(
                    "Auto-Boost: the fast pass stream has no keyframe at frame 0 - asking ffprobe instead"
                        .to_string(),
                ));
                None
            }
            Err(e) => {
                (ctx.send)(WorkerEvent::EncodeLine(format!(
                    "Auto-Boost: cannot read the scene list from the fast pass stream ({e}) - asking ffprobe instead"
                )));
                None
            }
        };
        if let Some(s) = scenes {
            state.nframes = s.frames;
            state.keyframes = s.keyframes;
        } else {
            let ffprobe = ctx
                .ffprobe
                .ok_or("ffprobe is needed for the Auto-Boost stages")?;
            state.nframes = probe_frame_count(ffprobe, &fastpass)?;
            state.keyframes = probe_keyframes(ffprobe, &fastpass)?;
        }
        let nframes = state.nframes;
        state.stage = 1;
        save_state(&dir, &state)?;
        // The fps here tracks the FFT3D driver-state anomaly (see
        // docs/fft3dneocl-diagnostic.md): the same chain runs ~51-65 fps
        // as first FFT3D use after the card was left alone (~20 min or a
        // reboot), ~29-31 fps for runs soon after - so always record how
        // the pass ran.
        let secs = started.elapsed().as_secs_f64().max(0.001);
        (ctx.send)(WorkerEvent::EncodeLine(format!(
            "Auto-Boost: fast pass finished ({nframes} frames, {secs:.1} s, {:.1} fps)",
            nframes as f64 / secs
        )));
    }

    if state.stage < 2 {
        let vpy = dir.join("metrics.vpy");
        let step = boost.sample_step_clamped();
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let ram_mib = essencoder_runner::installed_ram_mib().unwrap_or(16 * 1024);
        // FFT3D denoise runs on the GPU and serializes frames per
        // process, so two overlapping workers pay off - past two the
        // measured scoring throughput is flat, so auto stops at that
        // plateau and free VRAM (each worker loads gigabytes of device
        // buffers) is the hard safety ceiling, see
        // boost::gpu_denoise_scoring_jobs and docs/scoring-parallel-vship.md.
        let gpu_filter = ctx.settings.filters.denoise.enabled;
        let vram_free_mib = if gpu_filter {
            essencoder_runner::dedicated_gpu_free_mib()
        } else {
            None
        };
        let jobs = if gpu_filter {
            let (dw, dh) = ctx
                .settings
                .filters
                .denoise_resolution(ctx.dims.0, ctx.dims.1);
            boost.gpu_denoise_scoring_jobs(cores, vram_free_mib, dw as u64 * dh as u64)
        } else {
            boost.scoring_jobs_resolved(cores)
        };
        let budget = scoring_worker_budget(cores, jobs, ram_mib);
        let threads = budget.threads;
        let cache_mib = budget.cache_mib;
        let script = render_boost_vpy(
            ctx.source,
            &fastpass,
            super::vs_probe::lsmas_index_file(ctx.source).as_deref(),
            &ctx.settings.filters,
            ctx.dims.0,
            ctx.dims.1,
            step,
            budget,
        );
        std::fs::write(&vpy, &script).map_err(|e| format!("writing metrics.vpy: {e}"))?;
        // The overlap hook (grain thread) already fired at the analysis
        // entry, before the fast pass, beside which the whole grain chain
        // now runs. The metrics script also reads `fastpass.ivf`, whose
        // LSMAS index is new - `run_metrics_parallel` primes it (and the
        // shared source index, warm by now) single-process before its
        // workers (concurrent index creation corrupts them - roadmap
        // item 8).
        let step_words = match step {
            1 => "every frame".to_string(),
            2 => "every 2nd frame".to_string(),
            n => format!("every {n}th frame"),
        };
        let worker_words = if gpu_filter {
            let vram = match vram_free_mib {
                Some(v) => format!("VRAM {v} MiB free"),
                None => "VRAM unknown".to_string(),
            };
            format!(
                ", {jobs} worker{}, {threads} threads (GPU denoiser, {vram})",
                if jobs == 1 { "" } else { "s" }
            )
        } else if jobs > 1 {
            format!(", {jobs} parallel workers, {threads} threads each")
        } else {
            String::new()
        };
        (ctx.send)(WorkerEvent::EncodeLine(format!(
            "Auto-Boost 2/4: scoring with XPSNR ({step_words}){worker_words}"
        )));
        (ctx.send)(WorkerEvent::EncodeLine(format!(
            "Auto-Boost: per-worker VapourSynth budget {threads} threads, {cache_mib} MiB cache (of {ram_mib} MiB RAM, {cores} cores)"
        )));
        // One scored frame per step (vspipe -p counts these too).
        let expected_samples = state.nframes.div_ceil(step);
        run_metrics(ctx, &vpy, &props, expected_samples, jobs)?;
        if std::fs::metadata(&props).map(|m| m.len()).unwrap_or(0) == 0 {
            return Err("the metrics pass produced no scores (empty props.json)".to_string());
        }
        // Record the step that produced props.json: stage 3 (possibly a
        // later resume) must expand the samples with the same value.
        state.sample_step = step;
        state.stage = 2;
        // The scene list comes from the fast pass, which is dropped from
        // disk below once the analysis is recorded - a resume (and the
        // cache) must never need the bitstream itself. Stage 1 reads it
        // from the IVF stream; a resume from a state file written before
        // that (keyframes empty) still asks ffprobe here.
        if state.keyframes.is_empty() {
            let kfprobe = ctx
                .ffprobe
                .ok_or("ffprobe is needed for the Auto-Boost stages")?;
            state.keyframes = probe_keyframes(kfprobe, &fastpass)?;
        }
        save_state(&dir, &state)?;
        // Hand the numbers to the shared cache - samples + scene list,
        // never the multi-GB fast pass: the next encode of this source at
        // the same CRF starts straight at the zone maths.
        if let Some(key) = &cache_key {
            let samples = scores_from_props_json(
                &std::fs::read_to_string(&props).map_err(|e| format!("reading props.json: {e}"))?,
            )?;
            let analysis = Analysis {
                nframes: state.nframes,
                sample_step: step,
                samples,
                keyframes: state.keyframes.clone(),
                crf: ctx.settings.crf,
            };
            match boostcache::store(&cache_dir, ctx.source, ctx.encoder, key, &analysis) {
                Ok(_) => (ctx.send)(WorkerEvent::EncodeLine(
                    "Auto-Boost: analysis cached - re-encoding this source at the same CRF will skip the fast pass and the scoring".to_string(),
                )),
                Err(err) => (ctx.send)(WorkerEvent::EncodeLine(format!(
                    "Auto-Boost: could not cache the analysis ({err}) - this encode is unaffected"
                ))),
            }
        }
        // Reclaim the disk: a resume from here only needs the state and
        // props.json, and a fresh run hits the cache instead.
        if std::fs::remove_file(&fastpass).is_ok() {
            (ctx.send)(WorkerEvent::EncodeLine(
                "Auto-Boost: fast pass file removed (the analysis itself is kept)".to_string(),
            ));
        }
    }

    let ffprobe = ctx
        .ffprobe
        .ok_or("ffprobe is needed for the Auto-Boost stages")?;
    (ctx.send)(WorkerEvent::EncodeLine(
        "Auto-Boost 3/4: generating CRF zones".to_string(),
    ));
    // Scene starts: recorded by stage 2 since the fast pass may be gone.
    // State files written before that field probe the file as they used to.
    let keyframes = if state.keyframes.is_empty() {
        probe_keyframes(ffprobe, &fastpass)?
    } else {
        state.keyframes.clone()
    };
    let props_text = std::fs::read_to_string(&props)
        .map_err(|e| format!("reading props.json: {e} (re-run the job to redo the metrics)"))?;
    let samples = scores_from_props_json(&props_text)?;
    if samples.is_empty() {
        return Err("the metrics file has no scores".to_string());
    }
    // Expand the samples with the step props.json was made with (state),
    // not the current setting: on resume the user may have moved it.
    let step = if state.sample_step == 0 {
        boost.sample_step_clamped()
    } else {
        state.sample_step
    };
    let frame_scores = samples_to_frames(&samples, step);
    let nframes = if state.nframes > 0 {
        state.nframes
    } else {
        frame_scores.len() as u64
    };
    let zones = generate_zones(
        &keyframes,
        nframes,
        &frame_scores,
        ctx.settings.crf,
        boost.aggressive,
        boost.unshackle,
    );
    if zones.is_empty() {
        return Err("zone generation produced no zones".to_string());
    }
    let global_median = median(&frame_scores[..(nframes as usize).min(frame_scores.len())]);
    (ctx.send)(WorkerEvent::EncodeLine(format!(
        "Auto-Boost: {} scenes, {} ({global_median:.2} median score)",
        keyframes.len(),
        zones_summary(&zones)
    )));
    state.zones.clone_from(&zones);
    state.stage = 3;
    save_state(&dir, &state)?;
    Ok(zones)
}

/// Error string returned when the user pressed Cancel (the worker checks it
/// to report "cancelled" instead of "failed").
pub const CANCELLED: &str = "__cancelled__";
const FASTPASS_NO_VS_MSG: &str =
    "Auto-Boost with filters needs VapourSynth - run scripts\\install-vapoursynth.ps1";
const METRICS_NO_VS_MSG: &str =
    "Auto-Boost needs VapourSynth with the vs-zip plugin - run scripts\\install-vapoursynth.ps1";

#[cfg(test)]
mod tests {
    use super::stderr_tail;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn stderr_tail_starts_at_the_error_line() {
        let l = lines(&[
            "Creating lwi index file 100%",
            "Script evaluation failed:",
            "Python exception: lsmas: failed to get video track.",
            "Traceback (most recent call last):",
            "vapoursynth.Error: lsmas: failed to get video track.",
        ]);
        assert_eq!(
            stderr_tail(&l),
            "vapoursynth.Error: lsmas: failed to get video track."
        );
    }

    #[test]
    fn stderr_tail_caps_how_far_it_goes_back() {
        let mut l: Vec<String> = (0..20).map(|i| format!("noise {i}")).collect();
        l.push("an error mention".to_string());
        l.push("more".to_string());
        let tail = stderr_tail(&l);
        assert!(tail.contains("an error mention"));
        assert!(tail.matches(" | ").count() <= 5, "tail too long: {tail}");
        // Without any error mention: just the last line.
        let quiet: Vec<String> = (0..20).map(|i| format!("noise {i}")).collect();
        assert_eq!(stderr_tail(&quiet), "noise 19");
        assert_eq!(stderr_tail(&[]), "");
    }
}
