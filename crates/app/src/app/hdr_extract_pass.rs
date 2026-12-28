//! Standalone dynamic-HDR metadata extraction, run from the HDR page's
//! "Extract HDR metadata" button (not an encode): it runs the exact same
//! `dovi_tool` / `hdr10plus_tool` pipeline the encoder does - cache-aware,
//! with the ffmpeg Annex-B detour for MP4/MOV sources - and writes the
//! result into `data/hdrcache`, so the next encode of this film starts from
//! a warm cache and the user gets the files without committing to an encode.
//!
//! It is a cancellable background pass on the `index_prewarm` pattern: one
//! in-process slot the page reads every frame, its own `Cancel` and pid
//! list (so Cancel reaches a child mid-run), and `ctx.request_repaint()` on
//! progress. A running pass for a source is dropped (and killed) on a source
//! switch or shutdown. Nothing here can fail an encode - it is not one; a
//! tool that is missing or errors simply leaves that layer absent, logged.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui;
use essencoder_runner::Cancel;

use super::hdr_extract::{
    extract_dolby_vision, extract_hdr10plus, DoviExtract, DoviOutcome, DynCache, Hdr10PlusExtract,
    LayerOutcome,
};
use super::prep::Prep;
use super::WorkerEvent;

/// A poisoned mutex must never take the UI down with it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What one extraction run produced (a `None` layer = absent or failed).
#[derive(Clone, Default)]
pub(crate) struct HdrResult {
    pub dovi: Option<PathBuf>,
    pub hdr10plus: Option<PathBuf>,
}

/// One extraction pass: its identity, its cancel + pid slots, and the live
/// lines / result the HDR page reads.
pub(crate) struct HdrSlot {
    source: PathBuf,
    cancel: Cancel,
    pids: Mutex<Vec<u32>>,
    lines: Mutex<Vec<String>>,
    result: Mutex<Option<HdrResult>>,
    done: AtomicBool,
}

