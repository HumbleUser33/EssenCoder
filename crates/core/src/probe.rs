//! Parsing of `ffprobe -print_format json -show_streams -show_format`
//! output into a compact source summary (resolution, HDR flags...).
//!
//! All fields are optional on the way in: an unexpected ffprobe version
//! must degrade to missing information, never to a crash.

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

/// Everything the UI shows on the source card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoInfo {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub pix_fmt: String,
    pub bit_depth: u8,
    pub fps: f64,
    pub duration_secs: f64,
    /// Exact frame count when ffprobe/MKV tags expose it.
    pub frame_count: Option<u64>,
    pub bit_rate_kbps: Option<u64>,
    /// e.g. "bt2020nc / smpte2084 / bt2020 / tv".
    pub color: String,
    /// ffprobe stream names, kept structured for the encoder color flags
    /// (piped y4m input carries no color metadata at all).
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    /// ffprobe's `color_space` field (the matrix coefficients).
    pub color_matrix: Option<String>,
    /// "tv" or "pc".
    pub color_range: Option<String>,
    /// ffprobe `chroma_location` of the main video ("topleft", "left",
    /// "center"...). Where the chroma sample of a subsampled line sits - the
    /// only place a 4:2:0 file states it, and the reason our AV1 output and
    /// its source can disagree without a single pixel moving: AV1 has a
    /// `chroma_sample_position` field and SVT-AV1 leaves it "unknown"
    /// (`docs/chroma-siting.md`).
    pub chroma_location: Option<String>,
    pub hdr: HdrInfo,
    pub audio_streams: usize,
    /// ffprobe index of the main video stream (used to select it again for
    /// the first-frame side-data probe; cover art can be `v:0` in some MKV).
    pub stream_index: Option<u32>,
    /// Container name as ffprobe reports it ("matroska,webm").
    pub format_name: String,
    /// File size in bytes, when the probe exposes it.
    pub file_size_bytes: Option<u64>,
    /// Decoder profile of the main video stream ("Main 10@L5.1@High").
    pub profile: Option<String>,
    /// ffprobe `field_order`: "progressive", "tt", "bb"...
    pub field_order: Option<String>,
    /// Pixel aspect ratio ("1:1" means square pixels).
    pub sample_aspect_ratio: Option<String>,
    /// Audio tracks, in stream order.
    pub audio: Vec<Track>,
    /// Subtitle tracks, in stream order.
    pub subtitles: Vec<Track>,
    /// Chapters: empty when the file has none.
    pub chapters: Vec<Chapter>,
    /// Container-level tags, sorted by key (title, encoder, muxing app...).
    pub format_tags: Vec<(String, String)>,
}

/// One audio or subtitle track, as the Video page lists it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    pub index: u32,
    pub codec: String,
    /// Decoder profile when ffprobe reports one ("DTS-HD MA", "HE-AAC"...).
    pub profile: Option<String>,
    /// ISO language tag from the container ("fre", "eng"...).
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
    /// Audio only.
    pub channels: Option<u32>,
    /// Audio only, Hz.
    pub sample_rate: Option<u32>,
    pub bit_rate_kbps: Option<u64>,
    /// This stream's own length in seconds when the container reports one
    /// (Matroska and MP4 do; some MPEG-TS streams do not). The audio pass
    /// turns ffmpeg's live `time=` positions into a percentage with it.
    pub duration_secs: Option<f64>,
}

impl Track {
    /// "fre - DTS-HD MA 5.1 channels" style one-liner.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(lang) = &self.language {
            parts.push(lang.clone());
        }
        parts.push(self.codec.clone());
        if let Some(p) = &self.profile {
            parts.push(p.clone());
        }
        if let Some(ch) = self.channels {
            parts.push(format!("{ch} ch"));
        }
        if let Some(sr) = self.sample_rate {
            parts.push(format!("{} kHz", sr / 1000));
        }
        if let Some(kbps) = self.bit_rate_kbps {
            parts.push(format!("{kbps} kb/s"));
        }
        let mut line = parts.join(" - ");
        if let Some(title) = &self.title {
            line.push_str(&format!("  \"{title}\""));
        }
        let mut flags = String::new();
        if self.default {
            flags.push_str(" default");
        }
        if self.forced {
            flags.push_str(" forced");
        }
        if !flags.is_empty() {
            line.push_str(&format!(" ({})", flags.trim()));
        }
        line
    }
}

/// One chapter: start time and title.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chapter {
    pub start_secs: f64,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HdrInfo {
    /// PQ transfer + bt2020 primaries (HDR10 compatible image).
    pub hdr10: bool,
    /// HLG transfer.
    pub hlg: bool,
    /// HDR10+ dynamic metadata side data detected (stream or frame level:
    /// some MKV only carry it in the decoded frames).
    pub hdr10_plus: bool,
    /// Dolby Vision profile from the "DOVI configuration record".
    pub dovi_profile: Option<u8>,
    /// Raw Dolby Vision RPU side data seen in the decoded frames (profile
    /// unknown: MKV without a DOVI configuration record).
    pub dovi_rpu_present: bool,
    /// dv_bl_signal_compatibility_id (1 = HDR10 compatible base layer).
    pub dovi_bl_compatibility: Option<u8>,
    /// HDR10 static mastering display metadata (frame side data, CTA-861.3
    /// code values). Needs the extra first-frame ffprobe call.
    pub mastering: Option<MasteringDisplay>,
    /// MaxCLL / MaxFALL in cd/m² (0 when the source does not carry them).
    pub max_cll: u16,
    pub max_fall: u16,
}

/// HDR10 mastering display metadata, raw CTA-861.3 code values:
/// display primaries and white point are in units of 0.00002, luminance
/// values in units of 0.0001 cd/m² (MaxCLL/MaxFALL are plain cd/m²).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MasteringDisplay {
    pub r_x: u16,
    pub r_y: u16,
    pub g_x: u16,
    pub g_y: u16,
    pub b_x: u16,
    pub b_y: u16,
    pub wp_x: u16,
    pub wp_y: u16,
    pub min_luminance: u32,
    pub max_luminance: u32,
}

