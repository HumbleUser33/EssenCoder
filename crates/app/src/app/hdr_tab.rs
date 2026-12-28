//! The HDR page: what the encoder writes about the picture itself, and
//! which dynamic metadata layers to embed.
//!
//! Every row starts on **auto**, which sends exactly what was sent before
//! this page existed - derived from the probe the Video page lists, and its
//! name shows in the widget. A forced value reaches the encoder as chosen,
//! on the piped *and* the direct path (measured accepted on both, AGENTS.md
//! item 31). The worker merges these with the auto values through one core
//! function (`encode::color_with_overrides` / `hdr_with_overrides`),
//! previews included, so the command can never disagree with this page.

use crate::app::EssenCoderApp;
use crate::theme;
use eframe::egui;
use essencoder_core::encode::{
    color_code_label, color_code_short, validated_content_light, validated_mastering_display,
    CHROMA_SAMPLE, COLOR_MATRIX, COLOR_PRIMARIES, COLOR_RANGE, COLOR_TRANSFER,
};

impl EssenCoderApp {
    pub(super) fn hdr_tab(&mut self, ui: &mut egui::Ui) {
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
        // The standalone "Extract HDR metadata" pass: its slot (only shown
        // for the current source), and whether a dynamic layer exists to
        // extract at all (the button's enable state).
        let ctx = ui.ctx().clone();
        let source = self.encode.source.clone();
        let hdr_view = super::hdr_extract_pass::active_slot()
            .as_ref()
            .filter(|s| source.as_ref().is_some_and(|src| s.source() == src))
            .map(|s| s.view());
        let hdr_running = hdr_view.as_ref().is_some_and(|(r, _, _)| *r);
        let hdr_result = hdr_view.as_ref().and_then(|(_, res, _)| res.clone());
        let hdr_lines = hdr_view.map(|(_, _, l)| l).unwrap_or_default();
        let plan = self
            .encode
            .info
            .as_ref()
            .map(|i| essencoder_core::encode::dynamic_hdr_plan(&i.hdr, false));
        let has_dynamic = plan
            .as_ref()
            .is_some_and(|p| p.extract_rpu || p.extract_hdr10plus);
        let mut want_extract = false;
        let mut want_cancel = false;
        // A "use my file" box whose path is not a readable file: shown
        // red under the field, and the worker logs the same fallback it
        // takes (so the page and the log never disagree).

        egui::ScrollArea::vertical()
            .id_salt("hdr_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(theme::title(
                    "HDR signalling - what the file says about the picture",
                ));
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "auto keeps today's behavior exactly, from the source's own \
                             metadata (the Video page lists what was read). A forced value is \
                             sent as chosen. Dynamic layers (Dolby Vision, HDR10+) are always \
                             embedded when the source carries them; \"use my file\" replaces \
                             the source's metadata with a file you provide.",
                        )
                        .weak()
                        .small(),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);

                theme::card(ui, |ui| {
                    ui.label(theme::title("Color"));
                    egui::Grid::new("hdr_color")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Primaries").on_hover_text(
                                "--color-primaries: which color space the pixels live in \
                                 (bt2020 is HDR, bt709 normal HD). auto = what the source \
                                 declares, shown in the label; the encoder writes it into the \
                                 bitstream.",
                            );
                            hdr_combo(
                                ui,
                                "hdr_primaries",
                                &mut self.encode.settings.hdr.primaries,
                                COLOR_PRIMARIES,
                                &auto
                                    .and_then(|m| m.primaries)
                                    .map(|c| color_code_short(COLOR_PRIMARIES, c))
                                    .unwrap_or_else(|| "nothing found".to_string()),
                            );
                            ui.end_row();

                            ui.label("Transfer").on_hover_text(
                                "--transfer-characteristics: the brightness curve (smpte2084 = \
                                 PQ, the HDR movie curve; hlg = broadcast HDR). auto = the \
                                 source's.",
                            );
                            hdr_combo(
                                ui,
                                "hdr_transfer",
                                &mut self.encode.settings.hdr.transfer,
                                COLOR_TRANSFER,
                                &auto
                                    .and_then(|m| m.transfer)
                                    .map(|c| color_code_short(COLOR_TRANSFER, c))
                                    .unwrap_or_else(|| "nothing found".to_string()),
                            );
                            ui.end_row();

                            ui.label("Matrix").on_hover_text(
                                "--matrix-coefficients: how RGB is derived from the stored luma \
                                 and chroma. Dolby Vision profile 5 deliberately has none - its \
                                 pixels are ICtCp, and declaring a YCbCr matrix would tint the \
                                 picture (item 31).",
                            );
                            hdr_combo(
                                ui,
                                "hdr_matrix",
                                &mut self.encode.settings.hdr.matrix,
                                COLOR_MATRIX,
                                &auto
                                    .and_then(|m| m.matrix)
                                    .map(|c| color_code_short(COLOR_MATRIX, c))
                                    .unwrap_or_else(|| "nothing found".to_string()),
                            );
                            ui.end_row();

                            ui.label("Range").on_hover_text(
                                "--color-range: studio (the movie range 16-235, what films \
                                 carry) or full (0-255, PC content). auto = the source's.",
                            );
                            hdr_combo_pair(
                                ui,
                                "hdr_range",
                                &mut self.encode.settings.hdr.range,
                                COLOR_RANGE,
                                &auto
                                    .and_then(|m| m.range)
                                    .map(|r| pair_short(COLOR_RANGE, r))
                                    .unwrap_or_else(|| "nothing found".to_string()),
                                "the source's own value",
                            );
                            ui.end_row();

                            ui.label("Chroma siting").on_hover_text(
                                "--chroma-sample-position: where the color samples sit between \
                                 the luma pixels. auto sends NOTHING, which IS the encoder's \
                                 own default 'unknown' (the output then reads \"unspecified\" \
                                 like every EssenCoder file so far; the Video page shows what \
                                 the source declares). Set it only for a player that reads the \
                                 flag strictly - the samples themselves do not move.",
                            );
                            hdr_combo_pair(
                                ui,
                                "hdr_chroma",
                                &mut self.encode.settings.hdr.chroma_sample,
                                CHROMA_SAMPLE,
                                "unknown - encoder default",
                                "nothing is sent, which is the encoder's own default",
                            );
                            ui.end_row();
                        });
                });

                ui.add_space(8.0);
                theme::card(ui, |ui| {
                    ui.label(theme::title("HDR10 static metadata"));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "the two blocks an HDR10 player maps the picture by. The gray \
                                 text inside each field is what the source carries - leaving \
                                 the field empty keeps it; typing replaces it, and the Copy \
                                 button puts the value that will be used (yours, or the \
                                 source's) on the clipboard. With filters on (the picture \
                                 through VapourSynth) the app sends these values; with no \
                                 filters the encoder reads them from the source itself, so the \
                                 file carries them either way.",
                            )
                            .weak()
                            .small(),
                        )
                        .wrap(),
                    );
                    // One column, the note UNDER its field: a two-column
                    // grid gave the warning no width at all and it ran past
                    // the window edge (field report, 2026-12-21).
                    let field_w = 560.0;
                    ui.label("Mastering display").on_hover_text(
                        "--mastering-display: the HDR10 static block - the grading display's \
                         colors and brightness, what HDR10 players map the picture by. The \
                         brightness pair is the \"mastering luminance\" the Video page lists. \
                         auto = the values probed from the source (grayed in the field).",
                    );
                    text_row(
                        ui,
                        field_w,
                        &mut self.encode.settings.hdr.mastering,
                        auto_md.as_deref(),
                        validated_mastering_display,
                        "G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)",
                    );
                    ui.add_space(4.0);
                    ui.label("Content light").on_hover_text(
                        "--content-light: \"max_cll,max_fall\" - the brightest frame of the \
                         film, and the brightest one-second average (cd/m2), what tone-mapping \
                         TVs dial down by. Different numbers from the mastering luminance: \
                         those describe the grading monitor, these the movie itself. A source \
                         that carries no content-light block honestly shows \"none found\".",
                    );
                    text_row(
                        ui,
                        field_w,
                        &mut self.encode.settings.hdr.content_light,
                        auto_cll.as_deref(),
                        validated_content_light,
                        "max_cll,max_fall",
                    );
                });

                ui.add_space(8.0);
                theme::card(ui, |ui| {
                    ui.label(theme::title("Dynamic metadata"));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "extracted from the source and re-embedded automatically. \
                                 \"Use my file\" sends YOUR file instead and reads nothing \
                                 from the movie (nothing is extracted, no cache is read).",
                            )
                            .weak()
                            .small(),
                        )
                        .wrap(),
                    );

                    ui.horizontal(|ui| {
                        ui.label("Dolby Vision").on_hover_text(
                            "--dolby-vision-rpu: the per-frame DV metadata. The encoder always \
                             re-writes the RPU untouched (its own default mode - EssenCoder does \
                             not convert DV); a Dolby Vision-capable player applies the colors \
                             from it.",
                        );
                        ui.weak(&dv_text);
                    });
                    custom_layer_row(
                        ui,
                        "hdr_custom_rpu",
                        "Use my RPU file",
                        &mut self.encode.settings.hdr.custom_rpu,
                        "your file goes to --dolby-vision-rpu INSTEAD of the source's layer. \
                         A crop is handled: the file goes through the same active-area check \
                         as the extracted one, and if it does not match the encoded geometry \
                         the layer is dropped rather than shipped misaligned. The RPU must be \
                         perfectly adapted to the source, frame by frame - an RPU from another \
                         movie or another master colors the film wrong.",
                    );

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("HDR10+").on_hover_text(
                            "--hdr10plus-json: the HDR10+ dynamic metadata (per-scene \
                             brightness). It can coexist with Dolby Vision.",
                        );
                        ui.weak(&h10p_text);
                    });
                    custom_layer_row(
                        ui,
                        "hdr_custom_hdr10plus",
                        "Use my JSON file",
                        &mut self.encode.settings.hdr.custom_hdr10plus_json,
                        "your file goes to --hdr10plus-json INSTEAD of the source's layer. \
                         HDR10+ is luminance-only, so a crop cannot misalign it. Like the DV \
                         one it must describe THIS movie - and note that the HDR10 static \
                         block above still comes from the source unless you type your own.",
                    );

                    // Standalone extraction: run the encoder's own extraction
                    // for this movie NOW (into the metadata cache), so the
                    // files are in hand and the next encode starts warm - no
                    // encode committed to. Cancellable; a missing tool or a
                    // failed layer only shows a line, never an error state.
                    ui.add_space(8.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if hdr_running {
                            // The tools print no frame counter and an MP4
                            // source first costs a full stream copy: the
                            // sweep shows the pass is alive (same idiom as
                            // the encode page's prep lanes).
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(90));
                            ui.add(
                                egui::ProgressBar::new(super::progress_ui::sweep_frac(ui))
                                    .text("extracting HDR metadata...")
                                    .fill(theme::lane_cool(false))
                                    .desired_width(240.0),
                            );
                            if ui
                                .button("Cancel")
                                .on_hover_text("stop the extraction (kills the running tool)")
                                .clicked()
                            {
                                want_cancel = true;
                            }
                        } else {
                            let hover = if has_dynamic {
                                "run dovi_tool / hdr10plus_tool on this movie now and keep the \
                                 result in the metadata cache - the next encode of this film \
                                 then skips the extraction. Same pipeline the encoder uses \
                                 (MP4 sources go through an ffmpeg bitstream copy first)."
                            } else if source.is_some() {
                                "no Dolby Vision or HDR10+ metadata was detected in this source"
                            } else {
                                "open a movie first"
                            };
                            let btn = ui
                                .add_enabled(
                                    has_dynamic && source.is_some(),
                                    egui::Button::new("Extract HDR metadata"),
                                )
                                .on_hover_text(hover);
                            if btn.clicked() {
                                want_extract = true;
                            }
                        }
                    });
                    // The outcome: what came out, and the tool's own last
                    // lines so a skip or failure explains itself in place.
                    if let Some(res) = &hdr_result {
                        for (name, file) in [
                            ("Dolby Vision RPU", res.dovi.as_deref()),
                            ("HDR10+ JSON", res.hdr10plus.as_deref()),
                        ] {
                            if let Some(f) = file {
                                ui.horizontal(|ui| {
                                    ui.label(format!("{name}:"));
                                    if ui
                                        .button("Show file")
                                        .on_hover_text("opens Explorer with this file selected")
                                        .clicked()
                                    {
                                        let _ = std::process::Command::new("explorer.exe")
                                            .args(["/select,", &f.display().to_string()])
                                            .spawn();
                                    }
                                });
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(f.display().to_string())
                                            .monospace()
                                            .small(),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    }
                    for line in hdr_lines.iter().rev().take(4) {
                        ui.add(egui::Label::new(egui::RichText::new(line).weak().small()).wrap());
                    }
                });

                if self.encode.info.is_none() {
                    ui.add_space(8.0);
                    ui.weak(
                        "Open a movie first: every auto value here is read from it, and the \
                         dynamic rows show what it carries.",
                    );
                }
            });

        // ---- deferred: start / cancel the standalone extraction -----------
        // The tool paths and the probe-derived flag are resolved here, not in
        // the closure, so the thread gets owned `Send` values.
        if want_cancel {
            super::hdr_extract_pass::cancel_current();
        }
        if want_extract {
            if let (Some(src), Some(plan)) = (self.encode.source.clone(), plan) {
                let tools_dir = essencoder_tools::paths::tools_dir();
                let ffmpeg = essencoder_tools::binary_path(
                    &self.manifest,
                    &tools_dir,
                    "ffmpeg",
                    "bin/ffmpeg.exe",
                )
                .filter(|p| p.is_file());
                let req = super::hdr_extract_pass::HdrExtractReq {
                    source: src,
                    dovi_tool: essencoder_tools::binary_path(
                        &self.manifest,
                        &tools_dir,
                        "dovi_tool",
                        "",
                    ),
                    hdr10plus_tool: essencoder_tools::binary_path(
                        &self.manifest,
                        &tools_dir,
                        "hdr10plus_tool",
                        "",
                    ),
                    ffmpeg,
                    annexb_detour: self.encode.info.as_ref().is_some_and(|v| {
                        essencoder_core::encode::hevc_needs_annexb_detour(&v.format_name, &v.codec)
                    }),
                    want_dovi: plan.extract_rpu,
                    want_hdr10plus: plan.extract_hdr10plus,
                };
                super::hdr_extract_pass::start(req, ctx);
            }
        }
    }
}

