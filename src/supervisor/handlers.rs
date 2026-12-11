//! Request handlers served on the control socket.
use super::adapter::{self, AdapterState, CloseReason};
use super::logbuf::{self, Level, Subscription};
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
use std::collections::BTreeSet;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt as _};

/// Upper bound for a `stop` request to wait for the main thread's teardown.
const STOP_WAIT: Duration = Duration::from_secs(30);

pub fn handle(shared: &Shared, req: &Request) -> Value {
    let deadline = Instant::now() + Duration::from_millis(req.timeout_ms);
    let (timeout_ms, args) = (req.timeout_ms, &req.args);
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
        "wait_log" => wait_log(shared, args, timeout_ms),
        "inspect_log" => inspect_log(shared, args, timeout_ms),
        "inspect_state" => adapter_call(
            shared,
            "Runtime.getState",
            Value::Null,
            timeout_ms,
            deadline,
            false,
        ),
        "inspect_tree" => tree_params(args)
            .and_then(|p| adapter_call(shared, "Scene.getTree", p, timeout_ms, deadline, true)),
        "inspect_node" => node_params(args)
            .and_then(|p| adapter_call(shared, "Scene.getNode", p, timeout_ms, deadline, true)),
        "inspect_metrics" => adapter_call(
            shared,
            "Renderer.getMetrics",
            Value::Null,
            timeout_ms,
            deadline,
            false,
        ),
        "inspect_frame" => inspect_frame(shared, args, timeout_ms, deadline),
        "dispatch" => dispatch_cmd(shared, args, timeout_ms, deadline),
        "wait_frames" => frames_params(args).and_then(|p| {
            adapter_call(
                shared,
                "Renderer.waitFrames",
                p,
                timeout_ms,
                deadline,
                false,
            )
        }),
        "resize" => resize(shared, &req.args, req.timeout_ms),
        "move" => move_cmd(shared, &req.args, timeout_ms, deadline),
        "click" => click(shared, &req.args, timeout_ms, deadline),
        "drag" => drag(shared, &req.args, deadline),
        "scroll" => scroll(shared, &req.args, timeout_ms, deadline),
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

/// The optional `masks` argument: an array of `{x, y, width, height}` objects; absent or null
/// means none.
fn parse_masks_arg(args: &Value) -> Result<Vec<Rect>, CliError> {
    match args.get("masks") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|m| crate::visual::diff::mask_from_json(m).map_err(CliError::usage))
            .collect(),
        Some(_) => Err(CliError::usage("invalid argument 'masks'")),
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

/// The directory of an explicit `--output` must exist.
fn check_output_parent(output: Option<&Path>) -> Result<(), CliError> {
    if let Some(parent) = output.and_then(Path::parent)
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(CliError::usage(format!(
            "the directory {} does not exist",
            parent.display()
        )));
    }
    Ok(())
}

/// The next default PNG path, `shots/NNNN.png` (shared by `screenshot` and `inspect frame`).
fn next_shot_path(shared: &Shared) -> Result<PathBuf, CliError> {
    std::fs::create_dir_all(&shared.paths.shots).map_err(|e| {
        CliError::internal(format!(
            "cannot create {}: {e}",
            shared.paths.shots.display()
        ))
    })?;
    let mut g = shared.lock();
    let n = g.shot_counter;
    g.shot_counter += 1;
    Ok(shared.paths.shots.join(format!("{n:04}.png")))
}

fn screenshot(shared: &Shared, args: &Value) -> Result<Value, CliError> {
    shared.require_running()?;
    let x = x_conn(shared)?;
    let window = parse_window_arg(args)?;
    let output = args
        .get("output")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from);
    check_output_parent(output.as_deref())?;
    let rect = region_for(shared, &x, window)?;
    let path = match output {
        Some(p) => p,
        None => next_shot_path(shared)?,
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

/// Number of the next raw frame file (`frames/<n>.rgba`). A process-wide counter is enough: a
/// supervisor serves one session, and the name only has to be unused.
static FRAME_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// The raw RGBA8 file of one `Renderer.captureFrame`; removed when dropped, whatever happened
/// (doc/phase5.md §6.3: removed on success and on every failure).
struct RawFrame {
    path: PathBuf,
    n: u64,
}

/// The numbers of the raw frame files whose request is in flight (or whose handler has not
/// finished). `sweep_frames` leaves these alone.
static FRAMES_IN_FLIGHT: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

fn frames_in_flight() -> MutexGuard<'static, BTreeSet<u64>> {
    FRAMES_IN_FLIGHT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl Drop for RawFrame {
    fn drop(&mut self) {
        // A file that was never written (or is already gone) is not an error.
        let _ = std::fs::remove_file(&self.path);
        frames_in_flight().remove(&self.n);
    }
}

/// Removes every `<dir>/<n>.rgba` (n a u64) whose number is not in `in_flight`: the raw file of
/// a capture that timed out is written by the adapter after its handler gave up. Other names are
/// left alone; a missing or unreadable directory does nothing.
fn sweep_frames(dir: &Path, in_flight: &BTreeSet<u64>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(n) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".rgba"))
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        if !in_flight.contains(&n) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The error of a frame that does not satisfy doc/phase5.md §6.3.
fn invalid_frame(reason: &str) -> CliError {
    CliError::new(
        ErrorCode::AdapterError,
        format!("the Debug Adapter returned an invalid frame: {reason}"),
    )
    .hint("see adapter.log in the session directory")
    .details(json!({"reason": "invalid_frame", "message": reason}))
}

