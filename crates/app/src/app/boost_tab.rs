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
/// now, and what the GPU metric forces. A manual (non-zero) count always
/// shows as that number - the GPU denoiser honours it, under the VRAM cap.
fn scoring_jobs_label(jobs: u32, cores: usize, gpu_metric: bool, gpu_denoise: bool) -> String {
    if gpu_metric {
        return "1 (the GPU does the work)".to_string();
    }
    match jobs {
        0 if gpu_denoise => format!(
            "auto ({} - no measured gain past 1 with FFT3D, raise on many-core CPUs)",
            essencoder_core::boost::GPU_SCORING_AUTO_WORKERS
        ),
        0 => format!(
            "auto ({})",
            cores.clamp(1, essencoder_core::boost::MAX_SCORING_JOBS)
        ),
        n => n.to_string(),
    }
}

/// Cached free-VRAM probe for the fast-pass memory hint (a DXGI call,
/// not worth redoing every frame).
fn cached_vram_free() -> Option<u64> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Option<u64>)>> =
        std::sync::Mutex::new(None);
    let mut c = CACHE.lock().unwrap();
    if let Some((at, v)) = *c {
        if at.elapsed().as_secs_f64() < 5.0 {
            return v;
        }
    }
    let v = essencoder_runner::dedicated_gpu_free_mib();
    *c = Some((std::time::Instant::now(), v));
    v
}

