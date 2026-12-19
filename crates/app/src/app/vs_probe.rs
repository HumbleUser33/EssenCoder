//! VapourSynth install layout, plugin refresh, the LSMAS index location,
//! and the ffprobe wrapper. All of this is process/FS access around the
//! bundled VapourSynth and ffmpeg builds - no encode logic.

use std::path::{Path, PathBuf};
use std::process::Command;

use essencoder_core::probe::VideoInfo;

/// VapourSynth install root (`tools/vapoursynth`, holds python312.dll).
pub(crate) fn vapoursynth_root() -> PathBuf {
    essencoder_tools::paths::tools_dir().join("vapoursynth")
}

/// Honest wording for `mkv_tracks == None`, shared by the Encode-page
/// command preview and the Muxing page. The `--identify` scan runs on the
/// probe thread before ffprobe returns, so a probe that finished without
/// tracks means the scan failed (or was never attempted). The mux always
/// re-scans at run time, so this never costs an encode - saying "install
/// mkvmerge" when it is installed just sent users hunting (0.7.0 audit).
pub(crate) fn mkv_scan_msg(info_known: bool) -> &'static str {
    let installed = essencoder_tools::paths::tools_dir()
        .join("mkvmerge")
        .join("mkvmerge.exe")
        .is_file();
    if !installed {
        "mkvmerge is missing - install it on the Tools page (it writes the MKV)."
    } else if !info_known {
        "mkvmerge is scanning the source tracks - the full command appears in a second."
    } else {
        "mkvmerge's source-track scan did not finish - re-open the source; the encode \
         itself is unaffected (the real command is built at run time)."
    }
}

/// (vspipe.exe, install root) when VapourSynth is set up.
pub(crate) fn vapoursynth_paths() -> Option<(PathBuf, PathBuf)> {
    let root = vapoursynth_root();
    let vspipe = root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth")
        .join("vspipe.exe");
    vspipe.is_file().then_some((vspipe, root))
}

/// The tools updater installs `fft3dneocl.dll` (in `tools/vapoursynth/plugins`);
/// vspipe loads plugins from the package folder. Keep the runtime copy
/// fresh after an updater install.
pub(crate) fn refresh_vapoursynth_plugins(vs_root: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    let tools_root = essencoder_tools::paths::tools_dir();
    let runtime_dir = vs_root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth")
        .join("plugins");
    // (updater install dir, plugin file) pairs.
    let sources = [(
        tools_root.join("vapoursynth").join("plugins"),
        "fft3dneocl.dll",
    )];
    for (src_dir, name) in sources {
        let src = src_dir.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = runtime_dir.join(name);
        let needs_copy = match (src.metadata(), dst.metadata()) {
            (Ok(s), Ok(d)) => match (s.modified(), d.modified()) {
                (Ok(sm), Ok(dm)) => sm > dm,
                _ => true,
            },
            (_, Err(_)) => true,
            _ => false,
        };
        if needs_copy {
            match std::fs::create_dir_all(&runtime_dir).and_then(|()| std::fs::copy(&src, &dst)) {
                Ok(_) => notes.push(format!("updated {name} in the VapourSynth plugin folder")),
                Err(err) => notes.push(format!("ERROR copying {name}: {err}")),
            }
        }
    }
    notes
}

/// Where this source's LSMAS index lives for every generated `.vpy`:
/// `data/lsmasindex`, named from the file's current size + mtime so a
/// replaced source can never be served a stale index (LSMAS reuses an
/// index without checking the file behind it, measured 2026-12-11) -
/// see `essencoder_core::filters::lsmas_cached_index_path`. Returns None
/// when the source cannot be stat'ed, falling back to LSMAS' own naming;
/// such an encode fails on its own anyway.
pub(crate) fn lsmas_index_file(source: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(source).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_secs = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = essencoder_core::caches::CacheKind::Index.dir(&essencoder_tools::paths::data_dir());
    // LSMAS creates no folders: the first encode of a fresh install needs it.
    std::fs::create_dir_all(&dir).ok()?;
    Some(essencoder_core::filters::lsmas_cached_index_path(
        &dir,
        source,
        meta.len(),
        mtime_secs,
    ))
}

