//! Replays the app's grain-feed hop: `vspipe -c y4m <vpy> -` piped into
//! an analysis tool through the y4m framing/counting loop
//! (`y4m::pump_frames`) that `grain_table_pass` puts between them for
//! its progress bar - same children, same OS pipes, minus the progress
//! events. `scripts/probe-grain-feed.ps1` prices this hop against the
//! direct shell pipe (2026-12-20 field report: the grain phases use
//! ~20% of a 7800X3D and the feed is the suspect).
//!
//! cargo run -p essencoder-core --example grain-hop -- <vspipe> <vpy> <tool-exe> [tool args...]

use essencoder_core::y4m;
use std::process::{Command, Stdio};

fn main() {
    let mut it = std::env::args().skip(1);
    let (Some(vspipe), Some(vpy), Some(tool)) = (it.next(), it.next(), it.next()) else {
        eprintln!("usage: grain-hop <vspipe> <vpy> <tool-exe> [tool args...]");
        std::process::exit(2);
    };
    let tool_args: Vec<String> = it.collect();
    let mut prod = match Command::new(&vspipe)
        .args(["-c", "y4m", &vpy, "-"])
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(p) => p,
        Err(err) => {
            eprintln!("grain-hop: cannot start vspipe: {err}");
            std::process::exit(2);
        }
    };
    let mut child = match Command::new(&tool)
        .args(&tool_args)
        .stdin(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            eprintln!("grain-hop: cannot start the analysis tool: {err}");
            let _ = prod.kill();
            std::process::exit(2);
        }
    };
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = prod.stdout.take().expect("piped stdout");
    let pumped = y4m::pump_frames(&mut stdout, &mut stdin, |_| {});
    // Closing the writer is what lets the tool see EOF and finish.
    drop(stdin);
    let status = child.wait().expect("wait the analysis tool");
    // A dead tool leaves vspipe blocked on the broken pipe: the app's
    // own tail reaps it the same way (try_wait, then kill, then wait).
    let began = std::time::Instant::now();
    loop {
        if prod.try_wait().expect("wait vspipe").is_some() {
            break;
        }
        if began.elapsed().as_secs() > 5 {
            let _ = prod.kill();
            let _ = prod.wait();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    match pumped {
        Ok(p) => println!("HOP frames={} counted={}", p.frames, p.counted),
        Err(err) => println!("HOP pump error: {err}"),
    }
    println!("HOP tool_exit={}", status.code().unwrap_or(-1));
    std::process::exit(status.code().unwrap_or(-1));
}
