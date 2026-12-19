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
    /// The app's default: the trade-off the shipped settings were tuned with
    /// (`AppSettings` migrates a stored `Slow`, which was only the old
    /// default, once on the first load after the update).
    #[default]
    Slower,
    /// The encoder's own default when no `--speed` is given.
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

/// Output container. The encoder writes WebM natively; MKV is produced by
/// a second mkvmerge copy-mux of the WebM plus the source's audio/subtitle
/// tracks (no re-encode; the 0.5.0 mux migration - ffmpeg could not read
/// PGS/VobSub subtitle files, had no language table, and could not write
/// the Dolby Vision record). AV1 is valid in both containers. MKV is the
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
    /// Table (Auto) mode: run the pre-analysis (scene cuts + grain table)
    /// concurrently with the whole Auto-Boost analysis - fast pass and
    /// scoring - instead of after it, with its own progress bar (opt-in;
    /// needs Auto-Boost on, otherwise it stays sequential).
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
    /// Whether the Table mode pre-analysis (`SvtFgEssential`, plus
    /// `SvtScdEssential` for the scene cuts) must actually run.
    ///
    /// Auto strength earns its keep only when a **denoiser** is in the
    /// pipeline: the tool measures grain on the frames BEFORE FFT3D (a
    /// denoised frame has none left), so with no denoiser it measures
    /// exactly what the encoder's own `--film-grain -1` analysis sees - and
    /// an encode that keeps the original grain does not want a table stacked
    /// on top of it ("could look ugly", `docs/film-grain-findings.md` item
    /// 4). Without FFT3D the encoder therefore analyses itself, like
    /// upstream Auto-Boost's `-fg`. Difference mode always needs the tool:
    /// it compares the grainy original with a denoised copy by construction.
    pub fn table_analysis_needed(&self, fft3d_enabled: bool) -> bool {
        self.mode == GrainMode::Table && (self.table_diff || fft3d_enabled)
    }

    /// True when the grain-table pre-analysis may overlap the Auto-Boost
    /// analysis (fast pass + scoring): the option is ticked, Auto-Boost is
    /// enabled, the analysis is really needed (see `table_analysis_needed`)
    /// and the strength is Auto (the Diff strength writes a multi-gigabyte
    /// denoised copy and saturates the GPU - it always stays sequential).
    /// Single source of truth: the UI must not re-derive it.
    pub fn overlap_scoring_active(&self, boost_enabled: bool, fft3d_enabled: bool) -> bool {
        self.overlap_scoring
            && boost_enabled
            && self.table_analysis_needed(fft3d_enabled)
            && !self.table_diff
    }

    /// `--film-grain -1` with the optional multiplier / seed: the Auto mode
    /// itself, and Table/Auto with no denoiser. `seed` None = the encoder's
    /// own per-frame default.
    fn auto_fgs_args(&self, seed: Option<i32>) -> Vec<String> {
        let mut args = vec!["--film-grain".to_string(), "-1".to_string()];
        if (self.fgs_multiplier - 1.0).abs() > f64::EPSILON {
            // The encoder takes a plain double in 0..=2, and the Grain page
            // slider steps by 0.05 - so send the value as it is (the same
            // number `fg_auto_args` gives SvtFgEssential: one slider, one
            // amplitude, whether the encoder or the tool analyses).
            let m = self.fgs_multiplier.clamp(0.0, 2.0);
            args.extend(["--fgs-multiplier".to_string(), format!("{m}")]);
        }
        if let Some(seed) = seed {
            // Encoder accepts 1-65535, or -1 for its anti-repetition
            // seed sequence; anything else is clamped into the valid range.
            let seed = if seed == -1 {
                -1
            } else {
                seed.clamp(1, 65_535)
            };
            args.extend(["--fgs-seed".to_string(), seed.to_string()]);
        }
        args
    }

    /// Flags for the selected mode, per the verified `--full-help` text.
    /// `fft3d_enabled` is whether the encode pipeline denoises: it decides
    /// what Table/Auto does (see `table_analysis_needed`).
    pub fn build_args(&self, fft3d_enabled: bool) -> Vec<String> {
        let mut args = Vec::new();
        match self.mode {
            GrainMode::Off => {}
            GrainMode::Auto => args.extend(self.auto_fgs_args(self.fgs_seed)),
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
            // Table mode: with a denoiser (or the Diff strength) the
            // pre-analysis pass produces the table at run time and the
            // worker appends `--fgs-table <path>` once it exists
            // (`crate::fgtable`) - nothing to emit statically. With no
            // denoiser the analysis is pointless (see
            // `table_analysis_needed`) and the encoder analyses the frames
            // it encodes, exactly like upstream Auto-Boost's `-fg`
            // (`--film-grain -1 --fgs-seed -1`).
            GrainMode::Table => {
                if !self.table_analysis_needed(fft3d_enabled) {
                    args.extend(self.auto_fgs_args(self.fgs_seed.or(Some(-1))));
                }
            }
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

/// Which of the source's subtitle tracks land in the MKV (the Subtitles
/// page). The same three choices as [`AudioMode`], and they only apply to
/// the source: the page's external files ride along in every mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubMode {
    /// Every source subtitle is copied - the default, and exactly what the
    /// app did before the Subtitles page existed (old jobs and profiles
    /// without a `subs` field load as this).
    #[default]
    All,
    /// No subtitle from the source (external files, if any, still land in
    /// the MKV - tick this and add none for a subtitle-free file).
    None,
    /// Only the ticked tracks, in container order, each with an optional
    /// delay.
    Select,
}

/// One chosen source subtitle track: the ffprobe stream index of the
/// source (the number the Video page lists) plus a delay in milliseconds -
/// positive = the subtitle appears later than the picture (measured with
/// the bundled mkvmerge v104: `--sync` lands verbatim in the track's
/// start_time).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubTrack {
    pub stream_index: u32,
    pub delay_ms: i32,
}

/// One external subtitle file added on the Subtitles page: anything
/// mkvmerge reads as a subtitle (`.srt`, `.ass`/`.ssa`, VobSub `.idx`/`.sub`,
/// Blu-ray `.sup`, WebVTT `.vtt`, ...) - it converts text formats itself,
/// no ffmpeg step anywhere. A delay shifts it exactly like a source track.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubFile {
    pub path: std::path::PathBuf,
    pub delay_ms: i32,
}

/// The Subtitles page choices, carried by profiles and queue jobs like
/// every other setting.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubSettings {
    pub mode: SubMode,
    /// Only meaningful in `Select` mode.
    pub tracks: Vec<SubTrack>,
    /// Files added beside the source's own subtitles, in list order (the
    /// order they land in the MKV after the source tracks).
    pub external: Vec<SubFile>,
}

impl SubSettings {
    /// Keep only the selections the source actually has subtitle tracks
    /// for (the same rule as [`AudioSettings::prune_to`]).
    pub fn prune_to(&mut self, stream_indexes: impl Fn(u32) -> bool) {
        self.tracks.retain(|t| stream_indexes(t.stream_index));
    }
}

/// Which output track a Muxing page choice applies to. Source tracks are
/// named by their ffprobe stream index (the number the Video page
/// lists), external subtitle files by path (the Subtitles page dedups
/// them, so the path is a stable key).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MuxTarget {
    /// The encoded video track (the output always has exactly one).
    Video,
    /// A track of the source file. An Opus replacement track keeps the
    /// key of the source track it replaces, so its flags are set once.
    Source(u32),
    /// An external subtitle file from the Subtitles page.
    External(std::path::PathBuf),
}

/// What the Muxing page can change about one output track. `None` means
/// "leave it to mkvmerge": copied tracks keep the source's own flag,
/// name or language; an empty string counts as `None` too (a TextEdit
/// the user cleared again).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuxOverride {
    pub target: MuxTarget,
    /// `--track-name`: the title a player shows for the track.
    pub name: Option<String>,
    /// `--language`: an ISO 639 code (from the generated language list,
    /// free text allowed - mkvmerge validates it and refuses a bad one
    /// loudly before the mux).
    pub language: Option<String>,
    /// `--default-track-flag`: should a player pick this track by default.
    pub default_flag: Option<bool>,
    /// `--forced-display-flag`: subtitle shown even with subtitles off
    /// (players ignore it on audio).
    pub forced_flag: Option<bool>,
}

impl MuxOverride {
    fn is_empty(&self) -> bool {
        let clean = |s: &Option<String>| s.as_deref().unwrap_or("").is_empty();
        clean(&self.name)
            && clean(&self.language)
            && self.default_flag.is_none()
            && self.forced_flag.is_none()
    }
}

/// The Muxing page choices, carried by profiles and queue jobs like
/// every other setting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MuxSettings {
    /// The movie's chapters travel into the output (off passes
    /// `--no-chapters` on the source file).
    #[serde(default = "default_true")]
    pub keep_chapters: bool,
    /// Desired output order: the listed tracks come first, in this
    /// order; everything else keeps its default place (video, then
    /// audio, then subtitles). Stale entries of another movie are
    /// ignored, never refused - the page rewrites the list on every move.
    pub order: Vec<MuxTarget>,
    /// Per-track name/language/Default/Forced, only the edited tracks.
    pub overrides: Vec<MuxOverride>,
}

impl Default for MuxSettings {
    fn default() -> Self {
        Self {
            keep_chapters: true,
            order: Vec::new(),
            overrides: Vec::new(),
        }
    }
}

impl MuxSettings {
    pub fn override_for(&self, target: &MuxTarget) -> Option<&MuxOverride> {
        self.overrides.iter().find(|o| &o.target == target)
    }

    /// The row's entry, created on the spot when a widget edits a track
    /// the first time.
    pub fn override_mut(&mut self, target: &MuxTarget) -> &mut MuxOverride {
        if let Some(i) = self.overrides.iter().position(|o| &o.target == target) {
            return &mut self.overrides[i];
        }
        self.overrides.push(MuxOverride {
            target: target.clone(),
            name: None,
            language: None,
            default_flag: None,
            forced_flag: None,
        });
        self.overrides.last_mut().unwrap()
    }

    /// Drop references to tracks this source does not have (the page
    /// could only ever name tracks it displayed), and entries that a
    /// half-edit left empty.
    pub fn prune_to(&mut self, source_has: impl Fn(&MuxTarget) -> bool) {
        self.order.retain(|t| source_has(t));
        self.overrides
            .retain(|o| !o.is_empty() && source_has(&o.target));
    }

