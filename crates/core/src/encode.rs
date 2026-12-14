//! Encoder settings and the pure command-line builder for SvtAv1EncApp.
//!
//! Source of truth for every flag: `--full-help` of the bundled binary,
//! kept in `docs/SvtAv1EncApp-full-help-v4.3.1-fast.txt`. Do not add a
//! flag here without checking that file.

use serde::{Deserialize, Serialize};

use crate::filters::FilterSettings;

/// `--speed` (overrides the numeric preset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Speed {
    Slower,
    /// Encoder default.
    #[default]
    Slow,
    Medium,
    Fast,
    Faster,
}

impl Speed {
    pub const ALL: [Speed; 5] = [
        Speed::Slower,
        Speed::Slow,
        Speed::Medium,
        Speed::Fast,
        Speed::Faster,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Speed::Slower => "slower",
            Speed::Slow => "slow",
            Speed::Medium => "medium",
            Speed::Fast => "fast",
            Speed::Faster => "faster",
        }
    }
}

/// `--rc` rate control mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RateControl {
    /// `--rc 0` with `--crf` (default, quality based).
    #[default]
    Crf,
    /// `--rc 1` with `--tbr`.
    Vbr,
    /// `--rc 2` with `--tbr`.
    Cbr,
}

/// `--tune`: "Optimize the encoding process for different desired
/// outcomes" (v4.3.1 `--full-help`, default 1). Values verified against
/// the bundled binary's help text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Tune {
    /// 0 - Visual Quality.
    Vq = 0,
    /// 1 - PSNR, the encoder's own default.
    #[default]
    Psnr = 1,
    /// 2 - SSIM.
    Ssim = 2,
    /// 3 - IQ (Image Quality).
    Iq = 3,
    /// 4 - MS_SSIM (MS_SSIM and SSIMULACRA2 optimized mode).
    MsSsim = 4,
    /// 5 - VMAF.
    Vmaf = 5,
}

impl Tune {
    pub const ALL: [Tune; 6] = [
        Tune::Psnr,
        Tune::Vq,
        Tune::Ssim,
        Tune::Iq,
        Tune::MsSsim,
        Tune::Vmaf,
    ];

    /// UI label, wording taken from `--full-help`.
    pub fn label(self) -> &'static str {
        match self {
            Tune::Vq => "0 - VQ (visual quality)",
            Tune::Psnr => "1 - PSNR (encoder default)",
            Tune::Ssim => "2 - SSIM",
            Tune::Iq => "3 - IQ (image quality)",
            Tune::MsSsim => "4 - MS_SSIM (SSIMULACRA2 tuned)",
            Tune::Vmaf => "5 - VMAF",
        }
    }

    pub(crate) fn as_flag(self) -> String {
        (self as u8).to_string()
    }
}

/// Output container. The encoder writes WebM natively; MKV is produced by a
/// second ffmpeg copy-mux of the WebM plus the source's audio/subtitle
/// streams (no re-encode). AV1 is valid in both containers. MKV is the
/// default: it carries audio and subtitles, and it is what a movie encode
/// almost always wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Container {
    WebM,
    #[default]
    Mkv,
}

impl Container {
    pub const ALL: [Container; 2] = [Container::WebM, Container::Mkv];

    pub fn as_str(self) -> &'static str {
        match self {
            Container::WebM => "webm",
            Container::Mkv => "mkv",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Container::WebM => "WebM",
            Container::Mkv => "MKV",
        }
    }

    /// Return `path` with this container's extension (`.webm` / `.mkv`):
    /// a no-op when it already matches (case-insensitive), otherwise the
    /// stem is kept and the extension replaced - a missing or foreign
    /// extension (`.mp4`, none) also gets fixed. The container choice
    /// must win over the file name: an MKV job pointed at a stale `.webm`
    /// path would otherwise copy-mux a WebM into it and silently ignore
    /// what the user picked.
    pub fn fit_path(self, path: &std::path::Path) -> std::path::PathBuf {
        let want = self.as_str();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(want))
        {
            path.to_path_buf()
        } else {
            path.with_extension(want)
        }
    }
}

/// One quality zone: `--zones start,end,quality`. Produced by the
/// Auto-Boost pipeline (Phase 4); the UI only displays them for now.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub start: u64,
    pub end: u64,
    pub quality: f64,
}

/// Grain strategy. Each mode emits only its own documented flags; the
/// interaction between film-grain and photon-noise is not documented, so
/// modes are mutually exclusive by design.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrainMode {
    /// No grain flags at all.
    Off,
    /// `--film-grain -1`: the encoder analyses the source and synthesizes
    /// matching grain (Auto-FGS). Tuned by multiplier / seed.
    Auto,
    /// `--film-grain 1..=50`: classic grain modeling from the source.
    Manual,
    /// `--photon-noise <iso>`: generated photon-noise table (ISO value).
    Photon,
    /// Pre-analysis table (`SvtFgEssential --table`, see `crate::fgtable`):
    /// a separate fast pass writes a grain table and the encoder embeds it
    /// with `--fgs-table` (no `--film-grain` flag).
    Table,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrainSettings {
    pub mode: GrainMode,
    /// Manual mode level, 1-50.
    pub manual_level: i32,
    /// `--film-grain-denoise 1` (manual mode only).
    pub denoise: bool,
    /// `--adaptive-film-grain 1` (manual mode only).
    pub adaptive: bool,
    /// `--fgs-multiplier` 0.0-2.0 (Auto mode; encoder default is 1).
    pub fgs_multiplier: f64,
    /// `--fgs-seed` 1-65535 (Auto mode; None = encoder default).
    pub fgs_seed: Option<i32>,
    /// `--photon-noise` ISO value, 1-100000 (Photon mode).
    pub photon_iso: u32,
    /// `--photon-noise-chroma 1` (Photon mode).
    pub photon_chroma: bool,
    /// Table mode: false = Auto from source (`--strength -1`, the
    /// recommended estimator), true = Diff against a denoised reference
    /// (`--target`, experimental upstream).
    pub table_diff: bool,
    /// Table mode (Diff): path of the original grainy video (the file
    /// the user denoised outside; the encode input is the denoised one).
    pub table_reference: Option<String>,
    /// Table mode: run `SvtScdEssential` first so the estimation resets
    /// on scene cuts (recommended, cheap: one fast pre-analysis pass).
    pub table_scene_cuts: bool,
    /// Table (Auto) mode: run the pre-analysis concurrently with the
    /// Auto-Boost scoring instead of after it, with its own progress bar
    /// (opt-in; needs Auto-Boost on, otherwise it stays sequential).
    pub overlap_scoring: bool,
}

impl Default for GrainSettings {
    fn default() -> Self {
        Self {
            mode: GrainMode::Off,
            manual_level: 8,
            denoise: false,
            adaptive: false,
            fgs_multiplier: 1.0,
            fgs_seed: None,
            photon_iso: 1600,
            photon_chroma: false,
            table_diff: false,
            table_reference: None,
            table_scene_cuts: true,
            overlap_scoring: false,
        }
    }
}

impl GrainSettings {
    /// True when the grain-table pre-analysis may overlap the Auto-Boost
    /// scoring stage: the option is ticked, Auto-Boost is enabled, the mode
    /// is Table and the strength is Auto (the Diff strength writes a
    /// multi-gigabyte denoised copy and saturates the GPU - it always stays
    /// sequential). Single source of truth: the UI must not re-derive it.
    pub fn overlap_scoring_active(&self, boost_enabled: bool) -> bool {
        self.overlap_scoring && boost_enabled && self.mode == GrainMode::Table && !self.table_diff
    }

    /// Flags for the selected mode, per the verified `--full-help` text.
    pub fn build_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        match self.mode {
            GrainMode::Off => {}
            GrainMode::Auto => {
                args.extend(["--film-grain".into(), "-1".into()]);
                if (self.fgs_multiplier - 1.0).abs() > f64::EPSILON {
                    args.extend([
                        "--fgs-multiplier".into(),
                        format_quarter(self.fgs_multiplier),
                    ]);
                }
                if let Some(seed) = self.fgs_seed {
                    // Encoder accepts 1-65535, or -1 for its
                    // anti-repetition seed sequence; anything else is
                    // clamped into the valid range.
                    let seed = if seed == -1 {
                        -1
                    } else {
                        seed.clamp(1, 65_535)
                    };
                    args.extend(["--fgs-seed".into(), seed.to_string()]);
                }
            }
            GrainMode::Manual => {
                let level = self.manual_level.clamp(1, 50);
                args.extend(["--film-grain".into(), level.to_string()]);
                if self.denoise {
                    args.extend(["--film-grain-denoise".into(), "1".into()]);
                }
                if self.adaptive {
                    args.extend(["--adaptive-film-grain".into(), "1".into()]);
                }
            }
            GrainMode::Photon => {
                let iso = self.photon_iso.clamp(1, 100_000);
                args.extend(["--photon-noise".into(), iso.to_string()]);
                if self.photon_chroma {
                    args.extend(["--photon-noise-chroma".into(), "1".into()]);
                }
            }
            // The pre-analysis pass produces the table at run time; the
            // worker appends `--fgs-table <path>` once it exists
            // (`crate::fgtable`). Nothing to emit statically.
            GrainMode::Table => {}
        }
        args
    }
}

/// Which of the source's audio tracks land in the MKV (the mux step;
/// WebM output carries video only, so nothing here applies to it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioMode {
    /// Every audio track is copied - the default, and exactly what the
    /// app did before the Audio page existed (old jobs and profiles
    /// without an `audio` field load as this).
    #[default]
    All,
    /// Silent video: no audio track at all (subtitles still pass).
    None,
    /// Only the chosen tracks, in container order, each with an
    /// optional delay.
    Select,
}

/// One chosen audio track: the ffprobe stream index of the source (the
/// same number the Video page lists, mapped to ffmpeg as `<mount>:<index>`)
/// plus a delay in milliseconds - positive = the sound plays later than
/// the picture (measured with the bundled ffmpeg: `-itsoffset` on a re-
/// mounted source lands verbatim in the track's start_time).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub stream_index: u32,
    pub delay_ms: i32,
}

/// The Audio page choices, carried by profiles and queue jobs like every
/// other setting.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub mode: AudioMode,
    /// Only meaningful in `Select` mode.
    pub tracks: Vec<AudioTrack>,
    /// The optional Opus re-encode of the chosen tracks (also only
    /// meaningful in `Select` mode; files written before it existed load
    /// as "copy", exactly like the old app behaved).
    pub opus: OpusSettings,
}

impl AudioSettings {
    /// Keep only the selections the source actually has audio tracks for:
    /// called when a probe lands, so a stale list picked on another file
    /// cannot make the mux fail on a stream that does not exist.
    pub fn prune_to(&mut self, stream_indexes: impl Fn(u32) -> bool) {
        self.tracks.retain(|t| stream_indexes(t.stream_index));
    }
}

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

/// Which loudness reference the normalize step measures.
///
/// Measured (2026-12-14, the bundled ffmpeg 7.1, `Test-samples\Sample-ORIG.mkv`):
/// the two filters report the SAME numbers for stereo (I -29.7 vs -29.9,
/// TP identical) and DIFFERENT ones for 5.1 (I -21.5 for `loudnorm` vs
/// -24.2 for `ebur128`, 2.7 LU apart; LRA 27.8 vs 15.6), because `loudnorm`
/// runs its own measurement on a 192 kHz resample of the multichannel
/// signal while `ebur128` measures the EBU R128 way at the source rate.
/// Both are legitimate - they are just two different answers to "how loud
/// is this", so the user picks one:
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpusMeasure {
    /// ffmpeg's `loudnorm` summary: exactly StaxRip's values (its
    /// `NormalizeFF` uses the same filter), so files match what StaxRip
    /// (and EssenCoder up to v0.3.12) produced. Costs a pass over the
    /// source that throws the audio away.
    #[default]
    Staxrip,
    /// ffmpeg's `ebur128` scanner: the EBU R128 measurement a loudness
    /// meter (or the players' own loudness display) reports. It is a pure
    /// sink with no audio output, so it rides on the FLAC write at no
    /// measurable cost (~1.1 s per 40 s of TrueHD 5.1 = the price of the
    /// decode alone, vs 3.3 s through `loudnorm`) and no measurement pass
    /// is needed at all. Surround-heavy films come out 2-3 dB quieter than
    /// the StaxRip option: same target number, different reference.
    OfficialR128,
}

/// Loudnorm target of the normalize step: StaxRip's own defaults, read
/// from its `AudioProfile.vb` (`ffmpegLoudnormIntegrated = -24`,
/// `ffmpegLoudnormTruePeak = -2`, `ffmpegLoudnormLRA = 7`).
pub const LOUDNORM_I: f64 = -24.0;
/// See [`LOUDNORM_I`].
pub const LOUDNORM_TP: f64 = -2.0;
/// See [`LOUDNORM_I`].
pub const LOUDNORM_LRA: f64 = 7.0;

fn default_true() -> bool {
    true
}

/// The "Encode to Opus" choice (StaxRip method: measure loudness on the
/// source, convert to FLAC with the measured loudnorm applied, then FLAC
/// to Opus). Only the `Select` mode uses it, and only when `reencode`
/// is on - the old copy-everything behavior stays the default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpusSettings {
    /// Re-encode the chosen tracks to Opus instead of copying them.
    /// Default off: profiles and queue files written before this feature
    /// keep copying their tracks.
    #[serde(default)]
    pub reencode: bool,
    /// Opus bitrate in kbit/s; 0 = auto by channel count
    /// (mono 96, stereo 160, 5.1 and above 250 - the 250 the user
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
    /// Loudness-normalize to [`LOUDNORM_I`] LUFS (StaxRip ships this on
    /// by default; off keeps the source volume).
    #[serde(default = "default_true")]
    pub normalize: bool,
    /// Intensity-stereo phase inversion (on = the libopus and StaxRip
    /// default; only turning it off changes the command).
    #[serde(default = "default_true")]
    pub phase_inversion: bool,
    /// Which loudness reference measures the gain (see [`OpusMeasure`]).
    /// Default Staxrip: files written before this option - and after it,
    /// unless the user switches - keep StaxRip's exact loudness.
    #[serde(default)]
    pub measure: OpusMeasure,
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
            measure: OpusMeasure::default(),
        }
    }
}

/// The four numbers the loudnorm summary pass prints (StaxRip reads the
/// same four lines): applying them in the conversion pass is what makes
/// two-pass loudnorm deterministic instead of re-analysing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnormMeasured {
    pub input_i: f64,
    pub input_tp: f64,
    pub input_lra: f64,
    pub input_thresh: f64,
}

