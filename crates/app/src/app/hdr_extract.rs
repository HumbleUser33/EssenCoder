//! Dynamic-HDR metadata extraction for the encode pipeline: running
//! `dovi_tool` / `hdr10plus_tool` (cache-aware) and the Dolby Vision L5
//! crop guard. Everything here is child-process plumbing around the pure
//! `essencoder_core::dovi_guard` / `hdrcache` modules; a failed layer is
//! always just a logged note, never an encode failure.

use std::path::{Path, PathBuf};
use std::process::Command;

use essencoder_core::crop::CropSettings;

use super::page_paths::dyn_meta_temp_path;
use super::prep::{run_prep_tool, Prep};
use super::WorkerEvent;

/// Outcome of one dynamic-HDR extraction attempt.
pub(crate) enum LayerOutcome {
    /// The metadata file is ready to hand to the encoder. `cached` marks
    /// a hit in `data/hdrcache` (or a fresh copy written into it): that
    /// file is permanent and must never join the temp cleanup list.
    Extracted { file: PathBuf, cached: bool },
    /// No tool installed, or the tool failed: encode without that layer
    /// (a logged note, never a failure).
    Skipped,
    /// The user pressed Cancel: the whole job must stop now (unlike a tool
    /// failure, continuing would start an encode the user asked to stop).
    Cancelled,
}

/// `data/hdrcache` plus the source being encoded: everything an extraction
/// needs to look its entry up and write it back (see `essencoder_core::hdrcache`).
pub(crate) struct DynCache<'a> {
    pub dir: &'a Path,
    pub source: &'a Path,
}

/// What one dynamic-HDR extraction is named for: the tool, the layer and
/// the log line shown when the tool is not installed (bundled so the
/// helper below keeps a short signature).
pub(crate) struct LayerSpec<'a> {
    pub tool: &'a str,
    pub layer: &'a str,
    pub missing_msg: &'a str,
    pub kind: essencoder_core::hdrcache::LayerKind,
}

/// Runs one dynamic-HDR extraction tool (`dovi_tool` / `hdr10plus_tool`)
/// and returns its output file on success. Any problem (missing tool,
/// non-zero exit, empty output) is only logged: the encode continues
/// without that metadata layer, never fails because of it. The tool gets a
/// pid registration so Cancel stops it (see `run_prep_tool`).
///
/// A still-valid `data/hdrcache` entry skips the tool entirely, and a fresh
/// extraction is copied into the cache (then its temp dropped): the same
/// source re-encoded with other settings pays for the extraction once.
pub(crate) fn extract_dyn_hdr_layer(
    exe: Option<&PathBuf>,
    args: &[String],
    out: &Path,
    spec: &LayerSpec,
    prep: &Prep,
    cache: &DynCache,
    send: &impl Fn(WorkerEvent),
) -> LayerOutcome {
    let (tool, layer) = (spec.tool, spec.layer);
    let Some(exe) = exe else {
        send(WorkerEvent::EncodeLine(spec.missing_msg.to_string()));
        return LayerOutcome::Skipped;
    };
    if let Some(hit) = essencoder_core::hdrcache::lookup(cache.dir, spec.kind, cache.source, exe) {
        send(WorkerEvent::EncodeLine(format!(
            "extracting {layer}: reusing the cached {tool} extraction ({})",
            hit.display()
        )));
        return LayerOutcome::Extracted {
            file: hit,
            cached: true,
        };
    }
    send(WorkerEvent::EncodeLine(format!(
        "extracting {layer}: {tool} {}",
        args.join(" ")
    )));
    let mut cmd = Command::new(exe);
    cmd.args(args);
    let run = match run_prep_tool(&mut cmd, prep) {
        Ok(Some(o)) => o,
        // Cancelled mid-extraction: stop, do not fall through as "no layer".
        // A killed tool can leave a half-written file: it is nobody's cache,
        // so drop it here (the job reports "cancelled", the folder stays clean).
        Ok(None) => {
            let _ = std::fs::remove_file(out);
            return LayerOutcome::Cancelled;
        }
        Err(err) => {
            send(WorkerEvent::EncodeLine(format!(
                "could not start {tool} ({err}): encoding without {layer}"
            )));
            return LayerOutcome::Skipped;
        }
    };
    if run.status.success() && out.is_file() {
        return match essencoder_core::hdrcache::store(cache.dir, spec.kind, cache.source, exe, out)
        {
            Ok(cached) => {
                // The cached copy is the one to read; its temp twin is done.
                let _ = std::fs::remove_file(out);
                LayerOutcome::Extracted {
                    file: cached,
                    cached: true,
                }
            }
            Err(err) => {
                // The cache is an optimization: never fail an encode over it.
                send(WorkerEvent::EncodeLine(format!(
                    "{layer}: could not write the metadata cache ({err}) - \
                     using the temp extraction"
                )));
                LayerOutcome::Extracted {
                    file: out.to_path_buf(),
                    cached: false,
                }
            }
        };
    }
    // Failed tool or empty output: a partial file must not survive either
    // (this path used to leave it in the output folder).
    let _ = std::fs::remove_file(out);
    send(WorkerEvent::EncodeLine(format!(
        "{tool} failed ({}): encoding without {layer}",
        String::from_utf8_lossy(&run.stderr)
            .lines()
            .next()
            .unwrap_or("no output")
    )));
    LayerOutcome::Skipped
}

