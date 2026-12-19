//! Auto FFT3D fitting worker: runs the no-encoder probe of
//! `essencoder_core::autofit` against the loaded source (worker thread in
//! the GUI, synchronous in `--autofit` headless mode) and reports the
//! decision. All the *choosing* lives in the core module, unit-tested;
//! this file is child-process plumbing.
//!
//! The probe never touches the encode pipeline: it writes temp scripts,
//! PNGs and property JSON under `data/autofit-tmp-<pid>/` (deleted at the
//! end of every run, including cancelled ones) and reads the source
//! through the shared cached LSMAS index. Children register in the
//! caller's pid slot so the Denoise page's Cancel kills them exactly
//! like the encode worker's children.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use eframe::egui;
use essencoder_core::autofit as af;
use essencoder_core::autofitcache;

use super::prep::{register_pid, run_prep_tool, Prep};
use super::vs_probe::{lsmas_index_file, vapoursynth_paths};
use super::{EssenCoderApp, WorkerEvent};

/// Per-run folder cleanup (also on early returns and cancellation).
struct TmpDirGuard(PathBuf);

impl Drop for TmpDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Everything a probe run needs, owned so the worker thread (and the
/// headless CLI) can build it independently of the GUI state.
pub(crate) struct AutofitReq {
    pub ffmpeg: PathBuf,
    pub vspipe: PathBuf,
    /// VapourSynth root (holds python312.dll - needed on PATH for vspipe).
    pub vs_root: PathBuf,
    /// `tools/vapoursynth/plugins/fft3dneocl.dll` (the updater's copy).
    pub fft3d_dll: PathBuf,
    /// `tools/vapoursynth/lib/site-packages/vapoursynth/plugins/vszip/`
    /// (the base `vszip.dll`): optional - without it the XPSNR ladder
    /// column is skipped and the pictures carry no dB numbers.
    pub vszip_dll: PathBuf,
    pub source: PathBuf,
    /// The app-managed LSMAS `.lwi` for this source (if stat-able).
    pub index: Option<PathBuf>,
    /// The user crop applied to the probe frames (matches the encode).
    pub crop: Option<(u32, u32, u32, u32)>,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_secs: f64,
    /// PQ/HLG source: the PNGs go through the bench's tonemap chain.
    pub hdr: bool,
    pub cache_dir: PathBuf,
    pub cancel: Arc<essencoder_runner::Cancel>,
    pub pids: Arc<Mutex<Vec<u32>>>,
}

/// Cache-feed signature: the crop geometry and the HDR path change the
/// measured PNGs; nothing else does (the candidates are fixed).
fn fit_signature(crop: Option<(u32, u32, u32, u32)>, hdr: bool) -> String {
    let crop = match crop {
        Some((l, t, r, b)) => format!("{l}-{t}-{r}-{b}"),
        None => "none".to_string(),
    };
    format!("autofit-v3;crop={crop};hdr={}", hdr as u8)
}

fn vspipe_command(exe: &Path, vs_root: &Path) -> Command {
    let mut cmd = Command::new(exe);
    // vspipe needs python312.dll from the VapourSynth root.
    let mut path_env = std::ffi::OsString::from(vs_root);
    path_env.push(";");
    path_env.push(std::env::var_os("PATH").unwrap_or_default());
    cmd.env("PATH", path_env);
    cmd
}

/// The pid bookkeeping for the streamed (pipe) children: register at
/// spawn (with the spawn-vs-click guard), forget when the child is reaped.
struct PidSlot<'a> {
    pids: &'a Mutex<Vec<u32>>,
    cancel: &'a essencoder_runner::Cancel,
}

impl PidSlot<'_> {
    fn register(&self, pid: u32) -> bool {
        register_pid(self.pids, self.cancel, pid, &|p| {
            essencoder_runner::kill_pid(p).is_ok()
        })
    }
    fn forget(&self, pid: u32) {
        if let Ok(mut v) = self.pids.lock() {
            v.retain(|p| *p != pid);
        }
    }
}

/// stderr tail of a failed child, first error-looking line onwards -
/// enough to tell "fft3dneocl not found" from "script syntax".
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines
        .iter()
        .rposition(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("error") || low.contains("traceback") || low.contains("failed")
        })
        .unwrap_or(0);
    let tail = lines[start..].join(" | ");
    const MAX: usize = 400;
    if tail.len() > MAX {
        format!("...{}", &tail[tail.len() - MAX..])
    } else {
        tail
    }
}

/// Which tool to blame when the probe PNG step produced nothing: the
/// ffmpeg tail when it said something, the vspipe tail otherwise (a
/// Python error there closes the pipe and ffmpeg stays quiet).
fn pipe_failure(ffmpeg_stderr: &[u8], vspipe_stderr: &[u8]) -> String {
    let ff = stderr_tail(ffmpeg_stderr);
    if ff.is_empty() {
        let vs = stderr_tail(vspipe_stderr);
        if vs.is_empty() {
            "both tools reported nothing".to_string()
        } else {
            vs
        }
    } else {
        ff
    }
}

/// One probe step (one frame for the PNG candidates, five for the detail
/// check) normally takes 1-3 s; the first PNG run may additionally build
/// the shared LSMAS index (minutes on a 4K film). Over a step's budget the
/// FFT3D plugin's OpenCL path has hung (the documented per-frame stall of
/// `docs/fft3dneocl-diagnostic.md`; measured 2026-12-13: vspipe frozen at
/// ~4 s CPU with the GPU at 0% - a dead wait inside the driver, not work).
/// A healthy step never comes near 45 s, so the budget trades a little
/// caution on slow machines for a stall blocking the UI for seconds, not
/// minutes; the caller retries twice on timeout (measured: the same step
/// takes ~2 s in a fresh process right after a 3-minute freeze).
const STEP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);
const FIRST_STEP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(900);

