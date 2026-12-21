//! Muxing page: the last step before the MKV is written. It lists every
//! track as it really lands in the output (the same plan the worker's
//! mkvmerge call runs, `core::encode::mux_plan`), and per track offers
//! the choices mkvtoolnix stores: order (arrows), name, language, and
//! the Default / Forced flags - plus the chapters toggle. Everything
//! unset stays exactly what the source says: the page writes mkvmerge
//! options only for what the user touched.

use eframe::egui;
use essencoder_core::encode::{MuxKind, MuxOut, MuxTarget};

use super::EssenCoderApp;
use crate::theme;

/// Page-local widgets state (kept out of the settings file).
#[derive(Default)]
pub struct MuxState {
    /// The language combo's search box (shared: one popup is open at a
    /// time). Cleared when no popup is drawn, so a new row lists all.
    pub lang_search: String,
    /// Whether a language popup drew last frame: the frame a popup opens
    /// is the first one that draws, and that is when the search box gets
    /// the keyboard (no click before typing).
    lang_popup_open: bool,
}

/// One displayed row of the track table.
struct MuxRow {
    /// What the choices bind to; `None` = a track the probe cannot name
    /// (copied fine, nothing to edit).
    target: Option<MuxTarget>,
    /// Index in the movable list (the arrows' neighbour), `None` for the
    /// video and for unnamed tracks.
    mov_idx: Option<usize>,
    /// The video row: always immovable, and its dead-arrow hover differs
    /// from an unnamed track's.
    is_video: bool,
    label: String,
    tooltip: String,
    /// The ffprobe track behind this row: its title, language and flags
    /// are what the unset widgets will actually keep, so the controls
    /// read `source (fre)` instead of the bare `source`. `None` for the
    /// video, the external subtitle files and unnamed tracks (nothing
    /// measured to show).
    src: Option<essencoder_core::probe::Track>,
}

