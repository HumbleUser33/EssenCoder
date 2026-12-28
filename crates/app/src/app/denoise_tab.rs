//! Denoise page: FFT3dNeoCL (GPU) parameters.

use eframe::egui;
use essencoder_core::autofit as af;

use super::vs_probe::vapoursynth_paths;
use super::EssenCoderApp;
use crate::theme;

/// `Temporal mode` labels for the bt combo.
const BT_MODES: [(&str, i32); 7] = [
    ("-1 - sharpen only", -1),
    ("0 - Kalman", 0),
    ("1 - 2D (no temporal)", 1),
    ("2 - 3D light", 2),
    ("3 - 3D (recommended)", 3),
    ("4 - 3D strong", 4),
    ("5 - 3D strongest", 5),
];

const BLOCK_SIZES: [i32; 4] = [16, 32, 64, 128];

/// One line saying whether the portable VapourSynth was found - every
/// filter page (crop included, once filters pipe through vspipe) needs it.
pub(super) fn vs_status(ui: &mut egui::Ui) {
    if vapoursynth_paths().is_some() {
        ui.colored_label(
            theme::ok(),
            "VapourSynth portable found - filters run as a vspipe | encoder pipeline.",
        );
    } else {
        ui.colored_label(
            theme::danger(),
            "VapourSynth not found - the bundle in tools/ is missing or broken. The \
             portable package ships it; from source: run \
             scripts\\install-vapoursynth.ps1 once (Python + VapourSynth + LSMAS into \
             tools/).",
        );
    }
}

impl EssenCoderApp {
    pub(super) fn denoise_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Deferred actions (no borrow conflicts with the frame closures).
        let mut want_analyze = false;
        let mut want_cancel = false;
        let mut want_apply = false;
        let mut want_samples: Option<super::autofit_pass::AutofitSamples> = None;
        let mut want_sample_sel: Option<usize> = None;
        let mut new_pan: Option<(f32, f32)> = None;
        let mut want_master_tex: Option<usize> = None;
        let mut want_masters = false;
        // The explicit render of the "Your settings" picture (one kind).
        let mut want_custom: Option<usize> = None;

