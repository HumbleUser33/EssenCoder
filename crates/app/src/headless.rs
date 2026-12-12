//! Headless encode mode: `EssenCoder.exe --headless <jobs.json>`.
//!
//! Runs the first queued job of a `jobs.json` file with the exact same
//! pipeline as the GUI (probe, filter .vpy, dynamic HDR extraction, encoder,
//! mux, temp cleanup) and prints the encode log to stdout. No window is
//! opened. Exit code: 0 success, 1 encode failed, 2 setup error,
//! 3 cancelled. Built for scripted end-to-end tests and unattended batches.

use std::path::Path;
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
    if let Some(secs) = cancel_after {
        // Cancel like the GUI does: raise the flag and kill the children
        // (both slots: the overlapped grain analysis has its own children).
        let cancel_flag = cancel.clone();
        let pid_slot = pids.clone();
        let grain_slot = grain_pids.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            println!("cancel-after {secs}s elapsed: cancelling the encode");
            cancel_flag.signal();
            for slot in [&pid_slot, &grain_slot] {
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
