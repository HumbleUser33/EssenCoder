//! Audio page: which of the source's audio tracks the MKV mux keeps,
//! with an optional per-track delay, and the optional Opus re-encode of
//! the chosen tracks (the StaxRip method: loudness measure -> FLAC ->
//! libopus). Choices are copied into queue jobs and profiles like every
//! other setting.

use eframe::egui;
use essencoder_core::encode::{
    delay_from_name, AudioMode, AudioTrack, Container, OpusDownmix, OpusDynamics, OpusRateMode,
    OpusTarget, OpusTune,
};

use super::EssenCoderApp;
use crate::theme;

/// Frame durations the codec accepts (the values StaxRip exposes).
const OPUS_FRAMES: [f64; 6] = [2.5, 5.0, 10.0, 20.0, 40.0, 60.0];

impl EssenCoderApp {
    pub(super) fn audio_tab(&mut self, ui: &mut egui::Ui) {
        // Deferred actions (executed after the widgets, no borrow conflicts).
        let rows = self.audio_queue_rows();
        let mut want_add = false;
        let mut want_stop = false;
        let mut want_remove: Vec<u64> = Vec::new();
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical()
            .id_salt("audio_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Pin the content width to the viewport: one wide child (a
                // long sentence beside a button row, once) used to widen the
                // scroll content, and every label after it wrapped at that
                // inflated width - so they ran past the window edge instead
                // of responding to it (0.8.6 field report, minimum width).
                let content_w = ui.available_width();
                ui.set_min_width(content_w);
                ui.set_max_width(content_w);
                if self.encode.settings.container == Container::WebM {
                    ui.colored_label(
                        theme::warning(),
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
                let a = &mut self.encode.settings.audio;
                if a.mode == AudioMode::Select && a.opus.reencode {
                    ui.label(
                        "Chosen tracks are re-encoded to Opus (the settings below) before \
                         the mux. Subtitles are chosen on the Subtitles page.",
                    );
                } else {
                    ui.label(
                        "Tracks are copied as-is, never re-encoded. Subtitles are chosen on \
                         the Subtitles page.",
                    );
                }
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
                                // A release name often carries the delay
                                // ("... 768Kbps 17ms ..."): pre-fill it, the
                                // field stays editable.
                                let delay =
                                    tr.title.as_deref().and_then(delay_from_name).unwrap_or(0);
                                a.tracks.push(AudioTrack {
                                    stream_index: tr.index,
                                    delay_ms: delay,
                                });
                            } else if let Some(p) = pos {
                                a.tracks.remove(p);
                            }
                        }
                        // The description takes everything the row has left
                        // after the delay field (and the rare "already Opus"
                        // note): the old fixed 260 column hid the channel
                        // count of the longer lines. Every row starts at the
                        // same x and measures the same room, so the delay
                        // fields still line up.
                        let note = a.opus.reencode && tr.codec.eq_ignore_ascii_case("opus");
                        let reserve = if note { 235.0 } else { 120.0 };
                        let desc_w = (ui.available_width() - reserve).max(260.0);
                        let full = tr.describe();
                        theme::cell_label(ui, desc_w, full.clone()).on_hover_text(full);
                        if note {
                            ui.weak("already Opus - copied").on_hover_text(
                                "Re-encoding Opus over Opus would only lose quality \
                                     again: this track is copied into the MKV unchanged \
                                     (the delay still applies).",
                            );
                        }
                        if let Some(t) = a.tracks.iter_mut().find(|t| t.stream_index == tr.index) {
                            ui.add(
                                egui::DragValue::new(&mut t.delay_ms)
                                    .range(-5000..=5000)
                                    .speed(10)
                                    .suffix(" ms"),
                            )
                            .on_hover_text(
                                "Shift this track. Positive = the sound plays later than the \
                                 picture.\nThe mux applies it with mkvmerge --sync - never a \
                                 re-encode (a finished .opus file mounts with the same \
                                 shift).",
                            );
                        }
                    });
                }
                let delayed = a.tracks.iter().filter(|t| t.delay_ms != 0).count();
                if delayed > 0 {
                    ui.weak(format!("{delayed} delayed track(s) in the mux command."));
                }
                ui.add_space(6.0);
                opus_section_ui(
                    ui,
                    a,
                    &self.encode.audio_pass,
                    &rows,
                    &mut want_add,
                    &mut want_stop,
                    &mut want_remove,
                );
            });
        if want_add {
            self.enqueue_audio(&ctx);
        }
        if want_stop {
            self.stop_audio_queue();
        }
        for id in want_remove {
            self.remove_audio_entry(id);
        }
    }
}