/// Check a `Renderer.captureFrame` result and the file it names (`meta` is the file's
/// `symlink_metadata`, `None` when it cannot be read) as doc/phase5.md §6.3 says. Returns
/// `(width, height, frame)`; the error is the reason.
fn validate_frame(
    result: &Value,
    meta: Option<&std::fs::Metadata>,
) -> Result<(u32, u32, u64), String> {
    let int = |key: &str| {
        result
            .get(key)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("'{key}' is not a non-negative integer"))
    };
    let dimension = |key: &str| {
        let n = int(key)?;
        u32::try_from(n)
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| format!("'{key}' is {n}, not an integer from 1 to {}", u32::MAX))
    };
    let (width, height) = (dimension("width")?, dimension("height")?);
    let pixels = u64::from(width) * u64::from(height);
    if pixels > crate::visual::image::MAX_PIXELS {
        return Err(format!(
            "{width}x{height} pixels exceed the limit of {} pixels (2^26)",
            crate::visual::image::MAX_PIXELS
        ));
    }
    match result.get("format").and_then(Value::as_str) {
        Some("rgba8") => {}
        Some(other) => return Err(format!("the format '{other}' is not rgba8")),
        None => return Err("'format' is not a string".into()),
    }
    let frame = int("frame")?;
    let Some(meta) = meta else {
        return Err("the frame file does not exist or cannot be read".into());
    };
    if meta.file_type().is_symlink() {
        return Err("the frame file is a symbolic link".into());
    }
    if !meta.is_file() {
        return Err("the frame file is not a regular file".into());
    }
    let expected = pixels * 4;
    if meta.len() != expected {
        return Err(format!(
            "the frame file has {} bytes, not {expected} (width x height x 4)",
            meta.len()
        ));
    }
    Ok((width, height, frame))
}