/// Poll a streamed child until it exits or `budget` runs out
/// (`None` = still alive, the caller must kill it). 50 ms polls: cheap
/// against a 3+ s step, and cancel/timeout still answer promptly.
fn wait_step(
    child: &mut essencoder_runner::StreamedChild,
    budget: std::time::Duration,
) -> Result<Option<std::process::ExitStatus>, String> {
    let start = std::time::Instant::now();
    loop {
        match child
            .try_wait()
            .map_err(|e| format!("waiting the child: {e}"))?
        {
            Some(status) => return Ok(Some(status)),
            None => {
                if start.elapsed() > budget {
                    return Ok(None);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

/// Drain a taken pipe on a helper thread (a full pipe freezes the child
/// that fills it - every stderr here must be read while the children run,
/// never "after the other one exits", which deadlocked an early draft on
/// a hung vspipe).
fn drain<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
        }
        buf
    })
}

/// One file-writing step: `vspipe -c y4m -e 0 <vpy> - | ffmpeg <args>`,
/// both children registered and CREATE_NO_WINDOW'd (StreamedChild);
/// `ffmpeg_args` must consume stdin and write `out` (PNG or PPM).
/// Returns the output file's byte size. Errors starting with
/// "timed out" are worth a retry.
fn run_frame_step(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    vpy: &Path,
    out: &Path,
    budget: std::time::Duration,
    ffmpeg_args: &[String],
) -> Result<u64, String> {
    let mut vs = vspipe_command(&req.vspipe, &req.vs_root);
    // `-e 0`: ffmpeg keeps only the window's first frame (-frames:v 1), so
    // vspipe must not render the rest of the slice. It used to stream all
    // five frames after ffmpeg was gone - four wasted FFT3D calls per step,
    // each a fresh roll of the dice against the plugin's sporadic driver
    // stall (measured 2026-12-13: a vspipe froze on exactly such an
    // unneeded frame and blocked the whole probe for 3 minutes).
    vs.args(["-c", "y4m", "-e", "0"]).arg(vpy).arg("-");
    let mut vs = essencoder_runner::StreamedChild::spawn(&mut vs)
        .map_err(|e| format!("starting vspipe: {e}"))?;
    let vs_pid = vs.pid();
    if slot.register(vs_pid) {
        let _ = vs.kill();
        slot.forget(vs_pid);
        return Err("cancelled".to_string());
    }
    let stdout = vs
        .take_stdout()
        .ok_or_else(|| "vspipe has no stdout pipe".to_string())?;
    let mut ff = Command::new(&req.ffmpeg);
    ff.args(ffmpeg_args);
    let mut ff = essencoder_runner::StreamedChild::spawn_with_stdin(&mut ff, Some(stdout))
        .map_err(|e| format!("starting ffmpeg: {e}"))?;
    let ff_pid = ff.pid();
    if slot.register(ff_pid) {
        let _ = ff.kill();
        let _ = vs.kill();
        slot.forget(vs_pid);
        slot.forget(ff_pid);
        return Err("cancelled".to_string());
    }
    let ff_err = drain(ff.take_stderr());
    let vs_err = drain(vs.take_stderr());
    let ff_status = match wait_step(&mut ff, budget).map_err(|e| format!("waiting ffmpeg: {e}"))? {
        Some(status) => status,
        None => {
            let _ = ff.kill();
            let _ = vs.kill();
            slot.forget(vs_pid);
            slot.forget(ff_pid);
            let _ = ff_err.join();
            let _ = vs_err.join();
            return Err(format!(
                "timed out: the probe frame {out:?} made vspipe or ffmpeg freeze \
                 (the FFT3D GPU plugin stalls - retry the analysis later if this repeats)"
            ));
        }
    };
    // ffmpeg is done; vspipe exits on its own (its stdout pipe is closed),
    // but on the same deadline in case the plugin froze it.
    if wait_step(&mut vs, STEP_TIMEOUT)?.is_none() {
        let _ = vs.kill();
    }
    let _ = vs.wait();
    slot.forget(vs_pid);
    slot.forget(ff_pid);
    let ff_err = ff_err.join().unwrap_or_default();
    let vs_err = vs_err.join().unwrap_or_default();
    if !ff_status.success() {
        return Err(format!(
            "ffmpeg failed on the probe frame ({})",
            pipe_failure(&ff_err, &vs_err)
        ));
    }
    std::fs::metadata(out).map(|m| m.len()).map_err(|_| {
        format!(
            "the probe picture was not written ({})",
            pipe_failure(&ff_err, &vs_err)
        )
    })
}

/// One gray step: `vspipe -c y4m -e 0 <vpy> - | ffmpeg -f rawvideo -`,
/// the frame's 8-bit pixels returned in memory (the sample region
/// picker's input - ffmpeg's stdout IS the picture, drained on a helper
/// thread like every other pipe). Plain decode, no FFT3D.
fn run_gray_step(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    vpy: &Path,
    budget: std::time::Duration,
) -> Result<Vec<u8>, String> {
    let mut vs = vspipe_command(&req.vspipe, &req.vs_root);
    vs.args(["-c", "y4m", "-e", "0"]).arg(vpy).arg("-");
    let mut vs = essencoder_runner::StreamedChild::spawn(&mut vs)
        .map_err(|e| format!("starting vspipe: {e}"))?;
    let vs_pid = vs.pid();
    if slot.register(vs_pid) {
        let _ = vs.kill();
        slot.forget(vs_pid);
        return Err("cancelled".to_string());
    }
    let stdout = vs
        .take_stdout()
        .ok_or_else(|| "vspipe has no stdout pipe".to_string())?;
    let mut ff = Command::new(&req.ffmpeg);
    ff.args(af::probe_gray_args(req.hdr));
    let mut ff = essencoder_runner::StreamedChild::spawn_with_stdin(&mut ff, Some(stdout))
        .map_err(|e| format!("starting ffmpeg: {e}"))?;
    let ff_pid = ff.pid();
    if slot.register(ff_pid) {
        let _ = ff.kill();
        let _ = vs.kill();
        slot.forget(vs_pid);
        slot.forget(ff_pid);
        return Err("cancelled".to_string());
    }
    let ff_bytes = drain(ff.take_stdout());
    let ff_err = drain(ff.take_stderr());
    let vs_err = drain(vs.take_stderr());
    let ff_status = match wait_step(&mut ff, budget).map_err(|e| format!("waiting ffmpeg: {e}"))? {
        Some(status) => status,
        None => {
            let _ = ff.kill();
            let _ = vs.kill();
            slot.forget(vs_pid);
            slot.forget(ff_pid);
            let _ = ff_err.join();
            let _ = ff_bytes.join();
            let _ = vs_err.join();
            return Err(format!(
                "timed out: the gray frame {vpy:?} froze (vspipe or ffmpeg)"
            ));
        }
    };
    if wait_step(&mut vs, STEP_TIMEOUT)?.is_none() {
        let _ = vs.kill();
    }
    let _ = vs.wait();
    slot.forget(vs_pid);
    slot.forget(ff_pid);
    let ff_err = ff_err.join().unwrap_or_default();
    let bytes = ff_bytes.join().unwrap_or_default();
    let vs_err = vs_err.join().unwrap_or_default();
    if !ff_status.success() {
        return Err(format!(
            "ffmpeg failed on the gray frame ({})",
            pipe_failure(&ff_err, &vs_err)
        ));
    }
    Ok(bytes)
}

/// One XPSNR step: `vspipe -j <json> <vpy>` (vs-zip frame props). `None`
/// (not an error) when vspipe ran but the property never appeared - that
/// rung's ladder column simply stays empty. Errors starting with
/// "timed out" are worth a retry.
fn run_qual_step(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    vpy: &Path,
    json: &Path,
) -> Result<Option<f64>, String> {
    let mut cmd = vspipe_command(&req.vspipe, &req.vs_root);
    cmd.args(["-j"]).arg(json).arg(vpy).arg("--");
    let mut vs = essencoder_runner::StreamedChild::spawn(&mut cmd)
        .map_err(|e| format!("starting vspipe: {e}"))?;
    let pid = vs.pid();
    if slot.register(pid) {
        let _ = vs.kill();
        slot.forget(pid);
        return Err("cancelled".to_string());
    }
    let err = drain(vs.take_stderr());
    let out = drain(vs.take_stdout());
    let status = match wait_step(&mut vs, STEP_TIMEOUT)? {
        Some(status) => status,
        None => {
            let _ = vs.kill();
            slot.forget(pid);
            let _ = err.join();
            let _ = out.join();
            return Err(format!(
                "timed out: vspipe froze on the detail check {vpy:?} \
                 (the FFT3D GPU plugin stalls)"
            ));
        }
    };
    slot.forget(pid);
    let err = err.join().unwrap_or_default();
    let _ = out.join();
    if !status.success() {
        return Err(format!("vspipe failed ({})", stderr_tail(&err)));
    }
    let text = std::fs::read_to_string(json).unwrap_or_default();
    Ok(af::parse_props_db_mean(&text, "XPSNR_Y"))
}

/// The finished probe: what was suggested, from where, on which frames,
/// and (when rendered) the 1:1 comparison pictures. The cache trio
/// (source / signature / cache_dir) travels along so the Denoise page
/// can store the user's strength pick on the cached fit.
#[derive(Debug, Clone)]
pub(crate) struct AutofitReport {
    pub decision: af::AutoFitDecision,
    /// True when the numbers came from `data/autofitcache` (instant).
    pub cached: bool,
    pub frames: Vec<u64>,
    pub samples: Option<AutofitSamples>,
    pub source: PathBuf,
    pub signature: String,
    pub cache_dir: PathBuf,
}

/// The 1:1 comparison pictures (the reference plus one per measured
/// ladder rung, in `info.kinds` order) as PPM files in the cache
/// folder, all present on disk.
#[derive(Debug, Clone)]
pub(crate) struct AutofitSamples {
    pub info: af::SampleInfo,
    pub paths: Vec<PathBuf>,
}

/// The 1:1 comparison pictures for the Denoise page (the user picks the
/// strength on SEEING it): one 480x270 window of one representative
/// frame, once per measured strength - the unfiltered reference plus
/// every ladder rung. Everything renders into the temp folder first and
/// lands in the cache dir only as a complete set (a fit's pictures never
/// half-exist). Any oddity ends without pictures: decoration must never
/// fail or poison a finished analysis.
#[allow(clippy::too_many_arguments)]
fn render_samples(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
    tmp: &Path,
    source: &Path,
    signature: &str,
    picks: &[u64],
    frames_cap: u64,
    total: usize,
    decision: &af::AutoFitDecision,
) -> Option<(af::SampleInfo, Vec<PathBuf>)> {
    // The bar is at 100 % by now: the label keeps moving, the fraction
    // stays pinned (done == total clamps).
    let step = |label: String| {
        send(WorkerEvent::AutofitProgress {
            done: total,
            total,
            label,
        })
    };
    let got = render_samples_work(
        req, slot, send, tmp, source, signature, picks, frames_cap, total, decision,
    );
    if got.is_none() {
        step(
            "comparison pictures skipped (the render failed - the verdict is unaffected)"
                .to_string(),
        );
    }
    got
}

#[allow(clippy::too_many_arguments)]
fn render_samples_work(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
    tmp: &Path,
    source: &Path,
    signature: &str,
    picks: &[u64],
    frames_cap: u64,
    total: usize,
    decision: &af::AutoFitDecision,
) -> Option<(af::SampleInfo, Vec<PathBuf>)> {
    let kinds = af::sample_kinds(decision)?;
    let frame = af::representative_frame(picks)?;
    let step = |label: String| {
        send(WorkerEvent::AutofitProgress {
            done: total,
            total,
            label,
        })
    };
    // The window coordinates refer to the USER-CROPPED frame (the probe
    // scripts crop before filtering, so that's what ffmpeg's crop sees).
    let (cl, ct, cr, cb) = req.crop.unwrap_or((0, 0, 0, 0));
    let (cw, ch) = (
        req.width.saturating_sub(cl + cr),
        req.height.saturating_sub(ct + cb),
    );
    if cw < af::SAMPLE_W || ch < af::SAMPLE_H {
        step(format!(
            "comparison pictures skipped (cropped frame {cw}x{ch} smaller than the window)"
        ));
        return None;
    }
    // Where to cut: one gray frame, the energy-maximising window.
    let vpy = tmp.join("af-samples-gray.vpy");
    std::fs::write(
        &vpy,
        af::probe_gray_vpy(source, req.index.as_deref(), frame, req.crop),
    )
    .ok()?;
    step(format!("comparison pictures: locating frame {frame}"));
    let mut gray = run_gray_step(req, slot, &vpy, STEP_TIMEOUT).ok()?;
    for _ in 1..=2 {
        if gray.len() as u64 != cw as u64 * ch as u64 {
            gray = run_gray_step(req, slot, &vpy, STEP_TIMEOUT).ok()?;
        } else {
            break;
        }
    }
    if gray.len() as u64 != cw as u64 * ch as u64 {
        return None; // a truncated frame is not a basis for choosing
    }
    let (x, y) = af::pick_grain_region(&gray, cw, ch, (af::SAMPLE_W, af::SAMPLE_H))?;
    let region = (x, y, af::SAMPLE_W, af::SAMPLE_H);
    // The pictures: the same window, once per kind ("" filter call =
    // the unfiltered reference, else one measured ladder rung).
    let mut paths = Vec::with_capacity(kinds.len());
    for (i, kind) in kinds.iter().enumerate() {
        if req.cancel.is_cancelled() {
            return None;
        }
        step(format!(
            "comparison picture {kind} ({} of {})",
            i + 1,
            kinds.len()
        ));
        let vpy = tmp.join(format!("af-samples-{kind}.vpy"));
        let end = (frame + 5).min(frames_cap);
        let call = af::sample_filter_call(kind).unwrap_or_default();
        std::fs::write(
            &vpy,
            af::probe_sample_vpy(source, req.index.as_deref(), frame, end, req.crop, &call),
        )
        .ok()?;
        let ppm = tmp.join(format!("af-samples-{kind}.ppm"));
        let args = af::probe_ppm_args(&ppm, req.hdr, region);
        let mut got = run_frame_step(req, slot, &vpy, &ppm, STEP_TIMEOUT, &args);
        for _ in 1..=2 {
            if !matches!(&got, Err(why) if why.starts_with("timed out")) {
                break;
            }
            got = run_frame_step(req, slot, &vpy, &ppm, STEP_TIMEOUT, &args);
        }
        got.ok()?;
        paths.push(autofitcache::sample_path(
            &req.cache_dir,
            source,
            signature,
            kind,
        ));
    }
    std::fs::create_dir_all(&req.cache_dir).ok()?;
    for (kind, dest) in kinds.iter().zip(paths.iter()) {
        std::fs::copy(tmp.join(format!("af-samples-{kind}.ppm")), dest).ok()?;
    }
    Some((
        af::SampleInfo {
            frame,
            region: [x, y, af::SAMPLE_W, af::SAMPLE_H],
            kinds,
        },
        paths,
    ))
}

/// One PNG candidate measured over all probe frames (sizes in bytes, one
/// per frame). The stall/retry policy is documented at STEP_TIMEOUT; the
/// first round may also build the shared LSMAS index (minutes on a 4K
/// film), hence the bigger budget while `*done` still sits at
/// `indexing_done` (the brightness phase's end).
#[allow(clippy::too_many_arguments)]
fn png_round(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
    tmp: &Path,
    source: &Path,
    picks: &[u64],
    frames_cap: u64,
    resize: (u32, u32),
    name: &str,
    call: &str,
    indexing_done: usize,
    done: &mut usize,
    total: usize,
) -> Result<Vec<u64>, String> {
    let mut sizes = Vec::with_capacity(picks.len());
    for &frame in picks {
        if req.cancel.is_cancelled() {
            return Err("cancelled".to_string());
        }
        send(WorkerEvent::AutofitProgress {
            done: *done,
            total,
            label: format!("test frame {frame} - candidate {name}"),
        });
        let vpy = tmp.join(format!("af-{frame}-{name}.vpy"));
        let end = (frame + 5).min(frames_cap);
        std::fs::write(
            &vpy,
            af::probe_png_vpy(
                source,
                req.index.as_deref(),
                frame,
                end,
                req.crop,
                resize,
                call,
            ),
        )
        .map_err(|e| format!("writing the probe script: {e}"))?;
        let png_path = tmp.join(format!("af-{frame}-{name}.png"));
        let budget = if *done == indexing_done {
            FIRST_STEP_TIMEOUT
        } else {
            STEP_TIMEOUT
        };
        // The documented OpenCL stall is per-process and per-moment: a
        // fresh vspipe gets through (measured: 3-minute freeze, then the
        // identical step in 2 s). Retry twice before failing the
        // analysis - no frame is skipped, a frozen step is redone.
        let ff_args = af::probe_png_args(&png_path, req.hdr);
        let mut size = run_frame_step(req, slot, &vpy, &png_path, budget, &ff_args);
        for attempt in 1..=2 {
            if !matches!(&size, Err(why) if why.starts_with("timed out")) {
                break;
            }
            send(WorkerEvent::AutofitProgress {
                done: *done,
                total,
                label: format!(
                    "frame {frame} ({name}): the GPU plugin froze - fresh attempt {attempt}/2"
                ),
            });
            size = run_frame_step(req, slot, &vpy, &png_path, STEP_TIMEOUT, &ff_args);
        }
        let size = size.map_err(|why| {
            if why.starts_with("timed out") {
                format!(
                    "{why} - the NVIDIA driver is stuck in the state described by \
                     docs/fft3dneocl-diagnostic.md: try again after the PC has idled \
                     a while, or reboot"
                )
            } else {
                why
            }
        })?;
        sizes.push(size);
        *done += 1;
    }
    Ok(sizes)
}

/// One XPSNR (filtered vs unfiltered, dB) round over all probe frames.
/// A metric hiccup on one frame is not dropped hard: the score list
/// simply stays shorter and `decide` averages what it got. Only a
/// cancellation errors out.
#[allow(clippy::too_many_arguments)]
fn qual_round(
    req: &AutofitReq,
    slot: &PidSlot<'_>,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
    tmp: &Path,
    source: &Path,
    picks: &[u64],
    frames_cap: u64,
    name: &str,
    call: &str,
    sigma: f64,
    done: &mut usize,
    total: usize,
) -> Result<Vec<f64>, String> {
    let mut out = Vec::new();
    for &frame in picks {
        if req.cancel.is_cancelled() {
            return Err("cancelled".to_string());
        }
        send(WorkerEvent::AutofitProgress {
            done: *done,
            total,
            label: format!("XPSNR check on frame {frame} (sigma {sigma:.0})"),
        });
        let vpy = tmp.join(format!("af-{frame}-{name}-q.vpy"));
        let end = (frame + 5).min(frames_cap);
        std::fs::write(
            &vpy,
            af::probe_qual_vpy(source, req.index.as_deref(), frame, end, req.crop, call),
        )
        .map_err(|e| format!("writing the probe script: {e}"))?;
        let json = tmp.join(format!("af-{frame}-{name}-q.json"));
        let _ = std::fs::remove_file(&json);
        // Same stall/retry logic as the PNG candidates (twice).
        let mut got = run_qual_step(req, slot, &vpy, &json);
        for _ in 1..=2 {
            if !matches!(&got, Err(why) if why.starts_with("timed out")) {
                break;
            }
            got = run_qual_step(req, slot, &vpy, &json);
        }
        match got {
            Ok(Some(v)) => out.push(v),
            // A metric hiccup is not fatal: decide() degrades
            // safely when the detail numbers are missing.
            Ok(None) => {}
            Err(why) if why == "cancelled" => return Err(why),
            Err(_) => {}
        }
        *done += 1;
    }
    Ok(out)
}

/// Runs the whole probe synchronously; progress and the final verdict go
/// through `send` (`AutofitProgress` / `AutofitDone`). Returns the report
/// too so the headless CLI needs no channel.
pub(crate) fn run(
    req: &AutofitReq,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
) -> Result<AutofitReport, String> {
    if !req.vspipe.is_file() {
        return Err("VapourSynth (vspipe) is not installed - see the Denoise page header".into());
    }
    if !req.fft3d_dll.is_file() {
        return Err("FFT3dNeoCL (the FFT3D plugin) is not installed - use the Tools page".into());
    }
    // Never two builders on one `.lwi`: wait out the Video page's
    // pre-warm of this source before the probe's own `vspipe` steps.
    if !super::index_prewarm::wait_for_prewarm(&req.source, &req.cancel, |_| {}) {
        return Err("cancelled".to_string());
    }
    let slot = PidSlot {
        pids: &req.pids,
        cancel: &req.cancel,
    };
    let prep = Prep {
        cancel: &req.cancel,
        pids: &req.pids,
        // The Denoise page probe is not an encode job: its commands stay out
        // of the Encode page's history (the probe reports on its own bar).
        report: None,
        progress: None,
    };
    let ffmpeg = req.ffmpeg.as_path();
    let vspipe = req.vspipe.as_path();
    let fft3d = req.fft3d_dll.as_path();
    // Absolute source path: the ffmpeg steps run with the temp folder as
    // working directory (the filter graph cannot take a Windows path), and
    // the cache keys must be identical however the CLI was typed.
    let source = std::path::absolute(&req.source).unwrap_or_else(|_| req.source.clone());
    // Only stamp tools that exist: a missing vs-zip must not poison the
    // cache once it gets installed (and vice versa).
    let mut tools: Vec<&Path> = vec![ffmpeg, vspipe, fft3d];
    if req.vszip_dll.is_file() {
        tools.push(req.vszip_dll.as_path());
    }
    let sig = fit_signature(req.crop, req.hdr);
    // 0. The cache answers instantly - and a "clean film, skip the
    //    filter" verdict IS the analysis result, so it is cached too.
    if let Some(fit) = autofitcache::lookup(&req.cache_dir, &source, &tools, &sig) {
        // The pictures belong to the entry: serve them while the files
        // are there (a hand-cleaned folder simply means no pictures).
        let samples = fit.samples.as_ref().and_then(|info| {
            let paths: Vec<PathBuf> = info
                .kinds
                .iter()
                .map(|kind| autofitcache::sample_path(&req.cache_dir, &source, &sig, kind))
                .collect();
            (!paths.is_empty() && paths.iter().all(|p| p.is_file())).then(|| AutofitSamples {
                info: info.clone(),
                paths,
            })
        });
        let report = AutofitReport {
            decision: fit.decision,
            cached: true,
            frames: fit.measurements.frames,
            samples,
            source: source.clone(),
            signature: sig.clone(),
            cache_dir: req.cache_dir.clone(),
        };
        send(WorkerEvent::AutofitDone(Ok(report.clone())));
        return Ok(report);
    }
    if req.cancel.is_cancelled() {
        return Err("cancelled".to_string());
    }

    let tmp =
        essencoder_tools::paths::data_dir().join(format!("autofit-tmp-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("creating {}: {e}", tmp.display()))?;
    // Swept crashed runs: a killed process cannot run its folder cleanup,
    // so any `autofit-tmp-<pid>` whose process no longer exists goes.
    if let Ok(entries) = std::fs::read_dir(essencoder_tools::paths::data_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let Some(pid) = name
                .strip_prefix("autofit-tmp-")
                .and_then(|p| p.parse::<u32>().ok())
            else {
                continue;
            };
            if pid != std::process::id() && !essencoder_runner::pid_alive(pid) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    let _guard = TmpDirGuard(tmp.clone());

    // 1. Brightness over the film: a few short signalstats windows
    //    (whole-movie decode costs minutes at 4K - the windows sample
    //    the range in about 50 s; see autofit's module header).
    let windows = af::brightness_windows(req.duration_secs, 6, 8.0);
    if windows.is_empty() {
        return Err("the source reports no duration - cannot probe brightness".to_string());
    }
    if !req.fps.is_finite() || req.fps <= 0.0 {
        return Err("the source reports no frame rate - cannot probe brightness".to_string());
    }
    let fps = req.fps;
    // The probe windows need whole-film frame numbers; the signalstats
    // dump counts from 0 per window, so each window's frames are shifted
    // by its start position (a few-ms rounding error never moves a pick
    // out of its scene).
    let frames_cap = ((req.duration_secs * fps).round() as u64).max(5);
    let mut samples: Vec<af::FrameLuma> = Vec::new();
    for (i, at) in windows.iter().enumerate() {
        send(WorkerEvent::AutofitProgress {
            done: i,
            total: windows.len(),
            label: format!("sampling brightness ({} of {})", i + 1, windows.len()),
        });
        let meta_name = format!("luma-{i}.txt");
        let mut cmd = Command::new(ffmpeg);
        cmd.args(af::signalstats_args(&source, *at, 8.0, &meta_name))
            // ffmpeg's filter syntax cannot take a Windows path: run the
            // dump from the temp folder with a bare file name.
            .current_dir(&tmp);
        let out = run_prep_tool(&mut cmd, "auto-fit probe (ffmpeg signalstats)", &prep)
            .map_err(|e| format!("starting ffmpeg: {e}"))?
            .ok_or_else(|| "cancelled".to_string())?;
        if !out.status.success() {
            return Err(format!(
                "ffmpeg signalstats failed ({})",
                stderr_tail(&out.stderr)
            ));
        }
        let text = std::fs::read_to_string(tmp.join(&meta_name)).unwrap_or_default();
        let shift = (at * fps).round() as i64;
        samples.extend(
            af::parse_signalstats(&text)
                .into_iter()
                .map(|s| af::FrameLuma {
                    frame: (shift + s.frame as i64).clamp(0, frames_cap.saturating_sub(5) as i64)
                        as u64,
                    luma: s.luma,
                }),
        );
    }
    let picks = af::pick_quintile_frames(&samples, 60);
    if picks.is_empty() {
        return Err("brightness sampling found no usable frame".to_string());
    }

    // 2. The PNG candidates: unfiltered, the grain-meter filter (full
    //    plane, plugin defaults), and the luma-only ladder. Rungs 2..5
    //    are always measured: the Denoise page renders one 1:1 picture
    //    per rung and the user picks on SEEING it, so every strength
    //    worth offering needs its size column. The top rung (sigma 6)
    //    joins on films the grain meter marks VERY noisy
    //    (>= NOISY_EXTEND_PCT), where a strong denoise is worth offering.
    let probe_call = af::fft3d_probe_call(2.0, 3, false);
    let y2_call = af::fft3d_probe_call(2.0, 5, true);
    let y3_call = af::fft3d_probe_call(3.0, 5, true);
    let y4_call = af::fft3d_probe_call(4.0, 5, true);
    let y5_call = af::fft3d_probe_call(5.0, 5, true);
    let y6_call = af::fft3d_probe_call(6.0, 5, true);
    let base_candidates: [(&str, &str); 6] = [
        ("off", ""),
        ("probe", &probe_call),
        ("y2", &y2_call),
        ("y3", &y3_call),
        ("y4", &y4_call),
        ("y5", &y5_call),
    ];
    let resize = af::probe_resize_target(req.width, req.height);
    let can_score = req.vszip_dll.is_file();
    // Worst case on the bar: the sigma-6 PNG round and its XPSNR round
    // count even when the grain meter later skips them (the skip then
    // advances the bar in one honest labelled step instead of lying by
    // omission).
    let png_runs = picks.len() * (base_candidates.len() + 1);
    let qual_runs = if can_score { picks.len() * 5 } else { 0 };
    let total = windows.len() + png_runs + qual_runs;
    let mut png = std::collections::BTreeMap::<&str, Vec<u64>>::new();
    let mut done = windows.len();
    for (name, call) in base_candidates {
        let sizes = png_round(
            req,
            &slot,
            send,
            &tmp,
            &source,
            &picks,
            frames_cap,
            resize,
            name,
            call,
            windows.len(),
            &mut done,
            total,
        )?;
        png.insert(name, sizes);
    }
    // The grain meter just became known (off vs probe): only very noisy
    // films get the top rung measured - and offered on the pictures.
    let grain = af::png_shrink_pct(
        png.get("off").map(Vec::as_slice).unwrap_or_default(),
        png.get("probe").map(Vec::as_slice).unwrap_or_default(),
    );
    let extend = grain.is_some_and(|g| g >= af::NOISY_EXTEND_PCT);
    if extend {
        let sizes = png_round(
            req,
            &slot,
            send,
            &tmp,
            &source,
            &picks,
            frames_cap,
            resize,
            "y6",
            &y6_call,
            windows.len(),
            &mut done,
            total,
        )?;
        png.insert("y6", sizes);
    } else {
        done += picks.len() * (1 + usize::from(can_score)); // the skipped sigma-6 PNG + XPSNR rounds
        send(WorkerEvent::AutofitProgress {
            done,
            total,
            label: format!(
                "sigma 6 not measured: {:.1}% of grain, under the {:.0}% very-noisy limit",
                grain.unwrap_or_default(),
                af::NOISY_EXTEND_PCT
            ),
        });
    }

    // 3. The XPSNR ladder column (vs-zip, filtered vs unfiltered, one
    //    run per measured rung). Descriptive only since the verdict bench
    //    (autofit's module header), but a useful read-out next to the
    //    pictures; optional - without vs-zip the ladder just has no dB.
    let mut xpsnr = std::collections::BTreeMap::<&str, Vec<f64>>::new();
    if can_score {
        for (name, call, sigma) in [
            ("y2", &y2_call, 2.0),
            ("y3", &y3_call, 3.0),
            ("y4", &y4_call, 4.0),
            ("y5", &y5_call, 5.0),
            ("y6", &y6_call, 6.0),
        ] {
            if name == "y6" && !extend {
                continue;
            }
            xpsnr.insert(
                name,
                qual_round(
                    req, &slot, send, &tmp, &source, &picks, frames_cap, name, call, sigma,
                    &mut done, total,
                )?,
            );
        }
    }

    // 4. Suggest, cache, report.
    let m = af::ProbeMeasurements {
        frames: picks.clone(),
        png_off: png.remove("off").unwrap_or_default(),
        png_probe: png.remove("probe").unwrap_or_default(),
        png_y2: png.remove("y2").unwrap_or_default(),
        png_y3: png.remove("y3").unwrap_or_default(),
        png_y4: png.remove("y4").unwrap_or_default(),
        png_y5: png.remove("y5").unwrap_or_default(),
        png_y6: png.remove("y6").unwrap_or_default(),
        xpsnr_y2: xpsnr.remove("y2").unwrap_or_default(),
        xpsnr_y3: xpsnr.remove("y3").unwrap_or_default(),
        xpsnr_y4: xpsnr.remove("y4").unwrap_or_default(),
        xpsnr_y5: xpsnr.remove("y5").unwrap_or_default(),
        xpsnr_y6: xpsnr.remove("y6").unwrap_or_default(),
    };
    let decision = af::decide(&m);
    // 4b. The 1:1 comparison pictures (cached with the fit): the reference
    //     plus one per measured rung. Optional by design - every failure
    //     path just ends without them.
    let samples = render_samples(
        req, &slot, send, &tmp, &source, &sig, &picks, frames_cap, total, &decision,
    );
    if req.cancel.is_cancelled() {
        return Err("cancelled".to_string());
    }
    if autofitcache::store(
        &req.cache_dir,
        &source,
        &tools,
        &sig,
        &autofitcache::Fit {
            measurements: m,
            decision: decision.clone(),
            samples: samples.as_ref().map(|(info, _)| info.clone()),
        },
    )
    .is_err()
    {
        // Cache trouble never blocks the verdict: the probe just costs
        // the same minutes again next time.
    }
    let report = AutofitReport {
        decision,
        cached: false,
        frames: picks,
        samples: samples.map(|(info, paths)| AutofitSamples { info, paths }),
        source: source.clone(),
        signature: sig.clone(),
        cache_dir: req.cache_dir.clone(),
    };
    send(WorkerEvent::AutofitDone(Ok(report.clone())));
    Ok(report)
}

/// UI state of the Denoise page's Auto section. The pid slot is the
/// analysis' own (never shared with the encode worker).
#[derive(Default)]
pub(crate) struct AutofitState {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub label: String,
    pub report: Option<AutofitReport>,
    pub error: Option<String>,
    pub cancel: Arc<essencoder_runner::Cancel>,
    pub pids: Arc<Mutex<Vec<u32>>>,
    /// The report's comparison pictures, loaded as textures (keyed by
    /// the entry's reference picture, see `load_autofit_sample_tex`).
    pub sample_tex: Option<AutofitSampleTex>,
    pub sample_key: Option<std::path::PathBuf>,
    /// Which comparison picture the single frame shows (index into the
    /// report's `samples.info.kinds`: 0 = reference, then one per
    /// measured rung). The buttons on the page flip this so the SAME
    /// window can be compared in place.
    pub sample_sel: usize,
}

/// The comparison textures, one per picture (same order as
/// `AutofitSamples::paths`) - any may be missing (e.g. an entry whose
/// pictures were deleted by hand).
#[derive(Default)]
pub(crate) struct AutofitSampleTex {
    pub pics: Vec<Option<egui::TextureHandle>>,
}

impl AutofitState {
    /// Fraction done for the bar (0..=1; 0.05 floor so a starting run
    /// already shows movement).
    pub(crate) fn fraction(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (self.done as f32 / self.total as f32).clamp(0.02, 1.0)
    }
}

impl EssenCoderApp {
    /// Load a report's comparison PPMs into textures (Denoise page).
    /// Missing or broken files simply leave that picture out; the key is
    /// recorded even on a full failure so a vanished folder does not get
    /// re-read every frame.
    pub(super) fn load_autofit_sample_tex(
        &mut self,
        ctx: &egui::Context,
        samples: &AutofitSamples,
    ) {
        let pics = samples
            .paths
            .iter()
            .map(|path| {
                std::fs::read(path)
                    .ok()
                    .and_then(|bytes| essencoder_core::crop::parse_ppm(&bytes))
                    .map(|f| {
                        let image = egui::ColorImage::from_rgb(
                            [f.width as usize, f.height as usize],
                            &f.rgb,
                        );
                        ctx.load_texture(
                            "essencoder-autofit-sample",
                            image,
                            egui::TextureOptions::NEAREST,
                        )
                    })
            })
            .collect();
        self.encode.autofit.sample_tex = Some(AutofitSampleTex { pics });
        self.encode.autofit.sample_key = Some(samples.paths[0].clone());
        // Open on the remembered pick (the reference when never picked):
        // the cached decision travels in the report this entry belongs to.
        let sel = self
            .encode
            .autofit
            .report
            .as_ref()
            .and_then(|r| r.decision.chosen)
            .map_or(0, |sigma| {
                let want = if sigma <= 0.0 {
                    "off".to_string()
                } else {
                    format!("s{sigma:.0}")
                };
                samples
                    .info
                    .kinds
                    .iter()
                    .position(|k| *k == want)
                    .unwrap_or(0)
            });
        self.encode.autofit.sample_sel = sel;
    }

    /// Launch the auto FFT3D probe on a worker thread (Denoise page
    /// button). Every tool path is captured now, so the thread touches
    /// no GUI state; the verdict arrives as `WorkerEvent::AutofitDone`.
    pub(super) fn start_autofit(&mut self, ctx: &egui::Context) {
        let st = &mut self.encode.autofit;
        if st.running {
            return;
        }
        let Some(source) = self.encode.source.clone() else {
            st.error = Some("open a video first".to_string());
            return;
        };
        let Some(info) = self.encode.info.clone() else {
            st.error = Some("open a video first".to_string());
            return;
        };
        let Some(ffmpeg) = essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffmpeg.exe",
        ) else {
            st.error = Some("ffmpeg not installed - use the Tools page".to_string());
            return;
        };
        let Some((vspipe, vs_root)) = vapoursynth_paths() else {
            st.error = Some(
                "VapourSynth not found - run scripts\\install-vapoursynth.ps1 once".to_string(),
            );
            return;
        };
        let tools_dir = essencoder_tools::paths::tools_dir();
        let Some(fft3d_dll) =
            essencoder_tools::binary_path(&self.manifest, &tools_dir, "fft3dneocl", "")
        else {
            st.error = Some(
                "FFT3dNeoCL is not installed - install it on the Tools page first".to_string(),
            );
            return;
        };
        // vs-zip (the XPSNR ladder column) is optional: the plugins
        // folder of the bundled VapourSynth carries it as
        // plugins/vszip/vszip.dll; without it the ladder has no dB
        // numbers, which changes nothing else (descriptive column).
        let vszip_dll = vs_root
            .join("lib")
            .join("site-packages")
            .join("vapoursynth")
            .join("plugins")
            .join("vszip")
            .join("vszip.dll");
        let crop = self.encode.settings.filters.crop;
        let st = &mut self.encode.autofit;
        st.running = true;
        st.done = 0;
        st.total = 0;
        st.label = "starting...".to_string();
        st.error = None;
        st.report = None;
        st.sample_tex = None;
        st.sample_key = None;
        st.sample_sel = 0;
        st.cancel = Arc::new(essencoder_runner::Cancel::new());
        let req = AutofitReq {
            ffmpeg,
            vspipe,
            vs_root,
            fft3d_dll,
            vszip_dll,
            index: lsmas_index_file(&source),
            crop: crop
                .is_active()
                .then_some((crop.left, crop.top, crop.right, crop.bottom)),
            source,
            width: info.width,
            height: info.height,
            fps: info.fps,
            duration_secs: info.duration_secs,
            hdr: info.hdr.hdr10 || info.hdr.hlg,
            cache_dir: essencoder_core::caches::CacheKind::AutoFit
                .dir(&essencoder_tools::paths::data_dir()),
            cancel: st.cancel.clone(),
            pids: st.pids.clone(),
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let send = |ev: WorkerEvent| {
                tx.send(ev).ok();
                ctx.request_repaint();
            };
            let result = run(&req, &send);
            // `run` already sent Ok; only its error path needs reporting.
            if let Err(why) = result {
                send(WorkerEvent::AutofitDone(Err(why)));
            }
        });
    }

    /// Cancel the running analysis: raise the flag (wakes the kernel
    /// waits) and kill every registered child.
    pub(super) fn cancel_autofit(&mut self) {
        let st = &self.encode.autofit;
        st.cancel.signal();
        let pids: Vec<u32> = {
            match st.pids.lock() {
                Ok(mut v) => std::mem::take(&mut *v),
                Err(_) => Vec::new(),
            }
        };
        for pid in pids {
            let _ = essencoder_runner::kill_pid(pid);
        }
    }

    pub(super) fn handle_autofit_progress(&mut self, done: usize, total: usize, label: String) {
        let st = &mut self.encode.autofit;
        st.done = done;
        st.total = total;
        st.label = label;
    }

    pub(super) fn handle_autofit_done(&mut self, result: Result<AutofitReport, String>) {
        let st = &mut self.encode.autofit;
        st.running = false;
        st.label.clear();
        match result {
            Ok(report) => {
                st.done = st.total;
                st.error = None;
                st.report = Some(report);
            }
            Err(why) => {
                st.report = None;
                st.error = Some(why);
            }
        }
    }
}
