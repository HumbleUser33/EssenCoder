//! Headless encode mode: `EssenCoder.exe --headless <jobs.json>`.
//!
//! Runs the first queued job of a `jobs.json` file with the exact same
//! pipeline as the GUI (probe, filter .vpy, dynamic HDR extraction, encoder,
//! mux, temp cleanup) and prints the encode log to stdout. No window is
//! opened. Exit code: 0 success, 1 encode failed, 2 setup error,
//! 3 cancelled. Built for scripted end-to-end tests and unattended batches.
//!
//! Also hosts `--autofit <source>`: runs the auto FFT3D fitting probe
//! (`app::autofit_pass`) synchronously and prints the verdict, for the
//! `test-autofit.ps1` end-to-end script. And `--crop-detect <source>`:
//! runs the Crop page's black-bar detection, for `test-crop.ps1`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) fn run(jobs_path: &Path, cancel_after: Option<u64>) -> i32 {
    let jobs = match essencoder_core::job::load_jobs(jobs_path) {
        Ok(jobs) => jobs,
        Err(err) => {
            eprintln!("error: {err}");
            return 2;
        }
    };
    let Some(job) = essencoder_core::job::next_queued(&jobs) else {
        eprintln!("error: no queued job in {}", jobs_path.display());
        return 2;
    };
    if job.output.exists() {
        eprintln!("error: output {} already exists", job.output.display());
        return 2;
    }
    let manifest =
        match essencoder_core::ToolManifest::load(&essencoder_tools::paths::manifest_path()) {
            Ok(manifest) => manifest,
            Err(err) => {
                eprintln!("error: loading the tool manifest: {err}");
                return 2;
            }
        };
    let tools_dir = essencoder_tools::paths::tools_dir();
    let Some(encoder) = essencoder_tools::binary_path(&manifest, &tools_dir, "svt-av1", "") else {
        eprintln!("error: SvtAv1EncApp.exe not found - install it with the Tools page first");
        return 2;
    };
    let ffprobe = essencoder_tools::binary_path(&manifest, &tools_dir, "ffmpeg", "bin/ffprobe.exe");
    let dovi_tool = essencoder_tools::binary_path(&manifest, &tools_dir, "dovi_tool", "");
    let hdr10plus_tool = essencoder_tools::binary_path(&manifest, &tools_dir, "hdr10plus_tool", "");
    let svt_fg =
        essencoder_tools::binary_path(&manifest, &tools_dir, "svt-fg", "SvtFgEssential.exe");
    let svt_scd =
        essencoder_tools::binary_path(&manifest, &tools_dir, "svt-fg", "SvtScdEssential.exe");

    println!(
        "headless: job #{} {} -> {}",
        job.id,
        job.source.display(),
        job.output.display()
    );
    let (tx, rx) = crossbeam_channel::unbounded();
    let cancel = Arc::new(essencoder_runner::Cancel::new());
    let pids = Arc::new(Mutex::new(Vec::new()));
    let grain_pids = Arc::new(Mutex::new(Vec::new()));
    let audio_pids = Arc::new(Mutex::new(Vec::new()));
    if let Some(secs) = cancel_after {
        // Cancel like the GUI does: raise the flag and kill the children
        // (every slot: the overlapped grain analysis and an audio pass
        // have their own children).
        let cancel_flag = cancel.clone();
        let pid_slot = pids.clone();
        let grain_slot = grain_pids.clone();
        let audio_slot = audio_pids.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            println!("cancel-after {secs}s elapsed: cancelling the encode");
            cancel_flag.signal();
            for slot in [&pid_slot, &grain_slot, &audio_slot] {
                for pid in std::mem::take(&mut *slot.lock().unwrap()) {
                    let _ = essencoder_runner::kill_pid(pid);
                }
            }
        });
    }
    let run = crate::app::EncodeRun {
        encoder,
        source: job.source.clone(),
        output: job.output.clone(),
        settings: job.settings.clone(),
        sample: None,
        dims: None,
        frame_count: None,
        video_info: None,
        ffprobe,
        dovi_tool,
        hdr10plus_tool,
        svt_fg,
        svt_scd,
        job_id: Some(job.id),
        cancel,
        pids,
        grain_pids,
        audio_pids,
        // The worker plans its own audio pass from the probe it runs.
        audio_slot: None,
    };
    // The repaint calls of the worker are harmless on a detached context
    // (nothing renders it); everything else runs exactly as in the GUI.
    crate::app::spawn_worker(run, tx, eframe::egui::Context::default());

    loop {
        match rx.recv() {
            Ok(crate::app::WorkerEvent::EncodeLine(line)) => println!("{line}"),
            Ok(crate::app::WorkerEvent::EncodeDone(report)) => {
                println!(
                    "FINAL ok={} cancelled={} size={} bytes secs={} log={}",
                    report.ok,
                    report.cancelled,
                    report.size_bytes,
                    report.secs,
                    report.log_path.display()
                );
                if let Some(w) = &report.warning {
                    println!("FINAL warning: {w}");
                }
                if !report.why.is_empty() {
                    println!("FINAL reason: {}", report.why);
                }
                return if report.ok {
                    0
                } else if report.cancelled {
                    3
                } else {
                    1
                };
            }
            // Probe/progress events: the GUI needs them, stdout does not.
            Ok(_) => {}
            Err(_) => {
                eprintln!("error: the encode worker stopped without a report");
                return 1;
            }
        }
    }
}

