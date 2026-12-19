//! Film grain TABLE pre-analysis: `SvtFgEssential` (+ `SvtScdEssential`).
//!
//! Instead of the encoder's in-pass grain modes, a separate fast pass
//! analyses the source and writes an AV1 film-grain table
//! (`filmgrn1` format), which the encoder embeds with `--fgs-table`
//! alone (verified: grain is synthesized with no `--film-grain` flag,
//! SvtAv1EncApp v4.3.1-fast + SvtFgEssential v1.1.0, 2026-12-06).
//!
//! Two analysis modes, both verified end-to-end:
//! - **Auto** (`--strength -1`): estimates grain from the source; the
//!   source goes in as a file (FFMS2) or as a y4m pipe (the VapourSynth
//!   geometry-only path - the denoiser is deliberately excluded, the
//!   grain must be measured before it), with `SvtScdEssential` scene
//!   cuts for clean per-scene estimation (the recommended upstream
//!   combination).
//! - **Diff** (`--target`, upstream WIP): grain = a grainy `--source`
//!   minus an externally denoised copy (`--target`). FFMS2 and pipes
//!   cannot be mixed between the two inputs ("Source and target bit
//!   depths differ" / "Only one ... may use FFMS2"), and a raw-pipe
//!   target is silently misread (16-bit storage). The only invocation
//!   that produced a correct table was the grainy original as a y4m
//!   pipe (`--source -`) plus the denoised side as a `.y4m` **file**
//!   target - so the encoded (denoised) video is converted first (an
//!   ffmpeg pass; the temp file costs frames*width*height*1.5*bytes,
//!   guarded by [`DIFF_REFERENCE_MAX_BYTES`]).
//!
//! A grain table is geometry-free (luminance -> amplitude curves), so
//! cropping/resizing the encode never invalidates it.

use std::path::Path;

/// Upper bound for the temporary `.y4m` reference of Diff mode (~40 GiB):
/// longer videos must be denoised and grain-modeled differently.
pub const DIFF_REFERENCE_MAX_BYTES: u64 = 40 * 1024 * 1024 * 1024;

/// Rough on-disk size of the raw `.y4m` reference written for Diff mode.
/// `bytes_per_sample` is 1 (8-bit) or 2 (10-bit, 16-bit storage).
pub fn reference_y4m_bytes(frames: u64, width: u64, height: u64, bytes_per_sample: u64) -> u64 {
    // 4:2:0 => 1.5 samples per pixel.
    frames
        .saturating_mul(width)
        .saturating_mul(height)
        .saturating_mul(3)
        .saturating_div(2)
        .saturating_mul(bytes_per_sample)
}

/// `SvtScdEssential [input] [output.cfg]` (positional; `-` = y4m pipe).
pub fn scd_args(input: &Path, cfg_out: &Path) -> Vec<String> {
    vec![input.display().to_string(), cfg_out.display().to_string()]
}

/// Environment variable that forces `SvtScdEssential`'s per-frame
/// progress onto stderr. The tool prints it only on a terminal unless
/// this is set (read before the tty check in `svt_scd_tool.c` of
/// Essential-v4.3.1: any value except 0/false/off, one line flushed to
/// stderr every 500 ms). Inside the app stderr is a pipe, so without it
/// a movie-long detection run shows nothing and reads as a hang.
pub const SCD_PROGRESS_ENV: &str = "SVT_SCD_PROGRESS";

/// Parses one `SvtScdEssential` progress line (measured v1.0.0):
///
/// ```text
/// [#####-----] 1234/266165  45.60 fps  elapsed 01:23  eta 05:31
/// ```
///
/// The speed is literally `-- fps` until the first frame lands (then
/// 0.0), and the total is `?` when the reader does not know the frame
/// count (never for FFMS2 file input). Returns `(frames_done, total,
/// fps)`, or None for every other line.
pub fn scd_progress_line(line: &str) -> Option<(u64, Option<u64>, f64)> {
    let mut done: Option<u64> = None;
    let mut total: Option<u64> = None;
    for token in line.split_whitespace() {
        let Some((head, tail)) = token.split_once('/') else {
            continue;
        };
        let Ok(frames) = head.parse::<u64>() else {
            continue;
        };
        done = Some(frames);
        total = match tail {
            "?" => None,
            other => other.parse::<u64>().ok(),
        };
        break;
    }
    let done = done?;
    // The speed sits in the token right before the " fps" unit; `--`
    // (or anything unparsable) reads as 0.0 = "no speed yet".
    let fps = line
        .split_once(" fps")
        .map(|(before, _)| {
            before
                .split_whitespace()
                .next_back()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        })
        .unwrap_or(0.0);
    Some((done, total, fps))
}

