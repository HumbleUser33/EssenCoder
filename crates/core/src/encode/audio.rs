//! The audio chain: loudness measurement (whole-track, the lesson of
//! docs/loudness-measure-pitfall.md), the static-gain plan, and the exact
//! ffmpeg builders for FLAC copy, Opus encode and the direct fallback.
use super::settings::default_true;
use serde::{Deserialize, Serialize};

/// Rate mode of the Opus encoder (StaxRip: Mode). VBR is the codec's
/// default and StaxRip's; CBR exists for strict streaming setups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpusRateMode {
    #[default]
    Vbr,
    /// Constrained VBR (opusenc `--cvbr`): VBR capped at the bitrate.
    Cvbr,
    /// Constant bitrate (opusenc `--hard-cbr`).
    Cbr,
}

/// Tuning preset of the Opus encoder (StaxRip: Tune). ffmpeg's libopus
/// exposes an application type: audio is the faithful default (what both
/// Auto and Music mean), voip the speech-optimized mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpusTune {
    #[default]
    Auto,
    Music,
    Speech,
}

/// Channel layout fed to the encoder (StaxRip: Downmix). The downmix
/// itself happens with `-ac` on the way into the encoder, exactly where
/// StaxRip's `ConvertFF` applies it (v0.3.13: the FLAC is a bit-exact copy
/// of the source, so the filter chain lives in the Opus step).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpusDownmix {
    #[default]
    Original,
    Mono,
    Stereo,
}

/// What the volume of a re-encoded track is brought to (v0.3.14): one
/// static gain computed from the measurement over the WHOLE track, never a
/// dynamic normalization.
///
/// Why static, from the real files (2026-12-14, `docs/loudness-measure-pitfall.md`):
/// ffmpeg's `loudnorm` - StaxRip's old reference and our own until v0.3.13 -
/// switches to dynamic mode when a film's loudness range exceeds its 7 LU
/// target and squeezes that range (measured on a 2 h 36 movie: 18.9 LU in,
/// 10.6 LU out, samples pinned at full scale) and its measurement pass cost
/// 427 s on that file where the R128 scanner used below needs 55 s.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpusTarget {
    /// -20 LUFS: full and clear without a listener reaching for the remote
    /// (the shipped default: louder than the streaming platforms' -23/-24,
    /// far from the crushing +0 LUFS a wrongly-measured gain produces).
    #[default]
    Lufs20,
    /// -24 LUFS: what the streaming platforms and StaxRip's own defaults
    /// normalize to.
    Lufs24,
    /// -17 LUFS: deliberately loud (the old "podcast" number).
    Lufs17,
    /// StaxRip's idea: bring the loudest part of the track to full scale
    /// (a true peak of 0 dBTP) instead of aiming at a loudness number.
    Peak,
}

impl OpusTarget {
    /// The UI label of the Audio page's "Volume target" combo.
    pub fn label(self) -> &'static str {
        match self {
            OpusTarget::Lufs20 => "-20 LUFS (recommended)",
            OpusTarget::Lufs24 => "-24 LUFS (streaming standard)",
            OpusTarget::Lufs17 => "-17 LUFS (loud)",
            OpusTarget::Peak => "Peak to full scale (StaxRip)",
        }
    }

    /// The loudness the target aims at (None for [`OpusTarget::Peak`],
    /// which aims at the true peak instead).
    pub fn lufs(self) -> Option<f64> {
        match self {
            OpusTarget::Lufs20 => Some(-20.0),
            OpusTarget::Lufs24 => Some(-24.0),
            OpusTarget::Lufs17 => Some(-17.0),
            OpusTarget::Peak => None,
        }
    }
}

