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
//!   source goes in as a file (FFMS2) or as a y4m pipe (the filtered
//!   VapourSynth path), with `SvtScdEssential` scene cuts for clean
//!   per-scene estimation (the recommended upstream combination).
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
///
/// `stats` adds ffmpeg's own frame counter on stderr (`frame= 199 ...`),
/// which is what drives the progress bar while the analysis runs: the
/// counter belongs to the producer, `SvtFgEssential` prints nothing until
/// its final summary.
pub fn reference_y4m_args(
    input: &Path,
    out: &Path,
    crop: Option<&str>,
    stats: bool,
) -> Vec<String> {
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
    if stats {
        // Still printed at `-loglevel error`; 0.4 s keeps the bar smooth
        // without spamming the encoder-output view.
        args.extend([
            "-stats".to_string(),
            "-stats_period".to_string(),
            "0.4".to_string(),
        ]);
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

/// The `frame=` counter of an ffmpeg stats line (`frame=  199 fps=0.9 ...`),
/// space padding included. `None` for any other line.
///
/// ```
/// use essencoder_core::fgtable::parse_ffmpeg_frame;
/// assert_eq!(
///     parse_ffmpeg_frame("frame=  199 fps=0.9 q=-0.0 size= 3577366KiB"),
///     Some(199)
/// );
/// assert_eq!(parse_ffmpeg_frame("frame=1234"), Some(1234));
/// assert_eq!(parse_ffmpeg_frame("frame="), None);
/// ```
pub fn parse_ffmpeg_frame(line: &str) -> Option<u64> {
    let digits = line
        .split("frame=")
        .nth(1)?
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>();
    digits.parse().ok()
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
    fn y4m_reference_needs_strict_and_counts_on_demand() {
        let file = reference_y4m_args(&p("in.mkv"), &p("out.y4m"), None, false).join(" ");
        // Without `-strict -1` ffmpeg refuses yuv420p10le: measured on a 4K
        // HDR sample, the whole conversion failed with "Conversion failed!".
        assert!(file.contains("-strict -1"), "{file}");
        assert!(!file.contains("-stats"), "{file}");
        let pipe = reference_y4m_args(&p("in.mkv"), &p("-"), Some("1920:1080:0:0"), true).join(" ");
        assert!(pipe.contains("-stats -stats_period 0.4"), "{pipe}");
        assert!(pipe.contains("-vf crop=1920:1080:0:0"), "{pipe}");
    }

    #[test]
    fn parses_the_ffmpeg_frame_counter() {
        // Captured from the bundled ffmpeg (`-stats -stats_period 0.4`).
        assert_eq!(
            parse_ffmpeg_frame("frame=  199 fps=0.9 q=-0.0 size= 3577366KiB time=N/A"),
            Some(199)
        );
        assert_eq!(parse_ffmpeg_frame("frame=1507 fps= 31"), Some(1507));
        assert_eq!(parse_ffmpeg_frame("frame= 0"), Some(0));
        // No counter, or an unfinished one.
        assert_eq!(parse_ffmpeg_frame("[yuv4mpegpipe] some error"), None);
        assert_eq!(parse_ffmpeg_frame("frame="), None);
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
