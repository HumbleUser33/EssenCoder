//! EssenCoder - a portable AV1 encoder front end for SVT-AV1-Essential.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod headless;
mod theme;

use eframe::egui;
use std::path::Path;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();

    // Query flags first: print and exit before touching anything else
    // (no job guard, no layout or manifest creation, no window).
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("EssenCoder v{}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "EssenCoder v{} - portable AV1 encoder front end for SVT-AV1-Essential.",
            env!("CARGO_PKG_VERSION")
        );
        println!();
        println!("Usage:");
        println!("  EssenCoder.exe");
        println!("      open the window");
        println!("  EssenCoder.exe --page <name>");
        println!("      open the window on one sidebar page (tools, video, audio,");
        println!("      subs, crop, denoise, resize, av1, grain, auto-boost,");
        println!("      muxing, encode, profiles) - see scripts/ui-screenshot.ps1");
        println!("  EssenCoder.exe --open <file> [--page <name>]");
        println!("      also load a source at startup, as the Video page's Open");
        println!("      button does (probe included) - for screenshots and tests");
        println!("  EssenCoder.exe --headless <jobs.json> [--cancel-after <secs>]");
        println!("                             [--pause-at-frac <0..1> [--pause-hold <secs>]]");
        println!("      run one queued job with no window (tests, batches)");
        println!("      exit code: 0 ok, 1 failure, 2 usage error, 3 cancelled");
        println!("      --pause-at-frac freezes the encoder once it is that far");
        println!("      through its frames and resumes it after --pause-hold (8 s");
        println!("      default) - the Encode page's Pause button, for test-pause.ps1");
        println!("  EssenCoder.exe --autofit <file> [--autofit-crop l,t,r,b]");
        println!("      the Denoise page's film analysis with no window - prints");
        println!("      the AUTOFIT machine line (the test-autofit.ps1 script)");
        println!("  EssenCoder.exe --crop-detect <file> [--crop-detect-at <secs>]");
        println!("      the Crop page's black-bar detection with no window -");
        println!("      prints the raw CROPDETECT lines and the merged borders");
        println!("  EssenCoder.exe --audio-gain <file> [--audio-gain-at <index>]");
        println!("      measure audio track(s) and print the gain each volume");
        println!("      target would apply - no encode (check-audio-gain.ps1)");
        println!("  EssenCoder.exe --index-prewarm <file>");
        println!("      build the shared LSMAS source index (the Video page's");
        println!("      background pre-warm) with no window - for the test scripts");
        println!("  EssenCoder.exe --extract-hdr <file>");
        println!("      the HDR page's standalone metadata extraction with no");
        println!("      window (dovi_tool / hdr10plus_tool into the cache) - HDREX lines");
        println!("  EssenCoder.exe --audio-queue <audio.json> <file...>");
        println!("      [--audio-queue-cancel-after <secs>]");
        println!("      run the Audio page's Opus film queue with no window, one");
        println!("      film at a time - prints AUDIOQ ... lines (test scripts)");
        std::process::exit(0);
    }

    // Keep children (encoder, tar, ...) killed if this process dies.
    let _job_guard = essencoder_runner::spawn_guard();

    // Portable layout next to the exe; first launch writes tools/manifest.json.
    if let Err(err) = essencoder_tools::paths::ensure_layout() {
        return Err(eframe::Error::AppCreation(Box::new(err)));
    }
    if let Err(err) = essencoder_tools::default_manifest::ensure_default_manifest(
        &essencoder_tools::paths::manifest_path(),
    ) {
        return Err(eframe::Error::AppCreation(err.into()));
    }

    // `--headless <jobs.json> [--cancel-after <secs>]`: run one queued job
    // with no window (tests, batches). See headless.rs.
    if let Some(pos) = args.iter().position(|arg| arg == "--headless") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --headless <jobs.json> [--cancel-after <secs>]");
            std::process::exit(2);
        };
        let cancel_after = args
            .iter()
            .position(|arg| arg == "--cancel-after")
            .and_then(|p| args.get(p + 1))
            .and_then(|v| v.parse::<u64>().ok());
        // `--pause-at-frac F [--pause-hold M]`: freeze the final encoder once
        // it is F (0..1) through its frames and let it run again M seconds
        // later (8 by default). Same call the Pause button makes, so a script
        // can prove a pause costs nothing but time. A fraction, not seconds:
        // it must land mid-encode whatever the machine's speed.
        let pause_at = args
            .iter()
            .position(|arg| arg == "--pause-at-frac")
            .and_then(|p| args.get(p + 1))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|f| *f > 0.0 && *f < 1.0);
        let pause = pause_at.map(|at| {
            let hold = args
                .iter()
                .position(|arg| arg == "--pause-hold")
                .and_then(|p| args.get(p + 1))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(8);
            (at, hold)
        });
        std::process::exit(headless::run(Path::new(path), cancel_after, pause));
    }

    // `--autofit <source> [--autofit-crop l,t,r,b]`: run the auto FFT3D
    // fitting probe with no window (the test-autofit.ps1 script).
    if let Some(pos) = args.iter().position(|arg| arg == "--autofit") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --autofit <source> [--autofit-crop l,t,r,b]");
            std::process::exit(2);
        };
        let crop = args
            .iter()
            .position(|arg| arg == "--autofit-crop")
            .and_then(|p| args.get(p + 1))
            .map(|v| {
                let n: Vec<u32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if n.len() == 4 {
                    (n[0], n[1], n[2], n[3])
                } else {
                    eprintln!("error: --autofit-crop wants four numbers: l,t,r,b");
                    std::process::exit(2);
                }
            });
        std::process::exit(headless::run_autofit(Path::new(path), crop));
    }

    // `--crop-detect <source> [--crop-detect-at <secs>]`: run the Crop
    // page's black-bar detection with no window (the test-crop.ps1 script).
    if let Some(pos) = args.iter().position(|arg| arg == "--crop-detect") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --crop-detect <source> [--crop-detect-at <secs>]");
            std::process::exit(2);
        };
        let at = args
            .iter()
            .position(|arg| arg == "--crop-detect-at")
            .and_then(|p| args.get(p + 1))
            .and_then(|v| v.parse::<f64>().ok());
        std::process::exit(headless::run_crop_detect(Path::new(path), at));
    }

    // `--audio-gain <source> [--audio-gain-at <stream index>]`: measure the
    // audio track(s) with the Audio page's own chain and print what each
    // volume choice would apply - no encode (see check-audio-gain.ps1).
    if let Some(pos) = args.iter().position(|arg| arg == "--audio-gain") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --audio-gain <source> [--audio-gain-at <stream index>]");
            std::process::exit(2);
        };
        let only = args
            .iter()
            .position(|arg| arg == "--audio-gain-at")
            .and_then(|p| args.get(p + 1))
            .and_then(|v| v.parse::<u32>().ok());
        std::process::exit(headless::run_audio_gain(Path::new(path), only));
    }

    // `--index-prewarm <source>`: build the shared LSMAS source index with
    // no window - the Video page's background pre-warm run synchronously,
    // for the end-to-end scripts (prints INDEX ...).
    if let Some(pos) = args.iter().position(|arg| arg == "--index-prewarm") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --index-prewarm <source>");
            std::process::exit(2);
        };
        std::process::exit(headless::run_index_prewarm(Path::new(path)));
    }

    // `--extract-hdr <source>`: run the HDR page's standalone "Extract HDR
    // metadata" pass with no window, synchronously, for the end-to-end
    // scripts (prints the pipeline's lines then HDREX ...).
    if let Some(pos) = args.iter().position(|arg| arg == "--extract-hdr") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --extract-hdr <source>");
            std::process::exit(2);
        };
        std::process::exit(headless::run_extract_hdr(Path::new(path)));
    }

    // `--audio-queue <audio-settings.json> <source...> [--audio-queue-cancel-after <secs>]`:
    // run the Audio page's Opus film queue with no window - the engine,
    // one film at a time (for the end-to-end scripts; prints AUDIOQ ...).
    if let Some(pos) = args.iter().position(|arg| arg == "--audio-queue") {
        let Some(path) = args.get(pos + 1) else {
            eprintln!("usage: EssenCoder --audio-queue <audio-settings.json> <source...>");
            std::process::exit(2);
        };
        let mut sources: Vec<std::path::PathBuf> = Vec::new();
        let mut cancel_after = None;
        let mut i = pos + 2;
        while i < args.len() {
            if args[i] == "--audio-queue-cancel-after" {
                cancel_after = args.get(i + 1).and_then(|v| v.parse::<u64>().ok());
                i += 2;
                continue;
            }
            sources.push(std::path::PathBuf::from(&args[i]));
            i += 1;
        }
        if sources.is_empty() {
            eprintln!("usage: EssenCoder --audio-queue <audio-settings.json> <source...>");
            std::process::exit(2);
        }
        std::process::exit(headless::run_audio_queue(
            Path::new(path),
            &sources,
            cancel_after,
        ));
    }

    // `--page <name>`: which sidebar page to open on (see Section::from_name).
    // scripts/ui-screenshot.ps1 shoots every page with it; an unknown name
    // only warns, the window still opens on Tools.
    let page = args
        .iter()
        .position(|arg| arg == "--page")
        .and_then(|p| args.get(p + 1))
        .cloned();

    // `--open <file>`: load a source at startup exactly as the Video page's
    // Open button does (probe included). scripts/ui-screenshot.ps1 uses it to
    // shoot a page full of real data instead of an empty one.
    let open = args
        .iter()
        .position(|arg| arg == "--open")
        .and_then(|p| args.get(p + 1))
        .map(std::path::PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 760.0])
            // 1024, not egui's 800 default thinking: measured with
            // scripts/ui-screenshot.ps1 (roadmap item 57) - at narrower
            // widths the Muxing row loses its flag columns and the queue
            // toolbar loses "Clear finished". Height stays free: every
            // page scrolls vertically.
            .with_min_inner_size([1024.0, 560.0])
            // The 256 px PNG next to the .ico: replaces the egui default
            // logo in the title bar and the taskbar (the .ico itself only
            // styles the file in Explorer).
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../resources/EssenCoder.png"))
                    .expect("bundled EssenCoder.png is not a valid icon"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "EssenCoder",
        options,
        Box::new(|cc| {
            // The whole look lives in theme.rs (dark only by decision).
            let look = theme::apply(&cc.egui_ctx);
            let mut app = app::EssenCoderApp::default();
            app.push_log(look);
            if let Some(name) = page {
                if !app.open_page(&name) {
                    eprintln!("warning: unknown --page '{name}', opening Tools");
                }
            }
            if let Some(path) = open {
                if path.is_file() {
                    app.open_source(&cc.egui_ctx, path);
                } else {
                    eprintln!("warning: --open '{}': not a file", path.display());
                }
            }
            // Kick off the background tools/ scan the moment the app
            // exists: the window shows right away, versions fill in as
            // the parallel probes answer.
            app.start_tools_scan(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
