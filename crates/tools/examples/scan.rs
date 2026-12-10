//! Debug helper: run the real parallel tools scan and print each answer
//! as it arrives, with timing.
//!
//!   cargo run -p essencoder-tools --example scan -- <tools-root>
//!
//! (the app's own tools root is the `tools` folder next to its exe).

fn main() {
    let Some(root) = std::env::args().nth(1) else {
        eprintln!("usage: scan <tools-root>");
        std::process::exit(2);
    };
    let root = std::path::Path::new(&root);
    let manifest =
        essencoder_core::ToolManifest::load(&root.join("manifest.json")).expect("manifest.json");
    let start = std::time::Instant::now();
    let statuses = essencoder_tools::discover_tools_parallel(&manifest, root, |_, status| {
        println!(
            "[{:>6.2}s] {:<28} {}",
            start.elapsed().as_secs_f64(),
            status.display_name,
            if status.scanning {
                "scanning".to_string()
            } else if status.installed {
                format!("installed: {}", status.version.as_deref().unwrap_or("?"))
            } else {
                "not installed".to_string()
            }
        );
    });
    println!(
        "[{:>6.2}s] done, {} rows",
        start.elapsed().as_secs_f64(),
        statuses.len()
    );
}