impl MasteringDisplay {
    /// Plausibility screen for raw code values: streams can carry a
    /// "nothing configured" mastering block (primaries and white point
    /// all at the 0xFFFF sentinel, luminances that do not follow it),
    /// and ffprobe also mislabels HDR10+ (SMPTE 2094-10) metadata
    /// entries as `Mastering display metadata` - both show up in the
    /// first-frame side data (user report 2026-12-13: the encoder
    /// clipped primaries of 1.3107 to 1.0 and the file said
    /// `min 1342.1773 / max 0`). A real ST 2086 block has coordinates
    /// inside 0..1 and luminances inside 1..10000 cd/m², min < max.
    /// Implausible blocks are dropped so the probe can read a deeper
    /// frame instead of shipping garbage to the encoder.
    pub(crate) fn is_plausible(&self) -> bool {
        let coords = [
            self.r_x, self.r_y, self.g_x, self.g_y, self.b_x, self.b_y, self.wp_x, self.wp_y,
        ];
        // Codes are units of 0.00002: 50000 is 1.0, and 0 means unset.
        if coords.iter().any(|&c| c == 0 || c > 50_000) {
            return false;
        }
        // Luminance codes are units of 0.0001 cd/m².
        (10_000..=100_000_000).contains(&self.max_luminance)
            && self.min_luminance > 0
            && self.min_luminance < self.max_luminance
    }
}

impl HdrInfo {
    /// Dolby Vision Profile 5: the pixels live in Dolby Vision's own
    /// (Theatre) color space - not PQ, not anything standard. An AV1
    /// re-encode without a pixel remap cannot reproduce its colors, so
    /// the app warns and skips the DV layer instead of embedding
    /// metadata onto unconverted pixels (AGENTS.md item 30).
    pub fn dovi_p5(&self) -> bool {
        self.dovi_profile == Some(5)
    }

    /// Short label for the source card.
    pub fn label(&self) -> &'static str {
        if self.dovi_profile.is_some() && self.hdr10 {
            "HDR - Dolby Vision (HDR10 compatible)"
        } else if self.dovi_profile.is_some() {
            "HDR - Dolby Vision"
        } else if self.dovi_rpu_present {
            // The per-frame RPU without the container's configuration
            // record (remuxed MKV, stream-cut MP4): profile unknown.
            "HDR - Dolby Vision (RPU in stream)"
        } else if self.hdr10_plus {
            "HDR10+"
        } else if self.hdr10 {
            "HDR10"
        } else if self.hlg {
            "HLG"
        } else {
            "SDR"
        }
    }
}

impl VideoInfo {
    /// "Dolby Vision P7" when present, for the card badge.
    pub fn dovi_label(&self) -> Option<String> {
        self.hdr.dovi_profile.map(|p| format!("Dolby Vision P{p}"))
    }

    /// Chroma subsampling of the main video, read from the pixel format.
    pub fn chroma(&self) -> &'static str {
        chroma_subsampling(&self.pix_fmt)
    }

    /// Where the chroma sample sits, in words ("co-sited (top left)") - the
    /// `chroma_location` of the source, nothing to do with the subsampling.
    /// `None` when the file does not state it: the page then shows no claim
    /// rather than ffmpeg's internal guess.
    pub fn chroma_siting_label(&self) -> Option<&'static str> {
        chroma_siting_label(self.chroma_location.as_deref()?)
    }

    /// Display aspect ratio (pixels scaled by the sample aspect ratio),
    /// reduced to small numbers: "4:3" for anamorphic DVD, "16:9" for a
    /// normal file. The exact fraction - never snapped to a nearby standard
    /// ratio. `None` when no SAR is reported or it is not parseable.
    pub fn display_aspect(&self) -> Option<String> {
        let sar = self.sample_aspect_ratio.as_deref()?;
        let (num, den) = sar.split_once(':')?;
        let (mut a, mut b): (u64, u64) = (num.parse().ok()?, den.parse().ok()?);
        if a == 0 || b == 0 {
            return None;
        }
        // width * SAR, as a fraction, then reduce.
        a *= u64::from(self.width);
        b *= u64::from(self.height);
        let g = gcd(a, b);
        let (x, y) = (a / g, b / g);
        // Anything that needs four-digit numbers is noise, not a ratio.
        if x > 1000 || y > 1000 {
            return None;
        }
        Some(format!("{x}:{y}"))
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// `yuv420p10le` -> "4:2:0", `yuv444p` -> "4:4:4"... Unknown formats -> "?".
pub(crate) fn chroma_subsampling(pix_fmt: &str) -> &'static str {
    if pix_fmt.starts_with("gray") || pix_fmt.starts_with("mono") {
        "4:0:0 (gray)"
    } else if pix_fmt.starts_with("gbr") || pix_fmt.starts_with("rgb") || pix_fmt.starts_with("bgr")
    {
        "4:4:4 (RGB)"
    } else if pix_fmt.contains("444") {
        "4:4:4"
    } else if pix_fmt.contains("440") {
        "4:4:0"
    } else if pix_fmt.contains("422") {
        "4:2:2"
    } else if pix_fmt.contains("420") {
        "4:2:0"
    } else if pix_fmt.contains("411") {
        "4:1:1"
    } else if pix_fmt == "nv12" || pix_fmt == "nv21" {
        "4:2:0"
    } else {
        "?"
    }
}

/// ffprobe's `chroma_location` value -> words. ffmpeg names the sample
/// position after whichever of the two conventions the container follows:
/// "left" is MPEG-2 style (co-sited horizontally, mid-row), "topleft" JPEG
/// style (co-sited on both axes). Anything ffmpeg did not read from the
/// stream yields `None`, so the UI never states a position the file does not.
pub(crate) fn chroma_siting_label(value: &str) -> Option<&'static str> {
    Some(match value {
        "topleft" | "top_left" => "co-sited (top left)",
        "left" => "left (MPEG-2)",
        "top" => "top",
        "bottom" => "bottom",
        "center" => "centered",
        "center_guessed" => "centered (guessed)",
        "bicentric" => "bicentric",
        "bicentric_guessed" => "bicentric (guessed)",
        _ => return None,
    })
}

// ---- raw ffprobe shapes -------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct RawProbe {
    #[serde(default)]
    streams: Vec<RawStream>,
    format: Option<RawFormat>,
    #[serde(default)]
    chapters: Vec<RawChapter>,
}

#[derive(Debug, Deserialize, Default)]
struct RawStream {
    #[serde(default)]
    index: Option<u32>,
    codec_name: Option<String>,
    codec_type: Option<String>,
    /// Decoder profile ("Main 10", "DTS-HD MA"...) - only some codecs report it.
    profile: Option<String>,
    width: Option<u64>,
    height: Option<u64>,
    pix_fmt: Option<String>,
    color_range: Option<String>,
    color_space: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    field_order: Option<String>,
    sample_aspect_ratio: Option<String>,
    /// "topleft", "left", "center"... Absent when the container says nothing.
    chroma_location: Option<String>,
    channels: Option<u64>,
    sample_rate: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    nb_frames: Value,
    duration: Option<String>,
    disposition: Option<RawDisposition>,
    tags: Option<HashMap<String, String>>,
    #[serde(default)]
    side_data_list: Vec<Value>,
}

