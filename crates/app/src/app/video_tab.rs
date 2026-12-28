//! Video page: pick the source file and show everything the probe knows
//! about it - container, the main video stream, HDR / Dolby Vision
//! metadata, every audio and subtitle track, and the chapters.

use std::path::Path;

use eframe::egui;
use essencoder_core::encode::Container;
use essencoder_core::probe::{Track, VideoInfo};

use super::index_prewarm;
use super::page_paths::default_output;
use super::progress_ui::fmt_secs;
use super::vs_probe::probe_ffprobe;
use super::{EssenCoderApp, WorkerEvent};
use crate::theme;

impl EssenCoderApp {
    pub(super) fn video_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut want_open = false;

        egui::ScrollArea::vertical()
            .id_salt("video_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button(format!("{} Open video...", theme::icon::FOLDER_OPEN))
                        .on_hover_text("pick a movie - it is probed straight away")
                        .clicked()
                    {
                        want_open = true;
                    }
                    match &self.encode.source {
                        Some(path) => {
                            ui.label(theme::strong(
                                path.file_name()
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            ));
                            if let Some(info) = &self.encode.info {
                                let hdr = info.hdr.label();
                                if hdr == "SDR" {
                                    // The ordinary case: no colour claim.
                                    ui.weak(hdr);
                                } else {
                                    ui.colored_label(theme::info(), hdr);
                                }
                                if let Some(dv) = info.dovi_label() {
                                    ui.colored_label(theme::info(), dv);
                                }
                            }
                        }
                        None => {
                            ui.weak("no source loaded");
                        }
                    }
                });
                if let Some(err) = &self.encode.probe_error {
                    ui.colored_label(theme::danger(), err);
                }
                if let Some(src) = &self.encode.source {
                    index_row(ui, src);
                }
                let Some(info) = &self.encode.info else {
                    ui.weak(
                        "Open a file to see what it holds: container, streams, HDR metadata, \
                         audio and subtitle tracks, chapters.",
                    );
                    return;
                };

                file_card(ui, info);
                video_card(ui, info);
                let filters = &self.encode.settings.filters;
                if filters.active() || filters.crop.is_active() {
                    // What the filter chain will hand to the encoder.
                    let out = filters.output_size(info.width, info.height);
                    if out != (info.width, info.height) {
                        ui.weak(format!(
                            "encode size: {} x {} (crop / resize applied)",
                            out.0, out.1
                        ));
                    }
                }
                if info.hdr.label() != "SDR" {
                    hdr_card(ui, info);
                }
                // Copy-mux keeps the tracks; a WebM output cannot hold them.
                // Audio says "kept", not "copied": with the Audio page's Opus
                // option on, the chosen tracks come back re-encoded.
                let subs_note = match self.encode.settings.container {
                    Container::Mkv => "copied as-is",
                    Container::WebM => "dropped (WebM output is video-only)",
                };
                let audio_note = match self.encode.settings.container {
                    Container::WebM => "dropped (WebM output is video-only)",
                    Container::Mkv
                        if self.encode.settings.audio.opus.reencode
                            && self.encode.settings.audio.mode
                                == essencoder_core::encode::AudioMode::Select =>
                    {
                        "kept - the chosen ones re-encoded to Opus (Audio page)"
                    }
                    Container::Mkv => "copied as-is",
                };
                tracks_card(ui, "Audio tracks", &info.audio, audio_note);
                if info.chapters.is_empty() {
                    tracks_card(ui, "Subtitle tracks", &info.subtitles, subs_note);
                } else {
                    // Two lists one reads to take the file in: side by side
                    // rather than one scroll after the other (0.6.0 field
                    // report - the stacked page read endless).
                    ui.columns(2, |cols| {
                        tracks_card(&mut cols[0], "Subtitle tracks", &info.subtitles, subs_note);
                        chapters_card(&mut cols[1], info);
                    });
                }
            });

        if want_open {
            self.open_video_dialog(ctx);
        }
    }

    fn open_video_dialog(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .add_filter("Video", &["mkv", "mp4", "webm", "m2ts", "ts", "avi", "mov"])
            .pick_file();
        let Some(path) = picked else { return };
        self.open_source(ctx, path);
    }

    /// Open a source the way the Video page does - the `--open <file>` start
    /// argument goes through here too, so a screenshot or a test sees a real
    /// loaded page and not an invented one.
    pub(crate) fn open_source(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        // Black-bar geometry belongs to the file: a crop tuned for the
        // previous movie must not silently follow the new one (it would
        // cut real picture). The preview and the pan go with it. Values
        // typed for THIS file before pressing Detect are not touched.
        if self.encode.settings.filters.crop.is_active() {
            self.push_log("crop page: crop values reset for the new source");
        }
        self.encode.settings.filters.crop = Default::default();
        self.encode.crop.preview = None;
        self.encode.crop.preview_frame = None;
        self.encode.crop.preview_error = None;
        self.encode.crop.msg = None;
        self.encode.crop.pan_x = 0.5;
        self.encode.crop.pan_y = 0.5;
        // The source-index pre-warm belongs to the previous film (its
        // `.lwi` is for another file): stop a running one. Its thread
        // removes any partial index the killed child left behind.
        index_prewarm::stop_current();
        // Likewise the standalone HDR extraction: its tool reads the
        // previous movie, so stop it (and drop the shown line) on a switch.
        super::hdr_extract_pass::stop_current();
        // The film analysis (the Denoise page's "Analyze film") belongs to
        // the previous movie like the crop does: its verdict, ladder and
        // pictures describe another frame. Stop a running pass or master
        // batch, drop the whole state, and switch FFT3D off - a denoiser
        // tuned for another film is worse than none, and the grain table
        // follows the same gate. The analysis CACHE survives: re-analysing
        // this film later serves the stored fit and the recorded pick.
        let had_analysis = {
            let af = &self.encode.autofit;
            af.running || af.masters_busy || af.report.is_some() || af.error.is_some()
        };
        let denoise_on = self.encode.settings.filters.denoise.enabled;
        // Bump the old state's generation first (that is the cell the
        // running threads compare against), then kill, then replace.
        self.encode
            .autofit
            .pass_gen
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.cancel_autofit();
        self.encode.autofit = Default::default();
        self.encode.settings.filters.denoise.enabled = false;
        if had_analysis || denoise_on {
            self.push_log("denoise page: FFT3D off, film analysis reset for the new source");
        }
        self.encode.source = Some(path.clone());
        self.encode.info = None;
        self.encode.mkv_tracks = None;
        self.encode.probe_error = None;
        self.encode.done_msg = None;
        self.encode.output = default_output(&path, self.encode.settings.container);
        self.push_log(format!("opened {}", path.display()));
        self.probe_source(ctx, &path);
    }

    /// ffprobe the source on a worker thread (info card + fps for tests).
    fn probe_source(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(ffprobe) = essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffprobe.exe",
        ) else {
            self.encode.probe_error =
                Some("ffprobe not installed - use the Tools page".to_string());
            return;
        };
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let path = path.to_path_buf();
        self.push_log("probing source...");
        std::thread::spawn(move || {
            // mkvmerge numbers tracks per input and its ids are what the
            // mux command must name: scan the source once here (same
            // thread, quick) so the Encode-page preview mirrors the real
            // mkvmerge call.
            let mkvmerge = essencoder_tools::paths::tools_dir()
                .join("mkvmerge")
                .join("mkvmerge.exe");
            if mkvmerge.is_file() {
                if let Ok(out) = essencoder_runner::run_capture(
                    std::process::Command::new(&mkvmerge)
                        .args(["--ui-language", "en", "--identify", "-J"])
                        .arg(&path),
                ) {
                    let tracks = essencoder_core::encode::identify_tracks(
                        &String::from_utf8_lossy(&out.stdout),
                    );
                    if !tracks.is_empty() {
                        tx.send(WorkerEvent::MkvIdentify(tracks)).ok();
                        ctx.request_repaint();
                    }
                }
            }
            let result = probe_ffprobe(&ffprobe, &path);
            let event = match result {
                Ok(info) => WorkerEvent::Probe(Ok(Box::new(info))),
                Err(error) => WorkerEvent::Probe(Err(error)),
            };
            tx.send(event).ok();
            ctx.request_repaint();
        });
    }
}

