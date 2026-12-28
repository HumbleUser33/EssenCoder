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
//! runs the Crop page's black-bar detection, for `test-crop.ps1`. And
//! `--index-prewarm <source>`: builds the shared LSMAS source index, for
//! the pre-warm checks.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) fn run(jobs_path: &Path, cancel_after: Option<u64>, pause: Option<(f64, u64)>) -> i32 {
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
    // What `--pause-at` freezes, so the `--cancel-after` thread below can
    // undo the freeze before killing (exactly what the GUI's Cancel does
    // through `resume_before_kill` - headless must mirror the real path).
    let frozen_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let frozen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // `--pause-at-frac` / `--pause-hold`: the fraction still armed, and how
    // long the freeze holds (see the EncodeProgress arm of the event loop).
    let mut pause_frac = pause.map(|(frac, _)| frac);
    let hold_secs = pause.map(|(_, hold)| hold).unwrap_or(8);
    // The encoder's own total when it knows one, else the app's frame-count
    // fallback for a piped input (see the EncodeTotalHint arm below).
    let mut total_hint: Option<u64> = None;
    if let Some(secs) = cancel_after {
        // Cancel like the GUI does: raise the flag and kill the children
        // (every slot: the overlapped grain analysis and an audio pass
        // have their own children).
        let cancel_flag = cancel.clone();
        let pid_slot = pids.clone();
        let grain_slot = grain_pids.clone();
        let audio_slot = audio_pids.clone();
        let frozen_flag = frozen.clone();
        let frozen_pid_slot = frozen_pid.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            println!("cancel-after {secs}s elapsed: cancelling the encode");
            let pid = frozen_pid_slot.load(std::sync::atomic::Ordering::SeqCst);
            if frozen_flag.swap(false, std::sync::atomic::Ordering::SeqCst) && pid != 0 {
                println!("cancel: resuming the frozen encoder before killing it");
                if !essencoder_runner::resume_pid(pid) {
                    println!("cancel: the frozen encoder did not answer the resume");
                }
            }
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
        audio_registry: Arc::new(crate::app::audio_pass::AudioRegistry::default()),
    };
    // The repaint calls of the worker are harmless on a detached context
    // (nothing renders it); everything else runs exactly as in the GUI.
    crate::app::spawn_worker(run, tx, eframe::egui::Context::default());

    loop {
        match rx.recv() {
            Ok(crate::app::WorkerEvent::EncodeLine(line)) => println!("{line}"),
            // Every child's command line, printed (the e2e suite greps these
            // to pin what actually ran, and a field run can be read offline).
            Ok(crate::app::WorkerEvent::JobCommand { label, line }) => {
                println!("[cmd] {label}: {line}");
            }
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
            Ok(crate::app::WorkerEvent::EncoderPid(pid)) => {
                frozen_pid.store(pid, std::sync::atomic::Ordering::SeqCst);
            }
            // `--pause-at-frac F`: the pause the Encode page's button applies,
            // fired once the FINAL encode is F of the way through its frames.
            // A fraction and not seconds on purpose: it must land in the
            // middle of the encode on a fast machine as well as a slow one
            // (a 3-second timer landed after the encoder was gone here).
            // The frame-count fallback the progress bar uses for a piped
            // input (the encoder cannot know the total of a y4m stream):
            // the pause trigger needs the same denominator.
            Ok(crate::app::WorkerEvent::EncodeTotalHint(total)) => {
                total_hint = Some(total);
            }
            Ok(crate::app::WorkerEvent::EncodeProgress(p)) => {
                let Some(frac) = pause_frac else { continue };
                if p.stage != essencoder_core::progress::ProgressStage::Encode {
                    continue;
                }
                let total = if p.frames_total > 0 {
                    p.frames_total
                } else {
                    total_hint.unwrap_or(0)
                };
                if total == 0 || (p.frames_done as f64) / (total as f64) < frac {
                    continue;
                }
                // Arm exactly once, whatever the machine does afterwards.
                pause_frac = None;
                let pid = frozen_pid.load(std::sync::atomic::Ordering::SeqCst);
                if pid == 0 {
                    println!("PAUSE armed but no encoder pid - nothing to freeze");
                    continue;
                }
                let frozen_flag = frozen.clone();
                println!(
                    "PAUSE arming at {}/{} frames pid={pid} hold={hold_secs}s",
                    p.frames_done, total
                );
                std::thread::spawn(move || {
                    let ok = essencoder_runner::suspend_pid(pid);
                    frozen_flag.store(ok, std::sync::atomic::Ordering::SeqCst);
                    println!("PAUSE suspended={ok} pid={pid}");
                    std::thread::sleep(std::time::Duration::from_secs(hold_secs));
                    frozen_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                    let ok = essencoder_runner::resume_pid(pid);
                    println!("PAUSE resumed={ok} pid={pid}");
                });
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
    // vs-zip (the XPSNR ladder column) is optional: the plugins folder
    // of the bundled VapourSynth carries it; without it the ladder has
    // no dB numbers.
    let vszip_dll = vs_root
        .join("lib")
        .join("site-packages")
        .join("vapoursynth")
        .join("plugins")
        .join("vszip")
        .join("vszip.dll");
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
        vszip_dll,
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
        // The CLI never renders the "your settings" picture: it only wants
        // the measured ladder and the probe's own pictures.
        custom_call: String::new(),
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
                "AUTOFIT denoise={} sigma={} shrink={} xpsnr_y2={} xpsnr_y3={} chosen={} \
                 cached={} frames={}",
                d.denoise as u8,
                d.sigma,
                d.shrink_pct,
                q(d.xpsnr_y2),
                q(d.xpsnr_y3),
                q(d.chosen),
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
                // One line per measured rung: complexity removed and XPSNR
                // dB, the suggested rung starred (machine line, test-checked).
                println!(
                    "AUTOFIT ladder {}",
                    essencoder_core::autofit::ladder_line(&d.ladder, d.sigma)
                );
            }
            if let Some(s) = &report.samples {
                // Machine line for test-autofit.ps1: the 1:1 comparison
                // pictures on disk (reference + one per measured rung).
                println!(
                    "AUTOFIT samples frame={} region={},{},{}x{} kinds={} files={}",
                    s.info.frame,
                    s.info.region[0],
                    s.info.region[1],
                    s.info.region[2],
                    s.info.region[3],
                    s.info.kinds.join(","),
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

/// `--audio-gain <source> [--audio-gain-at <stream index>]`: run the Audio
/// page's own loudness measurement over one track (or every audio track) and
/// print what each of its volume choices would apply - **without encoding
/// anything**.
///
/// The point is the field check: "what would EssenCoder do to track 4 of this
/// film?" is a question that otherwise costs a full encode. The numbers come
/// from the same code the encode uses
/// ([`essencoder_core::encode::loudness_measure_args`],
/// [`essencoder_core::encode::parse_loudness`] and
/// [`essencoder_core::encode::loudness_gain_db`]), so the answer is exactly
/// what an encode would do - and unlike an encode, a wrong answer here costs
/// nothing. Note the measurement reads the source file directly (there is no
/// FLAC yet), which is the case that prints two summary blocks on a surround
/// track: the pass keeps the whole-track one, see
/// `docs/loudness-measure-pitfall.md`.
///
/// Output per track: one human line (what the user reads), a compact
/// `AUDIOGAIN` line (what a script greps), and a second `AUDIOGAIN` line with
/// `floor=off` when turning the volume floor off would change anything.
/// Exit code: 0 every track answered, 1 ffmpeg gave nothing for a requested
/// track, 2 setup error.
pub(crate) fn run_audio_gain(source: &Path, only: Option<u32>) -> i32 {
    use essencoder_core::encode::{loudness_measure_args, parse_loudness};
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
    let tracks: Vec<_> = info
        .audio
        .iter()
        .filter(|t| only.is_none_or(|want| t.index == want))
        .collect();
    if tracks.is_empty() {
        eprintln!(
            "error: no audio track{} in {}",
            match only {
                Some(i) => format!(" {i}"),
                None => String::new(),
            },
            source.display()
        );
        return 1;
    }
    let mut missing = 0usize;
    for t in tracks {
        // Minutes per track on a film: the user needs to see it is working.
        println!("measuring track {} ({})...", t.index, t.describe());
        let mut cmd = std::process::Command::new(&ffmpeg);
        cmd.args(loudness_measure_args(source, t.index));
        let out = match essencoder_runner::run_capture(&mut cmd) {
            Ok(out) => out,
            Err(err) => {
                eprintln!("error: running ffmpeg on track {}: {err}", t.index);
                return 1;
            }
        };
        let text = String::from_utf8_lossy(&out.stderr);
        let Some(l) = parse_loudness(&text) else {
            // The same policy as the encode: nothing usable, so no gain.
            println!(
                "track {} ({}) - ffmpeg reported no usable loudness value: the encode would keep the source volume",
                t.index,
                t.language.clone().unwrap_or_else(|| "no language".to_string())
            );
            println!(
                "AUDIOGAIN stream={} codec={} channels={} lang={} none",
                t.index,
                t.codec,
                t.channels.unwrap_or(0),
                t.language.clone().unwrap_or_default()
            );
            missing += 1;
            continue;
        };
        print_audio_gain(&l, t);
        // The machine line: the reading, then the four choices with the
        // shipped floor. A second line with `floor=off` follows only when
        // that floor is what hides a reduction (the one thing it does).
        println!(
            "AUDIOGAIN stream={} codec={} channels={} lang={} I={:.1} LRA={:.1} TP={:.1} SP={} blocks={} {}",
            t.index,
            t.codec,
            t.channels.unwrap_or(0),
            t.language.clone().unwrap_or_default(),
            l.integrated,
            l.lra,
            l.true_peak,
            l.sample_peak
                .map(|p| format!("{p:.1}"))
                .unwrap_or_else(|| "nan".to_string()),
            l.blocks,
            gains_words(&l, true)
        );
        let open = gains_words(&l, false);
        if open != gains_words(&l, true) {
            println!("AUDIOGAIN stream={} floor=off {open}", t.index);
        }
    }
    if missing > 0 && only.is_some() {
        return 1;
    }
    0
}

/// The four choices of the Audio page as `t20=+0.3 t24=+0.0/AlreadyAtTarget
/// ...`, the gains [`loudness_gain_db`] gives for that volume floor.
fn gains_words(l: &essencoder_core::encode::Loudness, never_reduce: bool) -> String {
    use essencoder_core::encode::{loudness_gain_db, OpusTarget};
    [
        ("t20", OpusTarget::Lufs20),
        ("t24", OpusTarget::Lufs24),
        ("t17", OpusTarget::Lufs17),
        ("tp", OpusTarget::Peak),
    ]
    .into_iter()
    .map(|(name, target)| {
        let plan = loudness_gain_db(l, target, never_reduce);
        let limit = match plan.limit {
            essencoder_core::encode::GainLimit::None => String::new(),
            other => format!("/{}", enum_word(other)),
        };
        format!("{name}={:+.1}{limit}", plan.gain_db)
    })
    .collect::<Vec<_>>()
    .join(" ")
}

/// `GainLimit` as one word for the machine line (its log wording is a
/// sentence, which would not survive a script's field split).
fn enum_word(limit: essencoder_core::encode::GainLimit) -> &'static str {
    use essencoder_core::encode::GainLimit;
    match limit {
        GainLimit::None => "Target",
        GainLimit::TruePeak => "TruePeak",
        GainLimit::AlreadyAtTarget => "AtOrAboveTarget",
        GainLimit::RaiseCap => "RaiseCap",
        GainLimit::ReduceCap => "ReduceCap",
    }
}

/// The human line: the measurement, then each choice with the reason a
/// target was not reached (the same words the encode log prints).
fn print_audio_gain(l: &essencoder_core::encode::Loudness, t: &essencoder_core::probe::Track) {
    use essencoder_core::encode::{loudness_gain_db, OpusTarget};
    let name = match (&t.language, &t.title) {
        (Some(lang), Some(title)) => format!("track {} ({lang} \"{title}\")", t.index),
        (Some(lang), None) => format!("track {} ({lang})", t.index),
        (None, Some(title)) => format!("track {} (\"{title}\")", t.index),
        (None, None) => format!("track {}", t.index),
    };
    let blocks = if l.blocks > 1 {
        format!(" ({} summary blocks, the whole-track one)", l.blocks)
    } else {
        String::new()
    };
    println!(
        "{name} [{}{}]: I {:.1} LUFS, LRA {:.1} LU, true peak {:.1} dBTP, sample peak {}{blocks}",
        t.codec,
        match t.channels {
            Some(ch) => format!(" {ch} ch"),
            None => String::new(),
        },
        l.integrated,
        l.lra,
        l.true_peak,
        l.sample_peak
            .map(|p| format!("{p:.1} dBFS"))
            .unwrap_or_else(|| "unknown".to_string()),
    );
    let mut parts = Vec::new();
    for target in [
        OpusTarget::Lufs20,
        OpusTarget::Lufs24,
        OpusTarget::Lufs17,
        OpusTarget::Peak,
    ] {
        let plan = loudness_gain_db(l, target, true);
        let words = match target.lufs() {
            Some(t) => format!("{t} LUFS"),
            None => "full scale".to_string(),
        };
        parts.push(format!(
            "{words}: {:+.1} dB{}",
            plan.gain_db,
            plan.limit.explain()
        ));
    }
    println!("   {}", parts.join("  |  "));
}

/// `--index-prewarm <source>`: build the shared LSMAS `.lwi` exactly as
/// the Video page's background pre-warm does, synchronously and with no
/// window (end-to-end scripts): cold build, an interrupted partial, the
/// warm re-run. Prints `INDEX ready frames=N seconds=X path=...` /
/// `INDEX already-ready path=...` / `INDEX failed: ...`.
pub(crate) fn run_index_prewarm(source: &Path) -> i32 {
    let Some(index_path) = crate::app::lsmas_index_file(source) else {
        eprintln!(
            "error: no index path for {} (is it a readable file?)",
            source.display()
        );
        return 2;
    };
    let Some((vspipe, vs_root)) = crate::app::vapoursynth_paths() else {
        eprintln!("error: VapourSynth (vspipe) is not installed");
        return 2;
    };
    if index_path.exists() {
        // Do not trust the mere existence: a killed pre-warm can leave a
        // partial file (a hard process kill skips the cleanup). Running
        // the check anyway costs about a second when the index is truly
        // warm, and lets LSMAS reject + rebuild a partial one right here
        // - so an `INDEX ready` verdict always follows a real read.
        println!(
            "INDEX file present, verifying with vspipe: {}",
            index_path.display()
        );
    }
    let t = std::time::Instant::now();
    let result = crate::app::index_prewarm::run_blocking(
        source.to_path_buf(),
        index_path.clone(),
        vspipe,
        vs_root,
    );
    match result {
        Ok(frames) => {
            println!(
                "INDEX ready frames={frames} seconds={:.1} path={}",
                t.elapsed().as_secs_f64(),
                index_path.display()
            );
            0
        }
        Err(why) => {
            eprintln!("INDEX failed: {why}");
            1
        }
    }
}

/// `--audio-queue <audio-settings.json> <source...> [--audio-queue-cancel-after <secs>]`:
/// run the Audio page's film queue (its engine, `app::audio_pass`)
/// synchronously with no window. Each source is probed, the same `wanted`
/// plan the page builds is queued, and the engine cooks one film at a
/// time. Machine lines for `test-audio-encode.ps1`:
/// `AUDIOQ entry <name> tracks=N`, `AUDIOQ skip <path>`,
/// `AUDIOQ ok|cancelled|failed <name> [why]`, `AUDIOQ exit <code>`.
/// Exit code: 0 all ready, 1 a failure, 2 setup error, 3 cancelled.
pub(crate) fn run_audio_queue(
    settings_path: &Path,
    sources: &[PathBuf],
    cancel_after: Option<u64>,
) -> i32 {
    let audio: essencoder_core::encode::AudioSettings = match std::fs::read_to_string(settings_path)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            essencoder_core::encode::AudioSettings::from_json_text(&text)
                .map_err(|e| format!("{}: {e}", settings_path.display()))
        }) {
        Ok(audio) => audio,
        Err(err) => {
            eprintln!("error: {err}");
            return 2;
        }
    };
    let manifest =
        match essencoder_core::ToolManifest::load(&essencoder_tools::paths::manifest_path()) {
            Ok(manifest) => manifest,
            Err(err) => {
                eprintln!("error: loading the tool manifest: {err}");
                return 2;
            }
        };
    let tools_dir = essencoder_tools::paths::tools_dir();
    let bin = |id: &str, name: &str| essencoder_tools::binary_path(&manifest, &tools_dir, id, name);
    let (Some(ffprobe), Some(ffmpeg)) = (
        bin("ffmpeg", "bin/ffprobe.exe"),
        bin("ffmpeg", "bin/ffmpeg.exe"),
    ) else {
        eprintln!("error: ffmpeg/ffprobe not found - install them with the Tools page first");
        return 2;
    };
    let cache_dir =
        essencoder_core::caches::CacheKind::Opus.dir(&essencoder_tools::paths::data_dir());
    let inner = Arc::new(Mutex::new(crate::app::audio_pass::QueueInner::default()));
    for src in sources {
        // The probe and vspipe-style children run with this folder as a
        // relative anchor nowhere - but the queue's log lines and cache
        // keys are path identities, so make them absolute like the GUI's.
        let src = if src.is_relative() {
            std::env::current_dir().unwrap_or_default().join(src)
        } else {
            src.clone()
        };
        let info = match crate::app::probe_ffprobe(&ffprobe, &src) {
            Ok(info) => info,
            Err(err) => {
                eprintln!("error: probing {}: {err}", src.display());
                return 2;
            }
        };
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| src.display().to_string());
        let Some((tracks, sig)) = crate::app::audio_pass::wanted(true, &src, &info, &audio) else {
            println!("AUDIOQ skip {} (nothing to encode)", src.display());
            continue;
        };
        println!("AUDIOQ entry {name} tracks={}", tracks.len());
        let mut q = inner.lock().unwrap();
        let id = q.entries.len() as u64 + 1;
        q.entries.push(crate::app::audio_pass::AudioQueueEntry {
            id,
            name,
            source: src.clone(),
            ffmpeg: ffmpeg.clone(),
            cache_dir: cache_dir.clone(),
            opus: audio.opus.clone(),
            tracks,
            sig,
            cancel: Arc::new(essencoder_runner::Cancel::new()),
            pids: Arc::new(Mutex::new(Vec::new())),
            state: crate::app::audio_pass::EntryState::Waiting,
        });
    }
    if inner.lock().unwrap().entries.is_empty() {
        println!("AUDIOQ exit 0 (empty)");
        return 0;
    }
    if let Some(secs) = cancel_after {
        // Stop the queue the way the page's Stop button does, N seconds in:
        // the running entry's flag + children (test-audio-encode's cancel
        // section: no orphan ffmpeg, no half FLAC left behind).
        let inner2 = inner.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let pids: Vec<u32> = {
                let mut pids = Vec::new();
                if let Ok(mut q) = inner2.lock() {
                    for e in q.entries.iter_mut() {
                        if e.state == crate::app::audio_pass::EntryState::Running {
                            e.cancel.signal();
                            if let Ok(mut v) = e.pids.lock() {
                                pids.append(&mut *v);
                            }
                        }
                    }
                }
                pids
            };
            for pid in pids {
                let _ = essencoder_runner::kill_pid(pid);
            }
        });
    }
    inner.lock().unwrap().alive = true;
    let send: Arc<dyn Fn(crate::app::WorkerEvent) + Send + Sync> = Arc::new(|ev| {
        if let crate::app::WorkerEvent::EncodeLine(line) = ev {
            println!("{line}");
        }
    });
    let registry = Arc::new(crate::app::audio_pass::AudioRegistry::default());
    crate::app::audio_pass::engine_pump(&inner, &registry, &send, &crate::app::audio_pass::run);
    let mut code = 0;
    for e in inner.lock().unwrap().entries.iter() {
        match &e.state {
            crate::app::audio_pass::EntryState::Done => println!("AUDIOQ ok {}", e.name),
            crate::app::audio_pass::EntryState::Cancelled => {
                println!("AUDIOQ cancelled {}", e.name);
                code = code.max(3);
            }
            crate::app::audio_pass::EntryState::Failed(why) => {
                println!("AUDIOQ failed {} {why}", e.name);
                code = 1;
            }
            crate::app::audio_pass::EntryState::Waiting
            | crate::app::audio_pass::EntryState::Running => {
                println!("AUDIOQ stuck {}", e.name);
                code = 1;
            }
        }
    }
    println!("AUDIOQ exit {code}");
    code
}

