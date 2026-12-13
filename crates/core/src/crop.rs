//! Frame cropping: removing black bars (letterbox / pillarbox) before the
//! encode, with ffmpeg `cropdetect` support.
//!
//! The geometry is applied in exactly one place per encode path:
//! - VapourSynth pipeline: `core.std.Crop` at the top of the `.vpy`.
//! - Direct (unpiped) file input: the encoder's own `--crop W:H:X:Y`
//!   (FFMS2 input; `--full-help` requires even dimensions *and* offsets,
//!   and forbids combining it with resizing - we never resize there).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Smallest width/height that may remain after a crop.
pub(crate) const MIN_REMAINING: u32 = 64;

/// Whether the encoder can apply its own `--crop` to this input.
///
/// It only does so when the file is decoded through FFMS2 - any real
/// container (mkv, mp4, webm, m2ts, ...). Raw video files are read by
/// the encoder's native demuxers instead, and those refuse the flag:
/// "Error: crop requires an FFMS2 container input (mp4, mkv, etc.)"
/// (measured with the bundled v4.3.1-fast on a `.y4m`). Such sources
/// must go through the VapourSynth pipe, where `core.std.Crop` does
/// the same job (`FilterSettings::needs_pipe`).
pub fn encoder_supports_native_crop(source: &Path) -> bool {
    let ext = source
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    !matches!(ext.as_str(), "y4m" | "y2m" | "ivf" | "yuv")
}

/// Pixels removed from each frame edge. All values are kept even
/// (`round_even`) because the FFMS2 crop in the encoder requires it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CropSettings {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl CropSettings {
    pub fn is_active(&self) -> bool {
        self.left + self.top + self.right + self.bottom > 0
    }

    /// Round every edge down to an even number (never crops more).
    pub fn round_even(&mut self) {
        self.left &= !1;
        self.top &= !1;
        self.right &= !1;
        self.bottom &= !1;
    }

    /// Check the values against the source dimensions (source size 0 =
    /// unknown, e.g. before the probe finished).
    pub fn validate(&self, src_width: u32, src_height: u32) -> Result<(), String> {
        if !self.is_active() {
            return Ok(());
        }
        for (name, value) in [
            ("left", self.left),
            ("top", self.top),
            ("right", self.right),
            ("bottom", self.bottom),
        ] {
            if value % 2 != 0 {
                return Err(format!("crop {name} must be an even number (got {value})"));
            }
        }
        if src_width == 0 || src_height == 0 {
            return Err("source dimensions unknown - open the video first".to_string());
        }
        let (w, h, _, _) = self
            .apply(src_width, src_height)
            .ok_or_else(|| "crop would remove the whole frame".to_string())?;
        if w < MIN_REMAINING || h < MIN_REMAINING {
            return Err(format!(
                "crop leaves only {w}x{h}, at least {MIN_REMAINING}px per side is required"
            ));
        }
        Ok(())
    }

    /// `(width, height, x, y)` of the cropped frame; `None` when the crop
    /// consumes the whole frame.
    pub fn apply(&self, src_width: u32, src_height: u32) -> Option<(u32, u32, u32, u32)> {
        let w = src_width.checked_sub(self.left + self.right)?;
        let h = src_height.checked_sub(self.top + self.bottom)?;
        if w == 0 || h == 0 {
            return None;
        }
        Some((w, h, self.left, self.top))
    }

    /// Value for the encoder `--crop` flag (`W:H:X:Y`), when active and
    /// applicable to the given source size.
    pub fn encoder_arg(&self, src_width: u32, src_height: u32) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let (w, h, x, y) = self.apply(src_width, src_height)?;
        Some(format!("{w}:{h}:{x}:{y}"))
    }
}

/// Parse one ffmpeg `cropdetect` log line and return `(w, h, x, y)` from
/// its `crop=1920:800:0:140` field (format verified against the bundled
/// ffmpeg 2026-xx build).
pub fn parse_cropdetect_line(line: &str) -> Option<(u32, u32, u32, u32)> {
    let field = line.split("crop=").nth(1)?.split_whitespace().next()?;
    let mut parts = field.split(':');
    let w = parts.next()?.parse().ok()?;
    let h = parts.next()?.parse().ok()?;
    let x = parts.next()?.parse().ok()?;
    let y = parts.next()?.parse().ok()?;
    Some((w, h, x, y))
}

