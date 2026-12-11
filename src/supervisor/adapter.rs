//! The Debug Adapter connection (doc/phase2.md §4–§7, doc/debug-protocol.md).
//!
//! The supervisor listens on `debug.sock`; the application's adapter connects as a client and
//! the supervisor sends the JSON-RPC requests. One dedicated thread owns the listener and the
//! (single) connection, multiplexed with `poll(2)`. CLI handler threads never touch the
//! adapter socket: they hand a request to this thread through a channel plus a wake socket and
//! wait for the reply with a deadline.
//!
//! Adapter traffic is not CLI traffic: nothing here resets the idle timer.
use super::logbuf;
use super::state::{Phase, Shared};
use crate::cli::error::{CliError, ErrorCode};
use crate::session::dir::{SessionPaths, current_uid};
use crate::session::meta::now_ms;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

/// The Debug Protocol version this supervisor speaks (not the CLI-supervisor protocol).
pub const DEBUG_PROTOCOL: u32 = 1;
/// Longest accepted message line, not counting the line feed (doc/debug-protocol.md §2).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// `adapter.log` keeps at most this many bytes of each message.
pub const LOG_MSG_BYTES: usize = 4096;
/// `adapter.log` stops growing here.
pub const LOG_CAP_BYTES: u64 = 16 * 1024 * 1024;
/// How long a disconnect waits for the main loop to notice that the application exited.
///
/// The main loop needs up to one `MAIN_TICK` to see the exit, then `CAPTURE_JOIN_BOUND` to join
/// the output captures before it sets `Phase::Exited`, so the grace covers both plus a margin
/// (500 ms in all). A shorter grace turns `app_exited` into `adapter_not_connected` when a
/// grandchild holds the application's stdout open. The worst case, a disconnect at the request
/// deadline, still answers inside the CLI's read timeout of `timeout_ms + 1000`.
pub const APP_GONE_GRACE: Duration = super::MAIN_TICK
    .saturating_add(super::CAPTURE_JOIN_BOUND)
    .saturating_add(Duration::from_millis(150));

const GET_INFO: &str = "Application.getInfo";
const LOG_SUBSCRIBE: &str = "Log.subscribe";
const LOG_ENTRY_ADDED: &str = "Log.entryAdded";
/// Bytes read from the socket per `read` call.
const READ_CHUNK: usize = 64 * 1024;
/// Bytes read per loop turn at most, so a flooding peer cannot starve the command channel.
const READ_BUDGET: usize = 4 * 1024 * 1024;
/// Room kept in the log for the final "limit reached" line.
const LOG_NOTE_RESERVE: u64 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterState {
    Waiting,
    Connected,
    Closed,
}

impl AdapterState {
    pub fn as_str(self) -> &'static str {
        match self {
            AdapterState::Waiting => "waiting",
            AdapterState::Connected => "connected",
            AdapterState::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Disconnected,
    ProtocolError,
    VersionMismatch,
}

impl CloseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            CloseReason::Disconnected => "disconnected",
            CloseReason::ProtocolError => "protocol_error",
            CloseReason::VersionMismatch => "version_mismatch",
        }
    }
}

/// What the adapter reported in its handshake.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AdapterInfo {
    /// The adapter's `protocol` value (also kept for a version mismatch).
    pub protocol: i64,
    pub name: Option<String>,
    pub version: Option<String>,
    pub app_name: Option<String>,
    pub app_version: Option<String>,
    pub methods: Option<Vec<String>>,
}

/// The adapter state machine of phase2 §4.1, kept in `Inner` so waiters use the condvar.
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterStatus {
    pub state: AdapterState,
    pub reason: Option<CloseReason>,
    pub info: Option<AdapterInfo>,
    pub connected_at_ms: Option<u64>,
}

impl Default for AdapterStatus {
    fn default() -> Self {
        AdapterStatus {
            state: AdapterState::Waiting,
            reason: None,
            info: None,
            connected_at_ms: None,
        }
    }
}

/// The `adapter` object of `status` and `wait adapter` (phase2 §7.2).
pub fn status_json(s: &AdapterStatus) -> Value {
    let i = s.info.as_ref();
    json!({
        "state": s.state.as_str(),
        "reason": s.reason.map(CloseReason::as_str),
        "protocol": i.map(|i| i.protocol),
        "name": i.and_then(|i| i.name.as_deref()),
        "version": i.and_then(|i| i.version.as_deref()),
        "app": i.map(|i| json!({"name": i.app_name, "version": i.app_version})),
        "methods": i.and_then(|i| i.methods.as_ref()),
        "connected_at_ms": s.connected_at_ms,
    })
}

/// Why a request could not be answered with a result.
#[derive(Debug, Clone, PartialEq)]
pub enum AdapterFailure {
    /// The adapter is not `connected`.
    NotConnected {
        state: AdapterState,
        reason: Option<CloseReason>,
    },
    /// The adapter closed because it speaks another protocol version.
    VersionMismatch { adapter_protocol: i64 },
    /// The adapter does not list the method in `methods`.
    MethodNotSupported { method: String },
    /// The adapter answered with a JSON-RPC error.
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    /// The connection was closed for a protocol violation.
    Protocol { message: String },
    /// The connection ended (EOF or socket error) while the request was pending.
    Disconnected,
    /// The caller's deadline passed.
    Timeout,
}

type Reply = Result<Value, AdapterFailure>;

enum Cmd {
    Request {
        method: String,
        params: Value,
        reply: mpsc::Sender<Reply>,
    },
    /// The application exited: close the connection and stop accepting.
    Close,
}

struct HandleInner {
    tx: mpsc::Sender<Cmd>,
    wake: UnixStream,
    shared: Arc<Shared>,
}

/// Handle to the adapter thread; cheap to clone, usable from any thread.
#[derive(Clone)]
pub struct AdapterHandle {
    inner: Arc<HandleInner>,
}

impl AdapterHandle {
    fn send(&self, cmd: Cmd) {
        let _ = self.inner.tx.send(cmd);
        // Non-blocking: when the pipe is full the thread is already awake.
        let _ = (&self.inner.wake).write(&[1]);
    }

    /// Close the connection (reason `disconnected`) and stop accepting; used when the
    /// application exits.
    pub fn close_connection(&self) {
        self.send(Cmd::Close);
    }

    /// Send `method` to the adapter and wait for the result until `deadline`. Refuses when the
    /// adapter is not connected or does not list the method. After a timeout the request is
    /// abandoned: a late response is dropped by the adapter thread.
    pub fn request(&self, method: &str, params: Value, deadline: Instant) -> Reply {
        check_request_allowed(&self.inner.shared.lock().adapter, method)?;
        let (reply, rx) = mpsc::channel();
        self.send(Cmd::Request {
            method: method.to_string(),
            params,
            reply,
        });
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => Err(AdapterFailure::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(not_connected(&self.inner.shared.lock())),
        }
    }
}

fn not_connected(g: &MutexGuard<'_, super::state::Inner>) -> AdapterFailure {
    AdapterFailure::NotConnected {
        state: g.adapter.state,
        reason: g.adapter.reason,
    }
}

/// The gate in front of every request: adapter state first, then the method list.
pub fn check_request_allowed(s: &AdapterStatus, method: &str) -> Result<(), AdapterFailure> {
    match (s.state, s.reason) {
        (AdapterState::Connected, _) => {
            let listed = s
                .info
                .as_ref()
                .and_then(|i| i.methods.as_ref())
                .is_some_and(|m| m.iter().any(|x| x == method));
            if listed {
                Ok(())
            } else {
                Err(AdapterFailure::MethodNotSupported {
                    method: method.to_string(),
                })
            }
        }
        (AdapterState::Closed, Some(CloseReason::VersionMismatch)) => {
            Err(AdapterFailure::VersionMismatch {
                adapter_protocol: s.info.as_ref().map_or(0, |i| i.protocol),
            })
        }
        (state, reason) => Err(AdapterFailure::NotConnected { state, reason }),
    }
}

/// `adapter_not_connected` with the state and reason (phase2 §7.3).
pub fn not_connected_error(state: AdapterState, reason: Option<CloseReason>) -> CliError {
    CliError::new(
        ErrorCode::AdapterNotConnected,
        format!("the Debug Adapter is not connected (state: {})", state.as_str()),
    )
    .hint("wait for it with: scryport wait adapter; the application must embed a Debug Adapter (doc/debug-protocol.md)")
    .details(json!({"state": state.as_str(), "reason": reason.map(CloseReason::as_str)}))
}

