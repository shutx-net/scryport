//! Request handlers served on the control socket.
use super::adapter::{self, AdapterState, CloseReason};
use super::logs;
use super::state::{Phase, Shared};
use crate::cli::error::{CliError, ErrorCode};
use crate::session::meta::SessionState;
use crate::session::protocol::Request;
use crate::x11::capture::{self, Rect};
use crate::x11::conn::X;
use crate::x11::input::{self, PressedGuard};
use crate::x11::keymap::{self, Keymap};
use crate::x11::windows::{self, Wait};
use serde_json::{Value, json};
use std::sync::{Arc, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt as _};

/// Upper bound for a `stop` request to wait for the main thread's teardown.
const STOP_WAIT: Duration = Duration::from_secs(30);

pub fn handle(shared: &Shared, req: &Request) -> Value {
    let deadline = Instant::now() + Duration::from_millis(req.timeout_ms);
    let r = match req.command.as_str() {
        "status" => status(shared),
        "logs" => logs_cmd(shared, &req.args),
        "stop" => stop(shared),
        "windows" => windows_cmd(shared),
        "screenshot" => screenshot(shared, &req.args),
        "wait_window" => wait_window(shared, &req.args, req.timeout_ms),
        "wait_stable" => wait_stable(shared, &req.args, req.timeout_ms),
        "wait_exit" => wait_exit(shared, req.timeout_ms),
        "wait_adapter" => wait_adapter(shared, req.timeout_ms),
        "resize" => resize(shared, &req.args, req.timeout_ms),
        "move" => move_cmd(shared, &req.args, deadline),
        "click" => click(shared, &req.args, deadline),
        "drag" => drag(shared, &req.args, deadline),
        "scroll" => scroll(shared, &req.args, deadline),
        "key" => key_cmd(shared, &req.args, deadline),
        "type" => type_cmd(shared, &req.args, deadline),
        other => Err(CliError::internal(format!("unknown command '{other}'"))),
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
        "adapter": adapter::status_json(&g.adapter),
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

/// The captured region: the whole screen, or the visible part of `window`.
fn region_for(shared: &Shared, x: &X, window: Option<u32>) -> Result<Rect, CliError> {
    let screen = Rect {
        x: 0,
        y: 0,
        width: u32::from(x.width),
        height: u32::from(x.height),
    };
    let Some(id) = window else {
        return Ok(screen);
    };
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
    .ok_or_else(not_visible)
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
    let rect = region_for(shared, &x, window)?;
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

/// Base interval between the captures of `wait stable`, plus a small varying offset. The
/// sampling must be much faster than the changes it looks for: an application that toggles its
/// picture every 50 ms is invisible to a sampler with a similar (fixed) period.
const STABLE_STEP_MS: u64 = 15;

fn stable_step(n: u64) -> Duration {
    Duration::from_millis(STABLE_STEP_MS + (n * 7) % 9)
}

fn wait_stable(shared: &Shared, args: &Value, timeout_ms: u64) -> Result<Value, CliError> {
    shared.require_running()?;
    let x = x_conn(shared)?;
    let window = parse_window_arg(args)?;
    let quiet = Duration::from_millis(arg_u64(args, "quiet_ms", 300)?);
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout_ms);
    let mut last_hash = None;
    let mut last_change = start;
    let mut n = 0u64;
    loop {
        match shared.require_running() {
            Ok(()) => {}
            Err(e) if e.code == ErrorCode::AppNotRunning => {
                let phase = shared.lock().phase;
                if let Phase::Exited { exit_code, signal } = phase {
                    return Err(shared.app_exit_error(
                        "the application exited while waiting for the screen to settle",
                        exit_code,
                        signal,
                    ));
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        }
        let rect = region_for(shared, &x, window)?;
        let h = capture::capture_hash(&x, rect)?;
        let now = Instant::now();
        if last_hash != Some(h) {
            last_hash = Some(h);
            last_change = now;
        }
        if now.duration_since(last_change) >= quiet {
            return Ok(json!({
                "ok": true,
                "session": shared.lock().meta.name,
                "elapsed_ms": now.duration_since(start).as_millis() as u64,
            }));
        }
        if now >= deadline {
            return Err(CliError::new(
                ErrorCode::Timeout,
                format!(
                    "the screen did not stay unchanged for {} ms within {timeout_ms} ms",
                    quiet.as_millis()
                ),
            )
            .hint("the application may be animating continuously; use a fixed sleep instead")
            .details(json!({"timeout_ms": timeout_ms, "quiet_ms": quiet.as_millis() as u64})));
        }
        std::thread::sleep(stable_step(n).min(deadline - now));
        n += 1;
    }
}

fn wait_exit(shared: &Shared, timeout_ms: u64) -> Result<Value, CliError> {
    let g = shared.wait_for(shared.lock(), Duration::from_millis(timeout_ms), |i| {
        !matches!(i.phase, Phase::Starting | Phase::Running)
    });
    match g.phase {
        Phase::Exited { exit_code, signal } => Ok(json!({
            "ok": true,
            "session": g.meta.name,
            "exit_code": exit_code,
            "signal": signal,
        })),
        Phase::DisplayLost => Err(super::state::display_lost_error()),
        Phase::Starting | Phase::Running => Err(CliError::new(
            ErrorCode::Timeout,
            format!("the application did not exit within {timeout_ms} ms"),
        )
        .hint("increase --timeout, or stop it with: scryport stop")
        .details(json!({"timeout_ms": timeout_ms}))),
    }
}

/// Error for an application that is gone while waiting for the adapter.
fn adapter_wait_app_gone(shared: &Shared, phase: Phase) -> Option<CliError> {
    match phase {
        Phase::Exited { exit_code, signal } => Some(shared.app_exit_error(
            "the application exited while waiting for the Debug Adapter",
            exit_code,
            signal,
        )),
        Phase::DisplayLost => Some(super::state::display_lost_error()),
        Phase::Starting | Phase::Running => None,
    }
}

fn wait_adapter(shared: &Shared, timeout_ms: u64) -> Result<Value, CliError> {
    // Order: session, application state, adapter state (phase2 §7.3).
    shared.require_running()?;
    let g = shared.wait_for(shared.lock(), Duration::from_millis(timeout_ms), |i| {
        i.adapter.state != AdapterState::Waiting
            || !matches!(i.phase, Phase::Starting | Phase::Running)
    });
    if let Some(e) = adapter_wait_app_gone(shared, g.phase) {
        return Err(e);
    }
    let status = g.adapter.clone();
    let session = g.meta.name.clone();
    drop(g);
    match (status.state, status.reason) {
        (AdapterState::Connected, _) => Ok(json!({
            "ok": true,
            "session": session,
            "adapter": adapter::status_json(&status),
        })),
        (AdapterState::Closed, Some(CloseReason::VersionMismatch)) => Err(
            adapter::version_mismatch_error(status.info.as_ref().map_or(0, |i| i.protocol)),
        ),
        (AdapterState::Closed, reason) => {
            if reason == Some(CloseReason::Disconnected) {
                // The connection ends before the main loop notices that the application exited.
                let phase = shared.wait_app_gone(adapter::APP_GONE_GRACE);
                if let Some(e) = adapter_wait_app_gone(shared, phase) {
                    return Err(e);
                }
            }
            Err(adapter::not_connected_error(AdapterState::Closed, reason))
        }
        (AdapterState::Waiting, _) => Err(CliError::new(
            ErrorCode::Timeout,
            format!("no Debug Adapter connected within {timeout_ms} ms"),
        )
        .hint("the application may not embed a Debug Adapter, or has not started it yet; increase --timeout")
        .details(json!({"timeout_ms": timeout_ms}))),
    }
}

fn resize(shared: &Shared, args: &Value, timeout_ms: u64) -> Result<Value, CliError> {
    shared.require_running()?;
    let x = x_conn(shared)?;
    let size = |name: &str| -> Result<u16, CliError> {
        args.get(name)
            .and_then(Value::as_u64)
            .filter(|n| (1..=u64::from(u16::MAX)).contains(n))
            .map(|n| n as u16)
            .ok_or_else(|| CliError::usage(format!("{name} must be between 1 and 65535")))
    };
    let (width, height) = (size("width")?, size("height")?);
    let id = match parse_window_arg(args)? {
        Some(id) => id,
        None => windows::main(shared).map(|w| w.id).ok_or_else(|| {
            CliError::new(ErrorCode::WindowNotFound, "there is no main window")
                .hint("list windows with: scryport windows")
        })?,
    };
    if windows::get(shared, id).is_none() {
        return Err(no_such_window(id));
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let request = x
        .conn
        .configure_window(
            id,
            &ConfigureWindowAux::new()
                .width(u32::from(width))
                .height(u32::from(height)),
        )
        .map_err(|e| CliError::internal(format!("ConfigureWindow failed: {e}")))?;
    request.check().map_err(|e| match e {
        x11rb::errors::ReplyError::X11Error(_) => no_such_window(id),
        e => CliError::internal(format!("ConfigureWindow failed: {e}")),
    })?;
    let found = windows::wait_for(shared, deadline, |wins, _| {
        match wins.iter().find(|w| w.id == id) {
            None => Some(None),
            Some(w) if (w.width, w.height) == (u32::from(width), u32::from(height)) => {
                Some(Some(w.info()))
            }
            Some(_) => None,
        }
    });
    match found {
        Wait::Found(Some(w)) => Ok(json!({
            "ok": true,
            "session": shared.lock().meta.name,
            "window": w.to_json(),
        })),
        Wait::Found(None) => Err(no_such_window(id)),
        Wait::Timeout => Err(CliError::new(
            ErrorCode::Timeout,
            format!("the window did not reach {width}x{height} within {timeout_ms} ms"),
        )
        .details(json!({"timeout_ms": timeout_ms}))),
        Wait::AppExited { exit_code, signal } => {
            Err(shared.app_exit_error("the application exited while resizing", exit_code, signal))
        }
        Wait::DisplayLost => Err(super::state::display_lost_error()),
    }
}

// ---------------------------------------------------------------------------------------------
// Input (spec §9)
// ---------------------------------------------------------------------------------------------

/// Pause between the clicks of `--count N`.
const CLICK_GAP: Duration = Duration::from_millis(50);
/// Hold and gap per wheel click and per typed character.
const WHEEL_STEP: Duration = Duration::from_millis(10);
const TYPE_HOLD: Duration = Duration::from_millis(10);
const TYPE_GAP: Duration = Duration::from_millis(10);

fn arg_i32(args: &Value, name: &str) -> Result<i32, CliError> {
    args.get(name)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| CliError::usage(format!("missing or invalid argument '{name}'")))
}

fn arg_u64(args: &Value, name: &str, default: u64) -> Result<u64, CliError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| CliError::usage(format!("invalid argument '{name}'"))),
    }
}

fn arg_str<'a>(args: &'a Value, name: &str) -> Result<&'a str, CliError> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::usage(format!("missing or invalid argument '{name}'")))
}

