//! Process helpers for Xvfb and the target application.
//!
//! Every spawn here MUST be called from the supervisor's main thread: PR_SET_PDEATHSIG fires when
//! the thread that created the child exits, and only the main thread lives as long as the
//! supervisor (spec §5.4). clippy.toml's `disallowed-methods` confines `Command::spawn` to this
//! module and `cli::launch`; the main-thread requirement itself is still checked by review.
use super::LaunchConfig;
use super::logs;
use crate::cli::error::{CliError, ErrorCode};
use crate::session::dir::SessionPaths;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Grace period between SIGTERM and SIGKILL for the application's process group (spec §5.4).
pub const TERM_GRACE: Duration = Duration::from_millis(3000);
const XVFB_GRACE: Duration = Duration::from_millis(2000);
const POLL: Duration = Duration::from_millis(20);
/// Where Xvfb puts its socket files. Fixed in the X server; TMPDIR does not move it.
const X11_SOCKET_DIR: &str = "/tmp/.X11-unix";

pub fn is_executable(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c` is a valid NUL-terminated string.
    p.is_file() && unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0
}

/// Search `PATH` (given explicitly so tests need not touch the process env) for an executable.
pub fn which_in(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path = path?;
    std::env::split_paths(path)
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.join(name))
        .find(|c| is_executable(c))
}

pub fn which(name: &str) -> Option<PathBuf> {
    which_in(name, std::env::var_os("PATH").as_deref())
}

pub fn exit_info(st: ExitStatus) -> (Option<i32>, Option<i32>) {
    (st.code(), st.signal())
}

fn errno_result(rc: libc::c_int) -> std::io::Result<()> {
    if rc == -1 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Runs in the forked child before exec: die with the parent, and refuse to start if the
/// parent already died before PDEATHSIG was armed.
fn child_setup(parent: libc::pid_t) -> std::io::Result<()> {
    // SAFETY: only async-signal-safe libc calls.
    unsafe {
        errno_result(libc::prctl(
            libc::PR_SET_PDEATHSIG,
            libc::SIGKILL as libc::c_ulong,
        ))?;
        if libc::getppid() != parent {
            return Err(std::io::Error::other("parent died before exec"));
        }
    }
    Ok(())
}

fn append_log(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

fn xvfb_failure(paths: &SessionPaths, message: String) -> CliError {
    let tail = logs::tail_lines(&paths.xvfb_log, 20)
        .map(|l| l.join("\n"))
        .unwrap_or_default();
    CliError::new(ErrorCode::DisplayStartFailed, message)
        .hint("see xvfb.log in the session directory")
        .details(serde_json::json!({"xvfb_log_tail": tail}))
}

/// Start Xvfb per spec §6.1 and return it with the display number it picked (`-displayfd`).
/// Make sure Xvfb's socket directory exists before any Xvfb needs it.
///
/// When several `-displayfd` servers start at once and the directory is missing (a fresh
/// container), all but one fail their own mkdir. Such a server marks that display as only partly
/// bound, and from then on xtrans ignores "address in use" for the rest of its display search: it
/// unlinks the socket file of each live display it passes, binds its own and closes it again.
/// Clients that connect by path (most X libraries) can then no longer reach those displays.
/// Creating the directory first, atomically and already 01777, removes that first failure.
fn ensure_x11_socket_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);

    if std::fs::symlink_metadata(dir).is_ok() {
        return Ok(());
    }
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(std::io::Error::other("socket directory has no parent"));
    };
    // Prepare it under a private name so no Xvfb sees it before it has its final mode.
    let tmp = parent.join(format!(
        "{}.scryport-{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&tmp)?;
    let res = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777))
        .and_then(|()| rename_noreplace(&tmp, dir));
    if res.is_err() {
        let _ = std::fs::remove_dir(&tmp);
    }
    match res {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both arguments are valid NUL-terminated paths.
    errno_result(unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    })
}

pub fn spawn_xvfb(
    paths: &SessionPaths,
    width: u32,
    height: u32,
    deadline: Instant,
) -> Result<(Child, u32), CliError> {
    let xvfb = which("Xvfb").ok_or_else(|| {
        CliError::new(ErrorCode::DependencyMissing, "Xvfb not found on PATH").hint(super::XVFB_HINT)
    })?;
    if let Err(e) = ensure_x11_socket_dir(Path::new(X11_SOCKET_DIR)) {
        // Not fatal: Xvfb creates the directory itself, as it would without this step.
        super::diag(format!("cannot create {X11_SOCKET_DIR}: {e}"));
    }
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    errno_result(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) })
        .map_err(|e| CliError::internal(format!("pipe2 failed: {e}")))?;
    // SAFETY: both descriptors were just created and are owned by nobody else.
    let (rd, wr) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    let wfd = wr.as_raw_fd();
    let log = append_log(&paths.xvfb_log)
        .map_err(|e| CliError::internal(format!("cannot open xvfb.log: {e}")))?;
    let log2 = log
        .try_clone()
        .map_err(|e| CliError::internal(format!("cannot clone xvfb.log handle: {e}")))?;
    // SAFETY: getpid cannot fail.
    let parent = unsafe { libc::getpid() };
    let mut cmd = Command::new(xvfb);
    cmd.arg("-displayfd")
        .arg(wfd.to_string())
        .arg("-screen")
        .arg("0")
        .arg(format!("{width}x{height}x24"))
        .args(["-dpi", "96", "-nolisten", "tcp", "-noreset", "-auth"])
        .arg(&paths.xauthority)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2);
    // SAFETY: the closure only calls async-signal-safe functions.
    unsafe {
        cmd.pre_exec(move || {
            // The fd number is passed on the command line, so it must survive exec.
            errno_result(libc::fcntl(wfd, libc::F_SETFD, 0))?;
            child_setup(parent)
        });
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "spawned from the supervisor's main thread with PR_SET_PDEATHSIG (spec §5.4)"
    )]
    let mut child = cmd
        .spawn()
        .map_err(|e| xvfb_failure(paths, format!("cannot start Xvfb: {e}")))?;
    drop(cmd);
    drop(wr);

    let fail = |child: &mut Child, msg: String| {
        let _ = child.kill();
        let _ = child.wait();
        xvfb_failure(paths, msg)
    };
    let mut buf: Vec<u8> = Vec::new();
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            return Err(xvfb_failure(
                paths,
                format!("Xvfb exited before reporting a display ({st})"),
            ));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(fail(
                &mut child,
                "timed out waiting for Xvfb to start".into(),
            ));
        }
        let wait_ms = (deadline - now).min(Duration::from_millis(50)).as_millis() as libc::c_int;
        let mut pfd = libc::pollfd {
            fd: rd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let n = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(fail(&mut child, "poll on displayfd failed".into()));
        }
        if n == 0 {
            continue;
        }
        let mut chunk = [0u8; 64];
        // SAFETY: `chunk` is a valid writable buffer of the given length.
        let r = unsafe { libc::read(rd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
        if r == 0 {
            // EOF: Xvfb closed the pipe (it exited). Give the reaper a moment, then report.
            std::thread::sleep(Duration::from_millis(50));
            return Err(fail(
                &mut child,
                "Xvfb closed displayfd without a display number".into(),
            ));
        }
        if r < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(fail(&mut child, "read from displayfd failed".into()));
        }
        buf.extend_from_slice(&chunk[..r as usize]);
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let text = String::from_utf8_lossy(&buf[..pos]).trim().to_string();
            return match text.parse::<u32>() {
                Ok(d) => Ok((child, d)),
                Err(_) => Err(fail(
                    &mut child,
                    format!("unexpected displayfd output '{text}'"),
                )),
            };
        }
    }
}

/// The target application: a process-group leader with captured stdout/stderr.
pub struct AppProc {
    pub child: Child,
    pub pgid: i32,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    exit: Option<(Option<i32>, Option<i32>)>,
    /// The process group no longer has members, so its id may be recycled and must not be signalled.
    group_gone: bool,
}

pub fn group_exists(pgid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    let rc = unsafe { libc::kill(-pgid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn signal_group(pgid: i32, sig: libc::c_int) {
    // SAFETY: plain kill(2) on a process group we created.
    unsafe { libc::kill(-pgid, sig) };
}

impl AppProc {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Reap the application if it exited; returns its (exit_code, signal) once known.
    pub fn poll_exit(&mut self) -> Option<(Option<i32>, Option<i32>)> {
        if self.exit.is_none()
            && let Ok(Some(st)) = self.child.try_wait()
        {
            self.exit = Some(exit_info(st));
        }
        if self.exit.is_some() && !self.group_gone && !group_exists(self.pgid) {
            self.group_gone = true;
        }
        self.exit
    }

    /// SIGTERM the whole group, wait for it to empty (grace period), then SIGKILL stragglers.
    pub fn terminate(&mut self, grace: Duration) {
        if !self.group_gone {
            signal_group(self.pgid, libc::SIGTERM);
        }
        let deadline = Instant::now() + grace;
        loop {
            self.poll_exit();
            if self.exit.is_some() && self.group_gone {
                return;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(POLL);
        }
        if !self.group_gone {
            signal_group(self.pgid, libc::SIGKILL);
        }
        if self.exit.is_none()
            && let Ok(st) = self.child.wait()
        {
            self.exit = Some(exit_info(st));
        }
        self.group_gone = true;
    }
}

/// Start the application per spec §6.2 in its own process group.
pub fn spawn_app(
    cfg: &LaunchConfig,
    display: u32,
    paths: &SessionPaths,
) -> Result<AppProc, CliError> {
    // SAFETY: getpid cannot fail.
    let parent = unsafe { libc::getpid() };
    let mut cmd = Command::new(&cfg.program);
    cmd.args(&cfg.args)
        .current_dir(&cfg.cwd)
        .env("DISPLAY", format!(":{display}"))
        .env("XAUTHORITY", &paths.xauthority)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_SESSION_TYPE", "x11")
        .env("SDL_VIDEODRIVER", "x11")
        .env("SDL_VIDEO_DRIVER", "x11")
        .env("GDK_BACKEND", "x11")
        .env("QT_QPA_PLATFORM", "xcb")
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env("SCRYPORT_SESSION", &cfg.name)
        .env("SCRYPORT_SESSION_DIR", &paths.dir)
        .env("SCRYPORT_DEBUG_SOCKET", &paths.debug_sock);
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: the closure only calls async-signal-safe functions.
    unsafe {
        cmd.pre_exec(move || {
            errno_result(libc::setpgid(0, 0))?;
            child_setup(parent)
        });
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "spawned from the supervisor's main thread with PR_SET_PDEATHSIG (spec §5.4)"
    )]
    let mut child = cmd.spawn().map_err(|e| {
        CliError::new(
            ErrorCode::AppStartFailed,
            format!("cannot start '{}': {e}", cfg.program.display()),
        )
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let pgid = child.id() as i32;
    Ok(AppProc {
        child,
        pgid,
        stdout,
        stderr,
        exit: None,
        group_gone: false,
    })
}

/// SIGTERM, wait up to 2 s, then SIGKILL.
pub fn stop_xvfb(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    // SAFETY: plain kill(2) on our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let deadline = Instant::now() + XVFB_GRACE;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(POLL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn which_finds_in_given_path_only() {
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let p = d.path().join("tool");
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        let path = OsString::from(d.path());
        assert_eq!(which_in("tool", Some(&path)), None, "not executable yet");
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(which_in("tool", Some(&path)), Some(p));
        assert_eq!(which_in("nope", Some(&path)), None);
        assert_eq!(which_in("tool", None), None);
    }

    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    fn entries(d: &Path) -> Vec<OsString> {
        std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect()
    }

    #[test]
    fn x11_socket_dir_is_created_sticky_and_world_writable() {
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let x = d.path().join(".X11-unix");
        ensure_x11_socket_dir(&x).unwrap();
        assert_eq!(mode_of(&x), 0o1777);
        assert_eq!(entries(d.path()), vec![OsString::from(".X11-unix")]);
    }

    #[test]
    fn existing_x11_socket_dir_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let x = d.path().join(".X11-unix");
        std::fs::create_dir(&x).unwrap();
        std::fs::set_permissions(&x, std::fs::Permissions::from_mode(0o700)).unwrap();
        ensure_x11_socket_dir(&x).unwrap();
        assert_eq!(mode_of(&x), 0o700);
        assert_eq!(entries(d.path()), vec![OsString::from(".X11-unix")]);
    }

    #[test]
    fn concurrent_x11_socket_dir_creation_all_succeed() {
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let x = d.path().join(".X11-unix");
        let barrier = std::sync::Barrier::new(16);
        std::thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| {
                    barrier.wait();
                    ensure_x11_socket_dir(&x).unwrap();
                });
            }
        });
        assert_eq!(mode_of(&x), 0o1777);
        assert_eq!(entries(d.path()), vec![OsString::from(".X11-unix")]);
    }

    #[test]
    fn exit_info_code_and_signal() {
        let st = Command::new("sh").args(["-c", "exit 7"]).status().unwrap();
        assert_eq!(exit_info(st), (Some(7), None));
        let st = Command::new("sh")
            .args(["-c", "kill -9 $$"])
            .status()
            .unwrap();
        assert_eq!(exit_info(st), (None, Some(9)));
    }
}