    /// Everything at its default (nothing to show on a profile line).
    pub fn is_plain(&self) -> bool {
        self.keep_chapters && self.order.is_empty() && self.overrides.iter().all(|o| o.is_empty())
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
    /// One static gain, the film's own contrast preserved (the behavior of
    /// every EssenCoder release before this option).
    #[default]
    Original,
    /// After the gain, a gentle compressor: sustained loud passages come
    /// down a few dB, quiet ones do not move, transients keep their punch
    /// (30 ms attack). The threshold is linear 0.126, which is -18 dBFS
    /// (the bundled build takes a linear value here, NOT the `-18dB` text
    /// other ffmpeg docs show).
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

fn default_true() -> bool {
    true
}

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
    /// [`OpusDynamics`]). Applies only while `normalize` is on - the same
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
            dynamics: OpusDynamics::default(),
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

/// Everything the settings pages expose (AV1, Grain, Auto-Boost, filters,
/// Audio).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncodeSettings {
    pub speed: Speed,
    /// `--tune` optimization target (encoder default: PSNR).
    pub tune: Tune,
    /// Final output container (WebM natively, MKV via the mkvmerge mux).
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
    /// Source subtitles kept by the MKV mux and external subtitle files
    /// (Subtitles page); ignored for WebM like the audio.
    pub subs: SubSettings,
    /// Output assembly choices (Muxing page): chapters, track order,
    /// per-track name/language/Default/Forced.
    pub mux: MuxSettings,
    /// Extra encoder options typed by the user on the AV1 page. They are
    /// appended last: measured with the bundled v4.3.1-fast, when an option
    /// appears twice the encoder keeps the *last* value (`--crf 20 --crf 45`
    /// encodes at 45), so a custom flag overrides whatever the app set.
    /// Quoted parts stay in one piece: `--film-grain "3 - 5"`.
    pub custom_args: String,
}

/// The shipped defaults, written out field by field on purpose: a derived
/// `Default` gave `crf: 0.0` (a real `--crf 0` on a fresh install, and a
/// stored `"crf": 0.0` in `data/settings.json` - measured 2026-12-15), and a
/// future field must not be able to arrive at zero silently.
impl Default for EncodeSettings {
    fn default() -> Self {
        Self {
            // The app's own choice, not the encoder's: "slower" is what the
            // shipped quality/size trade-off was tuned with here (the encoder
            // would run "slow" if `--speed` were absent).
            speed: Speed::Slower,
            tune: Tune::default(),
            container: Container::default(),
            rate_control: RateControl::default(),
            crf: default_crf(),
            target_bitrate: 0,
            max_bitrate: None,
            two_pass: false,
            zones: Vec::new(),
            grain: GrainSettings::default(),
            filters: FilterSettings::default(),
            boost: crate::boost::AutoBoostSettings::default(),
            audio: AudioSettings::default(),
            subs: SubSettings::default(),
            mux: MuxSettings::default(),
            custom_args: String::new(),
        }
    }
}

/// The CRF a fresh install starts at (see `EncodeSettings::default`).
pub(crate) fn default_crf() -> f64 {
    28.0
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
#[allow(dead_code)] // no caller until the remap ships (unit-tested meanwhile)
pub(crate) fn dovi_p5_to_p81_edit_json() -> String {
    "{\n    \"mode\": 3\n}".to_string()
}

/// The color flags a profile 5 → 8.1 conversion would force on the
/// output (BT.2020 primaries, PQ transfer, bt2020nc matrix, source's
/// range). Only correct together with pixel-remapped P5 input - see
/// [`dovi_p5_to_p81_edit_json`] for why the pipeline does not use it.
#[allow(dead_code)] // no caller until the remap ships (unit-tested meanwhile)
pub(crate) fn dovi_p81_color_meta(range: Option<u8>) -> ColorMeta {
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

/// Rewrite a fast (analysis) pass argument list to the encoder's numeric
/// `--preset` instead of the Essential `--speed` word: upstream
/// Auto-Boost-Essential v2.1 runs its fast pass at `--preset 10`, and the
/// fork documents `--speed` as *overriding the preset*, so sending both
/// would ignore the preset. Only the first `--speed <word>` pair - the
/// builder's own - is replaced; a `--speed`/`--preset` the user put in the
/// custom args sits later in the list and keeps its usual last-wins
/// priority at the encoder.
pub fn use_fast_pass_preset(args: &[String], preset: u8) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 1);
    let mut it = args.iter();
    let mut replaced = false;
    while let Some(arg) = it.next() {
        if !replaced && arg == "--speed" && it.next().is_some() {
            out.push("--preset".to_string());
            out.push(preset.to_string());
            replaced = true;
            continue;
        }
        out.push(arg.clone());
    }
    if !replaced {
        out.push("--preset".to_string());
        out.push(preset.to_string());
    }
    out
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
    args.extend(settings.grain.build_args(settings.filters.denoise.enabled));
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

/// One finished `.opus` file replacing a chosen source track at mux time.
/// An Opus file carries no language or title of its own, so the source
/// track's identity is carried here and written back onto its mount with
/// `--language` / `--track-name` (mkvmerge mux, phase 0 measured 2026-12-15:
/// mkvmerge computes the per-track statistics tags - BPS and friends -
/// itself, so no ffprobe pass over the file is needed anymore).
#[derive(Debug, Clone, Copy)]
pub struct OpusMount<'a> {
    /// The SOURCE ffprobe stream index this file replaces.
    pub stream_index: u32,
    pub path: &'a std::path::Path,
    /// ISO language tag from the source track ("fre", "eng"...).
    pub language: Option<&'a str>,
    /// Track title from the source.
    pub title: Option<&'a str>,
}

/// One track mkvmerge sees in a file it is about to multiplex, parsed
/// from `mkvmerge --ui-language en --identify -J` (measured with the
/// bundled v104). Language / default / forced / name live in each
/// track's `properties`; Matroska cover art is reported as an
/// **attachment**, never as a track - so the audio (and subtitle)
/// tracks pair 1:1, in container order, with the probe's ffprobe list
/// on every file tested (the rip with three `attached_pic` streams is
/// exactly where an index-by-position shortcut would have broken).
#[derive(Debug, Clone, PartialEq)]
pub struct MkvTrack {
    /// mkvmerge's track ID within its file (the `<FileID>:<TID>` part).
    pub tid: u32,
    /// `"video"` / `"audio"` / `"subtitles"` / `"buttons"`.
    pub kind: String,
    /// mkvmerge's codec label ("TrueHD", "HDMV PGS"...).
    pub codec: String,
    /// ISO 639-2/3 tag ("eng"), `None` when the track declares nothing.
    pub language: Option<String>,
    pub default_track: bool,
    pub forced_track: bool,
    /// Track name ("Dolby TrueHD 5.1"), `None` when empty.
    pub name: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawIdentFile {
    #[serde(default)]
    tracks: Vec<RawIdentTrack>,
}

#[derive(serde::Deserialize)]
struct RawIdentTrack {
    #[serde(default)]
    id: u32,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    properties: RawIdentProps,
}

#[derive(serde::Deserialize, Default)]
struct RawIdentProps {
    #[serde(default)]
    language: Option<String>,
    #[serde(rename = "default_track", default)]
    default_track: bool,
    #[serde(rename = "forced_track", default)]
    forced_track: bool,
    #[serde(rename = "track_name", default)]
    track_name: Option<String>,
}

/// Parses the `--identify -J` JSON of one input file into its tracks.
/// Unreadable JSON yields an empty list - the caller must treat that as
/// "mkvmerge cannot see this file" and fail the mux loudly, never mux a
/// guessed track set.
pub fn identify_tracks(json: &str) -> Vec<MkvTrack> {
    let parsed: RawIdentFile = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    parsed
        .tracks
        .into_iter()
        .map(|t| MkvTrack {
            tid: t.id,
            kind: t.kind,
            codec: t.codec,
            language: t.properties.language.filter(|l| !l.is_empty()),
            default_track: t.properties.default_track,
            forced_track: t.properties.forced_track,
            name: t.properties.track_name.filter(|n| !n.is_empty()),
        })
        .collect()
}

/// mkvtoolnix's own tag XML flavor - measured with the bundled v104:
/// the plain Matroska-spec names (`<Target>`, `<SimpleTag>`, and any
/// `xmlns` attribute) are **rejected**, it wants `<Tag>` elements with
/// `<Simple>` children holding `<Name>`/`<String>`. One ENCODER tag:
/// `-T` drops the encoder's whole tag block (including the private
/// ENCODER_SETTINGS command line, the item 32 privacy fix), and this
/// writes the version-only line back.
pub fn mkvmerge_encoder_tag_xml(encoder: &str) -> String {
    let esc = encoder
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Tags>\n  <Tag>\n    <Simple>\n      <Name>ENCODER</Name>\n      <String>{esc}</String>\n    </Simple>\n  </Tag>\n</Tags>\n"
    )
}

/// Builds the `mkvmerge` call that writes the final MKV (the 0.5.0 mux
/// migration): file 0 is the freshly encoded video, file 1 the source
/// with the kept audio/subtitles, then one input per finished Opus
/// track. Facts measured with the bundled mkvmerge v104 (phase 0):
///
/// - `mov_text` (the MP4 subtitle whose refusal cost a 6 h encode its
///   mux, item 26) is read and written as text subtitles **natively** -
///   no ffmpeg pre-conversion anywhere;
/// - the **Dolby Vision configuration record** mkvmerge synthesizes
///   from the encoder's RPU survives a multi-input call (the separate
///   DV remux step of item 31 folds into this one invocation);
/// - `-T --no-global-tags` strips `ENCODER_SETTINGS` (privacy, item
///   32), and the version-only ENCODER tag comes back through
///   `tags_xml` ([`mkvmerge_encoder_tag_xml`]);
/// - mkvmerge computes the per-track statistics tags (BPS, DURATION,
///   NUMBER_OF_FRAMES, NUMBER_OF_BYTES) itself - MediaInfo shows every
///   track's bitrate, so the ffprobe OpusStats pass of item 44 is gone.
///
/// What kind of track a [`MuxOut`] entry is (drives the Muxing page's
/// rows and the per-file split of `--audio-tracks`/`--subtitle-tracks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxKind {
    Video,
    Audio,
    Subtitle,
}

/// One track as it really lands in the output. `reference` is the
/// mkvmerge `FileID:TID` (0 = the encoded video, 1 = the source, 2.. =
/// the Opus and external-subtitle mounts); `target` names the track for
/// the Muxing page's per-track choices - `None` only when the probe
/// failed during an `All`-mode copy, where a track is still copied but
/// no choice can reference it.
#[derive(Debug, Clone, PartialEq)]
pub struct MuxOut {
    pub target: Option<MuxTarget>,
    pub kind: MuxKind,
    pub reference: String,
    pub delay_ms: i32,
}