/// Read the raw frame file without following a symbolic link, at most `expected + 1` bytes.
fn read_raw_frame(path: &Path, expected: u64) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| format!("the frame file cannot be read: {e}"))?;
    let mut bytes = Vec::with_capacity(usize::try_from(expected).unwrap_or(0));
    (&mut file)
        .take(expected + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the frame file cannot be read: {e}"))?;
    if bytes.len() as u64 != expected {
        return Err(format!(
            "the frame file changed while it was read ({} bytes, expected {expected})",
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// Make `frames/` (0700) if it is missing.
fn ensure_frames_dir(dir: &Path) -> Result<(), CliError> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(CliError::internal(format!(
            "cannot create {}: {e}",
            dir.display()
        ))),
    }
}

/// `inspect frame`: `Renderer.captureFrame` with a raw file in `frames/`, written as a PNG to
/// `--output` or `shots/NNNN.png` (doc/phase5.md §6.3, §7.1).
fn inspect_frame(
    shared: &Shared,
    args: &Value,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<Value, CliError> {
    shared.require_running()?;
    let output = args
        .get("output")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    check_output_parent(output.as_deref())?;
    let handle = shared
        .adapter
        .get()
        .ok_or_else(|| CliError::internal("the adapter is not running"))?;
    ensure_frames_dir(&shared.paths.frames)?;
    // Sweep the raw files of captures that timed out earlier. Race-free: a number is registered
    // before its request is sent, the adapter writes the file before it answers, and later
    // requests get larger numbers. The set stays locked, so no number is registered half-way.
    let raw = {
        let mut in_flight = frames_in_flight();
        sweep_frames(&shared.paths.frames, &in_flight);
        loop {
            let n = FRAME_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = shared.paths.frames.join(format!("{n}.rgba"));
            if std::fs::symlink_metadata(&path).is_err() {
                in_flight.insert(n);
                break RawFrame { path, n };
            }
        }
    };
    let result = handle
        .request("Renderer.captureFrame", json!({"path": raw.path}), deadline)
        .map_err(|f| adapter::failure_to_cli(f, shared, timeout_ms))?;
    let meta = std::fs::symlink_metadata(&raw.path).ok();
    let (width, height, frame) =
        validate_frame(&result, meta.as_ref()).map_err(|r| invalid_frame(&r))?;
    let rgba = read_raw_frame(&raw.path, u64::from(width) * u64::from(height) * 4)
        .map_err(|r| invalid_frame(&r))?;
    drop(raw);
    let path = match output {
        Some(p) => p,
        None => next_shot_path(shared)?,
    };
    capture::write_png(
        &path,
        &capture::Image {
            width,
            height,
            rgba,
        },
    )?;
    Ok(json!({
        "ok": true,
        "session": shared.lock().meta.name,
        "path": path,
        "width": width,
        "height": height,
        "frame": frame,
    }))
}

/// `dispatch`: `Input.dispatchEvent` with the (already normalized) events of the CLI.
fn dispatch_cmd(
    shared: &Shared,
    args: &Value,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<Value, CliError> {
    let events = args
        .get("events")
        .filter(|e| e.as_array().is_some_and(|a| !a.is_empty()))
        .ok_or_else(|| CliError::usage("missing or invalid argument 'events'"))?;
    let result = adapter_call(
        shared,
        "Input.dispatchEvent",
        json!({"events": events}),
        timeout_ms,
        deadline,
        false,
    )?;
    Ok(json!({
        "ok": true,
        "session": shared.lock().meta.name,
        "frame": result.get("frame").cloned().unwrap_or(Value::Null),
        "events": result.get("events").cloned().unwrap_or(Value::Null),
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
    let masks = parse_masks_arg(args)?;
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
        let h = capture::capture_hash(&x, rect, &masks)?;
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

// ---------------------------------------------------------------------------------------------
// Log entries (doc/phase5.md §6.4, §7): inspect_log and wait_log read the supervisor's buffer
// ---------------------------------------------------------------------------------------------

/// The `--level` argument (default `debug`).
fn level_arg(args: &Value) -> Result<Level, CliError> {
    match opt_string_arg(args, "level")? {
        None => Ok(Level::Debug),
        Some(s) => Level::parse(s).ok_or_else(|| {
            CliError::usage("argument 'level' must be one of debug, info, warn, error")
        }),
    }
}

/// The gate of `inspect log` and `wait log` (doc/phase5.md §7.3): the display, a failed
/// subscription, and a subscription that was ever sent (then the buffer is readable whatever
/// the state of the application and the adapter); otherwise the order of `inspect`: the
/// application, then the adapter state and the method list.
fn log_gate(shared: &Shared, timeout_ms: u64) -> Result<(), CliError> {
    {
        let g = shared.lock();
        if g.phase == Phase::DisplayLost {
            return Err(super::state::display_lost_error());
        }
        if let Subscription::Failed(error) = g.logbuf.subscription() {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Log.subscribe failed");
            return Err(CliError::new(
                ErrorCode::AdapterError,
                format!("the Debug Adapter returned an error: {message}"),
            )
            .details(error.clone()));
        }
        if g.logbuf.activated() {
            return Ok(());
        }
    }
    shared.require_running()?;
    adapter::check_request_allowed(&shared.lock().adapter, "Log.subscribe")
        .map_err(|f| adapter::failure_to_cli(f, shared, timeout_ms))
}

fn inspect_log(shared: &Shared, args: &Value, timeout_ms: u64) -> Result<Value, CliError> {
    let since = opt_int_arg(args, "since", 0, u64::MAX)?.unwrap_or(0);
    let level = level_arg(args)?;
    let tail = opt_int_arg(args, "tail", 1, 10_000)?.unwrap_or(50);
    log_gate(shared, timeout_ms)?;
    let (query, subscribed, session) = {
        let g = shared.lock();
        let subscribed = matches!(
            g.logbuf.subscription(),
            Subscription::Active | Subscription::Requested
        ) && g.adapter.state == AdapterState::Connected;
        (
            g.logbuf.query(since, level, tail as usize),
            subscribed,
            g.meta.name.clone(),
        )
    };
    let entries: Vec<Value> = query.entries.iter().map(logbuf::Entry::to_json).collect();
    Ok(json!({
        "ok": true,
        "session": session,
        "entries": entries,
        "last_seq": query.last_seq,
        "missed": query.missed,
        "truncated": query.truncated,
        "subscribed": subscribed,
    }))
}

/// `wait log`: the oldest entry after `since`, at or above `level`, that matches `match`;
/// entries already buffered count. The matching runs on copies, outside the main lock, and
/// only on the entries that arrived since the previous look. The buffered entries are looked at
/// before any failure is reported.
fn wait_log(shared: &Shared, args: &Value, timeout_ms: u64) -> Result<Value, CliError> {
    let since = opt_int_arg(args, "since", 0, u64::MAX)?.unwrap_or(0);
    let level = level_arg(args)?;
    let re = opt_string_arg(args, "match")?
        .map(regex::Regex::new)
        .transpose()
        .map_err(|e| CliError::usage(format!("invalid --match regex: {e}")))?;
    log_gate(shared, timeout_ms)?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut scanned = since;
    let mut first = true;
    loop {
        let (batch, last_seq, phase, adapter, session) = {
            let g = shared.lock();
            (
                g.logbuf.entries_after(scanned, level),
                g.logbuf.last_seq(),
                g.phase,
                (g.adapter.state, g.adapter.reason),
                g.meta.name.clone(),
            )
        };
        let hit = logbuf::find_match(&batch, |m| re.as_ref().is_none_or(|r| r.is_match(m)));
        if let Some(entry) = hit {
            return Ok(json!({
                "ok": true,
                "session": session,
                "entry": entry.to_json(),
                "last_seq": last_seq,
            }));
        }
        scanned = scanned.max(last_seq);
        match phase {
            Phase::Exited { exit_code, signal } => {
                if first {
                    // It was gone before the call: the usual error of a command that needs it.
                    shared.require_running()?;
                }
                return Err(shared.app_exit_error(
                    "the application exited while waiting for a log entry",
                    exit_code,
                    signal,
                ));
            }
            Phase::DisplayLost => return Err(super::state::display_lost_error()),
            Phase::Starting | Phase::Running => {}
        }
        first = false;
        if adapter.0 != AdapterState::Connected {
            // The connection ends before the main loop notices that the application exited.
            return Err(match shared.wait_app_gone(adapter::APP_GONE_GRACE) {
                Phase::Exited { exit_code, signal } => shared.app_exit_error(
                    "the application exited while waiting for a log entry",
                    exit_code,
                    signal,
                ),
                Phase::DisplayLost => super::state::display_lost_error(),
                Phase::Starting | Phase::Running => {
                    adapter::not_connected_error(adapter.0, adapter.1)
                }
            });
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(CliError::new(
                ErrorCode::Timeout,
                format!("no matching log entry within {timeout_ms} ms"),
            )
            .hint("increase --timeout, or look at what the application logged with: scryport inspect log")
            .details(json!({"timeout_ms": timeout_ms})));
        }
        drop(shared.wait_for(shared.lock(), deadline - now, |i| {
            i.logbuf.last_seq() > scanned
                || !matches!(i.phase, Phase::Starting | Phase::Running)
                || i.adapter.state != AdapterState::Connected
        }));
    }
}

// ---------------------------------------------------------------------------------------------
// Debug Adapter requests (phase2 §7): inspect_* and wait_frames
// ---------------------------------------------------------------------------------------------

/// Optional string `key` of `args` (absent and null are both `None`).
fn opt_string_arg<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, CliError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(CliError::usage(format!("invalid argument '{key}'"))),
    }
}

/// Optional integer `key` of `args` within `min..=max`.
fn opt_int_arg(args: &Value, key: &str, min: u64, max: u64) -> Result<Option<u64>, CliError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) if (min..=max).contains(&n) => Ok(Some(n)),
            _ => Err(CliError::usage(format!(
                "argument '{key}' must be an integer from {min} to {max}"
            ))),
        },
    }
}

/// `Scene.getTree` params: only the filters that were given.
fn tree_params(args: &Value) -> Result<Value, CliError> {
    let mut p = serde_json::Map::new();
    for key in ["root", "type", "label"] {
        if let Some(s) = opt_string_arg(args, key)? {
            p.insert(key.into(), json!(s));
        }
    }
    for key in ["depth", "limit"] {
        if let Some(n) = opt_int_arg(args, key, 1, u64::from(u32::MAX))? {
            p.insert(key.into(), json!(n));
        }
    }
    Ok(Value::Object(p))
}

fn node_params(args: &Value) -> Result<Value, CliError> {
    let id = opt_string_arg(args, "id")?
        .ok_or_else(|| CliError::usage("missing or invalid argument 'id'"))?;
    Ok(json!({"id": id}))
}

fn frames_params(args: &Value) -> Result<Value, CliError> {
    let count = opt_int_arg(args, "count", 1, 600)?
        .ok_or_else(|| CliError::usage("missing or invalid argument 'count'"))?;
    Ok(json!({"count": count}))
}

/// `value + delta` for a JSON number; `None` when `value` is not one.
fn shifted(value: Option<&Value>, delta: i32) -> Option<Value> {
    let v = value?;
    match v.as_i64().and_then(|n| n.checked_add(i64::from(delta))) {
        Some(n) => Some(json!(n)),
        None => v.as_f64().map(|f| json!(f + f64::from(delta))),
    }
}

/// `bounds` moved to screen coordinates; `null` without a main window or for a malformed rectangle.
fn screen_rect(bounds: &Value, origin: Option<(i32, i32)>) -> Value {
    let (Some((ox, oy)), Some(rect)) = (origin, bounds.as_object()) else {
        return Value::Null;
    };
    let (Some(x), Some(y)) = (shifted(rect.get("x"), ox), shifted(rect.get("y"), oy)) else {
        return Value::Null;
    };
    let mut out = rect.clone();
    out.insert("x".into(), x);
    out.insert("y".into(), y);
    Value::Object(out)
}

/// Give every node of a `Scene.getTree` / `Scene.getNode` result that has `bounds` a
/// `screen_bounds` (phase2 §7.1): the same rectangle shifted by the main window's position.
fn add_screen_bounds(result: &mut serde_json::Map<String, Value>, origin: Option<(i32, i32)>) {
    if let Some(list) = result.get_mut("nodes").and_then(Value::as_array_mut) {
        list.iter_mut()
            .for_each(|n| add_node_screen_bounds(n, origin));
    }
    if let Some(node) = result.get_mut("node") {
        add_node_screen_bounds(node, origin);
    }
}

fn add_node_screen_bounds(node: &mut Value, origin: Option<(i32, i32)>) {
    let Some(node) = node.as_object_mut() else {
        return;
    };
    let screen = node
        .get("bounds")
        .filter(|b| !b.is_null())
        .map(|b| screen_rect(b, origin));
    if let Some(s) = screen {
        node.insert("screen_bounds".into(), s);
    }
}

/// Send `method` to the Debug Adapter and answer with its result object after `ok`.
///
/// Checks run in the order of phase2 §7.3: the session (the caller), the application state,
/// the adapter state and the method list (inside `request`). The request then runs until
/// `deadline`; on expiry it is abandoned and a late response is dropped.
fn adapter_call(
    shared: &Shared,
    method: &str,
    params: Value,
    timeout_ms: u64,
    deadline: Instant,
    screen_bounds: bool,
) -> Result<Value, CliError> {
    shared.require_running()?;
    let handle = shared
        .adapter
        .get()
        .ok_or_else(|| CliError::internal("the adapter is not running"))?;
    let result = handle
        .request(method, params, deadline)
        .map_err(|f| adapter::failure_to_cli(f, shared, timeout_ms))?;
    let Value::Object(mut result) = result else {
        return Err(CliError::new(
            ErrorCode::AdapterError,
            format!("the Debug Adapter returned a result for {method} that is not an object"),
        )
        .details(json!({"reason": "invalid_result", "method": method})));
    };
    if screen_bounds {
        let origin = windows::main(shared).map(|w| (w.x, w.y));
        add_screen_bounds(&mut result, origin);
    }
    // `ok` comes first; an `ok` of the adapter's own must not override it.
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), Value::Bool(true));
    out.extend(result.into_iter().filter(|(k, _)| k != "ok"));
    Ok(Value::Object(out))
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

/// The screen point and the `node` output of an input aimed at a scene node (doc/phase5.md
/// §5.2 steps 3-7), from the `Scene.getNode` result `{frame, node}` and the main window's origin.
///
/// The point is `(floor(sx + w / 2), floor(sy + h / 2))` of the node's `screen_bounds`, computed
/// in floating point, so fractional bounds work and integer bounds give the integer-division
/// centre. A centre outside the `i32` range is saturated: it is then off the screen, and
/// `resolve_point` reports it as `out_of_bounds` like any other off-screen centre.
fn node_target(
    id: &str,
    result: &Value,
    origin: Option<(i32, i32)>,
) -> Result<(i32, i32, Value), CliError> {
    let frame = result.get("frame").cloned().unwrap_or(Value::Null);
    let invalid = |reason: &str, bounds: Option<&Value>| {
        let mut d = json!({"node": id, "frame": frame, "reason": reason});
        if let Some(b) = bounds {
            d["bounds"] = b.clone();
        }
        d
    };
    let Some(node) = result.get("node").and_then(Value::as_object) else {
        return Err(CliError::new(
            ErrorCode::AdapterError,
            "the Debug Adapter returned a result for Scene.getNode without a node",
        )
        .details(invalid("invalid_result", None)));
    };
    if node.get("visible") == Some(&Value::Bool(false)) {
        return Err(CliError::new(
            ErrorCode::OutOfBounds,
            format!("node '{id}' is not visible"),
        )
        .hint("make the node visible (for example scroll it into view), then try again")
        .details(invalid("not_visible", None)));
    }
    let Some(bounds) = node.get("bounds").filter(|b| !b.is_null()) else {
        return Err(CliError::new(
            ErrorCode::OutOfBounds,
            format!("node '{id}' has no bounds"),
        )
        .hint("the application did not report a position for this node; pick another node, or click at coordinates")
        .details(invalid("no_bounds", None)));
    };
    let number = |key: &str| {
        bounds
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
    };
    let (Some(x), Some(y), Some(w), Some(h)) =
        (number("x"), number("y"), number("width"), number("height"))
    else {
        return Err(CliError::new(
            ErrorCode::AdapterError,
            format!("the bounds of node '{id}' are not numbers"),
        )
        .hint("see the node with: scryport inspect node ID")
        .details(invalid("invalid_result", Some(bounds))));
    };
    if w <= 0.0 || h <= 0.0 {
        return Err(CliError::new(
            ErrorCode::OutOfBounds,
            format!("node '{id}' has empty bounds"),
        )
        .hint("the node has no area to input at; pick another node")
        .details(invalid("empty_bounds", Some(bounds))));
    }
    let Some((ox, oy)) = origin else {
        return Err(
            CliError::new(ErrorCode::WindowNotFound, "there is no main window")
                .hint("list windows with: scryport windows")
                .details(json!({"node": id, "frame": frame})),
        );
    };
    let cx = (x + f64::from(ox) + w / 2.0).floor();
    let cy = (y + f64::from(oy) + h / 2.0).floor();
    let screen = screen_rect(bounds, origin);
    // `as` saturates, which is what is wanted here.
    Ok((
        cx as i32,
        cy as i32,
        json!({"id": id, "frame": frame, "screen_bounds": screen}),
    ))
}

/// Add `node` to the details of an error (an object, or none yet).
fn with_node(mut e: CliError, id: &str) -> CliError {
    match &mut e.details {
        Some(Value::Object(d)) => {
            d.insert("node".into(), json!(id));
        }
        other => *other = Some(json!({"node": id})),
    }
    e
}

/// Look the node `id` up with `Scene.getNode` and answer its centre as a checked screen point
/// and the `node` output. The gates and the request are those of `inspect node` (phase2 §7.3);
/// nothing is sent to the X server.
fn resolve_node(
    shared: &Shared,
    x: &X,
    id: &str,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<((i32, i32), Value), CliError> {
    shared.require_running()?;
    let handle = shared
        .adapter
        .get()
        .ok_or_else(|| CliError::internal("the adapter is not running"))?;
    let result = handle
        .request("Scene.getNode", json!({"id": id}), deadline)
        .map_err(|f| {
            let e = adapter::failure_to_cli(f, shared, timeout_ms);
            if e.code == ErrorCode::NodeNotFound {
                with_node(e, id)
            } else {
                e
            }
        })?;
    let origin = windows::main(shared).map(|w| (w.x, w.y));
    let (cx, cy, node) = node_target(id, &result, origin)?;
    let point = resolve_point(shared, x, None, cx, cy).map_err(|e| with_node(e, id))?;
    Ok((point, node))
}

/// The `node` argument; the arguments in `excluded` must not come with it.
fn node_arg<'a>(args: &'a Value, excluded: &[&str]) -> Result<Option<&'a str>, CliError> {
    let Some(id) = opt_string_arg(args, "node")? else {
        return Ok(None);
    };
    if let Some(k) = excluded
        .iter()
        .find(|k| args.get(**k).is_some_and(|v| !v.is_null()))
    {
        return Err(CliError::usage(format!(
            "argument 'node' cannot be combined with '{k}'"
        )));
    }
    Ok(Some(id))
}

