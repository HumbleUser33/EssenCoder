//! The Encode screen: source card, encoder settings, WebM encode with live
//! progress, and the 10-second test encode. Filters live in their own tab.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;
use essencoder_core::boost::BoostMetric;
use essencoder_core::crop::CropSettings;
use essencoder_core::encode::{
    build_encode_args, build_mux_args, Container, GrainMode, RateControl, SampleRange, Speed, Tune,
};
use essencoder_core::filters::{render_vpy, FilterOrder, FilterSettings, ResizeKernel};
use essencoder_core::probe::VideoInfo;
use essencoder_core::progress::{parse_progress_line, EncodeProgress};

use super::{EssenCoderApp, WorkerEvent};

/// Persistent per-encode log (`data/logs/encode-<epoch>.log`) so a failure
/// that happens while nobody is watching the window can still be read after
/// the fact. Flushed per line: survives a force-quit of the app. A missing
/// log directory is never fatal - logging just silently stays off.
struct JobLog {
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

    fn line(&self, msg: &str) {
        use std::io::Write;
        if let Some(w) = self.writer.lock().unwrap().as_mut() {
            let _ = writeln!(w, "[{:>7.1}s] {msg}", self.started.elapsed().as_secs_f64());
            let _ = w.flush();
        }
    }
}

/// Report sent by the encode worker when the encoder exits.
pub struct EncodeDoneReport {
    pub cancelled: bool,
    pub ok: bool,
    pub why: String,
    pub output: PathBuf,
    pub size_bytes: u64,
    pub secs: u64,
    /// Queue job this run belongs to (`None` for a one-off Encode-tab run).
    pub job_id: Option<u64>,
    /// The persistent per-encode log file (written even when cancelled).
    pub log_path: PathBuf,
}

/// Everything the shared encode worker needs. The Encode tab builds one for
/// direct and test encodes, the Queue tab builds one per queued job, the
/// `--headless` CLI mode one from a `jobs.json` file.
pub(crate) struct EncodeRun {
    pub encoder: PathBuf,
    pub source: PathBuf,
    pub output: PathBuf,
    pub settings: essencoder_core::encode::EncodeSettings,
    pub sample: Option<SampleRange>,
    /// Cached probe values; `None` makes the worker run ffprobe itself.
    pub dims: Option<(u32, u32)>,
    pub frame_count: Option<u64>,
    /// Full cached probe (color flags for piped input).
    pub video_info: Option<essencoder_core::probe::VideoInfo>,
    pub ffprobe: Option<PathBuf>,
    /// Dynamic HDR extraction tools (`None` = DV/HDR10+ layer is skipped,
    /// logged as a note).
    pub dovi_tool: Option<PathBuf>,
    pub hdr10plus_tool: Option<PathBuf>,
    /// Grain table pre-analysis tools (`None` = the Table grain mode
    /// degrades to no grain, logged as a note).
    pub svt_fg: Option<PathBuf>,
    pub svt_scd: Option<PathBuf>,
    pub job_id: Option<u64>,
    /// Cancel plumbing shared with the worker.
    pub cancel: Arc<AtomicBool>,
    pub pids: Arc<Mutex<Vec<u32>>>,
}

/// Screen state for the Encode tab.
#[derive(Default)]
pub struct EncodeState {
    pub source: Option<PathBuf>,
    pub info: Option<VideoInfo>,
    pub probe_error: Option<String>,
    pub settings: essencoder_core::encode::EncodeSettings,
    /// Editable output path (`.webm`).
    pub output: String,
    /// Test encode: start position (s) and length (s).
    pub test_start_sec: f64,
    pub test_length_sec: f64,
    pub running: bool,
    pub progress: Option<EncodeProgress>,
    /// Frame count fallback for the progress bar when the encoder does not
    /// know the total (piped y4m input).
    pub total_hint: Option<u64>,
    pub done_msg: Option<(String, bool)>, // (text, is_error)
    pub encoder_log: Vec<String>,
    pub started_at: Option<Instant>,
    /// Cancel plumbing shared with the encode worker.
    pub cancel: Arc<AtomicBool>,
    /// Pids of all running child processes (encoder + vspipe).
    pub pids: Arc<Mutex<Vec<u32>>>,
    /// Output file already exists: Some(test) while the confirmation dialog
    /// is open.
    pub confirm_overwrite: Option<bool>,
    /// Persistent log file of the most recent encode (survives cancel).
    pub last_log: Option<PathBuf>,
    /// A crop detection or crop preview child process is running.
    pub crop_busy: bool,
    /// Cropped preview frame, once decoded from ffmpeg's PPM output.
    pub crop_preview_frame: Option<essencoder_core::crop::CroppedFrame>,
    /// The preview as a GPU texture (built in the Filters tab).
    pub crop_preview: Option<egui::TextureHandle>,
    pub crop_preview_error: Option<String>,
    /// Inline one-line status under the crop buttons (text, is_error).
    pub crop_msg: Option<(String, bool)>,
    /// Counter giving each preview temp file a fresh name.
    pub crop_preview_seq: u64,
}

impl EncodeState {
    pub fn new(settings: essencoder_core::encode::EncodeSettings) -> Self {
        Self {
            settings,
            test_start_sec: 30.0,
            test_length_sec: 10.0,
            ..Default::default()
        }
    }

    pub(super) fn push_line(&mut self, line: String) {
        self.encoder_log.push(line);
        let overflow = self.encoder_log.len().saturating_sub(400);
        if overflow > 0 {
            self.encoder_log.drain(..overflow);
        }
    }
}

/// `Sample.mkv` -> `Sample.av1.webm` / `Sample.av1.mkv` (same folder).
fn default_output(source: &Path, container: Container) -> String {
    source
        .with_extension(format!("av1.{}", container.as_str()))
        .display()
        .to_string()
}

/// Output path for the test encode, derived from the user's output
/// (keeps the container extension of that output).
fn test_output_for(output: &str) -> String {
    let path = Path::new(output);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    let ext = match path.extension().and_then(|e| e.to_str()) {
        Some("mkv") => "mkv",
        _ => "webm",
    };
    path.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}-test.{ext}"))
        .display()
        .to_string()
}

/// Where the encoder writes for the MKV pipeline: a temporary WebM that
/// ffmpeg copy-muxes (with the source's audio/subtitles) into the final
/// `.mkv`, then deletes.
fn mux_temp_path(final_out: &Path) -> PathBuf {
    let stem = final_out
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    final_out.with_file_name(format!("{stem}.mux-temp.webm"))
}

/// The generated `.vpy` goes next to the output file for debugging.
fn vpy_path_for(output: &Path) -> PathBuf {
    output.with_extension("essencoder.vpy")
}

/// Temporary dynamic-HDR extraction file (DV RPU / HDR10+ JSON), next to
/// the encoder output and deleted once the encode is through.
fn dyn_meta_temp_path(encode_out: &Path, suffix: &str) -> PathBuf {
    let stem = encode_out
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    encode_out.with_file_name(format!("{stem}.{suffix}"))
}

/// Runs one dynamic-HDR extraction tool (`dovi_tool` / `hdr10plus_tool`)
/// and returns its output file on success. Any problem (missing tool,
/// non-zero exit, empty output) is only logged: the encode continues
/// without that metadata layer, never fails because of it.
fn extract_dyn_hdr_layer(
    exe: Option<&PathBuf>,
    args: &[String],
    out: &Path,
    tool: &str,
    layer: &str,
    missing_msg: &str,
    send: &impl Fn(WorkerEvent),
) -> Option<PathBuf> {
    let Some(exe) = exe else {
        send(WorkerEvent::EncodeLine(missing_msg.to_string()));
        return None;
    };
    send(WorkerEvent::EncodeLine(format!(
        "extracting {layer}: {tool} {}",
        args.join(" ")
    )));
    match essencoder_runner::run_capture(std::process::Command::new(exe).args(args)) {
        Ok(o) if o.status.success() && out.is_file() => Some(out.to_path_buf()),
        Ok(o) => {
            send(WorkerEvent::EncodeLine(format!(
                "{tool} failed ({}): encoding without {layer}",
                String::from_utf8_lossy(&o.stderr)
                    .lines()
                    .next()
                    .unwrap_or("no output")
            )));
            None
        }
        Err(err) => {
            send(WorkerEvent::EncodeLine(format!(
                "could not start {tool} ({err}): encoding without {layer}"
            )));
            None
        }
    }
}

/// Re-compute the Dolby Vision L5 active-area metadata for a cropped
/// encode and verify the result (see `essencoder_core::dovi_guard`).
/// Returns the RPU to hand to the encoder, or `None` to drop the DV
/// layer: metadata that would mislabel the cropped picture is never
/// shipped. Temp files are appended to `dyn_temps` for cleanup.
fn guard_dovi_crop(
    dovi_tool: &Path,
    rpu: &Path,
    crop: &CropSettings,
    encode_out: &Path,
    dyn_temps: &mut Vec<PathBuf>,
    send: &impl Fn(WorkerEvent),
) -> Option<PathBuf> {
    let run = |args: &[&str]| -> Result<String, String> {
        match essencoder_runner::run_capture(std::process::Command::new(dovi_tool).args(args)) {
            Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr)
                .lines()
                .next()
                .unwrap_or("failed")
                .to_string()),
            Err(err) => Err(format!("could not start dovi_tool: {err}")),
        }
    };
    let drop_layer = |why: &str| {
        send(WorkerEvent::EncodeLine(format!(
            "Dolby Vision L5 check: {why} - encoding WITHOUT the DV layer \
             (wrong metadata would mislabel the cropped picture)"
        )));
        None
    };
    send(WorkerEvent::EncodeLine(
        "crop + Dolby Vision: checking the L5 active-area metadata...".to_string(),
    ));
    // 1. Read the current offsets.
    let l5_path = dyn_meta_temp_path(encode_out, "dvl5-temp.json");
    dyn_temps.push(l5_path.clone());
    let level5_arg = format!("level5={}", l5_path.display());
    if let Err(why) = run(&[
        "export",
        "-i",
        &rpu.display().to_string(),
        "-d",
        &level5_arg,
    ]) {
        return drop_layer(&format!("could not read the L5 metadata ({why})"));
    }
    use essencoder_core::dovi_guard::{self, L5Plan};
    let export = match std::fs::read_to_string(&l5_path)
        .ok()
        .and_then(|s| dovi_guard::parse_l5_export(&s))
    {
        Some(v) => v,
        None => return drop_layer("the L5 export could not be parsed"),
    };
    // 2. Decide the fix.
    let patch = match dovi_guard::plan_l5_for_crop(&export, crop) {
        L5Plan::NoMetadata => {
            send(WorkerEvent::EncodeLine(
                "DV metadata carries no L5 geometry - the crop cannot break it".to_string(),
            ));
            return Some(rpu.to_path_buf());
        }
        L5Plan::NoChange => {
            send(WorkerEvent::EncodeLine(
                "DV L5 active area already describes a full frame - crop consistent".to_string(),
            ));
            return Some(rpu.to_path_buf());
        }
        L5Plan::Malformed => return drop_layer("unexpected L5 export structure"),
        L5Plan::Patch(config) => config,
    };
    // 3. Rewrite the RPU.
    let cfg_path = dyn_meta_temp_path(encode_out, "dvl5-edit-temp.json");
    let patched = dyn_meta_temp_path(encode_out, "dvtemp-crop.rpu");
    dyn_temps.push(cfg_path.clone());
    dyn_temps.push(patched.clone());
    if std::fs::write(&cfg_path, patch.to_string()).is_err() {
        return drop_layer("could not write the editor config");
    }
    if let Err(why) = run(&[
        "editor",
        "-i",
        &rpu.display().to_string(),
        "-j",
        &cfg_path.display().to_string(),
        "-o",
        &patched.display().to_string(),
    ]) {
        return drop_layer(&format!("dovi_tool editor failed ({why})"));
    }
    if !patched.is_file() {
        return drop_layer("dovi_tool editor wrote no output");
    }
    // 4. Verify frame 0 of the patched file before trusting it.
    let Some(expected) = dovi_guard::expected_frame0(&export, crop) else {
        return drop_layer("the L5 export has no usable frame-0 mapping");
    };
    let info = match run(&["info", "-f", "0", &patched.display().to_string()]) {
        Ok(stdout) => stdout,
        Err(why) => return drop_layer(&format!("verification failed to run ({why})")),
    };
    if dovi_guard::parse_active_area_info_text(&info) != Some(expected) {
        return drop_layer(
            "the patched RPU did not verify (frame 0 differs from the expected offsets)",
        );
    }
    send(WorkerEvent::EncodeLine(format!(
        "DV L5 active area rewritten for the crop and verified (target L{} T{} R{} B{})",
        expected.left, expected.top, expected.right, expected.bottom
    )));
    Some(patched)
}

