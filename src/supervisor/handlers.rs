//! Request handlers served on the control socket.
use super::logs;
use super::state::{Phase, Shared};
use crate::cli::error::{CliError, ErrorCode};
use crate::session::meta::SessionState;
use crate::session::protocol::Request;
use crate::x11::capture::{self, Rect};
use crate::x11::conn::X;
use crate::x11::windows::{self, Wait};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Upper bound for a `stop` request to wait for the main thread's teardown.
const STOP_WAIT: Duration = Duration::from_secs(30);

pub fn handle(shared: &Shared, req: &Request) -> Value {
    let r = match req.command.as_str() {
        "status" => status(shared),
        "logs" => logs_cmd(shared, &req.args),
        "stop" => stop(shared),
        "windows" => windows_cmd(shared),
        "screenshot" => screenshot(shared, &req.args),
        "wait_window" => wait_window(shared, &req.args, req.timeout_ms),
        _ => Err(CliError::internal("not implemented yet")),
    };
    super::server::finish(r)
}

pub fn state_name(s: SessionState) -> &'static str {
    match s {
        SessionState::Starting => "starting",
        SessionState::Running => "running",
        SessionState::Exited => "exited",
        SessionState::DisplayLost => "display_lost",
    }
}

fn status(shared: &Shared) -> Result<Value, CliError> {
    let g = shared.lock();
    let (exit_code, signal) = match g.phase {
        Phase::Exited { exit_code, signal } => (exit_code, signal),
        Phase::DisplayLost => return Err(super::state::display_lost_error()),
        _ => (None, None),
    };
    let m = &g.meta;
    Ok(json!({
        "ok": true,
        "session": m.name,
        "state": state_name(m.state),
        "display": m.display,
        "width": m.width,
        "height": m.height,
        "supervisor_pid": m.supervisor_pid,
        "xvfb_pid": m.xvfb_pid,
        "app": {
            "pid": m.app_pid,
            "command": m.command,
            "exit_code": exit_code,
            "signal": signal,
        },
        "window": g.main_window.as_ref().map(|w| w.to_json()),
        "session_dir": shared.paths.dir,
        "logs": {
            "stdout": shared.paths.app_stdout,
            "stderr": shared.paths.app_stderr,
            "stdout_truncated": shared.truncated(false),
            "stderr_truncated": shared.truncated(true),
        },
        "idle_timeout_s": m.idle_timeout_s,
        "started_at_ms": m.started_at_ms,
    }))
}

fn logs_cmd(shared: &Shared, args: &Value) -> Result<Value, CliError> {
    if shared.lock().phase == Phase::DisplayLost {
        return Err(super::state::display_lost_error());
    }
    let tail = args.get("tail").and_then(Value::as_u64).unwrap_or(50) as usize;
    let stream = args.get("stream").and_then(Value::as_str);
    let one = |path: &std::path::Path, truncated: bool| -> Result<Value, CliError> {
        let lines = logs::tail_lines(path, tail)
            .map_err(|e| CliError::internal(format!("cannot read {}: {e}", path.display())))?;
        Ok(json!({"path": path, "lines": lines, "truncated": truncated}))
    };
    let mut m = serde_json::Map::new();
    m.insert("ok".into(), json!(true));
    m.insert("session".into(), json!(shared.lock().meta.name));
    if stream != Some("stderr") {
        m.insert(
            "stdout".into(),
            one(&shared.paths.app_stdout, shared.truncated(false))?,
        );
    }
    if stream != Some("stdout") {
        m.insert(
            "stderr".into(),
            one(&shared.paths.app_stderr, shared.truncated(true))?,
        );
    }
    Ok(Value::Object(m))
}

fn stop(shared: &Shared) -> Result<Value, CliError> {
    if shared.lock().phase == Phase::DisplayLost {
        return Err(super::state::display_lost_error());
    }
    shared.request_stop();
    let g = shared.wait_for(shared.lock(), STOP_WAIT, |i| i.teardown_done);
    if !g.teardown_done {
        return Err(CliError::internal("teardown did not finish in time"));
    }
    Ok(json!({"ok": true, "session": g.meta.name, "stopped": true}))
}

fn x_conn(shared: &Shared) -> Result<X, CliError> {
    shared
        .lock()
        .x
        .clone()
        .ok_or_else(|| CliError::internal("no X connection"))
}

