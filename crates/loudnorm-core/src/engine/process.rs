//! Spawning engine processes so they cannot outlive the app.
//!
//! Every child is spawned with `kill_on_drop(true)`, plus:
//!
//! - **Linux:** `PR_SET_PDEATHSIG(SIGKILL)` in `pre_exec`, then a `getppid()`
//!   check that closes the race where the app died before `prctl` ran. The
//!   kernel sends the signal when the *thread* that forked the child exits,
//!   not the process, so every child is forked by one dedicated spawner
//!   thread that lives as long as the process. Tokio's blocking pool and
//!   runtime worker threads can exit at any time and must not be used. The
//!   spawner enters the caller's runtime (`Handle::enter`) before spawning,
//!   so the [`Child`] is registered with the runtime that will await it.
//! - **Windows:** every child is assigned, right after spawning, to one
//!   process-wide Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The
//!   job handle is never closed, so the OS closes it, and kills the
//!   children, when the app exits for any reason. ffmpeg does not start
//!   processes of its own, so the short window between spawn and
//!   assignment does not leak grandchildren. Children also get
//!   `CREATE_NO_WINDOW`, so a GUI app does not flash a console.
//! - **macOS:** there is no OS mechanism. A force-quit app leaves its
//!   ffmpeg running until it finishes. The crash journal and launch sweep
//!   (build plan §4, D-07; P3/P6) clean up after it.
//!
//! Before any of that, three things make sure only the engine binary itself
//! ever runs, and never untracked:
//!
//! - **Format** ([`super::exe::check_runnable`]): only an executable of this
//!   OS (ELF, Mach-O, PE) is started; `#!` scripts, text and anything else
//!   are refused before a process exists.
//! - **No shell, ever** (Unix): `std`'s fork path ends in `execvp`, which
//!   hands a file the kernel refuses with `ENOEXEC` (a truncated ELF, an
//!   empty `#!` line) to `/bin/sh`. So the child execs the engine itself:
//!   the last `pre_exec` step calls `execve` with the absolute path, argv
//!   and environment prepared before the fork. `execve` never searches
//!   `PATH` and never falls back to a shell; if it fails, its error is the
//!   spawn's error and nothing else runs. (Windows: `CreateProcessW` has no
//!   such fallback, and `std`'s `.bat`/`.cmd` handling is never reached
//!   because only PE files pass the format check.)
//! - **Runtime IO** (Unix): tokio registers the child's pipes with the
//!   runtime's IO driver *after* the process has started, and panics if the
//!   runtime has none. The child would then run on, unknown to the journal
//!   and never killed. The driver is probed first, so such a call fails
//!   without starting anything.

use std::io;

use tokio::process::{Child, Command};

/// Spawns `cmd` as an engine child. Must be called from inside a tokio
/// runtime with IO enabled. `cmd` must not use `env_clear` (the child's
/// environment is this process's plus `cmd`'s own variables).
pub(crate) async fn spawn(cmd: Command) -> io::Result<Child> {
    super::exe::check_runnable(std::path::Path::new(cmd.as_std().get_program()))?;
    spawn_unchecked(cmd).await
}

/// [`spawn`] without the format check (tests prove the exec path alone
/// never runs a shell).
pub(crate) async fn spawn_unchecked(mut cmd: Command) -> io::Result<Child> {
    #[cfg(unix)]
    runtime_has_io()?;
    cmd.kill_on_drop(true);
    platform::spawn(cmd).await
}

/// `Err` if the current tokio runtime cannot register pipes (built without
/// `enable_io`), checked without starting a process.
#[cfg(unix)]
fn runtime_has_io() -> io::Result<()> {
    // Creating a socket pair registers both ends with the IO driver, the
    // same step that panics for a child's pipes.
    match std::panic::catch_unwind(tokio::net::UnixStream::pair) {
        Ok(_) => Ok(()),
        Err(_) => Err(io::Error::other(
            "the engine needs a tokio runtime with IO enabled (enable_io)",
        )),
    }
}

/// The child's exec, done by the child itself with `execve` (see the
/// module docs). Register it **last**: on success it never returns.
#[cfg(unix)]
mod exec {
    use std::ffi::{CString, OsString};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use tokio::process::Command;