/// The output track list - video, then audio in source order with the
/// Opus replacements in place, then the kept source subtitles, then the
/// external files in list order - computed once so the Muxing page and
/// the worker's mux can never disagree. `Err` names the first track that
/// cannot be mapped (the mux's refusal-over-guessing rule).
pub fn mux_plan(
    audio: &AudioSettings,
    subs: &SubSettings,
    probe_audio: &[crate::probe::Track],
    probe_subs: &[crate::probe::Track],
    mkv_audio_tids: &[u32],
    mkv_sub_tids: &[u32],
    opus: &[OpusMount<'_>],
) -> Result<Vec<MuxOut>, String> {
    let mut out = vec![MuxOut {
        target: Some(MuxTarget::Video),
        kind: MuxKind::Video,
        reference: "0:0".to_string(),
        delay_ms: 0,
    }];
    // Chosen tracks in container order (same rule the old ffmpeg mux used).
    let mut selected: Vec<&AudioTrack> = match audio.mode {
        AudioMode::Select => audio.tracks.iter().collect(),
        _ => Vec::new(),
    };
    selected.sort_by_key(|t| t.stream_index);
    // The Opus mounts and the external subtitle files are the inputs
    // after the source; their file ids are assigned in list order.
    let mut next_file = 2u32;
    match audio.mode {
        AudioMode::All => {
            // The positional pairing with the probe names each copied
            // track for the Muxing page; without a probe the track is
            // still copied, it simply cannot be referenced.
            for (i, tid) in mkv_audio_tids.iter().enumerate() {
                out.push(MuxOut {
                    target: probe_audio.get(i).map(|p| MuxTarget::Source(p.index)),
                    kind: MuxKind::Audio,
                    reference: format!("1:{tid}"),
                    delay_ms: 0,
                });
            }
        }
        AudioMode::None => {}
        AudioMode::Select => {
            // The pairing is positional (both lists are container
            // order): if the two tools disagree on the track count,
            // every later position could be wrong - fail loudly.
            if probe_audio.len() != mkv_audio_tids.len() {
                return Err(format!(
                    "the probe sees {} audio track(s), mkvmerge sees {} - cannot map them safely",
                    probe_audio.len(),
                    mkv_audio_tids.len()
                ));
            }
            for t in &selected {
                match opus.iter().find(|m| m.stream_index == t.stream_index) {
                    Some(_) => {
                        let file = next_file;
                        next_file += 1;
                        out.push(MuxOut {
                            target: Some(MuxTarget::Source(t.stream_index)),
                            kind: MuxKind::Audio,
                            reference: format!("{file}:0"),
                            delay_ms: t.delay_ms,
                        });
                    }
                    None => {
                        let tid = probe_audio
                            .iter()
                            .position(|p| p.index == t.stream_index)
                            .and_then(|i| mkv_audio_tids.get(i))
                            .copied();
                        match tid {
                            Some(tid) => out.push(MuxOut {
                                target: Some(MuxTarget::Source(t.stream_index)),
                                kind: MuxKind::Audio,
                                reference: format!("1:{tid}"),
                                delay_ms: t.delay_ms,
                            }),
                            None => {
                                return Err(format!(
                                    "chosen audio track {} is not in the source",
                                    t.stream_index
                                ))
                            }
                        }
                    }
                }
            }
        }
    }
    // The subtitles follow the exact same rules (the Subtitles page).
    match subs.mode {
        SubMode::All => {
            for (i, tid) in mkv_sub_tids.iter().enumerate() {
                out.push(MuxOut {
                    target: probe_subs.get(i).map(|p| MuxTarget::Source(p.index)),
                    kind: MuxKind::Subtitle,
                    reference: format!("1:{tid}"),
                    delay_ms: 0,
                });
            }
        }
        SubMode::None => {}
        SubMode::Select => {
            let mut sel: Vec<&SubTrack> = subs.tracks.iter().collect();
            sel.sort_by_key(|t| t.stream_index);
            // The same positional pairing as the audio: ffprobe index ->
            // mkvmerge TID, refusal over guessing.
            if probe_subs.len() != mkv_sub_tids.len() {
                return Err(format!(
                    "the probe sees {} subtitle track(s), mkvmerge sees {} - cannot map them safely",
                    probe_subs.len(),
                    mkv_sub_tids.len()
                ));
            }
            for t in &sel {
                let tid = probe_subs
                    .iter()
                    .position(|p| p.index == t.stream_index)
                    .and_then(|i| mkv_sub_tids.get(i))
                    .copied();
                match tid {
                    Some(tid) => out.push(MuxOut {
                        target: Some(MuxTarget::Source(t.stream_index)),
                        kind: MuxKind::Subtitle,
                        reference: format!("1:{tid}"),
                        delay_ms: t.delay_ms,
                    }),
                    None => {
                        return Err(format!(
                            "chosen subtitle track {} is not in the source",
                            t.stream_index
                        ))
                    }
                }
            }
        }
    }
    for f in &subs.external {
        let file = next_file;
        next_file += 1;
        out.push(MuxOut {
            target: Some(MuxTarget::External(f.path.clone())),
            kind: MuxKind::Subtitle,
            reference: format!("{file}:0"),
            delay_ms: f.delay_ms,
        });
    }
    Ok(out)
}

/// The plan in the real output order: the `order` entries first (only
/// the ones actually present, each at most once), everything else after
/// them in the plan's own order. Stale targets of another movie simply
/// drop out - the page rewrites the whole list on every move.
pub fn order_mux_out<'a>(plan: &'a [MuxOut], order: &[MuxTarget]) -> Vec<&'a MuxOut> {
    let mut taken = vec![false; plan.len()];
    let mut out: Vec<&MuxOut> = Vec::with_capacity(plan.len());
    for want in order {
        if let Some(i) = plan
            .iter()
            .enumerate()
            .find(|(i, e)| !taken[*i] && e.target.as_ref() == Some(want))
            .map(|(i, _)| i)
        {
            taken[i] = true;
            out.push(&plan[i]);
        }
    }
    for (i, e) in plan.iter().enumerate() {
        if !taken[i] {
            out.push(e);
        }
    }
    out
}

/// The source-file TIDs of the plan's entries of one kind (the
/// `--audio-tracks` / `--subtitle-tracks` lists).
fn source_tids(plan: &[MuxOut], kind: MuxKind) -> Vec<u32> {
    plan.iter()
        .filter(|e| e.kind == kind)
        .filter_map(|e| e.reference.strip_prefix("1:")?.parse().ok())
        .collect()
}

/// The Default/Forced checkboxes of one Muxing row (mkvmerge takes an
/// explicit 1/0; absent choices write nothing, and mkvmerge keeps the
/// source's own value for copied tracks).
fn default_forced_args(ov: Option<&MuxOverride>, tid: &str) -> Vec<String> {
    let Some(ov) = ov else {
        return Vec::new();
    };
    let mut a = Vec::new();
    if let Some(d) = ov.default_flag {
        a.extend([
            "--default-track-flag".to_string(),
            format!("{tid}:{}", d as u8),
        ]);
    }
    if let Some(f) = ov.forced_flag {
        a.extend([
            "--forced-display-flag".to_string(),
            format!("{tid}:{}", f as u8),
        ]);
    }
    a
}

/// All four track options of one Muxing row, scoped to the input file
/// they are written before. Empty strings count as "leave it".
fn track_flag_args(ov: Option<&MuxOverride>, tid: &str) -> Vec<String> {
    let Some(ov) = ov else {
        return Vec::new();
    };
    let mut a = default_forced_args(Some(ov), tid);
    if let Some(n) = ov.name.as_deref().filter(|s| !s.is_empty()) {
        a.extend(["--track-name".to_string(), format!("{tid}:{n}")]);
    }
    if let Some(l) = ov.language.as_deref().filter(|s| !s.is_empty()) {
        a.extend(["--language".to_string(), format!("{tid}:{l}")]);
    }
    a
}

