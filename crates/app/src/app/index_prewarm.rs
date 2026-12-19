//! Source-index pre-warm: build the shared LSMAS `.lwi` in the background
//! the moment a film is opened (Video page), so the first encode starts
//! straight at full speed instead of spending minutes indexing first.
//!
//! The index is the one file every pipeline run shares (item 21):
//! `vs_probe::lsmas_index_file` names it from the source's path + size +
//! mtime, so whoever needs it next simply finds it. **Never two builders
//! on one `.lwi`** - the encode preflight and the Auto-Boost
//! `index_prime` call [`wait_for_prewarm`] before their own `vspipe
//! --info`, and a source switch or app exit kills a running pre-warm
//! (children die with the process through the job guard).
//!
//! Measured with the bundled R82 (`Test-samples\bench\prewarm-probe`,
//! killed mid-build at 5/20/50 %): the next read of a partial `.lwi`
//! prints "Unexpected end of file while reading index entry." and LSMAS
//! rebuilds - a half index is never silently trusted. The pre-warm still
//! deletes its partial file on any interruption: nothing ambiguous stays
//! on disk and the next prime does not waste the failed read.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use eframe::egui;
use essencoder_runner::Cancel;

use super::WorkerEvent;

/// A poisoned mutex (a panicking pre-warm thread) must never take the UI
/// down with it: every access here recovers the inner value.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the child last reported, read by the Video page row and by the
/// wait of a prime.
#[derive(Default)]
struct Live {
    child_pid: Option<u32>,
    percent: u8,
    fps: f64,
    last_line: Option<Instant>,
    prev_pct: Option<(u8, Instant)>,
    finished: Option<Result<u64, String>>,
}

/// One pre-warm: its identity (source + index paths), its cancel flag,
/// and the live progress the UI reads.
pub(crate) struct PrewarmSlot {
    source: PathBuf,
    index_path: PathBuf,
    frame_total: Option<u64>,
    started: Instant,
    cancel: Cancel,
    timed_out: AtomicBool,
    live: Mutex<Live>,
    done: AtomicBool,
}

impl PrewarmSlot {
    fn new(source: PathBuf, index_path: PathBuf, frame_total: Option<u64>) -> Self {
        PrewarmSlot {
            source,
            index_path,
            frame_total,
            started: Instant::now(),
            cancel: Cancel::new(),
            timed_out: AtomicBool::new(false),
            live: Mutex::new(Live::default()),
            done: AtomicBool::new(false),
        }
    }

    pub(crate) fn source(&self) -> &Path {
        &self.source
    }

    pub(crate) fn done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    pub(crate) fn request_cancel(&self) {
        self.cancel.signal();
    }

    /// Snapshot for the Video page row.
    pub(crate) fn row(&self) -> PrewarmRow {
        let live = lock(&self.live);
        let frames_done = self.frame_total.map(|t| t * u64::from(live.percent) / 100);
        let eta_secs = match (self.frame_total, live.fps) {
            (Some(total), fps) if fps > 0.5 => {
                let left = total.saturating_sub(total * u64::from(live.percent) / 100) as f64;
                Some(left / fps)
            }
            _ => None,
        };
        PrewarmRow {
            percent: live.percent,
            fps: live.fps,
            frames_done,
            frames_total: self.frame_total,
            eta_secs,
            finished: live.finished.clone(),
        }
    }