#[derive(Debug, Deserialize, Default)]
struct RawDisposition {
    attached_pic: Option<u32>,
    default: Option<u32>,
    forced: Option<u32>,
}

#[derive(Debug, Deserialize, Default)]
struct RawFormat {
    format_name: Option<String>,
    duration: Option<String>,
    bit_rate: Option<String>,
    /// File size in bytes (as a string, ffprobe style).
    size: Option<String>,
    tags: Option<HashMap<String, String>>,
}

#[derive(Debug, Deserialize, Default)]
struct RawChapter {
    start_time: Option<String>,
    tags: Option<HashMap<String, String>>,
}

// ---- parsing ------------------------------------------------------------

/// Turns one ffprobe audio or subtitle stream into a [`Track`].
fn to_track(s: &RawStream) -> Track {
    let tags = s.tags.clone().unwrap_or_default();
    let tag = |key: &str| non_empty(tags.get(key).cloned());
    Track {
        index: s.index.unwrap_or(0),
        codec: s.codec_name.clone().unwrap_or_else(|| "?".to_string()),
        profile: non_empty(s.profile.clone()),
        // "und" (undetermined) is noise on screen; MKV tags are usually
        // already three-letter ISO codes ("fre", "eng").
        language: tag("language").filter(|l| l != "und"),
        title: tag("title"),
        default: s.disposition.as_ref().and_then(|d| d.default) == Some(1),
        forced: s.disposition.as_ref().and_then(|d| d.forced) == Some(1),
        channels: s.channels.map(|c| c as u32),
        sample_rate: s.sample_rate.as_deref().and_then(|v| v.parse().ok()),
        bit_rate_kbps: s
            .bit_rate
            .as_deref()
            .and_then(|v| v.parse::<f64>().ok())
            .map(|bps| (bps / 1000.0).round() as u64),
        // A stream duration of 0 (or unparseable) is no claim at all.
        duration_secs: s
            .duration
            .as_deref()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|d| *d > 0.0),
    }
}

/// Builds a [`VideoInfo`] from ffprobe JSON text.
pub fn parse_ffprobe_json(text: &str) -> Result<VideoInfo> {
    let raw: RawProbe = serde_json::from_str(text).context("parsing ffprobe JSON output")?;

    let video = raw
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("video"))
        .filter(|s| s.disposition.as_ref().and_then(|d| d.attached_pic) != Some(1))
        .max_by_key(|s| (s.width.unwrap_or(0)).saturating_mul(s.height.unwrap_or(0)))
        .context("no video stream found")?;

    let audio: Vec<Track> = raw
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("audio"))
        .map(to_track)
        .collect();
    let subtitles: Vec<Track> = raw
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("subtitle"))
        .map(to_track)
        .collect();

    let pix_fmt = video.pix_fmt.clone().unwrap_or_default();
    let frame_count = value_as_u64(&video.nb_frames).or_else(|| {
        video
            .tags
            .as_ref()
            .and_then(|t| t.get("NUMBER_OF_FRAMES"))
            .and_then(|v| v.parse().ok())
    });

    let duration_secs = video
        .duration
        .as_deref()
        .and_then(|d| d.parse::<f64>().ok())
        .or_else(|| {
            video
                .tags
                .as_ref()
                .and_then(|t| t.get("DURATION"))
                .map(|d| parse_hms(d))
        })
        .or_else(|| {
            raw.format
                .as_ref()
                .and_then(|f| f.duration.as_ref())
                .and_then(|d| d.parse::<f64>().ok())
        })
        .unwrap_or(0.0);

    let bit_rate_kbps = raw
        .format
        .as_ref()
        .and_then(|f| f.bit_rate.as_ref())
        .and_then(|v| v.parse::<f64>().ok())
        .or_else(|| {
            video
                .tags
                .as_ref()
                .and_then(|t| t.get("BPS"))
                .and_then(|v| v.parse::<f64>().ok())
        })
        .map(|bps| (bps / 1000.0).round() as u64);

    let transfer = video.color_transfer.as_deref().unwrap_or("");
    let primaries = video.color_primaries.as_deref().unwrap_or("");

    let mut hdr = HdrInfo {
        hdr10: transfer == "smpte2084" && primaries == "bt2020",
        hlg: transfer == "arib-std-b67",
        ..Default::default()
    };
    for side in &video.side_data_list {
        let kind = side
            .get("side_data_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind == "DOVI configuration record" {
            hdr.dovi_profile = side.get("dv_profile").and_then(value_as_u8);
            hdr.dovi_bl_compatibility = side
                .get("dv_bl_signal_compatibility_id")
                .and_then(value_as_u8);
        } else if kind.contains("HDR10+") {
            hdr.hdr10_plus = true;
        }
    }

    let color = [
        video.color_space.as_deref(),
        video.color_transfer.as_deref(),
        video.color_primaries.as_deref(),
        video.color_range.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" / ");

    let mut format_tags: Vec<(String, String)> = raw
        .format
        .as_ref()
        .and_then(|f| f.tags.clone())
        .unwrap_or_default()
        .into_iter()
        .collect();
    format_tags.sort_by_key(|(key, _)| key.to_lowercase());

    let chapters = raw
        .chapters
        .iter()
        .map(|c| Chapter {
            start_secs: c.start_time.as_deref().map(parse_hms).unwrap_or(0.0),
            title: c
                .tags
                .as_ref()
                .and_then(|t| t.get("title"))
                .filter(|s| !s.is_empty())
                .cloned(),
        })
        .collect();

    Ok(VideoInfo {
        codec: video.codec_name.clone().unwrap_or_else(|| "?".to_string()),
        width: video.width.unwrap_or(0) as u32,
        height: video.height.unwrap_or(0) as u32,
        pix_fmt: pix_fmt.clone(),
        bit_depth: bit_depth_from_pix_fmt(&pix_fmt),
        fps: parse_rate(video.avg_frame_rate.as_deref())
            .or_else(|| parse_rate(video.r_frame_rate.as_deref()))
            .unwrap_or(0.0),
        duration_secs,
        frame_count,
        bit_rate_kbps,
        color,
        color_primaries: non_empty(video.color_primaries.clone()),
        color_transfer: non_empty(video.color_transfer.clone()),
        color_matrix: non_empty(video.color_space.clone()),
        color_range: non_empty(video.color_range.clone()),
        hdr,
        audio_streams: audio.len(),
        stream_index: video.index,
        format_name: raw
            .format
            .as_ref()
            .and_then(|f| f.format_name.clone())
            .unwrap_or_default(),
        file_size_bytes: raw
            .format
            .as_ref()
            .and_then(|f| f.size.as_ref())
            .and_then(|v| v.parse().ok()),
        profile: non_empty(video.profile.clone()),
        field_order: non_empty(video.field_order.clone()),
        sample_aspect_ratio: non_empty(video.sample_aspect_ratio.clone()),
        chroma_location: non_empty(video.chroma_location.clone()),
        audio,
        subtitles,
        chapters,
        format_tags,
    })
}

