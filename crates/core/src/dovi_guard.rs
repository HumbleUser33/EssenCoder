//! Dolby Vision L5 "active area" metadata vs. frame cropping.
//!
//! Why this exists: the encoder re-embeds the source RPU **verbatim** -
//! `retrieve_dovi_rpu_for_frame` in Essential's `app_process_cmd.c` hands
//! the libdovi-parsed RPUs straight to every AV1 frame, and nothing in
//! the encoder geometry (our `--crop` or a `.vpy` `std.Crop`) touches
//! them. Cropping without re-writing L5 would keep describing letterbox
//! bars at offsets of the *old*, larger frame - players then crop the
//! wrong region. L5 is the only Dolby Vision metadata with geometry:
//! HDR10+ (luminance stats), L1/L2/L8 trims and L6 light levels are
//! unaffected by a crop.
//!
//! The guard, driven entirely by the bundled `dovi_tool`:
//! 1. `export -d level5=...` reads the current offsets (as editor-config
//!    JSON: `active_area.presets[]` + frame-range `edits`),
//! 2. [`plan_l5_for_crop`] shifts every preset by the crop - saturating,
//!    so cropping into the picture clamps to 0 and never goes negative,
//! 3. `editor` writes the corrected RPU (`{"crop": true}` zeroes
//!    everything - both patterns verified against dovi_tool 2.x),
//! 4. `info -f 0` on the patched file must read exactly
//!    [`expected_frame0`]; on any mismatch the caller drops the DV layer
//!    rather than ship metadata that would mislabel the picture.

use serde_json::{json, Value};

use crate::crop::CropSettings;

/// Re-export so dependent crates can hold a parsed L5 export without
/// their own `serde_json` dependency.
pub use serde_json::Value as ExportValue;

/// Parse the text of a `dovi_tool export -d level5=...` file.
pub fn parse_l5_export(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// The four L5 letterbox offsets, in coded pixels from each frame edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveArea {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

impl ActiveArea {
    pub(crate) fn is_zero(self) -> bool {
        self.left == 0 && self.right == 0 && self.top == 0 && self.bottom == 0
    }

    /// Offsets inside the cropped frame: each border moves inward by the
    /// crop, clamped at 0 (a crop that cuts into the active picture just
    /// removes part of it - the display area cannot be negative).
    pub fn shifted(self, crop: &CropSettings) -> Self {
        ActiveArea {
            left: self.left.saturating_sub(crop.left),
            right: self.right.saturating_sub(crop.right),
            top: self.top.saturating_sub(crop.top),
            bottom: self.bottom.saturating_sub(crop.bottom),
        }
    }
}

/// What must happen to the extracted RPU before a cropped encode.
#[derive(Debug, Clone, PartialEq)]
pub enum L5Plan {
    /// No L5 metadata blocks at all: nothing to re-compute.
    NoMetadata,
    /// Every offset is already zero (full-frame): any crop stays
    /// consistent because the metadata claims no bars exist.
    NoChange,
    /// Editor-config JSON that rewrites L5 for the cropped frame.
    Patch(Value),
    /// An `active_area` block exists but has a shape we cannot reason
    /// about - the caller must drop the DV layer, never guess.
    Malformed,
}

fn area_from(values: &Value, prefix: &str) -> Option<ActiveArea> {
    let get = |name: &str| -> Option<u32> {
        let key = format!("{prefix}{name}_offset");
        values.get(key)?.as_u64().map(|v| v as u32)
    };
    Some(ActiveArea {
        left: get("left")?,
        right: get("right")?,
        top: get("top")?,
        bottom: get("bottom")?,
    })
}

fn area_from_preset(preset: &Value) -> Option<ActiveArea> {
    Some(ActiveArea {
        left: preset.get("left")?.as_u64()? as u32,
        right: preset.get("right")?.as_u64()? as u32,
        top: preset.get("top")?.as_u64()? as u32,
        bottom: preset.get("bottom")?.as_u64()? as u32,
    })
}

/// First `Level5` block of a `dovi_tool info` JSON dump.
pub(crate) fn parse_active_area_info(info: &Value) -> Option<ActiveArea> {
    let blocks = info
        .get("vdr_dm_data")?
        .get("cmv29_metadata")?
        .get("ext_metadata_blocks")?
        .as_array()?;
    blocks
        .iter()
        .find_map(|b| area_from(b.get("Level5")?, "active_area_"))
}

/// Same, from the raw stdout of `dovi_tool info` (which prefixes the
/// JSON with a status line).
pub fn parse_active_area_info_text(text: &str) -> Option<ActiveArea> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let value: Value = serde_json::from_str(&text[start..=end]).ok()?;
    parse_active_area_info(&value)
}

