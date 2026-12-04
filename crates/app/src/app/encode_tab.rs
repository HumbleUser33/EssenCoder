//! The Encode screen: source card, encoder settings, WebM encode with
//! live progress, and the 10-second test encode.

use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;
use essencoder_core::encode::{build_encode_args, GrainMode, RateControl, SampleRange, Speed};
use essencoder_core::probe::VideoInfo;
use essencoder_core::progress::{parse_progress_line, EncodeProgress};

use super::{EssenCoderApp, WorkerEvent};

/// Report sent by the encode worker when the encoder exits.
pub struct EncodeDoneReport {
    pub cancelled: bool,
    pub ok: bool,
    pub why: String,
    pub output: PathBuf,
    pub size_bytes: u64,
    pub secs: u64,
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
    pub done_msg: Option<(String, bool)>, // (text, is_error)
    pub encoder_log: Vec<String>,
    pub started_at: Option<Instant>,
    /// Cancel plumbing shared with the encode worker.
    pub cancel: Arc<AtomicBool>,
    pub pid: Arc<Mutex<Option<u32>>>,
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

/// `Sample.mkv` -> `Sample.av1.webm` (same folder).
fn default_output(source: &Path) -> String {
    source.with_extension("av1.webm").display().to_string()
}

/// Output path for the test encode, derived from the user's output.
fn test_output_for(output: &str) -> String {
    let path = Path::new(output);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    path.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}-test.webm"))
        .display()
        .to_string()
}