/// ffprobe sometimes emits "unknown"/"unspecified" or empty strings for
/// missing color metadata: normalize all of that to None.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty() && v != "unknown" && v != "unspecified" && v != "reserved")
}

/// What the first-frame side-data probe learns (one decoded frame): the
/// HDR10 static metadata plus the dynamic-layer presence. HDR10+ and the
/// raw Dolby Vision RPU live in the *frame* side data (decoded SEI/NAL),
/// so some MKV - those without a DOVI configuration record - are only
/// detectable here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameHdr {
    pub mastering: Option<MasteringDisplay>,
    /// `(MaxCLL, MaxFALL)` in cd/m².
    pub light: Option<(u16, u16)>,
    pub hdr10_plus: bool,
    pub dovi_rpu_present: bool,
    /// The frame carried a mastering or content-light block with
    /// placeholder values (see [`MasteringDisplay::is_plausible`]) that
    /// was skipped: the real one usually sits a few frames in, which is
    /// what makes a deeper frame worth probing.
    pub skipped_placeholder: bool,
}

/// Parses the output of
/// `ffprobe -select_streams v:0 -read_intervals "%+#1" -show_frames
///  -show_entries frame=side_data_list -print_format json`
/// Failures are never fatal: everything stays None/false.
pub fn parse_first_frame_side_data(text: &str) -> FrameHdr {
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return FrameHdr::default(),
    };
    let mut out = FrameHdr::default();
    if let Some(frames) = value.get("frames").and_then(Value::as_array) {
        for frame in frames {
            let Some(sides) = frame.get("side_data_list").and_then(Value::as_array) else {
                continue;
            };
            for side in sides {
                let kind = side
                    .get("side_data_type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if kind == "Mastering display metadata" {
                    let coord = |key: &str| side_frac_code(side, key, COORD_UNIT);
                    let md = MasteringDisplay {
                        r_x: coord("red_x").min(u16::MAX as u64) as u16,
                        r_y: coord("red_y").min(u16::MAX as u64) as u16,
                        g_x: coord("green_x").min(u16::MAX as u64) as u16,
                        g_y: coord("green_y").min(u16::MAX as u64) as u16,
                        b_x: coord("blue_x").min(u16::MAX as u64) as u16,
                        b_y: coord("blue_y").min(u16::MAX as u64) as u16,
                        wp_x: coord("white_point_x").min(u16::MAX as u64) as u16,
                        wp_y: coord("white_point_y").min(u16::MAX as u64) as u16,
                        min_luminance: side_frac_code(side, "min_luminance", LUMA_UNIT)
                            .min(u32::MAX as u64) as u32,
                        max_luminance: side_frac_code(side, "max_luminance", LUMA_UNIT)
                            .min(u32::MAX as u64) as u32,
                    };
                    // First plausible block wins, never last: streams
                    // prefix placeholder blocks, and an HDR10+ entry
                    // mislabeled as this type used to overwrite the real
                    // values (the 2026-12-13 report).
                    if md.is_plausible() {
                        if out.mastering.is_none() {
                            out.mastering = Some(md);
                        }
                    } else {
                        out.skipped_placeholder = true;
                    }
                } else if kind == "Content light level metadata" {
                    let max_content = side.get("max_content").and_then(value_as_u64).unwrap_or(0);
                    let max_average = side.get("max_average").and_then(value_as_u64).unwrap_or(0);
                    if max_content >= 65535 && max_average >= 65535 {
                        // The 0xFFFF/0xFFFF placeholder pair.
                        out.skipped_placeholder = true;
                    } else if max_content > 0 || max_average > 0 {
                        out.light
                            .get_or_insert((max_content as u16, max_average as u16));
                    }
                } else if kind.contains("HDR10+") {
                    // "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)" (new
                    // ffmpeg) and older spellings all contain the tag.
                    out.hdr10_plus = true;
                } else if kind == "Dolby Vision RPU Data" {
                    out.dovi_rpu_present = true;
                }
            }
        }
    }
    out
}

/// Coordinates are CTA-861.3 codes in units of 0.00002 (50 000 = 1.0),
/// luminances in units of 0.0001 cd/m² - the units [`MasteringDisplay`]
/// stores.
const COORD_UNIT: f64 = 50_000.0;
const LUMA_UNIT: f64 = 10_000.0;

/// Reads one mastering-display value and returns it in the code unit the
/// struct stores.
///
/// ffprobe prints these values as rationals, in **two shapes** depending on
/// how the demuxer filled the block (measured with the bundled ffmpeg 8.1.2
/// on two files of the same family):
///
/// * the raw code over its unit - `"35400/50000"`, `"10000000/10000"`
///   (Riddick-ORIG.mkv, See-ORIG.mkv);
/// * the real value with a power-of-two denominator - `"11878269/16777216"`
///   (= 0.7080) and `"250/1"` (= 250 cd/m²) (Hope-ORIG.mkv).
///
/// Taking the numerator alone is right for the first shape and wrong for the
/// second: every coordinate ends on the 65535 clamp, `is_plausible` then
/// rejects the whole block, and a filtered HDR10 encode loses its mastering
/// display while the page says "none found" for a file that carries it
/// (measured 2026-12-21). Evaluating the fraction and re-scaling to the unit
/// is right for both: `35400/50000 × 50000 = 35400` and
/// `11878269/16777216 × 50000 = 35400`.
fn side_frac_code(side: &Value, key: &str, unit: f64) -> u64 {
    let value = match side.get(key) {
        Some(Value::String(text)) => rational_value(text),
        // Some builds print a bare number; it is the real value, like the
        // reduced fraction above.
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    };
    let Some(value) = value else { return 0 };
    let code = (value * unit).round();
    if !code.is_finite() || code < 0.0 {
        return 0;
    }
    code.min(u64::MAX as f64) as u64
}

