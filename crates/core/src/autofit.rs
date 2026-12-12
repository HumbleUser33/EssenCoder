//! Auto FFT3D fitting: choose the denoiser from a 5-frame probe, no encoder.
//!
//! The bench (`Test-samples/Opti/bench2` + `bench3`, 2026-12-12, four real
//! titles) measured which FFT3D settings actually pay for grain-dominated
//! and clean sources, and that a fast no-encoder probe predicts the encode
//! ranking perfectly (Spearman 1.0). The probe:
//!
//! 1. ffmpeg `signalstats` over sampled windows of the film gives every
//!    frame's mean luma; 5 frames at the 10/30/50/70/90 % brightness
//!    quintiles are picked (far apart in time),
//! 2. each candidate filter runs on a 5-frame window through vspipe; the
//!    PNG byte size of the 1080p frame measures how much complexity
//!    (grain) the filter removes, and SSIMULACRA2 filtered-vs-original
//!    measures how much real detail it destroys (100 = untouched),
//! 3. [`decide`] applies the bench rules: a film the default filter barely
//!    shrinks is clean (skip); a grainy film gets luma-only `bt=5`,
//!    sigma 3 when it still keeps enough detail, sigma 2 otherwise.
//!    Full-plane sigma >= 4, any sigma 6 and sharpen > 0.5 lost on every
//!    measured title and are never chosen (see the bench reports).

use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::filters::DenoiseSettings;

/// One frame's mean luminance from ffmpeg's signalstats (`YAVG`, 0..235).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameLuma {
    pub frame: u64,
    pub luma: f64,
}

/// Parses the `metadata=print:file=` dump of
/// `signalstats,metadata=print:file=luma.txt` (one `frame:N` line per
/// frame, the `lavfi.signalstats.YAVG=` line among the other keys).
/// Lines out of order or unparsable numbers are skipped, never fatal.
pub fn parse_signalstats(text: &str) -> Vec<FrameLuma> {
    let mut out = Vec::new();
    let mut cur: Option<u64> = None;
    for line in text.lines() {
        let line = line.trim_start_matches(['\u{feff}']).trim();
        if let Some(rest) = line.strip_prefix("frame:") {
            cur = rest.split_whitespace().next().and_then(|n| n.parse().ok());
        } else if let Some(rest) = line.strip_prefix("lavfi.signalstats.YAVG=") {
            if let (Some(frame), Ok(luma)) = (cur, rest.trim().parse::<f64>()) {
                out.push(FrameLuma { frame, luma });
            }
        }
    }
    out
}

/// The brightness quintiles the 5 probe frames are picked at.
pub const QUINTILES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];

/// Picks one frame per brightness quintile: the frame whose luma is
/// closest to the quantile value, at least `min_gap` frames away from
/// every earlier pick (the probe's 5-frame windows must not overlap and
/// must land on different scenes). A quintile with no far-enough frame is
/// skipped rather than re-using a frame. Frames come back ascending.
pub fn pick_quintile_frames(samples: &[FrameLuma], min_gap: u64) -> Vec<u64> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut by_luma: Vec<&FrameLuma> = samples.iter().collect();
    by_luma.sort_by(|a, b| a.luma.total_cmp(&b.luma));
    let mut picked: Vec<u64> = Vec::new();
    for q in QUINTILES {
        let target = by_luma[((by_luma.len() - 1) as f64 * q).floor() as usize].luma;
        let best = by_luma
            .iter()
            .filter(|s| picked.iter().all(|p| p.abs_diff(s.frame) >= min_gap))
            .min_by(|a, b| {
                (a.luma - target)
                    .abs()
                    .total_cmp(&(b.luma - target).abs())
                    .then(a.frame.cmp(&b.frame))
            });
        if let Some(s) = best {
            picked.push(s.frame);
        }
    }
    picked.sort_unstable();
    picked
}