/// `--autofit <source> [--autofit-crop l,t,r,b]`: run the auto FFT3D
/// fitting probe on a source with no window and print the verdict
/// (`AUTOFIT ...` lines). Exit code: 0 verdict reached, 1 probe failed,
/// 2 setup error. The e2e script parses the machine line:
/// `AUTOFIT denoise=<0|1> sigma=<n> shrink=<n> ...`.
pub(crate) fn run_autofit(source: &Path, crop: Option<(u32, u32, u32, u32)>) -> i32 {
    let manifest =
        match essencoder_core::ToolManifest::load(&essencoder_tools::paths::manifest_path()) {
            Ok(manifest) => manifest,
            Err(err) => {
                eprintln!("error: loading the tool manifest: {err}");
                return 2;
            }
        };
    let tools_dir = essencoder_tools::paths::tools_dir();
    let bin = |id: &str, sub: &str| essencoder_tools::binary_path(&manifest, &tools_dir, id, sub);
    let (Some(ffprobe), Some(ffmpeg)) = (
        bin("ffmpeg", "bin/ffprobe.exe"),
        bin("ffmpeg", "bin/ffmpeg.exe"),
    ) else {
        eprintln!("error: ffmpeg is not installed (Tools page)");
        return 2;
    };
    let Some((vspipe, vs_root)) = crate::app::vapoursynth_paths() else {
        eprintln!("error: VapourSynth is not installed (scripts\\install-vapoursynth.ps1)");
        return 2;
    };
    let Some(fft3d_dll) = bin("fft3dneocl", "") else {
        eprintln!("error: FFT3dNeoCL is not installed (Tools page)");
        return 2;
    };
    // VShip is optional: without it the detail probe is skipped.
    let vship_dll = bin("vship", "").unwrap_or_else(|| PathBuf::from("libvship-missing.dll"));
    let info = match crate::app::probe_ffprobe(&ffprobe, source) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("error: probing {}: {err}", source.display());
            return 1;
        }
    };
    let req = crate::app::AutofitReq {
        ffmpeg,
        vspipe,
        vs_root,
        fft3d_dll,
        vship_dll,
        source: source.to_path_buf(),
        index: crate::app::lsmas_index_file(source),
        crop,
        width: info.width,
        height: info.height,
        fps: info.fps,
        duration_secs: info.duration_secs,
        hdr: info.hdr.hdr10 || info.hdr.hlg,
        cache_dir: essencoder_core::caches::CacheKind::AutoFit
            .dir(&essencoder_tools::paths::data_dir()),
        cancel: Arc::new(essencoder_runner::Cancel::new()),
        pids: Arc::new(Mutex::new(Vec::new())),
    };
    println!(
        "autofit probe: {} ({}x{}, {:.1} fps, {:.0} s, crop {crop:?})",
        source.display(),
        info.width,
        info.height,
        info.fps,
        info.duration_secs
    );
    let send = |ev| {
        if let crate::app::WorkerEvent::AutofitProgress { done, total, label } = ev {
            println!("[autofit {done}/{total}] {label}");
        }
    };
    match crate::app::run_autofit_pass(&req, &send) {
        Ok(report) => {
            let d = &report.decision;
            let q = |v: Option<f64>| v.map_or_else(|| "n/a".to_string(), |v| format!("{v:.1}"));
            println!(
                "AUTOFIT denoise={} sigma={} shrink={} qual_y2={} qual_y3={} cached={} frames={}",
                d.denoise as u8,
                d.sigma,
                d.shrink_pct,
                q(d.qual_y2),
                q(d.qual_y3),
                report.cached as u8,
                report
                    .frames
                    .iter()
                    .map(|f| f.to_string())
                    .collect::<Vec<_>>()
                    .join("+")
            );
            println!("AUTOFIT reason: {}", d.reason);
            if !d.ladder.is_empty() {
                // One line per measured rung: size saved and detail kept,
                // the chosen sigma starred (machine-readable, test-checked).
                println!(
                    "AUTOFIT ladder {}",
                    essencoder_core::autofit::ladder_line(&d.ladder, d.sigma)
                );
            }
            if let Some(s) = &report.samples {
                // Machine line for test-autofit.ps1: the 1:1 comparison
                // pictures on disk (off, best, over - in that order).
                println!(
                    "AUTOFIT samples frame={} region={},{},{}x{} over_sigma={} over_qual={} files={}",
                    s.info.frame,
                    s.info.region[0],
                    s.info.region[1],
                    s.info.region[2],
                    s.info.region[3],
                    s.info.over_sigma,
                    s.info.over_qual.map_or_else(
                        || "n/a".to_string(),
                        |v| format!("{v:.1}")
                    ),
                    s.paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
            0
        }
        Err(why) => {
            eprintln!("AUTOFIT failed: {why}");
            1
        }
    }
}

/// `--crop-detect <source> [--crop-detect-at <secs>]`: run the Crop page's
/// black-bar detection headless and print what ffmpeg cropdetect reported
/// per distinct line (`CROPDETECT-RAW w=.. h=.. x=.. y=.. n=..`) plus the
/// merged borders (`CROPDETECT merged l=.. t=.. r=.. b=..` or
/// `CROPDETECT merged none`), for `test-crop.ps1`. Without `--at` the same
/// five windows as the GUI are sampled. Exit code: 0 lines parsed,
/// 1 nothing parsed / probe failed, 2 setup error.
pub(crate) fn run_crop_detect(source: &Path, at: Option<f64>) -> i32 {
    let manifest =
        match essencoder_core::ToolManifest::load(&essencoder_tools::paths::manifest_path()) {
            Ok(manifest) => manifest,
            Err(err) => {
                eprintln!("error: loading the tool manifest: {err}");
                return 2;
            }
        };
    let tools_dir = essencoder_tools::paths::tools_dir();
    let bin = |id: &str, sub: &str| essencoder_tools::binary_path(&manifest, &tools_dir, id, sub);
    let (Some(ffprobe), Some(ffmpeg)) = (
        bin("ffmpeg", "bin/ffprobe.exe"),
        bin("ffmpeg", "bin/ffmpeg.exe"),
    ) else {
        eprintln!("error: ffmpeg is not installed (Tools page)");
        return 2;
    };
    let info = match crate::app::probe_ffprobe(&ffprobe, source) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("error: probing {}: {err}", source.display());
            return 1;
        }
    };
    let times = match at {
        Some(t) => vec![t],
        None => essencoder_core::crop::sample_times(info.duration_secs),
    };
    let vf = essencoder_core::crop::cropdetect_vf();
    let mut samples = Vec::new();
    for t in &times {
        let mut cmd = std::process::Command::new(&ffmpeg);
        cmd.arg("-hide_banner")
            .arg("-nostats")
            .arg("-ss")
            .arg(t.to_string())
            .arg("-i")
            .arg(source)
            .args(["-t", "1", "-an", "-sn", "-vf", vf, "-f", "null", "-"]);
        match essencoder_runner::run_capture(&mut cmd) {
            Ok(out) => samples.extend(
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .filter_map(essencoder_core::crop::parse_cropdetect_line),
            ),
            Err(err) => {
                eprintln!("error: running ffmpeg at {t}s: {err}");
                return 1;
            }
        }
    }
    if samples.is_empty() {
        println!("CROPDETECT no lines");
        return 1;
    }
    let mut unique = samples.clone();
    unique.sort_unstable();
    unique.dedup();
    for (w, h, x, y) in &unique {
        let n = samples.iter().filter(|s| s == &&(*w, *h, *x, *y)).count();
        println!("CROPDETECT-RAW w={w} h={h} x={x} y={y} n={n}");
    }
    match essencoder_core::crop::merge_cropdetect(&samples, info.width, info.height) {
        Some(c) => println!(
            "CROPDETECT merged l={} t={} r={} b={}",
            c.left, c.top, c.right, c.bottom
        ),
        None => println!("CROPDETECT merged none"),
    }
    0
}
