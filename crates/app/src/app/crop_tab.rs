//! Crop page: manual border values, ffmpeg black-bar detection and a big
//! interactive 1:1 frame preview with pan sliders and a pixel loupe.

use std::path::PathBuf;
use std::process::Command;

use eframe::egui;
use essencoder_core::crop::CropSettings;

use super::denoise_tab::vs_status;
use super::{EssenCoderApp, WorkerEvent};
use crate::theme;

/// Everything the Crop page keeps between frames: the child-process flag,
/// the preview frame/texture and its error, the inline message, and the
/// counter naming preview temps, and the pan position of the 1:1 view.
/// Only `crop_tab` reads or writes it.
pub(super) struct CropState {
    /// A crop detection or crop preview child process is running.
    pub busy: bool,
    /// Full-frame preview, once decoded from ffmpeg's PPM output.
    pub preview_frame: Option<essencoder_core::crop::CroppedFrame>,
    /// The preview as a GPU texture (built on the Crop page, NEAREST so
    /// the 1:1 view and the loupe show real individual pixels).
    pub preview: Option<egui::TextureHandle>,
    pub preview_error: Option<String>,
    /// Inline one-line status under the crop buttons (text, is_error).
    pub msg: Option<(String, bool)>,
    /// Counter giving each preview temp file a fresh name.
    pub preview_seq: u64,
    /// Source the running/last cropdetect was for: a result that arrives
    /// after a source switch is stale and gets dropped, not applied.
    pub detect_for: Option<std::path::PathBuf>,
    /// Same for the preview child process.
    pub preview_for: Option<std::path::PathBuf>,
    /// Normalized pan of the 1:1 window (0..=1, only used when the frame
    /// is larger than the on-screen window).
    pub pan_x: f32,
    pub pan_y: f32,
}

