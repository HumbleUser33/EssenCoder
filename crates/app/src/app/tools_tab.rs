//! The Tools screen: discovery, versions, update check and install.

use eframe::egui;
use essencoder_tools::update::UpdatePlan;

use super::EssenCoderApp;

impl EssenCoderApp {
    pub(super) fn tools_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(err) = &self.manifest_error {
            ui.colored_label(egui::Color32::YELLOW, format!("manifest error: {err}"));
        }

        // ---- toolbar -----------------------------------------------------
        ui.horizontal(|ui| {
            if ui.button("Re-scan").clicked() {
                self.rescan();
            }
            if ui.button("Check for updates").clicked() && self.busy.is_none() {
                self.check_updates(ctx);
            }
            if ui.button("Open tools folder").clicked() {
                open_in_explorer(&essencoder_tools::paths::tools_dir());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label("CPU variant:");
                let current = self
                    .settings
                    .svt_variant_override
                    .clone()
                    .unwrap_or_default();
                // Offer every variant published by the encoder repo (filled
                // by 'Check for updates'), plus keep a manual value visible.
                let mut options = vec![String::new()];
                options.extend(self.variants.iter().cloned());
                if !current.is_empty() && !options.contains(&current) {
                    options.push(current.clone());
                }
                let mut selection = current.clone();
                egui::ComboBox::from_id_salt("cpu_variant")
                    .selected_text(if current.is_empty() {
                        "(auto: x86-64-v3)".to_string()
                    } else {
                        current.clone()
                    })
                    .show_ui(ui, |ui| {
                        for option in &options {
                            let label = if option.is_empty() {
                                "(auto: x86-64-v3)".to_string()
                            } else {
                                option.clone()
                            };
                            ui.selectable_value(&mut selection, option.clone(), label);
                        }
                    });
                if selection != current {
                    self.settings.svt_variant_override = if selection.is_empty() {
                        None
                    } else {
                        Some(selection)
                    };
                    match self
                        .settings
                        .save(&essencoder_tools::paths::settings_path())
                    {
                        Ok(()) => self.push_log(
                            "CPU variant changed - click 'Check for updates' to fetch it",
                        ),
                        Err(err) => self.push_log(format!("ERROR saving settings: {err}")),
                    }
                    // Pending plans may point at another variant's archive.
                    self.plans.clear();
                }
            });
        });
        ui.separator();

        // ---- tool table --------------------------------------------------
        // Clone what we display so the row buttons can mutate app state.
        let statuses = self.statuses.clone();
        let plans: Vec<UpdatePlan> = self.plans.clone();
        let busy = self.busy.clone();
        let progress_bytes = self.progress_bytes;

        let mut install_request: Option<UpdatePlan> = None;

        egui::Grid::new("tools_table")
            .num_columns(5)
            .spacing([16.0, 8.0])
            .striped(true)
            .show(ui, |ui| {
                ui.strong("Tool");
                ui.strong("Version");
                ui.strong("Status");
                ui.strong("Latest");
                ui.strong("Action");
                ui.end_row();

                for status in &statuses {
                    let plan = plans.iter().find(|p| p.tool_id == status.id);
                    let is_busy = busy.as_deref() == Some(status.id.as_str());

                    ui.strong(&status.display_name);
                    ui.label(status.version.clone().unwrap_or_else(|| "-".to_string()));

                    if status.installed {
                        ui.colored_label(egui::Color32::from_rgb(120, 200, 120), "OK");
                    } else if status.optional {
                        ui.colored_label(
                            egui::Color32::GRAY,
                            format!("missing ({})", status.missing.join(", ")),
                        );
                    } else {
                        ui.colored_label(
                            egui::Color32::from_rgb(230, 140, 90),
                            format!("missing ({})", status.missing.join(", ")),
                        );
                    }

                    match plan {
                        Some(p) => ui.label(format!(
                            "{}{} ({} MB)",
                            p.latest_tag,
                            if p.current_tag.is_some() { "" } else { ", new" },
                            p.size / 1_000_000
                        )),
                        None => ui.label(if busy.is_some() { "-" } else { "up to date?" }),
                    };

                    if is_busy {
                        let total = plan.map(|p| p.size).unwrap_or(0);
                        let frac = if total > 0 {
                            (progress_bytes as f32 / total as f32).min(1.0)
                        } else {
                            0.0
                        };
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .text(format!("{:.1} MB", progress_bytes as f64 / 1e6)),
                        );
                    } else if let Some(p) = plan {
                        let label = if p.action == "update" {
                            format!("Update {}", p.tool_id)
                        } else {
                            format!("Install {}", p.tool_id)
                        };
                        if ui
                            .add_enabled(busy.is_none(), egui::Button::new(label))
                            .clicked()
                        {
                            install_request = Some(p.clone());
                        }
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });

        if let Some(plan) = install_request {
            self.start_install(ctx, plan);
        }

        // ---- details + log ------------------------------------------------
        let details: Vec<(String, String)> = self
            .statuses
            .iter()
            .filter(|s| !s.detail.is_empty())
            .map(|s| (s.id.clone(), s.detail.clone()))
            .collect();
        if !details.is_empty() {
            ui.collapsing("Version details", |ui| {
                for (id, detail) in details {
                    ui.label(format!("{id}: {detail}"));
                }
            });
        }

        ui.separator();
        ui.strong("Log");
        egui::ScrollArea::vertical()
            .id_salt("log_area")
            .stick_to_bottom(true)
            .max_height(160.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for line in &self.log {
                    let error = line.contains("ERROR");
                    ui.monospace(egui::RichText::new(line).color(if error {
                        egui::Color32::from_rgb(235, 120, 100)
                    } else {
                        egui::Color32::LIGHT_GRAY
                    }));
                }
            });
    }
}

fn open_in_explorer(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("explorer");
        cmd.arg(path);
        let _ = essencoder_runner::run_status(&mut cmd);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