impl HdrSlot {
    fn new(source: PathBuf) -> Self {
        HdrSlot {
            source,
            cancel: Cancel::new(),
            pids: Mutex::new(Vec::new()),
            lines: Mutex::new(Vec::new()),
            result: Mutex::new(None),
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

    /// Snapshot for the HDR page cards: is it running, what came out, and
    /// the tail of the tool log (so a failure explains itself inline).
    pub(crate) fn view(&self) -> (bool, Option<HdrResult>, Vec<String>) {
        (
            !self.done(),
            lock(&self.result).clone(),
            lock(&self.lines).clone(),
        )
    }
}

/// The slot the app currently owns. In-process only.
static REGISTRY: OnceLock<Mutex<Option<Arc<HdrSlot>>>> = OnceLock::new();

fn registry() -> &'static Mutex<Option<Arc<HdrSlot>>> {
    REGISTRY.get_or_init(Default::default)
}

/// The headless `--extract-hdr` entry: the same run as the GUI thread,
/// synchronously, no registry and no window. Returns what the pass produced
/// plus its log lines, for the end-to-end script to read.
pub(crate) fn run_blocking(req: HdrExtractReq) -> (HdrResult, Vec<String>) {
    // dovi_tool / the ffmpeg detour read the source path from the child's
    // cwd; make it absolute so a relative argument resolves for the caller.
    let source = std::path::absolute(&req.source).unwrap_or_else(|_| req.source.clone());
    let req = HdrExtractReq { source, ..req };
    let slot = Arc::new(HdrSlot::new(req.source.clone()));
    run(req, slot.clone(), egui::Context::default());
    let (_running, result, lines) = slot.view();
    (result.unwrap_or_default(), lines)
}

/// Counter behind the per-pass temp folder names (see `run`).
static PASS_SEQ: AtomicU64 = AtomicU64::new(0);

/// The parent folder of the per-pass temp folders, `data/hdr-extract`.
fn hdr_extract_root() -> PathBuf {
    essencoder_tools::paths::data_dir().join("hdr-extract")
}

/// Delete `pass-<pid>-*` folders of processes that no longer exist (an app
/// killed mid-extraction). Called on every start: the folder is tiny, the
/// scan is one `read_dir`.
fn sweep_orphan_passes() {
    let root = hdr_extract_root();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix("pass-") else {
            continue;
        };
        let Some(pid_text) = rest.split('-').next() else {
            continue;
        };
        let Ok(pid) = pid_text.parse::<u32>() else {
            continue;
        };
        if pid != std::process::id() && !essencoder_runner::pid_alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The current slot (running or finished), if any.
pub(crate) fn active_slot() -> Option<Arc<HdrSlot>> {
    lock(registry()).clone()
}

/// Drop (and kill, if still running) the current pass: source switch or
/// shutdown. The thread keeps its own `Arc` and cleans up as usual.
pub(crate) fn stop_current() {
    if let Some(old) = lock(registry()).take() {
        old.request_cancel();
    }
}

/// Ask the running pass (if any) to stop, but KEEP the slot so the HDR page
/// still shows its line as the children are reaped. A source switch or
/// shutdown uses [`stop_current`] instead (which drops it outright).
pub(crate) fn cancel_current() {
    if let Some(s) = active_slot() {
        s.request_cancel();
    }
}

/// Install a slot directly, for the headless render tests: exercises the
/// HDR page's running and finished states without spawning any tool.
#[cfg(test)]
pub(crate) fn install_slot_for_test(
    source: PathBuf,
    result: Option<HdrResult>,
    lines: Vec<String>,
    done: bool,
) {
    let slot = Arc::new(HdrSlot::new(source));
    *lock(&slot.result) = result;
    *lock(&slot.lines) = lines;
    slot.done.store(done, Ordering::Release);
    lock(registry()).replace(slot);
}

/// Everything `start` needs, resolved on the UI thread (the manifest and the
/// probe are not `Send`): which layers to extract, the tool paths, and the
/// one probe-derived flag the extraction cannot recompute here.
pub(crate) struct HdrExtractReq {
    pub source: PathBuf,
    pub dovi_tool: Option<PathBuf>,
    pub hdr10plus_tool: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    /// MP4/MOV + HEVC: the tools need an Annex-B bitstream first.
    pub annexb_detour: bool,
    pub want_dovi: bool,
    pub want_hdr10plus: bool,
}

/// Start a pass. Cancels any still-running one (a source switch). The HDR
/// page only calls this when at least one dynamic layer was detected.
pub(crate) fn start(req: HdrExtractReq, ctx: egui::Context) {
    let slot = Arc::new(HdrSlot::new(req.source.clone()));
    if let Some(old) = lock(registry()).replace(slot.clone()) {
        if !old.done() {
            old.request_cancel();
        }
    }
    std::thread::spawn(move || run(req, slot, ctx));
}

/// The pass body: extract each wanted layer (DV, then HDR10+), storing every
/// result in `data/hdrcache` through the same helpers the encoder uses, and
/// publish the summary on the slot.
fn run(req: HdrExtractReq, slot: Arc<HdrSlot>, ctx: egui::Context) {
    let hdrcache_dir =
        essencoder_core::caches::CacheKind::Metadata.dir(&essencoder_tools::paths::data_dir());
    // Per-pass temp folder (the tools' raw output + the Annex-B copy all sit
    // next to the `base` stem). Unique per pass, not just per process: a
    // just-cancelled pass may still be tearing down its children when a new
    // one starts, and the extraction helpers name their temps after the
    // base. The folder belongs to this pass alone, so it goes recursively
    // at the end - a killed child's partial Annex-B copy with it.
    // Delete dead processes' leftover pass folders before laying down our
    // own. Done inside `run`, the body both the GUI thread and the headless
    // entry share, so no path can skip it.
    sweep_orphan_passes();
    let seq = PASS_SEQ.fetch_add(1, Ordering::Relaxed);
    let pass_dir = hdr_extract_root().join(format!("pass-{}-{seq}", std::process::id()));
    if std::fs::create_dir_all(&pass_dir).is_err() {
        lock(&slot.lines).push(format!(
            "could not create the extraction temp folder ({}): nothing to extract",
            pass_dir.display()
        ));
        *lock(&slot.result) = Some(HdrResult::default());
        slot.done.store(true, Ordering::Release);
        ctx.request_repaint();
        return;
    }
    let base = pass_dir.join("out");

    let cache = DynCache {
        dir: &hdrcache_dir,
        source: &req.source,
    };
    let prep = Prep {
        cancel: &slot.cancel,
        pids: &slot.pids,
        report: None,
        progress: None,
    };
    // The extraction logs each step as an EncodeLine; keep them on the slot
    // (the HDR page shows them) rather than the Encode page's encoder log.
    let send = |ev: WorkerEvent| {
        if let WorkerEvent::EncodeLine(line) = ev {
            let mut v = lock(&slot.lines);
            v.push(line);
            // Keep the ring short: the card shows the tail.
            if v.len() > 40 {
                v.remove(0);
            }
        }
    };

    let mut result = HdrResult::default();
    let mut cancelled = false;
    if req.want_dovi {
        let out = super::page_paths::dyn_meta_temp_path(&base, "dvtemp.rpu");
        match extract_dolby_vision(
            &DoviExtract {
                exe: req.dovi_tool.as_ref(),
                ffmpeg: req.ffmpeg.as_ref(),
                source: &req.source,
                out: &out,
                encode_out: &base,
                annexb_detour: req.annexb_detour,
            },
            &prep,
            &cache,
            &send,
        ) {
            DoviOutcome::Layer { file, .. } => result.dovi = Some(file),
            DoviOutcome::Skipped => {}
            DoviOutcome::Cancelled => cancelled = true,
        }
    }
    if req.want_hdr10plus && !cancelled {
        let out = super::page_paths::dyn_meta_temp_path(&base, "hdr10plus-temp.json");
        match extract_hdr10plus(
            &Hdr10PlusExtract {
                exe: req.hdr10plus_tool.as_ref(),
                ffmpeg: req.ffmpeg.as_ref(),
                source: &req.source,
                out: &out,
                encode_out: &base,
                annexb_detour: req.annexb_detour,
            },
            &prep,
            &cache,
            &send,
        ) {
            LayerOutcome::Extracted { file, .. } => result.hdr10plus = Some(file),
            LayerOutcome::Skipped => {}
            LayerOutcome::Cancelled => cancelled = true,
        }
    }
    if cancelled {
        lock(&slot.lines).push("HDR metadata extraction cancelled".to_string());
    }
    // The folder is this pass's own: every tool temp (including a killed
    // child's half-written Annex-B copy) leaves with it.
    let _ = std::fs::remove_dir_all(&pass_dir);
    *lock(&slot.result) = Some(result);
    slot.done.store(true, Ordering::Release);
    ctx.request_repaint();
}