/// Container level facts: name, size, length, overall bitrate, muxer.
fn file_card(ui: &mut egui::Ui, info: &VideoInfo) {
    theme::card(ui, |ui| {
        theme::section_header(ui, "File");
        egui::Grid::new("video_file")
            .num_columns(4)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                let format = if info.format_name.is_empty() {
                    "?".to_string()
                } else {
                    info.format_name.clone()
                };
                ui.label(format);
                ui.label(fmt_size(info.file_size_bytes));
                ui.label(format!("length {}", fmt_secs(info.duration_secs)));
                ui.label(
                    info.bit_rate_kbps
                        .map(|kbps| format!("{:.1} Mb/s overall", kbps as f64 / 1000.0))
                        .unwrap_or_else(|| "bitrate ?".to_string()),
                );
                ui.end_row();

                // The muxer is the one piece of provenance worth reading.
                let muxer = info
                    .format_tags
                    .iter()
                    .find(|(key, _)| {
                        let key = key.to_ascii_uppercase();
                        key == "MUXINGAPP" || key == "ENCODER" || key == "WRITING APP"
                    })
                    .map(|(_, value)| value.clone())
                    .unwrap_or_else(|| "muxer unknown".to_string());
                ui.weak(egui::RichText::new(muxer).small());
            });
        if !info.format_tags.is_empty() {
            ui.collapsing(
                format!("Container tags ({})", info.format_tags.len()),
                |ui| {
                    egui::Grid::new("video_format_tags")
                        .num_columns(2)
                        .spacing([12.0, 2.0])
                        .show(ui, |ui| {
                            for (key, value) in &info.format_tags {
                                ui.monospace(egui::RichText::new(key).small());
                                ui.monospace(egui::RichText::new(value).small());
                                ui.end_row();
                            }
                        });
                },
            );
        }
    });
}

