//! Child-process plumbing for EssenCoder.
//!
//! Rules: every child runs without a console window, its stderr/stdout are
//! always drained (never inherited by mistake), and on Windows every child
//! is assigned to a kill-on-close Job Object so nothing survives the app.

use std::io;
use std::process::{Command, Output};

/// Create a Job Object whose children are killed when its last handle
/// closes. Keep the returned guard alive for as long as the app runs.
#[cfg(windows)]
pub fn spawn_guard() -> JobGuard {
    JobGuard::create()
}

/// No-op guard on other platforms (the app targets Windows only, this
/// keeps the code portable for CI).
#[cfg(not(windows))]
pub fn spawn_guard() -> JobGuard {
    JobGuard
}

/// Run a command to completion with CREATE_NO_WINDOW, capturing stdout.
/// Stderr is drained but discarded (useful for `--version` probes).
pub fn run_capture(cmd: &mut Command) -> io::Result<Output> {
    configure(cmd);
    // `output()` reads both pipes on helper threads, so no deadlock.
    cmd.output()
}

/// Run a command to completion with CREATE_NO_WINDOW (stdout/stderr
/// inherited-null), returning only its exit status.
pub fn run_status(cmd: &mut Command) -> io::Result<std::process::ExitStatus> {
    configure(cmd);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
}

/// A cancel request shared between the UI and the worker threads.
///
/// The Windows build never polls: `run_capture_cancellable` sleeps in
/// `WaitForMultipleObjects` on the child process handle *and* an event
/// handle, so `signal` wakes a waiting worker immediately while it
/// consumes no CPU during the wait. Non-Windows targets (CI only) poll
/// the flag every 200 ms instead.
pub struct Cancel {
    flag: std::sync::atomic::AtomicBool,
    #[cfg(windows)]
    event: CancelEvent,
}

