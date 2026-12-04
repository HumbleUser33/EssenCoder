//! EssenCoder - a portable AV1 encoder front end for SVT-AV1-Essential.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use eframe::egui;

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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([800.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "EssenCoder",
        options,
        Box::new(|_cc| Ok(Box::<app::EssenCoderApp>::default())),
    )
}
