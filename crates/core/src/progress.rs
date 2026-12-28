//! Tolerant parser for the encoder progress lines on stderr.
//!
//! Verified format of v4.3.1-fast (`--progress 2`, one line per update,
//! rewritten on the same line with `\r`):
//!
//! ```text
//! Encoding:   30/30 Frames @ 21.39 fps | 3284.38 kb/s | Size: 0.51 MB [0.51 MB] | Time: 0:00:01 [-0:00:00]
//! ```
//!
//! With a piped input of unknown length (vspipe, no `--frames`) the encoder
//! omits the total: `Encoding:  452 Frames @ 7.80 fps | ...` - parsed with
//! `frames_total = 0`.
//!
//! The parser is deliberately forgiving: a format change should degrade to
//! "no progress" instead of breaking the encode.
use serde::{Deserialize, Serialize};

/// Which stage a progress event belongs to, so the UI can say what is
/// running and render stages without usable progress differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProgressStage {
    /// The real encode (final pass).
    #[default]
    Encode,
    /// Auto-Boost fast pass (encoder analyzing at a fast speed).
    FastPass,
    /// Auto-Boost metric scoring (measures one sampled frame in N).
    Scoring,
    /// Grain-table pre-analysis: the tool prints nothing per frame, so
    /// there is nothing a progress bar could show.
    GrainTable,
    /// The scene-cut pre-pass (`SvtScdEssential`) beside the grain-table
    /// estimation. Its frames normally come from the app's own vspipe
    /// feed (the raw-source `.vpy` on the shared `.lwi`, item 64); the
    /// file-mode fallback re-opens the source with FFMS2 and re-indexes
    /// it (minutes on a movie). Neither mode prints anything before the
    /// frame loop, unless the app sets `SVT_SCD_PROGRESS=1` (see
    /// `fgtable::scd_progress_line`) - so the lane sweeps until the
    /// first line arrives, then shows real frames.
    GrainScenes,
    /// Dynamic HDR metadata extraction (`dovi_tool` / `hdr10plus_tool`).
    /// One silent child process: their progress bars hide themselves when
    /// stderr is a pipe (indicatif, verified with dovi_tool 2.3.4 and 2.3.5:
    /// nothing
    /// at all reaches the pipe, and upstream offers no flag to force it),
    /// so this stage has no counters - an animated bar.
    HdrExtract,
    /// Source indexing: the `vspipe --info` that builds the shared LSMAS
    /// `.lwi` before the first real pass (fast on a warm index, slow on
    /// the first run - see `EncodeProgress::first_run`). LSMAS *does*
    /// report a real percent on a pipe (`filters::lsmas_index_percent`),
    /// so a building index drives a determinate bar.
    Indexing,
}

