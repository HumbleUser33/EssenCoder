//! Video page: pick the source file and show everything the probe knows
//! about it (dimensions, colors, HDR / Dolby Vision, track counts).

use std::path::Path;

use eframe::egui;
use essencoder_core::encode::Container;

use super::encode_tab::{default_output, fmt_secs, probe_ffprobe};
use super::{EssenCoderApp, WorkerEvent};

impl EssenCoderApp {
    pub(super) fn video_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut want_open = false;

        egui::ScrollArea::vertical()
            .id_salt("video_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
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
                    let out = self
                        .encode
                        .settings
                        .filters
                        .output_size(info.width, info.height);
                    if out != (info.width, info.height) {
                        ui.weak(format!(
                            "encode size: {} x {} (crop / resize applied)",
                            out.0, out.1
                        ));
                    }
                }
            });

        if want_open {
            self.open_video_dialog(ctx);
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
}