impl Default for CropState {
    fn default() -> Self {
        Self {
            busy: false,
            preview_frame: None,
            preview: None,
            preview_error: None,
            msg: None,
            preview_seq: 0,
            detect_for: None,
            preview_for: None,
            // Start centered: the middle is where the action is.
            pan_x: 0.5,
            pan_y: 0.5,
        }
    }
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
                    ui.label(theme::title("Crop"));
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
                        ui.label(label).on_hover_text(
                            "pixels cut away from this edge of the frame - the same numbers \
                             the loupe shows. Odd values snap down: the encoder needs even \
                             cuts.",
                        );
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
                                ui.colored_label(theme::danger(), why);
                            }
                        }
                    }
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.encode.crop.busy && src_w > 0,
                            egui::Button::new(format!("{} Detect black bars", theme::icon::SCAN)),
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
                            !self.encode.crop.busy && src_w > 0,
                            egui::Button::new(format!("{} Preview", theme::icon::EYE)),
                        )
                        .on_hover_text(
                            "extracts one full frame from the middle of the video:\n\
                             a 1:1 view you can pan, with a loupe while the mouse\n\
                             is held on it - the crop lines draw on top",
                        )
                        .clicked()
                    {
                        want_crop_preview = true;
                    }
                    if f.crop.is_active()
                        && ui
                            .button("Clear")
                            .on_hover_text("set all four edges back to 0 and drop the preview")
                            .clicked()
                    {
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
                        theme::danger()
                    } else {
                        theme::muted_text()
                    };
                    ui.colored_label(color, msg);
                }
                if f.crop.is_active() {
                    if let Some(info) = &self.encode.info {
                        if info.dovi_label().is_some() {
                            // Every DV profile's RPU goes through the guard
                            // now, Profile 5 included (item 31 passthrough).
                            ui.colored_label(
                                theme::info(),
                                "Dolby Vision detected: the app re-computes the L5 active-area \
                                 metadata for the cropped frame and verifies it first - if that \
                                 ever fails, the DV layer is dropped rather than left wrong.",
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
                    ui.colored_label(theme::danger(), err);
                }
                if let Some(frame) = self.encode.crop.preview_frame.take() {
                    let image = egui::ColorImage::from_rgb(
                        [frame.width as usize, frame.height as usize],
                        &frame.rgb,
                    );
                    // NEAREST sampling: the view is 1:1 and the loupe is an
                    // integer zoom, so pixels must stay crisp square blocks.
                    self.encode.crop.preview = Some(ui.ctx().load_texture(
                        "essencoder-crop-preview",
                        image,
                        egui::TextureOptions::NEAREST,
                    ));
                }
                if let Some(texture) = &self.encode.crop.preview {
                    // Interactive 1:1 preview of the FULL frame: the window
                    // shows as many real source pixels as fit on screen, the
                    // two sliders pan it, and holding the mouse on the frame
                    // opens a loupe with the pixel position counted from the
                    // edges - so a black border can be measured, then typed
                    // into the number fields above (same coordinate space).
                    let crop_settings = self.encode.settings.filters.crop;
                    let ppp = ui.ctx().pixels_per_point().max(0.1);
                    let tex_size = texture.resolution(); // [w, h] in pixels (always > 0)
                    let (tex_w, tex_h) = (tex_size[0] as u32, tex_size[1] as u32);
                    // Leave room for the two slider rows and the hint line.
                    let max_w_px = (ui.available_width().max(320.0) * ppp).floor() as u32;
                    let max_h_px = ((ui.available_height() - 84.0).max(240.0) * ppp).floor() as u32;
                    let view_w_px = tex_w.min(max_w_px).max(16);
                    let view_h_px = tex_h.min(max_h_px).max(16);
                    let (wide, tall) = (view_w_px < tex_w, view_h_px < tex_h);
                    ui.add_enabled_ui(wide, |ui| {
                        ui.add(
                            egui::Slider::new(&mut self.encode.crop.pan_x, 0.0..=1.0)
                                .text("Pan left/right")
                                .show_value(false),
                        );
                    });
                    ui.add_enabled_ui(tall, |ui| {
                        ui.add(
                            egui::Slider::new(&mut self.encode.crop.pan_y, 0.0..=1.0)
                                .text("Pan up/down")
                                .show_value(false),
                        );
                    });
                    let view_size = egui::vec2(view_w_px as f32 / ppp, view_h_px as f32 / ppp);
                    let (rect, resp) =
                        ui.allocate_exact_size(view_size, egui::Sense::click_and_drag());
                    let painter = ui.painter();
                    painter.rect_filled(rect, 0.0, egui::Color32::BLACK);
                    let ox = essencoder_core::crop::view_origin(
                        tex_w,
                        view_w_px,
                        self.encode.crop.pan_x,
                    );
                    let oy = essencoder_core::crop::view_origin(
                        tex_h,
                        view_h_px,
                        self.encode.crop.pan_y,
                    );
                    let uv = egui::Rect::from_min_max(
                        egui::pos2(ox as f32 / tex_w as f32, oy as f32 / tex_h as f32),
                        egui::pos2(
                            (ox + view_w_px) as f32 / tex_w as f32,
                            (oy + view_h_px) as f32 / tex_h as f32,
                        ),
                    );
                    painter.image(texture.id(), rect, uv, egui::Color32::WHITE);
                    // Crop lines, in the frame's pixel coordinates.
                    if crop_settings.is_active() && crop_settings.validate(tex_w, tex_h).is_ok() {
                        let to_x = |fx: f32| {
                            rect.left() + (fx - ox as f32) / view_w_px as f32 * rect.width()
                        };
                        let to_y = |fy: f32| {
                            rect.top() + (fy - oy as f32) / view_h_px as f32 * rect.height()
                        };
                        let kept = egui::Rect::from_min_max(
                            egui::pos2(
                                to_x(crop_settings.left as f32),
                                to_y(crop_settings.top as f32),
                            ),
                            egui::pos2(
                                to_x((tex_w - crop_settings.right) as f32),
                                to_y((tex_h - crop_settings.bottom) as f32),
                            ),
                        )
                        .intersect(rect);
                        // Fully inside the view: bright lines; the viewport
                        // border alone means the crop cuts are off-screen.
                        let fills_view = (kept.min - rect.min).length() < 0.5
                            && (kept.max - rect.max).length() < 0.5;
                        let color = if fills_view {
                            theme::overlay_cut_dim()
                        } else {
                            theme::overlay_cut()
                        };
                        // Outside so the 1 px line covers the FIRST BLACK
                        // row that gets cut - an Inside line would sit on
                        // the last content row and look like it eats one.
                        painter.rect_stroke(
                            kept,
                            0.0,
                            egui::Stroke::new(1.0, color),
                            egui::StrokeKind::Outside,
                        );
                    }
                    painter.rect_stroke(
                        rect,
                        0.0,
                        egui::Stroke::new(1.0, theme::picture_border()),
                        egui::StrokeKind::Inside,
                    );
                    // The loupe: hold the mouse button on the frame.
                    const LOUPE_SPAN_PX: u32 = 25; // real pixels across the loupe
                    const LOUPE_ZOOM: f32 = 8.0; // physical pixels per source pixel
                    if let Some(hp) = resp
                        .hover_pos()
                        .filter(|_| resp.is_pointer_button_down_on())
                    {
                        let fx = ox as f32 + (hp.x - rect.left()) / rect.width() * view_w_px as f32;
                        let fy = oy as f32 + (hp.y - rect.top()) / rect.height() * view_h_px as f32;
                        let lx =
                            essencoder_core::crop::loupe_origin(fx, LOUPE_SPAN_PX, tex_w) as f32;
                        let ly =
                            essencoder_core::crop::loupe_origin(fy, LOUPE_SPAN_PX, tex_h) as f32;
                        let luv = egui::Rect::from_min_max(
                            egui::pos2(lx / tex_w as f32, ly / tex_h as f32),
                            egui::pos2(
                                (lx + LOUPE_SPAN_PX as f32) / tex_w as f32,
                                (ly + LOUPE_SPAN_PX as f32) / tex_h as f32,
                            ),
                        );
                        let want = LOUPE_SPAN_PX as f32 * LOUPE_ZOOM / ppp;
                        let size = want
                            .min(rect.width() - 8.0)
                            .min(rect.height() - 8.0)
                            .max(48.0);
                        let mut lr = egui::Rect::from_center_size(hp, egui::vec2(size, size));
                        if lr.min.x < rect.min.x {
                            lr.max.x += rect.min.x - lr.min.x;
                            lr.min.x = rect.min.x;
                        }
                        if lr.max.x > rect.max.x {
                            lr.min.x -= lr.max.x - rect.max.x;
                            lr.max.x = rect.max.x;
                        }
                        if lr.min.y < rect.min.y {
                            lr.max.y += rect.min.y - lr.min.y;
                            lr.min.y = rect.min.y;
                        }
                        if lr.max.y > rect.max.y {
                            lr.min.y -= lr.max.y - rect.max.y;
                            lr.max.y = rect.max.y;
                        }
                        painter.image(texture.id(), lr, luv, egui::Color32::WHITE);
                        // The crop lines at loupe zoom: yellow boundary +
                        // the area that will be cut shaded, so the setting
                        // can be checked against the real black border.
                        if crop_settings.is_active() && crop_settings.validate(tex_w, tex_h).is_ok()
                        {
                            let span = LOUPE_SPAN_PX as f32;
                            let lto_x = |fx: f32| lr.min.x + (fx - lx) / span * lr.width();
                            let lto_y = |fy: f32| lr.min.y + (fy - ly) / span * lr.height();
                            let edges = [
                                (true, crop_settings.left as f32),
                                (true, (tex_w - crop_settings.right) as f32),
                                (false, crop_settings.top as f32),
                                (false, (tex_h - crop_settings.bottom) as f32),
                            ];
                            let shade = theme::overlay_shade();
                            let (cl, cr, ct, cb) = (edges[0].1, edges[1].1, edges[2].1, edges[3].1);
                            if cl > lx {
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        lr.min,
                                        egui::pos2(lto_x(cl), lr.max.y),
                                    ),
                                    0.0,
                                    shade,
                                );
                            }
                            if cr < lx + span {
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(lto_x(cr), lr.min.y),
                                        lr.max,
                                    ),
                                    0.0,
                                    shade,
                                );
                            }
                            if ct > ly {
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        lr.min,
                                        egui::pos2(lr.max.x, lto_y(ct)),
                                    ),
                                    0.0,
                                    shade,
                                );
                            }
                            if cb < ly + span {
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(lr.min.x, lto_y(cb)),
                                        lr.max,
                                    ),
                                    0.0,
                                    shade,
                                );
                            }
                            let cstroke = egui::Stroke::new(1.0, theme::overlay_cut());
                            for (vert, x) in edges {
                                let (from, to) = if vert {
                                    (lx, lx + span)
                                } else {
                                    (ly, ly + span)
                                };
                                if x > from && x < to {
                                    if vert {
                                        let sx = lto_x(x);
                                        painter.line_segment(
                                            [egui::pos2(sx, lr.min.y), egui::pos2(sx, lr.max.y)],
                                            cstroke,
                                        );
                                    } else {
                                        let sy = lto_y(x);
                                        painter.line_segment(
                                            [egui::pos2(lr.min.x, sy), egui::pos2(lr.max.x, sy)],
                                            cstroke,
                                        );
                                    }
                                }
                            }
                        }
                        // Crosshair on the hovered pixel + a box on that pixel.
                        let cx = lr.min.x + (fx - lx) / LOUPE_SPAN_PX as f32 * lr.width();
                        let cy = lr.min.y + (fy - ly) / LOUPE_SPAN_PX as f32 * lr.height();
                        let hair = egui::Stroke::new(1.0, theme::overlay_crosshair());
                        painter.line_segment(
                            [egui::pos2(lr.min.x, cy), egui::pos2(lr.max.x, cy)],
                            hair,
                        );
                        painter.line_segment(
                            [egui::pos2(cx, lr.min.y), egui::pos2(cx, lr.max.y)],
                            hair,
                        );
                        let col = essencoder_core::crop::pixel_at(fx, tex_w);
                        let row = essencoder_core::crop::pixel_at(fy, tex_h);
                        let cell = lr.width() / LOUPE_SPAN_PX as f32;
                        let bx = lr.min.x + (col as f32 - lx) * cell;
                        let by = lr.min.y + (row as f32 - ly) * cell;
                        painter.rect_stroke(
                            egui::Rect::from_min_size(egui::pos2(bx, by), egui::vec2(cell, cell)),
                            0.0,
                            egui::Stroke::new(1.0, theme::overlay_pixel()),
                            egui::StrokeKind::Inside,
                        );
                        painter.rect_stroke(
                            lr,
                            0.0,
                            egui::Stroke::new(1.5, theme::overlay_edge()),
                            egui::StrokeKind::Inside,
                        );
                        // The readouts split to the loupe's four faces,
                        // each sitting ON its red crosshair segment, over
                        // the distance it measures (L/R on the horizontal
                        // line left/right of the cursor, T/B on the
                        // vertical line above/below). The old single block
                        // in the top corner hid the frame edge right where
                        // a 2-pixel crop needs to be seen.
                        let chip = |text: String, center: egui::Pos2| {
                            let galley = painter.layout(
                                text,
                                egui::FontId::proportional(11.0),
                                egui::Color32::WHITE,
                                lr.width(),
                            );
                            let mut bg = egui::Rect::from_center_size(
                                center,
                                galley.size() + egui::vec2(5.0, 3.0),
                            );
                            // The chips stay inside the loupe window.
                            let i = 1.0;
                            if bg.min.x < lr.min.x + i {
                                bg.max.x += lr.min.x + i - bg.min.x;
                                bg.min.x = lr.min.x + i;
                            }
                            if bg.max.x > lr.max.x - i {
                                bg.min.x -= bg.max.x - (lr.max.x - i);
                                bg.max.x = lr.max.x - i;
                            }
                            if bg.min.y < lr.min.y + i {
                                bg.max.y += lr.min.y + i - bg.min.y;
                                bg.min.y = lr.min.y + i;
                            }
                            if bg.max.y > lr.max.y - i {
                                bg.min.y -= bg.max.y - (lr.max.y - i);
                                bg.max.y = lr.max.y - i;
                            }
                            painter.rect_filled(bg, 2.0, theme::overlay_chip());
                            painter.galley(
                                bg.min + egui::vec2(2.5, 1.5),
                                galley,
                                egui::Color32::WHITE,
                            );
                        };
                        let (mid_l, mid_r) = ((lr.min.x + cx) / 2.0, (cx + lr.max.x) / 2.0);
                        let (mid_t, mid_b) = ((lr.min.y + cy) / 2.0, (cy + lr.max.y) / 2.0);
                        chip(format!("L {col}"), egui::pos2(mid_l, cy));
                        chip(format!("R {}", tex_w - 1 - col), egui::pos2(mid_r, cy));
                        chip(format!("T {row}"), egui::pos2(cx, mid_t));
                        chip(format!("B {}", tex_h - 1 - row), egui::pos2(cx, mid_b));
                        // The pixel position moves to the bottom-left
                        // corner: it is reference, not a crop value.
                        chip(
                            format!("x {col} y {row}"),
                            egui::pos2(lr.min.x + 44.0, lr.max.y - 10.0),
                        );
                    }
                    let shown = if wide || tall {
                        format!(
                            "1:1 view ({view_w_px} x {view_h_px} of the {tex_w} x {tex_h} frame) \
                             - pan with the sliders"
                        )
                    } else {
                        format!("whole frame at 1:1 ({tex_w} x {tex_h})")
                    };
                    ui.weak(format!(
                        "{shown} · hold the mouse on the frame for the loupe and the pixel \
                         counter · HDR frames show no tone-mapping, so the colors can look pale"
                    ));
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
        // Remember which movie this run belongs to (the thread moves the
        // path): a result arriving after a source switch is dropped.
        self.encode.crop.detect_for = Some(source.clone());
        // Five 1-second samples for a normal movie, three for a short clip.
        let times = essencoder_core::crop::sample_times(duration);
        let count = times.len();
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
                let vf = essencoder_core::crop::cropdetect_vf();
                cmd.arg("-hide_banner")
                    .arg("-nostats")
                    .arg("-ss")
                    .arg(t.to_string())
                    .arg("-i")
                    .arg(&source)
                    .args(["-t", "1", "-an", "-sn", "-vf", vf, "-f", "null", "-"]);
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
        // A detection that finished after a source switch measured the
        // previous movie: applying it would silently set wrong borders.
        if self.encode.crop.detect_for.as_deref() != self.encode.source.as_deref() {
            self.encode.crop.detect_for = None;
            self.push_log("cropdetect result dropped - a different source is open now");
            return;
        }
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

    /// Extract one full frame (middle of the video) as PPM for the
    /// interactive preview (worker thread). Deliberately NOT cropped: the
    /// loupe counts pixels from the real frame edges and the crop lines
    /// draw on top, so the borders can be measured before typing values.
    fn start_crop_preview(&mut self, ctx: &egui::Context) {
        let Some(source) = self.encode.source.clone() else {
            return;
        };
        let Some(info) = &self.encode.info else {
            return;
        };
        let Some(ffmpeg) = self.ffmpeg_exe() else {
            self.encode.crop.preview_error =
                Some("ffmpeg not installed - use the Tools page".to_string());
            return;
        };
        // PPM (binary P6): ffmpeg writes the decoded pixels raw, so the
        // preview shows exactly the source pixels - no JPEG encoder or
        // egui file loader in between. Fresh name per preview keeps
        // concurrent captures apart.
        self.encode.crop.preview_seq += 1;
        let out = essencoder_tools::paths::data_dir()
            .join(format!("crop-preview-{}.ppm", self.encode.crop.preview_seq));
        let t = (info.duration_secs / 2.0).max(0.0);
        self.encode.crop.busy = true;
        self.encode.crop.preview_error = None;
        // Source ownership marker for handle_crop_preview (stale-drop).
        self.encode.crop.preview_for = Some(source.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut cmd = Command::new(&ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
                .arg("-ss")
                .arg(t.to_string())
                .arg("-i")
                .arg(&source)
                .args(["-vf", "format=rgb24", "-frames:v", "1"])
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
        // Same stale-drop as cropdetect: a frame of the previous movie must
        // not replace the preview under the new one.
        if self.encode.crop.preview_for.as_deref() != self.encode.source.as_deref() {
            self.encode.crop.preview_for = None;
            return;
        }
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
