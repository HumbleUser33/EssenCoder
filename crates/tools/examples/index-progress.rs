//! Debug helper: run `vspipe --info` through the app's cancellable
//! streaming path and print every LSMAS index-build percent as it parses.
//! Proves the runner's live-line plumbing and `filters::lsmas_index_percent`
//! against the real tool.
//!
//!   cargo run -p essencoder-tools --example index-progress -- <vspipe.exe> <script.vpy>

use std::path::Path;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(vspipe), Some(vpy)) = (args.next(), args.next()) else {
        eprintln!("usage: index-progress <vspipe.exe> <script.vpy>");
        std::process::exit(2);
    };
    // Same environment as the app's index prime.
    let vs_root = Path::new(&vspipe)
        .parent()
        .unwrap()
        .ancestors()
        .find(|d| d.join("python312.dll").is_file() || d.join("python.exe").is_file())
        .unwrap_or(Path::new(&vspipe).parent().unwrap())
        .to_path_buf();
    let mut cmd = std::process::Command::new(&vspipe);
    cmd.args(["--info", &vpy, "--"]);
    let mut path_env = std::ffi::OsString::from(&vs_root);
    path_env.push(";");
    path_env.push(std::env::var_os("PATH").unwrap_or_default());
    cmd.env("PATH", path_env);

    let start = std::time::Instant::now();
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen_cb = seen.clone();
    let cancel = essencoder_runner::Cancel::new();
    let out = essencoder_runner::run_capture_cancellable_lines(
        &mut cmd,
        &cancel,
        |_| false,
        move |line| {
            if let Some(pct) = essencoder_core::filters::lsmas_index_percent(&line) {
                seen_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                println!(
                    "[{:>5.1}s] parsed percent: {pct}",
                    start.elapsed().as_secs_f64()
                );
            }
        },
    )
    .expect("spawn vspipe");
    let out = out.expect("not cancelled");
    let seen = seen.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "exit={:?}, {seen} percent line(s) parsed in {:.1} s",
        out.status.code(),
        start.elapsed().as_secs_f64()
    );
    if seen == 0 {
        println!("note: a warm .lwi prints nothing - delete it to test a cold build");
    }
}
