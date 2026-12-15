//! Debug helper: print the keyframe list and the frame count of an AV1 IVF
//! the way the Auto-Boost stages read it (`essencoder_core::ivf::ivf_scenes`
//! reads the OBU walk, no ffprobe). Cross-checks the app's scene list
//! against the bitstream of a real fast pass:
//!
//!   cargo run -p essencoder-tools --example ivf-keys -- <fastpass.ivf> [more.ivf ...]
//!
//! Compare with ffprobe (the historical oracle), same file:
//!
//!   ffprobe -v error -select_streams v:0 -skip_frame nokey -show_entries frame=pts -of csv=p=0 FILE

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: ivf-keys <fastpass.ivf> [more.ivf ...]");
        std::process::exit(2);
    }
    let mut bad = false;
    for path in &files {
        match essencoder_core::ivf::ivf_scenes(std::path::Path::new(path)) {
            Ok(s) => {
                println!("{path}:");
                println!("  frames: {}", s.frames);
                println!(
                    "  keyframes ({}): {}",
                    s.keyframes.len(),
                    list(&s.keyframes)
                );
            }
            Err(e) => {
                bad = true;
                println!("{path}: ERROR {e}");
            }
        }
    }
    if bad {
        std::process::exit(1);
    }
}

/// Compact list: runs of consecutive numbers collapse to `a-b`.
fn list(v: &[u64]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        let mut end = start;
        while i + 1 < v.len() && v[i + 1] == end + 1 {
            i += 1;
            end = v[i];
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&if start == end {
            start.to_string()
        } else {
            format!("{start}-{end}")
        });
        i += 1;
    }
    out
}
