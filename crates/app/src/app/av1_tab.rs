//! AV1 page: codec-wide settings - speed, tune, container and rate control.

use std::path::Path;

use eframe::egui;
use essencoder_core::encode::{Container, RateControl, Speed, Tune};

use super::EssenCoderApp;

impl EssenCoderApp {
    pub(super) fn av1_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("av1_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("encoder_settings")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Speed");
                        egui::ComboBox::from_id_salt("speed_combo")
                            .selected_text(self.encode.settings.speed.as_str())
                            .show_ui(ui, |ui| {
                                for speed in Speed::ALL {
                                    ui.selectable_value(
                                        &mut self.encode.settings.speed,
                                        speed,
                                        speed.as_str(),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label("Tune").on_hover_text(
                            "--tune: \"optimize the encoding process for different\n\
                                 desired outcomes\" (encoder's own words). PSNR is the\n\
                                 encoder's default and what the Essential author uses for\n\
                                 video; the other targets shift internal decisions toward\n\
                                 that metric. Change only if you know why.",
                        );
                        egui::ComboBox::from_id_salt("tune_combo")
                            .selected_text(self.encode.settings.tune.label())
                            .show_ui(ui, |ui| {
                                for tune in Tune::ALL {
                                    ui.selectable_value(
                                        &mut self.encode.settings.tune,
                                        tune,
                                        tune.label(),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label("Container");
                        let prev_container = self.encode.settings.container;
                        egui::ComboBox::from_id_salt("container_combo")
                            .selected_text(self.encode.settings.container.label())
                            .show_ui(ui, |ui| {
                                for c in Container::ALL {
                                    ui.selectable_value(
                                        &mut self.encode.settings.container,
                                        c,
                                        c.label(),
                                    );
                                }
                            });
                        if prev_container != self.encode.settings.container {
                            // Keep the suggested output name in sync with the
                            // container the user just picked.
                            let ext = self.encode.settings.container.as_str();
                            let p = Path::new(&self.encode.output);
                            if matches!(
                                p.extension().and_then(|e| e.to_str()),
                                Some("webm") | Some("mkv")
                            ) {
                                self.encode.output = p.with_extension(ext).display().to_string();
                            }
                        }
                        ui.end_row();

                        ui.label("Rate control");
                        egui::ComboBox::from_id_salt("rc_combo")
                            .selected_text(match self.encode.settings.rate_control {
                                RateControl::Crf => "CRF (quality)",
                                RateControl::Vbr => "VBR (target bitrate)",
                                RateControl::Cbr => "CBR (constant bitrate)",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.encode.settings.rate_control,
                                    RateControl::Crf,
                                    "CRF (quality)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.rate_control,
                                    RateControl::Vbr,
                                    "VBR (target bitrate)",
                                );
                                ui.selectable_value(
                                    &mut self.encode.settings.rate_control,
                                    RateControl::Cbr,
                                    "CBR (constant bitrate)",
                                );
                            });
                        ui.end_row();

                        match self.encode.settings.rate_control {
                            RateControl::Crf => {
                                ui.label("CRF (0.25 steps)");
                                ui.add(
                                    egui::Slider::new(&mut self.encode.settings.crf, 14.0..=50.0)
                                        .step_by(0.25)
                                        .show_value(true),
                                );
                                ui.end_row();
                                ui.label("Max bitrate cap (--mbr)");
                                let mut enabled = self.encode.settings.max_bitrate.is_some();
                                let mut value = self.encode.settings.max_bitrate.unwrap_or(20_000);
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut enabled, "");
                                    ui.add_enabled_ui(enabled, |ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut value)
                                                .range(100..=100_000)
                                                .suffix(" kb/s"),
                                        );
                                    });
                                });
                                self.encode.settings.max_bitrate =
                                    if enabled { Some(value) } else { None };
                                ui.end_row();
                            }
                            RateControl::Vbr | RateControl::Cbr => {
                                ui.label("Target bitrate");
                                ui.add(
                                    egui::DragValue::new(&mut self.encode.settings.target_bitrate)
                                        .range(100..=100_000)
                                        .speed(50)
                                        .suffix(" kb/s"),
                                );
                                ui.end_row();
                                if self.encode.settings.rate_control == RateControl::Vbr {
                                    ui.label("Two-pass");
                                    ui.checkbox(&mut self.encode.settings.two_pass, "");
                                    ui.end_row();
                                }
                            }
                        }
                    });

                if !self.encode.settings.zones.is_empty() {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Zones").strong());
                        ui.label(format!(
                            "{} zones - applied to the final pass",
                            self.encode.settings.zones.len()
                        ));
                    });
                }
            });
    }
}