/// `--extract-hdr <source>`: run the HDR page's standalone "Extract HDR
/// metadata" pass synchronously with no window (end-to-end scripts): the
/// encoder's own extraction into `data/hdrcache`, cold or warm. Machine
/// lines: the pipeline's own log lines verbatim, then `HDREX dovi <path>`
/// / `HDREX hdr10plus <path>` for what was produced, and `HDREX exit
/// <code>` (0 done - a missing layer is a logged line, not a failure;
/// 2 setup error - no source, no tool installed, no dynamic layer found).
pub(crate) fn run_extract_hdr(source: &Path) -> i32 {
    let manifest =
        match essencoder_core::ToolManifest::load(&essencoder_tools::paths::manifest_path()) {
            Ok(manifest) => manifest,
            Err(err) => {
                eprintln!("error: loading the tool manifest: {err}");
                return 2;
            }
        };
    let tools_dir = essencoder_tools::paths::tools_dir();
    let bin = |id: &str, name: &str| essencoder_tools::binary_path(&manifest, &tools_dir, id, name);
    let Some(ffprobe) = bin("ffmpeg", "bin/ffprobe.exe") else {
        eprintln!("error: ffprobe not found - install ffmpeg with the Tools page first");
        return 2;
    };
    let info = match crate::app::probe_ffprobe(&ffprobe, source) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("error: probing {}: {err}", source.display());
            return 2;
        }
    };
    // Same plan the HDR page gates its button on (no test-encode flag:
    // extraction is always real here).
    let plan = essencoder_core::encode::dynamic_hdr_plan(&info.hdr, false);
    if !(plan.extract_rpu || plan.extract_hdr10plus) {
        eprintln!("HDREX exit 2 (no Dolby Vision or HDR10+ metadata in this source)");
        return 2;
    }
    let req = crate::app::hdr_extract_pass::HdrExtractReq {
        source: source.to_path_buf(),
        dovi_tool: bin("dovi_tool", ""),
        hdr10plus_tool: bin("hdr10plus_tool", ""),
        ffmpeg: bin("ffmpeg", "bin/ffmpeg.exe").filter(|p| p.is_file()),
        annexb_detour: essencoder_core::encode::hevc_needs_annexb_detour(
            &info.format_name,
            &info.codec,
        ),
        want_dovi: plan.extract_rpu,
        want_hdr10plus: plan.extract_hdr10plus,
    };
    let (result, lines) = crate::app::hdr_extract_pass::run_blocking(req);
    for line in &lines {
        println!("{line}");
    }
    if let Some(f) = &result.dovi {
        println!("HDREX dovi {}", f.display());
    }
    if let Some(f) = &result.hdr10plus {
        println!("HDREX hdr10plus {}", f.display());
    }
    println!("HDREX exit 0");
    0
}
