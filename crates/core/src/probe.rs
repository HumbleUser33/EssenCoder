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
    pub subtitle_streams: usize,
    /// ffprobe stream names, kept structured for the encoder color flags
    /// (piped y4m input carries no color metadata at all).
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    /// ffprobe's `color_space` field (the matrix coefficients).
    pub color_matrix: Option<String>,
    /// "tv" or "pc".
    pub color_range: Option<String>,
    pub hdr: HdrInfo,
    pub audio_streams: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HdrInfo {
    /// PQ transfer + bt2020 primaries (HDR10 compatible image).
    pub hdr10: bool,
    /// HLG transfer.
    pub hlg: bool,
    /// HDR10+ dynamic metadata side data detected.
    pub hdr10_plus: bool,
    /// Dolby Vision profile from the "DOVI configuration record".
    pub dovi_profile: Option<u8>,
    /// dv_bl_signal_compatibility_id (1 = HDR10 compatible base layer).
    pub dovi_bl_compatibility: Option<u8>,
}

impl HdrInfo {
    /// Short label for the source card.
    pub fn label(&self) -> &'static str {
        if self.dovi_profile.is_some() && self.hdr10 {
            "HDR - Dolby Vision (HDR10 compatible)"
        } else if self.dovi_profile.is_some() {
            "HDR - Dolby Vision"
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
}

// ---- raw ffprobe shapes -------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct RawProbe {
    #[serde(default)]
    streams: Vec<RawStream>,
    format: Option<RawFormat>,
}

#[derive(Debug, Deserialize, Default)]
struct RawStream {
    codec_name: Option<String>,
    codec_type: Option<String>,
    width: Option<u64>,
    height: Option<u64>,
    pix_fmt: Option<String>,
    color_range: Option<String>,
    color_space: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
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
}

#[derive(Debug, Deserialize, Default)]
struct RawFormat {
    duration: Option<String>,
    bit_rate: Option<String>,
}

// ---- parsing ------------------------------------------------------------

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

    let audio_streams = raw
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("audio"))
        .count();
    let subtitle_streams = raw
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("subtitle"))
        .count();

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
        audio_streams,
        subtitle_streams,
    })
}

/// ffprobe sometimes emits "unknown"/"unspecified" or empty strings for
/// missing color metadata: normalize all of that to None.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty() && v != "unknown" && v != "unspecified" && v != "reserved")
}

/// `yuv420p10le` -> 10, `yuv420p` -> 8.
pub fn bit_depth_from_pix_fmt(pix_fmt: &str) -> u8 {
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
pub fn parse_rate(text: Option<&str>) -> Option<f64> {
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
                "codec_type": "audio"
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
        "format": {
            "duration": "47.648000",
            "bit_rate": "95963288"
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
}