/// A "use my file" row: checkbox (a path present in the settings implies
/// it), the path field, a Browse button, and the honest note under it when
/// the file does not exist (the worker then falls back to the source's
/// layer). The note is computed from the value AS THE ROW LEFT IT, so it
/// never lags one frame behind a typed path.
fn custom_layer_row(
    ui: &mut egui::Ui,
    id: &'static str,
    toggle_label: &str,
    value: &mut Option<String>,
    help: &str,
) {
    let mut text = value.clone().unwrap_or_default();
    // The box's state IS the presence of the field: an empty Some means
    // "ticked, no file chosen yet" (which counts as no edit in
    // `is_default`, and the worker and the previews treat it as absent).
    let mut checked = value.is_some();
    ui.horizontal(|ui| {
        let toggle = ui.checkbox(&mut checked, toggle_label);
        toggle.on_hover_text(help);
        // The field exists whenever the box is on OR a path is already
        // typed (an old settings value is always visible, never silent).
        if checked || !text.is_empty() {
            ui.add_sized(
                [(ui.available_width() - 118.0).max(160.0), 20.0],
                egui::TextEdit::singleline(&mut text)
                    .hint_text("path to the file")
                    .id_salt(id),
            );
            if ui.button("Browse...").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("HDR metadata", &["rpu", "json", "cfg", "txt"])
                    .add_filter("All files", &["*"])
                    .pick_file()
                {
                    text = path.display().to_string();
                }
            }
        }
    });
    // A box switched off drops the path; a ticked box keeps it even when
    // still empty, so the tick itself survives the frame (see above).
    if checked {
        *value = Some(text.trim().to_string());
    } else {
        *value = None;
    }
    let final_text = value.as_deref().map(str::trim).unwrap_or_default();
    if !final_text.is_empty() && !std::path::Path::new(final_text).is_file() {
        ui.add(
            egui::Label::new(
                egui::RichText::new("file not found - the source's layer is used instead")
                    .color(theme::danger())
                    .small(),
            )
            .wrap(),
        );
    } else if checked && final_text.is_empty() {
        // Box on, no path yet: say what will happen rather than nothing.
        ui.add(
            egui::Label::new(
                egui::RichText::new("no file chosen yet - the source's layer is used")
                    .weak()
                    .small(),
            )
            .wrap(),
        );
    }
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
/// `auto_suffix` completes the popup's auto entry: the color rows really do
/// keep the source's own value, but chroma siting keeps the ENCODER's
/// default (nothing is sent) - the popup must not promise a source value
/// that is never read.
fn hdr_combo_pair(
    ui: &mut egui::Ui,
    id: &'static str,
    value: &mut Option<u8>,
    table: &[(u8, &str)],
    auto_name: &str,
    auto_suffix: &str,
) {
    let cur = match value {
        Some(v) => pair_name(table, *v),
        None => format!("auto ({auto_name})"),
    };
    egui::ComboBox::from_id_salt(id)
        .width(230.0)
        .selected_text(egui::RichText::new(cur).weak())
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, format!("auto ({auto_name}) - {auto_suffix}"));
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