        egui::ScrollArea::vertical()
            .id_salt("denoise_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                vs_status(ui);
                ui.separator();

                // ---- Auto FFT3D fitting (the bench-validated probe) -----
                theme::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::title("Auto FFT3D (Analyze the film)"));
                        ui.weak("- picks the settings from a few test frames, no encode needed");
                    });
                    let st = &self.encode.autofit;
                    let ready = self.encode.info.is_some();
                    let can_analyze = !st.running && ready;
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                can_analyze,
                                // The one action of this block.
                                theme::primary_button(
                                    format!("{} Analyze film", theme::icon::MAGIC_WAND),
                                    can_analyze,
                                ),
                            )
                            .on_hover_text(
                                "Samples the film's brightness, runs the FFT3D strengths on 5\n\
                                 frames and shows one 1:1 picture per strength so YOU pick.\n\
                                 About 2 minutes, cached per film and crop; your pick is\n\
                                 remembered - re-analysis is one click.",
                            )
                            .clicked()
                        {
                            want_analyze = true;
                        }
                        if st.running {
                            if ui.button("Cancel").clicked() {
                                want_cancel = true;
                            }
                            ui.spinner();
                        }
                    });
                    if st.running {
                        // Full-width bar: the step labels ("test frame 834 -
                        // candidate probe", the GPU-freeze notice) must read
                        // completely inside it, not truncate at "candidate pr".
                        let frac = st.fraction();
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(ui.available_width())
                                .text(&st.label),
                        );
                    }
                    if !ready {
                        ui.weak("open a video first (the probe reads its frames)");
                    }
                    if let Some(err) = &st.error {
                        ui.colored_label(
                            theme::danger(),
                            format!("analysis failed: {err}"),
                        );
                    }
                    if let Some(rep) = &st.report {
                        let d = &rep.decision;
                        let color = if d.denoise {
                            theme::warning()
                        } else {
                            theme::ok()
                        };
                        ui.colored_label(color, &d.reason);
                        let cached = if rep.cached {
                            " - from the analysis cache"
                        } else {
                            ""
                        };
                        ui.weak(format!(
                            "measured on frames {}{cached}",
                            rep.frames
                                .iter()
                                .map(|f| f.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                        // What "Use this strength" applies right now: the
                        // user's pick for this film, else the suggestion.
                        let active = d.chosen.unwrap_or(if d.denoise { d.sigma } else { 0.0 });
                        if !d.ladder.is_empty() {
                            // The columns behind the pictures. Both numbers
                            // are DESCRIPTIVE (docs/autofit-verdicts.md):
                            // the % is measured lossless PNG bytes (a
                            // bitrate proxy), the dB is the distance to the
                            // unfiltered frame - neither ranks films.
                            ui.weak(format!(
                                "measured rungs (PNG size saved / XPSNR): {}",
                                af::ladder_line(&d.ladder, active)
                            ))
                            .on_hover_text(
                                "PNG size saved: how much smaller the test frames are as\n\
                                 lossless PNGs after the filter - the bytes an encoder would\n\
                                 have to describe (a bitrate proxy). XPSNR: how far the\n\
                                 filtered frame sits from the unfiltered one, in dB (higher\n\
                                 = closer). Neither ranks films: measured on judged films,\n\
                                 Ghostbusters (looked bad) scored 41.3 dB and Endgame\n\
                                 (looked good) 41.1 at the same strength. The eye decides.",
                            );
                        }
                        ui.horizontal(|ui| {
                            // The "Your settings" picture is the denoiser the
                            // page already runs, not a measured rung: applying
                            // it would write a strength nobody measured (and
                            // its kind has no sigma), so the button waits for
                            // a Reference or a sigma button.
                            let sel_custom = self
                                .encode
                                .autofit
                                .report
                                .as_ref()
                                .and_then(|r| r.samples.as_ref())
                                .and_then(|s| {
                                    s.info.kinds.get(
                                        self.encode
                                            .autofit
                                            .sample_sel
                                            .min(s.info.kinds.len().saturating_sub(1)),
                                    )
                                })
                                .is_some_and(|k| k == af::CUSTOM_KIND);
                            let can_apply = !self.encode.autofit.running && !sel_custom;
                            let apply_tip = if sel_custom {
                                "\"Your settings\" shows what the page already applies - it is\n\
                                 not a measured strength, so there is nothing to write.\n\
                                 Pick Reference or a sigma button to apply and remember."
                                    .to_string()
                            } else {
                                "Writes the strength selected on the pictures below\n\
                                 (luma-only FFT3D with bt 5; Reference = the denoiser\n\
                                 off) and remembers it for this film - the next\n\
                                 analysis of this movie opens on your pick."
                                    .to_string()
                            };
                            if ui
                                .add_enabled(
                                    can_apply,
                                    theme::primary_button(
                                        format!("{} Use this strength", theme::icon::CHECK),
                                        // The same flag as add_enabled: egui does not
                                        // dim an explicitly-filled button, so passing
                                        // `true` here left it amber while unclickable.
                                        can_apply,
                                    ),
                                )
                                .on_hover_text(apply_tip)
                                .clicked()
                            {
                                want_apply = true;
                            }
                            if let Some(sigma) = d.chosen {
                                ui.weak(format!(
                                    "(your pick: {})",
                                    if sigma <= 0.0 {
                                        "no denoiser".to_string()
                                    } else {
                                        format!("luma-only sigma {sigma:.1}")
                                    }
                                ));
                            }
                        });
                        // The 1:1 comparison pictures: the same window of
                        // the same frame, once per measured strength - the
                        // strength is picked on SEEING it, the numbers only
                        // decorate (docs/autofit-verdicts.md: no metric
                        // reproduced the judged strengths). A new report
                        // asks for its textures (loaded after this
                        // closure, the disk read must not sit in the
                        // report borrow); they draw on the next frame.
                        if let Some(samples) = &rep.samples {
                            if self.encode.autofit.sample_key.as_deref()
                                != Some(samples.paths[0].as_path())
                            {
                                want_samples = Some(samples.clone());
                            } else if let Some(tex) = &self.encode.autofit.sample_tex {
                                let info = &samples.info;
                                ui.weak(format!(
                                    "same {}x{} source pixels of frame {}, 1:1 (where the \
                                     grain and the detail are strongest) - click through the \
                                     strengths to compare in place, use the pan sliders to \
                                     inspect the whole frame, then Use this strength:",
                                    info.region[2], info.region[3], info.frame
                                ));
                                // 1:1 like the crop preview: real pixels
                                // at any Windows display scaling. The frame
                                // is a FIXED height (300 UI px) and takes the
                                // page's whole width; a master picture fills
                                // it 1:1 by showing exactly as many source
                                // pixels as the box (vw x vh), so a wider
                                // window reveals more of the frame. The small
                                // cached pictures (only iw x ih pixels) draw
                                // centered at their native 1:1 size.
                                let ppp = ui.ctx().pixels_per_point().max(0.1);
                                let (iw, ih) = (info.region[2], info.region[3]);
                                let size = egui::vec2(
                                    ui.available_width().max(iw as f32 / ppp),
                                    af::PICKER_FRAME_H_PT,
                                );
                                let vw = (size.x * ppp).round().max(1.0) as u32;
                                let vh = (af::PICKER_FRAME_H_PT * ppp).round().max(1.0) as u32;
                                // One picture at a time in a single fixed
                                // frame: the buttons swap the image INSIDE
                                // the same rectangle, so switching between
                                // strengths is an in-place A/B the eye can
                                // hold - not a row of windows to scan
                                // across. The frame size never changes, so
                                // the pixels stay under the cursor.
                                let sel = self
                                    .encode
                                    .autofit
                                    .sample_sel
                                    .min(info.kinds.len().saturating_sub(1));
                                ui.horizontal_wrapped(|ui| {
                                    for (i, kind) in info.kinds.iter().enumerate() {
                                        if kind == af::CUSTOM_KIND {
                                            // Not a measured rung: the
                                            // denoiser with the sliders of
                                            // THIS page, so a user who set
                                            // FFT3D by hand can see what
                                            // they have beside the probe's
                                            // suggestions. No small picture
                                            // exists for it (it renders as a
                                            // full frame, on click only).
                                            let has = st
                                                .masters
                                                .as_ref()
                                                .filter(|m| m.key == samples.paths[0])
                                                .and_then(|m| m.paths.get(i))
                                                .is_some_and(|p| !p.as_os_str().is_empty());
                                            let mut tip = String::from(
                                                "FFT3D with the settings of this page right now \
                                                 (Resize is\nnot applied, so every picture stays \
                                                 on the same pixels).\nIt renders as a full frame, \
                                                 a few seconds. It is not a\nmeasured strength, so \
                                                 \"Use this strength\" ignores it.",
                                            );
                                            if let Some(label) = st
                                                .masters
                                                .as_ref()
                                                .and_then(|m| m.custom_label.as_ref())
                                            {
                                                tip.push_str("\n\n");
                                                tip.push_str(label);
                                            }
                                            if ui
                                                .selectable_label(sel == i, "Your settings")
                                                .on_hover_text(tip)
                                                .clicked()
                                            {
                                                want_sample_sel = Some(i);
                                                if !has {
                                                    want_custom = Some(i);
                                                }
                                            }
                                            continue;
                                        }
                                        let sigma = af::sample_sigma(kind);
                                        let point = d
                                            .ladder
                                            .iter()
                                            .find(|p| (p.sigma - sigma).abs() < 0.05);
                                        let (name, tip) = if i == 0 {
                                            (
                                                "Reference".to_string(),
                                                "the raw film, grain and all (no denoiser)"
                                                    .to_string(),
                                            )
                                        } else {
                                            let size_txt = point.map_or_else(
                                                String::new,
                                                |p| format!(" (-{:.0}%)", p.shrink_pct),
                                            );
                                            let mut tip =
                                                format!("FFT3D luma-only sigma {sigma:.1} (bt 5)");
                                            if let Some(p) = point {
                                                tip.push_str(&format!(
                                                    "\nPNG size saved: the test frames' lossless \
                                                     PNGs\nmeasure {:.1}% smaller - the bytes an \
                                                     encoder\nhas to describe.",
                                                    p.shrink_pct
                                                ));
                                            }
                                            tip.push_str(
                                                "\nXPSNR (the dB column above): how far the \
                                                 filtered\nframe sits from the unfiltered one - \
                                                 it says HOW\nMUCH changed, not whether it looks \
                                                 good. There is\nno good dB value: judged films \
                                                 measured 0.2 dB\napart the wrong way round.",
                                            );
                                            (format!("sigma {sigma:.1}{size_txt}"), tip)
                                        };
                                        if ui
                                            .selectable_label(sel == i, &name)
                                            .on_hover_text(tip)
                                            .clicked()
                                        {
                                            want_sample_sel = Some(i);
                                        }
                                    }
                                });
                                let kind = &info.kinds[sel];
                                let caption = if kind == af::CUSTOM_KIND {
                                    // The line the batch really rendered
                                    // with (never what the sliders say NOW,
                                    // a picture must not claim settings it
                                    // did not use).
                                    st.masters
                                        .as_ref()
                                        .filter(|m| m.key == samples.paths[0])
                                        .and_then(|m| m.custom_label.clone())
                                        .unwrap_or_else(|| {
                                            let live = self
                                                .encode
                                                .settings
                                                .filters
                                                .denoise
                                                .vpy_filter_line();
                                            if live.is_empty() {
                                                "renders on the first click: the denoiser is OFF \
                                                 right now, so this is the raw film"
                                                    .to_string()
                                            } else {
                                                format!(
                                                    "renders on the first click: {} (Resize not \
                                                     applied, so the pictures stay pixel-aligned)",
                                                    live.trim_start_matches("clip = core.fft3dneocl.")
                                                )
                                            }
                                        })
                                } else if sel == 0 {
                                    "no denoiser (reference) - what the film looks like as-is"
                                        .to_string()
                                } else {
                                    let sigma = af::sample_sigma(kind);
                                    match d.ladder.iter().find(|p| (p.sigma - sigma).abs() < 0.05) {
                                        Some(p) => format!(
                                            "FFT3D luma-only sigma {:.1} - the test frames' PNG \
                                             size drops {:.1}%{} (what \"Use this strength\" \
                                             writes)",
                                            p.sigma,
                                            p.shrink_pct,
                                            p.qual.map_or_else(
                                                String::new,
                                                |q| format!(
                                                    ", XPSNR {q:.1} dB (distance to the raw \
                                                     frame - descriptive)"
                                                )
                                            ),
                                        ),
                                        None => format!(
                                            "FFT3D luma-only sigma {sigma:.1} (what \"Use this \
                                             strength\" writes)"
                                        ),
                                    }
                                };
                                ui.label(caption);
                                // ---- Panning the 1:1 window over the frame ----
                                // The cached pictures show ONE auto-chosen
                                // window; the pan sliders move that window
                                // over the WHOLE frame. The full-frame
                                // pictures of the same frame render in the
                                // background on the first move (seconds per
                                // strength); meanwhile the small picture
                                // keeps drawing, and strengths without a
                                // master yet simply stay on it.
                                let (mw, mh) = self
                                    .encode
                                    .info
                                    .as_ref()
                                    .map_or((0, 0), |i| {
                                        let c = self.encode.settings.filters.crop;
                                        (
                                            i.width.saturating_sub(c.left + c.right),
                                            i.height.saturating_sub(c.top + c.bottom),
                                        )
                                    });
                                let mut pan_x = st.pan_x;
                                let mut pan_y = st.pan_y;
                                let masters = st
                                    .masters
                                    .as_ref()
                                    .filter(|m| m.key == samples.paths[0]);
                                let masters_running = st.masters_busy;
                                // The window that pans is the box's pixel
                                // size (vw x vh), not the probe's 480x270.
                                if theme::pan_sliders(ui, &mut pan_x, &mut pan_y, mw > vw, mh > vh)
                                {
                                    new_pan = Some((pan_x, pan_y));
                                    want_masters = true;
                                }
                                ui.horizontal(|ui| {
                                    if ui
                                        .button("Back to the grain region")
                                        .on_hover_text(
                                            "the spot where the analysis measured the grain\n\
                                             (every small picture shows exactly this window)",
                                        )
                                        .clicked()
                                    {
                                        let (px, py) = af::pan_for_region(
                                            (info.region[0], info.region[1], iw, ih),
                                            (mw, mh),
                                            (iw, ih),
                                        );
                                        pan_x = px;
                                        pan_y = py;
                                        new_pan = Some((px, py));
                                        want_masters = true;
                                    }
                                    // "Your settings" is not a measured rung:
                                    // its picture exists only once it was
                                    // rendered, and re-renders on an explicit
                                    // click after the sliders changed.
                                    if kind == af::CUSTOM_KIND && !masters_running {
                                        let has = masters
                                            .and_then(|m| m.paths.get(sel))
                                            .is_some_and(|p| !p.as_os_str().is_empty());
                                        let label = if has {
                                            "Update this picture"
                                        } else {
                                            "Render this picture"
                                        };
                                        if ui
                                            .button(label)
                                            .on_hover_text(
                                                "renders the FFT3D settings of this page on this \
                                                 one frame\n(a few seconds, no encoder, no \
                                                 temporary next to your movie)",
                                            )
                                            .clicked()
                                        {
                                            want_custom = Some(sel);
                                        }
                                    }
                                    if masters_running {
                                        ui.spinner();
                                        ui.weak(format!(
                                            "{} - the small pictures show meanwhile",
                                            st.label
                                        ));
                                        if ui
                                            .button("Stop")
                                            .on_hover_text(
                                                "stop the full-frame pan pictures (the small \
                                                 ones stay)",
                                            )
                                            .clicked()
                                        {
                                            want_cancel = true;
                                        }
                                    } else if let Some(note) = &st.masters_note {
                                        ui.weak(format!("full-frame pictures: {note}"));
                                    } else if masters.is_none() && mw > iw {
                                        ui.weak(
                                            "(drag a pan slider: the full-frame pictures \
                                             render on the first move)",
                                        );
                                    }
                                });
                                let master_tex = masters
                                    .and_then(|m| m.tex.get(sel))
                                    .and_then(|t| t.as_ref());
                                if masters.is_some()
                                    && master_tex.is_none()
                                    && masters
                                        .and_then(|m| m.paths.get(sel))
                                        .is_some_and(|p| !p.as_os_str().is_empty())
                                {
                                    // Rendered on disk, not uploaded yet:
                                    // the read must sit outside this closure.
                                    want_master_tex = Some(sel);
                                }
                                let texture =
                                    master_tex.or_else(|| tex.pics.get(sel).and_then(|t| t.as_ref()));
                                match texture {
                                    Some(t) => {
                                        let (rect, _) =
                                            ui.allocate_exact_size(size, egui::Sense::hover());
                                        // A master draws its pan window out of
                                        // the full frame at 1:1 (the window is
                                        // the box's pixel size); the small cached
                                        // picture has only iw x ih pixels, so it
                                        // draws centered at its native size (still
                                        // 1:1), never stretched to fill the box.
                                        match master_tex {
                                            Some(_) => {
                                                let res = t.resolution();
                                                let (tw, th) = (res[0] as u32, res[1] as u32);
                                                let (vw, vh) = (vw.min(tw), vh.min(th));
                                                let ox = essencoder_core::crop::view_origin(
                                                    tw, vw, pan_x,
                                                );
                                                let oy = essencoder_core::crop::view_origin(
                                                    th, vh, pan_y,
                                                );
                                                let uv = egui::Rect::from_min_max(
                                                    egui::pos2(
                                                        ox as f32 / tw as f32,
                                                        oy as f32 / th as f32,
                                                    ),
                                                    egui::pos2(
                                                        (ox + vw) as f32 / tw as f32,
                                                        (oy + vh) as f32 / th as f32,
                                                    ),
                                                );
                                                ui.painter()
                                                    .image(t.id(), rect, uv, egui::Color32::WHITE);
                                            }
                                            None => {
                                                let sub = egui::Rect::from_center_size(
                                                    rect.center(),
                                                    egui::vec2(
                                                        iw as f32 / ppp,
                                                        ih as f32 / ppp,
                                                    ),
                                                );
                                                let uv = egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                );
                                                ui.painter()
                                                    .image(t.id(), sub, uv, egui::Color32::WHITE);
                                            }
                                        }
                                        // Border so the fixed frame reads as
                                        // one slot even while the image swaps.
                                        ui.painter().rect_stroke(
                                            rect,
                                            1.0,
                                            egui::Stroke::new(1.0, theme::picture_border()),
                                            egui::StrokeKind::Outside,
                                        );
                                    }
                                    None => {
                                        if kind == af::CUSTOM_KIND {
                                            // Never a cached small picture:
                                            // it only exists as a full frame.
                                            if masters_running {
                                                ui.weak("(rendering your settings...)");
                                            } else {
                                                ui.weak(
                                                    "(not rendered yet - use the button above)",
                                                );
                                            }
                                        } else {
                                            ui.weak("(picture unavailable)");
                                        }
                                    }
                                }
                                ui.weak(format!(
                                    "the pictures stay with the analysis cache ({})",
                                    samples.paths[0].display()
                                ));
                            }
                        }
                    }
                });
                ui.separator();

                let f = &mut self.encode.settings.filters;
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.denoise.enabled, "")
                        .on_hover_text(
                            "Remove noise and film grain with the GPU filter. See the note \
                             below for what changes in the pipeline once it is on.",
                        );
                    ui.label(theme::title("Denoise - FFT3dNeoCL (GPU)"));
                });
                theme::hint(
                    ui,
                    "With this filter on, the whole encode runs through VapourSynth (the encoder cannot run FFT3D itself). That is also what makes the grain table on the Grain page worth running: it measures the film BEFORE the denoiser removes its grain. With no filter at all, both the analysis pass and the final encode read the source file directly, like the authors' script.",
                );

                if f.denoise.enabled {
                    theme::card(ui, |ui| {
                        egui::Grid::new("denoise_main")
                            .num_columns(2)
                            .spacing([16.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("sigma (strength)").on_hover_text(
                                    "How much the filter removes, on the 8-bit scale (default \
                                     2.0). More grain gone also means more picture detail \
                                     gone - the strength picker above shows one picture per \
                                     strength; judged films settle between 2 and 3.",
                                );
                                ui.add(
                                    egui::Slider::new(&mut f.denoise.sigma, 0.0..=8.0)
                                        .step_by(0.05)
                                        .show_value(true),
                                );
                                ui.end_row();
                                ui.label("Temporal mode").on_hover_text(
                                    "How the filter uses neighbouring frames. 2D works on one \
                                     frame at a time (nothing can smear); 3D blends several, \
                                     a stronger denoise, graded light to strongest. 3 is the \
                                     recommended default; the strength picker applies 5 with \
                                     luma only.",
                                );
                                egui::ComboBox::from_id_salt("bt_combo")
                                    .selected_text(
                                        BT_MODES
                                            .iter()
                                            .find(|(_, v)| *v == f.denoise.bt)
                                            .map(|(l, _)| *l)
                                            .unwrap_or("custom"),
                                    )
                                    .show_ui(ui, |ui| {
                                        for (label, value) in BT_MODES {
                                            ui.selectable_value(&mut f.denoise.bt, value, label);
                                        }
                                    });
                                ui.end_row();
                                ui.label("Planes").on_hover_text(
                                    "Which parts of the picture get filtered: Y = brightness \
                                     (where grain shows), U/V = colour. The strength picker \
                                     applies luma only - filtering colour also erases colour \
                                     detail.",
                                );
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut f.denoise.plane_y, "Y");
                                    ui.checkbox(&mut f.denoise.plane_u, "U");
                                    ui.checkbox(&mut f.denoise.plane_v, "V");
                                });
                                ui.end_row();
                                ui.label("Block width")
                                    .on_hover_text(
                                        "Analysis block size (default 32). Bigger blocks cost \
                                         time and VRAM; leave these unless you know why.",
                                    );
                                egui::ComboBox::from_id_salt("bw_combo")
                                    .selected_text(f.denoise.bw.to_string())
                                    .show_ui(ui, |ui| {
                                        for size in BLOCK_SIZES {
                                            ui.selectable_value(
                                                &mut f.denoise.bw,
                                                size,
                                                size.to_string(),
                                            );
                                        }
                                    });
                                ui.end_row();
                                ui.label("Block height");
                                egui::ComboBox::from_id_salt("bh_combo")
                                    .selected_text(f.denoise.bh.to_string())
                                    .show_ui(ui, |ui| {
                                        for size in BLOCK_SIZES {
                                            ui.selectable_value(
                                                &mut f.denoise.bh,
                                                size,
                                                size.to_string(),
                                            );
                                        }
                                    });
                                ui.end_row();
                            });
                        ui.collapsing("More denoise (advanced)", |ui| {
                            egui::Grid::new("denoise_advanced")
                                .num_columns(2)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label("beta (floor, >= 1)");
                                    ui.add(
                                        egui::DragValue::new(&mut f.denoise.beta)
                                            .range(1.0..=4.0)
                                            .speed(0.05),
                                    );
                                    ui.end_row();
                                    ui.label("overlap ow / oh (-1 auto)");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.ow).range(-1..=128),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.oh).range(-1..=128),
                                        );
                                    });
                                    ui.end_row();
                                    ui.label("Window type");
                                    egui::ComboBox::from_id_salt("wintype_combo")
                                        .selected_text(match f.denoise.wintype {
                                            0 => "0 half-cosine (default)",
                                            1 => "1 cubic",
                                            _ => "2 raised-cosine",
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut f.denoise.wintype,
                                                0,
                                                "0 half-cosine (default)",
                                            );
                                            ui.selectable_value(
                                                &mut f.denoise.wintype,
                                                1,
                                                "1 cubic",
                                            );
                                            ui.selectable_value(
                                                &mut f.denoise.wintype,
                                                2,
                                                "2 raised-cosine",
                                            );
                                        });
                                    ui.end_row();
                                    ui.label("degrid");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.degrid, 0.0..=1.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.bt == 0 {
                                        ui.label("kratio (Kalman)");
                                        ui.add(
                                            egui::Slider::new(&mut f.denoise.kratio, 1.0..=5.0)
                                                .step_by(0.1),
                                        );
                                        ui.end_row();
                                    }
                                    ui.label("sharpen (0 = off)");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.sharpen, 0.0..=2.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.sharpen > 0.0 {
                                        ui.label("scutoff / svr");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.scutoff)
                                                    .range(0.1..=0.6)
                                                    .speed(0.01),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.svr)
                                                    .range(0.5..=2.0)
                                                    .speed(0.01),
                                            );
                                        });
                                        ui.end_row();
                                        ui.label("smin / smax");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.smin)
                                                    .range(0.0..=20.0),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.smax)
                                                    .range(0.0..=40.0),
                                            );
                                        });
                                        ui.end_row();
                                    }
                                    ui.label("dehalo (0 = off)");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.dehalo, 0.0..=2.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.dehalo > 0.0 {
                                        ui.label("hr / ht");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.hr)
                                                    .range(1.0..=4.0)
                                                    .speed(0.05),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.ht)
                                                    .range(10.0..=150.0),
                                            );
                                        });
                                        ui.end_row();
                                    }
                                    ui.label("pattern pfactor (0 = flat)");
                                    ui.add(
                                        egui::Slider::new(&mut f.denoise.pfactor, 0.0..=1.0)
                                            .step_by(0.05),
                                    );
                                    ui.end_row();
                                    if f.denoise.pfactor > 0.0 {
                                        ui.label("pframe / px / py");
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.pframe)
                                                    .range(0..=999_999),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.px)
                                                    .range(0..=9999),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut f.denoise.py)
                                                    .range(0..=9999),
                                            );
                                        });
                                        ui.end_row();
                                        ui.label("pcutoff");
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.pcutoff)
                                                .range(0.01..=0.5)
                                                .speed(0.005),
                                        );
                                        ui.end_row();
                                    }
                                    ui.label("sigma2/3/4 (-1 = sigma)");
                                    ui.horizontal(|ui| {
                                        for value in [
                                            &mut f.denoise.sigma2,
                                            &mut f.denoise.sigma3,
                                            &mut f.denoise.sigma4,
                                        ] {
                                            ui.add(
                                                egui::DragValue::new(value)
                                                    .range(-1.0..=8.0)
                                                    .speed(0.05),
                                            );
                                        }
                                    });
                                    ui.end_row();
                                    ui.label("borders l/t/r/b");
                                    ui.horizontal(|ui| {
                                        for value in [
                                            &mut f.denoise.crop_l,
                                            &mut f.denoise.crop_t,
                                            &mut f.denoise.crop_r,
                                            &mut f.denoise.crop_b,
                                        ] {
                                            ui.add(egui::DragValue::new(value).range(0..=9999));
                                        }
                                    });
                                    ui.end_row();
                                    ui.label("GPU device_id / platform_id");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.device_id)
                                                .range(0..=15)
                                                .suffix(" dev"),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut f.denoise.platform_id)
                                                .range(-1..=15)
                                                .suffix(" plat"),
                                        );
                                    });
                                    ui.end_row();
                                });
                        });
                    });
                }
            });

        if let Some(samples) = want_samples {
            self.load_autofit_sample_tex(&ctx, &samples);
        }
        if let Some(i) = want_sample_sel {
            // The swap buttons: keep the choice across page changes and
            // repaints (the frame closures could not write it directly).
            self.encode.autofit.sample_sel = i;
        }
        if let Some((x, y)) = new_pan {
            self.encode.autofit.pan_x = x;
            self.encode.autofit.pan_y = y;
        }
        if let Some(sel) = want_master_tex {
            self.load_autofit_master_tex(&ctx, sel);
        }
        if want_masters {
            self.start_autofit_masters(&ctx, None);
        }
        if let Some(i) = want_custom {
            // One kind only: checking your own settings must not re-render
            // the strengths that are already on disk.
            self.start_autofit_masters(&ctx, Some(i));
        }
        if want_analyze {
            self.start_autofit(&ctx);
        }
        if want_cancel {
            self.cancel_autofit();
        }
        if want_apply {
            // "Use this strength" = the strength SELECTED on the pictures
            // (the automatic suggestion when the report has no pictures):
            // write it to the settings AND remember it on the cache entry,
            // so the next analysis of this film opens on the pick. The
            // frame closures above must not hold the settings borrow
            // across these calls, hence the deferred clone.
            if let Some(rep) = self.encode.autofit.report.clone() {
                let sel_kind = rep
                    .samples
                    .as_ref()
                    .and_then(|s| s.info.kinds.get(self.encode.autofit.sample_sel));
                if sel_kind.is_some_and(|k| k == essencoder_core::autofit::CUSTOM_KIND) {
                    // Belt and braces: the button is already disabled for
                    // this picture (it carries no measured sigma).
                    self.push_log("denoise: \"your settings\" is not a strength to apply");
                } else {
                    let sigma = match sel_kind {
                        Some(kind) => essencoder_core::autofit::sample_sigma(kind),
                        None if rep.decision.denoise => rep.decision.sigma,
                        None => 0.0,
                    };
                    // Best effort: an unwritable entry (disk full, entry
                    // dropped by hand) must not lose the click - the settings
                    // get the strength anyway, only the memory fails.
                    let _ = essencoder_core::autofitcache::record_choice(
                        &rep.cache_dir,
                        &rep.source,
                        &rep.signature,
                        Some(sigma),
                    );
                    if let Some(r) = &mut self.encode.autofit.report {
                        r.decision.chosen = Some(sigma);
                    }
                    essencoder_core::autofit::apply_choice(
                        (sigma > 0.0).then_some(sigma),
                        &mut self.encode.settings.filters.denoise,
                    );
                }
            }
        }
    }
}