/// Label for the fast-pass workers combo: "auto" shows the cap the
/// sizing rule will use, not what is free right now (that is what the
/// memory hint below checks).
fn fastpass_jobs_label(jobs: u32) -> String {
    match jobs {
        0 => format!("auto (up to {})", essencoder_core::boost::MAX_FASTPASS_JOBS),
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
                                     Forced to 1 for the GPU metric. With FFT3D denoise on,\n\
                                     auto uses 2: measured, throughput is flat past that while\n\
                                     each worker eats ~2 GB of OpenCL buffers at 4K. A manual\n\
                                     count is honoured (VRAM permitting) - some sessions do\n\
                                     keep scaling.",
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

                            ui.label("Fast pass").on_hover_text(
                                "Split the analysis encode over several vspipe+encoder\n\
                                 processes, each taking one slice of the movie, merged\n\
                                 back into one file. It mainly pays off with the FFT3D\n\
                                 denoiser on (one process leaves the graphics card\n\
                                 mostly idle; several overlap - measured ~2x on the\n\
                                 fast pass). Off by default on purpose: every slice\n\
                                 starts with a keyframe, which adds a few zone\n\
                                 boundaries to the final encode - the CRFs on both\n\
                                 sides of such a boundary are nearly always\n\
                                 identical, so the picture impact is nil, but it is\n\
                                 a difference.",
                            );
                            ui.checkbox(
                                &mut self.encode.settings.boost.fastpass_parallel,
                                "parallel (segmented)",
                            );
                            ui.end_row();

                            if self.encode.settings.boost.fastpass_parallel {
                                ui.label("Fast pass workers").on_hover_text(
                                    "How many analysis processes to run. Auto sizes by\n\
                                     free VRAM with FFT3D on (each worker loads ~2 GB\n\
                                     of device buffers at 4K) and by cores otherwise.\n\
                                     A manual count is honoured even beyond what auto\n\
                                     would pick - make sure the memory warning below\n\
                                     stays quiet, or the run can crash with out of\n\
                                     memory. Never splits a pass under 600 frames.",
                                );
                                egui::ComboBox::from_id_salt("boost_fastpass_jobs_combo")
                                    .selected_text(fastpass_jobs_label(
                                        self.encode.settings.boost.fastpass_workers,
                                    ))
                                    .show_ui(ui, |ui| {
                                        for jobs in [0u32, 2, 3, 4, 6, 8] {
                                            ui.selectable_value(
                                                &mut self.encode.settings.boost.fastpass_workers,
                                                jobs,
                                                fastpass_jobs_label(jobs),
                                            );
                                        }
                                    });
                                ui.end_row();

                                // A manual count skips the VRAM sizing rule:
                                // warn when it does not fit the free VRAM.
                                let wanted = self.encode.settings.boost.fastpass_workers;
                                let gpu_denoise = self.encode.settings.filters.denoise.enabled;
                                let (src_w, src_h) = self
                                    .encode
                                    .info
                                    .as_ref()
                                    .map(|i| (i.width, i.height))
                                    .unwrap_or((0, 0));
                                let (dw, dh) = self
                                    .encode
                                    .settings
                                    .filters
                                    .denoise_resolution(src_w, src_h);
                                let per_worker_mib =
                                    (dw as u64 * dh as u64 / 1_000_000).max(2) * 400;
                                let fit = essencoder_core::boost::AutoBoostSettings::fastpass_vram_fit(
                                    gpu_denoise,
                                    gpu_denoise.then(cached_vram_free).flatten(),
                                    dw as u64 * dh as u64,
                                );
                                if wanted > 0 && fit.is_some_and(|f| (wanted as usize) > f) {
                                    ui.label(" ");
                                    ui.colored_label(
                                        egui::Color32::from_rgb(220, 80, 60),
                                        format!(
                                            "warning: {wanted} FFT3D workers (~{per_worker_mib} \
                                             MiB VRAM each) exceed the free VRAM - a memory \
                                             crash is possible"
                                        ),
                                    );
                                    ui.end_row();
                                }
                            }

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

                            ui.label("Analysis cache");
                            ui.checkbox(
                                &mut self.encode.settings.boost.force_new,
                                "force a new analysis",
                            )
                            .on_hover_text(
                                "Every finished analysis is kept in the app's cache, so\n\
                                 re-encoding the same source (other CRF, profile or output\n\
                                 name) skips the fast pass and the scoring. Check this to\n\
                                 redo both anyway - the fresh results replace the cached\n\
                                 ones. One-shot: the box un-checks itself as soon as an\n\
                                 encode or a queued job takes it, and profiles never store\n\
                                 it.",
                            );
                            ui.end_row();
                        });
                }

                if self.encode.settings.boost.enabled {
                    let boost_hint = if self.encode.settings.rate_control == RateControl::Crf {
                        "Encodes a fast analysis pass first, scores each scene against the source, then shifts that scene's CRF around your base value: hard scenes get more bits, easy ones fewer. The analysis files stay in a '<name>.abtemp' folder next to the output, so a cancelled job resumes where it stopped. A finished analysis is also cached (data/boostcache) - re-encoding the same source at another CRF or profile starts straight at the encode; force a redo with the box above, and the Tools page lists or clears the caches. Needs the vs-zip plugin (Tools page / install script); 'SSIMULACRA2 (GPU)' also needs VShip (Tools page)."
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoring_jobs_label_shows_a_manual_count_even_with_gpu_denoise() {
        // Bug (2026-12-08): with FFT3D on, the combo text stayed on the
        // "auto ..." label whatever the user picked - the gpu_denoise
        // branch returned before consulting the selected value.
        assert_eq!(scoring_jobs_label(1, 16, false, true), "1");
        assert_eq!(scoring_jobs_label(4, 16, false, true), "4");
        // "auto" keeps its explained form in both sizing regimes (the FFT3D
        // default dropped 2 -> 1: the real jobs showed no gain past one).
        assert_eq!(
            scoring_jobs_label(0, 16, false, true),
            "auto (1 - no measured gain past 1 with FFT3D, raise on many-core CPUs)"
        );
        assert_eq!(scoring_jobs_label(0, 16, false, false), "auto (8)");
        // The GPU metric's forced display wins over everything.
        assert_eq!(
            scoring_jobs_label(4, 16, true, true),
            "1 (the GPU does the work)"
        );
    }
}
