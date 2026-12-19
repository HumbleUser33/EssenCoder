//! AV1 page: codec-wide settings - speed, tune, container and rate control,
//! plus an escape hatch for the encoder options the app does not expose.

use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui;
use essencoder_core::encode::{
    custom_args_problem, parse_custom_args, Container, RateControl, Speed, Tune,
};

use super::EssenCoderApp;
use crate::theme;

/// Page-local feedback (the full-help viewer).
#[derive(Default)]
pub(super) struct Av1State {
    msg: Option<(String, bool)>,
}

/// CRF slider range, and the quarter-CRF step the encoder allows.
const CRF_MIN: f64 = 14.0;
const CRF_MAX: f64 = 50.0;
const CRF_STEP: f64 = 0.25;

/// Round a CRF to the nearest quarter step of the slider's range.
fn snap_crf(value: f64) -> f64 {
    let steps = ((value - CRF_MIN) / CRF_STEP).round();
    (CRF_MIN + steps * CRF_STEP).clamp(CRF_MIN, CRF_MAX)
}

/// The CRF slider, kept on the quarter grid with working arrow keys.
///
/// egui 0.38 rebuilt sliders and `step_by` alone no longer gives what it
/// used to: dragging jumps by half a CRF or more, and the arrow keys do
/// nothing because clicking a rail never gives it keyboard focus (only
/// the number beside it takes focus, for text editing). So the behaviour
/// is imposed here: every value the pointer moves gets snapped to the
/// quarter grid, a click hands the rail its focus, and on a frame where
/// the arrows were pressed the step goes to egui, which moves exactly
/// one `step_by` per press (`stepped_value` in its `slider_core`).
fn crf_slider(ui: &mut egui::Ui, crf: &mut f64) -> egui::Response {
    let arrow_frame = ui
        .input(|i| i.num_presses(egui::Key::ArrowLeft) + i.num_presses(egui::Key::ArrowRight) > 0);
    let mut slider = egui::Slider::new(crf, CRF_MIN..=CRF_MAX).show_value(true);
    if arrow_frame {
        slider = slider.step_by(CRF_STEP);
    }
    let response = ui.add(slider).on_hover_text(
        "Drag to set · or click the bar and use the ← → keys, one 0.25 step per press",
    );
    if response.is_pointer_button_down_on() {
        response.request_focus();
        *crf = snap_crf(*crf);
    }
    response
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
                        ui.label("Speed").on_hover_text(
                            "--speed (it overrides the numeric preset). \"slower\" is\n\
                                 this app's default - the trade-off its settings were tuned\n\
                                 with; the encoder's own default would be \"slow\".",
                        );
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
                                 encoder's default; the other targets shift internal\n\
                                 decisions toward that metric. Change only if you know\n\
                                 why.",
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

                        ui.label("Container").on_hover_text(
                            "MKV carries the audio and subtitle tracks (mkvmerge \
                                 assembles it). WebM is written by the encoder alone and \
                                 holds video only - no audio, no subtitles.",
                        );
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
                            self.encode.output = self
                                .encode
                                .settings
                                .container
                                .fit_path(Path::new(&self.encode.output))
                                .display()
                                .to_string();
                        }
                        ui.end_row();

                        ui.label("Rate control").on_hover_text(
                            "CRF (the default) keeps every scene at the QUALITY you pick and \
                             lets the bitrate move. VBR aims at an average BITRATE over the \
                             file, CBR holds it every second (streaming). Auto-Boost only \
                             works with CRF.",
                        );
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
                                ui.label("CRF (0.25 steps)").on_hover_text(
                                    "How much the encoder spends for quality: higher = smaller \
                                     file, weaker detail. 28 fits most films; the film's hard \
                                     scenes may still want more - that is what Auto-Boost \
                                     adjusts per scene.",
                                );
                                crf_slider(ui, &mut self.encode.settings.crf);
                                ui.end_row();
                                ui.label("Max bitrate cap (--mbr)").on_hover_text(
                                    "Optional ceiling in CRF mode (the Essential fork's --mbr): \
                                     a busy scene that wants more bits than this is cut back. \
                                     Off by default - let quality decide the size.",
                                );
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
                                ui.label("Target bitrate").on_hover_text(
                                    "The rate the encoder aims at: VBR averages it over the \
                                     whole file, CBR holds it every second.",
                                );
                                ui.add(
                                    egui::DragValue::new(&mut self.encode.settings.target_bitrate)
                                        .range(100..=100_000)
                                        .speed(50)
                                        .suffix(" kb/s"),
                                );
                                ui.end_row();
                                if self.encode.settings.rate_control == RateControl::Vbr {
                                    ui.label("Two-pass").on_hover_text(
                                        "Runs the movie twice in one call (--passes 2): the \
                                         first pass only measures, the second places the bits \
                                         with knowledge of the whole film. The target is met \
                                         more exactly; costs roughly double the time.",
                                    );
                                    ui.checkbox(&mut self.encode.settings.two_pass, "")
                                        .on_hover_text(
                                            "the encoder's own two-pass: about double the \
                                             encode time, a bitrate closer to the target",
                                        );
                                    ui.end_row();
                                }
                            }
                        }
                    });

                if !self.encode.settings.zones.is_empty() {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(theme::title("Zones"));
                        ui.label(format!(
                            "{} zones - applied to the final encode",
                            self.encode.settings.zones.len()
                        ));
                    });
                }

                // ---- custom encoder options ----------------------------------
                ui.add_space(8.0);
                ui.separator();
                let parsed = parse_custom_args(&self.encode.settings.custom_args);
                ui.horizontal(|ui| {
                    ui.label(theme::title("Custom encoder options"));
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
                            "The app's own defaults are its tuned trade-off (see the Speed \
                             hover) - only add something here when you know why. What you \
                             type is passed to the encoder last, and the encoder keeps the \
                             last value it sees, so a custom option overrides the app's own \
                             (for instance \"--crf 26\" here wins over the CRF slider).",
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
                    ui.colored_label(theme::danger(), problem);
                    ui.weak("Fix that line before encoding - the app refuses to start otherwise.");
                }
                if let Some((msg, is_err)) = &self.av1.msg {
                    let color = if *is_err {
                        theme::danger()
                    } else {
                        theme::ok()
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
    use super::{crf_slider, packaged_help_in, snap_crf, CRF_MAX, CRF_MIN, CRF_STEP};
    use eframe::egui;

    #[test]
    fn snap_crf_lands_on_the_quarter_grid() {
        assert_eq!(snap_crf(27.1), 27.0);
        assert_eq!(snap_crf(27.13), 27.25);
        assert_eq!(snap_crf(27.6), 27.5);
        assert_eq!(snap_crf(10.0), CRF_MIN);
        assert_eq!(snap_crf(60.0), CRF_MAX);
    }

    /// One egui frame with the real widget: the pointer may move to a
    /// position and/or press or release there, keys may be pressed.
    fn slider_frame(
        ctx: &egui::Context,
        crf: &mut f64,
        rect_out: &mut Option<egui::Rect>,
        move_to: Option<egui::Pos2>,
        button: Option<bool>,
        keys: &[egui::Key],
    ) {
        let mut events = Vec::new();
        if let Some(pos) = move_to {
            events.push(egui::Event::PointerMoved(pos));
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        for &key in keys {
            events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let response = crf_slider(ui, crf);
            *rect_out = Some(response.rect);
        });
        // There is no renderer here to upload the font texture - the test
        // only cares about the widget logic.
        output.textures_delta.clear();
    }

    fn on_quarter_grid(v: f64) -> bool {
        let q = (v - CRF_MIN) / CRF_STEP;
        (q - q.round()).abs() < 1e-9
    }

    #[test]
    fn dragging_the_rail_only_walks_quarter_steps() {
        let ctx = crate::theme::test_context();
        ctx.set_pixels_per_point(1.0);
        let mut crf = 30.0;
        let mut rect = None;
        slider_frame(&ctx, &mut crf, &mut rect, None, None, &[]);
        let slider_rect = rect.expect("the slider was drawn");
        let center = slider_rect.center();
        let mut x = center.x;
        // Press in the middle of the rail: the value jumps there, snapped.
        slider_frame(
            &ctx,
            &mut crf,
            &mut rect,
            Some(egui::pos2(x, center.y)),
            Some(true),
            &[],
        );
        assert!(on_quarter_grid(crf), "the click landed off-grid: {crf}");
        let base = crf;
        // Then drag right, one pixel per frame.
        let mut moved = 0.0f64;
        for _ in 0..60 {
            x += 1.0;
            // No button event: the press from the frame before is held.
            slider_frame(
                &ctx,
                &mut crf,
                &mut rect,
                Some(egui::pos2(x, center.y)),
                None,
                &[],
            );
            assert!(
                on_quarter_grid(crf),
                "the drag left the quarter grid at {crf}"
            );
            moved = moved.max(crf - base);
        }
        assert!(moved >= 1.0, "the drag barely moved the value ({moved})");
    }

    #[test]
    fn arrows_move_a_clicked_slider_by_exactly_a_quarter() {
        let ctx = crate::theme::test_context();
        ctx.set_pixels_per_point(1.0);
        let mut crf = 30.0;
        let mut rect = None;
        slider_frame(&ctx, &mut crf, &mut rect, None, None, &[]);
        let at = rect.expect("the slider was drawn").center();
        // Click (press + release in place) - that is what gives the rail
        // the focus egui's keyboard handling demands.
        slider_frame(&ctx, &mut crf, &mut rect, Some(at), Some(true), &[]);
        slider_frame(&ctx, &mut crf, &mut rect, Some(at), Some(false), &[]);
        let base = crf;
        slider_frame(
            &ctx,
            &mut crf,
            &mut rect,
            None,
            None,
            &[egui::Key::ArrowRight],
        );
        assert!(
            (crf - (base + 0.25)).abs() < 1e-9,
            "one press moved {crf} from {base}"
        );
        slider_frame(
            &ctx,
            &mut crf,
            &mut rect,
            None,
            None,
            &[egui::Key::ArrowRight],
        );
        assert!((crf - (base + 0.5)).abs() < 1e-9, "two presses gave {crf}");
        slider_frame(
            &ctx,
            &mut crf,
            &mut rect,
            None,
            None,
            &[egui::Key::ArrowLeft],
        );
        assert!(
            (crf - (base + 0.25)).abs() < 1e-9,
            "then one left gave {crf}"
        );
    }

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