/// How the dynamic range of a re-encoded track is treated (0.7 ask: a
/// static gain moves the whole track, so a movie's 18 LU contrast - quiet
/// dialogue, huge action - survives normalization exactly as the mix has
/// it, which is tiring on a normal evening). Three levels, all decided
/// before the encode; measured with the bundled ffmpeg (2026-12-18):
///
/// | mode | synthetic film (15 s quiet + 15 s loud) |
/// |---|---|
/// | baseline | I -5.8 LUFS, max -2.0 dBFS |
/// | Soft | I -15.9 (the loud part eased ~10 dB, quiet part untouched), max -3.1 |
/// | Balanced | I -20.0 exactly, max -6.8, the contrast levelled |
///
/// Soft is a single `acompressor` pass and keeps the static gain (so it
/// only ever pulls DOWN, the ceiling rules of [`loudness_gain_db`] still
/// apply, and quiet material - below the threshold - is bit-for-bit the
/// gain result). Balanced is ffmpeg's `loudnorm` in its dynamic mode
/// (`linear=false`, no measured values): it replaces the static gain and
/// aims at the target with a live compressor, StaxRip's two-pass effect
/// in one pass and without its slow measurement. Both ride the encode;
/// neither adds a pass over the audio (the loudness measurement that logs
/// the track runs anyway when Normalize is on).
///
/// Multichannel was measured, not assumed: `acompressor` keeps a 5.1
/// stream 5.1 at its rate, and `loudnorm` does too (it does process at
/// 192 kHz internally - Opus resamples to 48 k anyway, so nothing is
/// changed downstream).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpusDynamics {
    /// One static gain, the film's own contrast preserved. The enum default
    /// ON PURPOSE: it is the fallback for files written before the option
    /// existed (see [`OpusSettingsRepr::dynamics`]), and those files did
    /// exactly this - no settings migration may ever make an existing
    /// install change its sound by itself. New installs get Soft through
    /// [`OpusSettings::default`].
    #[default]
    Original,
    /// After the gain, a gentle compressor: sustained loud passages come
    /// down a few dB, quiet ones do not move, transients keep their punch
    /// (30 ms attack). The threshold is linear 0.126, which is -18 dBFS
    /// (the bundled build takes a linear value here, NOT the `-18dB` text
    /// other ffmpeg docs show). Shipped default for new installs since 0.9.
    Soft,
    /// ffmpeg's `loudnorm` in dynamic mode: dialogue and action meet in the
    /// middle around the [`OpusSettings::target`]. Clearly flattens the
    /// mix (the filter's LRA target is set to 11 LU - gentler than its
    /// default 7, and a film naturally sits near 18); this is the
    /// StaxRip-style balance.
    Balanced,
}

impl OpusDynamics {
    /// The UI label of the Audio page's "Dynamics" combo.
    pub fn label(self) -> &'static str {
        match self {
            OpusDynamics::Original => "Original (keep the film's contrast)",
            OpusDynamics::Soft => "Soft (ease the loudest passages)",
            OpusDynamics::Balanced => "Balanced (level everything)",
        }
    }

    /// The `acompressor` filter string of [`OpusDynamics::Soft`] (option
    /// names and value types checked against the bundled
    /// `ffmpeg -h filter=acompressor`: threshold linear 0.000976..1,
    /// attack/release in ms). RMS detection (the filter default) is what
    /// makes it ride sustained loudness while a fast hit still gets
    /// through the 30 ms attack - a night mode, not a squasher.
    fn soft_af() -> &'static str {
        "acompressor=threshold=0.126:ratio=3:attack=30:release=350"
    }

    /// The `loudnorm` filter string of [`OpusDynamics::Balanced`]: the
    /// target's LUFS (the Peak target has none - dynamic mode must aim at
    /// a loudness number, so it falls back to -20 and still chases the
    /// full-scale peak aim as its TP ceiling), LRA 11 LU, `linear=false`
    /// forces the live-compressor mode that needs no measured values
    /// (without measured_* ffmpeg could still fall back to linear).
    fn balanced_af(target: OpusTarget) -> String {
        let i = target.lufs().unwrap_or(-20.0);
        let tp = if target == OpusTarget::Peak {
            PEAK_TARGET_DBTP
        } else {
            TRUE_PEAK_CEIL_DBTP
        };
        format!("loudnorm=I={i}:TP={tp}:LRA=11:linear=false")
    }
}

/// The output true peak never goes above this (dBTP). A lossy encoder can
/// overshoot the samples it is given (an Opus file measured +1.7 dBFS of
/// sample peak from a chain that only reached 0), so the gain stops 1 dB
/// short of full scale; [`PEAK_TARGET_DBTP`] is the one target that does not
/// keep that room, because reaching full scale IS its point.
pub(crate) const TRUE_PEAK_CEIL_DBTP: f64 = -1.0;
/// The true peak [`OpusTarget::Peak`] aims at (StaxRip's full-scale aim).
pub(crate) const PEAK_TARGET_DBTP: f64 = 0.0;
/// A gain is never larger than this (a track reading 30 dB below target is a
/// measurement to distrust, not +30 dB to apply) nor a reduction deeper -
/// both limits only ever show up in the log as the reason.
pub(crate) const MAX_GAIN_DB: f64 = 20.0;

