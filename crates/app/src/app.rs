//! Application state, worker-thread plumbing and the sidebar navigation.

pub(crate) mod audio_pass;
mod audio_tab;
mod autofit_pass;
mod av1_tab;
mod boost_passes;
mod boost_tab;
mod crop_tab;
mod denoise_tab;
mod encode_tab;
mod encode_worker;
mod errtail;
mod grain_pass;
mod grain_tab;
mod hdr_extract;
pub(crate) mod hdr_extract_pass;
mod hdr_tab;
pub(crate) mod index_prewarm;
mod mux_finalize;
mod muxing_tab;
mod page_paths;
mod prep;
mod profiles_tab;
mod progress_ui;
mod queue_tab;
mod resize_tab;
mod subs_tab;
mod tools_tab;
mod video_tab;
mod vs_probe;

use crate::theme;
use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use essencoder_core::{AppSettings, ToolManifest};
use essencoder_tools::discover::ToolStatus;
use essencoder_tools::install::InstallReport;
use essencoder_tools::update::UpdatePlan;

pub(crate) use autofit_pass::{run as run_autofit_pass, AutofitReq};
use av1_tab::Av1State;
use encode_tab::EncodeDoneReport;
pub(crate) use encode_tab::EncodeRun;
use encode_tab::EncodeState;
pub(crate) use encode_worker::spawn_worker;
use essencoder_core::probe::VideoInfo;
use essencoder_core::progress::EncodeProgress;
use profiles_tab::ProfilesState;
use queue_tab::QueueState;
pub(crate) use vs_probe::{lsmas_index_file, probe_ffprobe, vapoursynth_paths};

/// Messages from background workers (network + installs + encoding).
pub enum WorkerEvent {
    Plans(Vec<UpdatePlan>),
    Variants(Vec<String>),
    Progress {
        bytes: u64,
    },
    Installed(Box<InstallReport>),
    /// A download whose fingerprint no known source vouches for: the app
    /// shows the hash and asks before installing it (`pins.rs`).
    UnknownFingerprint {
        plan: Box<UpdatePlan>,
        sha256: String,
    },
    Error {
        context: String,
        error: String,
    },
    Info(String),
    Probe(Result<Box<VideoInfo>, String>),
    /// Black bar detection result (None = nothing detected).
    CropDetect(Result<Option<essencoder_core::crop::CropSettings>, String>),
    /// One decoded full-frame preview.
    CropPreview(Result<essencoder_core::crop::CroppedFrame, String>),
    /// The source-index pre-warm printed a new percent line: repaint only,
    /// the Video page row reads the live state from the pre-warm slot.
    PrewarmProgress,
    EncodeLine(String),
    /// Exact command line of the final pass (for the "Command line" block).
    CommandLine(String),
    /// The VapourSynth script the worker actually wrote for this encode,
    /// plus the `vspipe -c y4m <script> -` line that fed the encoder: the
    /// "VapourSynth script" tab. An empty `script` means the job read the
    /// source file directly (no filter, no pipe) - sent once per job either
    /// way, so a queued run (whose settings are frozen at add time) reports
    /// the same truth the page shows.
    VpyScript {
        command: String,
        script: String,
    },
    /// One child process a job started: its stage label and the exact
    /// command line, in spawn order (the "Command lines" card -
    /// remote diagnosis without the log file, since 0.6.0).
    JobCommand {
        label: String,
        line: String,
    },
    EncodeProgress(EncodeProgress),
    /// Progress of an overlapped grain-table pre-analysis: same payload on
    /// its own lane so the UI can stack a second bar under the main one.
    GrainProgress(EncodeProgress),
    /// Frame-count fallback for the progress bar (piped input).
    EncodeTotalHint(u64),
    /// The final-pass encoder started (its pid): the ONE process the
    /// Encode page's pause freezes. The worker owns the child handle, so a
    /// pid is all the UI gets - and `runner::suspend_pid` needs no handle.
    EncoderPid(u32),
    /// That encoder exited (or was killed): the pause has nothing left to
    /// freeze, so the button goes dead and a stale pid can never reach a
    /// later click. The mux that follows is a second of work, not a wait
    /// anyone pauses.
    EncoderFinished,
    EncodeDone(Box<EncodeDoneReport>),
    /// mkvmerge's track list of the opened source (`--identify -J`, on the
    /// probe thread): the mux preview (and later the Muxing page) needs the
    /// track ids mkvmerge assigns per input.
    MkvIdentify(Vec<essencoder_core::encode::MkvTrack>),
    /// One tool answered its version probe (background `tools/` scan):
    /// index into the placeholder rows, so the table fills in as they arrive.
    ToolProbeResult(usize, ToolStatus),
    /// The background `tools/` scan finished (every row has its answer).
    ToolsScanDone,
    /// Auto FFT3D fitting step (Denoise page): `done`/`total` + what runs.
    AutofitProgress {
        done: usize,
        total: usize,
        label: String,
    },
    /// The auto fitting ended (Ok = a decision, Err = why not).
    AutofitDone(Result<autofit_pass::AutofitReport, String>),
    /// One full-frame master picture is ready (index into the report's
    /// sample kinds) - the strength picker's pan loads it as a texture.
    AutofitMasterOne {
        kind: usize,
        path: std::path::PathBuf,
    },
    /// The master batch finished (Err = the batch failed entirely, the
    /// picker simply stays on its small pictures).
    AutofitMastersDone(Result<(), String>),
    /// The Opus audio encode is running (a video job started it, or the
    /// Audio page bar is already shown): step done/total, the live
    /// fraction of the whole pass (0.0 = unknown, step bar) and what runs.
    AudioProgress {
        done: usize,
        total: usize,
        progress: f64,
        label: String,
    },
    /// A video job started the audio pass itself (the Encode page lane).
    AudioStarted,
    /// The audio pass ended: the finished tracks (cache paths), or why not.
    AudioDone(Result<Vec<audio_pass::OpusTrack>, String>),
    /// One tick of the **queue** engine's running pass (the Audio page
    /// card's bar only - a video job's own lane uses `AudioProgress`).
    AudioQueueTick {
        done: usize,
        total: usize,
        progress: f64,
        label: String,
    },
}

/// Left-sidebar pages, in pipeline order: tools first, then the source and
/// what the mux does with its tracks, the processing chain (crop / denoise /
/// resize), the codec settings (AV1, grain, Auto-Boost), then Muxing - the
/// last look at the tracks before the file is written - and the Encode page
/// with its queue.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Section {
    Tools,
    Video,
    Audio,
    Subs,
    Crop,
    Denoise,
    Resize,
    Hdr,
    Av1,
    AutoBoost,
    Grain,
    Muxing,
    Encode,
    Profiles,
}

impl Section {
    const ALL: [Section; 14] = [
        Section::Tools,
        Section::Video,
        Section::Audio,
        Section::Subs,
        Section::Crop,
        Section::Denoise,
        Section::Resize,
        Section::Hdr,
        Section::Av1,
        Section::AutoBoost,
        Section::Grain,
        Section::Muxing,
        Section::Encode,
        Section::Profiles,
    ];

    /// Resolve a `--page <name>` argument: case-insensitive, dashes, spaces
    /// and underscores ignored, so `Auto-Boost`, `autoboost` and `auto_boost`
    /// all reach the Auto-Boost page. The screenshot helper uses it to shoot
    /// every page without clicking; `None` means "unknown, keep the default".
    fn from_name(name: &str) -> Option<Section> {
        let key: String = name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase();
        Some(match key.as_str() {
            "tools" => Self::Tools,
            "video" => Self::Video,
            "audio" => Self::Audio,
            "subs" | "subtitles" => Self::Subs,
            "crop" => Self::Crop,
            "denoise" => Self::Denoise,
            "resize" => Self::Resize,
            "hdr" => Self::Hdr,
            "av1" => Self::Av1,
            "grain" => Self::Grain,
            "autoboost" => Self::AutoBoost,
            "muxing" | "mux" => Self::Muxing,
            "encode" => Self::Encode,
            "profiles" => Self::Profiles,
            _ => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Section::Tools => "Tools",
            Section::Video => "Video",
            Section::Audio => "Audio",
            Section::Subs => "Subtitles",
            Section::Crop => "Crop",
            Section::Denoise => "Denoise",
            Section::Resize => "Resize",
            Section::Hdr => "HDR",
            Section::Av1 => "AV1",
            Section::Grain => "Grain",
            Section::AutoBoost => "Auto-Boost",
            Section::Muxing => "Muxing",
            Section::Encode => "Encode",
            Section::Profiles => "Profiles",
        }
    }

    /// The page's mark in the sidebar. A pipeline is scanned by shape faster
    /// than by word, and the glyph comes from a subsetted icon font, so a
    /// missing icon is impossible at runtime: an unlisted name is a compile
    /// error (see theme's `subset!`).
    const fn icon(self) -> &'static str {
        match self {
            Section::Tools => crate::theme::icon::WRENCH,
            Section::Video => crate::theme::icon::FILM_STRIP,
            Section::Audio => crate::theme::icon::SPEAKER_HIGH,
            Section::Subs => crate::theme::icon::SUBTITLES,
            Section::Crop => crate::theme::icon::CROP,
            Section::Denoise => crate::theme::icon::ERASER,
            Section::Resize => crate::theme::icon::ARROWS_OUT,
            Section::Hdr => crate::theme::icon::SUN,
            Section::Av1 => crate::theme::icon::GEAR,
            Section::Grain => crate::theme::icon::GRAINS,
            Section::AutoBoost => crate::theme::icon::SPEEDOMETER,
            Section::Muxing => crate::theme::icon::STACK,
            Section::Encode => crate::theme::icon::PLAY_CIRCLE,
            Section::Profiles => crate::theme::icon::BOOKMARK_SIMPLE,
        }
    }
}

impl EssenCoderApp {
    /// Select the starting page (`--page <name>`). False for an unknown name,
    /// so the caller can say so instead of silently opening Tools.
    pub fn open_page(&mut self, name: &str) -> bool {
        match Section::from_name(name) {
            Some(section) => {
                self.section = section;
                true
            }
            None => false,
        }
    }
}