/// Everything the settings pages expose (AV1, Grain, Auto-Boost, filters,
/// Audio).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncodeSettings {
    pub speed: Speed,
    /// `--tune` optimization target (encoder default: PSNR).
    pub tune: Tune,
    /// Final output container (WebM natively, MKV via ffmpeg copy-mux).
    pub container: Container,
    pub rate_control: RateControl,
    /// CRF value, supports 0.25 steps (v4.3.x quarter-step CRF).
    pub crf: f64,
    /// `--tbr` in kbps (VBR/CBR).
    pub target_bitrate: u32,
    /// `--mbr` in kbps (CRF cap; None = off).
    pub max_bitrate: Option<u32>,
    /// Two-pass encode; the encoder only allows it for VBR.
    pub two_pass: bool,
    /// Quality zones (Auto-Boost output, display-only in v1 UI).
    pub zones: Vec<Zone>,
    pub grain: GrainSettings,
    /// VapourSynth filter pipeline (Phase 2): denoise + resize + order.
    pub filters: FilterSettings,
    /// Auto-Boost-Essential quality consistency (Phase 4).
    pub boost: crate::boost::AutoBoostSettings,
    /// Source audio tracks kept by the MKV mux (Audio page); ignored for
    /// WebM, which carries video only.
    pub audio: AudioSettings,
    /// Extra encoder options typed by the user on the AV1 page. They are
    /// appended last: measured with the bundled v4.3.1-fast, when an option
    /// appears twice the encoder keeps the *last* value (`--crf 20 --crf 45`
    /// encodes at 45), so a custom flag overrides whatever the app set.
    /// Quoted parts stay in one piece: `--film-grain "3 - 5"`.
    pub custom_args: String,
}

/// `--skip` / `--frames` for a short test encode of part of the source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleRange {
    pub start_seconds: f64,
    pub duration_seconds: f64,
    /// Frames per second of the source.
    pub fps: f64,
}

/// Color signalling written into the AV1 bitstream: ITU-T H.273 codes,
/// exactly as listed by `--color-help` of the bundled binary.
///
/// Needed because VapourSynth's y4m pipe carries *no* color metadata (the
/// header only has pixel format, size, fps): without these flags a filtered
/// encode comes out tagged "unspecified", i.e. HDR content that players
/// will show washed out. With a direct (non-piped) source the encoder reads
/// the metadata from the container itself, so the flags are not passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorMeta {
    pub primaries: Option<u8>,
    pub transfer: Option<u8>,
    pub matrix: Option<u8>,
    /// 0 = studio/tv (the encoder default), 1 = full/pc.
    pub range: Option<u8>,
}

impl ColorMeta {
    pub fn is_empty(&self) -> bool {
        self.primaries.is_none()
            && self.transfer.is_none()
            && self.matrix.is_none()
            && self.range.is_none()
    }

    pub fn build_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(v) = self.primaries {
            args.extend(["--color-primaries".into(), v.to_string()]);
        }
        if let Some(v) = self.transfer {
            args.extend(["--transfer-characteristics".into(), v.to_string()]);
        }
        if let Some(v) = self.matrix {
            args.extend(["--matrix-coefficients".into(), v.to_string()]);
        }
        if let Some(v) = self.range {
            args.extend(["--color-range".into(), v.to_string()]);
        }
        args
    }
}

/// HDR metadata written into the AV1 bitstream: the *static* HDR10 part.
/// HDR10+ and the Dolby Vision dynamic layers live in separate files
/// passed through `--hdr10plus-json` / `--dolby-vision-rpu` (phase 4).
/// Like ColorMeta this must be passed explicitly for piped encodes: the
/// y4m stream carries none of it, so Mediainfo would show no HDR tag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HdrMeta {
    pub mastering: Option<crate::probe::MasteringDisplay>,
    pub max_cll: u16,
    pub max_fall: u16,
}

impl HdrMeta {
    pub fn is_empty(&self) -> bool {
        self.mastering.is_none() && self.max_cll == 0 && self.max_fall == 0
    }

    pub fn build_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(md) = &self.mastering {
            // "G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)" exactly as the encoder
            // documents: coordinates are floats 0.0-1.0 (probe codes are in
            // units of 0.00002, hence /50000) and L is cd/m2 floats (codes
            // in units of 0.0001, hence /10000). Verified against the
            // bundled v4.3.1-fast with trace_headers: the values land
            // bit-exact in the SPS. Integer code values get clipped away
            // and colons between the groups make the parser hang.
            let c = |v: u16| (v as f64 / 50000.0).to_string();
            args.push("--mastering-display".to_string());
            args.push(format!(
                "G({},{})B({},{})R({},{})WP({},{})L({},{})",
                c(md.g_x),
                c(md.g_y),
                c(md.b_x),
                c(md.b_y),
                c(md.r_x),
                c(md.r_y),
                c(md.wp_x),
                c(md.wp_y),
                md.max_luminance as f64 / 10000.0,
                md.min_luminance as f64 / 10000.0
            ));
        }
        if self.max_cll > 0 || self.max_fall > 0 {
            args.push("--content-light".to_string());
            args.push(format!("{},{}", self.max_cll, self.max_fall));
        }
        args
    }
}

/// Which dynamic HDR layers to extract from the HEVC source before the
/// encode. The layers are independent and can coexist (a DV P8.x hybrid
/// carries an RPU *and* HDR10+): the encoder accepts both flags at once.
/// Test encodes pass `--skip`, which would misalign the per-frame
/// metadata lists, so they run without the dynamic layers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DynamicHdrPlan {
    /// Extract the Dolby Vision RPU (`dovi_tool`, any profile).
    pub extract_rpu: bool,
    /// Extract the HDR10+ JSON (`hdr10plus_tool`).
    pub extract_hdr10plus: bool,
}

impl DynamicHdrPlan {
    pub fn is_none(&self) -> bool {
        !self.extract_rpu && !self.extract_hdr10plus
    }
}

pub fn dynamic_hdr_plan(hdr: &crate::probe::HdrInfo, test_encode: bool) -> DynamicHdrPlan {
    if test_encode {
        return DynamicHdrPlan::default();
    }
    // DV RPU re-embedding for every profile, not just 5/7: P8 sources
    // are the common case and their files play back as DV. A DOVI
    // configuration record is not always present (mkvmerge remuxes), so
    // raw RPU side data seen in the frames counts too.
    // Profile 5 included since 2026-12-12 (the StaxRip comparison): an
    // untouched P5 RPU + the container's DV declaration (mkvmerge writes
    // it, ffmpeg cannot) lets a DV-capable player apply the color
    // conversion at render time - no pixel remap needed. See
    // `HdrInfo::dovi_p5` for the player requirement.
    DynamicHdrPlan {
        extract_rpu: hdr.dovi_profile.is_some() || hdr.dovi_rpu_present,
        extract_hdr10plus: hdr.hdr10_plus,
    }
}

/// The dynamic HDR files passed to the encoder: extracted from the source
/// by `dovi_tool` / `hdr10plus_tool` right before the encode, deleted
/// after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicHdr {
    /// `dovi_tool extract-rpu` output (`--dolby-vision-rpu`).
    pub rpu: Option<std::path::PathBuf>,
    /// `hdr10plus_tool extract` output (`--hdr10plus-json`).
    pub hdr10plus_json: Option<std::path::PathBuf>,
}

impl DynamicHdr {
    pub fn is_empty(&self) -> bool {
        self.rpu.is_none() && self.hdr10plus_json.is_none()
    }

    pub fn build_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(rpu) = &self.rpu {
            args.extend(["--dolby-vision-rpu".to_string(), rpu.display().to_string()]);
        }
        if let Some(json) = &self.hdr10plus_json {
            args.extend(["--hdr10plus-json".to_string(), json.display().to_string()]);
        }
        args
    }
}

/// `dovi_tool` args extracting the Dolby Vision RPU from the source
/// (verified against dovi_tool 2.3.4: reads Matroska directly and picks
/// the video track itself).
pub fn dovi_extract_args(source: &std::path::Path, out: &std::path::Path) -> Vec<String> {
    vec![
        "extract-rpu".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
    ]
}

/// `hdr10plus_tool` args extracting the HDR10+ JSON from the source
/// (verified against hdr10plus_tool 1.7.2).
pub fn hdr10plus_extract_args(source: &std::path::Path, out: &std::path::Path) -> Vec<String> {
    vec![
        "extract".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
    ]
}

/// `dovi_tool extract-rpu` and `hdr10plus_tool extract` read Matroska and
/// raw HEVC bitstreams, but **not** MP4/MOV ("Invalid input file type") -
/// the usual home of a DV P5 purchase or an HDR10+ web-dl. The documented
/// rescue is ffmpeg's own: copy the HEVC stream into an Annex-B bitstream
/// the tools can parse (the dovi_tool README's
/// `ffmpeg ... -bsf:v hevc_mp4toannexb -f hevc` pattern). Only an HEVC
/// video qualifies: an AV1/HEVC-in-TS... anything else keeps the direct
/// call (a raw `.hevc` file must NOT be re-wrapped: the bsf would reject
/// its existing start codes).
pub fn hevc_needs_annexb_detour(format_name: &str, codec: &str) -> bool {
    if codec != "hevc" {
        return false;
    }
    // ffprobe lists the mov family as "mov,mp4,m4a,3gp,3g2,mj2".
    format_name.split(',').any(|f| {
        matches!(
            f.trim(),
            "mov" | "mp4" | "m4a" | "m4v" | "3gp" | "3g2" | "mj2" | "mpegts"
        )
    })
}

/// ffmpeg args: first video stream of `source`, bit-for-bit copy, MP4-style
/// HEVC rewritten to Annex-B (`hevc_needs_annexb_detour`).
pub fn ffmpeg_hevc_annexb_args(source: &std::path::Path, out: &std::path::Path) -> Vec<String> {
    vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-bsf:v".to_string(),
        "hevc_mp4toannexb".to_string(),
        "-f".to_string(),
        "hevc".to_string(),
        out.display().to_string(),
    ]
}

