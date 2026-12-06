//! Client side of `status`, `logs`, `stop`, `sessions` and the shared relay helpers.
use super::Ctx;
use super::error::{CliError, ErrorCode};
use crate::session::dir::{SessionPaths, sessions_root};
use crate::session::meta::{self, SessionMeta};
use crate::session::protocol;
use crate::session::stale::{self, Liveness};
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

pub fn display_lost_error() -> CliError {
    CliError::new(
        ErrorCode::DisplayLost,
        "the virtual display died; the session was cleaned up",
    )
    .hint("start a new session with: scryport launch -- <command>")
}

/// Turn a supervisor response into the CLI result (the printer re-adds `ok` first).
pub fn relay(v: Value) -> Result<Map<String, Value>, CliError> {
    match v.get("ok").and_then(Value::as_bool) {
        Some(true) => match v {
            Value::Object(mut m) => {
                m.shift_remove("ok");
                Ok(m)
            }
            _ => Err(CliError::internal("malformed response from supervisor")),
        },
        Some(false) => Err(CliError::from_json(&v)
            .unwrap_or_else(|| CliError::internal("malformed error from supervisor"))),
        None => Err(CliError::internal("malformed response from supervisor")),
    }
}

fn session_paths(ctx: &Ctx) -> SessionPaths {
    SessionPaths::new(&sessions_root(), &ctx.session)
}

fn forget_display_lost(paths: &SessionPaths) {
    let m = meta::read(&paths.session_json).ok();
    stale::cleanup(paths, m.as_ref());
}

/// Send `command` to the targeted session. A `display_lost` reply is reported once: the
/// directory is cleaned up so the next call sees `session_not_found`.
pub fn call_session(ctx: &Ctx, command: &str, args: Value) -> Result<Map<String, Value>, CliError> {
    if ctx.display_lost {
        return Err(display_lost_error());
    }
    let paths = session_paths(ctx);
    let resp = protocol::call(&paths, command, args, ctx.timeout_ms)?;
    if let Some(e) = CliError::from_json(&resp)
        && e.code == ErrorCode::DisplayLost
    {
        forget_display_lost(&paths);
        return Err(display_lost_error());
    }
    relay(resp)
}

/// Stop one session and wait until its supervisor process is gone.
pub fn stop_session(paths: &SessionPaths, timeout_ms: u64) -> Result<Map<String, Value>, CliError> {
    let started = Instant::now();
    let meta = meta::read(&paths.session_json).ok();
    let resp = protocol::call(paths, "stop", json!({}), timeout_ms)?;
    if let Some(e) = CliError::from_json(&resp)
        && e.code == ErrorCode::DisplayLost
    {
        forget_display_lost(paths);
        return Err(display_lost_error());
    }
    let result = relay(resp)?;
    if let Some(m) = meta {
        let remaining = Duration::from_millis(timeout_ms).saturating_sub(started.elapsed());
        let deadline = Instant::now() + remaining.max(Duration::from_secs(2));
        while stale::is_alive(m.supervisor_pid, m.supervisor_start_ticks) {
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    ErrorCode::Timeout,
                    "the supervisor did not exit after stop",
                )
                .details(json!({"timeout_ms": timeout_ms})));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(result)
}

pub fn stop(ctx: &Ctx, all: bool) -> Result<Map<String, Value>, CliError> {
    if !all {
        if ctx.display_lost {
            return Err(display_lost_error());
        }
        return stop_session(&session_paths(ctx), ctx.timeout_ms);
    }
    let mut stopped = Vec::new();
    let mut first_err = None;
    for (name, paths, liveness) in list_sessions() {
        if !matches!(liveness, Liveness::Live(_)) {
            continue;
        }
        match stop_session(&paths, ctx.timeout_ms) {
            Ok(_) => stopped.push(name),
            // Already gone (stopped by someone else in the meantime): not an error for --all.
            Err(e) if e.code == ErrorCode::SessionNotFound => {}
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    let mut m = Map::new();
    m.insert("stopped".into(), json!(stopped));
    Ok(m)
}

/// Sessions under the root, sorted by name.
fn list_sessions() -> Vec<(String, SessionPaths, Liveness)> {
    let root = sessions_root();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return out;
    };
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let paths = SessionPaths::new(&root, &name);
        match stale::classify(&paths) {
            Liveness::Stale(_) => {}
            l => out.push((name, paths, l)),
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn row_from_meta(m: &SessionMeta, paths: &SessionPaths) -> Value {
    json!({
        "session": m.name,
        "state": m.state,
        "display": m.display,
        "pid": m.app_pid,
        "supervisor_pid": m.supervisor_pid,
        "command": m.command,
        "session_dir": paths.dir,
        "started_at_ms": m.started_at_ms,
    })
}

fn row_from_status(s: &Value, paths: &SessionPaths) -> Value {
    json!({
        "session": s["session"],
        "state": s["state"],
        "display": s["display"],
        "pid": s["app"]["pid"],
        "supervisor_pid": s["supervisor_pid"],
        "command": s["app"]["command"],
        "session_dir": paths.dir,
        "started_at_ms": s["started_at_ms"],
    })
}

pub fn sessions() -> Result<Map<String, Value>, CliError> {
    let mut rows = Vec::new();
    for (name, paths, liveness) in list_sessions() {
        let row = match liveness {
            Liveness::Live(m) => match protocol::call(&paths, "status", json!({}), 1000) {
                Ok(s) if s.get("ok") == Some(&Value::Bool(true)) => row_from_status(&s, &paths),
                _ => row_from_meta(&m, &paths),
            },
            _ => json!({
                "session": name,
                "state": "starting",
                "display": null,
                "pid": null,
                "supervisor_pid": null,
                "command": null,
                "session_dir": paths.dir,
                "started_at_ms": null,
            }),
        };
        rows.push(row);
    }
    let mut m = Map::new();
    m.insert("sessions".into(), Value::Array(rows));
    Ok(m)
}