pub struct EssenCoderApp {
    manifest: ToolManifest,
    manifest_error: Option<String>,
    statuses: Vec<ToolStatus>,
    settings: AppSettings,
    plans: Vec<UpdatePlan>,
    /// True once a "Check for updates" finished since startup/last re-scan:
    /// the Latest column then says "up to date" instead of "not checked".
    checked: bool,
    /// A "Check for updates" is running right now: the button reads
    /// "Checking for updates..." (disabled, animated dots) and every
    /// Latest column says "checking..." - the requests go one per tool,
    /// so seconds pass before the first answer, and a click that changed
    /// nothing visibly read as a dead button (reported on 0.6.0).
    update_check_busy: bool,
    /// CPU variants published by the encoder repo (for the picker).
    variants: Vec<String>,
    /// The variant list was asked for once this run (`fetch_variants`
    /// lazy-loads it on the combo's first open; the update check sets it
    /// too, its own thread fills it in).
    variants_requested: bool,
    busy: Option<String>,
    progress_bytes: u64,
    /// A background `tools/` scan is running: rows still say "scanning...",
    /// and "Check for updates" waits for the fresh answers (it plans from
    /// them).
    scan_busy: bool,
    /// `SetThreadExecutionState` is currently held (a scheduled queue
    /// start is waiting or an encode runs); flipped only on transitions.
    keep_awake: bool,
    /// The X was clicked while work ran: the confirmation dialog is open,
    /// the window close has been cancelled, and the value is the line the
    /// dialog names the work with ("An encode is running", "The audio
    /// queue is running (2 film(s) left)") - a `String` because the
    /// queue sentence carries a count (see `close_guard` / `running_work`).
    confirm_close: Option<String>,
    /// A download nothing could vouch for: `(plan, sha256)`, kept on disk so
    /// confirming installs it without downloading again (see `pins`).
    pending_fingerprint: Option<(UpdatePlan, String)>,
    /// A cache "Clear" clicked once, waiting for the second click that really
    /// deletes (the arm pattern of the Profiles page): one of these caches
    /// holds tens of minutes of analysis, a single click must not destroy it.
    cache_clear_armed: Option<essencoder_core::caches::CacheKind>,
    log: Vec<String>,
    section: Section,
    encode: EncodeState,
    queue: QueueState,
    profiles: ProfilesState,
    av1: Av1State,
    rx: Receiver<WorkerEvent>,
    tx: Sender<WorkerEvent>,
}

impl Default for EssenCoderApp {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        let (manifest, manifest_error) =
            match ToolManifest::load(&essencoder_tools::paths::manifest_path()) {
                Ok(m) => (m, None),
                Err(err) => (
                    ToolManifest {
                        schema_version: essencoder_core::MANIFEST_SCHEMA_VERSION,
                        tools: Default::default(),
                    },
                    Some(err.to_string()),
                ),
            };
        // No probe runs here: the Tools table starts with "scanning..."
        // rows and `start_tools_scan` (called by main right after) fills
        // them from a background thread. The window must not wait on a
        // single `--version` child process - on a cold PC under an
        // antivirus that cost seconds before the first frame.
        let statuses: Vec<ToolStatus> = manifest
            .tools
            .iter()
            .map(|(id, info)| essencoder_tools::placeholder_status(id, info))
            .collect();
        let settings = AppSettings::load_or_default(&essencoder_tools::paths::settings_path());
        let encode = EncodeState::new(settings.encode.clone());
        let queue = QueueState::load();
        // Crop previews are transient captures: drop leftovers from earlier runs.
        if let Ok(entries) = std::fs::read_dir(essencoder_tools::paths::data_dir()) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("crop-preview-")
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        // The strength picker's full-frame masters are session renders
        // too (a whole RGB frame each): start every run with an empty folder.
        autofit_pass::sweep_masters_dir();
        #[cfg(not(test))]
        rotate_app_log();
        #[cfg_attr(test, allow(unused_mut))]
        let mut app = Self {
            manifest,
            manifest_error,
            statuses,
            settings,
            plans: Vec::new(),
            checked: false,
            update_check_busy: false,
            variants: Vec::new(),
            variants_requested: false,
            busy: None,
            progress_bytes: 0,
            // false on purpose: start_tools_scan (called right after
            // construction) sets it - a pre-set true would make its
            // "one scan at a time" guard skip the very first scan.
            scan_busy: false,
            keep_awake: false,
            confirm_close: None,
            pending_fingerprint: None,
            cache_clear_armed: None,
            log: Vec::new(),
            section: Section::Tools,
            encode,
            queue,
            profiles: ProfilesState::default(),
            av1: Av1State::default(),
            rx,
            tx,
        };
        #[cfg(not(test))]
        app.push_log(format!(
            "EssenCoder {} session started",
            env!("CARGO_PKG_VERSION")
        ));
        app
    }
}

/// The app-level log persists in `data/logs/app.log` (the in-UI log holds
/// only 200 lines and dies with the window). One generation is kept: the
/// previous session moves to `app-previous.log`.
#[cfg(not(test))]
fn rotate_app_log() {
    let path = essencoder_tools::paths::data_dir()
        .join("logs")
        .join("app.log");
    if path.is_file() {
        let _ = std::fs::rename(&path, path.with_file_name("app-previous.log"));
    }
}

