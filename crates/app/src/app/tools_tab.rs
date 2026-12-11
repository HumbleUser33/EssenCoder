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
            if ui
                .add_enabled(!self.scan_busy, egui::Button::new("Re-scan"))
                .on_hover_text("probe the tools/ folder again (disabled while a scan runs)")
                .clicked()
            {
                self.rescan(ctx);
            }
            let check_ready = self.busy.is_none() && !self.scan_busy;
            if ui
                .add_enabled(check_ready, egui::Button::new("Check for updates"))
                .on_hover_text(if self.scan_busy {
                    "waits for the tools/ scan: the plans are computed from its answers"
                } else {
                    "ask GitHub for newer releases of every tool"
                })
                .clicked()
            {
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
        let mut adopt_request: Option<(String, String)> = None;
        let checked = self.checked;

        egui::Grid::new("tools_table")
            .num_columns(4)
            .spacing([16.0, 8.0])
            .striped(true)
            .show(ui, |ui| {
                ui.strong("Tool");
                ui.strong("Installed");
                ui.strong("Latest");
                ui.strong("Action");
                ui.end_row();

                for status in &statuses {
                    let plan = plans.iter().find(|p| p.tool_id == status.id);
                    let is_busy = busy.as_deref() == Some(status.id.as_str());

                    ui.strong(&status.display_name);

                    // Installed: probe version, else the updater's recorded
                    // tag; flag anything the updater cannot vouch for.
                    if status.scanning {
                        ui.colored_label(egui::Color32::GRAY, "scanning...")
                            .on_hover_text("the background scan has not answered yet");
                    } else if !status.installed {
                        let color = if status.optional {
                            egui::Color32::GRAY
                        } else {
                            egui::Color32::from_rgb(230, 140, 90)
                        };
                        ui.colored_label(color, format!("missing ({})", status.missing.join(", ")));
                    } else if status.installed_modified {
                        ui.colored_label(egui::Color32::from_rgb(240, 180, 100), "changed by hand")
                            .on_hover_text(format!(
                                "files no longer match the recorded {} install",
                                status.installed_tag.as_deref().unwrap_or("?")
                            ));
                    } else if let Some(version) = &status.version {
                        let row = ui.label(version);
                        if let Some(tag) = &status.installed_tag {
                            row.on_hover_text(format!("release {tag}"));
                        }
                    } else if let Some(tag) = &status.installed_tag {
                        ui.label(essencoder_core::version::short_version(tag))
                            .on_hover_text(format!("release {tag}"));
                    } else {
                        ui.colored_label(egui::Color32::GRAY, "unknown (manual install)");
                    }

                    // Latest: the pending plan, else the honest check state
                    // (never the old ambiguous "up to date?").
                    match plan {
                        Some(p) => {
                            let what = if p.action == "update" {
                                "update available"
                            } else {
                                "not installed yet"
                            };
                            ui.colored_label(
                                egui::Color32::from_rgb(240, 200, 120),
                                format!(
                                    "{} ({} MB)",
                                    essencoder_core::version::short_version(&p.latest_tag),
                                    p.size / 1_000_000
                                ),
                            )
                            .on_hover_text(format!("release {} - {}", p.latest_tag, what));
                        }
                        None if is_busy => {
                            ui.label("");
                        }
                        None if checked => {
                            ui.colored_label(egui::Color32::from_rgb(120, 200, 120), "up to date");
                        }
                        None => {
                            ui.colored_label(egui::Color32::GRAY, "not checked yet")
                                .on_hover_text("click 'Check for updates'");
                        }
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
                        ui.horizontal(|ui| {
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
                            // Files the user swapped by hand (typical for a
                            // plugin DLL): adopt the release, no download.
                            let adoptable = status.installed
                                && (status.installed_tag.is_none() || status.installed_modified);
                            if adoptable
                                && ui
                                    .add_enabled(
                                        busy.is_none(),
                                        egui::Button::new("Mark up to date"),
                                    )
                                    .on_hover_text(
                                        "you already replaced the files: record this \
                                         release as installed, no download",
                                    )
                                    .clicked()
                            {
                                adopt_request = Some((p.tool_id.clone(), p.latest_tag.clone()));
                            }
                        });
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });

        if let Some(plan) = install_request {
            self.start_install(ctx, plan);
        }
        if let Some((id, tag)) = adopt_request {
            self.mark_up_to_date(ctx, &id, &tag);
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

        // ---- metadata cache ------------------------------------------------
        // The DV RPU / HDR10+ extractions live in `data/hdrcache` and are
        // kept forever by design: re-encoding the same source (or with
        // other settings) then skips the extraction. Removing them is a
        // manual click, never automatic.
        let cache_dir = essencoder_tools::paths::data_dir().join("hdrcache");
        let cache_files = std::fs::read_dir(&cache_dir)
            .map(|rd| rd.flatten().filter(|e| e.path().is_file()).count())
            .unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label(format!(
                "Metadata cache: {cache_files} file(s) - Dolby Vision / HDR10+ \
                 extractions, kept so re-encodes skip the extraction"
            ));
            if cache_files > 0
                && ui
                    .button("Clear metadata cache")
                    .on_hover_text(
                        "delete every cached extraction (they will be \
                                    re-extracted on the next encode that needs them)",
                    )
                    .clicked()
            {
                match essencoder_core::hdrcache::clear(&cache_dir) {
                    Ok(n) => self.push_log(format!(
                        "metadata cache cleared ({n} extraction(s) removed)"
                    )),
                    Err(err) => self.push_log(format!("ERROR clearing the metadata cache: {err}")),
                }
            }
        });

        // ---- film-grain analysis cache -------------------------------------
        // Auto-mode grain tables live in `data/graincache`: the analysis
        // reads every frame (tens of minutes on a movie) but only depends
        // on the source, the feed geometry, the settings and the tools, so
        // re-encodes reuse it. Removing them is a manual click too.
        let grain_dir = essencoder_tools::paths::data_dir().join("graincache");
        let grain_files = std::fs::read_dir(&grain_dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.path().is_file() && e.path().extension().is_some_and(|x| x == "tbl")
                    })
                    .count()
            })
            .unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label(format!(
                "Grain analysis cache: {grain_files} table(s) - film-grain analyses, kept so \
                 re-encodes skip the analysis"
            ));
            if grain_files > 0
                && ui
                    .button("Clear grain analysis cache")
                    .on_hover_text(
                        "delete every cached film-grain analysis (it will be \
                         re-analysed on the next encode that needs it)",
                    )
                    .clicked()
            {
                match essencoder_core::graincache::clear(&grain_dir) {
                    Ok(n) => self.push_log(format!(
                        "grain analysis cache cleared ({n} table(s) removed)"
                    )),
                    Err(err) => {
                        self.push_log(format!("ERROR clearing the grain analysis cache: {err}"))
                    }
                }
            }
        });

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