/// Start times of the ffmpeg sampling windows, spread evenly over the
/// film (a whole-movie signalstats decode costs ~20 s per minute of 4K:
/// too slow for a UI action - 6 windows of 8 s sample the brightness
/// range honestly for ~50 s). `duration` shorter than the windows fit in:
/// one window at the start.
pub fn brightness_windows(duration: f64, count: usize, window_secs: f64) -> Vec<f64> {
    if !(duration.is_finite()) || duration <= 0.0 || count == 0 {
        return Vec::new();
    }
    if duration <= window_secs {
        return vec![0.0];
    }
    (0..count)
        .map(|i| {
            let center = duration * (i as f64 + 0.5) / count as f64;
            (center - window_secs / 2.0).clamp(0.0, duration - window_secs)
        })
        .collect()
}

/// ffmpeg args for one signalstats window. The metadata file MUST be a
/// relative name run from its folder: ffmpeg's filter syntax cannot take
/// a Windows path (colon + backslashes, measured in bench2).
pub fn signalstats_args(
    source: &Path,
    at_secs: f64,
    window_secs: f64,
    meta_file: &str,
) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-ss".to_string(),
        format!("{at_secs:.3}"),
        "-i".to_string(),
        source.display().to_string(),
        "-t".to_string(),
        format!("{window_secs:.3}"),
        "-an".to_string(),
        "-sn".to_string(),
        "-vf".to_string(),
        format!("signalstats,metadata=print:file={meta_file}"),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ]
}

/// The probe resize target: never above 1920x1080 (the bench scale),
/// aspect-preserving, both dimensions even (y4m + PNG comfort).
pub fn probe_resize_target(width: u32, height: u32) -> (u32, u32) {
    if width <= 1920 && height <= 1080 {
        return (width - width % 2, height - height % 2);
    }
    let scale = (1920.0 / width as f64).min(1080.0 / height as f64);
    // Round to the nearest even number (y4m + PNG comfort), up on a tie:
    // the bench measured 3840x1606 -> 1920x804.
    let even_up = |v: u32| v + v % 2;
    let w = even_up(((width as f64 * scale).round() as u32).max(2));
    let h = even_up(((height as f64 * scale).round() as u32).max(2));
    (w, h)
}

/// Python line applying one candidate: `""` = unfiltered.
pub fn fft3d_probe_call(sigma: f64, bt: i32, luma_only: bool) -> String {
    if luma_only {
        format!("clip = core.fft3dneocl.FFT3D(clip, planes=[0], bt={bt}, sigma={sigma:.1})")
    } else {
        format!("clip = core.fft3dneocl.FFT3D(clip, bt={bt}, sigma={sigma:.1})")
    }
}

fn py_path(path: &Path) -> String {
    let text = path.display().to_string();
    if !text.contains('\'') && !text.ends_with('\\') {
        format!("r'{text}'")
    } else {
        let escaped = text.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{escaped}'")
    }
}

/// Header of every probe script: the source (with the shared cached
/// `.lwi`), the 5-frame window starting at `frame`, and the user crop.
/// `end` was already clamped to the frame count by the caller.
fn probe_base(
    source: &Path,
    index: Option<&Path>,
    frame: u64,
    end: u64,
    crop: Option<(u32, u32, u32, u32)>,
) -> Vec<String> {
    let mut line = format!("clip = core.lsmas.LWLibavSource(source={}", py_path(source));
    match index {
        Some(idx) => line.push_str(&format!(", cachefile={})", py_path(idx))),
        None => line.push(')'),
    }
    let mut lines = vec![
        "# Generated by EssenCoder (auto-denoise probe) - do not edit.".to_string(),
        "import vapoursynth as vs".to_string(),
        String::new(),
        "core = vs.core".to_string(),
        line,
        format!("clip = clip[{frame}:{end}]"),
    ];
    if let Some((l, t, r, b)) = crop {
        lines.push(format!(
            "clip = core.std.Crop(clip, left={l}, top={t}, right={r}, bottom={b})"
        ));
    }
    lines
}