    /// Block until this pre-warm ends. `false` means the caller's own
    /// cancel was raised meanwhile: this pre-warm is cancelled too (the
    /// runner kills its child through the cancel event), so the caller
    /// must abort as well - never proceed to a second builder on a file
    /// another process is still writing.
    fn wait_until_done(&self, cancel: &Cancel) -> bool {
        while !self.done() {
            if cancel.is_cancelled() {
                self.request_cancel();
                // Give the runner a moment to reap the child it was told
                // to kill before the backstop kill by pid.
                for _ in 0..40 {
                    if self.done() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if let Some(pid) = lock(&self.live).child_pid {
                    let _ = essencoder_runner::kill_pid(pid);
                }
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    }
}

/// Everything the Video page row shows for one slot.
pub(crate) struct PrewarmRow {
    pub percent: u8,
    pub fps: f64,
    pub frames_done: Option<u64>,
    pub frames_total: Option<u64>,
    pub eta_secs: Option<f64>,
    pub finished: Option<Result<u64, String>>,
}

/// The slot the app currently owns: the Video page reads it every frame,
/// the prime sites wait on it. In-process only: two EssenCoder
/// instances on one `.lwi` fall back to LSMAS's own rebuild-on-damage
/// behavior (measured), the same as before the pre-warm existed.
static REGISTRY: OnceLock<Mutex<Option<Arc<PrewarmSlot>>>> = OnceLock::new();

fn registry() -> &'static Mutex<Option<Arc<PrewarmSlot>>> {
    REGISTRY.get_or_init(Default::default)
}

/// The current slot (running or finished), if any.
pub(crate) fn active_slot() -> Option<Arc<PrewarmSlot>> {
    lock(registry()).clone()
}

/// Drop (and kill, if still running) the current pre-warm: source switch
/// or shutdown. Its thread keeps its own `Arc` and cleans up as usual.
pub(crate) fn stop_current() {
    if let Some(old) = lock(registry()).take() {
        old.request_cancel();
    }
}

/// Before a `vspipe --info` prime: if a pre-warm of **this exact source**
/// is still running, wait for it instead of racing it on the same
/// `.lwi`. Returns `false` when the job's cancel was raised - the caller
/// must treat that as a cancelled job.
pub(crate) fn wait_for_prewarm(
    source: &Path,
    cancel: &Cancel,
    mut note: impl FnMut(String),
) -> bool {
    let Some(slot) = active_slot() else {
        return true;
    };
    if slot.done() || slot.source() != source {
        return true;
    }
    note("waiting for the source index to finish building in the background...".to_string());
    slot.wait_until_done(cancel)
}

/// Start a pre-warm when worthwhile: the source is a real file (not a
/// `.vpy`, where LSMAS is not in the chain at all), VapourSynth is
/// installed, and no index exists yet. Silent no-op otherwise.
pub(crate) fn start_for_source(
    source: PathBuf,
    frame_total: Option<u64>,
    tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    let is_vpy = source
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("vpy") || e.eq_ignore_ascii_case("py"));
    if is_vpy {
        return;
    }
    let (Some((vspipe, vs_root)), Some(index_path)) =
        (super::vapoursynth_paths(), super::lsmas_index_file(&source))
    else {
        return;
    };
    if index_path.exists() {
        return;
    }
    start(
        source,
        index_path,
        frame_total,
        vspipe,
        vs_root,
        tx.clone(),
        ctx.clone(),
    );
}

fn start(
    source: PathBuf,
    index_path: PathBuf,
    frame_total: Option<u64>,
    vspipe: PathBuf,
    vs_root: PathBuf,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    let slot = Arc::new(PrewarmSlot::new(source, index_path, frame_total));
    if let Some(old) = lock(registry()).replace(slot.clone()) {
        if !old.done() {
            old.request_cancel();
        }
    }
    let watched = slot.clone();
    std::thread::spawn(move || monitor(watched));
    std::thread::spawn(move || {
        let result = run(&slot, &vspipe, &vs_root, &tx, &ctx);
        let secs = slot.started.elapsed().as_secs_f64();
        let text = match &result {
            Ok(frames) => {
                let mut t = format!("source index: ready ({frames} frames, {secs:.0} s)");
                if let Some(want) = slot.frame_total.filter(|w| *w != *frames) {
                    t.push_str(&format!(" - the probe counted {want} frames"));
                }
                t
            }
            Err(why) => format!("source index: {why}"),
        };
        lock(&slot.live).finished = Some(result);
        slot.done.store(true, Ordering::Release);
        tx.send(WorkerEvent::Info(text)).ok();
        ctx.request_repaint();
    });
}

/// The watchdog: a child that stops reporting while still alive (the
/// studied OpenCL stall can freeze a vspipe forever) must not hold the
/// slot - and later the encode's wait - indefinitely.
fn monitor(slot: Arc<PrewarmSlot>) {
    while !slot.done() {
        std::thread::sleep(Duration::from_millis(2000));
        if slot.done() {
            return;
        }
        let now = Instant::now();
        let silent_for = lock(&slot.live)
            .last_line
            .map(|t| now.duration_since(t))
            .unwrap_or_else(|| now.duration_since(slot.started));
        let over_time = now.duration_since(slot.started) > Duration::from_secs(6 * 3600);
        if silent_for > Duration::from_secs(180) || over_time {
            slot.timed_out.store(true, Ordering::Relaxed);
            slot.request_cancel();
            return;
        }
    }
}

/// The whole pre-warm, synchronously (the thread body, and the
/// `--index-prewarm` headless mode): render the raw-source script, run
/// `vspipe --info` under the cancel + progress machinery, parse the
/// report, clean up. The `.vpy` is a throwaway and always removed.
fn run(
    slot: &Arc<PrewarmSlot>,
    vspipe: &Path,
    vs_root: &Path,
    tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) -> Result<u64, String> {
    if !vspipe.is_file() {
        return Err("vspipe is not installed".to_string());
    }
    if slot.cancel.is_cancelled() {
        return Err("cancelled".to_string());
    }
    // Raw source + the shared index, no filter at all (the scene-cut feed
    // shape): `--info` then evaluates nothing but the index build.
    let vpy_dir = essencoder_tools::paths::data_dir().join("prewarm");
    let stem = slot
        .index_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("index");
    let vpy = vpy_dir.join(format!("{stem}.vpy"));
    let script = essencoder_core::filters::render_scd_vpy(&slot.source, Some(&slot.index_path));
    if let Err(err) = std::fs::create_dir_all(&vpy_dir).map_err(|e| e.to_string()) {
        return Err(format!("create {}: {err}", vpy_dir.display()));
    }
    if let Err(err) = std::fs::write(&vpy, script).map_err(|e| e.to_string()) {
        return Err(format!("write {}: {err}", vpy.display()));
    }
    let result = run_info(slot, vspipe, vs_root, &vpy, tx, ctx);
    let _ = std::fs::remove_file(&vpy);
    result
}

fn run_info(
    slot: &Arc<PrewarmSlot>,
    vspipe: &Path,
    vs_root: &Path,
    vpy: &Path,
    tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) -> Result<u64, String> {
    let mut cmd = Command::new(vspipe);
    let plugins = vs_root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth");
    let mut path_env = std::ffi::OsString::from(&plugins);
    path_env.push(";");
    path_env.push(std::env::var_os("PATH").unwrap_or_default());
    cmd.current_dir(vs_root)
        .env("VSPackages", &plugins)
        .env("PATH", path_env)
        .arg("--info")
        .arg(vpy);
    // LSMAS prints `Creating lwi index file N%` on stderr (item 11): the
    // row gets a real percent, an fps between percent steps, and an ETA.
    let total = slot.frame_total;
    let line_slot = slot.clone();
    let line_tx = tx.clone();
    let line_ctx = ctx.clone();
    let on_line = move |line: String| {
        {
            let mut live = lock(&line_slot.live);
            live.last_line = Some(Instant::now());
        }
        if let Some(pct) = essencoder_core::filters::lsmas_index_percent(&line) {
            let now = Instant::now();
            {
                let mut live = lock(&line_slot.live);
                live.percent = pct;
                if let Some(t) = total {
                    if let Some((pp, pt)) = live.prev_pct {
                        let dt = now.duration_since(pt).as_secs_f64();
                        if pct > pp && dt > 0.5 {
                            let inst = (u64::from(pct - pp) as f64 * t as f64 / 100.0) / dt;
                            live.fps = if live.fps > 0.0 {
                                live.fps * 0.6 + inst * 0.4
                            } else {
                                inst
                            };
                        }
                    }
                }
                live.prev_pct = Some((pct, now));
            }
            let _ = line_tx.try_send(WorkerEvent::PrewarmProgress);
            line_ctx.request_repaint();
        }
    };
    let out = essencoder_runner::run_capture_cancellable_lines(
        &mut cmd,
        &slot.cancel,
        |pid| {
            lock(&slot.live).child_pid = Some(pid);
            // Background helper: never steal CPU from an encode running
            // beside it (the grain pass does the same, item 8).
            essencoder_runner::set_below_normal_priority_pid(pid);
            // Spawn-vs-click guard (register_pid's rule): a cancel that
            // landed between the spawn and this line must kill the child.
            if slot.cancel.is_cancelled() {
                let _ = essencoder_runner::kill_pid(pid);
                return true;
            }
            false
        },
        on_line,
    )
    .map_err(|e| format!("vspipe --info: {e}"))?;
    match out {
        None => {
            cleanup_partial(slot);
            Err(if slot.timed_out.load(Ordering::Relaxed) {
                "the indexer stopped reporting (gave up)".to_string()
            } else {
                "cancelled".to_string()
            })
        }
        Some(o) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            parse_frames(&stdout).ok_or_else(|| "vspipe --info printed no Frames: line".to_string())
        }
        Some(o) => {
            cleanup_partial(slot);
            Err(stderr_tail(&o.stderr))
        }
    }
}

