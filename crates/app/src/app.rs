//! Application state, worker-thread plumbing and the tab bar.

mod av1_tab;
mod boost_passes;
mod boost_tab;
mod crop_tab;
mod denoise_tab;
mod encode_tab;
mod grain_tab;
mod queue_tab;
mod resize_tab;
mod tools_tab;
mod video_tab;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use essencoder_core::{AppSettings, ToolManifest};
use essencoder_tools::discover::ToolStatus;
use essencoder_tools::install::InstallReport;
use essencoder_tools::update::UpdatePlan;

pub use encode_tab::EncodeDoneReport;
use encode_tab::EncodeState;
pub(crate) use encode_tab::{spawn_worker, EncodeRun};
use essencoder_core::probe::VideoInfo;
use essencoder_core::progress::EncodeProgress;
use queue_tab::QueueState;

/// Messages from background workers (network + installs + encoding).
pub enum WorkerEvent {
    Plans(Vec<UpdatePlan>),
    Variants(Vec<String>),
    Progress {
        bytes: u64,
    },
    Installed(Box<InstallReport>),
    Error {
        context: String,
        error: String,
    },
    Info(String),
    Probe(Result<Box<VideoInfo>, String>),
    /// Black bar detection result (None = nothing detected).
    CropDetect(Result<Option<essencoder_core::crop::CropSettings>, String>),
    /// One decoded cropped preview frame.
    CropPreview(Result<essencoder_core::crop::CroppedFrame, String>),
    EncodeLine(String),
    EncodeProgress(EncodeProgress),
    /// Frame-count fallback for the progress bar (piped input).
    EncodeTotalHint(u64),
    EncodeDone(Box<EncodeDoneReport>),
}

/// Left-sidebar pages, in pipeline order: tools first, then the source,
/// the processing chain (crop / denoise / resize), the codec settings
/// (AV1, grain, Auto-Boost) and finally the encode with its queue.
#[derive(PartialEq, Clone, Copy)]
enum Section {
    Tools,
    Video,
    Crop,
    Denoise,
    Resize,
    Av1,
    Grain,
    AutoBoost,
    Encode,
}

impl Section {
    const ALL: [Section; 9] = [
        Section::Tools,
        Section::Video,
        Section::Crop,
        Section::Denoise,
        Section::Resize,
        Section::Av1,
        Section::Grain,
        Section::AutoBoost,
        Section::Encode,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Tools => "Tools",
            Section::Video => "Video",
            Section::Crop => "Crop",
            Section::Denoise => "Denoise",
            Section::Resize => "Resize",
            Section::Av1 => "AV1",
            Section::Grain => "Grain",
            Section::AutoBoost => "Auto-Boost",
            Section::Encode => "Encode",
        }
    }
}

pub struct EssenCoderApp {
    manifest: ToolManifest,
    manifest_error: Option<String>,
    statuses: Vec<ToolStatus>,
    settings: AppSettings,
    plans: Vec<UpdatePlan>,
    /// CPU variants published by the encoder repo (for the picker).
    variants: Vec<String>,
    busy: Option<String>,
    progress_bytes: u64,
    log: Vec<String>,
    section: Section,
    encode: EncodeState,
    queue: QueueState,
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
        let statuses =
            essencoder_tools::discover_tools(&manifest, &essencoder_tools::paths::tools_dir());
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
        Self {
            manifest,
            manifest_error,
            statuses,
            settings,
            plans: Vec::new(),
            variants: Vec::new(),
            busy: None,
            progress_bytes: 0,
            log: Vec::new(),
            section: Section::Tools,
            encode,
            queue,
            rx,
            tx,
        }
    }
}

impl EssenCoderApp {
    fn push_log(&mut self, line: impl Into<String>) {
        let stamp = essencoder_tools::install::now_utc_ish();
        self.log.push(format!("[{stamp}] {}", line.into()));
        let overflow = self.log.len().saturating_sub(200);
        if overflow > 0 {
            self.log.drain(..overflow);
        }
    }

    fn rescan(&mut self) {
        self.plans.clear();
        self.refresh_statuses();
    }