    fn cstring(bytes: &[u8]) -> io::Result<CString> {
        CString::new(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte"))
    }

    /// Makes `cmd`'s child call `execve` itself, with everything prepared
    /// here, before the fork: the child only reads these buffers.
    #[expect(
        unsafe_code,
        reason = "pre_exec is the only way to replace execvp with execve in the child"
    )]
    pub fn execve_last(cmd: &mut Command) -> io::Result<()> {
        let std_cmd = cmd.as_std();
        let program = super::super::exe::resolve_program(Path::new(std_cmd.get_program()))
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let program = std::path::absolute(&program)?;
        let path = cstring(program.as_os_str().as_bytes())?;

        let mut argv = vec![cstring(std_cmd.get_program().as_bytes())?];
        for a in std_cmd.get_args() {
            argv.push(cstring(a.as_bytes())?);
        }
        let mut env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        for (key, value) in std_cmd.get_envs() {
            env.retain(|(k, _)| k != key);
            if let Some(v) = value {
                env.push((key.to_owned(), v.to_owned()));
            }
        }
        let envp: Vec<CString> = env
            .iter()
            .map(|(k, v)| {
                let mut kv = k.as_bytes().to_vec();
                kv.push(b'=');
                kv.extend_from_slice(v.as_bytes());
                cstring(&kv)
            })
            .collect::<io::Result<_>>()?;
        // Null-terminated pointer arrays, as addresses: the CStrings' heap
        // buffers do not move when the vectors are moved into the closure.
        let ptrs = |v: &[CString]| -> Vec<usize> {
            v.iter()
                .map(|c| c.as_ptr() as usize)
                .chain(std::iter::once(0))
                .collect()
        };
        let (argv_ptrs, envp_ptrs) = (ptrs(&argv), ptrs(&envp));
        // SAFETY: the closure runs in the forked child, where only
        // async-signal-safe calls are allowed. It calls `execve` (safe) and
        // reads errno through `last_os_error` (no allocation). Every pointer
        // it passes points into `path`, `argv` and `envp`, which the
        // closure owns, so they live as long as it does; both pointer
        // arrays end with a null entry, as `execve` requires.
        unsafe {
            cmd.pre_exec(move || {
                let _keep = (&argv, &envp);
                libc::execve(
                    path.as_ptr(),
                    argv_ptrs.as_ptr().cast::<*const libc::c_char>(),
                    envp_ptrs.as_ptr().cast::<*const libc::c_char>(),
                );
                // Only reached if execve failed: report its error; never
                // try anything else.
                Err(io::Error::last_os_error())
            });
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io;
    use std::panic::AssertUnwindSafe;
    use std::sync::OnceLock;
    use std::sync::mpsc as std_mpsc;

    use tokio::process::{Child, Command};
    use tokio::runtime::Handle;
    use tokio::sync::oneshot;

    struct Request {
        cmd: Command,
        handle: Handle,
        reply: oneshot::Sender<io::Result<Child>>,
    }

    /// The spawner thread's queue. `None` if the thread could not start.
    static SPAWNER: OnceLock<Option<std_mpsc::Sender<Request>>> = OnceLock::new();

    fn spawner() -> io::Result<&'static std_mpsc::Sender<Request>> {
        SPAWNER
            .get_or_init(|| {
                let (tx, rx) = std_mpsc::channel::<Request>();
                std::thread::Builder::new()
                    .name("loudnorm-engine-spawner".into())
                    .spawn(move || {
                        // Never returns while the process lives: the static
                        // Sender is never dropped.
                        for mut req in rx {
                            let _guard = req.handle.enter();
                            // A panic must not kill the spawner and with it
                            // every later job: it becomes a spawn error. (The
                            // known cause, a runtime without IO, is refused
                            // before the request is sent; see the module
                            // docs.)
                            let result =
                                std::panic::catch_unwind(AssertUnwindSafe(|| req.cmd.spawn()))
                                    .unwrap_or_else(|_| {
                                        Err(io::Error::other("spawning the engine panicked"))
                                    });
                            // If the caller is gone, the returned Child is
                            // dropped here, inside the runtime, and killed.
                            let _ = req.reply.send(result);
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()
            .ok_or_else(|| io::Error::other("could not start the engine spawner thread"))
    }

    pub(super) async fn spawn(mut cmd: Command) -> io::Result<Child> {
        set_parent_death_signal(&mut cmd);
        super::exec::execve_last(&mut cmd)?;
        let (reply, rx) = oneshot::channel();
        spawner()?
            .send(Request {
                cmd,
                handle: Handle::current(),
                reply,
            })
            .map_err(|_| io::Error::other("the engine spawner thread has stopped"))?;
        rx.await
            .map_err(|_| io::Error::other("the engine spawner thread has stopped"))?
    }

    /// The child gets SIGKILL when the thread that forked it (the spawner)
    /// dies, which only happens when the app process dies.
    #[expect(
        unsafe_code,
        reason = "pre_exec is the only way to run prctl between fork and exec"
    )]
    fn set_parent_death_signal(cmd: &mut Command) {
        let parent = libc::pid_t::try_from(std::process::id()).unwrap_or(libc::pid_t::MAX);
        // SAFETY: the closure runs in the forked child before exec, where
        // only async-signal-safe calls are allowed. It calls only `prctl`
        // and `getppid` (both async-signal-safe), and builds its errors with
        // `last_os_error` / `from_raw_os_error`, which do not allocate. It
        // touches no locks or shared state; `parent` is a copied integer.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                // The app may have died between fork and prctl; then the
                // child was already re-parented and no signal will come.
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::sync::OnceLock;

    use tokio::process::{Child, Command};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// The job handle as an integer (raw handles are not `Send`), or the
    /// error from creating it. Never closed.
    static JOB: OnceLock<Result<usize, i32>> = OnceLock::new();

    fn job() -> io::Result<HANDLE> {
        match JOB.get_or_init(create_job) {
            Ok(h) => Ok(*h as HANDLE),
            Err(code) => Err(io::Error::from_raw_os_error(*code)),
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 FFI: creating and configuring the kill-on-close Job Object"
    )]
    fn create_job() -> Result<usize, i32> {
        let os_error = || io::Error::last_os_error().raw_os_error().unwrap_or(0);
        // SAFETY: both pointer arguments may be null (default security, no
        // name). The returned handle is checked before use.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(os_error());
        }
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is a valid job handle; the pointer and length
        // describe `info`, a live, correctly sized
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION, which matches the info class.
        let ok = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(os_error());
        }
        Ok(job as usize)
    }

    #[expect(unsafe_code, reason = "Win32 FFI: adding a child to the Job Object")]
    fn assign(job: HANDLE, child: &Child) -> io::Result<()> {
        let process = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("engine child exited before it was put in the job"))?;
        // SAFETY: `job` is the live job handle (never closed) and `process`
        // is the child's process handle, owned by `child`, which outlives
        // this call.
        let ok = unsafe { AssignProcessToJobObject(job, process as HANDLE) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) async fn spawn(mut cmd: Command) -> io::Result<Child> {
        let job = job()?;
        cmd.creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd.spawn()?;
        if let Err(e) = assign(job, &child) {
            // A child that already exited (fast failure, for example a bad
            // argument) cannot be assigned, but it cannot outlive the app
            // either: hand it back so its exit status and stderr are read.
            if matches!(child.try_wait(), Ok(Some(_))) {
                return Ok(child);
            }
            // Without the job the child could outlive the app: don't run it.
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(e);
        }
        Ok(child)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use std::io;

    use tokio::process::{Child, Command};

    /// No kill-on-parent-death on this OS (see the module docs).
    pub(super) async fn spawn(mut cmd: Command) -> io::Result<Child> {
        #[cfg(unix)]
        super::exec::execve_last(&mut cmd)?;
        cmd.spawn()
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn children_are_forked_by_the_spawner_thread() {
        // Spawning from two different runtimes works: each request carries
        // its own runtime handle.
        for _ in 0..2 {
            let mut cmd = tokio::process::Command::new("true");
            cmd.stdin(std::process::Stdio::null());
            let status = super::spawn(cmd).await.unwrap().wait().await.unwrap();
            assert!(status.success());
        }
        let other = std::thread::spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let cmd = tokio::process::Command::new("true");
                    super::spawn(cmd).await.unwrap().wait().await.unwrap()
                })
        });
        assert!(other.join().unwrap().success());
    }

    /// A runtime without IO would make tokio panic after the child has
    /// started, leaving it untracked: the spawn is refused before anything
    /// starts.
    #[cfg(unix)]
    #[test]
    fn a_runtime_without_io_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let result = rt.block_on(async {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.arg("-c").arg(format!("touch '{}'", marker.display()));
            super::spawn(cmd).await
        });
        let e = result.expect_err("refused");
        assert!(e.to_string().contains("enable_io"), "{e}");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!marker.exists(), "a process was started");
    }

    /// Files that `execvp` would hand to `/bin/sh` (the kernel refuses them
    /// with `ENOEXEC`), each with a +x bit and a payload that creates a
    /// stray file if any shell ever runs it.
    #[cfg(unix)]
    fn shell_bait(dir: &std::path::Path) -> Vec<(&'static str, std::path::PathBuf)> {
        use std::os::unix::fs::PermissionsExt;
        let payload = b"touch stray-file\n";
        // A real ELF cut short: right magic, nothing loadable.
        let sh = super::super::exe::resolve_program(std::path::Path::new("sh")).unwrap();
        let mut truncated = std::fs::read(sh).unwrap();
        truncated.truncate(200);
        let cases: [(&str, Vec<u8>); 4] = [
            ("no header", payload.to_vec()),
            ("empty #! line", [&b"#!\n"[..], payload].concat()),
            (
                "ELF magic, then a script",
                [&b"\x7fELF\n"[..], payload].concat(),
            ),
            ("truncated ELF", truncated),
        ];
        cases
            .into_iter()
            .map(|(name, bytes)| {
                let p = dir.join(name.replace(' ', "-"));
                std::fs::write(&p, bytes).unwrap();
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
                (name, p)
            })
            .collect()
    }

    /// Nothing that is not a program is ever run through `/bin/sh` (P6
    /// review): the format check refuses what it can see, and the `execve`
    /// exec path refuses the rest with the kernel's own `ENOEXEC`, even
    /// with the format check bypassed. No stray file appears in any case.
    #[cfg(unix)]
    #[tokio::test]
    async fn garbage_is_not_run_by_the_shell_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let stray = dir.path().join("stray-file");
        for (name, file) in shell_bait(dir.path()) {
            for checked in [true, false] {
                let mut cmd = tokio::process::Command::new(&file);
                cmd.current_dir(dir.path());
                let result = if checked {
                    super::spawn(cmd).await
                } else {
                    super::spawn_unchecked(cmd).await
                };
                let e = result.expect_err(name);
                // Ours: the format check, or the kernel refusing execve
                // (ENOEXEC; EBADMACHO on macOS for a cut Mach-O). A shell
                // would have meant a started child, not an error.
                let ours =
                    e.kind() == std::io::ErrorKind::InvalidData || e.raw_os_error().is_some();
                assert!(ours, "{name} (checked={checked}): {e}");
                if checked && name != "truncated ELF" && name != "ELF magic, then a script" {
                    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{name}: {e}");
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert!(!stray.exists(), "{name} (checked={checked}) ran in a shell");
            }
        }
    }

    /// The control for the test above: `std`'s fork path, taken whenever a
    /// `pre_exec` closure is set (as the PDEATHSIG one was), ends in
    /// glibc's `execvp`, which runs these files with `/bin/sh`. That is why
    /// the engine execs with `execve` itself. If this starts failing, the
    /// platform changed, not the app.
    #[cfg(target_os = "linux")]
    #[test]
    #[expect(
        unsafe_code,
        reason = "a no-op pre_exec, to take std's fork + execvp path"
    )]
    fn std_execvp_would_have_run_them_in_a_shell() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let stray = dir.path().join("stray-file");
        let (_, bait) = shell_bait(dir.path())
            .into_iter()
            .find(|(n, _)| *n == "empty #! line")
            .unwrap();
        let mut cmd = std::process::Command::new(&bait);
        cmd.current_dir(dir.path())
            .stderr(std::process::Stdio::null());
        // SAFETY: the closure does nothing, so it is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| Ok(()));
        }
        let status = cmd.status();
        assert!(status.is_ok(), "{status:?}");
        assert!(stray.exists(), "execvp's shell fallback ran it");
    }

    /// Windows has no shell fallback: a file that is not a PE is refused,
    /// by the format check and by `CreateProcessW` itself.
    #[cfg(windows)]
    #[tokio::test]
    async fn garbage_is_never_started_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("ffmpeg.exe");
        std::fs::write(&exe, b"echo x> stray-file\r\n").unwrap();
        for checked in [true, false] {
            let mut cmd = tokio::process::Command::new(&exe);
            cmd.current_dir(dir.path());
            let result = if checked {
                super::spawn(cmd).await
            } else {
                super::spawn_unchecked(cmd).await
            };
            let e = result.expect_err("refused");
            if checked {
                assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(!dir.path().join("stray-file").exists(), "checked={checked}");
        }
    }

    /// The PDEATHSIG gotcha: the signal fires when the *thread* that forked
    /// the child exits. A child requested from a short-lived thread must
    /// survive that thread, because the long-lived spawner forked it.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn child_survives_the_requesting_thread() {
        let handle = tokio::runtime::Handle::current();
        let mut child = std::thread::spawn(move || {
            let mut cmd = tokio::process::Command::new("sleep");
            cmd.arg("30");
            handle.block_on(super::spawn(cmd)).unwrap()
        })
        .join()
        .unwrap();
        // The requesting thread is gone; give a death signal time to land.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            child.try_wait().unwrap().is_none(),
            "child died with the thread that asked for it"
        );
        child.start_kill().unwrap();
        child.wait().await.unwrap();
    }
}
