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
            "VapourSynth not found - run scripts\\install-vapoursynth.ps1 once \
             (downloads Python + VapourSynth + LSMASH into tools/).",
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

        egui::ScrollArea::vertical()
            .id_salt("denoise_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                vs_status(ui);
                ui.separator();

                // ---- Auto FFT3D fitting (the bench-validated probe) -----
                theme::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::title("Auto FFT3D (analyse the film)"));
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
                                "samples the film's brightness, runs FFT3D variants on 5 frames\n\
                                 and decides (grain meter + detail scores, bench-calibrated)\n\
                                 takes about 2 minutes, cached per film and crop",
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
                        let quals = match (d.qual_y2, d.qual_y3) {
                            (Some(a), Some(b)) => {
                                format!(", detail kept {a:.0}/100 and {b:.0}/100")
                            }
                            (Some(a), None) | (None, Some(a)) => {
                                format!(", detail kept {a:.0}/100")
                            }
                            (None, None) => String::new(),
                        };
                        ui.weak(format!(
                            "measured on frames {}{cached}{quals}",
                            rep.frames
                                .iter()
                                .map(|f| f.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                        if !d.ladder.is_empty() {
                            // The size trade-off columns behind the verdict
                            // (PNG bytes = bitrate proxy), chosen sigma starred.
                            ui.weak(format!(
                                "ladder size saved / detail kept: {}",
                                af::ladder_line(&d.ladder, d.sigma)
                            ));
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !self.encode.autofit.running,
                                    egui::Button::new("Apply to settings"),
                                )
                                .on_hover_text(
                                    "writes the choice below: luma-only FFT3D with bt 5\n\
                                     (or switches the denoiser off for a clean film)",
                                )
                                .clicked()
                            {
                                want_apply = true;
                            }
                            ui.weak(
                                "(the settings stay manual afterwards - the analysis is one-shot)",
                            );
                        });
                        // The 1:1 comparison pictures: the same window of
                        // the same frame, three strengths - so the sigma
                        // ladder can be SEEN, not just read. A new report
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
                                     grain and the detail are strongest) - switch with the \
                                     buttons to compare in place:",
                                    info.region[2], info.region[3], info.frame
                                ));
                                let best_caption =
                                    format!("recommended: luma-only sigma {:.1}", d.sigma);
                                let over_caption = match info.over_qual {
                                    Some(q) => format!(
                                        "too strong: sigma {:.1} - keeps {q:.0}/100 detail{}",
                                        info.over_sigma,
                                        if q < af::QUALITY_MIN {
                                            format!(" (below the {:.0} bar)", af::QUALITY_MIN)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                    None => format!("too strong: sigma {:.1}", info.over_sigma),
                                };
                                // 1:1 like the crop preview: real pixels
                                // at any Windows display scaling.
                                let ppp = ui.ctx().pixels_per_point().max(0.1);
                                let size = egui::vec2(
                                    info.region[2] as f32 / ppp,
                                    info.region[3] as f32 / ppp,
                                );
                                // One picture at a time in a single fixed
                                // frame: the three buttons swap the image
                                // INSIDE the same rectangle, so switching
                                // between strengths is an in-place A/B the
                                // eye can hold - not three windows to scan
                                // across. The frame size never changes, so
                                // the pixels stay under the cursor.
                                let sel = self.encode.autofit.sample_sel.min(2);
                                let labels = ["Reference", "Recommended", "Too strong"];
                                ui.horizontal(|ui| {
                                    for (i, name) in labels.iter().enumerate() {
                                        let tip = match i {
                                            0 => "the raw film, grain and all",
                                            1 => "the recommended FFT3D settings",
                                            _ => "one sigma stronger: the detail loss that ruled it out",
                                        };
                                        if ui
                                            .selectable_label(sel == i, *name)
                                            .on_hover_text(tip)
                                            .clicked()
                                        {
                                            want_sample_sel = Some(i);
                                        }
                                    }
                                });
                                let caption = match sel {
                                    0 => "no denoiser (reference)",
                                    1 => best_caption.as_str(),
                                    _ => over_caption.as_str(),
                                };
                                ui.label(caption);
                                let texture = match sel {
                                    0 => tex.off.as_ref(),
                                    1 => tex.best.as_ref(),
                                    _ => tex.over.as_ref(),
                                };
                                match texture {
                                    Some(t) => {
                                        let (rect, _) =
                                            ui.allocate_exact_size(size, egui::Sense::hover());
                                        ui.painter().image(
                                            t.id(),
                                            rect,
                                            egui::Rect::from_min_max(
                                                egui::pos2(0.0, 0.0),
                                                egui::pos2(1.0, 1.0),
                                            ),
                                            egui::Color32::WHITE,
                                        );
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
                                        ui.weak("(picture unavailable)");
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
                    ui.checkbox(&mut f.denoise.enabled, "");
                    ui.label(theme::title("Denoise - FFT3dNeoCL (GPU)"));
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "With this filter on, the whole encode runs through VapourSynth (the encoder cannot run FFT3D itself). That is also what makes the grain table on the Grain page worth running: it measures the film BEFORE the denoiser removes its grain. With no filter at all, both the analysis pass and the final encode read the source file directly, like the authors' script.",
                        )
                        .weak()
                        .small(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );

                if f.denoise.enabled {
                    theme::card(ui, |ui| {
                        egui::Grid::new("denoise_main")
                            .num_columns(2)
                            .spacing([16.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("sigma (strength)");
                                ui.add(
                                    egui::Slider::new(&mut f.denoise.sigma, 0.0..=8.0)
                                        .step_by(0.05)
                                        .show_value(true),
                                );
                                ui.end_row();
                                ui.label("Temporal mode");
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
                                ui.label("Planes");
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut f.denoise.plane_y, "Y");
                                    ui.checkbox(&mut f.denoise.plane_u, "U");
                                    ui.checkbox(&mut f.denoise.plane_v, "V");
                                });
                                ui.end_row();
                                ui.label("Block width");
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
        if want_analyze {
            self.start_autofit(&ctx);
        }
        if want_cancel {
            self.cancel_autofit();
        }
        if want_apply {
            // The apply is a copy of the stored decision (the frame closures
            // above must not hold the settings borrow across a call).
            if let Some(rep) = self.encode.autofit.report.clone() {
                essencoder_core::autofit::apply_decision(
                    &rep.decision,
                    &mut self.encode.settings.filters.denoise,
                );
            }
        }
    }
}