/// Reads `"dovi_profile": N` out of `dovi_tool info -f 0` JSON output
/// (verified against dovi_tool 2.3.4 on real P5 and converted-to-8 RPUs).
pub fn parse_dovi_profile_info(text: &str) -> Option<u8> {
    let key = "\"dovi_profile\"";
    let at = text.find(key)? + key.len();
    let rest = &text[at..];
    let after_colon = &rest[rest.find(':')? + 1..];
    let digits: String = after_colon
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// `dovi_tool editor` config converting a profile 5 RPU to 8.1: mode 3
/// ("Converts profile 5 to 8.1", dovi_tool README - it derives the L8
/// trims from the L2 mapping and drops the P5-only curves).
///
/// NOT wired into the pipeline: the app re-embeds the P5 RPU untouched
/// and lets the player convert colors (the StaxRip route, AGENTS.md
/// item 31) - converting the metadata while the pixels stay untouched
/// is what produced the wrong colors in the first attempt. Kept for the
/// day a pixel remap (libdovi) joins `tools/`, where this becomes half
/// the job.
pub fn dovi_p5_to_p81_edit_json() -> String {
    "{\n    \"mode\": 3\n}".to_string()
}

/// The color flags a profile 5 → 8.1 conversion would force on the
/// output (BT.2020 primaries, PQ transfer, bt2020nc matrix, source's
/// range). Only correct together with pixel-remapped P5 input - see
/// [`dovi_p5_to_p81_edit_json`] for why the pipeline does not use it.
pub fn dovi_p81_color_meta(range: Option<u8>) -> ColorMeta {
    ColorMeta {
        primaries: Some(9),
        transfer: Some(16),
        matrix: Some(9),
        range,
    }
}

/// The color flags for a Dolby Vision Profile 5 encode (direct or
/// piped): BT.2020 primaries, PQ transfer, FULL range, and deliberately
/// **no matrix** flag - the pixels are ICtCp, and declaring a YCbCr
/// matrix (bt2020nc) would make the player derive RGB the wrong way.
/// Exactly the three flags StaxRip's working DV-P5 AV1 encodes pass
/// (`--color-primaries 9 --transfer-characteristics 16 --color-range 1`,
/// log verified 2026-12-12). The P5 base layer is full-range by spec,
/// so range 1 is fixed rather than probed (ffprobe reports `pc`).
pub fn p5_color_stamp() -> ColorMeta {
    ColorMeta {
        primaries: Some(9),
        transfer: Some(16),
        matrix: None,
        range: Some(1),
    }
}

/// `mkvmerge` invocation that remuxes the encoded video track into a
/// fresh Matroska file so the container carries the **Dolby Vision
/// configuration record**: mkvmerge synthesizes it from the RPU the
/// encoder embedded in the AV1 bitstream (`dav1.10.03`, dv_profile 10
/// for P5 - measured with our Essential output). FFmpeg's muxer cannot
/// write that record (measured 2026-12-12: per-frame RPUs survive an
/// ffmpeg mux, the stream-level record does not appear), and without it
/// players treat the output as plain HDR and a P5 file shows wrong
/// colors. The other tracks come later from ffmpeg (it preserves an
/// existing record, measured too), hence everything else is switched
/// off here.
pub fn mkvmerge_dvconfig_args(video: &std::path::Path, out: &std::path::Path) -> Vec<String> {
    vec![
        "-o".into(),
        out.to_string_lossy().into_owned(),
        "--no-audio".into(),
        "--no-subtitles".into(),
        "--no-chapters".into(),
        "--no-attachments".into(),
        "--ui-language".into(),
        "en".into(),
        video.to_string_lossy().into_owned(),
    ]
}

/// Builds the HDR flags for a piped encode from the probed source.
/// SDR sources (and HLG without display metadata) yield an empty meta.
pub fn hdr_meta(info: &crate::probe::VideoInfo) -> HdrMeta {
    if !info.hdr.hdr10 && !info.hdr.hlg {
        return HdrMeta::default();
    }
    HdrMeta {
        mastering: info.hdr.mastering,
        max_cll: info.hdr.max_cll,
        max_fall: info.hdr.max_fall,
    }
}

/// ffprobe color names -> H.273 codes (table cross-checked against
/// `--color-help` output, dumped from the bundled v4.3.1-fast).
fn h273(name: Option<&str>, table: &[(&str, u8)]) -> Option<u8> {
    let name = name?;
    table.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

const H273_PRIMARIES: &[(&str, u8)] = &[
    ("bt709", 1),
    ("bt470m", 4),
    ("bt470bg", 5),
    ("smpte170m", 6),
    ("bt601", 6),
    ("smpte240m", 7),
    ("film", 8),
    ("bt2020", 9),
    ("smpte428", 10),
    ("smpte428_1", 10),
    ("smpte431", 11),
    ("smpte432", 12),
    ("ebu3213", 22),
];

const H273_TRANSFER: &[(&str, u8)] = &[
    ("bt709", 1),
    ("bt470m", 4),
    ("bt470bg", 5),
    ("gamma22", 5),
    ("smpte170m", 6),
    ("gamma28", 6),
    ("bt601", 6),
    ("linear", 8),
    ("iec61966-2-4", 11),
    ("bt1361", 12),
    ("srgb", 13),
    ("iec61966-2-1", 14),
    ("smpte2084", 16),
    ("arib-std-b67", 18),
];

const H273_MATRIX: &[(&str, u8)] = &[
    ("gbr", 0),
    ("bt709", 1),
    ("fcc", 4),
    ("bt470bg", 5),
    ("smpte170m", 6),
    ("bt601", 6),
    ("smpte240m", 7),
    ("ycgco", 8),
    ("bt2020nc", 9),
    ("bt2020c", 10),
    ("smpte2085", 11),
    ("chroma-derived-nc", 12),
    ("chroma-derived-c", 13),
    ("ictcp", 14),
];

/// Maps probed ffprobe color names to the encoder flags. Unknown or missing
/// names stay None (the encoder then writes "unspecified", as today).
pub fn color_meta(info: &crate::probe::VideoInfo) -> ColorMeta {
    ColorMeta {
        primaries: h273(info.color_primaries.as_deref(), H273_PRIMARIES),
        transfer: h273(info.color_transfer.as_deref(), H273_TRANSFER),
        matrix: h273(info.color_matrix.as_deref(), H273_MATRIX),
        range: match info.color_range.as_deref() {
            Some("pc") | Some("full") => Some(1),
            Some("tv") | Some("limited") | Some("partial") => Some(0),
            _ => None,
        },
    }
}

/// Formats a quarter-step value with the shortest representation:
/// 32.0 -> "32", 32.25 -> "32.25", 32.5 -> "32.5".
pub(crate) fn format_quarter(value: f64) -> String {
    let quarters = (value * 4.0).round() as i64;
    if quarters % 4 == 0 {
        (quarters / 4).to_string()
    } else if quarters % 2 == 0 {
        format!("{}.5", quarters / 4)
    } else {
        format!("{}.{:02}", quarters / 4, (quarters % 4) * 25)
    }
}

/// Builds the zones string `start,end,quality;...` (`--zones`).
pub(crate) fn zones_to_arg(zones: &[Zone]) -> Option<String> {
    if zones.is_empty() {
        return None;
    }
    Some(
        zones
            .iter()
            .map(|z| format!("{},{},{}", z.start, z.end, format_quarter(z.quality)))
            .collect::<Vec<_>>()
            .join(";"),
    )
}

/// Hard character limit for the `--zones` argument value.
///
/// SvtAv1EncApp copies every command-line value into a fixed
/// 2048-byte buffer (`COMMAND_LINE_MAX_SIZE` in `app_config.c`) with
/// `strcpy_s`: a value longer than 2047 characters trips the CRT
/// parameter check and the encoder `__fastfail`s with `0xc0000409`
/// before encoding starts. Measured on v4.3.1-fast (2024 chars
/// encode, 2049 chars crash the process); keep a little margin.
/// See `docs/report-zones-2048-crash.md`.
pub const ZONES_ARG_MAX_CHARS: usize = 2000;

/// Merges adjacent zones until the `--zones` argument fits `max_len`
/// characters (see [`ZONES_ARG_MAX_CHARS`]).
///
/// TODO(upstream#52): delete this function and both call sites once
/// the bundled SVT-AV1-Essential carries the native fix for the
/// 2048-byte option-value fastfail (nekotrix/SVT-AV1-Essential#52).
/// The `-c` config-file handoff (zones_config_text) stays: it also
/// dodges the 32 767-char Windows command-line limit. See AGENTS.md
/// roadmap 15b.
///
/// Each merge takes the neighbouring pair with the smallest quality
/// gap (ties: the shorter combined span) and replaces it with one
/// zone whose quality is the span-weighted mean, rounded to a quarter
/// step. Frame coverage is preserved: the first start, the last end
/// and gapless continuity are identical before and after. Lists that
/// already fit come back unchanged.
pub fn fit_zones_arg(zones: &[Zone], max_len: usize) -> Vec<Zone> {
    let mut out: Vec<Zone> = zones.to_vec();
    while out.len() > 1 && zones_to_arg(&out).is_some_and(|s| s.len() > max_len) {
        // Nearest-quality neighbouring pair to fuse.
        let mut best = 0usize;
        let mut best_gap = f64::MAX;
        let mut best_len = u64::MAX;
        for i in 0..out.len() - 1 {
            let (a, b) = (out[i], out[i + 1]);
            let gap = (a.quality - b.quality).abs();
            let len = a.end.saturating_sub(a.start) + b.end.saturating_sub(b.start) + 2;
            if gap < best_gap || (gap == best_gap && len < best_len) {
                best = i;
                best_gap = gap;
                best_len = len;
            }
        }
        let (a, b) = (out[best], out[best + 1]);
        let la = a.end.saturating_sub(a.start) + 1;
        let lb = b.end.saturating_sub(b.start) + 1;
        let mean = (a.quality * la as f64 + b.quality * lb as f64) / (la + lb) as f64;
        out[best] = Zone {
            start: a.start,
            end: b.end,
            quality: (mean * 4.0).round() / 4.0,
        };
        out.remove(best + 1);
    }
    out
}

/// True when the zone list is too long for the command line and must
/// go through the encoder's `-c` config file instead (see
/// [`ZONES_ARG_MAX_CHARS`] for why).
pub fn zones_need_config_file(zones: &[Zone]) -> bool {
    zones_to_arg(zones).is_some_and(|a| a.len() > ZONES_ARG_MAX_CHARS)
}

/// The `-c` config-file content carrying the zone list: the encoder's
/// config reader allocates words dynamically (no 2048 cap) and feeds
/// them to the same zone parser. The token is the internal name,
/// without dashes - `--zones` is rejected as an unknown token (both
/// verified against v4.3.1-fast). Command-line options keep priority
/// over the file, so the caller must NOT also pass `--zones`.
pub fn zones_config_text(zones: &[Zone]) -> Option<String> {
    zones_to_arg(zones).map(|arg| format!("Zones {arg}\n"))
}

/// Builds the full SvtAv1EncApp argument vector (excluding argv[0]).
///
/// `sample` is set for a test encode (`--skip`/`--frames`).
/// `color` is only passed for piped (y4m) input, where the stream itself
/// carries no color metadata.
/// `crop` is the `--crop` value (`W:H:X:Y`, see `crate::crop`): only for
/// direct file input, the piped path crops inside the `.vpy` instead.
/// Options the app must keep control of: (flag, why). Input, output, the
/// progress reporting the progress bar parses, and the switches that would
/// make the encoder print and exit instead of encoding.
const BANNED_FLAGS: &[(&str, &str)] = &[
    ("-i", "the source is chosen on the Video page"),
    ("--input", "the source is chosen on the Video page"),
    ("-b", "the output is chosen on the Encode page"),
    ("--output", "the output is chosen on the Encode page"),
    (
        "-c",
        "the app uses the encoder config file for long zone lists",
    ),
    (
        "--config",
        "the app uses the encoder config file for long zone lists",
    ),
    (
        "-o",
        "it dumps the raw reconstructed video next to the encode",
    ),
    (
        "--recon",
        "it dumps the raw reconstructed video next to the encode",
    ),
    ("--progress", "the progress bar reads the encoder's output"),
    (
        "--no-progress",
        "the progress bar reads the encoder's output",
    ),
    ("--help", "the encoder would only print its help and exit"),
    (
        "--version",
        "the encoder would only print its version and exit",
    ),
];

/// Splits the free-text "custom options" field into encoder arguments:
/// whitespace separated, double quotes keep one value together.
pub fn parse_custom_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for c in text.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Explains the first option the custom field must not contain, if any.
pub fn custom_args_problem(args: &[String]) -> Option<String> {
    for arg in args {
        let name = arg.split('=').next().unwrap_or(arg);
        if let Some((flag, why)) = BANNED_FLAGS.iter().find(|(f, _)| *f == name) {
            return Some(format!("{flag} cannot be set here: {why}"));
        }
    }
    None
}

/// The custom field as arguments to append, with anything the app owns
/// dropped. A dropped flag also swallows its value, recognisable because a
/// value never starts with `-` (which also means a boolean flag like
/// `--no-progress` does not eat the flag coming after it).
pub(crate) fn custom_args_filtered(text: &str) -> Vec<String> {
    let parsed = parse_custom_args(text);
    let mut out = Vec::new();
    let mut skip_value = false;
    for (i, arg) in parsed.iter().enumerate() {
        if skip_value {
            skip_value = false;
            continue;
        }
        let name = arg.split('=').next().unwrap_or(arg);
        if BANNED_FLAGS.iter().any(|(f, _)| *f == name) {
            let has_value =
                !arg.contains('=') && parsed.get(i + 1).is_some_and(|next| !next.starts_with('-'));
            skip_value = has_value;
            continue;
        }
        out.push(arg.clone());
    }
    out
}

/// Same as [`build_encode_args_with_zones_cfg`] with no zone config
/// file: a zone list longer than [`ZONES_ARG_MAX_CHARS`] is merged
/// down so the command line stays safe (see [`fit_zones_arg`]).
#[allow(clippy::too_many_arguments)]
pub fn build_encode_args(
    settings: &EncodeSettings,
    input: &std::path::Path,
    output: &std::path::Path,
    sample: Option<SampleRange>,
    color: Option<&ColorMeta>,
    hdr: Option<&HdrMeta>,
    dyn_hdr: Option<&DynamicHdr>,
    crop: Option<&str>,
) -> Vec<String> {
    build_encode_args_with_zones_cfg(
        settings, input, output, sample, color, hdr, dyn_hdr, crop, None,
    )
}

// One flat list per optional flag keeps the builder dead simple to read
// and test; a per-flag struct here would only add ceremony.
#[allow(clippy::too_many_arguments)]
pub fn build_encode_args_with_zones_cfg(
    settings: &EncodeSettings,
    input: &std::path::Path,
    output: &std::path::Path,
    sample: Option<SampleRange>,
    color: Option<&ColorMeta>,
    hdr: Option<&HdrMeta>,
    dyn_hdr: Option<&DynamicHdr>,
    crop: Option<&str>,
    zones_cfg: Option<&std::path::Path>,
) -> Vec<String> {
    let mut args = vec![
        "-i".to_string(),
        input.display().to_string(),
        "-b".to_string(),
        output.display().to_string(),
        "--speed".to_string(),
        settings.speed.as_str().to_string(),
        // Always explicit: `--tune` defaults to 1 (PSNR), passing it keeps
        // the log self-descriptive whatever the user picked.
        "--tune".to_string(),
        settings.tune.as_flag(),
        // Takes a value: 1 = do not print the encoder parameters block.
        "--hide-banner".to_string(),
        "1".to_string(),
    ];
    if let Some(color) = color {
        args.extend(color.build_args());
    }
    if let Some(hdr) = hdr {
        args.extend(hdr.build_args());
    }
    if let Some(dyn_hdr) = dyn_hdr {
        args.extend(dyn_hdr.build_args());
    }
    if let Some(crop) = crop {
        args.extend(["--crop".into(), crop.to_string()]);
    }
    match settings.rate_control {
        RateControl::Crf => {
            args.extend(["--rc".into(), "0".into()]);
            args.extend(["--crf".into(), format_quarter(settings.crf)]);
            if let Some(mbr) = settings.max_bitrate {
                args.extend(["--mbr".into(), mbr.to_string()]);
            }
        }
        RateControl::Vbr => {
            args.extend(["--rc".into(), "1".into()]);
            args.extend(["--tbr".into(), settings.target_bitrate.to_string()]);
            if settings.two_pass {
                args.extend(["--passes".into(), "2".into()]);
            }
        }
        RateControl::Cbr => {
            args.extend(["--rc".into(), "2".into()]);
            args.extend(["--tbr".into(), settings.target_bitrate.to_string()]);
        }
    }
    if let Some(zones) = zones_to_arg(&settings.zones) {
        if zones.len() > ZONES_ARG_MAX_CHARS {
            match zones_cfg {
                // The encoder CLI copies option values into a 2048-byte
                // buffer and fastfails on more: hand the long list over
                // in the `-c` config file the caller wrote from
                // zones_config_text (see zones_need_config_file).
                Some(cfg) => args.extend(["-c".into(), cfg.display().to_string()]),
                // No config-file channel: merge the list down so the
                // command line stays safe (old queue files, previews).
                // TODO(upstream#52): remove this fit together with
                // fit_zones_arg once the bundled encoder has the native
                // fix (AGENTS.md roadmap 15b).
                None => {
                    if let Some(z) =
                        zones_to_arg(&fit_zones_arg(&settings.zones, ZONES_ARG_MAX_CHARS))
                    {
                        args.extend(["--zones".into(), z]);
                    }
                }
            }
        } else {
            args.extend(["--zones".into(), zones]);
        }
    }
    args.extend(settings.grain.build_args());
    if let Some(sample) = sample {
        let skip = (sample.start_seconds.max(0.0) * sample.fps).round() as u64;
        let frames = (sample.duration_seconds.max(0.0) * sample.fps)
            .round()
            .max(1.0) as u64;
        if skip > 0 {
            args.extend(["--skip".into(), skip.to_string()]);
        }
        args.extend(["--frames".into(), frames.to_string()]);
    }
    // Custom options last: the encoder keeps the last value it sees for a
    // duplicated option (measured with the bundled v4.3.1-fast), so what the
    // user typed wins over the defaults above without breaking anything else.
    args.extend(custom_args_filtered(&settings.custom_args));
    args
}

/// The Matroska-incompatible subtitle codecs the mux re-encodes to SRT,
/// keyed by the ffprobe codec name (`None` = copy through). Blacklist on
/// purpose: the copyable set (subrip, ass, ssa, webvtt, text - measured
/// with the bundled ffmpeg 2026-12-12) is large and image-based codecs
/// (dvb_subtitle, dvd_subtitle, hdmv_pgs_subtitle...) could not convert
/// to text anyway; unknown codecs stay on today's copy path. `mov_text`
/// is the one Matroska refuses outright ("Subtitle codec mov_text (94213)
/// is not supported", the same error that failed a 6 h encode's mux),
/// and re-encoding a text subtitle to SRT is lossless in practice.
pub fn subtitle_mux_codec(codec: &str) -> Option<&'static str> {
    match codec {
        "mov_text" => Some("srt"),
        _ => None,
    }
}

/// One finished `.opus` file replacing a chosen source track at mux time.
/// An Opus file carries no language or title of its own, so the source
/// track's identity is carried here and written back with
/// `-metadata:s:<stream>` on the muxed track.
#[derive(Debug, Clone, Copy)]
pub struct OpusMount<'a> {
    /// The SOURCE ffprobe stream index this file replaces.
    pub stream_index: u32,
    pub path: &'a std::path::Path,
    /// ISO language tag from the source track ("fre", "eng"...).
    pub language: Option<&'a str>,
    /// Track title from the source.
    pub title: Option<&'a str>,
    /// Measured stats of the finished file (the worker ffprobes it at
    /// mux time; None skips the tags, e.g. the Encode-page preview).
    pub stats: Option<OpusStats>,
}