fn parse_window_arg(args: &Value) -> Result<Option<u32>, CliError> {
    match args.get("window") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| CliError::usage("invalid window id")),
    }
}

fn no_such_window(id: u32) -> CliError {
    CliError::new(
        ErrorCode::WindowNotFound,
        format!("no such window 0x{id:x}"),
    )
    .hint("list windows with: scryport windows")
}

fn windows_cmd(shared: &Shared) -> Result<Value, CliError> {
    if shared.lock().phase == Phase::DisplayLost {
        return Err(super::state::display_lost_error());
    }
    let x = x_conn(shared)?;
    let list: Vec<Value> = windows::details(shared, &x)
        .iter()
        .map(|w| w.to_json())
        .collect();
    Ok(json!({"ok": true, "session": shared.lock().meta.name, "windows": list}))
}

fn screenshot(shared: &Shared, args: &Value) -> Result<Value, CliError> {
    shared.require_running()?;
    let x = x_conn(shared)?;
    let window = parse_window_arg(args)?;
    let output = args
        .get("output")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from);
    if let Some(parent) = output.as_deref().and_then(std::path::Path::parent)
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(CliError::usage(format!(
            "the directory {} does not exist",
            parent.display()
        )));
    }
    let screen = Rect {
        x: 0,
        y: 0,
        width: u32::from(x.width),
        height: u32::from(x.height),
    };
    let rect = match window {
        None => screen,
        Some(id) => {
            let w = windows::get(shared, id).ok_or_else(|| no_such_window(id))?;
            let not_visible = || {
                CliError::new(ErrorCode::WindowNotFound, "window is not visible")
                    .hint("list windows with: scryport windows")
            };
            if !w.mapped {
                return Err(not_visible());
            }
            Rect {
                x: w.x,
                y: w.y,
                width: w.width,
                height: w.height,
            }
            .intersect(&screen)
            .ok_or_else(not_visible)?
        }
    };
    let path = match output {
        Some(p) => p,
        None => {
            std::fs::create_dir_all(&shared.paths.shots).map_err(|e| {
                CliError::internal(format!(
                    "cannot create {}: {e}",
                    shared.paths.shots.display()
                ))
            })?;
            let mut g = shared.lock();
            let n = g.shot_counter;
            g.shot_counter += 1;
            shared.paths.shots.join(format!("{n:04}.png"))
        }
    };
    let img = capture::capture(&x, rect)?;
    capture::write_png(&path, &img)?;
    Ok(json!({
        "ok": true,
        "session": shared.lock().meta.name,
        "path": path,
        "width": img.width,
        "height": img.height,
        "origin": {"x": rect.x, "y": rect.y},
        "window": window.map(|id| format!("0x{id:x}")),
    }))
}

fn wait_window(shared: &Shared, args: &Value, timeout_ms: u64) -> Result<Value, CliError> {
    shared.require_running()?;
    let x = x_conn(shared)?;
    let re = match args.get("title").and_then(Value::as_str) {
        Some(t) => Some(
            regex::Regex::new(t)
                .map_err(|e| CliError::usage(format!("invalid --title regex: {e}")))?,
        ),
        None => None,
    };
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let found = windows::wait_for(shared, deadline, |wins, main_id| {
        wins.iter()
            .filter(|w| w.mapped && !w.override_redirect)
            .find(|w| match &re {
                Some(re) => re.is_match(&windows::title(shared, &x, w.id)),
                None => main_id == Some(w.id),
            })
            .cloned()
    });
    match found {
        Wait::Found(w) => Ok(json!({
            "ok": true,
            "session": shared.lock().meta.name,
            "window": w.info().to_json(),
        })),
        Wait::Timeout => Err(CliError::new(
            ErrorCode::Timeout,
            format!("no matching window appeared within {timeout_ms} ms"),
        )
        .hint("check the visible windows with: scryport windows; increase --timeout")
        .details(json!({"timeout_ms": timeout_ms}))),
        Wait::AppExited { exit_code, signal } => Err(shared.app_exit_error(
            "the application exited while waiting for a window",
            exit_code,
            signal,
        )),
        Wait::DisplayLost => Err(super::state::display_lost_error()),
    }
}
