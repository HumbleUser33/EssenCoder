//! HDR / Dolby Vision metadata: the probe types, the dynamic-layer plan, and
//! the dovi_tool / hdr10plus_tool / ffmpeg Annex-B detour command builders.

use serde::{Deserialize, Serialize};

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
    /// `--chroma-sample-position` (numeric values accepted, measured on the
    /// bundled v4.3.1-fast): 0 unknown, 1 vertical/left, 2 colocated/topleft.
    /// `None` = never sent, which is what the app does today - an unsignalled
    /// 4:2:0 stream is honest ("unspecified", `docs/chroma-siting.md`).
    pub chroma_sample: Option<u8>,
}

impl ColorMeta {
    pub fn is_empty(&self) -> bool {
        self.primaries.is_none()
            && self.transfer.is_none()
            && self.matrix.is_none()
            && self.range.is_none()
            && self.chroma_sample.is_none()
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
        if let Some(v) = self.chroma_sample {
            args.extend(["--chroma-sample-position".into(), v.to_string()]);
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
    /// A user-typed `--mastering-display` text (HDR block, already through
    /// [`validated_mastering_display`]): sent as written, replacing the probed
    /// block. `None` = the probed values (what `hdr_meta` builds).
    pub mastering_text: Option<String>,
    /// Same for `--content-light` ("max_cll,max_fall" text).
    pub content_light_text: Option<String>,
}

/// The encoder's `G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)` form of a probed
/// mastering block (shared by [`HdrMeta::build_args`] and the HDR page's
/// "auto" display). Verified against the bundled v4.3.1-fast with
/// trace_headers: the values land bit-exact in the SPS. Integer code values
/// get clipped away and colons between the groups make the parser hang.
pub fn mastering_display_text(md: &crate::probe::MasteringDisplay) -> String {
    let c = |v: u16| (v as f64 / 50000.0).to_string();
    format!(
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
    )
}

impl HdrMeta {
    pub fn is_empty(&self) -> bool {
        self.mastering.is_none()
            && self.mastering_text.is_none()
            && self.content_light_text.is_none()
            && self.max_cll == 0
            && self.max_fall == 0
    }

    pub fn build_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        match (&self.mastering_text, &self.mastering) {
            (Some(text), _) => args.extend(["--mastering-display".to_string(), text.clone()]),
            (None, Some(md)) => {
                args.push("--mastering-display".to_string());
                args.push(mastering_display_text(md));
            }
            (None, None) => {}
        }
        match &self.content_light_text {
            Some(text) => args.extend(["--content-light".to_string(), text.clone()]),
            None if self.max_cll > 0 || self.max_fall > 0 => {
                args.push("--content-light".to_string());
                args.push(format!("{},{}", self.max_cll, self.max_fall));
            }
            None => {}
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
/// (verified against dovi_tool 2.3.4 and 2.3.5: reads Matroska directly and
/// picks the video track itself).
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
        chroma_sample: None,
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
        chroma_sample: None,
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
        mastering_text: None,
        content_light_text: None,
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
        chroma_sample: None,
    }
}

/// The HDR page: user overrides applied on top of what the
/// pipeline derives from the source (probe -> `color_meta` / `hdr_meta` /
/// `p5_color_stamp`). Every field is "auto" when `None`, and auto means
/// exactly what was sent before this block existed, so old settings, profile
/// and job files load into it unchanged. Forcing a color flag sends it even
/// where auto would not (a direct file input normally reads the container
/// itself; forcing was measured accepted on the encoder's FFMS2 input,
/// AGENTS.md items 31 and 44).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HdrSignalling {
    /// `--color-primaries` (an H.273 code, see [`COLOR_PRIMARIES`]).
    pub primaries: Option<u8>,
    /// `--transfer-characteristics` (see [`COLOR_TRANSFER`]).
    pub transfer: Option<u8>,
    /// `--matrix-coefficients` (see [`COLOR_MATRIX`]).
    pub matrix: Option<u8>,
    /// `--color-range`: 0 studio, 1 full (see [`COLOR_RANGE`]).
    pub range: Option<u8>,
    /// `--chroma-sample-position`: 0 unknown, 1 vertical/left,
    /// 2 colocated/topleft (see [`CHROMA_SAMPLE`]).
    pub chroma_sample: Option<u8>,
    /// `--mastering-display` typed whole ([`validated_mastering_display`]).
    pub mastering: Option<String>,
    /// `--content-light` typed whole ([`validated_content_light`]).
    pub content_light: Option<String>,
    /// "Embed custom RPU" (HDR page): this file goes to
    /// `--dolby-vision-rpu` INSTEAD of the source's layer - nothing is
    /// extracted and no cache is read. The crop guard still runs on it:
    /// an RPU describes frames, so it must match the encoded geometry
    /// exactly (the layer is dropped, not shipped misaligned, when the
    /// guard rejects it). The file is the user's and is never deleted.
    pub custom_rpu: Option<String>,
    /// The same idea for `--hdr10plus-json`; HDR10+ is luminance-only,
    /// cropping cannot misalign it, so no guard applies.
    pub custom_hdr10plus_json: Option<String>,
}

impl HdrSignalling {
    /// Nothing forced and no custom file: the command line is exactly what
    /// it was before this page existed (profiles summary, previews). A path
    /// field that is only blanks counts as empty - checking the box without
    /// choosing a file is not an edit.
    pub fn is_default(&self) -> bool {
        let blank = |v: &Option<String>| v.as_deref().map(str::trim).unwrap_or_default().is_empty();
        self.primaries.is_none()
            && self.transfer.is_none()
            && self.matrix.is_none()
            && self.range.is_none()
            && self.chroma_sample.is_none()
            && blank(&self.mastering)
            && blank(&self.content_light)
            && blank(&self.custom_rpu)
            && blank(&self.custom_hdr10plus_json)
    }
}

/// The `--color-help` lists of the bundled v4.3.1-fast (code, short name,
/// label): the HDR page's combos offer exactly what the encoder prints,
/// the reserved codes it does not list are not offered either.
pub const COLOR_PRIMARIES: &[(u8, &str, &str)] = &[
    (1, "bt709", "BT.709"),
    (2, "unspecified", "the encoder default"),
    (4, "bt470m", "BT.470 System M (historical)"),
    (5, "bt470bg", "BT.470 System B, G (historical)"),
    (6, "bt601", "BT.601"),
    (7, "smpte240", "SMPTE 240"),
    (8, "film", "Generic film (color filters using illuminant C)"),
    (9, "bt2020", "BT.2020, BT.2100"),
    (10, "xyz", "SMPTE 428 (CIE 1921 XYZ)"),
    (11, "smpte431", "SMPTE RP 431-2"),
    (12, "smpte432", "SMPTE EG 432-1"),
    (22, "ebu3213", "EBU Tech. 3213-E"),
];

pub const COLOR_TRANSFER: &[(u8, &str, &str)] = &[
    (1, "bt709", "BT.709"),
    (2, "unspecified", "the encoder default"),
    (4, "bt470m", "BT.470 System M (historical)"),
    (5, "bt470bg", "BT.470 System B, G (historical)"),
    (6, "bt601", "BT.601"),
    (7, "smpte240", "SMPTE 240 M"),
    (8, "linear", "Linear"),
    (9, "log100", "Logarithmic (100 : 1 range)"),
    (
        10,
        "log100-sqrt10",
        "Logarithmic (100 * Sqrt(10) : 1 range)",
    ),
    (11, "iec61966", "IEC 61966-2-4"),
    (12, "bt1361", "BT.1361"),
    (13, "srgb", "sRGB or sYCC"),
    (14, "bt2020-10", "BT.2020 10-bit systems"),
    (15, "bt2020-12", "BT.2020 12-bit systems"),
    (16, "smpte2084", "SMPTE ST 2084, ITU BT.2100 PQ"),
    (17, "smpte428", "SMPTE ST 428"),
    (18, "hlg", "BT.2100 HLG, ARIB STD-B67"),
];

pub const COLOR_MATRIX: &[(u8, &str, &str)] = &[
    (0, "identity", "identity (no matrix, GBR)"),
    (1, "bt709", "BT.709"),
    (4, "fcc", "US FCC 73.628"),
    (5, "bt470bg", "BT.470 System B, G (historical)"),
    (6, "bt601", "BT.601"),
    (7, "smpte240", "SMPTE 240 M"),
    (8, "ycgco", "YCgCo"),
    (
        9,
        "bt2020-ncl",
        "BT.2020 non-constant luminance, BT.2100 YCbCr",
    ),
    (10, "bt2020-cl", "BT.2020 constant luminance"),
    (11, "smpte2085", "SMPTE ST 2085 YDzDx"),
    (
        12,
        "chroma-ncl",
        "Chromaticity-derived non-constant luminance",
    ),
    (13, "chroma-cl", "Chromaticity-derived constant luminance"),
    (14, "ictcp", "BT.2100 ICtCp"),
];

/// `--color-range`, exactly the encoder's two values.
pub const COLOR_RANGE: &[(u8, &str)] = &[
    (0, "studio (limited, the encoder default)"),
    (1, "full (PC)"),
];

/// `--chroma-sample-position`, exactly the encoder's three values.
pub const CHROMA_SAMPLE: &[(u8, &str)] = &[
    (0, "unknown (the encoder default)"),
    (1, "vertical / left"),
    (2, "colocated / top left"),
];

/// Combo entry label for a code: `9 bt2020 - BT.2020, BT.2100`. A code
/// outside the table (a stored setting from another build) shows whole
/// rather than being hidden - the Muxing page's unknown-language rule.
pub fn color_code_label(table: &[(u8, &str, &str)], code: u8) -> String {
    match table.iter().find(|(c, _, _)| *c == code) {
        Some((_, short, long)) => format!("{code} {short} - {long}"),
        None => format!("{code} (not in the encoder's list)"),
    }
}

/// The short name for `auto (bt2020)`-style labels; unknown codes show the
/// bare number.
pub fn color_code_short(table: &[(u8, &str, &str)], code: u8) -> String {
    table
        .iter()
        .find(|(c, _, _)| *c == code)
        .map(|(_, short, _)| (*short).to_string())
        .unwrap_or_else(|| code.to_string())
}

/// The color flags as they will reach the encoder: the auto values the
/// pipeline computed (probe meta, p5 stamp - or `None` where nothing is
/// sent today) with the HDR page's forced values on top. An auto `None`
/// path (direct input) gains a flag only when the user forces one.
pub fn color_with_overrides(auto: Option<&ColorMeta>, s: &HdrSignalling) -> Option<ColorMeta> {
    let merged = ColorMeta {
        primaries: s.primaries.or(auto.and_then(|a| a.primaries)),
        transfer: s.transfer.or(auto.and_then(|a| a.transfer)),
        matrix: s.matrix.or(auto.and_then(|a| a.matrix)),
        range: s.range.or(auto.and_then(|a| a.range)),
        chroma_sample: s.chroma_sample.or(auto.and_then(|a| a.chroma_sample)),
    };
    (!merged.is_empty()).then_some(merged)
}

/// Same for the static HDR10 flags. Only validated texts override; an
/// invalid text typed in the block falls back to the probed values (the
/// page shows it red, the worker logs the fallback).
pub fn hdr_with_overrides(auto: Option<&HdrMeta>, s: &HdrSignalling) -> Option<HdrMeta> {
    let mut m = auto.cloned().unwrap_or_default();
    if let Some(t) = s.mastering.as_deref().and_then(validated_mastering_display) {
        m.mastering_text = Some(t.to_string());
    }
    if let Some(t) = s.content_light.as_deref().and_then(validated_content_light) {
        m.content_light_text = Some(t.to_string());
    }
    (!m.is_empty()).then_some(m)
}

/// One `name(value,value)` group of the mastering-display format.
fn parse_group<'a>(input: &'a str, prefix: &str) -> Option<((f64, f64), &'a str)> {
    let rest = input.strip_prefix(prefix)?;
    let (a, rest) = parse_plain_number(rest)?;
    let rest = rest.strip_prefix(',')?;
    let (b, rest) = parse_plain_number(rest)?;
    let rest = rest.strip_prefix(')')?;
    Some(((a, b), rest))
}