/// Append `node` to a success object, after the existing keys.
fn with_node_output(mut out: Value, node: Option<Value>) -> Value {
    if let (Some(n), Some(o)) = (node, out.as_object_mut()) {
        o.insert("node".into(), n);
    }
    out
}

fn move_cmd(
    shared: &Shared,
    args: &Value,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let (px, py, node) = match node_arg(args, &["x", "y", "window"])? {
        Some(id) => {
            let ((px, py), node) = resolve_node(shared, &x, id, timeout_ms, deadline)?;
            (px, py, Some(node))
        }
        None => {
            let window = parse_window_arg(args)?;
            let (px, py) =
                resolve_point(shared, &x, window, arg_i32(args, "x")?, arg_i32(args, "y")?)?;
            (px, py, None)
        }
    };
    let _l = lock_input(shared, deadline)?;
    input::motion(&x, px, py)?;
    input::sync(&x);
    Ok(with_node_output(
        json!({"ok": true, "session": shared.lock().meta.name, "position": pos_json(px, py)}),
        node,
    ))
}

fn click(
    shared: &Shared,
    args: &Value,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let (px, py, node) = match node_arg(args, &["x", "y", "window"])? {
        Some(id) => {
            let ((px, py), node) = resolve_node(shared, &x, id, timeout_ms, deadline)?;
            (px, py, Some(node))
        }
        None => {
            let window = parse_window_arg(args)?;
            let (px, py) =
                resolve_point(shared, &x, window, arg_i32(args, "x")?, arg_i32(args, "y")?)?;
            (px, py, None)
        }
    };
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
    Ok(with_node_output(
        json!({
            "ok": true,
            "session": shared.lock().meta.name,
            "position": pos_json(px, py),
            "button": args.get("button").and_then(Value::as_str).unwrap_or("left"),
            "count": count,
        }),
        node,
    ))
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

fn scroll(
    shared: &Shared,
    args: &Value,
    timeout_ms: u64,
    deadline: Instant,
) -> Result<Value, CliError> {
    shared.require_running()?;
    let (x, _) = input_ctx(shared)?;
    let target = node_arg(args, &["at", "window"])?;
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
    let mut node = None;
    let at = match (target, args.get("at")) {
        (Some(id), _) => {
            let (point, n) = resolve_node(shared, &x, id, timeout_ms, deadline)?;
            node = Some(n);
            Some(point)
        }
        (None, None | Some(Value::Null)) => None,
        (None, Some(p)) => Some(resolve_point(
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
    Ok(with_node_output(
        json!({
            "ok": true,
            "session": shared.lock().meta.name,
            "direction": direction,
            "count": count,
            "position": at.map(|(px, py)| pos_json(px, py)),
        }),
        node,
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn object(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn tree_params_keep_only_given_filters() {
        assert_eq!(tree_params(&json!({})).unwrap(), json!({}));
        assert_eq!(
            tree_params(
                &json!({"root": "r", "depth": 2, "limit": 200, "type": "t", "label": null})
            )
            .unwrap(),
            json!({"root": "r", "depth": 2, "limit": 200, "type": "t"})
        );
        for bad in [
            json!({"depth": 0}),
            json!({"limit": -1}),
            json!({"limit": "5"}),
            json!({"root": 1}),
        ] {
            assert_eq!(
                tree_params(&bad).unwrap_err().code,
                ErrorCode::Usage,
                "{bad}"
            );
        }
    }

    #[test]
    fn node_and_frames_params() {
        assert_eq!(
            node_params(&json!({"id": "n"})).unwrap(),
            json!({"id": "n"})
        );
        assert!(node_params(&json!({})).is_err());
        assert!(node_params(&json!({"id": 3})).is_err());
        assert_eq!(
            frames_params(&json!({"count": 600})).unwrap(),
            json!({"count": 600})
        );
        for bad in [json!({}), json!({"count": 0}), json!({"count": 601})] {
            assert_eq!(
                frames_params(&bad).unwrap_err().code,
                ErrorCode::Usage,
                "{bad}"
            );
        }
    }

    #[test]
    fn screen_bounds_shift_by_the_window_origin() {
        let mut r = object(json!({"frame": 1, "truncated": false, "nodes": [
            {"id": "a", "bounds": {"x": 4, "y": -2, "width": 9, "height": 9}},
            {"id": "b"},
            {"id": "c", "bounds": null},
            {"id": "d", "bounds": {"x": 0.5, "y": 1, "width": 2, "height": 3}},
            {"id": "e", "bounds": {"x": "1", "y": 1}},
        ]}));
        add_screen_bounds(&mut r, Some((100, 60)));
        let nodes = r["nodes"].as_array().unwrap();
        assert_eq!(
            nodes[0]["screen_bounds"],
            json!({"x": 104, "y": 58, "width": 9, "height": 9})
        );
        assert_eq!(
            nodes[0]["bounds"],
            json!({"x": 4, "y": -2, "width": 9, "height": 9})
        );
        assert!(nodes[1].get("screen_bounds").is_none());
        assert!(nodes[2].get("screen_bounds").is_none());
        assert_eq!(
            nodes[3]["screen_bounds"],
            json!({"x": 100.5, "y": 61, "width": 2, "height": 3})
        );
        assert_eq!(nodes[4]["screen_bounds"], Value::Null);
    }

    #[test]
    fn screen_bounds_of_a_single_node_and_without_a_window() {
        let mut r = object(
            json!({"frame": 1, "node": {"id": "a", "bounds": {"x": 1, "y": 2, "width": 3, "height": 4}}}),
        );
        add_screen_bounds(&mut r, None);
        assert_eq!(r["node"]["screen_bounds"], Value::Null);
        add_screen_bounds(&mut r, Some((10, 20)));
        assert_eq!(
            r["node"]["screen_bounds"],
            json!({"x": 11, "y": 22, "width": 3, "height": 4})
        );
        // Results without nodes are untouched.
        let mut state = object(json!({"frame": 1, "state": {"bounds": {"x": 1, "y": 1}}}));
        let before = state.clone();
        add_screen_bounds(&mut state, Some((10, 20)));
        assert_eq!(state, before);
    }

    fn node_result(node: Value) -> Value {
        json!({"frame": 812, "node": node})
    }

    fn bounds(x: Value, y: Value, w: Value, h: Value) -> Value {
        json!({"id": "n", "visible": true, "bounds": {"x": x, "y": y, "width": w, "height": h}})
    }

    fn target_error(node: Value, origin: Option<(i32, i32)>) -> CliError {
        node_target("n", &node_result(node), origin).unwrap_err()
    }

    #[test]
    fn node_target_is_the_floor_of_the_screen_bounds_centre() {
        // Integer bounds plus the window origin: the integer-division centre.
        let (x, y, node) = node_target(
            "n",
            &node_result(bounds(json!(10), json!(20), json!(21), json!(9))),
            Some((100, 60)),
        )
        .unwrap();
        assert_eq!((x, y), (110 + 10, 80 + 4));
        assert_eq!(
            node,
            json!({"id": "n", "frame": 812,
                   "screen_bounds": {"x": 110, "y": 80, "width": 21, "height": 9}})
        );
        // Fractional bounds: floor(10.5 + 10.5) = 21, floor(20.25 + 4.75) = 25.
        let (x, y, node) = node_target(
            "n",
            &node_result(bounds(json!(10.5), json!(20.25), json!(21), json!(9.5))),
            Some((0, 0)),
        )
        .unwrap();
        assert_eq!((x, y), (21, 25));
        assert_eq!(node["screen_bounds"]["x"], json!(10.5));
        // A node that is visible by omission, and a negative origin.
        let (x, y, _) = node_target(
            "n",
            &node_result(json!({"id": "n", "bounds": {"x": 0, "y": 0, "width": 4, "height": 4}})),
            Some((-10, -20)),
        )
        .unwrap();
        assert_eq!((x, y), (-8, -18));
    }

    #[test]
    fn node_target_failures_have_the_codes_and_details_of_the_spec() {
        let e = target_error(
            json!({"id": "n", "visible": false, "bounds": {"x": 0, "y": 0, "width": 4, "height": 4}}),
            Some((0, 0)),
        );
        assert_eq!(e.code, ErrorCode::OutOfBounds);
        assert_eq!(
            e.details,
            Some(json!({"node": "n", "frame": 812, "reason": "not_visible"}))
        );
        for node in [json!({"id": "n"}), json!({"id": "n", "bounds": null})] {
            let e = target_error(node, Some((0, 0)));
            assert_eq!(e.code, ErrorCode::OutOfBounds);
            assert_eq!(
                e.details,
                Some(json!({"node": "n", "frame": 812, "reason": "no_bounds"}))
            );
        }
        for (w, h) in [(0, 10), (10, 0), (-1, 10), (10, -5)] {
            let e = target_error(bounds(json!(1), json!(2), json!(w), json!(h)), Some((0, 0)));
            assert_eq!(e.code, ErrorCode::OutOfBounds, "{w}x{h}");
            let d = e.details.unwrap();
            assert_eq!(d["reason"], "empty_bounds");
            assert_eq!(
                d["bounds"],
                json!({"x": 1, "y": 2, "width": w, "height": h})
            );
            assert_eq!(
                (d["node"].as_str(), d["frame"].as_i64()),
                (Some("n"), Some(812))
            );
        }
        // Not numbers: a string, a null, a missing member.
        for node in [
            bounds(json!("a"), json!(0), json!(10), json!(10)),
            bounds(json!(0), json!(null), json!(10), json!(10)),
            json!({"id": "n", "bounds": {"x": 0, "y": 0, "width": 4}}),
            json!({"id": "n", "bounds": [1, 2, 3, 4]}),
        ] {
            let e = target_error(node, Some((0, 0)));
            assert_eq!(e.code, ErrorCode::AdapterError);
            let d = e.details.unwrap();
            assert_eq!(d["reason"], "invalid_result");
            assert!(d.get("bounds").is_some());
        }
        // The values are checked before the window: a bad value is reported even without one.
        let e = target_error(bounds(json!("a"), json!(0), json!(10), json!(10)), None);
        assert_eq!(e.code, ErrorCode::AdapterError);
        // No main window.
        let e = target_error(bounds(json!(0), json!(0), json!(10), json!(10)), None);
        assert_eq!(e.code, ErrorCode::WindowNotFound);
        assert_eq!(e.message, "there is no main window");
        assert_eq!(e.details, Some(json!({"node": "n", "frame": 812})));
        // A result without a node object is an invalid result.
        let e = node_target("n", &json!({"frame": 1}), Some((0, 0))).unwrap_err();
        assert_eq!(e.code, ErrorCode::AdapterError);
    }

    #[test]
    fn node_target_saturates_a_centre_outside_the_i32_range() {
        // The point is then off the screen, which `resolve_point` reports as out_of_bounds.
        let (x, y, _) = node_target(
            "n",
            &node_result(bounds(json!(1e15), json!(-1e15), json!(10), json!(10))),
            Some((0, 0)),
        )
        .unwrap();
        assert_eq!((x, y), (i32::MAX, i32::MIN));
        // An i64 near its limit does not overflow the screen-bounds shift.
        let (x, _, node) = node_target(
            "n",
            &node_result(bounds(json!(i64::MAX), json!(0), json!(10), json!(10))),
            Some((100, 0)),
        )
        .unwrap();
        assert_eq!(x, i32::MAX);
        assert!(node["screen_bounds"]["x"].is_number());
    }

    #[test]
    fn with_node_adds_to_existing_or_missing_details() {
        let e = with_node(CliError::usage("x"), "a");
        assert_eq!(e.details, Some(json!({"node": "a"})));
        let e = with_node(
            CliError::new(ErrorCode::NodeNotFound, "m")
                .details(json!({"code": -32001, "message": "m"})),
            "a",
        );
        assert_eq!(
            e.details,
            Some(json!({"code": -32001, "message": "m", "node": "a"}))
        );
    }

    #[test]
    fn node_arg_excludes_coordinates() {
        assert_eq!(node_arg(&json!({"x": 1}), &["x"]).unwrap(), None);
        assert_eq!(
            node_arg(&json!({"node": "a", "x": null}), &["x"]).unwrap(),
            Some("a")
        );
        assert_eq!(
            node_arg(&json!({"node": "a", "x": 1}), &["x"])
                .unwrap_err()
                .code,
            ErrorCode::Usage
        );
        assert_eq!(
            node_arg(&json!({"node": 3}), &["x"]).unwrap_err().code,
            ErrorCode::Usage
        );
    }

    // ---- Renderer.captureFrame ---------------------------------------------------------------

    fn frame_result(w: u64, h: u64) -> Value {
        json!({"frame": 7, "width": w, "height": h, "format": "rgba8"})
    }

    /// A frame file of `len` bytes in a fresh directory, and its `symlink_metadata`.
    fn frame_file(len: usize) -> (tempfile::TempDir, std::path::PathBuf, std::fs::Metadata) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1.rgba");
        std::fs::write(&path, vec![0u8; len]).unwrap();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        (dir, path, meta)
    }

    #[test]
    fn a_good_frame_is_accepted() {
        let (_d, _p, meta) = frame_file(3 * 2 * 4);
        assert_eq!(
            validate_frame(&frame_result(3, 2), Some(&meta)),
            Ok((3, 2, 7))
        );
    }

    #[test]
    fn frame_dimensions_must_be_positive_integers_within_the_pixel_limit() {
        let (_d, _p, meta) = frame_file(8);
        for (w, h) in [(0, 2), (2, 0)] {
            let e = validate_frame(&frame_result(w, h), Some(&meta)).unwrap_err();
            assert!(e.contains("not an integer from 1"), "{e}");
        }
        let mut r = frame_result(2, 1);
        r["width"] = json!(1.5);
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'width'")
        );
        r["width"] = json!("2");
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'width'")
        );
        r["width"] = json!(-2);
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'width'")
        );
        r["width"] = json!(u64::from(u32::MAX) + 1);
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'width'")
        );
        // over the pixel limit, whatever the file says
        let side = 1u64 << 13;
        let e = validate_frame(&frame_result(side, side + 1), Some(&meta)).unwrap_err();
        assert!(e.contains("exceed the limit"), "{e}");
        // exactly the limit passes the result check (the file size is then what fails)
        let e = validate_frame(&frame_result(side, side), Some(&meta)).unwrap_err();
        assert!(e.contains("bytes"), "{e}");
    }

    #[test]
    fn the_format_and_the_frame_number_are_checked() {
        let (_d, _p, meta) = frame_file(8);
        let mut r = frame_result(2, 1);
        r["format"] = json!("bgra8");
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("not rgba8")
        );
        r.as_object_mut().unwrap().remove("format");
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'format'")
        );
        let mut r = frame_result(2, 1);
        r["frame"] = json!(-1);
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'frame'")
        );
        r.as_object_mut().unwrap().remove("frame");
        assert!(
            validate_frame(&r, Some(&meta))
                .unwrap_err()
                .contains("'frame'")
        );
        assert!(validate_frame(&json!([]), Some(&meta)).is_err());
    }

    #[test]
    fn the_frame_file_must_be_a_regular_file_of_the_exact_size() {
        let (_d, _p, short) = frame_file(7);
        let e = validate_frame(&frame_result(2, 1), Some(&short)).unwrap_err();
        assert!(e.contains("7 bytes, not 8"), "{e}");
        let (_d, _p, long) = frame_file(9);
        assert!(validate_frame(&frame_result(2, 1), Some(&long)).is_err());
        assert!(
            validate_frame(&frame_result(2, 1), None)
                .unwrap_err()
                .contains("does not exist")
        );
        let dir = tempfile::tempdir().unwrap();
        let meta = std::fs::symlink_metadata(dir.path()).unwrap();
        assert!(
            validate_frame(&frame_result(2, 1), Some(&meta))
                .unwrap_err()
                .contains("not a regular file")
        );
    }

    #[test]
    fn a_symbolic_link_is_not_a_frame() {
        let (dir, path, _) = frame_file(8);
        let link = dir.path().join("link.rgba");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let meta = std::fs::symlink_metadata(&link).unwrap();
        let e = validate_frame(&frame_result(2, 1), Some(&meta)).unwrap_err();
        assert!(e.contains("symbolic link"), "{e}");
        // and reading never follows one either
        assert!(read_raw_frame(&link, 8).is_err());
        assert_eq!(read_raw_frame(&path, 8).unwrap().len(), 8);
        assert!(read_raw_frame(&path, 7).is_err(), "longer than expected");
        assert!(read_raw_frame(&path, 9).is_err(), "shorter than expected");
    }

    #[test]
    fn the_raw_frame_is_removed_when_dropped() {
        let (_d, path, _) = frame_file(4);
        drop(RawFrame {
            path: path.clone(),
            n: 0,
        });
        assert!(!path.exists());
        // a file that was never written is not an error
        drop(RawFrame { path, n: 0 });
    }

    #[test]
    fn sweeping_removes_only_frames_that_are_not_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["1.rgba", "2.rgba", "3.rgba", "x.rgba", "3.png", "notes"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        sweep_frames(dir.path(), &BTreeSet::from([2]));
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["2.rgba", "3.png", "notes", "x.rgba"]);
        // a missing directory is not an error
        sweep_frames(&dir.path().join("missing"), &BTreeSet::new());
    }

    fn failed_subscription_shared(root: &Path) -> Arc<Shared> {
        use crate::session::dir::SessionPaths;
        use crate::session::meta::SessionMeta;
        let paths = SessionPaths::new(root, "t");
        std::fs::create_dir_all(&paths.dir).unwrap();
        let meta = SessionMeta {
            name: "t".into(),
            protocol: 1,
            supervisor_pid: 1,
            supervisor_start_ticks: 0,
            started_at_ms: 0,
            state: SessionState::Running,
            display: None,
            width: 1,
            height: 1,
            command: vec![],
            cwd: PathBuf::from("/"),
            app_pid: None,
            app_start_ticks: None,
            xvfb_pid: None,
            xvfb_start_ticks: None,
            idle_timeout_s: 0,
        };
        let shared = Shared::new(paths, meta);
        shared.log_subscription_requested();
        shared.log_subscription_failed(
            json!({"code": -32601, "message": "no logs here", "data": {"a": 1}}),
        );
        shared
    }

    #[test]
    fn a_failed_subscription_is_an_adapter_error_even_with_an_active_buffer() {
        let root = tempfile::tempdir().unwrap();
        let shared = failed_subscription_shared(root.path());
        let want = json!({"code": -32601, "message": "no logs here", "data": {"a": 1}});
        let errors = [
            inspect_log(&shared, &json!({}), 1000).unwrap_err(),
            wait_log(&shared, &json!({"match": "x"}), 1000).unwrap_err(),
        ];
        for e in errors {
            assert_eq!(e.code, ErrorCode::AdapterError);
            assert_eq!(e.code.exit_code(), 1);
            assert!(e.message.contains("no logs here"), "{}", e.message);
            assert_eq!(e.details, Some(want.clone()));
        }
        shared.log_subscription_reset();
        let v = inspect_log(&shared, &json!({}), 1000).unwrap();
        assert_eq!(v["subscribed"], json!(false));
        assert_eq!(v["entries"], json!([]));
    }

    #[test]
    fn an_invalid_frame_is_an_adapter_error_with_a_reason() {
        let e = invalid_frame("why");
        assert_eq!(e.code, ErrorCode::AdapterError);
        assert_eq!(
            e.details,
            Some(json!({"reason": "invalid_frame", "message": "why"}))
        );
        assert!(e.message.contains("invalid frame: why"));
    }
}