/// Outcome of the Dolby Vision extraction (Annex-B detour + P5 → 8.1
/// conversion aware, see `extract_dolby_vision`).
pub(crate) enum DoviOutcome {
    /// RPU ready for the encoder. `converted_p81` marks a profile 5 RPU
    /// that was converted to 8.1: the caller then stamps the BT.2020 + PQ
    /// color flags the converted stream requires.
    Layer {
        file: PathBuf,
        cached: bool,
        converted_p81: bool,
    },
    Skipped,
    Cancelled,
}

/// One cancel-aware dovi_tool call that is not the extraction itself.
enum DoviToolRun {
    Done(std::process::Output),
    Cancelled,
    Failed(String),
}

fn run_dovi_tool(exe: &Path, args: &[&str], prep: &Prep) -> DoviToolRun {
    let mut cmd = Command::new(exe);
    cmd.args(args);
    match run_prep_tool(&mut cmd, prep) {
        Ok(Some(o)) => DoviToolRun::Done(o),
        Ok(None) => DoviToolRun::Cancelled,
        Err(err) => DoviToolRun::Failed(format!("could not start dovi_tool: {err}")),
    }
}

/// Everything one Dolby Vision extraction needs (bundled so the function
/// keeps a clippy-friendly signature).
#[derive(Clone, Copy)]
pub(crate) struct DoviExtract<'a> {
    pub exe: Option<&'a PathBuf>,
    /// ffmpeg for the Annex-B detour (MP4/MOV containers).
    pub ffmpeg: Option<&'a PathBuf>,
    pub source: &'a Path,
    /// Raw-RPU temp path (the `dvtemp.rpu` next to the output).
    pub out: &'a Path,
    /// The encode's output path: names the other temp files' folder.
    pub encode_out: &'a Path,
    /// Probe-derived decision (`dovi_needs_annexb_detour`).
    pub annexb_detour: bool,
}