fn fmt_secs(total: f64) -> String {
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

impl EssenCoderApp {
    pub(super) fn encode_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_open = false;
        let mut want_encode = false;
        let mut want_test = false;
        let mut want_cancel = false;

        // ---- source ------------------------------------------------------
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
                    ui.label(format!(
                        "{} audio track(s) (ignored in v1)",
                        info.audio_streams
                    ));
                    ui.end_row();
                    ui.weak(&info.color);
                });
        }
        ui.separator();

        // ---- encoder settings --------------------------------------------
        let running = self.encode.running;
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
                        self.encode.settings.max_bitrate = if enabled { Some(value) } else { None };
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
                        GrainMode::Off => "off",
                        GrainMode::Auto => "Auto-FGS (analyze source)",
                        GrainMode::Manual => "film grain (1-50)",
                        GrainMode::Photon => "photon noise (ISO)",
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
                    });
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
                        ui.label("FGS seed (0 = vary per frame)");
                        let mut seed = self.encode.settings.grain.fgs_seed.unwrap_or(0) as i64;
                        if ui
                            .add(egui::DragValue::new(&mut seed).range(0..=65535))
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
                        ui.label("ISO");
                        ui.add(
                            egui::DragValue::new(&mut self.encode.settings.grain.photon_iso)
                                .range(1..=100_000)
                                .speed(50),
                        );
                        ui.end_row();
                        ui.label("Chroma noise");
                        ui.checkbox(&mut self.encode.settings.grain.photon_chroma, "");
                        ui.end_row();
                    }
                }

                if !self.encode.settings.zones.is_empty() {
                    ui.label("Zones (Auto-Boost)");
                    ui.label(format!(
                        "{} zones - shown here, edited in Phase 4",
                        self.encode.settings.zones.len()
                    ));
                    ui.end_row();
                }
            });
        ui.separator();

        // ---- output + actions ---------------------------------------------
        ui.horizontal(|ui| {
            ui.label("Output");
            ui.add_sized(
                [ui.available_width().max(300.0), 0.0],
                egui::TextEdit::singleline(&mut self.encode.output),
            );
        });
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

        // ---- progress -------------------------------------------------------
        if self.encode.running {
            let frac = self
                .encode
                .progress
                .filter(|p| p.frames_total > 0)
                .map(|p| p.frames_done as f32 / p.frames_total as f32)
                .unwrap_or(0.0);
            let bar = match self.encode.progress {
                Some(p) => {
                    let eta = if p.fps > 0.0 && p.frames_total >= p.frames_done {
                        fmt_secs((p.frames_total - p.frames_done) as f64 / p.fps)
                    } else {
                        "-".to_string()
                    };
                    egui::ProgressBar::new(frac.min(1.0)).text(format!(
                        "{} / {} frames    {:.1} fps    {:.0} kb/s    {:.1} MB    ETA {eta}",
                        p.frames_done, p.frames_total, p.fps, p.kbps, p.size_mb
                    ))
                }
                None => egui::ProgressBar::new(frac).text("starting encoder (indexing input)..."),
            };
            ui.add(bar);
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

        // ---- command preview + encoder log ---------------------------------
        if let (Some(source), false) = (&self.encode.source, running) {
            let preview = build_encode_args(
                &self.encode.settings,
                source,
                Path::new(&self.encode.output),
                None,
            )
            .join(" ");
            ui.collapsing("Command line (advanced)", |ui| {
                ui.monospace(egui::RichText::new(preview).small());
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

        // ---- execute deferred actions ---------------------------------------
        if want_open {
            self.open_video_dialog(ctx);
        }
        if want_encode {
            self.start_encode(ctx, false);
        }
        if want_test {
            self.start_encode(ctx, true);
        }
        if want_cancel {
            self.cancel_encode();
        }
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
        self.encode.output = default_output(&path);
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
            let result = essencoder_runner::run_capture(Command::new(&ffprobe).args([
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_streams",
                "-show_format",
                path.to_string_lossy().as_ref(),
            ]))
            .map_err(|err| format!("running ffprobe: {err}"))
            .and_then(|out| {
                String::from_utf8(out.stdout).map_err(|err| format!("ffprobe output: {err}"))
            })
            .and_then(|text| {
                essencoder_core::probe::parse_ffprobe_json(&text).map_err(|err| format!("{err:#}"))
            });
            let event = match result {
                Ok(info) => WorkerEvent::Probe(Ok(Box::new(info))),
                Err(error) => WorkerEvent::Probe(Err(error)),
            };
            tx.send(event).ok();
            ctx.request_repaint();
        });
    }

    fn start_encode(&mut self, ctx: &egui::Context, test: bool) {
        if self.encode.running {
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
        let args = build_encode_args(&self.encode.settings, &source, &output, sample);

        self.encode.running = true;
        self.encode.progress = None;
        self.encode.done_msg = None;
        self.encode.started_at = Some(Instant::now());
        self.encode.encoder_log.clear();
        self.encode.encoder_log.push(args.join(" "));
        self.encode.cancel = Arc::new(AtomicBool::new(false));
        self.encode.pid = Arc::new(Mutex::new(None));

        self.push_log(format!(
            "{} started: {}",
            if test { "test encode" } else { "encode" },
            output.display()
        ));

        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let cancel = self.encode.cancel.clone();
        let pid_slot = self.encode.pid.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let send = |event: WorkerEvent| {
                tx.send(event).ok();
                ctx.request_repaint();
            };
            let mut child =
                match essencoder_runner::StreamedChild::spawn(Command::new(&encoder).args(&args)) {
                    Ok(child) => child,
                    Err(err) => {
                        send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                            cancelled: false,
                            ok: false,
                            why: format!("could not start the encoder: {err}"),
                            output,
                            size_bytes: 0,
                            secs: 0,
                        })));
                        return;
                    }
                };
            *pid_slot.lock().unwrap() = Some(child.pid());

            // Drain stdout into the void (the bitstream goes to the file).
            if let Some(stdout) = child.take_stdout() {
                std::thread::spawn(move || {
                    let mut sink = Vec::new();
                    let _ = stdout.take(64 * 1024 * 1024).read_to_end(&mut sink);
                });
            }
            let Some(stderr) = child.take_stderr() else {
                send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                    cancelled: false,
                    ok: false,
                    why: "encoder has no stderr?".to_string(),
                    output,
                    size_bytes: 0,
                    secs: 0,
                })));
                return;
            };
            for line in std::io::BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if let Some(progress) = parse_progress_line(&line) {
                    send(WorkerEvent::EncodeProgress(progress));
                } else {
                    let trimmed = line.trim().to_string();
                    if !trimmed.is_empty() {
                        send(WorkerEvent::EncodeLine(trimmed));
                    }
                }
            }
            let status = child.wait();
            let cancelled = cancel.load(Ordering::Relaxed);
            // The pid is gone once the process exited.
            *pid_slot.lock().unwrap() = None;
            let (ok, why) = match status {
                Ok(status) if status.success() => (true, String::new()),
                Ok(status) => (false, format!("encoder exited with {status}")),
                Err(err) => (false, format!("waiting for the encoder: {err}")),
            };
            let size_bytes = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
            send(WorkerEvent::EncodeDone(Box::new(EncodeDoneReport {
                cancelled,
                ok,
                why,
                output,
                size_bytes,
                secs: started.elapsed().as_secs(),
            })));
        });
    }

    fn cancel_encode(&mut self) {
        if !self.encode.running {
            return;
        }
        self.encode.cancel.store(true, Ordering::Relaxed);
        let pid = *self.encode.pid.lock().unwrap();
        if let Some(pid) = pid {
            match essencoder_runner::kill_pid(pid) {
                Ok(()) => self.push_log("cancel requested - stopping encoder..."),
                Err(err) => self.push_log(format!("ERROR cancelling encode: {err}")),
            }
        }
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
        } = report;
        self.encode.running = false;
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
            default_output(Path::new(r"C:\v\Sample.mkv")),
            r"C:\v\Sample.av1.webm"
        );
        assert_eq!(
            test_output_for(r"C:\v\Sample.av1.webm"),
            r"C:\v\Sample.av1-test.webm"
        );
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_secs(-1.0), "-");
        assert_eq!(fmt_secs(9.5), "0:09");
        assert_eq!(fmt_secs(83.0), "1:23");
        assert_eq!(fmt_secs(3723.0), "1h 02m");
    }
}
