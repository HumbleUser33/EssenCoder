//! AV1 page: codec-wide settings - speed, tune, container and rate control,
//! plus an escape hatch for the encoder options the app does not expose.

use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui;
use essencoder_core::encode::{
    custom_args_problem, parse_custom_args, Container, RateControl, Speed, Tune,
};

use super::EssenCoderApp;

/// Page-local feedback (the full-help viewer).
#[derive(Default)]
pub(super) struct Av1State {
    msg: Option<(String, bool)>,
}

impl EssenCoderApp {
    pub(super) fn av1_tab(&mut self, ui: &mut egui::Ui) {
        let mut want_help = false;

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

                // ---- custom encoder options ----------------------------------
                ui.add_space(8.0);
                ui.separator();
                let parsed = parse_custom_args(&self.encode.settings.custom_args);
                ui.horizontal(|ui| {
                    ui.strong("Custom encoder options");
                    if parsed.is_empty() {
                        ui.weak("none");
                    } else {
                        ui.weak(format!("{} argument(s)", parsed.len()));
                    }
                    if ui
                        .button("Open the full encoder help")
                        .on_hover_text(
                            "Runs the installed SvtAv1EncApp with --full-help, saves the text \
                             next to the app and opens it in Notepad - so the options you read \
                             are exactly the ones of the encoder you encode with.",
                        )
                        .clicked()
                    {
                        want_help = true;
                    }
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "Everything the app sets for you is what the Essential author \
                             recommends - only add something here when you know why. What you \
                             type is passed to the encoder last, and the encoder keeps the last \
                             value it sees, so a custom option overrides the app's own (for \
                             instance \"--crf 26\" here wins over the CRF slider).",
                        )
                        .weak()
                        .small(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_sized(
                    [ui.available_width().max(300.0), 46.0],
                    egui::TextEdit::multiline(&mut self.encode.settings.custom_args)
                        .hint_text("--hierarchical-tier 2  --enable-overlays 0"),
                );
                if let Some(problem) = custom_args_problem(&parsed) {
                    ui.colored_label(egui::Color32::from_rgb(235, 120, 100), problem);
                    ui.weak("Fix that line before encoding - the app refuses to start otherwise.");
                }
                if let Some((msg, is_err)) = &self.av1.msg {
                    let color = if *is_err {
                        egui::Color32::from_rgb(235, 120, 100)
                    } else {
                        egui::Color32::from_rgb(120, 200, 120)
                    };
                    ui.colored_label(color, msg);
                }
            });

        if want_help {
            self.open_encoder_help();
        }
    }

    /// Asks the installed encoder for its own `--full-help`, writes it under
    /// `data/` and opens it in Notepad. Generated rather than shipped as a
    /// file so the text always matches the installed encoder build - and
    /// always relative to the executable, which is what makes it portable.
    /// Without an encoder, falls back to the reference text that ships in
    /// `docs/` of the portable package.
    fn open_encoder_help(&mut self) {
        let encoder = essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "svt-av1",
            "",
        );
        let Some(encoder) = encoder else {
            match shipped_help() {
                Some(path) => {
                    let shown = path.display().to_string();
                    self.av1.msg = match Command::new("notepad.exe").arg(&path).spawn() {
                        Ok(_) => Some((format!("packaged help opened - {shown}"), false)),
                        Err(why) => Some((format!("could not open Notepad: {why}"), true)),
                    };
                }
                None => {
                    self.av1.msg = Some((
                        "SvtAv1EncApp.exe not found - install the encoder on the Tools page \
                         to read its exact option list"
                            .to_string(),
                        true,
                    ));
                }
            }
            return;
        };
        match essencoder_runner::run_capture(Command::new(&encoder).arg("--full-help")) {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                let path = essencoder_tools::paths::data_dir().join("encoder-full-help.txt");
                let help = match std::fs::create_dir_all(essencoder_tools::paths::data_dir())
                    .and_then(|()| std::fs::write(&path, &text))
                {
                    Ok(()) => Ok(path),
                    Err(why) => Err(format!("writing the help file: {why}")),
                };
                match help {
                    Ok(path) => {
                        let shown = path.display().to_string();
                        self.av1.msg = match Command::new("notepad.exe").arg(&path).spawn() {
                            Ok(_) => Some((format!("full help opened - {shown}"), false)),
                            Err(why) => Some((format!("could not open Notepad: {why}"), true)),
                        };
                        self.push_log(format!("encoder full help written to {shown}"));
                    }
                    Err(why) => {
                        self.av1.msg = Some((why.clone(), true));
                        self.push_log(format!("ERROR: {why}"));
                    }
                }
            }
            Err(why) => {
                let msg = format!("running --full-help failed: {why}");
                self.av1.msg = Some((msg.clone(), true));
                self.push_log(format!("ERROR: {msg}"));
            }
        }
    }
}

/// The packaged option list, in `docs/` next to the executable.
fn shipped_help() -> Option<PathBuf> {
    packaged_help_in(&essencoder_tools::paths::app_dir().join("docs"))
}

/// Newest `SvtAv1EncApp-full-help-*.txt` of a folder, `None` when absent.
fn packaged_help_in(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            name.starts_with("SvtAv1EncApp-full-help-") && name.ends_with(".txt")
        })
        .collect();
    found.sort();
    found.pop()
}

#[cfg(test)]
mod tests {
    use super::packaged_help_in;

    #[test]
    fn packaged_help_is_the_newest_text_of_the_docs_folder() {
        let dir = std::env::temp_dir().join(format!(
            "essencoder-help-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(packaged_help_in(&dir.join("nope")), None);
        std::fs::write(dir.join("SvtAv1EncApp-full-help-v4.3.0.txt"), "old").unwrap();
        std::fs::write(dir.join("SvtAv1EncApp-full-help-v4.3.1-fast.txt"), "new").unwrap();
        // Anything else in the folder is ignored.
        std::fs::write(dir.join("film-grain-findings.md"), "notes").unwrap();
        let got = packaged_help_in(&dir).unwrap();
        assert!(
            got.file_name().unwrap() == "SvtAv1EncApp-full-help-v4.3.1-fast.txt",
            "{got:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
