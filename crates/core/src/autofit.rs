//! Auto FFT3D fitting: measure the denoiser strengths on a 5-frame probe,
//! no encoder - and let the user pick, with pictures.
//!
//! The bench (`Test-samples/Opti/bench2` + `bench3`, 2026-12-12, four real
//! titles) measured which FFT3D settings actually pay for grain-dominated
//! and clean sources, and that a fast no-encoder probe predicts the encode
//! ranking perfectly (Spearman 1.0). The probe:
//!
//! 1. ffmpeg `signalstats` over sampled windows of the film gives every
//!    frame's mean luma; 5 frames at the 10/30/50/70/90 % brightness
//!    quintiles are picked (far apart in time),
//! 2. each candidate strength runs on a 5-frame window through vspipe; the
//!    PNG byte size of the 1080p frame measures how much complexity
//!    (grain) the filter removes - the axis the meter reads correctly -
//!    and XPSNR-Y (vs-zip) filtered-vs-original prints the dB distance
//!    for information,
//! 3. [`decide`] suggests: a film the meter marks clean
//!    (<= [`CLEAN_SHRINK_PCT`]) is suggested off, anything else gets the
//!    SOFTEST rung (user tie rule 2026-12-19: the gentlest strength when
//!    several would be acceptable). Rungs 2..5 are always measured, 6 on a
//!    film the grain meter marks VERY noisy (>= [`NOISY_EXTEND_PCT`]).
//!
//! The numbers no longer DECIDE the strength: the verdict bench of
//! 2026-12-19 (`docs/autofit-verdicts.md`, 8 films judged on real 25 s
//! encodes) proved no metric - grain meter, XPSNR-Y, temporal flicker -
//! orders films the way the eye wants them (Ghostbusters and Endgame sit
//! 0.24 dB apart at sigma 3 with opposite verdicts). So the probe renders
//! one 1:1 comparison picture per measured strength, the user picks once
//! per film on the Denoise page, and the pick is remembered in the
//! autofit cache. Full-plane sigma >= 4 and sharpen > 0.5 lost on every
//! measured bench title and are never suggested.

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
pub(crate) const QUINTILES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];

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