/// `SvtFgEssential` automatic estimation (`--strength -1`). `source` is
/// the file or `-` (y4m on stdin); `keyframes` is a `SvtScdEssential`
/// config file so estimation resets on scene cuts (recommended).
pub fn fg_auto_args(
    source: &Path,
    table_out: &Path,
    multiplier: f64,
    keyframes: Option<&Path>,
) -> Vec<String> {
    let mut args = vec![
        "--source".to_string(),
        source.display().to_string(),
        "--table".to_string(),
        table_out.display().to_string(),
        "--strength".to_string(),
        "-1".to_string(),
        // Tested anti-repetition seed sequence (reduces visible loops).
        "--seed".to_string(),
        "-1".to_string(),
    ];
    if (multiplier - 1.0).abs() > f64::EPSILON {
        let m = multiplier.clamp(0.0, 2.0);
        args.extend(["--multiplier".to_string(), format!("{m}")]);
    }
    if let Some(kf) = keyframes {
        args.extend(["--keyframes".to_string(), kf.display().to_string()]);
    }
    args
}

/// `SvtFgEssential` diff estimation (`--target`, upstream semantics:
/// source = the grainy original, target = the denoised copy). The
/// grainy original MUST arrive as a y4m pipe on stdin, the denoised
/// side is a `.y4m` file (see the module doc for the failed
/// combinations this avoids).
pub fn fg_diff_args(target_y4m: &Path, table_out: &Path) -> Vec<String> {
    vec![
        "--source".to_string(),
        "-".to_string(),
        "--target".to_string(),
        target_y4m.display().to_string(),
        "--table".to_string(),
        table_out.display().to_string(),
    ]
}

/// ffmpeg args writing an uncompressed `.y4m` copy of a video (the Diff
/// reference conversion, or the feed of `SvtFgEssential`'s stdin). `crop`
/// (`W:H:X:Y`, the encoder `--crop` value) is applied first: the analysis
/// must see the exact encoded frames, and grain amplitude scales with the
/// coded resolution.
///
/// `-strict -1` is not optional: the y4m muxer refuses a 10-bit source
/// (`yuv420p10le`) without it and the conversion fails outright, measured
/// with the bundled ffmpeg on a 4K HDR sample.
pub fn reference_y4m_args(input: &Path, out: &Path, crop: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        input.display().to_string(),
    ];
    if let Some(crop) = crop {
        args.extend(["-vf".to_string(), format!("crop={crop}")]);
    }
    args.extend([
        "-strict".to_string(),
        "-1".to_string(),
        "-f".to_string(),
        "yuv4mpegpipe".to_string(),
        out.display().to_string(),
    ]);
    args
}

/// The encoder-side flag: `--fgs-table` alone enables synthesis from an
/// analysed table (no `--film-grain` needed - verified identical output).
pub fn fgs_table_arg(table: &Path) -> Vec<String> {
    vec!["--fgs-table".to_string(), table.display().to_string()]
}