impl EssenCoderApp {
    pub(super) fn muxing_tab(&mut self, ui: &mut egui::Ui) {
        // Deferred actions (applied after the widgets, no borrow fights).
        let mut want_move: Option<(usize, isize)> = None;
        let mut movable_after: Option<Vec<MuxTarget>> = None;
        // Whether a language popup drew this frame (drives the auto-focus
        // and the query reset - see MuxState).
        let mut popup_drawn = false;
        // The plan's own (unmoved) order of the movable rows, to notice a
        // move that undoes itself.
        let mut default_after: Option<Vec<MuxTarget>> = None;
        egui::ScrollArea::vertical()
            .id_salt("muxing_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.encode.settings.container == essencoder_core::encode::Container::WebM {
                    // WebM is written by the encoder itself and carries
                    // video only - no mkvmerge, no chapters, no tracks.
                    ui.colored_label(
                        theme::warning(),
                        "The container is WebM: the encode carries video only and mkvmerge is \
                         not involved.\nMKV on the AV1 page to use this page (the choices made \
                         here are kept for it).",
                    );
                    return;
                }
                ui.checkbox(
                    &mut self.encode.settings.mux.keep_chapters,
                    "Keep the movie's chapters",
                )
                .on_hover_text(
                    "The chapters of the source file travel into the MKV (mkvmerge keeps \
                     them by\ndefault, this box can turn them off). Cover art and other \
                     attachments always\ntravel along - they are not tracks.",
                );
                if self.encode.info.is_none() {
                    ui.weak(
                        "Open a file on the Video page first: the track list comes from its probe.",
                    );
                    return;
                }
                if self.encode.mkv_tracks.is_none() {
                    ui.weak(super::vs_probe::mkv_scan_msg(true));
                    return;
                }
                // -- assemble the plan the same way the worker does ------
                let tracks = self.encode.mkv_tracks.clone().unwrap_or_default();
                let tids = |kind: &str| {
                    tracks
                        .iter()
                        .filter(|t| t.kind == kind)
                        .map(|t| t.tid)
                        .collect::<Vec<_>>()
                };
                let probe_audio: Vec<_> = self
                    .encode
                    .info
                    .as_ref()
                    .map(|i| i.audio.clone())
                    .unwrap_or_default();
                let probe_subs: Vec<_> = self
                    .encode
                    .info
                    .as_ref()
                    .map(|i| i.subtitles.clone())
                    .unwrap_or_default();
                // Mirror the worker: a vanished external file is skipped.
                let mut subs = self.encode.settings.subs.clone();
                subs.external.retain(|f| f.path.is_file());
                let opus_ready = self.cached_opus_tracks();
                let mounts = super::audio_pass::opus_mounts(
                    &self.encode.settings.audio,
                    self.encode.info.as_ref(),
                    &opus_ready,
                );
                let plan = match essencoder_core::encode::mux_plan(
                    &self.encode.settings.audio,
                    &subs,
                    &probe_audio,
                    &probe_subs,
                    &tids("audio"),
                    &tids("subtitles"),
                    &mounts,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        ui.colored_label(theme::danger(), e);
                        return;
                    }
                };
                if plan.len() <= 1 {
                    ui.weak("This job's MKV holds the video only.");
                    return;
                }
                // -- rows in the real output order ----------------------
                let info = match self.encode.info.as_ref() {
                    Some(i) => i,
                    None => return,
                };
                let ordered = std::iter::once(&plan[0])
                    .chain(essencoder_core::encode::order_mux_out(
                        &plan[1..],
                        &self.encode.settings.mux.order,
                    ))
                    .collect::<Vec<_>>();
                let mut rows: Vec<MuxRow> = Vec::with_capacity(ordered.len());
                let mut movable: Vec<MuxTarget> = Vec::with_capacity(ordered.len());
                for e in ordered {
                    let (label, tooltip) = row_label(e, info);
                    // The arrows move a row only if the page can name it
                    // to mkvmerge (the video keeps its first slot).
                    let mov_idx = if e.kind != MuxKind::Video {
                        e.target.as_ref().map(|t| {
                            movable.push(t.clone());
                            movable.len() - 1
                        })
                    } else {
                        None
                    };
                    rows.push(MuxRow {
                        target: e.target.clone(),
                        mov_idx,
                        is_video: e.kind == MuxKind::Video,
                        label,
                        tooltip,
                        src: source_track(e.target.as_ref(), info).cloned(),
                    });
                }
                movable_after = Some(movable);
                default_after = Some(
                    plan[1..]
                        .iter()
                        .filter(|e| e.kind != MuxKind::Video)
                        .filter_map(|e| e.target.clone())
                        .collect(),
                );
                ui.add_space(4.0);
                {
                    let movable_rows = rows.iter().filter(|r| r.mov_idx.is_some()).count();
                    for (i, row) in rows.iter().enumerate() {
                        ui.horizontal(|ui| {
                            match row.mov_idx {
                                Some(mi) => {
                                    if ui
                                        .add_enabled(mi > 0, egui::Button::new("↑"))
                                        .on_hover_text("One slot earlier in the MKV")
                                        .clicked()
                                    {
                                        want_move = Some((mi, -1));
                                    }
                                    if ui
                                        .add_enabled(mi + 1 < movable_rows, egui::Button::new("↓"))
                                        .on_hover_text("One slot later in the MKV")
                                        .clicked()
                                    {
                                        want_move = Some((mi, 1));
                                    }
                                }
                                None => {
                                    // The video always stays first: players
                                    // and tools read it from that slot. An
                                    // unnamed track has no reference either.
                                    let why = if row.is_video {
                                        "the video is always the first track"
                                    } else {
                                        "this track could not be named, so it cannot be moved"
                                    };
                                    ui.add_enabled(false, egui::Button::new("↑"))
                                        .on_disabled_hover_text(why);
                                    ui.add_enabled(false, egui::Button::new("↓"))
                                        .on_disabled_hover_text(why);
                                }
                            }
                            // The track's own name in semibold, in a fixed
                            // left-aligned column (theme::cell_label). The
                            // fixed widths of this row (name / title / lang /
                            // flags) are sized so the whole row fits the
                            // app's minimum window width - see main.rs.
                            theme::cell_label(ui, 200.0, theme::strong(row.label.clone()))
                                .on_hover_text(row.tooltip.clone());
                            let Some(target) = row.target.as_ref() else {
                                ui.weak("unnamed track");
                                return;
                            };
                            let mv = &mut self.encode.settings.mux;
                            let ov = mv.override_mut(target);
                            // Name: the placeholder IS the source's real title (the
                            // field elides it, the hover gives the whole line), so an
                            // empty field visibly means "this title will be kept".
                            let src_title = row.src.as_ref().and_then(|t| t.title.clone());
                            let name_hint = match &row.src {
                                Some(_) => match &src_title {
                                    Some(t) => format!("title: {t}"),
                                    None => "title: not set".to_string(),
                                },
                                None => "title: source".to_string(),
                            };
                            let mut name_hover = String::from(
                                "--track-name: what a player's track menu shows. Leave \
                                 empty to keep\nthe source's own title (an Opus track \
                                 takes the title of the audio it\nreplaces unless you \
                                 type one here).",
                            );
                            if row.src.is_some() {
                                name_hover.push_str(&format!(
                                    "\nsource's title: {}",
                                    src_title.as_deref().unwrap_or("(none)")
                                ));
                            }
                            let mut name = ov.name.clone().unwrap_or_default();
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut name)
                                        .desired_width(86.0)
                                        .hint_text(name_hint),
                                )
                                .on_hover_text(name_hover)
                                .changed()
                            {
                                ov.name = if name.trim().is_empty() {
                                    None
                                } else {
                                    Some(name)
                                };
                            }
                            // Language
                            let src_lang = row.src.as_ref().map(|t| match t.language.as_deref() {
                                Some(l) if !l.is_empty() && l != "und" => l.to_string(),
                                _ => "not set".to_string(),
                            });
                            let cur = match ov.language.as_deref() {
                                None => match &src_lang {
                                    Some(v) => format!("lang: source ({v})"),
                                    None => "lang: source".to_string(),
                                },
                                Some("") => "lang: (custom)".to_string(),
                                Some(c) => match essencoder_core::languages::name_of(c) {
                                    Some(n) => match essencoder_core::languages::iso1_of(c) {
                                        Some(i1) => format!("lang: {c} / {i1} - {n}"),
                                        None => format!("lang: {c} - {n}"),
                                    },
                                    None => format!("lang: {c}"),
                                },
                            };
                            let focus_search = !self.encode.mux.lang_popup_open;
                            let mut query = std::mem::take(&mut self.encode.mux.lang_search);
                            egui::ComboBox::from_id_salt(("mux_lang", i))
                                // A fixed width: the row's other controls sit
                                // in columns, and a chosen language is longer
                                // than "lang: source (eng)" (a too-long value
                                // is elided, the popup shows it whole). Sized,
                                // with the other fixed widths of this row, so
                                // the row fits the minimum window (main.rs).
                                .width(146.0)
                                .selected_text(egui::RichText::new(cur).weak())
                                .show_ui(ui, |ui| {
                                    popup_drawn = true;
                                    if ui
                                        .selectable_label(
                                            ov.language.is_none(),
                                            match &src_lang {
                                                Some(v) => {
                                                    format!("keep the source's language ({v})")
                                                }
                                                None => "keep the source's language".to_string(),
                                            },
                                        )
                                        .clicked()
                                    {
                                        ov.language = None;
                                    }
                                    // ~1000 languages: the list is only
                                    // usable with a filter, and opening
                                    // the box lands the cursor in it.
                                    let search_box = ui.add(
                                        egui::TextEdit::singleline(&mut query)
                                            .hint_text("search: french, fre, nl…")
                                            .desired_width(190.0),
                                    );
                                    if focus_search {
                                        search_box.request_focus();
                                    }
                                    let mut picked: Option<&str> = None;
                                    egui::ScrollArea::vertical()
                                        .max_height(240.0)
                                        .show(ui, |ui| {
                                            for l in essencoder_core::languages::search(&query) {
                                                if ui
                                                    .selectable_label(
                                                        ov.language.as_deref() == Some(l.code),
                                                        format!(
                                                            "{}{} - {}",
                                                            l.code,
                                                            if l.iso1.is_empty() {
                                                                String::new()
                                                            } else {
                                                                format!(" / {}", l.iso1)
                                                            },
                                                            l.name
                                                        ),
                                                    )
                                                    .clicked()
                                                {
                                                    picked = Some(l.code);
                                                }
                                            }
                                        });
                                    if let Some(code) = picked {
                                        ov.language = Some(code.to_string());
                                        // A fresh list next time it opens.
                                        query.clear();
                                    }
                                });
                            self.encode.mux.lang_search = query;
                            // Default / Forced
                            flag_combo(
                                ui,
                                ("mux_default", i),
                                "default",
                                &mut ov.default_flag,
                                row.src.as_ref().map(|t| t.default),
                            );
                            flag_combo(
                                ui,
                                ("mux_forced", i),
                                "forced",
                                &mut ov.forced_flag,
                                row.src.as_ref().map(|t| t.forced),
                            );
                        });
                    }
                }
                ui.add_space(4.0);
                ui.weak(
                    "source = keep what the file already says (mkvmerge copies it) - the value in \
                     parentheses is what the source really carries. default = the \
                     track a player picks by itself. forced = a subtitle shown even with \
                     subtitles off. Only audio and subtitle tracks move - the video stays first. \
                     A name or language typed here wins over the one an Opus track inherited.",
                );
            });
        // The language popup gets the keyboard on the frame it opens (the
        // first frame that draws it) and its search word only lives while
        // a popup is up, so another row starts from the full list.
        self.encode.mux.lang_popup_open = popup_drawn;
        if !popup_drawn {
            self.encode.mux.lang_search.clear();
        }
        // A move rewrites the whole list - that is also what the builder
        // reads, and stale entries of another movie are ignored there.
        if let (Some((mi, dir)), Some(mut list)) = (want_move, movable_after) {
            let to = mi.wrapping_add_signed(dir);
            if mi < list.len() && to < list.len() {
                list.swap(mi, to);
                // A move that lands back on the plan's own order is not a
                // choice: the setting stays plain (no "reordered" profile).
                if default_after.as_deref() == Some(list.as_slice()) {
                    list.clear();
                }
                self.encode.settings.mux.order = list;
            }
        }
    }
}

