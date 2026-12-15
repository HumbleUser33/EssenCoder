//! Auto-Boost page: the quality-consistency pipeline (fast pass, XPSNR
//! scoring, CRF zone generation) settings.

use eframe::egui;
use essencoder_core::encode::RateControl;

use super::EssenCoderApp;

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
                    ui.weak(
                        "v2.1 maths: XPSNR scoring, per-scene median vs the global median",
                    )
                        .on_hover_text(
                            "Upstream Auto-Boost-Essential v2.1 dropped SSIMULACRA2 (no gain\n\
                             over XPSNR, much slower) and replaced the mean + 15th percentile\n\
                             by plain medians. EssenCoder follows it; docs/auto-boost-v21.md\n\
                             keeps the details and what we measure differently.",
                        );
                });

                // Which path the job will really take (verified in
                // test-boost.ps1: the no-filter fast pass reads the file,
                // the FFT3D job is fed by vspipe).
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "No filters: the fast pass and the final encode read the source file directly, exactly like the authors' script (native input, crop sent as --crop). VapourSynth only enters the encode when a filter needs it - denoise or resize - plus the XPSNR scoring, which the script also runs through VapourSynth.",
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
                                "The first analysis encode (scene detection + per-scene scores).\n\
                                 It does not affect final quality - it only sets how fast the\n\
                                 analysis runs. Author's default: preset 10 (what the upstream\n\
                                 Auto-Boost script sends). Lower presets analyse a little\n\
                                 better for a lot more time; a preset above 10 risks dropping\n\
                                 the weakest scenes.",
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
                                    "How many frames the scoring stage measures with XPSNR.\n\
                                     Every frame is the default (upstream v2.1's choice, and\n\
                                     the measured one: scoring 1 in 3 kept every scene's\n\
                                     median shift under 0.2 dB but moved a few scenes' CRF\n\
                                     correction by up to 1 CRF across a rounding line). 1 in\n\
                                     2 / 1 in 3 stay available: only the scoring stage pays,\n\
                                     the final encode is unaffected. Applies to new analysis\n\
                                     runs (a resumed job keeps the step of its existing\n\
                                     scores).",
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
                                    "How many vspipe processes score frames at the same time\n\
                                     (each takes one contiguous slice of the movie). More is\n\
                                     faster on the scoring stage only - the final encode is\n\
                                     unaffected. Each worker re-decodes the source, so they\n\
                                     share the cores and their memory budget is split; the cap\n\
                                     is 8 because past that decoding and RAM stop paying off.\n\
                                     With FFT3D denoise on, auto\n\
                                     auto uses 1: measured, a second worker gains nothing\n\
                                     while each one eats ~2 GB of OpenCL buffers at 4K. A manual\n\
                                     count is honoured (VRAM permitting) - some sessions do\n\
                                     keep scaling.",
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
                                    "Steeper CRF correction (multiplier 4 -> 5) and a wider\n\
                                     range per scene (+-8 instead of +-5 CRF). Enable only if\n\
                                     scenes still visibly lag behind after a normal boost.\n\
                                     Author's default: off.",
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
                                 re-encoding the same source (same CRF, other profile or\n\
                                 output name) skips the fast pass and the scoring. The\n\
                                 scores are made at the job's CRF, so a different CRF\n\
                                 re-runs the analysis. Check this to redo both anyway -\n\
                                 the fresh results replace the cached\n\
                                 ones. One-shot: the box un-checks itself as soon as an\n\
                                 encode or a queued job takes it, and profiles never store\n\
                                 it.",
                            );
                            ui.end_row();
                        });
                }

                if self.encode.settings.boost.enabled {
                    let boost_hint = if self.encode.settings.rate_control == RateControl::Crf {
                        "Encodes a fast analysis pass first, scores each scene against the source with XPSNR, then shifts that scene's CRF around your base value: hard scenes get more bits, easy ones fewer. The analysis files stay in a '<name>.abtemp' folder next to the output, so a cancelled job resumes where it stopped. A finished analysis is also cached (data/boostcache) - re-encoding the same source at the same CRF (other profile or output name) starts straight at the encode; a different CRF re-runs the analysis, because the scores are made at the job's CRF. Force a redo with the box above, and the Tools page lists or clears the caches. Needs the vs-zip plugin (Tools page / install script)."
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
        // default dropped 2 -> 1: the real jobs showed no gain past one).
        assert_eq!(
            scoring_jobs_label(0, 16, true),
            "auto (1 - no measured gain past 1 with FFT3D, raise on many-core CPUs)"
        );
        assert_eq!(scoring_jobs_label(0, 16, false), "auto (8)");
    }
}
