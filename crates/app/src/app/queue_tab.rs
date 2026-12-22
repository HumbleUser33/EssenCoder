//! The queue list shown on the Encode page: jobs are snapshots of the
//! current setup (Video + Crop/Denoise/Resize + AV1 + Grain + Auto-Boost),
//! run one after the other. The list is persisted to `data/jobs.json`
//! (portable), so an interrupted queue comes back on the next start.
//!
//! Queued jobs never overwrite an existing output: the job fails fast with
//! a clear message instead of asking mid-chain (no dialog in a sequence).

use eframe::egui;
use essencoder_core::job::{self, Job, JobState};

use super::encode_tab::{EncodeDoneReport, EncodeRun};
use super::EssenCoderApp;
use crate::theme;

/// A planned "start the queue at HH:MM": the wall-clock time is resolved
/// once into a monotonic deadline (immune to the clock being changed
/// during the wait), `tomorrow` only feeds the label. Deliberately not
/// persisted: the window has to stay open for the plan anyway, and this
/// way a closed app can never start the machine at night.
pub struct ScheduledStart {
    pub at: std::time::Instant,
    pub tomorrow: bool,
}

/// Screen + runtime state for the queue shown on the Encode page.
pub struct QueueState {
    pub jobs: Vec<Job>,
    pub next_id: u64,
    /// Ids the row checkboxes mark. A list (multi-select), because the two
    /// actions it feeds - "Remove selected" and cleaning a bad batch -
    /// work on several jobs at once. Stale ids (of removed or cleared jobs)
    /// are dropped on every list change.
    pub selected: Vec<u64>,
    /// Job the worker is running right now.
    pub running_id: Option<u64>,
    /// Keep starting queued jobs until the queue empties or the user cancels.
    pub auto: bool,
    /// Planned queue start (see `ScheduledStart`).
    pub schedule: Option<ScheduledStart>,
    /// The HH:MM the picker shows; remembered between schedulings.
    pub sched_hh: u32,
    pub sched_mm: u32,
    /// Cancel plumbing shared with the encode worker (like the Encode page).
    pub cancel: std::sync::Arc<essencoder_runner::Cancel>,
    pub pids: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
    /// Grain pre-analysis pids, kept apart from `pids` (see EncodeRun).
    pub grain_pids: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
    /// Opus audio pass pids (see EncodeRun).
    pub audio_pids: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
    /// Last jobs.json save failure, shown once in the queue.
    pub persist_error: Option<String>,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            jobs: Vec::new(),
            next_id: 1,
            selected: Vec::new(),
            running_id: None,
            auto: false,
            schedule: None,
            sched_hh: 23,
            sched_mm: 0,
            cancel: std::sync::Arc::new(essencoder_runner::Cancel::new()),
            pids: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            grain_pids: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            audio_pids: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            persist_error: None,
        }
    }
}

impl QueueState {
    pub fn load() -> Self {
        match job::load_jobs(&jobs_path()) {
            Ok(jobs) => {
                let next_id = jobs.iter().map(|j| j.id + 1).max().unwrap_or(1);
                Self {
                    jobs,
                    next_id,
                    ..Default::default()
                }
            }
            Err(err) => Self {
                // An unreadable queue (a hand edit, a file from another
                // EssenCoder version) must NOT look like an empty one: the
                // first save would then replace it without a word, and the
                // user loses jobs they never saw. The queue's own red line
                // carries the reason.
                persist_error: Some(load_failure(&jobs_path(), &err)),
                ..Default::default()
            },
        }
    }

    fn persist(&self) -> Option<String> {
        job::save_jobs(&jobs_path(), &self.jobs)
            .err()
            .map(|err| err.to_string())
    }
}

fn jobs_path() -> std::path::PathBuf {
    essencoder_tools::paths::data_dir().join("jobs.json")
}

/// The queue's red line when the saved file could not be read at startup:
/// names the file, carries the reason, and says what happens next (the
/// queue starts empty and the first save replaces that file).
fn load_failure(path: &std::path::Path, err: &anyhow::Error) -> String {
    format!(
        "could not read {} ({}) - the queue starts empty, and saving replaces that file",
        path.display(),
        err
    )
}

impl EssenCoderApp {
    pub(super) fn queue_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_add = false;
        let mut want_start = false;
        let mut want_cancel = false;
        let mut want_pause = false;
        let mut want_remove = false;
        let mut want_rerun = false;
        let mut want_clear = false;
        // The row whose checkbox was clicked this frame (toggle membership).
        let mut want_toggle: Option<u64> = None;