/// The main video stream: what the encoder will actually receive.
fn video_card(ui: &mut egui::Ui, info: &VideoInfo) {
    theme::card(ui, |ui| {
        theme::section_header(ui, "Video stream");
        egui::Grid::new("video_stream")
            .num_columns(4)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                ui.label(theme::strong(format!(
                    "{}{}",
                    info.codec.to_uppercase(),
                    info.profile
                        .as_deref()
                        .map(|p| format!(" {p}"))
                        .unwrap_or_default()
                )));
                ui.label(theme::strong(format!(
                    "{} x {}",
                    info.width, info.height
                )));
                ui.label(format!("{:.3} fps", info.fps));
                ui.label(
                    info.frame_count
                        .map(|n| format!("{n} frames"))
                        .unwrap_or_else(|| "frame count ?".to_string()),
                );
                ui.end_row();

                // The siting is a separate fact from the subsampling: where a
                // chroma sample sits for the pixels it covers. Shown when the
                // file states it, because it is the one metadata our output
                // cannot repeat - AV1 leaves the field "unknown" (see
                // docs/chroma-siting.md, and the hover text says so).
                let siting = info
                    .chroma_siting_label()
                    .map(|s| format!(" - siting {s}"))
                    .unwrap_or_default();
                ui.label(format!(
                    "{} - {}-bit - {}{siting}",
                    info.chroma(),
                    info.bit_depth,
                    info.pix_fmt
                ))
                .on_hover_text(
                    "\"siting\" is where the chroma sample sits for the pixels it covers -\n\
                                     a label, not a resampling: nothing in the encode moves it.\n\
                                     AV1 has the same idea (chroma_sample_position), and SVT-AV1 leaves\n\
                                     it \"unknown\", so the output file will not repeat what the source\n\
                                     says. Harmless for progressive video.",
                );
                ui.label(
                    info.field_order
                        .as_deref()
                        .map(|f| {
                            if f == "progressive" {
                                "progressive".to_string()
                            } else {
                                format!("interlaced ({f})")
                            }
                        })
                        .unwrap_or_else(|| "field order ?".to_string()),
                );
                let dar = info
                    .display_aspect()
                    .map(|d| format!(" -> displays as {d}"))
                    .unwrap_or_default();
                ui.label(format!(
                    "pixel aspect {}{dar}",
                    info.sample_aspect_ratio.as_deref().unwrap_or("not set")
                ));
                ui.label(format!(
                    "ffprobe stream #{}",
                    info.stream_index.unwrap_or(0)
                ));
                ui.end_row();
                ui.weak(&info.color);
            });
    });
}