/// The Default or Forced three-state combo (source / yes / no). With the
/// source's real flag known, the unset state reads `default: source (yes)`
/// - the word AND what keeping it means.
fn flag_combo(
    ui: &mut egui::Ui,
    id: (&str, usize),
    label: &'static str,
    value: &mut Option<bool>,
    src: Option<bool>,
) {
    let yn = |v: bool| if v { "yes" } else { "no" };
    let cur = match value {
        None => match src {
            Some(v) => format!("{label}: source ({})", yn(v)),
            None => format!("{label}: source"),
        },
        Some(true) => format!("{label}: yes"),
        Some(false) => format!("{label}: no"),
    };
    egui::ComboBox::from_id_salt(id)
        // Fixed width so every row's flag columns line up (see the language
        // combo on the page for the same reason) - and so the row fits the
        // app's minimum window (main.rs): "default: source (yes)" is the
        // longest text here.
        .width(148.0)
        .selected_text(egui::RichText::new(cur).weak())
        .show_ui(ui, |ui| {
            let keep = match src {
                Some(v) => format!("keep the source's flag ({})", yn(v)),
                None => "keep the source's flag".to_string(),
            };
            if ui.selectable_label(value.is_none(), keep).clicked() {
                *value = None;
            }
            if ui.selectable_label(*value == Some(true), "yes").clicked() {
                *value = Some(true);
            }
            if ui.selectable_label(*value == Some(false), "no").clicked() {
                *value = Some(false);
            }
        });
}