/// `"N/D"` or `"N"` as a real number; `None` when a part is not a number and
/// for `N/0`, the way ffmpeg spells an unset rational.
fn rational_value(text: &str) -> Option<f64> {
    let (num, den) = match text.split_once('/') {
        Some((n, d)) => (n.trim().parse::<f64>().ok()?, d.trim().parse::<f64>().ok()?),
        None => (text.trim().parse::<f64>().ok()?, 1.0),
    };
    if den == 0.0 || !num.is_finite() || !den.is_finite() {
        return None;
    }
    Some(num / den)
}

/// `yuv420p10le` -> 10, `yuv420p` -> 8.
pub(crate) fn bit_depth_from_pix_fmt(pix_fmt: &str) -> u8 {
    let digits: String = pix_fmt
        .trim_end_matches("le")
        .trim_end_matches("be")
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse().unwrap_or(8)
}

/// "24000/1001" -> 23.976, "25" -> 25.0; None for "0/0" or invalid.
pub(crate) fn parse_rate(text: Option<&str>) -> Option<f64> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    if let Some((num, den)) = text.split_once('/') {
        let num: f64 = num.parse().ok()?;
        let den: f64 = den.parse().ok()?;
        if den == 0.0 {
            return None;
        }
        return Some(num / den);
    }
    text.parse().ok().filter(|v: &f64| *v > 0.0)
}

/// "00:00:47.631000000" -> 47.631.
fn parse_hms(text: &str) -> f64 {
    let mut seconds = 0.0;
    for part in text.split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().unwrap_or(0.0);
    }
    seconds
}

