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
pub fn assign_child(child: &std::process::Child) {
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
pub fn assign_child(_child: &std::process::Child) {}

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
            // EnumAdapters1 errors past the last adapter.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                break;
            };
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
}
