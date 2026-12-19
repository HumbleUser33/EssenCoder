//! Cancellable runs of the silent preparation tools (`dovi_tool`,
//! `hdr10plus_tool`, `vspipe --info`) and the pid-registration guard every
//! spawned child of the encode pipeline uses.

use std::ffi::OsStr;
use std::process::Command;
use std::sync::Mutex;

use essencoder_runner::Cancel;

use super::WorkerEvent;

/// Format a program + its arguments as one copy-pasteable Windows command
/// line (the "Commands run this job" card). Quoting follows the rule Windows
/// itself uses when it splits a command line back into arguments
/// (`CommandLineToArgvW`): an argument is quoted when it is empty or carries
/// whitespace or a quote, embedded quotes are escaped with backslashes, and
/// a run of backslashes right before a quote (or the closing quote) doubles.
/// Non-UTF-8 arguments go through lossy conversion - this string displays
/// and copies, it is never executed.
pub(crate) fn display_command<'a>(
    program: &OsStr,
    args: impl IntoIterator<Item = &'a OsStr>,
) -> String {
    let mut out = quote_windows_arg(&program.to_string_lossy());
    for arg in args {
        out.push(' ');
        out.push_str(&quote_windows_arg(&arg.to_string_lossy()));
    }
    out
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 8);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            // Backslashes are only COUNTED until what follows says whether
            // they are literal or escaping - emitting them here would
            // double them at the quote and at the closing one.
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
    }
    // Trailing backslashes would escape the closing quote.
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Reports one started child (label + exact command line) to the Encode
/// page's "Commands run this job" card. Every spawn of a job calls this,
/// through [`run_prep_tool`] or directly.
pub(crate) fn note_command(send: &(dyn Fn(WorkerEvent) + Send + Sync), label: &str, cmd: &Command) {
    send(WorkerEvent::JobCommand {
        label: label.to_string(),
        line: display_command(cmd.get_program(), cmd.get_args()),
    });
}

/// Registers a freshly spawned child so Cancel can kill it, then re-reads
/// the cancel flag. A click landing between the spawn and this push would
/// otherwise have drained the list before the pid was in it, and the child
/// would survive the cancel - so self-kill when the flag is already set
/// (the cancel side stores the flag *before* draining, which makes the
/// two orders cover each other with no gap). Returns true when the pid was
/// killed here.
pub(crate) fn register_pid(
    pids: &Mutex<Vec<u32>>,
    cancel: &Cancel,
    pid: u32,
    kill: &dyn Fn(u32) -> bool,
) -> bool {
    pids.lock().unwrap().push(pid);
    cancel.is_cancelled() && kill(pid)
}

/// [`register_pid`] with the standard kill (Windows TerminateProcess), for
/// the boost/encode workers that spawn a child and register it in one step.
/// Without it a worker's raw `pids.lock().push(..)` would leave the spawn-vs-
/// click gap open and a child started just as Cancel drained the list would
/// survive. The caller's own end-of-pass kill + `is_cancelled` check still
/// reaps it; this only closes the window where it could run unsupervised.
pub(crate) fn register_child(pids: &Mutex<Vec<u32>>, cancel: &Cancel, pid: u32) {
    register_pid(pids, cancel, pid, &|p| {
        essencoder_runner::kill_pid(p).is_ok()
    });
}

/// The two pieces every silent preparation tool needs to be cancellable:
/// the flag a Cancel click raises and the pid list the kill walk drains.
/// Bundled so the prep helpers keep a short signature.
pub(crate) struct Prep<'a> {
    pub cancel: &'a Cancel,
    pub pids: &'a Mutex<Vec<u32>>,
    /// Where to report each started tool's command line (the Encode page's
    /// "Commands run this job" card). `None` for runs that are not part of
    /// an encode job (the Denoise page's auto-fit probe).
    pub report: Option<&'a (dyn Fn(WorkerEvent) + Send + Sync)>,
    /// Live progress of the child: every ffmpeg-style `time=<position>` stats
    /// line calls it with the position in seconds (the caller divides by the
    /// stream's duration - the runner does not know what is being read).
    /// Set immediately before a run (a `Prep` may serve several children);
    /// `Some` switches [`run_prep_tool`] from silent capture to line
    /// streaming, cancel and pid registration unchanged.
    #[allow(clippy::type_complexity)]
    pub progress: Option<std::sync::Arc<dyn Fn(f64) + Send + Sync>>,
}

/// Runs one **silent** preparation tool (`dovi_tool`, `hdr10plus_tool`,
/// `vspipe --info`): the tools print nothing per frame, so without this the
/// bar would sit frozen and Cancel could not reach them. The pid goes into
/// the caller's slot (with the spawn-vs-click guard), and the child is
/// killed the instant Cancel fires - no polling on Windows: the wait sleeps
/// in the kernel on both handles (`essencoder_runner::Cancel`).
/// `Ok(None)` means cancelled: the caller must abort the job, not treat it
/// as a tool failure. `label` names this step in the commands card.
pub(crate) fn run_prep_tool(
    cmd: &mut Command,
    label: &str,
    prep: &Prep,
) -> std::io::Result<Option<std::process::Output>> {
    if let Some(send) = prep.report {
        note_command(send, label, cmd);
    }
    let register = |pid: u32| {
        register_pid(prep.pids, prep.cancel, pid, &|p| {
            essencoder_runner::kill_pid(p).is_ok()
        })
    };
    if let Some(prog) = prep.progress.clone() {
        // A progress listener wants ffmpeg's stats lines: stream them, feed
        // the positions, and let the same wait/kill path collect the child.
        // The stats lines carry no other useful output, so nothing else of
        // the line has to survive (the capture variant never streams).
        return essencoder_runner::run_capture_cancellable_lines(
            cmd,
            prep.cancel,
            register,
            move |line| {
                if let Some(secs) = essencoder_core::encode::ffmpeg_time_secs(&line) {
                    prog(secs);
                }
            },
        );
    }
    essencoder_runner::run_capture_cancellable(cmd, prep.cancel, register)
}