/// The "Encode to Opus" choice (v0.3.14: a **bit-exact FLAC copy** of the
/// track, a loudness measurement over that copy, then FLAC to Opus with one
/// static gain computed from it). Only the `Select` mode uses it, and only
/// when `reencode` is on - the old copy-everything behavior stays the
/// default.
///
/// `#[serde(from)]` is the migration path: files written by v0.3.13 carry a
/// `measure` key and no `target`, and must load as what they did before
/// (see [`OpusSettingsRepr`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "OpusSettingsRepr")]
pub struct OpusSettings {
    /// Re-encode the chosen tracks to Opus instead of copying them.
    /// Default off: profiles and queue files written before this feature
    /// keep copying their tracks.
    #[serde(default)]
    pub reencode: bool,
    /// Opus bitrate in kbit/s; 0 = auto by channel count
    /// (mono 96, stereo 160, 5.1 250, 7.1 and above 300 - the 250 the user
    /// standardizes on for 5.1, scaled down where it would be wasted).
    #[serde(default)]
    pub bitrate_kbps: u32,
    pub mode: OpusRateMode,
    pub tune: OpusTune,
    /// Frame duration in ms (2.5..60, the codec's own values; 20 = the
    /// default everywhere, StaxRip included).
    #[serde(default = "default_opus_frame_ms")]
    pub frame_ms: f64,
    /// Expected packet loss in % (opusenc `--expect-loss`); 0 = off.
    #[serde(default)]
    pub packet_loss: u32,
    pub downmix: OpusDownmix,
    /// Bring the track to [`OpusSettings::target`] with one static gain
    /// (on by default, like StaxRip's normalize; off keeps the source volume
    /// exactly as it is).
    #[serde(default = "default_true")]
    pub normalize: bool,
    /// Intensity-stereo phase inversion (on = the libopus and StaxRip
    /// default; only turning it off changes the command).
    #[serde(default = "default_true")]
    pub phase_inversion: bool,
    /// What the volume is brought to (see [`OpusTarget`]).
    pub target: OpusTarget,
    /// Never make a track quieter than the source: a file already louder
    /// than the target is left alone (gain 0) instead of being turned down.
    /// Shipped on, and the reason it exists as a choice: a track whose
    /// measurement is unusable is encoded with 0 dB (see
    /// [`parse_loudness`]), and a user who wants the target applied exactly
    /// both ways can turn this off.
    pub never_reduce: bool,
    /// How the loud/quiet contrast is treated on the way in (see
    /// [`OpusDynamics`]; a fresh install starts on `Soft`). Applies only
    /// while `normalize` is on - the same
    /// gate as the target: normalize off keeps the source sound exactly.
    pub dynamics: OpusDynamics,
}

/// The on-disk shape of [`OpusSettings`]: every key optional, plus the keys
/// older versions wrote. A file that carries `measure` (v0.3.13) is
/// normalized to -24 LUFS by definition - that was the only target then - so
/// it loads as [`OpusTarget::Lufs24`] and the user sees the number their file
/// was made with; the method itself changed anyway, so that encode is built
/// once more with the new pipeline. Files with neither key (v0.3.12 and
/// older) get the shipped default.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OpusSettingsRepr {
    reencode: bool,
    bitrate_kbps: u32,
    mode: OpusRateMode,
    tune: OpusTune,
    #[serde(default = "default_opus_frame_ms")]
    frame_ms: f64,
    packet_loss: u32,
    downmix: OpusDownmix,
    #[serde(default = "default_true")]
    normalize: bool,
    #[serde(default = "default_true")]
    phase_inversion: bool,
    target: Option<OpusTarget>,
    never_reduce: Option<bool>,
    /// Absent in every file written before the option existed - and the
    /// enum default (`Original`) is exactly what those files did.
    #[serde(default)]
    dynamics: OpusDynamics,
    /// v0.3.13's "Volume measure" choice, gone from the UI with the
    /// `loudnorm` pipeline it described.
    measure: Option<LegacyMeasure>,
}

/// See [`OpusSettingsRepr::measure`]. Both of its values meant -24 LUFS.
#[derive(Debug, Deserialize)]
enum LegacyMeasure {
    Staxrip,
    OfficialR128,
}

impl From<OpusSettingsRepr> for OpusSettings {
    fn from(r: OpusSettingsRepr) -> Self {
        Self {
            reencode: r.reencode,
            bitrate_kbps: r.bitrate_kbps,
            mode: r.mode,
            tune: r.tune,
            frame_ms: r.frame_ms,
            packet_loss: r.packet_loss,
            downmix: r.downmix,
            normalize: r.normalize,
            phase_inversion: r.phase_inversion,
            target: r.target.unwrap_or(if r.measure.is_some() {
                OpusTarget::Lufs24
            } else {
                OpusTarget::default()
            }),
            never_reduce: r.never_reduce.unwrap_or(true),
            dynamics: r.dynamics,
        }
    }
}

fn default_opus_frame_ms() -> f64 {
    20.0
}

impl Default for OpusSettings {
    fn default() -> Self {
        Self {
            reencode: false,
            bitrate_kbps: 0,
            mode: OpusRateMode::default(),
            tune: OpusTune::default(),
            frame_ms: default_opus_frame_ms(),
            packet_loss: 0,
            downmix: OpusDownmix::default(),
            normalize: true,
            phase_inversion: true,
            target: OpusTarget::default(),
            never_reduce: true,
            // New installs start on Soft (0.9). Deliberately NOT
            // `OpusDynamics::default()`: the enum default is Original, the
            // fallback every file written before the option must keep, and
            // a stored file keeps its own value either way - only a
            // settings.json that does not exist yet reaches this line.
            dynamics: OpusDynamics::Soft,
        }
    }
}

