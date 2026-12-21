//! AV1 page: codec-wide settings - speed, tune, container and rate control,
//! plus an escape hatch for the encoder options the app does not expose.

use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui;
use essencoder_core::encode::{
    build_encode_args, build_encode_args_with_zones_cfg, color_code_label, color_code_short,
    color_meta, color_with_overrides, custom_args_filtered, custom_args_problem, dynamic_hdr_plan,
    hdr_meta, hdr_with_overrides, p5_color_stamp, parse_custom_args, resolve_custom_duplicates,
    use_fast_pass_preset, validated_content_light, validated_mastering_display,
    zones_need_config_file, Container, RateControl, Speed, Tune,
};

use super::page_paths::{dyn_meta_temp_path, mux_temp_path, vpy_path_for};
use super::EssenCoderApp;
use crate::theme;

/// Page-local feedback (the full-help viewer, the command-line preview).
#[derive(Default)]
pub(super) struct Av1State {
    msg: Option<(String, bool)>,
    /// The "Preview the command line" snapshot, taken at the click:
    /// (fast-pass line while Auto-Boost runs, final-encode line).
    pub(super) preview: Option<(Option<String>, String)>,
    /// What the snapshot cannot show and must say instead (TBD files,
    /// duplicate resolutions, the muxing line's absence).
    pub(super) preview_notes: Vec<String>,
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
                // Two columns: the codec settings the page always had on the
                // left, the HDR block beside them (the work reads them as
                // one picture - rate control and the color signalling are
                // the two halves of "how the movie comes out").
                ui.columns(2, |cols| {
                    egui::Grid::new("encoder_settings")
                        .num_columns(2)
                        .spacing([16.0, 6.0])
                        .show(&mut cols[0], |ui| {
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
                                    let mut value =
                                        self.encode.settings.max_bitrate.unwrap_or(20_000);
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
                                        egui::DragValue::new(
                                            &mut self.encode.settings.target_bitrate,
                                        )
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
                    self.hdr_card(&mut cols[1]);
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
                let mut want_preview = false;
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
                    let can_preview = !self.encode.running
                        && self.encode.source.is_some()
                        && !self.encode.output.trim().is_empty();
                    if ui
                        .add_enabled(can_preview, egui::Button::new("Preview the command line"))
                        .on_hover_text(
                            "Shows the encoder command lines these settings would produce, as a \
                             snapshot of this click. Nothing is started. Files the job writes \
                             on the fly (zones, extracted HDR metadata, the grain table) show \
                             as TBD; the exact lines of a real encode are in Commands run this \
                             job on the Encode page. Needs a source and an output file.",
                        )
                        .clicked()
                    {
                        want_preview = true;
                    }
                });
                if want_preview {
                    self.av1.preview = None;
                    self.av1.preview_notes.clear();
                    if let Some((fast, last, notes)) = self.command_preview_snapshot() {
                        self.av1.preview = Some((fast, last));
                        self.av1.preview_notes = notes;
                    } else {
                        self.av1
                            .preview_notes
                            .push("pick a source file and an output file first".to_string());
                    }
                }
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
                if let Some((fast, last)) = &mut self.av1.preview {
                    ui.add_space(8.0);
                    ui.label(theme::title("Command-line preview"));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "Indicative - a snapshot of these settings at the click, \
                                 nothing was started. The exact command lines of a real \
                                 encode (with the temp paths) are in the Commands run this \
                                 job card on the Encode page.",
                            )
                            .weak()
                            .small(),
                        )
                        .wrap(),
                    );
                    if let Some(f) = fast {
                        ui.weak("Fast pass (Auto-Boost analysis):");
                        // Selectable monospace text in the log's sunken box:
                        // the preview is read and copied, never edited.
                        theme::text_surface(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(f.as_str())
                                        .monospace()
                                        .color(theme::log_text()),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap)
                                .selectable(true),
                            );
                        });
                    }
                    ui.weak("Final encode:");
                    theme::text_surface(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(last.as_str())
                                    .monospace()
                                    .color(theme::log_text()),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap)
                            .selectable(true),
                        );
                    });
                    for note in &self.av1.preview_notes {
                        ui.add(egui::Label::new(egui::RichText::new(note).weak().small()).wrap());
                    }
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

    /// The HDR block (AV1 page, right column): what the encoder writes
    /// about the picture itself. Every row starts on **auto**, which sends
    /// exactly what was sent before this block existed - derived from the
    /// probe the Video page lists, and its name shows in the widget. A
    /// forced value reaches the encoder as chosen, on the piped *and* the
    /// direct path (measured accepted on both, AGENTS.md item 31). The
    /// worker merges these with the auto values through one core function
    /// (`encode::color_with_overrides` / `hdr_with_overrides`), previews
    /// included, so the command can never disagree with this block.
    fn hdr_card(&mut self, ui: &mut egui::Ui) {
        // Small values precomputed so the closure below does not hold a
        // borrow of `self.encode.info` while editing `self.encode.settings`.
        let auto = self
            .encode
            .info
            .as_ref()
            .map(essencoder_core::encode::color_meta);
        let auto_md = self
            .encode
            .info
            .as_ref()
            .and_then(|i| i.hdr.mastering)
            .map(|md| essencoder_core::encode::mastering_display_text(&md));
        let auto_cll = self.encode.info.as_ref().and_then(|i| {
            (i.hdr.max_cll > 0 || i.hdr.max_fall > 0)
                .then(|| format!("{},{}", i.hdr.max_cll, i.hdr.max_fall))
        });
        let dv_text = match self.encode.info.as_ref() {
            None => "no source read yet".to_string(),
            Some(i) if i.hdr.dovi_profile.is_some() => {
                format!("detected - profile {}", i.hdr.dovi_profile.unwrap_or(0))
            }
            Some(i) if i.hdr.dovi_rpu_present => "detected - RPU in the stream".to_string(),
            Some(_) => "not detected".to_string(),
        };
        let h10p_text = match self.encode.info.as_ref() {
            None => "no source read yet".to_string(),
            Some(i) if i.hdr.hdr10_plus => "detected".to_string(),
            Some(_) => "not detected".to_string(),
        };
        theme::card(ui, |ui| {
            ui.label(theme::title("HDR"));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(
                        "auto keeps today's behavior exactly, from the source's own metadata. \
                         A forced value is sent as chosen.",
                    )
                    .weak()
                    .small(),
                )
                .wrap(),
            );
            egui::Grid::new("hdr_settings")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Primaries").on_hover_text(
                        "--color-primaries: which color space the pixels live in (bt2020 is \
                         HDR, bt709 normal HD). auto = what the source declares, shown in the \
                         label; the encoder writes it into the bitstream.",
                    );
                    hdr_combo(
                        ui,
                        "hdr_primaries",
                        &mut self.encode.settings.hdr.primaries,
                        essencoder_core::encode::COLOR_PRIMARIES,
                        &auto
                            .and_then(|m| m.primaries)
                            .map(|c| color_code_short(essencoder_core::encode::COLOR_PRIMARIES, c))
                            .unwrap_or_else(|| "nothing found".to_string()),
                    );
                    ui.end_row();

                    ui.label("Transfer").on_hover_text(
                        "--transfer-characteristics: the brightness curve (smpte2084 = PQ, the \
                         HDR movie curve; hlg = broadcast HDR). auto = the source's.",
                    );
                    hdr_combo(
                        ui,
                        "hdr_transfer",
                        &mut self.encode.settings.hdr.transfer,
                        essencoder_core::encode::COLOR_TRANSFER,
                        &auto
                            .and_then(|m| m.transfer)
                            .map(|c| color_code_short(essencoder_core::encode::COLOR_TRANSFER, c))
                            .unwrap_or_else(|| "nothing found".to_string()),
                    );
                    ui.end_row();

                    ui.label("Matrix").on_hover_text(
                        "--matrix-coefficients: how RGB is derived from the stored luma and \
                         chroma. Dolby Vision profile 5 deliberately has none - its pixels are \
                         ICtCp, and declaring a YCbCr matrix would tint the picture (item 31).",
                    );
                    hdr_combo(
                        ui,
                        "hdr_matrix",
                        &mut self.encode.settings.hdr.matrix,
                        essencoder_core::encode::COLOR_MATRIX,
                        &auto
                            .and_then(|m| m.matrix)
                            .map(|c| color_code_short(essencoder_core::encode::COLOR_MATRIX, c))
                            .unwrap_or_else(|| "nothing found".to_string()),
                    );
                    ui.end_row();

                    ui.label("Range").on_hover_text(
                        "--color-range: studio (the movie range 16-235, what films carry) or \
                         full (0-255, PC content). auto = the source's.",
                    );
                    hdr_combo_pair(
                        ui,
                        "hdr_range",
                        &mut self.encode.settings.hdr.range,
                        essencoder_core::encode::COLOR_RANGE,
                        &auto
                            .and_then(|m| m.range)
                            .map(|r| pair_short(essencoder_core::encode::COLOR_RANGE, r))
                            .unwrap_or_else(|| "nothing found".to_string()),
                    );
                    ui.end_row();

                    ui.label("Chroma siting").on_hover_text(
                        "--chroma-sample-position: where the color samples sit between the \
                         luma pixels. auto sends NOTHING (the output then reads \"unspecified\" \
                         like every EssenCoder file so far; the Video page shows what the \
                         source declares). Set it only for a player that reads the flag \
                         strictly - the samples themselves do not move.",
                    );
                    hdr_combo_pair(
                        ui,
                        "hdr_chroma",
                        &mut self.encode.settings.hdr.chroma_sample,
                        essencoder_core::encode::CHROMA_SAMPLE,
                        "nothing sent",
                    );
                    ui.end_row();

                    ui.label("Mastering display").on_hover_text(
                        "--mastering-display: the HDR10 static block - the grading display's \
                         colors and brightness, what HDR10 players map the picture by. auto = \
                         the values probed from the source (grayed in the field); typing your \
                         own replaces them.",
                    );
                    text_row(
                        ui,
                        &mut self.encode.settings.hdr.mastering,
                        auto_md.as_deref().unwrap_or("none found in the source"),
                        validated_mastering_display,
                        "G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)",
                    );
                    ui.end_row();

                    ui.label("Content light").on_hover_text(
                        "--content-light: \"max_cll,max_fall\" - the brightest moment of the \
                         film, and the brightest one-second average (cd/m2), what tone-mapping \
                         TVs dial down by. auto = probed.",
                    );
                    text_row(
                        ui,
                        &mut self.encode.settings.hdr.content_light,
                        auto_cll.as_deref().unwrap_or("none found in the source"),
                        validated_content_light,
                        "max_cll,max_fall",
                    );
                    ui.end_row();

                    ui.label("Dolby Vision").on_hover_text(
                        "--dolby-vision-rpu: the per-frame DV metadata extracted from the \
                         source and re-embedded. The encoder always re-writes the RPU \
                         untouched (its own default mode - EssenCoder does not convert DV); \
                         a Dolby Vision-capable player applies the colors from it.",
                    );
                    ui.horizontal(|ui| {
                        ui.weak(&dv_text);
                        ui.checkbox(
                            &mut self.encode.settings.hdr.skip_dolby_vision,
                            "don't embed",
                        )
                        .on_hover_text(
                            "keep the layer out of the output: nothing is extracted, no \
                                 --dolby-vision-rpu is sent, and the MKV gets no Dolby Vision \
                                 record either (that one keys on the extracted file).",
                        );
                    });
                    ui.end_row();

                    ui.label("HDR10+").on_hover_text(
                        "--hdr10plus-json: the HDR10+ dynamic metadata (per-scene brightness), \
                         extracted from the source and re-embedded. It can coexist with \
                         Dolby Vision.",
                    );
                    ui.horizontal(|ui| {
                        ui.weak(&h10p_text);
                        ui.checkbox(&mut self.encode.settings.hdr.skip_hdr10plus, "don't embed")
                            .on_hover_text(
                                "keep it out: no extraction, no --hdr10plus-json. The HDR10 \
                                 static block is unaffected.",
                            );
                    });
                    ui.end_row();
                });
        });
    }

    /// The command lines the current settings would give the encoder, for
    /// the Preview button: `(fast pass while Auto-Boost runs it, final
    /// encode)` plus notes for everything a line cannot show. Mirrors the
    /// worker's assembly - same pipe decision, same HDR-block merge, same
    /// custom-options folding - and marks as `TBD` what only exists once
    /// the job runs (computed zones, extracted metadata, the grain table).
    /// Purely indicative: nothing here is fed to a spawn; the exact lines
    /// of a real job are announced through `WorkerEvent::JobCommand` into
    /// the "Commands run this job" card. `pub(super)`: the headless tests
    /// in `app.rs` pin the lines without simulating a click.
    pub(super) fn command_preview_snapshot(&self) -> Option<(Option<String>, String, Vec<String>)> {
        let source = self.encode.source.as_ref()?;
        if self.encode.output.trim().is_empty() {
            return None;
        }
        let s = &self.encode.settings;
        let info = self.encode.info.as_ref();
        let mut notes = Vec::new();
        // Same pipe decision as the worker (a crop of a raw input forces
        // the pipe too, `needs_pipe`).
        let filters = s.filters.needs_pipe(source);
        let input = if filters {
            "-".to_string()
        } else {
            source.display().to_string()
        };
        // The worker's color line-up: a profile-5 source takes the proven
        // P5 stamp on both paths, otherwise the probe feeds the piped
        // encode and a direct input reads the container itself.
        let p5 = info.is_some_and(|i| i.hdr.dovi_p5());
        let color = if p5 {
            Some(p5_color_stamp())
        } else if filters {
            info.map(color_meta)
        } else {
            None
        };
        let hdr = if filters { info.map(hdr_meta) } else { None };
        // The dynamic layers after the "don't embed" choices; their files
        // are written during the job, so the flags show as TBD.
        let hdr_info = info.map(|i| i.hdr.clone()).unwrap_or_default();
        let plan = dynamic_hdr_plan(&hdr_info, false).with_user_choices(&s.hdr);
        if hdr_info.dovi_rpu_present && hdr_info.dovi_profile.is_none() {
            notes.push(
                "Dolby Vision found without a readable profile: if the source turns out to be \
                 profile 5, the P5 color flags (bt2020 / PQ / full) replace the ones shown - \
                 that is decided when the metadata is extracted."
                    .to_string(),
            );
        }
        let color = color_with_overrides(color.as_ref(), &s.hdr);
        let hdr = hdr_with_overrides(hdr.as_ref(), &s.hdr);
        let final_out = Path::new(self.encode.output.trim());
        let encoder_out = if s.container == Container::Mkv {
            mux_temp_path(final_out)
        } else {
            final_out.to_path_buf()
        };
        let crop = if filters {
            None
        } else {
            info.and_then(|i| s.filters.crop.encoder_arg(i.width, i.height))
        };
        let zones_cfg = if zones_need_config_file(&s.zones) {
            Some(dyn_meta_temp_path(&encoder_out, "essencoder-zones.cfg"))
        } else {
            None
        };
        // Build without the custom options, then fold them in through the
        // core's duplicate resolution - the encoder keeps the last value it
        // sees (measured), and the preview shows that resolved instead of
        // one flag twice.
        let custom = custom_args_filtered(&s.custom_args);
        let mut base_settings = s.clone();
        base_settings.custom_args.clear();
        let mut args = build_encode_args_with_zones_cfg(
            &base_settings,
            Path::new(&input),
            &encoder_out,
            None,
            color.as_ref().filter(|c| !c.is_empty()),
            hdr.as_ref().filter(|h| !h.is_empty()),
            None,
            crop.as_deref(),
            zones_cfg.as_deref(),
        );
        // The values a job only produces at run time.
        let fft3d = s.filters.denoise.enabled;
        let boost_runs = s.boost.enabled && s.rate_control == RateControl::Crf;
        if boost_runs && s.zones.is_empty() {
            args.extend(["--zones".to_string(), "TBD".to_string()]);
            notes.push(
                "TBD --zones: Auto-Boost derives the per-scene list from its analysis when \
                 the job runs."
                    .to_string(),
            );
        }
        if s.grain.table_analysis_needed(fft3d) {
            args.extend(["--fgs-table".to_string(), "TBD".to_string()]);
            notes.push(
                "TBD --fgs-table: the grain analysis writes the filmgrn1 table when the job \
                 runs."
                    .to_string(),
            );
        }
        if plan.extract_rpu {
            args.extend(["--dolby-vision-rpu".to_string(), "TBD".to_string()]);
            notes.push(
                "TBD --dolby-vision-rpu: the Dolby Vision metadata is extracted from the \
                 source when the job runs."
                    .to_string(),
            );
        }
        if plan.extract_hdr10plus {
            args.extend(["--hdr10plus-json".to_string(), "TBD".to_string()]);
            notes.push(
                "TBD --hdr10plus-json: the HDR10+ metadata is extracted from the source when \
                 the job runs."
                    .to_string(),
            );
        }
        let (resolved, drops) = resolve_custom_duplicates(&args, &custom);
        for (flag, value) in drops {
            notes.push(if value.is_empty() {
                format!(
                    "your {flag} replaces the app's own use of it (the encoder keeps the \
                         last value)."
                )
            } else {
                format!(
                    "your {flag} replaces the app's {value} (the encoder keeps the last \
                         value)."
                )
            });
        }
        // The fast pass (Auto-Boost stage 1): the same filtered input, the
        // job's CRF, and its rate control replaced by `--preset` like the
        // authors' script - no zones, no grain, no dynamic metadata.
        let fast = boost_runs.then(|| {
            let mut fs = s.clone();
            fs.zones.clear();
            fs.two_pass = false;
            fs.grain = Default::default();
            let fastpass = super::boost_passes::temp_dir_for(final_out).join("fastpass.ivf");
            let base = use_fast_pass_preset(
                &build_encode_args(
                    &fs,
                    Path::new(&input),
                    &fastpass,
                    None,
                    color.as_ref().filter(|c| !c.is_empty()),
                    hdr.as_ref().filter(|h| !h.is_empty()),
                    None,
                    crop.as_deref(),
                ),
                s.boost.fast_preset_clamped(),
            );
            let (fast_resolved, _) = resolve_custom_duplicates(&base, &custom);
            fast_resolved.join(" ")
        });
        if boost_runs && s.boost.fastpass_parallel && filters {
            notes.push(
                "The fast pass with parallel segments runs the same options over several \
                 split ranges at once - one line shown."
                    .to_string(),
            );
        }
        if s.container == Container::Mkv {
            notes.push(
                "The mkvmerge assembly (audio, subtitles, chapters) is not shown here - the \
                 Encode page lists it."
                    .to_string(),
            );
        }
        // Piped encodes read the filtered stream from vspipe.
        let prefix = if filters {
            let vpy = vpy_path_for(final_out);
            format!(
                "vspipe -c y4m {} -  |  ",
                vpy.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            )
        } else {
            String::new()
        };
        Some((
            fast.map(|f| format!("{prefix}{f}")),
            format!("{prefix}{}", resolved.join(" ")),
            notes,
        ))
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

/// A combo over one of the encoder's `--color-help` code tables, with an
/// auto state. `auto (bt2020)` shows the value auto really would use -
/// the label itself answers "what will be sent", the Muxing page's idiom.
fn hdr_combo(
    ui: &mut egui::Ui,
    id: &'static str,
    value: &mut Option<u8>,
    table: &[(u8, &str, &str)],
    auto_name: &str,
) {
    let cur = match value {
        Some(v) => color_code_label(table, *v),
        None => format!("auto ({auto_name})"),
    };
    egui::ComboBox::from_id_salt(id)
        // Fixed width so every row's widget starts at the same x and the
        // card holds its shape (the Muxing combos' reason).
        .width(230.0)
        .selected_text(egui::RichText::new(cur).weak())
        .show_ui(ui, |ui| {
            ui.selectable_value(
                value,
                None,
                format!("auto ({auto_name}) - the source's own value"),
            );
            for (code, _, _) in table {
                ui.selectable_value(value, Some(*code), color_code_label(table, *code));
            }
        });
}

/// The same for a short two-value table (`COLOR_RANGE`, `CHROMA_SAMPLE`).
fn hdr_combo_pair(
    ui: &mut egui::Ui,
    id: &'static str,
    value: &mut Option<u8>,
    table: &[(u8, &str)],
    auto_name: &str,
) {
    let cur = match value {
        Some(v) => pair_name(table, *v),
        None => format!("auto ({auto_name})"),
    };
    egui::ComboBox::from_id_salt(id)
        .width(230.0)
        .selected_text(egui::RichText::new(cur).weak())
        .show_ui(ui, |ui| {
            ui.selectable_value(
                value,
                None,
                format!("auto ({auto_name}) - the source's own value"),
            );
            for (code, label) in table {
                ui.selectable_value(value, Some(*code), (*label).to_string());
            }
        });
}

/// A code's label in the two-value tables; an unknown stored code shows as
/// its number rather than vanishing.
fn pair_name(table: &[(u8, &str)], code: u8) -> String {
    table
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, l)| (*l).to_string())
        .unwrap_or_else(|| code.to_string())
}