/// Inputs of one grain-table pre-analysis (`essencoder_core::fgtable`).
struct GrainPass<'a> {
    svt_fg: &'a Path,
    svt_scd: Option<&'a Path>,
    ffmpeg: Option<&'a Path>,
    /// (vspipe, .vpy) when the filter pipeline is active: the analysed
    /// frames must be the encoded ones, so the analysis reads the same
    /// y4m stream.
    pipeline: Option<(&'a Path, &'a Path)>,
    /// Encoder `--crop` value (`W:H:X:Y`) when a crop is active: ffmpeg
    /// applies it to the analysis stream, so the grain model matches the
    /// coded resolution (grain amplitude scales with resolution).
    crop_vf: Option<&'a str>,
    source: &'a Path,
    grain: &'a essencoder_core::encode::GrainSettings,
    frame_count: Option<u64>,
    dims: (u32, u32),
    encode_out: &'a Path,
    dyn_temps: &'a mut Vec<PathBuf>,
    cancel: &'a std::sync::atomic::AtomicBool,
    pids: &'a std::sync::Mutex<Vec<u32>>,
    send: &'a dyn Fn(WorkerEvent),
}

/// Runs the `SvtFgEssential` pre-analysis pass before the encode.
/// Returns the table path, or None to encode without grain synthesis:
/// a missing tool or a failed analysis is logged and never fails the
/// encode (same policy as the dynamic HDR layers).
fn grain_table_pass(g: &mut GrainPass) -> Option<PathBuf> {
    use essencoder_core::fgtable as fgt;
    let line = |m: String| (g.send)(WorkerEvent::EncodeLine(m));
    // The analysis reads the whole source with no per-line progress at
    // all (only a final summary), so the UI shows a plain-text notice
    // instead of a bar - and drops any stale stage state meanwhile.
    (g.send)(WorkerEvent::EncodeProgress(
        essencoder_core::progress::stage_start(
            g.frame_count.unwrap_or(0),
            essencoder_core::progress::ProgressStage::GrainTable,
        ),
    ));
    let table = dyn_meta_temp_path(g.encode_out, "grain-temp.tbl");
    g.dyn_temps.push(table.clone());
    let piped = g.pipeline.is_some();

    // 1. Auto mode: the scene-cut list lets the estimator restart per
    // scene (recommended upstream). Only for direct input - on the
    // piped path it would cost a second full run of the filter chain,
    // and v1.1.0 estimates across cuts well on its own.
    let scenes = if !g.grain.table_diff && g.grain.table_scene_cuts && !piped {
        match g.svt_scd {
            Some(scd) => {
                let cfg = dyn_meta_temp_path(g.encode_out, "grain-scenes-temp.cfg");
                g.dyn_temps.push(cfg.clone());
                line("grain table: detecting scene cuts (SvtScdEssential)...".to_string());
                let r = essencoder_runner::run_capture(
                    std::process::Command::new(scd).args(fgt::scd_args(g.source, &cfg)),
                );
                if matches!(&r, Ok(o) if o.status.success()) && cfg.is_file() {
                    Some(cfg)
                } else {
                    line(
                        "scene-cut detection failed - estimating without the keyframe list"
                            .to_string(),
                    );
                    None
                }
            }
            None => {
                line(
                    "SvtScdEssential is not installed - estimating without the keyframe list"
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
                line("grain table (difference): select the original grainy video first - encoding without the table".to_string());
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
        let Some(ffmpeg) = g.ffmpeg else {
            line("grain table (difference): ffmpeg is needed to convert the denoised video - encoding without the table".to_string());
            return None;
        };
        let out = dyn_meta_temp_path(g.encode_out, "grain-dn-temp.y4m");
        g.dyn_temps.push(out.clone());
        line(
            "grain table (difference): converting the denoised video to a raw stream..."
                .to_string(),
        );
        let r = essencoder_runner::run_capture(
            std::process::Command::new(ffmpeg)
                .args(fgt::reference_y4m_args(g.source, &out, g.crop_vf)),
        );
        match &r {
            Ok(o) if o.status.success() && out.is_file() => {}
            Ok(o) => {
                line(format!(
                    "conversion failed ({}) - encoding without the table",
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .last()
                        .unwrap_or("?")
                ));
                return None;
            }
            Err(err) => {
                line(format!(
                    "conversion failed ({err}) - encoding without the table"
                ));
                return None;
            }
        }
        Some(out)
    } else {
        None
    };

    if g.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }

    // 3. The analysis itself. Auto with direct (uncropped) input reads
    // the file (FFMS2); anything else streams the exact frames on stdin:
    // a crop must reach the analysis (grain scales with coded resolution),
    // and the filter pipeline is the only way to see filtered frames.
    let use_pipe = g.grain.table_diff || piped || g.crop_vf.is_some();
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

    // Producer of the stdin y4m stream. Diff mode: the grainy original
    // (`--source -`; SvtFgEssential allows only one pipe reader, and the
    // denoised side already went to a file). Auto + filters: the exact
    // frames the encoder will see, straight from the pipeline.
    let mut producer: Option<essencoder_runner::StreamedChild> = None;
    let stdin = if use_pipe {
        let spawned = match (&grainy, g.pipeline) {
            (None, Some((vspipe, vpy))) => {
                let mut c = std::process::Command::new(vspipe);
                c.args(["-c", "y4m"]).arg(vpy).arg("-");
                let mut path_env = OsString::from(vapoursynth_root());
                path_env.push(";");
                path_env.push(std::env::var_os("PATH").unwrap_or_default());
                c.env("PATH", path_env);
                essencoder_runner::StreamedChild::spawn(&mut c)
            }
            _ => match g.ffmpeg {
                Some(ffmpeg) => {
                    let mut c = std::process::Command::new(ffmpeg);
                    c.args(fgt::reference_y4m_args(
                        grainy.as_deref().unwrap_or(g.source),
                        Path::new("-"),
                        g.crop_vf,
                    ));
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
        g.pids.lock().unwrap().push(prod.pid());
        // Drain the producer's stderr: progress chatter, never fatal
        // (SvtFgEssential reports the real error itself).
        if let Some(err) = prod.take_stderr() {
            std::thread::spawn(move || {
                essencoder_core::lineio::for_each_line(err, |_| {});
            });
        }
        let out = prod.take_stdout();
        producer = Some(prod);
        out
    } else {
        None
    };

    let mut child = match essencoder_runner::StreamedChild::spawn_with_stdin(
        std::process::Command::new(g.svt_fg).args(&fg_args),
        stdin,
    ) {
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
    g.pids.lock().unwrap().push(child.pid());
    // SvtFgEssential writes its progress and the completion line to
    // stderr; collect it for the verdict.
    let err_buf = Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(err) = child.take_stderr() {
        let buf = err_buf.clone();
        std::thread::spawn(move || {
            essencoder_core::lineio::for_each_line(err, |l| {
                buf.lock().unwrap().push_str(l);
                buf.lock().unwrap().push('\n');
            });
        });
    }
    // stdout is not used by SvtFgEssential here - drain so it cannot block.
    if let Some(out) = child.take_stdout() {
        std::thread::spawn(move || {
            essencoder_core::lineio::for_each_line(out, |_| {});
        });
    }
    let status = child.wait();

    // Drop the producer handle explicitly (its process ends with the pipe).
    drop(producer);

    let err_text = err_buf.lock().unwrap().clone();
    let ok = matches!(&status, Ok(s) if s.success()) && table.is_file();
    if !ok {
        let why = err_text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty() && !l.contains("Initialized video source"))
            .unwrap_or("SvtFgEssential exited with an error")
            .to_string();
        line(format!(
            "grain table analysis failed ({why}) - encoding without it"
        ));
        return None;
    }
    match fgt::parse_processed_line(&err_text) {
        Some((_, 0)) => {
            line(
                "grain table analysis found no film grain in these frames - encoding without it"
                    .to_string(),
            );
            None
        }
        Some((frames, produced)) => {
            line(format!(
                "grain table ready: {produced}/{frames} frames carry grain parameters"
            ));
            Some(table)
        }
        None => {
            line("grain table written (analysis reported no frame summary)".to_string());
            Some(table)
        }
    }
}

/// VapourSynth install root (`tools/vapoursynth`, holds python312.dll).
fn vapoursynth_root() -> PathBuf {
    essencoder_tools::paths::tools_dir().join("vapoursynth")
}

/// (vspipe.exe, install root) when VapourSynth is set up.
pub(super) fn vapoursynth_paths() -> Option<(PathBuf, PathBuf)> {
    let root = vapoursynth_root();
    let vspipe = root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth")
        .join("vspipe.exe");
    vspipe.is_file().then_some((vspipe, root))
}

/// The tools updater installs `fft3dneocl.dll` into
/// `tools/vapoursynth/plugins`; vspipe loads plugins from the package
/// folder. Keep the runtime copy fresh after an updater install.
fn refresh_vapoursynth_plugins(vs_root: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    let updater_dir = vapoursynth_root().join("plugins");
    let runtime_dir = vs_root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth")
        .join("plugins");
    for name in ["fft3dneocl.dll"] {
        let src = updater_dir.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = runtime_dir.join(name);
        let needs_copy = match (src.metadata(), dst.metadata()) {
            (Ok(s), Ok(d)) => match (s.modified(), d.modified()) {
                (Ok(sm), Ok(dm)) => sm > dm,
                _ => true,
            },
            (_, Err(_)) => true,
            _ => false,
        };
        if needs_copy {
            match std::fs::create_dir_all(&runtime_dir).and_then(|()| std::fs::copy(&src, &dst)) {
                Ok(_) => notes.push(format!("updated {name} in the VapourSynth plugin folder")),
                Err(err) => notes.push(format!("ERROR copying {name}: {err}")),
            }
        }
    }
    notes
}

/// Run ffprobe and parse its JSON summary. Shared by the source card and
/// by the encode worker (which probes queued jobs on its own thread).
fn probe_ffprobe(ffprobe: &Path, source: &Path) -> Result<VideoInfo, String> {
    let text = essencoder_runner::run_capture(Command::new(ffprobe).args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_streams",
        "-show_format",
        source.to_string_lossy().as_ref(),
    ]))
    .map_err(|err| format!("running ffprobe: {err}"))
    .and_then(|out| {
        String::from_utf8(out.stdout).map_err(|err| format!("ffprobe output: {err}"))
    })?;
    let mut info =
        essencoder_core::probe::parse_ffprobe_json(&text).map_err(|err| format!("{err:#}"))?;

    // The HDR10 static metadata (mastering display + MaxCLL/MaxFALL) lives
    // in the *decoded frame* side data, not in the stream metadata: read
    // one frame to get it. Missing data only means fewer encoder flags.
    if info.hdr.hdr10 || info.hdr.hlg {
        // Re-select the exact main video stream found above: in some MKV
        // files the cover art is the first video stream (`v:0`).
        let stream_sel = info
            .stream_index
            .map(|i| i.to_string())
            .unwrap_or_else(|| "v:0".to_string());
        if let Ok(out) = essencoder_runner::run_capture(Command::new(ffprobe).args([
            "-v",
            "error",
            "-select_streams",
            stream_sel.as_str(),
            "-read_intervals",
            "%+#1",
            "-show_frames",
            "-show_entries",
            "frame=side_data_list",
            "-print_format",
            "json",
            source.to_string_lossy().as_ref(),
        ])) {
            let frame = essencoder_core::probe::parse_first_frame_side_data(
                &String::from_utf8_lossy(&out.stdout),
            );
            info.hdr.mastering = frame.mastering;
            if let Some((max_cll, max_fall)) = frame.light {
                info.hdr.max_cll = max_cll;
                info.hdr.max_fall = max_fall;
            }
            // HDR10+ / Dolby Vision RPU SEI also only show up per frame
            // (MKVs without a DOVI configuration record are invisible to
            // the stream-level probe above).
            info.hdr.hdr10_plus |= frame.hdr10_plus;
            info.hdr.dovi_rpu_present = frame.dovi_rpu_present;
        }
    }
    Ok(info)
}

pub(super) fn fmt_secs(total: f64) -> String {
    if !total.is_finite() || total <= 0.0 {
        return "-".to_string();
    }
    let (h, m, s) = (
        (total / 3600.0).floor() as u64,
        ((total / 60.0) % 60.0).floor() as u64,
        (total % 60.0).floor() as u64,
    );
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}:{s:02}")
    }
}

/// One-line progress text shared by the Encode and Queue tabs. Analysis
/// stages (Auto-Boost metrics) have no output bitrate, and a speed of 0
/// renders as "-" rather than a nonsense ETA.
pub(super) fn progress_text(p: &EncodeProgress, total: u64, done: u64) -> String {
    if p.stage == essencoder_core::progress::ProgressStage::GrainTable {
        // The tool reports nothing per frame: no counts, no ETA, no bar.
        return "analyzing grain table (pre-analysis) - reading every frame, please wait"
            .to_string();
    }
    let stage_label = match p.stage {
        essencoder_core::progress::ProgressStage::FastPass => " (fast pass)",
        essencoder_core::progress::ProgressStage::Scoring => " (scoring)",
        _ => "",
    };
    let total_text = if total > 0 {
        total.to_string()
    } else {
        "?".to_string()
    };
    let eta = if p.fps > 0.0 && total > done {
        fmt_secs((total - done) as f64 / p.fps)
    } else if total != 0 && total <= done {
        "0:00".to_string()
    } else {
        fmt_secs(-1.0)
    };
    if p.is_analysis {
        format!(
            "analyzing{stage_label} {done} / {total_text} frames    {:.1} fps    ETA {eta}",
            p.fps
        )
    } else {
        format!(
            "{done} / {total_text} frames    {:.1} fps    {:.0} kb/s    {:.1} MB    ETA {eta}",
            p.fps, p.kbps, p.size_mb
        )
    }
}

/// Label for the Auto-Boost scoring precision combo.
fn sample_step_label(step: u32) -> String {
    match step {
        1 => "every frame".to_string(),
        2 => "every 2nd frame".to_string(),
        n => format!("1 in {n} (upstream default)"),
    }
}

/// One-line summary of the active filters, shown in the Encode tab.
fn describe_filters(f: &FilterSettings, src: Option<(u32, u32)>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if f.crop.is_active() {
        parts.push(format!(
            "crop L{} T{} R{} B{}",
            f.crop.left, f.crop.top, f.crop.right, f.crop.bottom
        ));
    }
    if f.denoise.enabled {
        parts.push(format!("FFT3D denoise (sigma {:.2})", f.denoise.sigma));
    }
    if f.resize.enabled {
        let (w, h) = match src {
            Some((sw, sh)) if sw > 0 && sh > 0 => f.output_size(sw, sh),
            _ => (f.resize.width, f.resize.height),
        };
        parts.push(format!("{:?} resize to {}x{}", f.resize.kernel, w, h));
    }
    let mut s = parts.join(" + ");
    if f.denoise.enabled && f.resize.enabled {
        s.push_str(match f.order {
            FilterOrder::DenoiseFirst => " (denoise first)",
            FilterOrder::ResizeFirst => " (resize first)",
        });
    }
    s
}

/// `Temporal mode` labels for the bt combo.
const BT_MODES: [(&str, i32); 7] = [
    ("-1 - sharpen only", -1),
    ("0 - Kalman", 0),
    ("1 - 2D (no temporal)", 1),
    ("2 - 3D light", 2),
    ("3 - 3D (recommended)", 3),
    ("4 - 3D strong", 4),
    ("5 - 3D strongest", 5),
];

const BLOCK_SIZES: [i32; 4] = [16, 32, 64, 128];

impl EssenCoderApp {
    pub(super) fn encode_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_open = false;
        let mut want_encode = false;
        let mut want_test = false;
        let mut want_cancel = false;
        let mut want_filters = false;

        egui::ScrollArea::vertical()
            .id_salt("encode_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // ---- source --------------------------------------------------
                ui.horizontal(|ui| {
                    if ui.button("Open video...").clicked() {
                        want_open = true;
                    }
                    match &self.encode.source {
                        Some(path) => {
                            ui.strong(
                                path.file_name()
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            );
                            if let Some(info) = &self.encode.info {
                                let hdr = info.hdr.label();
                                let color = if hdr == "SDR" {
                                    egui::Color32::GRAY
                                } else {
                                    egui::Color32::from_rgb(255, 190, 90)
                                };
                                ui.colored_label(color, hdr);
                                if let Some(dv) = info.dovi_label() {
                                    ui.colored_label(egui::Color32::from_rgb(255, 190, 90), dv);
                                }
                            }
                        }
                        None => {
                            ui.weak("no source loaded");
                        }
                    }
                });
                if let Some(err) = &self.encode.probe_error {
                    ui.colored_label(egui::Color32::from_rgb(230, 140, 90), err);
                }
                if let Some(info) = &self.encode.info {
                    egui::Grid::new("source_info")
                        .num_columns(4)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            let frames = info
                                .frame_count
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "?".to_string());
                            ui.label(format!("{} x {}", info.width, info.height));
                            ui.label(format!("{:.3} fps", info.fps));
                            ui.label(format!("{}-bit", info.bit_depth));
                            ui.label(info.codec.to_uppercase());
                            ui.end_row();
                            ui.label(format!("length {}", fmt_secs(info.duration_secs)));
                            ui.label(format!("{frames} frames"));
                            ui.label(
                                info.bit_rate_kbps
                                    .map(|kbps| format!("{:.1} Mb/s source", kbps as f64 / 1000.0))
                                    .unwrap_or_else(|| "bitrate ?".to_string()),
                            );
                            ui.label(match self.encode.settings.container {
                                Container::Mkv => format!(
                                    "{} audio + {} subtitle track(s) (copied into the MKV)",
                                    info.audio_streams, info.subtitle_streams
                                ),
                                Container::WebM => format!(
                                    "{} audio + {} subtitle track(s) (WebM output: video only)",
                                    info.audio_streams, info.subtitle_streams
                                ),
                            });
                            ui.end_row();
                            ui.weak(&info.color);
                        });
                    // Show what the filter pipeline (crop / resize) will do.
                    let out = self.encode.settings.filters.output_size(info.width, info.height);
                    if out != (info.width, info.height) {
                        ui.weak(format!(
                            "encode size: {} x {} (crop / resize applied)",
                            out.0, out.1
                        ));
                    }
                }
                ui.separator();

                // ---- encoder settings ----------------------------------------
                egui::Grid::new("encoder_settings")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Speed");
                        egui::ComboBox::from_id_salt("speed_combo")
                            .selected_text(self.encode.settings.speed.as_str())
                            .show_ui(ui, |ui| {
                                for speed in Speed::ALL {
                                    ui.selectable_value(
                                        &mut self.encode.settings.speed,
                                        speed,
                                        speed.as_str(),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label("Tune")
                            .on_hover_text(
                                "--tune: \"optimize the encoding process for different\n\
                                 desired outcomes\" (encoder's own words). PSNR is the\n\
                                 encoder's default and what the Essential author uses for\n\
                                 video; the other targets shift internal decisions toward\n\
                                 that metric. Change only if you know why.",
                            );
                        egui::ComboBox::from_id_salt("tune_combo")
                            .selected_text(self.encode.settings.tune.label())
                            .show_ui(ui, |ui| {
                                for tune in Tune::ALL {
                                    ui.selectable_value(
                                        &mut self.encode.settings.tune,
                                        tune,
                                        tune.label(),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label("Container");
                        let prev_container = self.encode.settings.container;
                        egui::ComboBox::from_id_salt("container_combo")
                            .selected_text(self.encode.settings.container.label())
                            .show_ui(ui, |ui| {
                                for c in Container::ALL {
                                    ui.selectable_value(
                                        &mut self.encode.settings.container,
                                        c,
                                        c.label(),
                                    );
                                }
                            });
                        if prev_container != self.encode.settings.container {
                            // Keep the suggested output name in sync with the
                            // container the user just picked.
                            let ext = self.encode.settings.container.as_str();
                            let p = Path::new(&self.encode.output);
                            if matches!(
                                p.extension().and_then(|e| e.to_str()),
                                Some("webm") | Some("mkv")
                            ) {
                                self.encode.output = p.with_extension(ext).display().to_string();
                            }
                        }
                        ui.end_row();

                        ui.label("Rate control");
                        egui::ComboBox::from_id_salt("rc_combo")
                            .selected_text(match self.encode.settings.rate_control {
                                RateControl::Crf => "CRF (quality)",
                                RateControl::Vbr => "VBR (target bitrate)",
                                RateControl::Cbr => "CBR (constant bitrate)",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.encode.settings.rate_control,
                                    RateControl::Crf,
                                    "CRF (quality)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.rate_control,
                                    RateControl::Vbr,
                                    "VBR (target bitrate)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.rate_control,
                                    RateControl::Cbr,
                                    "CBR (constant bitrate)",
                                );
                            });
                        ui.end_row();

                        match self.encode.settings.rate_control {
                            RateControl::Crf => {
                                ui.label("CRF (0.25 steps)");
                                ui.add(
                                    egui::Slider::new(&mut self.encode.settings.crf, 14.0..=50.0)
                                        .step_by(0.25)
                                        .show_value(true),
                                );
                                ui.end_row();
                                ui.label("Max bitrate cap (--mbr)");
                                let mut enabled = self.encode.settings.max_bitrate.is_some();
                                let mut value = self.encode.settings.max_bitrate.unwrap_or(20_000);
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut enabled, "");
                                    ui.add_enabled_ui(enabled, |ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut value)
                                                .range(100..=100_000)
                                                .suffix(" kb/s"),
                                        );
                                    });
                                });
                                self.encode.settings.max_bitrate =
                                    if enabled { Some(value) } else { None };
                                ui.end_row();
                            }
                            RateControl::Vbr | RateControl::Cbr => {
                                ui.label("Target bitrate");
                                ui.add(
                                    egui::DragValue::new(&mut self.encode.settings.target_bitrate)
                                        .range(100..=100_000)
                                        .speed(50)
                                        .suffix(" kb/s"),
                                );
                                ui.end_row();
                                if self.encode.settings.rate_control == RateControl::Vbr {
                                    ui.label("Two-pass");
                                    ui.checkbox(&mut self.encode.settings.two_pass, "");
                                    ui.end_row();
                                }
                            }
                        }

                        ui.label("Grain");
                        egui::ComboBox::from_id_salt("grain_combo")
                            .selected_text(match self.encode.settings.grain.mode {
                                GrainMode::Off => "off".to_string(),
                                GrainMode::Auto => "Auto-FGS (analyze source)".to_string(),
                                GrainMode::Manual => "film grain (1-50)".to_string(),
                                GrainMode::Photon => "photon noise (ISO)".to_string(),
                                GrainMode::Table if self.encode.settings.grain.table_diff => {
                                    "grain table (difference mode)".to_string()
                                }
                                GrainMode::Table => "grain table (auto mode)".to_string(),
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.encode.settings.grain.mode,
                                    GrainMode::Off,
                                    "off",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.grain.mode,
                                    GrainMode::Auto,
                                    "Auto-FGS (analyze source)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.grain.mode,
                                    GrainMode::Manual,
                                    "film grain (1-50)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.grain.mode,
                                    GrainMode::Photon,
                                    "photon noise (ISO)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.grain.mode,
                                    GrainMode::Table,
                                    "grain table (pre-analysis)",
                                );
                            });
                        // The per-mode hint and the Faster warning are drawn
                        // after the grid (see below): long text inside a grid
                        // cell stretches the label column and shoves all
                        // controls aside.
                        ui.end_row();

                        match self.encode.settings.grain.mode {
                            GrainMode::Off => {}
                            GrainMode::Auto => {
                                ui.label("FGS multiplier");
                                ui.add(
                                    egui::Slider::new(
                                        &mut self.encode.settings.grain.fgs_multiplier,
                                        0.0..=2.0,
                                    )
                                    .step_by(0.05),
                                );
                                ui.end_row();
                                ui.label("FGS seed (-1 anti-repeat, 0 vary)");
                                let mut seed =
                                    self.encode.settings.grain.fgs_seed.unwrap_or(0) as i64;
                                if ui
                                    .add(egui::DragValue::new(&mut seed).range(-1..=65535))
                                    .changed()
                                {
                                    self.encode.settings.grain.fgs_seed =
                                        if seed == 0 { None } else { Some(seed as i32) };
                                }
                                ui.end_row();
                            }
                            GrainMode::Manual => {
                                ui.label("Level");
                                let mut level = self.encode.settings.grain.manual_level as f64;
                                if ui
                                    .add(egui::Slider::new(&mut level, 1.0..=50.0).step_by(1.0))
                                    .changed()
                                {
                                    self.encode.settings.grain.manual_level = level as i32;
                                }
                                ui.end_row();
                                ui.label("Denoise (--film-grain-denoise)");
                                ui.checkbox(&mut self.encode.settings.grain.denoise, "");
                                ui.end_row();
                                ui.label("Adaptive block size");
                                ui.checkbox(&mut self.encode.settings.grain.adaptive, "");
                                ui.end_row();
                            }
                            GrainMode::Photon => {
                                ui.label("ISO (higher = more grain)");
                                ui.add(
                                    egui::DragValue::new(
                                        &mut self.encode.settings.grain.photon_iso,
                                    )
                                    .range(1..=100_000)
                                    .speed(50),
                                );
                                ui.end_row();
                                ui.label("Chroma noise");
                                ui.checkbox(&mut self.encode.settings.grain.photon_chroma, "");
                                ui.end_row();
                            }
                            GrainMode::Table => {
                                ui.label("Table mode");
                                ui.horizontal(|ui| {
                                    ui.radio_value(
                                        &mut self.encode.settings.grain.table_diff,
                                        false,
                                        "Auto from source",
                                    )
                                    .on_hover_text(
                                        "SvtFgEssential measures the grain of every frame and\n\
                                         writes the matching table (recommended default).",
                                    );
                                    ui.radio_value(
                                        &mut self.encode.settings.grain.table_diff,
                                        true,
                                        "Difference (experimental)",
                                    )
                                    .on_hover_text(
                                        "Grain = original - a denoised copy you provide. Use it\n\
                                         when a denoise pass already removed the grain: the\n\
                                         encoder re-adds exactly what was removed.",
                                    );
                                });
                                ui.end_row();
                                if self.encode.settings.grain.table_diff {
                                    ui.label("Grainy original");
                                    ui.horizontal(|ui| {
                                        let label = self
                                            .encode
                                            .settings
                                            .grain
                                            .table_reference
                                            .as_deref()
                                            .map(|p| {
                                                Path::new(p).file_name().map_or_else(
                                                    || p.to_string(),
                                                    |n| n.to_string_lossy().into_owned(),
                                                )
                                            })
                                            .unwrap_or_else(|| "(not set)".to_string());
                                        ui.add_sized(
                                            [180.0, 0.0],
                                            egui::Button::new(egui::RichText::new(label).small()),
                                        );
                                        if ui
                                            .button("Browse...")
                                            .on_hover_text(
                                                "Encode the DENOISED video here, and select the\n\
                                                 original grainy file as the comparison: the\n\
                                                 table models what the denoise removed, and the\n\
                                                 encoder adds it back.",
                                            )
                                            .clicked()
                                        {
                                            if let Some(path) = rfd::FileDialog::new()
                                                .add_filter("Video", &["mkv", "mp4", "avi", "m2ts", "y4m", "webm"])
                                                .pick_file()
                                            {
                                                self.encode.settings.grain.table_reference =
                                                    Some(path.display().to_string());
                                            }
                                        }
                                    });
                                    ui.end_row();
                                } else {
                                    ui.label("Scene-cut detection");
                                    ui.checkbox(
                                        &mut self.encode.settings.grain.table_scene_cuts,
                                        "reset estimation per scene",
                                    )
                                    .on_hover_text(
                                        "Runs SvtScdEssential first (a fast pre-analysis) so the\n\
                                         grain estimate restarts on every scene cut instead of\n\
                                         bleeding across it. Slightly longer, more accurate.",
                                    );
                                    ui.end_row();
                                    ui.label("Amplitude");
                                    ui.add(
                                        egui::Slider::new(
                                            &mut self.encode.settings.grain.fgs_multiplier,
                                            0.0..=2.0,
                                        )
                                        .step_by(0.05),
                                    )
                                    .on_hover_text(
                                        "1.0 keeps the measured grain level; lower or higher\n\
                                         scales it for the whole video.",
                                    );
                                    ui.end_row();
                                }
                            }
                        }

                        // ---- Auto-Boost quality consistency (Phase 4) ----------
                        ui.label("Auto-Boost");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.encode.settings.boost.enabled, "enabled")
                                .on_hover_text(
                                    "Analyses the (filtered) source once in a fast pass, then\n\
                                     re-weights quality per scene with CRF zones so dark or busy\n\
                                     scenes are neither over- nor under-coded. The analysis runs\n\
                                     on the denoised/filtered version, exactly what is encoded.",
                                );
                            ui.weak("(CRF only)");
                        });
                        ui.end_row();

                        if self.encode.settings.boost.enabled {
                            ui.label("Fast pass speed").on_hover_text(
                                "The first analysis encode (scene detection + per-scene scores).\n\
                                 It does not affect final quality - it only sets how fast the\n\
                                 analysis runs. Author's default: faster.",
                            );
                            egui::ComboBox::from_id_salt("boost_fast_speed_combo")
                                .selected_text(self.encode.settings.boost.fast_speed.as_str())
                                .show_ui(ui, |ui| {
                                    for speed in [Speed::Medium, Speed::Fast, Speed::Faster] {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.fast_speed,
                                            speed,
                                            speed.as_str(),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Metric").on_hover_text(
                                "How each scene is scored against the source.\n\
                                 XPSNR: author's default, calibrated for bitrate allocation and\n\
                                 crazy fast via vs-zip. SSIMULACRA2: more perceptual, but reacts\n\
                                 nervously to film grain.",
                            );
                            egui::ComboBox::from_id_salt("boost_metric_combo")
                                .selected_text(self.encode.settings.boost.metric.as_str())
                                .show_ui(ui, |ui| {
                                    for metric in BoostMetric::ALL {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.metric,
                                            metric,
                                            metric.as_str(),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Scoring precision")
                                .on_hover_text(
                                    "How many frames the scoring stage measures: one every\n\
                                     3 frames (the upstream algorithm's default) every 2, or\n\
                                     every frame. Denser scoring is slightly more accurate\n\
                                     on short or mixed scenes and costs proportionally more\n\
                                     on the scoring stage only - the final encode is\n\
                                     unaffected. Applies to new analysis runs (a resumed\n\
                                     job keeps the step of its existing scores).",
                                );
                            egui::ComboBox::from_id_salt("boost_step_combo")
                                .selected_text(sample_step_label(
                                    self.encode.settings.boost.sample_step,
                                ))
                                .show_ui(ui, |ui| {
                                    for step in [3u32, 2, 1] {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.sample_step,
                                            step,
                                            sample_step_label(step),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Corrections");
                            ui.checkbox(&mut self.encode.settings.boost.aggressive, "aggressive")
                                .on_hover_text(
                                    "Doubles the CRF correction (multiplier 20 -> 40 in the maths).\n\
                                     Enable only if scenes still visibly lag behind after a normal\n\
                                     boost. Author's default: off.",
                                );
                            ui.end_row();

                            ui.label("CRF range");
                            ui.checkbox(
                                &mut self.encode.settings.boost.unshackle,
                                "unshackle (up to ±10)",
                            )
                            .on_hover_text(
                                "A scene's CRF correction is normally capped to ±5 around your base\n\
                                 CRF. Unshackle widens it to ±10: stronger equalising, but very\n\
                                 complex scenes can inflate the file size (no bitrate cap).\n\
                                 Author's default: off.",
                            );
                            ui.end_row();
                        }

                        if !self.encode.settings.zones.is_empty() {
                            ui.label("Zones");
                            ui.label(format!(
                                "{} zones - applied to the final pass",
                                self.encode.settings.zones.len()
                            ));
                            ui.end_row();
                        }
                    });

                // Honest per-mode help, from the real test encodes recorded
                // in docs/film-grain-findings.md. Outside the grid on purpose
                // (a long label in a cell stretches the whole grid), with
                // Wrap so the text adapts to the window width instead of
                // being clipped or shifting the controls.
                let grain_hint = match self.encode.settings.grain.mode {
                    GrainMode::Off => "",
                    GrainMode::Auto => {
                        "Encoder measures the grain in the source and recreates it. Our tests: the effect is very subtle - use film grain for predictable results."
                    }
                    GrainMode::Manual => {
                        "Adds synthesized film grain to the image. 2-10 looks natural, 20+ is heavy. Only one grain mode at a time: the encoder disables film grain when photon noise is set."
                    }
                    GrainMode::Photon => {
                        "Synthetic sensor noise built from an ISO value: higher = more grain (800-6400 is a realistic range). Uses the source's transfer characteristics."
                    }
                    GrainMode::Table => {
                        "A separate fast pass (SvtFgEssential, ~250 fps at 720p) writes a grain table the encoder embeds as-is - identical grain at any speed. Install 'SVT-FG / SCD-Essential' on the Tools tab. With filters enabled the analysis reads the filtered frames, exactly like the encode."
                    }
                };
                if !grain_hint.is_empty() {
                    ui.add(
                        egui::Label::new(egui::RichText::new(grain_hint).weak().small())
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                // Measured with the bundled v4.3.1-fast: the encoder itself
                // warns that film grain at speeds over preset 6 (our
                // "Faster") is debug-only and compute-heavy.
                if self.encode.settings.grain.mode == GrainMode::Manual
                    && self.encode.settings.speed == Speed::Faster
                {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "At speed 'Faster' the encoder warns film grain is compute-heavy and untested. Pick 'Fast' or slower.",
                            )
                            .color(egui::Color32::from_rgb(255, 190, 90)),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }

                if self.encode.settings.boost.enabled {
                    let boost_hint = if self.encode.settings.rate_control == RateControl::Crf {
                        "Encodes a fast analysis pass first, scores each scene against the source, then shifts that scene's CRF around your base value: hard scenes get more bits, easy ones fewer. The analysis files stay in a '<name>.abtemp' folder next to the output, so a cancelled job resumes where it stopped. Needs the vs-zip plugin (Tools tab / install script)."
                    } else {
                        "Auto-Boost only works with CRF rate control - switch 'Rate control' back to CRF or turn it off."
                    };
                    ui.add(
                        egui::Label::new(egui::RichText::new(boost_hint).weak().small())
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }

                // ---- filters summary (edited in the Filters tab) ---------------
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Filters").strong());
                    let filters = &self.encode.settings.filters;
                    if filters.active() || filters.crop.is_active() {
                        ui.label(describe_filters(
                            filters,
                            self.encode.info.as_ref().map(|i| (i.width, i.height)),
                        ));
                    } else {
                        ui.weak("none");
                    }
                    if ui.button("Edit...").clicked() {
                        want_filters = true;
                    }
                });

                // ---- output + actions -----------------------------------------
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Output");
                    ui.add_sized(
                        [ui.available_width().max(300.0), 0.0],
                        egui::TextEdit::singleline(&mut self.encode.output),
                    );
                });
                let running = self.encode.running;
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!running && self.encode.source.is_some(), |ui| {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("Encode to WebM").strong(),
                            ))
                            .clicked()
                        {
                            want_encode = true;
                        }
                        if ui
                            .button("Test 10 s")
                            .on_hover_text("encodes a short sample with the same settings")
                            .clicked()
                        {
                            want_test = true;
                        }
                        ui.label("from");
                        ui.add_enabled_ui(!running, |ui| {
                            ui.add(
                                egui::DragValue::new(&mut self.encode.test_start_sec)
                                    .range(0.0..=86_400.0)
                                    .suffix(" s"),
                            );
                        });
                    });
                    ui.add_enabled_ui(running, |ui| {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("Cancel")
                                    .color(egui::Color32::from_rgb(235, 120, 100)),
                            ))
                            .clicked()
                        {
                            want_cancel = true;
                        }
                    });
                });

                // ---- progress ---------------------------------------------------
                if self.encode.running {
                    self.progress_ui(ui);
                }
                if let Some((msg, is_error)) = &self.encode.done_msg {
                    ui.colored_label(
                        if *is_error {
                            egui::Color32::from_rgb(235, 120, 100)
                        } else {
                            egui::Color32::from_rgb(120, 200, 120)
                        },
                        msg,
                    );
                }
                // The per-encode log survives the run (and a cancel): show
                // where it is, with a shortcut to it.
                if let Some(log_path) = self.encode.last_log.clone() {
                    ui.horizontal(|ui| {
                        ui.weak(format!("Log: {}", log_path.display()));
                        if ui
                            .button("Open")
                            .on_hover_text("opens Explorer with the log file selected")
                            .clicked()
                        {
                            let _ = std::process::Command::new("explorer.exe")
                                .args(["/select,", &log_path.display().to_string()])
                                .spawn();
                        }
                    });
                }

                // ---- command preview + encoder log -----------------------------
                if let (Some(source), false) = (&self.encode.source, running) {
                    let filters = self.encode.settings.filters.active();
                    let input = if filters {
                        "-".to_string()
                    } else {
                        source.display().to_string()
                    };
                    let preview_color = if filters {
                        self.encode
                            .info
                            .as_ref()
                            .map(essencoder_core::encode::color_meta)
                    } else {
                        None
                    };
                    let preview_hdr = if filters {
                        self.encode
                            .info
                            .as_ref()
                            .map(essencoder_core::encode::hdr_meta)
                    } else {
                        None
                    };
                    let preview_final = Path::new(&self.encode.output);
                    let preview_out = if self.encode.settings.container == Container::Mkv {
                        mux_temp_path(preview_final)
                    } else {
                        preview_final.to_path_buf()
                    };
                    // Direct input shows the encoder-native crop; the piped
                    // path crops inside the .vpy (not visible in this command).
                    let preview_crop = if filters {
                        None
                    } else {
                        self.encode.info.as_ref().and_then(|i| {
                            self.encode.settings.filters.crop.encoder_arg(i.width, i.height)
                        })
                    };
                    let mut preview = build_encode_args(
                        &self.encode.settings,
                        Path::new(&input),
                        &preview_out,
                        None,
                        preview_color.as_ref(),
                        preview_hdr.as_ref(),
                        // The dynamic layer (DV/HDR10+) is extracted at run
                        // time in the worker; shown in its log, not here.
                        None,
                        preview_crop.as_deref(),
                    )
                    .join(" ");
                    if self.encode.settings.container == Container::Mkv {
                        preview.push_str("\nffmpeg ");
                        preview.push_str(
                            &build_mux_args(&preview_out, source, preview_final).join(" "),
                        );
                    }
                    let preview = if filters {
                        let vpy = vpy_path_for(Path::new(&self.encode.output));
                        format!(
                            "vspipe -c y4m {} -  |  {preview}",
                            vpy.file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default()
                        )
                    } else {
                        preview
                    };
                    ui.collapsing("Command line (advanced)", |ui| {
                        ui.monospace(egui::RichText::new(preview).small());
                        if filters {
                            let (w, h) = self
                                .encode
                                .info
                                .as_ref()
                                .map(|i| (i.width, i.height))
                                .unwrap_or((0, 0));
                            let script = render_vpy(source, &self.encode.settings.filters, w, h);
                            ui.label("VapourSynth script:");
                            ui.monospace(egui::RichText::new(script).small());
                        }
                    });
                }

                ui.strong("Encoder output");
                egui::ScrollArea::vertical()
                    .id_salt("encoder_log_area")
                    .stick_to_bottom(true)
                    .max_height(180.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.encode.encoder_log {
                            ui.monospace(egui::RichText::new(line).small());
                        }
                    });
            });

        // ---- execute deferred actions ---------------------------------------
        if want_open {
            self.open_video_dialog(ctx);
        }
        if want_encode {
            self.start_encode(ctx, false, false);
        }
        if want_test {
            self.start_encode(ctx, true, false);
        }
        if want_cancel {
            self.cancel_encode();
        }
        if want_filters {
            self.tab = super::Tab::Filters;
        }

        // ---- overwrite confirmation ------------------------------------------
        if let Some(test) = self.encode.confirm_overwrite {
            let out = if test {
                test_output_for(&self.encode.output)
            } else {
                self.encode.output.trim().to_string()
            };
            let mut overwrite = None;
            egui::Window::new("File already exists")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("{out}\nalready exists. Overwrite it?"));
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("Overwrite")
                                    .color(egui::Color32::from_rgb(235, 120, 100)),
                            ))
                            .clicked()
                        {
                            overwrite = Some(true);
                        }
                        if ui.button("Cancel (pick another name)").clicked() {
                            overwrite = Some(false);
                        }
                    });
                });
            match overwrite {
                Some(true) => {
                    self.encode.confirm_overwrite = None;
                    self.start_encode(ctx, test, true);
                }
                Some(false) => {
                    self.encode.confirm_overwrite = None;
                }
                None => {}
            }
        }
    }

    /// Filters tab: FFT3dNeoCL denoise + resize, each in its own section so
    /// enabling one never moves the other.
    pub(super) fn filters_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_crop_detect = false;
        let mut want_crop_preview = false;
        egui::ScrollArea::vertical()
            .id_salt("filters_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if vapoursynth_paths().is_some() {
                    ui.colored_label(
                        egui::Color32::from_rgb(120, 200, 120),
                        "VapourSynth portable found - filters run as a vspipe | encoder pipeline.",
                    );
                } else {
                    ui.colored_label(
                        egui::Color32::from_rgb(235, 120, 100),
                        "VapourSynth not found - run scripts\\install-vapoursynth.ps1 once \
                         (downloads Python + VapourSynth + LSMASH into tools/).",
                    );
                }
                ui.separator();
                let f = &mut self.encode.settings.filters;

                // ---- crop -----------------------------------------------------
                ui.horizontal(|ui| {
                    ui.strong("Crop");
                    ui.weak("(removes black bars; runs before every other filter)");
                });
                let (src_w, src_h) = self
                    .encode
                    .info
                    .as_ref()
                    .map(|i| (i.width, i.height))
                    .unwrap_or((0, 0));
                ui.horizontal(|ui| {
                    for (label, edge) in [
                        ("left", &mut f.crop.left),
                        ("top", &mut f.crop.top),
                        ("right", &mut f.crop.right),
                        ("bottom", &mut f.crop.bottom),
                    ] {
                        ui.label(label);
                        ui.add(
                            egui::DragValue::new(edge)
                                .range(0..=4096)
                                .speed(2)
                                .suffix(" px"),
                        );
                    }
                });
                // The encoder requires even crops: snap odd input down to even.
                f.crop.round_even();
                if f.crop.is_active() {
                    if src_w == 0 {
                        ui.weak("open a video first to check the crop against the source size");
                    } else {
                        match f.crop.validate(src_w, src_h) {
                            Ok(()) => {
                                if let Some((w, h, _, _)) = f.crop.apply(src_w, src_h) {
                                    ui.weak(format!("{src_w} x {src_h}  ->  {w} x {h}"));
                                }
                            }
                            Err(why) => {
                                ui.colored_label(egui::Color32::from_rgb(235, 120, 100), why);
                            }
                        }
                    }
                }
                let crop_ok = src_w > 0 && f.crop.validate(src_w, src_h).is_ok();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.encode.crop_busy && src_w > 0,
                            egui::Button::new("Detect black bars"),
                        )
                        .on_hover_text(
                            "runs ffmpeg cropdetect at a few positions in the video\n\
                             and keeps only the borders black in every sample",
                        )
                        .clicked()
                    {
                        want_crop_detect = true;
                    }
                    if ui
                        .add_enabled(
                            !self.encode.crop_busy && f.crop.is_active() && crop_ok,
                            egui::Button::new("Preview"),
                        )
                        .on_hover_text("extracts one frame from the middle of the video, cropped")
                        .clicked()
                    {
                        want_crop_preview = true;
                    }
                    if f.crop.is_active() && ui.button("Clear").clicked() {
                        f.crop = Default::default();
                        self.encode.crop_preview = None;
                        self.encode.crop_preview_frame = None;
                        self.encode.crop_msg = None;
                    }
                    if self.encode.crop_busy {
                        ui.spinner();
                    }
                });
                if let Some((msg, is_err)) = &self.encode.crop_msg {
                    let color = if *is_err {
                        egui::Color32::from_rgb(235, 120, 100)
                    } else {
                        egui::Color32::GRAY
                    };
                    ui.colored_label(color, msg);
                }
                if f.crop.is_active() {
                    if let Some(info) = &self.encode.info {
                        if info.dovi_label().is_some() {
                            ui.colored_label(
                                egui::Color32::from_rgb(255, 190, 90),
                                "Dolby Vision detected: the encode re-computes the L5 active-area \
                                 metadata for the cropped frame and verifies it first (see \
                                 docs/hdr-crop-accuracy.md) - if that ever fails, the DV layer is \
                                 dropped rather than left wrong.",
                            );
                        } else if info.hdr.hdr10_plus {
                            ui.weak(
                                "HDR10+ dynamic metadata is luminance-only: cropping does not \
                                 affect it.",
                            );
                        }
                    }
                }
                if let Some(err) = &self.encode.crop_preview_error {
                    ui.colored_label(egui::Color32::from_rgb(235, 120, 100), err);
                }
                if let Some(frame) = self.encode.crop_preview_frame.take() {
                    let image = egui::ColorImage::from_rgb(
                        [frame.width as usize, frame.height as usize],
                        &frame.rgb,
                    );
                    self.encode.crop_preview = Some(ui.ctx().load_texture(
                        "essencoder-crop-preview",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                if let Some(texture) = &self.encode.crop_preview {
                    ui.add(egui::Image::from_texture(texture).max_width(560.0))
                        .on_hover_text(
                            "one cropped frame from the middle of the video.\n\
                         HDR sources are shown without tone-mapping, so the colors can\n\
                         look pale or dark - what matters here is the crop geometry.",
                        );
                }

                // ---- denoise --------------------------------------------------
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.denoise.enabled, "");
                    ui.strong("Denoise - FFT3dNeoCL (GPU)");
                });

                if f.denoise.enabled {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        egui::Grid::new("denoise_main")
                            .num_columns(2)
                            .spacing([16.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("sigma (strength)");
                                ui.add(
                                    egui::Slider::new(&mut f.denoise.sigma, 0.0..=8.0)
                                        .step_by(0.05)
                                        .show_value(true),
                                );
                                ui.end_row();
                                ui.label("Temporal mode");
                                egui::ComboBox::from_id_salt("bt_combo")
                                    .selected_text(
                                        BT_MODES
                                            .iter()
                                            .find(|(_, v)| *v == f.denoise.bt)
                                            .map(|(l, _)| *l)
                                            .unwrap_or("custom"),
                                    )
                                    .show_ui(ui, |ui| {
                                        for (label, value) in BT_MODES {
                                            ui.selectable_value(&mut f.denoise.bt, value, label);
                                        }
                                    });
                                ui.end_row();
                                ui.label("Planes");
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut f.denoise.plane_y, "Y");
                                    ui.checkbox(&mut f.denoise.plane_u, "U");
                                    ui.checkbox(&mut f.denoise.plane_v, "V");
                                });
                                ui.end_row();
                                ui.label("Block width");
                                egui::ComboBox::from_id_salt("bw_combo")
                                    .selected_text(f.denoise.bw.to_string())
                                    .show_ui(ui, |ui| {
                                        for size in BLOCK_SIZES {
                                            ui.selectable_value(
                                                &mut f.denoise.bw,
                                                size,
                                                size.to_string(),
                                            );
                                        }
                                    });
                                ui.end_row();
                                ui.label("Block height");
                                egui::ComboBox::from_id_salt("bh_combo")
                                    .selected_text(f.denoise.bh.to_string())
                                    .show_ui(ui, |ui| {
                                        for size in BLOCK_SIZES {
                                            ui.selectable_value(
                                                &mut f.denoise.bh,
                                                size,
                                                size.to_string(),
                                            );
                                        }
                                    });
                                ui.end_row();
                            });
                        ui.collapsing("More denoise (advanced)", |ui| {
                            egui::Grid::new("denoise_advanced")
                                .num_columns(2)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label("beta (floor, >= 1)");
                                    ui.add(
                                        egui::DragValue::new(&mut f.denoise.beta)
                                            .range(1.0..=4.0)
                                            .speed(0.05),
                                    );
                                    ui.end_row();
                                    ui.label("overlap ow / oh (-1 auto)");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.ow).range(-1..=128),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.oh).range(-1..=128),
                                        );
                                    });
                                    ui.end_row();
                                    ui.label("Window type");
                                    egui::ComboBox::from_id_salt("wintype_combo")
                                        .selected_text(match f.denoise.wintype {
                                            0 => "0 half-cosine (default)",
                                            1 => "1 cubic",
                                            _ => "2 raised-cosine",
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut f.denoise.wintype,
                                                0,
                                                "0 half-cosine (default)",
                                            );
                                            ui.selectable_value(
                                                &mut f.denoise.wintype,
                                                1,
                                                "1 cubic",
                                            );
                                            ui.selectable_value(
                                                &mut f.denoise.wintype,
                                                2,
                                                "2 raised-cosine",
                                            );
                                        });
                                    ui.end_row();
                                    ui.label("degrid");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.degrid, 0.0..=1.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.bt == 0 {
                                        ui.label("kratio (Kalman)");
                                        ui.add(
                                            egui::Slider::new(&mut f.denoise.kratio, 1.0..=5.0)
                                                .step_by(0.1),
                                        );
                                        ui.end_row();
                                    }
                                    ui.label("sharpen (0 = off)");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.sharpen, 0.0..=2.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.sharpen > 0.0 {
                                        ui.label("scutoff / svr");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.scutoff)
                                                    .range(0.1..=0.6)
                                                    .speed(0.01),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.svr)
                                                    .range(0.5..=2.0)
                                                    .speed(0.01),
                                            );
                                        });
                                        ui.end_row();
                                        ui.label("smin / smax");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.smin)
                                                    .range(0.0..=20.0),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.smax)
                                                    .range(0.0..=40.0),
                                            );
                                        });
                                        ui.end_row();
                                    }
                                    ui.label("dehalo (0 = off)");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.dehalo, 0.0..=2.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.dehalo > 0.0 {
                                        ui.label("hr / ht");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.hr)
                                                    .range(1.0..=4.0)
                                                    .speed(0.05),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.ht)
                                                    .range(10.0..=150.0),
                                            );
                                        });
                                        ui.end_row();
                                    }
                                    ui.label("pattern pfactor (0 = flat)");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.pfactor, 0.0..=1.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.pfactor > 0.0 {
                                        ui.label("pframe / px / py");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.pframe)
                                                    .range(0..=999_999),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.px)
                                                    .range(0..=9999),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.py)
                                                    .range(0..=9999),
                                            );
                                        });
                                        ui.end_row();
                                        ui.label("pcutoff");
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.pcutoff)
                                                .range(0.01..=0.5)
                                                .speed(0.005),
                                        );
                                        ui.end_row();
                                    }
                                    ui.label("sigma2/3/4 (-1 = sigma)");
                                    ui.horizontal(|ui| {
                                        for value in [
                                            &mut f.denoise.sigma2,
                                            &mut f.denoise.sigma3,
                                            &mut f.denoise.sigma4,
                                        ] {
                                            ui.add(
                                                egui::DragValue::new(value)
                                                    .range(-1.0..=8.0)
                                                    .speed(0.05),
                                            );
                                        }
                                    });
                                    ui.end_row();
                                    ui.label("borders l/t/r/b");
                                    ui.horizontal(|ui| {
                                        for value in [
                                            &mut f.denoise.crop_l,
                                            &mut f.denoise.crop_t,
                                            &mut f.denoise.crop_r,
                                            &mut f.denoise.crop_b,
                                        ] {
                                            ui.add(egui::DragValue::new(value).range(0..=9999));
                                        }
                                    });
                                    ui.end_row();
                                    ui.label("GPU device_id / platform_id");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.device_id)
                                                .range(0..=15)
                                                .suffix(" dev"),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.platform_id)
                                                .range(-1..=15)
                                                .suffix(" plat"),
                                        );
                                    });
                                    ui.end_row();
                                });
                        });
                    });
                }

                // ---- resize ---------------------------------------------------
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.resize.enabled, "");
                    ui.strong("Resize");
                });

                if f.resize.enabled {
                    let (src_w, src_h) = self
                        .encode
                        .info
                        .as_ref()
                        .map(|i| (i.width, i.height))
                        .unwrap_or((0, 0));
                    ui.label("Kernel");
                    egui::ComboBox::from_id_salt("resize_kernel_combo")
                        .selected_text(format!("{:?}", f.resize.kernel))
                        .show_ui(ui, |ui| {
                            for kernel in [
                                ResizeKernel::Spline36,
                                ResizeKernel::Spline64,
                                ResizeKernel::Spline16,
                                ResizeKernel::Lanczos,
                                ResizeKernel::Bicubic,
                                ResizeKernel::Bilinear,
                                ResizeKernel::Point,
                            ] {
                                ui.selectable_value(
                                    &mut f.resize.kernel,
                                    kernel,
                                    format!("{kernel:?}"),
                                );
                            }
                        });
                    ui.label("Target");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut f.resize.width)
                                .range(128..=7680)
                                .suffix(" px"),
                        );
                        ui.add_enabled_ui(!f.resize.keep_aspect, |ui| {
                            ui.add(
                                egui::DragValue::new(&mut f.resize.height)
                                    .range(128..=4320)
                                    .suffix(" px"),
                            );
                        });
                        ui.checkbox(&mut f.resize.keep_aspect, "keep aspect");
                        if f.resize.keep_aspect && src_w > 0 {
                            let (_, h) = f.output_size(src_w, src_h);
                            ui.weak(format!("-> {h}"));
                        }
                    });
                }

                // ---- order ----------------------------------------------------
                if f.active() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label("Order");
                    egui::ComboBox::from_id_salt("filter_order_combo")
                        .selected_text(match f.order {
                            FilterOrder::DenoiseFirst => "denoise at full res, then resize",
                            FilterOrder::ResizeFirst => "resize, then denoise (faster)",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut f.order,
                                FilterOrder::DenoiseFirst,
                                "denoise at full res, then resize",
                            );
                            ui.selectable_value(
                                &mut f.order,
                                FilterOrder::ResizeFirst,
                                "resize, then denoise (faster)",
                            );
                        });
                }
            });

        if want_crop_detect {
            self.start_crop_detect(&ctx);
        }
        if want_crop_preview {
            self.start_crop_preview(&ctx);
        }
    }

    fn progress_ui(&self, ui: &mut egui::Ui) {
        let total = self
            .encode
            .progress
            .filter(|p| p.frames_total > 0)
            .map(|p| p.frames_total)
            .or(self.encode.total_hint)
            .unwrap_or(0);
        let done = self.encode.progress.map(|p| p.frames_done).unwrap_or(0);
        let frac = if total > 0 {
            (done as f32 / total as f32).min(1.0)
        } else {
            0.0
        };
        let bar = match self.encode.progress {
            Some(p) if p.stage == essencoder_core::progress::ProgressStage::GrainTable => {
                // No per-frame output to build a bar from: plain text.
                ui.label(progress_text(&p, total, done));
                return;
            }
            Some(p) => egui::ProgressBar::new(frac).text(progress_text(&p, total, done)),
            None => {
                let elapsed = self
                    .encode
                    .started_at
                    .map(|t| t.elapsed().as_secs())
                    .unwrap_or(0);
                egui::ProgressBar::new(frac).text(format!(
                    "encoder starting - waiting for the first frame ({elapsed}s)"
                ))
            }
        };
        ui.add(bar);
    }

    fn open_video_dialog(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .add_filter("Video", &["mkv", "mp4", "webm", "m2ts", "ts", "avi", "mov"])
            .pick_file();
        let Some(path) = picked else { return };
        self.encode.source = Some(path.clone());
        self.encode.info = None;
        self.encode.probe_error = None;
        self.encode.done_msg = None;
        self.encode.output = default_output(&path, self.encode.settings.container);
        self.push_log(format!("opened {}", path.display()));
        self.probe_source(ctx, &path);
    }

    /// ffprobe the source on a worker thread (info card + fps for tests).
    fn probe_source(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(ffprobe) = essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffprobe.exe",
        ) else {
            self.encode.probe_error = Some("ffprobe not installed - use the Tools tab".to_string());
            return;
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let path = path.to_path_buf();
        self.push_log("probing source...");
        std::thread::spawn(move || {
            let result = probe_ffprobe(&ffprobe, &path);
            let event = match result {
                Ok(info) => WorkerEvent::Probe(Ok(Box::new(info))),
                Err(error) => WorkerEvent::Probe(Err(error)),
            };
            tx.send(event).ok();
            ctx.request_repaint();
        });
    }

    /// Path of the bundled ffmpeg (crop detection + previews).
    fn ffmpeg_exe(&self) -> Option<PathBuf> {
        essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffmpeg.exe",
        )
    }

    /// Sample ffmpeg `cropdetect` at a few positions spread over the video
    /// (worker thread); the merged, safe result arrives as
    /// `WorkerEvent::CropDetect`.
    fn start_crop_detect(&mut self, ctx: &egui::Context) {
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let Some(info) = &self.encode.info else {
            return;
        };
        let (Some(ffmpeg), duration) = (self.ffmpeg_exe(), info.duration_secs) else {
            self.encode.crop_msg =
                Some(("ffmpeg not installed - use the Tools tab".to_string(), true));
            return;
        };
        let (src_w, src_h) = (info.width, info.height);
        self.encode.crop_busy = true;
        self.encode.crop_msg = Some(("detecting black bars (ffmpeg)...".to_string(), false));
        self.encode.crop_preview = None;
        self.encode.crop_preview_error = None;
        // Five 1-second samples for a normal movie, three for a short clip.
        let count = if duration >= 15.0 { 5 } else { 3 };
        let times: Vec<f64> = (0..count)
            .map(|i| ((i as f64 + 0.5) / count as f64 * duration).max(0.0))
            .collect();
        let tx = self.tx.clone();
        self.push_log(format!(
            "cropdetect: {count} sample(s) at {}s...",
            times
                .iter()
                .map(|t| format!("{t:.0}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        std::thread::spawn(move || {
            let mut samples = Vec::new();
            let mut last_err = String::new();
            for t in times {
                match Command::new(&ffmpeg)
                    .arg("-hide_banner")
                    .arg("-nostats")
                    .arg("-ss")
                    .arg(t.to_string())
                    .arg("-i")
                    .arg(&source)
                    .args([
                        "-t",
                        "1",
                        "-an",
                        "-sn",
                        "-vf",
                        "cropdetect",
                        "-f",
                        "null",
                        "-",
                    ])
                    .output()
                {
                    Ok(out) => {
                        let text = String::from_utf8_lossy(&out.stderr);
                        samples.extend(
                            text.lines()
                                .filter_map(essencoder_core::crop::parse_cropdetect_line),
                        );
                    }
                    Err(err) => last_err = format!("running ffmpeg: {err}"),
                }
            }
            let event = if samples.is_empty() {
                Err(if last_err.is_empty() {
                    "cropdetect reported nothing for this source".to_string()
                } else {
                    last_err
                })
            } else {
                Ok(essencoder_core::crop::merge_cropdetect(
                    &samples, src_w, src_h,
                ))
            };
            tx.send(WorkerEvent::CropDetect(event)).ok();
        });
        ctx.request_repaint();
    }

    pub(super) fn handle_crop_detect(&mut self, result: Result<Option<CropSettings>, String>) {
        self.encode.crop_busy = false;
        match result {
            Ok(Some(crop)) => {
                self.push_log(format!(
                    "black bars detected: left {} top {} right {} bottom {}",
                    crop.left, crop.top, crop.right, crop.bottom
                ));
                self.encode.settings.filters.crop = crop;
                self.encode.crop_msg = Some((
                    "black bars detected - check the values, then Preview".to_string(),
                    false,
                ));
            }
            Ok(None) => self.encode.crop_msg = Some(("no black bars detected".to_string(), false)),
            Err(why) => {
                self.push_log(format!("crop detection failed: {why}"));
                self.encode.crop_msg = Some((format!("crop detection failed: {why}"), true));
            }
        }
    }

    /// Extract one cropped frame (middle of the video) as JPEG for the
    /// Filters tab preview (worker thread).
    fn start_crop_preview(&mut self, ctx: &egui::Context) {
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let Some(info) = &self.encode.info else {
            return;
        };
        let crop = self.encode.settings.filters.crop;
        if !crop.is_active() || crop.validate(info.width, info.height).is_err() {
            return;
        }
        let Some((w, h, x, y)) = crop.apply(info.width, info.height) else {
            return;
        };
        let Some(ffmpeg) = self.ffmpeg_exe() else {
            self.encode.crop_preview_error =
                Some("ffmpeg not installed - use the Tools tab".to_string());
            return;
        };
        // PPM (binary P6): ffmpeg writes the decoded pixels raw, so the
        // preview shows exactly what the crop selects - no JPEG encoder
        // or egui file loader in between. Fresh name per preview keeps
        // concurrent captures apart.
        self.encode.crop_preview_seq += 1;
        let out = essencoder_tools::paths::data_dir()
            .join(format!("crop-preview-{}.ppm", self.encode.crop_preview_seq));
        let t = (info.duration_secs / 2.0).max(0.0);
        self.encode.crop_busy = true;
        self.encode.crop_preview_error = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let vf = format!("crop={w}:{h}:{x}:{y},format=rgb24");
            let event = match Command::new(&ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-y"])
                .arg("-ss")
                .arg(t.to_string())
                .arg("-i")
                .arg(&source)
                .args(["-vf", &vf, "-frames:v", "1"])
                .arg(&out)
                .output()
            {
                Ok(o) if o.status.success() => {
                    let frame = std::fs::read(&out)
                        .ok()
                        .and_then(|bytes| essencoder_core::crop::parse_ppm(&bytes))
                        .ok_or_else(|| "could not decode the preview frame".to_string());
                    let _ = std::fs::remove_file(&out);
                    WorkerEvent::CropPreview(frame)
                }
                Ok(o) => WorkerEvent::CropPreview(Err(String::from_utf8_lossy(&o.stderr)
                    .trim()
                    .to_string())),
                Err(err) => WorkerEvent::CropPreview(Err(format!("running ffmpeg: {err}"))),
            };
            tx.send(event).ok();
        });
        ctx.request_repaint();
    }

    pub(super) fn handle_crop_preview(
        &mut self,
        frame: Result<essencoder_core::crop::CroppedFrame, String>,
    ) {
        self.encode.crop_busy = false;
        match frame {
            Ok(frame) => {
                self.encode.crop_preview_frame = Some(frame);
                self.encode.crop_preview = None; // rebuilt on next paint
                self.encode.crop_preview_error = None;
            }
            Err(why) => self.encode.crop_preview_error = Some(format!("preview failed: {why}")),
        }
    }

    fn start_encode(&mut self, ctx: &egui::Context, test: bool, allow_overwrite: bool) {
        if self.encode.running {
            return;
        }
        if self.queue.running_id.is_some() {
            self.push_log("the queue is running an encode - cancel it on the Queue tab first");
            return;
        }
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let output = if test {
            test_output_for(&self.encode.output)
        } else {
            self.encode.output.trim().to_string()
        };
        if output.is_empty() {
            self.push_log("ERROR: output path is empty");
            return;
        }
        let output = PathBuf::from(output);
        if !allow_overwrite && output.exists() {
            // Never clobber an existing file without asking first.
            self.encode.confirm_overwrite = Some(test);
            return;
        }
        let Some(encoder) = essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "svt-av1",
            "",
        ) else {
            self.push_log("ERROR: SvtAv1EncApp.exe not found - install it on the Tools tab");
            return;
        };

        // Persist the settings for the next run.
        self.settings.encode = self.encode.settings.clone();
        if let Err(err) = self
            .settings
            .save(&essencoder_tools::paths::settings_path())
        {
            self.push_log(format!("could not save settings: {err}"));
        }

        let fps = self
            .encode
            .info
            .as_ref()
            .map(|i| i.fps)
            .filter(|f| *f > 0.0)
            .unwrap_or(24.0);
        let sample = if test {
            Some(SampleRange {
                start_seconds: self.encode.test_start_sec,
                duration_seconds: self.encode.test_length_sec,
                fps,
            })
        } else {
            None
        };

        self.encode.running = true;
        self.encode.progress = None;
        self.encode.total_hint = None;
        self.encode.done_msg = None;
        self.encode.started_at = Some(Instant::now());
        self.encode.encoder_log.clear();
        self.encode.cancel = Arc::new(AtomicBool::new(false));
        self.encode.pids = Arc::new(Mutex::new(Vec::new()));

        self.push_log(format!(
            "{} started: {}{}",
            if test { "test encode" } else { "encode" },
            output.display(),
            if self.encode.settings.filters.active() {
                " (with filters)"
            } else {
                ""
            }
        ));

        let run = EncodeRun {
            encoder,
            source,
            output,
            settings: self.encode.settings.clone(),
            sample,
            dims: self
                .encode
                .info
                .as_ref()
                .filter(|i| i.width > 0 && i.height > 0)
                .map(|i| (i.width, i.height)),
            frame_count: self.encode.info.as_ref().and_then(|i| i.frame_count),
            video_info: self.encode.info.clone(),
            ffprobe: essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "ffmpeg",
                "bin/ffprobe.exe",
            ),
            dovi_tool: essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "dovi_tool",
                "",
            ),
            hdr10plus_tool: essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "hdr10plus_tool",
                "",
            ),
            svt_fg: essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "svt-fg",
                "SvtFgEssential.exe",
            ),
            svt_scd: essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "svt-fg",
                "SvtScdEssential.exe",
            ),
            job_id: None,
            cancel: self.encode.cancel.clone(),
            pids: self.encode.pids.clone(),
        };
        self.spawn_encode_worker(ctx, run);
    }

    /// Run one encode on a background thread: optional ffprobe, optional
    /// vspipe filter pipeline (with the `--info` preflight), the encoder,
    /// throttled progress events and a final EncodeDone report. Shared by
    /// the Encode tab (direct + test) and the Queue tab.
    pub(super) fn spawn_encode_worker(&mut self, ctx: &egui::Context, run: EncodeRun) {
        spawn_worker(run, self.tx.clone(), ctx.clone());
    }
}

