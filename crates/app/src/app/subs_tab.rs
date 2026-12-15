//! Subtitles page: which of the source's subtitle tracks the MKV mux
//! keeps, with an optional per-track delay, and external subtitle files
//! to add (`.srt`, `.ass`, VobSub, Blu-ray `.sup`, ... - mkvmerge reads
//! them natively, no ffmpeg conversion anywhere). Like the Audio page,
//! the choices ride along in queue jobs and profiles.

use eframe::egui;
use essencoder_core::encode::{delay_from_name, Container, SubFile, SubMode, SubTrack};

use super::EssenCoderApp;

/// The extensions the file dialog offers: subtitle formats the bundled
/// mkvmerge v104 reads (mkvtoolnix's supported-input-formats list).
const SUB_EXTENSIONS: [&str; 10] = [
    "srt", "ass", "ssa", "sub", "idx", "sup", "vtt", "usf", "ttml", "dfxp",
];

/// Subtitle desyncs run wider than audio ones (a re-rip of a fan
/// translation can be off by seconds): a wider range than the Audio
/// page's ±5 s, mkvmerge's `--sync` takes any milliseconds anyway.
const DELAY_RANGE: std::ops::RangeInclusive<i32> = -30000..=30000;

impl EssenCoderApp {
    pub(super) fn subs_tab(&mut self, ui: &mut egui::Ui) {
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let mut want_add = false;
        let mut remove_at: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("subs_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.encode.settings.container == Container::WebM {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 140, 90),
                        "The container is WebM: it holds video only. MKV on the AV1 page \
                         to use this page - the choices are kept for when you switch back.",
                    );
                }
                // -- the source's own subtitle tracks ----------------------
                ui.label("From the source");
                let a = &mut self.encode.settings.subs;
                for (mode, label, help) in [
                    (
                        SubMode::All,
                        "Copy every track",
                        "exactly what older versions did",
                    ),
                    (
                        SubMode::None,
                        "No subtitle from the source",
                        "external files below still land in the MKV",
                    ),
                    (SubMode::Select, "Chosen tracks", "tick the tracks below"),
                ] {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut a.mode, mode, label);
                        if a.mode == mode {
                            ui.weak(help);
                        }
                    });
                }
                match self.encode.info.as_ref() {
                    None => {
                        ui.weak(
                            "Open a file on the Video page first: the source track list \
                             comes from its probe.",
                        );
                    }
                    Some(info) if info.subtitles.is_empty() => {
                        ui.weak("This source has no subtitle track.");
                    }
                    Some(info) if a.mode == SubMode::Select => {
                        for tr in &info.subtitles {
                            ui.horizontal(|ui| {
                                let pos = a.tracks.iter().position(|t| t.stream_index == tr.index);
                                let mut chosen = pos.is_some();
                                if ui.checkbox(&mut chosen, "").changed() {
                                    if chosen {
                                        a.tracks.push(SubTrack {
                                            stream_index: tr.index,
                                            delay_ms: 0,
                                        });
                                    } else if let Some(p) = pos {
                                        a.tracks.remove(p);
                                    }
                                }
                                // Fixed width keeps the delay columns aligned.
                                ui.add_sized([260.0, 0.0], egui::Label::new(tr.describe()));
                                if let Some(t) =
                                    a.tracks.iter_mut().find(|t| t.stream_index == tr.index)
                                {
                                    ui.add(
                                        egui::DragValue::new(&mut t.delay_ms)
                                            .range(DELAY_RANGE)
                                            .speed(50)
                                            .suffix(" ms"),
                                    )
                                    .on_hover_text(
                                        "Shift this subtitle. Positive = it appears later \
                                         than the picture.\nThe mux applies it with \
                                         mkvmerge --sync (timestamps shifted; the stream \
                                         itself is copied unchanged).",
                                    );
                                }
                            });
                        }
                    }
                    Some(_) => {}
                }
                // -- external subtitle files -------------------------------
                ui.add_space(6.0);
                ui.separator();
                ui.label("External subtitle files");
                ui.weak(
                    "Always added, after the source's tracks, in list order. mkvmerge reads \
                     them itself\n(SRT/ASS/SSA, VobSub .idx, Blu-ray .sup, WebVTT, ...) - \
                     text formats become SRT inside\nthe MKV. For a VobSub .idx/.sub pair, \
                     pick the .idx file.",
                );
                if ui
                    .button("Add subtitle files...")
                    .on_hover_text(
                        "Adds one or several subtitle files to the MKV. A file that \
                         disappears before the encode\nis skipped with a line in the log - \
                         it never costs the movie.",
                    )
                    .clicked()
                {
                    want_add = true;
                }
                if self.encode.settings.subs.external.is_empty() {
                    ui.weak("none added");
                }
                // Index loop: reading the row and editing its delay must
                // not overlap (the DragValue needs the value by hand).
                for i in 0..self.encode.settings.subs.external.len() {
                    let f = &self.encode.settings.subs.external[i];
                    let name = f
                        .path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| f.path.display().to_string());
                    let missing = !f.path.is_file();
                    let mut delay = f.delay_ms;
                    ui.horizontal(|ui| {
                        ui.add_sized([340.0, 0.0], egui::Label::new(name.clone()))
                            .on_hover_text(
                                self.encode.settings.subs.external[i]
                                    .path
                                    .display()
                                    .to_string(),
                            );
                        if missing {
                            ui.colored_label(
                                egui::Color32::from_rgb(230, 100, 90),
                                "file not found",
                            )
                            .on_hover_text(
                                "This file will be skipped by the mux (the log says so) - \
                                 it exists again, or remove the row.",
                            );
                        }
                        if ui.button("Remove").clicked() {
                            remove_at = Some(i);
                        }
                        ui.add(
                            egui::DragValue::new(&mut delay)
                                .range(DELAY_RANGE)
                                .speed(50)
                                .suffix(" ms"),
                        )
                        .on_hover_text(
                            "Shift this file's subtitles. Positive = they appear later \
                             than the picture.",
                        );
                    });
                    self.encode.settings.subs.external[i].delay_ms = delay;
                }
            });
        if want_add {
            if let Some(paths) = rfd::FileDialog::new()
                .set_title("Add subtitle files")
                .add_filter("Subtitle files", &SUB_EXTENSIONS)
                .pick_files()
            {
                for path in paths {
                    let already = self
                        .encode
                        .settings
                        .subs
                        .external
                        .iter()
                        .any(|f| f.path == path);
                    if !already {
                        // A release name often carries the delay ("... 17ms ..."):
                        // pre-fill it like the Audio page does, field stays editable.
                        let delay = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .and_then(delay_from_name)
                            .unwrap_or(0);
                        self.encode.settings.subs.external.push(SubFile {
                            path,
                            delay_ms: delay,
                        });
                    }
                }
                self.push_log(format!(
                    "subtitles page: {} external file(s) in the list",
                    self.encode.settings.subs.external.len()
                ));
            }
        }
        if let Some(i) = remove_at {
            self.encode.settings.subs.external.remove(i);
        }
    }
}
