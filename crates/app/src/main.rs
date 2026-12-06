//! EssenCoder - a portable AV1 encoder front end for SVT-AV1-Essential.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod headless;

use eframe::egui;
use std::path::Path;

fn main() -> eframe::Result {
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
    let args: Vec<String> = std::env::args().collect();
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
        std::process::exit(headless::run(Path::new(path), cancel_after));
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([800.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "EssenCoder",
        options,
        Box::new(|cc| {
            // Lets egui display image files (crop preview JPEGs).
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::<app::EssenCoderApp>::default())
        }),
    )
}
