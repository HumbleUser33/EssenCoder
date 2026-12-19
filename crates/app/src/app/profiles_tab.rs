//! Profiles page: save the whole current setup (Crop / Denoise / Resize /
//! AV1 / Grain / Auto-Boost) under a name, load it back later, delete it.
//! Files live in `data/profiles/<name>.json` (portable).

use eframe::egui;
use essencoder_core::profiles;

use super::EssenCoderApp;
use crate::theme;

/// Page-local state (the name being typed, the confirmations awaiting a
/// second click).
#[derive(Default)]
pub(super) struct ProfilesState {
    name: String,
    /// Profile whose [Delete] was clicked once and needs a second click.
    pending_delete: Option<String>,
    /// "Reset all settings" awaiting its confirm click.
    pending_reset: bool,
    /// Last outcome to show under the buttons `(text, is_error)`.
    msg: Option<(String, bool)>,
}

/// `data/profiles` - next to the executable, so the app stays portable.
fn profiles_dir() -> std::path::PathBuf {
    essencoder_tools::paths::data_dir().join("profiles")
}

impl EssenCoderApp {
    pub(super) fn profiles_tab(&mut self, ui: &mut egui::Ui) {
        let dir = profiles_dir();

        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_save = false;
        let mut want_load: Option<String> = None;
        let mut want_delete: Option<String> = None;
        let mut want_reset = false;

        egui::ScrollArea::vertical()
            .id_salt("profiles_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(
                    "A profile stores the settings of the Audio, Subtitles, Crop, Denoise, \
                     Resize, AV1, Grain, Auto-Boost and Muxing pages - audio choices included, \
                     so a shared profile also changes which tracks another movie's file keeps. \
                     It never stores the source file, the output name, or the Auto-Boost zones \
                     of a given video.",
                );
                ui.add_space(6.0);

                // ---- save ------------------------------------------------------
                ui.horizontal(|ui| {
                    ui.label(theme::title("Save the current setup as"));
                    ui.add_sized(
                        [220.0, 0.0],
                        egui::TextEdit::singleline(&mut self.profiles.name)
                            .hint_text("profile name"),
                    );
                    if ui
                        // The one action of this page (the name is validated
                        // on click, an empty one is refused with a message).
                        .add(theme::primary_button(
                            format!("{} Save", theme::icon::FLOPPY_DISK),
                            true,
                        ))
                        .on_hover_text(
                            "Writes data/profiles/<name>.json (replaces an existing one)",
                        )
                        .clicked()
                    {
                        want_save = true;
                    }
                });

                // ---- list ------------------------------------------------------
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(theme::title("Saved profiles"));
                    ui.weak(format!(
                        "{}",
                        profiles::list_profiles(&dir).map_or(0, |v| v.len())
                    ));
                });

                let entries = match profiles::list_profiles(&dir) {
                    Ok(entries) => entries,
                    Err(why) => {
                        ui.colored_label(
                            theme::danger(),
                            format!("could not read {}: {why}", dir.display()),
                        );
                        Vec::new()
                    }
                };
                if entries.is_empty() {
                    ui.weak("No profile yet - set your settings, then Save above.");
                }
                for (name, summary) in entries {
                    theme::card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(theme::strong(name.clone()));
                                ui.weak(egui::RichText::new(&summary).small());
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let confirming = self.profiles.pending_delete.as_deref()
                                        == Some(name.as_str());
                                    if confirming {
                                        if ui
                                            .add(egui::Button::new(
                                                egui::RichText::new("Confirm delete")
                                                    .color(theme::danger()),
                                            ))
                                            .clicked()
                                        {
                                            want_delete = Some(name.clone());
                                        }
                                        if ui.button("Keep").clicked() {
                                            self.profiles.pending_delete = None;
                                        }
                                    } else {
                                        if ui.button("Delete").clicked() {
                                            want_delete = Some(name.clone());
                                        }
                                        if ui
                                        .add(egui::Button::new(
                                            egui::RichText::new("Load").strong(),
                                        ))
                                        .on_hover_text(
                                            "Applies every setting of this profile now (the zones \
                                             of the current video are cleared)",
                                        )
                                        .clicked()
                                    {
                                        want_load = Some(name.clone());
                                    }
                                    }
                                },
                            );
                        });
                    });
                }

                // ---- defaults --------------------------------------------------
                ui.add_space(12.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Back to the application defaults");
                    if self.profiles.pending_reset {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("Confirm reset").color(theme::danger()),
                            ))
                            .clicked()
                        {
                            want_reset = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.profiles.pending_reset = false;
                        }
                    } else if ui
                        .button("Reset all settings")
                        .on_hover_text(
                            "Restores the shipped defaults on every settings page: container, \
                             CRF, speed, filters, audio, subtitles, muxing, grain and \
                             Auto-Boost. The source file and the output name are kept.",
                        )
                        .clicked()
                    {
                        self.profiles.pending_reset = true;
                    }
                });

                if let Some((msg, is_err)) = &self.profiles.msg {
                    let color = if *is_err {
                        theme::danger()
                    } else {
                        theme::ok()
                    };
                    ui.colored_label(color, msg);
                }
                ui.weak(egui::RichText::new(format!("files: {}", dir.display())).small());
            });

        // ---- execute deferred actions ---------------------------------------
        if want_save {
            let name = self.profiles.name.trim().to_string();
            match profiles::save_profile(&dir, &name, &self.encode.settings) {
                Ok(path) => {
                    self.push_log(format!("profile saved: {}", path.display()));
                    self.profiles.msg = Some((format!("saved '{name}'"), false));
                }
                Err(why) => {
                    self.push_log(format!("profile save failed: {why}"));
                    self.profiles.msg = Some((format!("save failed: {why}"), true));
                }
            }
        }
        if let Some(name) = want_load {
            match profiles::load_profile(&dir, &name) {
                Ok(profile) => {
                    let mut settings = profile.settings;
                    // Zones come from one video's analysis: never keep them
                    // from a profile (save_profile already dropped them).
                    settings.zones.clear();
                    self.encode.settings = settings;
                    // A profile can change the container: the output field
                    // must follow it, or an MKV profile would write a WebM
                    // file under the stale name.
                    self.encode.output = self
                        .encode
                        .settings
                        .container
                        .fit_path(std::path::Path::new(&self.encode.output))
                        .display()
                        .to_string();
                    self.encode.done_msg = None;
                    self.profiles.name = name.clone();
                    self.push_log(format!("profile loaded: {name}"));
                    self.profiles.msg = Some((format!("loaded '{name}'"), false));
                }
                Err(why) => {
                    self.push_log(format!("profile load failed: {why}"));
                    self.profiles.msg = Some((format!("load failed: {why}"), true));
                }
            }
        }
        if let Some(name) = want_delete {
            // One click arms the confirmation, a second one on the same row
            // really removes the file (no dialog, the row itself asks).
            if self.profiles.pending_delete.as_deref() == Some(name.as_str()) {
                match profiles::delete_profile(&dir, &name) {
                    Ok(()) => {
                        self.push_log(format!("profile deleted: {name}"));
                        self.profiles.msg = Some((format!("deleted '{name}'"), false));
                    }
                    Err(why) => {
                        self.push_log(format!("profile delete failed: {why}"));
                        self.profiles.msg = Some((format!("delete failed: {why}"), true));
                    }
                }
                self.profiles.pending_delete = None;
            } else {
                self.profiles.pending_delete = Some(name);
            }
        }
        if want_reset {
            self.encode.settings = Default::default();
            self.profiles.pending_reset = false;
            self.profiles.name.clear();
            self.push_log("settings reset to defaults");
            self.profiles.msg = Some(("settings reset to defaults".to_string(), false));
        }
    }
}
