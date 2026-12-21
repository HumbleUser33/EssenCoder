//! Progress-lane widgets and texts shared by the Encode page and the
//! queue row: the one-line status strings (pure, unit-tested), the grain
//! lane's bar, and the pre-stage bar with its sweep.

use eframe::egui;
use essencoder_core::filters::{FilterOrder, FilterSettings};
use essencoder_core::progress::EncodeProgress;

use crate::theme;

/// Duration label: `1:23` under an hour, `1h 02m` above, `-` for
/// unknown / negative (an ETA that cannot be computed).
pub(crate) fn fmt_secs(total: f64) -> String {
    if !total.is_finite() || total <= 0.0 {
        return "-".to_string();
    }
    let (h, m, s) = (
        (total / 3600.0).floor() as u64,
        ((total / 60.0) % 60.0).floor() as u64,
        (total % 60.0).floor() as u64,
    );
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Sweep of an indeterminate bar: one lap per 1.5 s of wall clock. Every
/// sweep in the app rides this helper, so two bars side by side animate in
/// step and the period lives in exactly one place.
pub(crate) fn sweep_frac(ui: &egui::Ui) -> f32 {
    (ui.input(|i| i.time) as f32 % 1.5) / 1.5
}

/// One progress lane: a bar with a text, its own fill, and an optional
/// fixed width. Every lane in the app (main bar excepted - it owns the
/// page width) draws through here, so lanes stay the same widget and only
/// differ in fraction, label and colour token.
fn lane_bar(ui: &mut egui::Ui, frac: f32, text: String, fill: egui::Color32, width: Option<f32>) {
    let mut bar = egui::ProgressBar::new(frac).text(text).fill(fill);
    if let Some(w) = width {
        bar = bar.desired_width(w);
    }
    ui.add(bar);
}

/// The grain lane's bar: shown while an overlapped pre-analysis runs
/// (and frozen where it stopped once it finished, until the job ends).
/// Same wording as the main bar, and its own muted amber fill: warm like
/// the theme, yet apart from the main bar's fill it runs under and from
/// the audio lane's green (theme::lane_grain).
pub(crate) fn grain_progress_ui(ui: &mut egui::Ui, p: EncodeProgress, width: Option<f32>) {
    let (total, done) = (p.frames_total, p.frames_done);
    if p.stage == essencoder_core::progress::ProgressStage::GrainScenes && total == 0 {
        // Feed start-up: the frames normally arrive through the app's own
        // vspipe pipe (item 64), and neither the pipe's first frame nor
        // the fallback's own index-build shows a counter yet. Sweep - and
        // say which phase this is. From the tool's first progress line on
        // (`SVT_SCD_PROGRESS`, `fgtable::scd_progress_line`) this same
        // lane renders the real counter below.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(90));
        let frac = sweep_frac(ui);
        lane_bar(
            ui,
            frac,
            "grain analysis - scene cuts: preparing the source feed".to_string(),
            theme::lane_grain(),
            width,
        );
        return;
    }
    if total == 0 {
        // No counter to build a bar from: plain text (like the main bar).
        ui.label(progress_text(&p, total, done));
        return;
    }
    let frac = (done as f32 / total as f32).min(1.0);
    lane_bar(
        ui,
        frac,
        progress_text(&p, total, done),
        theme::lane_grain(),
        width,
    );
}

/// The audio lane's bar: the standalone Opus encode (Audio page) or the
/// one a video job runs beside the encoder. Steps are the per-track stages
/// (FLAC / measure / Opus), so the label carries the track. `progress` is
/// the pass's live fraction (ffmpeg positions, see `audio_pass`); 0.0
/// means "not known yet" and the bar falls back to done/total steps.
pub(crate) fn audio_progress_ui(
    ui: &mut egui::Ui,
    done: usize,
    total: usize,
    progress: f64,
    label: &str,
    width: Option<f32>,
) {
    let fraction = if progress > 0.0 {
        (progress as f32).clamp(0.02, 1.0)
    } else if total == 0 {
        0.05
    } else {
        (done as f32 / total as f32).clamp(0.02, 1.0)
    };
    lane_bar(
        ui,
        fraction,
        format!("audio - {label}"),
        theme::lane_warm(),
        width,
    );
}

/// Label of a preparation stage: what runs, and for how long. Indexing
/// with its live counter (LSMAS percents) adds frames + measured fps, or
/// a plain percent when the frame total is unknown; HDR extraction stays
/// silent (its tool reports nothing on a pipe - see `ProgressStage`).
pub(crate) fn pre_stage_text(p: &EncodeProgress, elapsed_s: u64) -> String {
    let what = match p.stage {
        essencoder_core::progress::ProgressStage::HdrExtract => {
            "extracting the Dolby Vision / HDR10+ metadata"
        }
        essencoder_core::progress::ProgressStage::Indexing if p.first_run => {
            "building the source index (first run only)"
        }
        essencoder_core::progress::ProgressStage::Indexing => "checking the source index",
        // Not reached: only the pre-stages render through here.
        _ => "preparing",
    };
    if p.stage == essencoder_core::progress::ProgressStage::Indexing && p.frames_total > 0 {
        if p.frames_total == 100 {
            // Percent-only mode (no ffprobe frame count).
            return format!("{what} - {}% - {elapsed_s} s", p.frames_done);
        }
        let fps_part = if p.fps > 0.0 {
            format!(" @ {:.0} fps", p.fps)
        } else {
            String::new()
        };
        return format!(
            "{what} - {}/{} frames{fps_part} - {elapsed_s} s",
            p.frames_done, p.frames_total
        );
    }
    format!("{what} - {elapsed_s} s")
}

/// Draws the bar of a preparation stage. Indexing reports a real percent
/// as soon as the `.lwi` build starts (see `filters::lsmas_index_percent`)
/// and gets a determinate bar from that first line. What has no counter -
/// HDR extraction, and indexing before its first line or on a warm re-
/// check - gets the sweep so the bar never sits frozen: a slow first
/// index (minutes on a big file) then visibly works, and Cancel - which
/// now reaches these children - is clearly aimed at something live.
pub(crate) fn pre_stage_ui(ui: &mut egui::Ui, p: &EncodeProgress, elapsed_s: u64) {
    // A sweep or a ticking seconds label needs its own repaint; a live
    // percent repaints when its event lands, but the seconds keep moving
    // between events, so ask either way.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(90));
    let live = p.frames_total > 0;
    let frac = if live {
        (p.frames_done as f32 / p.frames_total as f32).min(1.0)
    } else {
        sweep_frac(ui)
    };
    lane_bar(
        ui,
        frac,
        pre_stage_text(p, elapsed_s),
        theme::lane_cool(live),
        None,
    );
}

/// The one word in front of a running bar's label while the user's pause
/// holds the encoder (`""` when it runs). Shared so the Encode page and its
/// queue row can never disagree about whether a job is frozen. Only the
/// final encode can be frozen (`runner::suspend_pid` targets that process),
/// so the word is tied to that stage: an analysis or a pre-stage label must
/// never read "paused".
pub(crate) fn paused_word(p: &EncodeProgress, paused: bool) -> &'static str {
    if paused && p.stage == essencoder_core::progress::ProgressStage::Encode {
        "paused - "
    } else {
        ""
    }
}