/// What the finished Opus cache file of a mounted track is worth: the
/// Matroska per-track statistics tags MediaInfo reads to display
/// "Bit rate" / "Stream size". ffmpeg's muxer does not compute them for
/// Opus, and tools show nothing at all without them (measured
/// 2026-12-14: the same Ogg content muxed by mkvmerge shows 205 kb/s,
/// muxed by ffmpeg shows no rate line - the only difference is the tag
/// set mkvmerge writes, `BPS` in particular).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpusStats {
    /// Program duration of the encoded track, seconds.
    pub duration_secs: f64,
    /// Opus packet count.
    pub packets: u64,
    /// Opus payload bytes: the raw `.opus` file size minus its 2-byte
    /// per-packet length-prefix framing (never counts as stream bytes;
    /// a whole movie track, this stays under 1 % of the size).
    pub bytes: u64,
}

impl OpusStats {
    /// Average bits per second, the `BPS` tag value (0 on a bad duration).
    pub fn bps(&self) -> u64 {
        if self.duration_secs <= 0.0 {
            return 0;
        }
        (self.bytes as f64 * 8.0 / self.duration_secs).round() as u64
    }

    /// The per-track metadata values of mkvmerge's statistics block.
    /// DURATION is listed but not written here: the muxer already emits
    /// that track tag itself. Empty when nothing was measured.
    pub fn mux_metadata_args(&self) -> Vec<String> {
        if self.duration_secs <= 0.0 || self.packets == 0 || self.bytes == 0 {
            return Vec::new();
        }
        vec![
            "_STATISTICS_TAGS=BPS DURATION NUMBER_OF_FRAMES NUMBER_OF_BYTES".to_string(),
            format!("BPS={}", self.bps()),
            format!("NUMBER_OF_FRAMES={}", self.packets),
            format!("NUMBER_OF_BYTES={}", self.bytes),
        ]
    }
}

/// Parses the ffprobe JSON over a finished Opus cache file:
/// `ffprobe -v error -count_packets -select_streams a:0
///          -show_entries stream=nb_read_packets
///          -show_entries format=duration,size -print_format json`
/// `format.size` is the file size, so the raw `.opus` framing (2 bytes
/// per packet) is subtracted to get the stream payload.
pub fn parse_opus_stats(json: &str) -> Option<OpusStats> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let num_str = |v: &serde_json::Value| -> Option<f64> {
        match v {
            serde_json::Value::String(s) => s.parse().ok(),
            serde_json::Value::Number(n) => n.as_f64(),
            _ => None,
        }
    };
    let format = value.get("format")?;
    let duration_secs = num_str(format.get("duration")?)?;
    let size = num_str(format.get("size")?)? as u64;
    let packets = value
        .get("streams")?
        .as_array()?
        .first()?
        .get("nb_read_packets")
        .and_then(num_str)? as u64;
    let bytes = size.saturating_sub(2 * packets);
    Some(OpusStats {
        duration_secs,
        packets,
        bytes,
    })
}

/// Builds the ffmpeg copy-mux arguments that combine the freshly encoded
/// WebM with the source's audio and subtitle streams into an MKV.
///
/// Everything is `-c copy` (the video is already AV1, audio/subs are taken
/// as-is, nothing is re-encoded) except the subtitle tracks
/// [`subtitle_mux_codec`] rejects: `-c:s:<n> srt` re-encodes exactly those
/// (the index counts output subtitle streams, which follow source order).
/// Subtitles always pass; the `?` suffix on the blanket audio/subtitle
/// maps keeps the command valid when the source has no such stream. `-y`
/// is safe: overwrite is guarded before the encode starts.
///
/// `subtitle_codecs` is the ffprobe codec name of every source subtitle
/// stream, in stream order (empty when unknown: behaves like the old
/// blanket copy).
///
/// `AudioSettings::Select` maps each chosen track by its ffprobe stream
/// index (`<mount>:<index>`). A per-track delay uses `-itsoffset`, which
/// ffmpeg only accepts **per input** - so tracks with the same nonzero
/// delay share one extra mount of the source (`-itsoffset D -i source`,
/// measured: the offset lands exactly on that track's start_time, other
/// mounts unaffected). Selected maps have no `?`: if a chosen stream is
/// gone, a loud mux failure beats a silently missing track.
///
/// `opus` lists finished Opus files (the Audio page encode). A chosen
/// track with a replacement is mapped from **its own file mount** (never
/// the source) instead, and its language and title are written onto the
/// output stream, since an `.opus` file carries none. A per-track delay
/// applies to the file mount exactly like it applies to a source mount.
pub fn build_mux_args(
    video: &std::path::Path,
    source: &std::path::Path,
    output: &std::path::Path,
    audio: &AudioSettings,
    subtitle_codecs: &[&str],
    opus: &[OpusMount<'_>],
) -> Vec<String> {
    // Chosen tracks in container order.
    let mut selected: Vec<&AudioTrack> = match audio.mode {
        AudioMode::Select => audio.tracks.iter().collect(),
        _ => Vec::new(),
    };
    selected.sort_by_key(|t| t.stream_index);
    let replacement = |idx: u32| opus.iter().find(|m| m.stream_index == idx);
    // Distinct nonzero delays of the tracks still coming from the source,
    // first-use order: mount 2, 3, ... (mount 1 is always the source with
    // no offset). Replaced tracks do not join: their file gets its own
    // mount carrying the offset.
    let mut delays: Vec<i32> = Vec::new();
    for t in &selected {
        if t.delay_ms != 0 && replacement(t.stream_index).is_none() && !delays.contains(&t.delay_ms)
        {
            delays.push(t.delay_ms);
        }
    }
    // Map plan in output order, with the mount each map uses. Replaced
    // tracks take mounts after all source mounts (one file per track, so
    // the per-input -itsoffset still holds exactly one delay per mount).
    let mut audio_maps: Vec<(usize, String)> = Vec::new();
    let mut file_mounts: Vec<(i32, &'_ std::path::Path)> = Vec::new();
    let mut next_mount = 2 + delays.len();
    for t in &selected {
        match replacement(t.stream_index) {
            Some(m) => {
                let mount = next_mount;
                next_mount += 1;
                file_mounts.push((t.delay_ms, m.path));
                audio_maps.push((mount, format!("{mount}:a")));
            }
            None => {
                let mount = match t.delay_ms {
                    0 => 1,
                    d => 2 + delays.iter().position(|x| *x == d).unwrap_or(0),
                };
                audio_maps.push((mount, format!("{mount}:{}", t.stream_index)));
            }
        }
    }
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        video.display().to_string(),
        "-i".to_string(),
        source.display().to_string(),
    ];
    for d in &delays {
        args.extend([
            "-itsoffset".to_string(),
            itsoffset_secs(*d),
            "-i".to_string(),
            source.display().to_string(),
        ]);
    }
    for (d, path) in &file_mounts {
        if *d != 0 {
            args.extend(["-itsoffset".to_string(), itsoffset_secs(*d)]);
        }
        args.extend(["-i".to_string(), path.display().to_string()]);
    }
    args.extend(["-map".to_string(), "0:v:0".to_string()]);
    match audio.mode {
        AudioMode::All => args.extend(["-map".to_string(), "1:a?".to_string()]),
        AudioMode::None => {}
        AudioMode::Select => {
            for (_, spec) in &audio_maps {
                args.extend(["-map".to_string(), spec.clone()]);
            }
        }
    }
    args.extend(["-map".to_string(), "1:s?".to_string()]);
    args.extend(["-c".to_string(), "copy".to_string()]);
    // Carry the source identity onto the replaced tracks: audio maps come
    // right after the video map, so map k (Select mode, output order) is
    // output stream 1 + k.
    if audio.mode == AudioMode::Select {
        for (k, t) in selected.iter().enumerate() {
            if let Some(m) = replacement(t.stream_index) {
                let stream = format!("-metadata:s:{}", 1 + k);
                if let Some(lang) = m.language {
                    args.extend([stream.clone(), format!("language={lang}")]);
                }
                if let Some(title) = m.title {
                    args.extend([stream.clone(), format!("title={title}")]);
                }
                // MediaInfo shows the Opus bitrate only through these
                // per-track statistics tags (see `OpusStats`).
                for tag in m.stats.into_iter().flat_map(|s| s.mux_metadata_args()) {
                    args.extend([stream.clone(), tag]);
                }
            }
        }
    }
    // Blanket copy + per-track overrides: the maps put the subtitle
    // streams in source order, so track k is output subtitle s:k.
    for (k, codec) in subtitle_codecs.iter().enumerate() {
        if let Some(to) = subtitle_mux_codec(codec) {
            args.extend([format!("-c:s:{k}"), to.to_string()]);
        }
    }
    // Privacy (the shared-file paths leak, user report 2026-12-12): the
    // encoder stores its full command line - temp and cache paths with
    // the user name included - in the video track tag ENCODER_SETTINGS.
    // Writing the tag with no value deletes it; the separate ENCODER tag
    // (just the version) stays.
    args.extend([
        "-metadata:s:v:0".to_string(),
        "ENCODER_SETTINGS=".to_string(),
    ]);
    args.push(output.display().to_string());
    args
}

/// Milliseconds as ffmpeg `-itsoffset` seconds: always three decimals,
/// sign first, locale-independent (no float formatting). 250 -> "0.250",
/// -100 -> "-0.100".
fn itsoffset_secs(ms: i32) -> String {
    let sign = if ms < 0 { "-" } else { "" };
    let ms = ms.unsigned_abs();
    format!("{sign}{}.{:03}", ms / 1000, ms % 1000)
}

/// The channel count that actually reaches the Opus encoder: a downmix
/// set on the Audio page replaces the source's count (the FLAC step
/// already applied `-ac`). Unknown counts assume stereo.
fn opus_effective_channels(s: &OpusSettings, source_channels: Option<u32>) -> u32 {
    match s.downmix {
        OpusDownmix::Mono => 1,
        OpusDownmix::Stereo => 2,
        OpusDownmix::Original => source_channels.unwrap_or(2),
    }
}

/// Opus bitrate for one track (kbit/s): the manual value when > 0, else
/// auto by the effective channel count (a downmix on the Audio page
/// counts) - mono 96, stereo 160, 5.1 and above 250 (the 250 the user
/// standardizes on for 5.1, scaled down where it would only bloat the
/// file). An unknown channel count assumes stereo: a smaller file beats
/// an over-sized guess.
pub fn opus_bitrate_kbps(s: &OpusSettings, channels: Option<u32>) -> u32 {
    if s.bitrate_kbps > 0 {
        return s.bitrate_kbps;
    }
    match opus_effective_channels(s, channels) {
        0 | 1 => 96,
        2 => 160,
        _ => 250,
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

/// The `loudnorm` filter string: without measured values this is the
/// step-1 summary pass (StaxRip's `NormalizeFF`); with them it is the
/// deterministic conversion pass that applies exactly what was measured
/// (StaxRip's `GetLoudNormArgs`, same argument order).
fn loudnorm_af(measured: Option<LoudnormMeasured>) -> String {
    let mut af = format!(
        "loudnorm=I={}:TP={}:LRA={}",
        fmt_lufs(LOUDNORM_I),
        fmt_lufs(LOUDNORM_TP),
        fmt_lufs(LOUDNORM_LRA)
    );
    if let Some(m) = measured {
        af.push_str(&format!(
            ":measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}",
            fmt_lufs(m.input_i),
            fmt_lufs(m.input_tp),
            fmt_lufs(m.input_lra),
            fmt_lufs(m.input_thresh)
        ));
    }
    af.push_str(":print_format=summary");
    af
}

/// Step 1 of the StaxRip method ("Find Gain"): read the whole chosen
/// track through `loudnorm` and discard it (`-f null NUL`) - its summary
/// lands on stderr for [`parse_loudnorm_summary`]. Track selection uses
/// the absolute ffprobe stream index, exactly like the mux maps it.
pub fn loudnorm_measure_args(source: &std::path::Path, stream_index: u32) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        format!("0:{stream_index}"),
        "-sn".to_string(),
        "-vn".to_string(),
        "-af".to_string(),
        loudnorm_af(None),
        "-f".to_string(),
        "null".to_string(),
        "NUL".to_string(),
    ]
}

/// One `key: value` grabber from ffmpeg's loudnorm summary text.
fn grab_f64(text: &str, key: &str) -> Option<f64> {
    let rest = &text[text.find(key)? + key.len()..];
    rest.split_whitespace().next()?.parse().ok()
}

/// The four "Input ..." numbers of a loudnorm summary (the same values
/// StaxRip's `NormalizeFF` regexes grab). All four or nothing: half a
/// measurement applied would shift the volume on a guess.
pub fn parse_loudnorm_summary(text: &str) -> Option<LoudnormMeasured> {
    Some(LoudnormMeasured {
        input_i: grab_f64(text, "Input Integrated:")?,
        input_tp: grab_f64(text, "Input True Peak:")?,
        input_lra: grab_f64(text, "Input LRA:")?,
        input_thresh: grab_f64(text, "Input Threshold:")?,
    })
}

/// `ebur128` as a pure measurement sink (the [`OpusMeasure::OfficialR128`]
/// reference): `peak=true` for the true-peak number loudnorm's `measured_TP`
/// wants, `framelog=quiet` because the default prints one line per 100 ms
/// frame - with it the Summary block is all that reaches stderr. The filter
/// has no audio output, so it neither alters the samples nor costs
/// measurable time (measured with the bundled build: 40 s of TrueHD 5.1 →
/// 1.13 s decoding alone, 1.09 s with `ebur128` in the chain, 3.33 s
/// through `loudnorm`).
fn ebur128_af() -> String {
    "ebur128=peak=true:framelog=quiet".to_string()
}

/// Read the whole chosen track through [`ebur128_af`] and discard it: the
/// fallback measurement when a fused pass printed no summary. Cheap enough
/// that it is never worth caching on top.
pub fn ebur128_measure_args(source: &std::path::Path, stream_index: u32) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-nostats".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        format!("0:{stream_index}"),
        "-sn".to_string(),
        "-vn".to_string(),
        "-af".to_string(),
        ebur128_af(),
        "-f".to_string(),
        "null".to_string(),
        "NUL".to_string(),
    ]
}