impl Cancel {
    pub fn new() -> Self {
        Self {
            flag: std::sync::atomic::AtomicBool::new(false),
            #[cfg(windows)]
            event: CancelEvent::create(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Raises the flag, then wakes the kernel waits. The flag goes up
    /// *before* the event fires: a child registering its pid right now
    /// (see the spawn-vs-click race) still sees it.
    pub fn signal(&self) {
        self.flag.store(true, std::sync::atomic::Ordering::Relaxed);
        #[cfg(windows)]
        self.event.fire();
    }
}

// Needed by `#[derive(Default)]` on the state structs that carry
// `Arc<Cancel>` (an unsignalled cancel token is what a fresh state wants).
impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

/// A manual-reset event (never auto): every wait that starts after the
/// click - a later stage, another thread - sees it raised too.
#[cfg(windows)]
struct CancelEvent(windows::Win32::Foundation::HANDLE);
// SAFETY: a Win32 event handle is process-wide - any thread may wait
// it or fire it - and the stored value is never mutated after creation.
#[cfg(windows)]
unsafe impl Send for CancelEvent {}
#[cfg(windows)]
unsafe impl Sync for CancelEvent {}

#[cfg(windows)]
impl CancelEvent {
    fn create() -> Self {
        use windows::Win32::System::Threading::CreateEventW;
        // SAFETY: no security attributes, no name; the returned handle
        // is checked. On failure (a handle that reports invalid) the
        // type degrades `run_capture_cancellable` to its poll fallback
        // instead of failing the app.
        match unsafe { CreateEventW(None, true, false, None) } {
            Ok(handle) if !handle.is_invalid() => Self(handle),
            _ => Self(windows::Win32::Foundation::HANDLE::default()),
        }
    }

    fn fire(&self) {
        use windows::Win32::System::Threading::SetEvent;
        // SAFETY: the handle is either valid or null (never used by the
        // wait); SetEvent on a null handle simply fails harmlessly.
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

#[cfg(windows)]
impl Drop for CancelEvent {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        // SAFETY: the handle was created by `create` and closed nowhere
        // else; null/invalid handles are skipped.
        unsafe {
            if !self.0.is_invalid() {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Run a command to completion capturing stdout/stderr, but kill it as
/// soon as `cancel` is raised: `Ok(None)` means cancelled. `on_spawn`
/// receives the child pid so the caller can register it (and return
/// true when it killed the child itself, closing the spawn-vs-click
/// race); a child killed that way is still reaped and reported as
/// cancelled.
///
/// stdout/stderr are drained on helper threads the whole time (a tool
/// printing more than the pipe buffer must never stall the wait).
pub fn run_capture_cancellable(
    cmd: &mut Command,
    cancel: &Cancel,
    on_spawn: impl FnOnce(u32) -> bool,
) -> io::Result<Option<Output>> {
    run_capture_cancellable_lines(cmd, cancel, on_spawn, |_| {})
}

/// [`run_capture_cancellable`] plus **live stderr lines**: every CR- or
/// LF-terminated line the child prints on stderr goes to `on_stderr_line`
/// as it arrives (progress tools rewrite their status with a bare `\r`,
/// which `BufRead::lines()` would never cut). stdout is still captured
/// whole, and `Output.stderr` keeps every byte: the live reader never
/// loses the final error text.
pub fn run_capture_cancellable_lines(
    cmd: &mut Command,
    cancel: &Cancel,
    on_spawn: impl FnOnce(u32) -> bool,
    on_stderr_line: impl FnMut(String) + Send + 'static,
) -> io::Result<Option<Output>> {
    configure(cmd);
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    assign_child(&child);
    let mut out_pipe = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("the child has no stdout pipe"))?;
    let mut err_pipe = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("the child has no stderr pipe"))?;
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut out_pipe, &mut buf).map(|_| buf)
    });
    let err_thread = std::thread::spawn(move || stream_err(&mut err_pipe, on_stderr_line));
    if on_spawn(child.id()) {
        // The caller killed it at registration. Reap the child; the pipe
        // reader threads are detached on purpose (see `wait_cancellable`:
        // a grandchild could hold the pipes open, and the output of a
        // cancelled run is discarded anyway).
        let _ = child.wait();
        drop((out_thread, err_thread));
        return Ok(None);
    }
    wait_cancellable(&mut child, cancel, out_thread, err_thread)
}

/// Read `pipe` to EOF: every byte lands in the returned buffer (the final
/// `Output.stderr`) and every CR/LF-terminated line also goes to `on_line`
/// live. Same split rule as `essencoder_core::lineio`, copied here because
/// the runner must not depend on the core crate.
fn stream_err(
    mut pipe: impl std::io::Read,
    mut on_line: impl FnMut(String),
) -> io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = std::io::Read::read(&mut pipe, &mut chunk)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        for &b in &chunk[..n] {
            if b == b'\n' || b == b'\r' {
                if !pending.is_empty() {
                    let line = std::mem::take(&mut pending);
                    on_line(String::from_utf8_lossy(&line).into_owned());
                }
            } else {
                pending.push(b);
            }
        }
    }
    if !pending.is_empty() {
        on_line(String::from_utf8_lossy(&pending).into_owned());
    }
    Ok(raw)
}

/// Waits for `child` (reading both pipes to EOF) until it exits or the
/// cancel wakes us. Windows: one kernel wait on the two handles.
/// Other platforms: a 200 ms poll, nothing here targets them for real.
#[cfg(windows)]
fn wait_cancellable(
    child: &mut std::process::Child,
    cancel: &Cancel,
    out_thread: std::thread::JoinHandle<io::Result<Vec<u8>>>,
    err_thread: std::thread::JoinHandle<io::Result<Vec<u8>>>,
) -> io::Result<Option<Output>> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};

    // Drain first if the cancel already happened (flag check before
    // the wait so a click between spawn and here cannot be missed).
    if cancel.is_cancelled() {
        let _ = child.kill();
        let _ = child.wait()?;
        // Detach: a grandchild of the killed child can keep the pipes
        // open for a while, and a cancelled run's output is discarded.
        drop((out_thread, err_thread));
        return Ok(None);
    }
    if cancel.event.0.is_invalid() {
        // Event creation failed: fall back to the portable poll.
        return wait_cancellable_poll(child, cancel, out_thread, err_thread);
    }
    let handles = [HANDLE(child.as_raw_handle()), cancel.event.0];
    // SAFETY: both handles are valid for the duration (the child is
    // alive until reaped below, the event lives in `cancel`); the
    // result is matched against WAIT_OBJECT_0/...+1 and everything
    // else goes through the defensive fallback.
    let w = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
    if w == WAIT_OBJECT_0 {
        let status = child.wait()?;
        let stdout = out_thread
            .join()
            .map_err(|_| io::Error::other("stdout reader thread panicked"))??;
        let stderr = err_thread
            .join()
            .map_err(|_| io::Error::other("stderr reader thread panicked"))??;
        return Ok(Some(Output {
            status,
            stdout,
            stderr,
        }));
    }
    if w.0 == WAIT_OBJECT_0.0 + 1 {
        let _ = child.kill();
        let _ = child.wait()?;
        drop((out_thread, err_thread));
        return Ok(None);
    }
    // WAIT_FAILED or anything unexpected: never hang on it.
    if cancel.is_cancelled() {
        let _ = child.kill();
        let _ = child.wait()?;
        drop((out_thread, err_thread));
        return Ok(None);
    }
    wait_cancellable_poll(child, cancel, out_thread, err_thread)
}

