//! Client side of `launch`: validate, start the detached supervisor and wait for its verdict.
use super::Ctx;
use super::error::{CliError, ErrorCode};
use super::lifecycle::{relay, stop_session};
use crate::session::dir::{SessionPaths, ensure_root};
use crate::session::meta;
use crate::session::stale::{self, Liveness};
use crate::supervisor::logs::tail_lines;
use crate::supervisor::process::{is_executable, which, which_in};
use crate::supervisor::{LaunchConfig, XVFB_HINT, launch_json_path};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Opts<'a> {
    pub replace: bool,
    pub width: u32,
    pub height: u32,
    pub env: &'a [String],
    pub cwd: Option<&'a Path>,
    pub no_wait: bool,
    pub idle_timeout: u64,
    pub command: &'a [String],
}

/// Resolve the program to an absolute, executable path (relative paths resolve against `cwd`).
pub fn resolve_program(
    cmd0: &str,
    cwd: &Path,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, CliError> {
    let found = if cmd0.contains('/') {
        Some(cwd.join(cmd0))
    } else {
        which_in(cmd0, path_env)
    };
    match found {
        Some(p) if is_executable(&p) => Ok(p),
        Some(p) => Err(CliError::new(
            ErrorCode::AppStartFailed,
            format!("cannot start '{}': not an executable file", p.display()),
        )),
        None => Err(CliError::new(
            ErrorCode::AppStartFailed,
            format!("cannot start '{cmd0}': command not found"),
        )),
    }
}

pub fn run(ctx: &Ctx, o: &Opts) -> Result<Map<String, Value>, CliError> {
    let root = ensure_root()?;
    let paths = SessionPaths::new(&root, &ctx.session);
    paths.check_socket_path()?;
    if which("Xvfb").is_none() {
        return Err(
            CliError::new(ErrorCode::DependencyMissing, "Xvfb not found on PATH").hint(XVFB_HINT),
        );
    }
    let cli_cwd = std::env::current_dir()
        .map_err(|e| CliError::internal(format!("cannot determine the current directory: {e}")))?;
    let cwd = match o.cwd {
        Some(c) => cli_cwd.join(c),
        None => cli_cwd,
    };
    if !cwd.is_dir() {
        return Err(CliError::new(
            ErrorCode::AppStartFailed,
            format!("working directory '{}' is not a directory", cwd.display()),
        ));
    }
    let cmd0 = o
        .command
        .first()
        .ok_or_else(|| CliError::usage("no command given"))?;
    let program = resolve_program(cmd0, &cwd, std::env::var_os("PATH").as_deref())?;
    let env: Vec<(String, String)> = o
        .env
        .iter()
        .filter_map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();

    if paths.dir.exists() {
        match stale::classify(&paths) {
            Liveness::Live(_) | Liveness::Starting => {
                if !o.replace {
                    return Err(CliError::new(
                        ErrorCode::SessionExists,
                        format!("session '{}' already exists", ctx.session),
                    )
                    .hint("use --replace or scryport stop"));
                }
                stop_session(&paths, ctx.timeout_ms)?;
            }
            Liveness::Stale(m) => stale::cleanup(&paths, m.as_ref()),
        }
    }

    let cfg = LaunchConfig {
        name: ctx.session.clone(),
        width: o.width,
        height: o.height,
        program,
        args: o.command[1..].to_vec(),
        command: o.command.to_vec(),
        cwd,
        env,
        idle_timeout_s: o.idle_timeout,
        no_wait: o.no_wait,
        timeout_ms: ctx.timeout_ms,
    };
    paths.create_session_dir().map_err(|e| {
        if paths.dir.exists() {
            CliError::new(
                ErrorCode::SessionExists,
                format!("session '{}' already exists", ctx.session),
            )
            .hint("use --replace or scryport stop")
        } else {
            e
        }
    })?;
    let resp = start_supervisor(&paths, &cfg);
    resp.and_then(relay)
}

fn write_launch_json(paths: &SessionPaths, cfg: &LaunchConfig) -> Result<(), CliError> {
    let p = launch_json_path(paths);
    let data = serde_json::to_vec(cfg).map_err(|e| CliError::internal(e.to_string()))?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&p)
        .and_then(|mut f| f.write_all(&data))
        .map_err(|e| CliError::internal(format!("cannot write {}: {e}", p.display())))
}

fn remove_session(paths: &SessionPaths) {
    let m = meta::read(&paths.session_json).ok();
    stale::cleanup(paths, m.as_ref());
}