/// What the two measurement filters of [`loudness_measure_af`] report about
/// one track: `ebur128` for the gated EBU R128 loudness and the true peak,
/// `volumedetect` for the sample peak (the number StaxRip's log shows, which
/// is what a user compares when they check a file against it). Only ever a
/// *validated* reading - see [`parse_loudness`] for why that is the whole
/// point of v0.3.14.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// Integrated loudness (LUFS), the number the target is compared to.
    pub integrated: f64,
    /// Loudness range (LU) - logged so a compressed track is visible, never
    /// used to compute the gain.
    pub lra: f64,
    /// Loudest sample (dBFS, `volumedetect`'s `max_volume`): logged and
    /// compared against StaxRip, never used for the gain (the true peak
    /// governs that), so `None` - a run that printed no `volumedetect`
    /// summary - is not a reason to drop the reading.
    pub sample_peak: Option<f64>,
    /// True peak (dBTP, `ebur128` with `peak=true`): what the gain limiter
    /// watches, because it is the peak a player actually renders.
    pub true_peak: f64,
    /// How many summary blocks the run printed (more than one = ffmpeg
    /// rebuilt the filter graph mid-stream, and every block before the last
    /// measures a fragment of the track).
    pub blocks: usize,
}

/// Why the gain is smaller than the target asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainLimit {
    /// The target was reached.
    None,
    /// More would have pushed the true peak past the ceiling
    /// ([`TRUE_PEAK_CEIL_DBTP`], or [`PEAK_TARGET_DBTP`] for the Peak
    /// target): the track simply has no headroom left.
    TruePeak,
    /// The track is already at or above the target and
    /// [`OpusSettings::never_reduce`] is on.
    AlreadyAtTarget,
    /// [`MAX_GAIN_DB`] capped a very quiet track.
    RaiseCap,
    /// [`MAX_GAIN_DB`] capped a very loud reduction (only possible with
    /// `never_reduce` off).
    ReduceCap,
}

impl GainLimit {
    /// The words the log puts after the gain.
    pub fn explain(self) -> &'static str {
        match self {
            GainLimit::None => "",
            GainLimit::TruePeak => " (no headroom left: limited by the true peak)",
            GainLimit::AlreadyAtTarget => " (already at or above the target)",
            GainLimit::RaiseCap => " (capped at +20 dB)",
            GainLimit::ReduceCap => " (capped at -20 dB)",
        }
    }
}

/// What to apply to one track, and why it may be less than the target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GainPlan {
    /// Tenth of a dB, signed; what [`volume_af`] writes.
    pub gain_db: f64,
    /// See [`GainLimit`].
    pub limit: GainLimit,
}

/// The channel count that actually reaches the Opus encoder: a downmix
/// set on the Audio page replaces the source's count (it is applied with
/// `-ac` in the Opus step, see [`audio_filter_args`]). Unknown counts
/// assume stereo.
fn opus_effective_channels(s: &OpusSettings, source_channels: Option<u32>) -> u32 {
    match s.downmix {
        OpusDownmix::Mono => 1,
        OpusDownmix::Stereo => 2,
        OpusDownmix::Original => source_channels.unwrap_or(2),
    }
}

/// Opus bitrate for one track (kbit/s): the manual value when > 0, else
/// auto by the effective channel count (a downmix on the Audio page
/// counts) - mono 96, stereo 160, 5.1 250 (the 250 the user standardizes
/// on), 7.1 and above 300 (the extra channels need proportionally more).
/// An unknown channel count assumes stereo: a smaller file beats
/// an over-sized guess.
pub(crate) fn opus_bitrate_kbps(s: &OpusSettings, channels: Option<u32>) -> u32 {
    if s.bitrate_kbps > 0 {
        return s.bitrate_kbps;
    }
    match opus_effective_channels(s, channels) {
        0 | 1 => 96,
        2 => 160,
        3..=6 => 250,
        _ => 300,
    }
}

/// Loudness number without a trailing ".0" (ffmpeg parses "-24" like
/// "-24.0"; the log reads better and the command stays short).
fn fmt_lufs(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// The `-af` of the measurement pass: `ebur128` for the EBU R128 loudness
/// and the true peak (`peak=true`; `framelog=quiet` because the default
/// prints one line per 100 ms frame and the Summary is all we want) plus
/// `volumedetect` for the sample peak, which is the number StaxRip's log
/// shows and what a user compares a file against.
///
/// It runs as its OWN pass over the finished FLAC, never folded into the
/// FLAC write (measured 2026-12-14, the bundled build, 90 s of an E-AC3 5.1
/// track hashed with ffmpeg's md5 muxer): a clean copy hashes `49eec1…` and
/// is reproducible, while the same write through `ebur128` hashes `5417…`,
/// through `volumedetect` comes out **16-bit** instead of 24 (`173c…`, half
/// the file) and through both `9588…` - the analysis filters take part in the
/// encoder's sample-format negotiation and touch the samples. A bit-exact
/// FLAC is what makes the track cacheable and re-measurable, so the FLAC
/// stays clean and the (thrown-away) measurement reads it afterwards.
/// Cheap: 55.3 s for a 2 h 36 film through `ebur128` and 14.5 s through
/// `volumedetect` decoding the source; the FLAC decode is faster still.
pub fn loudness_measure_af() -> &'static str {
    "volumedetect,ebur128=peak=true:framelog=quiet"
}