/// Decide what to do with the source L5 metadata given the crop.
pub fn plan_l5_for_crop(export: &Value, crop: &CropSettings) -> L5Plan {
    let Some(active) = export.get("active_area") else {
        return L5Plan::NoMetadata;
    };
    let Some(presets) = active.get("presets").and_then(Value::as_array) else {
        return L5Plan::NoMetadata;
    };
    if presets.is_empty() {
        return L5Plan::NoMetadata;
    }
    let areas: Option<Vec<_>> = presets.iter().map(area_from_preset).collect();
    let Some(areas) = areas else {
        return L5Plan::Malformed;
    };
    if areas.iter().all(|a| a.shifted(crop).is_zero()) {
        if areas.iter().all(|a| a.is_zero()) {
            return L5Plan::NoChange;
        }
        // The crop removes every bar the metadata describes: zeroing is
        // exactly dovi_tool's `"crop": true` semantics.
        return L5Plan::Patch(json!({ "active_area": { "crop": true } }));
    }
    // Keep the preset ids and the frame-range edits intact so per-shot
    // variations survive; only the offsets change.
    let shifted: Vec<Value> = presets
        .iter()
        .zip(&areas)
        .map(|(preset, area)| {
            let s = area.shifted(crop);
            let id = preset.get("id").cloned().unwrap_or(json!(0));
            json!({
                "id": id,
                "left": s.left,
                "right": s.right,
                "top": s.top,
                "bottom": s.bottom,
            })
        })
        .collect();
    let edits = active
        .get("edits")
        .cloned()
        .unwrap_or_else(|| json!({ "all": presets[0].get("id").cloned().unwrap_or(json!(0)) }));
    L5Plan::Patch(json!({
        "active_area": { "crop": false, "presets": shifted, "edits": edits }
    }))
}