/// [`run_prep_tool`] that also sees the tool's stderr **lines live**: used
/// for the `vspipe --info` index prime, whose LSMAS progress lines drive a
/// real bar (`filters::lsmas_index_percent`). The callback runs on the
/// pipe-reader thread - it must only do cheap work (send an event).
pub(crate) fn run_prep_tool_lines(
    cmd: &mut Command,
    label: &str,
    prep: &Prep,
    on_line: impl FnMut(String) + Send + 'static,
) -> std::io::Result<Option<std::process::Output>> {
    if let Some(send) = prep.report {
        note_command(send, label, cmd);
    }
    essencoder_runner::run_capture_cancellable_lines(
        cmd,
        prep.cancel,
        |pid| {
            register_pid(prep.pids, prep.cancel, pid, &|p| {
                essencoder_runner::kill_pid(p).is_ok()
            })
        },
        on_line,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The audio stage's contract end to end: an ffmpeg-style stats line
    /// written on a real child's stderr reaches the progress hook as
    /// seconds (this is what switches `run_prep_tool` to line streaming).
    #[test]
    fn a_childs_time_line_reaches_the_progress_hook() {
        use std::sync::Arc;
        let seen: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
        let hook = {
            let seen = seen.clone();
            Arc::new(move |secs: f64| seen.lock().unwrap().push(secs))
        };
        let cancel = Cancel::new();
        let pids: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let prep = Prep {
            cancel: &cancel,
            pids: &pids,
            report: None,
            progress: Some(hook),
        };
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo frame= 0 time=00:01:23.45 speed=1x 1>&2"]);
        let out = run_prep_tool(&mut cmd, "progress probe", &prep)
            .unwrap()
            .expect("not cancelled");
        assert!(out.status.success(), "cmd echo to stderr failed");
        let got = seen.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "one stats line, one position: {got:?}");
        assert!((got[0] - 83.45).abs() < 1e-6, "got {got:?}");
    }

    #[test]
    fn register_pid_self_kills_when_cancel_arrives_at_registration() {
        let pids: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        let cancel = Cancel::new();
        let killed: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        let kill = |pid: u32| {
            killed.lock().unwrap().push(pid);
            true
        };
        assert!(
            !register_pid(&pids, &cancel, 10, &kill),
            "no cancel pending: the child stays"
        );
        // The click landed between spawn and registration: the cancel
        // side already drained, only the self-kill can catch this pid.
        cancel.signal();
        assert!(
            register_pid(&pids, &cancel, 11, &kill),
            "cancel raced in: the pass must kill its own child"
        );
        assert_eq!(*pids.lock().unwrap(), vec![10, 11]);
        assert_eq!(*killed.lock().unwrap(), vec![11]);
    }

    /// Read back one displayed argument the way Windows' own command-line
    /// parser does: a backslash run followed by a quote half-escapes (odd =
    //  one literal quote eaten), an unescaped quote closes the argument.
    fn parse_back(quoted: &str) -> Option<String> {
        if !quoted.starts_with('"') {
            return Some(quoted.to_string());
        }
        let mut back = String::new();
        let mut pending = 0usize;
        let mut closed = false;
        for c in quoted[1..].chars() {
            if c == '\\' {
                pending += 1;
                continue;
            }
            if c == '"' {
                back.push_str(&"\\".repeat(pending / 2));
                if pending % 2 == 1 {
                    back.push('"'); // the quote was escaped: it is content
                    pending = 0;
                    continue;
                }
                closed = true;
                break;
            }
            back.push_str(&"\\".repeat(pending));
            pending = 0;
            back.push(c);
        }
        closed.then_some(back)
    }

    #[test]
    fn command_display_quotes_only_what_needs_it() {
        let args: Vec<std::ffi::OsString> = ["--crf", "28", "-o", r"C:\out file.ivf"]
            .iter()
            .map(std::ffi::OsString::from)
            .collect();
        let line = display_command(
            OsStr::new(r"C:\tools\svt-av1\SvtAv1EncApp.exe"),
            args.iter().map(OsStr::new),
        );
        assert_eq!(
            line,
            r#"C:\tools\svt-av1\SvtAv1EncApp.exe --crf 28 -o "C:\out file.ivf""#
        );
    }

    #[test]
    fn a_displayed_argument_reads_back_exactly() {
        for arg in [
            "plain",
            "with space",
            "with\"quote",
            r"back\slash",
            r"ends-with-backslash\",
            r#"quote"at\end\"#,
            r#"\\"#,
            "",
            "--zones=0 100 30 100 200 40",
        ] {
            let quoted = quote_windows_arg(arg);
            assert_eq!(
                parse_back(&quoted).as_deref(),
                Some(arg),
                "round-trip failed for {arg:?} (shown as {quoted:?})"
            );
        }
    }
}