/// `.vpy` for one XPSNR run: filtered vs the same window unfiltered, at
/// native resolution (the bench measured there). vs-zip exposes
/// `XPSNR_Y`/`XPSNR_U`/`XPSNR_V` frame properties; only Y is read. The
/// call style matches the Auto-Boost scoring (`filters::render_boost_vpy`).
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
    lines.push("core.vszip.XPSNR(ref, clip, temporal=False).set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// `.vpy` for one native-resolution grayscale frame (window of exactly
/// one frame, no filter, no resize): the input of the sample region
/// picker, which must see the frame's real pixels.
pub fn probe_gray_vpy(
    source: &Path,
    index: Option<&Path>,
    frame: u64,
    crop: Option<(u32, u32, u32, u32)>,
) -> String {
    let mut lines = probe_base(source, index, frame, frame + 1, crop);
    lines.push("clip.set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// `.vpy` for one comparison sample: the window, the optional filter,
/// no resize - ffmpeg cuts the 1:1 region and writes the PPM. The
/// 5-frame window matters: it gives the filter its temporal context,
/// exactly like the measured candidates (the first frame is the sample).
pub fn probe_sample_vpy(
    source: &Path,
    index: Option<&Path>,
    frame: u64,
    end: u64,
    crop: Option<(u32, u32, u32, u32)>,
    filter_call: &str,
) -> String {
    let mut lines = probe_base(source, index, frame, end, crop);
    if !filter_call.is_empty() {
        lines.push(filter_call.to_string());
    }
    lines.push("clip.set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// ffmpeg args for one frame read from a vspipe y4m stdout: the shared
/// skeleton of every probe render (PNG, gray pipe, sample PPM). HDR
/// sources carry the flags the un-flagged y4m pipe needs for the tonemap
/// chain to not mis-tag it (measured in bench2) - the filter chain and
/// the output are set by each caller.
fn y4m_frame_args(hdr: bool) -> Vec<String> {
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
    args.extend(["-i".to_string(), "-".to_string()]);
    args
}

/// The bench's Hable tonemap chain (so the pictures show the frame as a
/// person - and the encoder's PQ curve - sees it), extended by `tail`.
fn hdr_chain(tail: &str) -> String {
    format!(
        "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
         tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,{tail}"
    )
}

/// ffmpeg args turning the vspipe y4m stdout into one PNG (first frame).
pub fn probe_png_args(out: &Path, hdr: bool) -> Vec<String> {
    let vf = if hdr {
        hdr_chain("format=yuv420p")
    } else {
        "format=yuv444p".to_string()
    };
    let mut args = y4m_frame_args(hdr);
    args.extend([
        "-vf".to_string(),
        vf,
        "-frames:v".to_string(),
        "1".to_string(),
        "-y".to_string(),
        out.display().to_string(),
    ]);
    args
}

/// ffmpeg args for one 8-bit gray rawvideo frame on stdout (the region
/// picker reads the frame's real pixels in memory - no temp file). HDR
/// runs the same tonemap chain the sample pictures use: the picker must
/// judge BRIGHTNESS AND GRAIN AS THE USER WILL SEE THEM, and raw PQ
/// values would make every mid-tone look black.
pub fn probe_gray_args(hdr: bool) -> Vec<String> {
    let mut args = y4m_frame_args(hdr);
    let vf = if hdr {
        hdr_chain("format=gray")
    } else {
        "format=gray".to_string()
    };
    args.extend([
        "-vf".to_string(),
        vf,
        "-frames:v".to_string(),
        "1".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-".to_string(),
    ]);
    args
}

/// ffmpeg args for one comparison sample: the 1:1 window (`region` =
/// x, y, w, h inside the user-cropped frame) cut out and written as one
/// binary PPM - the exact format the crop preview's parser reads.
pub fn probe_ppm_args(out: &Path, hdr: bool, region: (u32, u32, u32, u32)) -> Vec<String> {
    let crop = format!("crop={}:{}:{}:{}", region.2, region.3, region.0, region.1);
    ppm_frame_args(out, hdr, &format!("{crop},format=rgb24"))
}

/// ffmpeg args for one FULL-frame picture: the whole user-cropped frame
/// (the `.vpy` already applied the user crop) as one binary PPM. The same
/// chain as [`probe_ppm_args`] minus the window cut - the strength picker
/// pans a 480x270 window over this master instead of only ever seeing the
/// one auto-chosen cut.
pub fn probe_full_ppm_args(out: &Path, hdr: bool) -> Vec<String> {
    ppm_frame_args(out, hdr, "format=rgb24")
}

fn ppm_frame_args(out: &Path, hdr: bool, plain_vf: &str) -> Vec<String> {
    let vf = if hdr {
        hdr_chain(plain_vf)
    } else {
        plain_vf.to_string()
    };
    let mut args = y4m_frame_args(hdr);
    args.extend([
        "-vf".to_string(),
        vf,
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
    /// PNG bytes, luma-only sigma 2 bt 5 (the suggested rung on a grainy film).
    pub png_y2: Vec<u64>,
    /// PNG bytes, luma-only sigma 3 bt 5 (one rung stronger, measured always).
    pub png_y3: Vec<u64>,
    /// XPSNR_Y (dB, higher = closer to the unfiltered frame). Descriptive
    /// only since 2026-12-19 - see the module header and
    /// `docs/autofit-verdicts.md`: the dB level follows how grainy the
    /// source is, so no threshold on it reproduces a human OK/bad line.
    #[serde(default)]
    pub xpsnr_y2: Vec<f64>,
    #[serde(default)]
    pub xpsnr_y3: Vec<f64>,
    /// The extended ladder (sigma 4/5/6 luma-only, measured when the grain
    /// meter is over the very-noisy limit): PNG bytes + XPSNR_Y. Empty =
    /// not measured (serde default so pre-ladder cache entries load).
    #[serde(default)]
    pub png_y4: Vec<u64>,
    #[serde(default)]
    pub png_y5: Vec<u64>,
    #[serde(default)]
    pub png_y6: Vec<u64>,
    #[serde(default)]
    pub xpsnr_y4: Vec<f64>,
    #[serde(default)]
    pub xpsnr_y5: Vec<f64>,
    #[serde(default)]
    pub xpsnr_y6: Vec<f64>,
}

/// Average PNG shrink of one filtered candidate against the unfiltered
/// PNGs (% of the frame's real complexity - grain above all - the filter
/// removes): the bench's grain meter, and the size axis of the ladder.
/// `None` when nothing comparable was measured.
pub fn png_shrink_pct(off: &[u64], filtered: &[u64]) -> Option<f64> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for i in 0..off.len().min(filtered.len()) {
        if off[i] > 0 {
            sum += 1.0 - filtered[i] as f64 / off[i] as f64;
            n += 1;
        }
    }
    (n > 0).then(|| (sum / n as f64 * 1000.0).round() / 10.0)
}

/// Average PNG shrink of the full-plane sigma-2 probe against unfiltered
/// (% of the complexity the filter removes): the bench's grain meter.
pub(crate) fn grain_shrink_pct(m: &ProbeMeasurements) -> f64 {
    png_shrink_pct(&m.png_off, &m.png_probe).unwrap_or_default()
}

fn mean(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    Some(v.iter().sum::<f64>() / v.len() as f64)
}

/// Below this shrink the film is clean: the filter only costs detail
/// (bench2: Riddick's probe shrink yet +1 % real bitrate; the bench rule
/// "does not shrink the sample PNGs by ~8-10 % -> skip", 8 is the
/// conservative end). The verdict bench raised it to 8.5: the film judged
/// "no filter at all" (Hope) measures 8.0, the gentlest one wanted
/// (Endgame) 10.6 - and a wrong clean guess is only a wrong default
/// button now, the pictures show every strength.
pub(crate) const CLEAN_SHRINK_PCT: f64 = 8.5;
/// The bench's free temporal upgrade across three titles.
pub(crate) const AUTO_BT: i32 = 5;
/// At this grain-meter reading the film is not just grainy but VERY
/// noisy: the probe also measures the ladder's top rung (sigma 6), so the
/// comparison pictures cover every strength worth offering there. The
/// verdict bench's two very-grainy titles measure 30.8 % (See) and
/// 40.2 % (synthetic) and wanted the strong rungs; every calmer film
/// judged there (<= 10.9 %) is fully served by rungs 2..5.
pub const NOISY_EXTEND_PCT: f64 = 30.0;
/// vs-zip reports an infinite XPSNR (a bit-identical frame) as a `null`
/// property; Auto-Boost scores cap every plane at 60 dB (upstream's
/// `min(score, 60)`, `boost::XPSNR_PLANE_CAP`) - the probe shows the same
/// cap instead of a hole in the ladder.
pub(crate) const XPSNR_DB_CAP: f64 = 60.0;

/// One measured rung of the sigma ladder: what this strength costs and
/// what it saves (the size + XPSNR columns behind the comparison
/// pictures).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LadderPoint {
    pub sigma: f64,
    /// Frame complexity removed vs unfiltered (mean PNG shrink, %).
    pub shrink_pct: f64,
    /// XPSNR_Y (dB, None without a vs-zip score) - descriptive only.
    pub qual: Option<f64>,
}

/// One compact line for the page and the machine log, the suggested rung
/// starred: `s2* -13.1% 43.1dB | s3 -16.8% 41.2dB | s4 -21.5% 39.8dB`.
pub fn ladder_line(ladder: &[LadderPoint], chosen: f64) -> String {
    ladder
        .iter()
        .map(|p| {
            let star = if (p.sigma - chosen).abs() < 0.05 {
                "*"
            } else {
                ""
            };
            let q = p
                .qual
                .map_or_else(|| "-".to_string(), |v| format!("{v:.1}dB"));
            // Savings show as "-13.1%"; a rung that would ADD complexity
            // (never happens on a grainy film, but the line must lie)
            // shows "+2.4%".
            let s = if p.shrink_pct >= 0.0 {
                format!("-{:.1}%", p.shrink_pct)
            } else {
                format!("+{:.1}%", -p.shrink_pct)
            };
            format!("s{:.0}{star} {s} {q}", p.sigma)
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// What the auto analysis suggested (and everything it based it on).
/// Since 2026-12-19 this is a SUGGESTION: the strength that applies is
/// the user's pick (`chosen`) once they made one from the comparison
/// pictures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoFitDecision {
    /// Suggest running FFT3D at all (false = "no denoiser").
    pub denoise: bool,
    /// The suggested strength, 2.0..6.0 when `denoise` (luma-only; always
    /// the SOFTEST measured rung - the user picks the real one).
    pub sigma: f64,
    /// The grain meter reading (%).
    pub shrink_pct: f64,
    /// Mean XPSNR_Y at sigma 2 / 3 in dB (descriptive only - the module
    /// header says why no rule reads them as a verdict).
    pub xpsnr_y2: Option<f64>,
    pub xpsnr_y3: Option<f64>,
    /// The measured ladder with the size + XPSNR columns (empty only when
    /// the probe measured nothing; serde default so decisions cached
    /// before the ladder existed still load).
    #[serde(default)]
    pub ladder: Vec<LadderPoint>,
    /// The user's pick for this film (`None` = never picked, the
    /// suggestion stands). `Some(0.0)` = picked "no denoiser".
    #[serde(default)]
    pub chosen: Option<f64>,
    /// One human-readable sentence for the Denoise page and the log.
    pub reason: String,
}

/// The suggestion rule (see the module header): a film the grain meter
/// marks clean (<= [`CLEAN_SHRINK_PCT`]) is suggested off, anything else
/// gets the SOFTEST rung, luma-only `bt=5` - the user tie rule of
/// 2026-12-19 ("the gentlest strength when several are acceptable").
/// Everything the probe measured still travels in `ladder` (rungs 2..5,
/// 6 when the worker measured it): the page renders one 1:1 picture per
/// rung and the user picks over the pictures - no dB threshold decides
/// anything anymore, none reproduced the judged verdicts
/// (`docs/autofit-verdicts.md`).
pub fn decide(m: &ProbeMeasurements) -> AutoFitDecision {
    let shrink = round1(grain_shrink_pct(m));
    let q = |v: &[f64]| mean(v).map(round1);
    if m.frames.is_empty() || m.png_off.iter().all(|b| *b == 0) {
        return AutoFitDecision {
            denoise: false,
            sigma: 0.0,
            shrink_pct: shrink,
            xpsnr_y2: None,
            xpsnr_y3: None,
            ladder: Vec::new(),
            chosen: None,
            reason: "the probe measured nothing - encode without the denoiser".to_string(),
        };
    }
    // The ladder from whatever the probe measured (2..5 always; 6 only
    // over the very-noisy limit - see the worker).
    let mut ladder: Vec<LadderPoint> = Vec::new();
    for (sigma, png, qual) in [
        (2.0, &m.png_y2, &m.xpsnr_y2),
        (3.0, &m.png_y3, &m.xpsnr_y3),
        (4.0, &m.png_y4, &m.xpsnr_y4),
        (5.0, &m.png_y5, &m.xpsnr_y5),
        (6.0, &m.png_y6, &m.xpsnr_y6),
    ] {
        if let Some(shrink_at) = png_shrink_pct(&m.png_off, png) {
            ladder.push(LadderPoint {
                sigma,
                shrink_pct: shrink_at,
                qual: q(qual),
            });
        }
    }
    let q2 = q(&m.xpsnr_y2);
    let q3 = q(&m.xpsnr_y3);
    let out = |denoise: bool, sigma: f64, reason: String| AutoFitDecision {
        denoise,
        sigma,
        shrink_pct: shrink,
        xpsnr_y2: q2,
        xpsnr_y3: q3,
        ladder: ladder.clone(),
        chosen: None,
        reason,
    };
    if shrink <= CLEAN_SHRINK_PCT {
        return out(
            false,
            0.0,
            format!(
                "clean film: the test filter only shrinks the sample frames by {shrink}% \
                 (limit {CLEAN_SHRINK_PCT}%) - FFT3D would cost detail for nothing. The \
                 pictures below show the strengths anyway if you disagree."
            ),
        );
    }
    let Some(softest) = ladder.iter().find(|p| (p.sigma - 2.0).abs() < 0.05) else {
        return out(
            false,
            0.0,
            format!(
                "grainy film (-{shrink}% grain): the probe measured no usable strength - \
                 encode without the denoiser"
            ),
        );
    };
    let rung = ladder.len() - 1;
    out(
        true,
        softest.sigma,
        format!(
            "grainy film (-{shrink}% grain): suggested luma-only sigma 2.0 (the softest \
             rung, removes {:.1}% of the frame complexity) - compare the pictures and pick \
             your strength ({rung} rungs measured, up to sigma {:.0}); your pick is \
             remembered for this film",
            softest.shrink_pct, ladder[rung].sigma
        ),
    )
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Writes a strength choice into the settings the encode pipeline uses:
/// luma-only planes, bt 5, no sharpen (the bench's shape exactly).
/// `Some(sigma)` turns the denoiser on at that strength, `None` (= the
/// Reference picture, or a clean film) turns it off. Everything else
/// (block size, GPU id, ...) keeps the user's.
pub fn apply_choice(sigma: Option<f64>, denoise: &mut DenoiseSettings) {
    match sigma {
        Some(sigma) => {
            denoise.enabled = true;
            denoise.sigma = sigma;
            denoise.bt = AUTO_BT;
            denoise.plane_y = true;
            denoise.plane_u = false;
            denoise.plane_v = false;
            denoise.sharpen = 0.0;
        }
        None => denoise.enabled = false,
    }
}

/// Mean of the XPSNR frame property over a `vspipe -j` JSON array
/// (`[{"XPSNR_Y": 41.2, ...}, ...]`). vs-zip prints a `null` plane for a
/// bit-identical frame (real infinity): counted as [`XPSNR_DB_CAP`],
/// exactly like the Auto-Boost scorer. `None` when the property is
/// nowhere (a plugin failure keeps vspipe exit 0 with odd props, so the
/// caller must handle it).
pub fn parse_props_db_mean(json: &str, key: &str) -> Option<f64> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let items = value.as_array()?;
    let mut sum = 0.0;
    let mut n = 0usize;
    for item in items {
        match item.get(key) {
            Some(serde_json::Value::Null) => sum += XPSNR_DB_CAP,
            Some(v) => {
                if let Some(v) = v.as_f64() {
                    sum += v;
                } else {
                    continue;
                }
            }
            None => continue,
        }
        n += 1;
    }
    (n > 0).then_some(sum / n as f64)
}

// ---- Comparison samples (the Denoise page's 1:1 before/after crops) ----

/// Size of the 1:1 comparison crops (user-approved): three windows of
/// real pixels, side by side, fit the page and still show grain texture.
pub const SAMPLE_W: u32 = 480;
pub const SAMPLE_H: u32 = 270;

/// The mid-luma band (8-bit) a sample window should sit in: grain only
/// reads on the eye's working range - near black crushes it, blown
/// highlights hide it. Matches the brightness picks' middle quintile.
pub(crate) const GRAIN_LUMA_BAND: (u64, u64) = (40, 200);

/// Which probe frame the samples come from: the MIDDLE brightness pick.
/// The picks run dark to bright (10/30/50/70/90 % luma); film grain
/// reads best in mid-tones, so the middle one is the most revealing and
/// the most representative of the film.
pub fn representative_frame(picks: &[u64]) -> Option<u64> {
    picks.get(picks.len() / 2).copied()
}

/// The kinds of pictures a finished probe renders, in order: `"off"`
/// (the reference) then one per measured ladder rung:
/// `["off", "s2", "s3", "s4", "s5", "s6"]`. Each kind is both the cache
/// file suffix (`.sample-s4.ppm`) and the picker key. `None` when the
/// ladder is empty (nothing was measured - nothing to show).
pub fn sample_kinds(d: &AutoFitDecision) -> Option<Vec<String>> {
    if d.ladder.is_empty() {
        return None;
    }
    let mut kinds = vec!["off".to_string()];
    kinds.extend(d.ladder.iter().map(|p| format!("s{:.0}", p.sigma)));
    Some(kinds)
}

/// A picture kind the APP appends after a report lands: not a ladder
/// strength but "FFT3D with the settings the user has on the page right
/// now" (rendered by the master batch with the encoder's own filter line).
/// It has no cached small picture (empty path) and never feeds
/// `sample_sigma` / "Use this strength" - it is what you already have.
pub const CUSTOM_KIND: &str = "custom";

/// The strength a picture kind stands for (`"off"` = 0.0, `"s3"` = 3.0) -
/// the picker's button -> setting map.
pub fn sample_sigma(kind: &str) -> f64 {
    kind.strip_prefix('s')
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// The fixed height (UI points) of the Denoise picker's picture frame:
/// every strength draws inside the same rectangle, whatever the window or
/// the texture. The width is the page's.
pub const PICKER_FRAME_H_PT: f32 = 300.0;

/// The pan values (0..=1, the axis `crop::view_origin` reads) that bring a
/// region the probe picked to the CENTER of a preview window of `view` px
/// moving over a `frame` px film: the full-frame preview opens ON the
/// grainy region, and the reset button returns there. An axis where the
/// frame is not larger than the window has one position only: 0.0.
pub fn pan_for_region(
    region: (u32, u32, u32, u32),
    frame: (u32, u32),
    view: (u32, u32),
) -> (f32, f32) {
    let one = |extent: u32, view: u32, at: u32, size: u32| -> f32 {
        let free = extent.saturating_sub(view);
        if free == 0 {
            0.0
        } else {
            // Region center, minus half the window, clamped to the travel.
            let origin = (at + size / 2).saturating_sub(view / 2).min(free);
            (origin as f64 / free as f64) as f32
        }
    };
    (
        one(frame.0, view.0, region.0, region.2),
        one(frame.1, view.1, region.1, region.3),
    )
}

/// The filter call behind one sample kind (`"off"` = no filter call at
/// all, else luma-only bt 5 exactly like `apply_choice`). `None` for
/// [`CUSTOM_KIND`]: the picture of the page's own settings is not a
/// measured rung and has no probe call.
pub fn sample_filter_call(kind: &str) -> Option<String> {
    let sigma = kind.strip_prefix('s')?.parse::<f64>().ok()?;
    Some(fft3d_probe_call(sigma, AUTO_BT, true))
}

/// Append [`CUSTOM_KIND`] to a finished sample set (idempotent). It has
/// no cached file, so the paths list gets an empty entry of its own and
/// both lists stay the same length - the page renders that picture as a
/// full frame when it is clicked.
pub fn append_custom_kind(kinds: &mut Vec<String>, paths: &mut Vec<std::path::PathBuf>) {
    if kinds.iter().any(|k| k == CUSTOM_KIND) {
        return;
    }
    kinds.push(CUSTOM_KIND.to_string());
    paths.push(std::path::PathBuf::new());
}

/// What a finished sample set carries alongside the fit (cached): which
/// frame, where the crop sits, and which kinds were rendered - the
/// picture files derive their names from those.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleInfo {
    pub frame: u64,
    /// `x, y, w, h` of the crop inside the (user-cropped) frame.
    pub region: [u32; 4],
    /// The rendered kinds, in order (see [`sample_kinds`]).
    pub kinds: Vec<String>,
}

/// Pick the window of `out` size that best shows grain and detail in one
/// native-resolution gray frame: the grid of `out`-sized cells is scored
/// by the MEDIAN Laplacian energy (the high frequency every pixel
/// carries - grain, rich texture; flat areas, black bars and even a few
/// strong edges stay near 0 - the median is what tells a genuinely
/// grainy window from one holding a single sharp edge, which a mean
/// would reward), preferring cells inside the mid-luma band
/// [`GRAIN_LUMA_BAND`]: grain is what the eye can see, and night
/// windows (or blown highlights) - even a noisy night window, which the
/// tonemapped energy loves - render the ladder's differences invisible.
/// A frame with no cell in the band still gets its best-energy window.
/// The window lands at the centre of the winning cell. Deterministic: a
/// flat frame lands on the first cell (origin 0, 0); ties keep the
/// earlier cell; the origin is even-aligned (crop-friendly).
pub fn pick_grain_region(
    gray: &[u8],
    width: u32,
    height: u32,
    out: (u32, u32),
) -> Option<(u32, u32)> {
    let (w, h) = (out.0 as usize, out.1 as usize);
    let (width, height) = (width as usize, height as usize);
    if width < w || height < h || gray.len() < width * height {
        return None;
    }
    // (median energy, in the visible band, cell x, cell y)
    let mut best: Option<(u64, bool, usize, usize)> = None;
    let mut vals: Vec<u64> = Vec::with_capacity(w * h);
    for cy in (0..height).step_by(h) {
        for cx in (0..width).step_by(w) {
            let (x1, y1) = ((cx + w).min(width), (cy + h).min(height));
            vals.clear();
            let mut luma_sum = 0u64;
            let mut luma_n = 0u64;
            if x1 - cx >= 3 && y1 - cy >= 3 {
                for y in (cy + 1)..(y1 - 1) {
                    let row = y * width;
                    for x in (cx + 1)..(x1 - 1) {
                        let p = gray[row + x] as i64;
                        luma_sum += gray[row + x] as u64;
                        luma_n += 1;
                        let h = 2 * p - gray[row + x - 1] as i64 - gray[row + x + 1] as i64;
                        let v = 2 * p - gray[row + x - width] as i64 - gray[row + x + width] as i64;
                        vals.push(h.unsigned_abs() + v.unsigned_abs());
                    }
                }
            }
            if vals.is_empty() {
                continue; // a sliver row/column: no interior to score
            }
            // The median: select_nth_unstable places it, no full sort.
            let mid = vals.len() / 2;
            let (_, median, _) = vals.select_nth_unstable(mid);
            let energy = *median;
            let luma_mean = luma_sum / luma_n;
            let visible = luma_mean >= GRAIN_LUMA_BAND.0 && luma_mean <= GRAIN_LUMA_BAND.1;
            if best.is_none_or(|(b_energy, b_visible, _, _)| {
                (visible && !b_visible) || (visible == b_visible && energy > b_energy)
            }) {
                best = Some((energy, visible, cx, cy));
            }
        }
    }
    let (_, _, cx, cy) = best?;
    let ccx = cx + ((cx + w).min(width) - cx) / 2;
    let ccy = cy + ((cy + h).min(height) - cy) / 2;
    let x = ccx.saturating_sub(w / 2).min(width - w) as u32;
    let y = ccy.saturating_sub(h / 2).min(height - h) as u32;
    Some((x - x % 2, y - y % 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(frame: u64, luma: f64) -> FrameLuma {
        FrameLuma { frame, luma }
    }

    #[test]
    fn the_sample_frame_is_the_middle_brightness_pick() {
        assert_eq!(
            representative_frame(&[10, 600, 1200, 1800, 2400]),
            Some(1200)
        );
        assert_eq!(representative_frame(&[10, 600]), Some(600));
        assert_eq!(representative_frame(&[]), None);
    }

    #[test]
    fn the_sample_kinds_cover_the_reference_and_every_measured_rung() {
        let mut d = AutoFitDecision {
            denoise: true,
            sigma: 2.0,
            shrink_pct: 12.8,
            xpsnr_y2: Some(43.1),
            xpsnr_y3: Some(41.1),
            ladder: vec![
                LadderPoint {
                    sigma: 2.0,
                    shrink_pct: 10.0,
                    qual: Some(43.1),
                },
                LadderPoint {
                    sigma: 3.0,
                    shrink_pct: 20.0,
                    qual: Some(41.1),
                },
            ],
            chosen: None,
            reason: String::new(),
        };
        assert_eq!(
            sample_kinds(&d).unwrap(),
            ["off".to_string(), "s2".to_string(), "s3".to_string()]
        );
        assert_eq!(sample_filter_call("off"), None);
        let s2 = sample_filter_call("s2").unwrap();
        assert!(
            s2.contains("planes=[0]") && s2.contains("sigma=2.0"),
            "{s2}"
        );
        let s3 = sample_filter_call("s3").unwrap();
        assert!(
            s3.contains("planes=[0]") && s3.contains("sigma=3.0"),
            "{s3}"
        );
        // Nothing measured -> nothing to show (kinds None, never empty).
        d.ladder.clear();
        assert!(sample_kinds(&d).is_none());
    }

    #[test]
    fn the_custom_picture_is_appended_once_and_is_no_rung() {
        // The app-side "Your settings" picture joins the measured kinds
        // after a report lands: idempotent, paths aligned, and it carries
        // no probe call (so it can never be mistaken for a ladder rung).
        assert!(sample_filter_call(CUSTOM_KIND).is_none());
        let mut kinds = vec!["off".to_string(), "s2".to_string()];
        let mut paths = vec![
            std::path::PathBuf::from("a.ppm"),
            std::path::PathBuf::from("b.ppm"),
        ];
        append_custom_kind(&mut kinds, &mut paths);
        append_custom_kind(&mut kinds, &mut paths);
        assert_eq!(
            kinds,
            ["off".to_string(), "s2".to_string(), CUSTOM_KIND.to_string()]
        );
        assert_eq!(paths.len(), 3);
        assert!(paths[2].as_os_str().is_empty());
    }

    #[test]
    fn pick_grain_region_finds_the_highest_energy_window() {
        let (w, h) = (1920usize, 1080usize);
        // Flat 128 everywhere except a checkerboard filling cell (2, 2)
        // (x 960..1439, y 540..809): the window must centre on that cell.
        let mut gray = vec![128u8; w * h];
        for y in 540..810 {
            for x in 960..1440 {
                gray[y * w + x] = if (x + y) % 2 == 0 { 0 } else { 255 };
            }
        }
        assert_eq!(
            pick_grain_region(&gray, 1920, 1080, (480, 270)),
            Some((960, 540))
        );
        // A flat frame is deterministic: first cell -> origin (0, 0).
        let flat = vec![128u8; w * h];
        assert_eq!(
            pick_grain_region(&flat, 1920, 1080, (480, 270)),
            Some((0, 0))
        );
        // Frame smaller than the window, or a truncated buffer: None.
        let tiny = vec![0u8; 100 * 100];
        assert_eq!(pick_grain_region(&tiny, 100, 100, (480, 270)), None);
        assert_eq!(
            pick_grain_region(&gray[..gray.len() - 1], 1920, 1080, (480, 270)),
            None
        );
    }

    #[test]
    fn pick_grain_region_clamps_at_the_bottom_right_corner() {
        // Grain only in the last (partial) corner cell: the window must
        // be clamped flush to the frame edge, not run past it.
        let (w, h) = (1000usize, 600usize);
        let mut gray = vec![0u8; w * h];
        for y in 540..600 {
            for x in 960..1000 {
                gray[y * w + x] = if (x + y) % 2 == 0 { 255 } else { 0 };
            }
        }
        let (x, y) = pick_grain_region(&gray, 1000, 600, (480, 270)).unwrap();
        assert_eq!((x, y), (520, 330)); // centred on cell (750, 450), clamped
        assert!(x + 480 <= 1000 && y + 270 <= 600);
    }

    #[test]
    fn a_grainy_window_beats_one_holding_a_single_strong_edge() {
        let (w, h) = (1920usize, 1080usize);
        let mut gray = vec![0u8; w * h];
        // Cell (0, 0): fine low-amplitude checkerboard EVERYWHERE =
        // grain (median energy > 0, modest mean).
        for y in 0..270 {
            for x in 0..480 {
                gray[y * w + x] = if (x + y) % 2 == 0 { 3 } else { 0 };
            }
        }
        // Cell (1, 0): a big high-amplitude checkerboard BLOCK covering
        // only its middle - a sparse, strong edge pattern. Its MEAN
        // beats the grain cell, its MEDIAN is 0 (most pixels are flat).
        for y in 60..180 {
            for x in 540..660 {
                gray[y * w + x] = if (x + y) % 2 == 0 { 255 } else { 0 };
            }
        }
        // Median scoring -> the grain cell wins; a mean would pick the
        // block cell (origin 720-ish) instead.
        assert_eq!(
            pick_grain_region(&gray, 1920, 1080, (480, 270)),
            Some((0, 0))
        );
    }

    #[test]
    fn a_visible_grainy_window_beats_a_noisier_night_window() {
        let (w, h) = (1920usize, 1080usize);
        let mut gray = vec![4u8; w * h]; // near-black base: out of the band
                                         // Cell (0, 1): night grain (amplitude 8) - HIGH energy but
                                         // invisible in the dark: the band rule must reject it.
        for y in 270..540 {
            for x in 0..480 {
                gray[y * w + x] = if (x + y) % 2 == 0 { 12 } else { 4 };
            }
        }
        // Cell (2, 0): mid-tone grain (amplitude 4, luma ~127) - LOWER
        // energy but inside GRAIN_LUMA_BAND, so the eye can see it.
        for y in 0..270 {
            for x in 960..1440 {
                gray[y * w + x] = if (x + y) % 2 == 0 { 129 } else { 125 };
            }
        }
        assert_eq!(
            pick_grain_region(&gray, 1920, 1080, (480, 270)),
            Some((960, 0))
        );
    }

    #[test]
    fn the_sample_scripts_and_args_pin_the_window_the_region_and_the_format() {
        let gray = probe_gray_vpy(Path::new("c:/v/movie.mkv"), None, 1200, Some((8, 0, 8, 0)));
        assert!(gray.contains("clip = clip[1200:1201]"), "{gray}");
        assert!(gray.contains("core.std.Crop(clip, left=8, top=0, right=8, bottom=0)"));
        assert!(!gray.contains("FFT3D") && !gray.contains("Spline36"));
        let sample = probe_sample_vpy(
            Path::new("movie.mkv"),
            None,
            1200,
            1205,
            None,
            &fft3d_probe_call(3.0, 5, true),
        );
        assert!(sample.contains("clip = clip[1200:1205]"));
        assert!(sample.contains("FFT3D(clip, planes=[0], bt=5, sigma=3.0)"));
        assert!(!sample.contains("Spline36")); // native resolution - ffmpeg crops
        let ppm = probe_ppm_args(Path::new("c:/t/off.ppm"), false, (960, 540, 480, 270));
        assert!(ppm
            .windows(2)
            .any(|w| { w[0] == "-vf" && w[1] == "crop=480:270:960:540,format=rgb24" }));
        let hdr = probe_ppm_args(Path::new("o.ppm"), true, (0, 0, 2, 2));
        assert!(hdr
            .iter()
            .any(|a| a.contains("tonemap=hable") && a.contains("crop=2:2:0:0,format=rgb24")));
        // The full-frame master chain: same args, NO crop - the picker's
        // pan window is cut at draw time, not by ffmpeg.
        let full = probe_full_ppm_args(Path::new("c:/t/off.full.ppm"), false);
        assert!(full
            .windows(2)
            .any(|w| { w[0] == "-vf" && w[1] == "format=rgb24" }));
        assert!(!full.iter().any(|a| a.contains("crop=")));
        let full_hdr = probe_full_ppm_args(Path::new("o.ppm"), true);
        assert!(full_hdr
            .iter()
            .any(|a| a.contains("tonemap=hable") && a.ends_with("format=rgb24")));
        let gray_args = probe_gray_args(false);
        assert!(
            gray_args.iter().any(|a| a == "rawvideo")
                && gray_args.iter().any(|a| a == "format=gray")
        );
        let gray_hdr = probe_gray_args(true);
        assert!(
            gray_hdr.iter().any(|a| a == "-color_trc")
                && gray_hdr
                    .iter()
                    .any(|a| a.contains("tonemap=hable") && a.ends_with("format=gray"))
        );
        // The refactor kept the PNG chain byte-identical (HDR yuv420p).
        let png = probe_png_args(Path::new("c:/t/x.png"), true);
        assert!(
            png.iter().any(|a| a.ends_with("r=tv,format=yuv420p")),
            "{png:?}"
        );
    }

    #[test]
    fn pan_for_region_lands_the_window_exactly_on_the_picked_cut() {
        // A window exactly the region's size: the old exact placement, the
        // round-trip through view_origin must give the region back.
        let (px, py) = pan_for_region((1000, 500, 480, 270), (3840, 2160), (480, 270));
        assert_eq!(crate::crop::view_origin(3840, 480, px), 1000);
        assert_eq!(crate::crop::view_origin(2160, 270, py), 500);
        // A wider window (the picker's real shape): the region ends up
        // CENTERED, origin = region center - window/2 = 1240 - 480 = 760.
        let (px, _) = pan_for_region((1000, 500, 480, 270), (3840, 2160), (960, 270));
        assert_eq!(crate::crop::view_origin(3840, 960, px), 760);
        // An axis with no room has one position, and a region past the
        // travel (small source) clamps to the far end instead of 1.0+.
        assert_eq!(
            pan_for_region((0, 700, 480, 270), (480, 2160), (480, 270)).0,
            0.0
        );
        assert_eq!(
            pan_for_region((9999, 0, 480, 270), (1000, 1000), (480, 270)).0,
            1.0
        );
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
            q.contains("core.vszip.XPSNR(ref, clip, temporal=False).set_output()"),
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
        // `shrink_probe` %; XPSNR_Y constant.
        ProbeMeasurements {
            frames: vec![0, 600, 1200, 1800, 2400],
            png_off: vec![1_000_000; 5],
            png_probe: vec![(1000.0 - shrink_probe * 10.0) as u64 * 1000; 5],
            png_y2: vec![900_000; 5],
            png_y3: vec![800_000; 5],
            xpsnr_y2: vec![q2; 5],
            xpsnr_y3: vec![q3; 5],
            ..Default::default()
        }
    }

    #[test]
    fn a_clean_film_is_suggested_off_with_the_pictures_beneath() {
        let d = decide(&m(3.0, 90.0, 80.0));
        assert!(!d.denoise);
        assert!(d.reason.contains("clean film"), "{}", d.reason);
        // The ladder is still measured: the clean verdict is a default
        // button, not a locked door - the pictures underneath let a
        // borderline reading be overruled by the user.
        assert_eq!(d.ladder.len(), 2);
        // The film judged "no filter at all" measured 8.0 on the bench;
        // the gentlest one wanted measured 10.6 - the boundary sits
        // between the two.
        assert!(!decide(&m(CLEAN_SHRINK_PCT, 90.0, 80.0)).denoise);
        assert!(decide(&m(CLEAN_SHRINK_PCT + 0.5, 90.0, 80.0)).denoise);
    }

    #[test]
    fn a_grainy_film_is_suggested_the_softest_rung_whatever_scores_say() {
        // The dB level used to pick between sigma 2 and 3: the verdict
        // bench (docs/autofit-verdicts.md) proved no threshold reproduces
        // the judged strengths, so the suggestion is the softest rung and
        // the user picks over the comparison pictures.
        let d = decide(&m(15.0, 50.0, 30.0));
        assert!(d.denoise);
        assert_eq!(d.sigma, 2.0);
        assert!(d.reason.contains("softest"), "{}", d.reason);
        // The measured XPSNR columns travel along (descriptive).
        assert_eq!(d.xpsnr_y2, Some(50.0));
        assert_eq!(d.xpsnr_y3, Some(30.0));
        // Nobody picked yet: the suggestion stands.
        assert_eq!(d.chosen, None);
    }

    #[test]
    fn an_empty_probe_never_turns_the_denoiser_on() {
        let d = decide(&ProbeMeasurements::default());
        assert!(!d.denoise);
        assert!(d.reason.contains("measured nothing"), "{}", d.reason);
    }

    /// The m() helper's ladder: sigma 2 removes 10 %, sigma 3 removes
    /// 20 %; extend it with the top rungs for these tests.
    fn extended_ladder(q4: f64, q5: f64, q6: f64) -> ProbeMeasurements {
        let mut mm = m(20.0, 88.0, 70.0);
        mm.png_y4 = vec![838_000; 5]; // -16.2%
        mm.xpsnr_y4 = vec![q4; 5];
        mm.png_y5 = vec![807_000; 5]; // -19.3%
        mm.xpsnr_y5 = vec![q5; 5];
        mm.png_y6 = vec![780_000; 5]; // -22.0%
        mm.xpsnr_y6 = vec![q6; 5];
        mm
    }

    #[test]
    fn every_measured_rung_lands_in_the_ladder_and_the_suggestion_stays_soft() {
        // The picker's pictures are built from the measured ladder - all
        // five rungs travel in it, whatever the dB columns say (no
        // automatic climb since the verdict bench, 2026-12-19).
        let d = decide(&extended_ladder(60.0, 57.0, 56.0));
        assert_eq!(d.ladder.len(), 5);
        assert_eq!(d.sigma, 2.0);
        assert_eq!(
            ladder_line(&d.ladder, d.sigma),
            "s2* -10.0% 88.0dB | s3 -20.0% 70.0dB | s4 -16.2% 60.0dB | s5 -19.3% 57.0dB | s6 -22.0% 56.0dB"
        );
    }

    #[test]
    fn the_shrink_meter_averages_the_frames() {
        let mut mm = m(10.0, 80.0, 80.0);
        mm.png_probe = vec![900_000, 850_000]; // -10 %, -15 % (then ignored rows)
        mm.png_off = vec![1_000_000, 1_000_000, 0]; // a zero row is skipped
        assert!((grain_shrink_pct(&mm) - 12.5).abs() < 1e-6);
    }

    #[test]
    fn a_choice_becomes_exactly_the_bench_settings() {
        // Old manual values that must be reset by the apply.
        let mut denoise = DenoiseSettings {
            sharpen: 1.5,
            plane_u: true,
            ..Default::default()
        };
        apply_choice(Some(3.0), &mut denoise);
        assert!(denoise.enabled);
        assert_eq!(denoise.sigma, 3.0);
        assert_eq!(denoise.bt, AUTO_BT);
        assert!(denoise.plane_y && !denoise.plane_u && !denoise.plane_v);
        assert_eq!(denoise.sharpen, 0.0);

        // The Reference picture (or a clean film): the off switch.
        let mut denoise = DenoiseSettings {
            enabled: true,
            ..Default::default()
        };
        apply_choice(None, &mut denoise);
        assert!(!denoise.enabled);
    }

    #[test]
    fn xpsnr_props_average_the_frames_with_the_null_cap() {
        // Shape of `vspipe -j out.json x.vpy` output (one object/frame).
        // vs-zip prints `null` for a bit-identical frame (real infinity):
        // counted as XPSNR_DB_CAP, exactly like the Auto-Boost scorer.
        let json = r#"[{"XPSNR_Y": 41.2, "XPSNR_U": 44.0},
                      {"XPSNR_Y": 41.4},
                      {"XPSNR_Y": null},
                      {"_OTHER": 1.0}]"#;
        let v = parse_props_db_mean(json, "XPSNR_Y").unwrap();
        let expect = (41.2 + 41.4 + XPSNR_DB_CAP) / 3.0;
        assert!((v - expect).abs() < 1e-9, "{v}");
        assert!(parse_props_db_mean("[]", "XPSNR_Y").is_none());
        assert!(parse_props_db_mean("not json", "XPSNR_Y").is_none());
        assert!(parse_props_db_mean(json, "XPSNR_MISSING").is_none());
    }
}