/// `version_mismatch` for an adapter that speaks another Debug Protocol version.
pub fn version_mismatch_error(adapter_protocol: i64) -> CliError {
    CliError::new(
        ErrorCode::VersionMismatch,
        format!(
            "the Debug Adapter speaks protocol {adapter_protocol}, this scryport supports {DEBUG_PROTOCOL}"
        ),
    )
    .hint("rebuild the application with a Debug Adapter that speaks the supported protocol")
    .details(json!({"adapter_protocol": adapter_protocol, "supported": [DEBUG_PROTOCOL]}))
}

/// Map a request failure to the CLI error of phase2 §7.3.
pub fn failure_to_cli(f: AdapterFailure, shared: &Shared, timeout_ms: u64) -> CliError {
    match f {
        AdapterFailure::NotConnected { state, reason } => not_connected_error(state, reason),
        AdapterFailure::VersionMismatch { adapter_protocol } => {
            version_mismatch_error(adapter_protocol)
        }
        AdapterFailure::MethodNotSupported { method } => CliError::new(
            ErrorCode::MethodNotSupported,
            format!("the Debug Adapter does not support {method}"),
        )
        .hint("see the adapter's methods in: scryport status")
        .details(json!({"method": method})),
        AdapterFailure::Rpc {
            code,
            message,
            data,
        } => {
            let mut err = Map::new();
            err.insert("code".into(), json!(code));
            err.insert("message".into(), json!(message));
            if let Some(d) = data {
                err.insert("data".into(), d);
            }
            if code == -32001 {
                CliError::new(ErrorCode::NodeNotFound, message).details(Value::Object(err))
            } else {
                CliError::new(
                    ErrorCode::AdapterError,
                    format!("the Debug Adapter returned an error: {message}"),
                )
                .details(Value::Object(err))
            }
        }
        AdapterFailure::Protocol { message } => CliError::new(
            ErrorCode::AdapterError,
            format!("the Debug Adapter violated the protocol: {message}"),
        )
        .hint("see adapter.log in the session directory")
        .details(json!({"reason": "protocol_error", "message": message})),
        AdapterFailure::Disconnected => match shared.wait_app_gone(APP_GONE_GRACE) {
            Phase::Exited { exit_code, signal } => shared.app_exit_error(
                "the application exited while the request was pending",
                exit_code,
                signal,
            ),
            Phase::DisplayLost => super::state::display_lost_error(),
            Phase::Starting | Phase::Running => {
                not_connected_error(AdapterState::Closed, Some(CloseReason::Disconnected))
            }
        },
        AdapterFailure::Timeout => CliError::new(
            ErrorCode::Timeout,
            format!("the Debug Adapter did not answer within {timeout_ms} ms"),
        )
        .hint("the application may be stuck or may not call the adapter's poll; increase --timeout")
        .details(json!({"timeout_ms": timeout_ms})),
    }
}

/// Create `debug.sock` (0600), replacing a leftover file.
pub fn bind(paths: &SessionPaths) -> std::io::Result<UnixListener> {
    match std::fs::remove_file(&paths.debug_sock) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(&paths.debug_sock)?;
    std::fs::set_permissions(&paths.debug_sock, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Start the adapter thread on a bound listener.
pub fn start(listener: UnixListener, shared: Arc<Shared>) -> std::io::Result<AdapterHandle> {
    listener.set_nonblocking(true)?;
    let (wake_rd, wake_wr) = UnixStream::pair()?;
    wake_rd.set_nonblocking(true)?;
    wake_wr.set_nonblocking(true)?;
    let (tx, rx) = mpsc::channel();
    let session = shared.lock().meta.name.clone();
    let io = Io {
        ctx: Ctx {
            log: AdapterLog::new(shared.paths.adapter_log.clone(), LOG_CAP_BYTES),
            shared: shared.clone(),
            session,
        },
        listener: Some(listener),
        rx,
        wake_rd,
        conn: None,
        uid: current_uid(),
    };
    std::thread::Builder::new()
        .name("adapter".into())
        .spawn(move || io.run())?;
    Ok(AdapterHandle {
        inner: Arc::new(HandleInner {
            tx,
            wake: wake_wr,
            shared,
        }),
    })
}

/// `adapter.log`: connection events and every message in both directions (phase2 §6).
struct AdapterLog {
    path: PathBuf,
    cap: u64,
    file: Option<std::fs::File>,
    written: u64,
    stopped: bool,
}

impl AdapterLog {
    fn new(path: PathBuf, cap: u64) -> Self {
        AdapterLog {
            path,
            cap,
            file: None,
            written: 0,
            stopped: false,
        }
    }

    fn event(&mut self, text: &str) {
        self.line(&format!("{} event: {text}", now_ms()));
    }

    /// Log `data` (without its line feed) with `arrow` (`->` sent, `<-` received), cut to its
    /// first [`LOG_MSG_BYTES`] bytes.
    fn message(&mut self, arrow: &str, data: &[u8]) {
        let shown = &data[..data.len().min(LOG_MSG_BYTES)];
        let mut text = String::from_utf8_lossy(shown).replace(['\n', '\r'], " ");
        if data.len() > shown.len() {
            text.push_str(&format!(" ...[truncated, {} bytes in total]", data.len()));
        }
        self.line(&format!("{} {arrow} {text}", now_ms()));
    }

    fn line(&mut self, text: &str) {
        if self.stopped {
            return;
        }
        let need = text.len() as u64 + 1;
        if self.written + need + LOG_NOTE_RESERVE > self.cap {
            let note = format!(
                "{} event: log limit reached, further entries are dropped",
                now_ms()
            );
            self.write_raw(&note);
            self.stopped = true;
            return;
        }
        self.write_raw(text);
    }

    /// Append one line; a failure (the directory may be gone during teardown) stops logging.
    fn write_raw(&mut self, text: &str) {
        if self.file.is_none() {
            match std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&self.path)
            {
                Ok(f) => self.file = Some(f),
                Err(_) => {
                    self.stopped = true;
                    return;
                }
            }
        }
        if let Some(f) = &mut self.file {
            let mut data = text.as_bytes().to_vec();
            data.push(b'\n');
            if f.write_all(&data).is_ok() {
                self.written += data.len() as u64;
            } else {
                self.stopped = true;
            }
        }
    }
}

struct Ctx {
    shared: Arc<Shared>,
    log: AdapterLog,
    session: String,
}

enum Pending {
    Handshake,
    /// The `Log.subscribe` the supervisor sent after the handshake (doc/phase5.md §6.4).
    Subscribe,
    Request(mpsc::Sender<Reply>),
}

struct Conn {
    stream: UnixStream,
    /// The line being read (incomplete until its line feed arrives).
    line: Vec<u8>,
    wbuf: Vec<u8>,
    wpos: usize,
    /// The next request id; ids below it were issued.
    next_id: u64,
    pending: HashMap<u64, Pending>,
    handshaken: bool,
    /// `Log.subscribe` was sent on this connection: `Log.entryAdded` is accepted.
    log_sub: bool,
}

/// Why a connection must be closed.
struct Closing {
    reason: CloseReason,
    failure: AdapterFailure,
    note: String,
    /// New handshake values (version mismatch); `None` keeps the previous ones.
    info: Option<AdapterInfo>,
    /// Record the cause in supervisor.log.
    diag: bool,
}

impl Closing {
    fn disconnected(note: impl Into<String>) -> Self {
        Closing {
            reason: CloseReason::Disconnected,
            failure: AdapterFailure::Disconnected,
            note: note.into(),
            info: None,
            diag: false,
        }
    }

    fn violation(note: impl Into<String>) -> Self {
        let note = note.into();
        Closing {
            reason: CloseReason::ProtocolError,
            failure: AdapterFailure::Protocol {
                message: note.clone(),
            },
            note,
            info: None,
            diag: true,
        }
    }
}

/// A well-formed response.
enum Message<'a> {
    /// A message with a method and no id. Only `Log.entryAdded` is defined; the others are
    /// ignored.
    Notification {
        method: &'a str,
        params: Option<&'a Value>,
    },
    Response {
        id: u64,
        outcome: Reply,
    },
}

fn invalid(note: &str) -> Closing {
    Closing::violation(format!("invalid JSON-RPC response: {note}"))
}

