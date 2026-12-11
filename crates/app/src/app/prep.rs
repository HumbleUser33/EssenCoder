//! Cancellable runs of the silent preparation tools (`dovi_tool`,
//! `hdr10plus_tool`, `vspipe --info`) and the pid-registration guard every
//! spawned child of the encode pipeline uses.

use std::process::Command;
use std::sync::Mutex;

use essencoder_runner::Cancel;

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

/// The two pieces every silent preparation tool needs to be cancellable:
/// the flag a Cancel click raises and the pid list the kill walk drains.
/// Bundled so the prep helpers keep a short signature.
pub(crate) struct Prep<'a> {
    pub cancel: &'a Cancel,
    pub pids: &'a Mutex<Vec<u32>>,
}

/// Runs one **silent** preparation tool (`dovi_tool`, `hdr10plus_tool`,
/// `vspipe --info`): the tools print nothing per frame, so without this the
/// bar would sit frozen and Cancel could not reach them. The pid goes into
/// the caller's slot (with the spawn-vs-click guard), and the child is
/// killed the instant Cancel fires - no polling on Windows: the wait sleeps
/// in the kernel on both handles (`essencoder_runner::Cancel`).
/// `Ok(None)` means cancelled: the caller must abort the job, not treat it
/// as a tool failure.
pub(crate) fn run_prep_tool(
    cmd: &mut Command,
    prep: &Prep,
) -> std::io::Result<Option<std::process::Output>> {
    essencoder_runner::run_capture_cancellable(cmd, prep.cancel, |pid| {
        register_pid(prep.pids, prep.cancel, pid, &|p| {
            essencoder_runner::kill_pid(p).is_ok()
        })
    })
}

/// [`run_prep_tool`] that also sees the tool's stderr **lines live**: used
/// for the `vspipe --info` index prime, whose LSMAS progress lines drive a
/// real bar (`filters::lsmas_index_percent`). The callback runs on the
/// pipe-reader thread - it must only do cheap work (send an event).
pub(crate) fn run_prep_tool_lines(
    cmd: &mut Command,
    prep: &Prep,
    on_line: impl FnMut(String) + Send + 'static,
) -> std::io::Result<Option<std::process::Output>> {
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
}
