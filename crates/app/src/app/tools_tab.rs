//! The Tools screen: discovery, versions, update check and install.

use eframe::egui;
use essencoder_tools::update::UpdatePlan;

use super::EssenCoderApp;
use crate::theme;

impl EssenCoderApp {
    pub(super) fn tools_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(err) = &self.manifest_error {
            ui.colored_label(theme::warning(), format!("manifest error: {err}"));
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
            let check_ready = self.busy.is_none() && !self.scan_busy && !self.update_check_busy;
            // While a check runs the button visibly works: disabled and
            // its label counts dots (the requests go one per tool, so a
            // silent few seconds read as a dead button on 0.6.0).
            let check_label = if self.update_check_busy {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
                let dots = 1 + (ui.input(|i| i.time * 2.0) as usize % 3);
                format!(
                    "{} Checking for updates{}",
                    theme::icon::CLOCK_COUNTER_CLOCKWISE,
                    ".".repeat(dots)
                )
            } else {
                format!("{} Check for updates", theme::icon::CLOCK_COUNTER_CLOCKWISE)
            };
            // The page's one primary action: everything else here follows
            // from its answer (see theme::primary_button).
            if ui
                .add_enabled(check_ready, theme::primary_button(check_label, check_ready))
                .on_hover_text(if self.scan_busy {
                    "waits for the tools/ scan: the plans are computed from its answers"
                } else if self.update_check_busy {
                    "GitHub is being asked, one request per tool - the answers land as they arrive"
                } else {
                    "ask GitHub for newer releases of every tool"
                })
                .clicked()
            {
                self.check_updates(ctx);
            }
            if ui
                .button(format!("{} Open tools folder", theme::icon::FOLDER_OPEN))
                .on_hover_text("shows the bundled tools in Explorer")
                .clicked()
            {
                open_in_explorer(&essencoder_tools::paths::tools_dir());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Right-to-left row: the FIRST widget added sits rightmost.
                // So the combo goes first and its "CPU variant:" title
                // after it - which reads "CPU variant: [combo]" like every
                // other labelled control (the 0.5.0 order had the title
                // to the *right* of the list).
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
                let combo_opened = egui::ComboBox::from_id_salt("cpu_variant")
                    .selected_text(if current.is_empty() {
                        "(auto: x86-64-v3)".to_string()
                    } else {
                        current.clone()
                    })
                    .show_ui(ui, |ui| {
                        if options.len() == 1 {
                            // Only "(auto)" so far: the published variants
                            // arrive right after this very click (they used
                            // to need a full "Check for updates" first) -
                            // say so rather than showing an empty list.
                            ui.label(
                                egui::RichText::new("(loading the published variants...)").weak(),
                            );
                        }
                        for option in &options {
                            let label = if option.is_empty() {
                                "(auto: x86-64-v3)".to_string()
                            } else {
                                option.clone()
                            };
                            ui.selectable_value(&mut selection, option.clone(), label);
                        }
                    });
                if combo_opened.response.clicked() && !self.variants_requested {
                    self.fetch_variants();
                    // Repaint so the open popup already shows the loading row.
                    ui.ctx().request_repaint();
                }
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
                ui.label("CPU variant:");
            });
        });
        ui.separator();

        // What an install actually checks, so the confirm block below is never
        // a surprise (and never the app's silent decision). One line: the
        // Tools page is already tall, the full wording goes in the hover text.
        ui.label(
            egui::RichText::new(
                "Installs are fingerprint-checked: a file nothing can vouch for waits for you.",
            )
            .weak(),
        )
        .on_hover_text(
            "Every download is compared with a fingerprint shipped inside EssenCoder, or with \
             the checksum the project publishes itself. A file neither can vouch for is not \
             installed until you confirm its hash - the app runs what it installs.",
        );

        // Everything under the toolbar scrolls. Measured at 1280x820: with
        // six caches and their descriptions, the page's own content ran past
        // the window's bottom edge and the Log was unreachable - a panel with
        // no ScrollArea is simply clipped.
        egui::ScrollArea::vertical()
            .id_salt("tools_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // ---- an artifact nothing could vouch for -------------------------
                // The download is kept on disk (see `install_release`), so this is a
                // decision about the bytes that already arrived, not a new download.
                let mut confirm_unknown: Option<bool> = None;
                if let Some((plan, sha256)) = self.pending_fingerprint.clone() {
                    // A card whose border carries the state: the surface ramp stays
                    // the ramp (a warm-brown fill would have fought the blue palette).
                    theme::card_with(ui, theme::warning(), |ui| {
                        ui.label(theme::strong(format!(
                            "No known fingerprint for {} ({})",
                            plan.display_name, plan.latest_tag
                        )));
                        ui.label(
                            "EssenCoder has no fingerprint for this file compiled in, and the \
                         project published no checksum for it either. Check the hash below \
                         against the project's own release page before installing: the app \
                         runs what it installs.",
                        );
                        ui.monospace(format!("sha256 {sha256}"));
                        if ui
                            .button("Copy hash")
                            .on_hover_text("copy the SHA-256 so you can check it yourself")
                            .clicked()
                        {
                            ui.ctx().copy_text(sha256.clone());
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("downloaded from {}", plan.url))
                                    .weak()
                                    .small(),
                            )
                            .wrap(),
                        );
                        ui.horizontal(|ui| {
                            if ui
                        .add(egui::Button::new(
                            egui::RichText::new("Install anyway").color(theme::warning()),
                        ))
                        .on_hover_text(
                            "you compared this hash with the project's own release page and \
                                 it matches - install these exact bytes",
                        )
                        .clicked()
                    {
                        confirm_unknown = Some(true);
                    }
                            if ui.button("Cancel and delete").clicked() {
                                confirm_unknown = Some(false);
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                match confirm_unknown {
                    Some(true) => self.confirm_fingerprint(ctx),
                    Some(false) => self.decline_fingerprint(),
                    None => {}
                }

                // ---- tool table --------------------------------------------------
                // Clone what we display so the row buttons can mutate app state.
                let statuses = self.statuses.clone();
                let plans: Vec<UpdatePlan> = self.plans.clone();
                let busy = self.busy.clone();
                let progress_bytes = self.progress_bytes;

                let mut install_request: Option<UpdatePlan> = None;
                let mut adopt_request: Option<(String, String)> = None;
                let checked = self.checked;
                let check_busy = self.update_check_busy;

                egui::Grid::new("tools_table")
                    .num_columns(4)
                    .spacing([16.0, 8.0])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(theme::strong("Tool"));
                        ui.label(theme::strong("Installed"));
                        ui.label(theme::strong("Latest"));
                        ui.label(theme::strong("Action"));
                        ui.end_row();

                        for status in &statuses {
                            let plan = plans.iter().find(|p| p.tool_id == status.id);
                            let is_busy = busy.as_deref() == Some(status.id.as_str());

                            ui.label(theme::strong(status.display_name.as_str()));

                            // Installed: probe version, else the updater's recorded
                            // tag; flag anything the updater cannot vouch for.
                            if status.scanning {
                                ui.colored_label(theme::muted_text(), "scanning...")
                                    .on_hover_text("the background scan has not answered yet");
                            } else if !status.installed {
                                // A missing required tool stops the encode (danger); a
                                // missing optional one only costs a feature (muted).
                                let color = if status.optional {
                                    theme::muted_text()
                                } else {
                                    theme::danger()
                                };
                                ui.colored_label(
                                    color,
                                    format!("missing ({})", status.missing.join(", ")),
                                );
                            } else if status.installed_modified {
                                ui.colored_label(theme::warning(), "changed by hand")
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
                                ui.colored_label(theme::muted_text(), "unknown (manual install)");
                            }

                            // Latest: the pending plan, else the honest check state
                            // (never the old ambiguous "up to date?"). While a
                            // check is running every row says so: the answers
                            // arrive one tool at a time, seconds apart.
                            if check_busy {
                                ui.colored_label(theme::muted_text(), "checking...")
                                    .on_hover_text(
                                        "GitHub is being asked - one request per tool, in order",
                                    );
                            } else {
                                match plan {
                                    Some(p) => {
                                        let what = if p.action == "update" {
                                            "update available"
                                        } else {
                                            "not installed yet"
                                        };
                                        // Plain text, not the amber accent: measured,
                                        // the accent sits only 49/441 away from the
                                        // warning orange (see theme's palette test),
                                        // and this table shows both kinds of message
                                        // side by side. The Update button beside it
                                        // carries the action. The size only shows
                                        // when a source announced one (the HEAD for
                                        // the MKVToolNix `.7z` can fail - a fake
                                        // "(0 MB)" is worse than none).
                                        let size_part = if p.size > 0 {
                                            format!(" ({} MB)", p.size / 1_000_000)
                                        } else {
                                            String::new()
                                        };
                                        ui.label(format!(
                                            "{}{}",
                                            essencoder_core::version::short_version(&p.latest_tag),
                                            size_part
                                        ))
                                        .on_hover_text(
                                            format!("release {} - {}", p.latest_tag, what),
                                        );
                                    }
                                    None if is_busy => {
                                        ui.label("");
                                    }
                                    None if checked => {
                                        ui.colored_label(theme::ok(), "up to date");
                                    }
                                    None => {
                                        ui.colored_label(theme::muted_text(), "not checked yet")
                                            .on_hover_text("click 'Check for updates'");
                                    }
                                }
                            }

                            if is_busy {
                                let total = plan.map(|p| p.size).unwrap_or(0);
                                // A known total gives a real fraction; an
                                // unknown one (HEAD failed on the MKVToolNix
                                // `.7z`) ANIMATES - a determinate bar stuck
                                // at 0.0 read as a dead download (0.5.0,
                                // roadmap item 57). The MB counter is the
                                // truth either way.
                                let mut bar = if total > 0 {
                                    egui::ProgressBar::new(
                                        (progress_bytes as f32 / total as f32).min(1.0),
                                    )
                                } else {
                                    ui.ctx().request_repaint_after(
                                        std::time::Duration::from_millis(80),
                                    );
                                    egui::ProgressBar::new(0.5).animate(true)
                                };
                                bar = bar.text(format!("{:.1} MB", progress_bytes as f64 / 1e6));
                                ui.add(bar);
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
                                        && (status.installed_tag.is_none()
                                            || status.installed_modified);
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
                                        adopt_request =
                                            Some((p.tool_id.clone(), p.latest_tag.clone()));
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

                // ---- caches --------------------------------------------------------
                // Every analysis cache lives in its own folder under `data/` and is
                // kept forever by design: the work they save (a DV extraction, tens
                // of minutes of film-grain analysis) is worth more than the disk it
                // costs. Removing one is a manual click, never automatic - past
                // 1 GiB (`essencoder_core::caches`) the section only says so.
                let data_dir = essencoder_tools::paths::data_dir();
                let stats = essencoder_core::caches::scan(&data_dir);
                let total = essencoder_core::caches::total_bytes(&stats);
                // One card: the caches are the page's housekeeping, not its main
                // table, so they sit in their own block.
                theme::card(ui, |ui| {
                    theme::section_header(ui, "Caches");
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                        "{} file(s), {} in total - they keep work the app already did, so a \
                         re-encode skips it; nothing is ever deleted automatically",
                        essencoder_core::caches::total_files(&stats),
                        essencoder_core::caches::human_size(total)
                    ))
                            .weak(),
                        )
                        .wrap(),
                    );
                    if essencoder_core::caches::over_limit(total) {
                        ui.colored_label(
                            theme::warning(),
                            format!(
                        "the caches now hold {} (the friendly limit is 1 GB) - clearing one \
                         below only means that work is redone once",
                        essencoder_core::caches::human_size(total)
                    ),
                        );
                    }
                    // One block per known cache (the list comes from `CacheKind::ALL`,
                    // so a new cache appears here without touching this file again).
                    // Never a `with_layout` here: it claims the whole remaining area
                    // and pushed the next caches below the window's bottom edge. A
                    // plain title row (short text + its button, never overflowing)
                    // with the long description alone on the next line, wrapping.
                    for (i, stat) in stats.iter().enumerate() {
                        let dir = stat.kind.dir(&data_dir);
                        if i > 0 {
                            ui.add_space(8.0);
                        }
                        ui.horizontal(|ui| {
                            ui.label(theme::strong(stat.kind.label()));
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} file(s), {}",
                                    stat.files,
                                    essencoder_core::caches::human_size(stat.bytes)
                                ))
                                .weak(),
                            );
                            if stat.files > 0 {
                                // Two clicks to delete (the Profiles page's arm
                                // pattern): one cache = tens of minutes of
                                // analysis, a stray click must not erase it.
                                if self.cache_clear_armed == Some(stat.kind) {
                                    if ui
                                        .add(egui::Button::new(
                                            egui::RichText::new("Confirm clear")
                                                .color(theme::danger()),
                                        ))
                                        .on_hover_text("delete these files now")
                                        .clicked()
                                    {
                                        self.cache_clear_armed = None;
                                        self.do_clear_cache(stat.kind, &dir);
                                    }
                                    if ui.small_button("Keep").clicked() {
                                        self.cache_clear_armed = None;
                                    }
                                } else if ui
                                    .small_button("Clear")
                                    .on_hover_text(format!(
                                        "{}: {} (asks once more)",
                                        stat.kind.label(),
                                        stat.kind.clear_hover()
                                    ))
                                    .clicked()
                                {
                                    self.cache_clear_armed = Some(stat.kind);
                                }
                            } else {
                                ui.label(egui::RichText::new("empty").weak().italics());
                            }
                        });
                        ui.add(
                            egui::Label::new(egui::RichText::new(stat.kind.description()).weak())
                                .wrap(),
                        );
                    }
                });

                // The log is content the user reads, not controls they press: it gets
                // the deepest surface, the same level as a text field.
                theme::text_surface(ui, |ui| {
                    theme::section_header(ui, "Log");
                    egui::ScrollArea::vertical()
                        .id_salt("log_area")
                        .stick_to_bottom(true)
                        .max_height(160.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in &self.log {
                                let error = line.contains("ERROR");
                                ui.monospace(egui::RichText::new(line).color(if error {
                                    theme::danger()
                                } else {
                                    theme::log_text()
                                }));
                            }
                        });
                });
            });
    }

    /// Delete one cache (the second click of the arm pattern just above).
    /// Each cache module owns its removal - and the wording of what one of
    /// its entries actually is.
    fn do_clear_cache(&mut self, kind: essencoder_core::caches::CacheKind, dir: &std::path::Path) {
        let cleared = match kind {
            essencoder_core::caches::CacheKind::Metadata => {
                essencoder_core::hdrcache::clear(dir).map(|n| format!("{n} extraction(s) removed"))
            }
            essencoder_core::caches::CacheKind::Grain => essencoder_core::graincache::clear(dir)
                .map(|n| format!("{n} table(s)/scene list(s) removed")),
            essencoder_core::caches::CacheKind::Boost => {
                essencoder_core::boostcache::clear(dir).map(|n| format!("{n} analysis(es) removed"))
            }
            // Auto FFT3D fittings (the Denoise page probe).
            essencoder_core::caches::CacheKind::AutoFit => {
                essencoder_core::autofitcache::clear(dir).map(|n| format!("{n} probe(s) removed"))
            }
            // Re-encoded Opus tracks (the Audio page encode).
            essencoder_core::caches::CacheKind::Opus => {
                essencoder_core::opuscache::clear(dir).map(|n| format!("{n} track(s) removed"))
            }
            essencoder_core::caches::CacheKind::Index => {
                essencoder_core::filters::clear_index_cache(dir)
                    .map(|n| format!("{n} index(es) removed"))
            }
        };
        match cleared {
            Ok(detail) => self.push_log(format!("{} cleared ({})", kind.label(), detail)),
            Err(err) => self.push_log(format!("ERROR clearing the {}: {err}", kind.label())),
        }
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