/// Classify one parsed line; `Err` is a protocol violation.
fn classify(v: &Value) -> Result<Message<'_>, Closing> {
    let Some(obj) = v.as_object() else {
        return Err(invalid("not a JSON object"));
    };
    if obj.contains_key("method") {
        // A message with a method and no id is a notification (ignored); with an id it would
        // be a request from the adapter, which the protocol does not allow.
        return if obj.contains_key("id") {
            Err(invalid("a request from the adapter"))
        } else {
            Ok(Message::Notification {
                method: obj.get("method").and_then(Value::as_str).unwrap_or(""),
                params: obj.get("params"),
            })
        };
    }
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid("missing \"jsonrpc\": \"2.0\""));
    }
    let Some(id) = obj.get("id").and_then(Value::as_u64).filter(|id| *id > 0) else {
        return Err(invalid("no usable integer id"));
    };
    match (obj.get("result"), obj.get("error")) {
        (Some(r), None) => Ok(Message::Response {
            id,
            outcome: Ok(r.clone()),
        }),
        (None, Some(e)) => {
            let code = e.get("code").and_then(Value::as_i64);
            let message = e.get("message").and_then(Value::as_str);
            match (code, message) {
                (Some(code), Some(message)) => Ok(Message::Response {
                    id,
                    outcome: Err(AdapterFailure::Rpc {
                        code,
                        message: message.to_string(),
                        data: e.get("data").cloned(),
                    }),
                }),
                _ => Err(invalid("malformed error object")),
            }
        }
        _ => Err(invalid("needs exactly one of result and error")),
    }
}

fn string_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(String::from)
}

fn methods_field(v: &Value) -> Option<Vec<String>> {
    v.get("methods")?
        .as_array()?
        .iter()
        .map(|m| m.as_str().map(String::from))
        .collect()
}

/// Validate the `Application.getInfo` result (phase2 §5.3).
fn handshake(outcome: Reply) -> Result<AdapterInfo, Closing> {
    let result = match outcome {
        Ok(r) => r,
        Err(AdapterFailure::Rpc { code, message, .. }) => {
            return Err(Closing::violation(format!(
                "Application.getInfo failed with error {code}: {message}"
            )));
        }
        Err(_) => return Err(Closing::violation("Application.getInfo failed")),
    };
    let Some(protocol) = result.get("protocol").and_then(Value::as_i64) else {
        return Err(Closing::violation(
            "Application.getInfo result has no integer protocol",
        ));
    };
    let adapter = result.get("adapter").unwrap_or(&Value::Null);
    let app = result.get("app").unwrap_or(&Value::Null);
    let methods = methods_field(&result);
    let info = AdapterInfo {
        protocol,
        name: string_field(adapter, "name"),
        version: string_field(adapter, "version"),
        app_name: string_field(app, "name"),
        app_version: string_field(app, "version"),
        methods: methods.clone(),
    };
    if protocol != i64::from(DEBUG_PROTOCOL) {
        return Err(Closing {
            reason: CloseReason::VersionMismatch,
            failure: AdapterFailure::VersionMismatch {
                adapter_protocol: protocol,
            },
            note: format!("the adapter speaks protocol {protocol}, supported is {DEBUG_PROTOCOL}"),
            info: Some(info),
            diag: true,
        });
    }
    if !methods.is_some_and(|m| m.iter().any(|x| x == GET_INFO)) {
        return Err(Closing::violation(
            "Application.getInfo result has no methods list containing Application.getInfo",
        ));
    }
    Ok(info)
}

impl Conn {
    fn new(stream: UnixStream) -> Self {
        Conn {
            stream,
            line: Vec::new(),
            wbuf: Vec::new(),
            wpos: 0,
            next_id: 1,
            pending: HashMap::new(),
            handshaken: false,
            log_sub: false,
        }
    }

    fn has_unsent(&self) -> bool {
        self.wpos < self.wbuf.len()
    }

    /// Queue a request with the next id; the bytes go out on the next flush.
    fn queue_request(&mut self, ctx: &mut Ctx, method: &str, params: Value, pending: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = Map::new();
        msg.insert("jsonrpc".into(), json!("2.0"));
        msg.insert("id".into(), json!(id));
        msg.insert("method".into(), json!(method));
        if !params.is_null() {
            msg.insert("params".into(), params);
        }
        let bytes = serde_json::to_vec(&Value::Object(msg)).unwrap_or_default();
        ctx.log.message("->", &bytes);
        self.wbuf.extend_from_slice(&bytes);
        self.wbuf.push(b'\n');
        self.pending.insert(id, pending);
    }

    /// Send as much of the write buffer as the socket takes.
    fn flush(&mut self) -> std::io::Result<()> {
        while self.has_unsent() {
            let rest = &self.wbuf[self.wpos..];
            // SAFETY: the pointer and length describe the live slice `rest`; the descriptor is
            // owned by `self.stream`. MSG_NOSIGNAL keeps a vanished peer from raising SIGPIPE.
            let n = unsafe {
                libc::send(
                    self.stream.as_raw_fd(),
                    rest.as_ptr().cast(),
                    rest.len(),
                    libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
                )
            };
            if n >= 0 {
                self.wpos += n as usize;
                continue;
            }
            let e = std::io::Error::last_os_error();
            match e.kind() {
                ErrorKind::WouldBlock => return Ok(()),
                ErrorKind::Interrupted => {}
                _ => return Err(e),
            }
        }
        self.wbuf.clear();
        self.wpos = 0;
        Ok(())
    }

    fn flush_closing(&mut self) -> Option<Closing> {
        self.flush()
            .err()
            .map(|e| Closing::disconnected(format!("send failed: {e}")))
    }

    /// Read what is available and process complete lines. Data is handled before EOF, so a bad
    /// line followed by a close is a violation, not a plain disconnect.
    fn on_readable(&mut self, ctx: &mut Ctx) -> Option<Closing> {
        let mut buf = vec![0u8; READ_CHUNK];
        let mut budget = READ_BUDGET;
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => return Some(Closing::disconnected("end of file")),
                Ok(n) => {
                    if let Some(c) = self.feed(ctx, &buf[..n]) {
                        return Some(c);
                    }
                    budget = budget.saturating_sub(n);
                    if budget == 0 {
                        return None;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return None,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Some(Closing::disconnected(format!("read failed: {e}"))),
            }
        }
    }

    /// Split newly read bytes into lines (only the new bytes are scanned) and enforce the cap
    /// before a line is complete.
    fn feed(&mut self, ctx: &mut Ctx, data: &[u8]) -> Option<Closing> {
        let mut rest = data;
        while !rest.is_empty() {
            let (piece, tail, complete) = match rest.iter().position(|b| *b == b'\n') {
                Some(i) => (&rest[..i], &rest[i + 1..], true),
                None => (rest, &rest[rest.len()..], false),
            };
            if self.line.len() + piece.len() > MAX_MESSAGE_BYTES {
                ctx.log.message("<-", &self.line);
                return Some(Closing::violation(format!(
                    "a message is longer than {MAX_MESSAGE_BYTES} bytes"
                )));
            }
            self.line.extend_from_slice(piece);
            rest = tail;
            if complete {
                let line = std::mem::take(&mut self.line);
                if let Some(c) = self.on_line(ctx, &line) {
                    return Some(c);
                }
            }
        }
        None
    }

    fn on_line(&mut self, ctx: &mut Ctx, line: &[u8]) -> Option<Closing> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return None; // empty lines are ignored
        }
        let v: Value = match serde_json::from_slice(line) {
            Ok(v) => v,
            Err(e) => {
                ctx.log.message("<-", line);
                return Some(Closing::violation(format!("line is not valid JSON: {e}")));
            }
        };
        let message = classify(&v);
        // `Log.entryAdded` lines are not logged: a chatty application would fill adapter.log
        // and push the requests and responses out (doc/phase5.md §6.4).
        if let Ok(Message::Notification {
            method: LOG_ENTRY_ADDED,
            params,
        }) = message
        {
            self.on_log_entry(ctx, params);
            return None;
        }
        ctx.log.message("<-", line);
        let (id, outcome) = match message {
            Ok(Message::Notification { .. }) => return None,
            Ok(Message::Response { id, outcome }) => (id, outcome),
            Err(c) => return Some(c),
        };
        if id >= self.next_id {
            return Some(Closing::violation(format!(
                "response to id {id}, which was never issued"
            )));
        }
        match self.pending.remove(&id) {
            None => {
                ctx.log
                    .event(&format!("dropped a response to abandoned id {id}"));
                None
            }
            Some(Pending::Request(reply)) => {
                // The caller may have given up already (its deadline passed).
                if reply.send(outcome).is_err() {
                    ctx.log
                        .event(&format!("dropped a response to abandoned id {id}"));
                }
                None
            }
            Some(Pending::Subscribe) => {
                self.on_subscribe_response(ctx, outcome);
                None
            }
            Some(Pending::Handshake) => match handshake(outcome) {
                Ok(info) => {
                    self.handshaken = true;
                    ctx.log.event(&format!(
                        "handshake complete: protocol {}, adapter {}",
                        info.protocol,
                        info.name.as_deref().unwrap_or("?")
                    ));
                    // The subscription goes out before the status is `connected`, so a CLI
                    // that sees `connected` can rely on it having been sent.
                    if info
                        .methods
                        .as_ref()
                        .is_some_and(|m| m.iter().any(|x| x == LOG_SUBSCRIBE))
                    {
                        self.log_sub = true;
                        ctx.shared.log_subscription_requested();
                        self.queue_request(ctx, LOG_SUBSCRIBE, json!({}), Pending::Subscribe);
                    }
                    ctx.shared.update_adapter(|a| {
                        a.state = AdapterState::Connected;
                        a.reason = None;
                        a.info = Some(info);
                        a.connected_at_ms = Some(now_ms());
                    });
                    None
                }
                Err(c) => Some(c),
            },
        }
    }
}

