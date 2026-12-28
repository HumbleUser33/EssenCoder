//! The Encode page: single-encode actions, the queue, and the bottom strip
//! (progress bar, command preview, encoder log). The settings live on their
//! own sidebar pages (Video, Crop, Denoise, Resize, AV1, Auto-Boost, Grain).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use essencoder_runner::Cancel;

use eframe::egui;
use essencoder_core::encode::{
    build_encode_args_with_zones_cfg, custom_args_problem, mkvmerge_mux_args, parse_custom_args,
    Container, SampleRange,
};
use essencoder_core::filters::render_vpy;
use essencoder_core::probe::VideoInfo;
use essencoder_core::progress::EncodeProgress;

use super::page_paths::{dyn_meta_temp_path, mux_temp_path, test_output_for, vpy_path_for};
use super::progress_ui::{
    describe_filters, fmt_secs, grain_progress_ui, paused_word, pre_stage_ui, progress_text,
};
use super::vs_probe::{lsmas_index_file, mkv_scan_msg};
use super::{spawn_worker, EssenCoderApp};
use crate::theme;

/// Length of a "Test 10 s" encode: fixed on purpose (the button says it).
const TEST_DURATION_SEC: f64 = 10.0;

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
    /// The job finished usable but degraded (the mux safety net: `ok` is
    /// still true, the video exists at `output` under a video-only name).
    pub warning: Option<String>,
}

/// One child process a job started: what stage it is and the exact command
/// line (`WorkerEvent::JobCommand`, the "Command lines" tab).
pub struct JobCommand {
    pub label: String,
    pub line: String,
}

/// Which text fills the tabbed log panel at the bottom of the Encode page.
/// Before 0.8.5 the four texts were stacked blocks fighting for the window's
/// bottom half (a previous-frame height measurement glued them together);
/// now they take turns, each filling the whole panel. The fourth ("Command
/// line", the single final-encode line) went away in 0.8.6: the Commands
/// tab already shows that line among the job's children, and shows the
/// what-would-run-now preview while nothing has run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LogTab {
    /// Every child the job started, with its exact command line; the
    /// what-would-run-now preview while nothing has run yet.
    Commands,
    /// The encoder's own output - the page's default.
    #[default]
    Encoder,
    /// The `.vpy` the encode ran through vspipe (or "no pipe" for a direct
    /// job): the filter chain, exactly as the worker wrote it to disk.
    Vpy,
    /// What EssenCoder itself reports (the same lines as data/app.log).
    App,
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
    /// Pids of the Opus audio children this job runs (the audio pass can
    /// cook while the encoder does; Cancel kills all slots alike).
    pub audio_pids: Arc<Mutex<Vec<u32>>>,
    /// Opus passes running right now, keyed by plan signature: after its
    /// own probe the job asks here and JOINS a pass already encoding this
    /// exact plan instead of cooking the tracks twice (see
    /// `audio_pass::AudioRegistry`).
    pub audio_registry: Arc<super::audio_pass::AudioRegistry>,
}