/// HDR / Dolby Vision metadata, including the mastering display when the
/// probe found it (that part lives in the decoded frames, not the container).
fn hdr_card(ui: &mut egui::Ui, info: &VideoInfo) {
    let hdr = &info.hdr;
    theme::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.colored_label(theme::info(), hdr.label());
            if hdr.hdr10_plus {
                ui.colored_label(theme::info(), "HDR10+ (dynamic metadata)");
            }
        });
        if let Some(p) = hdr.dovi_profile {
            // The compatibility id is the container's own claim: 0 = the
            // base layer is NOT readable as plain HDR10 (profiles 5, 7.0) -
            // saying "readable" there would contradict the P5 note below.
            let line = match hdr.dovi_bl_compatibility {
                Some(c) if c >= 1 => format!(
                    "Dolby Vision profile {p}: the base layer is readable by a plain HDR10 \
                     player (compatibility id {c})"
                ),
                Some(c) => format!(
                    "Dolby Vision profile {p}: the base layer is NOT readable as plain HDR10 - \
                     a Dolby Vision player is needed (compatibility id {c})"
                ),
                None => format!("Dolby Vision profile {p}"),
            };
            ui.label(line);
        }
        if let Some(md) = &hdr.mastering {
            // Units verified against the encoder's own parser (see
            // HdrMeta::build_args in core/src/encode.rs): coordinates are
            // in 0.00002 steps, luminance in 0.0001 cd/m2 steps.
            let c = |v: u16| (v as f64 / 50000.0).to_string();
            ui.label(format!(
                "mastering display - red ({},{})  green ({},{})  blue ({},{})  white ({},{})",
                c(md.r_x),
                c(md.r_y),
                c(md.g_x),
                c(md.g_y),
                c(md.b_x),
                c(md.b_y),
                c(md.wp_x),
                c(md.wp_y)
            ));
            ui.label(format!(
                "mastering luminance {} - {} cd/m2",
                md.min_luminance as f64 / 10000.0,
                md.max_luminance as f64 / 10000.0
            ));
        }
        if hdr.max_cll > 0 || hdr.max_fall > 0 {
            ui.label(format!(
                "content light level - MaxCLL {} / MaxFALL {} cd/m2",
                hdr.max_cll, hdr.max_fall
            ));
        }
        if hdr.dovi_p5() {
            // The P5 passthrough (AGENTS.md item 31): the RPU goes into the
            // output untouched and mkvmerge writes the container's Dolby
            // Vision record, so a DV-capable player converts the colors at
            // render time. Others would show a color cast - worth the orange
            // line, and it belongs inside the HDR card it qualifies.
            ui.colored_label(
                theme::warning(),
                "Dolby Vision Profile 5: the DV layer is embedded untouched - the \
                 result shows correct colors only on a Dolby Vision-capable player \
                 (MPC Video Renderer, mpv, a DV TV); other players show a color \
                 cast. Keep the MKV container and install mkvmerge on the Tools \
                 page: it writes the Dolby Vision record the player looks for.",
            );
        }
    });
}

/// Audio or subtitle tracks, one row each. Every column of a row is a
/// fixed-width cell (`theme::cell_label`, elided, full text in the
/// tooltip), so the row's width is exactly the sum of the cells and the
/// card can never outgrow its column - a `Grid` measured the monospace
/// column unconstrained, and the card then overflowed the half-page
/// column into its neighbour, which made the two cards touch (0.8.6
/// field report).
fn tracks_card(ui: &mut egui::Ui, title: &str, tracks: &[Track], fate: &str) {
    theme::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(theme::title(title));
            ui.weak(format!("{}", tracks.len()));
        });
        if tracks.is_empty() {
            ui.weak("none in this file");
            return;
        }
        let w_idx = 36.0;
        let w_fate = 205.0;
        let row_fixed = w_idx + w_fate + 2.0 * ui.spacing().item_spacing.x;
        let w_desc = (ui.available_width() - row_fixed).max(100.0);
        for track in tracks {
            ui.horizontal(|ui| {
                theme::cell_label(
                    ui,
                    w_idx,
                    egui::RichText::new(format!("#{}", track.index)).monospace(),
                );
                theme::cell_label(ui, w_desc, track.describe()).on_hover_text(track.describe());
                theme::cell_label(ui, w_fate, egui::RichText::new(fate).weak().small())
                    .on_hover_text(fate);
            });
        }
    });
}

