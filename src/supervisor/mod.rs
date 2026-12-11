//! The detached per-session supervisor (spec §4, §5.3, §5.4, §6).
//!
//! It owns Xvfb, an authenticated X11 connection and the application, serves the control
//! socket and tears everything down on stop, idle timeout or signals. All children are spawned
//! from the main thread (see `process`).
pub mod adapter;
pub mod handlers;
pub mod logbuf;
pub mod logs;
pub mod process;
pub mod server;
pub mod state;

use crate::cli::error::{CliError, ErrorCode};
use crate::session::dir::{MAX_SOCKET_PATH, SessionPaths};
use crate::session::meta::{self, SessionMeta, SessionState};
use crate::session::protocol::PROTOCOL_VERSION;
use crate::session::stale::proc_start_ticks;
use crate::x11::conn;
use process::AppProc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use state::{Phase, Shared};
use std::io::Write;
use std::os::fd::{FromRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const XVFB_HINT: &str = "install Xvfb (Nix: run inside 'nix develop' of the scryport repo, or add pkgs.xorg-server; Debian/Ubuntu: apt install xvfb)";

/// How long the main loop sleeps between two looks at the application.
pub(crate) const MAIN_TICK: Duration = Duration::from_millis(50);
/// How long the main loop waits for the output capture threads after the application exited,
/// before it sets `Phase::Exited` (the stderr tail of `app_exited` depends on that order).
pub(crate) const CAPTURE_JOIN_BOUND: Duration = Duration::from_millis(300);
const WAIT_TICK: Duration = Duration::from_millis(20);
/// How long to wait for the stop reply to be written before the supervisor exits.
const ACK_WAIT: Duration = Duration::from_secs(1);

/// Written by the launching CLI to `launch.json`, read (and deleted) by the supervisor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchConfig {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Resolved absolute program path.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The command as typed (shown in status).
    pub command: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub idle_timeout_s: u64,
    pub no_wait: bool,
    pub timeout_ms: u64,
}

pub fn launch_json_path(paths: &SessionPaths) -> PathBuf {
    paths.dir.join("launch.json")
}

/// The supervisor's only diagnostic writer: its stderr is `supervisor.log`. `[workspace.lints]`
/// and clippy.toml reject every other stderr write.
#[expect(
    clippy::print_stderr,
    reason = "the supervisor's stderr is supervisor.log (cli::launch redirects it)"
)]
pub(crate) fn diag(msg: impl std::fmt::Display) {
    eprintln!("supervisor[{}]: {msg}", std::process::id());
}

enum Event {
    None,
    AppExited(Option<i32>, Option<i32>),
    DisplayLost,
}

/// Why startup failed.
enum StartFailure {
    Error(CliError),
    AppExited(Option<i32>, Option<i32>),
}

impl From<CliError> for StartFailure {
    fn from(e: CliError) -> Self {
        StartFailure::Error(e)
    }
}

struct Sup {
    shared: Arc<Shared>,
    paths: SessionPaths,
    xvfb: Option<Child>,
    app: Option<AppProc>,
    captures: Vec<JoinHandle<()>>,
    signalled: Arc<AtomicBool>,
}

impl Sup {
    fn interrupted(&self) -> bool {
        self.signalled.load(Ordering::Relaxed) || self.shared.lock().stop_requested
    }

    /// Reap Xvfb / the application and report what happened. Xvfb dying wins over the app
    /// dying with it.
    fn monitor(&mut self) -> Event {
        if let Some(x) = &mut self.xvfb
            && let Ok(Some(_)) = x.try_wait()
        {
            self.xvfb = None;
            return Event::DisplayLost;
        }
        if self.shared.lock().tracker_lost {
            // The X connection broke while Xvfb is still around: handled like Xvfb dying.
            return Event::DisplayLost;
        }
        if let Some(app) = &mut self.app
            && let Some((code, sig)) = app.poll_exit()
            && !matches!(self.shared.lock().phase, Phase::Exited { .. })
        {
            return Event::AppExited(code, sig);
        }
        Event::None
    }

