//! Encoder settings and the pure command-line builder for SvtAv1EncApp.
//!
//! Source of truth for every flag: `--full-help` of the bundled binary,
//! kept in `docs/SvtAv1EncApp-full-help-v4.3.1-fast.txt`. Do not add a
//! flag here without checking that file.
//!
//! The 0.7 review split the one 5 500-line file by domain (the code and
//! every log-relevant string moved verbatim); this parent keeps the public
//! surface, so callers still spell `encode::build_encode_args`.

mod args;
mod audio;
mod custom;
mod hdr;
mod mux;
mod settings;
mod zones;

pub use args::{build_encode_args, build_encode_args_with_zones_cfg, use_fast_pass_preset};
/// Names the sub-modules' own test files use through this facade (they
/// reach them with `use super::*`; the lib build never sees them).
#[cfg(test)]
pub(crate) use audio::opus_bitrate_kbps;
pub use audio::{
    delay_from_name, ffmpeg_time_secs, loudness_gain_db, loudness_measure_af,
    loudness_measure_args, opus_direct_args, opus_encode_args, opus_flac_args, parse_loudness,
    GainLimit, GainPlan, Loudness, OpusDownmix, OpusDynamics, OpusRateMode, OpusSettings,
    OpusTarget, OpusTune,
};
#[cfg(test)]
pub(crate) use custom::custom_args_filtered;
pub use custom::{custom_args_problem, parse_custom_args, resolve_custom_duplicates};
pub use hdr::{
    color_code_label, color_code_short, color_meta, color_with_overrides, dovi_extract_args,
    dynamic_hdr_plan, ffmpeg_hevc_annexb_args, hdr10plus_extract_args, hdr_meta,
    hdr_with_overrides, hevc_needs_annexb_detour, mastering_display_text, p5_color_stamp,
    parse_dovi_profile_info, validated_content_light, validated_mastering_display, ColorMeta,
    DynamicHdr, DynamicHdrPlan, HdrMeta, HdrSignalling, CHROMA_SAMPLE, COLOR_MATRIX,
    COLOR_PRIMARIES, COLOR_RANGE, COLOR_TRANSFER,
};
#[cfg(test)]
pub(crate) use hdr::{dovi_p5_to_p81_edit_json, dovi_p81_color_meta};
pub use mux::{
    identify_tracks, mkvmerge_encoder_tag_xml, mkvmerge_mux_args, mux_plan, order_mux_out,
    MkvTrack, MuxKind, MuxOut, OpusMount,
};
pub(crate) use settings::default_crf;
pub use settings::{
    AudioMode, AudioSettings, AudioTrack, Container, EncodeSettings, GrainMode, GrainSettings,
    MuxOverride, MuxSettings, MuxTarget, RateControl, SampleRange, Speed, SubFile, SubMode,
    SubSettings, SubTrack, Tune, Zone,
};
pub(crate) use zones::format_quarter;
#[cfg(test)]
pub(crate) use zones::zones_to_arg;
pub use zones::{fit_zones_arg, zones_config_text, zones_need_config_file, ZONES_ARG_MAX_CHARS};

#[cfg(test)]
mod tests;