/// The full Dolby Vision extraction: raw RPU (cache-aware, with the
/// ffmpeg Annex-B detour for MP4/MOV sources that `dovi_tool` cannot
/// open), then the profile 5 → 8.1 conversion (`dovi_tool editor`, mode
/// 3) that turns a P5 purchase - the ones whose container declares no HDR
/// at all and whose "encrypted" pixel values produced the violet Avengers
/// encode - into a stream a standard HDR player understands. Every step
/// is cancel-aware; each failure only degrades (raw RPU instead of
/// converted, no layer at all) and is logged.
///
/// Cache layout (`essencoder_core::hdrcache`): the raw RPU under
/// `LayerKind::DolbyVisionRpu` (reused by P8 sources directly), the
/// converted one under `DolbyVisionRpu81` - a hit there skips every tool.
pub(crate) fn extract_dolby_vision(
    a: &DoviExtract<'_>,
    dyn_temps: &mut Vec<PathBuf>,
    prep: &Prep,
    cache: &DynCache,
    send: &impl Fn(WorkerEvent),
) -> DoviOutcome {
    let DoviExtract {
        exe,
        ffmpeg,
        source,
        out,
        encode_out,
        annexb_detour,
    } = *a;
    let Some(exe) = exe else {
        send(WorkerEvent::EncodeLine(
            "Dolby Vision source but dovi_tool is not installed: encoding without the DV layer"
                .to_string(),
        ));
        return DoviOutcome::Skipped;
    };
    // A converted RPU from an earlier run: no tool call at all.
    if let Some(hit) = essencoder_core::hdrcache::lookup(
        cache.dir,
        essencoder_core::hdrcache::LayerKind::DolbyVisionRpu81,
        cache.source,
        exe,
    ) {
        send(WorkerEvent::EncodeLine(format!(
            "extracting the DV layer: reusing the cached profile-8.1 Dolby Vision RPU ({})",
            hit.display()
        )));
        return DoviOutcome::Layer {
            file: hit,
            cached: true,
            converted_p81: true,
        };
    }
    // The MP4/MOV detour: worth a full stream copy only when the raw RPU
    // is not cached yet (the extraction helper below still checks, and a
    // cached raw for a source it saw before means no detour was needed).
    let mut detour_file: Option<PathBuf> = None;
    let raw_cached_already = essencoder_core::hdrcache::lookup(
        cache.dir,
        essencoder_core::hdrcache::LayerKind::DolbyVisionRpu,
        cache.source,
        exe,
    )
    .is_some();
    if annexb_detour && !raw_cached_already {
        let hevc = dyn_meta_temp_path(encode_out, "dvannexb-temp.hevc");
        // Done = the .hevc is ready and the extraction may read it.
        enum Detour {
            Done,
            Skip,
            Cancelled,
        }
        let detour = match ffmpeg {
            None => {
                send(WorkerEvent::EncodeLine(
                    "Dolby Vision MP4 source but ffmpeg is not installed: encoding without the DV layer"
                        .to_string(),
                ));
                Detour::Skip
            }
            Some(ffmpeg) => {
                send(WorkerEvent::EncodeLine(
                    "Dolby Vision source in an MP4/MOV container: copying the video stream to an Annex-B bitstream first (dovi_tool only reads Matroska or raw HEVC)"
                        .to_string(),
                ));
                let mut cmd = Command::new(ffmpeg);
                cmd.args(essencoder_core::encode::ffmpeg_hevc_annexb_args(
                    source, &hevc,
                ));
                match run_prep_tool(&mut cmd, prep) {
                    Ok(Some(o)) if o.status.success() && hevc.is_file() => Detour::Done,
                    Ok(Some(o)) => {
                        let why = String::from_utf8_lossy(&o.stderr)
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("no output")
                            .to_string();
                        send(WorkerEvent::EncodeLine(format!(
                            "the Annex-B copy for dovi_tool failed ({why}): encoding without the DV layer"
                        )));
                        Detour::Skip
                    }
                    Ok(None) => Detour::Cancelled,
                    Err(err) => {
                        send(WorkerEvent::EncodeLine(format!(
                            "could not start ffmpeg for the Annex-B copy ({err}): encoding without the DV layer"
                        )));
                        Detour::Skip
                    }
                }
            }
        };
        match detour {
            Detour::Done => detour_file = Some(hevc),
            Detour::Skip => {
                let _ = std::fs::remove_file(&hevc);
                return DoviOutcome::Skipped;
            }
            Detour::Cancelled => {
                let _ = std::fs::remove_file(&hevc);
                return DoviOutcome::Cancelled;
            }
        }
    }
    // 1. The raw RPU (fresh extraction or cache, same as any other tool).
    let raw_args =
        essencoder_core::encode::dovi_extract_args(detour_file.as_deref().unwrap_or(source), out);
    let spec = LayerSpec {
        tool: "dovi_tool",
        layer: "the DV layer",
        missing_msg: "Dolby Vision source but dovi_tool is not installed: \
                      encoding without the DV layer",
        kind: essencoder_core::hdrcache::LayerKind::DolbyVisionRpu,
    };
    let (raw, raw_cached) =
        match extract_dyn_hdr_layer(Some(exe), &raw_args, out, &spec, prep, cache, send) {
            LayerOutcome::Extracted { file, cached } => (file, cached),
            LayerOutcome::Skipped => return DoviOutcome::Skipped,
            LayerOutcome::Cancelled => return DoviOutcome::Cancelled,
        };
    // The Annex-B copy is a full-size duplicate of the video stream: gone
    // the moment dovi_tool is done with it, never at job end.
    if let Some(h) = &detour_file {
        let _ = std::fs::remove_file(h);
    }
    // 2. Profile? (`info -f 0` parses the RPU list, one frame printed -
    // cheap even for a full movie).
    let profile = match run_dovi_tool(exe, &["info", "-f", "0", &raw.display().to_string()], prep) {
        DoviToolRun::Done(o) if o.status.success() => {
            essencoder_core::encode::parse_dovi_profile_info(&String::from_utf8_lossy(&o.stdout))
        }
        DoviToolRun::Done(o) => {
            send(WorkerEvent::EncodeLine(format!(
                "dovi_tool could not read the extracted RPU ({}): keeping it as extracted",
                String::from_utf8_lossy(&o.stderr)
                    .lines()
                    .next()
                    .unwrap_or("no output")
            )));
            None
        }
        DoviToolRun::Cancelled => return DoviOutcome::Cancelled,
        DoviToolRun::Failed(err) => {
            send(WorkerEvent::EncodeLine(format!(
                "{err}: keeping the RPU as extracted"
            )));
            None
        }
    };
    if profile != Some(5) {
        return DoviOutcome::Layer {
            file: raw,
            cached: raw_cached,
            converted_p81: false,
        };
    }
    // 3. Profile 5: convert to 8.1 (editor mode 3) and verify profile 8.
    send(WorkerEvent::EncodeLine(
        "Dolby Vision profile 5 detected: converting the RPU to profile 8.1 (dovi_tool editor, mode 3)"
            .to_string(),
    ));
    let cfg = dyn_meta_temp_path(encode_out, "dvp81-edit-temp.json");
    let p81 = dyn_meta_temp_path(encode_out, "dvtemp-p81.rpu");
    dyn_temps.push(cfg.clone());
    dyn_temps.push(p81.clone());
    let conversion_failed = |why: &str| {
        send(WorkerEvent::EncodeLine(format!(
            "the profile 5 to 8.1 conversion failed ({why}): encoding with the profile 5 RPU as extracted"
        )));
    };
    let converted = match std::fs::write(&cfg, essencoder_core::encode::dovi_p5_to_p81_edit_json())
    {
        Err(err) => {
            conversion_failed(&format!("could not write the editor config ({err})"));
            false
        }
        Ok(()) => match run_dovi_tool(
            exe,
            &[
                "editor",
                "-i",
                &raw.display().to_string(),
                "-j",
                &cfg.display().to_string(),
                "-o",
                &p81.display().to_string(),
            ],
            prep,
        ) {
            DoviToolRun::Done(o) if o.status.success() && p81.is_file() => {
                match run_dovi_tool(exe, &["info", "-f", "0", &p81.display().to_string()], prep) {
                    DoviToolRun::Done(v)
                        if essencoder_core::encode::parse_dovi_profile_info(
                            &String::from_utf8_lossy(&v.stdout),
                        ) == Some(8) =>
                    {
                        true
                    }
                    DoviToolRun::Done(_) => {
                        conversion_failed(
                            "the converted RPU did not verify (frame 0 is not profile 8)",
                        );
                        false
                    }
                    DoviToolRun::Cancelled => return DoviOutcome::Cancelled,
                    DoviToolRun::Failed(err) => {
                        conversion_failed(&err);
                        false
                    }
                }
            }
            DoviToolRun::Done(o) => {
                conversion_failed(
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .next()
                        .unwrap_or("no output"),
                );
                false
            }
            DoviToolRun::Cancelled => return DoviOutcome::Cancelled,
            DoviToolRun::Failed(err) => {
                conversion_failed(&err);
                false
            }
        },
    };
    if !converted {
        return DoviOutcome::Layer {
            file: raw,
            cached: raw_cached,
            converted_p81: false,
        };
    }
    send(WorkerEvent::EncodeLine(
        "RPU converted to profile 8.1 and verified (L8 trims from the P5 mapping)".to_string(),
    ));
    // 4. Cache the converted RPU under its own kind (the raw one stays
    // cached too: it is what produced this file).
    match essencoder_core::hdrcache::store(
        cache.dir,
        essencoder_core::hdrcache::LayerKind::DolbyVisionRpu81,
        cache.source,
        exe,
        &p81,
    ) {
        Ok(hit) => {
            let _ = std::fs::remove_file(&p81);
            if !raw_cached {
                // The raw temp file: the converted RPU is now the cached
                // twin, so the temp would only leak (a cached raw stays).
                let _ = std::fs::remove_file(&raw);
            }
            DoviOutcome::Layer {
                file: hit,
                cached: true,
                converted_p81: true,
            }
        }
        Err(err) => {
            send(WorkerEvent::EncodeLine(format!(
                "DV layer: could not write the metadata cache ({err}) - using the temp conversion"
            )));
            if !raw_cached {
                // Nobody else has this temp file's path: hand it to the
                // caller's cleanup list (the returned path is the p81).
                dyn_temps.push(raw);
            }
            DoviOutcome::Layer {
                file: p81,
                cached: false,
                converted_p81: true,
            }
        }
    }
}