    fn start(&mut self, cfg: &LaunchConfig, started: Instant) -> Result<(), StartFailure> {
        let cookie = conn::write_xauthority(&self.paths.xauthority)
            .map_err(|e| CliError::internal(format!("cannot write Xauthority: {e}")))?;
        let xvfb_deadline = started + Duration::from_millis(cfg.timeout_ms.max(3000));
        let (xvfb, display) =
            process::spawn_xvfb(&self.paths, cfg.width, cfg.height, xvfb_deadline)?;
        let xvfb_pid = xvfb.id();
        self.xvfb = Some(xvfb);
        let x = conn::connect(display, &cookie)?;
        let keymap = crate::x11::keymap::Keymap::load(&x)?;
        {
            let mut g = self.shared.lock();
            g.x = Some(x);
            g.keymap = Some(std::sync::Arc::new(keymap));
        }
        crate::x11::windows::start(&self.shared)?;
        self.shared.update_meta(|m| {
            m.display = Some(format!(":{display}"));
            m.xvfb_pid = Some(xvfb_pid);
            m.xvfb_start_ticks = proc_start_ticks(xvfb_pid);
        });

        // The adapter socket exists before the application starts, so an adapter can connect
        // right away (phase2 §4). A failure to bind fails the launch.
        let debug_listener = adapter::bind(&self.paths).map_err(|e| {
            let err = CliError::internal(format!("cannot bind debug socket: {e}"));
            // `debug.sock` is 2 bytes longer than `ctl.sock`, so a name that passed the
            // control socket's path check can still be too long here.
            if self.paths.debug_sock.as_os_str().len() > MAX_SOCKET_PATH {
                err.hint("set XDG_RUNTIME_DIR to a shorter directory or use a shorter session name")
            } else {
                err
            }
        })?;
        let handle = adapter::start(debug_listener, self.shared.clone())
            .map_err(|e| CliError::internal(format!("cannot start the adapter thread: {e}")))?;
        let _ = self.shared.adapter.set(handle);

        let mut app = process::spawn_app(cfg, display, &self.paths)?;
        let app_pid = app.pid();
        let (stdout, stderr) = (app.stdout.take(), app.stderr.take());
        self.app = Some(app);
        self.shared.update_meta(|m| {
            m.app_pid = Some(app_pid);
            m.app_start_ticks = proc_start_ticks(app_pid);
        });
        if let Some((h, t)) = capture(stdout, &self.paths.app_stdout)? {
            self.captures.push(h);
            let _ = self.shared.stdout_truncated.set(t);
        }
        if let Some((h, t)) = capture(stderr, &self.paths.app_stderr)? {
            self.captures.push(h);
            let _ = self.shared.stderr_truncated.set(t);
        }

        let listener = server::bind(&self.shared)
            .map_err(|e| CliError::internal(format!("cannot bind control socket: {e}")))?;
        server::spawn_accept_thread(listener, self.shared.clone());

        if !cfg.no_wait {
            self.wait_window(
                started + Duration::from_millis(cfg.timeout_ms),
                cfg.timeout_ms,
            )?;
        }
        Ok(())
    }

