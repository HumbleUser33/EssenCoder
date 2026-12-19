//! THE encoder command line: build_encode_args and its config-file variant.
//! Every flag here was verified against --full-help of the bundled binary.
use super::custom::custom_args_filtered;
use super::hdr::{ColorMeta, DynamicHdr, HdrMeta};
use super::settings::{EncodeSettings, RateControl, SampleRange};
use super::zones::{fit_zones_arg, format_quarter, zones_to_arg, ZONES_ARG_MAX_CHARS};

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