/// What frame 0 of the patched RPU must read (`info -f 0`) after the
/// patch was applied: the shifted preset the `edits` map assigns to
/// frame 0 ("all" wins, else a "start-end" range containing 0).
pub fn expected_frame0(export: &Value, crop: &CropSettings) -> Option<ActiveArea> {
    let active = export.get("active_area")?;
    let presets = active.get("presets")?.as_array()?;
    let id = match active.get("edits") {
        Some(edits) => {
            if let Some(id) = edits.get("all") {
                id.clone()
            } else {
                let first = edits.as_object()?.keys().find(|k| k.starts_with("0-"))?;
                edits.get(first)?.clone()
            }
        }
        None => presets[0].get("id").cloned()?,
    };
    let preset = presets.iter().find(|p| p.get("id") == Some(&id))?;
    Some(area_from_preset(preset)?.shifted(crop))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shape captured from `dovi_tool export -d level5` (dovi_tool 2.x).
    fn export_with(left: u64, right: u64, top: u64, bottom: u64) -> Value {
        json!({
            "mode": 0,
            "remove_cmv4": false,
            "remove_mapping": false,
            "active_area": {
                "crop": true,
                "presets": [{ "id": 0, "left": left, "right": right, "top": top, "bottom": bottom }],
                "edits": { "0-199": 0 }
            }
        })
    }

    fn crop(l: u32, t: u32, r: u32, b: u32) -> CropSettings {
        CropSettings {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn no_or_empty_l5_is_no_metadata() {
        assert_eq!(
            plan_l5_for_crop(&json!({}), &crop(0, 0, 0, 0)),
            L5Plan::NoMetadata
        );
        assert_eq!(
            plan_l5_for_crop(
                &json!({"active_area": {"crop": true, "presets": []}}),
                &crop(0, 0, 0, 0)
            ),
            L5Plan::NoMetadata
        );
    }

    #[test]
    fn zero_offsets_need_no_change() {
        let plan = plan_l5_for_crop(&export_with(0, 0, 0, 0), &crop(0, 140, 0, 140));
        assert_eq!(plan, L5Plan::NoChange);
    }

    #[test]
    fn crop_matching_the_bars_zeroes_everything() {
        let plan = plan_l5_for_crop(&export_with(100, 100, 140, 140), &crop(100, 140, 100, 140));
        assert_eq!(
            plan,
            L5Plan::Patch(json!({ "active_area": { "crop": true } }))
        );
        // Cropping deeper into the picture still ends at zero offsets.
        let plan = plan_l5_for_crop(&export_with(100, 100, 140, 140), &crop(200, 300, 200, 300));
        assert_eq!(
            plan,
            L5Plan::Patch(json!({ "active_area": { "crop": true } }))
        );
    }

    #[test]
    fn partial_crop_shifts_the_offsets_and_keeps_ranges() {
        let plan = plan_l5_for_crop(&export_with(100, 100, 140, 140), &crop(20, 40, 20, 40));
        let L5Plan::Patch(v) = plan else {
            panic!("expected a patch, got {plan:?}");
        };
        let aa = &v["active_area"];
        assert_eq!(aa["crop"], json!(false));
        assert_eq!(aa["presets"][0]["id"], json!(0));
        assert_eq!(aa["presets"][0]["left"], json!(80));
        assert_eq!(aa["presets"][0]["top"], json!(100));
        // The frame-range mapping of the export is carried over.
        assert_eq!(aa["edits"], json!({ "0-199": 0 }));
    }

    #[test]
    fn malformed_preset_fields_are_not_guessed() {
        let plan = plan_l5_for_crop(
            &json!({"active_area": {"presets": [{"id": 0, "left": "lots"}], "edits": {"all": 0}}}),
            &crop(10, 10, 10, 10),
        );
        assert_eq!(plan, L5Plan::Malformed);
    }

    #[test]
    fn parses_the_real_info_dump_shape() {
        // Trimmed from `dovi_tool info -f 0` on a Ghostbusters P8 RPU.
        let json = r#"{
            "dovi_profile": 8,
            "vdr_dm_data": {
                "cmv29_metadata": {
                    "num_ext_blocks": 5,
                    "ext_metadata_blocks": [
                        { "Level1": { "min_pq": 0, "max_pq": 3085, "avg_pq": 819 } },
                        { "Level5": {
                            "active_area_left_offset": 100,
                            "active_area_right_offset": 0,
                            "active_area_top_offset": 140,
                            "active_area_bottom_offset": 0
                        } }
                    ]
                }
            }
        }"#;
        assert_eq!(
            parse_active_area_info_text(&format!("Parsing RPU file...\n{json}")),
            Some(ActiveArea {
                left: 100,
                right: 0,
                top: 140,
                bottom: 0
            })
        );
        assert_eq!(parse_active_area_info_text("no json here"), None);
    }

    #[test]
    fn expected_frame0_follows_the_edits_ranges() {
        let export = json!({
            "active_area": {
                "presets": [
                    { "id": 0, "left": 100, "right": 100, "top": 140, "bottom": 140 },
                    { "id": 1, "left": 0, "right": 0, "top": 0, "bottom": 0 }
                ],
                "edits": { "0-99": 1, "100-199": 0 }
            }
        });
        // Frame 0 belongs to "0-99" -> preset 1 (already zero).
        assert_eq!(
            expected_frame0(&export, &crop(20, 20, 20, 20)),
            Some(ActiveArea {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0
            })
        );
        // "all" takes precedence.
        let export = json!({
            "active_area": {
                "presets": [{ "id": 7, "left": 50, "right": 50, "top": 0, "bottom": 0 }],
                "edits": { "all": 7 }
            }
        });
        assert_eq!(
            expected_frame0(&export, &crop(10, 0, 10, 0)),
            Some(ActiveArea {
                left: 40,
                right: 40,
                top: 0,
                bottom: 0
            })
        );
    }
}
