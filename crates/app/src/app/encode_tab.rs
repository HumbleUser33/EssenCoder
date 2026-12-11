//! The Encode page: single-encode actions, the queue, and the bottom strip
//! (progress bar, command preview, encoder log). The settings live on their
//! own sidebar pages (Video, Crop, Denoise, Resize, AV1, Grain, Auto-Boost).

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use essencoder_runner::Cancel;

use eframe::egui;
use essencoder_core::crop::CropSettings;
use essencoder_core::encode::{
    build_encode_args_with_zones_cfg, build_mux_args, custom_args_problem, fit_zones_arg,
    parse_custom_args, Container, GrainMode, RateControl, SampleRange, ZONES_ARG_MAX_CHARS,
};
use essencoder_core::filters::{render_vpy, FilterOrder, FilterSettings};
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

/// Everything the shared encode worker needs. The Encode page builds one for
/// direct and test encodes, the queue builds one per queued job, the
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
    pub cancel: Arc<Cancel>,
    pub pids: Arc<Mutex<Vec<u32>>>,
    /// Pids of the grain pre-analysis children only: a stage must never
    /// drain the other stage's slot (they can run concurrently), and
    /// Cancel kills both lists.
    pub grain_pids: Arc<Mutex<Vec<u32>>>,
}

/// Screen state for the Encode page.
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
    /// Live progress of an overlapped grain-table pre-analysis (its own
    /// bar under the main one; `None` while sequential).
    pub grain_progress: Option<EncodeProgress>,
    /// Frame count fallback for the progress bar when the encoder does not
    /// know the total (piped y4m input).
    pub total_hint: Option<u64>,
    pub done_msg: Option<(String, bool)>, // (text, is_error)
    pub encoder_log: Vec<String>,
    /// The command line the worker actually started the final pass with
    /// (shown in the "Command line" block; empty until an encode ran).
    pub command_line: Option<String>,
    pub started_at: Option<Instant>,
    /// When the *current* progress stage started: the silent preparation
    /// bars count these (`started_at` is the whole job).
    pub stage_started_at: Option<Instant>,
    /// Which stage `stage_started_at` belongs to - a stage change resets it.
    pub stage_shown: Option<essencoder_core::progress::ProgressStage>,
    /// Cancel plumbing shared with the encode worker.
    pub cancel: Arc<Cancel>,
    /// Pids of all running child processes (encoder + vspipe).
    pub pids: Arc<Mutex<Vec<u32>>>,
    /// Grain pre-analysis pids (kept apart: the analysis can run while
    /// the scoring children occupy `pids`; see `EncodeRun::grain_pids`).
    pub grain_pids: Arc<Mutex<Vec<u32>>>,
    /// Output file already exists: Some(test) while the confirmation dialog
    /// is open.
    pub confirm_overwrite: Option<bool>,
    /// Persistent log file of the most recent encode (survives cancel).
    pub last_log: Option<PathBuf>,
    /// A crop detection or crop preview child process is running.
    pub crop_busy: bool,
    /// Cropped preview frame, once decoded from ffmpeg's PPM output.
    pub crop_preview_frame: Option<essencoder_core::crop::CroppedFrame>,
    /// The preview as a GPU texture (built on the Crop page).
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
pub(super) fn default_output(source: &Path, container: Container) -> String {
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

/// Outcome of one dynamic-HDR extraction attempt.
enum LayerOutcome {
    /// The metadata file is ready to hand to the encoder. `cached` marks
    /// a hit in `data/hdrcache` (or a fresh copy written into it): that
    /// file is permanent and must never join the temp cleanup list.
    Extracted { file: PathBuf, cached: bool },
    /// No tool installed, or the tool failed: encode without that layer
    /// (a logged note, never a failure).
    Skipped,
    /// The user pressed Cancel: the whole job must stop now (unlike a tool
    /// failure, continuing would start an encode the user asked to stop).
    Cancelled,
}

/// `data/hdrcache` plus the source being encoded: everything an extraction
/// needs to look its entry up and write it back (see `essencoder_core::hdrcache`).
struct DynCache<'a> {
    dir: &'a Path,
    source: &'a Path,
}

/// What one dynamic-HDR extraction is named for: the tool, the layer and
/// the log line shown when the tool is not installed (bundled so the
/// helper below keeps a short signature).
struct LayerSpec<'a> {
    tool: &'a str,
    layer: &'a str,
    missing_msg: &'a str,
    kind: essencoder_core::hdrcache::LayerKind,
}