    /// Re-probe the tools folder without discarding pending update plans
    /// (used after an install, so the remaining updates stay visible).
    fn refresh_statuses(&mut self) {
        self.statuses =
            essencoder_tools::discover_tools(&self.manifest, &essencoder_tools::paths::tools_dir());
        self.push_log("scanned tools/ folder");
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
            // Tools tab can offer them as a dropdown.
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
            ctx.request_repaint();
        });
    }

    fn start_install(&mut self, ctx: &egui::Context, plan: UpdatePlan) {
        if self.busy.is_some() {
            return;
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
            let result = essencoder_tools::install::install_release(
                &plan,
                &tools_root,
                &data_dir,
                &mut on_progress,
            );
            match result {
                Ok(report) => tx.send(WorkerEvent::Installed(Box::new(report))).ok(),
                Err(err) => tx
                    .send(WorkerEvent::Error {
                        context: format!("install {}", plan.tool_id),
                        error: format!("{err:#}"),
                    })
                    .ok(),
            }
        });
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        let mut repaint = false;
        while let Ok(event) = self.rx.try_recv() {
            repaint = true;
            match event {
                WorkerEvent::Plans(plans) => {
                    let count = plans.len();
                    self.plans = plans;
                    self.push_log(format!("update check finished: {count} tool(s) available"));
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
                    self.push_log(format!("sha256 {}", report.sha256));
                    self.busy = None;
                    self.plans.retain(|p| p.tool_id != report.tool_id);
                    self.refresh_statuses();
                }
                WorkerEvent::Error { context, error } => {
                    self.push_log(format!("ERROR [{context}]: {error}"));
                    self.busy = None;
                }
                WorkerEvent::Info(text) => self.push_log(text),
                WorkerEvent::Probe(result) => self.handle_probe(result),
                WorkerEvent::CropDetect(result) => self.handle_crop_detect(result),
                WorkerEvent::CropPreview(result) => self.handle_crop_preview(result),
                WorkerEvent::EncodeLine(line) => self.encode.push_line(line),
                WorkerEvent::EncodeProgress(progress) => {
                    self.encode.progress = Some(progress);
                }
                WorkerEvent::EncodeTotalHint(total) => {
                    self.encode.total_hint = Some(total);
                }
                WorkerEvent::EncodeDone(report) => match report.job_id {
                    Some(_) => self.handle_queue_done(*report, ctx),
                    None => self.handle_encode_done(*report),
                },
            }
        }
        if repaint {
            ctx.request_repaint();
        }
    }
}

impl eframe::App for EssenCoderApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::bottom("status").show(ui, |ui| {
            let ready = self
                .statuses
                .iter()
                .filter(|s| !s.optional && s.installed)
                .count();
            let required = self.statuses.iter().filter(|s| !s.optional).count();
            ui.label(format!(
                "{ready}/{required} required tools ready    |    {}",
                essencoder_tools::paths::tools_dir().display()
            ));
        });
        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(124.0)
            .show(ui, |ui| {
                ui.add_space(2.0);
                for section in Section::ALL {
                    ui.selectable_value(&mut self.section, section, section.label())
                        .on_hover_text(section_hint(section));
                }
            });
        egui::CentralPanel::default().show(ui, |ui| match self.section {
            Section::Tools => self.tools_tab(ui, &ctx),
            Section::Video => self.video_tab(ui, &ctx),
            Section::Crop => self.crop_tab(ui),
            Section::Denoise => self.denoise_tab(ui),
            Section::Resize => self.resize_tab(ui),
            Section::Av1 => self.av1_tab(ui),
            Section::Grain => self.grain_tab(ui),
            Section::AutoBoost => self.boost_tab(ui),
            Section::Encode => self.encode_page(ui, &ctx),
        });
    }
}

/// One-liners shown when hovering the sidebar entries.
fn section_hint(section: Section) -> &'static str {
    match section {
        Section::Tools => "bundled tools: versions and updates",
        Section::Video => "open a source file, inspect its characteristics",
        Section::Crop => "remove black bars (detect + big preview)",
        Section::Denoise => "FFT3dNeoCL GPU denoise parameters",
        Section::Resize => "target size and kernel, filter order",
        Section::Av1 => "codec: speed, tune, container, rate control",
        Section::Grain => "encoder grain: film grain, photon noise, grain tables",
        Section::AutoBoost => "per-scene quality equalising (CRF zones)",
        Section::Encode => "queue, progress, command line and encoder log",
    }
}
