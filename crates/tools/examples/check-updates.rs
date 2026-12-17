//! Debug helper: run the real update check (network) and print, per tool,
//! whether a plan was made or the check said "already up to date".
//!
//!   cargo run -p essencoder-tools --example check-updates -- <tools-root>
//!
//! Reproducing the 0.5.0 mkvmerge bug: rename `<tools-root>\mkvmerge\
//! .installed.json` away and rerun - with the roadmap item 57 fallback the
//! check must STILL say "already up to date" (the probe's version equals
//! the page's), and the plan size must be the real archive size from the
//! site's Content-Length.

use std::path::{Path, PathBuf};

fn main() {
    let Some(root) = std::env::args().nth(1) else {
        eprintln!("usage: check-updates <tools-root>");
        std::process::exit(2);
    };
    let root = Path::new(&root);
    let manifest =
        essencoder_core::ToolManifest::load(&root.join("manifest.json")).expect("manifest.json");
    let statuses = essencoder_tools::discover_tools_parallel(&manifest, root, |_, _| {});
    // The app's settings live in `data/` next to `tools/`.
    let settings_path = root
        .parent()
        .map(|p| p.join("data").join("settings.json"))
        .unwrap_or_else(|| PathBuf::from("settings.json"));
    let settings = essencoder_core::AppSettings::load_or_default(&settings_path);
    let ids: Vec<String> = manifest.tools.keys().cloned().collect();
    for (id, result) in ids.into_iter().zip(essencoder_tools::plan_updates(
        &manifest, root, &statuses, &settings,
    )) {
        match result {
            Ok(plan) => println!(
                "{id:<16} PLAN {:>8} kB  tag {}",
                plan.size / 1000,
                plan.latest_tag
            ),
            Err(err) => println!("{id:<16} {err}"),
        }
    }
}
