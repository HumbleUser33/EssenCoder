//! Auto-Boost page: the quality-consistency pipeline (fast pass, XPSNR
//! scoring, CRF zone generation) settings.

use eframe::egui;
use essencoder_core::encode::RateControl;

use super::EssenCoderApp;
use crate::theme;

/// Label for the Auto-Boost scoring precision combo.
fn sample_step_label(step: u32) -> String {
    match step {
        1 => "every frame (upstream v2.1)".to_string(),
        2 => "every 2nd frame".to_string(),
        n => format!("1 in {n}"),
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

/// Label for the scoring-workers combo: shows what "auto" means right now.
/// A manual (non-zero) count always shows as that number - the GPU
/// denoiser honours it, under the VRAM cap.
fn scoring_jobs_label(jobs: u32, cores: usize, gpu_denoise: bool) -> String {
    match jobs {
        0 if gpu_denoise => format!(
            "auto ({} - measured, no gain past 1 with FFT3D)",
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
                            "Analyzes the source once in a fast pass, then re-weights the\n\
                             CRF per scene with zones so dark or busy scenes are neither\n\
                             over- nor under-coded. The analysis sees the filtered frames -\n\
                             exactly what the encode gets.",
                        );
                    ui.weak("(CRF only)");
                    ui.weak(
                        "v2.1 maths: XPSNR scoring, per-scene median vs the global median",
                    )
                        .on_hover_text(
                            "Upstream Auto-Boost-Essential v2.1 dropped SSIMULACRA2 (no\n\
                             gain over XPSNR, much slower) and moved the reference from a\n\
                             mean + percentile to plain medians. EssenCoder follows it.",
                        );
                });

                // Which path the job will really take (verified in
                // test-boost.ps1: the no-filter fast pass reads the file,
                // the FFT3D job is fed by vspipe).
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "No filters: the fast pass and the final encode read the source file directly, exactly like the authors' script (the crop goes as --crop). VapourSynth enters when a filter needs it - denoise or resize - and for the XPSNR scoring.",
                        )
                        .weak()
                        .small(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );

                if self.encode.settings.boost.enabled {
                    ui.add_space(4.0);
                    egui::Grid::new("boost_settings")
                        .num_columns(2)
                        .spacing([16.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Fast pass preset").on_hover_text(
                                "The first pass (the fast pass): its scene list and\n\
                                 per-frame scores set the zones, and the picture is shaped\n\
                                 only through them. Preset 10 is what the authors' script\n\
                                 sends. Each preset scores slightly differently and keeps\n\
                                 its own cache; a lower one costs a lot of time for\n\
                                 almost nothing.",
                            );
                            egui::ComboBox::from_id_salt("boost_fast_preset_combo")
                                .selected_text(format!(
                                    "preset {}{}",
                                    self.encode.settings.boost.fast_preset,
                                    if self.encode.settings.boost.fast_preset == 10 {
                                        " (authors)"
                                    } else {
                                        ""
                                    }
                                ))
                                .show_ui(ui, |ui| {
                                    for preset in [8u8, 10, 12] {
                                        ui.selectable_value(
                                            &mut self.encode.settings.boost.fast_preset,
                                            preset,
                                            format!("preset {preset}"),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label("Scoring precision")
                                .on_hover_text(
                                    "How many frames the scoring measures with XPSNR. Every\n\
                                     frame is the default - measured: scoring 1 in 3 moved a\n\
                                     few scenes' correction by up to 1 CRF across a rounding\n\
                                     line. Only the scoring stage pays, and a resumed job\n\
                                     keeps the step of its existing scores.",
                                );
                            egui::ComboBox::from_id_salt("boost_step_combo")
                                .selected_text(sample_step_label(
                                    self.encode.settings.boost.sample_step,
                                ))
                                .show_ui(ui, |ui| {
                                    for step in [1u32, 2, 3] {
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
                                    "How many vspipe processes score at the same time, each on\n\
                                     one slice of the movie. Only the scoring stage pays - the\n\
                                     final encode is unaffected. Each worker re-decodes the\n\
                                     source and takes a share of the memory budget, so more\n\
                                     is not always faster (the cap is 8). With FFT3D on, auto\n\
                                     = 1: measured, a second worker gains nothing while each\n\
                                     eats ~2 GB of GPU buffers at 4K. A manual count is\n\
                                     honoured while free VRAM allows.",
                                );
                            let gpu_denoise = self.encode.settings.filters.denoise.enabled;
                            egui::ComboBox::from_id_salt("boost_jobs_combo")
                                .selected_text(scoring_jobs_label(
                                    self.encode.settings.boost.scoring_jobs,
                                    available_cores(),
                                    gpu_denoise,
                                ))
                                .show_ui(ui, |ui| {
                                    for jobs in [0u32, 1, 2, 4, 8] {
                                        let label = if jobs == 0 {
                                            scoring_jobs_label(
                                                0,
                                                available_cores(),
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
                                "Split the fast pass over several processes, each on one\n\
                                 slice of the movie, merged back into one file. It pays off\n\
                                 mainly with FFT3D on (one process leaves the GPU mostly\n\
                                 idle; several overlap - measured ~2x). Off by default:\n\
                                 every slice starts with a keyframe, which adds a few zone\n\
                                 boundaries to the final encode - the CRFs on both sides are\n\
                                 nearly always identical, so the picture does not change.",
                            );
                            ui.checkbox(
                                &mut self.encode.settings.boost.fastpass_parallel,
                                "parallel (segmented)",
                            );
                            ui.end_row();

                            if self.encode.settings.boost.fastpass_parallel {
                                ui.label("Fast pass workers").on_hover_text(
                                    "How many fast-pass processes run. Auto sizes by free\n\
                                     VRAM with FFT3D on (each worker loads ~2 GB of device\n\
                                     buffers at 4K), by cores otherwise. A manual count is\n\
                                     honoured even past what auto would pick - if the\n\
                                     warning below turns red the run can fail out of memory.\n\
                                     A pass under 600 frames is never split.",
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
                                        theme::warning(),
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
                                    "Steeper CRF correction (multiplier 4 -> 5) and a wider\n\
                                     range per scene (+-8 instead of +-5 CRF). Enable only if\n\
                                     scenes still visibly lag behind after a normal boost.\n\
                                     The authors' default: off.",
                                );
                            ui.end_row();

                            ui.label("CRF range");
                            ui.checkbox(
                                &mut self.encode.settings.boost.unshackle,
                                "unshackle (up to ±10)",
                            )
                            .on_hover_text(
                                "A scene's CRF correction is normally capped to ±5 around your base\n\
                                 CRF. Unshackle widens it to ±10: stronger equalizing, but very\n\
                                 complex scenes can inflate the file size (no bitrate cap).\n\
                                 The authors' default: off.",
                            );
                            ui.end_row();

                            ui.label("Analysis cache");
                            ui.checkbox(
                                &mut self.encode.settings.boost.force_new,
                                "force a new analysis",
                            )
                            .on_hover_text(
                                "A finished analysis is kept, so re-encoding the same\n\
                                 source at the same CRF (other profile or output name) skips\n\
                                 the fast pass and the scoring; another CRF re-runs it,\n\
                                 because the scores are made at the job's CRF. Check this to\n\
                                 redo it anyway - the new results replace the cached ones.\n\
                                 One-shot: the box clears itself once a job takes it, and\n\
                                 profiles never store it.",
                            );
                            ui.end_row();
                        });
                }

                if self.encode.settings.boost.enabled {
                    let boost_hint = if self.encode.settings.rate_control == RateControl::Crf {
                        "Encodes a fast pass first, scores each scene against the source with XPSNR, then shifts that scene's CRF around your base value: hard scenes get more bits, easy ones fewer. The analysis files stay in a '<name>.abtemp' folder next to the output, so a cancelled job resumes where it stopped. A finished analysis is also cached (data/boostcache) and reused at the same CRF; force a redo with the box above, and the Tools page lists or clears the caches. Scoring needs the vs-zip plugin, which the VapourSynth bundle ships."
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
        assert_eq!(scoring_jobs_label(1, 16, true), "1");
        assert_eq!(scoring_jobs_label(4, 16, true), "4");
        // "auto" keeps its explained form in both sizing regimes (the FFT3D
        // default dropped 2 -> 1: the real jobs showed no gain past one,
        // on any core count - the old "raise on many-core CPUs" advice was
        // measured wrong and is gone).
        assert_eq!(
            scoring_jobs_label(0, 16, true),
            "auto (1 - measured, no gain past 1 with FFT3D)"
        );
        assert_eq!(scoring_jobs_label(0, 16, false), "auto (8)");
    }
}