/// Append one app-log line to `data/logs/app.log`. Never fatal: a failed
/// write just means the line is only in the UI (same policy as JobLog).
fn persist_app_log(line: &str) {
    use std::io::Write;
    let dir = essencoder_tools::paths::data_dir().join("logs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("app.log"))
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Ask the encoder repo which CPU builds it publishes and send the list
/// as `WorkerEvent::Variants` (shared by the update-check thread and the
/// lazy combo open, `EssenCoderApp::fetch_variants`).
fn send_variants(manifest: &ToolManifest, tx: &crossbeam_channel::Sender<WorkerEvent>) {
    if let Some((_, svt)) = manifest.tools.iter().find(|(id, _)| *id == "svt-av1") {
        match essencoder_tools::update::list_variants(&svt.repo, &svt.asset_glob) {
            Ok(variants) => tx.send(WorkerEvent::Variants(variants)).ok(),
            Err(err) => tx
                .send(WorkerEvent::Info(format!(
                    "could not list CPU variants: {err:#}"
                )))
                .ok(),
        };
    }
}

impl EssenCoderApp {
    /// One line in the app log (the in-window log and `data/logs/app.log`).
    /// `pub(crate)` so `main` can log the theme/fonts actually loaded.
    pub(crate) fn push_log(&mut self, line: impl Into<String>) {
        let stamp = essencoder_tools::install::now_utc_ish();
        let line = format!("[{stamp}] {}", line.into());
        persist_app_log(&line);
        self.log.push(line);
        let overflow = self.log.len().saturating_sub(200);
        if overflow > 0 {
            self.log.drain(..overflow);
        }
    }

    fn rescan(&mut self, ctx: &egui::Context) {
        self.plans.clear();
        self.checked = false;
        self.start_tools_scan(ctx);
    }

    /// Probe the `tools/` folder **in the background**: every version
    /// query runs on its own short-lived thread (`discover_tools_parallel`)
    /// and lands in the table as it arrives, via `WorkerEvent::ToolProbeResult`.
    /// Called at startup, by the Re-scan button, and after an install or a
    /// manual-binary adoption.
    pub(crate) fn start_tools_scan(&mut self, ctx: &egui::Context) {
        if self.scan_busy {
            return; // one scan at a time: a Re-scan while scanning is a no-op
        }
        self.scan_busy = true;
        self.statuses = self
            .manifest
            .tools
            .iter()
            .map(|(id, info)| essencoder_tools::placeholder_status(id, info))
            .collect();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let manifest = self.manifest.clone();
        let tools_root = essencoder_tools::paths::tools_dir();
        std::thread::spawn(move || {
            essencoder_tools::discover_tools_parallel(&manifest, &tools_root, |index, status| {
                tx.send(WorkerEvent::ToolProbeResult(index, status)).ok();
                ctx.request_repaint();
            });
            tx.send(WorkerEvent::ToolsScanDone).ok();
            ctx.request_repaint();
        });
    }

    /// Ask GitHub for every tool (one worker thread, sequential requests:
    /// polite to the API, 5 requests).
    fn check_updates(&mut self, ctx: &egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let manifest = self.manifest.clone();
        let statuses = self.statuses.clone();
        let settings = self.settings.clone();
        let tools_root = essencoder_tools::paths::tools_dir();
        self.update_check_busy = true;
        // This check lists the CPU variants too: the lazy combo open must
        // not fire a second request behind this thread's back.
        self.variants_requested = true;
        // Yesterday's answers are not today's: the columns say
        // "checking..." until every tool has been asked again.
        self.checked = false;
        self.push_log("checking for updates...");
        std::thread::spawn(move || {
            let results =
                essencoder_tools::plan_updates(&manifest, &tools_root, &statuses, &settings);
            let mut plans = Vec::new();
            for result in results {
                match result {
                    Ok(plan) => plans.push(plan),
                    Err(err) => {
                        let text = err.to_string();
                        if text.contains("already up to date") {
                            tx.send(WorkerEvent::Info(text)).ok();
                        } else {
                            tx.send(WorkerEvent::Error {
                                context: "update check".to_string(),
                                error: text,
                            })
                            .ok();
                        }
                    }
                }
            }
            tx.send(WorkerEvent::Plans(plans)).ok();
            // Also list the CPU variants published for the encoder, so the
            // Tools page can offer them as a dropdown.
            send_variants(&manifest, &tx);
            ctx.request_repaint();
        });
    }

    /// Ask the encoder repo for its published CPU builds, once per run, so
    /// the Tools combo has real entries without waiting for a full update
    /// check (2026-12-18 field report: the list only existed after that
    /// button, so the dropdown showed just "(auto)" until then). The
    /// reply arrives as `WorkerEvent::Variants`.
    pub(crate) fn fetch_variants(&mut self) {
        if self.variants_requested {
            return;
        }
        self.variants_requested = true;
        let tx = self.tx.clone();
        let manifest = self.manifest.clone();
        std::thread::spawn(move || {
            send_variants(&manifest, &tx);
        });
    }

    /// The user already swapped the binaries by hand (a plugin DLL usually
    /// has no detectable version): record the pending latest tag + fresh
    /// hashes so the table turns green without downloading anything.
    fn mark_up_to_date(&mut self, ctx: &egui::Context, tool_id: &str, tag: &str) {
        match essencoder_tools::update::mark_up_to_date(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            tool_id,
            tag,
        ) {
            Ok(info) => {
                self.push_log(format!(
                    "adopted manual {tool_id}: recorded as {} ({} binary hash(es)) - files you \
                     copied yourself are never fingerprint-checked, only downloads",
                    info.tag,
                    info.binaries.len()
                ));
                self.plans.retain(|p| p.tool_id != tool_id);
                self.start_tools_scan(ctx);
            }
            Err(err) => self.push_log(format!("ERROR [adopt {tool_id}]: {err:#}")),
        }
    }

    fn start_install(&mut self, ctx: &egui::Context, plan: UpdatePlan) {
        if self.busy.is_some() {
            return;
        }
        if self.pending_fingerprint.is_some() {
            // A new install supersedes the file that was waiting for an
            // answer: it is deleted rather than left undiscoverable.
            self.decline_fingerprint();
        }
        self.busy = Some(plan.tool_id.clone());
        self.progress_bytes = 0;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let tools_root = essencoder_tools::paths::tools_dir();
        let data_dir = essencoder_tools::paths::data_dir();
        self.push_log(format!(
            "downloading {} ({} MB)...",
            plan.asset_name,
            plan.size / 1_000_000
        ));
        std::thread::spawn(move || {
            let mut on_progress = |bytes: u64| {
                tx.send(WorkerEvent::Progress { bytes }).ok();
                ctx.request_repaint();
            };
            let mut on_log = |line: &str| {
                tx.send(WorkerEvent::Info(format!("verify: {line}"))).ok();
                ctx.request_repaint();
            };
            let result = essencoder_tools::install::install_release(
                &plan,
                &tools_root,
                &data_dir,
                &mut on_progress,
                &mut on_log,
            );
            match result {
                Ok(report) => tx.send(WorkerEvent::Installed(Box::new(report))).ok(),
                Err(err) => {
                    if let Some(unknown) =
                        err.downcast_ref::<essencoder_tools::pins::UnknownFingerprint>()
                    {
                        // Nothing vouched for these bytes: the UI asks, and
                        // the file stays in data/downloads for the answer.
                        tx.send(WorkerEvent::UnknownFingerprint {
                            plan: Box::new(plan),
                            sha256: unknown.sha256.clone(),
                        })
                        .ok()
                    } else {
                        tx.send(WorkerEvent::Error {
                            context: format!("install {}", plan.tool_id),
                            error: format!("{err:#}"),
                        })
                        .ok()
                    }
                }
            }
        });
    }

    /// The user checked the hash upstream and accepts it: install the file
    /// that is already on disk (never a second download - the bytes must be
    /// the ones that were shown).
    fn confirm_fingerprint(&mut self, ctx: &egui::Context) {
        let Some((plan, sha256)) = self.pending_fingerprint.take() else {
            return;
        };
        self.busy = Some(plan.tool_id.clone());
        self.progress_bytes = 0;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let tools_root = essencoder_tools::paths::tools_dir();
        let data_dir = essencoder_tools::paths::data_dir();
        self.push_log(format!(
            "installing {} on your confirmation (sha256 {sha256})",
            plan.asset_name
        ));
        std::thread::spawn(move || {
            let result = essencoder_tools::install::install_confirmed(
                &plan,
                &tools_root,
                &data_dir,
                &sha256,
            );
            match result {
                Ok(report) => {
                    tx.send(WorkerEvent::Installed(Box::new(report))).ok();
                    ctx.request_repaint();
                }
                Err(err) => {
                    tx.send(WorkerEvent::Error {
                        context: format!("install {}", plan.tool_id),
                        error: format!("{err:#}"),
                    })
                    .ok();
                    ctx.request_repaint();
                }
            }
        });
    }

    /// The user declined: the kept download is deleted (it can be 100 MB).
    fn decline_fingerprint(&mut self) {
        let Some((plan, sha256)) = self.pending_fingerprint.take() else {
            return;
        };
        essencoder_tools::install::discard_download(&plan, &essencoder_tools::paths::data_dir());
        self.push_log(format!(
            "NOT installed {} ({}): you did not confirm sha256 {sha256} - the download was deleted",
            plan.asset_name, plan.latest_tag
        ));
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        let mut repaint = false;
        while let Ok(event) = self.rx.try_recv() {
            repaint = true;
            match event {
                WorkerEvent::Plans(plans) => {
                    let count = plans.len();
                    self.plans = plans;
                    self.checked = true;
                    self.update_check_busy = false;
                    self.push_log(if count == 0 {
                        "update check finished: every tool is up to date".to_string()
                    } else {
                        format!("update check finished: {count} tool(s) have an update")
                    });
                }
                WorkerEvent::Progress { bytes } => {
                    self.progress_bytes = bytes;
                }
                WorkerEvent::Variants(variants) => {
                    self.push_log(format!("CPU variants available: {}", variants.join(", ")));
                    self.variants = variants;
                }
                WorkerEvent::Installed(report) => {
                    self.push_log(format!(
                        "installed {} {} -> {}",
                        report.tool_id,
                        report.tag,
                        report.install_dir.display()
                    ));
                    self.push_log(format!(
                        "sha256 {} ({})",
                        report.sha256,
                        report.verified.label()
                    ));
                    if let Some(pruned) = &report.pruned {
                        // The artifact was a whole suite and this app runs one
                        // binary of it: say what the cleanup took away, so the
                        // folder's size is never a mystery afterwards.
                        let mut line = format!(
                            "cleaned {}: {} unused file(s) removed ({} MB freed)",
                            report.tool_id,
                            pruned.removed_files,
                            pruned.removed_bytes / 1_000_000
                        );
                        if pruned.left_files > 0 {
                            line.push_str(&format!(
                                ", {} could not be removed (close any running encode)",
                                pruned.left_files
                            ));
                        }
                        self.push_log(line);
                    }
                    self.busy = None;
                    self.plans.retain(|p| p.tool_id != report.tool_id);
                    self.start_tools_scan(ctx);
                }
                WorkerEvent::UnknownFingerprint { plan, sha256 } => {
                    self.busy = None;
                    self.push_log(format!(
                        "UNKNOWN fingerprint for {} ({}) - sha256 {sha256}",
                        plan.asset_name, plan.latest_tag
                    ));
                    self.pending_fingerprint = Some((*plan, sha256));
                }
                WorkerEvent::Error { context, error } => {
                    self.push_log(format!("ERROR [{context}]: {error}"));
                    self.busy = None;
                }
                WorkerEvent::Info(text) => self.push_log(text),
                WorkerEvent::ToolProbeResult(index, status) => {
                    if let Some(slot) = self.statuses.get_mut(index) {
                        *slot = status;
                    }
                }
                WorkerEvent::ToolsScanDone => {
                    self.scan_busy = false;
                    self.push_log("scanned tools/ folder");
                }
                WorkerEvent::Probe(result) => self.handle_probe(result, ctx),
                WorkerEvent::MkvIdentify(tracks) => self.encode.mkv_tracks = Some(tracks),
                WorkerEvent::CropDetect(result) => self.handle_crop_detect(result),
                WorkerEvent::CropPreview(result) => self.handle_crop_preview(result),
                WorkerEvent::PrewarmProgress => {}
                WorkerEvent::AutofitProgress { done, total, label } => {
                    self.handle_autofit_progress(done, total, label);
                }
                WorkerEvent::AutofitDone(result) => self.handle_autofit_done(result),
                WorkerEvent::AutofitMasterOne { kind, path } => {
                    self.handle_autofit_master_one(kind, path)
                }
                WorkerEvent::AutofitMastersDone(result) => self.handle_autofit_masters_done(result),
                WorkerEvent::AudioProgress {
                    done,
                    total,
                    progress,
                    label,
                } => {
                    self.handle_audio_progress(done, total, progress, label);
                }
                WorkerEvent::AudioQueueTick {
                    done,
                    total,
                    progress,
                    label,
                } => {
                    let st = &mut self.encode.audio_pass;
                    st.q_label = (!label.is_empty()).then_some(label);
                    st.q_done = done;
                    st.q_total = total;
                    st.q_progress = progress;
                }
                WorkerEvent::AudioStarted => self.handle_audio_started(),
                WorkerEvent::AudioDone(result) => self.handle_audio_done(result),
                WorkerEvent::EncodeLine(line) => self.encode.push_line(line),
                WorkerEvent::CommandLine(line) => {
                    // The headline command of the run, and part of the
                    // command history like every other child.
                    self.encode
                        .push_job_command("final pass".to_string(), line.clone());
                    self.encode.command_line = Some(line);
                }
                WorkerEvent::VpyScript { command, script } => {
                    self.encode.vpy_script = Some((command, script));
                }
                WorkerEvent::JobCommand { label, line } => {
                    self.encode.push_job_command(label, line);
                }
                WorkerEvent::EncodeProgress(progress) => {
                    // A stage change restarts the stage clock: the silent
                    // preparation bars show how long *their* stage runs.
                    if self.encode.stage_shown != Some(progress.stage) {
                        self.encode.stage_shown = Some(progress.stage);
                        self.encode.stage_started_at = Some(std::time::Instant::now());
                    }
                    self.encode.progress = Some(progress);
                }
                WorkerEvent::GrainProgress(progress) => {
                    self.encode.grain_progress = Some(progress);
                }
                WorkerEvent::EncodeTotalHint(total) => {
                    self.encode.total_hint = Some(total);
                }
                WorkerEvent::EncoderPid(pid) => {
                    // The pause button wakes up (see `toggle_pause_encode`).
                    self.encode.encoder_pid = Some(pid);
                }
                WorkerEvent::EncoderFinished => {
                    self.encode.encoder_pid = None;
                    // The frozen process exited (a kill after a cancel): the
                    // label must stop claiming a pause nobody holds.
                    self.encode.paused = false;
                }
                WorkerEvent::EncodeDone(report) => {
                    // The encoder process is gone: a pause cannot survive
                    // it, and a stale pid must never reach a later click.
                    self.encode.encoder_pid = None;
                    self.encode.paused = false;
                    match report.job_id {
                        Some(_) => self.handle_queue_done(*report, ctx),
                        None => self.handle_encode_done(*report),
                    }
                }
            }
        }
        if repaint {
            ctx.request_repaint();
        }
    }

    /// One sidebar page. Separate from `eframe::App::ui` so a test can render
    /// every page (empty state included) without opening a window.
    fn page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, section: Section) {
        match section {
            Section::Tools => self.tools_tab(ui, ctx),
            Section::Video => self.video_tab(ui, ctx),
            Section::Audio => self.audio_tab(ui),
            Section::Subs => self.subs_tab(ui),
            Section::Crop => self.crop_tab(ui),
            Section::Denoise => self.denoise_tab(ui),
            Section::Resize => self.resize_tab(ui),
            Section::Hdr => self.hdr_tab(ui),
            Section::Av1 => self.av1_tab(ui),
            Section::Grain => self.grain_tab(ui),
            Section::AutoBoost => self.boost_tab(ui),
            Section::Muxing => self.muxing_tab(ui),
            Section::Encode => self.encode_page(ui, ctx),
            Section::Profiles => self.profiles_tab(ui),
        }
    }
}

impl eframe::App for EssenCoderApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);
        self.queue_tick(ctx);
        self.close_guard(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::left("nav")
            .resizable(false)
            // 138 instead of 124: the mark in front of each name needs the
            // room, otherwise the longest label ("Auto-Boost") is elided.
            .exact_size(138.0)
            // One step deeper than the page: the two areas separate without
            // a drawn line (see theme::sidebar_fill).
            .frame(
                egui::Frame::new()
                    .fill(theme::sidebar_fill())
                    .inner_margin(egui::Margin::symmetric(10, 12)),
            )
            .show(ui, |ui| {
                for section in Section::ALL {
                    // The current page is the only one in semibold: egui's
                    // `.strong()` is colour-only (theme.rs), so this is the
                    // real weight difference the sidebar was missing.
                    let text = format!("{}  {}", section.icon(), section.label());
                    let label = if self.section == section {
                        theme::strong(text)
                    } else {
                        egui::RichText::new(text)
                    };
                    ui.selectable_value(&mut self.section, section, label)
                        .on_hover_text(section_hint(section));
                }
            });
        // theme::page_frame: 12 px of breathing room instead of egui's 8.
        let frame = theme::page_frame(ui.style());
        egui::CentralPanel::default()
            .frame(frame)
            .show(ui, |ui| self.page(ui, &ctx, self.section));
        if self.confirm_close.is_some() {
            self.close_confirm_ui(&ctx);
        }
    }
}