/// Read the whole chosen track through [`loudness_measure_af`] and discard
/// it (`-f null NUL`); its two summaries land on stderr for
/// [`parse_loudness`]. Track selection uses the absolute ffprobe stream
/// index, exactly like the mux maps it.
///
/// ffmpeg's live stats lines stay ON (only the banner is hidden): they
/// carry the `time=` position the audio bar turns into a percentage, and
/// [`parse_loudness`] reads only the `Summary:`/volumedetect blocks, so
/// the stats lines are noise it never sees.
pub fn loudness_measure_args(source: &std::path::Path, stream_index: u32) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        format!("0:{stream_index}"),
        "-sn".to_string(),
        "-vn".to_string(),
        "-af".to_string(),
        loudness_measure_af().to_string(),
        "-f".to_string(),
        "null".to_string(),
        "NUL".to_string(),
    ]
}

/// ffmpeg's number text as a value a filter may receive. Rust parses the
/// `-inf` ffmpeg prints for an unmeasurable track into a real `f64`, so
/// `is_finite()` is what keeps it out: `measured_I=-inf` was refused by
/// ffmpeg with "Result too large" (the message that hid the cause for a
/// whole movie encode, `docs/loudness-measure-pitfall.md`), and the same
/// trap sits in front of every option that takes a dB number.
fn parse_db(text: &str) -> Option<f64> {
    let v: f64 = text.split_whitespace().next()?.parse().ok()?;
    v.is_finite().then_some(v)
}

/// The value of `key:` inside one block of ffmpeg's summary text (`key` is
/// matched as a whole word at the start of a line, so `I:` cannot land on
/// `LRA high:`).
fn grab_key(block: &str, key: &str) -> Option<f64> {
    block
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(key))?
        .split_once(':')
        .and_then(|(_, v)| parse_db(v))
}

/// What the run of [`loudness_measure_args`] measured, from the **last
/// valid summary block of each filter**.
///
/// The rule, and the reason v0.3.14 exists (measured on the user's
/// `Hope.mkv`, a 2 h 36 film, stream 4): ffmpeg rebuilds the filter graph
/// when a stream's channel-metadata differs from what the container declared
/// (`Reconfiguring filter graph because downmix medatata changed`) and prints
/// the discarded instance's summary *before* the real one. Its loudnorm block
/// read `-inf` (our first-match grabber forwarded it, ffmpeg refused, the
/// track died); its `ebur128` block read **-33.8 LUFS where the film is
/// -20.3** - a finite, plausible number 13.5 dB off, so filtering the
/// obviously-bad values is not enough: the block that saw the whole track
/// wins.
///
/// Ranges are the ones ffmpeg itself accepts or prints; anything outside is
/// treated as no reading rather than guessed around. The three `ebur128`
/// numbers are required together (they come from one block and the gain uses
/// two of them), the `volumedetect` peak is optional; None when no block
/// survived: the caller then encodes the track at the source volume (a wrong
/// gain is worse than no gain).
pub fn parse_loudness(text: &str) -> Option<Loudness> {
    // ebur128: one "Summary:" block per filter instance, the last usable one
    // is the instance that saw the end of the track.
    let mut blocks = 0usize;
    let mut ebur: Option<(f64, f64, f64)> = None;
    let mut at = 0usize;
    while let Some(rel) = text[at..].find("Summary:") {
        let start = at + rel + "Summary:".len();
        let end = text[start..]
            .find("Summary:")
            .map_or(text.len(), |r| start + r);
        blocks += 1;
        let block = &text[start..end];
        let i = grab_key(block, "I:").filter(|v| (-70.0..=5.0).contains(v));
        let lra = grab_key(block, "LRA:").filter(|v| (0.0..=60.0).contains(v));
        let peak = grab_key(block, "Peak:").filter(|v| (-120.0..=12.0).contains(v));
        if let (Some(i), Some(lra), Some(peak)) = (i, lra, peak) {
            ebur = Some((i, lra, peak));
        }
        at = end;
    }
    let (integrated, lra, true_peak) = ebur?;
    // volumedetect: one group per instance (`n_samples:` first, then mean and
    // max). The instance that saw the most samples is the track: a fragment
    // reports seconds where the film has hours (measured: 552960 samples =
    // 1.92 s of a 2 h 36 film, and that fragment is exactly the `max_volume:
    // -23.3 dB` that made StaxRip apply +23.3 dB of gain to a file needing
    // +2.1).
    let mut best: Option<(u64, f64)> = None;
    let mut samples = 0u64;
    for line in text.lines().filter(|l| l.contains("volumedetect")) {
        if let Some((_, rest)) = line.split_once("n_samples:") {
            samples = rest
                .split_whitespace()
                .next()
                .and_then(|t| t.parse().ok())
                .unwrap_or(0);
        } else if let Some((_, rest)) = line.split_once("max_volume:") {
            if let Some(db) = parse_db(rest).filter(|v| (-120.0..=12.0).contains(v)) {
                if best.is_none_or(|(seen, _)| samples > seen) {
                    best = Some((samples, db));
                }
            }
        }
    }
    Some(Loudness {
        integrated,
        lra,
        sample_peak: best.map(|(_, db)| db),
        true_peak,
        blocks,
    })
}