/// Parse the `SvtFgEssential` completion line
/// "Processed 96 frame(s) in 1.1s; 96 frame(s) produced grain parameters."
/// -> `Some((96, 96))`. Used to judge the analysis and log it cleanly.
pub fn parse_processed_line(text: &str) -> Option<(u64, u64)> {
    let num = |s: &str| -> Option<u64> {
        s.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .ok()
    };
    let processed = num(text.split("Processed ").nth(1)?)?;
    let produced = num(text.split("; ").nth(1)?)?;
    Some((processed, produced))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(s)
    }

    #[test]
    fn scd_uses_positional_arguments() {
        assert_eq!(scd_args(&p("in.mkv"), &p("out.cfg")), ["in.mkv", "out.cfg"]);
    }

    #[test]
    fn parses_scd_progress_lines() {
        // Real terminal capture (30 GB movie, 2026-12-19): bar + frames + speed.
        let (done, total, fps) =
            scd_progress_line("[------------] 4067/266165  77.58 fps  elapsed 00:52  eta 56:18")
                .unwrap();
        assert_eq!((done, total, fps), (4067, Some(266165), 77.58));
        // A late line with a filled bar keeps the same shape.
        let (done, total, fps) =
            scd_progress_line("[#####-----] 1234/266165  45.60 fps  elapsed 01:23  eta 05:31")
                .unwrap();
        assert_eq!((done, total, fps), (1234, Some(266165), 45.60));
        // Before the first frame the speed is literally "--" -> 0.0.
        let (done, total, fps) =
            scd_progress_line("0/266165  -- fps  elapsed 00:00  eta --:--").unwrap();
        assert_eq!((done, total, fps), (0, Some(266165), 0.0));
        // A reader without a known total prints "?" (never FFMS2 files).
        let (done, total, fps) =
            scd_progress_line("7/?  12.00 fps  elapsed 00:01  eta --:--").unwrap();
        assert_eq!((done, total), (7, None));
        assert!((fps - 12.0).abs() < 1e-9);
    }

    #[test]
    fn scd_progress_ignores_other_lines() {
        assert!(scd_progress_line("").is_none());
        assert!(scd_progress_line("FFMS2: Cannot open C:/x/film.mp4: nope").is_none());
        // The grain tool's summary carries " fps" but no frame fraction.
        assert!(scd_progress_line(
            "FFMS2: Initialized video source - 1280x720, 96 frames, 23.98 fps"
        )
        .is_none());
        assert!(scd_progress_line("ForceKeyFrames=100,200,300").is_none());
    }

    #[test]
    fn fg_auto_is_strength_minus_one_with_anti_repetition_seed() {
        let a = fg_auto_args(&p("in.mkv"), &p("g.tbl"), 1.0, None);
        let j = a.join(" ");
        assert!(j.contains("--strength -1"), "{j}");
        assert!(j.contains("--seed -1"), "{j}");
        assert!(j.contains("--source in.mkv"), "{j}");
        assert!(j.contains("--table g.tbl"), "{j}");
        assert!(!j.contains("--multiplier"), "{j}");
        assert!(!j.contains("--keyframes"), "{j}");
    }

    #[test]
    fn fg_auto_passes_multiplier_and_keyframes_when_set() {
        let a = fg_auto_args(&p("-"), &p("g.tbl"), 0.75, Some(&p("s.cfg")));
        let j = a.join(" ");
        assert!(j.contains("--source -"), "{j}");
        assert!(j.contains("--multiplier 0.75"), "{j}");
        assert!(j.contains("--keyframes s.cfg"), "{j}");
        // Out of range values clamp into the documented 0..2.
        let j2 = fg_auto_args(&p("a"), &p("g"), 3.0, None).join(" ");
        assert!(j2.contains("--multiplier 2"), "{j2}");
    }

    #[test]
    fn fg_diff_is_pipe_source_plus_y4m_file_target() {
        let j = fg_diff_args(&p("ref.y4m"), &p("g.tbl")).join(" ");
        assert!(j.contains("--source -"), "{j}");
        assert!(j.contains("--target ref.y4m"), "{j}");
    }

    #[test]
    fn encoder_flag_is_table_alone() {
        assert_eq!(fgs_table_arg(&p("g.tbl")), ["--fgs-table", "g.tbl"]);
    }

    #[test]
    fn reference_size_math_and_guard() {
        // 100 frames 1920x1080 8-bit: 100*1920*1080*1.5 = 311 040 000.
        assert_eq!(reference_y4m_bytes(100, 1920, 1080, 1), 311_040_000);
        // 10-bit storage doubles it.
        assert_eq!(reference_y4m_bytes(100, 1920, 1080, 2), 622_080_000);
        // A long 4K 10-bit movie blows the guard.
        assert!(reference_y4m_bytes(24 * 3600 * 2, 3840, 2160, 2) > DIFF_REFERENCE_MAX_BYTES);
    }

    #[test]
    fn y4m_reference_always_uses_strict() {
        let file = reference_y4m_args(&p("in.mkv"), &p("out.y4m"), None).join(" ");
        // Without `-strict -1` ffmpeg refuses yuv420p10le: measured on a 4K
        // HDR sample, the whole conversion failed with "Conversion failed!".
        assert!(file.contains("-strict -1"), "{file}");
        let pipe = reference_y4m_args(&p("in.mkv"), &p("-"), Some("1920:1080:0:0")).join(" ");
        assert!(pipe.contains("-vf crop=1920:1080:0:0"), "{pipe}");
    }

    #[test]
    fn parses_the_completion_line() {
        let text = "FFMS2: Initialized video source - 1280x720, 96 frames, 23.98 fps\n\
                    Processed 96 frame(s) in 1.1s; 96 frame(s) produced grain parameters.\n\
                    Wrote fgs table: C:\\tmp\\g.tbl\n";
        assert_eq!(parse_processed_line(text), Some((96, 96)));
        assert_eq!(
            parse_processed_line("Processed 1 frame(s) in 0.1s; 0 frame(s) pro"),
            Some((1, 0))
        );
        assert_eq!(parse_processed_line("nonsense"), None);
    }
}