fn arg_button(args: &Value) -> Result<u8, CliError> {
    match args.get("button").and_then(Value::as_str).unwrap_or("left") {
        "left" => Ok(1),
        "middle" => Ok(2),
        "right" => Ok(3),
        other => Err(CliError::usage(format!("unknown button '{other}'"))),
    }
}

/// Screen coordinates of (x, y), which are relative to `window` when given; checked against
/// the screen. Nothing is sent when this fails.
fn resolve_point(
    shared: &Shared,
    x: &X,
    window: Option<u32>,
    px: i32,
    py: i32,
) -> Result<(i32, i32), CliError> {
    let (ox, oy) = match window {
        None => (0, 0),
        Some(id) => {
            let w = windows::get(shared, id).ok_or_else(|| no_such_window(id))?;
            (w.x, w.y)
        }
    };
    let (sx, sy) = (i64::from(px) + i64::from(ox), i64::from(py) + i64::from(oy));
    let (w, h) = (i64::from(x.width), i64::from(x.height));
    if sx < 0 || sy < 0 || sx >= w || sy >= h {
        return Err(CliError::new(
            ErrorCode::OutOfBounds,
            format!("point ({sx}, {sy}) is outside the {w}x{h} screen"),
        )
        .hint("coordinates are screen pixels from the top-left; with --window they are relative to that window")
        .details(json!({"x": sx, "y": sy, "screen": {"width": w, "height": h}})));
    }
    Ok((sx as i32, sy as i32))
}