/// "fre - DTS-HD MA 5.1 ch" style label (from the probe) plus the
/// mkvmerge reference in the tooltip; Opus replacements say so.
fn row_label(e: &MuxOut, info: &essencoder_core::probe::VideoInfo) -> (String, String) {
    let mut tt = format!("mkvmerge {}", e.reference);
    if e.delay_ms != 0 {
        tt.push_str(&format!(", delay {} ms", e.delay_ms));
    }
    let label = match e.kind {
        MuxKind::Video => "Video - the AV1 encode".to_string(),
        MuxKind::Audio => {
            let base = e
                .target
                .as_ref()
                .and_then(|t| match t {
                    MuxTarget::Source(i) => info.audio.iter().find(|a| a.index == *i),
                    _ => None,
                })
                .map(|a| a.describe())
                .unwrap_or_else(|| "audio".to_string());
            if e.reference.starts_with("1:") {
                base
            } else {
                tt.push_str(" (from the Opus cache)");
                format!("{base}  [Opus]")
            }
        }
        MuxKind::Subtitle => match &e.target {
            Some(MuxTarget::Source(i)) => info
                .subtitles
                .iter()
                .find(|s| s.index == *i)
                .map(|s| s.describe())
                .unwrap_or_else(|| "subtitle".to_string()),
            Some(MuxTarget::External(p)) => {
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| p.display().to_string());
                tt = format!("external subtitle file: {}", p.display());
                format!("{name}  [file]")
            }
            _ => "subtitle".to_string(),
        },
    };
    (label, tt)
}