/// Re-compute the Dolby Vision L5 active-area metadata for a cropped
/// encode and verify the result (see `essencoder_core::dovi_guard`).
/// Returns the RPU to hand to the encoder, or `None` to drop the DV
/// layer: metadata that would mislabel the cropped picture is never
/// shipped. Temp files are appended to `dyn_temps` for cleanup.
pub(crate) fn guard_dovi_crop(
    dovi_tool: &Path,
    rpu: &Path,
    crop: &CropSettings,
    encode_out: &Path,
    dyn_temps: &mut Vec<PathBuf>,
    prep: &Prep,
    send: &impl Fn(WorkerEvent),
) -> Option<PathBuf> {
    // Cancel-aware: the pids are registered, so a click kills a call in
    // flight. A kill reports an error here (the layer is dropped), and the
    // caller's cancel check right after this stops the job.
    let run = |args: &[&str]| -> Result<String, String> {
        let mut cmd = Command::new(dovi_tool);
        cmd.args(args);
        match run_prep_tool(&mut cmd, prep) {
            Ok(Some(o)) if o.status.success() => {
                Ok(String::from_utf8_lossy(&o.stdout).into_owned())
            }
            Ok(Some(o)) => Err(String::from_utf8_lossy(&o.stderr)
                .lines()
                .next()
                .unwrap_or("failed")
                .to_string()),
            Ok(None) => Err("cancelled".to_string()),
            Err(err) => Err(format!("could not start dovi_tool: {err}")),
        }
    };
    let drop_layer = |why: &str| {
        send(WorkerEvent::EncodeLine(format!(
            "Dolby Vision L5 check: {why} - encoding WITHOUT the DV layer \
             (wrong metadata would mislabel the cropped picture)"
        )));
        None
    };
    send(WorkerEvent::EncodeLine(
        "crop + Dolby Vision: checking the L5 active-area metadata...".to_string(),
    ));
    // 1. Read the current offsets.
    let l5_path = dyn_meta_temp_path(encode_out, "dvl5-temp.json");
    dyn_temps.push(l5_path.clone());
    let level5_arg = format!("level5={}", l5_path.display());
    if let Err(why) = run(&[
        "export",
        "-i",
        &rpu.display().to_string(),
        "-d",
        &level5_arg,
    ]) {
        return drop_layer(&format!("could not read the L5 metadata ({why})"));
    }
    use essencoder_core::dovi_guard::{self, L5Plan};
    let export = match std::fs::read_to_string(&l5_path)
        .ok()
        .and_then(|s| dovi_guard::parse_l5_export(&s))
    {
        Some(v) => v,
        None => return drop_layer("the L5 export could not be parsed"),
    };
    // 2. Decide the fix.
    let patch = match dovi_guard::plan_l5_for_crop(&export, crop) {
        L5Plan::NoMetadata => {
            send(WorkerEvent::EncodeLine(
                "DV metadata carries no L5 geometry - the crop cannot break it".to_string(),
            ));
            return Some(rpu.to_path_buf());
        }
        L5Plan::NoChange => {
            send(WorkerEvent::EncodeLine(
                "DV L5 active area already describes a full frame - crop consistent".to_string(),
            ));
            return Some(rpu.to_path_buf());
        }
        L5Plan::Malformed => return drop_layer("unexpected L5 export structure"),
        L5Plan::Patch(config) => config,
    };
    // 3. Rewrite the RPU.
    let cfg_path = dyn_meta_temp_path(encode_out, "dvl5-edit-temp.json");
    let patched = dyn_meta_temp_path(encode_out, "dvtemp-crop.rpu");
    dyn_temps.push(cfg_path.clone());
    dyn_temps.push(patched.clone());
    if std::fs::write(&cfg_path, patch.to_string()).is_err() {
        return drop_layer("could not write the editor config");
    }
    if let Err(why) = run(&[
        "editor",
        "-i",
        &rpu.display().to_string(),
        "-j",
        &cfg_path.display().to_string(),
        "-o",
        &patched.display().to_string(),
    ]) {
        return drop_layer(&format!("dovi_tool editor failed ({why})"));
    }
    if !patched.is_file() {
        return drop_layer("dovi_tool editor wrote no output");
    }
    // 4. Verify frame 0 of the patched file before trusting it.
    let Some(expected) = dovi_guard::expected_frame0(&export, crop) else {
        return drop_layer("the L5 export has no usable frame-0 mapping");
    };
    let info = match run(&["info", "-f", "0", &patched.display().to_string()]) {
        Ok(stdout) => stdout,
        Err(why) => return drop_layer(&format!("verification failed to run ({why})")),
    };
    if dovi_guard::parse_active_area_info_text(&info) != Some(expected) {
        return drop_layer(
            "the patched RPU did not verify (frame 0 differs from the expected offsets)",
        );
    }
    send(WorkerEvent::EncodeLine(format!(
        "DV L5 active area rewritten for the crop and verified (target L{} T{} R{} B{})",
        expected.left, expected.top, expected.right, expected.bottom
    )));
    Some(patched)
}