/// Runs one dynamic-HDR extraction tool (`dovi_tool` / `hdr10plus_tool`)
/// and returns its output file on success. Any problem (missing tool,
/// non-zero exit, empty output) is only logged: the encode continues
/// without that metadata layer, never fails because of it. The tool gets a
/// pid registration so Cancel stops it (see `run_prep_tool`).
///
/// A still-valid `data/hdrcache` entry skips the tool entirely, and a fresh
/// extraction is copied into the cache (then its temp dropped): the same
/// source re-encoded with other settings pays for the extraction once.
fn extract_dyn_hdr_layer(
    exe: Option<&PathBuf>,
    args: &[String],
    out: &Path,
    spec: &LayerSpec,
    prep: &Prep,
    cache: &DynCache,
    send: &impl Fn(WorkerEvent),
) -> LayerOutcome {
    let (tool, layer) = (spec.tool, spec.layer);
    let Some(exe) = exe else {
        send(WorkerEvent::EncodeLine(spec.missing_msg.to_string()));
        return LayerOutcome::Skipped;
    };
    if let Some(hit) = essencoder_core::hdrcache::lookup(cache.dir, spec.kind, cache.source, exe) {
        send(WorkerEvent::EncodeLine(format!(
            "extracting {layer}: reusing the cached {tool} extraction ({})",
            hit.display()
        )));
        return LayerOutcome::Extracted {
            file: hit,
            cached: true,
        };
    }
    send(WorkerEvent::EncodeLine(format!(
        "extracting {layer}: {tool} {}",
        args.join(" ")
    )));
    let mut cmd = Command::new(exe);
    cmd.args(args);
    let run = match run_prep_tool(&mut cmd, prep) {
        Ok(Some(o)) => o,
        // Cancelled mid-extraction: stop, do not fall through as "no layer".
        // A killed tool can leave a half-written file: it is nobody's cache,
        // so drop it here (the job reports "cancelled", the folder stays clean).
        Ok(None) => {
            let _ = std::fs::remove_file(out);
            return LayerOutcome::Cancelled;
        }
        Err(err) => {
            send(WorkerEvent::EncodeLine(format!(
                "could not start {tool} ({err}): encoding without {layer}"
            )));
            return LayerOutcome::Skipped;
        }
    };
    if run.status.success() && out.is_file() {
        return match essencoder_core::hdrcache::store(cache.dir, spec.kind, cache.source, exe, out)
        {
            Ok(cached) => {
                // The cached copy is the one to read; its temp twin is done.
                let _ = std::fs::remove_file(out);
                LayerOutcome::Extracted {
                    file: cached,
                    cached: true,
                }
            }
            Err(err) => {
                // The cache is an optimization: never fail an encode over it.
                send(WorkerEvent::EncodeLine(format!(
                    "{layer}: could not write the metadata cache ({err}) - \
                     using the temp extraction"
                )));
                LayerOutcome::Extracted {
                    file: out.to_path_buf(),
                    cached: false,
                }
            }
        };
    }
    // Failed tool or empty output: a partial file must not survive either
    // (this path used to leave it in the output folder).
    let _ = std::fs::remove_file(out);
    send(WorkerEvent::EncodeLine(format!(
        "{tool} failed ({}): encoding without {layer}",
        String::from_utf8_lossy(&run.stderr)
            .lines()
            .next()
            .unwrap_or("no output")
    )));
    LayerOutcome::Skipped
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
    prep: &Prep,
    send: &impl Fn(WorkerEvent),
) -> Option<PathBuf> {
    // Cancel-aware: the pids are registered, so a click kills a call in
    // flight. A kill reports an error here (the layer is dropped), and the
    // caller's cancel check right after this stops the job.
    let run = |args: &[&str]| -> Result<String, String> {
        let mut cmd = Command::new(dovi_tool);
        cmd.args(args);
        match run_prep_tool(&mut cmd, prep) {
            Ok(Some(o)) if o.status.success() => {
                Ok(String::from_utf8_lossy(&o.stdout).into_owned())
            }
            Ok(Some(o)) => Err(String::from_utf8_lossy(&o.stderr)
                .lines()
                .next()
                .unwrap_or("failed")
                .to_string()),
            Ok(None) => Err("cancelled".to_string()),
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
    /// (vspipe, encode .vpy) when the filter pipeline is active. Auto
    /// mode does NOT read this script - it analyses a dedicated
    /// geometry-only one (see `render_grain_vpy`: grain must be measured
    /// before the denoiser). Diff mode runs it: its `--target` must be
    /// the denoised copy the encoder will see.
    pipeline: Option<(&'a Path, &'a Path)>,
    /// The encode's filter settings: used to render the analysis-only
    /// `.vpy` (crop + resize, never the denoiser).
    filters: &'a FilterSettings,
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
    cancel: &'a Cancel,
    /// Grain's own pid slot (never the pipeline/scoring one): the two
    /// stages may run concurrently and each drains only its own list.
    pids: &'a std::sync::Mutex<Vec<u32>>,
    /// Overlapped run: give the children below-normal priority so the
    /// concurrent scoring keeps the CPU.
    low_priority: bool,
    /// Overlapped run: progress events go to `WorkerEvent::GrainProgress`
    /// so they drive the second bar instead of the main one.
    grain_lane: bool,
    send: &'a (dyn Fn(WorkerEvent) + Send + Sync),
}

/// Registers a freshly spawned child so Cancel can kill it, then re-reads
/// the cancel flag. A click landing between the spawn and this push would
/// otherwise have drained the list before the pid was in it, and the child
/// would survive the cancel - so self-kill when the flag is already set
/// (the cancel side stores the flag *before* draining, which makes the
/// two orders cover each other with no gap). Returns true when the pid was
/// killed here.
pub(super) fn register_pid(
    pids: &std::sync::Mutex<Vec<u32>>,
    cancel: &Cancel,
    pid: u32,
    kill: &dyn Fn(u32) -> bool,
) -> bool {
    pids.lock().unwrap().push(pid);
    cancel.is_cancelled() && kill(pid)
}

/// The two pieces every silent preparation tool needs to be cancellable:
/// the flag a Cancel click raises and the pid list the kill walk drains.
/// Bundled so the prep helpers keep a short signature.
pub(super) struct Prep<'a> {
    pub cancel: &'a Cancel,
    pub pids: &'a Mutex<Vec<u32>>,
}

/// Runs one **silent** preparation tool (`dovi_tool`, `hdr10plus_tool`,
/// `vspipe --info`): the tools print nothing per frame, so without this the
/// bar would sit frozen and Cancel could not reach them. The pid goes into
/// the caller's slot (with the spawn-vs-click guard), and the child is
/// killed the instant Cancel fires - no polling on Windows: the wait sleeps
/// in the kernel on both handles (`essencoder_runner::Cancel`).
/// `Ok(None)` means cancelled: the caller must abort the job, not treat it
/// as a tool failure.
pub(super) fn run_prep_tool(
    cmd: &mut Command,
    prep: &Prep,
) -> std::io::Result<Option<std::process::Output>> {
    essencoder_runner::run_capture_cancellable(cmd, prep.cancel, |pid| {
        register_pid(prep.pids, prep.cancel, pid, &|p| {
            essencoder_runner::kill_pid(p).is_ok()
        })
    })
}

/// [`run_prep_tool`] that also sees the tool's stderr **lines live**: used
/// for the `vspipe --info` index prime, whose LSMAS progress lines drive a
/// real bar (`filters::lsmas_index_percent`). The callback runs on the
/// pipe-reader thread - it must only do cheap work (send an event).
pub(super) fn run_prep_tool_lines(
    cmd: &mut Command,
    prep: &Prep,
    on_line: impl FnMut(String) + Send + 'static,
) -> std::io::Result<Option<std::process::Output>> {
    essencoder_runner::run_capture_cancellable_lines(
        cmd,
        prep.cancel,
        |pid| {
            register_pid(prep.pids, prep.cancel, pid, &|p| {
                essencoder_runner::kill_pid(p).is_ok()
            })
        },
        on_line,
    )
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

/// Where this source's LSMAS index lives for every generated `.vpy`:
/// `data/lsmasindex`, named from the file's current size + mtime so a
/// replaced source can never be served a stale index (LSMAS reuses an
/// index without checking the file behind it, measured 2026-12-11) -
/// see `essencoder_core::filters::lsmas_cached_index_path`. Returns None
/// when the source cannot be stat'ed, falling back to LSMAS' own naming;
/// such an encode fails on its own anyway.
pub(super) fn lsmas_index_file(source: &std::path::Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(source).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_secs = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = essencoder_core::caches::CacheKind::Index.dir(&essencoder_tools::paths::data_dir());
    // LSMAS creates no folders: the first encode of a fresh install needs it.
    std::fs::create_dir_all(&dir).ok()?;
    Some(essencoder_core::filters::lsmas_cached_index_path(
        &dir,
        source,
        meta.len(),
        mtime_secs,
    ))
}

/// Runs the `SvtFgEssential` pre-analysis pass before the encode.
/// Returns the table path, or None to encode without grain synthesis:
/// a missing tool or a failed analysis is logged and never fails the
/// encode (same policy as the dynamic HDR layers).
fn grain_table_pass(g: &mut GrainPass) -> Option<PathBuf> {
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
                line(format!(
                    "grain feed: SvtScdEssential {}",
                    fgt::scd_args(g.source, &cfg).join(" ")
                ));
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
                essencoder_runner::run_capture(
                    std::process::Command::new(ffmpeg)
                        .args(fgt::reference_y4m_args(g.source, &out, g.crop_vf)),
                )
            }
        };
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
    let mut child = match if use_pipe {
        essencoder_runner::StreamedChild::spawn_with_writable_stdin(
            std::process::Command::new(g.svt_fg).args(&fg_args),
        )
        .map(|(c, stdin)| {
            fg_stdin = Some(stdin);
            c
        })
    } else {
        essencoder_runner::StreamedChild::spawn_with_stdin(
            std::process::Command::new(g.svt_fg).args(&fg_args),
            None,
        )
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
    let status = std::thread::scope(|scope| {
        let counter = match (feed_stdout.take(), fg_stdin.take()) {
            (Some(out), Some(stdin)) => Some(scope.spawn(move || {
                let mut out = out;
                let mut stdin = stdin;
                essencoder_core::y4m::pump_frames(&mut out, &mut stdin, |n| {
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
            })),
            _ => None,
        };
        // Producer stderr: chatter (and errors the tool itself reports
        // better), drained only so a full pipe buffer cannot stall it.
        if let Some(prod) = producer.as_mut() {
            if let Some(err) = prod.take_stderr() {
                scope.spawn(move || {
                    essencoder_core::lineio::for_each_line(err, |_| {});
                });
            }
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

/// The tools updater installs `fft3dneocl.dll` (in `tools/vapoursynth/plugins`)
/// and `libvship.dll` (in `tools/vship`); vspipe loads plugins from the
/// package folder. Keep the runtime copies fresh after an updater install.
fn refresh_vapoursynth_plugins(vs_root: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    let tools_root = essencoder_tools::paths::tools_dir();
    let runtime_dir = vs_root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth")
        .join("plugins");
    // (updater install dir, plugin file) pairs.
    let sources = [
        (
            tools_root.join("vapoursynth").join("plugins"),
            "fft3dneocl.dll",
        ),
        (tools_root.join("vship"), "libvship.dll"),
    ];
    for (src_dir, name) in sources {
        let src = src_dir.join(name);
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
pub(super) fn probe_ffprobe(ffprobe: &Path, source: &Path) -> Result<VideoInfo, String> {
    let text = essencoder_runner::run_capture(Command::new(ffprobe).args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_streams",
        "-show_format",
        // Chapters have their own switch; an MKV with none just yields [].
        "-show_chapters",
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

/// The grain lane's bar: shown while an overlapped pre-analysis runs
/// (and frozen where it stopped once it finished, until the job ends).
/// Same wording as the main bar with a softer fill so the two lanes are
/// easy to tell apart.
pub(super) fn grain_progress_ui(ui: &mut egui::Ui, p: EncodeProgress, width: Option<f32>) {
    let (total, done) = (p.frames_total, p.frames_done);
    if total == 0 {
        // No counter to build a bar from: plain text (like the main bar).
        ui.label(progress_text(&p, total, done));
        return;
    }
    let mut bar = egui::ProgressBar::new((done as f32 / total as f32).min(1.0))
        .text(progress_text(&p, total, done))
        .fill(egui::Color32::from_rgb(96, 140, 190));
    if let Some(w) = width {
        bar = bar.desired_width(w);
    }
    ui.add(bar);
}

/// Label of a preparation stage: what runs, and for how long. Indexing
/// with its live counter (LSMAS percents) adds frames + measured fps, or
/// a plain percent when the frame total is unknown; HDR extraction stays
/// silent (its tool reports nothing on a pipe - see `ProgressStage`).
pub(super) fn pre_stage_text(p: &EncodeProgress, elapsed_s: u64) -> String {
    let what = match p.stage {
        essencoder_core::progress::ProgressStage::HdrExtract => {
            "extracting the Dolby Vision / HDR10+ metadata"
        }
        essencoder_core::progress::ProgressStage::Indexing if p.first_run => {
            "building the source index (first run only)"
        }
        essencoder_core::progress::ProgressStage::Indexing => "checking the source index",
        // Not reached: only the pre-stages render through here.
        _ => "preparing",
    };
    if p.stage == essencoder_core::progress::ProgressStage::Indexing && p.frames_total > 0 {
        if p.frames_total == 100 {
            // Percent-only mode (no ffprobe frame count).
            return format!("{what} - {}% - {elapsed_s} s", p.frames_done);
        }
        let fps_part = if p.fps > 0.0 {
            format!(" @ {:.0} fps", p.fps)
        } else {
            String::new()
        };
        return format!(
            "{what} - {}/{} frames{fps_part} - {elapsed_s} s",
            p.frames_done, p.frames_total
        );
    }
    format!("{what} - {elapsed_s} s")
}

/// Draws the bar of a preparation stage. Indexing reports a real percent
/// as soon as the `.lwi` build starts (see `filters::lsmas_index_percent`)
/// and gets a determinate bar from that first line. What has no counter -
/// HDR extraction, and indexing before its first line or on a warm re-
/// check - gets the sweep so the bar never sits frozen: a slow first
/// index (minutes on a big file) then visibly works, and Cancel - which
/// now reaches these children - is clearly aimed at something live.
pub(super) fn pre_stage_ui(
    ui: &mut egui::Ui,
    p: &EncodeProgress,
    elapsed_s: u64,
    width: Option<f32>,
) {
    // A sweep or a ticking seconds label needs its own repaint; a live
    // percent repaints when its event lands, but the seconds keep moving
    // between events, so ask either way.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(90));
    let live = p.frames_total > 0;
    let frac = if live {
        (p.frames_done as f32 / p.frames_total as f32).min(1.0)
    } else {
        (ui.input(|i| i.time) as f32 % 1.5) / 1.5
    };
    let mut bar = egui::ProgressBar::new(frac)
        .text(pre_stage_text(p, elapsed_s))
        .fill(if live {
            egui::Color32::from_rgb(96, 140, 190)
        } else {
            egui::Color32::from_rgb(120, 150, 190)
        });
    if let Some(w) = width {
        bar = bar.desired_width(w);
    }
    ui.add(bar);
}

/// One-line progress text shared by the Encode page and its queue. Analysis
/// stages (Auto-Boost metrics) have no output bitrate, and a speed of 0
/// renders as "-" rather than a nonsense ETA.
pub(super) fn progress_text(p: &EncodeProgress, total: u64, done: u64) -> String {
    if p.stage == essencoder_core::progress::ProgressStage::GrainTable && total == 0 {
        // No counter to show (no y4m feed): say so instead of a frozen 0%.
        return "analyzing grain table (pre-analysis) - reading every frame, please wait"
            .to_string();
    }
    let stage_label = match p.stage {
        essencoder_core::progress::ProgressStage::FastPass => " (fast pass)",
        essencoder_core::progress::ProgressStage::Scoring => " (scoring)",
        essencoder_core::progress::ProgressStage::GrainTable => " (grain table)",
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

/// One-line summary of the active filters, shown on the Encode page.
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

impl EssenCoderApp {
    /// Encode page: the encode actions, the queue, then a bottom strip with
    /// the command line, the encoder output and the app log. The encoder
    /// output takes all the height the queue and the app log do not use
    /// (the app log hugs its own lines), so a taller window means more log
    /// and the strip always ends at the window's bottom edge.
    pub(super) fn encode_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_encode = false;
        let mut want_test = false;
        let mut want_cancel = false;

        // ---- output + actions ------------------------------------------------
        ui.horizontal(|ui| {
            ui.label("Output");
            ui.add_sized(
                [ui.available_width().max(300.0), 0.0],
                egui::TextEdit::singleline(&mut self.encode.output),
            );
        });
        let running = self.encode.running || self.queue.running_id.is_some();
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
                        egui::RichText::new("Cancel").color(egui::Color32::from_rgb(235, 120, 100)),
                    ))
                    .clicked()
                {
                    want_cancel = true;
                }
            });
        });

        // One-line state of the filters (edited on their own pages).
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
        });
        ui.separator();

        // ---- how the rest of the window is shared -----------------------------
        // The queue takes just under half of what is left; the log areas then
        // split the exact remaining height, measured when they are drawn -
        // a taller window means more log, never an empty strip at the bottom.
        let app_log_id = ui.make_persistent_id("encode_app_log");
        let app_log_open = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            app_log_id,
            false,
        )
        .is_open();
        let queue_h = (ui.available_height() * 0.45).max(110.0);

        // ---- queue ----------------------------------------------------------
        egui::ScrollArea::vertical()
            .id_salt("queue_area")
            .max_height(queue_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                self.queue_section(ui, ctx);
            });

        // ---- progress -------------------------------------------------------
        // Only a one-off encode needs it here: a queued job carries its bar
        // in its own row, and drawing both was a duplicate.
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

        // ---- command line ---------------------------------------------------
        // Available at any time, and while a run is going it shows what the
        // worker actually started (the encoder log scrolls it away quickly).
        let real = self.encode.command_line.clone();
        if let Some(command) = real.clone().or_else(|| self.command_line_preview()) {
            let title = match &real {
                Some(_) if running => "Command line (this run)",
                Some(_) => "Command line (last run)",
                None => "Command line (what would run now)",
            };
            ui.collapsing(title, |ui| {
                ui.monospace(egui::RichText::new(command).small());
                // Only the preview can promise the script matches: during a
                // queued run the job may use a different filter chain.
                if real.is_none()
                    && self
                        .encode
                        .source
                        .as_ref()
                        .is_some_and(|s| self.encode.settings.filters.needs_pipe(s))
                {
                    if let Some(source) = &self.encode.source {
                        let (w, h) = self
                            .encode
                            .info
                            .as_ref()
                            .map(|i| (i.width, i.height))
                            .unwrap_or((0, 0));
                        ui.label("VapourSynth script:");
                        ui.monospace(
                            egui::RichText::new(render_vpy(
                                source,
                                lsmas_index_file(source).as_deref(),
                                &self.encode.settings.filters,
                                w,
                                h,
                            ))
                            .small(),
                        );
                    }
                }
            });
        }

        // ---- logs -----------------------------------------------------------
        // Both areas always end at the window's bottom edge: the app log
        // hugs its own content (measured from the previous frame - the exact
        // height cannot be known before drawing) and the encoder output
        // takes every remaining pixel. Row heights are read from the drawn
        // widgets, never guessed: a constant here is what clipped the
        // "App log" header under the window border before.
        let app_log_content_id = ui.make_persistent_id("encode_app_log_content_h");
        let row_height = ui
            .fonts_mut(|fonts| egui::RichText::new("M").font_height(fonts, ui.style()))
            .max(14.0);
        let spacing_y = ui.spacing().item_spacing.y;
        let header_row = row_height + spacing_y;
        let rest = ui.available_height();
        let app_body_h = if app_log_open {
            let measured = ui
                .ctx()
                .data(|d| d.get_temp::<f32>(app_log_content_id))
                .unwrap_or_else(|| (self.log.len() as f32).max(4.0) * row_height);
            // The encoder output always keeps a usable slice.
            measured.clamp(60.0, (rest - 2.0 * header_row - 90.0).max(60.0))
        } else {
            0.0
        };
        let label_row = ui.strong("Encoder output").rect.height() + spacing_y;
        let encoder_log_h = if app_log_open {
            (rest - label_row - header_row - app_body_h).max(60.0)
        } else {
            (rest - label_row - header_row).max(60.0)
        };
        egui::ScrollArea::vertical()
            .id_salt("encoder_log_area")
            .stick_to_bottom(true)
            .max_height(encoder_log_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for line in &self.encode.encoder_log {
                    ui.monospace(egui::RichText::new(line).small());
                }
            });
        egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            app_log_id,
            false,
        )
        .show_header(ui, |ui| {
            ui.label("App log");
            ui.weak(format!("({})", self.log.len()));
        })
        .body(|ui| {
            // Content-hugging box: the height the lines really took last
            // frame (wrapping included), clamped to what is left here.
            let avail = ui.available_height().max(60.0);
            let content = egui::ScrollArea::vertical()
                .id_salt("app_log_scroll")
                .max_height(app_body_h.min(avail))
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &self.log {
                        ui.monospace(line);
                    }
                    ui.min_rect().height()
                });
            let measured = content.inner.max(row_height);
            ui.ctx()
                .data_mut(|d| d.insert_temp(app_log_content_id, measured));
        });

        // ---- execute deferred actions -----------------------------------------
        if want_encode {
            self.start_encode(ctx, false, false);
        }
        if want_test {
            self.start_encode(ctx, true, false);
        }
        if want_cancel {
            if self.encode.running {
                self.cancel_encode();
            } else {
                self.cancel_queue();
            }
        }

        // ---- overwrite confirmation --------------------------------------------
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

    /// The command line the current settings would produce, before starting
    /// anything (encoder arguments, plus the mux step and the vspipe prefix
    /// when they apply). `None` until a source and an output are set.
    fn command_line_preview(&self) -> Option<String> {
        if self.encode.running {
            return None;
        }
        let source = self.encode.source.as_ref()?;
        if self.encode.output.trim().is_empty() {
            return None;
        }
        // Same decision as the worker: the pipe is forced even by a crop
        // alone when the encoder cannot crop the source itself (raw .y4m).
        let filters = self.encode.settings.filters.needs_pipe(source);
        let input = if filters {
            "-".to_string()
        } else {
            source.display().to_string()
        };
        // The color/HDR flags only matter for a piped input, and the crop is
        // done by the encoder directly or inside the .vpy, never both.
        let color = if filters {
            self.encode
                .info
                .as_ref()
                .map(essencoder_core::encode::color_meta)
        } else {
            None
        };
        let hdr = if filters {
            self.encode
                .info
                .as_ref()
                .map(essencoder_core::encode::hdr_meta)
        } else {
            None
        };
        let final_out = Path::new(&self.encode.output);
        let encoder_out = if self.encode.settings.container == Container::Mkv {
            mux_temp_path(final_out)
        } else {
            final_out.to_path_buf()
        };
        let crop = if filters {
            None
        } else {
            self.encode.info.as_ref().and_then(|i| {
                self.encode
                    .settings
                    .filters
                    .crop
                    .encoder_arg(i.width, i.height)
            })
        };
        // Mirror the worker: a too-long zone list shows as the `-c`
        // config file in the preview, not a merged `--zones` (the file
        // is only written by the worker at run time).
        let zones_cfg =
            if essencoder_core::encode::zones_need_config_file(&self.encode.settings.zones) {
                Some(dyn_meta_temp_path(&encoder_out, "essencoder-zones.cfg"))
            } else {
                None
            };
        let mut preview = build_encode_args_with_zones_cfg(
            &self.encode.settings,
            Path::new(&input),
            &encoder_out,
            None,
            color.as_ref(),
            hdr.as_ref(),
            // The dynamic layer (DV/HDR10+) is extracted at run time in the
            // worker; it shows in its log, not here.
            None,
            crop.as_deref(),
            zones_cfg.as_deref(),
        )
        .join(" ");
        if self.encode.settings.container == Container::Mkv {
            preview.push_str("\nffmpeg ");
            preview.push_str(
                &build_mux_args(&encoder_out, source, final_out, &self.encode.settings.audio)
                    .join(" "),
            );
        }
        if filters {
            let vpy = vpy_path_for(Path::new(&self.encode.output));
            preview = format!(
                "vspipe -c y4m {} -  |  {preview}",
                vpy.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            );
        }
        Some(preview)
    }

    fn progress_ui(&self, ui: &mut egui::Ui) {
        self.main_progress_ui(ui);
        // Second lane: the overlapped grain-table analysis (own event
        // stream, `WorkerEvent::GrainProgress`), stacked under the main bar.
        if let Some(gp) = self.encode.grain_progress {
            grain_progress_ui(ui, gp, None);
        }
    }

    fn main_progress_ui(&self, ui: &mut egui::Ui) {
        // Preparation stages (HDR extraction, source indexing): silent
        // children, so their own animated lane instead of a frozen 0 %.
        if let Some(p) = self.encode.progress {
            if p.stage.is_pre_stage() {
                let elapsed = self
                    .encode
                    .stage_started_at
                    .map(|t| t.elapsed().as_secs())
                    .unwrap_or(0);
                pre_stage_ui(ui, &p, elapsed, None);
                return;
            }
        }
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
            Some(p)
                if p.stage == essencoder_core::progress::ProgressStage::GrainTable
                    && total == 0 =>
            {
                // Nothing to build a bar from: plain text.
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

    fn start_encode(&mut self, ctx: &egui::Context, test: bool, allow_overwrite: bool) {
        if self.encode.running {
            return;
        }
        if self.queue.running_id.is_some() {
            self.push_log("the queue is running an encode - use Cancel to stop it");
            return;
        }
        // A custom option the app must own (input, output, progress) would
        // silently change what runs: refuse instead of filtering it away here.
        if let Some(problem) =
            custom_args_problem(&parse_custom_args(&self.encode.settings.custom_args))
        {
            self.push_log(format!("ERROR: {problem}"));
            return;
        }
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        // The container wins over the file name: an MKV job pointed at a
        // stale `.webm` path would write a WebM silently (typed manually
        // or left by a profile). Reflect the fix in the field so the user
        // sees the name that will really be written.
        if !self.encode.output.trim().is_empty() {
            let fixed = self
                .encode
                .settings
                .container
                .fit_path(Path::new(self.encode.output.trim()))
                .display()
                .to_string();
            if fixed != self.encode.output {
                self.push_log(format!(
                    "output name fitted to the {} container: {fixed}",
                    self.encode.settings.container.label()
                ));
                self.encode.output = fixed;
            }
        }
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
            self.push_log("ERROR: SvtAv1EncApp.exe not found - install it on the Tools page");
            return;
        };

        // The "force a new analysis" checkbox is one-shot: the encode
        // starting now carries it, the live settings - and the copy
        // persisted below - do not. It must never force the next encode
        // by surprise, so the box visibly goes back off the moment it is
        // taken.
        let force_fresh = std::mem::take(&mut self.encode.settings.boost.force_new);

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
        self.encode.grain_progress = None;
        self.encode.total_hint = None;
        self.encode.done_msg = None;
        self.encode.started_at = Some(Instant::now());
        self.encode.stage_started_at = Some(Instant::now());
        self.encode.stage_shown = None;
        self.encode.encoder_log.clear();
        self.encode.command_line = None;
        self.encode.cancel = Arc::new(Cancel::new());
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

        let mut run_settings = self.encode.settings.clone();
        run_settings.boost.force_new = force_fresh;
        let run = EncodeRun {
            encoder,
            source,
            output,
            settings: run_settings,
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
            grain_pids: self.encode.grain_pids.clone(),
        };
        self.spawn_encode_worker(ctx, run);
    }

    /// Run one encode on a background thread: optional ffprobe, optional
    /// vspipe filter pipeline (with the `--info` preflight), the encoder,
    /// throttled progress events and a final EncodeDone report. Shared by
    /// the Encode page (direct + test) and the queue.
    pub(super) fn spawn_encode_worker(&mut self, ctx: &egui::Context, run: EncodeRun) {
        spawn_worker(run, self.tx.clone(), ctx.clone());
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
        // The extraction lane: the tools print nothing, so the bar says
        // what is running (and Cancel can reach them, `run_prep_tool`).
        let prep = Prep {
            cancel: &cancel,
            pids: &pid_slot,
        };
        let hdrcache_dir =
            essencoder_core::caches::CacheKind::Metadata.dir(&essencoder_tools::paths::data_dir());
        let dyn_cache = DynCache {
            dir: &hdrcache_dir,
            source: &source,
        };
        if plan.extract_rpu || plan.extract_hdr10plus {
            send(WorkerEvent::EncodeProgress(
                essencoder_core::progress::stage_start(
                    0,
                    essencoder_core::progress::ProgressStage::HdrExtract,
                ),
            ));
        }
        if plan.extract_rpu {
            let out = dyn_meta_temp_path(&encode_out, "dvtemp.rpu");
            let a = essencoder_core::encode::dovi_extract_args(&source, &out);
            let spec = LayerSpec {
                tool: "dovi_tool",
                layer: "the DV layer",
                missing_msg: "Dolby Vision source but dovi_tool is not installed: \
                              encoding without the DV layer",
                kind: essencoder_core::hdrcache::LayerKind::DolbyVisionRpu,
            };
            match extract_dyn_hdr_layer(
                dovi_tool.as_ref(),
                &a,
                &out,
                &spec,
                &prep,
                &dyn_cache,
                &send,
            ) {
                LayerOutcome::Extracted { file, cached } => {
                    dyn_hdr.rpu = Some(file.clone());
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
        if plan.extract_hdr10plus {
            let out = dyn_meta_temp_path(&encode_out, "hdr10plus-temp.json");
            let a = essencoder_core::encode::hdr10plus_extract_args(&source, &out);
            let spec = LayerSpec {
                tool: "hdr10plus_tool",
                layer: "the HDR10+ layer",
                missing_msg: "HDR10+ source but hdr10plus_tool is not installed: \
                              encoding without the dynamic layer",
                kind: essencoder_core::hdrcache::LayerKind::Hdr10PlusJson,
            };
            match extract_dyn_hdr_layer(
                hdr10plus_tool.as_ref(),
                &a,
                &out,
                &spec,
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
        // Grain under scoring (Grain page option): the Table-mode
        // pre-analysis runs on a scoped thread beside the scoring stage.
        // `run_stages` starts it right after the fast pass and the
        // single-process LSMAS prime, so it never races index creation;
        // a resume on cached scores falls back to the sequential pass.
        let overlap_grain = boost_runs
            && settings.grain.mode == GrainMode::Table
            && svt_fg.is_some()
            && settings.grain.overlap_scoring_active(true);
        let mut grain_table: Option<PathBuf> = None;
        let mut grain_ran_under_scoring = false;
        if boost_runs {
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
            let boost_outcome = if overlap_grain {
                let mut joined: Option<(Option<PathBuf>, Vec<PathBuf>)> = None;
                let outcome = std::thread::scope(|s| {
                    let mut handle: Option<
                        std::thread::ScopedJoinHandle<'_, (Option<PathBuf>, Vec<PathBuf>)>,
                    > = None;
                    // Called by run_stages right after the LSMAS prime:
                    // from there the grain pass may read the source. It
                    // owns its temp-file list (merged back after the join)
                    // and reports on the grain event lane at low priority.
                    let mut spawn_grain = || {
                        // Logged only when the scoring entry really fires:
                        // a resume with cached scores never spawns the
                        // thread, and the log must not claim an overlap
                        // that did not happen.
                        send(WorkerEvent::EncodeLine(
                            "grain table: analysed under the Auto-Boost scoring (own progress bar)"
                                .to_string(),
                        ));
                        handle = Some(s.spawn(|| {
                            let mut grain_temps: Vec<PathBuf> = Vec::new();
                            let ffmpeg = ffprobe
                                .as_ref()
                                .map(|p| p.with_file_name("ffmpeg.exe"))
                                .filter(|p| p.is_file());
                            let table = grain_table_pass(&mut GrainPass {
                                svt_fg: svt_fg
                                    .as_ref()
                                    .expect("the overlap option requires SvtFgEssential"),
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
                            });
                            (table, grain_temps)
                        }));
                    };
                    let outcome = super::boost_passes::run_stages(&ctx, Some(&mut spawn_grain));
                    grain_ran_under_scoring = handle.is_some();
                    if outcome.is_err() {
                        // Scoring failed or was cancelled: cut the grain
                        // children short, or the scope's join would wait
                        // a full analysis out before propagating.
                        for pid in std::mem::take(&mut *grain_slot.lock().unwrap()) {
                            let _ = essencoder_runner::kill_pid(pid);
                        }
                    }
                    if let Some(h) = handle.take() {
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
        // any problem just drops the grain, never the encode. An analysis
        // that already ran under the scoring above left its result in
        // `grain_table`; everything else (option off, resume on cached
        // scores, Difference strength) takes this sequential path.
        if !grain_ran_under_scoring {
            grain_table = if settings.grain.mode == GrainMode::Table && sample.is_none() {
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
            } else if settings.grain.mode == GrainMode::Table {
                send(WorkerEvent::EncodeLine(
                    "test encode: the grain table pre-analysis is skipped (it reads the whole source)"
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

        if let Some((_, vpy)) = &pipeline {
            send(WorkerEvent::EncodeLine(format!(
                "vspipe -c y4m {} -",
                vpy.display()
            )));
        }
        send(WorkerEvent::EncodeLine(args.join(" ")));
        // Also kept apart so the Encode page can show the exact command the
        // run uses (the log area scrolls it away).
        send(WorkerEvent::CommandLine(args.clone()));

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
            match run_prep_tool_lines(&mut info_cmd, &prep, on_index_line) {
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
        let cancelled = cancel.is_cancelled();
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
            if ok && !cancel.is_cancelled() {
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
                        why = "ffmpeg not found for the MKV mux step - set it up on the Tools page"
                            .to_string();
                    }
                    Some(exe) => {
                        let mux_args =
                            build_mux_args(&encode_out, &source, final_out, &settings.audio);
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
        let cancelled = cancelled || cancel.is_cancelled();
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
        self.encode.cancel.signal();
        // Both slots: an overlapped grain analysis has its own children.
        let mut killed = 0;
        for slot in [&self.encode.pids, &self.encode.grain_pids] {
            for pid in std::mem::take(&mut *slot.lock().unwrap()) {
                if essencoder_runner::kill_pid(pid).is_ok() {
                    killed += 1;
                }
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
                // An audio selection made on another file may name streams
                // this one does not have; keeping it would only make the
                // mux fail later with a confusing ffmpeg error.
                let audio_streams = info.audio.iter().map(|t| t.index).collect::<Vec<_>>();
                let before = self.encode.settings.audio.tracks.len();
                self.encode
                    .settings
                    .audio
                    .prune_to(|i| audio_streams.contains(&i));
                if self.encode.settings.audio.tracks.len() < before {
                    self.push_log("audio page: dropped chosen tracks this source does not have");
                }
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
        self.encode.grain_progress = None;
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
    fn register_pid_self_kills_when_cancel_arrives_at_registration() {
        let pids: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        let cancel = Cancel::new();
        let killed: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        let kill = |pid: u32| {
            killed.lock().unwrap().push(pid);
            true
        };
        assert!(
            !register_pid(&pids, &cancel, 10, &kill),
            "no cancel pending: the child stays"
        );
        // The click landed between spawn and registration: the cancel
        // side already drained, only the self-kill can catch this pid.
        cancel.signal();
        assert!(
            register_pid(&pids, &cancel, 11, &kill),
            "cancel raced in: the pass must kill its own child"
        );
        assert_eq!(*pids.lock().unwrap(), vec![10, 11]);
        assert_eq!(*killed.lock().unwrap(), vec![11]);
    }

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
        // Grain table: counted by the y4m feed, so a normal analysis line.
        let mut running = essencoder_core::progress::stage_start(1507, ProgressStage::GrainTable);
        running.frames_done = 600;
        running.fps = 33.0;
        let t = progress_text(&running, 1507, 600);
        assert!(
            t.starts_with("analyzing (grain table) 600 / 1507 frames"),
            "{t}"
        );
        // With no feed to count on (FFMS2 file read): plain text, no
        // misleading zero counts.
        let t = progress_text(
            &essencoder_core::progress::stage_start(0, ProgressStage::GrainTable),
            0,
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