/// A mastering-display / content-light field with the auto value grayed
/// inside as its hint, an "auto" button to drop a typed text, and the red
/// note UNDER the field (bounded width - see the card's comment) while the
/// typed text is not in the encoder's form. A bad note never means a bad
/// send: `hdr_with_overrides` refuses the text (the worker logs the
/// fallback too), so an invalid value can only ever be "still auto".
///
/// `auto_value` is the probed text (`None` = the source carries no such
/// block). It is both the gray hint and what **Copy** hands over when
/// nothing valid is typed: a hint is not field content, so egui cannot
/// select it and the user could not take the detected values anywhere
/// without retyping them (field report, 2026-12-21).
fn text_row(
    ui: &mut egui::Ui,
    field_w: f32,
    value: &mut Option<String>,
    auto_value: Option<&str>,
    validate: fn(&str) -> Option<&str>,
    wanted: &str,
) {
    let mut text = value.clone().unwrap_or_default();
    ui.horizontal(|ui| {
        ui.add_sized(
            [field_w, 20.0],
            egui::TextEdit::singleline(&mut text)
                .hint_text(auto_value.unwrap_or("none found in the source")),
        );
        if ui
            .button("auto")
            .on_hover_text("drop the typed text - auto (the source's value) again")
            .clicked()
        {
            text.clear();
        }
        let copy = value_to_copy(&text, auto_value, validate);
        let copy_btn = ui
            .add_enabled(copy.is_some(), egui::Button::new("Copy"))
            .on_hover_text(if copy.is_some() {
                "copy the value that will be used: your typed one when it is valid, the \
                 source's otherwise"
            } else {
                "nothing to copy - the source carries no such block and the field is empty"
            });
        if copy_btn.clicked() {
            if let Some(text) = copy {
                ui.ctx().copy_text(text);
            }
        }
    });
    let trimmed = text.trim().to_string();
    *value = (!trimmed.is_empty()).then_some(trimmed.clone());
    if !trimmed.is_empty() && validate(&trimmed).is_none() {
        ui.add_sized(
            [field_w, 26.0],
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

/// What the Copy button of [`text_row`] puts on the clipboard: exactly what
/// the encoder will receive for this field. A typed text only counts when it
/// is in the encoder's form (an invalid one is refused by
/// `hdr_with_overrides`, so the source's value is what goes out), and with
/// nothing typed and nothing probed there is nothing to copy.
fn value_to_copy(
    typed: &str,
    auto_value: Option<&str>,
    validate: fn(&str) -> Option<&str>,
) -> Option<String> {
    let typed = typed.trim();
    if !typed.is_empty() && validate(typed).is_some() {
        return Some(typed.to_string());
    }
    auto_value.map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "G(0.30,0.60)B(0.15,0.06)R(0.64,0.33)WP(0.3127,0.3290)L(1000,0.005)";

    #[test]
    fn copy_takes_the_typed_text_when_it_is_valid() {
        assert_eq!(
            value_to_copy(MD, Some("600,180"), validated_mastering_display).as_deref(),
            Some(MD)
        );
    }

    /// The whole point of the button: an empty field copies what was
    /// DETECTED, which is otherwise only visible as unselectable gray text.
    #[test]
    fn copy_falls_back_to_the_detected_value() {
        assert_eq!(
            value_to_copy("  ", Some(MD), validated_mastering_display).as_deref(),
            Some(MD)
        );
    }

    /// A half-typed text is refused by the encoder merge, so it must not be
    /// what the clipboard hands over - the source's value is.
    #[test]
    fn an_invalid_typed_text_is_not_copyable() {
        assert_eq!(
            value_to_copy("G(0.3,0.6", Some(MD), validated_mastering_display).as_deref(),
            Some(MD)
        );
        assert_eq!(
            value_to_copy("G(0.3,0.6", None, validated_mastering_display).as_deref(),
            None
        );
    }
}