/// The 200 ms poll: the non-Windows path (CI) and the fallback when a
/// kernel wait is unavailable.
#[cfg(not(windows))]
fn wait_cancellable(
    child: &mut std::process::Child,
    cancel: &Cancel,
    out_thread: std::thread::JoinHandle<io::Result<Vec<u8>>>,
    err_thread: std::thread::JoinHandle<io::Result<Vec<u8>>>,
) -> io::Result<Option<Output>> {
    wait_cancellable_poll(child, cancel, out_thread, err_thread)
}

fn wait_cancellable_poll(
    child: &mut std::process::Child,
    cancel: &Cancel,
    out_thread: std::thread::JoinHandle<io::Result<Vec<u8>>>,
    err_thread: std::thread::JoinHandle<io::Result<Vec<u8>>>,
) -> io::Result<Option<Output>> {
    loop {
        if let Some(status) = child.try_wait()? {
            let stdout = out_thread
                .join()
                .map_err(|_| io::Error::other("stdout reader thread panicked"))??;
            let stderr = err_thread
                .join()
                .map_err(|_| io::Error::other("stderr reader thread panicked"))??;
            return Ok(Some(Output {
                status,
                stdout,
                stderr,
            }));
        }
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait()?;
            drop((out_thread, err_thread));
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// A child process with piped stdout/stderr, for live progress reading.
/// Take the pipes once (`take_stdout`/`take_stderr`), read them on helper
/// threads, then `wait`. `kill` stops a running encode.
pub struct StreamedChild {
    inner: std::process::Child,
    stdout: Option<std::process::ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
}

impl StreamedChild {
    /// Spawn with both pipes open, stdin null, assigned to the job.
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        Self::spawn_with_stdin(cmd, None)
    }

    /// Like `spawn`, but the child reads its stdin from `stdin` (e.g. the
    /// stdout of a `vspipe` process - the filter pipeline).
    pub fn spawn_with_stdin(
        cmd: &mut Command,
        stdin: Option<std::process::ChildStdout>,
    ) -> io::Result<Self> {
        configure(cmd);
        match stdin {
            Some(pipe) => cmd.stdin(std::process::Stdio::from(pipe)),
            None => cmd.stdin(std::process::Stdio::null()),
        };
        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        assign_child(&child);
        Ok(Self {
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            inner: child,
        })
    }

    pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.stdout.take()
    }

    /// Spawns the child with a stdin the **caller** writes to:
    /// `(child, stdin)`. Used to forward a stream (y4m) while framing and
    /// counting it, which a plain producer-to-child pipe cannot report.
    pub fn spawn_with_writable_stdin(
        cmd: &mut Command,
    ) -> io::Result<(Self, std::process::ChildStdin)> {
        configure(cmd);
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        assign_child(&child);
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("the child has no stdin"))?;
        Ok((
            Self {
                stdout: child.stdout.take(),
                stderr: child.stderr.take(),
                inner: child,
            },
            stdin,
        ))
    }

    pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.stderr.take()
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.inner.kill()
    }

    pub fn pid(&self) -> u32 {
        self.inner.id()
    }

    /// See the free function: run this child below normal priority.
    pub fn set_below_normal_priority(&self) {
        set_below_normal_priority(&self.inner);
    }

    pub fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        self.inner.wait()
    }

    /// Non-blocking [`wait`](Self::wait): `Ok(None)` while the child is
    /// still running - lets a caller enforce a deadline (a hung child)
    /// without parking a thread on it.
    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.inner.try_wait()
    }
}

