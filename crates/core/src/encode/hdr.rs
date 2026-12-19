//! HDR / Dolby Vision metadata: the probe types, the dynamic-layer plan, and
//! the dovi_tool / hdr10plus_tool / ffmpeg Annex-B detour command builders.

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