/// The chapter list, as a card (it sat outside every card up to 0.5.0,
/// a bare collapse among raised blocks). Now it can share a row with the
/// subtitle tracks, which is why the titles truncate: the card may be half
/// the page wide. It grows as tall as its list (0.6.2 field report: an
/// inner 220 px scroll area made the card stop short next to the full
/// subtitle list) - the page's own scroll is the one that reaches the end.
fn chapters_card(ui: &mut egui::Ui, info: &VideoInfo) {
    if info.chapters.is_empty() {
        return;
    }
    theme::card(ui, |ui| {
        ui.horizontal(|ui| {
            theme::section_header(ui, "Chapters");
            ui.weak(format!("{}", info.chapters.len()));
        });
        // The title is a bounded cell (see tracks_card): a plain label is
        // measured unconstrained and the card then grows past the window.
        let w_title = (ui.available_width() - 116.0).max(80.0);
        for (i, chapter) in info.chapters.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.monospace(format!("{:>2}", i + 1));
                ui.monospace(fmt_secs(chapter.start_secs));
                let title = chapter
                    .title
                    .clone()
                    .unwrap_or_else(|| "(untitled)".to_string());
                theme::cell_label(ui, w_title, title.clone()).on_hover_text(title);
            });
        }
    });
}

/// "1.23 GB" / "842 MB" / "size ?" when the probe has no size.
fn fmt_size(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "size ?".to_string();
    };
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// The shared LSMAS source index of the loaded film and its background
/// pre-warm: a real percent/fps/ETA bar while building (with Cancel),
/// "ready" when warm, and an honest plain line when nothing will build
/// it automatically (no VapourSynth, or the pre-warm was stopped).
fn index_row(ui: &mut egui::Ui, source: &Path) {
    let slot = index_prewarm::active_slot().filter(|s| s.source() == source);
    ui.horizontal(|ui| {
        ui.label("Source index:").on_hover_text(
            "EssenCoder builds the shared LSMAS source index in the \
                 background when a film is opened, so the first encode \
                 starts at full speed. Every later run reuses it; it is \
                 cleared on the Tools page.",
        );
        match slot {
            Some(slot) if !slot.done() => {
                let st = slot.row();
                if st.percent > 0 {
                    ui.add(
                        egui::ProgressBar::new(st.percent as f32 / 100.0)
                            .desired_width(140.0)
                            .text(format!("{}%", st.percent)),
                    );
                } else {
                    ui.weak("starting...");
                }
                let mut bits: Vec<String> = Vec::new();
                if let (Some(done), Some(total)) = (st.frames_done, st.frames_total) {
                    bits.push(format!("{done} / {total}"));
                }
                if st.fps > 0.5 {
                    bits.push(format!("{:.0} fps", st.fps));
                }
                if let Some(eta) = st.eta_secs {
                    bits.push(format!("ETA {}", fmt_secs(eta)));
                }
                ui.weak(bits.join("  "));
                if ui
                    .button("Cancel")
                    .on_hover_text("stop the index build (it resumes at the next encode)")
                    .clicked()
                {
                    slot.request_cancel();
                }
                // Percent lines are minutes apart on a slow disk; the
                // ETA and the bar must still move between them.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(1000));
            }
            Some(slot) => {
                match slot.row().finished {
                    Some(Ok(_)) => ui.weak("ready"),
                    Some(Err(ref why)) if why == "cancelled" => {
                        ui.weak("cancelled - the first encode will build it")
                    }
                    Some(Err(why)) => {
                        ui.colored_label(theme::warning(), format!("pre-warm failed: {why}"))
                    }
                    None => ui.weak("ready"),
                };
            }
            None => {
                if super::lsmas_index_file(source).is_some_and(|p| p.exists()) {
                    ui.weak("ready");
                } else if super::vapoursynth_paths().is_none() {
                    ui.weak("not started - the VapourSynth bundle in tools/ is missing");
                } else {
                    ui.weak("will be built at the first encode");
                }
            }
        };
    });
}
