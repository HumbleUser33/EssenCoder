//! Resize page: target size, kernel, and the denoise/resize order.

use eframe::egui;
use essencoder_core::filters::{FilterOrder, ResizeKernel};

use super::denoise_tab::vs_status;
use super::EssenCoderApp;
use crate::theme;

impl EssenCoderApp {
    pub(super) fn resize_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("resize_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                vs_status(ui);
                ui.separator();

                let f = &mut self.encode.settings.filters;
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.resize.enabled, "");
                    ui.label(theme::title("Resize"));
                });

                if f.resize.enabled {
                    let (src_w, src_h) = self
                        .encode
                        .info
                        .as_ref()
                        .map(|i| (i.width, i.height))
                        .unwrap_or((0, 0));
                    ui.label("Kernel").on_hover_text(
                        "The resampling filter. Spline36 is the default (what StaxRip \
                         downscales with) - a good trade-off; Lanczos is a touch sharper \
                         but can ring around hard edges; Bilinear/Point are soft or \
                         blocky. Change only if you know why.",
                    );
                    egui::ComboBox::from_id_salt("resize_kernel_combo")
                        .selected_text(format!("{:?}", f.resize.kernel))
                        .show_ui(ui, |ui| {
                            for kernel in [
                                ResizeKernel::Spline36,
                                ResizeKernel::Spline64,
                                ResizeKernel::Spline16,
                                ResizeKernel::Lanczos,
                                ResizeKernel::Bicubic,
                                ResizeKernel::Bilinear,
                                ResizeKernel::Point,
                            ] {
                                ui.selectable_value(
                                    &mut f.resize.kernel,
                                    kernel,
                                    format!("{kernel:?}"),
                                );
                            }
                        });
                    ui.label("Target");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut f.resize.width)
                                .range(128..=7680)
                                .suffix(" px"),
                        );
                        ui.add_enabled_ui(!f.resize.keep_aspect, |ui| {
                            ui.add(
                                egui::DragValue::new(&mut f.resize.height)
                                    .range(128..=4320)
                                    .suffix(" px"),
                            );
                        });
                        ui.checkbox(&mut f.resize.keep_aspect, "keep aspect")
                            .on_hover_text(
                                "Derive the height from the source frame's aspect - the \
                                 arrow after the number shows the result (always even, as \
                                 the encoder needs).",
                            );
                        if f.resize.keep_aspect && src_w > 0 {
                            let (_, h) = f.output_size(src_w, src_h);
                            ui.weak(format!("-> {h}"));
                        }
                    });
                }

                // Order only matters once the pipeline actually has two steps.
                if f.active() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label("Order").on_hover_text(
                        "With FFT3D (the GPU denoiser) the order is the biggest\n\
                         speed lever: its time and VRAM scale with the pixels it\n\
                         receives. Measured 4K -> 1080p: ~30 fps and ~2.1 GB of\n\
                         VRAM per pass denoised at full resolution, ~111 fps and\n\
                         ~0.5 GB after the resize. Full-res denoise keeps more\n\
                         detail; denoising the coded resolution is usually good\n\
                         enough.",
                    );
                    egui::ComboBox::from_id_salt("filter_order_combo")
                        .selected_text(match f.order {
                            FilterOrder::DenoiseFirst => "denoise at full res, then resize",
                            FilterOrder::ResizeFirst => "resize, then denoise (faster)",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut f.order,
                                FilterOrder::DenoiseFirst,
                                "denoise at full res, then resize",
                            );
                            ui.selectable_value(
                                &mut f.order,
                                FilterOrder::ResizeFirst,
                                "resize, then denoise (faster)",
                            );
                        });
                }
            });
    }
}