impl Conn {
    /// A `Log.entryAdded` notification: accepted only after `Log.subscribe` was sent on this
    /// connection. A malformed one is dropped with a line in adapter.log; it is not a protocol
    /// violation, which would close the connection and with it every other command.
    fn on_log_entry(&mut self, ctx: &mut Ctx, params: Option<&Value>) {
        if !self.log_sub {
            return;
        }
        match logbuf::parse_incoming(params) {
            Ok(entry) => ctx.shared.push_log(entry),
            Err(why) => ctx
                .log
                .event(&format!("ignored a malformed {LOG_ENTRY_ADDED}: {why}")),
        }
    }

    fn on_subscribe_response(&mut self, ctx: &mut Ctx, outcome: Reply) {
        match outcome {
            Ok(_) => {
                ctx.log.event("log subscription active");
                ctx.shared.log_subscription_active();
            }
            Err(AdapterFailure::Rpc {
                code,
                message,
                data,
            }) => {
                let mut error = Map::new();
                error.insert("code".into(), json!(code));
                error.insert("message".into(), json!(message));
                if let Some(d) = data {
                    error.insert("data".into(), d);
                }
                let note = format!("log subscription failed with error {code}: {message}");
                ctx.log.event(&note);
                super::diag(format_args!("{note}"));
                // A failed subscription accepts no entries (only Requested and Active do).
                self.log_sub = false;
                ctx.shared.log_subscription_failed(Value::Object(error));
            }
            Err(_) => {}
        }
    }
}

impl Ctx {
    /// Close `conn`: drop the socket, record the new state, fail what was pending.
    fn close(&mut self, conn: Conn, c: Closing) {
        let Conn {
            stream, pending, ..
        } = conn;
        drop(stream);
        self.log.event(&format!(
            "connection closed ({}): {}",
            c.reason.as_str(),
            c.note
        ));
        if c.diag {
            super::diag(format_args!(
                "adapter connection closed ({}): {}",
                c.reason.as_str(),
                c.note
            ));
        }
        self.shared.log_subscription_reset();
        self.shared.update_adapter(|a| {
            a.state = AdapterState::Closed;
            a.reason = Some(c.reason);
            if let Some(info) = c.info {
                a.info = Some(info);
                a.connected_at_ms = None;
            }
        });
        for (_, p) in pending {
            if let Pending::Request(reply) = p {
                let _ = reply.send(Err(c.failure.clone()));
            }
        }
    }
}

struct Io {
    ctx: Ctx,
    /// `None` after the application exited.
    listener: Option<UnixListener>,
    rx: mpsc::Receiver<Cmd>,
    wake_rd: UnixStream,
    conn: Option<Conn>,
    uid: u32,
}

fn pollfd(fd: RawFd, events: libc::c_short) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