impl EssenCoderApp {
    /// Whether a video encode is running right now, started from the
    /// Encode page or from the queue (the two share one worker by design).
    /// Gate buttons and progress rows ask this instead of spelling the
    /// pair out on every page.
    fn encode_running(&self) -> bool {
        self.encode.running || self.queue.running_id.is_some()
    }

    /// What is running right now, in the few words the close dialog needs,
    /// or `None` when the app is idle. The audio encode (a job's own pass
    /// beside the encoder), the audio QUEUE - waiting entries included,
    /// they die silently with the window - and the film analysis are real
    /// work too: minutes of children, lost without a word.
    fn running_work(&self) -> Option<String> {
        if self.encode.running {
            Some("An encode is running".to_string())
        } else if self.queue.running_id.is_some() {
            Some("A queue job is running".to_string())
        } else {
            let left = self.audio_queue_pending();
            if left > 0 {
                Some(format!("The audio queue is running ({left} film(s) left)"))
            } else if self.encode.audio_pass.running {
                Some("The audio encode is running".to_string())
            } else if self.encode.autofit.running {
                Some("The film analysis is running".to_string())
            } else {
                None
            }
        }
    }

    /// The red X must never silently kill running work: the close is
    /// cancelled and the confirmation dialog opens instead (the egui
    /// `confirm_exit` example's pattern - `close_requested` +
    /// `ViewportCommand::CancelClose`). An idle app closes straight away.
    /// Separate from `logic` so a test can drive it without a `Frame`.
    fn close_guard(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if let Some(what) = self.running_work() {
            self.confirm_close = Some(what);
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.request_repaint();
        }
    }