impl ProgressStage {
    /// The preparation stages: children that start before any counted
    /// work. Indexing reports a live percent while it builds (see
    /// `indexing_progress`); HDR extraction stays silent (its tool hides
    /// its progress on a pipe) - the UI sweeps those without a counter.
    pub fn is_pre_stage(self) -> bool {
        matches!(self, Self::HdrExtract | Self::Indexing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct EncodeProgress {
    pub frames_done: u64,
    /// 0 when the encoder does not know the total.
    pub frames_total: u64,
    pub fps: f64,
    /// Instantaneous output bitrate in kilobits/s.
    pub kbps: f64,
    /// Output size in megabytes.
    pub size_mb: f64,
    /// True for analysis stages (Auto-Boost fast/metrics pass): no meaningful
    /// bitrate, speed is computed from wall-clock time by the caller.
    #[serde(default)]
    pub is_analysis: bool,
    /// Which stage emitted the event (labels the UI).
    #[serde(default)]
    pub stage: ProgressStage,
    /// True when an `Indexing` stage found no `.lwi` yet: the label says
    /// the first index build takes a while (a warm one is a second).
    #[serde(default)]
    pub first_run: bool,
}

/// A synthetic event marking the start of a stage (0 frames done, speed
/// unknown). Sent at the boundaries between the Auto-Boost stages, the
/// grain-table analysis and the final encode, so the UI never keeps a
/// stale state (e.g. "analyzing" with the previous stage's totals) while
/// the next stage spins up and emits its first real progress line.
pub fn stage_start(frames_total: u64, stage: ProgressStage) -> EncodeProgress {
    EncodeProgress {
        frames_done: 0,
        frames_total,
        fps: 0.0,
        kbps: 0.0,
        size_mb: 0.0,
        is_analysis: stage != ProgressStage::Encode,
        stage,
        first_run: false,
    }
}

/// `stage_start` for an indexing stage that found no `.lwi` yet: the UI
/// label warns that this first build takes a while.
pub fn stage_start_first_run(frames_total: u64, stage: ProgressStage) -> EncodeProgress {
    EncodeProgress {
        first_run: true,
        ..stage_start(frames_total, stage)
    }
}

/// One live update of a building LSMAS index: the percent its stderr line
/// just reported (see `filters::lsmas_index_percent`). With the source's
/// frame count the bar carries real frames and the caller's measured fps;
/// without it the pair carries the percent itself (`frames_total = 100`),
/// which the UI renders as a plain "37%".
pub fn indexing_progress(
    percent: u8,
    frame_total: Option<u64>,
    fps: f64,
    first_run: bool,
) -> EncodeProgress {
    let (frames_done, frames_total) = match frame_total {
        Some(total) if total > 0 => (total * u64::from(percent) / 100, total),
        _ => (u64::from(percent), 100),
    };
    EncodeProgress {
        frames_done,
        frames_total,
        fps,
        is_analysis: true,
        stage: ProgressStage::Indexing,
        first_run,
        ..Default::default()
    }
}

/// Returns Some for a progress line, None for anything else.
pub fn parse_progress_line(line: &str) -> Option<EncodeProgress> {
    let line = line.trim();
    if !line.starts_with("Encoding:") {
        return None;
    }
    let (frames_done, frames_total) = parse_fraction(line)?;
    // Speed unit is "fps", or "fpm" (frames per minute) early in slow runs.
    let fps = match parse_token_before(line, "fps") {
        Some(v) => v,
        None => parse_token_before(line, "fpm")? / 60.0,
    };
    let kbps = parse_token_before(line, "kb/s")?;
    // "Size: 0.51 MB" - the bracketed value is the same at the end, ignore.
    let size_mb = line
        .split_once("Size:")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    Some(EncodeProgress {
        frames_done,
        frames_total,
        fps,
        kbps,
        size_mb,
        is_analysis: false,
        stage: ProgressStage::default(),
        first_run: false,
    })
}

/// Extracts the "30/30" preceding "Frames". With a frame-count-less input
/// (vspipe's y4m pipe, no `--frames`) the encoder prints only "452 Frames" -
/// that parses with `frames_total = 0`, and the UI falls back to the total
/// hinted by the vspipe `--info` preflight.
fn parse_fraction(line: &str) -> Option<(u64, u64)> {
    let idx = line.find("Frames")?;
    let before = line[..idx].trim_end();
    let token = before.split_whitespace().next_back()?;
    if let Some((done, total)) = token.split_once('/') {
        Some((done.parse().ok()?, total.parse().ok()?))
    } else {
        Some((token.parse().ok()?, 0))
    }
}

/// Extracts the number immediately before `unit` ("fps", "kb/s").
fn parse_token_before(line: &str, unit: &str) -> Option<f64> {
    let idx = line.find(unit)?;
    let before = line[..idx].trim_end();
    let token = before.split_whitespace().next_back()?;
    token.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_v431_line() {
        let line = "Encoding:   30/30 Frames @ 21.39 fps | 3284.38 kb/s | Size: 0.51 MB [0.51 MB] | Time: 0:00:01 [-0:00:00]";
        let p = parse_progress_line(line).unwrap();
        assert_eq!(p.frames_done, 30);
        assert_eq!(p.frames_total, 30);
        assert_eq!(p.fps, 21.39);
        assert_eq!(p.kbps, 3284.38);
        assert_eq!(p.size_mb, 0.51);
    }

    #[test]
    fn parses_big_values() {
        let line = "Encoding: 1142/1142 Frames @ 7.19 fps | 11853.02 kb/s | Size: 412.77 MB [412.77 MB] | Time: 2:11:03 [0:00:00]";
        let p = parse_progress_line(line).unwrap();
        assert_eq!(p.frames_done, 1142);
        assert_eq!(p.fps, 7.19);
        assert_eq!(p.size_mb, 412.77);
    }

    #[test]
    fn ignores_other_lines() {
        assert!(parse_progress_line("Svt[info]: SVT [version]: xxx").is_none());
        assert!(parse_progress_line("").is_none());
        assert!(parse_progress_line("Encoding: garbage").is_none());
        assert!(parse_progress_line("Encoding: NaN Frames @ 1 fps").is_none());
    }

    #[test]
    fn parses_pipe_line_without_total() {
        // Piped y4m input with unknown length: no "done/total", just "452".
        let line =
            "Encoding:  452 Frames @ 7.80 fps | 4559.92 kb/s | Size: 14.91 MB | Time: 0:00:58";
        let p = parse_progress_line(line).unwrap();
        assert_eq!(p.frames_done, 452);
        assert_eq!(p.frames_total, 0);
        assert_eq!(p.fps, 7.80);
        assert_eq!(p.kbps, 4559.92);
        assert_eq!(p.size_mb, 14.91);
    }

    #[test]
    fn parses_pipe_run_lines_from_user_log() {
        // Frames-per-minute unit lines: the encoder shows fpm while slow.
        let fpm = "Encoding:    1/240 Frames @ 6.65 fpm | 192.10 kb/s | Size: 0.14 MB [33.89 MB] | Time: 0:00:09 [-0:35:56]";
        let p = parse_progress_line(fpm).unwrap();
        assert_eq!(p.frames_done, 1);
        assert_eq!(p.frames_total, 240);
        assert!((p.fps - 6.65 / 60.0).abs() < 1e-9);
        let fps = "Encoding:  102/240 Frames @ 6.15 fps | 515.54 kb/s | Size: 0.65 MB [1.52 MB] | Time: 0:00:17 [-0:00:22]";
        let p = parse_progress_line(fps).unwrap();
        assert_eq!(p.frames_done, 102);
        assert_eq!(p.fps, 6.15);
    }

    #[test]
    fn pre_stage_knows_the_silent_stages() {
        // The preparation stages have no counters: the UI animates them.
        assert!(ProgressStage::HdrExtract.is_pre_stage());
        assert!(ProgressStage::Indexing.is_pre_stage());
        // Everything else reports frames and keeps the counted bar.
        assert!(!ProgressStage::Encode.is_pre_stage());
        assert!(!ProgressStage::FastPass.is_pre_stage());
        assert!(!ProgressStage::Scoring.is_pre_stage());
        assert!(!ProgressStage::GrainTable.is_pre_stage());
        // The scene-cut sweep belongs to the grain lane, not the
        // preparation lane under it.
        assert!(!ProgressStage::GrainScenes.is_pre_stage());
        // A pre-stage start is an analysis event with no frame to show.
        let p = stage_start(0, ProgressStage::Indexing);
        assert!(p.is_analysis && p.stage.is_pre_stage() && !p.first_run);
        // The first-run flag survives the serde round trip a queue job makes.
        let first = stage_start_first_run(0, ProgressStage::Indexing);
        assert!(first.first_run);
        let json = serde_json::to_string(&first).unwrap();
        let back: EncodeProgress = serde_json::from_str(&json).unwrap();
        assert_eq!(back, first);
        // Older files without the field still load (default false).
        let legacy: EncodeProgress = serde_json::from_str(r#"{"frames_done": 3, "frames_total": 9, "fps": 1.0, "kbps": 0.0, "size_mb": 0.0, "is_analysis": true, "stage": "Indexing"}"#).unwrap();
        assert_eq!(legacy.stage, ProgressStage::Indexing);
        assert!(!legacy.first_run);
    }

    #[test]
    fn indexing_progress_maps_the_lsmas_percent() {
        // With the source's frame count: real frames, caller's fps.
        let p = indexing_progress(37, Some(1000), 456.7, true);
        assert_eq!((p.frames_done, p.frames_total), (370, 1000));
        assert_eq!(p.fps, 456.7);
        assert!(p.is_analysis && p.first_run && p.stage.is_pre_stage());
        // Without it: the percent itself, rendered as a plain percentage.
        let p = indexing_progress(45, None, 0.0, false);
        assert_eq!((p.frames_done, p.frames_total), (45, 100));
        // A zero probe count must not divide into a zero bar.
        let p = indexing_progress(80, Some(0), 0.0, false);
        assert_eq!((p.frames_done, p.frames_total), (80, 100));
        // 100 % lands exactly on the full bar.
        let p = indexing_progress(100, Some(1234), 900.0, true);
        assert_eq!((p.frames_done, p.frames_total), (1234, 1234));
    }

    #[test]
    fn stage_start_marks_the_boundary() {
        let p = stage_start(1507, ProgressStage::FastPass);
        assert_eq!((p.frames_done, p.frames_total), (0, 1507));
        assert!(p.is_analysis);
        assert_eq!(p.stage, ProgressStage::FastPass);
        let final_reset = stage_start(1507, ProgressStage::Encode);
        assert!(!final_reset.is_analysis);
        // Zero speed must render as "-" in the UI, never a fake ETA
        // (covered by progress_text_zero_speed_never_fakes_an_eta).
        assert_eq!(final_reset.fps, 0.0);
    }

    #[test]
    fn grain_table_stage_is_analysis_without_counts() {
        let p = stage_start(1507, ProgressStage::GrainTable);
        assert!(p.is_analysis);
        assert_eq!(p.stage, ProgressStage::GrainTable);
        // Old serialized events without the field still deserialize.
        let old = r#"{"frames_done":9,"frames_total":20,"fps":1.0,"kbps":0.0,"size_mb":0.0}"#;
        let p: EncodeProgress = serde_json::from_str(old).unwrap();
        assert_eq!(p.stage, ProgressStage::Encode);
    }

    #[test]
    fn missing_fields_degrade_not_panic() {
        // No "Size:" part (future format?) -> size 0, still usable.
        let line = "Encoding: 5/100 Frames @ 12.0 fps | 900.0 kb/s";
        let p = parse_progress_line(line).unwrap();
        assert_eq!(p.frames_done, 5);
        assert_eq!(p.frames_total, 100);
        assert_eq!(p.size_mb, 0.0);
    }
}
