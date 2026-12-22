//! The settings types: every combobox and checkbox on the pages is one of
//! these plain structs (serde is the job-file and profile format). They own
//! their defaults - the shipped ones and what an older file loads as.
use super::audio::OpusSettings;
use crate::filters::FilterSettings;
use serde::{Deserialize, Serialize};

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
    /// Parse an `AudioSettings` JSON document (the `--audio-queue`
    /// headless mode reads one). It lives in core because the app crate
    /// deliberately does not depend on serde_json: every JSON read in
    /// the product goes through core.
    pub fn from_json_text(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| e.to_string())
    }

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
    /// HDR signalling block (right side of the AV1 page): forced color flags
    /// and mastering / content-light texts on top of what the probe found,
    /// plus "don't embed" for the detected DV / HDR10+ layers. Everything at
    /// its default sends exactly what was sent before the block existed.
    pub hdr: super::hdr::HdrSignalling,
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
            hdr: super::hdr::HdrSignalling::default(),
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

/// serde helper: a `bool` field that is on unless a stored file says otherwise.
pub(crate) fn default_true() -> bool {
    true
}
