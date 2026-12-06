//! Frame cropping: removing black bars (letterbox / pillarbox) before the
//! encode, with ffmpeg `cropdetect` support.
//!
//! The geometry is applied in exactly one place per encode path:
//! - VapourSynth pipeline: `core.std.Crop` at the top of the `.vpy`.
//! - Direct (unpiped) file input: the encoder's own `--crop W:H:X:Y`
//!   (FFMS2 input; `--full-help` requires even dimensions *and* offsets,
//!   and forbids combining it with resizing - we never resize there).

use serde::{Deserialize, Serialize};

/// Smallest width/height that may remain after a crop.
pub const MIN_REMAINING: u32 = 64;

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

#[cfg(test)]
mod tests {
    use super::*;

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