/// Encode pipeline on a background thread, shared by the GUI tabs and the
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
            output,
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
        } = run;
        let started = Instant::now();
        let log = Arc::new(JobLog::open(started));
        log.line("=== encode started ===");
        log.line(&format!("source: {}", source.display()));
        log.line(&format!("output: {}", output.display()));
        log.line(&format!("encoder: {}", encoder.display()));
        if let Some(id) = job_id {
            log.line(&format!("queue job #{id}"));
        }
        let log_send = log.clone();
        let send = |event: WorkerEvent| {
            if let WorkerEvent::EncodeLine(msg) = &event {
                log_send.line(msg);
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

        // Crop geometry: the pipeline path (below) crops with core.std.Crop
        // inside the `.vpy`; a direct file input uses the encoder's own
        // --crop. Both sides of Auto-Boost then see the exact same frames.
        let crop_arg = if settings.filters.crop.is_active() && !settings.filters.active() {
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
        let encode_input = if settings.filters.active() {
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
            let script = render_vpy(&source, &settings.filters, w, h);
            if let Err(err) = std::fs::write(&vpy_path, &script) {
                fail(format!("writing {}: {err}", vpy_path.display()), &output);
                return;
            }
            for note in refresh_vapoursynth_plugins(&vs_root) {
                send(WorkerEvent::EncodeLine(note));
            }
            pipeline = Some((vspipe_exe, vpy_path));
            PathBuf::from("-")
        } else {
            source.clone()
        };

        // The y4m pipe carries no color metadata: pass what the probe
        // found as explicit encoder flags (direct input needs none).
        let color = if pipeline.is_some() {
            video.as_ref().map(essencoder_core::encode::color_meta)
        } else {
            None
        };
        if let Some(c) = color.filter(|c| !c.is_empty()) {
            let shown = c.build_args().join(" ");
            send(WorkerEvent::EncodeLine(format!(
                "color flags for the pipe: {shown}"
            )));
        }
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
        }
        // MKV container: the encoder writes a temporary WebM; ffmpeg then
        // copy-muxes it (plus the source's audio/subtitle tracks) into the
        // final .mkv. Direct WebM output needs no second step.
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
        if plan.extract_rpu {
            let out = dyn_meta_temp_path(&encode_out, "dvtemp.rpu");
            let a = essencoder_core::encode::dovi_extract_args(&source, &out);
            if let Some(p) = extract_dyn_hdr_layer(
                dovi_tool.as_ref(),
                &a,
                &out,
                "dovi_tool",
                "the DV layer",
                "Dolby Vision source but dovi_tool is not installed: encoding without the DV layer",
                &send,
            ) {
                dyn_hdr.rpu = Some(p.clone());
                dyn_temps.push(p);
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
                        &send,
                    ) {
                        Some(updated) => dyn_hdr.rpu = Some(updated),
                        None => dyn_hdr.rpu = None,
                    }
                }
            }
        }
        if plan.extract_hdr10plus {
            let out = dyn_meta_temp_path(&encode_out, "hdr10plus-temp.json");
            let a = essencoder_core::encode::hdr10plus_extract_args(&source, &out);
            if let Some(p) = extract_dyn_hdr_layer(
                    hdr10plus_tool.as_ref(),
                    &a,
                    &out,
                    "hdr10plus_tool",
                    "the HDR10+ layer",
                    "HDR10+ source but hdr10plus_tool is not installed: encoding without the dynamic layer",
                    &send,
                ) {
                    dyn_hdr.hdr10plus_json = Some(p.clone());
                    dyn_temps.push(p);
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
        if settings.boost.enabled && settings.rate_control == RateControl::Crf && sample.is_none() {
            if let Some(fc) = frame_count {
                send(WorkerEvent::EncodeTotalHint(fc));
            }
            let boost_send = {
                let tx2 = tx.clone();
                let ctx2 = ctx.clone();
                let log2 = log.clone();
                Arc::new(move |event: WorkerEvent| {
                    if let WorkerEvent::EncodeLine(msg) = &event {
                        log2.line(msg);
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
            match super::boost_passes::run_stages(&ctx) {
                Ok(zones) => {
                    log.line(&format!("auto-boost: applying {} zones", zones.len()));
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
                    })));
                    return;
                }
            }
        }

        // Grain table pre-analysis (Table mode): SvtFgEssential writes an
        // AV1 grain table that the encoder embeds with `--fgs-table`. It
        // analyses every frame, so test encodes (with --skip) skip it, and
        // any problem just drops the grain, never the encode.
        let grain_table = if settings.grain.mode == GrainMode::Table && sample.is_none() {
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
                        crop_vf: crop_arg.as_deref(),
                        source: &source,
                        grain: &settings.grain,
                        frame_count,
                        dims: dims_wh,
                        encode_out: &encode_out,
                        dyn_temps: &mut dyn_temps,
                        cancel: &cancel,
                        pids: &pid_slot,
                        send: &send,
                    })
                }
                None => {
                    send(WorkerEvent::EncodeLine(
                        "grain table mode needs SvtFgEssential (install it on the Tools tab): encoding without grain"
                            .to_string(),
                    ));
                    None
                }
            }
        } else if settings.grain.mode == GrainMode::Table {
            send(WorkerEvent::EncodeLine(
                "test encode: the grain table pre-analysis is skipped (it reads the whole source)"
                    .to_string(),
            ));
            None
        } else {
            None
        };

        let args = build_encode_args(
            &settings,
            &encode_input,
            &encode_out,
            sample,
            color.filter(|c| !c.is_empty()).as_ref(),
            hdr.filter(|h| !h.is_empty()).as_ref(),
            (!dyn_hdr.is_empty()).then_some(&dyn_hdr),
            crop_arg.as_deref(),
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

        if let Some((_, vpy)) = &pipeline {
            send(WorkerEvent::EncodeLine(format!(
                "vspipe -c y4m {} -",
                vpy.display()
            )));
        }
        send(WorkerEvent::EncodeLine(args.join(" ")));

        // Start vspipe first when the filter pipeline is active.
        let mut vspipe: Option<essencoder_runner::StreamedChild> = None;
        let mut encoder_stdin: Option<std::process::ChildStdout> = None;
        if let Some((vspipe_exe, vpy)) = &pipeline {
            // Preflight: let vspipe evaluate the script once with --info.
            // A bad source (locked by an encode still running, a stale or
            // corrupt .lwi index) then fails here with a readable message
            // instead of a broken stream reaching the encoder.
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
            match info_cmd.output() {
                Ok(out) if out.status.success() => {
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
                Ok(out) => {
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
                            " - hint: delete the .lwi file next to the source, make sure no \
                                 other encode is still writing that file, then try again",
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
            match essencoder_runner::StreamedChild::spawn(&mut vs_cmd) {
                Ok(mut vp) => {
                    pid_slot.lock().unwrap().push(vp.pid());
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
        pid_slot.lock().unwrap().push(child.pid());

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
            fail("encoder has no stderr?".to_string(), &output);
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
        let cancelled = cancel.load(Ordering::Relaxed);
        log.line(&format!(
            "encoder exited: {status:?} (cancel requested: {cancelled})"
        ));
        // vspipe is usually done; kill it if it lingers on a full pipe
        // (e.g. the encoder stopped early on --frames).
        if let Some(mut vp) = vspipe {
            let _ = vp.kill();
            let _ = vp.wait();
        }
        // The processes are gone once they exited.
        pid_slot.lock().unwrap().clear();
        let (mut ok, mut why) = match status {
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
        // Second step for the MKV container: copy-mux the temporary WebM
        // together with the source's audio/subtitle streams (nothing is
        // re-encoded: -c copy). TrueHD, DTS/DTS-HD, E-AC-3 and PGS are
        // invalid in WebM but fine in Matroska.
        if let Some(final_out) = &mux_target {
            if ok && !cancel.load(Ordering::Relaxed) {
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
                match ffmpeg {
                    None => {
                        ok = false;
                        why = "ffmpeg not found for the MKV mux step - set it up on the Tools tab"
                            .to_string();
                    }
                    Some(exe) => {
                        let mux_args = build_mux_args(&encode_out, &source, final_out);
                        send(WorkerEvent::EncodeLine(format!(
                            "muxing audio/subtitle tracks... ffmpeg {}",
                            mux_args.join(" ")
                        )));
                        match essencoder_runner::StreamedChild::spawn(
                            Command::new(&exe).args(&mux_args),
                        ) {
                            Ok(mut mc) => {
                                pid_slot.lock().unwrap().push(mc.pid());
                                if let Some(stdout) = mc.take_stdout() {
                                    std::thread::spawn(move || {
                                        let mut sink = Vec::new();
                                        let _ = stdout.take(1024 * 1024).read_to_end(&mut sink);
                                    });
                                }
                                if let Some(merr) = mc.take_stderr() {
                                    let logm = log.clone();
                                    let txm = tx.clone();
                                    let ctxm = ctx.clone();
                                    std::thread::spawn(move || {
                                        essencoder_core::lineio::for_each_line(merr, |line| {
                                            let trimmed = line.trim();
                                            if !trimmed.is_empty() {
                                                logm.line(&format!("ffmpeg: {trimmed}"));
                                                txm.send(WorkerEvent::EncodeLine(format!(
                                                    "ffmpeg: {trimmed}"
                                                )))
                                                .ok();
                                                ctxm.request_repaint();
                                            }
                                        });
                                    });
                                }
                                let mstatus = mc.wait();
                                pid_slot.lock().unwrap().clear();
                                log.line(&format!("mux exited: {mstatus:?}"));
                                match mstatus {
                                    Ok(s) if s.success() => {
                                        let _ = std::fs::remove_file(&encode_out);
                                    }
                                    Ok(s) => {
                                        ok = false;
                                        why = format!("mux failed: ffmpeg exited with {s}");
                                    }
                                    Err(err) => {
                                        ok = false;
                                        why = format!("mux failed: {err}");
                                    }
                                }
                            }
                            Err(err) => {
                                ok = false;
                                why = format!("could not start ffmpeg for the mux: {err}");
                            }
                        }
                    }
                }
            } else {
                // Failed or cancelled: the temporary WebM is never
                // muxed, so drop it (a cancelled encoder still exits
                // with an error code, hence no `ok` check here).
                let _ = std::fs::remove_file(&encode_out);
            }
        }
        let cancelled = cancelled || cancel.load(Ordering::Relaxed);
        // The extracted dynamic-HDR files are done with (the encoder
        // read them during the encode).
        for p in &dyn_temps {
            let _ = std::fs::remove_file(p);
        }
        let size_bytes = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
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
            output,
        })));
    });
}

impl EssenCoderApp {
    fn cancel_encode(&mut self) {
        if !self.encode.running {
            return;
        }
        self.encode.cancel.store(true, Ordering::Relaxed);
        let pids = std::mem::take(&mut *self.encode.pids.lock().unwrap());
        if pids.is_empty() {
            return;
        }
        let mut killed = 0;
        for pid in pids {
            if essencoder_runner::kill_pid(pid).is_ok() {
                killed += 1;
            }
        }
        self.push_log(format!(
            "cancel requested - stopped {killed} process(es)..."
        ));
    }

    /// Called from the event drain for probe results.
    pub(super) fn handle_probe(&mut self, result: Result<Box<VideoInfo>, String>) {
        match result {
            Ok(info) => {
                self.encode.probe_error = None;
                self.encode.info = Some(*info);
                self.push_log("source probed");
            }
            Err(error) => {
                self.encode.probe_error = Some(format!("probe failed: {error}"));
                self.push_log(format!("ERROR probing source: {error}"));
            }
        }
    }

    /// Called from the event drain when the encoder exits.
    pub(super) fn handle_encode_done(&mut self, report: EncodeDoneReport) {
        let EncodeDoneReport {
            cancelled,
            ok,
            why,
            output,
            size_bytes,
            secs,
            job_id: _,
            log_path,
        } = report;
        self.encode.running = false;
        self.encode.last_log = Some(log_path);
        self.encode.done_msg = Some(if cancelled {
            ("Encode cancelled.".to_string(), false)
        } else if ok {
            (
                format!(
                    "Done in {} - {} ({:.1} MB)",
                    fmt_secs(secs as f64),
                    output.display(),
                    size_bytes as f64 / 1e6
                ),
                false,
            )
        } else {
            (format!("Encode failed: {why}"), true)
        });
        self.push_log(if cancelled {
            "encode cancelled".to_string()
        } else {
            format!(
                "encode {}: {} ({:.1} MB)",
                if ok { "finished" } else { "failed" },
                output.display(),
                size_bytes as f64 / 1e6
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_paths() {
        assert_eq!(
            default_output(Path::new(r"C:\v\Sample.mkv"), Container::WebM),
            r"C:\v\Sample.av1.webm"
        );
        assert_eq!(
            default_output(Path::new(r"C:\v\Sample.mkv"), Container::Mkv),
            r"C:\v\Sample.av1.mkv"
        );
        assert_eq!(
            test_output_for(r"C:\v\Sample.av1.webm"),
            r"C:\v\Sample.av1-test.webm"
        );
        assert_eq!(
            test_output_for(r"C:\v\Sample.av1.mkv"),
            r"C:\v\Sample.av1-test.mkv"
        );
        assert_eq!(
            mux_temp_path(Path::new(r"C:\v\Sample.av1.mkv")),
            PathBuf::from(r"C:\v\Sample.av1.mux-temp.webm")
        );
    }

    #[test]
    fn vpy_next_to_output() {
        assert_eq!(
            vpy_path_for(Path::new(r"C:\v\Sample.av1.webm")),
            PathBuf::from(r"C:\v\Sample.av1.essencoder.vpy")
        );
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_secs(-1.0), "-");
        assert_eq!(fmt_secs(9.5), "0:09");
        assert_eq!(fmt_secs(83.0), "1:23");
        assert_eq!(fmt_secs(3723.0), "1h 02m");
    }

    #[test]
    fn progress_text_analysis_has_no_bitrate() {
        let p = EncodeProgress {
            frames_done: 210,
            frames_total: 1238,
            fps: 42.5,
            kbps: 0.0,
            size_mb: 0.0,
            is_analysis: true,
            ..Default::default()
        };
        let t = progress_text(&p, 1238, 210);
        assert!(t.starts_with("analyzing 210 / 1238 frames"), "{t}");
        assert!(!t.contains("kb/s"), "{t}");
        assert!(t.contains("ETA 0:24"), "{t}");
    }

    #[test]
    fn progress_text_labels_each_analysis_stage() {
        use essencoder_core::progress::ProgressStage;
        let p = essencoder_core::progress::stage_start(1507, ProgressStage::FastPass);
        let mut running = p;
        running.frames_done = 900;
        running.fps = 64.0;
        let t = progress_text(&running, 1507, 900);
        assert!(
            t.starts_with("analyzing (fast pass) 900 / 1507 frames"),
            "{t}"
        );
        let p = essencoder_core::progress::stage_start(503, ProgressStage::Scoring);
        let mut running = p;
        running.frames_done = 300;
        running.fps = 35.0;
        let t = progress_text(&running, 503, 300);
        assert!(t.starts_with("analyzing (scoring) 300 / 503 frames"), "{t}");
        // Grain: plain text, no bar, no misleading zero counts.
        let t = progress_text(
            &essencoder_core::progress::stage_start(1507, ProgressStage::GrainTable),
            1507,
            0,
        );
        assert!(t.starts_with("analyzing grain table"), "{t}");
        assert!(!t.contains('/'), "{t}");
        assert!(!t.contains("ETA"), "{t}");
    }

    #[test]
    fn progress_text_zero_speed_never_fakes_an_eta() {
        let p = EncodeProgress {
            frames_done: 210,
            frames_total: 1238,
            fps: 0.0,
            kbps: 0.0,
            size_mb: 0.0,
            is_analysis: false,
            ..Default::default()
        };
        assert!(progress_text(&p, 1238, 210).ends_with("ETA -"));
    }

    #[test]
    fn progress_text_unknown_total_does_not_underflow() {
        let p = EncodeProgress {
            frames_done: 452,
            frames_total: 0,
            fps: 7.8,
            kbps: 1200.0,
            size_mb: 14.9,
            is_analysis: false,
            ..Default::default()
        };
        let t = progress_text(&p, 0, 452);
        assert!(t.starts_with("452 / ? frames"), "{t}");
    }
}