/// A partial `.lwi` is refused by the next reader (measured: LSMAS prints
/// "Unexpected end of file while reading index entry." and rebuilds) -
/// deleting it anyway keeps nothing ambiguous on disk and saves the next
/// prime the wasted failed read. Never called after a successful run.
fn cleanup_partial(slot: &PrewarmSlot) {
    if slot.index_path.exists() {
        let _ = std::fs::remove_file(&slot.index_path);
    }
}

/// The `Frames:` line of a vspipe report (the report exists only when the
/// script has a set output and no trailing `--`).
fn parse_frames(stdout: &str) -> Option<u64> {
    stdout.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("Frames:")?.trim();
        rest.parse().ok()
    })
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines
        .iter()
        .rev()
        .take(4)
        .copied()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ");
    if tail.len() > 300 {
        // Cut on a character boundary (a vspipe error can carry non-ASCII;
        // slicing mid-character panics under panic=abort).
        let mut cut = tail.len() - 300;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        format!("...{}", &tail[cut..])
    } else {
        tail
    }
}

/// The headless `--index-prewarm` entry: the same run as the GUI thread,
/// synchronously, no registry and no events worth delivering.
pub(crate) fn run_blocking(
    source: PathBuf,
    index_path: PathBuf,
    vspipe: PathBuf,
    vs_root: PathBuf,
) -> Result<u64, String> {
    // vspipe runs with the VapourSynth root as cwd (python312.dll): a
    // relative source path would resolve there, not for the caller.
    let source = std::path::absolute(&source).map_err(|e| format!("absolute path: {e}"))?;
    let slot = Arc::new(PrewarmSlot::new(source, index_path, None));
    let (tx, _rx) = crossbeam_channel::unbounded::<WorkerEvent>();
    let ctx = egui::Context::default();
    run(&slot, &vspipe, &vs_root, &tx, &ctx)
}