fn input_ctx(shared: &Shared) -> Result<(X, Arc<Keymap>), CliError> {
    let g = shared.lock();
    match (&g.x, &g.keymap) {
        (Some(x), Some(k)) => Ok((x.clone(), k.clone())),
        _ => Err(CliError::internal("no X connection")),
    }
}

/// Take the input lock, giving up at the request deadline.
fn lock_input(shared: &Shared, deadline: Instant) -> Result<MutexGuard<'_, ()>, CliError> {
    loop {
        match shared.input.try_lock() {
            Ok(g) => return Ok(g),
            Err(TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(CliError::new(
                        ErrorCode::Timeout,
                        "another input command is still running",
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Give the keyboard focus to the top-most normal top-level window containing (px, py);
/// unchanged when there is none (§8.3).
fn focus_at(shared: &Shared, x: &X, px: i32, py: i32) {
    let Some(tree) = x.conn.query_tree(x.root).ok().and_then(|c| c.reply().ok()) else {
        return;
    };
    // `children` is in bottom-to-top stacking order.
    for id in tree.children.into_iter().rev() {
        let Some(w) = windows::get(shared, id) else {
            continue;
        };
        let inside = px >= w.x
            && py >= w.y
            && i64::from(px) < i64::from(w.x) + i64::from(w.width)
            && i64::from(py) < i64::from(w.y) + i64::from(w.height);
        if w.mapped && !w.override_redirect && inside {
            windows::focus_window(shared, x, id);
            return;
        }
    }
}

fn pos_json(x: i32, y: i32) -> Value {
    json!({"x": x, "y": y})
}

fn move_cmd(shared: &Shared, args: &Value, deadline: Instant) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let window = parse_window_arg(args)?;
    let (px, py) = resolve_point(shared, &x, window, arg_i32(args, "x")?, arg_i32(args, "y")?)?;
    let _l = lock_input(shared, deadline)?;
    input::motion(&x, px, py)?;
    input::sync(&x);
    Ok(json!({"ok": true, "session": shared.lock().meta.name, "position": pos_json(px, py)}))
}

fn click(shared: &Shared, args: &Value, deadline: Instant) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let window = parse_window_arg(args)?;
    let (px, py) = resolve_point(shared, &x, window, arg_i32(args, "x")?, arg_i32(args, "y")?)?;
    let button = arg_button(args)?;
    let count = arg_u64(args, "count", 1)?.max(1);
    let hold = Duration::from_millis(arg_u64(args, "hold_ms", 50)?);
    let _l = lock_input(shared, deadline)?;
    let mut g = PressedGuard::new(&x, deadline);
    g.motion(px, py)?;
    focus_at(shared, &x, px, py);
    for i in 0..count {
        if i > 0 {
            g.pause(CLICK_GAP)?;
        }
        g.button_down(button)?;
        g.pause(hold)?;
        g.button_up(button)?;
    }
    g.release_all();
    Ok(json!({
        "ok": true,
        "session": shared.lock().meta.name,
        "position": pos_json(px, py),
        "button": args.get("button").and_then(Value::as_str).unwrap_or("left"),
        "count": count,
    }))
}

fn drag(shared: &Shared, args: &Value, deadline: Instant) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let window = parse_window_arg(args)?;
    let (x1, y1) = resolve_point(
        shared,
        &x,
        window,
        arg_i32(args, "x1")?,
        arg_i32(args, "y1")?,
    )?;
    let (x2, y2) = resolve_point(
        shared,
        &x,
        window,
        arg_i32(args, "x2")?,
        arg_i32(args, "y2")?,
    )?;
    let button = arg_button(args)?;
    let duration_ms = arg_u64(args, "duration_ms", 300)?;
    let steps = (duration_ms / 10).max(2);
    let step = Duration::from_micros(duration_ms * 1000 / steps);
    let _l = lock_input(shared, deadline)?;
    let mut g = PressedGuard::new(&x, deadline);
    g.motion(x1, y1)?;
    focus_at(shared, &x, x1, y1);
    g.button_down(button)?;
    for i in 1..=steps {
        g.pause(step)?;
        let (mx, my) = if i == steps {
            (x2, y2)
        } else {
            let t = i as f64 / steps as f64;
            (
                x1 + (f64::from(x2 - x1) * t).round() as i32,
                y1 + (f64::from(y2 - y1) * t).round() as i32,
            )
        };
        g.motion(mx, my)?;
    }
    g.button_up(button)?;
    g.release_all();
    Ok(json!({
        "ok": true,
        "session": shared.lock().meta.name,
        "from": pos_json(x1, y1),
        "to": pos_json(x2, y2),
        "button": args.get("button").and_then(Value::as_str).unwrap_or("left"),
        "duration_ms": duration_ms,
    }))
}

fn scroll(shared: &Shared, args: &Value, deadline: Instant) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let window = parse_window_arg(args)?;
    let direction = arg_str(args, "direction")?;
    let button = match direction {
        "up" => 4,
        "down" => 5,
        "left" => 6,
        "right" => 7,
        other => return Err(CliError::usage(format!("unknown direction '{other}'"))),
    };
    let count = arg_u64(args, "count", 1)?.max(1);
    let at = match args.get("at") {
        None | Some(Value::Null) => None,
        Some(p) => Some(resolve_point(
            shared,
            &x,
            window,
            arg_i32(p, "x")?,
            arg_i32(p, "y")?,
        )?),
    };
    if window.is_some() && at.is_none() {
        return Err(CliError::usage("--window needs --at for scroll"));
    }
    let _l = lock_input(shared, deadline)?;
    let mut g = PressedGuard::new(&x, deadline);
    if let Some((px, py)) = at {
        g.motion(px, py)?;
    }
    for _ in 0..count {
        g.button_down(button)?;
        g.pause(WHEEL_STEP)?;
        g.button_up(button)?;
        g.pause(WHEEL_STEP)?;
    }
    g.release_all();
    Ok(json!({
        "ok": true,
        "session": shared.lock().meta.name,
        "direction": direction,
        "count": count,
        "position": at.map(|(px, py)| pos_json(px, py)),
    }))
}

fn key_cmd(shared: &Shared, args: &Value, deadline: Instant) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, km) = input_ctx(shared)?;
    let combo = arg_str(args, "combo")?;
    let hold = Duration::from_millis(arg_u64(args, "hold_ms", 50)?);
    let (mods, key) = keymap::parse_combo(combo)?;
    let mut codes = Vec::with_capacity(mods.len() + 2);
    for m in &mods {
        codes.push(km.resolve(*m)?.0);
    }
    let (key_code, needs_shift) = km.resolve(key)?;
    let has_shift = mods
        .iter()
        .any(|m| *m == keymap::SHIFT_L || *m == keymap::SHIFT_R);
    if needs_shift && !has_shift {
        codes.push(km.resolve(keymap::SHIFT_L)?.0);
    }
    let _l = lock_input(shared, deadline)?;
    let mut g = PressedGuard::new(&x, deadline);
    for c in &codes {
        g.key_down(*c)?;
    }
    g.key_down(key_code)?;
    g.pause(hold)?;
    g.key_up(key_code)?;
    g.release_all(); // shift and modifiers, in reverse order
    Ok(json!({"ok": true, "session": shared.lock().meta.name, "key": combo}))
}

fn type_cmd(shared: &Shared, args: &Value, deadline: Instant) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, km) = input_ctx(shared)?;
    let text = arg_str(args, "text")?;
    keymap::validate_text(text)?;
    let mut plan = Vec::with_capacity(text.len());
    for c in text.chars() {
        plan.push(km.resolve(c as u32)?);
    }
    let shift = if plan.iter().any(|(_, s)| *s) {
        Some(km.resolve(keymap::SHIFT_L)?.0)
    } else {
        None
    };
    let _l = lock_input(shared, deadline)?;
    let mut g = PressedGuard::new(&x, deadline);
    for (code, needs_shift) in &plan {
        if let (true, Some(s)) = (*needs_shift, shift) {
            g.key_down(s)?;
        }
        g.key_down(*code)?;
        g.pause(TYPE_HOLD)?;
        g.key_up(*code)?;
        if let (true, Some(s)) = (*needs_shift, shift) {
            g.key_up(s)?;
        }
        g.pause(TYPE_GAP)?;
    }
    g.release_all();
    Ok(json!({"ok": true, "session": shared.lock().meta.name, "typed": plan.len()}))
}