fn value_as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn value_as_u8(v: &Value) -> Option<u8> {
    value_as_u64(v).map(|n| n as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed real output (Sample.mkv = DV P7.6 4K HEVC 10-bit HDR).
    const SAMPLE_MKV: &str = r#"{
        "streams": [
            {
                "index": 0,
                "codec_name": "hevc",
                "profile": "Main 10",
                "codec_type": "video",
                "width": 3840,
                "height": 2160,
                "pix_fmt": "yuv420p10le",
                "color_range": "tv",
                "color_space": "bt2020nc",
                "color_transfer": "smpte2084",
                "color_primaries": "bt2020",
                "avg_frame_rate": "24000/1001",
                "time_base": "1/1000",
                "field_order": "progressive",
                "sample_aspect_ratio": "1:1",
                "disposition": { "default": 1, "attached_pic": 0 },
                "tags": {
                    "BPS": "84973119",
                    "DURATION": "00:00:47.631000000",
                    "NUMBER_OF_FRAMES": "1142"
                },
                "side_data_list": [
                    {
                        "side_data_type": "DOVI configuration record",
                        "dv_version_major": 1,
                        "dv_version_minor": 0,
                        "dv_profile": 7,
                        "dv_bl_signal_compatibility_id": 6
                    }
                ]
            },
            {
                "index": 2,
                "codec_name": "dts",
                "profile": "DTS-HD MA",
                "codec_type": "audio",
                "channels": 6,
                "sample_rate": "48000",
                "bit_rate": "3891000",
                "disposition": { "default": 1, "forced": 0 },
                "tags": { "language": "eng", "title": "Commentary" }
            },
            {
                "index": 3,
                "codec_name": "srt",
                "codec_type": "subtitle",
                "disposition": { "default": 0, "forced": 1 },
                "tags": { "language": "und" }
            },
            {
                "index": 9,
                "codec_name": "mjpeg",
                "codec_type": "video",
                "width": 640,
                "height": 480,
                "disposition": { "attached_pic": 1 }
            }
        ],
        "chapters": [
            {
                "start_time": "00:00:00.000000",
                "tags": { "title": "Opening" }
            },
            {
                "start_time": "00:00:12.500000"
            }
        ],
        "format": {
            "format_name": "matroska,webm",
            "duration": "47.648000",
            "bit_rate": "95963288",
            "size": "571443200",
            "tags": {
                "ENCODER": "mkvmerge v86.0 ('Under Water') 64-bit",
                "TITLE": "Sample"
            }
        }
    }"#;

    #[test]
    fn parses_real_dv_sample() {
        let info = parse_ffprobe_json(SAMPLE_MKV).unwrap();
        assert_eq!(info.codec, "hevc");
        assert_eq!((info.width, info.height), (3840, 2160));
        assert_eq!(info.bit_depth, 10);
        assert!((info.fps - 23.976).abs() < 0.001);
        assert_eq!(info.frame_count, Some(1142));
        assert!((info.duration_secs - 47.631).abs() < 0.001);
        assert_eq!(info.audio_streams, 1);
        assert!(info.hdr.hdr10);
        assert_eq!(info.hdr.dovi_profile, Some(7));
        assert_eq!(info.hdr.dovi_bl_compatibility, Some(6));
        assert!(!info.hdr.hdr10_plus);
        assert_eq!(info.dovi_label().as_deref(), Some("Dolby Vision P7"));
        assert_eq!(info.hdr.label(), "HDR - Dolby Vision (HDR10 compatible)");
    }

    #[test]
    fn reads_the_detail_fields() {
        let info = parse_ffprobe_json(SAMPLE_MKV).unwrap();
        assert_eq!(info.format_name, "matroska,webm");
        assert_eq!(info.file_size_bytes, Some(571_443_200));
        assert_eq!(info.profile.as_deref(), Some("Main 10"));
        assert_eq!(info.field_order.as_deref(), Some("progressive"));
        assert_eq!(info.sample_aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(info.chroma(), "4:2:0");
        assert_eq!(info.display_aspect().as_deref(), Some("16:9"));
        // Container tags arrive sorted by key.
        assert_eq!(
            info.format_tags,
            vec![
                (
                    "ENCODER".to_string(),
                    "mkvmerge v86.0 ('Under Water') 64-bit".to_string()
                ),
                ("TITLE".to_string(), "Sample".to_string()),
            ]
        );
    }

    #[test]
    fn lists_audio_and_subtitle_tracks() {
        let info = parse_ffprobe_json(SAMPLE_MKV).unwrap();
        assert_eq!(info.audio.len(), 1);
        let audio = &info.audio[0];
        assert_eq!((audio.index, audio.codec.as_str()), (2, "dts"));
        assert_eq!(audio.profile.as_deref(), Some("DTS-HD MA"));
        assert_eq!(audio.language.as_deref(), Some("eng"));
        assert_eq!(audio.title.as_deref(), Some("Commentary"));
        assert_eq!((audio.channels, audio.sample_rate), (Some(6), Some(48_000)));
        assert_eq!(audio.bit_rate_kbps, Some(3891));
        assert!(audio.default);
        assert!(!audio.forced);
        assert_eq!(
            audio.describe(),
            "eng - dts - DTS-HD MA - 6 ch - 48 kHz - 3891 kb/s  \"Commentary\" (default)"
        );

        assert_eq!(info.subtitles.len(), 1);
        let sub = &info.subtitles[0];
        assert_eq!((sub.index, sub.codec.as_str()), (3, "srt"));
        // "und" (undetermined) is dropped, the forced flag is kept.
        assert_eq!(sub.language, None);
        assert!(sub.forced && !sub.default);

        assert_eq!(info.audio_streams, 1);
    }

    #[test]
    fn reads_chapters() {
        let info = parse_ffprobe_json(SAMPLE_MKV).unwrap();
        assert_eq!(info.chapters.len(), 2);
        assert_eq!(info.chapters[0].title.as_deref(), Some("Opening"));
        assert!((info.chapters[1].start_secs - 12.5).abs() < 0.001);
        assert_eq!(info.chapters[1].title, None);
    }

    #[test]
    fn missing_details_stay_empty() {
        // An old file probed without -show_chapters, no SAR, no tags: every
        // new field must simply be absent, never a parse error.
        let json = r#"{
            "streams": [{
                "index": 0,
                "codec_name": "mpeg2video",
                "codec_type": "video",
                "width": 720,
                "height": 576,
                "pix_fmt": "yuv420p",
                "avg_frame_rate": "25/1"
            }]
        }"#;
        let info = parse_ffprobe_json(json).unwrap();
        assert_eq!(info.format_name, "");
        assert_eq!(info.file_size_bytes, None);
        assert_eq!(info.profile, None);
        assert_eq!(info.display_aspect(), None);
        assert!(info.chapters.is_empty() && info.format_tags.is_empty());
        assert!(info.audio.is_empty() && info.subtitles.is_empty());
    }

    #[test]
    fn anamorphic_pixels_give_the_display_ratio() {
        // DVD PAL 4:3: 704x576 with 12:11 pixels -> exactly 4:3.
        let json = r#"{
            "streams": [{
                "index": 0,
                "codec_name": "mpeg2video",
                "codec_type": "video",
                "width": 704,
                "height": 576,
                "sample_aspect_ratio": "12:11",
                "pix_fmt": "yuv420p"
            }]
        }"#;
        let info = parse_ffprobe_json(json).unwrap();
        assert_eq!(info.display_aspect().as_deref(), Some("4:3"));

        // The number is the exact reduced ratio, never a "close" standard
        // one: 720x576 with 16:11 pixels really is 20:11 (1.82), which a
        // player shows on a 16:9 screen.
        let json = json.replace("704", "720").replace("12:11", "16:11");
        let info = parse_ffprobe_json(&json).unwrap();
        assert_eq!(info.display_aspect().as_deref(), Some("20:11"));
    }

    #[test]
    fn chroma_from_pixel_formats() {
        assert_eq!(chroma_subsampling("yuv420p"), "4:2:0");
        assert_eq!(chroma_subsampling("yuv420p10le"), "4:2:0");
        assert_eq!(chroma_subsampling("yuva444p"), "4:4:4");
        assert_eq!(chroma_subsampling("yuv422p10be"), "4:2:2");
        assert_eq!(chroma_subsampling("nv12"), "4:2:0");
        assert_eq!(chroma_subsampling("gbrp10le"), "4:4:4 (RGB)");
        assert_eq!(chroma_subsampling("gray16le"), "4:0:0 (gray)");
        assert_eq!(chroma_subsampling("whatever"), "?");
    }

    #[test]
    fn ignores_attached_cover_art() {
        // mjpeg 640x480 attached_pic must not win over the main video.
        let info = parse_ffprobe_json(SAMPLE_MKV).unwrap();
        assert_eq!(info.width, 3840);
    }

    #[test]
    fn sdr_file_without_side_data() {
        let json = r#"{
            "streams": [{
                "codec_name": "h264", "codec_type": "video",
                "width": 1920, "height": 1080, "pix_fmt": "yuv420p",
                "color_transfer": "bt709", "color_primaries": "bt709",
                "avg_frame_rate": "25/1"
            }],
            "format": { "duration": "120.5", "bit_rate": "5000000" }
        }"#;
        let info = parse_ffprobe_json(json).unwrap();
        assert_eq!(info.bit_depth, 8);
        assert_eq!(info.fps, 25.0);
        assert_eq!(info.frame_count, None);
        assert!(!info.hdr.hdr10 && info.hdr.dovi_profile.is_none());
        assert_eq!(info.hdr.label(), "SDR");
        assert_eq!(info.bit_rate_kbps, Some(5000));
    }

    #[test]
    fn bit_depth_and_rates() {
        assert_eq!(bit_depth_from_pix_fmt("yuv420p"), 8);
        assert_eq!(bit_depth_from_pix_fmt("yuv420p10le"), 10);
        assert_eq!(bit_depth_from_pix_fmt("yuv420p12be"), 12);
        assert_eq!(parse_rate(Some("24000/1001")).unwrap(), 23.976023976023978);
        assert_eq!(parse_rate(Some("0/0")), None);
        assert_eq!(parse_rate(Some("")), None);
        assert_eq!(parse_rate(None), None);
        assert!((parse_hms("01:02:03.5") - 3723.5).abs() < 1e-6);
    }

    #[test]
    fn rpu_record_without_configuration_labelled() {
        // The stream-cut case: frame RPU data, no DOVI configuration record.
        let h = HdrInfo {
            dovi_rpu_present: true,
            ..Default::default()
        };
        assert_eq!(h.label(), "HDR - Dolby Vision (RPU in stream)");
        // A profile record wins over the RPU-only spelling.
        let with_profile = HdrInfo {
            dovi_rpu_present: true,
            dovi_profile: Some(5),
            ..Default::default()
        };
        assert_eq!(with_profile.label(), "HDR - Dolby Vision");
    }

    #[test]
    fn only_profile_5_is_the_pixel_space_case() {
        let p5 = HdrInfo {
            dovi_profile: Some(5),
            ..Default::default()
        };
        assert!(p5.dovi_p5());
        // P7/P8 carry real HDR pixels: no warning, the layer re-embeds.
        for p in [7u8, 8, 0] {
            let other = HdrInfo {
                dovi_profile: Some(p),
                ..Default::default()
            };
            assert!(!other.dovi_p5(), "profile {p} must not gate");
        }
        // RPU present but the profile unknown: not yet a P5 verdict (the
        // extraction itself still checks the real profile).
        let unknown = HdrInfo {
            dovi_rpu_present: true,
            ..Default::default()
        };
        assert!(!unknown.dovi_p5());
    }

    #[test]
    fn hdr10plus_detected() {
        let json = r#"{
            "streams": [{
                "codec_name": "hevc", "codec_type": "video",
                "width": 3840, "height": 2160, "pix_fmt": "yuv420p10le",
                "color_transfer": "smpte2084", "color_primaries": "bt2020",
                "avg_frame_rate": "24000/1001",
                "side_data_list": [
                    { "side_data_type": "HDR10+ video", "maximum_luminance": 1000 }
                ]
            }],
            "format": {}
        }"#;
        let info = parse_ffprobe_json(json).unwrap();
        assert!(info.hdr.hdr10_plus);
        assert_eq!(info.hdr.label(), "HDR10+");
    }

    #[test]
    fn first_frame_side_data_parses_mastering_and_light() {
        // Real shape of the ffprobe output (rational strings, numerators are
        // the raw CTA-861.3 code values).
        let json = r#"{
            "frames": [{
                "side_data_list": [
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "35400/50000", "red_y": "14600/50000",
                        "green_x": "8500/50000", "green_y": "39850/50000",
                        "blue_x": "6550/50000", "blue_y": "2300/50000",
                        "white_point_x": "15635/50000", "white_point_y": "16450/50000",
                        "min_luminance": "1/10000", "max_luminance": "10000000/10000"
                    },
                    {
                        "side_data_type": "Content light level metadata",
                        "max_content": 600, "max_average": 180
                    },
                    { "side_data_type": "Dolby Vision RPU Data" }
                ]
            }]
        }"#;
        let out = parse_first_frame_side_data(json);
        let md = out.mastering.unwrap();
        assert_eq!((md.r_x, md.r_y), (35400, 14600));
        assert_eq!((md.g_x, md.g_y), (8500, 39850));
        assert_eq!((md.b_x, md.b_y), (6550, 2300));
        assert_eq!((md.wp_x, md.wp_y), (15635, 16450));
        assert_eq!((md.min_luminance, md.max_luminance), (1, 10000000));
        assert_eq!(out.light, Some((600, 180)));
        // The RPU entry only sets the presence flag.
        assert!(out.dovi_rpu_present);
        assert!(!out.hdr10_plus);
    }

    /// The second rational shape, captured verbatim from the bundled ffprobe
    /// on `Test-samples\Hope-ORIG.mkv` (2026-12-21): the same block as in the
    /// test above, printed as the real value over a power-of-two denominator.
    /// Reading numerators alone here put every coordinate on the 65535 clamp
    /// and the whole block was dropped as a "placeholder" - the Video page
    /// listed no mastering luminance, the HDR page said "none found", and a
    /// filtered encode of this file would have sent no `--mastering-display`
    /// at all. The file always carried it.
    #[test]
    fn first_frame_side_data_reads_the_reduced_fraction_shape() {
        let json = r#"{
            "frames": [{
                "side_data_list": [
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "11878269/16777216", "red_y": "4898947/16777216",
                        "green_x": "11408507/67108864", "green_y": "13371441/16777216",
                        "blue_x": "8791261/67108864", "blue_y": "12348031/268435456",
                        "white_point_x": "10492471/33554432", "white_point_y": "689963/2097152",
                        "min_luminance": "13421773/268435456", "max_luminance": "250/1"
                    },
                    {
                        "side_data_type": "Content light level metadata",
                        "max_content": 250, "max_average": 100
                    }
                ]
            }]
        }"#;
        let out = parse_first_frame_side_data(json);
        // The same codes the "35400/50000" shape yields for this film.
        let md = out.mastering.expect("the block must not be dropped");
        assert_eq!((md.r_x, md.r_y), (35400, 14600));
        assert_eq!((md.g_x, md.g_y), (8500, 39850));
        assert_eq!((md.b_x, md.b_y), (6550, 2300));
        assert_eq!((md.wp_x, md.wp_y), (15635, 16450));
        // 0.05 and 250 cd/m2 in units of 0.0001.
        assert_eq!((md.min_luminance, md.max_luminance), (500, 2_500_000));
        assert_eq!(out.light, Some((250, 100)));
        assert!(!out.skipped_placeholder);
    }

    /// An unset rational (`N/0`, ffmpeg's own spelling) and a value that is
    /// not a number at all read as 0 - which `is_plausible` then rejects,
    /// exactly like a "nothing configured" block.
    #[test]
    fn side_values_that_are_not_numbers_read_as_zero() {
        let json = r#"{
            "frames": [{
                "side_data_list": [
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "0/0", "red_y": "abc",
                        "green_x": "11408507/67108864", "green_y": "13371441/16777216",
                        "blue_x": "8791261/67108864", "blue_y": "12348031/268435456",
                        "white_point_x": "10492471/33554432", "white_point_y": "689963/2097152",
                        "min_luminance": "13421773/268435456", "max_luminance": "250/1"
                    }
                ]
            }]
        }"#;
        let out = parse_first_frame_side_data(json);
        assert!(out.mastering.is_none());
        assert!(out.skipped_placeholder);
    }

    #[test]
    fn first_frame_side_data_detects_hdr10plus() {
        // Shape of Sample2.mkv: HDR10+ (and a DV RPU) carried in the
        // decoded frames only - the stream side data is empty there.
        let json = r#"{
            "frames": [{
                "side_data_list": [
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "34000/50000", "red_y": "16000/50000",
                        "green_x": "13250/50000", "green_y": "34500/50000",
                        "blue_x": "7500/50000", "blue_y": "3000/50000",
                        "white_point_x": "15635/50000", "white_point_y": "16450/50000",
                        "min_luminance": "50/10000", "max_luminance": "10000000/10000"
                    },
                    {
                        "side_data_type": "Content light level metadata",
                        "max_content": 574, "max_average": 294
                    },
                    {
                        "side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)",
                        "application version": 1, "num_windows": 1
                    },
                    { "side_data_type": "Dolby Vision RPU Data" }
                ]
            }]
        }"#;
        let out = parse_first_frame_side_data(json);
        assert!(out.hdr10_plus);
        assert!(out.dovi_rpu_present);
        assert_eq!(out.light, Some((574, 294)));
        assert!(out.mastering.is_some());
    }

    #[test]
    fn first_frame_side_data_tolerates_missing_data() {
        // SDR file: no side data at all, and never a panic on bad JSON.
        let out = parse_first_frame_side_data(r#"{"frames": [{"side_data_list": []}]}"#);
        assert!(out.mastering.is_none());
        assert!(out.light.is_none());
        assert!(!out.hdr10_plus && !out.dovi_rpu_present);
        let out = parse_first_frame_side_data("not json");
        assert!(out.mastering.is_none());
        assert!(out.light.is_none());
    }

    #[test]
    fn mastering_plausibility_accepts_real_and_rejects_placeholders() {
        // BT.2020 on a 1000-nit mastering monitor (the Sample.mkv block).
        let real = MasteringDisplay {
            r_x: 35400,
            r_y: 14600,
            g_x: 8500,
            g_y: 39850,
            b_x: 6550,
            b_y: 2300,
            wp_x: 15635,
            wp_y: 16450,
            min_luminance: 1,
            max_luminance: 10_000_000,
        };
        assert!(real.is_plausible());
        // The "nothing configured" primaries pair (0xFFFF = 1.3107), the
        // exact garbage the 2026-12-13 report shipped to the encoder.
        let mut sentinel = real;
        sentinel.r_x = 65535;
        assert!(!sentinel.is_plausible());
        // A coordinate code of 0 means unset.
        let mut zeroed = real;
        zeroed.g_y = 0;
        assert!(!zeroed.is_plausible());
        // 134217.73 cd/m² max: beyond any mastering monitor (10000 cap).
        let mut bright = real;
        bright.max_luminance = 1_342_177_300;
        assert!(!bright.is_plausible());
        // min >= max is nonsense ("min 1342.1773, max 0").
        let mut flipped = real;
        flipped.min_luminance = flipped.max_luminance;
        assert!(!flipped.is_plausible());
        // A u64 numerator too big for the field clamps to an implausible
        // value instead of truncating into the sane range.
        let huge = r#"{
            "frames": [{
                "side_data_list": [{
                    "side_data_type": "Mastering display metadata",
                    "red_x": "34000/50000", "red_y": "16000/50000",
                    "green_x": "13250/50000", "green_y": "34500/50000",
                    "blue_x": "7500/50000", "blue_y": "3000/50000",
                    "white_point_x": "15635/50000", "white_point_y": "16450/50000",
                    "min_luminance": "50/10000", "max_luminance": "4295032832/10000"
                }]
            }]
        }"#;
        assert!(parse_first_frame_side_data(huge).mastering.is_none());
    }

    #[test]
    fn placeholder_mastering_is_skipped_not_kept() {
        // Shape of the "Hope" report: the first mastering block is the
        // 0xFFFF placeholder (ffprobe mislabels an HDR10+ entry), and
        // the parse must keep the plausible one, flag the skip, and
        // never let the garbage overwrite the real values.
        let json = r#"{
            "frames": [{
                "side_data_list": [
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "34000/50000", "red_y": "16000/50000",
                        "green_x": "13250/50000", "green_y": "34500/50000",
                        "blue_x": "7500/50000", "blue_y": "3000/50000",
                        "white_point_x": "15635/50000", "white_point_y": "16450/50000",
                        "min_luminance": "50/10000", "max_luminance": "2500000/10000"
                    },
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "65535/50000", "red_y": "65535/50000",
                        "green_x": "65535/50000", "green_y": "65535/50000",
                        "blue_x": "65535/50000", "blue_y": "65535/50000",
                        "white_point_x": "65535/50000", "white_point_y": "65535/50000",
                        "min_luminance": "250/10000", "max_luminance": "13421773/10000"
                    },
                    {
                        "side_data_type": "Content light level metadata",
                        "max_content": 250, "max_average": 100
                    }
                ]
            }]
        }"#;
        let out = parse_first_frame_side_data(json);
        let md = out.mastering.expect("the plausible block is kept");
        assert_eq!((md.r_x, md.max_luminance), (34000, 2_500_000));
        assert!(out.skipped_placeholder);
        assert_eq!(out.light, Some((250, 100)));
    }

    #[test]
    fn only_placeholder_mastering_leaves_nothing_and_flags() {
        // The whole frame is placeholders: nothing to keep, and the flag
        // tells the caller a deeper frame is worth probing.
        let json = r#"{
            "frames": [{
                "side_data_list": [
                    {
                        "side_data_type": "Mastering display metadata",
                        "red_x": "65535/50000", "red_y": "65535/50000",
                        "green_x": "65535/50000", "green_y": "65535/50000",
                        "blue_x": "65535/50000", "blue_y": "65535/50000",
                        "white_point_x": "65535/50000", "white_point_y": "65535/50000",
                        "min_luminance": "250/10000", "max_luminance": "13421773/10000"
                    },
                    {
                        "side_data_type": "Content light level metadata",
                        "max_content": 65535, "max_average": 65535
                    }
                ]
            }]
        }"#;
        let out = parse_first_frame_side_data(json);
        assert!(out.mastering.is_none());
        assert!(out.light.is_none());
        assert!(out.skipped_placeholder);
    }

    #[test]
    fn chroma_siting_is_read_and_named() {
        // A stream that declares its sample position (the 4K HEVC cuts do:
        // ffprobe answers "topleft") and one that says nothing at all.
        let json = r#"{
            "streams": [
                { "index": 0, "codec_name": "hevc", "codec_type": "video",
                  "width": 3840, "height": 2160, "pix_fmt": "yuv420p10le",
                  "chroma_location": "topleft" },
                { "index": 1, "codec_name": "aac", "codec_type": "audio" }
            ]
        }"#;
        let info = parse_ffprobe_json(json).unwrap();
        assert_eq!(info.chroma_location.as_deref(), Some("topleft"));
        assert_eq!(
            info.chroma_siting_label(),
            Some("co-sited (top left)"),
            "the subsampling (4:2:0) and the siting are separate facts"
        );
        assert_eq!(info.chroma(), "4:2:0");
        let silent = r#"{
            "streams": [
                { "index": 0, "codec_name": "av1", "codec_type": "video",
                  "width": 1920, "height": 804, "pix_fmt": "yuv420p10le" }
            ]
        }"#;
        let info = parse_ffprobe_json(silent).unwrap();
        assert_eq!(info.chroma_location, None);
        assert_eq!(
            info.chroma_siting_label(),
            None,
            "no claim where the file states nothing (our own AV1 output)"
        );
        // ffmpeg's two naming families, and a value nobody maps: no words.
        assert_eq!(chroma_siting_label("left"), Some("left (MPEG-2)"));
        assert_eq!(chroma_siting_label("center"), Some("centered"));
        assert_eq!(chroma_siting_label("unspecified"), None);
    }
}