/// The four numbers of an `ebur128` Summary block, in the shape the
/// [`OpusMeasure::Staxrip`] pipeline already applies (the loudnorm
/// conversion pass takes the same four, whatever filter measured them).
/// From the bottom of the block: `I:` (the gated integrated loudness), the
/// FIRST `Threshold:` (the relative gate of that measurement - the second
/// one belongs to the LRA), `LRA:` (its 95-10 percentile spread), and the
/// true-peak `Peak:`. All four or nothing, like [`parse_loudnorm_summary`].
pub fn parse_ebur128_summary(text: &str) -> Option<LoudnormMeasured> {
    let block = &text[text.rfind("Summary:")?..];
    Some(LoudnormMeasured {
        input_i: grab_f64(block, "I:")?,
        input_tp: grab_f64(block, "Peak:")?,
        input_lra: grab_f64(block, "LRA:")?,
        input_thresh: grab_f64(block, "Threshold:")?,
    })
}

/// The filters of the gain-normalized decode (the Opus step and the direct
/// fallback): the measured loudnorm applied when a measurement ran, then
/// the `-ac` downmix when one was chosen.
fn audio_filter_args(measured: Option<LoudnormMeasured>, downmix: OpusDownmix) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(m) = measured {
        args.extend(["-af".to_string(), loudnorm_af(Some(m))]);
    }
    match downmix {
        OpusDownmix::Original => {}
        OpusDownmix::Mono => args.extend(["-ac".to_string(), "1".to_string()]),
        OpusDownmix::Stereo => args.extend(["-ac".to_string(), "2".to_string()]),
    }
    args
}

/// Step 1 ("write the FLAC"): decode the chosen track to a **bit-exact**
/// FLAC copy of the source. Nothing is applied to the sound here any more
/// (v0.3.13): the loudnorm and the downmix moved to the Opus step, so the
/// FLAC is written in one pass over the source and the measurement can
/// ride on that same pass when the [`OpusMeasure::OfficialR128`] option
/// asks for it (`fuse_measure` adds the [`ebur128_af`] sink - free, see
/// its comment). The sample rate is left untouched (FLAC stores anything;
/// libopus resamples in step 2 only if it must, e.g. a 44.1 kHz source to
/// its 48 kHz).
///
/// Why the FLAC first: measuring on the FLAC gives the identical loudnorm
/// numbers (the copy is bit-exact - measured on a TrueHD 5.1 window:
/// Integrated -21.5 / TP -4.2 / LRA 27.8 / Threshold -38.0 from the source
/// and from its FLAC), and decoding a FLAC is far cheaper than decoding
/// TrueHD. The source is therefore read ONCE per track instead of twice.
pub fn opus_flac_args(
    source: &std::path::Path,
    stream_index: u32,
    fuse_measure: bool,
    out_flac: &std::path::Path,
) -> Vec<String> {
    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        format!("0:{stream_index}"),
    ];
    if fuse_measure {
        args.extend(["-af".to_string(), ebur128_af()]);
    }
    args.extend([
        "-c:a".to_string(),
        "flac".to_string(),
        out_flac.display().to_string(),
    ]);
    args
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
/// The measured loudnorm and the downmix are applied HERE (v0.3.13 - they
/// used to be baked into the FLAC): the same filters, in the same order,
/// reading a bit-exact copy of what they read before. One fewer
/// quantization: the old path stored the loudnorm result through a 24-bit
/// FLAC and read it back, this one hands it to the encoder directly.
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
    measured: Option<LoudnormMeasured>,
) -> Vec<String> {
    let eff_channels = opus_effective_channels(s, channels);
    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-i".to_string(),
        flac.display().to_string(),
    ];
    args.extend(audio_filter_args(measured, s.downmix));
    args.extend(libopus_args(s, eff_channels));
    // Explicit muxer: the caller writes into a staged cache name
    // (`opus-<hash>.opus.tmp-<pid>`) whose extension ffmpeg cannot guess.
    args.extend(["-f".to_string(), "opus".to_string()]);
    args.push(out_opus.display().to_string());
    args
}