/// Merge many per-frame `cropdetect` results into one safe crop.
///
/// Per side the *smallest* border agreed on by every sample wins: rows or
/// columns that contain content in any sampled frame are never cropped.
/// The result is rounded down to even (FFMS2 requirement, crops less
/// rather than more). `None` when there is nothing to crop.
pub fn merge_cropdetect(
    samples: &[(u32, u32, u32, u32)],
    src_width: u32,
    src_height: u32,
) -> Option<CropSettings> {
    if samples.is_empty() || src_width == 0 || src_height == 0 {
        return None;
    }
    let mut crop = CropSettings {
        left: u32::MAX,
        top: u32::MAX,
        right: u32::MAX,
        bottom: u32::MAX,
    };
    for &(w, h, x, y) in samples {
        crop.left = crop.left.min(x);
        crop.top = crop.top.min(y);
        crop.right = crop.right.min(src_width.saturating_sub(x + w));
        crop.bottom = crop.bottom.min(src_height.saturating_sub(y + h));
    }
    crop.round_even();
    crop.is_active().then_some(crop)
}

/// One preview frame: raw RGB24 pixels, as produced by ffmpeg's binary
/// PPM muxer. egui's `file://` image loader proved unreliable here, and
/// JPEG would hide color corruption behind a "working" decode - PPM is a
/// header plus raw bytes, so this parse is exact and fully testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CroppedFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Whitespace-separated PPM header token; `#` comments are skipped.
fn ppm_token<'a>(bytes: &'a [u8], i: &mut usize) -> Option<&'a [u8]> {
    loop {
        while *i < bytes.len() && (bytes[*i] as char).is_ascii_whitespace() {
            *i += 1;
        }
        if *i < bytes.len() && bytes[*i] == b'#' {
            while *i < bytes.len() && bytes[*i] != b'\n' {
                *i += 1;
            }
        } else {
            break;
        }
    }
    let start = *i;
    while *i < bytes.len() && !(bytes[*i] as char).is_ascii_whitespace() {
        *i += 1;
    }
    if *i == start {
        None
    } else {
        Some(&bytes[start..*i])
    }
}

/// Read a binary PPM ("P6") image: `P6 <width> <height> 255` then
/// `width*height*3` raw RGB bytes, separated from the header by exactly
/// one whitespace byte. 8-bit only (a 16-bit max value is rejected).
pub fn parse_ppm(bytes: &[u8]) -> Option<CroppedFrame> {
    let mut i = 0usize;
    if ppm_token(bytes, &mut i)? != b"P6" {
        return None;
    }
    let num = |tok: &[u8]| -> Option<u32> { std::str::from_utf8(tok).ok()?.parse().ok() };
    let width = num(ppm_token(bytes, &mut i)?)?;
    let height = num(ppm_token(bytes, &mut i)?)?;
    let maxval = num(ppm_token(bytes, &mut i)?)?;
    if width == 0 || height == 0 || maxval != 255 {
        return None;
    }
    // The format mandates a single delimiter byte after maxval (a `\r`
    // of a CRLF pair is consumed here too, then the real whitespace).
    if i >= bytes.len() || !(bytes[i] as char).is_ascii_whitespace() {
        return None;
    }
    if bytes[i] == b'\r' {
        i += 1;
    }
    if i >= bytes.len() || !(bytes[i] as char).is_ascii_whitespace() {
        return None;
    }
    i += 1;
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(3)?;
    let end = i.checked_add(expected)?;
    if bytes.len() < end {
        return None;
    }
    Some(CroppedFrame {
        width,
        height,
        rgb: bytes[i..end].to_vec(),
    })
}

// --- Interactive 1:1 preview maths (unit-tested, no GUI) ------------------

/// The ffmpeg filter for black-bar detection. `round=2` matters: the
/// default `round=16` rounds the detected box to multiples of 16 and
/// RE-CENTERS it, so it eats content - measured on a true 42/42
/// letterbox (Endgame-ORIG frame 716) it reported 48/48. The encoder
/// needs even dimensions, so 2 is the smallest safe rounding.
pub fn cropdetect_vf() -> &'static str {
    "cropdetect=round=2"
}

/// Sample points (seconds) spread over a video for black-bar detection:
/// five for a normal movie, three for a short clip.
pub fn sample_times(duration_secs: f64) -> Vec<f64> {
    let count = if duration_secs >= 15.0 { 5 } else { 3 };
    (0..count)
        .map(|i| ((i as f64 + 0.5) / count as f64 * duration_secs).max(0.0))
        .collect()
}