/// Screen state for the Encode page.
#[derive(Default)]
pub struct EncodeState {
    pub source: Option<PathBuf>,
    pub info: Option<VideoInfo>,
    pub probe_error: Option<String>,
    /// mkvmerge's view of the current source (`--identify -J`, taken on
    /// the probe thread): the mux preview needs its per-input track ids.
    /// `None` until the scan lands or when mkvmerge is missing/failed.
    pub mkv_tracks: Option<Vec<essencoder_core::encode::MkvTrack>>,
    pub settings: essencoder_core::encode::EncodeSettings,
    /// Editable output path (`.webm`).
    pub output: String,
    /// Test encode: start position (s); the length is the fixed
    /// [`TEST_DURATION_SEC`] the button advertises.
    pub test_start_sec: f64,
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
    /// The VapourSynth script the worker wrote for the running/last encode
    /// (the "VapourSynth script" tab): the vspipe line + the `.vpy` text,
    /// or `Some(("", ""))` when the job read the source directly. `None`
    /// until a job reaches that point; cleared when a job starts.
    pub vpy_script: Option<(String, String)>,
    /// Every child process this job started, in spawn order (the
    /// "Command lines" block): stage label + exact command line.
    /// Cleared when a job starts, kept after it ends for diagnosis.
    pub job_commands: Vec<JobCommand>,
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
    /// The final-pass encoder's pid, reported by the worker when it starts
    /// that one child: the process the pause freezes. `None` before it
    /// starts and after the job ends - exactly when the Pause button is
    /// dead (and freezing anything else, like a scoring worker, would only
    /// slow the analysis down).
    pub encoder_pid: Option<u32>,
    /// The encode is frozen (the user's Pause click succeeded, and only
    /// then: a refused freeze never shows as a pause).
    pub paused: bool,
    /// Grain pre-analysis pids (kept apart: the analysis can run while
    /// the scoring children occupy `pids`; see `EncodeRun::grain_pids`).
    pub grain_pids: Arc<Mutex<Vec<u32>>>,
    /// Output file already exists: Some(test) while the confirmation dialog
    /// is open.
    pub confirm_overwrite: Option<bool>,
    /// Persistent log file of the most recent encode (survives cancel).
    pub last_log: Option<PathBuf>,
    /// Crop detection / preview state: owned by the Crop page
    /// (see `crop_tab::CropState`), nothing else reads it.
    pub crop: super::crop_tab::CropState,
    /// Auto FFT3D fitting (the Denoise page analysis): owned by
    /// `autofit_pass`, nothing else reads it.
    pub autofit: super::autofit_pass::AutofitState,
    /// Standalone Opus audio encode (the Audio page queue): owned by
    /// `audio_pass`, nothing else reads it.
    pub audio_pass: super::audio_pass::AudioPassState,
    /// The Audio page's film queue (engine + rows).
    pub audio_queue: super::audio_pass::AudioQueueState,
    /// Opus passes running right now (plan signature -> shared slot):
    /// video jobs and the queue engine meet here.
    pub audio_registry: Arc<super::audio_pass::AudioRegistry>,
    /// Pids of the audio children of THIS page's job (the queue's engine
    /// keeps one pid slot per entry).
    pub audio_pids: Arc<Mutex<Vec<u32>>>,
    /// Language search box and other widgets state of the Muxing page.
    pub mux: super::muxing_tab::MuxState,
    /// Which text the tabbed log panel at the bottom of the Encode page shows.
    pub log_tab: LogTab,
}