    /// Wait for the main window the tracker publishes in `main_window` (or app exit,
    /// interruption, the deadline).
    fn wait_window(&mut self, deadline: Instant, timeout_ms: u64) -> Result<(), StartFailure> {
        loop {
            if self.interrupted() {
                return Err(CliError::internal("launch was interrupted").into());
            }
            match self.monitor() {
                Event::AppExited(code, sig) => return Err(StartFailure::AppExited(code, sig)),
                Event::DisplayLost => {
                    return Err(CliError::new(
                        ErrorCode::DisplayStartFailed,
                        "the virtual display died during launch",
                    )
                    .into());
                }
                Event::None => {}
            }
            if self.shared.lock().main_window.is_some() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    ErrorCode::Timeout,
                    format!("no window appeared within {timeout_ms} ms"),
                )
                .hint("use --no-wait, or increase --timeout")
                .details(json!({"timeout_ms": timeout_ms}))
                .into());
            }
            std::thread::sleep(WAIT_TICK);
        }
    }

    /// Wait (bounded) for the output capture threads, so the logs hold everything written.
    fn join_captures(&mut self, bound: Duration) {
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline && self.captures.iter().any(|h| !h.is_finished()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        for h in self.captures.drain(..) {
            if h.is_finished() {
                let _ = h.join();
            }
            // A capture thread still blocked (a grandchild holds the pipe) is left to die with us.
        }
    }

    fn stop_children(&mut self) {
        if let Some(app) = &mut self.app {
            app.terminate(process::TERM_GRACE);
        }
        if let Some(x) = &mut self.xvfb {
            process::stop_xvfb(x);
        }
        self.xvfb = None;
    }

    fn remove_dir(&self) {
        if let Err(e) = std::fs::remove_dir_all(&self.paths.dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            diag(format!("cannot remove {}: {e}", self.paths.dir.display()));
        }
    }

    /// Give a pending `stop` handler time to write its reply before the process exits.
    fn wait_reply_ack(&self) {
        if self.shared.lock().stop_requested {
            drop(
                self.shared
                    .wait_for(self.shared.lock(), ACK_WAIT, |i| i.reply_written),
            );
        }
    }

    /// Full teardown (spec §5.4); the directory goes last.
    fn teardown(&mut self) {
        self.stop_children();
        self.join_captures(Duration::from_secs(1));
        self.remove_dir();
        self.shared.mark_teardown_done();
        self.wait_reply_ack();
    }

    /// Xvfb died: record it, stop the application and exit leaving the directory for the CLI sweep.
    fn on_display_lost(&mut self) {
        diag("Xvfb died; stopping the application");
        self.shared.set_phase(Phase::DisplayLost);
        if let Some(app) = &mut self.app {
            app.terminate(process::TERM_GRACE);
        }
        if let Some(x) = &mut self.xvfb {
            // Only set when the connection (not Xvfb) failed; make sure Xvfb does not linger.
            process::stop_xvfb(x);
        }
        self.xvfb = None;
        // Let in-flight requests observe the state before the sockets go away with the process.
        std::thread::sleep(Duration::from_millis(100));
    }

    fn main_loop(&mut self) {
        let idle = self.shared.lock().meta.idle_timeout_s;
        loop {
            match self.monitor() {
                Event::DisplayLost => {
                    self.on_display_lost();
                    return;
                }
                Event::AppExited(code, sig) => {
                    self.join_captures(CAPTURE_JOIN_BOUND);
                    diag(format!(
                        "application exited (code {code:?}, signal {sig:?})"
                    ));
                    self.shared.set_phase(Phase::Exited {
                        exit_code: code,
                        signal: sig,
                    });
                    if let Some(a) = self.shared.adapter.get() {
                        a.close_connection();
                    }
                }
                Event::None => {}
            }
            if self.interrupted() {
                break;
            }
            if idle > 0 && self.shared.lock().last_request.elapsed() > Duration::from_secs(idle) {
                diag("idle timeout reached");
                break;
            }
            std::thread::sleep(MAIN_TICK);
        }
        self.teardown();
    }
}

type Capture = Option<(JoinHandle<()>, Arc<AtomicBool>)>;

fn capture(
    r: Option<impl std::io::Read + Send + 'static>,
    path: &Path,
) -> Result<Capture, CliError> {
    match r {
        Some(r) => logs::spawn_capture(r, path, logs::LOG_CAP_BYTES)
            .map(Some)
            .map_err(|e| CliError::internal(format!("cannot open {}: {e}", path.display()))),
        None => Ok(None),
    }
}

fn send_ready(ready: &mut std::fs::File, v: &Value) -> std::io::Result<()> {
    let mut data = serde_json::to_vec(v).map_err(std::io::Error::other)?;
    data.push(b'\n');
    ready.write_all(&data)?;
    ready.flush()
}