/// One-line progress text shared by the Encode page and its queue. Analysis
/// stages (Auto-Boost metrics) have no output bitrate, and a speed of 0
/// renders as "-" rather than a nonsense ETA.
pub(crate) fn progress_text(p: &EncodeProgress, total: u64, done: u64) -> String {
    if p.stage == essencoder_core::progress::ProgressStage::GrainTable && total == 0 {
        // No counter to show (no y4m feed): say so instead of a frozen 0%.
        return "analyzing grain table (pre-analysis) - reading every frame, please wait"
            .to_string();
    }
    if p.stage == essencoder_core::progress::ProgressStage::GrainScenes && total == 0 {
        // The feed has not delivered frame 0 yet: the pipe must start its
        // decoder (or the file-mode fallback rebuild its own index -
        // minutes on a 30 GB movie), and the tool prints nothing before
        // the frame loop.
        return "detecting scene cuts - preparing the source feed (the counter starts after)"
            .to_string();
    }
    let stage_label = match p.stage {
        essencoder_core::progress::ProgressStage::FastPass => " (fast pass)",
        essencoder_core::progress::ProgressStage::Scoring => " (scoring)",
        essencoder_core::progress::ProgressStage::GrainTable => " (grain table)",
        essencoder_core::progress::ProgressStage::GrainScenes => " (scene cuts)",
        _ => "",
    };
    let total_text = if total > 0 {
        total.to_string()
    } else {
        "?".to_string()
    };
    let eta = if p.fps > 0.0 && total > done {
        fmt_secs((total - done) as f64 / p.fps)
    } else if total != 0 && total <= done {
        "0:00".to_string()
    } else {
        fmt_secs(-1.0)
    };
    if p.is_analysis {
        format!(
            "analyzing{stage_label} {done} / {total_text} frames    {:.1} fps    ETA {eta}",
            p.fps
        )
    } else {
        format!(
            "{done} / {total_text} frames    {:.1} fps    {:.0} kb/s    {:.1} MB    ETA {eta}",
            p.fps, p.kbps, p.size_mb
        )
    }
}