#[cfg(test)]
pub(crate) fn install_test_slot(
    source: &Path,
    percent: u8,
    fps: f64,
    finished: Option<Result<u64, String>>,
) -> Arc<PrewarmSlot> {
    let slot = Arc::new(PrewarmSlot::new(
        source.to_path_buf(),
        source.with_extension("lwi"),
        Some(266_165),
    ));
    {
        let mut live = lock(&slot.live);
        live.percent = percent;
        live.fps = fps;
        live.last_line = Some(Instant::now());
        live.finished = finished.clone();
    }
    if finished.is_some() {
        slot.done.store(true, Ordering::Release);
    }
    *lock(registry()) = Some(slot.clone());
    slot
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A prime asked to wait while nothing runs proceeds at once.
    #[test]
    fn wait_proceeds_without_a_slot() {
        let _guard = lock(registry()).take();
        assert!(wait_for_prewarm(
            Path::new("C:\\movies\\a.mkv"),
            &Cancel::new(),
            |_| unreachable!("no note without a slot")
        ));
    }

    /// The queue's job of ANOTHER source is not blocked by the current
    /// film's pre-warm - different file, different `.lwi`, no race.
    #[test]
    fn wait_ignores_a_slot_of_another_source() {
        let slot = Arc::new(PrewarmSlot::new(
            "C:\\movies\\current.mkv".into(),
            "C:\\data\\lwi-1.lwi".into(),
            None,
        ));
        *lock(registry()) = Some(slot.clone());
        let noted = Mutex::new(Vec::<String>::new());
        let ok = wait_for_prewarm(Path::new("C:\\movies\\queued.mkv"), &Cancel::new(), |l| {
            noted.lock().unwrap().push(l)
        });
        *lock(registry()) = None;
        assert!(ok);
        assert!(noted.lock().unwrap().is_empty(), "no wait, no note");
    }

    /// An already-finished pre-warm never blocks a prime.
    #[test]
    fn wait_proceeds_when_the_slot_is_done() {
        let slot = Arc::new(PrewarmSlot::new(
            "C:\\movies\\same.mkv".into(),
            "C:\\data\\lwi-2.lwi".into(),
            None,
        ));
        slot.done.store(true, Ordering::Release);
        *lock(registry()) = Some(slot.clone());
        let t = Instant::now();
        let ok = wait_for_prewarm(Path::new("C:\\movies\\same.mkv"), &Cancel::new(), |_| {
            unreachable!("done slot does not note")
        });
        *lock(registry()) = None;
        assert!(ok);
        assert!(t.elapsed() < Duration::from_millis(500));
    }

    /// A job cancelled while it waits must not linger: its own cancel
    /// flag is observed on the next poll and the pre-warm is cancelled
    /// with it (two builders rule), and the wait returns false.
    #[test]
    fn wait_gives_up_when_the_job_is_cancelled() {
        let slot = Arc::new(PrewarmSlot::new(
            "C:\\movies\\same.mkv".into(),
            "C:\\data\\lwi-3.lwi".into(),
            None,
        ));
        *lock(registry()) = Some(slot.clone());
        // The job was cancelled while it was waiting: the wait must give
        // up at once, cancel the pre-warm with it (two builders rule),
        // and tell the caller to abort.
        let job_cancel = Cancel::new();
        job_cancel.signal();
        let t = Instant::now();
        let ok = slot.wait_until_done(&job_cancel);
        *lock(registry()) = None;
        assert!(!ok, "the caller must abort the job");
        assert!(slot.cancel.is_cancelled(), "the pre-warm is cancelled too");
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn frames_line_parses_from_a_vspipe_report() {
        let report = "Output Index: 0\nWidth: 3840\nFrames: 266165\nFPS: 24000/1001\n";
        assert_eq!(parse_frames(report), Some(266165));
        // A `--info` with no output set prints nothing at all.
        assert_eq!(parse_frames(""), None);
        assert_eq!(parse_frames("Frames: nope\n"), None);
    }

    /// The failed-run cleanup: a partial index goes, nothing else breaks.
    #[test]
    fn cleanup_removes_a_partial_index() {
        let dir =
            std::env::temp_dir().join(format!("essencoder-prewarm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let partial = dir.join("partial.lwi");
        std::fs::write(&partial, b"half an index").unwrap();
        let slot = PrewarmSlot::new("C:\\movies\\x.mkv".into(), partial.clone(), None);
        cleanup_partial(&slot);
        assert!(!partial.exists());
        // And it is silent when there is nothing to remove.
        cleanup_partial(&slot);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