/// The short form for an auto label: the table label up to its
/// explanation - "studio (limited, ...)" becomes "studio".
fn pair_short(table: &[(u8, &str)], code: u8) -> String {
    let name = pair_name(table, code);
    name.split(" (").next().unwrap_or(&name).to_string()
}

/// A mastering-display / content-light row: the editable text, the auto
/// value grayed inside the field as its hint, and a red note while the
/// typed text is not in the encoder's form. A bad note never means a bad
/// send: `hdr_with_overrides` refuses the text (the worker logs the
/// fallback too), so an invalid value can only ever be "still auto".
fn text_row(
    ui: &mut egui::Ui,
    value: &mut Option<String>,
    auto_hint: &str,
    validate: fn(&str) -> Option<&str>,
    wanted: &str,
) {
    let mut text = value.clone().unwrap_or_default();
    ui.horizontal(|ui| {
        ui.add_sized(
            [(ui.available_width() - 58.0).max(120.0), 20.0],
            egui::TextEdit::singleline(&mut text).hint_text(auto_hint),
        );
        if ui
            .button("auto")
            .on_hover_text("drop the typed text - auto (the source's value) again")
            .clicked()
        {
            text.clear();
        }
    });
    let trimmed = text.trim().to_string();
    *value = (!trimmed.is_empty()).then_some(trimmed.clone());
    if !trimmed.is_empty() && validate(&trimmed).is_none() {
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "wrong form - the source's value will be kept. The form is {wanted}",
                ))
                .color(theme::danger())
                .small(),
            )
            .wrap(),
        );
    }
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
