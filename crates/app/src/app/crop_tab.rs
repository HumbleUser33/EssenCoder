//! Crop page: manual border values, ffmpeg black-bar detection and a large
//! cropped-frame preview.

use std::path::PathBuf;
use std::process::Command;

use eframe::egui;
use essencoder_core::crop::CropSettings;

use super::denoise_tab::vs_status;
use super::{EssenCoderApp, WorkerEvent};

/// Everything the Crop page keeps between frames: the child-process flag,
/// the preview frame/texture and its error, the inline message, and the
/// counter naming preview temps. Only `crop_tab` reads or writes it.
#[derive(Default)]
pub(super) struct CropState {
    /// A crop detection or crop preview child process is running.
    pub busy: bool,
    /// Cropped preview frame, once decoded from ffmpeg's PPM output.
    pub preview_frame: Option<essencoder_core::crop::CroppedFrame>,
    /// The preview as a GPU texture (built on the Crop page).
    pub preview: Option<egui::TextureHandle>,
    pub preview_error: Option<String>,
    /// Inline one-line status under the crop buttons (text, is_error).
    pub msg: Option<(String, bool)>,
    /// Counter giving each preview temp file a fresh name.
    pub preview_seq: u64,
}

impl EssenCoderApp {
    pub(super) fn crop_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_crop_detect = false;
        let mut want_crop_preview = false;

