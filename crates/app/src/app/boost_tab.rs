//! Auto-Boost page: the quality-consistency pipeline (fast pass, metric
//! scoring, CRF zone generation) settings.

use eframe::egui;
use essencoder_core::boost::BoostMetric;
use essencoder_core::encode::{RateControl, Speed};

use super::EssenCoderApp;

/// Label for the Auto-Boost scoring precision combo.
fn sample_step_label(step: u32) -> String {
    match step {
        1 => "every frame".to_string(),
        2 => "every 2nd frame".to_string(),
        n => format!("1 in {n} (upstream default)"),
    }
}

/// Cached CPU count for the workers "auto" label.
fn available_cores() -> usize {
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CORES.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    })
}

/// Label for the scoring-workers combo: shows what "auto" means right
/// now, and what the GPU metric forces or the GPU denoiser caps.
fn scoring_jobs_label(jobs: u32, cores: usize, gpu_metric: bool, gpu_denoise: bool) -> String {
    if gpu_metric {
        return "1 (the GPU does the work)".to_string();
    }
    if gpu_denoise {
        return "auto (FFT3D: capped by free VRAM)".to_string();
    }
    match jobs {
        0 => format!(
            "auto ({})",
            cores.clamp(1, essencoder_core::boost::MAX_SCORING_JOBS)
        ),
        n => n.to_string(),
    }
}

impl EssenCoderApp {
    pub(super) fn boost_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("boost_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.encode.settings.boost.enabled, "enabled")
                        .on_hover_text(
                            "Analyses the (filtered) source once in a fast pass, then\n\
                             re-weights quality per scene with CRF zones so dark or busy\n\
                             scenes are neither over- nor under-coded. The analysis runs\n\
                             on the denoised/filtered version, exactly what is encoded.",
                        );
                    ui.weak("(CRF only)");
                });

                if self.encode.settings.boost.enabled {
                    ui.add_space(4.0);
                    egui::Grid::new("boost_settings")
                        .num_columns(2)
                        .spacing([16.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Fast pass speed").on_hover_text(
                                "The first analysis encode (scene detection + per-scene scores).\n\
                                 It does not affect final quality - it only sets how fast the\n\
                                 analysis runs. Author's default: faster.",
                            );
                            egui::ComboBox::from_id_salt("boost_fast_speed_combo")
                                .selected_text(self.encode.settings.boost.fast_speed.as_str())
                                .show_ui(ui, |ui| {
                                    for speed in [Speed::Medium, Speed::Fast, Speed::Faster] {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.fast_speed,
                                            speed,
                                            speed.as_str(),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Metric").on_hover_text(
                                "How each scene is scored against the source.\n\
                                 XPSNR: author's default, calibrated for bitrate allocation and\n\
                                 crazy fast via vs-zip. SSIMULACRA2: more perceptual, but reacts\n\
                                 nervously to film grain. SSIMULACRA2 (GPU): the same metric\n\
                                 computed by VShip on the graphics card (Vulkan) - much faster\n\
                                 than the CPU one, needs the VShip plugin (Tools page).",
                            );
                            egui::ComboBox::from_id_salt("boost_metric_combo")
                                .selected_text(self.encode.settings.boost.metric.as_str())
                                .show_ui(ui, |ui| {
                                    for metric in BoostMetric::ALL {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.metric,
                                            metric,
                                            metric.as_str(),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Scoring precision")
                                .on_hover_text(
                                    "How many frames the scoring stage measures: one every\n\
                                     3 frames (the upstream algorithm's default) every 2, or\n\
                                     every frame. Denser scoring is slightly more accurate\n\
                                     on short or mixed scenes and costs proportionally more\n\
                                     on the scoring stage only - the final encode is\n\
                                     unaffected. Applies to new analysis runs (a resumed\n\
                                     job keeps the step of its existing scores).",
                                );
                            egui::ComboBox::from_id_salt("boost_step_combo")
                                .selected_text(sample_step_label(
                                    self.encode.settings.boost.sample_step,
                                ))
                                .show_ui(ui, |ui| {
                                    for step in [3u32, 2, 1] {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.sample_step,
                                            step,
                                            sample_step_label(step),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Scoring workers")
                                .on_hover_text(
                                    "How many vspipe processes score frames at the same time\n\
                                     (each takes one contiguous slice of the movie). More is\n\
                                     faster on the scoring stage only - the final encode is\n\
                                     unaffected. Each worker re-decodes the source, so they\n\
                                     share the cores and their memory budget is split; the cap\n\
                                     is 8 because past that decoding and RAM stop paying off.\n\
                                     Forced to 1 for the GPU metric. With FFT3D denoise on, the\n\
                                     workers are sized by free VRAM (each loads ~2 GB of\n\
                                     OpenCL buffers at 4K) - several still pay off, because\n\
                                     FFT3D keeps the card mostly idle.",
                                );
                            let gpu_metric =
                                self.encode.settings.boost.metric == BoostMetric::Ssimulacra2Gpu;
                            let gpu_denoise = self.encode.settings.filters.denoise.enabled;
                            egui::ComboBox::from_id_salt("boost_jobs_combo")
                                .selected_text(scoring_jobs_label(
                                    self.encode.settings.boost.scoring_jobs,
                                    available_cores(),
                                    gpu_metric,
                                    gpu_denoise,
                                ))
                                .show_ui(ui, |ui| {
                                    for jobs in [0u32, 1, 2, 4, 8] {
                                        let label = if jobs == 0 {
                                            scoring_jobs_label(
                                                0,
                                                available_cores(),
                                                gpu_metric,
                                                gpu_denoise,
                                            )
                                        } else {
                                            jobs.to_string()
                                        };
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.scoring_jobs,
                                            jobs,
                                            label,
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Corrections");
                            ui.checkbox(&mut self.encode.settings.boost.aggressive, "aggressive")
                                .on_hover_text(
                                    "Doubles the CRF correction (multiplier 20 -> 40 in the maths).\n\
                                     Enable only if scenes still visibly lag behind after a normal\n\
                                     boost. Author's default: off.",
                                );
                            ui.end_row();

                            ui.label("CRF range");
                            ui.checkbox(
                                &mut self.encode.settings.boost.unshackle,
                                "unshackle (up to ±10)",
                            )
                            .on_hover_text(
                                "A scene's CRF correction is normally capped to ±5 around your base\n\
                                 CRF. Unshackle widens it to ±10: stronger equalising, but very\n\
                                 complex scenes can inflate the file size (no bitrate cap).\n\
                                 Author's default: off.",
                            );
                            ui.end_row();
                        });
                }

                if self.encode.settings.boost.enabled {
                    let boost_hint = if self.encode.settings.rate_control == RateControl::Crf {
                        "Encodes a fast analysis pass first, scores each scene against the source, then shifts that scene's CRF around your base value: hard scenes get more bits, easy ones fewer. The analysis files stay in a '<name>.abtemp' folder next to the output, so a cancelled job resumes where it stopped. Needs the vs-zip plugin (Tools page / install script); 'SSIMULACRA2 (GPU)' also needs VShip (Tools page)."
                    } else {
                        "Auto-Boost only works with CRF rate control - switch 'Rate control' back to CRF on the AV1 page or turn it off."
                    };
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(egui::RichText::new(boost_hint).weak().small())
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            });
    }
}