/// The gain as an exact tenth of a dB (what ffmpeg's `volume` filter is fed;
/// finer has no meaning next to a lossy encode).
fn tenth(db: f64) -> f64 {
    (db * 10.0).round() / 10.0
}

/// The one static gain a track gets, from its measurement (v0.3.14).
///
/// Two numbers decide it: how far the track is from the loudness the user
/// asked for, and how much headroom its **true peak** leaves before
/// [`TRUE_PEAK_CEIL_DBTP`] (the Peak target aims at full scale instead,
/// StaxRip's idea). Whichever is smaller wins, so a quiet track is brought up
/// to its target but never past the point where it would clip, and the reason
/// a target could not be reached is reported ([`GainLimit`]) instead of being
/// a mystery in the log. No dynamic compression anywhere: the whole track
/// moves by the same number of dB, so its dynamic range comes out untouched
/// (measured on the reference film: `loudnorm` squeezed 18.9 LU to 10.6 LU).
pub fn loudness_gain_db(l: &Loudness, target: OpusTarget, never_reduce: bool) -> GainPlan {
    let wanted = match target.lufs() {
        Some(t) => t - l.integrated,
        None => PEAK_TARGET_DBTP - l.true_peak,
    };
    let ceil = if target == OpusTarget::Peak {
        PEAK_TARGET_DBTP
    } else {
        TRUE_PEAK_CEIL_DBTP
    };
    let room = ceil - l.true_peak;
    let mut gain = wanted;
    let mut limit = GainLimit::None;
    if room < gain {
        gain = room;
        limit = GainLimit::TruePeak;
    }
    if gain > MAX_GAIN_DB {
        gain = MAX_GAIN_DB;
        limit = GainLimit::RaiseCap;
    }
    if gain < -MAX_GAIN_DB {
        gain = -MAX_GAIN_DB;
        limit = GainLimit::ReduceCap;
    }
    // Rounding never pushes a BOOST past the ceiling the limiter enforced (a
    // reduction cannot, so the check is for positive gains only).
    let mut gain = tenth(gain);
    if gain > 0.0 && gain > room {
        gain = tenth(room - 0.1);
    }
    if gain < 0.0 && never_reduce {
        return GainPlan {
            gain_db: 0.0,
            limit: if limit == GainLimit::TruePeak {
                GainLimit::TruePeak
            } else {
                GainLimit::AlreadyAtTarget
            },
        };
    }
    GainPlan {
        gain_db: gain,
        limit,
    }
}

/// The position ffmpeg reports on its stats lines: `time=00:01:23.45` ->
/// `83.45`. ffmpeg rewrites one such line every half
/// second or so to stderr (they are CR-separated - the line splitter used
/// here splits CR too), which is what turns a silent child into a real
/// progress bar: position / total duration = the percentage. `None` for any
/// other line (including `time=N/A` and a truncated tail).
pub fn ffmpeg_time_secs(line: &str) -> Option<f64> {
    let mut rest = line;
    let after = loop {
        let (before, tail) = rest.split_once("time=")?;
        // A word character before `time=` means it is part of a longer word
        // (`runtime=...` in some tool's text) - not ffmpeg's stats field.
        if before
            .chars()
            .last()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        {
            break tail;
        }
        rest = tail;
    };
    let hms: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ':')
        .collect();
    if hms.is_empty() {
        return None; // `time=N/A` and friends
    }
    let mut secs = 0.0f64;
    for p in hms.split(':') {
        secs = secs * 60.0 + p.parse::<f64>().ok()?;
    }
    // The fractional part right after the seconds (`.45`), if present.
    let frac: String = after[hms.len()..]
        .chars()
        .skip(1)
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if !frac.is_empty() && after.as_bytes().get(hms.len()) == Some(&b'.') {
        secs += frac.parse::<f64>().ok()? / 10f64.powi(frac.len() as i32);
    }
    Some(secs)
}