fn poll_forever(fds: &mut [libc::pollfd]) -> std::io::Result<()> {
    loop {
        // SAFETY: `fds` is a live, exclusively borrowed slice of valid pollfd structures.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if rc >= 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn peer_uid(s: &UnixStream) -> std::io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid for writes and `len` holds the size of `cred`.
    let rc = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut cred).cast(),
            &mut len,
        )
    };
    if rc == 0 {
        Ok(cred.uid)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

impl Io {
    fn run(mut self) {
        loop {
            let mut fds = vec![pollfd(self.wake_rd.as_raw_fd(), libc::POLLIN)];
            let listener_at = self.listener.as_ref().map(|l| {
                fds.push(pollfd(l.as_raw_fd(), libc::POLLIN));
                fds.len() - 1
            });
            let conn_at = self.conn.as_ref().map(|c| {
                let mut ev = libc::POLLIN;
                if c.has_unsent() {
                    ev |= libc::POLLOUT;
                }
                fds.push(pollfd(c.stream.as_raw_fd(), ev));
                fds.len() - 1
            });
            if let Err(e) = poll_forever(&mut fds) {
                super::diag(format_args!("adapter poll failed: {e}"));
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if fds[0].revents != 0 && !self.drain_commands() {
                return;
            }
            if let Some(i) = conn_at {
                self.service_conn(fds[i].revents);
            }
            if let Some(i) = listener_at
                && fds[i].revents & libc::POLLIN != 0
            {
                self.accept_all();
            }
        }
    }

    /// Handle the queued commands; false once every handle is gone.
    fn drain_commands(&mut self) -> bool {
        let mut buf = [0u8; 256];
        let mut wake_closed = false;
        loop {
            match (&self.wake_rd).read(&mut buf) {
                Ok(0) => {
                    wake_closed = true;
                    break;
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        loop {
            match self.rx.try_recv() {
                Ok(Cmd::Request {
                    method,
                    params,
                    reply,
                }) => self.on_request(method, params, reply),
                Ok(Cmd::Close) => self.on_close_cmd(),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        self.flush_conn();
        !wake_closed
    }

    fn on_request(&mut self, method: String, params: Value, reply: mpsc::Sender<Reply>) {
        let Some(conn) = self.conn.as_mut().filter(|c| c.handshaken) else {
            let _ = reply.send(Err(self.not_connected()));
            return;
        };
        conn.queue_request(&mut self.ctx, &method, params, Pending::Request(reply));
    }

    fn not_connected(&self) -> AdapterFailure {
        not_connected(&self.ctx.shared.lock())
    }

    fn on_close_cmd(&mut self) {
        self.listener = None;
        if let Some(conn) = self.conn.take() {
            self.ctx
                .close(conn, Closing::disconnected("the application exited"));
        }
    }

    fn flush_conn(&mut self) {
        if let Some(mut conn) = self.conn.take() {
            match conn.flush_closing() {
                None => self.conn = Some(conn),
                Some(c) => self.ctx.close(conn, c),
            }
        }
    }

    fn service_conn(&mut self, revents: libc::c_short) {
        let Some(mut conn) = self.conn.take() else {
            return;
        };
        let mut closing = None;
        if revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            closing = conn.on_readable(&mut self.ctx);
        }
        if closing.is_none() && revents & libc::POLLOUT != 0 {
            closing = conn.flush_closing();
        }
        match closing {
            None => self.conn = Some(conn),
            Some(c) => self.ctx.close(conn, c),
        }
    }

    fn accept_all(&mut self) {
        loop {
            let Some(listener) = &self.listener else {
                return;
            };
            match listener.accept() {
                Ok((stream, _)) => self.on_accept(stream),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    super::diag(format_args!("adapter accept failed: {e}"));
                    std::thread::sleep(Duration::from_millis(50));
                    return;
                }
            }
        }
    }

    fn on_accept(&mut self, stream: UnixStream) {
        match peer_uid(&stream) {
            Ok(uid) if uid == self.uid => {}
            Ok(uid) => {
                self.reject(&format!("a connection from uid {uid} was closed"));
                return;
            }
            Err(e) => {
                self.reject(&format!(
                    "a connection was closed: cannot read its uid: {e}"
                ));
                return;
            }
        }
        if self.conn.is_some() {
            self.reject("a second adapter connection was closed (one adapter per session)");
            return;
        }
        if let Err(e) = stream.set_nonblocking(true) {
            self.reject(&format!("a connection was closed: set_nonblocking: {e}"));
            return;
        }
        self.ctx.log.event("connection accepted");
        let mut conn = Conn::new(stream);
        let params = json!({"protocol": DEBUG_PROTOCOL, "session": self.ctx.session});
        conn.queue_request(&mut self.ctx, GET_INFO, params, Pending::Handshake);
        self.conn = Some(conn);
        self.flush_conn();
    }

    fn reject(&mut self, what: &str) {
        self.ctx.log.event(what);
        super::diag(format_args!("{what}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::meta::{SessionMeta, SessionState};
    use std::io::{BufRead, BufReader};

    const WAIT: Duration = Duration::from_secs(10);

    fn test_shared(root: &std::path::Path) -> Arc<Shared> {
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
        Shared::new(paths, meta)
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        shared: Arc<Shared>,
        handle: AdapterHandle,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::Builder::new()
            .prefix("ad")
            .tempdir_in("/tmp")
            .unwrap();
        let shared = test_shared(dir.path());
        let listener = bind(&shared.paths).unwrap();
        let handle = start(listener, shared.clone()).unwrap();
        Fixture {
            _dir: dir,
            shared,
            handle,
        }
    }

    impl Fixture {
        fn connect(&self) -> Fake {
            let s = UnixStream::connect(&self.shared.paths.debug_sock).unwrap();
            s.set_read_timeout(Some(WAIT)).unwrap();
            Fake {
                reader: BufReader::new(s.try_clone().unwrap()),
                stream: s,
            }
        }

        fn wait_state(&self, state: AdapterState) -> AdapterStatus {
            let g = self
                .shared
                .wait_for(self.shared.lock(), WAIT, |i| i.adapter.state == state);
            assert_eq!(g.adapter.state, state, "adapter status: {:?}", g.adapter);
            g.adapter.clone()
        }

        fn status(&self) -> AdapterStatus {
            self.shared.lock().adapter.clone()
        }

        /// A connected adapter that lists `methods`.
        fn connected(&self, methods: &[&str]) -> Fake {
            let mut f = self.connect();
            let req = f.read_msg();
            assert_eq!(req["id"], 1);
            f.send(&info_result(1, 1, methods));
            self.wait_state(AdapterState::Connected);
            f
        }
    }

    const ALL_METHODS: [&str; 3] = ["Application.getInfo", "Scene.getTree", "Runtime.getState"];

    fn info_result(id: u64, protocol: i64, methods: &[&str]) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "result": {
            "protocol": protocol,
            "adapter": {"name": "fake", "version": "9.9"},
            "app": {"name": "app", "version": "1.0"},
            "methods": methods,
        }})
    }

    struct Fake {
        stream: UnixStream,
        reader: BufReader<UnixStream>,
    }

    impl Fake {
        fn read_msg(&mut self) -> Value {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).unwrap();
            assert!(n > 0, "unexpected EOF from the supervisor");
            serde_json::from_str(&line).unwrap()
        }

        /// True when the supervisor closed its end (EOF, possibly after unread data).
        fn closed_by_peer(&mut self) -> bool {
            let mut line = String::new();
            loop {
                match self.reader.read_line(&mut line) {
                    Ok(0) => return true,
                    Ok(_) => line.clear(),
                    Err(e) if e.kind() == ErrorKind::ConnectionReset => return true,
                    Err(_) => return false,
                }
            }
        }

        fn send(&mut self, v: &Value) {
            self.send_raw(format!("{v}\n").as_bytes());
        }

        fn send_raw(&mut self, data: &[u8]) {
            self.stream.write_all(data).unwrap();
        }
    }

    fn deadline(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn handshake_success_fills_the_status() {
        let f = fixture();
        assert_eq!(f.status(), AdapterStatus::default());
        let mut fake = f.connect();
        let req = fake.read_msg();
        assert_eq!(
            req,
            json!({"jsonrpc": "2.0", "id": 1, "method": "Application.getInfo",
                   "params": {"protocol": 1, "session": "t"}})
        );
        fake.send(&info_result(1, 1, &ALL_METHODS));
        let s = f.wait_state(AdapterState::Connected);
        assert_eq!(s.reason, None);
        let j = status_json(&s);
        assert_eq!(j["state"], "connected");
        assert_eq!(j["reason"], Value::Null);
        assert_eq!(j["protocol"], 1);
        assert_eq!(j["name"], "fake");
        assert_eq!(j["version"], "9.9");
        assert_eq!(j["app"], json!({"name": "app", "version": "1.0"}));
        assert_eq!(j["methods"], json!(ALL_METHODS));
        assert!(j["connected_at_ms"].as_u64().unwrap() > 0);
        // Both directions are in adapter.log.
        let log = std::fs::read_to_string(&f.shared.paths.adapter_log).unwrap();
        assert!(log.contains(" -> {\"jsonrpc\":\"2.0\",\"id\":1"), "{log}");
        assert!(log.contains(" <- {\"jsonrpc\":\"2.0\",\"id\":1"), "{log}");
        assert!(log.contains("connection accepted"), "{log}");
    }

    #[test]
    fn waiting_status_json_is_null_except_state_and_reason() {
        let j = status_json(&AdapterStatus::default());
        assert_eq!(
            j,
            json!({"state": "waiting", "reason": null, "protocol": null, "name": null,
                   "version": null, "app": null, "methods": null, "connected_at_ms": null})
        );
    }

    #[test]
    fn handshake_version_mismatch_closes_and_keeps_the_adapter_protocol() {
        let f = fixture();
        let mut fake = f.connect();
        fake.read_msg();
        fake.send(&info_result(1, 2, &ALL_METHODS));
        let s = f.wait_state(AdapterState::Closed);
        assert_eq!(s.reason, Some(CloseReason::VersionMismatch));
        assert_eq!(status_json(&s)["protocol"], 2);
        assert_eq!(s.connected_at_ms, None);
        assert!(fake.closed_by_peer());
        assert_eq!(
            f.handle
                .request("Scene.getTree", json!({}), deadline(500))
                .unwrap_err(),
            AdapterFailure::VersionMismatch {
                adapter_protocol: 2
            }
        );
    }

    #[test]
    fn handshake_protocol_error_variants() {
        let cases: Vec<(&str, Value)> = vec![
            (
                "json-rpc error",
                json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601, "message": "no"}}),
            ),
            (
                "no protocol",
                json!({"jsonrpc": "2.0", "id": 1, "result": {"methods": ["Application.getInfo"]}}),
            ),
            (
                "string protocol",
                json!({"jsonrpc": "2.0", "id": 1,
                       "result": {"protocol": "1", "methods": ["Application.getInfo"]}}),
            ),
            (
                "float protocol",
                json!({"jsonrpc": "2.0", "id": 1,
                       "result": {"protocol": 1.5, "methods": ["Application.getInfo"]}}),
            ),
            (
                "no methods",
                json!({"jsonrpc": "2.0", "id": 1, "result": {"protocol": 1}}),
            ),
            (
                "methods without getInfo",
                json!({"jsonrpc": "2.0", "id": 1,
                       "result": {"protocol": 1, "methods": ["Scene.getTree"]}}),
            ),
            (
                "methods not strings",
                json!({"jsonrpc": "2.0", "id": 1,
                       "result": {"protocol": 1, "methods": ["Application.getInfo", 3]}}),
            ),
        ];
        for (name, reply) in cases {
            let f = fixture();
            let mut fake = f.connect();
            fake.read_msg();
            fake.send(&reply);
            let s = f.wait_state(AdapterState::Closed);
            assert_eq!(s.reason, Some(CloseReason::ProtocolError), "{name}");
            assert!(fake.closed_by_peer(), "{name}");
        }
    }

    #[test]
    fn violations_close_with_protocol_error_and_fail_pending() {
        let lines: Vec<(&str, String)> = vec![
            ("unparsable", "{not json\n".into()),
            ("not an object", "[1,2]\n".into()),
            ("no result or error", "{\"jsonrpc\":\"2.0\",\"id\":2}\n".into()),
            (
                "both result and error",
                "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":1,\"error\":{\"code\":1,\"message\":\"m\"}}\n"
                    .into(),
            ),
            ("string id", "{\"jsonrpc\":\"2.0\",\"id\":\"2\",\"result\":1}\n".into()),
            ("null id", "{\"jsonrpc\":\"2.0\",\"id\":null,\"result\":1}\n".into()),
            ("no jsonrpc", "{\"id\":2,\"result\":1}\n".into()),
            (
                "bad error object",
                "{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":\"x\"}}\n".into(),
            ),
            ("never issued", "{\"jsonrpc\":\"2.0\",\"id\":99,\"result\":1}\n".into()),
            ("id zero", "{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":1}\n".into()),
            (
                "request from the adapter",
                "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"X\"}\n".into(),
            ),
            // A bad line followed by a close is still a violation.
            ("bad line then EOF", "{bad\n".into()),
        ];
        for (name, line) in lines {
            let f = fixture();
            let mut fake = f.connected(&ALL_METHODS);
            let h = f.handle.clone();
            let t =
                std::thread::spawn(move || h.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            assert_eq!(req["id"], 2, "{name}");
            fake.send_raw(line.as_bytes());
            if name == "bad line then EOF" {
                drop(fake);
            }
            let r = t.join().unwrap();
            assert!(
                matches!(r, Err(AdapterFailure::Protocol { .. })),
                "{name}: {r:?}"
            );
            let s = f.status();
            assert_eq!(s.state, AdapterState::Closed, "{name}");
            assert_eq!(s.reason, Some(CloseReason::ProtocolError), "{name}");
        }
    }

    #[test]
    fn pipelined_requests_may_be_answered_out_of_order() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        std::thread::scope(|s| {
            let a = s.spawn(|| {
                f.handle
                    .request("Scene.getTree", json!({"n": 1}), deadline(8000))
            });
            let b = s.spawn(|| {
                f.handle
                    .request("Runtime.getState", Value::Null, deadline(8000))
            });
            let first = fake.read_msg();
            let second = fake.read_msg();
            // Answer the later request first; echo the method in the result.
            for m in [&second, &first] {
                fake.send(&json!({"jsonrpc": "2.0", "id": m["id"], "result": {"m": m["method"]}}));
            }
            assert_eq!(a.join().unwrap().unwrap(), json!({"m": "Scene.getTree"}));
            assert_eq!(b.join().unwrap().unwrap(), json!({"m": "Runtime.getState"}));
            // Params are omitted for null.
            let state = if first["method"] == "Runtime.getState" {
                &first
            } else {
                &second
            };
            assert!(state.get("params").is_none());
        });
        assert_eq!(f.status().state, AdapterState::Connected);
    }

    #[test]
    fn rpc_errors_are_returned_to_the_caller() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            fake.send(&json!({"jsonrpc": "2.0", "id": req["id"],
                              "error": {"code": -32001, "message": "node not found", "data": 7}}));
            assert_eq!(
                t.join().unwrap().unwrap_err(),
                AdapterFailure::Rpc {
                    code: -32001,
                    message: "node not found".into(),
                    data: Some(json!(7))
                }
            );
        });
        assert_eq!(f.status().state, AdapterState::Connected);
    }

    #[test]
    fn deadline_then_late_response_is_dropped_and_the_connection_stays() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        let r = f.handle.request("Scene.getTree", json!({}), deadline(150));
        assert_eq!(r.unwrap_err(), AdapterFailure::Timeout);
        let abandoned = fake.read_msg();
        assert_eq!(abandoned["id"], 2);
        // The late response is not a violation.
        fake.send(&json!({"jsonrpc": "2.0", "id": 2, "result": "late"}));
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let next = fake.read_msg();
            assert_eq!(next["id"], 3);
            fake.send(&json!({"jsonrpc": "2.0", "id": 3, "result": "fresh"}));
            assert_eq!(t.join().unwrap().unwrap(), json!("fresh"));
        });
        assert_eq!(f.status().state, AdapterState::Connected);
    }

    #[test]
    fn notifications_are_ignored() {
        let f = fixture();
        let mut fake = f.connect();
        fake.read_msg();
        fake.send(&json!({"jsonrpc": "2.0", "method": "Log.message", "params": {}}));
        fake.send(&info_result(1, 1, &ALL_METHODS));
        f.wait_state(AdapterState::Connected);
        fake.send(&json!({"jsonrpc": "2.0", "method": "Log.message"}));
        fake.send_raw(b"\n   \n");
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            fake.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": 1}));
            assert_eq!(t.join().unwrap().unwrap(), json!(1));
        });
        assert_eq!(f.status().state, AdapterState::Connected);
    }

    #[test]
    fn an_unterminated_oversize_stream_closes_at_the_cap() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        let h = f.handle.clone();
        let t = std::thread::spawn(move || h.request("Scene.getTree", json!({}), deadline(20000)));
        fake.read_msg();
        let mut stream = fake.stream.try_clone().unwrap();
        let writer = std::thread::spawn(move || {
            let chunk = vec![b'x'; 64 * 1024];
            // Stops with an error once the supervisor closes the socket.
            for _ in 0..(MAX_MESSAGE_BYTES / chunk.len() + 8) {
                if stream.write_all(&chunk).is_err() {
                    return;
                }
            }
        });
        let r = t.join().unwrap();
        assert!(matches!(r, Err(AdapterFailure::Protocol { .. })), "{r:?}");
        let s = f.status();
        assert_eq!(s.reason, Some(CloseReason::ProtocolError));
        writer.join().unwrap();
        // The log holds only the head of the oversized line.
        let log = std::fs::read_to_string(&f.shared.paths.adapter_log).unwrap();
        assert!(log.len() < 64 * 1024, "log is {} bytes", log.len());
        assert!(log.contains("truncated"), "{log}");
    }

    #[test]
    fn a_line_of_exactly_the_cap_is_accepted() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        std::thread::scope(|s| {
            let t = s.spawn(|| {
                f.handle
                    .request("Scene.getTree", json!({}), deadline(20000))
            });
            let req = fake.read_msg();
            let head = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":\"", req["id"]);
            let tail = "\"}";
            let pad = MAX_MESSAGE_BYTES - head.len() - tail.len();
            let mut msg = head.into_bytes();
            msg.extend(std::iter::repeat_n(b'a', pad));
            msg.extend_from_slice(tail.as_bytes());
            assert_eq!(msg.len(), MAX_MESSAGE_BYTES);
            msg.push(b'\n');
            fake.send_raw(&msg);
            let v = t.join().unwrap().unwrap();
            assert_eq!(v.as_str().unwrap().len(), pad);
        });
        assert_eq!(f.status().state, AdapterState::Connected);
    }

    #[test]
    fn a_second_connection_is_closed_while_one_exists() {
        let f = fixture();
        // Still handshaking.
        let mut first = f.connect();
        first.read_msg();
        let mut second = f.connect();
        assert!(second.closed_by_peer());
        first.send(&info_result(1, 1, &ALL_METHODS));
        f.wait_state(AdapterState::Connected);
        // Connected.
        let mut third = f.connect();
        assert!(third.closed_by_peer());
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = first.read_msg();
            first.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": true}));
            assert_eq!(t.join().unwrap().unwrap(), json!(true));
        });
    }

    #[test]
    fn a_new_connection_is_accepted_after_the_old_one_closed() {
        let f = fixture();
        let fake = f.connected(&ALL_METHODS);
        drop(fake);
        let s = f.wait_state(AdapterState::Closed);
        assert_eq!(s.reason, Some(CloseReason::Disconnected));
        // The closed status keeps the last handshake values.
        assert_eq!(status_json(&s)["name"], "fake");
        assert!(s.connected_at_ms.is_some());
        let mut again = f.connect();
        let req = again.read_msg();
        assert_eq!(req["id"], 1, "ids restart per connection");
        // While the new handshake runs the state stays closed.
        assert_eq!(f.status().state, AdapterState::Closed);
        again.send(&info_result(1, 1, &["Application.getInfo"]));
        let s = f.wait_state(AdapterState::Connected);
        assert_eq!(s.reason, None);
        assert_eq!(s.info.unwrap().methods.unwrap(), ["Application.getInfo"]);
    }

    #[test]
    fn an_unlisted_method_is_refused_without_sending() {
        let f = fixture();
        let mut fake = f.connected(&["Application.getInfo"]);
        let e = f
            .handle
            .request("Scene.getTree", json!({}), deadline(500))
            .unwrap_err();
        assert_eq!(
            e,
            AdapterFailure::MethodNotSupported {
                method: "Scene.getTree".into()
            }
        );
        std::thread::scope(|s| {
            let t = s.spawn(|| {
                f.handle
                    .request("Application.getInfo", json!({}), deadline(8000))
            });
            // The first message after the handshake is the allowed request (id 2).
            let req = fake.read_msg();
            assert_eq!(req["id"], 2);
            assert_eq!(req["method"], "Application.getInfo");
            fake.send(&json!({"jsonrpc": "2.0", "id": 2, "result": {}}));
            t.join().unwrap().unwrap();
        });
    }

    #[test]
    fn requests_while_not_connected_fail_at_once() {
        let f = fixture();
        let e = f
            .handle
            .request("Application.getInfo", json!({}), deadline(500))
            .unwrap_err();
        assert_eq!(
            e,
            AdapterFailure::NotConnected {
                state: AdapterState::Waiting,
                reason: None
            }
        );
    }

    #[test]
    fn a_disconnect_fails_pending_requests() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        let h = f.handle.clone();
        let t = std::thread::spawn(move || h.request("Scene.getTree", json!({}), deadline(8000)));
        fake.read_msg();
        drop(fake);
        assert_eq!(t.join().unwrap().unwrap_err(), AdapterFailure::Disconnected);
        let s = f.status();
        assert_eq!(
            (s.state, s.reason),
            (AdapterState::Closed, Some(CloseReason::Disconnected))
        );
    }

    #[test]
    fn close_connection_closes_and_stops_accepting() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        f.handle.close_connection();
        let s = f.wait_state(AdapterState::Closed);
        assert_eq!(s.reason, Some(CloseReason::Disconnected));
        assert!(fake.closed_by_peer());
    }

    #[test]
    fn dropping_the_handle_stops_the_thread() {
        let f = fixture();
        let sock = f.shared.paths.debug_sock.clone();
        let Fixture {
            _dir,
            shared,
            handle,
        } = f;
        drop(handle);
        // The thread owned the listener; once it exits, connecting is refused.
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            UnixStream::connect(&sock).is_err()
        });
        assert!(gone, "the adapter thread did not stop");
        drop(shared);
    }

    #[test]
    fn debug_socket_is_private() {
        let f = fixture();
        let mode = std::fs::metadata(&f.shared.paths.debug_sock)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn bind_replaces_a_leftover_file() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let shared = test_shared(dir.path());
        std::fs::write(&shared.paths.debug_sock, b"stale").unwrap();
        bind(&shared.paths).unwrap();
    }

    #[test]
    fn bind_fails_for_an_overlong_path() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = dir.path().join("a".repeat(120));
        std::fs::create_dir_all(&root).unwrap();
        let shared = test_shared(&root);
        assert!(bind(&shared.paths).is_err());
    }

    #[test]
    fn check_request_allowed_orders_state_before_method() {
        let mut s = AdapterStatus::default();
        assert_eq!(
            check_request_allowed(&s, "X").unwrap_err(),
            AdapterFailure::NotConnected {
                state: AdapterState::Waiting,
                reason: None
            }
        );
        s.state = AdapterState::Closed;
        s.reason = Some(CloseReason::ProtocolError);
        assert!(matches!(
            check_request_allowed(&s, "X"),
            Err(AdapterFailure::NotConnected { .. })
        ));
        s.state = AdapterState::Connected;
        s.reason = None;
        s.info = Some(AdapterInfo {
            protocol: 1,
            methods: Some(vec!["A".into()]),
            ..AdapterInfo::default()
        });
        assert!(check_request_allowed(&s, "A").is_ok());
        assert!(matches!(
            check_request_allowed(&s, "B"),
            Err(AdapterFailure::MethodNotSupported { .. })
        ));
    }

    #[test]
    fn failures_map_to_the_cli_errors_of_phase2_section_7_3() {
        let f = fixture();
        let map = |fail| failure_to_cli(fail, &f.shared, 1234);
        let e = map(AdapterFailure::NotConnected {
            state: AdapterState::Closed,
            reason: Some(CloseReason::Disconnected),
        });
        assert_eq!(e.code, ErrorCode::AdapterNotConnected);
        assert_eq!(
            e.details.unwrap(),
            json!({"state": "closed", "reason": "disconnected"})
        );
        let e = map(AdapterFailure::VersionMismatch {
            adapter_protocol: 7,
        });
        assert_eq!(e.code, ErrorCode::VersionMismatch);
        assert_eq!(
            e.details.unwrap(),
            json!({"adapter_protocol": 7, "supported": [1]})
        );
        let e = map(AdapterFailure::MethodNotSupported { method: "M".into() });
        assert_eq!(e.code, ErrorCode::MethodNotSupported);
        let e = map(AdapterFailure::Rpc {
            code: -32001,
            message: "gone".into(),
            data: None,
        });
        assert_eq!(e.code, ErrorCode::NodeNotFound);
        assert_eq!(
            e.details.unwrap(),
            json!({"code": -32001, "message": "gone"})
        );
        let e = map(AdapterFailure::Rpc {
            code: -32602,
            message: "bad".into(),
            data: Some(json!([1])),
        });
        assert_eq!(e.code, ErrorCode::AdapterError);
        assert_eq!(
            e.details.unwrap(),
            json!({"code": -32602, "message": "bad", "data": [1]})
        );
        let e = map(AdapterFailure::Protocol {
            message: "oops".into(),
        });
        assert_eq!(e.code, ErrorCode::AdapterError);
        assert_eq!(
            e.details.unwrap(),
            json!({"reason": "protocol_error", "message": "oops"})
        );
        let e = map(AdapterFailure::Timeout);
        assert_eq!(e.code, ErrorCode::Timeout);
        assert_eq!(e.details.unwrap(), json!({"timeout_ms": 1234}));
        // A disconnect with the application still running is adapter_not_connected ...
        let e = map(AdapterFailure::Disconnected);
        assert_eq!(e.code, ErrorCode::AdapterNotConnected);
        // ... and app_exited once the application is gone.
        f.shared.set_phase(Phase::Exited {
            exit_code: Some(3),
            signal: None,
        });
        let e = map(AdapterFailure::Disconnected);
        assert_eq!(e.code, ErrorCode::AppExited);
        assert_eq!(e.details.unwrap()["exit_code"], 3);
    }

    #[test]
    fn log_truncates_messages_and_stops_at_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adapter.log");
        let mut log = AdapterLog::new(path.clone(), 10_000);
        log.message("->", &vec![b'a'; 10_000_000][..LOG_MSG_BYTES + 100]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&"a".repeat(LOG_MSG_BYTES)));
        assert!(!text.contains(&"a".repeat(LOG_MSG_BYTES + 1)));
        assert!(text.contains("truncated, 4196 bytes in total"));
        for i in 0..400 {
            log.message("<-", format!("message number {i}").as_bytes());
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.len() as u64 <= 10_000, "{} bytes", text.len());
        assert_eq!(text.matches("log limit reached").count(), 1);
        assert!(text.trim_end().ends_with("further entries are dropped"));
        let size = text.len();
        log.event("more");
        assert_eq!(std::fs::read_to_string(&path).unwrap().len(), size);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn the_log_is_not_created_before_the_first_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adapter.log");
        let _log = AdapterLog::new(path.clone(), 1000);
        assert!(!path.exists());
    }

    // ---- Log.subscribe and Log.entryAdded (doc/phase5.md §6.4) -------------------------------

    const LOG_METHODS: [&str; 3] = ["Application.getInfo", "Scene.getTree", "Log.subscribe"];

    fn entry(frame: u64, level: &str, message: &str) -> Value {
        json!({"jsonrpc": "2.0", "method": "Log.entryAdded",
            "params": {"frame": frame, "level": level, "message": message}})
    }

    impl Fixture {
        /// An adapter that lists `Log.subscribe`; it has read the subscription request (id 2)
        /// but not answered it.
        fn subscribing(&self) -> Fake {
            let mut f = self.connect();
            assert_eq!(f.read_msg()["id"], 1);
            f.send(&info_result(1, 1, &LOG_METHODS));
            let req = f.read_msg();
            assert_eq!(
                (req["id"].as_u64(), req["method"].as_str()),
                (Some(2), Some("Log.subscribe"))
            );
            assert_eq!(req["params"], json!({}));
            self.wait_state(AdapterState::Connected);
            f
        }

        /// Wait until the buffer holds an entry with `seq` and return the messages.
        fn wait_seq(&self, seq: u64) -> Vec<String> {
            let g = self
                .shared
                .wait_for(self.shared.lock(), WAIT, |i| i.logbuf.last_seq() >= seq);
            assert!(g.logbuf.last_seq() >= seq, "no entry {seq}");
            g.logbuf
                .query(0, logbuf::Level::Debug, 100)
                .entries
                .iter()
                .map(|e| e.message.clone())
                .collect()
        }
    }

    #[test]
    fn the_subscription_is_sent_before_the_adapter_is_connected() {
        let f = fixture();
        let mut fake = f.connect();
        assert_eq!(fake.read_msg()["id"], 1);
        assert!(!f.shared.lock().logbuf.activated());
        fake.send(&info_result(1, 1, &LOG_METHODS));
        let status = f.wait_state(AdapterState::Connected);
        // By the time `connected` is visible the subscription was queued and marked.
        {
            let g = f.shared.lock();
            assert!(g.logbuf.activated());
            assert_eq!(g.logbuf.subscription(), &logbuf::Subscription::Requested);
        }
        assert_eq!(status.info.unwrap().methods.unwrap().len(), 3);
        let req = fake.read_msg();
        assert_eq!(req["method"], "Log.subscribe");
        assert_eq!(req["params"], json!({}));
        fake.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": {"frame": 3}}));
        let g = f.shared.wait_for(f.shared.lock(), WAIT, |i| {
            i.logbuf.subscription() == &logbuf::Subscription::Active
        });
        assert_eq!(g.logbuf.subscription(), &logbuf::Subscription::Active);
    }

    #[test]
    fn no_subscription_without_the_method() {
        let f = fixture();
        let mut fake = f.connected(&ALL_METHODS);
        // Another request is the first thing the adapter sees.
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            assert_eq!(req["method"], "Scene.getTree");
            fake.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": 1}));
            assert_eq!(t.join().unwrap().unwrap(), json!(1));
        });
        let g = f.shared.lock();
        assert!(!g.logbuf.activated());
        assert_eq!(g.logbuf.subscription(), &logbuf::Subscription::None);
    }

    #[test]
    fn entries_are_stored_in_order_with_seq_and_time() {
        let f = fixture();
        let mut fake = f.subscribing();
        fake.send(&json!({"jsonrpc": "2.0", "id": 2, "result": {"frame": 0}}));
        fake.send(&entry(1, "info", "first"));
        fake.send(&json!({"jsonrpc": "2.0", "method": "Log.entryAdded",
            "params": {"frame": 9, "level": "error", "message": "second", "dropped": 3}}));
        assert_eq!(f.wait_seq(2), ["first", "second"]);
        let g = f.shared.lock();
        let q = g.logbuf.query(0, logbuf::Level::Debug, 10);
        assert_eq!(q.entries.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(q.entries[1].dropped, Some(3));
        assert_eq!(q.entries[1].level, logbuf::Level::Error);
        assert!(q.entries[0].time_ms > 1_600_000_000_000);
        assert_eq!(g.logbuf.subscription(), &logbuf::Subscription::Active);
    }

    #[test]
    fn a_malformed_entry_is_dropped_and_the_connection_stays() {
        let f = fixture();
        let mut fake = f.subscribing();
        for bad in [
            json!({"jsonrpc": "2.0", "method": "Log.entryAdded"}),
            json!({"jsonrpc": "2.0", "method": "Log.entryAdded", "params": [1]}),
            json!({"jsonrpc": "2.0", "method": "Log.entryAdded",
                "params": {"frame": 1, "level": "loud", "message": "m"}}),
            json!({"jsonrpc": "2.0", "method": "Log.entryAdded",
                "params": {"frame": 1, "level": "info", "message": "m", "dropped": 0}}),
        ] {
            fake.send(&bad);
        }
        fake.send(&entry(2, "warn", "good"));
        assert_eq!(f.wait_seq(1), ["good"]);
        assert_eq!(f.status().state, AdapterState::Connected);
        let log = std::fs::read_to_string(&f.shared.paths.adapter_log).unwrap();
        assert_eq!(log.matches("ignored a malformed Log.entryAdded").count(), 4);
        assert!(log.contains("params is not an object"));
        assert!(log.contains("level is not one of"));
        assert!(log.contains("dropped is not an integer >= 1"));
    }

    #[test]
    fn an_entry_before_the_subscription_is_ignored() {
        let f = fixture();
        let mut fake = f.connect();
        fake.read_msg();
        // Before the handshake finished there is no subscription ...
        fake.send(&entry(0, "info", "too early"));
        fake.send(&info_result(1, 1, &ALL_METHODS));
        f.wait_state(AdapterState::Connected);
        // ... and an adapter that does not list Log.subscribe never gets one.
        fake.send(&entry(0, "info", "not listed"));
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            fake.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": 1}));
            assert_eq!(t.join().unwrap().unwrap(), json!(1));
        });
        assert_eq!(f.shared.lock().logbuf.last_seq(), 0);
        assert_eq!(f.status().state, AdapterState::Connected);
    }

    #[test]
    fn entry_lines_are_not_written_to_adapter_log_but_the_rest_is() {
        let f = fixture();
        let mut fake = f.subscribing();
        fake.send(&json!({"jsonrpc": "2.0", "id": 2, "result": {"frame": 0}}));
        fake.send(&entry(1, "info", "secret-entry-text"));
        fake.send(&json!({"jsonrpc": "2.0", "method": "Log.other", "params": {"a": "other-note"}}));
        f.wait_seq(1);
        // Order on the wire: the entry came before the other notification, so once a request
        // that follows is answered, both lines were processed.
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            fake.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": 1}));
            t.join().unwrap().unwrap();
        });
        let log = std::fs::read_to_string(&f.shared.paths.adapter_log).unwrap();
        assert!(!log.contains("Log.entryAdded"), "{log}");
        assert!(!log.contains("secret-entry-text"), "{log}");
        assert!(
            log.lines()
                .any(|l| l.contains(" -> ") && l.contains("\"method\":\"Log.subscribe\"")),
            "{log}"
        );
        assert!(
            log.lines()
                .any(|l| l.contains(" <- ") && l.contains("\"result\":{\"frame\":0}")),
            "{log}"
        );
        assert!(log.contains("log subscription active"));
        // Every other notification is still logged and otherwise ignored.
        assert!(log.contains("Log.other"), "{log}");
        assert_eq!(f.shared.lock().logbuf.last_seq(), 1);
    }

    #[test]
    fn a_failed_subscription_is_recorded() {
        let f = fixture();
        let mut fake = f.subscribing();
        fake.send(&json!({"jsonrpc": "2.0", "id": 2,
            "error": {"code": -32601, "message": "no logs here", "data": {"a": 1}}}));
        // An entry after the error is ignored.
        fake.send(&entry(1, "info", "unsolicited"));
        let g = f.shared.wait_for(f.shared.lock(), WAIT, |i| {
            matches!(i.logbuf.subscription(), logbuf::Subscription::Failed(_))
        });
        assert_eq!(
            g.logbuf.subscription(),
            &logbuf::Subscription::Failed(
                json!({"code": -32601, "message": "no logs here", "data": {"a": 1}})
            )
        );
        assert!(g.logbuf.activated());
        drop(g);
        let log = std::fs::read_to_string(&f.shared.paths.adapter_log).unwrap();
        assert!(log.contains("log subscription failed with error -32601: no logs here"));
        assert_eq!(f.status().state, AdapterState::Connected);
        // Order on the wire: once this request is answered the entry line was processed.
        std::thread::scope(|s| {
            let t = s.spawn(|| f.handle.request("Scene.getTree", json!({}), deadline(8000)));
            let req = fake.read_msg();
            fake.send(&json!({"jsonrpc": "2.0", "id": req["id"], "result": 1}));
            t.join().unwrap().unwrap();
        });
        assert_eq!(f.shared.lock().logbuf.last_seq(), 0);
    }

    #[test]
    fn entries_survive_a_disconnect_and_numbering_continues_on_a_new_connection() {
        let f = fixture();
        let mut fake = f.subscribing();
        fake.send(&json!({"jsonrpc": "2.0", "id": 2, "result": {"frame": 0}}));
        fake.send(&entry(1, "info", "one"));
        fake.send(&entry(2, "info", "two"));
        f.wait_seq(2);
        drop(fake);
        f.wait_state(AdapterState::Closed);
        {
            let g = f.shared.lock();
            // The connection's subscription is gone, the buffer and `activated` are not.
            assert_eq!(g.logbuf.subscription(), &logbuf::Subscription::None);
            assert!(g.logbuf.activated());
            assert_eq!(g.logbuf.last_seq(), 2);
        }
        let mut again = f.subscribing();
        again.send(&json!({"jsonrpc": "2.0", "id": 2, "result": {"frame": 0}}));
        again.send(&entry(1, "info", "three"));
        assert_eq!(f.wait_seq(3), ["one", "two", "three"]);
    }
}