/// The source never contributes a video track (`-D`; its cover art
/// stays as attachments and lands in the output like StaxRip's does).
/// `AudioMode::All` copies all its audio (the mkvmerge default),
/// `None` passes `-A`, and `Select` lists the chosen tracks' TIDs:
/// mapped from the ffprobe stream index by pairing the probe's audio
/// list with `mkv_audio_tids`, both in container order - a position
/// mismatch is refused, never guessed. The subtitles follow the exact
/// same rule (`SubSettings`, the Subtitles page; `-S` /
/// `--subtitle-tracks`); `external` files are added as their own inputs
/// after the Opus mounts, in list order. A per-track delay is
/// `--sync <TID>:<ms>` (positive = plays later, measured to land
/// verbatim in the track's timestamps). Everything the Muxing page
/// offers comes from `mux`: `keep_chapters` false passes
/// `--no-chapters`, `order` drives `--track-order` (default video →
/// audio → subtitles, so a replaced Opus track keeps its slot), and
/// `overrides` write `--default-track-flag`, `--forced-display-flag`,
/// `--track-name` and `--language` per track. `Err` names the first
/// unselectable track - a wrong choice beats a silent one, and the
/// worker's video-only fallback (item 28) keeps the encode.
#[allow(clippy::too_many_arguments)] // one parameter per mux input kind (audio, subs, Opus, tags)
pub fn mkvmerge_mux_args(
    video: &std::path::Path,
    source: &std::path::Path,
    output: &std::path::Path,
    audio: &AudioSettings,
    subs: &SubSettings,
    probe_audio: &[crate::probe::Track],
    probe_subs: &[crate::probe::Track],
    mkv_audio_tids: &[u32],
    mkv_sub_tids: &[u32],
    opus: &[OpusMount<'_>],
    tags_xml: Option<&std::path::Path>,
    mux: &MuxSettings,
) -> Result<Vec<String>, String> {
    let plan = mux_plan(
        audio,
        subs,
        probe_audio,
        probe_subs,
        mkv_audio_tids,
        mkv_sub_tids,
        opus,
    )?;
    // Source TIDs still coming from the source file, derived from the
    // plan (Select listed only the ones that survived the pairing).
    let kept_source = source_tids(&plan, MuxKind::Audio);
    let kept_subs = source_tids(&plan, MuxKind::Subtitle);

    let mut args = vec![
        "--ui-language".to_string(),
        "en".to_string(),
        "-o".to_string(),
        output.display().to_string(),
    ];
    // File 0, the encoded video: `-T` drops its stream tags, which is
    // where the encoder's private command line lives (item 32); the
    // version-only ENCODER tag is written back from the XML. The
    // Muxing page's video row edits land here (TID 0 of this file).
    args.extend(["-T".to_string(), "--no-global-tags".to_string()]);
    if let Some(xml) = tags_xml {
        args.extend(["--tags".to_string(), format!("0:{}", xml.display())]);
    }
    args.extend(track_flag_args(mux.override_for(&MuxTarget::Video), "0"));
    args.push(video.display().to_string());

    // File 1, the source: no video track, no rip tags (mkvmerge writes
    // fresh statistics), chapters per the Muxing page.
    let mut src = vec![
        "-D".to_string(),
        "-T".to_string(),
        "--no-global-tags".to_string(),
    ];
    if !mux.keep_chapters {
        src.push("--no-chapters".to_string());
    }
    if audio.mode == AudioMode::None {
        src.push("-A".to_string());
    } else if audio.mode == AudioMode::Select {
        if kept_source.is_empty() {
            src.push("-A".to_string());
        } else {
            let list: Vec<String> = kept_source.iter().map(|t| t.to_string()).collect();
            src.extend(["--audio-tracks".to_string(), list.join(",")]);
        }
    }
    // The subtitles follow the same exclusion rule (the Subtitles page).
    match subs.mode {
        SubMode::None => src.push("-S".to_string()),
        SubMode::Select => {
            if kept_subs.is_empty() {
                src.push("-S".to_string());
            } else {
                let list: Vec<String> = kept_subs.iter().map(|t| t.to_string()).collect();
                src.extend(["--subtitle-tracks".to_string(), list.join(",")]);
            }
        }
        SubMode::All => {}
    }
    // Delays and Muxing flags of every track still coming from the
    // source (the Opus mounts' and external files' own options are
    // written at their inputs).
    for e in &plan {
        let Some(tid) = e.reference.strip_prefix("1:") else {
            continue;
        };
        if e.delay_ms != 0 {
            src.extend(["--sync".to_string(), format!("{tid}:{}", e.delay_ms)]);
        }
        if let Some(t) = &e.target {
            src.extend(track_flag_args(mux.override_for(t), tid));
        }
    }
    args.extend(src);
    args.push(source.display().to_string());

    // Files 2.., the finished Opus tracks: an .opus file carries no
    // language or title, so the source track's identity is written here
    // (its options are scoped to the mount that follows them) - a
    // Muxing page choice wins over that identity.
    for e in &plan {
        if e.kind != MuxKind::Audio || e.reference.starts_with("1:") {
            continue; // video and source audio were written above
        }
        let Some(MuxTarget::Source(idx)) = e.target.clone() else {
            continue;
        };
        let Some(m) = opus.iter().find(|om| om.stream_index == idx) else {
            continue;
        };
        let ov = mux.override_for(&MuxTarget::Source(idx));
        let language = ov
            .and_then(|o| o.language.as_deref())
            .filter(|s| !s.is_empty())
            .or(m.language);
        let title = ov
            .and_then(|o| o.name.as_deref())
            .filter(|s| !s.is_empty())
            .or(m.title);
        if let Some(lang) = language {
            args.extend(["--language".to_string(), format!("0:{lang}")]);
        }
        if let Some(title) = title {
            args.extend(["--track-name".to_string(), format!("0:{title}")]);
        }
        if e.delay_ms != 0 {
            args.extend(["--sync".to_string(), format!("0:{}", e.delay_ms)]);
        }
        // The language and the name were written above with the
        // fallbacks; here only the two flag checkboxes come along.
        args.extend(default_forced_args(ov, "0"));
        args.push(m.path.display().to_string());
    }

    // The external subtitle files after the Opus mounts: mkvmerge reads
    // every subtitle format itself (text formats are converted by
    // mkvtoolnix, `.sup`/VobSub pass as image subtitles) - no ffmpeg
    // anywhere. Options written before a path are scoped to that input.
    for e in &plan {
        if e.kind != MuxKind::Subtitle || e.reference.starts_with("1:") {
            continue; // source subtitles went with the source file
        }
        let Some(MuxTarget::External(path)) = &e.target else {
            continue;
        };
        let Some(f) = subs.external.iter().find(|f| &f.path == path) else {
            continue;
        };
        if e.delay_ms != 0 {
            args.extend(["--sync".to_string(), format!("0:{}", f.delay_ms)]);
        }
        args.extend(track_flag_args(
            e.target.as_ref().and_then(|t| mux.override_for(t)),
            "0",
        ));
        args.push(f.path.display().to_string());
    }

    // Output order: the video keeps its slot first (players and tools
    // assume it is there - the Muxing page's arrows only move audio and
    // subtitles), then the page's moves, then everything else in the
    // plan's default order.
    let mut order: Vec<String> = vec![plan[0].reference.clone()];
    order.extend(
        order_mux_out(&plan[1..], &mux.order)
            .into_iter()
            .map(|e| e.reference.clone()),
    );
    args.extend(["--track-order".to_string(), order.join(",")]);
    Ok(args)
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
/// counts) - mono 96, stereo 160, 5.1 and above 250 (the 250 the user
/// standardizes on for 5.1, scaled down where it would only bloat the
/// file). An unknown channel count assumes stereo: a smaller file beats
/// an over-sized guess.
pub(crate) fn opus_bitrate_kbps(s: &OpusSettings, channels: Option<u32>) -> u32 {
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
            subs: Default::default(),
            mux: Default::default(),
        }
    }

    #[test]
    fn shipped_defaults_are_slower_and_crf_28() {
        // A fresh install (no data/settings.json) starts here - and the old
        // derived default was crf 0.0, i.e. a real `--crf 0`.
        let d = EncodeSettings::default();
        assert_eq!(d.speed, Speed::Slower);
        assert_eq!(d.crf, 28.0);
        assert_eq!(d.container, Container::Mkv);
        assert_eq!(d.rate_control, RateControl::Crf);
        let joined = build_encode_args(
            &d,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.mkv"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains("--speed slower"), "{joined}");
        assert!(joined.contains("--crf 28"), "{joined}");
    }

    fn probe_track(index: u32, codec: &str) -> crate::probe::Track {
        crate::probe::Track {
            index,
            codec: codec.into(),
            ..Default::default()
        }
    }

    /// Probe audio at ffprobe indices 2, 3, 5 -> mkvmerge TIDs 1, 2, 4
    /// (the shift a rip with a cover-art attachment produces), and one
    /// subtitle (ffprobe 7 -> TID 6). mkvmerge's file id for the source
    /// is always 1.
    fn mux_fixture() -> (
        Vec<crate::probe::Track>,
        Vec<crate::probe::Track>,
        Vec<u32>,
        Vec<u32>,
    ) {
        (
            vec![
                probe_track(2, "eac3"),
                probe_track(3, "truehd"),
                probe_track(5, "dts"),
            ],
            vec![probe_track(7, "subrip")],
            vec![1, 2, 4],
            vec![6],
        )
    }

    #[test]
    fn mux_audio_modes_mkvmerge() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        // Default (All): mkvmerge copies every audio/subtitle of the
        // source by itself - only the exclusions and the order pin appear.
        let all = mkvmerge_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        // The source keeps no video (that is what we just encoded) and no
        // rip tags; chapters come along (the 0.5.0 decision).
        assert!(all.contains("-D -T --no-global-tags C:\\src.mkv"), "{all}");
        assert!(!all.contains("-A"), "{all}");
        assert!(!all.contains("--audio-tracks"), "{all}");
        assert!(!all.contains("--no-chapters"), "{all}");
        assert!(all.contains("--track-order 0:0,1:1,1:2,1:4,1:6"), "{all}");
        // None: the source contributes no audio, subtitles still pass.
        let none = AudioSettings {
            mode: AudioMode::None,
            tracks: Vec::new(),
            opus: Default::default(),
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &none,
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(args.contains("-A"), "{args}");
        assert!(args.contains("--track-order 0:0,1:6"), "{args}");
        // Chapters off (the Muxing toggle) lands on the source file.
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings {
                keep_chapters: false,
                ..Default::default()
            },
        )
        .unwrap()
        .join(" ");
        assert!(
            args.contains("--no-global-tags --no-chapters C:\\src.mkv"),
            "{args}"
        );
        // An empty selection is silence, like None.
        let empty = AudioSettings {
            mode: AudioMode::Select,
            tracks: Vec::new(),
            opus: Default::default(),
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &empty,
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(
            args.contains("-A") && args.contains("--track-order 0:0,1:6"),
            "{args}"
        );
    }

    #[test]
    fn mux_select_maps_probe_indices_to_mkvmerge_tids() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        // Chosen by ffprobe index (5: +250 ms, 3: none, 2: -100 ms): they
        // sort to probe order 2, 3, 5 and map onto mkvmerge TIDs 1, 2, 4.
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
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &sel,
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(args.contains("--audio-tracks 1,2,4"), "{args}");
        // Delays are per source track, positive plays later.
        assert!(args.contains("--sync 1:-100"), "{args}");
        assert!(args.contains("--sync 4:250"), "{args}");
        assert_eq!(args.matches("--sync").count(), 2, "{args}");
        assert!(args.contains("--track-order 0:0,1:1,1:2,1:4,1:6"), "{args}");
    }

    #[test]
    fn mux_select_refuses_tracks_it_cannot_map() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        // The mux-fallback trigger: a chosen stream the source lacks.
        let bad = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![AudioTrack {
                stream_index: 999,
                delay_ms: 0,
            }],
            opus: Default::default(),
        };
        let err = mkvmerge_mux_args(
            v,
            s,
            o,
            &bad,
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .expect_err("must not mux a ghost track");
        assert!(err.contains("audio track 999"), "{err}");
        // A probe and an identify that disagree on the audio count could
        // map every later choice onto the wrong track - refused, not guessed.
        let sel = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![AudioTrack {
                stream_index: 2,
                delay_ms: 0,
            }],
            opus: Default::default(),
        };
        let err = mkvmerge_mux_args(
            v,
            s,
            o,
            &sel,
            &SubSettings::default(),
            &probe,
            &psubs,
            &[1],
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .expect_err("a track-count mismatch must be loud");
        assert!(err.contains("cannot map them safely"), "{err}");
    }

    #[test]
    fn mux_opus_files_replace_their_source_tracks() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        // ffprobe track 2 (100 ms, replaced), 3 (0, copied), 5 (100 ms,
        // replaced): the finished Opus files take inputs 2 and 3, the
        // source keeps only TID 2, and the output order keeps each
        // replacement in its source slot (never after the subtitles).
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
            },
            OpusMount {
                stream_index: 5,
                path: p("C:\\cache\\b.opus"),
                language: None,
                title: None,
            },
        ];
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &sel,
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &opus,
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        // The source keeps exactly the one copied track (TID 2 of 1,2,4).
        assert!(args.contains("--audio-tracks 2"), "{args}");
        // Options scoped to the mount they precede: identity first, then
        // the file. b.opus had nothing to carry - no options before it.
        assert!(
            args.contains("--language 0:eng --track-name 0: surround 5.1  --sync 0:100 C:\\cache\\a.opus --sync 0:100 C:\\cache\\b.opus"),
            "{args}"
        );
        // Replacements hold their audio slot, before the subtitle.
        assert!(args.contains("--track-order 0:0,2:0,1:2,3:0,1:6"), "{args}");
        // Never the replaced source track: TID 1 (for ffprobe 2) and
        // TID 4 (for ffprobe 5) are absent from the selection.
        assert!(!args.contains("--audio-tracks 1"), "{args}");
    }

    #[test]
    fn mux_strips_encoder_tags_and_writes_the_version_back() {
        // The encoder writes its full command line (temp/cache paths,
        // user name) into the ENCODER_SETTINGS video-track tag. `-T`
        // drops the encoder's whole tag block - that is what removes it
        // (measured, and what the item 32 privacy fix became under
        // mkvmerge) - and the version-only ENCODER tag comes back from
        // the XML. Without the XML the strip still happens, it just
        // leaves no ENCODER tag behind.
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            Some(p("C:\\t.xml")),
            &MuxSettings::default(),
        );
        let args = args.unwrap();
        let joined = args.join(" ");
        // File 0: tags dropped + the XML, all BEFORE the video path.
        let i_video = args
            .iter()
            .position(|a| a == "v.webm")
            .expect("the video must be an input");
        let head = args[..i_video].join(" ");
        assert!(
            head.contains("-T --no-global-tags --tags 0:C:\\t.xml"),
            "{head}"
        );
        // Both inputs are tag-stripped (the rip's statistics go too).
        assert_eq!(args.iter().filter(|a| **a == "-T").count(), 2, "{joined}");
        assert!(
            joined.ends_with("--track-order 0:0,1:1,1:2,1:4,1:6"),
            "{joined}"
        );
        // Without the XML there is simply no --tags argument.
        let plain = mkvmerge_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(!plain.contains("--tags"), "{plain}");
    }

    #[test]
    fn mux_subtitle_modes_and_select_mapping() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        let audio = AudioSettings::default();
        // None: the source contributes no subtitle at all.
        let none = SubSettings {
            mode: SubMode::None,
            tracks: Vec::new(),
            external: Vec::new(),
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &none,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(args.contains("-S"), "{args}");
        assert!(
            args.contains("--track-order 0:0,1:1,1:2,1:4"),
            "no subtitle in the order: {args}"
        );
        // Select: ffprobe 7 maps to TID 6 (the positional pairing), with
        // its delay on the source file.
        let sel = SubSettings {
            mode: SubMode::Select,
            tracks: vec![
                SubTrack {
                    stream_index: 99,
                    delay_ms: 0,
                },
                SubTrack {
                    stream_index: 7,
                    delay_ms: -200,
                },
            ],
            external: Vec::new(),
        };
        let err = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &sel,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .expect_err("a chosen subtitle the source lacks must not be muxed");
        assert!(err.contains("subtitle track 99"), "{err}");
        let sel = SubSettings {
            mode: SubMode::Select,
            tracks: vec![SubTrack {
                stream_index: 7,
                delay_ms: -200,
            }],
            external: Vec::new(),
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &sel,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(args.contains("--subtitle-tracks 6"), "{args}");
        assert!(args.contains("--sync 6:-200"), "{args}");
        assert!(!args.contains("-S "), "{args}");
        // An empty selection drops every source subtitle.
        let empty = SubSettings {
            mode: SubMode::Select,
            tracks: Vec::new(),
            external: Vec::new(),
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &empty,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(
            args.contains("-S") && args.contains("--track-order 0:0,1:1,1:2,1:4"),
            "{args}"
        );
        // A probe and an identify that disagree on the subtitle count are
        // refused, exactly like the audio.
        let err = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &sel,
            &probe,
            &psubs,
            &tids,
            &[],
            &[],
            None,
            &MuxSettings::default(),
        )
        .expect_err("a subtitle track-count mismatch must be loud");
        assert!(err.contains("subtitle track(s)"), "{err}");
    }

    #[test]
    fn mux_external_subtitle_files_are_their_own_inputs() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        let audio = AudioSettings::default();
        // One kept source subtitle, then the two files: their inputs
        // start after the Opus mounts (2 here), each delay rides on its
        // own mount, and the order lists them after the source subtitle.
        let sset = SubSettings {
            mode: SubMode::All,
            tracks: Vec::new(),
            external: vec![
                SubFile {
                    path: p("C:\\subs\\forced.srt").to_path_buf(),
                    delay_ms: 250,
                },
                SubFile {
                    path: p("C:\\subs\\commentary.ass").to_path_buf(),
                    delay_ms: 0,
                },
            ],
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &sset,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(
            args.contains("--sync 0:250 C:\\subs\\forced.srt C:\\subs\\commentary.ass"),
            "{args}"
        );
        assert!(
            args.contains("--track-order 0:0,1:1,1:2,1:4,1:6,2:0,3:0"),
            "{args}"
        );
        // Subtitles None from the source, the files still come along
        // (-S only ever sits on the source file).
        let sset = SubSettings {
            mode: SubMode::None,
            tracks: Vec::new(),
            external: vec![SubFile {
                path: p("C:\\subs\\forced.srt").to_path_buf(),
                delay_ms: 0,
            }],
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &sset,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(args.contains("-S"), "{args}");
        assert!(args.contains("--track-order 0:0,1:1,1:2,1:4,2:0"), "{args}");
        // With Opus mounts, the subtitle files continue the input numbering.
        let audio_sel = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![AudioTrack {
                stream_index: 2,
                delay_ms: 0,
            }],
            opus: Default::default(),
        };
        let opus = [OpusMount {
            stream_index: 2,
            path: p("C:\\cache\\a.opus"),
            language: None,
            title: None,
        }];
        let sset = SubSettings {
            mode: SubMode::None,
            tracks: Vec::new(),
            external: vec![SubFile {
                path: p("C:\\subs\\x.srt").to_path_buf(),
                delay_ms: 0,
            }],
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio_sel,
            &sset,
            &probe,
            &psubs,
            &tids,
            &subs,
            &opus,
            None,
            &MuxSettings::default(),
        )
        .unwrap()
        .join(" ");
        assert!(
            args.contains("--track-order 0:0,2:0,3:0"),
            "opus 2:0 then the subtitle file 3:0: {args}"
        );
    }

    #[test]
    fn mux_plan_names_every_output_track_for_the_page() {
        // The fixture: probe audio 2/3/5 -> TIDs 1/2/4, probe subtitle 7
        // -> TID 6, plus one external file (input 2). Every entry the
        // Muxing page must show and be able to name.
        let (probe, psubs, tids, subs) = mux_fixture();
        let sset = SubSettings {
            mode: SubMode::All,
            tracks: Vec::new(),
            external: vec![SubFile {
                path: std::path::PathBuf::from("C:\\s.eng.srt"),
                delay_ms: 100,
            }],
        };
        let plan = mux_plan(
            &AudioSettings::default(),
            &sset,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
        )
        .unwrap();
        let described: Vec<String> = plan
            .iter()
            .map(|e| format!("{:?} {:?} {} {}", e.kind, e.target, e.reference, e.delay_ms))
            .collect();
        assert_eq!(
            described,
            vec![
                "Video Some(Video) 0:0 0",
                "Audio Some(Source(2)) 1:1 0",
                "Audio Some(Source(3)) 1:2 0",
                "Audio Some(Source(5)) 1:4 0",
                "Subtitle Some(Source(7)) 1:6 0",
                "Subtitle Some(External(\"C:\\\\s.eng.srt\")) 2:0 100",
            ],
            "{described:?}"
        );
    }

    #[test]
    fn mux_order_moves_tracks_and_ignores_stale_targets() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        let ext = SubFile {
            path: p("C:\\s.eng.srt").to_path_buf(),
            delay_ms: 0,
        };
        let sset = SubSettings {
            mode: SubMode::All,
            tracks: Vec::new(),
            external: vec![ext.clone()],
        };
        // Second audio first, the external file after it; the video and
        // everything else keep their place; the 999 entry (another
        // movie's selection) is ignored, not refused.
        let mux = MuxSettings {
            keep_chapters: true,
            order: vec![
                MuxTarget::Source(3),
                MuxTarget::External(ext.path.clone()),
                MuxTarget::Source(999),
            ],
            overrides: Vec::new(),
        };
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &sset,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &mux,
        )
        .unwrap()
        .join(" ");
        assert!(
            args.contains("--track-order 0:0,1:2,2:0,1:1,1:4,1:6"),
            "{args}"
        );
    }

    #[test]
    fn mux_overrides_land_on_the_right_input() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        let ext_path = p("C:\\s.eng.srt").to_path_buf();
        let sset = SubSettings {
            mode: SubMode::All,
            tracks: Vec::new(),
            external: vec![SubFile {
                path: ext_path.clone(),
                delay_ms: 0,
            }],
        };
        let mut mux = MuxSettings::default();
        mux.override_mut(&MuxTarget::Video).default_flag = Some(false);
        mux.override_mut(&MuxTarget::Source(3)).name = Some("Directors cut".into());
        mux.override_mut(&MuxTarget::Source(3)).forced_flag = Some(false);
        mux.override_mut(&MuxTarget::Source(7)).language = Some("dut".into());
        // Empty strings and absent choices write nothing (cleared edits).
        mux.override_mut(&MuxTarget::Source(2)).name = Some("".into());
        // A target that is not in the output cannot add arguments.
        mux.override_mut(&MuxTarget::Source(32)).language = Some("spa".into());
        let ov_ext = mux.override_mut(&MuxTarget::External(ext_path));
        ov_ext.name = Some("Forced".into());
        ov_ext.default_flag = Some(true);
        ov_ext.forced_flag = Some(true);
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &AudioSettings::default(),
            &sset,
            &probe,
            &psubs,
            &tids,
            &subs,
            &[],
            None,
            &mux,
        )
        .unwrap();
        let joined = args.join(" ");
        // The video row: TID 0 of the video file, before its path.
        let i_video = args.iter().position(|a| a == "v.webm").unwrap();
        let head = args[..i_video].join(" ");
        assert!(head.contains("--default-track-flag 0:0"), "{head}");
        // Source tracks: TIDs of file 1, options sit on the source input.
        let i_source = args.iter().position(|a| a == "C:\\src.mkv").unwrap();
        let src = args[i_video..i_source].join(" ");
        assert!(src.contains("--track-name 2:Directors cut"), "{src}");
        assert!(src.contains("--forced-display-flag 2:0"), "{src}");
        assert!(src.contains("--language 6:dut"), "{src}");
        assert!(!src.contains("spa"), "unselected target ignored: {src}");
        assert!(
            !src.contains("--track-name 1:"),
            "empty name skipped: {src}"
        );
        // The external file: its own options right before its path.
        let i_ext = args
            .iter()
            .position(|a| a == "C:\\s.eng.srt")
            .expect("the file must be an input");
        let block = args[i_ext - 6..i_ext].join(" ");
        assert!(
            !block.contains("--language 0:dut"),
            "the dut choice belongs to the subtitle 1:6: {block}"
        );
        assert!(block.contains("--track-name 0:Forced"), "{block}");
        assert!(block.contains("--default-track-flag 0:1"), "{block}");
        assert!(block.contains("--forced-display-flag 0:1"), "{block}");
        assert!(joined.contains("--track-order"), "{joined}");
    }

    #[test]
    fn mux_override_beats_the_opus_tracks_source_identity() {
        let p = std::path::Path::new;
        let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
        let (probe, psubs, tids, subs) = mux_fixture();
        // Audio 2 goes to Opus; its mount carries the source language and
        // title, the Muxing page row wins over both.
        let audio = AudioSettings {
            mode: AudioMode::Select,
            tracks: vec![AudioTrack {
                stream_index: 2,
                delay_ms: 0,
            }],
            opus: Default::default(),
        };
        let opus = [OpusMount {
            stream_index: 2,
            path: p("C:\\cache\\a.opus"),
            language: Some("eng"),
            title: Some("Surround"),
        }];
        let mut mux = MuxSettings::default();
        let ov = mux.override_mut(&MuxTarget::Source(2));
        ov.language = Some("jpn".into());
        ov.default_flag = Some(true);
        let args = mkvmerge_mux_args(
            v,
            s,
            o,
            &audio,
            &SubSettings::default(),
            &probe,
            &psubs,
            &tids,
            &subs,
            &opus,
            None,
            &mux,
        )
        .unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("--language 0:jpn"), "{joined}");
        assert!(joined.contains("--default-track-flag 0:1"), "{joined}");
        let i_opus = args.iter().position(|a| a == "C:\\cache\\a.opus").unwrap();
        let block = args[i_opus - 4..i_opus].join(" ");
        assert!(
            !block.contains("eng"),
            "the source language gave way: {block}"
        );
        assert!(block.contains("--track-name 0:Surround"), "{block}");
    }

    #[test]
    fn mux_settings_defaults_load_prune_and_stay_plain() {
        // An old job/profile/settings file has no "mux" field at all:
        // chapters stay on, nothing else is claimed.
        let m: MuxSettings = serde_json::from_str("{}").unwrap();
        assert!(m.keep_chapters && m.order.is_empty() && m.overrides.is_empty());
        assert!(m.is_plain());
        let m: MuxSettings = serde_json::from_str(r#"{"keep_chapters": false}"#).unwrap();
        assert!(!m.keep_chapters);
        // Prune drops moves of vanished tracks and half-edited rows.
        let mut m = MuxSettings {
            order: vec![MuxTarget::Source(2), MuxTarget::Source(999)],
            ..Default::default()
        };
        m.override_mut(&MuxTarget::Source(2)).language = Some("dut".into());
        m.override_mut(&MuxTarget::Source(3));
        let has = |t: &MuxTarget| matches!(t, MuxTarget::Source(2) | MuxTarget::Video);
        m.prune_to(has);
        assert_eq!(m.order, vec![MuxTarget::Source(2)]);
        assert_eq!(m.overrides.len(), 1);
        assert!(!m.is_plain());
        // A name cleared back to empty is no claim either.
        let mut m2 = MuxSettings::default();
        m2.override_mut(&MuxTarget::Video).name = Some("".into());
        assert!(m2.is_plain());
    }

    #[test]
    fn encoder_tag_xml_holds_the_version_escaped() {
        // mkvtoolnix's own flavor (phase 0 measured): <Tags><Tag><Simple>
        // with <Name>/<String> - the plain Matroska names are rejected.
        let xml = mkvmerge_encoder_tag_xml("SVT-AV1-Essential v4.3.1-fast");
        assert!(xml.contains("<Name>ENCODER</Name>"), "{xml}");
        assert!(
            xml.contains("<String>SVT-AV1-Essential v4.3.1-fast</String>"),
            "{xml}"
        );
        let tricky = mkvmerge_encoder_tag_xml("a & <b>");
        assert!(
            tricky.contains("<String>a &amp; &lt;b&gt;</String>"),
            "{tricky}"
        );
    }

    #[test]
    fn identify_tracks_reads_mkvmerge_json() {
        // Captured shape (mkvmerge v104, --identify -J, real file): a
        // video, a TrueHD audio with name/language and rip statistics
        // tags, and a PGS subtitle. Properties the builder does not need
        // (uids, statistics tags) must not break the parse.
        let json = r#"{
            "container": { "properties": {}, "recognized": true, "supported": true, "type": "Matroska" },
            "file_name": "C:\\movies\\Sample-ORIG.mkv",
            "tracks": [
                { "codec": "HEVC/H.265/MPEG-H", "id": 0,
                  "properties": { "default_track": true, "language": "eng" }, "type": "video" },
                { "codec": "TrueHD", "id": 1,
                  "properties": { "audio_channels": 6, "default_track": true, "forced_track": false,
                    "language": "eng", "language_ietf": "en", "tag_bps": "3912036",
                    "track_name": "Dolby TrueHD 5.1", "uid": 14393756816668309432 },
                  "type": "audio" },
                { "codec": "HDMV PGS", "id": 6,
                  "properties": { "default_track": true, "forced_track": true,
                    "language": "und", "track_name": "" },
                  "type": "subtitles" }
            ]
        }"#;
        let tracks = identify_tracks(json);
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].kind, "video");
        let audio = &tracks[1];
        assert_eq!(
            (audio.tid, audio.kind.as_str(), audio.codec.as_str()),
            (1, "audio", "TrueHD")
        );
        assert_eq!(audio.language.as_deref(), Some("eng"));
        assert!(audio.default_track && !audio.forced_track);
        assert_eq!(audio.name.as_deref(), Some("Dolby TrueHD 5.1"));
        // An empty track name is no name; "und" is a declared language.
        assert_eq!(tracks[2].name, None);
        assert_eq!(tracks[2].language.as_deref(), Some("und"));
        assert!(tracks[2].forced_track);
        // Unreadable JSON is an empty list (the caller fails the mux then).
        assert!(identify_tracks("not json").is_empty());
        assert!(identify_tracks("{}").is_empty());
    }

    #[test]
    fn opus_direct_fallback_mirrors_the_flac_pair_in_one_run() {
        // The rescue path (user report 2026-12-13): same source map, the
        // same one static gain and downmix as the FLAC pair, same libopus
        // settings (including the canonical surround layout) as step 3,
        // same explicit `-f opus` for the staged name - and no FLAC.
        let p = std::path::Path::new;
        let s = crate::encode::OpusSettings {
            reencode: true,
            ..Default::default()
        };
        let args = opus_direct_args(
            p("C:\\movie.mkv"),
            4,
            Some(1.1),
            &s,
            Some(6),
            p("C:\\cache\\opus-abc.opus.tmp-999"),
        )
        .join(" ");
        assert!(args.contains("-i C:\\movie.mkv -map 0:4"), "{args}");
        assert!(args.contains("-af volume=+1.1dB"), "{args}");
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
        // The gain is one number the whole track moves by: no
        // two-pass-loudnorm plumbing anywhere in the pipeline any more.
        assert!(!args.contains("loudnorm"), "{args}");
        assert!(!args.contains("measured_"), "{args}");
        // A mono downmix (the setting, as in every call site) replaces
        // the layout and the auto bitrate; with the gain after it, the
        // filter still comes first.
        let s_mono = crate::encode::OpusSettings {
            reencode: true,
            downmix: OpusDownmix::Mono,
            ..Default::default()
        };
        let args = opus_direct_args(
            p("C:\\movie.mkv"),
            4,
            Some(1.1),
            &s_mono,
            Some(6),
            p("C:\\cache\\opus-abc.opus.tmp-999"),
        )
        .join(" ");
        assert!(
            args.contains("-af volume=+1.1dB -ac 1 -c:a libopus -b:a 96k"),
            "{args}"
        );
        assert!(!args.contains("-channel_layout"), "{args}");
        // No gain to apply (normalize off, or a track already at its
        // target): no filter argument at all.
        let args = opus_direct_args(
            p("C:\\movie.mkv"),
            4,
            Some(0.0),
            &s,
            Some(6),
            p("C:\\cache\\opus-abc.opus.tmp-999"),
        )
        .join(" ");
        assert!(!args.contains("-af"), "{args}");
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
    fn the_measure_pass_reads_the_track_and_throws_it_away() {
        let a = loudness_measure_args(std::path::Path::new(r"C:\v\movie.mkv"), 1).join(" ");
        assert!(a.contains(r#"-i C:\v\movie.mkv"#), "{a}");
        assert!(a.contains("-map 0:1"), "{a}");
        assert!(a.contains("-sn -vn"), "{a}");
        assert!(
            a.contains("-af volumedetect,ebur128=peak=true:framelog=quiet"),
            "{a}"
        );
        assert!(a.ends_with("-f null NUL"), "{a}");
        // The stats lines must stay: they carry the `time=` position the
        // audio progress bar reads.
        assert!(!a.contains("-nostats"), "{a}");
        // No dynamic normalization anywhere in the pipeline any more.
        assert!(!a.contains("loudnorm"), "{a}");
    }

    #[test]
    fn ffmpeg_stats_lines_become_positions() {
        let pos = |s: &str| ffmpeg_time_secs(s).map(|v| (v * 1e6).round() / 1e6);
        // Real stats line captured from the bundled ffmpeg (CR-separated
        // stream, each of these is one split line).
        let line = "frame=    0 fps=0.0 q=0.0 size=  120320KiB time=00:01:23.45 bitrate=11808.0kbits/s speed=8.31x";
        assert_eq!(pos(line), Some(83.45));
        assert_eq!(pos("time=01:02:03.00"), Some(3723.0));
        assert_eq!(pos("time=00:00:00.00"), Some(0.0));
        // No fraction, and a truncated tail mid-digits still parses.
        assert_eq!(pos("time=00:10:00"), Some(600.0));
        assert_eq!(pos("time=00:01:2"), Some(62.0));
        // `N/A` (no position yet) and plain text are not positions.
        assert_eq!(ffmpeg_time_secs("time=N/A bitrate=N/A"), None);
        assert_eq!(ffmpeg_time_secs("size=N/A speed=N/A"), None);
        assert_eq!(ffmpeg_time_secs(""), None);
        // A longer word ending in time= (some tool's `runtime=5`) is not
        // ffmpeg's field - unless a real one follows on the same line.
        assert_eq!(ffmpeg_time_secs("runtime=12.5"), None);
        assert_eq!(pos("runtime=12.5 time=00:00:05.00"), Some(5.0));
    }

    #[test]
    fn the_flac_step_touches_no_sample_at_all() {
        // Measured (90 s of an E-AC3 5.1 track, hashed with ffmpeg's md5
        // muxer): a clean write is reproducible (`49eec1…` twice), the same
        // write through `ebur128` hashes differently (`5417…`), through
        // `volumedetect` comes out **16-bit** instead of 24 (`173c…`) and
        // through both again a fourth way (`9588…`) - the analysis filters
        // take part in the encoder's sample-format negotiation. So the FLAC
        // carries no filter, and the (thrown-away) measurement reads it in a
        // pass of its own.
        let p = std::path::Path::new;
        let a = opus_flac_args(p(r"C:\v\m.mkv"), 2, p("a.flac")).join(" ");
        assert!(a.contains(r#"-i C:\v\m.mkv"#), "{a}");
        assert!(a.contains("-map 0:2"), "{a}");
        assert!(!a.contains("-af"), "{a}");
        assert!(!a.contains("-ac"), "{a}");
        assert!(a.ends_with("-c:a flac a.flac"), "{a}");
    }

    #[test]
    fn the_whole_track_wins_over_the_fragment_block() {
        // THE regression v0.3.14 exists for, with the real text of the user's
        // `Hope.mkv` Korean track (2 h 36, E-AC3 5.1(side)): ffmpeg rebuilds
        // the filter graph at the stream start (`downmix medatata changed`)
        // and the discarded instance prints its summary FIRST - `volumedetect`
        // saw 552960 samples (1.92 s) and read -23.3 dB, `ebur128` read
        // -33.8 LUFS where the film is -20.3. StaxRip's first-match regex took
        // that fragment and applied +23.3 dB to a file needing +2.1 (a track
        // peaking at +8.7 dBFS); the block that saw the whole file is the one
        // that may be used.
        let text = "
[Parsed_volumedetect_0 @ 0000016c9107f5c0] n_samples: 0
[af#0:0 @ 0000016c93166300] Reconfiguring filter graph because downmix medatata changed
[Parsed_volumedetect_0 @ 0000016c9305e780] n_samples: 552960
[Parsed_volumedetect_0 @ 0000016c9305e780] mean_volume: -43.7 dB
[Parsed_volumedetect_0 @ 0000016c9305e780] max_volume: -23.3 dB
[Parsed_ebur128_1 @ 0000016c9319cfc0] Summary:
  Integrated loudness:
    I:         -33.8 LUFS
    Threshold: -44.6 LUFS
    LRA:         0.0 LU
    Threshold:   0.0 LUFS
  True peak:
    Peak:      -23.3 dBFS
[Parsed_volumedetect_0 @ 0000016c9320ef80] n_samples: 2705802624
[Parsed_volumedetect_0 @ 0000016c9320ef80] mean_volume: -31.2 dB
[Parsed_volumedetect_0 @ 0000016c9320ef80] max_volume: -2.6 dB
[Parsed_ebur128_1 @ 0000016c9320f880] Summary:
  Integrated loudness:
    I:         -20.3 LUFS
    Threshold: -31.9 LUFS
    LRA:        18.9 LU
    Threshold: -41.9 LUFS
  True peak:
    Peak:      -2.1 dBFS
";
        let l = parse_loudness(text).unwrap();
        assert_eq!(l.integrated, -20.3);
        assert_eq!(l.true_peak, -2.1);
        assert_eq!(l.lra, 18.9);
        assert_eq!(l.sample_peak, Some(-2.6));
        assert_eq!(l.blocks, 2);
    }

    #[test]
    fn silence_is_no_measurement_at_all() {
        // A silent or empty track: ffmpeg prints `-inf`, which Rust happily
        // parses into a number, and handing that to a filter is what made
        // ffmpeg answer "Result too large" - a whole movie lost over a
        // message about the disk. No reading, so no gain, so no refusal.
        let text = "
[Parsed_volumedetect_0 @ 000001d74feac600] n_samples: 0
[Parsed_ebur128_0 @ 000001d74fed0b00] Summary:
  Integrated loudness:
    I:         -inf LUFS
    Threshold: -inf LUFS
    LRA:        -inf LU
    Threshold: -inf LUFS
  True peak:
    Peak:      -inf dBFS
";
        assert!(parse_loudness(text).is_none());
        assert!(parse_loudness("").is_none());
        assert!(parse_loudness("no summary here").is_none());
    }

    #[test]
    fn a_number_no_file_can_hold_is_no_measurement() {
        // The text is full of numbers and still yields nothing: a 130 LUFS
        // loudness and a 55 dBTP peak are not measurements, and the old
        // first-match grabber would have used them without a word.
        let text = "
[Parsed_volumedetect_0 @ 1] n_samples: 100
[Parsed_volumedetect_0 @ 1] max_volume: 900.0 dB
[Parsed_ebur128_1 @ 1] Summary:
    I:         130.0 LUFS
    LRA:        99.0 LU
    Peak:      55.0 dBFS
";
        assert!(parse_loudness(text).is_none());
    }

    #[test]
    fn one_block_reads_as_usually() {
        // The normal shape (no filter-graph rebuild): one block, used as is.
        let text = "
[Parsed_volumedetect_0 @ 1] n_samples: 17280000
[Parsed_volumedetect_0 @ 1] mean_volume: -36.7 dB
[Parsed_volumedetect_0 @ 1] max_volume: -8.8 dB
[Parsed_ebur128_1 @ 1] Summary:
    I:         -26.5 LUFS
    Threshold: -37.0 LUFS
    LRA:        14.0 LU
    Threshold: -47.0 LUFS
  True peak:
    Peak:      -8.7 dBFS
";
        let l = parse_loudness(text).unwrap();
        assert_eq!(l.integrated, -26.5);
        assert_eq!(l.true_peak, -8.7);
        assert_eq!(l.sample_peak, Some(-8.8));
        assert_eq!(l.blocks, 1);
    }

    #[test]
    fn the_gain_reaches_the_target_without_ever_clipping() {
        // The reference film's Korean track as measured (-20.3 LUFS, sample
        // peak -2.6 dBFS, true peak -2.1 dBTP, 2 blocks).
        let l = Loudness {
            integrated: -20.3,
            lra: 18.9,
            sample_peak: Some(-2.6),
            true_peak: -2.1,
            blocks: 2,
        };
        // -20 LUFS is where it already sits: +0.3 dB, and its dynamic range
        // stays as it is (loudnorm had squeezed this very track 18.9 -> 10.6
        // LU while aiming at -24).
        let g = loudness_gain_db(&l, OpusTarget::Lufs20, true);
        assert_eq!(g.gain_db, 0.3);
        assert_eq!(g.limit, GainLimit::None);
        // -17 asks for +3.3 dB; only 1.1 dB of headroom is left, so that is
        // all it gets - and the log says why.
        let g = loudness_gain_db(&l, OpusTarget::Lufs17, true);
        assert_eq!(g.gain_db, 1.1);
        assert_eq!(g.limit, GainLimit::TruePeak);
        // -24 is quieter than the film: the shipped choice leaves it alone.
        let g = loudness_gain_db(&l, OpusTarget::Lufs24, true);
        assert_eq!(g.gain_db, 0.0);
        assert_eq!(g.limit, GainLimit::AlreadyAtTarget);
        // Same track, "turn it down too" on: the target applies both ways.
        let g = loudness_gain_db(&l, OpusTarget::Lufs24, false);
        assert_eq!(g.gain_db, -3.7);
        assert_eq!(g.limit, GainLimit::None);
        // StaxRip's aim (full scale): +2.1 dB for this film - not the +23.3
        // dB its fragment reading produced.
        let g = loudness_gain_db(&l, OpusTarget::Peak, true);
        assert_eq!(g.gain_db, 2.1);
        assert_eq!(g.limit, GainLimit::None);
    }

    #[test]
    fn the_gain_is_capped_both_ways_and_rounding_stays_under_the_ceiling() {
        // A very quiet track with plenty of headroom: the +25 dB its -20
        // target asks for is capped at +20 and reported.
        let quiet = Loudness {
            integrated: -45.0,
            lra: 8.0,
            sample_peak: Some(-30.0),
            true_peak: -30.0,
            blocks: 1,
        };
        let g = loudness_gain_db(&quiet, OpusTarget::Lufs20, true);
        assert_eq!(g.gain_db, 20.0);
        assert_eq!(g.limit, GainLimit::RaiseCap);
        // A track already peaking above full scale: the shipped floor keeps
        // it as it is, and the reason is simply that it sits above the
        // target (a boost would have been stopped by the ceiling; a
        // reduction never is, since it cannot raise a peak).
        let hot = Loudness {
            integrated: -20.0,
            lra: 8.0,
            sample_peak: Some(-0.2),
            true_peak: 1.5,
            blocks: 1,
        };
        let g = loudness_gain_db(&hot, OpusTarget::Lufs24, true);
        assert_eq!(g.gain_db, 0.0);
        assert_eq!(g.limit, GainLimit::AlreadyAtTarget);
        let g = loudness_gain_db(&hot, OpusTarget::Lufs24, false);
        assert_eq!(g.gain_db, -4.0);
        assert_eq!(g.limit, GainLimit::None);
        // ... and the same file measured quiet but hot: the target wants
        // +10 dB, the ceiling has nothing to give, so nothing is applied.
        let quiet_hot = Loudness {
            integrated: -30.0,
            lra: 6.0,
            sample_peak: Some(0.0),
            true_peak: 0.5,
            blocks: 1,
        };
        let g = loudness_gain_db(&quiet_hot, OpusTarget::Lufs20, true);
        assert_eq!(g.gain_db, 0.0);
        assert_eq!(g.limit, GainLimit::TruePeak);
        // Rounding never lands past the ceiling: 1.16 dB of room must not
        // become 1.2 dB of gain.
        let edge = Loudness {
            integrated: -30.0,
            lra: 5.0,
            sample_peak: Some(-3.0),
            true_peak: -2.16,
            blocks: 1,
        };
        let g = loudness_gain_db(&edge, OpusTarget::Lufs17, true);
        assert_eq!(g.gain_db, 1.1);
        assert_eq!(g.limit, GainLimit::TruePeak);
    }

    #[test]
    fn dynamics_soft_stacks_the_compressor_after_the_gain() {
        let p = std::path::Path::new;
        let s = OpusSettings {
            dynamics: OpusDynamics::Soft,
            ..Default::default()
        };
        // Gain first, then the compressor (it only ever pulls DOWN, so the
        // true-peak ceiling the gain respected still holds at the output).
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), Some(4.0)).join(" ");
        assert!(
            a.contains(
                "-af volume=+4.0dB,acompressor=threshold=0.126:ratio=3:attack=30:release=350"
            ),
            "{a}"
        );
        // A track kept at its own volume (gain 0 / unmeasurable) still gets
        // the compressor: there is contrast to ease even without a gain.
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), None).join(" ");
        assert!(a.contains("-af acompressor="), "{a}");
        assert!(!a.contains("volume="), "{a}");
        // Normalize off: the source sound stays exact - no filter at all,
        // the same gate the volume target has.
        let off = OpusSettings {
            dynamics: OpusDynamics::Soft,
            normalize: false,
            ..Default::default()
        };
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &off, Some(2), Some(4.0)).join(" ");
        assert!(!a.contains("-af"), "{a}");
    }

    #[test]
    fn dynamics_balanced_replaces_the_gain_with_dynamic_loudnorm() {
        let p = std::path::Path::new;
        let s = OpusSettings {
            dynamics: OpusDynamics::Balanced,
            target: OpusTarget::Lufs24,
            ..Default::default()
        };
        // The measured static gain is NOT applied on top: loudnorm's live
        // mode aims at the target itself, and `linear=false` is what forces
        // that mode (without it ffmpeg keeps the option to fall back to a
        // linear gain, i.e. exactly what Balanced means to avoid).
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), Some(4.0)).join(" ");
        assert!(
            a.contains("-af loudnorm=I=-24:TP=-1:LRA=11:linear=false"),
            "{a}"
        );
        assert!(!a.contains("volume="), "{a}");
        assert!(!a.contains("measured"), "{a}");
        // The Peak target has no LUFS to aim at: the aim falls back to -20
        // and the TP ceiling becomes full scale (the filter's own range).
        let peak = OpusSettings {
            dynamics: OpusDynamics::Balanced,
            target: OpusTarget::Peak,
            ..Default::default()
        };
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &peak, Some(2), None).join(" ");
        assert!(a.contains("loudnorm=I=-20:TP=0:LRA=11:linear=false"), "{a}");
        // The FLAC-refused fallback mirrors it (the direct path, from the
        // source in one ffmpeg run).
        let a = opus_direct_args(p("a.mkv"), 1, Some(4.0), &s, Some(2), p("o.opus")).join(" ");
        assert!(
            a.contains("loudnorm=I=-24:TP=-1:LRA=11:linear=false"),
            "{a}"
        );
        assert!(!a.contains("volume="), "{a}");
    }

    #[test]
    fn dynamics_default_is_original_for_every_older_file() {
        // Every settings/profile/job file written before the option has no
        // key - and no key means exactly what those files did.
        let old = r#"{"reencode": true, "bitrate_kbps": 250, "target": "Lufs24"}"#;
        let s: OpusSettings = serde_json::from_str(old).unwrap();
        assert_eq!(s.dynamics, OpusDynamics::Original);
        // Original adds no filter: the command is the one from before.
        let p = std::path::Path::new;
        let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), Some(4.0)).join(" ");
        assert!(a.contains("-af volume=+4.0dB"), "{a}");
        assert!(!a.contains("acompressor"), "{a}");
        assert!(!a.contains("loudnorm"), "{a}");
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
    fn the_opus_step_applies_the_gain_exactly_like_the_direct_path() {
        // Both paths must hand ffmpeg the same filter string, or the FLAC
        // relay would silently change the volume of the track it rescues.
        let p = std::path::Path::new;
        let s = crate::encode::OpusSettings {
            downmix: OpusDownmix::Stereo,
            ..Default::default()
        };
        let want = "-af volume=-3.5dB -ac 2";
        let via_flac =
            opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(6), Some(-3.5)).join(" ");
        let direct =
            opus_direct_args(p("m.mkv"), 1, Some(-3.5), &s, Some(6), p("a.opus")).join(" ");
        assert!(via_flac.contains(want), "{via_flac}");
        assert!(direct.contains(want), "{direct}");
        // No gain (normalize off, or a track that needs nothing): the
        // downmix stays, the filter disappears.
        let plain = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(6), None).join(" ");
        assert!(
            plain.contains("-c:a libopus") && !plain.contains("-af"),
            "{plain}"
        );
        assert!(plain.contains("-ac 2"), "{plain}");
    }

    #[test]
    fn the_volume_target_defaults_and_lists_its_four_choices() {
        // The shipped default, and the number behind each label of the
        // Audio page combo.
        assert_eq!(OpusTarget::default(), OpusTarget::Lufs20);
        assert_eq!(OpusTarget::Lufs20.lufs(), Some(-20.0));
        assert_eq!(OpusTarget::Lufs24.lufs(), Some(-24.0));
        assert_eq!(OpusTarget::Lufs17.lufs(), Some(-17.0));
        assert_eq!(OpusTarget::Peak.lufs(), None);
        for t in [
            OpusTarget::Lufs20,
            OpusTarget::Lufs24,
            OpusTarget::Lufs17,
            OpusTarget::Peak,
        ] {
            assert!(!t.label().is_empty(), "every target needs its combo label");
        }
    }

    #[test]
    fn an_old_opus_file_keeps_the_target_it_was_encoded_with() {
        // v0.3.13 wrote a `measure` key and normalized to -24 LUFS: such a
        // file must load as -24 (what it is), not as the new -20 default,
        // and `never_reduce` comes in on.
        let old: crate::encode::OpusSettings =
            serde_json::from_str(r#"{ "reencode": true, "measure": "Staxrip" }"#).unwrap();
        assert!(old.reencode);
        assert!(old.normalize);
        assert_eq!(old.target, OpusTarget::Lufs24);
        assert!(old.never_reduce);
        let old: crate::encode::OpusSettings =
            serde_json::from_str(r#"{ "measure": "OfficialR128" }"#).unwrap();
        assert_eq!(old.target, OpusTarget::Lufs24);
        // A file that knows nothing about either (v0.3.12 and before, or the
        // `opus: {}` of the test suite) gets the shipped default.
        let legacy: crate::encode::OpusSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.target, OpusTarget::Lufs20);
        assert!(legacy.never_reduce);
        // An explicit target wins, and it round-trips through the new keys.
        let new: crate::encode::OpusSettings =
            serde_json::from_str(r#"{ "measure": "Staxrip", "target": "Peak" }"#).unwrap();
        assert_eq!(new.target, OpusTarget::Peak);
        let json = serde_json::to_string(&new).unwrap();
        assert!(json.contains("\"target\":\"Peak\""), "{json}");
        assert!(json.contains("\"never_reduce\":true"), "{json}");
        assert!(!json.contains("measure"), "{json}");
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
        assert!(t.overlap_scoring_active(true, true));
        assert!(
            !t.overlap_scoring_active(false, true),
            "no Auto-Boost, nothing to overlap"
        );
        assert!(
            !t.overlap_scoring_active(true, false),
            "no denoiser: the analysis does not run at all, nothing to overlap"
        );
        t.table_diff = true;
        assert!(
            !t.overlap_scoring_active(true, true),
            "Diff strength stays sequential"
        );
        t.table_diff = false;
        t.mode = GrainMode::Auto;
        assert!(
            !t.overlap_scoring_active(true, true),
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
    fn table_grain_without_a_denoiser_lets_the_encoder_analyse() {
        // The external SvtFg/SCD analysis only earns its keep when FFT3D
        // removes grain: with no denoiser the Table/Auto job gets upstream's
        // final-pass grain flags instead, and the Difference strength (which
        // compares two videos) keeps waiting for its table.
        let table = GrainSettings {
            mode: GrainMode::Table,
            ..Default::default()
        };
        assert!(table.table_analysis_needed(true));
        assert!(!table.table_analysis_needed(false));
        assert_eq!(
            table.build_args(false).join(" "),
            "--film-grain -1 --fgs-seed -1"
        );
        // The amplitude shown for Table/Auto travels to the internal mode.
        assert_eq!(
            GrainSettings {
                fgs_multiplier: 1.4,
                ..table.clone()
            }
            .build_args(false)
            .join(" "),
            "--film-grain -1 --fgs-multiplier 1.4 --fgs-seed -1"
        );
        // A seed the user set in the Auto mode survives the switch.
        assert_eq!(
            GrainSettings {
                fgs_seed: Some(4242),
                ..table.clone()
            }
            .build_args(false)
            .join(" "),
            "--film-grain -1 --fgs-seed 4242"
        );
        // With FFT3D (or Diff) nothing is emitted: the worker appends
        // `--fgs-table` once the analysis wrote it.
        assert!(table.build_args(true).is_empty());
        let diff = GrainSettings {
            mode: GrainMode::Table,
            table_diff: true,
            ..Default::default()
        };
        assert!(diff.table_analysis_needed(false));
        assert!(diff.build_args(false).is_empty());
        // Through the full builder: the pipeline flag comes from the job.
        let mut s = settings();
        s.grain.mode = GrainMode::Table;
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
        assert!(joined.contains("--film-grain -1"), "{joined}");
        s.filters.denoise.enabled = true;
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
        assert!(!joined.contains("--film-grain"), "{joined}");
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
    fn fast_pass_preset_replaces_the_speed_word() {
        // The builder always emits `--speed <word>` in its header block;
        // the fast pass swaps it for the numeric preset and keeps every
        // other argument, order included.
        let base = build_encode_args(
            &settings(),
            std::path::Path::new("in.mkv"),
            std::path::Path::new("fast.ivf"),
            None,
            None,
            None,
            None,
            None,
        );
        let out = use_fast_pass_preset(&base, 10);
        let joined = out.join(" ");
        assert!(joined.contains("--preset 10"), "{joined}");
        assert!(!joined.contains("--speed"), "{joined}");
        assert!(joined.contains("--crf 32"), "{joined}");
        // A user --speed sitting later in the list (custom args) must
        // survive untouched: only the builder's own pair is swapped.
        let mut with_custom = base.clone();
        with_custom.extend(["--speed".to_string(), "faster".to_string()]);
        let out = use_fast_pass_preset(&with_custom, 8);
        let tail = out.join(" ");
        assert!(tail.contains("--preset 8"), "{tail}");
        assert!(tail.ends_with("--speed faster"), "{tail}");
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