/// The static gain applied on the way into the encoder. A leading `+` is what
/// ffmpeg's `volume` filter takes for a boost (measured with the bundled
/// build: `volume=+1.1dB`, `volume=-3.5dB` and `volume=0dB` all accepted),
/// and the tenth matches what [`loudness_gain_db`] returned.
fn volume_af(gain_db: f64) -> String {
    format!("volume={gain_db:+.1}dB")
}

/// The filters of the encode (the Opus step and the direct fallback): the
/// volume handling first, then the `-ac` downmix. The volume handling is
/// one of the three [`OpusDynamics`] modes - `Original` is the static gain
/// alone (and a gain of exactly 0 dB leaves the `-af` out entirely, so an
/// untouched track shows no filter in the command at all), `Soft` stacks
/// the gentle compressor after that gain, `Balanced` replaces the gain
/// with `loudnorm`'s dynamic mode. Dynamics applies only while `normalize`
/// is on: with normalize off the caller passes no gain and no filter chain
/// is built, the source sound stays exactly as it is.
fn audio_filter_args(gain_db: Option<f64>, s: &OpusSettings) -> Vec<String> {
    let mut af: Vec<String> = Vec::new();
    if s.normalize {
        match s.dynamics {
            OpusDynamics::Original => {
                if let Some(db) = gain_db.filter(|v| *v != 0.0) {
                    af.push(volume_af(db));
                }
            }
            OpusDynamics::Soft => {
                if let Some(db) = gain_db.filter(|v| *v != 0.0) {
                    af.push(volume_af(db));
                }
                af.push(OpusDynamics::soft_af().to_string());
            }
            OpusDynamics::Balanced => af.push(OpusDynamics::balanced_af(s.target)),
        }
    }
    let mut args = Vec::new();
    if !af.is_empty() {
        args.extend(["-af".to_string(), af.join(",")]);
    }
    match s.downmix {
        OpusDownmix::Original => {}
        OpusDownmix::Mono => args.extend(["-ac".to_string(), "1".to_string()]),
        OpusDownmix::Stereo => args.extend(["-ac".to_string(), "2".to_string()]),
    }
    args
}

/// Step 1 ("write the FLAC"): decode the chosen track to a **bit-exact**
/// copy of the source - no filter, nothing applied to the sound (see
/// [`loudness_measure_af`] for the measurements that rule any analysis filter
/// out of this write). The gain and the downmix live in the Opus step, so the
/// FLAC of a track is the same file whatever the volume choice is: it can
/// stay a reusable intermediate and a later measurement always reads exactly
/// what was encoded.
///
/// Why the FLAC at all: measuring and encoding both have to read the track,
/// and decoding a FLAC is far cheaper than decoding TrueHD or DTS - so the
/// source is read ONCE per track instead of three times.
pub fn opus_flac_args(
    source: &std::path::Path,
    stream_index: u32,
    out_flac: &std::path::Path,
) -> Vec<String> {
    vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        format!("0:{stream_index}"),
        "-c:a".to_string(),
        "flac".to_string(),
        out_flac.display().to_string(),
    ]
}

/// The libopus encoder options shared by step 3 and the direct fallback
/// (see [`opus_encode_args`] for what each one is).
fn libopus_args(s: &OpusSettings, eff_channels: u32) -> Vec<String> {
    let mut args = vec![
        "-c:a".to_string(),
        "libopus".to_string(),
        "-b:a".to_string(),
        format!("{}k", opus_bitrate_kbps(s, Some(eff_channels))),
        "-vbr".to_string(),
        match s.mode {
            OpusRateMode::Vbr => "on",
            OpusRateMode::Cvbr => "constrained",
            OpusRateMode::Cbr => "off",
        }
        .to_string(),
        "-application".to_string(),
        match s.tune {
            OpusTune::Speech => "voip",
            OpusTune::Auto | OpusTune::Music => "audio",
        }
        .to_string(),
        "-frame_duration".to_string(),
        fmt_lufs(s.frame_ms),
    ];
    if (3..=8).contains(&eff_channels) {
        args.extend([
            "-channel_layout".to_string(),
            match eff_channels {
                3 => "3.0",
                4 => "quad",
                5 => "5.0",
                6 => "5.1",
                7 => "6.1",
                _ => "7.1",
            }
            .to_string(),
        ]);
    }
    if s.packet_loss > 0 {
        args.extend([
            "-packet_loss".to_string(),
            s.packet_loss.clamp(0, 100).to_string(),
        ]);
    }
    if !s.phase_inversion {
        args.extend(["-apply_phase_inv".to_string(), "false".to_string()]);
    }
    args
}