        egui::ScrollArea::vertical()
            .id_salt("crop_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                vs_status(ui);
                ui.separator();

                let f = &mut self.encode.settings.filters;
                ui.horizontal(|ui| {
                    ui.strong("Crop");
                    ui.weak("(removes black bars; runs before every other filter)");
                });
                let (src_w, src_h) = self
                    .encode
                    .info
                    .as_ref()
                    .map(|i| (i.width, i.height))
                    .unwrap_or((0, 0));
                ui.horizontal(|ui| {
                    for (label, edge) in [
                        ("left", &mut f.crop.left),
                        ("top", &mut f.crop.top),
                        ("right", &mut f.crop.right),
                        ("bottom", &mut f.crop.bottom),
                    ] {
                        ui.label(label);
                        ui.add(
                            egui::DragValue::new(edge)
                                .range(0..=4096)
                                .speed(2)
                                .suffix(" px"),
                        );
                    }
                });
                // The encoder requires even crops: snap odd input down to even.
                f.crop.round_even();
                if f.crop.is_active() {
                    if src_w == 0 {
                        ui.weak("open a video first to check the crop against the source size");
                    } else {
                        match f.crop.validate(src_w, src_h) {
                            Ok(()) => {
                                if let Some((w, h, _, _)) = f.crop.apply(src_w, src_h) {
                                    ui.weak(format!("{src_w} x {src_h}  ->  {w} x {h}"));
                                }
                            }
                            Err(why) => {
                                ui.colored_label(egui::Color32::from_rgb(235, 120, 100), why);
                            }
                        }
                    }
                }
                let crop_ok = src_w > 0 && f.crop.validate(src_w, src_h).is_ok();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.encode.crop.busy && src_w > 0,
                            egui::Button::new("Detect black bars"),
                        )
                        .on_hover_text(
                            "runs ffmpeg cropdetect at a few positions in the video\n\
                             and keeps only the borders black in every sample",
                        )
                        .clicked()
                    {
                        want_crop_detect = true;
                    }
                    if ui
                        .add_enabled(
                            !self.encode.crop.busy && f.crop.is_active() && crop_ok,
                            egui::Button::new("Preview"),
                        )
                        .on_hover_text("extracts one frame from the middle of the video, cropped")
                        .clicked()
                    {
                        want_crop_preview = true;
                    }
                    if f.crop.is_active() && ui.button("Clear").clicked() {
                        f.crop = Default::default();
                        self.encode.crop.preview = None;
                        self.encode.crop.preview_frame = None;
                        self.encode.crop.msg = None;
                    }
                    if self.encode.crop.busy {
                        ui.spinner();
                    }
                });
                if let Some((msg, is_err)) = &self.encode.crop.msg {
                    let color = if *is_err {
                        egui::Color32::from_rgb(235, 120, 100)
                    } else {
                        egui::Color32::GRAY
                    };
                    ui.colored_label(color, msg);
                }
                if f.crop.is_active() {
                    if let Some(info) = &self.encode.info {
                        if info.dovi_label().is_some() {
                            // Every DV profile's RPU goes through the guard
                            // now, Profile 5 included (item 31 passthrough).
                            ui.colored_label(
                                egui::Color32::from_rgb(255, 190, 90),
                                "Dolby Vision detected: the encode re-computes the L5 active-area \
                                 metadata for the cropped frame and verifies it first (see \
                                 docs/hdr-crop-accuracy.md) - if that ever fails, the DV layer is \
                                 dropped rather than left wrong.",
                            );
                        } else if info.hdr.hdr10_plus {
                            ui.weak(
                                "HDR10+ dynamic metadata is luminance-only: cropping does not \
                                 affect it.",
                            );
                        }
                    }
                }
                if let Some(err) = &self.encode.crop.preview_error {
                    ui.colored_label(egui::Color32::from_rgb(235, 120, 100), err);
                }
                if let Some(frame) = self.encode.crop.preview_frame.take() {
                    let image = egui::ColorImage::from_rgb(
                        [frame.width as usize, frame.height as usize],
                        &frame.rgb,
                    );
                    self.encode.crop.preview = Some(ui.ctx().load_texture(
                        "essencoder-crop-preview",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                if let Some(texture) = &self.encode.crop.preview {
                    // Big preview: the frame takes the whole rest of the page,
                    // so border lines and crop geometry are easy to check.
                    let max_w = ui.available_width().max(320.0);
                    let max_h = ui.available_height().max(260.0);
                    ui.add(
                        egui::Image::from_texture(texture)
                            .max_size(egui::vec2(max_w, max_h))
                            .maintain_aspect_ratio(true),
                    )
                    .on_hover_text(
                        "one cropped frame from the middle of the video.\n\
                         HDR sources are shown without tone-mapping, so the colors can\n\
                         look pale or dark - what matters here is the crop geometry.",
                    );
                }
            });

        if want_crop_detect {
            self.start_crop_detect(&ctx);
        }
        if want_crop_preview {
            self.start_crop_preview(&ctx);
        }
    }

    /// Path of the bundled ffmpeg (crop detection + previews).
    fn ffmpeg_exe(&self) -> Option<PathBuf> {
        essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffmpeg.exe",
        )
    }

    /// Sample ffmpeg `cropdetect` at a few positions spread over the video
    /// (worker thread); the merged, safe result arrives as
    /// `WorkerEvent::CropDetect`.
    fn start_crop_detect(&mut self, ctx: &egui::Context) {
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let Some(info) = &self.encode.info else {
            return;
        };
        let (Some(ffmpeg), duration) = (self.ffmpeg_exe(), info.duration_secs) else {
            self.encode.crop.msg = Some((
                "ffmpeg not installed - use the Tools page".to_string(),
                true,
            ));
            return;
        };
        let (src_w, src_h) = (info.width, info.height);
        self.encode.crop.busy = true;
        self.encode.crop.msg = Some(("detecting black bars (ffmpeg)...".to_string(), false));
        self.encode.crop.preview = None;
        self.encode.crop.preview_error = None;
        // Five 1-second samples for a normal movie, three for a short clip.
        let count = if duration >= 15.0 { 5 } else { 3 };
        let times: Vec<f64> = (0..count)
            .map(|i| ((i as f64 + 0.5) / count as f64 * duration).max(0.0))
            .collect();
        let tx = self.tx.clone();
        self.push_log(format!(
            "cropdetect: {count} sample(s) at {}s...",
            times
                .iter()
                .map(|t| format!("{t:.0}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        std::thread::spawn(move || {
            let mut samples = Vec::new();
            let mut last_err = String::new();
            for t in times {
                // run_capture (not .output()) adds CREATE_NO_WINDOW: without
                // it the portable build flashes a console per cropdetect run.
                let mut cmd = Command::new(&ffmpeg);
                cmd.arg("-hide_banner")
                    .arg("-nostats")
                    .arg("-ss")
                    .arg(t.to_string())
                    .arg("-i")
                    .arg(&source)
                    .args([
                        "-t",
                        "1",
                        "-an",
                        "-sn",
                        "-vf",
                        "cropdetect",
                        "-f",
                        "null",
                        "-",
                    ]);
                match essencoder_runner::run_capture(&mut cmd) {
                    Ok(out) => {
                        let text = String::from_utf8_lossy(&out.stderr);
                        samples.extend(
                            text.lines()
                                .filter_map(essencoder_core::crop::parse_cropdetect_line),
                        );
                    }
                    Err(err) => last_err = format!("running ffmpeg: {err}"),
                }
            }
            let event = if samples.is_empty() {
                Err(if last_err.is_empty() {
                    "cropdetect reported nothing for this source".to_string()
                } else {
                    last_err
                })
            } else {
                Ok(essencoder_core::crop::merge_cropdetect(
                    &samples, src_w, src_h,
                ))
            };
            tx.send(WorkerEvent::CropDetect(event)).ok();
        });
        ctx.request_repaint();
    }

    pub(super) fn handle_crop_detect(&mut self, result: Result<Option<CropSettings>, String>) {
        self.encode.crop.busy = false;
        match result {
            Ok(Some(crop)) => {
                self.push_log(format!(
                    "black bars detected: left {} top {} right {} bottom {}",
                    crop.left, crop.top, crop.right, crop.bottom
                ));
                self.encode.settings.filters.crop = crop;
                self.encode.crop.msg = Some((
                    "black bars detected - check the values, then Preview".to_string(),
                    false,
                ));
            }
            Ok(None) => self.encode.crop.msg = Some(("no black bars detected".to_string(), false)),
            Err(why) => {
                self.push_log(format!("crop detection failed: {why}"));
                self.encode.crop.msg = Some((format!("crop detection failed: {why}"), true));
            }
        }
    }

    /// Extract one cropped frame (middle of the video) as PPM for the big
    /// preview (worker thread).
    fn start_crop_preview(&mut self, ctx: &egui::Context) {
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let Some(info) = &self.encode.info else {
            return;
        };
        let crop = self.encode.settings.filters.crop;
        if !crop.is_active() || crop.validate(info.width, info.height).is_err() {
            return;
        }
        let Some((w, h, x, y)) = crop.apply(info.width, info.height) else {
            return;
        };
        let Some(ffmpeg) = self.ffmpeg_exe() else {
            self.encode.crop.preview_error =
                Some("ffmpeg not installed - use the Tools page".to_string());
            return;
        };
        // PPM (binary P6): ffmpeg writes the decoded pixels raw, so the
        // preview shows exactly what the crop selects - no JPEG encoder
        // or egui file loader in between. Fresh name per preview keeps
        // concurrent captures apart.
        self.encode.crop.preview_seq += 1;
        let out = essencoder_tools::paths::data_dir()
            .join(format!("crop-preview-{}.ppm", self.encode.crop.preview_seq));
        let t = (info.duration_secs / 2.0).max(0.0);
        self.encode.crop.busy = true;
        self.encode.crop.preview_error = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let vf = format!("crop={w}:{h}:{x}:{y},format=rgb24");
            let mut cmd = Command::new(&ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
                .arg("-ss")
                .arg(t.to_string())
                .arg("-i")
                .arg(&source)
                .args(["-vf", &vf, "-frames:v", "1"])
                .arg(&out);
            let event = match essencoder_runner::run_capture(&mut cmd) {
                Ok(o) if o.status.success() => {
                    let frame = std::fs::read(&out)
                        .ok()
                        .and_then(|bytes| essencoder_core::crop::parse_ppm(&bytes))
                        .ok_or_else(|| "could not decode the preview frame".to_string());
                    let _ = std::fs::remove_file(&out);
                    WorkerEvent::CropPreview(frame)
                }
                Ok(o) => WorkerEvent::CropPreview(Err(String::from_utf8_lossy(&o.stderr)
                    .trim()
                    .to_string())),
                Err(err) => WorkerEvent::CropPreview(Err(format!("running ffmpeg: {err}"))),
            };
            tx.send(event).ok();
        });
        ctx.request_repaint();
    }

    pub(super) fn handle_crop_preview(
        &mut self,
        frame: Result<essencoder_core::crop::CroppedFrame, String>,
    ) {
        self.encode.crop.busy = false;
        match frame {
            Ok(frame) => {
                self.encode.crop.preview_frame = Some(frame);
                self.encode.crop.preview = None; // rebuilt on next paint
                self.encode.crop.preview_error = None;
            }
            Err(why) => self.encode.crop.preview_error = Some(format!("preview failed: {why}")),
        }
    }
}