impl EncodeState {
    pub fn new(settings: essencoder_core::encode::EncodeSettings) -> Self {
        Self {
            settings,
            test_start_sec: 30.0,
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

    /// Records one started child for the "Command lines" card.
    /// Bounded like the log: a queue of long Auto-Boost jobs must not grow
    /// without limit; the newest commands are the interesting ones.
    pub(super) fn push_job_command(&mut self, label: String, line: String) {
        self.job_commands.push(JobCommand { label, line });
        let overflow = self.job_commands.len().saturating_sub(120);
        if overflow > 0 {
            self.job_commands.drain(..overflow);
        }
    }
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
        let mut want_pause = false;

        // ---- output + actions ------------------------------------------------
        ui.horizontal(|ui| {
            ui.label("Output");
            ui.add_sized(
                [ui.available_width().max(300.0), 0.0],
                egui::TextEdit::singleline(&mut self.encode.output),
            );
        });
        let running = self.encode_running();
        let can_start = !running && self.encode.source.is_some();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(can_start, |ui| {
                // The label follows the container: MKV has been the default
                // since 0.4.3 and the button still said "Encode to WebM",
                // which read as a promise the job would not keep.
                let start = theme::primary_button(
                    format!(
                        "{} Encode to {}",
                        theme::icon::PLAY,
                        self.encode.settings.container.label()
                    ),
                    can_start,
                );
                if ui.add(start).clicked() {
                    want_encode = true;
                }
                if ui
                    .button("Test 10 s")
                    .on_hover_text("encodes a short sample with the same settings")
                    .clicked()
                {
                    want_test = true;
                }
                ui.label("from")
                    .on_hover_text("the test sample starts at this time in the movie");
                ui.add_enabled_ui(!running, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.encode.test_start_sec)
                            .range(0.0..=86_400.0)
                            .suffix(" s"),
                    );
                });
            });
            // Freeze the final encode (every thread of the encoder
            // process): the filter pipeline feeding it fills the pipe and
            // blocks a moment later, so the whole job waits - and picks the
            // work up exactly where it stopped. Dead before the encoder
            // itself starts (the fast pass and the scoring are not the wait
            // one pauses) and after the job ends.
            let can_pause = self.encode.running && self.encode.encoder_pid.is_some();
            let paused = self.encode.paused;
            let pause_tip = if !can_pause {
                "the pause is for the final encode - it is not running yet".to_string()
            } else if paused {
                "let the encode run again, from the frame it stopped on.\nNothing is lost: the \
                 encoder keeps its memory, it simply\nwas not scheduled."
                    .to_string()
            } else {
                "stop the encode where it stands (the encoder process is\nfrozen, so the filter \
                 pipeline waits with it) and resume it\nlater - the file is not touched while \
                paused."
                    .to_string()
            };
            if ui
                .add_enabled(
                    can_pause,
                    egui::Button::new(
                        egui::RichText::new(format!(
                            "{} {}",
                            if paused {
                                theme::icon::PLAY
                            } else {
                                theme::icon::PAUSE
                            },
                            if paused { "Resume" } else { "Pause" }
                        ))
                        .color(if paused {
                            theme::warning()
                        } else {
                            theme::TEXT_STRONG
                        }),
                    ),
                )
                .on_hover_text(pause_tip)
                .clicked()
            {
                want_pause = true;
            }
            // The page-level Cancel is for an encode started from this page;
            // during a queue run the queue toolbar owns the action (both
            // buttons live here and were clickable at once, 0.7 audit).
            ui.add_enabled_ui(self.encode.running, |ui| {
                if ui
                    .add(egui::Button::new(
                        egui::RichText::new(format!("{} Cancel", theme::icon::X_CIRCLE))
                            .color(theme::danger()),
                    ))
                    .on_hover_text(
                        "Stop the encode now. An Auto-Boost job keeps its analysis files \
                         next to the output, so the same job resumes where it stopped.",
                    )
                    .clicked()
                {
                    want_cancel = true;
                }
            });
        });

        // One-line state of the filters (edited on their own pages).
        ui.horizontal(|ui| {
            ui.label(theme::strong("Filters"));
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
        if self.encode.info.as_ref().is_some_and(|i| i.hdr.dovi_p5()) {
            // Reminder right above the buttons (the full wording is on the
            // Video page): correct colors need a DV-capable player.
            ui.colored_label(
                theme::warning(),
                "Dolby Vision Profile 5 source: the result plays with correct colors on a \
                 Dolby Vision-capable player only (MKV output, mkvmerge on the Tools page) \
                 - see the Video page note.",
            );
        }
        ui.separator();

        // ---- how the rest of the window is shared -----------------------------
        // The queue takes just under half of what is left; the tabbed log
        // panel below fills every remaining pixel - a taller window means
        // more log, never an empty strip at the bottom.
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
                    theme::danger()
                } else {
                    theme::ok()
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

        // ---- log panel (one tabbed surface) -----------------------------------
        // Three texts, one panel: every command the job ran, the encoder's
        // output and the app log. They used to be stacked blocks whose
        // heights were measured from the PREVIOUS frame - fragile. One
        // tab at a time can simply fill every remaining pixel, so the page
        // always ends at the window's bottom edge by construction.
        // The preview of what a run WOULD do (the pre-0.8.6 "Command line"
        // tab) now fills the Commands tab while it has no children yet.
        let cmd_line = self
            .encode
            .command_line
            .clone()
            .or_else(|| self.command_line_preview());
        let cmd_title = match &self.encode.command_line {
            Some(_) if running => "Command line (this run)",
            Some(_) => "Command line (last run)",
            None => "Command line (what would run now)",
        };
        let commands_n = self.encode.job_commands.len();
        let encoder_n = self.encode.encoder_log.len();
        let app_n = self.log.len();
        ui.horizontal(|ui| {
            if ui
                .selectable_label(
                    self.encode.log_tab == LogTab::Commands,
                    format!("Command lines ({commands_n})"),
                )
                .on_hover_text(
                    "every child the job started (fast pass, scoring, grain, \
                     audio, prep tools, mux) with its exact command line",
                )
                .clicked()
            {
                self.encode.log_tab = LogTab::Commands;
            }
            if ui
                .selectable_label(
                    self.encode.log_tab == LogTab::Encoder,
                    format!("Encoder output ({encoder_n})"),
                )
                .on_hover_text("what SvtAv1EncApp prints, live")
                .clicked()
            {
                self.encode.log_tab = LogTab::Encoder;
            }
            if ui
                .selectable_label(
                    self.encode.log_tab == LogTab::Vpy,
                    "VapourSynth script",
                )
                .on_hover_text(
                    "the .vpy this encode ran through vspipe, exactly as written \
                     to disk (or a note when the job read the source file directly)",
                )
                .clicked()
            {
                self.encode.log_tab = LogTab::Vpy;
            }
            if ui
                .selectable_label(
                    self.encode.log_tab == LogTab::App,
                    format!("App log ({app_n})"),
                )
                .on_hover_text("what EssenCoder itself reports (the same lines as data/app.log)")
                .clicked()
            {
                self.encode.log_tab = LogTab::App;
            }
        });
        ui.add_space(2.0);
        // The surface + its margin must fit exactly: the scroll area takes
        // what is left after the frame's chrome (10 px inner margin each
        // side, 1 px stroke) so the panel ends on the window's bottom edge.
        let panel_h = (ui.available_height() - 22.0).max(60.0);
        theme::text_surface(ui, |ui| {
            match self.encode.log_tab {
                LogTab::Commands => {
                    if self.encode.job_commands.is_empty() {
                        // Nothing has run yet: the tab answers with what a
                        // run WOULD do (the old "Command line" tab's whole
                        // content), so the page never shows an empty list
                        // and no command at all.
                        egui::ScrollArea::vertical()
                            .id_salt("command_line_scroll")
                            .max_height(panel_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if let Some(command) = cmd_line {
                                    ui.weak(cmd_title);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .button("Copy")
                                            .on_hover_text("copy the command line")
                                            .clicked()
                                        {
                                            ui.ctx().copy_text(command.clone());
                                        }
                                    });
                                    ui.monospace(egui::RichText::new(command).small());
                                    // Only the preview can promise the script matches: during a
                                    // queued run the job may use a different filter chain.
                                    if self.encode.command_line.is_none()
                                        && self.encode.source.as_ref().is_some_and(|s| {
                                            self.encode.settings.filters.needs_pipe(s)
                                        })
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
                                } else {
                                    ui.weak("Open a video first - its command lines appear here.");
                                }
                            });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("job_commands_scroll")
                            .max_height(panel_h)
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for (i, c) in self.encode.job_commands.iter().enumerate() {
                                    if i > 0 {
                                        ui.separator();
                                    }
                                    ui.horizontal(|ui| {
                                        ui.label(theme::strong(&c.label));
                                        if ui
                                            .button("Copy")
                                            .on_hover_text("copy this command line")
                                            .clicked()
                                        {
                                            ui.ctx().copy_text(c.line.clone());
                                        }
                                    });
                                    ui.monospace(egui::RichText::new(&c.line).small());
                                }
                            });
                    }
                }
                LogTab::Encoder => {
                    egui::ScrollArea::vertical()
                        .id_salt("encoder_log_area")
                        .stick_to_bottom(true)
                        .max_height(panel_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in &self.encode.encoder_log {
                                ui.monospace(egui::RichText::new(line).small());
                            }
                        });
                }
                LogTab::Vpy => {
                    egui::ScrollArea::vertical()
                        .id_salt("vpy_script_scroll")
                        .max_height(panel_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            match &self.encode.vpy_script {
                                None => {
                                    ui.weak(
                                        "No encode has run yet: its VapourSynth script (or the \
                                         note that it reads the file directly) appears here.",
                                    );
                                }
                                Some((_, script)) if script.is_empty() => {
                                    ui.weak(
                                        "This encode read the source file directly - no filter \
                                         runs, so there is no VapourSynth script.",
                                    );
                                }
                                Some((command, script)) => {
                                    ui.horizontal(|ui| {
                                        ui.label(theme::strong("vspipe feeds the encoder:"));
                                        if ui
                                            .button("Copy")
                                            .on_hover_text("copy the vspipe command line")
                                            .clicked()
                                        {
                                            ui.ctx().copy_text(command.clone());
                                        }
                                    });
                                    ui.monospace(egui::RichText::new(command).small());
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        ui.label(theme::strong("The .vpy script:"));
                                        if ui
                                            .button("Copy")
                                            .on_hover_text("copy the script exactly as written")
                                            .clicked()
                                        {
                                            ui.ctx().copy_text(script.clone());
                                        }
                                    });
                                    ui.monospace(egui::RichText::new(script).small());
                                }
                            }
                        });
                }
                LogTab::App => {
                    egui::ScrollArea::vertical()
                        .id_salt("app_log_scroll")
                        .max_height(panel_h)
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in &self.log {
                                ui.monospace(line);
                            }
                        });
                }
            }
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
        if want_pause {
            self.toggle_pause_encode();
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
                                egui::RichText::new("Overwrite").color(theme::danger()),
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
        // HDR page: the same override merge the worker applies,
        // so the preview cannot diverge from the job.
        let color = essencoder_core::encode::color_with_overrides(
            color.as_ref(),
            &self.encode.settings.hdr,
        );
        let hdr =
            essencoder_core::encode::hdr_with_overrides(hdr.as_ref(), &self.encode.settings.hdr);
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
            // Finished Opus files mount from the cache when they exist
            // (a `stat` each); until then the preview shows the copy, as
            // the mux would with no audio pass run.
            let opus_ready = self.cached_opus_tracks();
            let mounts = super::audio_pass::opus_mounts(
                &self.encode.settings.audio,
                self.encode.info.as_ref(),
                &opus_ready,
            );
            // The worker builds this command after scanning the source with
            // mkvmerge --identify; the preview uses the same scan the probe
            // thread ran (same ids), and says so while it is pending.
            let mux_line = match &self.encode.mkv_tracks {
                None => mkv_scan_msg(self.encode.info.is_some()).to_string(),
                Some(tracks) => {
                    let tids = |kind: &str| {
                        tracks
                            .iter()
                            .filter(|t| t.kind == kind)
                            .map(|t| t.tid)
                            .collect::<Vec<_>>()
                    };
                    let probe_audio: Vec<_> = self
                        .encode
                        .info
                        .as_ref()
                        .map(|i| i.audio.clone())
                        .unwrap_or_default();
                    let probe_subs: Vec<_> = self
                        .encode
                        .info
                        .as_ref()
                        .map(|i| i.subtitles.clone())
                        .unwrap_or_default();
                    // Mirror the worker's skip of vanished subtitle files.
                    let mut subs = self.encode.settings.subs.clone();
                    subs.external.retain(|f| f.path.is_file());
                    // The tags XML is written whenever the temp file
                    // carries the encoder version (always, in practice).
                    let tags = dyn_meta_temp_path(&encoder_out, "essencoder-tags.xml");
                    match mkvmerge_mux_args(
                        &encoder_out,
                        source,
                        final_out,
                        &self.encode.settings.audio,
                        &subs,
                        &probe_audio,
                        &probe_subs,
                        &tids("audio"),
                        &tids("subtitles"),
                        &mounts,
                        Some(&tags),
                        &self.encode.settings.mux,
                    ) {
                        Ok(args) => format!("mkvmerge {}", args.join(" ")),
                        Err(w) => format!("mux: {w}"),
                    }
                }
            };
            preview.push('\n');
            preview.push_str(&mux_line);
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
        // Third lane: the Opus audio encode (Audio page pass, or the one
        // this job runs beside the encoder).
        let ap = &self.encode.audio_pass;
        if ap.running {
            super::progress_ui::audio_progress_ui(
                ui,
                ap.done,
                ap.total,
                ap.progress,
                &ap.label,
                None,
            );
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
                pre_stage_ui(ui, &p, elapsed);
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
                ui.label(format!(
                    "{}{}",
                    paused_word(&p, self.encode.paused),
                    progress_text(&p, total, done)
                ));
                return;
            }
            Some(p) => egui::ProgressBar::new(frac).text(format!(
                "{}{}",
                paused_word(&p, self.encode.paused),
                progress_text(&p, total, done)
            )),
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
            self.encode.done_msg = Some((
                "The queue is running an encode - cancel it first".into(),
                true,
            ));
            return;
        }
        // A custom option the app must own (input, output, progress) would
        // silently change what runs: refuse instead of filtering it away here.
        if let Some(problem) =
            custom_args_problem(&parse_custom_args(&self.encode.settings.custom_args))
        {
            self.push_log(format!("ERROR: {problem}"));
            self.encode.done_msg = Some((problem.clone(), true));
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
            self.encode.done_msg = Some((
                "The output path is empty - set a file name above".into(),
                true,
            ));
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
            self.encode.done_msg = Some((
                "SvtAv1EncApp.exe not found - install it on the Tools page".into(),
                true,
            ));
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
                duration_seconds: TEST_DURATION_SEC,
                fps,
            })
        } else {
            None
        };

        self.encode.running = true;
        // A new job is never paused, and no encoder pid exists yet (the
        // worker reports one when the final pass starts).
        self.encode.encoder_pid = None;
        self.encode.paused = false;
        // A started run belongs to the encoder's own output: land there, the
        // user pressed Encode to watch it, not to read yesterday's app log.
        self.encode.log_tab = LogTab::Encoder;
        self.encode.progress = None;
        self.encode.grain_progress = None;
        self.encode.total_hint = None;
        self.encode.done_msg = None;
        self.encode.started_at = Some(Instant::now());
        self.encode.stage_started_at = Some(Instant::now());
        self.encode.stage_shown = None;
        self.encode.encoder_log.clear();
        self.encode.command_line = None;
        self.encode.vpy_script = None;
        self.encode.job_commands.clear();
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
            audio_pids: self.encode.audio_pids.clone(),
            audio_registry: self.encode.audio_registry.clone(),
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