/// Lowers a running child to `BELOW_NORMAL_PRIORITY_CLASS` so a background
/// helper (e.g. the overlapped grain-table analysis) never steals CPU from
/// the stage it runs beside (the Auto-Boost scoring). Best effort: a failed
/// SetPriorityClass simply leaves the child at normal priority.
pub fn set_below_normal_priority(child: &std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::{SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS};
        // SAFETY: the child is alive, so its raw handle is valid; the
        // return value is ignored on purpose (best effort).
        unsafe {
            let _ = SetPriorityClass(HANDLE(child.as_raw_handle()), BELOW_NORMAL_PRIORITY_CLASS);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = child;
    }
}

/// [`set_below_normal_priority`] for a child whose `Child` handle the
/// caller never holds - only the pid, reported by the spawn hook of the
/// cancellable runners (the source-index pre-warm). Best effort like the
/// handle version; returns whether the class actually changed.
pub fn set_below_normal_priority_pid(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS, PROCESS_SET_INFORMATION,
        };
        // SAFETY: standard OpenProcess/SetPriorityClass pair; the handle
        // is closed right after and every failure leaves the child as it
        // was (best effort).
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_SET_INFORMATION, false, pid) else {
                return false;
            };
            let ok = SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS).is_ok();
            let _ = CloseHandle(handle);
            ok
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// True when the pid still names a live process. Used to sweep temp
/// folders left behind by killed runs (a killed process never runs its
/// cleanup). A recycled pid answers alive: harmless, callers only sweep
/// their own `prefix-<pid>` folder names.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: plain OpenProcess/GetExitCodeProcess pair; the handle is
        // closed right after and every failure answer is checked.
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code).is_ok();
            let _ = CloseHandle(handle);
            ok && code == STILL_ACTIVE.0 as u32
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        true
    }
}

/// Terminate a process by pid (used to cancel a running encode whose
/// handle lives on the worker thread).
pub fn kill_pid(pid: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        // SAFETY: standard OpenProcess/TerminateProcess call; the handle
        // is closed right after, and errors are checked.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, false, pid)
                .map_err(|_| io::Error::last_os_error())?;
            let result = TerminateProcess(handle, 1).map_err(|_| io::Error::last_os_error());
            let _ = CloseHandle(handle);
            result
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Err(io::Error::other("kill_pid is Windows-only"))
    }
}