fn set_cloexec(fd: RawFd) {
    // SAFETY: fcntl on a descriptor handed to us by the launcher.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

fn read_launch_config(paths: &SessionPaths) -> Result<LaunchConfig, CliError> {
    let p = launch_json_path(paths);
    let data = std::fs::read(&p)
        .map_err(|e| CliError::internal(format!("cannot read {}: {e}", p.display())))?;
    let _ = std::fs::remove_file(&p);
    serde_json::from_slice(&data).map_err(|e| CliError::internal(format!("bad launch.json: {e}")))
}

/// Supervisor entry point (`scryport __supervisor <dir> --ready-fd N`). Returns the exit code.
pub fn run(dir: PathBuf, ready_fd: RawFd) -> i32 {
    set_cloexec(ready_fd);
    // SAFETY: the launcher passed us this descriptor and nothing else owns it.
    let mut ready = unsafe { std::fs::File::from_raw_fd(ready_fd) };
    let started = Instant::now();
    let (Some(root), Some(name)) = (dir.parent(), dir.file_name().and_then(|n| n.to_str())) else {
        let e = CliError::internal(format!("bad session directory {}", dir.display()));
        let _ = send_ready(&mut ready, &e.to_json());
        return 1;
    };
    let paths = SessionPaths::new(root, name);
    let cfg = match read_launch_config(&paths) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&paths.dir);
            let _ = send_ready(&mut ready, &e.to_json());
            return 1;
        }
    };

    let pid = std::process::id();
    let meta = SessionMeta {
        name: cfg.name.clone(),
        protocol: PROTOCOL_VERSION,
        supervisor_pid: pid,
        supervisor_start_ticks: proc_start_ticks(pid).unwrap_or(0),
        started_at_ms: meta::now_ms(),
        state: SessionState::Starting,
        display: None,
        width: cfg.width,
        height: cfg.height,
        command: cfg.command.clone(),
        cwd: cfg.cwd.clone(),
        app_pid: None,
        app_start_ticks: None,
        xvfb_pid: None,
        xvfb_start_ticks: None,
        idle_timeout_s: cfg.idle_timeout_s,
    };
    if let Err(e) = meta::write_atomic(&paths.session_json, &meta) {
        let e = CliError::internal(format!("cannot write session.json: {e}"));
        let _ = std::fs::remove_dir_all(&paths.dir);
        let _ = send_ready(&mut ready, &e.to_json());
        return 1;
    }

    let signalled = Arc::new(AtomicBool::new(false));
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        if let Err(e) = signal_hook::flag::register(sig, signalled.clone()) {
            diag(format!("cannot install handler for signal {sig}: {e}"));
        }
    }

    let shared = Shared::new(paths.clone(), meta);
    let mut sup = Sup {
        shared: shared.clone(),
        paths: paths.clone(),
        xvfb: None,
        app: None,
        captures: Vec::new(),
        signalled,
    };

    if let Err(failure) = sup.start(&cfg, started) {
        // Tear down FIRST so nothing is left behind when the CLI prints the error.
        sup.stop_children();
        sup.join_captures(Duration::from_secs(1));
        let err = match failure {
            StartFailure::Error(e) => e,
            StartFailure::AppExited(code, sig) => {
                shared.app_exit_error("application exited before a window appeared", code, sig)
            }
        };
        sup.remove_dir();
        shared.mark_teardown_done();
        sup.wait_reply_ack();
        diag(format!("launch failed: {err}"));
        let _ = send_ready(&mut ready, &err.to_json());
        return 1;
    }

    shared.touch();
    shared.set_phase(Phase::Running);
    let (display, app_pid, window) = {
        let g = shared.lock();
        (
            g.meta.display.clone(),
            g.meta.app_pid,
            g.main_window.as_ref().map(|w| w.to_json()),
        )
    };
    let resp = json!({
        "ok": true,
        "session": cfg.name,
        "display": display,
        "pid": app_pid,
        "window": window,
        "session_dir": paths.dir,
    });
    if let Err(e) = send_ready(&mut ready, &resp) {
        diag(format!("launcher is gone ({e}); tearing down"));
        sup.teardown();
        return 1;
    }
    drop(ready);
    sup.main_loop();
    0
}