/// The fallback path when the FLAC step cannot write its file (the
/// "Result too large" field report, 2026-12-13, a machine-specific
/// volume refusal still unidentified): the same source, the same
/// measured loudnorm and downmix, and exactly the [`opus_encode_args`]
/// libopus settings - one ffmpeg run, straight into the staged cache
/// file. Only the FLAC roundtrip is gone, which is the point: no
/// multi-GB intermediate is ever written (a whole-movie Opus is a few
/// hundred MB) and the decoded PCM reaches libopus one integer
/// quantization earlier, so the quality is not lower.
pub fn opus_direct_args(
    source: &std::path::Path,
    stream_index: u32,
    measured: Option<LoudnormMeasured>,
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
    args.extend(audio_filter_args(measured, s.downmix));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> EncodeSettings {
        EncodeSettings {
            speed: Speed::Fast,
            tune: Tune::Psnr,
            container: Container::WebM,
            rate_control: RateControl::Crf,
            crf: 32.0,
            target_bitrate: 4000,
            max_bitrate: None,
            two_pass: false,
            zones: Vec::new(),
            custom_args: String::new(),
            grain: GrainSettings::default(),
            filters: Default::default(),
            boost: Default::default(),
            audio: Default::default(),
        }
    }

    #[test]
    fn mux_audio_modes() {
        let (v, s, o) = (
            std::path::Path::new("v.webm"),
            std::path::Path::new("C:\\src.mkv"),
            std::path::Path::new("C:\\out.mkv"),
        );
        // Default (All), no subtitle codecs known: the old blanket maps,
        // plus the ENCODER_SETTINGS privacy strip (see mux_strips_encoder_settings).
        let all = build_mux_args(v, s, o, &AudioSettings::default(), &[], &[]).join(" ");
        assert!(
            all.contains("-map 0:v:0 -map 1:a? -map 1:s? -c copy"),
            "{all}"
        );
        assert!(!all.contains("itsoffset"));
        // None: no audio map, subtitles still pass.
        let none = AudioSettings {
            mode: AudioMode::None,
            tracks: Vec::new(),
            opus: Default::default(),
        };
        let args = build_mux_args(v, s, o, &none, &[], &[]).join(" ");
        assert!(!args.contains("1:a?"), "{args}");
        assert!(args.contains("-map 1:s?"), "{args}");
        // Select: tracks in stream order, delay 0 on the plain mount,
        // the two +250 ms tracks sharing one extra mount, the -100 ms on
        // another.
        let sel = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![
                AudioTrack {
                    stream_index: 5,
                    delay_ms: 250,
                },
                AudioTrack {
                    stream_index: 3,
                    delay_ms: 0,
                },
                AudioTrack {
                    stream_index: 2,
                    delay_ms: -100,
                },
            ],
            opus: Default::default(),
        };
        let args = build_mux_args(v, s, o, &sel, &[], &[]).join(" ");
        assert_eq!(
            args.matches("-itsoffset").count(),
            2,
            "one mount per distinct nonzero delay: {args}"
        );
        // Chosen tracks are sorted by stream index (2, 3, 5), so mount 2
        // carries the -100 ms delay (first seen), mount 3 the shared 250.
        assert!(
            args.contains("-itsoffset -0.100 -i C:\\src.mkv -itsoffset 0.250 -i C:\\src.mkv"),
            "{args}"
        );
        assert!(
            args.contains("-map 0:v:0 -map 2:2 -map 1:3 -map 3:5 -map 1:s?"),
            "{args}"
        );
        // An empty selection in Select mode = no audio, like None.
        let empty = AudioSettings {
            mode: AudioMode::Select,
            tracks: Vec::new(),
            opus: Default::default(),
        };
        let args = build_mux_args(v, s, o, &empty, &[], &[]).join(" ");
        // No audio map at all; only the video and the blanket subtitle map.
        assert!(args.contains("-map 0:v:0 -map 1:s?"), "{args}");
        assert!(
            !args.contains("1:a?") && !args.contains("itsoffset"),
            "{args}"
        );
    }

    #[test]
    fn mux_converts_only_matroska_rejected_subtitle_tracks() {
        let (v, s, o) = (
            std::path::Path::new("v.webm"),
            std::path::Path::new("C:\\src.mp4"),
            std::path::Path::new("C:\\out.mkv"),
        );
        // mov_text in positions 0 and 2 (stream order), copyable codecs
        // elsewhere: only the two mov_text tracks get the SRT override.
        let args = build_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &["mov_text", "ass", "mov_text", "subrip"],
            &[],
        )
        .join(" ");
        assert!(args.contains("-c copy -c:s:0 srt -c:s:2 srt"), "{args}");
        assert!(!args.contains("-c:s:1"), "ass must stay a copy: {args}");
        assert!(!args.contains("-c:s:3"), "subrip must stay a copy: {args}");
        // Unknown codecs keep the copy (measured copyable: the blanket
        // command must stay byte-identical for them).
        for codec in ["subrip", "ass", "ssa", "webvtt", "text", "dvb_subtitle"] {
            assert_eq!(subtitle_mux_codec(codec), None, "{codec}");
        }
        assert_eq!(subtitle_mux_codec("mov_text"), Some("srt"));
    }

    #[test]
    fn finished_opus_files_replace_their_source_tracks_at_the_mux() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        // Track 2 (100 ms, replaced), track 3 (0, copied from the source),
        // track 5 (100 ms, replaced): the replaced ones get a mount of
        // their own file carrying the offset; only track 3 still maps from
        // the source, and its zero delay needs no extra mount.
        let sel = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![
                AudioTrack {
                    stream_index: 2,
                    delay_ms: 100,
                },
                AudioTrack {
                    stream_index: 3,
                    delay_ms: 0,
                },
                AudioTrack {
                    stream_index: 5,
                    delay_ms: 100,
                },
            ],
            opus: Default::default(),
        };
        let opus = [
            OpusMount {
                stream_index: 2,
                path: p("C:\\cache\\a.opus"),
                language: Some("eng"),
                title: Some(" surround 5.1 "),
                stats: None,
            },
            OpusMount {
                stream_index: 5,
                path: p("C:\\cache\\b.opus"),
                language: None,
                title: None,
                stats: None,
            },
        ];
        let args = build_mux_args(v, s, o, &sel, &[], &opus).join(" ");
        // Inputs: source plain, then one mount per Opus file carrying its
        // own delay. No delayed source mount exists: the only track that
        // would need one (delay 100) is replaced, and track 3 is delay 0.
        assert!(
            args.contains("-i C:\\src.mkv -itsoffset 0.100 -i C:\\cache\\a.opus -itsoffset 0.100 -i C:\\cache\\b.opus"),
            "{args}"
        );
        // Maps in output (stream index) order: 2 -> its file (mount 2),
        // 3 -> source, 5 -> its file (mount 3). A replaced track is never
        // mapped from the source.
        assert!(
            args.contains("-map 0:v:0 -map 2:a -map 1:3 -map 3:a -map 1:s?"),
            "{args}"
        );
        // Identity carried over: audio map k is output stream 1+k.
        assert!(args.contains("-metadata:s:1 language=eng"), "{args}");
        assert!(
            args.contains("-metadata:s:1 title= surround 5.1 "),
            "{args}"
        );
        assert!(!args.contains("-metadata:s:3"), "{args}"); // b.opus had nothing to carry
                                                            // And the copy path with no replacements is untouched: same old
                                                            // two-source-mounts shape.
        let plain = build_mux_args(v, s, o, &sel, &[], &[]).join(" ");
        assert!(
            plain.contains("-itsoffset 0.100 -i C:\\src.mkv -map 0:v:0 -map 2:2 -map 1:3 -map 2:5"),
            "{plain}"
        );
        assert!(!plain.contains("-metadata:s:1"), "{plain}");
    }

    #[test]
    fn mux_strips_the_encoder_settings_tag() {
        // The encoder writes its full command line (temp/cache paths,
        // user name) into the ENCODER_SETTINGS video-track tag; the mux
        // deletes it on every path (privacy, user report 2026-12-12):
        // writing the tag with no value removes it, measured. The
        // separate ENCODER tag (version only) stays.
        let (v, s, o) = (
            std::path::Path::new("v.webm"),
            std::path::Path::new("C:\\src.mkv"),
            std::path::Path::new("C:\\out.mkv"),
        );
        let args = build_mux_args(v, s, o, &AudioSettings::default(), &[], &[]);
        let i = args
            .iter()
            .position(|a| a == "-metadata:s:v:0")
            .expect("the ENCODER_SETTINGS strip must be in every mux");
        assert_eq!(args[i + 1], "ENCODER_SETTINGS=");
        assert_eq!(args.last().unwrap(), "C:\\out.mkv");
    }

    #[test]
    fn opus_stats_tags_land_on_the_mounted_track() {
        // MediaInfo shows "Bit rate"/"Stream size" for a Matroska Opus
        // track only through mkvmerge's statistics tags (measured
        // 2026-12-14); the mux writes them onto exactly the replaced
        // track, and a track without measured stats stays as before.
        let p = std::path::Path::new;
        let sel = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![
                AudioTrack {
                    stream_index: 1,
                    delay_ms: 0,
                },
                AudioTrack {
                    stream_index: 2,
                    delay_ms: 0,
                },
            ],
            opus: Default::default(),
        };
        let opus = [OpusMount {
            stream_index: 1,
            path: p("C:\\cache\\a.opus"),
            language: None,
            title: None,
            stats: Some(OpusStats {
                duration_secs: 6507.5,
                packets: 325_375,
                bytes: 162_687_500,
            }),
        }];
        let args = build_mux_args(
            p("v.webm"),
            p("C:\\src.mkv"),
            p("C:\\out.mkv"),
            &sel,
            &[],
            &opus,
        )
        .join(" ");
        assert!(
            args.contains(
                "-metadata:s:1 _STATISTICS_TAGS=BPS DURATION NUMBER_OF_FRAMES NUMBER_OF_BYTES"
            ),
            "{args}"
        );
        // 162687500 B * 8 / 6507.5 s = 200000 b/s.
        assert!(args.contains("-metadata:s:1 BPS=200000"), "{args}");
        assert!(
            args.contains("-metadata:s:1 NUMBER_OF_FRAMES=325375"),
            "{args}"
        );
        assert!(
            args.contains("-metadata:s:1 NUMBER_OF_BYTES=162687500"),
            "{args}"
        );
        // The copied track gets nothing.
        assert!(!args.contains("-metadata:s:2"), "{args}");
        // And with stats unset the command keeps its old shape.
        let plain = OpusMount {
            stats: None,
            ..opus[0]
        };
        let args = build_mux_args(
            p("v.webm"),
            p("C:\\src.mkv"),
            p("C:\\out.mkv"),
            &sel,
            &[],
            &[plain],
        )
        .join(" ");
        assert!(!args.contains("_STATISTICS_TAGS"), "{args}");
    }

    #[test]
    fn opus_stats_parse_and_bps() {
        // Real shape of the ffprobe call the worker makes over a cache
        // file (values are strings; format.size counts the 2-byte
        // per-packet raw-opus framing, which is not stream payload).
        let json = r#"{
            "programs": [], "stream_groups": [], "streams": [
                { "nb_read_packets": "251" }
            ],
            "format": { "size": "129432", "duration": "5.006500" }
        }"#;
        let st = parse_opus_stats(json).expect("parses");
        assert_eq!((st.packets, st.bytes), (251, 128930)); // 129432 - 2*251
        assert_eq!(st.bps(), 206020); // 128930 * 8 / 5.0065
                                      // A stats block that was never measured produces no tags.
        assert!(OpusStats {
            duration_secs: 0.0,
            packets: 10,
            bytes: 100
        }
        .mux_metadata_args()
        .is_empty());
        assert!(parse_opus_stats("not json").is_none());
        assert!(parse_opus_stats(r#"{"format": {}, "streams": []}"#).is_none());
    }

    #[test]
    fn opus_direct_fallback_mirrors_the_flac_pair_in_one_run() {
        // The rescue path (user report 2026-12-13): same source map,
        // measured loudnorm and downmix as the FLAC step, same libopus
        // settings (including the canonical surround layout) as step 3,
        // same explicit `-f opus` for the staged name - and no FLAC.
        let p = std::path::Path::new;
        let measured = LoudnormMeasured {
            input_i: -20.5,
            input_tp: -1.2,
            input_lra: 6.4,
            input_thresh: -30.5,
        };
        let s = crate::encode::OpusSettings {
            reencode: true,
            ..Default::default()
        };
        let args = opus_direct_args(
            p("C:\\movie.mkv"),
            4,
            Some(measured),
            &s,
            Some(6),
            p("C:\\cache\\opus-abc.opus.tmp-999"),
        )
        .join(" ");
        assert!(args.contains("-i C:\\movie.mkv -map 0:4"), "{args}");
        assert!(args.contains("-af loudnorm"), "{args}");
        assert!(args.contains("measured_I=-20.5"), "{args}");
        assert!(args.contains("measured_TP=-1.2"), "{args}");
        assert!(
            args.contains("-c:a libopus -b:a 250k -vbr on -application audio"),
            "{args}"
        );
        assert!(args.contains("-channel_layout 5.1"), "{args}");
        assert!(
            args.contains("-f opus C:\\cache\\opus-abc.opus.tmp-999"),
            "{args}"
        );
        assert!(!args.contains("flac"), "{args}");
        // A mono downmix (the setting, as in every call site) replaces
        // the layout and the auto bitrate.
        let s_mono = crate::encode::OpusSettings {
            reencode: true,
            downmix: OpusDownmix::Mono,
            ..Default::default()
        };
        let args = opus_direct_args(
            p("C:\\movie.mkv"),
            4,
            None,
            &s_mono,
            Some(6),
            p("C:\\cache\\opus-abc.opus.tmp-999"),
        )
        .join(" ");
        assert!(args.contains("-ac 1 -c:a libopus -b:a 96k"), "{args}");
        assert!(!args.contains("-channel_layout"), "{args}");
        assert!(!args.contains("loudnorm"), "{args}");
    }

    #[test]
    fn itsoffset_formats_milliseconds() {
        assert_eq!(itsoffset_secs(250), "0.250");
        assert_eq!(itsoffset_secs(-100), "-0.100");
        assert_eq!(itsoffset_secs(1500), "1.500");
        assert_eq!(itsoffset_secs(-5000), "-5.000");
        assert_eq!(itsoffset_secs(7), "0.007");
    }

    #[test]
    fn opus_bitrate_is_auto_by_channel_count_or_manual() {
        let auto = crate::encode::OpusSettings::default();
        assert_eq!(opus_bitrate_kbps(&auto, Some(1)), 96);
        assert_eq!(opus_bitrate_kbps(&auto, Some(2)), 160);
        assert_eq!(opus_bitrate_kbps(&auto, Some(6)), 250); // 5.1
        assert_eq!(opus_bitrate_kbps(&auto, Some(8)), 250); // 7.1
                                                            // A probe that did not report channels assumes stereo.
        assert_eq!(opus_bitrate_kbps(&auto, None), 160);
        let manual = crate::encode::OpusSettings {
            bitrate_kbps: 192,
            ..Default::default()
        };
        assert_eq!(opus_bitrate_kbps(&manual, Some(6)), 192);
    }

    #[test]
    fn loudnorm_measure_runs_the_summary_pass_over_one_track() {
        let a = loudnorm_measure_args(std::path::Path::new(r"C:\v\movie.mkv"), 1).join(" ");
        assert!(a.contains(r#"-i C:\v\movie.mkv"#), "{a}");
        assert!(a.contains("-map 0:1"), "{a}");
        assert!(a.contains("-sn -vn"), "{a}");
        // The measurement pass: targets but no measured_* yet.
        assert!(
            a.contains("loudnorm=I=-24:TP=-2:LRA=7:print_format=summary"),
            "{a}"
        );
        assert!(!a.contains("measured_I"), "{a}");
        assert!(a.ends_with("-f null NUL"), "{a}");
    }

    #[test]
    fn the_loudnorm_summary_parses_like_staxrip_reads_it() {
        // Real summary shape (the lines ffmpeg prints with print_format=summary).
        let text = "
[Parsed_loudnorm_0 @ 000001d5034d1340]
Input Integrated:    -23.1 LUFS
Input True Peak:      -3.4 dBTP
Input LRA:             5.2 LU
Input Threshold:     -33.9 LUFS
Output Integrated:   -24.0 LUFS
";
        let m = parse_loudnorm_summary(text).unwrap();
        assert_eq!(m.input_i, -23.1);
        assert_eq!(m.input_tp, -3.4);
        assert_eq!(m.input_lra, 5.2);
        assert_eq!(m.input_thresh, -33.9);
        // Half a measurement is no measurement: nothing is applied on a guess.
        assert!(parse_loudnorm_summary("Input Integrated: -23.1 LUFS").is_none());
        assert!(parse_loudnorm_summary("").is_none());
    }

    #[test]
    fn the_flac_step_is_a_bit_exact_copy_of_the_source() {
        // v0.3.13: nothing is applied to the sound here any more (the
        // loudnorm and the downmix moved to the Opus step), and the
        // official measurement can ride on the same pass.
        let p = std::path::Path::new;
        let a = opus_flac_args(p(r"C:\v\m.mkv"), 2, false, p("a.flac")).join(" ");
        assert!(a.contains(r#"-i C:\v\m.mkv"#), "{a}");
        assert!(a.contains("-map 0:2"), "{a}");
        assert!(!a.contains("-af"), "{a}");
        assert!(!a.contains("-ac"), "{a}");
        assert!(a.ends_with("-c:a flac a.flac"), "{a}");
        let fused = opus_flac_args(p(r"C:\v\m.mkv"), 2, true, p("a.flac")).join(" ");
        assert!(
            fused.contains("-af ebur128=peak=true:framelog=quiet"),
            "{fused}"
        );
        assert!(fused.ends_with("-c:a flac a.flac"), "{fused}");
    }

    #[test]
    fn ebur128_measures_with_a_true_peak_and_no_frame_spam() {
        let a = ebur128_measure_args(std::path::Path::new(r"C:\v\movie.mkv"), 1).join(" ");
        assert!(a.contains(r#"-i C:\v\movie.mkv"#), "{a}");
        assert!(a.contains("-map 0:1"), "{a}");
        assert!(a.contains("-sn -vn"), "{a}");
        assert!(a.contains("-af ebur128=peak=true:framelog=quiet"), "{a}");
        assert!(a.ends_with("-f null NUL"), "{a}");
        // A different filter, not a louder version of the other one.
        assert!(!a.contains("loudnorm"), "{a}");
    }

    #[test]
    fn the_ebur128_summary_gives_the_same_four_numbers() {
        // Captured from the bundled build. The block prints TWO Threshold
        // lines (the first is the relative gate of the integrated
        // measurement, the second belongs to the LRA), a lowercase
        // "True peak:" heading above the real "Peak:" value, and blank
        // lines / sub-headings between them.
        let text = "
size=    4096kB time=00:00:03.00 bitrate=3355.4kbits/s speed= 361x
[Parsed_ebur128_0 @ 00000194d8f36100] Summary:

  Integrated loudness:
    I:         -21.8 LUFS
    Threshold: -31.8 LUFS

  Loudness range:
    LRA:        20.0 LU
    Threshold: -41.8 LUFS
    LRA low:   -41.8 LUFS
    LRA high:  -21.8 LUFS

  True peak:
    Peak:      -18.0 dBFS
";
        let m = parse_ebur128_summary(text).unwrap();
        assert_eq!(m.input_i, -21.8);
        assert_eq!(m.input_thresh, -31.8);
        assert_eq!(m.input_lra, 20.0);
        assert_eq!(m.input_tp, -18.0);
        assert!(parse_ebur128_summary("no summary here").is_none());
        assert!(parse_ebur128_summary("").is_none());
    }

    #[test]
    fn opus_step_maps_every_ui_option_to_the_verified_libopus_flag() {
        let p = std::path::Path::new;
        let base = opus_encode_args(p("a.flac"), p("a.opus"), &Default::default(), Some(6), None)
            .join(" ");
        assert!(base.contains("-c:a libopus"), "{base}");
        assert!(base.contains("-b:a 250k"), "{base}"); // auto for 5.1
        assert!(base.contains("-vbr on"), "{base}");
        assert!(base.contains("-application audio"), "{base}");
        assert!(base.contains("-frame_duration 20"), "{base}");
        assert!(base.contains("-f opus"), "{base}"); // the staged cache name has no guessable extension
                                                     // 5.1 gets the canonical layout: ffmpeg's libopus rejects the
                                                     // source-typical "5.1(side)" (measured, the real-world failure).
        assert!(base.contains("-channel_layout 5.1"), "{base}");
        assert!(!base.contains("-packet_loss"), "{base}");
        assert!(!base.contains("apply_phase_inv"), "{base}"); // on is the codec default
        let s = crate::encode::OpusSettings {
            mode: OpusRateMode::Cvbr,
            tune: OpusTune::Speech,
            frame_ms: 10.0,
            packet_loss: 5,
            phase_inversion: false,
            ..Default::default()
        };
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), None).join(" ");
        assert!(a.contains("-b:a 160k"), "{a}");
        assert!(a.contains("-vbr constrained"), "{a}");
        assert!(a.contains("-application voip"), "{a}");
        assert!(a.contains("-frame_duration 10"), "{a}");
        assert!(a.contains("-packet_loss 5"), "{a}");
        assert!(a.contains("-apply_phase_inv false"), "{a}");
        // Stereo never carries the surround option.
        assert!(!a.contains("channel_layout"), "{a}");
        // A mono downmix of a 5.1 source: mono bitrate, no layout - the
        // downmix happens on the way in here, so this step says "-ac 1".
        let mono = opus_encode_args(
            p("a.flac"),
            p("a.opus"),
            &crate::encode::OpusSettings {
                downmix: OpusDownmix::Mono,
                ..Default::default()
            },
            Some(6),
            None,
        )
        .join(" ");
        assert!(mono.contains("-b:a 96k"), "{mono}");
        assert!(mono.contains("-ac 1"), "{mono}");
        assert!(!mono.contains("channel_layout"), "{mono}");
        let cbr = opus_encode_args(
            p("a.flac"),
            p("a.opus"),
            &crate::encode::OpusSettings {
                mode: OpusRateMode::Cbr,
                frame_ms: 2.5,
                ..Default::default()
            },
            Some(1),
            None,
        )
        .join(" ");
        assert!(cbr.contains("-vbr off"), "{cbr}");
        assert!(cbr.contains("-b:a 96k"), "{cbr}");
        assert!(cbr.contains("-frame_duration 2.5"), "{cbr}");
    }

    #[test]
    fn the_opus_step_applies_the_measured_values_exactly_like_the_direct_path() {
        // Both paths must hand ffmpeg the same filter string, or the FLAC
        // relay would silently change the volume of the track it rescues.
        let p = std::path::Path::new;
        let m = LoudnormMeasured {
            input_i: -24.2,
            input_tp: -4.2,
            input_lra: 15.6,
            input_thresh: -40.7,
        };
        let s = crate::encode::OpusSettings {
            downmix: OpusDownmix::Stereo,
            ..Default::default()
        };
        let want = "loudnorm=I=-24:TP=-2:LRA=7:measured_I=-24.2:measured_TP=-4.2:measured_LRA=15.6:measured_thresh=-40.7:print_format=summary";
        let via_flac = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(6), Some(m)).join(" ");
        let direct = opus_direct_args(p("m.mkv"), 1, Some(m), &s, Some(6), p("a.opus")).join(" ");
        assert!(via_flac.contains(want), "{via_flac}");
        assert!(direct.contains(want), "{direct}");
        assert!(via_flac.contains("-ac 2"), "{via_flac}");
        assert!(direct.contains("-ac 2"), "{direct}");
        // Normalize off: no filter string at all.
        let plain = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(6), None).join(" ");
        assert!(!plain.contains("loudnorm"), "{plain}");
    }

    #[test]
    fn the_delay_written_in_a_track_name_is_found_and_words_are_not() {
        // The user's exact release label.
        assert_eq!(
            delay_from_name(
                "EAC3 6ch 48kHz 768Kbps 17ms English (ID1_[en] (English) 17ms {BTM DDP5.1 Atmos}.eac3)"
            ),
            Some(17)
        );
        assert_eq!(delay_from_name("768Kbps 17 ms stereo"), Some(17)); // space form
        assert_eq!(delay_from_name("German -24 ms"), Some(-24)); // signed
        assert_eq!(delay_from_name("delay=+30ms"), Some(30)); // '+' is no sign, just 30
        assert_eq!(delay_from_name("commentary 250ms track"), Some(250));
        // Never a plain word or a rate:
        assert_eq!(delay_from_name("BTM DDP5.1 Atmos"), None);
        assert_eq!(delay_from_name("6ch 48kHz 768Kbps"), None);
        assert_eq!(delay_from_name("1080msx"), None); // glued letter after ms
        assert_eq!(delay_from_name("abc17ms"), None); // glued letter before digits
        assert_eq!(delay_from_name(""), None);
        assert_eq!(delay_from_name("17ms"), Some(17)); // whole string
    }

    #[test]
    fn opus_settings_defaults_survive_old_files() {
        // An AudioSettings JSON written before the feature (no "opus" key).
        let old: crate::encode::AudioSettings =
            serde_json::from_str(r#"{"mode":"Select","tracks":[{"stream_index":1,"delay_ms":0}]}"#)
                .unwrap();
        assert!(!old.opus.reencode); // copies, like the old app did
        assert!(old.opus.normalize); // StaxRip's default for when it IS used
        assert!(old.opus.phase_inversion);
        assert_eq!(old.opus.frame_ms, 20.0);
        // And an explicit partial opus block keeps its values + defaults.
        let part: crate::encode::AudioSettings = serde_json::from_str(
            r#"{"mode":"Select","tracks":[],"opus":{"reencode":true,"bitrate_kbps":256}}"#,
        )
        .unwrap();
        assert!(part.opus.reencode);
        assert_eq!(part.opus.bitrate_kbps, 256);
        assert!(part.opus.normalize);
        // Round trip keeps everything.
        let json = serde_json::to_string(&part).unwrap();
        let back: crate::encode::AudioSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, part);
    }

    #[test]
    fn audio_settings_survive_json_and_legacy_files() {
        let sel = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![AudioTrack {
                stream_index: 3,
                delay_ms: -250,
            }],
            opus: Default::default(),
        };
        let json = serde_json::to_string(&sel).unwrap();
        assert_eq!(serde_json::from_str::<AudioSettings>(&json).unwrap(), sel);
        // A settings file written before the Audio page: no `audio` key
        // at all -> the old "copy everything" behaviour.
        let old: EncodeSettings = serde_json::from_str(r#"{"crf": 30.0}"#).unwrap();
        assert_eq!(old.audio, AudioSettings::default());
        assert_eq!(old.audio.mode, AudioMode::All);
    }

    #[test]
    fn prune_drops_tracks_the_source_does_not_have() {
        let mut a = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![
                AudioTrack {
                    stream_index: 2,
                    delay_ms: 100,
                },
                AudioTrack {
                    stream_index: 9,
                    delay_ms: 0,
                },
            ],
            opus: Default::default(),
        };
        a.prune_to(|i| i < 5);
        assert_eq!(a.tracks.len(), 1);
        assert_eq!(a.tracks[0].stream_index, 2);
        // Delay survives the prune.
        assert_eq!(a.tracks[0].delay_ms, 100);
    }

    #[test]
    fn grain_overlap_option_defaults_off_and_needs_context() {
        assert!(!GrainSettings::default().overlap_scoring);
        let mut t = GrainSettings {
            mode: GrainMode::Table,
            overlap_scoring: true,
            ..Default::default()
        };
        assert!(t.overlap_scoring_active(true));
        assert!(
            !t.overlap_scoring_active(false),
            "no Auto-Boost, nothing to overlap"
        );
        t.table_diff = true;
        assert!(
            !t.overlap_scoring_active(true),
            "Diff strength stays sequential"
        );
        t.table_diff = false;
        t.mode = GrainMode::Auto;
        assert!(
            !t.overlap_scoring_active(true),
            "only the Table pre-analysis overlaps"
        );
        // Job/profile files written before the field load with it off.
        assert!(
            !serde_json::from_str::<GrainSettings>("{}")
                .unwrap()
                .overlap_scoring
        );
    }

    #[test]
    fn fit_path_makes_the_container_win_over_the_file_name() {
        let p = std::path::Path::new(r"C:\v\Sample.av1.webm");
        assert_eq!(
            Container::Mkv.fit_path(p),
            std::path::PathBuf::from(r"C:\v\Sample.av1.mkv")
        );
        // Already matching: untouched, including case.
        assert_eq!(Container::WebM.fit_path(p), p);
        assert_eq!(
            Container::WebM.fit_path(std::path::Path::new("out.WEBM")),
            std::path::PathBuf::from("out.WEBM")
        );
        // A foreign or missing extension gets one; dots in the stem stay.
        assert_eq!(
            Container::Mkv.fit_path(std::path::Path::new("film.2026.mp4")),
            std::path::PathBuf::from("film.2026.mkv")
        );
        assert_eq!(
            Container::Mkv.fit_path(std::path::Path::new("out")),
            std::path::PathBuf::from("out.mkv")
        );
    }

    #[test]
    fn custom_args_are_appended_last_so_they_win() {
        let mut s = settings();
        s.custom_args = "--hierarchical-tier 2 --crf 24".to_string();
        let args = build_encode_args(
            &s,
            std::path::Path::new("in.y4m"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(
            args[args.len() - 4..],
            ["--hierarchical-tier", "2", "--crf", "24"]
        );
        // The app's own CRF is still there, just earlier: the encoder keeps
        // the last occurrence (verified against the bundled binary).
        let crf_positions: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.as_str() == "--crf")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(crf_positions.len(), 2);
        assert_eq!(args[crf_positions[0] + 1], "32");
        assert_eq!(args[crf_positions[1] + 1], "24");
    }

    #[test]
    fn custom_args_quoted_value_stays_one_argument() {
        assert_eq!(
            parse_custom_args(r#"  --film-grain   "3 - 5"  --fgs-seed 7 "#),
            vec!["--film-grain", "3 - 5", "--fgs-seed", "7"]
        );
        assert_eq!(parse_custom_args("   "), Vec::<String>::new());
        assert_eq!(parse_custom_args(""), Vec::<String>::new());
    }

    #[test]
    fn custom_args_cannot_take_over_the_app_plumbing() {
        let mut s = settings();
        s.custom_args = "-i other.mkv -b wrong.webm --no-progress --crf=27".to_string();
        assert!(custom_args_problem(&parse_custom_args(&s.custom_args)).is_some());
        let args = build_encode_args(
            &s,
            std::path::Path::new("in.y4m"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        );
        // The app's own input/output survive untouched...
        assert_eq!(args.iter().filter(|a| a.as_str() == "-i").count(), 1);
        assert_eq!(args.iter().filter(|a| a.as_str() == "-b").count(), 1);
        assert!(!args.iter().any(|a| a.contains("wrong.webm")));
        assert!(!args.iter().any(|a| a == "--no-progress"));
        // ...and the = form of an allowed flag still gets through.
        assert!(args.iter().any(|a| a == "--crf=27"));
    }

    #[test]
    fn filtering_drops_a_flag_with_its_value_but_not_the_next_flag() {
        // "-i" owns a value, "--no-progress" does not: the flag after it
        // must survive.
        assert_eq!(
            custom_args_filtered("-i other.mkv --mbr 5000"),
            vec!["--mbr", "5000"]
        );
        assert_eq!(
            custom_args_filtered("--no-progress --crf=27"),
            vec!["--crf=27"]
        );
        assert_eq!(custom_args_filtered("-b"), Vec::<String>::new());
    }

    #[test]
    fn empty_custom_args_change_nothing() {
        let base = build_encode_args(
            &settings(),
            std::path::Path::new("in.y4m"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        );
        let mut s = settings();
        s.custom_args = "  ".to_string();
        let padded = build_encode_args(
            &s,
            std::path::Path::new("in.y4m"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(base, padded);
    }

    #[test]
    fn format_quarter_shortest_forms() {
        assert_eq!(format_quarter(32.0), "32");
        assert_eq!(format_quarter(32.25), "32.25");
        assert_eq!(format_quarter(32.5), "32.5");
        assert_eq!(format_quarter(32.75), "32.75");
        assert_eq!(format_quarter(1.5), "1.5");
        assert_eq!(format_quarter(0.25), "0.25");
    }

    #[test]
    fn crf_default_line() {
        let args = build_encode_args(
            &settings(),
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(args[0], "-i");
        assert_eq!(args[1], "in.mkv");
        assert_eq!(args[2], "-b");
        assert_eq!(args[3], "out.webm");
        let joined = args.join(" ");
        assert!(joined.contains("--speed fast"), "{joined}");
        assert!(joined.contains("--rc 0"), "{joined}");
        assert!(joined.contains("--crf 32"), "{joined}");
        assert!(joined.contains("--hide-banner 1"), "{joined}");
        assert!(!joined.contains("--mbr"), "{joined}");
    }

    #[test]
    fn tune_flag_always_present() {
        // Default = the encoder's own default (1, PSNR): old job files
        // without the field keep their exact previous behaviour.
        let joined = build_encode_args(
            &settings(),
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains("--tune 1"), "{joined}");

        for (tune, value) in [
            (Tune::Vq, "0"),
            (Tune::Psnr, "1"),
            (Tune::Ssim, "2"),
            (Tune::Iq, "3"),
            (Tune::MsSsim, "4"),
            (Tune::Vmaf, "5"),
        ] {
            let mut s = settings();
            s.tune = tune;
            let joined = build_encode_args(
                &s,
                std::path::Path::new("in.mkv"),
                std::path::Path::new("out.webm"),
                None,
                None,
                None,
                None,
                None,
            )
            .join(" ");
            assert!(joined.contains(&format!("--tune {value}")), "{joined}");
        }
    }

    #[test]
    fn vbr_two_pass_line() {
        let mut s = settings();
        s.rate_control = RateControl::Vbr;
        s.target_bitrate = 8000;
        s.two_pass = true;
        let joined = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains("--rc 1"), "{joined}");
        assert!(joined.contains("--tbr 8000"), "{joined}");
        assert!(joined.contains("--passes 2"), "{joined}");
    }

    #[test]
    fn zones_and_grain_line() {
        let mut s = settings();
        s.crf = 33.25;
        s.zones = vec![
            Zone {
                start: 0,
                end: 119,
                quality: 30.5,
            },
            Zone {
                start: 120,
                end: 239,
                quality: 35.0,
            },
        ];
        s.grain.mode = GrainMode::Auto;
        s.grain.fgs_multiplier = 1.25;
        s.grain.fgs_seed = Some(4242);
        let joined = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains("--crf 33.25"), "{joined}");
        assert!(joined.contains("--zones 0,119,30.5;120,239,35"), "{joined}");
        assert!(joined.contains("--film-grain -1"), "{joined}");
        assert!(joined.contains("--fgs-multiplier 1.25"), "{joined}");
        assert!(joined.contains("--fgs-seed 4242"), "{joined}");
    }

    #[test]
    fn fit_zones_arg_keeps_short_lists() {
        let z = vec![
            Zone {
                start: 0,
                end: 9,
                quality: 30.0,
            },
            Zone {
                start: 10,
                end: 19,
                quality: 35.0,
            },
        ];
        assert_eq!(fit_zones_arg(&z, ZONES_ARG_MAX_CHARS), z);
        assert_eq!(fit_zones_arg(&[], ZONES_ARG_MAX_CHARS), []);
    }

    #[test]
    fn fit_zones_arg_merges_the_nearest_pair_first() {
        let z = vec![
            Zone {
                start: 0,
                end: 9,
                quality: 30.0,
            },
            Zone {
                start: 10,
                end: 19,
                quality: 30.0,
            },
            Zone {
                start: 20,
                end: 29,
                quality: 45.0,
            },
        ];
        // "0,9,30;10,19,30;20,29,45" = 29 chars: a limit of 20 forces
        // exactly one merge, and it must be the identical-quality pair.
        let f = fit_zones_arg(&z, 20);
        assert_eq!(f.len(), 2);
        assert_eq!(
            f[0],
            Zone {
                start: 0,
                end: 19,
                quality: 30.0
            }
        );
        assert_eq!(f[1], z[2]);
    }

    #[test]
    fn fit_zones_arg_fits_a_movie_sized_list() {
        // The scale of the crashing feature film: 1378 zones over
        // 151248 frames, ~110 frames each, 0.25-step CRFs.
        let mut z = Vec::new();
        let mut start = 0u64;
        for i in 0..1378u64 {
            let end = (start + 109).min(151247);
            z.push(Zone {
                start,
                end,
                quality: 30.0 + (i % 32) as f64 * 0.25,
            });
            start = end + 1;
        }
        assert!(zones_to_arg(&z).unwrap().len() > ZONES_ARG_MAX_CHARS);
        let f = fit_zones_arg(&z, ZONES_ARG_MAX_CHARS);
        let arg = zones_to_arg(&f).unwrap();
        assert!(arg.len() <= ZONES_ARG_MAX_CHARS, "arg len {}", arg.len());
        assert!(f.len() < z.len());
        // Coverage preserved: same ends, no gaps, no overlaps.
        assert_eq!(f.first().unwrap().start, z.first().unwrap().start);
        assert_eq!(f.last().unwrap().end, z.last().unwrap().end);
        for w in f.windows(2) {
            assert_eq!(w[0].end + 1, w[1].start);
        }
        // Quality stays inside the input range and on quarter steps.
        let (lo, hi) = z.iter().fold((f64::MAX, f64::MIN), |(lo, hi), q| {
            (lo.min(q.quality), hi.max(q.quality))
        });
        assert!(f
            .iter()
            .all(|q| q.quality >= lo - 1e-9 && q.quality <= hi + 1e-9));
        assert!(f
            .iter()
            .all(|q| (q.quality * 4.0 - (q.quality * 4.0).round()).abs() < 1e-9));
    }

    #[test]
    fn build_encode_args_fits_giant_zone_lists() {
        // Zone lists loaded from pre-fix queue files must never reach
        // the encoder over the strcpy_s limit either.
        let mut s = settings();
        s.zones = (0..500u64)
            .map(|i| Zone {
                start: i * 3,
                end: i * 3 + 2,
                quality: 30.0 + (i % 8) as f64 * 0.25,
            })
            .collect();
        let args = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        );
        let zone_arg = args
            .windows(2)
            .find(|w| w[0] == "--zones")
            .map(|w| w[1].clone())
            .expect("--zones present");
        assert!(
            zone_arg.len() <= ZONES_ARG_MAX_CHARS,
            "len {}",
            zone_arg.len()
        );
    }

    #[test]
    fn long_zones_go_through_the_config_file() {
        let mut s = settings();
        s.zones = (0..500u64)
            .map(|i| Zone {
                start: i * 3,
                end: i * 3 + 2,
                quality: 30.0 + (i % 8) as f64 * 0.25,
            })
            .collect();
        assert!(zones_need_config_file(&s.zones));
        let args = build_encode_args_with_zones_cfg(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
            Some(std::path::Path::new("out.essencoder-zones.cfg")),
        );
        let joined = args.join(" ");
        assert!(joined.contains("-c out.essencoder-zones.cfg"), "{joined}");
        assert!(!joined.contains("--zones"), "{joined}");
        // The file carries the config token ("Zones", no dashes - the
        // encoder rejects "--zones" there) and the exact CLI value.
        let text = zones_config_text(&s.zones).unwrap();
        assert!(text.starts_with("Zones 0,2,30;"), "{}", &text[..20]);
        assert!(text.ends_with('\n'));
        assert_eq!(
            text.trim_end().strip_prefix("Zones ").unwrap(),
            zones_to_arg(&s.zones).unwrap()
        );
        // Short lists never take the file, even if a path is offered:
        // no file was written in that case, so -c must not appear.
        s.zones = vec![Zone {
            start: 0,
            end: 5,
            quality: 30.0,
        }];
        assert!(!zones_need_config_file(&s.zones));
        let args = build_encode_args_with_zones_cfg(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
            Some(std::path::Path::new("unused.cfg")),
        );
        assert!(args.join(" ").contains("--zones 0,5,30"));
        assert!(zones_config_text(&[]).is_none());
    }

    #[test]
    fn manual_and_photon_grain_lines() {
        let mut s = settings();
        s.grain.mode = GrainMode::Manual;
        s.grain.manual_level = 12;
        s.grain.adaptive = true;
        let joined = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains("--film-grain 12"), "{joined}");
        assert!(joined.contains("--adaptive-film-grain 1"), "{joined}");
        assert!(!joined.contains("--fgs-multiplier"), "{joined}");

        let mut s2 = settings();
        s2.grain.mode = GrainMode::Photon;
        s2.grain.photon_iso = 3200;
        s2.grain.photon_chroma = true;
        let joined2 = build_encode_args(
            &s2,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined2.contains("--photon-noise 3200"), "{joined2}");
        assert!(joined2.contains("--photon-noise-chroma 1"), "{joined2}");
        assert!(!joined2.contains("--film-grain"), "{joined2}");
    }

    #[test]
    fn fgs_seed_accepts_minus_one_and_clamps_others() {
        // -1 is the encoder's anti-repetition sequence; other values are
        // forced into the documented 1-65535 range.
        let mut s = settings();
        s.grain.mode = GrainMode::Auto;
        s.grain.fgs_seed = Some(-1);
        let anti = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(anti.contains("--fgs-seed -1"), "{anti}");

        s.grain.fgs_seed = Some(0);
        let lo = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(lo.contains("--fgs-seed 1"), "{lo}");

        s.grain.fgs_seed = Some(99_999);
        let hi = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(hi.contains("--fgs-seed 65535"), "{hi}");
    }

    #[test]
    fn crop_flag_only_for_direct_input() {
        // Direct file input with a crop: the encoder's own --crop.
        let joined = build_encode_args(
            &settings(),
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            Some("1920:800:0:140"),
        )
        .join(" ");
        assert!(joined.contains("--crop 1920:800:0:140"), "{joined}");
        // Without a crop value nothing is emitted (piped path crops in the .vpy).
        let joined = build_encode_args(
            &settings(),
            std::path::Path::new("-"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(!joined.contains("--crop"), "{joined}");
    }

    #[test]
    fn test_sample_adds_skip_and_frames() {
        let sample = SampleRange {
            start_seconds: 12.0,
            duration_seconds: 10.0,
            fps: 23.976,
        };
        let joined = build_encode_args(
            &settings(),
            std::path::Path::new("in.mkv"),
            std::path::Path::new("test.webm"),
            Some(sample),
            None,
            None,
            None,
            None,
        )
        .join(" ");
        // 12 * 23.976 = 287.7 -> 288 ; 10 * 23.976 = 239.76 -> 240
        assert!(joined.contains("--skip 288"), "{joined}");
        assert!(joined.contains("--frames 240"), "{joined}");
    }

    #[test]
    fn color_meta_maps_hdr_probe() {
        // ffprobe names of Sample.mkv (DV P7.6 / HDR10 base layer).
        let info = crate::probe::VideoInfo {
            color_primaries: Some("bt2020".into()),
            color_transfer: Some("smpte2084".into()),
            color_matrix: Some("bt2020nc".into()),
            color_range: Some("tv".into()),
            ..Default::default()
        };
        let meta = color_meta(&info);
        assert_eq!(
            meta.build_args(),
            vec![
                "--color-primaries",
                "9",
                "--transfer-characteristics",
                "16",
                "--matrix-coefficients",
                "9",
                "--color-range",
                "0"
            ]
        );
    }

    #[test]
    fn hdr_flags_match_full_help_format() {
        let meta = HdrMeta {
            mastering: Some(crate::probe::MasteringDisplay {
                r_x: 35400,
                r_y: 14600,
                g_x: 8500,
                g_y: 39850,
                b_x: 6550,
                b_y: 2300,
                wp_x: 15635,
                wp_y: 16450,
                min_luminance: 1,
                max_luminance: 10000000,
            }),
            max_cll: 600,
            max_fall: 180,
        };
        let args = meta.build_args();
        assert_eq!(args[0], "--mastering-display");
        // Float format verified against the bundled v4.3.1-fast: the codes
        // (0.00002 / 0.0001 units) become 0..1 coords and cd/m2, and the
        // SPS then carries the exact source values (trace_headers check).
        assert_eq!(
            args[1],
            "G(0.17,0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(1000,0.0001)"
        );
        assert_eq!(args[2], "--content-light");
        assert_eq!(args[3], "600,180");
        assert!(HdrMeta::default().is_empty());
    }

    #[test]
    fn hdr_meta_empty_for_sdr() {
        let mut info = crate::probe::VideoInfo::default();
        assert!(hdr_meta(&info).is_empty());
        info.hdr.hdr10 = true;
        info.hdr.max_cll = 1000;
        let meta = hdr_meta(&info);
        assert!(!meta.is_empty());
        assert_eq!(meta.max_cll, 1000);
    }

    #[test]
    fn color_meta_sdr_and_unknown() {
        let info = crate::probe::VideoInfo {
            color_primaries: Some("bt709".into()),
            color_transfer: Some("bt709".into()),
            color_matrix: Some("bt709".into()),
            color_range: None,
            ..Default::default()
        };
        let meta = color_meta(&info);
        assert_eq!(meta.primaries, Some(1));
        assert_eq!(meta.transfer, Some(1));
        assert_eq!(meta.matrix, Some(1));
        assert_eq!(meta.range, None);

        let empty = color_meta(&crate::probe::VideoInfo::default());
        assert!(empty.is_empty());
        assert!(empty.build_args().is_empty());
    }

    #[test]
    fn color_flags_reach_the_command_line() {
        let meta = ColorMeta {
            primaries: Some(9),
            transfer: Some(16),
            matrix: Some(9),
            range: Some(0),
        };
        let joined = build_encode_args(
            &settings(),
            std::path::Path::new("-"),
            std::path::Path::new("out.webm"),
            None,
            Some(&meta),
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains("--color-primaries 9"), "{joined}");
        assert!(joined.contains("--transfer-characteristics 16"), "{joined}");
        assert!(joined.contains("--matrix-coefficients 9"), "{joined}");
        assert!(joined.contains("--color-range 0"), "{joined}");
    }

    #[test]
    fn dynamic_hdr_plan_selects_the_layers() {
        use crate::probe::HdrInfo;
        let dv7 = HdrInfo {
            dovi_profile: Some(7),
            ..Default::default()
        };
        // DV P8 hybrid: RPU *and* HDR10+ are extracted (encoder takes both flags).
        let dv8 = HdrInfo {
            dovi_profile: Some(8),
            hdr10_plus: true,
            ..Default::default()
        };
        let plus = HdrInfo {
            hdr10_plus: true,
            ..Default::default()
        };
        let rpu_only = HdrInfo {
            dovi_rpu_present: true,
            ..Default::default()
        };
        assert_eq!(
            dynamic_hdr_plan(&dv7, false),
            DynamicHdrPlan {
                extract_rpu: true,
                extract_hdr10plus: false
            }
        );
        assert!(dynamic_hdr_plan(&dv7, true).is_none()); // test encode: --skip misaligns the lists
        assert_eq!(
            dynamic_hdr_plan(&dv8, false),
            DynamicHdrPlan {
                extract_rpu: true,
                extract_hdr10plus: true
            }
        );
        assert_eq!(
            dynamic_hdr_plan(&plus, false),
            DynamicHdrPlan {
                extract_rpu: false,
                extract_hdr10plus: true
            }
        );
        assert!(dynamic_hdr_plan(&rpu_only, false).extract_rpu);
        assert!(dynamic_hdr_plan(&HdrInfo::default(), false).is_none());
        // Profile 5: the RPU extracts and re-embeds untouched (the player
        // does the color conversion from it - the StaxRip route, proven
        // 2026-12-12 with mkvmerge writing the container's DV record).
        let dv5 = HdrInfo {
            dovi_profile: Some(5),
            ..Default::default()
        };
        assert!(dynamic_hdr_plan(&dv5, false).extract_rpu);
        // A hybrid carries HDR10+ on top: both layers extract.
        let dv5_plus = HdrInfo {
            dovi_profile: Some(5),
            hdr10_plus: true,
            ..Default::default()
        };
        assert_eq!(
            dynamic_hdr_plan(&dv5_plus, false),
            DynamicHdrPlan {
                extract_rpu: true,
                extract_hdr10plus: true
            }
        );
    }

    #[test]
    fn p5_stamp_pins_bt2020_pq_full_range_and_no_matrix() {
        // Exactly StaxRip's working P5 flags; a matrix flag (bt2020nc)
        // would mis-derive RGB from the ICtCp pixels, so it must stay None.
        let m = p5_color_stamp();
        assert_eq!(m.primaries, Some(9));
        assert_eq!(m.transfer, Some(16));
        assert_eq!(m.matrix, None);
        assert_eq!(m.range, Some(1));
        assert_eq!(
            m.build_args().join(" "),
            "--color-primaries 9 --transfer-characteristics 16 --color-range 1"
        );
    }

    #[test]
    fn mkvmerge_dvconfig_takes_only_the_video_track() {
        let args = mkvmerge_dvconfig_args(
            std::path::Path::new("C:\\v\\out.essencodertmp.webm"),
            std::path::Path::new("C:\\v\\out.essencodertmp.dvconfig.mkv"),
        );
        assert_eq!(args[0], "-o");
        assert_eq!(args[1], "C:\\v\\out.essencodertmp.dvconfig.mkv");
        for flag in [
            "--no-audio",
            "--no-subtitles",
            "--no-chapters",
            "--no-attachments",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} missing");
        }
        assert_eq!(
            args.last().unwrap(),
            "C:\\v\\out.essencodertmp.webm",
            "the video file must be last (mkvmerge input position)"
        );
    }

    #[test]
    fn annexb_detour_only_for_hevc_in_mp4_style_containers() {
        // The real Avengers case: hevc inside the mov family.
        assert!(hevc_needs_annexb_detour("mov,mp4,m4a,3gp,3g2,mj2", "hevc"));
        assert!(hevc_needs_annexb_detour("mp4", "hevc"));
        assert!(hevc_needs_annexb_detour("mpegts", "hevc"));
        // Matroska (Ghostbusters) and raw bitstreams read directly.
        assert!(!hevc_needs_annexb_detour("matroska,webm", "hevc"));
        assert!(!hevc_needs_annexb_detour("hevc", "hevc"));
        // Never for another codec (an AV1 mp4 would break the bsf anyway).
        assert!(!hevc_needs_annexb_detour("mov,mp4,m4a,3gp,3g2,mj2", "av1"));
        let args = ffmpeg_hevc_annexb_args(
            std::path::Path::new("C:\\v\\movie.mp4"),
            std::path::Path::new("C:\\v\\out.hevc"),
        );
        let joined = args.join(" ");
        assert!(
            joined.contains("-bsf:v hevc_mp4toannexb -f hevc"),
            "{joined}"
        );
        assert!(joined.contains("-map 0:v:0 -c copy"), "{joined}");
    }

    #[test]
    fn profile_is_parsed_from_dovi_tool_info_json() {
        // Shape of `dovi_tool info -f 0` (dovi_tool 2.3.4, real P5 source).
        assert_eq!(
            parse_dovi_profile_info("{\n  \"dovi_profile\": 5,\n"),
            Some(5)
        );
        assert_eq!(parse_dovi_profile_info("\"dovi_profile\":8 }"), Some(8));
        assert_eq!(parse_dovi_profile_info("no json here"), None);
        assert_eq!(parse_dovi_profile_info("\"dovi_profile\": ,"), None);
    }

    #[test]
    fn p81_conversion_forces_bt2020_pq_but_keeps_the_range() {
        let m = dovi_p81_color_meta(Some(1));
        assert_eq!(
            m.build_args(),
            [
                "--color-primaries",
                "9",
                "--transfer-characteristics",
                "16",
                "--matrix-coefficients",
                "9",
                "--color-range",
                "1"
            ]
        );
        // Unknown source range: the encoder stays unspecified on that one.
        let no_range = dovi_p81_color_meta(None).build_args();
        assert!(
            !no_range.contains(&"--color-range".to_string()),
            "{no_range:?}"
        );
        // The editor config the mode 3 conversion writes.
        assert_eq!(dovi_p5_to_p81_edit_json(), "{\n    \"mode\": 3\n}");
    }

    #[test]
    fn dynamic_hdr_flags_reach_the_command_line() {
        let dyn_hdr = DynamicHdr {
            rpu: Some(std::path::PathBuf::from("out.dvtemp.rpu")),
            hdr10plus_json: None,
        };
        let joined = build_encode_args(
            &settings(),
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            Some(&dyn_hdr),
            None,
        )
        .join(" ");
        assert!(
            joined.contains("--dolby-vision-rpu out.dvtemp.rpu"),
            "{joined}"
        );
        assert!(!joined.contains("--hdr10plus-json"), "{joined}");
        assert!(DynamicHdr::default().is_empty());

        let ex = dovi_extract_args(
            std::path::Path::new("in.mkv"),
            std::path::Path::new("tmp.rpu"),
        );
        assert_eq!(ex, ["extract-rpu", "-i", "in.mkv", "-o", "tmp.rpu"]);
        let ex = hdr10plus_extract_args(
            std::path::Path::new("in.mkv"),
            std::path::Path::new("tmp.json"),
        );
        assert_eq!(ex, ["extract", "-i", "in.mkv", "-o", "tmp.json"]);
    }
}
