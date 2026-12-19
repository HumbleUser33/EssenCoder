//! Grain page: every film-grain mode of the encoder (Auto-FGS, film grain,
//! photon noise, pre-analysed grain table) with the per-mode parameters and
//! the honest hints measured in docs/film-grain-findings.md.

use std::path::Path;

use eframe::egui;
use essencoder_core::encode::{GrainMode, Speed};

use super::EssenCoderApp;
use crate::theme;

impl EssenCoderApp {
    pub(super) fn grain_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("grain_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("grain_settings")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Mode");
                        egui::ComboBox::from_id_salt("grain_combo")
                            .selected_text(match self.encode.settings.grain.mode {
                                GrainMode::Off => "off".to_string(),
                                GrainMode::Auto => "Auto-FGS (analyze source)".to_string(),
                                GrainMode::Manual => "film grain (1-50)".to_string(),
                                GrainMode::Photon => "photon noise (ISO)".to_string(),
                                GrainMode::Table if self.encode.settings.grain.table_diff => {
                                    "grain table (difference mode)".to_string()
                                }
                                GrainMode::Table => "grain table (auto mode)".to_string(),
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
                                ui.selectable_value(
                                    &mut self.encode.settings.grain.mode,
                                    GrainMode::Table,
                                    "grain table (pre-analysis)",
                                );
                            });
                        // The per-mode hint is drawn after the grid (see
                        // below): long text inside a grid cell stretches the
                        // label column and shoves all controls aside.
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
                                ui.label("FGS seed (-1 anti-repeat, 0 vary)");
                                let mut seed =
                                    self.encode.settings.grain.fgs_seed.unwrap_or(0) as i64;
                                if ui
                                    .add(egui::DragValue::new(&mut seed).range(-1..=65535))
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
                                ui.label("Denoise (--film-grain-denoise)")
                                    .on_hover_text(
                                        "Only meaningful with this film-grain mode: the encoder\n\
                                         ignores it in every other mode (grain-table included).",
                                    );
                                ui.checkbox(&mut self.encode.settings.grain.denoise, "");
                                ui.end_row();
                                ui.label("Adaptive block size");
                                ui.checkbox(&mut self.encode.settings.grain.adaptive, "");
                                ui.end_row();
                            }
                            GrainMode::Photon => {
                                ui.label("ISO (higher = more grain)");
                                ui.add(
                                    egui::DragValue::new(
                                        &mut self.encode.settings.grain.photon_iso,
                                    )
                                    .range(1..=100_000)
                                    .speed(50),
                                );
                                ui.end_row();
                                ui.label("Chroma noise");
                                ui.checkbox(&mut self.encode.settings.grain.photon_chroma, "");
                                ui.end_row();
                            }
                            GrainMode::Table => {
                                ui.label("Table mode");
                                ui.horizontal(|ui| {
                                    ui.radio_value(
                                        &mut self.encode.settings.grain.table_diff,
                                        false,
                                        "Auto from source",
                                    )
                                    .on_hover_text(
                                        "SvtFgEssential measures the grain of every frame and\n\
                                         writes the matching table (recommended default).",
                                    );
                                    ui.radio_value(
                                        &mut self.encode.settings.grain.table_diff,
                                        true,
                                        "Difference (experimental)",
                                    )
                                    .on_hover_text(
                                        "Grain = the original minus its denoised version (this\n\
                                         job's own filters produce the denoised copy). Use it\n\
                                         when a denoise pass removed the grain: the encoder\n\
                                         re-adds exactly what was removed.",
                                    );
                                });
                                ui.end_row();
                                if self.encode.settings.grain.table_diff {
                                    ui.label("Grainy original");
                                    ui.horizontal(|ui| {
                                        let label = self
                                            .encode
                                            .settings
                                            .grain
                                            .table_reference
                                            .as_deref()
                                            .map(|p| {
                                                Path::new(p).file_name().map_or_else(
                                                    || p.to_string(),
                                                    |n| n.to_string_lossy().into_owned(),
                                                )
                                            })
                                            .unwrap_or_else(|| "(not set)".to_string());
                                        ui.add_sized(
                                            [180.0, 0.0],
                                            egui::Button::new(egui::RichText::new(label).small()),
                                        );
                                        if ui
                                            .button("Browse...")
                                            .on_hover_text(
                                                "This job's encode IS the denoised copy - here\n\
                                                 select the ORIGINAL grainy file it was made\n\
                                                 from. The table models what the denoise removed,\n\
                                                 and the encoder adds it back.",
                                            )
                                            .clicked()
                                        {
                                            if let Some(path) = rfd::FileDialog::new()
                                                .add_filter("Video", &["mkv", "mp4", "avi", "m2ts", "y4m", "webm"])
                                                .pick_file()
                                            {
                                                self.encode.settings.grain.table_reference =
                                                    Some(path.display().to_string());
                                            }
                                        }
                                    });
                                    ui.end_row();
                                } else {
                                    ui.label("Scene-cut detection");
                                    ui.checkbox(
                                        &mut self.encode.settings.grain.table_scene_cuts,
                                        "reset estimation per scene",
                                    )
                                    .on_hover_text(
                                        "Runs SvtScdEssential first (one pass over the film)\n\
                                         so the grain estimate restarts on every scene cut\n\
                                         instead of bleeding across it. Longer, more accurate.\n\
                                         The list is cached per source: a later re-analysis\n\
                                         (new Amplitude, cleared table) skips this pass.",
                                    );
                                    ui.end_row();
                                    ui.label("Amplitude");
                                    ui.add(
                                        egui::Slider::new(
                                            &mut self.encode.settings.grain.fgs_multiplier,
                                            0.0..=2.0,
                                        )
                                        .step_by(0.05),
                                    )
                                    .on_hover_text(
                                        "1.0 keeps the measured grain level; lower or higher\n\
                                         scales it for the whole video.",
                                    );
                                    ui.end_row();
                                    ui.label("Overlap analysis");
                                    ui.checkbox(
                                        &mut self.encode.settings.grain.overlap_scoring,
                                        "run beside the fast pass and scoring",
                                    )
                                    .on_hover_text(
                                        "Runs the grain analysis beside the Auto-Boost fast\n\
                                         pass and scoring instead of after it: the job ends\n\
                                         earlier and the analysis gets its own progress bar.\n\
                                         Needs Auto-Boost on and FFT3D on (with no denoiser\n\
                                         the analysis does not run at all); a resume on\n\
                                         cached scores stays sequential. With \"parallel fast\n\
                                         pass\" also on, more processes run at once - the\n\
                                         grain ones keep below-normal priority.",
                                    );
                                    if !self.encode.settings.boost.enabled {
                                        ui.label(
                                            egui::RichText::new(
                                                "Auto-Boost is off: the analysis stays sequential.",
                                            )
                                            .weak()
                                            .small(),
                                        );
                                    } else if !self.encode.settings.filters.denoise.enabled {
                                        // The hover says FFT3D is required; show it
                                        // too, not only in the tooltip (0.7 audit).
                                        ui.label(
                                            egui::RichText::new(
                                                "Denoise (FFT3D) is off: there is no grain \
                                                 analysis to overlap.",
                                            )
                                            .weak()
                                            .small(),
                                        );
                                    }
                                    ui.end_row();
                                }
                            }
                        }
                    });

                // Honest per-mode help, from the real test encodes recorded
                // in docs/film-grain-findings.md. Outside the grid on purpose,
                // with Wrap so the text adapts to the window width instead of
                // being clipped or shifting the controls.
                let grain_hint = match self.encode.settings.grain.mode {
                    GrainMode::Off => "",
                    GrainMode::Auto => {
                        "Encoder measures the grain in the source and recreates it. Our tests: the effect is very subtle - use film grain for predictable results. With a denoiser, choose the grain table instead: it measures the frames BEFORE FFT3D removes the grain."
                    }
                    GrainMode::Manual => {
                        "Adds synthesized film grain to the image. 2-10 looks natural, 20+ is heavy. Only one grain mode at a time: the encoder disables film grain when photon noise is set."
                    }
                    GrainMode::Photon => {
                        "Synthetic sensor noise built from an ISO value: higher = more grain (800-6400 is a realistic range). Uses the source's transfer characteristics."
                    }
                    GrainMode::Table => {
                        "A separate fast pass (SvtFgEssential, ~250 fps at 720p) writes a grain table the encoder embeds as-is - identical grain at any speed. Install 'SVT-FG / SCD-Essential' on the Tools page. With filters enabled the analysis reads the frames at the coded resolution but BEFORE the denoiser: a denoised frame has no grain left to measure."
                    }
                };
                if !grain_hint.is_empty() {
                    ui.add(
                        egui::Label::new(egui::RichText::new(grain_hint).weak().small())
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                // Table/Auto without a denoiser: the pre-analysis is skipped
                // on purpose (GrainSettings::table_analysis_needed) and the
                // encoder's own Auto-FGS models the grain, as upstream's -fg
                // does. Say it plainly - the user picked "grain table" and
                // must not wonder why SvtFgEssential never runs.
                let g = &self.encode.settings.grain;
                let g_needs_analysis =
                    g.table_analysis_needed(self.encode.settings.filters.denoise.enabled);
                if g.mode == GrainMode::Table && !g.table_diff && !g_needs_analysis {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "Denoise (FFT3D) is off: the external analysis is not needed and will NOT run - the encoder analyzes the frames it encodes (--film-grain -1, the authors' -fg). The grain table earns its keep when a denoiser removes grain: turn Denoise on to use it.",
                            )
                            .color(theme::warning()),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                // Measured with the bundled v4.3.1-fast: the encoder itself
                // warns that film grain at speeds over preset 6 (our
                // "Faster") is debug-only and compute-heavy.
                if self.encode.settings.grain.mode == GrainMode::Manual
                    && self.encode.settings.speed == Speed::Faster
                {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "At speed 'Faster' the encoder warns film grain is compute-heavy and untested. Pick 'Fast' or slower on the AV1 page.",
                            )
                            .color(theme::warning()),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            });
    }
}