/// Step 2 ("FLAC to Opus") with ffmpeg's libopus - the encoder StaxRip
/// itself migrated its new Opus profiles to. Option mapping verified
/// against the bundled `ffmpeg -h encoder=libopus`; the codec fixes
/// complexity at 10 ("best", StaxRip's default too), so StaxRip's
/// Quality/Complexity fields have no counterpart and none is needed.
/// Frame duration and application are always explicit: the Encode-page
/// command preview then mirrors the UI one-for-one.
///
/// The one static gain and the downmix are applied HERE (v0.3.14: the FLAC is
/// a bit-exact copy, so the filter chain lives in this step - the same place
/// the downmix has had since v0.3.13). One fewer quantization: the old path
/// stored its volume change through a 24-bit FLAC and read it back, this one
/// hands the samples to the encoder untouched and only moves them by the gain.
///
/// Surround (3..8 channels) gets an explicit canonical `channel_layout`:
/// Opus encodes multichannel through its mapping family 1, and ffmpeg's
/// libopus rejects non-canonical layouts (measured with the bundled
/// build: a TrueHD 5.1 decodes as `5.1(side)`, which fails
/// "Invalid channel layout 5.1(side) for specified mapping family 1").
/// Naming the canonical layout lets ffmpeg reorder the channels itself;
/// a more-than-7.1 source has no Opus counterpart and is left to fail
/// loudly (the Audio page downmix is the escape hatch).
pub fn opus_encode_args(
    flac: &std::path::Path,
    out_opus: &std::path::Path,
    s: &OpusSettings,
    channels: Option<u32>,
    gain_db: Option<f64>,
) -> Vec<String> {
    let eff_channels = opus_effective_channels(s, channels);
    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-i".to_string(),
        flac.display().to_string(),
    ];
    args.extend(audio_filter_args(gain_db, s));
    args.extend(libopus_args(s, eff_channels));
    // Explicit muxer: the caller writes into a staged cache name
    // (`opus-<hash>.opus.tmp-<pid>`) whose extension ffmpeg cannot guess.
    args.extend(["-f".to_string(), "opus".to_string()]);
    args.push(out_opus.display().to_string());
    args
}

/// The fallback path when the FLAC step cannot write its file (the
/// "Result too large" field report, 2026-12-13, a machine-specific
/// volume refusal still unidentified): the same source, the same measured
/// gain and downmix, and exactly the [`opus_encode_args`] libopus settings -
/// one ffmpeg run, straight into the staged cache file. Only the FLAC
/// roundtrip is gone, which is the point: no multi-GB intermediate is ever
/// written (a whole-movie Opus is a few hundred MB) and the decoded PCM
/// reaches libopus one integer quantization earlier, so the quality is not
/// lower. Its measurement comes from the source instead of the FLAC (see
/// [`loudness_measure_args`]).
pub fn opus_direct_args(
    source: &std::path::Path,
    stream_index: u32,
    gain_db: Option<f64>,
    s: &OpusSettings,
    channels: Option<u32>,
    out_opus: &std::path::Path,
) -> Vec<String> {
    let eff_channels = opus_effective_channels(s, channels);
    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        format!("0:{stream_index}"),
    ];
    args.extend(audio_filter_args(gain_db, s));
    args.extend(libopus_args(s, eff_channels));
    // Same staged-cache-name rule as the Opus step: explicit muxer.
    args.extend(["-f".to_string(), "opus".to_string()]);
    args.push(out_opus.display().to_string());
    args
}

/// The delay in ms a track name carries - releases label tracks like
/// `"EAC3 6ch 48kHz 768Kbps 17ms English (...) {BTM DDP5.1 Atmos}.eac3"`.
/// Finds a digit run (with an optional sign) followed by `ms`, bounded
/// so ordinary words never match: `Atmos` (letter before `ms`, no
/// digits), `48kHz`, `768Kbps` (no `ms`) stay invisible, and a letter or
/// digit glued after `ms` (`17msx`) rejects the candidate. The first
/// match wins; a sign only counts after a non-alphanumeric (`-24 ms`
/// yes, `1-24ms` no). Values are not clamped - the mux accepts any.
pub fn delay_from_name(text: &str) -> Option<i32> {
    let b = text.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if (b[i] | 0x20) == b'm' && (b[i + 1] | 0x20) == b's' {
            // The "ms" must end a word.
            if i + 2 == b.len() || !b[i + 2].is_ascii_alphanumeric() {
                // Optional spaces, then digits, then a word boundary.
                let mut j = i;
                while j > 0 && b[j - 1] == b' ' {
                    j -= 1;
                }
                let d_end = j;
                while j > 0 && b[j - 1].is_ascii_digit() {
                    j -= 1;
                }
                let has_sign = j > 0 && b[j - 1] == b'-';
                let word_start = j - usize::from(has_sign);
                if j < d_end && (word_start == 0 || !b[word_start - 1].is_ascii_alphanumeric()) {
                    let digits = &text[j..d_end];
                    let value: i32 = digits.parse().ok()?;
                    return Some(if has_sign { -value } else { value });
                }
            }
        }
        i += 1;
    }
    None
}
