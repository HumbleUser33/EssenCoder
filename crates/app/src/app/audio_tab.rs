//! Audio page: which of the source's audio tracks the MKV mux keeps,
//! with an optional per-track delay. Choices are copied into queue jobs
//! and profiles like every other setting.

use eframe::egui;
use essencoder_core::encode::{AudioMode, AudioTrack, Container};

use super::EssenCoderApp;

impl EssenCoderApp {
    pub(super) fn audio_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("audio_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.encode.settings.container == Container::WebM {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 140, 90),
                        "The container is WebM: it holds video only. MKV on the AV1 page \
                         to use this page - the choices are kept for when you switch back.",
                    );
                }
                let Some(info) = self.encode.info.as_ref() else {
                    ui.weak(
                        "Open a file on the Video page first: the track list comes from \
                         its probe.",
                    );
                    return;
                };
                if info.audio.is_empty() {
                    ui.weak("This source has no audio track.");
                    return;
                }
                ui.label(
                    "Tracks are copied as-is, never re-encoded. Subtitles always pass \
                     into the MKV.",
                );
                let a = &mut self.encode.settings.audio;
                ui.label("Mode");
                for (mode, label, help) in [
                    (
                        AudioMode::All,
                        "Copy every track",
                        "exactly what older versions did",
                    ),
                    (AudioMode::None, "No audio", "video and subtitles only"),
                    (AudioMode::Select, "Chosen tracks", "tick the tracks below"),
                ] {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut a.mode, mode, label);
                        if a.mode == mode {
                            ui.weak(help);
                        }
                    });
                }
                if a.mode != AudioMode::Select {
                    return;
                }
                ui.add_space(6.0);
                ui.separator();
                for tr in &info.audio {
                    ui.horizontal(|ui| {
                        let pos = a.tracks.iter().position(|t| t.stream_index == tr.index);
                        let mut chosen = pos.is_some();
                        if ui.checkbox(&mut chosen, "").changed() {
                            if chosen {
                                a.tracks.push(AudioTrack {
                                    stream_index: tr.index,
                                    delay_ms: 0,
                                });
                            } else if let Some(p) = pos {
                                a.tracks.remove(p);
                            }
                        }
                        // Fixed width keeps the delay columns aligned.
                        ui.add_sized([260.0, 0.0], egui::Label::new(tr.describe()));
                        if let Some(t) = a.tracks.iter_mut().find(|t| t.stream_index == tr.index) {
                            ui.add(
                                egui::DragValue::new(&mut t.delay_ms)
                                    .range(-5000..=5000)
                                    .speed(10)
                                    .suffix(" ms"),
                            )
                            .on_hover_text(
                                "Shift this track. Positive = the sound plays later than the \
                                 picture.\nThe mux applies it with ffmpeg -itsoffset \
                                 (timestamps shifted, the stream itself is copied).",
                            );
                        }
                    });
                }
                let delayed = a.tracks.iter().filter(|t| t.delay_ms != 0).count();
                if delayed > 0 {
                    ui.weak(format!("{delayed} delayed track(s) in the mux command."));
                }
            });
    }
}