/// Wait up to `bound` for the supervisor child to exit; true if it did.
fn wait_exit(child: &mut Child, bound: Duration) -> bool {
    let deadline = Instant::now() + bound;
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn start_supervisor(paths: &SessionPaths, cfg: &LaunchConfig) -> Result<Value, CliError> {
    let fail_cleanup = |e: CliError| {
        remove_session(paths);
        e
    };
    write_launch_json(paths, cfg).map_err(fail_cleanup)?;
    let exe = std::env::current_exe()
        .map_err(|e| fail_cleanup(CliError::internal(format!("cannot locate scryport: {e}"))))?;
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(fail_cleanup(CliError::internal(format!(
            "pipe2 failed: {}",
            std::io::Error::last_os_error()
        ))));
    }
    // SAFETY: both descriptors were just created and are owned by nobody else.
    let (rd, wr) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    let wfd = wr.as_raw_fd();
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&paths.supervisor_log)
        .map_err(|e| {
            fail_cleanup(CliError::internal(format!(
                "cannot open supervisor.log: {e}"
            )))
        })?;
    let log2 = log
        .try_clone()
        .map_err(|e| fail_cleanup(CliError::internal(e.to_string())))?;
    let mut cmd = Command::new(exe);
    cmd.arg("__supervisor")
        .arg(&paths.dir)
        .arg("--ready-fd")
        .arg(wfd.to_string())
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2);
    // SAFETY: only async-signal-safe calls (setsid, fcntl).
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // The fd number is passed by value, so it must survive exec.
            if libc::fcntl(wfd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "starts the detached supervisor; the pre_exec closure only makes async-signal-safe calls (setsid, fcntl), so this is safe while `test` runs its signal watcher thread"
    )]
    let mut child = cmd.spawn().map_err(|e| {
        fail_cleanup(CliError::internal(format!(
            "cannot start the supervisor: {e}"
        )))
    })?;
    drop(cmd);
    drop(wr);

    let deadline = Instant::now() + Duration::from_millis(cfg.timeout_ms + 2000);
    match read_ready_line(&rd, deadline) {
        Ready::Line(v) => {
            if v.get("ok").and_then(Value::as_bool) != Some(true) {
                // The supervisor tears down before reporting; let it finish exiting.
                if !wait_exit(&mut child, Duration::from_secs(3)) {
                    let _ = child.kill();
                    let _ = child.wait();
                    remove_session(paths);
                }
            }
            Ok(v)
        }
        Ready::Eof => {
            wait_exit(&mut child, Duration::from_secs(1));
            let tail = tail_lines(&paths.supervisor_log, 20)
                .map(|l| l.join("\n"))
                .unwrap_or_default();
            let _ = child.kill();
            let _ = child.wait();
            remove_session(paths);
            Err(
                CliError::internal("the supervisor exited without reporting a result")
                    .details(json!({"supervisor_log_tail": tail})),
            )
        }
        Ready::Deadline => {
            // SAFETY: plain kill(2) on our own child.
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
            if !wait_exit(&mut child, Duration::from_secs(4)) {
                let _ = child.kill();
                let _ = child.wait();
            }
            remove_session(paths);
            Err(CliError::new(
                ErrorCode::Timeout,
                format!("launch did not finish within {} ms", cfg.timeout_ms),
            )
            .details(json!({"timeout_ms": cfg.timeout_ms})))
        }
    }
}

enum Ready {
    Line(Value),
    Eof,
    Deadline,
}

/// Read one JSON line from the ready pipe with poll() until `deadline`.
fn read_ready_line(rd: &OwnedFd, deadline: Instant) -> Ready {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            return match serde_json::from_slice::<Value>(&buf[..pos]) {
                Ok(v) => Ready::Line(v),
                Err(_) => Ready::Eof,
            };
        }
        let now = Instant::now();
        if now >= deadline {
            return Ready::Deadline;
        }
        let wait_ms = (deadline - now).min(Duration::from_millis(100)).as_millis() as libc::c_int;
        let mut pfd = libc::pollfd {
            fd: rd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let n = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if n <= 0 {
            continue;
        }
        let mut chunk = [0u8; 4096];
        // SAFETY: `chunk` is a valid writable buffer of the given length.
        let r = unsafe { libc::read(rd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
        match r {
            0 => {
                // EOF: a final line without newline still counts.
                return match serde_json::from_slice::<Value>(&buf) {
                    Ok(v) if !buf.is_empty() => Ready::Line(v),
                    _ => Ready::Eof,
                };
            }
            r if r > 0 => buf.extend_from_slice(&chunk[..r as usize]),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn resolves_programs() {
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let exe = d.path().join("tool");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plain = d.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        let path = OsString::from(d.path());

        assert_eq!(
            resolve_program("tool", Path::new("/"), Some(&path)).unwrap(),
            exe
        );
        // relative with a slash resolves against the given cwd
        assert_eq!(
            resolve_program("./tool", d.path(), None).unwrap(),
            d.path().join("./tool")
        );
        assert_eq!(
            resolve_program(exe.to_str().unwrap(), Path::new("/"), None).unwrap(),
            exe
        );
        for bad in [
            resolve_program("nope", d.path(), Some(&path)),
            resolve_program("./plain", d.path(), None),
            resolve_program("/nonexistent/app", d.path(), None),
        ] {
            assert_eq!(bad.unwrap_err().code, ErrorCode::AppStartFailed);
        }
    }

    #[test]
    fn ready_line_reading() {
        let (r, w) = std::io::pipe().unwrap();
        let mut w = w;
        w.write_all(b"{\"ok\":true}\n").unwrap();
        let rd: OwnedFd = r.into();
        match read_ready_line(&rd, Instant::now() + Duration::from_secs(1)) {
            Ready::Line(v) => assert_eq!(v["ok"], true),
            _ => panic!("expected a line"),
        }
        let (r, w) = std::io::pipe().unwrap();
        drop(w);
        let rd: OwnedFd = r.into();
        assert!(matches!(
            read_ready_line(&rd, Instant::now() + Duration::from_secs(1)),
            Ready::Eof
        ));
        let (r, _w) = std::io::pipe().unwrap();
        let rd: OwnedFd = r.into();
        assert!(matches!(
            read_ready_line(&rd, Instant::now() + Duration::from_millis(150)),
            Ready::Deadline
        ));
    }
}