/// Freeze every thread of a running process. See [`resume_pid`] for the
/// mechanism and the refusal contract.
pub fn suspend_pid(pid: u32) -> bool {
    #[cfg(windows)]
    {
        nt_process_call(b"NtSuspendProcess\0", pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Undo [`suspend_pid`].
pub fn resume_pid(pid: u32) -> bool {
    #[cfg(windows)]
    {
        nt_process_call(b"NtResumeProcess\0", pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// The pair behind [`suspend_pid`] / [`resume_pid`]:
/// `NtSuspendProcess` / `NtResumeProcess`.
///
/// Both are `ntdll.dll` exports - undocumented but stable across every
/// supported Windows (they are what debuggers and process viewers freeze a
/// target with), and the `windows` crate does not declare them, so they are
/// resolved at runtime from the `ntdll.dll` every process already has
/// mapped. Nothing is loaded from disk.
///
/// A frozen process keeps its memory, its handles and its pipes: it simply
/// stops being scheduled. The `.vpy` producer that feeds the encoder keeps
/// writing until the pipe buffer fills, then blocks too - which is exactly
/// what "pause the encode" must mean (an encoder that only stops reading is
/// the only honest pause available for a pipeline). `TerminateProcess`
/// still works on a frozen process, so Cancel is never held hostage by a
/// pause; the app resumes before killing anyway.
///
/// `false` = refused: the process already exited, access was denied, or the
/// export is missing on an unusual setup. Never a panic - the caller keeps
/// an honest log line and the encode carries on untouched.
#[cfg(windows)]
fn nt_process_call(export: &[u8], pid: u32) -> bool {
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};

    /// `NTSTATUS NtXxxProcess(HANDLE ProcessHandle)` - `STATUS_SUCCESS` is 0.
    type NtProcessFn = unsafe extern "system" fn(HANDLE) -> i32;
    const STATUS_SUCCESS: i32 = 0;

    let ntdll: Vec<u16> = "ntdll.dll"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `ntdll.dll` is mapped into every process, so the by-name
    // handle is valid (and a failure is checked); `export` is a literal
    // NUL-terminated ASCII name. The function pointer is then called with
    // a handle this function opened itself and closes on every path, with
    // the single argument the declaration names. Transmuting the generic
    // `FARPROC` type to that signature is the standard resolution: all
    // pointers to `extern "system"` functions have the same size, and on
    // the x64 ABI (the only target this app ships) the argument register
    // is not affected by the declared prototype.
    unsafe {
        let Ok(module) = GetModuleHandleW(PCWSTR(ntdll.as_ptr())) else {
            return false;
        };
        let Some(addr) = GetProcAddress(module, PCSTR(export.as_ptr())) else {
            return false;
        };
        let call: NtProcessFn = std::mem::transmute(addr);
        let Ok(handle) = OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) else {
            return false;
        };
        let status = call(handle);
        let _ = CloseHandle(handle);
        status == STATUS_SUCCESS
    }
}

#[cfg(windows)]
fn configure(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    /// CREATE_NO_WINDOW
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn configure(_cmd: &mut Command) {}

/// Assigns a freshly spawned child to the job (Windows).
#[cfg(windows)]
pub(crate) fn assign_child(child: &std::process::Child) {
    if let Some(job) = JOB.get() {
        // SAFETY: `job` is a valid handle created once by the guard;
        // `child` is alive and its handle is valid while assigned.
        unsafe {
            let handle = windows::Win32::Foundation::HANDLE(child.as_raw_handle());
            let _ = windows::Win32::System::JobObjects::AssignProcessToJobObject(job.0, handle);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn assign_child(_child: &std::process::Child) {}

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

/// Win32 handles are process-wide; using them from other threads is safe.
#[cfg(windows)]
struct JobHandle(windows::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for JobHandle {}
#[cfg(windows)]
unsafe impl Sync for JobHandle {}

#[cfg(windows)]
static JOB: std::sync::OnceLock<JobHandle> = std::sync::OnceLock::new();

/// Guard keeping the kill-on-close job alive. Dropping it (at app exit)
/// terminates every child that was assigned.
pub struct JobGuard;

#[cfg(windows)]
impl JobGuard {
    fn create() -> Self {
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        // SAFETY: CreateJobObjectW with no security attributes is safe to
        // call; we check the returned handle.
        let job = unsafe { CreateJobObjectW(None, None) };
        match job {
            Ok(handle) if !handle.is_invalid() => {
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                // SAFETY: handle is valid, info is a correctly sized struct
                // for the chosen information class.
                let configured = unsafe {
                    SetInformationJobObject(
                        handle,
                        JobObjectExtendedLimitInformation,
                        &info as *const _ as *const core::ffi::c_void,
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    )
                };
                if configured.is_ok() {
                    // The process owns the job: keep the handle in a global
                    // so assign_child() can use it from any thread.
                    let _ = JOB.set(JobHandle(handle));
                } else {
                    // Failed to configure: close and run without job.
                    // SAFETY: the handle was created above and closed
                    // nowhere else - the global JOB never took it.
                    unsafe {
                        let _ = windows::Win32::Foundation::CloseHandle(handle);
                    }
                }
            }
            _ => {}
        }
        JobGuard
    }
}

#[cfg(not(windows))]
impl JobGuard {
    fn create() -> Self {
        JobGuard
    }
}

/// Total physically installed RAM in MiB, or None (non-Windows, or the
/// API returning a nonsense zero). Used to size the Auto-Boost scoring
/// workers (each one is a vspipe with its own frame cache).
pub fn installed_ram_mib() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;
        let mut kb = 0u64;
        // SAFETY: trivial out-parameter call.
        if unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) }.is_ok() && kb > 0 {
            Some(kb / 1024)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Free dedicated VRAM on the largest adapter, as DXGI sees it (local
/// memory budget minus current usage). Used to size the Auto-Boost
/// scoring workers when FFT3D occupies the GPU: the plugin serializes
/// frames per process, so several vspipe workers pay off, but each one
/// costs gigabytes of VRAM (see `docs/fft3d-performance.md`). `None`
/// when DXGI is unavailable, has no adapter with dedicated memory, or
/// predates `IDXGIAdapter3` - callers then keep their safest fallback.
pub fn dedicated_gpu_free_mib() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows::core::Interface;
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, IDXGIAdapter3, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
            DXGI_CREATE_FACTORY_FLAGS, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
            DXGI_QUERY_VIDEO_MEMORY_INFO,
        };
        // SAFETY: plain COM factory creation, no arguments to get wrong.
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.ok()?;
        let mut best: Option<(u64, u64)> = None;
        for i in 0.. {
            // SAFETY: a COM call on a live factory; the documented
            // failure past the last adapter is what ends the loop.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                break;
            };
            // SAFETY: COM call on the live adapter from the line above.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            // The FFT3D plugin picks the biggest OpenCL device; match it.
            if desc.DedicatedVideoMemory < 512 * 1024 * 1024 {
                continue;
            }
            let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() else {
                continue; // pre-Windows 10: no budget info
            };
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            // SAFETY: `info` is a default-initialized struct of the
            // exact type the API fills through the &mut reference.
            let q = unsafe {
                adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
            };
            if q.is_err() || info.Budget == 0 {
                continue;
            }
            let free = info.Budget.saturating_sub(info.CurrentUsage) / (1024 * 1024);
            // Track the largest dedicated adapter (what OpenCL picks),
            // not the emptiest one: a free small GPU must not mask a
            // busy discrete card.
            let dedicated = (desc.DedicatedVideoMemory / (1024 * 1024)) as u64;
            if best.is_none_or(|(_, d)| dedicated > d) {
                best = Some((free, dedicated));
            }
        }
        best.map(|(free, _)| free)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Filesystem name of the volume hosting `path` ("NTFS", "FAT32"...)
/// and its free space in bytes. For the audio pass's failure report
/// (field report 2026-12-13: ffmpeg refused to write the FLAC with
/// "Result too large" on one machine only - whether that volume caps
/// single files is answered here, in the log, at the moment it happens).
/// `None` when Windows does not answer (and on non-Windows).
pub fn volume_info(path: &std::path::Path) -> Option<(String, u64)> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumeInformationW};
        let wide: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut fs_name = [0u16; 64];
        let mut serial = 0u32;
        // SAFETY: NUL-terminated path, out-parameters are valid buffers.
        if unsafe {
            GetVolumeInformationW(
                PCWSTR(wide.as_ptr()),
                None,
                Some(&mut serial),
                None,
                None,
                Some(&mut fs_name),
            )
        }
        .is_err()
        {
            return None;
        }
        let fs = String::from_utf16_lossy(&fs_name)
            .trim_end_matches('\0')
            .to_string();
        let mut sectors_per_cluster = 0u32;
        let mut bytes_per_sector = 0u32;
        let mut free_clusters = 0u32;
        let mut total_clusters = 0u32;
        // SAFETY: same call pattern, the out-parameters are valid u32s.
        if unsafe {
            GetDiskFreeSpaceW(
                PCWSTR(wide.as_ptr()),
                Some(std::ptr::from_mut(&mut sectors_per_cluster)),
                Some(std::ptr::from_mut(&mut bytes_per_sector)),
                Some(std::ptr::from_mut(&mut free_clusters)),
                Some(std::ptr::from_mut(&mut total_clusters)),
            )
        }
        .is_err()
            || sectors_per_cluster == 0
            || bytes_per_sector == 0
        {
            return None;
        }
        let free = free_clusters as u64 * sectors_per_cluster as u64 * bytes_per_sector as u64;
        Some((fs, free))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Current local wall-clock time of day (hour, minute, second) for
/// resolving a scheduled queue start. `None` on non-Windows (CI only -
/// the app targets Windows).
pub fn local_time_of_day() -> Option<(u32, u32, u32)> {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: takes no arguments and returns a value struct; the
        // fields are read immediately, never trusted as handles.
        let st = unsafe { GetLocalTime() };
        Some((
            u32::from(st.wHour),
            u32::from(st.wMinute),
            u32::from(st.wSecond),
        ))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Keep the machine awake (system sleep blocked; the display may still
/// turn off) while `awake`, restoring the normal policy on `false`. The
/// flag is process-wide and dies with the process, so no cleanup is
/// needed at exit. Idempotent - callers only need to call on a
/// transition (a scheduled queue start waiting, or an encode running).
pub fn set_system_awake(awake: bool) {
    #[cfg(windows)]
    {
        use windows::Win32::System::Power::{
            SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
        };
        // SAFETY: only plain ES_* flag values go in; the return
        // (the previous state) is documented as nothing to uphold here.
        unsafe {
            if awake {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
            } else {
                // Drop the request, keep the continuous-reset semantic.
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = awake;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_ram_is_detected() {
        // On Windows the probe must report a plausible installed size
        // (>= 512 MiB), never a bogus zero that would starve the budget.
        if cfg!(windows) {
            let mib = installed_ram_mib().expect("Win32 probe returned None on Windows");
            assert!(mib >= 512, "implausible RAM: {mib} MiB");
        }
    }

    #[test]
    fn gpu_free_vram_probe_is_sane() {
        // None is acceptable (no DXGI / no dedicated GPU), a number must
        // be plausible and never exceed the physical VRAM of a desktop.
        if let Some(free) = dedicated_gpu_free_mib() {
            assert!(
                (128..200 * 1024).contains(&free),
                "implausible free VRAM: {free} MiB"
            );
        }
    }

    #[test]
    fn capture_stdout_of_simple_command() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo runner-test"]);
        let out = run_capture(&mut cmd).unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("runner-test"), "got: {text:?}");
    }

    #[test]
    fn a_frozen_child_waits_and_completes_after_the_resume() {
        if !cfg!(windows) {
            return;
        }
        // Stock `cmd` only (the runner's tests never need the tools folder):
        // the child spends about a second in `ping`, which is where the
        // pause sits. A frozen process is not gone: it must still be alive
        // mid-pause, exit 0 once resumed, and never need a kill.
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 3 127.0.0.1 > nul & exit 0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawning cmd");
        let pid = child.id();
        assert!(
            suspend_pid(pid),
            "freezing a process this app started itself must be accepted"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "the paused child must not have finished"
        );
        assert!(resume_pid(pid), "the same process must resume");
        assert!(
            child.wait().unwrap().success(),
            "the resumed child must finish its own work"
        );
    }

    #[test]
    fn freezing_a_missing_process_is_refused() {
        // No pid, no panic: the app turns a `false` into one honest log
        // line and the encode carries on (that is the whole contract).
        assert!(!suspend_pid(u32::MAX));
        assert!(!resume_pid(u32::MAX));
    }

    #[test]
    fn stream_err_splits_cr_lf_and_keeps_every_byte() {
        let data =
            b"Creating lwi index file 1%\rCreating lwi index file 2%\r\ntail without newline";
        let mut lines = Vec::new();
        let raw = stream_err(&data[..], |l| lines.push(l)).unwrap();
        assert_eq!(
            lines,
            [
                "Creating lwi index file 1%",
                "Creating lwi index file 2%",
                "tail without newline"
            ]
        );
        // The final Output.stderr must be untouched by the splitting.
        assert_eq!(raw, data);
    }

    #[test]
    fn lines_stream_from_a_real_child_stderr() {
        // The whole streaming path on a real OS child: the callback runs
        // before the child exits, and the captured stderr is complete.
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let mut cmd = Command::new("cmd");
        cmd.args([
            "/C",
            "echo first-err-line 1>&2 && echo second-err-line 1>&2",
        ]);
        let out = run_capture_cancellable_lines(
            &mut cmd,
            &Cancel::new(),
            |_| false,
            move |l| {
                tx.send(l).ok();
            },
        )
        .unwrap()
        .expect("not cancelled");
        assert!(out.status.success());
        let lines: Vec<String> = rx.iter().collect(); // sender dropped with the reader thread
        assert!(
            lines.iter().any(|l| l.trim() == "first-err-line")
                && lines.iter().any(|l| l.trim() == "second-err-line"),
            "streamed: {lines:?}"
        );
        let captured = String::from_utf8_lossy(&out.stderr);
        assert!(captured.contains("first-err-line"), "stderr: {captured:?}");
    }

    #[test]
    fn exit_code_is_visible() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit", "3"]);
        let out = run_capture(&mut cmd).unwrap();
        assert_eq!(out.status.code(), Some(3));
    }

    #[test]
    fn missing_binary_fails_with_io_error() {
        let mut cmd = Command::new("definitely-not-a-real-binary-xyz");
        let err = run_capture(&mut cmd);
        assert!(err.is_err());
    }

    #[cfg(windows)]
    #[test]
    fn guard_can_be_created_and_assigned() {
        let _guard = spawn_guard();
        let mut child = Command::new("cmd")
            .args(["/C", "echo hi"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assign_child(&child);
        let _ = child.wait();
    }

    #[test]
    fn streamed_child_reads_stdout() {
        use std::io::Read;
        let mut child =
            StreamedChild::spawn(Command::new("cmd").args(["/C", "echo streamed"])).unwrap();
        let mut out = String::new();
        child
            .take_stdout()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        // Drain stderr so the child cannot block on it.
        let mut err = Vec::new();
        child.take_stderr().unwrap().read_to_end(&mut err).unwrap();
        let status = child.wait().unwrap();
        assert!(status.success());
        assert!(out.contains("streamed"), "got: {out:?}");
    }

    #[test]
    fn cancellable_run_reports_a_normal_exit() {
        let cancel = Cancel::new();
        let out = run_capture_cancellable(
            Command::new("cmd").args(["/C", "echo cancellable"]),
            &cancel,
            |_| false,
        )
        .unwrap()
        .expect("not cancelled");
        assert!(out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("cancellable"),
            "stdout: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    /// A long-running child **directly** (not through `cmd /C`): exactly
    /// the production shape - dovi_tool, hdr10plus_tool and vspipe are our
    /// own children, and `cmd` would leave a grandchild holding the pipes.
    #[cfg(windows)]
    fn slow_child() -> Command {
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "300", "127.0.0.1"]);
        cmd
    }

    #[cfg(windows)]
    #[test]
    fn cancel_wakes_a_cancellable_run_immediately() {
        // `ping -n 300` would run five minutes: the kernel wait must end
        // the moment the event fires, not when the child does.
        let cancel = std::sync::Arc::new(Cancel::new());
        let cancel2 = cancel.clone();
        let killer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            cancel2.signal();
        });
        let at = std::time::Instant::now();
        let result = run_capture_cancellable(&mut slow_child(), &cancel, |_| false).unwrap();
        killer.join().unwrap();
        assert!(result.is_none(), "a cancelled run must report None");
        let secs = at.elapsed().as_secs_f64();
        assert!(secs < 10.0, "the cancel took {secs:.1} s to take effect");
    }

    #[cfg(windows)]
    #[test]
    fn cancel_racing_the_spawn_kills_at_registration() {
        // The register-vs-click race: the flag is already raised when
        // `on_spawn` runs, so the caller's registration kills the child;
        // the helper must reap it and report cancelled.
        let cancel = Cancel::new();
        cancel.signal();
        let at = std::time::Instant::now();
        let result =
            run_capture_cancellable(&mut slow_child(), &cancel, |pid| kill_pid(pid).is_ok())
                .unwrap();
        assert!(
            result.is_none(),
            "a killed-at-registration run must report None"
        );
        assert!(at.elapsed().as_secs_f64() < 10.0, "reaping took too long");
    }

    #[cfg(windows)]
    #[test]
    fn try_wait_reports_a_live_child_then_its_exit() {
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "5", "127.0.0.1"]);
        let mut child = StreamedChild::spawn(&mut cmd).unwrap();
        // The ping runs ~4 s: the first probe must see it alive...
        assert!(child.try_wait().unwrap().is_none());
        // ... and the bounded poll below must see it exit (killed on
        // timeout so a failure cannot hang the suite).
        let start = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(start.elapsed().as_secs_f64() < 30.0, "ping never exited");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let _ = status;
    }

    #[cfg(windows)]
    #[test]
    fn pid_alive_knows_this_process_and_an_impossible_pid() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(u32::MAX));
    }
}