/// The "Encode to Opus" block: only meaningful (and shown) in Select
/// mode. All values live on `OpusSettings` (serde defaults), so profiles
/// and queue files carry them like every other setting. The button feeds
/// the film queue (`audio_pass`'s engine); `rows` is that queue.
fn opus_section_ui(
    ui: &mut egui::Ui,
    a: &mut essencoder_core::encode::AudioSettings,
    st: &super::audio_pass::AudioPassState,
    rows: &[super::audio_pass::AudioQueueRow],
    want_add: &mut bool,
    want_stop: &mut bool,
    want_remove: &mut Vec<u64>,
) {
    ui.separator();
    ui.checkbox(&mut a.opus.reencode, "Encode chosen tracks to Opus")
        .on_hover_text(
            "The StaxRip method: a bit-exact FLAC copy first, the loudness measured over\n\
             that whole copy, then ffmpeg's libopus applies one static gain on the way in.\n\
             Finished tracks are cached (data/opuscache) - re-encoding the same movie\n\
             with another video profile reuses them; clear them on the Tools page.\n\
             Tracks that already are Opus are copied, never re-encoded.",
        );
    if !a.opus.reencode {
        return;
    }
    let o = &mut a.opus;
    ui.add_space(4.0);
    egui::Grid::new("opus_settings_grid")
        .num_columns(2)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            ui.label("Bitrate");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut o.bitrate_kbps)
                        .range(0..=512)
                        .speed(1)
                        .suffix(" kbps"),
                )
                .on_hover_text(
                    "0 = automatic by the track's channel count AFTER Downmix: mono 96, \
                     stereo 160, 5.1 250, 7.1 and above 300 kbps.\nAny other value forces that \
                     bitrate on every re-encoded track.",
                );
                ui.weak("0 = auto (mono 96 / stereo 160 / 5.1 250 / 7.1 300)");
            });
            ui.end_row();
            ui.label("Mode");
            egui::ComboBox::from_id_salt("opus_mode_combo")
                .selected_text(match o.mode {
                    OpusRateMode::Vbr => "VBR",
                    OpusRateMode::Cvbr => "CVBR",
                    OpusRateMode::Cbr => "CBR",
                })
                .show_ui(ui, |ui| {
                    for (label, value, help) in [
                        (
                            "VBR",
                            OpusRateMode::Vbr,
                            "variable bitrate, the codec default (recommended)",
                        ),
                        (
                            "CVBR",
                            OpusRateMode::Cvbr,
                            "VBR capped at the bitrate (constrained)",
                        ),
                        (
                            "CBR",
                            OpusRateMode::Cbr,
                            "constant bitrate - streaming setups",
                        ),
                    ] {
                        ui.selectable_value(&mut o.mode, value, label)
                            .on_hover_text(help);
                    }
                });
            ui.end_row();
            ui.label("Tune");
            egui::ComboBox::from_id_salt("opus_tune_combo")
                .selected_text(match o.tune {
                    OpusTune::Auto => "Automatic",
                    OpusTune::Music => "Music",
                    OpusTune::Speech => "Speech",
                })
                .show_ui(ui, |ui| {
                    for (label, value, help) in [
                        (
                            "Automatic",
                            OpusTune::Auto,
                            "faithful to the source (the codec's \"audio\" application)",
                        ),
                        (
                            "Music",
                            OpusTune::Music,
                            "same as Automatic: libopus has no separate music mode",
                        ),
                        (
                            "Speech",
                            OpusTune::Speech,
                            "the codec's voip mode: favors speech intelligibility",
                        ),
                    ] {
                        ui.selectable_value(&mut o.tune, value, label)
                            .on_hover_text(help);
                    }
                });
            ui.end_row();
            ui.label("Frame size").on_hover_text(
                "How long one Opus packet is. 20 ms is the codec's standard for audio: \
                     longer frames carry slightly less overhead (smaller file), shorter ones \
                     only matter for live latency - leave it at the default for files.",
            );
            egui::ComboBox::from_id_salt("opus_frame_combo")
                .selected_text(format!("{} ms", o.frame_ms))
                .show_ui(ui, |ui| {
                    for &ms in &OPUS_FRAMES {
                        ui.selectable_value(&mut o.frame_ms, ms, format!("{ms} ms"));
                    }
                });
            ui.end_row();
            ui.label("Expect packet loss");
            ui.add(
                egui::DragValue::new(&mut o.packet_loss)
                    .range(0..=20)
                    .speed(1)
                    .suffix(" %"),
            )
            .on_hover_text(
                "Prepares the stream for a lossy network (inband FEC). 0 = off, the \
                 right value for files.",
            );
            ui.end_row();
            ui.label("Downmix").on_hover_text(
                "Force fewer channels: Mono or Stereo replaces a 5.1/7.1 track. Fewer \
                 channels also means a smaller Auto bitrate - at the cost of surround.",
            );
            egui::ComboBox::from_id_salt("opus_downmix_combo")
                .selected_text(match o.downmix {
                    OpusDownmix::Original => "Original",
                    OpusDownmix::Mono => "Mono",
                    OpusDownmix::Stereo => "Stereo",
                })
                .show_ui(ui, |ui| {
                    for (label, value) in [
                        ("Original", OpusDownmix::Original),
                        ("Mono", OpusDownmix::Mono),
                        ("Stereo", OpusDownmix::Stereo),
                    ] {
                        ui.selectable_value(&mut o.downmix, value, label);
                    }
                });
            ui.end_row();
            ui.label("Normalize");
            ui.checkbox(&mut o.normalize, "bring the track to the volume below")
                .on_hover_text(
                    "One static gain per track, measured over the WHOLE track: the\n\
                     loudness moves to the target and the dynamic range stays as it is\n\
                     (a measured 18.9 LU film stays 18.9 LU - ffmpeg's loudnorm, the\n\
                     method used up to v0.3.13, squeezed the same film to 10.6 LU).\n\
                     Off keeps the source volume exactly.",
                );
            ui.end_row();
            if o.normalize {
                ui.label("Volume target");
                egui::ComboBox::from_id_salt("opus_target_combo")
                    .selected_text(o.target.label())
                    .show_ui(ui, |ui| {
                        for (label, value, help) in [
                            (
                                "-20 LUFS (recommended)",
                                OpusTarget::Lufs20,
                                "full and clear without reaching for the remote",
                            ),
                            (
                                "-24 LUFS (streaming standard)",
                                OpusTarget::Lufs24,
                                "what the streaming platforms and StaxRip normalize to",
                            ),
                            (
                                "-17 LUFS (loud)",
                                OpusTarget::Lufs17,
                                "deliberately loud, still short of a crushed master",
                            ),
                            (
                                "Peak to full scale (StaxRip)",
                                OpusTarget::Peak,
                                "StaxRip's own aim: the loudest moment of the track at \
                                 full scale, whatever that makes the loudness",
                            ),
                        ] {
                            ui.selectable_value(&mut o.target, value, label)
                                .on_hover_text(help);
                        }
                    })
                    .response
                    // The how-far-the-gain-goes rules used to be a text block
                    // beside the combo (0.6.0 field report: it overflowed the
                    // row); they qualify THIS choice, so they live in its
                    // hover text now.
                    .on_hover_text(
                        "The gain stops short of clipping: it never takes the true peak \
                         past -1 dBTP (the Peak choice aims at full scale itself). \
                         Measured numbers - loudness, peaks, dynamic range, the gain and \
                         why it stopped there - are in the log for every track.",
                    );
                ui.end_row();
                ui.label("Volume floor");
                ui.checkbox(&mut o.never_reduce, "never go quieter than the source")
                    .on_hover_text(
                        "A track already louder than the target is left alone (gain 0).\n\
                         Off: the target applies both ways, so a hot track comes down to it.\n\
                         Either way, a track nothing could be measured on is encoded as it is.",
                    );
                ui.end_row();
                ui.label("Dynamics");
                egui::ComboBox::from_id_salt("opus_dynamics_combo")
                    .selected_text(o.dynamics.label())
                    .show_ui(ui, |ui| {
                        for (value, help) in [
                            (
                                OpusDynamics::Original,
                                "one static gain moves the whole track, so the film's own\n\
                                 contrast survives: whispers stay quiet, action stays huge.\n\
                                 The sound of every EssenCoder encode before this option.",
                            ),
                            (
                                OpusDynamics::Soft,
                                "after the gain, a gentle compressor pulls sustained loud\n\
                                 passages down a few dB: dialogue does not move, the 30 ms\n\
                                 attack keeps a fast hit's punch. Good for evening listening\n\
                                 without riding the volume. 5.1 stays 5.1 (measured).\n\
                                 New installs start on this choice.",
                            ),
                            (
                                OpusDynamics::Balanced,
                                "StaxRip-style leveling: ffmpeg's loudnorm in its live mode\n\
                                 brings dialogue and action toward each other around the\n\
                                 target (loudness range squeezed to 11 LU; a film sits near\n\
                                 18). The contrast clearly drops - that is the point. One\n\
                                 pass, no extra time, 5.1 stays 5.1 (measured).",
                            ),
                        ] {
                            ui.selectable_value(&mut o.dynamics, value, value.label())
                                .on_hover_text(help);
                        }
                    })
                    .response
                    .on_hover_text(
                        "How the loud/quiet contrast is treated. Applies with Normalize on\n\
                         (with it off the track keeps the source sound exactly). Neither\n\
                         Soft nor Balanced adds a pass: both ride the Opus encode.",
                    );
                ui.end_row();
            }
            ui.label("Phase inversion");
            ui.checkbox(&mut o.phase_inversion, "intensity-stereo phase inversion")
                .on_hover_text(
                    "On = the libopus and StaxRip default (slightly smaller stereo \
                     files).\nTurning it off matters only for strict compatibility.",
                );
            ui.end_row();
        });
    // The queue: one button puts this film's plan in it, and the engine
    // cooks one film at a time beside everything else the pages do. The
    // finished files land in the cache, where the mux - and every later
    // encode of this film - finds them.
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui
            .add(theme::primary_button(
                format!("{} Add this audio to the queue", theme::icon::PLUS_CIRCLE),
                true,
            ))
            .on_hover_text(
                "Queues the Opus encode of the chosen tracks with the settings on this page\n\
                 (a snapshot at this click - moving the sliders afterwards does not change\n\
                 the queued plan; add the film again to queue the new one).\n\
                 Finished files go to data/opuscache, where every later encode of this film\n\
                 finds them. The queue itself is not saved: closing EssenCoder drops the\n\
                 waiting entries (finished files stay).",
            )
            .clicked()
        {
            *want_add = true;
        }
        if ui
            .button("Stop queue")
            .on_hover_text(
                "Cancel the film being encoded now (its children die right away) and drop\n\
                 every waiting entry. Finished files stay in the cache.",
            )
            .clicked()
        {
            *want_stop = true;
        }
        // (the two quiet lines this row used to carry moved below it: a long
        // label in a button row measures at its full width and widened the
        // whole scroll content - the sentences under the row ran past the
        // window instead of wrapping with it.)
    });
    if let Some(note) = &st.note {
        ui.weak(note);
    }
    // The two codec facts used to be text rows inside the grid (0.6.0
    // field report: they overflowed their column). Nothing changes on
    // the page about them - one quiet line under the action they
    // describe, wrapping with the window.
    ui.weak(
        "libopus' complexity is fixed at 10 (\"best\") - nothing to tune there. And a \
         44.1 kHz track becomes 48 kHz, the codec's rate.",
    );
    // The sentence the queue must never let you wonder about (user rule):
    // audio you do not queue here is not forgotten - it is the job's own.
    ui.weak(
        "Audio you do not queue is never lost: a video encode of this film encodes the \
         chosen tracks itself while it runs, and any later encode reuses finished files \
         from the cache.",
    );
    if let Some(err) = &st.error {
        ui.colored_label(theme::danger(), format!("audio: {err}"));
    }
    // The queue card: one row per film, the running one with its bar.
    if rows.is_empty() {
        ui.weak("Audio queue: empty.");
    } else {
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                theme::section_header(ui, "Audio queue");
                if rows
                    .iter()
                    .any(|r| r.state == super::audio_pass::EntryState::Running)
                {
                    ui.weak("encoding one film at a time");
                }
            });
            if let Some(label) = &st.q_label {
                super::progress_ui::audio_progress_ui(
                    ui,
                    st.q_done,
                    st.q_total,
                    st.q_progress,
                    label,
                    Some(340.0),
                );
            }
            for r in rows {
                ui.horizontal(|ui| {
                    let (word, color) = match &r.state {
                        super::audio_pass::EntryState::Waiting => {
                            (String::new(), theme::muted_text())
                        }
                        super::audio_pass::EntryState::Running => {
                            ("encoding...".to_string(), theme::info())
                        }
                        super::audio_pass::EntryState::Done => ("ready".to_string(), theme::ok()),
                        super::audio_pass::EntryState::Cancelled => {
                            ("cancelled".to_string(), theme::muted_text())
                        }
                        super::audio_pass::EntryState::Failed(why) => {
                            (format!("failed: {why}"), theme::danger())
                        }
                    };
                    let mut label = format!("{}  ({} track(s))", r.name, r.tracks);
                    if !word.is_empty() {
                        label.push_str("  ");
                        label.push_str(&word);
                    }
                    ui.label(egui::RichText::new(label).color(color).strong())
                        .on_hover_text(format!(
                            "{}\nThe plan was taken when the entry was added; changing this \
                         page afterwards does not move it.",
                            r.source.display()
                        ));
                    if ui
                        .small_button("x")
                        .on_hover_text(if r.state == super::audio_pass::EntryState::Running {
                            "Cancel this film (its children die; the queue moves on)."
                        } else {
                            "Remove this row."
                        })
                        .clicked()
                    {
                        want_remove.push(r.id);
                    }
                });
            }
        });
    }
}