        let something_running = self.encode_running();
        if something_running {
            // Keep the startup timer ticking between worker events.
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }

        // Two fixed rows (0.8.6 field report): one wrapped row moved the
        // management buttons to odd positions at the minimum width. The
        // job-starting actions on top, the list-management buttons always
        // on the second line - a stable place for each, at any width.
        ui.horizontal(|ui| {
            let can_add = self.encode.source.is_some()
                && !self.encode.output.trim().is_empty()
                && !something_running;
            ui.add_enabled_ui(can_add, |ui| {
                if ui
                    .add(egui::Button::new(theme::strong(format!(
                        "{} Add current job",
                        theme::icon::PLUS_CIRCLE
                    ))))
                    .on_hover_text(
                        "Snapshots the source (Video page), this output and every setting \
                         (Crop / Denoise / Resize / AV1 / Grain / Auto-Boost)",
                    )
                    .clicked()
                {
                    want_add = true;
                }
            });
            let has_queued = self.queue.jobs.iter().any(|j| j.state == JobState::Queued);
            // Same look as "Encode to MKV": the queue's own filled action,
            // dimmed exactly like every other disabled button (0.5.0 had it
            // as a plain button beside a big amber one).
            ui.add_enabled_ui(has_queued && !something_running, |ui| {
                if ui
                    .add(theme::primary_button(
                        format!("{} Start queue", theme::icon::PLAY),
                        has_queued && !something_running,
                    ))
                    .on_hover_text("runs every queued job, one after the other")
                    .clicked()
                {
                    want_start = true;
                }
            });
            // The same freeze as the Encode page (one encode runs at a time,
            // paused or not): the queue's own job, frozen and resumed here.
            let can_pause = self.queue.running_id.is_some() && self.encode.encoder_pid.is_some();
            let paused = self.encode.paused;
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
                .on_hover_text(
                    "freeze the running job's encoder (the filter pipeline waits with it) \
                     and resume it later - the file is not touched while paused.",
                )
                .clicked()
            {
                want_pause = true;
            }
            ui.add_enabled_ui(self.queue.running_id.is_some(), |ui| {
                if ui
                    .add(egui::Button::new(
                        egui::RichText::new(format!(
                            "{} Cancel current job",
                            theme::icon::X_CIRCLE
                        ))
                        .color(theme::danger()),
                    ))
                    .on_hover_text("Stop the running job; the queue continues with the next one.")
                    .clicked()
                {
                    want_cancel = true;
                }
            });
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!something_running, |ui| {
                let selected_n = self.queue.selected.len();
                ui.add_enabled_ui(selected_n > 0, |ui| {
                    let label = if selected_n > 0 {
                        format!("{} Remove selected ({selected_n})", theme::icon::MINUS_CIRCLE)
                    } else {
                        format!("{} Remove selected", theme::icon::MINUS_CIRCLE)
                    };
                    if ui
                        .button(label)
                        .on_hover_text("drops every checked job from the list (nothing already encoded is touched)")
                        .clicked()
                    {
                        want_remove = true;
                    }
                });
                // Jobs that ended unusable: a plain failure, or the mux
                // safety net's done-with-warning (the MKV asked for was
                // never written). The copy is queued afresh under a new id;
                // an original whose copy is already waiting does not count.
                let failed_n = job::pending_reruns(&self.queue.jobs);
                ui.add_enabled_ui(failed_n > 0, |ui| {
                    let label = if failed_n > 0 {
                        format!("{} Re-run failed ({failed_n})", theme::icon::PLAY)
                    } else {
                        format!("{} Re-run failed", theme::icon::PLAY)
                    };
                    if ui
                        .button(label)
                        .on_hover_text(
                            "queues a fresh copy of every failed job and every job that \
                             finished with a warning (one copy each - pressing this twice \
                             does not duplicate) - the originals stay in the list for \
                             reference, and Start queue (or a plan) runs the copies",
                        )
                        .clicked()
                    {
                        want_rerun = true;
                    }
                });
                if ui
                    .button(format!("{} Clear finished", theme::icon::TRASH))
                    .clicked()
                {
                    want_clear = true;
                }
            });
        });
        // ---- scheduled start ------------------------------------------------
        // The queue begins by itself at the picked time while the window
        // stays open (queue_tick fires it from any page).
        let mut want_schedule = false;
        let mut want_unschedule = false;
        let has_queued_now = self.queue.jobs.iter().any(|j| j.state == JobState::Queued);
        let scheduled = self.queue.schedule.is_some();
        // Wrapped like the toolbar above: at the 1024-px minimum window the
        // plain row pushed "Schedule" past the right edge (measured).
        ui.horizontal_wrapped(|ui| {
            ui.label("Scheduled start");
            ui.add_enabled_ui(has_queued_now && !something_running && !scheduled, |ui| {
                ui.add(
                    egui::DragValue::new(&mut self.queue.sched_hh)
                        .range(0..=23)
                        .suffix(" h"),
                );
                ui.add(
                    egui::DragValue::new(&mut self.queue.sched_mm)
                        .range(0..=59)
                        .suffix(" min"),
                );
                if ui
                    .button("Schedule")
                    .on_hover_text(
                        "Start the queue by itself at that time of day (on the next day \
                         when it is already past).\nThe window must stay open: closing \
                         EssenCoder drops the plan. Windows is asked to keep the PC \
                         awake while the plan waits (the screen may still turn off).",
                    )
                    .clicked()
                {
                    want_schedule = true;
                }
            });
            if let Some(s) = &self.queue.schedule {
                // Countdown from the monotonic deadline: a wall-clock move
                // (DST, manual) never triggers or skips the start.
                let rem = s.at.saturating_duration_since(std::time::Instant::now());
                let (h, m, sec) = (
                    rem.as_secs() / 3600,
                    rem.as_secs() % 3600 / 60,
                    rem.as_secs() % 60,
                );
                let left = if h > 0 {
                    format!("{h} h {m:02} min")
                } else if m > 0 {
                    format!("{m} min {sec:02} s")
                } else {
                    format!("{sec} s")
                };
                let day = if s.tomorrow { " tomorrow" } else { "" };
                ui.colored_label(theme::info(), format!("starts in {left}{day}"));
                if ui
                    .button("Cancel plan")
                    .on_hover_text("the queue will no longer start by itself")
                    .clicked()
                {
                    want_unschedule = true;
                }
            }
        });
        if let Some(err) = &self.queue.persist_error {
            ui.colored_label(theme::danger(), err);
        }
        ui.separator();

        if self.queue.jobs.is_empty() {
            ui.weak(
                "No jobs yet. Pick a file on the Video page, set the options on their own \
                 pages, then click \"Add current job\" above. Jobs run one after the other, \
                 and the list is saved between runs.",
            );
        }
        for job in &self.queue.jobs {
            let checked_row = self.queue.selected.contains(&job.id);
            // Left edge + width of the main progress bar (Running state):
            // the grain lane's bar gets its own line, aligned to this.
            let mut bar_align: Option<(f32, f32)> = None;
            // One line per job: id, files, then the state on the same row.
            ui.horizontal(|ui| {
                // A real checkbox: it toggles, so any number of rows can
                // be marked at once for "Remove selected".
                let mut checked = checked_row;
                if ui
                    .checkbox(&mut checked, format!("#{}", job.id))
                    .on_hover_text("select this job (for \"Remove selected\")")
                    .clicked()
                {
                    want_toggle = Some(job.id);
                }
                // The two names in fixed columns: as one label, a long source
                // name pushed the "->" and the state of every other row, so a
                // queue of three jobs had three different columns.
                let src = job
                    .source
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                let out = job
                    .output
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                theme::cell_label(ui, 210.0, src).on_hover_text(job.source.display().to_string());
                ui.weak("->");
                theme::cell_label(ui, 190.0, out).on_hover_text(job.output.display().to_string());
                match &job.state {
                    JobState::Queued => {
                        ui.weak("queued");
                    }
                    JobState::Running => {
                        // Live progress of the worker (shared with
                        // the Encode page: only one encode runs).
                        // A preparation stage without a live counter
                        // (HDR extraction, indexing before its first
                        // LSMAS percent) animates instead of counting.
                        let (pre_stage, live) = self
                            .encode
                            .progress
                            .map(|p| (p.stage.is_pre_stage(), p.frames_total > 0))
                            .unwrap_or((false, false));
                        if pre_stage {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(90));
                        }
                        let total = self
                            .encode
                            .progress
                            .filter(|p| p.frames_total > 0)
                            .map(|p| p.frames_total)
                            .or(self.encode.total_hint)
                            .unwrap_or(0);
                        let done = self.encode.progress.map(|p| p.frames_done).unwrap_or(0);
                        let frac = if pre_stage && !live {
                            super::progress_ui::sweep_frac(ui)
                        } else if total > 0 {
                            (done as f32 / total as f32).min(1.0)
                        } else {
                            0.0
                        };
                        let text = match self.encode.progress {
                            Some(p) if pre_stage => {
                                let elapsed = self
                                    .encode
                                    .stage_started_at
                                    .map(|t| t.elapsed().as_secs())
                                    .unwrap_or(0);
                                super::progress_ui::pre_stage_text(&p, elapsed)
                            }
                            Some(p) => format!(
                                "{}{}",
                                super::progress_ui::paused_word(&p, self.encode.paused),
                                super::progress_ui::progress_text(&p, total, done)
                            ),
                            None => {
                                // Long silence here is normal with
                                // filters: the source decode, the
                                // resize and the encoder lookahead
                                // must all fill before frame 1.
                                let elapsed = self
                                    .encode
                                    .started_at
                                    .map(|t| t.elapsed().as_secs())
                                    .unwrap_or(0);
                                format!(
                                    "encoder starting - waiting for the first frame ({elapsed}s)"
                                )
                            }
                        };
                        // The bar is the last widget on the row and takes
                        // exactly what is left: a wider bar (or the default
                        // one) spills over the separator below.
                        let bar_width = (ui.available_width() - 6.0).max(140.0);
                        let bar = ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(bar_width)
                                .text(text),
                        );
                        bar_align = Some((bar.rect.left(), bar_width));
                    }
                    JobState::Done {
                        size_bytes,
                        secs,
                        warning,
                    } => {
                        let line = format!(
                            "done - {:.1} MB in {}",
                            *size_bytes as f64 / 1e6,
                            super::progress_ui::fmt_secs(*secs as f64)
                        );
                        match warning {
                            Some(w) => {
                                // Mux safety net: orange, and the whole
                                // reason in the tooltip (the row is short).
                                let short: String = w.chars().take(90).collect();
                                ui.colored_label(
                                    theme::warning(),
                                    format!("{line} - warning: {short}"),
                                )
                                .on_hover_text(w.clone())
                            }
                            None => ui.colored_label(theme::ok(), line),
                        };
                    }
                    JobState::Failed { error } => {
                        // Same pattern as the warning line above: the row
                        // truncates, the tooltip carries the whole reason.
                        let short: String = error.chars().take(140).collect();
                        ui.colored_label(theme::danger(), format!("failed - {short}"))
                            .on_hover_text(error.clone());
                    }
                    JobState::Cancelled => {
                        ui.colored_label(theme::muted_text(), "cancelled");
                    }
                }
            });
            // Overlapped grain analysis: its bar on its own line, directly
            // under the main bar and aligned with it. Inside the row's
            // horizontal it would sit to the right, past the window edge.
            if let (Some(gp), Some((left, width))) = (self.encode.grain_progress, bar_align) {
                ui.horizontal(|ui| {
                    let indent = (left - ui.cursor().min.x).max(0.0);
                    if indent > 0.5 {
                        ui.add_space(indent);
                    }
                    super::progress_ui::grain_progress_ui(ui, gp, Some(width));
                });
            }
            // The Opus audio pass this job runs beside the encoder (or
            // joins from the Audio page): same placement as the grain bar.
            if self.queue.running_id == Some(job.id) && self.encode.audio_pass.running {
                let ap = &self.encode.audio_pass;
                ui.horizontal(|ui| {
                    if let Some((left, width)) = bar_align {
                        let indent = (left - ui.cursor().min.x).max(0.0);
                        if indent > 0.5 {
                            ui.add_space(indent);
                        }
                        super::progress_ui::audio_progress_ui(
                            ui,
                            ap.done,
                            ap.total,
                            ap.progress,
                            &ap.label,
                            Some(width),
                        );
                    } else {
                        super::progress_ui::audio_progress_ui(
                            ui,
                            ap.done,
                            ap.total,
                            ap.progress,
                            &ap.label,
                            None,
                        );
                    }
                });
            }
            // Running job: the newest encoder line, so the startup phase is
            // not a black hole (its own line, never crowding the bar).
            if matches!(job.state, JobState::Running) {
                if let Some(line) = self.encode.encoder_log.iter().last() {
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).weak().small())
                            .truncate()
                            .selectable(false),
                    );
                }
            }
            ui.separator();
        }

        // ---- execute deferred actions ---------------------------------------
        if let Some(id) = want_toggle {
            if let Some(pos) = self.queue.selected.iter().position(|&s| s == id) {
                self.queue.selected.remove(pos);
            } else {
                self.queue.selected.push(id);
            }
        }
        if want_add {
            self.add_current_job();
        }
        if want_start {
            // Starting now overrides a waiting plan (and says so).
            if self.queue.schedule.take().is_some() {
                self.push_log("queue started now - the scheduled start is dropped");
            }
            self.queue.auto = true;
            self.start_next_queued(ctx);
        }
        if want_cancel {
            self.cancel_queue();
        }
        if want_pause {
            self.toggle_pause_encode();
        }
        if want_schedule {
            self.schedule_queue_start();
        }
        if want_unschedule {
            self.queue.schedule = None;
            self.push_log("scheduled queue start cancelled");
        }
        if want_remove {
            let selected = std::mem::take(&mut self.queue.selected);
            if !selected.is_empty() {
                let before = self.queue.jobs.len();
                self.queue.jobs.retain(|j| !selected.contains(&j.id));
                let removed = before - self.queue.jobs.len();
                self.push_log(format!("removed {removed} job(s) from the queue"));
                self.persist_queue();
            }
        }
        if want_rerun {
            let made = job::rerun_failed(&mut self.queue.jobs, &mut self.queue.next_id);
            if made > 0 {
                self.push_log(format!(
                    "re-queued {made} job(s) that had failed or finished with a warning \
                     (fresh copies at the bottom of the list - press Start queue)"
                ));
                self.persist_queue();
            }
        }
        if want_clear {
            let removed = job::clear_finished(&mut self.queue.jobs);
            if removed > 0 {
                // A finished job that left the list must not leave its id
                // behind in the selection either.
                let alive: Vec<u64> = self.queue.jobs.iter().map(|j| j.id).collect();
                self.queue.selected.retain(|id| alive.contains(id));
                self.push_log(format!("removed {removed} finished job(s)"));
                self.persist_queue();
            }
        }
    }

    fn add_current_job(&mut self) {
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let output = self.encode.output.trim().to_string();
        if output.is_empty() {
            self.push_log("ERROR: output path is empty - nothing added");
            // Same rule as the Encode button: a refused click says so on
            // the page, not only in the App log tab.
            self.encode.done_msg = Some((
                "The output path is empty - nothing added to the queue".into(),
                true,
            ));
            return;
        }
        // Same guard as a direct encode: the job must not queue a name
        // that contradicts its own container setting.
        let fitted = self
            .encode
            .settings
            .container
            .fit_path(std::path::Path::new(&output))
            .display()
            .to_string();
        if fitted != self.encode.output {
            self.push_log(format!(
                "output name fitted to the {} container: {fitted}",
                self.encode.settings.container.label()
            ));
            self.encode.output.clone_from(&fitted);
        }
        // Same one-shot as a direct encode start: the job added now
        // carries the "force a new analysis" flag, the live settings do
        // not - the box goes back off the moment it is taken.
        let force_fresh = std::mem::take(&mut self.encode.settings.boost.force_new);
        let mut job_settings = self.encode.settings.clone();
        job_settings.boost.force_new = force_fresh;
        let job = Job {
            id: self.queue.next_id,
            source: source.clone(),
            output: std::path::PathBuf::from(fitted),
            settings: job_settings,
            state: JobState::Queued,
        };
        self.queue.next_id += 1;
        self.push_log(format!(
            "job #{} queued: {} -> {}",
            job.id,
            source.display(),
            job.output.display()
        ));
        if job.output.exists() {
            self.push_log(format!(
                "note: {} already exists - job #{} will fail unless you rename or delete it",
                job.output.display(),
                job.id
            ));
        }
        self.queue.jobs.push(job);
        self.persist_queue();
    }

    /// Start the first queued job, skipping (failing fast) jobs whose
    /// output already exists.
    /// Arm the scheduled start: resolve the picker's HH:MM against the
    /// local clock (one read, at click time) into a monotonic deadline,
    /// so the fire moment is immune to later clock moves.
    fn schedule_queue_start(&mut self) {
        let (hh, mm) = (self.queue.sched_hh, self.queue.sched_mm);
        match essencoder_runner::local_time_of_day() {
            None => self.push_log("ERROR: cannot read the clock - scheduling unavailable"),
            Some((now_h, now_m, now_s)) => {
                let (secs, tomorrow) =
                    essencoder_core::job::seconds_until(hh, mm, now_h, now_m, now_s);
                self.queue.schedule = Some(ScheduledStart {
                    at: std::time::Instant::now() + std::time::Duration::from_secs(secs),
                    tomorrow,
                });
                self.push_log(format!(
                    "queue scheduled to start at {hh:02}:{mm:02}{}",
                    if tomorrow { " tomorrow" } else { "" }
                ));
            }
        }
    }

    /// Per-frame housekeeping, called from `logic` so it works on every
    /// page: fires a due scheduled start, and asks Windows to hold the
    /// system awake while work is pending (running encode or waiting
    /// plan) - a queue planned for the night must actually wake up.
    pub(super) fn queue_tick(&mut self, ctx: &egui::Context) {
        let want_awake = self.encode_running() || self.queue.schedule.is_some();
        if want_awake != self.keep_awake {
            essencoder_runner::set_system_awake(want_awake);
            self.keep_awake = want_awake;
        }
        if self.queue.schedule.is_some() {
            // Both the countdown label and the deadline check tick here.
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let due = self
            .queue
            .schedule
            .as_ref()
            .is_some_and(|s| std::time::Instant::now() >= s.at);
        if due {
            let plan = self.queue.schedule.take().expect("checked due");
            let day = if plan.tomorrow { " tomorrow" } else { "" };
            if self.encode_running() {
                self.push_log(format!(
                    "scheduled start{day}: a job is already running - plan dropped"
                ));
            } else if job::next_queued(&self.queue.jobs).is_none() {
                self.push_log(format!("scheduled start{day}: no queued job left"));
            } else {
                self.push_log(format!("scheduled start{day}: starting the queue"));
                self.queue.auto = true;
                self.start_next_queued(ctx);
            }
        }
    }

    fn start_next_queued(&mut self, ctx: &egui::Context) {
        while let Some(id) = self
            .queue
            .jobs
            .iter()
            .find(|j| j.state == JobState::Queued)
            .map(|j| j.id)
        {
            let (source, output) = {
                let job = self.queue.jobs.iter().find(|j| j.id == id).unwrap();
                (job.source.clone(), job.output.clone())
            };
            if output.exists() {
                if let Some(job) = self.queue.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = JobState::Failed {
                        error: "output file already exists - delete or rename it, then requeue"
                            .to_string(),
                    };
                }
                self.push_log(format!(
                    "job #{id} skipped: {} already exists",
                    output.display()
                ));
                self.persist_queue();
                continue;
            }
            let Some(encoder) = essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "svt-av1",
                "",
            ) else {
                self.queue.auto = false;
                self.push_log("ERROR: SvtAv1EncApp.exe not found - install it on the Tools page");
                return;
            };
            let ffprobe = essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "ffmpeg",
                "bin/ffprobe.exe",
            );
            let dovi_tool = essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "dovi_tool",
                "",
            );
            let hdr10plus_tool = essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "hdr10plus_tool",
                "",
            );
            let settings = self
                .queue
                .jobs
                .iter()
                .find(|j| j.id == id)
                .map(|j| j.settings.clone())
                .unwrap_or_default();

            if let Some(job) = self.queue.jobs.iter_mut().find(|j| j.id == id) {
                job.state = JobState::Running;
            }
            self.queue.running_id = Some(id);
            self.queue.cancel = std::sync::Arc::new(essencoder_runner::Cancel::new());
            self.queue.pids = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            self.queue.grain_pids = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            self.queue.audio_pids = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            // The Encode page's live widgets (progress bar + log) display the
            // current encode, whoever started it.
            self.encode.progress = None;
            self.encode.grain_progress = None;
            self.encode.total_hint = None;
            self.encode.started_at = Some(std::time::Instant::now());
            self.encode.stage_started_at = Some(std::time::Instant::now());
            self.encode.stage_shown = None;
            self.encode.encoder_log.clear();
            self.encode.command_line = None;
            self.encode.job_commands.clear();
            self.push_log(format!("job #{id} started: {}", output.display()));
            self.persist_queue();

            let svt_fg = essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "svt-fg",
                "SvtFgEssential.exe",
            );
            let svt_scd = essencoder_tools::binary_path(
                &self.manifest,
                &essencoder_tools::paths::tools_dir(),
                "svt-fg",
                "SvtScdEssential.exe",
            );
            // The Opus registry is shared with the Encode page: a job
            // whose audio plan matches a running pass joins it there.
            let run = EncodeRun {
                encoder,
                source,
                output,
                settings,
                sample: None,
                dims: None,
                frame_count: None,
                video_info: None,
                ffprobe,
                dovi_tool,
                hdr10plus_tool,
                svt_fg,
                svt_scd,
                job_id: Some(id),
                cancel: self.queue.cancel.clone(),
                pids: self.queue.pids.clone(),
                grain_pids: self.queue.grain_pids.clone(),
                audio_pids: self.queue.audio_pids.clone(),
                audio_registry: self.encode.audio_registry.clone(),
            };
            self.spawn_encode_worker(ctx, run);
            return;
        }
        // Nothing queued anymore.
        self.queue.auto = false;
    }

    pub(super) fn cancel_queue(&mut self) {
        let Some(id) = self.queue.running_id else {
            return;
        };
        self.queue.auto = false;
        self.resume_before_kill();
        self.queue.cancel.signal();
        // Every slot: an overlapped grain analysis and an audio pass have
        // their own children.
        let mut killed = 0;
        for slot in [
            &self.queue.pids,
            &self.queue.grain_pids,
            &self.queue.audio_pids,
        ] {
            for pid in std::mem::take(&mut *slot.lock().unwrap()) {
                if essencoder_runner::kill_pid(pid).is_ok() {
                    killed += 1;
                }
            }
        }
        self.push_log(format!(
            "job #{id}: cancel requested - stopped {killed} process(es)..."
        ));
    }

    fn persist_queue(&mut self) {
        // Success clears an earlier failure line: the error stays visible
        // until a save proves the disk problem is gone (drawing used to
        // `take()` it, so it flashed for a single frame and was missed).
        self.queue.persist_error = self
            .queue
            .persist()
            .map(|err| format!("could not save jobs.json: {err}"));
    }

    /// Called from the event drain when a queued encode exits.
    pub(super) fn handle_queue_done(&mut self, report: EncodeDoneReport, ctx: &egui::Context) {
        let Some(id) = report.job_id else { return };
        self.queue.running_id = None;
        // A running job just ended: a close-confirmation dialog that is
        // still open no longer describes the truth (see `close_guard`).
        self.confirm_close = None;
        let state = if report.cancelled {
            JobState::Cancelled
        } else if report.ok {
            JobState::Done {
                size_bytes: report.size_bytes,
                secs: report.secs,
                warning: report.warning.clone(),
            }
        } else {
            JobState::Failed {
                error: report.why.clone(),
            }
        };
        if let Some(job) = self.queue.jobs.iter_mut().find(|j| j.id == id) {
            job.state = state;
        }
        // Build the message from an owned copy so `push_log` can take &mut self.
        let msg = match self
            .queue
            .jobs
            .iter()
            .find(|j| j.id == id)
            .map(|j| j.state.clone())
        {
            Some(JobState::Done {
                size_bytes,
                secs,
                warning,
            }) => {
                let base = format!(
                    "job #{id} finished: {:.1} MB in {}",
                    size_bytes as f64 / 1e6,
                    super::progress_ui::fmt_secs(secs as f64)
                );
                match warning {
                    Some(w) => format!("{base} - WARNING: {w}"),
                    None => base,
                }
            }
            Some(JobState::Failed { error }) => format!("job #{id} FAILED: {error}"),
            Some(_) => format!("job #{id} cancelled"),
            None => String::new(),
        };
        if !msg.is_empty() {
            self.push_log(msg);
        }
        self.persist_queue();
        if !report.cancelled && self.queue.auto {
            self.start_next_queued(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::load_failure;

    #[test]
    fn an_unreadable_queue_says_what_happened_and_what_comes_next() {
        let err = anyhow::anyhow!("parsing jobs.json: invalid type");
        let line = load_failure(std::path::Path::new("C:\\app\\data\\jobs.json"), &err);
        // The user must be able to find the file and know a save replaces it.
        assert!(line.contains("C:\\app\\data\\jobs.json"), "{line}");
        assert!(line.contains("invalid type"), "{line}");
        assert!(line.contains("starts empty"), "{line}");
        assert!(line.contains("replaces"), "{line}");
    }
}