/// One-line summary of the active filters, shown on the Encode page.
pub(crate) fn describe_filters(f: &FilterSettings, src: Option<(u32, u32)>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if f.crop.is_active() {
        parts.push(format!(
            "crop L{} T{} R{} B{}",
            f.crop.left, f.crop.top, f.crop.right, f.crop.bottom
        ));
    }
    if f.denoise.enabled {
        parts.push(format!("FFT3D denoise (sigma {:.2})", f.denoise.sigma));
    }
    if f.resize.enabled {
        let (w, h) = match src {
            Some((sw, sh)) if sw > 0 && sh > 0 => f.output_size(sw, sh),
            _ => (f.resize.width, f.resize.height),
        };
        parts.push(format!("{:?} resize to {}x{}", f.resize.kernel, w, h));
    }
    let mut s = parts.join(" + ");
    if f.denoise.enabled && f.resize.enabled {
        s.push_str(match f.order {
            FilterOrder::DenoiseFirst => " (denoise first)",
            FilterOrder::ResizeFirst => " (resize first)",
        });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(fmt_secs(-1.0), "-");
        assert_eq!(fmt_secs(9.5), "0:09");
        assert_eq!(fmt_secs(83.0), "1:23");
        assert_eq!(fmt_secs(3723.0), "1h 02m");
    }

    #[test]
    fn only_the_final_encode_reads_as_paused() {
        use essencoder_core::progress::ProgressStage;
        // The word rides on the label the Encode page and its queue share.
        let enc = essencoder_core::progress::stage_start(500, ProgressStage::Encode);
        assert_eq!(paused_word(&enc, false), "");
        assert_eq!(paused_word(&enc, true), "paused - ");
        // An analysis stage is never the frozen process (the pause button is
        // dead while they run), so it must never read as paused.
        for stage in [
            ProgressStage::FastPass,
            ProgressStage::Scoring,
            ProgressStage::GrainTable,
            ProgressStage::GrainScenes,
            ProgressStage::HdrExtract,
            ProgressStage::Indexing,
        ] {
            assert_eq!(
                paused_word(&essencoder_core::progress::stage_start(500, stage), true),
                "",
                "{stage:?} must not read as paused"
            );
        }
    }

    #[test]
    fn progress_text_analysis_has_no_bitrate() {
        let p = EncodeProgress {
            frames_done: 210,
            frames_total: 1238,
            fps: 42.5,
            kbps: 0.0,
            size_mb: 0.0,
            is_analysis: true,
            ..Default::default()
        };
        let t = progress_text(&p, 1238, 210);
        assert!(t.starts_with("analyzing 210 / 1238 frames"), "{t}");
        assert!(!t.contains("kb/s"), "{t}");
        assert!(t.contains("ETA 0:24"), "{t}");
    }

    #[test]
    fn progress_text_labels_each_analysis_stage() {
        use essencoder_core::progress::ProgressStage;
        let p = essencoder_core::progress::stage_start(1507, ProgressStage::FastPass);
        let mut running = p;
        running.frames_done = 900;
        running.fps = 64.0;
        let t = progress_text(&running, 1507, 900);
        assert!(
            t.starts_with("analyzing (fast pass) 900 / 1507 frames"),
            "{t}"
        );
        let p = essencoder_core::progress::stage_start(503, ProgressStage::Scoring);
        let mut running = p;
        running.frames_done = 300;
        running.fps = 35.0;
        let t = progress_text(&running, 503, 300);
        assert!(t.starts_with("analyzing (scoring) 300 / 503 frames"), "{t}");
        // Grain table: counted by the y4m feed, so a normal analysis line.
        let mut running = essencoder_core::progress::stage_start(1507, ProgressStage::GrainTable);
        running.frames_done = 600;
        running.fps = 33.0;
        let t = progress_text(&running, 1507, 600);
        assert!(
            t.starts_with("analyzing (grain table) 600 / 1507 frames"),
            "{t}"
        );
        // With no feed to count on (FFMS2 file read): plain text, no
        // misleading zero counts.
        let t = progress_text(
            &essencoder_core::progress::stage_start(0, ProgressStage::GrainTable),
            0,
            0,
        );
        assert!(t.starts_with("analyzing grain table"), "{t}");
        assert!(!t.contains('/'), "{t}");
        assert!(!t.contains("ETA"), "{t}");
        // Scene cuts: real counts once SVT_SCD_PROGRESS drives them...
        let mut running =
            essencoder_core::progress::stage_start(266165, ProgressStage::GrainScenes);
        running.frames_done = 4067;
        running.fps = 77.58;
        let t = progress_text(&running, 266165, 4067);
        assert!(
            t.starts_with("analyzing (scene cuts) 4067 / 266165 frames"),
            "{t}"
        );
        // ... and an honest indexing line before the tool's first one.
        let t = progress_text(
            &essencoder_core::progress::stage_start(0, ProgressStage::GrainScenes),
            0,
            0,
        );
        assert!(t.starts_with("detecting scene cuts - preparing"), "{t}");
        assert!(!t.contains("ETA"), "{t}");
    }

    #[test]
    fn progress_text_zero_speed_never_fakes_an_eta() {
        let p = EncodeProgress {
            frames_done: 210,
            frames_total: 1238,
            fps: 0.0,
            kbps: 0.0,
            size_mb: 0.0,
            is_analysis: false,
            ..Default::default()
        };
        assert!(progress_text(&p, 1238, 210).ends_with("ETA -"));
    }

    #[test]
    fn progress_text_unknown_total_does_not_underflow() {
        let p = EncodeProgress {
            frames_done: 452,
            frames_total: 0,
            fps: 7.8,
            kbps: 1200.0,
            size_mb: 14.9,
            is_analysis: false,
            ..Default::default()
        };
        let t = progress_text(&p, 0, 452);
        assert!(t.starts_with("452 / ? frames"), "{t}");
    }
}
