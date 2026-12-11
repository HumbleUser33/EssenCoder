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