/// Top-left source pixel of a 1:1 window `view_px` pixels wide, panned by
/// `pan` (0 = flush with the left/top edge, 1 = flush with the right/bottom
/// edge). Out-of-range pans clamp; a frame that already fits the window is
/// never panned (origin 0).
pub fn view_origin(frame_px: u32, view_px: u32, pan: f32) -> u32 {
    if view_px >= frame_px {
        return 0;
    }
    let travel = (frame_px - view_px) as f32;
    (travel * pan.clamp(0.0, 1.0)).round() as u32
}

/// The pixel index (0-based, the numbering the crop values use) under a
/// source coordinate; the last pixel owns the far edge.
pub fn pixel_at(src_px: f32, frame_px: u32) -> u32 {
    if frame_px == 0 {
        return 0;
    }
    (src_px.floor() as i64).clamp(0, frame_px as i64 - 1) as u32
}

/// Top-left source pixel of a loupe window `span` pixels wide centered on
/// `center`, clamped so the window never samples outside the frame.
pub fn loupe_origin(center: f32, span: u32, frame_px: u32) -> u32 {
    if span >= frame_px {
        return 0;
    }
    let max = (frame_px - span) as f32;
    (center - span as f32 / 2.0).clamp(0.0, max).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_video_inputs_refuse_the_encoders_own_crop() {
        // Measured with the bundled v4.3.1-fast: `--crop` on these makes
        // it exit with "crop requires an FFMS2 container input".
        for raw in [
            "movie.y4m",
            "MOVIE.Y4M",
            "pipe.y2m",
            "fast.ivf",
            "frames.yuv",
        ] {
            assert!(!encoder_supports_native_crop(Path::new(raw)), "{raw}");
        }
        for container in [
            "movie.mkv",
            "movie.mp4",
            "movie.webm",
            "movie.m2ts",
            "noext",
        ] {
            assert!(
                encoder_supports_native_crop(Path::new(container)),
                "{container}"
            );
        }
    }

    #[test]
    fn parse_ppm_reads_a_frame() {
        let ppm = b"P6\n2 1\n255\n\xFF\x00\x00\x00\xFF\x00";
        let f = parse_ppm(ppm).expect("parses");
        assert_eq!((f.width, f.height), (2, 1));
        assert_eq!(f.rgb, vec![255, 0, 0, 0, 255, 0]);
    }

    #[test]
    fn parse_ppm_skips_comments_and_crlf() {
        let ppm = b"P6\n# written by ffmpeg\n2 1\r\n255\r\n\x01\x02\x03\x04\x05\x06";
        let f = parse_ppm(ppm).expect("parses");
        assert_eq!(f.rgb, vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn parse_ppm_rejects_garbage() {
        assert!(parse_ppm(b"P5\n2 1\n255\n\x00\x00").is_none()); // grayscale
        assert!(parse_ppm(b"P6\n2 1\n65535\n").is_none()); // 16-bit
        assert!(parse_ppm(b"P6\n2 1\n255\n\xFF\x00\x00").is_none()); // truncated
        assert!(parse_ppm(b"not an image").is_none());
        assert!(parse_ppm(b"P6\n0 1\n255\n").is_none()); // zero size
    }

    #[test]
    fn preview_view_window_pans_inside_the_frame() {
        assert_eq!(view_origin(3840, 1200, 0.0), 0);
        assert_eq!(view_origin(3840, 1200, 0.5), 1320);
        assert_eq!(view_origin(3840, 1200, 1.0), 2640); // last whole window
                                                        // Out-of-range pans clamp; a frame smaller than the window sits still.
        assert_eq!(view_origin(3840, 1200, 2.0), 2640);
        assert_eq!(view_origin(3840, 1200, -0.5), 0);
        assert_eq!(view_origin(800, 1200, 1.0), 0);
    }

    #[test]
    fn preview_pixel_numbering_under_the_cursor() {
        assert_eq!(pixel_at(0.0, 3840), 0);
        assert_eq!(pixel_at(1920.9, 3840), 1920);
        assert_eq!(pixel_at(3839.99, 3840), 3839); // the last pixel
        assert_eq!(pixel_at(-2.0, 3840), 0);
        assert_eq!(pixel_at(50.0, 0), 0); // degenerate frame, no panic
    }

    #[test]
    fn preview_loupe_window_clamps_to_the_frame() {
        assert_eq!(loupe_origin(100.0, 25, 3840), 88); // 100 - 12.5, rounded
        assert_eq!(loupe_origin(0.0, 25, 3840), 0); // at the left edge
        assert_eq!(loupe_origin(3839.0, 25, 3840), 3815); // at the right edge
        assert_eq!(loupe_origin(500.0, 5000, 3840), 0); // span over the frame
    }

    #[test]
    fn cropdetect_avoids_the_16px_rounding() {
        // round=16 (ffmpeg's default) re-centers the box and eats up to
        // 7 px of content on each edge (measured 42 -> 48).
        assert_eq!(cropdetect_vf(), "cropdetect=round=2");
    }

    #[test]
    fn sample_times_spread_over_the_video() {
        let five = sample_times(72.0);
        assert_eq!(five.len(), 5);
        assert!(five.iter().all(|t| *t > 0.0 && *t < 72.0));
        assert!(five.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(sample_times(9.0).len(), 3);
    }

    #[test]
    fn parse_real_cropdetect_line() {
        let line = "[Parsed_cropdetect_0 @ 000001a9ebd5a200] x1:0 x2:1919 y1:140 y2:939 w:1920 h:800 x:0 y:140 pts:1024 t:0.080000 limit:0.094118 crop=1920:800:0:140";
        assert_eq!(parse_cropdetect_line(line), Some((1920, 800, 0, 140)));
        assert_eq!(parse_cropdetect_line("frame= 10 fps=123"), None);
        assert_eq!(parse_cropdetect_line("crop=1920:800:0"), None);
    }

    #[test]
    fn merge_uniform_letterbox() {
        let samples = vec![(1920, 800, 0, 140); 30];
        let crop = merge_cropdetect(&samples, 1920, 1080).unwrap();
        assert_eq!(
            crop,
            CropSettings {
                left: 0,
                top: 140,
                right: 0,
                bottom: 140
            }
        );
        assert_eq!(
            crop.encoder_arg(1920, 1080).as_deref(),
            Some("1920:800:0:140")
        );
    }

    #[test]
    fn merge_keeps_smallest_agreed_border() {
        // One sampled frame has content up to the edge: no vertical crop.
        let samples = [(1920, 800, 0, 140), (1920, 1080, 0, 0)];
        assert_eq!(merge_cropdetect(&samples, 1920, 1080), None);
        // Pillarbox with a one-pixel disagreement: the agreed 7px border
        // rounds down to a safe 6px on each side.
        let samples = [(1904, 1080, 8, 0), (1906, 1080, 7, 0)];
        let crop = merge_cropdetect(&samples, 1920, 1080).unwrap();
        assert_eq!((crop.left, crop.right), (6, 6));
        // Solid agreement of 8/10 on each side survives.
        let samples = [(1904, 1060, 8, 10), (1904, 1060, 8, 12)];
        let crop = merge_cropdetect(&samples, 1920, 1080).unwrap();
        assert_eq!(crop.left, 8);
        assert_eq!(crop.right, 8);
        assert_eq!(crop.top, 10);
        assert_eq!(crop.bottom, 8); // 1080 - 12 - 1060 = 8
    }

    #[test]
    fn merge_rounds_edges_down_to_even() {
        let samples = [(1913, 1067, 5, 7)];
        let crop = merge_cropdetect(&samples, 1920, 1080).unwrap();
        assert_eq!(
            crop,
            CropSettings {
                left: 4,
                top: 6,
                right: 2,
                bottom: 6
            }
        );
    }

    #[test]
    fn validation() {
        let crop = CropSettings {
            left: 1,
            ..Default::default()
        };
        assert!(crop.validate(1920, 1080).is_err(), "odd edge rejected");
        let crop = CropSettings {
            left: 1000,
            right: 1000,
            ..Default::default()
        };
        assert!(crop.validate(1920, 1080).is_err(), "over-crop rejected");
        assert!(
            CropSettings::default().validate(0, 0).is_ok(),
            "inactive crop needs no dimensions"
        );
        let crop = CropSettings {
            top: 512,
            bottom: 512,
            ..Default::default()
        };
        assert!(crop.validate(1920, 1080).is_err(), "56px -> below 64px min");
    }

    #[test]
    fn apply_and_encoder_arg() {
        let crop = CropSettings {
            left: 8,
            top: 140,
            right: 8,
            bottom: 140,
        };
        assert_eq!(crop.apply(1920, 1080), Some((1904, 800, 8, 140)));
        assert_eq!(
            crop.encoder_arg(1920, 1080).as_deref(),
            Some("1904:800:8:140")
        );
        assert_eq!(CropSettings::default().encoder_arg(1920, 1080), None);
        // A crop swallowing the frame produces no argument at all.
        let crop = CropSettings {
            top: 600,
            bottom: 600,
            ..Default::default()
        };
        assert_eq!(crop.apply(1920, 1080), None);
        assert_eq!(crop.encoder_arg(1920, 1080), None);
    }
}
