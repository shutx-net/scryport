//! State shared between the supervisor's main thread and its connection threads.
use super::adapter::{AdapterHandle, AdapterStatus};
use super::logs;
use crate::cli::error::{CliError, ErrorCode};
use crate::session::dir::SessionPaths;
use crate::session::meta::{self, SessionMeta, SessionState};
use crate::x11::conn::X;
use crate::x11::keymap::Keymap;
use crate::x11::windows::Table;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Running,
    Exited {
        exit_code: Option<i32>,
        signal: Option<i32>,
    },
    DisplayLost,
}

/// Short form of a top-level window (id and geometry), as used in launch/wait responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "id": format!("0x{:x}", self.id),
            "x": self.x, "y": self.y, "width": self.width, "height": self.height,
        })
    }
}

pub struct Inner {
    pub phase: Phase,
    pub last_request: Instant,
    pub stop_requested: bool,
    pub teardown_done: bool,
    pub reply_written: bool,
    pub meta: SessionMeta,
    pub x: Option<X>,
    /// Server keymap read after the X connection was made (spec §9.3).
    pub keymap: Option<Arc<Keymap>>,
    pub main_window: Option<WindowInfo>,
    /// Top-level windows maintained by the tracker thread.
    pub table: Table,
    /// The tracker lost its X connection (treated like Xvfb dying).
    pub tracker_lost: bool,
    /// Number of the next default screenshot file.
    pub shot_counter: u32,
    /// The Debug Adapter state machine (phase2 §4.1); every change notifies the condvar.
    pub adapter: AdapterStatus,
}

pub struct Shared {
    pub paths: SessionPaths,
    pub inner: Mutex<Inner>,
    pub cv: Condvar,
    /// Serializes input sequences so concurrent requests never interleave their events.
    pub input: Mutex<()>,
    /// Set once the capture threads exist.
    pub stdout_truncated: OnceLock<Arc<AtomicBool>>,
    pub stderr_truncated: OnceLock<Arc<AtomicBool>>,
    /// Set once the adapter thread runs (before the application starts).
    pub adapter: OnceLock<AdapterHandle>,
}

impl Shared {
    pub fn new(paths: SessionPaths, meta: SessionMeta) -> Arc<Shared> {
        Arc::new(Shared {
            paths,
            inner: Mutex::new(Inner {
                phase: Phase::Starting,
                last_request: Instant::now(),
                stop_requested: false,
                teardown_done: false,
                reply_written: false,
                meta,
                x: None,
                keymap: None,
                main_window: None,
                table: Table::default(),
                tracker_lost: false,
                shot_counter: 1,
                adapter: AdapterStatus::default(),
            }),
            cv: Condvar::new(),
            input: Mutex::new(()),
            stdout_truncated: OnceLock::new(),
            stderr_truncated: OnceLock::new(),
            adapter: OnceLock::new(),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait on the condvar until `done(inner)` or the timeout; returns the guard.
    pub fn wait_for<'a>(
        &'a self,
        mut g: MutexGuard<'a, Inner>,
        timeout: Duration,
        done: impl Fn(&Inner) -> bool,
    ) -> MutexGuard<'a, Inner> {
        let deadline = Instant::now() + timeout;
        while !done(&g) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            g = self
                .cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        g
    }

    pub fn truncated(&self, stderr: bool) -> bool {
        let cell = if stderr {
            &self.stderr_truncated
        } else {
            &self.stdout_truncated
        };
        cell.get().is_some_and(|f| f.load(Ordering::Relaxed))
    }

    pub fn touch(&self) {
        self.lock().last_request = Instant::now();
    }

    /// Mutate the persisted metadata and rewrite session.json atomically.
    pub fn update_meta(&self, f: impl FnOnce(&mut SessionMeta)) {
        let mut g = self.lock();
        f(&mut g.meta);
        self.persist(&g);
        self.cv.notify_all();
    }

    fn persist(&self, g: &Inner) {
        if let Err(e) = meta::write_atomic(&self.paths.session_json, &g.meta)
            && !self.paths_gone()
        {
            super::diag(format_args!("cannot write session.json: {e}"));
        }
    }

    fn paths_gone(&self) -> bool {
        !self.paths.dir.exists()
    }

    /// Change the phase, rewrite session.json (state field) and wake every waiter.
    pub fn set_phase(&self, phase: Phase) {
        let mut g = self.lock();
        g.phase = phase;
        g.meta.state = match phase {
            Phase::Starting => SessionState::Starting,
            Phase::Running => SessionState::Running,
            Phase::Exited { .. } => SessionState::Exited,
            Phase::DisplayLost => SessionState::DisplayLost,
        };
        self.persist(&g);
        self.cv.notify_all();
    }

    /// Change the adapter status and wake every waiter.
    pub fn update_adapter(&self, f: impl FnOnce(&mut AdapterStatus)) {
        let mut g = self.lock();
        f(&mut g.adapter);
        self.cv.notify_all();
    }

    /// Wait up to `grace` for the application (or the display) to be gone, then return the
    /// phase. A closing adapter connection is noticed before the main loop reaps the app.
    pub fn wait_app_gone(&self, grace: Duration) -> Phase {
        let g = self.wait_for(self.lock(), grace, |i| {
            !matches!(i.phase, Phase::Starting | Phase::Running)
        });
        g.phase
    }

    pub fn request_stop(&self) {
        self.lock().stop_requested = true;
        self.cv.notify_all();
    }

    pub fn mark_teardown_done(&self) {
        self.lock().teardown_done = true;
        self.cv.notify_all();
    }

    pub fn mark_reply_written(&self) {
        self.lock().reply_written = true;
        self.cv.notify_all();
    }

    fn exit_details(&self, exit_code: Option<i32>, signal: Option<i32>) -> Value {
        json!({
            "exit_code": exit_code,
            "signal": signal,
            "stderr_tail": logs::stderr_tail(&self.paths),
        })
    }

    /// `app_exited` error with exit code, signal and the stderr tail.
    pub fn app_exit_error(
        &self,
        message: impl Into<String>,
        exit_code: Option<i32>,
        signal: Option<i32>,
    ) -> CliError {
        CliError::new(ErrorCode::AppExited, message)
            .hint("check the log with: scryport logs")
            .details(self.exit_details(exit_code, signal))
    }

    /// Gate for commands that need a live application and display.
    pub fn require_running(&self) -> Result<(), CliError> {
        let phase = self.lock().phase;
        match phase {
            Phase::Exited { exit_code, signal } => Err(CliError::new(
                ErrorCode::AppNotRunning,
                "the application is not running",
            )
            .hint("check the log with: scryport logs")
            .details(self.exit_details(exit_code, signal))),
            Phase::DisplayLost => Err(display_lost_error()),
            Phase::Starting | Phase::Running => Ok(()),
        }
    }
}

pub fn display_lost_error() -> CliError {
    CliError::new(
        ErrorCode::DisplayLost,
        "the virtual display died; the session was cleaned up",
    )
}