    /// The dialog `close_guard` asks for: stay (default) or kill the
    /// encode and quit. Kept apart from `ui` so the headless render tests
    /// can draw it without a `Frame`.
    fn close_confirm_ui(&mut self, ctx: &egui::Context) {
        let mut quit = false;
        let Some(what) = self.confirm_close.clone() else {
            return;
        };
        egui::Window::new(theme::heading("Work in progress"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "{what}.\nQuitting now kills it and the result is lost."
                ));
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(theme::strong("Stay"))).clicked() {
                        self.confirm_close = None;
                    }
                    if ui
                        .add(egui::Button::new(
                            egui::RichText::new("Quit anyway").color(theme::danger()),
                        ))
                        .clicked()
                    {
                        quit = true;
                    }
                });
            });
        if quit {
            self.confirm_close = None;
            // The same paths the Cancel buttons use: the encode and the
            // queue children all die with their pids before we exit, so
            // no orphan encoder keeps running after the window is gone.
            self.cancel_encode();
            self.cancel_queue();
            self.stop_audio_queue();
            self.cancel_autofit();
            self.push_log("quit with work running - children stopped");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// One-liners shown when hovering the sidebar entries.
fn section_hint(section: Section) -> &'static str {
    match section {
        Section::Tools => "bundled tools: versions and updates",
        Section::Video => "open a source file, inspect its characteristics",
        Section::Audio => "which audio tracks the MKV keeps, delay, optional Opus re-encode",
        Section::Subs => "which subtitles the MKV keeps, external files, delay",
        Section::Crop => "remove black bars (detect + big preview)",
        Section::Denoise => "FFT3dNeoCL GPU denoise parameters",
        Section::Resize => "target size and kernel, filter order",
        Section::Hdr => "HDR signalling: color flags, mastering metadata, DV / HDR10+ layers",
        Section::Av1 => "codec: speed, tune, container, rate control",
        Section::Grain => "encoder grain: film grain, photon noise, grain tables",
        Section::AutoBoost => "per-scene quality equalising (CRF zones)",
        Section::Muxing => "track order and flags in the MKV: name, language, default, forced",
        Section::Encode => "queue, progress, command line and encoder log",
        Section::Profiles => "save and reload whole sets of settings",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sidebar IS the pipeline, so its order is worth pinning: Auto-Boost
    /// comes before Grain (the grain table is analysed beside the Auto-Boost
    /// pass, so the page follows when it runs), Muxing sits right before
    /// Encode (the last look at the tracks before the file is written), and
    /// each page appears exactly once.
    /// Every page must answer to its own name through `--page <name>` (the
    /// screenshot helper and the user both use it): a page added to `ALL`
    /// without a `from_name` arm would silently never open, which is what
    /// the first version of the HDR page did.
    #[test]
    fn every_page_resolves_from_its_own_name() {
        for section in Section::ALL {
            let label = section.label();
            assert_eq!(
                Section::from_name(label),
                Some(section),
                "{label} does not resolve"
            );
            assert_eq!(
                Section::from_name(&format!("  {}  ", label.to_lowercase())),
                Some(section),
                "{label} does not resolve lowercase"
            );
        }
        // The tolerant spellings of the multi-word pages.
        assert_eq!(Section::from_name("auto-boost"), Some(Section::AutoBoost));
        assert_eq!(Section::from_name("auto_boost"), Some(Section::AutoBoost));
        assert_eq!(Section::from_name("mux"), Some(Section::Muxing));
        assert_eq!(Section::from_name("nonsense"), None);
    }

    #[test]
    fn sidebar_order_is_the_pipeline() {
        let labels: Vec<&str> = Section::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(
            labels,
            vec![
                "Tools",
                "Video",
                "Audio",
                "Subtitles",
                "Crop",
                "Denoise",
                "Resize",
                "HDR",
                "AV1",
                "Auto-Boost",
                "Grain",
                "Muxing",
                "Encode",
                "Profiles",
            ]
        );
    }

    /// `--page <name>` is the screenshot helper's lever: the documented
    /// spellings resolve, an unknown one is refused so main can warn instead
    /// of silently opening the wrong page.
    #[test]
    fn page_argument_is_case_and_dash_insensitive() {
        for (name, want) in [
            ("tools", Section::Tools),
            ("Subs", Section::Subs),
            ("subtitles", Section::Subs),
            ("AV1", Section::Av1),
            ("Auto-Boost", Section::AutoBoost),
            ("auto_boost", Section::AutoBoost),
            ("autoboost", Section::AutoBoost),
            ("mux", Section::Muxing),
            ("profiles", Section::Profiles),
        ] {
            assert_eq!(Section::from_name(name), Some(want), "--page {name}");
        }
        assert_eq!(Section::from_name("nope"), None);
        assert_eq!(Section::from_name(""), None);

        let mut app = EssenCoderApp::default();
        assert!(app.open_page("muxing"));
        assert_eq!(app.section, Section::Muxing);
        assert!(!app.open_page("nope"));
        assert_eq!(app.section, Section::Muxing, "a bad name keeps the page");
    }

    /// Opening a movie is a hard boundary for the Denoise page: the film
    /// analysis of the previous one (verdict, pictures, a running pass) and
    /// the FFT3D tick must not follow the new file. The generation cell the
    /// old threads hold is the mechanism: bumping it drops their late events.
    #[test]
    fn opening_a_new_source_resets_the_film_analysis() {
        let mut app = EssenCoderApp::default();
        app.encode.settings.filters.denoise.enabled = true;
        app.encode.autofit.error = Some("leftover of the previous movie".to_string());
        app.encode.autofit.running = true;
        let old_cell = app.encode.autofit.pass_gen.clone();
        let ctx = egui::Context::default();
        app.open_source(&ctx, std::path::PathBuf::from("Z:\\another-movie.mkv"));
        assert!(!app.encode.settings.filters.denoise.enabled);
        assert!(!app.encode.autofit.running);
        assert!(app.encode.autofit.report.is_none());
        assert!(app.encode.autofit.error.is_none());
        // The state carries a fresh cell (0); the cell a running thread of
        // the previous movie holds was bumped, so its send wrapper now
        // drops everything it still emits.
        assert_eq!(
            app.encode
                .autofit
                .pass_gen
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert_eq!(old_cell.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    /// The Video page's source-index row must render every state without
    /// a window: building (bar + fps + ETA + Cancel), pre-warmed ready,
    /// a failed pre-warm, and a cancelled one - the states a user can
    /// catch the moment a movie opens.
    #[test]
    fn video_page_renders_source_index_states() {
        let src = std::path::PathBuf::from("Z:\\essencoder-prewarm-render-test.mkv");
        let cases = vec![
            (43u8, 812.5f64, None),
            (100, 812.5, Some(Ok(266_165u64))),
            (
                12,
                0.0,
                Some(Err("the indexer stopped reporting (gave up)".to_string())),
            ),
            (7, 0.0, Some(Err("cancelled".to_string()))),
        ];
        for (percent, fps, finished) in cases {
            let _slot = index_prewarm::install_test_slot(&src, percent, fps, finished);
            let mut app = EssenCoderApp::default();
            app.encode.source = Some(src.clone());
            let ctx = crate::theme::test_context();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &ctx, Section::Video);
                });
            });
            out.textures_delta.clear();
        }
        index_prewarm::stop_current();
    }

    /// The Encode page must end at the bottom of the window, never past it:
    /// a past-the-edge layout clipped the "App log" header under the window
    /// border once. The tabbed log panel fills the remaining height by
    /// construction, so every tab is checked (the contents are what the
    /// panel draws, only one at a time - including the Commands tab with
    /// and without children: empty, it shows the what-would-run preview).
    #[test]
    fn encode_page_never_overflows_the_window_bottom() {
        for tab in [
            encode_tab::LogTab::Commands,
            encode_tab::LogTab::Encoder,
            encode_tab::LogTab::Vpy,
            encode_tab::LogTab::App,
        ] {
            for with_commands in [true, false] {
                let mut app = EssenCoderApp::default();
                app.encode.log_tab = tab;
                // The VapourSynth tab in both of its real states: a written
                // script (tall, to stress the panel) or a direct-read job.
                if tab == encode_tab::LogTab::Vpy {
                    app.encode.vpy_script = Some(if with_commands {
                        (
                            "vspipe -c y4m out.essencoder.vpy -".to_string(),
                            (0..20)
                                .map(|i| format!("clip = step_{i} # a long script line"))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    } else {
                        (String::new(), String::new())
                    });
                }
                for i in 0..7 {
                    app.log.push(format!("[2026-12-07] app line {i}"));
                }
                for i in 0..40 {
                    app.encode.encoder_log.push(format!("encoder line {i}"));
                }
                if with_commands {
                    for i in 0..6 {
                        app.encode.job_commands.push(encode_tab::JobCommand {
                            label: format!("scoring {i}"),
                            line: format!(
                                "vspipe -c y4m s{0}.vpy - | SvtAv1EncApp --preset 10 -o out.ivf -",
                                i
                            ),
                        });
                    }
                }
                let ctx = crate::theme::test_context();
                let mut input = egui::RawInput::default();
                let window_h = 700.0;
                input.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, window_h),
                ));
                let mut out = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        app.page(ui, &ctx, Section::Encode);
                        // The cursor sits after the last widget's trailing
                        // item spacing; allow that plus GUI rounding.
                        assert!(
                            ui.cursor().min.y <= window_h + ui.spacing().item_spacing.y + 1.0,
                            "tab {tab:?}: content reaches {:.1} past the {:.1}-px window",
                            ui.cursor().min.y,
                            window_h
                        );
                    });
                });
                out.textures_delta.clear();
            }
        }
    }

    /// Every page must render in the empty state - no source loaded, tools
    /// not installed, no profile yet. That is what a fresh portable folder
    /// shows first, and a panic there looks like "the app does not start".
    #[test]
    fn every_page_renders_when_empty() {
        let mut app = EssenCoderApp::default();
        let ctx = crate::theme::test_context();
        for section in Section::ALL {
            app.section = section;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx().clone();
                app.page(ui, &ctx, section);
            });
            // No painter in a test: the font/texture deltas are dropped on
            // purpose (epaint asserts they were handled otherwise).
            out.textures_delta.clear();
        }
    }

    /// The Tools page mid-"Check for updates": the button reads
    /// "Checking for updates..." (disabled, cycling dots) and every Latest
    /// column says "checking..." - a click must visibly do something even
    /// though the GitHub requests answer seconds apart.
    #[test]
    fn tools_page_renders_the_update_check_busy_state() {
        let mut app = EssenCoderApp {
            update_check_busy: true,
            ..Default::default()
        };
        let ctx = crate::theme::test_context();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            app.page(ui, &ctx, Section::Tools);
        });
        out.textures_delta.clear();
    }

    /// Same, with a source and every option turned on: the pages then show
    /// their full set of widgets (and the Video page all its detail cards).
    /// The overlapped grain analysis draws a second bar under the main one:
    /// the Encode page must lay out both lanes (counter and no-counter
    /// variants) and the queue's fixed-width bar variant must too.
    #[test]
    fn encode_page_renders_both_progress_lanes() {
        use essencoder_core::progress::{EncodeProgress, ProgressStage};
        let mut app = EssenCoderApp::default();
        app.encode.running = true;
        app.encode.started_at = Some(std::time::Instant::now());
        app.encode.progress = Some(EncodeProgress {
            frames_done: 800,
            frames_total: 1507,
            fps: 41.2,
            kbps: 0.0,
            size_mb: 0.0,
            is_analysis: true,
            stage: ProgressStage::Scoring,
            first_run: false,
        });
        let ctx = crate::theme::test_context();
        for grain in [
            EncodeProgress {
                frames_done: 610,
                frames_total: 1507,
                fps: 96.0,
                is_analysis: true,
                stage: ProgressStage::GrainTable,
                ..Default::default()
            },
            EncodeProgress {
                frames_done: 0,
                frames_total: 0,
                is_analysis: true,
                stage: ProgressStage::GrainTable,
                ..Default::default()
            },
            EncodeProgress {
                frames_done: 0,
                frames_total: 0,
                is_analysis: true,
                stage: ProgressStage::GrainScenes,
                ..Default::default()
            },
            EncodeProgress {
                // Scene cuts once SVT_SCD_PROGRESS drives the lane (real
                // numbers from the 2026-12-19 field capture).
                frames_done: 4067,
                frames_total: 266165,
                fps: 77.58,
                is_analysis: true,
                stage: ProgressStage::GrainScenes,
                ..Default::default()
            },
        ] {
            app.encode.grain_progress = Some(grain);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &ctx, Section::Encode);
                });
            });
            out.textures_delta.clear();
        }
        // Queue-row variant (the reported layout bug): with a running queue
        // job, the grain bar must land under the main bar and aligned with
        // it - never to its right, past the window edge.
        app.encode.running = false;
        app.queue.running_id = Some(1);
        app.queue.jobs = vec![essencoder_core::job::Job {
            id: 1,
            source: std::path::PathBuf::from("C:\\v\\Sample.mkv"),
            output: std::path::PathBuf::from("C:\\v\\Sample.av1.mkv"),
            settings: essencoder_core::encode::EncodeSettings::default(),
            state: essencoder_core::job::JobState::Running,
        }];
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Encode);
            });
        });
        out.textures_delta.clear();
        for shape in out.shapes.iter() {
            let vb = shape.shape.visual_bounding_rect();
            if !vb.is_finite() {
                continue; // Some shape kinds report no bounds (meshes).
            }
            assert!(
                vb.max.x <= 901.0,
                "shape past the right edge of the 900-px window: {vb:?}"
            );
        }
        // Queue-row variant (fixed width): same helper, sized bar.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            progress_ui::grain_progress_ui(
                ui,
                EncodeProgress {
                    frames_done: 610,
                    frames_total: 1507,
                    fps: 96.0,
                    is_analysis: true,
                    stage: ProgressStage::GrainTable,
                    ..Default::default()
                },
                Some(300.0),
            );
        });
        out.textures_delta.clear();
    }

    /// The preparation stages (HDR extraction, source indexing) must draw
    /// their lane whatever the state: sweep while silent, a real 0-100 %
    /// bar once LSMAS reports its first percent (Encode page and queue row).
    #[test]
    fn encode_page_renders_the_pre_stage_bars() {
        use essencoder_core::progress::{
            indexing_progress, stage_start, stage_start_first_run, ProgressStage,
        };
        // The labels are the contract with the user: they say what runs.
        assert_eq!(
            progress_ui::pre_stage_text(&stage_start(0, ProgressStage::HdrExtract), 12),
            "extracting the Dolby Vision / HDR10+ metadata - 12 s"
        );
        assert_eq!(
            progress_ui::pre_stage_text(&stage_start_first_run(0, ProgressStage::Indexing), 187),
            "building the source index (first run only) - 187 s"
        );
        assert_eq!(
            progress_ui::pre_stage_text(&stage_start(0, ProgressStage::Indexing), 1),
            "checking the source index - 1 s"
        );
        // Live index build with the ffprobe frame count: frames + fps.
        assert_eq!(
            progress_ui::pre_stage_text(&indexing_progress(37, Some(1000), 456.7, true), 4),
            "building the source index (first run only) - 370/1000 frames @ 457 fps - 4 s"
        );
        // Without the frame count: the plain percent LSMAS reported.
        assert_eq!(
            progress_ui::pre_stage_text(&indexing_progress(45, None, 0.0, false), 12),
            "checking the source index - 45% - 12 s"
        );
        // Main page: every preparation lane state must draw.
        let mut app = EssenCoderApp::default();
        app.encode.running = true;
        app.encode.stage_started_at = Some(std::time::Instant::now());
        let ctx = crate::theme::test_context();
        for p in [
            stage_start_first_run(0, ProgressStage::HdrExtract),
            stage_start_first_run(0, ProgressStage::Indexing),
            indexing_progress(45, Some(1000), 300.0, true),
            indexing_progress(8, None, 0.0, false),
        ] {
            app.encode.progress = Some(p);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &ctx, Section::Encode);
                });
            });
            out.textures_delta.clear();
        }
        // Queue row: the same lane inside the job list.
        app.encode.running = false;
        app.encode.progress = Some(indexing_progress(45, Some(1000), 300.0, true));
        app.queue.running_id = Some(1);
        app.queue.jobs = vec![essencoder_core::job::Job {
            id: 1,
            source: std::path::PathBuf::from("C:\\v\\Sample.mkv"),
            output: std::path::PathBuf::from("C:\\v\\Sample.av1.mkv"),
            settings: essencoder_core::encode::EncodeSettings::default(),
            state: essencoder_core::job::JobState::Running,
        }];
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Encode);
            });
        });
        out.textures_delta.clear();
    }

    #[test]
    fn every_page_renders_with_a_loaded_setup() {
        use essencoder_core::encode::{
            AudioMode, AudioSettings, AudioTrack, Container, GrainMode, RateControl, SubFile,
            SubMode, SubSettings, SubTrack, Zone,
        };
        use essencoder_core::probe::{Chapter, HdrInfo, MasteringDisplay, Track};

        let mut app = EssenCoderApp::default();
        app.encode.source = Some(std::path::PathBuf::from("C:\\v\\Sample.mkv"));
        app.encode.info = Some(essencoder_core::probe::VideoInfo {
            codec: "hevc".to_string(),
            width: 1920,
            height: 1080,
            bit_depth: 10,
            fps: 23.976,
            duration_secs: 7200.0,
            pix_fmt: "yuv420p10le".to_string(),
            format_name: "matroska,webm".to_string(),
            file_size_bytes: Some(18_932_115_622),
            profile: Some("Main 10@L5.1@High".to_string()),
            field_order: Some("progressive".to_string()),
            sample_aspect_ratio: Some("1:1".to_string()),
            chroma_location: Some("topleft".to_string()),
            audio: vec![Track {
                index: 1,
                codec: "dts".to_string(),
                profile: Some("DTS-HD MA".to_string()),
                language: Some("eng".to_string()),
                title: Some("Commentary".to_string()),
                default: true,
                forced: false,
                channels: Some(6),
                sample_rate: Some(48_000),
                bit_rate_kbps: Some(3891),
                duration_secs: Some(5803.9),
            }],
            subtitles: vec![
                Track {
                    index: 2,
                    codec: "srt".to_string(),
                    language: Some("fre".to_string()),
                    forced: true,
                    ..Default::default()
                },
                Track {
                    index: 3,
                    codec: "ass".to_string(),
                    language: Some("eng".to_string()),
                    title: Some("Commentary".to_string()),
                    ..Default::default()
                },
            ],
            chapters: vec![
                Chapter {
                    start_secs: 0.0,
                    title: Some("Opening".to_string()),
                },
                Chapter {
                    start_secs: 642.5,
                    title: None,
                },
            ],
            format_tags: vec![
                ("ENCODER".to_string(), "mkvmerge v86.0".to_string()),
                ("TITLE".to_string(), "Sample".to_string()),
            ],
            hdr: HdrInfo {
                hdr10: true,
                hdr10_plus: true,
                dovi_profile: Some(7),
                dovi_bl_compatibility: Some(6),
                mastering: Some(MasteringDisplay {
                    r_x: 13250,
                    r_y: 32500,
                    g_x: 7500,
                    g_y: 30000,
                    b_x: 16000,
                    b_y: 5000,
                    wp_x: 15635,
                    wp_y: 16500,
                    min_luminance: 1,
                    max_luminance: 10_000_000,
                }),
                max_cll: 1000,
                max_fall: 400,
                ..Default::default()
            },
            ..Default::default()
        });
        app.encode.settings.container = Container::Mkv;
        app.encode.settings.rate_control = RateControl::Vbr;
        app.encode.settings.grain.mode = GrainMode::Table;
        app.encode.settings.grain.table_diff = true;
        app.encode.settings.boost.enabled = true;
        app.encode.settings.filters.denoise.enabled = true;
        app.encode.settings.filters.resize.enabled = true;
        app.encode.settings.filters.crop = essencoder_core::crop::CropSettings {
            left: 2,
            top: 4,
            right: 2,
            bottom: 4,
        };
        app.encode.settings.zones.push(Zone {
            start: 0,
            end: 100,
            quality: 22.0,
        });
        // Audio page in Select mode: one chosen track with a delay (the
        // source's track #1), the Opus section open, so the checkboxes,
        // the delay widget and every Opus combo render.
        app.encode.settings.audio = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![AudioTrack {
                stream_index: 1,
                delay_ms: 250,
            }],
            opus: essencoder_core::encode::OpusSettings {
                reencode: true,
                // A non-default dynamics mode: the combo renders with a
                // chosen value (and the Balanced line exercises its help).
                dynamics: essencoder_core::encode::OpusDynamics::Balanced,
                ..Default::default()
            },
        };
        // Audio pass mid-run: the Audio page bar + the Encode page's
        // audio lane draw (the page and the job share this state). The
        // label carries the per-track live percentages.
        app.encode.audio_pass.running = true;
        app.encode.audio_pass.done = 2;
        app.encode.audio_pass.total = 6;
        app.encode.audio_pass.progress = 0.41;
        app.encode.audio_pass.label = "1: FLAC 63%  4: measure 12%".to_string();
        // Subtitles page in Select mode: the first source subtitle ticked
        // with a delay, and one external file added, so the checkboxes, the
        // delay widget and the file row all draw.
        app.encode.settings.subs = SubSettings {
            mode: SubMode::Select,
            tracks: vec![SubTrack {
                stream_index: 2,
                delay_ms: 300,
            }],
            external: vec![SubFile {
                path: std::path::PathBuf::from("C:\\subs\\Commentary.srt"),
                delay_ms: 0,
            }],
        };
        // Muxing page: a track scan (mkvmerge's view) plus one edited
        // row and one move, so the table, arrows and every combo draw.
        app.encode.mkv_tracks = Some(vec![
            essencoder_core::encode::MkvTrack {
                tid: 0,
                kind: "video".to_string(),
                codec: "AV1".to_string(),
                language: None,
                default_track: true,
                forced_track: false,
                name: None,
            },
            essencoder_core::encode::MkvTrack {
                tid: 1,
                kind: "audio".to_string(),
                codec: "DTS".to_string(),
                language: Some("eng".to_string()),
                default_track: true,
                forced_track: false,
                name: Some("Commentary".to_string()),
            },
            essencoder_core::encode::MkvTrack {
                tid: 2,
                kind: "subtitles".to_string(),
                codec: "SRTsub".to_string(),
                language: Some("fre".to_string()),
                default_track: false,
                forced_track: true,
                name: None,
            },
        ]);
        app.encode.settings.mux.order = vec![essencoder_core::encode::MuxTarget::Source(1)];
        app.encode
            .settings
            .mux
            .override_mut(&essencoder_core::encode::MuxTarget::Video)
            .default_flag = Some(false);
        // Crop page: a full-frame preview so the interactive 1:1 view,
        // the pan sliders and the crop-line overlay all draw.
        app.encode.crop.preview_frame = Some(essencoder_core::crop::CroppedFrame {
            width: 320,
            height: 180,
            rgb: vec![9; 320 * 180 * 3],
        });
        // Denoise page Auto section with a finished probe (from the cache):
        // the suggestion line, the measured-frames note, the ladder, the
        // "Use this strength" picker - and the 1:1 comparison pictures
        // (reference + one per measured rung), with their textures
        // pre-loaded (same key) so the picker row draws.
        app.encode.autofit.report = Some(autofit_pass::AutofitReport {
            decision: essencoder_core::autofit::AutoFitDecision {
                denoise: true,
                sigma: 2.0,
                shrink_pct: 12.8,
                xpsnr_y2: Some(43.1),
                xpsnr_y3: Some(41.2),
                ladder: vec![
                    essencoder_core::autofit::LadderPoint {
                        sigma: 2.0,
                        shrink_pct: 11.0,
                        qual: Some(43.1),
                    },
                    essencoder_core::autofit::LadderPoint {
                        sigma: 3.0,
                        shrink_pct: 15.6,
                        qual: Some(41.2),
                    },
                    essencoder_core::autofit::LadderPoint {
                        sigma: 4.0,
                        shrink_pct: 20.4,
                        qual: Some(39.5),
                    },
                ],
                chosen: Some(3.0),
                reason: "grainy film (-12.8% grain): suggested luma-only sigma 2.0".to_string(),
            },
            cached: true,
            frames: vec![120, 480, 960, 1440, 1920],
            samples: Some(autofit_pass::AutofitSamples {
                info: essencoder_core::autofit::SampleInfo {
                    frame: 960,
                    region: [960, 540, 480, 270],
                    // The measured kinds plus the app-side "Your settings"
                    // slot (rendered on click, no cached file).
                    kinds: ["off", "s2", "s3", "s4", "custom"]
                        .iter()
                        .map(|k| k.to_string())
                        .collect(),
                },
                paths: ["off", "s2", "s3", "s4"]
                    .iter()
                    .map(|k| {
                        std::path::PathBuf::from(format!("data/autofitcache/fake.sample-{k}.ppm"))
                    })
                    .chain(std::iter::once(std::path::PathBuf::new()))
                    .collect(),
            }),
            source: std::path::PathBuf::from("Test-samples/fake.mkv"),
            signature: "autofit-v3-crop=none-hdr=false".to_string(),
            cache_dir: std::path::PathBuf::from("data/autofitcache"),
        });
        let ctx = crate::theme::test_context();
        let tex = |name: &str| {
            ctx.load_texture(
                name,
                egui::ColorImage::from_rgb([8, 8], &[7u8; 8 * 8 * 3]),
                egui::TextureOptions::NEAREST,
            )
        };
        app.encode.autofit.sample_tex = Some(autofit_pass::AutofitSampleTex {
            pics: ["test-off", "test-s2", "test-s3", "test-s4"]
                .iter()
                .map(|n| Some(tex(n)))
                // The "your settings" slot has no small cached picture.
                .chain(std::iter::once(None))
                .collect(),
        });
        app.encode.autofit.sample_key = Some(std::path::PathBuf::from(
            "data/autofitcache/fake.sample-off.ppm",
        ));
        // The picker opens on the remembered pick (sigma 3.0 = index 3).
        app.encode.autofit.sample_sel = 3;
        // The full-frame pan: a finished master batch for the SAME report
        // (the key matches the reference picture), kind 3 uploaded and
        // pannable, kinds 2/3 unrendered -> they stay on their small
        // picture (the fallback branch draws too).
        app.encode.autofit.masters = Some(autofit_pass::MastersState {
            key: std::path::PathBuf::from("data/autofitcache/fake.sample-off.ppm"),
            paths: vec![
                std::path::PathBuf::from("data/autofit-masters/af-master-off.ppm"),
                std::path::PathBuf::new(),
                std::path::PathBuf::new(),
                std::path::PathBuf::from("data/autofit-masters/af-master-s4.ppm"),
                // The "your settings" master: rendered on its own click.
                std::path::PathBuf::new(),
            ],
            tex: vec![
                None,
                None,
                None,
                {
                    // Half the fixture's frame is plenty: the draw cuts its
                    // window from the TEXTURE's resolution (pan 0.5/0.25 on
                    // a 1024x576 master lands inside, like on real footage).
                    let mut big = vec![7u8; 1024 * 576 * 3];
                    big[0] = 200;
                    Some(ctx.load_texture(
                        "test-master-s4",
                        egui::ColorImage::from_rgb([1024, 576], &big),
                        egui::TextureOptions::NEAREST,
                    ))
                },
                None,
            ],
            custom_label: Some(
                "FFT3D exactly as the encoder would run it now: FFT3D(clip, sigma=2.5, \
                 planes=[0]) - Resize is deliberately NOT applied, so the pictures stay \
                 pixel-aligned"
                    .to_string(),
            ),
            full: true,
        });
        app.encode.autofit.pan_x = 0.5;
        app.encode.autofit.pan_y = 0.25;
        for section in Section::ALL {
            app.section = section;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx().clone();
                app.page(ui, &ctx, section);
            });
            // No painter in a test: the font/texture deltas are dropped on
            // purpose (epaint asserts they were handled otherwise).
            out.textures_delta.clear();
        }
        // The Auto section's other two states: running (spinner + bar +
        // Cancel) and a failed analysis.
        app.encode.autofit.report = None;
        app.encode.autofit.running = true;
        app.encode.autofit.total = 36;
        app.encode.autofit.done = 12;
        app.encode.autofit.label = "test frame 960 - candidate y2".to_string();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Denoise);
            });
        });
        out.textures_delta.clear();
        app.encode.autofit.running = false;
        app.encode.autofit.error = Some("ffmpeg not installed - use the Tools page".to_string());
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Denoise);
            });
        });
        out.textures_delta.clear();
        // A master batch rendering: spinner + step label + Stop (the
        // small pictures stay visible underneath, nothing else changes).
        app.encode.autofit.error = None;
        app.encode.autofit.masters_busy = true;
        app.encode.autofit.label = "full-frame picture s2 (2 of 4)".to_string();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Denoise);
            });
        });
        out.textures_delta.clear();
        // The "Your settings" slot selected while it has no master of its
        // own: its own Render button and the "(not rendered yet)" line
        // draw, and the picker's apply button is disabled (that picture
        // carries no measurable sigma - the unit test in autofit.rs pins
        // `sample_filter_call(CUSTOM_KIND) == None`).
        app.encode.autofit.masters_busy = false;
        app.encode.autofit.sample_sel = 4;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Denoise);
            });
        });
        out.textures_delta.clear();
    }

    /// The Grain page in both Table/Auto regimes: with FFT3D on the external
    /// analysis runs, with it off the amber "the analysis will not run" line
    /// draws instead (`GrainSettings::table_analysis_needed` decides, and the
    /// page reads exactly that - the unit tests pin the rule).
    #[test]
    fn grain_page_renders_both_table_regimes() {
        let ctx = crate::theme::test_context();
        for denoise in [false, true] {
            let mut app = EssenCoderApp::default();
            app.encode.settings.grain.mode = essencoder_core::encode::GrainMode::Table;
            app.encode.settings.grain.table_diff = false;
            app.encode.settings.grain.overlap_scoring = true;
            app.encode.settings.filters.denoise.enabled = denoise;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &c, Section::Grain);
                });
            });
            out.textures_delta.clear();
        }
    }

    /// The HDR page in the states a user meets it: no source
    /// read yet (auto = nothing found), a probed HDR10 + DV + HDR10+ hybrid
    /// with every row on auto, forced values with a half-typed
    /// mastering text (red note, `auto` resets), a "use my file" path that
    /// is not there, a ticked box with no file chosen yet, and the two
    /// states of the standalone extraction pass (running, then finished
    /// with its result lines).
    #[test]
    fn hdr_page_renders_its_states() {
        let ctx = crate::theme::test_context();
        for state in 0..7u8 {
            let mut app = EssenCoderApp::default();
            if state >= 1 {
                let mut info = essencoder_core::probe::VideoInfo {
                    color_primaries: Some("bt2020".to_string()),
                    color_transfer: Some("smpte2084".to_string()),
                    color_matrix: Some("bt2020nc".to_string()),
                    color_range: Some("tv".to_string()),
                    ..Default::default()
                };
                info.hdr.hdr10 = true;
                info.hdr.hdr10_plus = true;
                info.hdr.dovi_profile = Some(7);
                info.hdr.mastering = Some(essencoder_core::probe::MasteringDisplay {
                    r_x: 35400,
                    r_y: 14600,
                    g_x: 8500,
                    g_y: 39850,
                    b_x: 6550,
                    b_y: 2300,
                    wp_x: 15635,
                    wp_y: 16450,
                    min_luminance: 1,
                    max_luminance: 10000000,
                });
                info.hdr.max_cll = 600;
                info.hdr.max_fall = 180;
                app.encode.info = Some(info);
            }
            if state == 2 {
                app.encode.settings.hdr.primaries = Some(9);
                app.encode.settings.hdr.chroma_sample = Some(2);
                app.encode.settings.hdr.mastering = Some("G(0.3,0.6)B(".to_string());
                app.encode.settings.hdr.content_light = Some("600,180".to_string());
                // A custom RPU path that exists on disk: no red note.
                let rpu = std::env::temp_dir().join("essencoder-hdr-test.rpu");
                std::fs::write(&rpu, b"placeholder").unwrap();
                app.encode.settings.hdr.custom_rpu = Some(rpu.display().to_string());
            }
            if state == 3 {
                // The same row with a path that is not there: the red note
                // draws (the worker would log the same fallback).
                app.encode.settings.hdr.custom_rpu = Some("D:\\nowhere\\missing.rpu".to_string());
                app.encode.settings.hdr.custom_hdr10plus_json =
                    Some("D:\\nowhere\\missing.json".to_string());
            }
            if state == 4 {
                // Ticked but no file chosen yet: the row says the source's
                // layer is used, and this still counts as "no edit".
                app.encode.settings.hdr.custom_rpu = Some(String::new());
            }
            if state >= 5 {
                // The standalone extraction pass: the page only shows a
                // slot whose source is the current one, so the fixture
                // needs both. The paths display only - nothing reads them.
                let src = std::path::PathBuf::from("C:\\test\\hdr-extract-slot.mkv");
                app.encode.source = Some(src.clone());
                if state == 5 {
                    super::hdr_extract_pass::install_slot_for_test(src, None, vec![], false);
                } else {
                    super::hdr_extract_pass::install_slot_for_test(
                        src,
                        Some(super::hdr_extract_pass::HdrResult {
                            dovi: Some(std::path::PathBuf::from("C:\\test\\hdrcache\\rpu-abc.bin")),
                            hdr10plus: None,
                        }),
                        vec![
                            "extracting the DV layer: cached hit".to_string(),
                            "HDR10+ metadata: none found in this stream".to_string(),
                        ],
                        true,
                    );
                }
            }
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &c, Section::Hdr);
                });
            });
            out.textures_delta.clear();
        }
        // The extraction slot lives in a process-wide registry: drop it so
        // later tests never see this fixture's source.
        super::hdr_extract_pass::stop_current();
    }

    /// The "Preview the command line" snapshot of the AV1 page: fast pass
    /// and final encode of one piped hybrid job, the run-time files marked
    /// TBD, the custom option folded exactly as the encoder reads it
    /// (last value wins), the "don't embed" choice dropping the flag -
    /// and the preview block then drawing without a window.
    #[test]
    fn av1_command_preview_marks_the_run_time_values() {
        let mut app = EssenCoderApp::default();
        app.encode.source = Some(std::path::PathBuf::from("D:\\movies\\Film.mkv"));
        app.encode.output = "D:\\movies\\Film-av1.mkv".to_string();
        let mut info = essencoder_core::probe::VideoInfo {
            color_primaries: Some("bt2020".to_string()),
            color_transfer: Some("smpte2084".to_string()),
            color_matrix: Some("bt2020nc".to_string()),
            color_range: Some("tv".to_string()),
            ..Default::default()
        };
        info.hdr.hdr10 = true;
        info.hdr.hdr10_plus = true;
        info.hdr.dovi_profile = Some(8);
        app.encode.info = Some(info);
        app.encode.settings.boost.enabled = true;
        // FFT3D on: forces the pipe and makes the grain table analysis run.
        app.encode.settings.filters.denoise.enabled = true;
        app.encode.settings.grain.mode = essencoder_core::encode::GrainMode::Table;
        app.encode.settings.custom_args = "--crf 26".to_string();
        let (fast, last, notes) = app.command_preview_snapshot().expect("source + output set");
        let fast = fast.expect("Auto-Boost on gives a fast-pass line");
        // The authors' rate control, the job's temp folder, no grain and
        // no zones in this pass.
        assert!(
            fast.contains("--preset 10") && fast.contains("fastpass.ivf"),
            "{fast}"
        );
        assert!(
            !fast.contains("--film-grain") && !fast.contains("--fgs"),
            "{fast}"
        );
        assert!(!fast.contains("--zones"), "{fast}");
        // FFT3D on: both lines read the vspipe stream.
        assert!(
            fast.starts_with("vspipe -c y4m ") && last.starts_with("vspipe -c y4m "),
            "{last}"
        );
        // Flags for the files the job writes while it runs, beside the
        // probed ones.
        assert!(last.contains("--zones TBD"), "{last}");
        assert!(last.contains("--fgs-table TBD"), "{last}");
        assert!(last.contains("--dolby-vision-rpu TBD"), "{last}");
        assert!(last.contains("--hdr10plus-json TBD"), "{last}");
        assert!(last.contains("--color-primaries 9"), "{last}");
        // The custom --crf 26 wins: the generated value is gone, folded
        // the way the encoder reads the real line, and a note says so.
        assert!(last.ends_with("--crf 26"), "{last}");
        assert!(
            !last.contains("--crf 28"),
            "earlier duplicate must fold: {last}"
        );
        assert!(
            notes.iter().any(|n| n.contains("your --crf replaces")),
            "{notes:?}"
        );
        assert!(notes.iter().any(|n| n.contains("TBD --zones")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("mkvmerge")), "{notes:?}");
        // A custom RPU file that exists replaces the source's layer: the
        // path shows instead of TBD, with its own note.
        let rpu = std::env::temp_dir().join("essencoder-preview-test.rpu");
        std::fs::write(&rpu, b"placeholder").unwrap();
        app.encode.settings.hdr.custom_rpu = Some(rpu.display().to_string());
        let (fast, last, notes) = app.command_preview_snapshot().unwrap();
        assert!(fast.is_some(), "Auto-Boost on still gives a fast pass");
        assert!(
            last.contains(&format!("--dolby-vision-rpu {}", rpu.display())),
            "{last}"
        );
        assert!(
            notes.iter().any(|n| n.contains("your custom RPU file")),
            "{notes:?}"
        );
        assert!(last.contains("--hdr10plus-json TBD"), "{last}");
        // A path that is not there falls back to the source's extraction,
        // and the preview says so.
        app.encode.settings.hdr.custom_rpu = Some("D:\\nowhere\\missing.rpu".to_string());
        let (_, last, notes) = app.command_preview_snapshot().unwrap();
        assert!(last.contains("--dolby-vision-rpu TBD"), "{last}");
        assert!(
            notes.iter().any(|n| n.contains("not a readable file")),
            "{notes:?}"
        );
        // And the preview block renders with its notes.
        app.encode.settings.hdr.custom_rpu = None;
        let (fast, last, notes) = app.command_preview_snapshot().unwrap();
        app.av1.preview = Some((fast, last));
        app.av1.preview_notes = notes;
        let ctx = crate::theme::test_context();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let c = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &c, Section::Av1);
            });
        });
        out.textures_delta.clear();
    }
    /// while unarmed, the countdown while a plan waits. (The fire logic
    /// itself is `queue_tick`, tested through its pure time maths in
    /// `core::job::seconds_until` - firing it here would spawn a worker.)
    #[test]
    fn encode_page_renders_the_scheduled_start_row() {
        let mut app = EssenCoderApp::default();
        app.queue.jobs.push(essencoder_core::job::Job {
            id: 3,
            ..Default::default()
        });
        app.queue.sched_hh = 23;
        app.queue.sched_mm = 30;
        let ctx = crate::theme::test_context();
        for armed in [false, true] {
            app.queue.schedule = armed.then_some(queue_tab::ScheduledStart {
                at: std::time::Instant::now() + std::time::Duration::from_secs(9000),
                tomorrow: true,
            });
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &ctx, Section::Encode);
                });
            });
            out.textures_delta.clear();
        }
    }

    /// X during an encode must cancel the close (the real window stays) and
    /// open the confirmation dialog. `run_logic` feeds the OS close event,
    /// exactly like eframe's `logic` pass does.
    #[test]
    fn close_x_while_encoding_cancels_and_opens_the_dialog() {
        for (running, queue_job, audio, analysis, audio_q, name) in [
            (true, false, false, false, false, "Encode-tab run"),
            (false, true, false, false, false, "queue job"),
            (
                false,
                false,
                true,
                false,
                false,
                "audio encode on the Audio page",
            ),
            (
                false,
                false,
                false,
                true,
                false,
                "film analysis on the Denoise page",
            ),
            (
                false,
                false,
                false,
                false,
                true,
                "audio queue with waiting entries",
            ),
        ] {
            let mut app = EssenCoderApp::default();
            app.encode.running = running;
            if queue_job {
                app.queue.running_id = Some(7);
            }
            app.encode.audio_pass.running = audio;
            app.encode.autofit.running = analysis;
            if audio_q {
                app.encode
                    .audio_queue
                    .inner
                    .lock()
                    .unwrap()
                    .entries
                    .push(audio_pass::test_entry(
                        "A",
                        "s1",
                        audio_pass::EntryState::Waiting,
                    ));
            }
            let ctx = crate::theme::test_context();
            let mut input = egui::RawInput::default();
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            let out = ctx.run_logic(&input, |ctx| app.close_guard(ctx));
            let cancelled = out
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|cmds| cmds.contains(&egui::ViewportCommand::CancelClose));
            assert!(cancelled, "{name}: the close must be cancelled");
            let msg = app.confirm_close.expect("{name}: the dialog must open");
            if audio_q {
                // The user's rule: the queue (waiting entries included)
                // names itself in the dialog, with what is still left.
                assert!(msg.contains("audio queue"), "{name}: {msg}");
                assert!(msg.contains("1"), "{name}: the count must show: {msg}");
            }
        }
    }

    /// "Stop queue" (and the dialog's Quit anyway, which calls it): the
    /// running entry's flag is raised and every waiting entry is dropped -
    /// nothing stays pending behind a stopped queue.
    #[test]
    fn stop_audio_queue_cancels_running_and_waiting() {
        let mut app = EssenCoderApp::default();
        {
            let mut q = app.encode.audio_queue.inner.lock().unwrap();
            q.entries.push(audio_pass::test_entry(
                "A",
                "s1",
                audio_pass::EntryState::Running,
            ));
            q.entries.push(audio_pass::test_entry(
                "B",
                "s2",
                audio_pass::EntryState::Waiting,
            ));
            q.entries.push(audio_pass::test_entry(
                "C",
                "s3",
                audio_pass::EntryState::Done,
            ));
        }
        app.stop_audio_queue();
        let q = app.encode.audio_queue.inner.lock().unwrap();
        assert_eq!(
            q.entries
                .iter()
                .map(|e| e.state.clone())
                .collect::<Vec<_>>(),
            vec![
                audio_pass::EntryState::Running, // the engine records the cancel when the pass stops
                audio_pass::EntryState::Cancelled,
                audio_pass::EntryState::Done, // finished rows stay for the user
            ]
        );
        assert!(
            q.entries[0].cancel.is_cancelled(),
            "the running entry was signalled"
        );
    }

    /// With nothing running, X closes straight away: no CancelClose, no
    /// dialog - the guard only ever fires for real work.
    #[test]
    fn close_x_when_idle_is_not_cancelled() {
        let mut app = EssenCoderApp::default();
        let ctx = crate::theme::test_context();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        let out = ctx.run_logic(&input, |ctx| app.close_guard(ctx));
        let cancelled = out
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|cmds| cmds.contains(&egui::ViewportCommand::CancelClose));
        assert!(!cancelled, "an idle app must close");
        assert!(app.confirm_close.is_none());
    }

    /// The dialog draws over the Encode page without panicking, and just
    /// sitting there (no click) leaves it open.
    #[test]
    fn close_confirm_dialog_renders() {
        let mut app = EssenCoderApp::default();
        app.encode.running = true;
        app.confirm_close = Some("An encode is running".to_string());
        let ctx = crate::theme::test_context();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default().show(ui, |ui| {
                app.page(ui, &ctx, Section::Encode);
            });
            app.close_confirm_ui(&ctx);
        });
        out.textures_delta.clear();
        assert!(
            app.confirm_close.is_some(),
            "no click: the dialog stays open"
        );
    }

    /// An artifact nothing vouched for has to be presented clearly (its hash
    /// readable and copyable) and a "Cancel" must really forget it.
    #[test]
    fn the_tools_page_asks_about_an_unknown_fingerprint() {
        let plan = UpdatePlan {
            tool_id: "test-unknown".into(),
            display_name: "Test tool".into(),
            action: "install",
            current_version: None,
            current_tag: None,
            latest_tag: "9.9".into(),
            asset_name: "essencoder-test-unknown.zip".into(),
            url: "https://example.invalid/essencoder-test-unknown.zip".into(),
            size: 0,
            install_dir: "test-unknown".into(),
            binaries: vec![],
            prune_unlisted: false,
            checksum_asset: None,
            checksum_url: None,
        };
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let mut app = EssenCoderApp {
            pending_fingerprint: Some((plan, sha.to_string())),
            ..Default::default()
        };
        let ctx = crate::theme::test_context();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx().clone();
            app.page(ui, &ctx, Section::Tools);
        });
        out.textures_delta.clear();
        assert!(
            app.pending_fingerprint.is_some(),
            "no click: the question stays on screen"
        );

        // Declining forgets it and logs why (the file itself is a test-only
        // name, `discard_download` simply finds nothing to delete).
        app.decline_fingerprint();
        assert!(app.pending_fingerprint.is_none());
        assert!(
            app.log.iter().any(|l| l.contains("NOT installed")),
            "the refusal must be in the log: {:?}",
            app.log
        );
    }

    #[test]
    fn pausing_needs_the_final_encode_and_says_so_without_it() {
        // The button is dead before the worker reports the encoder pid -
        // clicking the code path anyway must log the truth, never freeze a
        // scoring worker or change state.
        let mut app = EssenCoderApp::default();
        app.toggle_pause_encode();
        assert!(!app.encode.paused);
        assert!(
            app.log
                .iter()
                .any(|l| l.contains("the final encode has not started yet")),
            "{:?}",
            app.log
        );
    }

    #[test]
    fn a_frozen_job_resumes_and_a_cancel_always_unfreezes_it() {
        if !cfg!(windows) {
            return;
        }
        // A real child plays the encoder's role (the runner's own test proves
        // the freeze works on it): pause -> frozen, resume -> running, and the
        // cancel helper unfreezes a still-paused job and never keeps claiming
        // a pause it no longer holds.
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 5 127.0.0.1 > nul & exit 0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawning cmd");
        let mut app = EssenCoderApp::default();
        app.encode.running = true;
        app.encode.encoder_pid = Some(child.id());

        app.toggle_pause_encode();
        assert!(app.encode.paused, "the freeze must show as paused");
        assert!(app.log.iter().any(|l| l.contains("encode paused")));
        app.toggle_pause_encode();
        assert!(!app.encode.paused, "the resume must clear the flag");
        assert!(app.log.iter().any(|l| l.contains("encode resumed")));

        // Pause again and cancel: `resume_before_kill` unfreezes (the kills
        // themselves run on empty pid slots here) and clears the state.
        app.toggle_pause_encode();
        assert!(app.encode.paused);
        app.resume_before_kill();
        assert!(!app.encode.paused, "a cancel never leaves a pause behind");
        assert!(!app.log.iter().any(|l| l.contains("did not answer")));

        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn the_encode_page_and_its_queue_draw_in_every_pause_state() {
        use essencoder_core::progress::{stage_start, ProgressStage};
        // Three states of the same control: dead (no encoder yet), running,
        // and frozen. The page AND its queue row must draw all three (the
        // queue row carries the same bar text), and the bar label the two
        // share must say "paused" only in the third (`paused_word` itself is
        // unit-tested in progress_ui).
        for (pid, paused) in [(None, false), (Some(4242), false), (Some(4242), true)] {
            let mut app = EssenCoderApp::default();
            app.encode.running = pid.is_some();
            app.encode.encoder_pid = pid;
            app.encode.paused = paused;
            let mut p = stage_start(500, ProgressStage::Encode);
            p.frames_done = 180;
            p.fps = 40.0;
            app.encode.progress = Some(p);
            app.queue.running_id = pid.map(|_| 7);
            app.queue.jobs = vec![essencoder_core::job::Job {
                id: 7,
                source: std::path::PathBuf::from("C:\\v\\Sample.mkv"),
                output: std::path::PathBuf::from("C:\\v\\Sample.av1.mkv"),
                settings: essencoder_core::encode::EncodeSettings::default(),
                state: essencoder_core::job::JobState::Running,
            }];
            let ctx = crate::theme::test_context();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    app.page(ui, &ctx, Section::Encode);
                });
            });
            out.textures_delta.clear();
            // No glyph-to-string reader in this egui (glyph ids are not
            // ASCII), so the state is verified through what the page keeps:
            // the flag the button toggles from, and the bar text the page
            // built for it (`paused_word` is unit-tested separately).
            assert_eq!(app.encode.paused, paused);
            assert_eq!(app.encode.encoder_pid, pid);
            let p = app.encode.progress.unwrap();
            assert_eq!(
                progress_ui::paused_word(&p, app.encode.paused),
                if paused { "paused - " } else { "" }
            );
        }
    }
}