/// Run ffprobe and parse its JSON summary. Shared by the source card and
/// by the encode worker (which probes queued jobs on its own thread).
pub(crate) fn probe_ffprobe(ffprobe: &Path, source: &Path) -> Result<VideoInfo, String> {
    let text = essencoder_runner::run_capture(Command::new(ffprobe).args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_streams",
        "-show_format",
        // Chapters have their own switch; an MKV with none just yields [].
        "-show_chapters",
        source.to_string_lossy().as_ref(),
    ]))
    .map_err(|err| format!("running ffprobe: {err}"))
    .and_then(|out| {
        String::from_utf8(out.stdout).map_err(|err| format!("ffprobe output: {err}"))
    })?;
    let mut info =
        essencoder_core::probe::parse_ffprobe_json(&text).map_err(|err| format!("{err:#}"))?;

    // The HDR10 static metadata (mastering display + MaxCLL/MaxFALL) lives
    // in the *decoded frame* side data, not in the stream metadata: read
    // one frame to get it. Missing data only means fewer encoder flags.
    // Sources whose container says nothing about a dynamic layer need this
    // too: a Dolby Vision RPU (and HDR10+) only ever shows up per frame -
    // an MP4 cut or a remuxed MKV with no DOVI configuration record is
    // otherwise invisible (measured: ffmpeg stream-copies drop the dvcC
    // box, the "Dolby Vision RPU Data" frame side data survives).
    let dynamic_known =
        info.hdr.dovi_profile.is_some() || info.hdr.hdr10_plus || info.hdr.dovi_rpu_present;
    if info.hdr.hdr10 || info.hdr.hlg || !dynamic_known {
        // Re-select the exact main video stream found above: in some MKV
        // files the cover art is the first video stream (`v:0`).
        let stream_sel = info
            .stream_index
            .map(|i| i.to_string())
            .unwrap_or_else(|| "v:0".to_string());
        let source_txt = source.to_string_lossy();
        let probe_at = |ss: Option<f64>| -> Option<essencoder_core::probe::FrameHdr> {
            let ss_txt = ss.map(|t| format!("{t:.3}"));
            let mut args: Vec<&str> = vec!["-v", "error"];
            if let Some(t) = &ss_txt {
                args.extend(["-ss", t]);
            }
            args.extend([
                "-select_streams",
                stream_sel.as_str(),
                "-read_intervals",
                "%+#1",
                "-show_frames",
                "-show_entries",
                "frame=side_data_list",
                "-print_format",
                "json",
                source_txt.as_ref(),
            ]);
            essencoder_runner::run_capture(Command::new(ffprobe).args(&args))
                .ok()
                .map(|out| {
                    essencoder_core::probe::parse_first_frame_side_data(&String::from_utf8_lossy(
                        &out.stdout,
                    ))
                })
        };
        if let Some(mut frame) = probe_at(None) {
            // Static-metadata recovery (user report 2026-12-13): streams
            // can open with a "nothing configured" mastering/CLL
            // placeholder, and the real block comes later - which is what
            // MediaInfo reads. For an HDR source, read deeper (half the
            // movie, then a quarter) until both blocks are in. The booleans
            // always merge, never overwrite.
            let hdr_like =
                info.hdr.hdr10 || info.hdr.hlg || frame.hdr10_plus || frame.dovi_rpu_present;
            if hdr_like
                && (frame.mastering.is_none() || frame.light.is_none())
                && info.duration_secs > 0.0
            {
                for frac in [0.5, 0.25] {
                    if let Some(deeper) = probe_at(Some(info.duration_secs * frac)) {
                        if frame.mastering.is_none() {
                            frame.mastering = deeper.mastering;
                        }
                        if frame.light.is_none() {
                            frame.light = deeper.light;
                        }
                        frame.hdr10_plus |= deeper.hdr10_plus;
                        frame.dovi_rpu_present |= deeper.dovi_rpu_present;
                    }
                    if frame.mastering.is_some() && frame.light.is_some() {
                        break;
                    }
                }
            }
            info.hdr.mastering = frame.mastering;
            if let Some((max_cll, max_fall)) = frame.light {
                info.hdr.max_cll = max_cll;
                info.hdr.max_fall = max_fall;
            }
            // HDR10+ / Dolby Vision RPU SEI also only show up per frame
            // (MKVs without a DOVI configuration record are invisible to
            // the stream-level probe above).
            info.hdr.hdr10_plus |= frame.hdr10_plus;
            info.hdr.dovi_rpu_present = frame.dovi_rpu_present;
        }
    }
    Ok(info)
}