/// A plain unsigned decimal float (no exponent, no sign, no spaces): the
/// format the encoder documents and `mastering_display_text` writes.
fn parse_plain_number(input: &str) -> Option<(f64, &str)> {
    let end = input
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(input.len());
    if end == 0 {
        return None;
    }
    let n: f64 = input[..end].parse().ok()?;
    Some((n, &input[end..]))
}

/// Gate for a user-typed `--mastering-display`: the whole
/// `G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)` string, coordinates within
/// 0.0..=1.0, and `L(max,min)` with max > 0 and max > min >= 0 (the encoder's
/// Appendix A.2 meaning). Returns the trimmed text when valid; `None` is a
/// refusal (never a partially-parsed send), same shape as `validated_content_light`.
pub fn validated_mastering_display(text: &str) -> Option<&str> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let ((gx, gy), r) = parse_group(t, "G(")?;
    let ((bx, by), r) = parse_group(r, "B(")?;
    let ((rx, ry), r) = parse_group(r, "R(")?;
    let ((wx, wy), r) = parse_group(r, "WP(")?;
    let ((max_l, min_l), r) = parse_group(r, "L(")?;
    if !r.is_empty() {
        return None;
    }
    [gx, gy, bx, by, rx, ry, wx, wy]
        .iter()
        .all(|v| (0.0..=1.0).contains(v))
        .then_some(())?;
    if max_l > 0.0 && min_l >= 0.0 && max_l > min_l {
        Some(t)
    } else {
        None
    }
}

/// Gate for a user-typed `--content-light`: `max_cll,max_fall`, both plain
/// u16 integers (the encoder's own range).
pub fn validated_content_light(text: &str) -> Option<&str> {
    let t = text.trim();
    let (a, b) = t.split_once(',')?;
    let _: u16 = a.parse().ok()?;
    let _: u16 = b.parse().ok()?;
    Some(t)
}