impl EssenCoderApp {
    pub(super) fn cancel_encode(&mut self) {
        if !self.encode.running {
            return;
        }
        self.resume_before_kill();
        self.encode.cancel.signal();
        // Every slot: an overlapped grain analysis and an audio pass have
        // their own children.
        let mut killed = 0;
        for slot in [
            &self.encode.pids,
            &self.encode.grain_pids,
            &self.encode.audio_pids,
        ] {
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

    /// Freeze or resume the final encode. Only the encoder process is
    /// touched (the mechanism and its contract: `runner::suspend_pid`): the
    /// `.vpy` producer feeding it fills the pipe and blocks a moment later,
    /// which is the honest meaning of a pause for a pipeline - there is no
    /// "stop reading" in the tools themselves. The Auto-Boost analysis and
    /// the audio encode keep running on purpose: they are separate children,
    /// and freezing them would only lengthen the wait the user did not stop.
    ///
    /// A refusal is one log line and no state change - the encode carries on
    /// (Windows answers no when, say, the process exited between clicks).
    pub(super) fn toggle_pause_encode(&mut self) {
        let Some(pid) = self.encode.encoder_pid else {
            self.push_log("pause: the final encode has not started yet");
            return;
        };
        if self.encode.paused {
            if essencoder_runner::resume_pid(pid) {
                self.encode.paused = false;
                self.push_log(format!("encode resumed (pid {pid})"));
            } else {
                // Nothing to unfreeze: the process is gone and the job ends
                // through its own events, so the state must not keep claiming
                // a pause this app no longer holds.
                self.encode.paused = false;
                self.push_log(format!(
                    "pause: pid {pid} did not answer the resume - the encoder has probably \
                     finished (nothing is frozen by this app)"
                ));
            }
        } else if essencoder_runner::suspend_pid(pid) {
            self.encode.paused = true;
            self.push_log(format!(
                "encode paused (pid {pid}) - the encoder is frozen and the filter pipeline \
                 waits with it; the grain analysis and the audio encode keep running"
            ));
        } else {
            self.push_log(format!(
                "pause: this system refused to freeze pid {pid} - the encode carries on"
            ));
        }
    }

    /// Undo a user pause before anything gets killed. Windows can end a
    /// frozen process, but letting it run for its own teardown is the safer
    /// path, and a cancel must not leave a "paused" label behind a process
    /// that no longer exists. Every cancel path calls this (the page, the
    /// queue, and the close dialog's Quit anyway, which runs those two).
    pub(super) fn resume_before_kill(&mut self) {
        if !self.encode.paused {
            return;
        }
        if let Some(pid) = self.encode.encoder_pid {
            if !essencoder_runner::resume_pid(pid) {
                self.push_log("cancel: the frozen encoder did not answer the resume");
            }
        }
        self.encode.paused = false;
    }

    /// Called from the event drain for probe results.
    pub(super) fn handle_probe(
        &mut self,
        result: Result<Box<VideoInfo>, String>,
        ctx: &egui::Context,
    ) {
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
                let sub_streams = info.subtitles.iter().map(|t| t.index).collect::<Vec<_>>();
                let before = self.encode.settings.subs.tracks.len();
                self.encode
                    .settings
                    .subs
                    .prune_to(|i| sub_streams.contains(&i));
                if self.encode.settings.subs.tracks.len() < before {
                    self.push_log(
                        "subtitles page: dropped chosen tracks this source does not have",
                    );
                }
                // Muxing references to vanished tracks drop out too: a
                // move or flag of a track this movie lacks is stale.
                let ext_paths = self
                    .encode
                    .settings
                    .subs
                    .external
                    .iter()
                    .map(|f| f.path.clone())
                    .collect::<Vec<_>>();
                let before =
                    self.encode.settings.mux.order.len() + self.encode.settings.mux.overrides.len();
                self.encode.settings.mux.prune_to(|t| {
                    use essencoder_core::encode::MuxTarget;
                    match t {
                        MuxTarget::Video => true,
                        MuxTarget::Source(i) => {
                            audio_streams.contains(i) || sub_streams.contains(i)
                        }
                        MuxTarget::External(p) => ext_paths.iter().any(|e| e == p),
                    }
                });
                let after =
                    self.encode.settings.mux.order.len() + self.encode.settings.mux.overrides.len();
                if after < before {
                    self.push_log("muxing page: dropped track edits this source does not have");
                }
                // The finished-Opus status belongs to the previous file
                // (a running queue engine keeps its own state and ends as
                // usual - its entries belong to their own films).
                if !self.encode.audio_pass.running {
                    self.encode.audio_pass.error = None;
                    self.encode.audio_pass.note = None;
                    self.encode.audio_pass.label.clear();
                }
                // Pre-warm the shared LSMAS index in the background (its
                // row is on the Video page): on a long film that is real
                // minutes off the first encode's preflight. No-op when a
                // warm index exists, VapourSynth is missing, or the
                // source is a .vpy (no LSMAS in that chain).
                let frame_total = info.frame_count.filter(|n| *n > 0);
                let prewarm_source = self.encode.source.clone();
                self.encode.info = Some(*info);
                self.push_log("source probed");
                if let Some(source) = prewarm_source {
                    super::index_prewarm::start_for_source(source, frame_total, &self.tx, ctx);
                }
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
            warning,
        } = report;
        self.encode.running = false;
        // The dialog (if open) said "an encode is running" - not true
        // anymore: the next X closes straight away.
        self.confirm_close = None;
        self.encode.grain_progress = None;
        self.encode.last_log = Some(log_path);
        self.encode.done_msg = Some(if cancelled {
            ("Encode cancelled.".to_string(), false)
        } else if let Some(w) = warning.as_ref() {
            // Finished usable, degraded: the mux safety net kept the video
            // (red like an error so it is not missed, but it says DONE).
            (format!("Done WITH WARNING: {w}"), true)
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
        } else if let Some(w) = &warning {
            // app.log is the file the user is asked for when diagnosing:
            // a bare "finished" here would contradict the red "Done WITH
            // WARNING" the screen showed, and hide the kept-file path.
            format!(
                "encode finished WITH WARNING: {} ({:.1} MB) - {w}",
                output.display(),
                size_bytes as f64 / 1e6
            )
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
    fn job_command_history_keeps_the_newest_within_the_cap() {
        let mut st = EncodeState::default();
        for i in 0..(120 + 25) {
            st.push_job_command(format!("stage {i}"), format!("tool --arg {i}"));
        }
        assert_eq!(st.job_commands.len(), 120);
        // Oldest dropped, newest kept (the interesting commands are the last
        // ones a long queue of jobs ran).
        assert_eq!(st.job_commands[0].label, "stage 25");
        assert_eq!(st.job_commands[119].label, "stage 144");
    }
}