/// The ffprobe track behind a row: an ffprobe-index target maps to it
/// directly (an Opus mount keeps the index of the audio it replaces, so
/// its row shows that track's values - exactly what the mux inherits for
/// it). The video, an external subtitle file and an index the probe does
/// not list have nothing measured to show.
fn source_track<'a>(
    target: Option<&MuxTarget>,
    info: &'a essencoder_core::probe::VideoInfo,
) -> Option<&'a essencoder_core::probe::Track> {
    match target {
        Some(MuxTarget::Source(i)) => info
            .audio
            .iter()
            .chain(&info.subtitles)
            .find(|t| t.index == *i),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row's source lookup: ffprobe indexes resolve through audio and
    /// subtitles (the same pairing row_label uses), the video and an
    /// external file have no source values, and an index the probe does
    /// not list stays without values rather than inventing one.
    #[test]
    fn a_row_finds_the_track_it_will_keep_values_from() {
        let mut info = essencoder_core::probe::VideoInfo::default();
        info.audio.push(essencoder_core::probe::Track {
            index: 1,
            language: Some("fre".to_string()),
            title: Some("Commentary".to_string()),
            default: true,
            forced: false,
            ..Default::default()
        });
        info.subtitles.push(essencoder_core::probe::Track {
            index: 2,
            language: Some("und".to_string()),
            ..Default::default()
        });
        let t = source_track(Some(&MuxTarget::Source(1)), &info).unwrap();
        assert_eq!(t.title.as_deref(), Some("Commentary"));
        assert_eq!(t.language.as_deref(), Some("fre"));
        assert!(t.default);
        assert!(source_track(Some(&MuxTarget::Source(2)), &info).is_some());
        assert!(source_track(Some(&MuxTarget::Source(9)), &info).is_none());
        assert!(source_track(Some(&MuxTarget::Video), &info).is_none());
        assert!(source_track(
            Some(&MuxTarget::External(std::path::PathBuf::from("x.srt"))),
            &info
        )
        .is_none());
        assert!(source_track(None, &info).is_none());
    }
}