/// `.vpy` for one PNG run: the filtered window resized to the probe
/// target, written as y4m on stdout. `filter_call` is a `fft3d_probe_call`
/// line or `""` (unfiltered).
pub fn probe_png_vpy(
    source: &Path,
    index: Option<&Path>,
    frame: u64,
    end: u64,
    crop: Option<(u32, u32, u32, u32)>,
    resize: (u32, u32),
    filter_call: &str,
) -> String {
    let mut lines = probe_base(source, index, frame, end, crop);
    if !filter_call.is_empty() {
        lines.push(filter_call.to_string());
    }
    lines.push(format!(
        "clip = core.resize.Spline36(clip, width={}, height={})",
        resize.0, resize.1
    ));
    lines.push("clip.set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// `.vpy` for one SSIMULACRA2 run: filtered vs the same window
/// unfiltered, at native resolution (the bench measured there; VShip
/// `numStream=2` is required at 4K).
pub fn probe_qual_vpy(
    source: &Path,
    index: Option<&Path>,
    frame: u64,
    end: u64,
    crop: Option<(u32, u32, u32, u32)>,
    filter_call: &str,
) -> String {
    let mut lines = probe_base(source, index, frame, end, crop);
    lines.push("ref = clip".to_string());
    lines.push(filter_call.to_string());
    lines.push("if clip.format != ref.format:".to_string());
    lines.push("    clip = clip.resize.Bilinear(format=ref.format)".to_string());
    lines.push("core.vship.SSIMULACRA2(ref, clip, numStream=2).set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// ffmpeg args turning the vspipe y4m stdout into one PNG (first frame).
/// HDR sources go through the bench's Hable tonemap so the PNG shows the
/// frame as a person (and the encoder's PQ curve) sees it; the input
/// colour flags are what the un-flagged y4m pipe needs for the chain to
/// not mis-tag it (measured in bench2).
pub fn probe_png_args(out: &Path, hdr: bool) -> Vec<String> {
    let vf = if hdr {
        "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
         tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p"
    } else {
        "format=yuv444p"
    };
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "yuv4mpegpipe".to_string(),
    ];
    if hdr {
        args.extend(
            [
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-colorspace",
                "bt2020nc",
            ]
            .map(str::to_string),
        );
    }
    args.extend([
        "-i".to_string(),
        "-".to_string(),
        "-vf".to_string(),
        vf.to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-y".to_string(),
        out.display().to_string(),
    ]);
    args
}

/// What the probe measured, per picked frame (all vectors the same
/// length; byte sizes and metric scores travel together for the cache).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProbeMeasurements {
    pub frames: Vec<u64>,
    /// PNG bytes, unfiltered.
    pub png_off: Vec<u64>,
    /// PNG bytes, full-plane sigma 2 = the bench's grain meter.
    pub png_probe: Vec<u64>,
    /// PNG bytes, luma-only sigma 2 bt 5 (the default recommendation).
    pub png_y2: Vec<u64>,
    /// PNG bytes, luma-only sigma 3 bt 5 (the strong recommendation).
    pub png_y3: Vec<u64>,
    /// SSIMULACRA2 (0..100, 100 = identical to the unfiltered frame).
    pub qual_y2: Vec<f64>,
    pub qual_y3: Vec<f64>,
}

/// Average PNG shrink of the full-plane sigma-2 probe against unfiltered
/// (% of the complexity the filter removes): the bench's grain meter.
pub fn grain_shrink_pct(m: &ProbeMeasurements) -> f64 {
    let mut sum = 0.0;
    let mut n = 0usize;
    for i in 0..m.frames.len().min(m.png_off.len()).min(m.png_probe.len()) {
        if m.png_off[i] > 0 {
            sum += 1.0 - m.png_probe[i] as f64 / m.png_off[i] as f64;
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        sum / n as f64 * 100.0
    }
}

fn mean(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    Some(v.iter().sum::<f64>() / v.len() as f64)
}

/// Below this shrink the bench says the film is clean: the filter only
/// costs detail (Riddick: -17 % probe shrink yet +1 % real bitrate; the
/// bench's calibrated rule was "does not shrink the sample PNGs by
/// ~8-10 % -> skip the filter", 8 is the conservative end).
pub const CLEAN_SHRINK_PCT: f64 = 8.0;
/// A candidate the probe scores under this destroys too much detail
/// (bench2: sigma 3 full-plane scored 68.5 and lost; the rule the bench
/// calibrated to reject it).
pub const QUALITY_MIN: f64 = 75.0;
/// The bench's free temporal upgrade across three titles.
pub const AUTO_BT: i32 = 5;

/// What the auto analysis decided (and everything it based it on).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoFitDecision {
    /// Run FFT3D at all (false = clean film).
    pub denoise: bool,
    /// 2.0 or 3.0 when `denoise` (hard ceiling: never above 3, luma-only
    /// only - bench3 over four titles).
    pub sigma: f64,
    /// The grain meter reading (%).
    pub shrink_pct: f64,
    pub qual_y2: Option<f64>,
    pub qual_y3: Option<f64>,
    /// One human-readable sentence for the Denoise page and the log.
    pub reason: String,
}

/// The bench rules (see the module header): clean -> skip; grainy ->
/// luma-only bt 5, sigma 3 while it keeps at least [`QUALITY_MIN`]
/// detail, sigma 2 otherwise (a failed qual probe falls back to sigma 2
/// too - the conservative end of the ladder).
pub fn decide(m: &ProbeMeasurements) -> AutoFitDecision {
    let shrink = round1(grain_shrink_pct(m));
    if m.frames.is_empty() || m.png_off.iter().all(|b| *b == 0) {
        return AutoFitDecision {
            denoise: false,
            sigma: 2.0,
            shrink_pct: shrink,
            qual_y2: None,
            qual_y3: None,
            reason: "the probe measured nothing - encode without the denoiser".to_string(),
        };
    }
    if shrink < CLEAN_SHRINK_PCT {
        return AutoFitDecision {
            denoise: false,
            sigma: 2.0,
            shrink_pct: shrink,
            qual_y2: mean(&m.qual_y2).map(round1),
            qual_y3: mean(&m.qual_y3).map(round1),
            reason: format!(
                "clean film: the test filter only shrinks the sample frames by {shrink}% \
                 (limit {CLEAN_SHRINK_PCT}%) - FFT3D would cost detail for nothing"
            ),
        };
    }
    let q2 = mean(&m.qual_y2).map(round1);
    let q3 = mean(&m.qual_y3).map(round1);
    if let Some(q3v) = q3.filter(|q| *q >= QUALITY_MIN) {
        AutoFitDecision {
            denoise: true,
            sigma: 3.0,
            shrink_pct: shrink,
            qual_y2: q2,
            qual_y3: q3,
            reason: format!(
                "grainy film (-{shrink}% complexity): denoise the luma only, sigma 3.0 - \
                 it keeps {q3v:.0}/100 detail (bar {QUALITY_MIN:.0}) and saves the most bits"
            ),
        }
    } else {
        AutoFitDecision {
            denoise: true,
            sigma: 2.0,
            shrink_pct: shrink,
            qual_y2: q2,
            qual_y3: q3,
            reason: format!(
                "grainy film (-{shrink}% complexity): denoise the luma only, sigma 2.0{}",
                match q3 {
                    Some(q) => format!(
                        " (sigma 3 would only keep {q:.0}/100 detail, \
                                        below the bar {QUALITY_MIN:.0})"
                    ),
                    None => " (the detail probe failed - the safe strength)".to_string(),
                }
            ),
        }
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Writes the decision into the settings the encode pipeline uses:
/// luma-only planes, bt 5, no sharpen (the bench's recommendation
/// exactly). Everything else (block size, GPU id, ...) keeps the user's.
pub fn apply_decision(d: &AutoFitDecision, denoise: &mut DenoiseSettings) {
    denoise.enabled = d.denoise;
    if d.denoise {
        denoise.sigma = d.sigma;
        denoise.bt = AUTO_BT;
        denoise.plane_y = true;
        denoise.plane_u = false;
        denoise.plane_v = false;
        denoise.sharpen = 0.0;
    }
}

/// Mean of one numeric property over a `vspipe -j` JSON array
/// (`[{"_SSIMULACRA2": 82.4, ...}, ...]`); `None` when the property is
/// nowhere (a plugin failure keeps vspipe exit 0 with odd props, so the
/// caller must handle it).
pub fn parse_props_mean(json: &str, key: &str) -> Option<f64> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let items = value.as_array()?;
    let mut sum = 0.0;
    let mut n = 0usize;
    for item in items {
        if let Some(v) = item.get(key).and_then(|v| v.as_f64()) {
            sum += v;
            n += 1;
        }
    }
    (n > 0).then_some(sum / n as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(frame: u64, luma: f64) -> FrameLuma {
        FrameLuma { frame, luma }
    }

    #[test]
    fn signalstats_lines_parse_the_way_ffmpeg_prints_them() {
        // Captured shape of a `metadata=print:file=` dump (many stat keys
        // per frame, only YAVG matters here).
        let text = "\u{feff}frame:0    pts:0       pts_time:0\n\
                    lavfi.signalstats.YMIN=0\n\
                    lavfi.signalstats.YAVG=16.1\n\
                    lavfi.signalstats.YMAX=100\n\
                    frame:1    pts:1001    pts_time:1.001\n\
                    lavfi.signalstats.YAVG=138.97\n\
                    frame:2    pts:2002    pts_time:2.002\n\
                    lavfi.signalstats.YAVG=not-a-number\n";
        assert_eq!(parse_signalstats(text), vec![s(0, 16.1), s(1, 138.97)]);
        assert!(parse_signalstats("").is_empty());
    }

    #[test]
    fn quintiles_pick_dark_to_bright_far_apart() {
        // 1000 frames, luma climbing with the frame number.
        let samples: Vec<FrameLuma> = (0..1000).map(|i| s(i, i as f64)).collect();
        let picks = pick_quintile_frames(&samples, 60);
        assert_eq!(picks.len(), 5);
        assert!(picks.windows(2).all(|w| w[1] - w[0] >= 60), "{picks:?}");
        // Ascending AND ordered by brightness: luma grows with the frame.
        assert_eq!(picks, [99, 299, 499, 699, 899]);
    }

    #[test]
    fn quintiles_follow_the_luma_not_the_time_axis() {
        // The dark scene at the END of the movie is still picked first.
        let samples = vec![s(0, 200.0), s(600, 5.0), s(1200, 200.0), s(1800, 5.0)];
        let picks = pick_quintile_frames(&samples, 60);
        // All four distinct frames qualify (the gap rule only blocks
        // frames within 60 of a pick); the repeated lumas cannot fill a
        // 5th quintile slot.
        assert_eq!(picks, [0, 600, 1200, 1800]);
    }

    #[test]
    fn a_short_clip_returns_windows_that_reach_the_end() {
        // Shorter than one window: a single pass from the start.
        assert_eq!(brightness_windows(6.0, 6, 8.0), vec![0.0]);
        let w = brightness_windows(600.0, 6, 8.0);
        assert_eq!(w.len(), 6);
        assert!(*w.first().unwrap() >= 0.0);
        assert!(*w.last().unwrap() <= 600.0 - 8.0 + f64::EPSILON);
        assert!(w.windows(2).all(|p| p[1] > p[0]));
        assert!(brightness_windows(0.0, 6, 8.0).is_empty());
        assert!(brightness_windows(f64::NAN, 6, 8.0).is_empty());
    }

    #[test]
    fn probe_calls_match_the_bench_syntax() {
        assert_eq!(
            fft3d_probe_call(2.0, 5, true),
            "clip = core.fft3dneocl.FFT3D(clip, planes=[0], bt=5, sigma=2.0)"
        );
        assert_eq!(
            fft3d_probe_call(3.0, 5, false),
            "clip = core.fft3dneocl.FFT3D(clip, bt=5, sigma=3.0)"
        );
    }

    #[test]
    fn probe_scripts_pin_the_index_the_window_and_the_crop() {
        let png = probe_png_vpy(
            Path::new(r"C:\v\movie.mkv"),
            Some(Path::new(r"C:\app\data\lsmasindex\lwi-x.lwi")),
            100,
            105,
            Some((0, 140, 0, 140)),
            (1920, 804),
            &fft3d_probe_call(2.0, 5, true),
        );
        assert!(
            png.contains("cachefile=r'C:\\app\\data\\lsmasindex\\lwi-x.lwi'"),
            "{png}"
        );
        assert!(png.contains("clip = clip[100:105]"), "{png}");
        assert!(
            png.contains("core.std.Crop(clip, left=0, top=140, right=0, bottom=140)"),
            "{png}"
        );
        assert!(
            png.contains("Spline36(clip, width=1920, height=804)"),
            "{png}"
        );
        assert!(png.contains("planes=[0], bt=5, sigma=2.0"), "{png}");
        assert!(png.ends_with("clip.set_output()\n"), "{png}");

        let q = probe_qual_vpy(
            Path::new(r"C:\v\movie.mkv"),
            None,
            100,
            105,
            None,
            &fft3d_probe_call(3.0, 5, true),
        );
        // No crop: no std.Crop line at all.
        assert!(!q.contains("std.Crop"), "{q}");
        assert!(q.contains("ref = clip"), "{q}");
        assert!(
            q.contains("core.vship.SSIMULACRA2(ref, clip, numStream=2).set_output()"),
            "{q}"
        );
        // The unfiltered candidate has no filter line.
        let off = probe_png_vpy(Path::new(r"C:\v\m.mkv"), None, 0, 5, None, (1920, 1080), "");
        assert!(!off.contains("FFT3D"), "{off}");
    }

    #[test]
    fn the_probe_target_shrinks_4k_and_keeps_small_sources() {
        assert_eq!(probe_resize_target(3840, 2160), (1920, 1080));
        assert_eq!(probe_resize_target(3840, 1606), (1920, 804));
        // Odd results become even, tiny sources stay (even-rounded).
        assert_eq!(probe_resize_target(1921, 1081), (1920, 1080));
        assert_eq!(probe_resize_target(1919, 1079), (1918, 1078));
    }

    #[test]
    fn hdr_pngs_go_through_the_bench_tonemap_and_sdr_do_not() {
        let hdr = probe_png_args(Path::new(r"C:\t\a.png"), true)
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(hdr.contains("-color_trc smpte2084"), "{hdr}");
        assert!(hdr.contains("tonemap=hable"), "{hdr}");
        assert!(hdr.ends_with(r#" -y C:\t\a.png"#), "{hdr}");
        let sdr = probe_png_args(Path::new(r"C:\t\b.png"), false).join(" ");
        assert!(!sdr.contains("smpte2084"), "{sdr}");
        assert!(!sdr.contains("tonemap"), "{sdr}");
        assert!(sdr.contains("-vf format=yuv444p"), "{sdr}");
    }

    #[test]
    fn signalstats_args_run_the_window_with_a_relative_meta_name() {
        let a = signalstats_args(Path::new(r"C:\v\movie.mkv"), 42.5, 8.0, "luma-2.txt").join(" ");
        assert!(a.contains("-ss 42.500"), "{a}");
        assert!(a.contains("-t 8.000"), "{a}");
        assert!(a.contains("metadata=print:file=luma-2.txt"), "{a}");
        assert!(a.contains(r#"-i C:\v\movie.mkv"#), "{a}");
    }

    fn m(shrink_probe: f64, q2: f64, q3: f64) -> ProbeMeasurements {
        // Five frames of off=1000 KB; the probe candidate shrinks by
        // `shrink_probe` %; quals constant.
        ProbeMeasurements {
            frames: vec![0, 600, 1200, 1800, 2400],
            png_off: vec![1_000_000; 5],
            png_probe: vec![(1000.0 - shrink_probe * 10.0) as u64 * 1000; 5],
            png_y2: vec![900_000; 5],
            png_y3: vec![800_000; 5],
            qual_y2: vec![q2; 5],
            qual_y3: vec![q3; 5],
        }
    }

    #[test]
    fn a_clean_film_skips_the_filter() {
        let d = decide(&m(3.0, 90.0, 80.0));
        assert!(!d.denoise);
        assert!(d.reason.contains("clean film"), "{}", d.reason);
        // Right below the bar: still clean; clearly above: grainy. (The
        // exact boundary is not tested: byte sizes make the meter a
        // float, and the rule's whole point is a soft threshold.)
        assert!(!decide(&m(CLEAN_SHRINK_PCT - 0.1, 90.0, 80.0)).denoise);
        assert!(decide(&m(CLEAN_SHRINK_PCT + 0.5, 90.0, 80.0)).denoise);
    }

    #[test]
    fn grainy_film_picks_sigma3_while_it_stays_above_the_bar() {
        let d = decide(&m(15.0, 92.0, 82.0));
        assert!(d.denoise);
        assert_eq!(d.sigma, 3.0);
        // sigma 3 under the bar drops to sigma 2, with the reason.
        let d = decide(&m(15.0, 85.0, 74.9));
        assert_eq!(d.sigma, 2.0);
        assert!(d.reason.contains("below the bar"), "{}", d.reason);
        // And a failed sigma-3 probe falls back to sigma 2 safely.
        let mut mm = m(15.0, 85.0, 82.0);
        mm.qual_y3.clear();
        let d = decide(&mm);
        assert_eq!(d.sigma, 2.0);
        assert!(d.reason.contains("probe failed"), "{}", d.reason);
        assert_eq!(d.qual_y3, None);
    }

    #[test]
    fn an_empty_probe_never_turns_the_denoiser_on() {
        let d = decide(&ProbeMeasurements::default());
        assert!(!d.denoise);
        assert!(d.reason.contains("measured nothing"), "{}", d.reason);
    }

    #[test]
    fn the_shrink_meter_averages_the_frames() {
        let mut mm = m(10.0, 80.0, 80.0);
        mm.png_probe = vec![900_000, 850_000]; // -10 %, -15 % (then ignored rows)
        mm.png_off = vec![1_000_000, 1_000_000, 0]; // a zero row is skipped
        assert!((grain_shrink_pct(&mm) - 12.5).abs() < 1e-6);
    }

    #[test]
    fn a_decision_becomes_exactly_the_bench_settings() {
        let mut d = decide(&m(20.0, 92.0, 82.0));
        d.sigma = 3.0;
        // Old manual values that must be reset by the apply.
        let mut denoise = DenoiseSettings {
            sharpen: 1.5,
            plane_u: true,
            ..Default::default()
        };
        apply_decision(&d, &mut denoise);
        assert!(denoise.enabled);
        assert_eq!(denoise.sigma, 3.0);
        assert_eq!(denoise.bt, AUTO_BT);
        assert!(denoise.plane_y && !denoise.plane_u && !denoise.plane_v);
        assert_eq!(denoise.sharpen, 0.0);

        let clean = decide(&m(2.0, 90.0, 80.0));
        let mut denoise = DenoiseSettings {
            enabled: true,
            ..Default::default()
        };
        apply_decision(&clean, &mut denoise);
        assert!(!denoise.enabled);
    }

    #[test]
    fn vspipe_props_json_averages_the_scored_frames() {
        // Shape of `vspipe -j out.json x.vpy` output (one object/frame).
        let json = r#"[{"_SSIMULACRA2": 82.4, "x": 1},
                      {"_SSIMULACRA2": 83.6},
                      {"_OTHER": 1.0}]"#;
        let v = parse_props_mean(json, "_SSIMULACRA2").unwrap();
        assert!((v - 83.0).abs() < 1e-9, "{v}");
        assert!(parse_props_mean("[]", "_SSIMULACRA2").is_none());
        assert!(parse_props_mean("not json", "_SSIMULACRA2").is_none());
        assert!(parse_props_mean(json, "_MISSING").is_none());
    }
}
