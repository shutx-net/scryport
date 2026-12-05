//! Request handlers served on the control socket.
use super::logs;
use super::state::{Phase, Shared};
use crate::cli::error::CliError;
use crate::session::meta::SessionState;
use crate::session::protocol::Request;
use serde_json::{Value, json};
use std::time::Duration;

/// Upper bound for a `stop` request to wait for the main thread's teardown.
const STOP_WAIT: Duration = Duration::from_secs(30);

pub fn handle(shared: &Shared, req: &Request) -> Value {
    let r = match req.command.as_str() {
        "status" => status(shared),
        "logs" => logs_cmd(shared, &req.args),
        "stop" => stop(shared),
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
