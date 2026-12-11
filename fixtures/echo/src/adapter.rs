//! Minimal Debug Protocol 1 adapter for the echo fixture (doc/debug-protocol.md). It is the
//! reference implementation the supervisor tests run against: it implements the six methods
//! (and, with `--adapter-ext`, the optional methods of doc/phase5.md §6), speaks to a Unix
//! socket named by `SCRYPORT_DEBUG_SOCKET`, and can misbehave on request.
//!
//! The adapter has no threads. The application calls [`Adapter::poll`] once per frame. The
//! frame counter is the number of `poll` calls (incremented at the start of `poll`).
//! `Renderer.waitFrames` counts polls after the one that read the request: a request read in
//! the poll whose frame is `k` is answered in the poll whose frame is `k + count`, never earlier.
//!
//! # Fault flags
//!
//! `--adapter-fault KIND@N` makes the adapter misbehave on the N-th request line received on
//! the connection (N >= 1; request 1 is the handshake; blank lines are not counted; every
//! other non-blank line is counted, valid or not). The flag may be repeated with different N.
//! If two faults name the same N the first one given wins.
//!
//! * `bad-json`: write `{not json` and a newline instead of the response.
//! * `oversize`: instead of the response, stream unterminated `x` bytes across polls until a
//!   send fails (never a newline), so the test does not depend on the supervisor's cap. The
//!   adapter answers nothing else afterwards.
//! * `bad-response`: write `{"jsonrpc":"2.0","id":<id>}`, with neither `result` nor `error`.
//! * `unknown-id`: answer with a valid result whose id is `<id> + 1000000`.
//! * `disconnect`: close the socket instead of answering and become inert.
//! * `stall`: from this request on `poll` returns at once without reading or writing (the
//!   frame counter still advances; responses queued earlier in the same poll are flushed).
//!   `stall@1` is "does not answer the handshake".
//! * `notify`: send `{"jsonrpc":"2.0","method":"Log.message","params":{}}` and then the normal
//!   response.
//!
//! Two more faults count only the `Renderer.captureFrame` requests (the N-th of them), not all
//! requests, and do not apply to other methods:
//!
//! * `frame-short@N`: write `width * height * 4 - 1` bytes but report `width` and `height`.
//! * `frame-missing@N`: answer without writing the file.
//!
//! For `waitFrames` the faults `bad-json`, `bad-response`, `unknown-id` and `notify` apply
//! when the delayed response is written. `disconnect`, `stall` and `oversize` take effect when
//! the request is read.
//!
//! Other flags: `--adapter-protocol N` reports protocol N in the handshake, `--adapter-hide
//! METHOD` leaves a method out of `methods` (calling it answers -32601; `Application.getInfo`
//! cannot be hidden); `--adapter-ext` lists `Renderer.captureFrame`, `Input.dispatchEvent` and
//! `Log.subscribe` as well (without it echo lists the six methods of Phase 2); `--adapter-nodes N` and
//! `--adapter-odd-nodes` are handled by the application's scene. The frame of
//! `Renderer.captureFrame` comes from [`AppView::frame`], and the events of
//! `Input.dispatchEvent` are returned by [`Adapter::poll`], in order, for the application to act on.
//!
//! # Logs
//!
//! The application hands log entries to [`Adapter::log`]; they are queued whether or not
//! `Log.subscribe` was received (doc/phase5.md §6.4). The queue holds 1,000 entries: an entry
//! that does not fit is discarded and counted, and the count rides on the next entry that is
//! queued as `dropped`. A message is cut to 65,536 bytes at a UTF-8 boundary plus U+2026. After
//! the `Log.subscribe` response, each poll sends at most 256 queued entries as `Log.entryAdded`
//! notifications, and none while 1 MiB or more of output is unsent.
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Instant;

pub const PROTOCOL: u32 = 1;
pub const ENV_SOCKET: &str = "SCRYPORT_DEBUG_SOCKET";
pub const METHODS: [&str; 9] = [
    "Application.getInfo",
    "Runtime.getState",
    "Scene.getTree",
    "Scene.getNode",
    "Renderer.getMetrics",
    "Renderer.waitFrames",
    "Renderer.captureFrame",
    "Input.dispatchEvent",
    "Log.subscribe",
];
/// The methods of `METHODS` that are listed only with `--adapter-ext`.
const EXT_METHODS: [&str; 3] = [
    "Renderer.captureFrame",
    "Input.dispatchEvent",
    "Log.subscribe",
];
/// The log queue holds at most this many entries (doc/phase5.md §6.4).
const MAX_LOG_QUEUE: usize = 1000;
/// Log entries sent per poll at most.
const MAX_LOGS_PER_POLL: usize = 256;
/// No log entry is sent while this many bytes are unsent.
const LOG_BACKLOG_LIMIT: usize = 1024 * 1024;
/// Longest log message in bytes, before the ellipsis.
const MAX_LOG_MESSAGE: usize = 65_536;
/// The most pixels of a frame (doc/phase5.md §6.3).
const MAX_FRAME_PIXELS: u64 = 1 << 26;
/// The most events of one `Input.dispatchEvent` (doc/phase5.md §6.5).
const MAX_EVENTS: usize = 64;
const ADAPTER_NAME: &str = "scryport-echo-adapter";
const APP_NAME: &str = "scryport-echo";
const VERSION: &str = "0.1.0";
/// Longest accepted request line, as in the protocol's message cap.
const MAX_LINE: usize = 16 * 1024 * 1024;
/// Largest backlog of unsent responses before the adapter gives up on the connection.
const MAX_WRITE_BACKLOG: usize = 64 * 1024 * 1024;
/// Bytes read per poll at most, so a flooding peer cannot hold the frame.
const MAX_READ_PER_POLL: usize = 1024 * 1024;
const METRIC_WINDOW: usize = 60;
const MAX_WAIT_FRAMES: u64 = 600;
const UNKNOWN_ID_OFFSET: i64 = 1_000_000;

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;
const ERR_APP_FAILED: i64 = -32000;
const ERR_NODE_NOT_FOUND: i64 = -32001;
/// The message of the `-32000` error that replaces a response over `MAX_LINE`.
const RESULT_TOO_LARGE: &str = "result exceeds the 16 MiB message limit";

type Rpc = Result<Value, (i64, String)>;

fn rpc_err<T>(code: i64, msg: impl Into<String>) -> Result<T, (i64, String)> {
    Err((code, msg.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    BadJson,
    Oversize,
    BadResponse,
    UnknownId,
    Disconnect,
    Stall,
    Notify,
    /// Only for `Renderer.captureFrame`: a file one byte short.
    FrameShort,
    /// Only for `Renderer.captureFrame`: no file.
    FrameMissing,
}

impl FaultKind {
    /// The faults that count `Renderer.captureFrame` requests only.
    fn is_frame_fault(self) -> bool {
        matches!(self, FaultKind::FrameShort | FaultKind::FrameMissing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    pub at: u64,
}

/// Parse `KIND@N` (the value of `--adapter-fault`).
pub fn parse_fault(s: &str) -> Result<Fault, String> {
    let bad = || format!("invalid --adapter-fault '{s}' (expected KIND@N, N >= 1)");
    let (kind, n) = s.split_once('@').ok_or_else(bad)?;
    let kind = match kind {
        "bad-json" => FaultKind::BadJson,
        "oversize" => FaultKind::Oversize,
        "bad-response" => FaultKind::BadResponse,
        "unknown-id" => FaultKind::UnknownId,
        "disconnect" => FaultKind::Disconnect,
        "stall" => FaultKind::Stall,
        "notify" => FaultKind::Notify,
        "frame-short" => FaultKind::FrameShort,
        "frame-missing" => FaultKind::FrameMissing,
        _ => {
            return Err(format!(
                "unknown fault kind '{kind}' in --adapter-fault '{s}'"
            ));
        }
    };
    let at: u64 = n.parse().map_err(|_| bad())?;
    if at == 0 {
        return Err(bad());
    }
    Ok(Fault { kind, at })
}

/// Validate the value of `--adapter-hide`.
pub fn parse_hidden(s: &str) -> Result<String, String> {
    if s == "Application.getInfo" {
        return Err("--adapter-hide cannot hide Application.getInfo".into());
    }
    if !METHODS.contains(&s) {
        return Err(format!("unknown method '{s}' in --adapter-hide"));
    }
    Ok(s.to_string())
}

#[derive(Debug, Clone)]
pub struct Config {
    pub protocol: u32,
    pub hidden: Vec<String>,
    pub faults: Vec<Fault>,
    /// `--adapter-ext`: also implement the optional methods of doc/phase5.md.
    pub ext: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            protocol: PROTOCOL,
            hidden: Vec::new(),
            faults: Vec::new(),
            ext: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// One scene node as the application exposes it.
#[derive(Debug, Clone)]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub parent: Option<String>,
    pub label: Option<String>,
    pub visible: bool,
    pub bounds: Option<Bounds>,
    /// Raw `bounds` JSON of a test node (it may be malformed); sent instead of `bounds`.
    pub bounds_json: Option<Value>,
    pub props: Option<Value>,
}

impl Node {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("type".into(), json!(self.kind));
        m.insert("parent".into(), json!(self.parent));
        if let Some(l) = &self.label {
            m.insert("label".into(), json!(l));
        }
        m.insert("visible".into(), json!(self.visible));
        if let Some(raw) = &self.bounds_json {
            m.insert("bounds".into(), raw.clone());
        } else if let Some(b) = &self.bounds {
            m.insert(
                "bounds".into(),
                json!({"x": b.x, "y": b.y, "width": b.width, "height": b.height}),
            );
        }
        if let Some(p) = &self.props {
            m.insert("props".into(), p.clone());
        }
        Value::Object(m)
    }
}

/// What the adapter reads from the application, once per request.
pub trait AppView {
    fn state(&self) -> Value;
    /// All scene nodes in pre-order (a parent before its descendants).
    fn nodes(&self) -> Vec<Node>;
    /// The frame the application rendered: width, height and RGBA8 pixels (`Renderer.captureFrame`).
    fn frame(&self) -> Option<(u32, u32, Vec<u8>)> {
        None
    }
}

#[derive(Debug, Default)]
struct TreeParams {
    root: Option<String>,
    depth: Option<u64>,
    limit: Option<u64>,
    kind: Option<String>,
    label: Option<String>,
}

fn opt_str(p: &Map<String, Value>, key: &str) -> Result<Option<String>, (i64, String)> {
    match p.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => rpc_err(ERR_INVALID_PARAMS, format!("'{key}' must be a string")),
    }
}

fn opt_positive(p: &Map<String, Value>, key: &str) -> Result<Option<u64>, (i64, String)> {
    match p.get(key) {
        None => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 => Ok(Some(n)),
            _ => rpc_err(
                ERR_INVALID_PARAMS,
                format!("'{key}' must be a positive integer"),
            ),
        },
    }
}

fn params_object(params: &Value) -> Result<Map<String, Value>, (i64, String)> {
    match params {
        Value::Null => Ok(Map::new()),
        Value::Object(m) => Ok(m.clone()),
        _ => rpc_err(ERR_INVALID_PARAMS, "params must be an object"),
    }
}

fn tree_params(params: &Value) -> Result<TreeParams, (i64, String)> {
    let p = params_object(params)?;
    Ok(TreeParams {
        root: opt_str(&p, "root")?,
        depth: opt_positive(&p, "depth")?,
        limit: opt_positive(&p, "limit")?,
        kind: opt_str(&p, "type")?,
        label: opt_str(&p, "label")?,
    })
}

/// `Scene.getTree`: returns the node objects and the `truncated` flag.
fn build_tree(nodes: &[Node], p: &TreeParams) -> Result<(Vec<Value>, bool), (i64, String)> {
    let index: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut tops = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        match n.parent.as_deref().and_then(|pid| index.get(pid)) {
            Some(&pi) => children[pi].push(i),
            None => tops.push(i),
        }
    }
    // Pre-order walk. `dist` is the distance from the origin: the root node is at 0, or with
    // no root the top-level nodes are at 1 (the origin is a virtual top node).
    let mut stack: Vec<(usize, u64)> = match &p.root {
        Some(r) => match index.get(r.as_str()) {
            Some(&i) => vec![(i, 0)],
            None => return rpc_err(ERR_NODE_NOT_FOUND, format!("no node '{r}'")),
        },
        None => tops.iter().rev().map(|&i| (i, 1)).collect(),
    };
    let mut out = Vec::new();
    let mut truncated = false;
    while let Some((i, dist)) = stack.pop() {
        let n = &nodes[i];
        let matches = p.kind.as_ref().is_none_or(|t| *t == n.kind)
            && p.label
                .as_ref()
                .is_none_or(|l| n.label.as_ref().is_some_and(|nl| nl.contains(l.as_str())));
        let at_limit = p.depth.is_some_and(|d| dist >= d);
        if matches {
            if p.limit.is_some_and(|l| out.len() as u64 >= l) {
                truncated = true;
                break;
            }
            let mut v = n.to_json();
            if at_limit
                && !children[i].is_empty()
                && let Some(m) = v.as_object_mut()
            {
                m.insert("child_count".into(), json!(children[i].len()));
            }
            out.push(v);
        }
        if !at_limit {
            stack.extend(children[i].iter().rev().map(|&c| (c, dist + 1)));
        }
    }
    Ok((out, truncated))
}

/// An integer field that fits 32 bits.
fn int32_field(e: &Map<String, Value>, key: &str) -> Result<(), String> {
    match e.get(key).and_then(Value::as_i64) {
        Some(n) if i32::try_from(n).is_ok() => Ok(()),
        _ => Err(format!("'{key}' must be a 32-bit integer")),
    }
}

/// The shape of one event of `Input.dispatchEvent` (doc/phase5.md §6.5): its type, the fields of
/// that type with their JSON types, and the button names. Unknown fields are ignored.
fn check_event(e: &Value) -> Result<(), String> {
    let Some(e) = e.as_object() else {
        return Err("must be an object".into());
    };
    let Some(kind) = e.get("type").and_then(Value::as_str) else {
        return Err("'type' must be a string".into());
    };
    let string_field = |key: &str| match e.get(key) {
        Some(Value::String(_)) => Ok(()),
        _ => Err(format!("'{key}' must be a string")),
    };
    let button = || match e.get("button").and_then(Value::as_str) {
        Some("left" | "middle" | "right") => Ok(()),
        _ => Err("'button' must be left, middle or right".to_string()),
    };
    match kind {
        "pointer_move" => {
            int32_field(e, "x")?;
            int32_field(e, "y")
        }
        "pointer_down" | "pointer_up" => {
            int32_field(e, "x")?;
            int32_field(e, "y")?;
            button()
        }
        "wheel" => {
            for k in ["x", "y", "dx", "dy"] {
                int32_field(e, k)?;
            }
            Ok(())
        }
        "key_down" | "key_up" => string_field("key"),
        "text" => string_field("text"),
        other => Err(format!("unknown type '{other}'")),
    }
}

struct Pending {
    due: u64,
    id: Value,
    fault: Option<FaultKind>,
}

enum SendError {
    WouldBlock,
    Closed,
}

/// `send(2)` with `MSG_NOSIGNAL`, retrying on EINTR.
fn send_some(fd: RawFd, data: &[u8]) -> Result<usize, SendError> {
    loop {
        // SAFETY: `data` is a valid readable slice of `data.len()` bytes and `fd` is the open
        // descriptor of the caller's UnixStream.
        let n = unsafe { libc::send(fd, data.as_ptr().cast(), data.len(), libc::MSG_NOSIGNAL) };
        if n > 0 {
            return Ok(n as usize);
        }
        if n == 0 {
            return Err(SendError::WouldBlock);
        }
        let e = io::Error::last_os_error();
        match e.kind() {
            io::ErrorKind::Interrupted => {}
            io::ErrorKind::WouldBlock => return Err(SendError::WouldBlock),
            _ => return Err(SendError::Closed),
        }
    }
}

/// One non-blocking, close-on-exec `connect(2)` attempt; `None` if it does not succeed at once.
fn connect_nonblocking(path: &Path) -> Option<UnixStream> {
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: an all-zero sockaddr_un is a valid value (plain integers and a byte array).
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.is_empty() || bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
        return None;
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = *src as libc::c_char;
    }
    // SAFETY: plain socket(2) call with constant arguments.
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` was just returned by socket(2) and nothing else owns it.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: `addr` is a fully initialised sockaddr_un and the length is its size.
    let rc = unsafe {
        libc::connect(
            owned.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        )
    };
    (rc == 0).then(|| UnixStream::from(owned))
}

pub struct Adapter {
    sock: Option<UnixStream>,
    cfg: Config,
    frame: u64,
    requests: u64,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    wpos: usize,
    pending: Vec<Pending>,
    intervals: VecDeque<f64>,
    last_poll: Option<Instant>,
    stalled: bool,
    oversizing: bool,
    /// `Renderer.captureFrame` requests received (the unit of the frame faults).
    frame_requests: u64,
    /// Events of `Input.dispatchEvent` accepted and not yet returned by `poll`.
    delivered: Vec<Value>,
    /// Log entries waiting to be sent (at most `MAX_LOG_QUEUE`).
    log_queue: VecDeque<LogItem>,
    /// Entries discarded since the last one that was queued.
    log_dropped: u64,
    /// `Log.subscribe` was answered.
    log_subscribed: bool,
}

/// A queued log entry.
struct LogItem {
    frame: u64,
    level: String,
    message: String,
    dropped: Option<u64>,
}

/// `message` cut to `MAX_LOG_MESSAGE` bytes at a character boundary, plus U+2026.
fn cut_message(message: &str) -> String {
    if message.len() <= MAX_LOG_MESSAGE {
        return message.to_string();
    }
    let mut end = MAX_LOG_MESSAGE;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", &message[..end])
}

impl Adapter {
    /// Connect to `SCRYPORT_DEBUG_SOCKET` once. `None` when it is unset or empty (no socket is
    /// created) or the connection cannot be made (no retry).
    pub fn connect_from_env(cfg: Config) -> Option<Adapter> {
        Adapter::connect_opt(std::env::var_os(ENV_SOCKET), cfg)
    }

    fn connect_opt(path: Option<OsString>, cfg: Config) -> Option<Adapter> {
        let path = path.filter(|p| !p.is_empty())?;
        Adapter::connect_path(Path::new(&path), cfg)
    }

    fn connect_path(path: &Path, cfg: Config) -> Option<Adapter> {
        let sock = connect_nonblocking(path)?;
        Some(Adapter {
            sock: Some(sock),
            cfg,
            frame: 0,
            requests: 0,
            rbuf: Vec::new(),
            wbuf: Vec::new(),
            wpos: 0,
            pending: Vec::new(),
            intervals: VecDeque::new(),
            last_poll: None,
            stalled: false,
            oversizing: false,
            frame_requests: 0,
            delivered: Vec::new(),
            log_queue: VecDeque::new(),
            log_dropped: 0,
            log_subscribed: false,
        })
    }

    /// Hand a log entry (`level` is debug, info, warn or error) to the adapter. Nothing happens
    /// without `--adapter-ext`, when `Log.subscribe` is hidden or when the connection is gone.
    pub fn log(&mut self, level: &str, message: &str) {
        if self.sock.is_none() || !self.implements("Log.subscribe") {
            return;
        }
        if self.log_queue.len() >= MAX_LOG_QUEUE {
            self.log_dropped += 1;
            return;
        }
        self.log_queue.push_back(LogItem {
            frame: self.frame,
            level: level.to_string(),
            message: cut_message(message),
            dropped: (self.log_dropped > 0).then_some(self.log_dropped),
        });
        self.log_dropped = 0;
    }

    /// Send queued entries as `Log.entryAdded` after the subscription was answered.
    fn send_logs(&mut self) {
        if !self.log_subscribed || self.backlog() >= LOG_BACKLOG_LIMIT {
            return;
        }
        for _ in 0..MAX_LOGS_PER_POLL {
            let Some(item) = self.log_queue.pop_front() else {
                return;
            };
            let mut params = json!({
                "frame": item.frame,
                "level": item.level,
                "message": item.message,
            });
            if let (Some(d), Some(o)) = (item.dropped, params.as_object_mut()) {
                o.insert("dropped".into(), json!(d));
            }
            self.queue(&json!({"jsonrpc": "2.0", "method": "Log.entryAdded", "params": params}));
        }
    }

    /// Bytes queued for the supervisor and not yet sent.
    fn backlog(&self) -> usize {
        self.wbuf.len() - self.wpos
    }

    /// Call once per frame. Reads requests, answers them (and the `waitFrames` requests that are
    /// due) and writes what the socket accepts. Never blocks. Returns the events of the
    /// `Input.dispatchEvent` requests answered in this call, in order: the application handles
    /// them as input.
    pub fn poll(&mut self, view: &dyn AppView) -> Vec<Value> {
        self.poll_at(view, Instant::now())
    }

    fn poll_at(&mut self, view: &dyn AppView, now: Instant) -> Vec<Value> {
        if self.sock.is_none() {
            return Vec::new();
        }
        self.frame += 1;
        if let Some(prev) = self.last_poll.replace(now) {
            if self.intervals.len() == METRIC_WINDOW {
                self.intervals.pop_front();
            }
            self.intervals
                .push_back(now.duration_since(prev).as_secs_f64() * 1000.0);
        }
        if self.stalled {
            return Vec::new();
        }
        self.read_available();
        self.process_lines(view);
        self.answer_due();
        self.send_logs();
        self.flush();
        if self.oversizing {
            self.stream_oversize();
        }
        std::mem::take(&mut self.delivered)
    }

    fn close(&mut self) {
        self.sock = None;
        self.rbuf.clear();
        self.wbuf.clear();
        self.wpos = 0;
        self.pending.clear();
    }

    fn read_available(&mut self) {
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0;
        while total < MAX_READ_PER_POLL {
            let Some(s) = self.sock.as_mut() else { return };
            match s.read(&mut buf) {
                Ok(0) => return self.close(),
                Ok(n) => {
                    total += n;
                    self.rbuf.extend_from_slice(&buf[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return self.close(),
            }
        }
    }

    fn process_lines(&mut self, view: &dyn AppView) {
        let mut lines = Vec::new();
        let mut start = 0;
        while let Some(off) = self.rbuf[start..].iter().position(|&b| b == b'\n') {
            lines.push(self.rbuf[start..start + off].to_vec());
            start += off + 1;
        }
        self.rbuf.drain(..start);
        if self.rbuf.len() > MAX_LINE {
            return self.close();
        }
        for line in lines {
            if self.sock.is_none() || self.stalled || self.oversizing {
                break;
            }
            if !line.is_empty() {
                self.handle_line(&line, view);
            }
        }
    }

    fn handle_line(&mut self, line: &[u8], view: &dyn AppView) {
        self.requests += 1;
        let fault = self
            .cfg
            .faults
            .iter()
            .find(|f| !f.kind.is_frame_fault() && f.at == self.requests)
            .map(|f| f.kind);
        match fault {
            Some(FaultKind::Disconnect) => return self.close(),
            Some(FaultKind::Stall) => {
                self.stalled = true;
                return;
            }
            Some(FaultKind::Oversize) => {
                self.oversizing = true;
                return;
            }
            _ => {}
        }
        let Ok(msg) = serde_json::from_slice::<Value>(line) else {
            return self.respond(Value::Null, rpc_err(ERR_PARSE, "parse error"), fault);
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str);
        let valid =
            msg.is_object() && msg.get("jsonrpc") == Some(&json!("2.0")) && method.is_some();
        let (Some(method), true) = (method, valid) else {
            let id = id.unwrap_or(Value::Null);
            return self.respond(id, rpc_err(ERR_INVALID_REQUEST, "invalid request"), fault);
        };
        let Some(id) = id else {
            return; // a notification gets no response
        };
        let params = msg.get("params").unwrap_or(&Value::Null);
        if method == "Renderer.waitFrames" && self.implements(method) {
            match self.wait_count(params) {
                Ok(count) => self.pending.push(Pending {
                    due: self.frame + count,
                    id,
                    fault,
                }),
                Err(e) => self.respond(id, Err(e), fault),
            }
            return;
        }
        let result = self.dispatch(method, params, view);
        self.respond(id, result, fault);
    }

    fn implements(&self, method: &str) -> bool {
        METHODS.contains(&method)
            && !self.cfg.hidden.iter().any(|h| h == method)
            && (self.cfg.ext || !EXT_METHODS.contains(&method))
    }

    fn wait_count(&self, params: &Value) -> Result<u64, (i64, String)> {
        let p = params_object(params)?;
        match p.get("count").and_then(Value::as_u64) {
            Some(n) if (1..=MAX_WAIT_FRAMES).contains(&n) => Ok(n),
            _ => rpc_err(
                ERR_INVALID_PARAMS,
                format!("'count' must be an integer from 1 to {MAX_WAIT_FRAMES}"),
            ),
        }
    }

    fn dispatch(&mut self, method: &str, params: &Value, view: &dyn AppView) -> Rpc {
        if !self.implements(method) {
            return rpc_err(ERR_METHOD_NOT_FOUND, format!("method not found: {method}"));
        }
        match method {
            "Application.getInfo" => Ok(json!({
                "protocol": self.cfg.protocol,
                "adapter": {"name": ADAPTER_NAME, "version": VERSION},
                "app": {"name": APP_NAME, "version": VERSION},
                "methods": METHODS
                    .iter()
                    .filter(|m| self.implements(m))
                    .collect::<Vec<_>>(),
            })),
            "Runtime.getState" => Ok(json!({"frame": self.frame, "state": view.state()})),
            "Scene.getTree" => {
                let p = tree_params(params)?;
                let (nodes, truncated) = build_tree(&view.nodes(), &p)?;
                Ok(json!({"frame": self.frame, "nodes": nodes, "truncated": truncated}))
            }
            "Scene.getNode" => {
                let p = params_object(params)?;
                let Some(id) = p.get("id").and_then(Value::as_str) else {
                    return rpc_err(ERR_INVALID_PARAMS, "'id' must be a string");
                };
                match view.nodes().iter().find(|n| n.id == id) {
                    Some(n) => Ok(json!({"frame": self.frame, "node": n.to_json()})),
                    None => rpc_err(ERR_NODE_NOT_FOUND, format!("no node '{id}'")),
                }
            }
            "Renderer.getMetrics" => Ok(self.metrics()),
            "Renderer.captureFrame" => self.capture_frame(params, view),
            "Input.dispatchEvent" => self.dispatch_event(params),
            "Log.subscribe" => {
                params_object(params)?;
                self.log_subscribed = true;
                Ok(json!({"frame": self.frame}))
            }
            _ => rpc_err(ERR_METHOD_NOT_FOUND, format!("method not found: {method}")),
        }
    }

    /// `Renderer.captureFrame` (doc/phase5.md §6.3): write the application's frame as raw RGBA8
    /// to `params.path`, which must not exist yet.
    fn capture_frame(&mut self, params: &Value, view: &dyn AppView) -> Rpc {
        self.frame_requests += 1;
        let fault = self
            .cfg
            .faults
            .iter()
            .find(|f| f.kind.is_frame_fault() && f.at == self.frame_requests)
            .map(|f| f.kind);
        let p = params_object(params)?;
        let Some(path) = p.get("path").and_then(Value::as_str) else {
            return rpc_err(ERR_INVALID_PARAMS, "'path' must be a string");
        };
        let Some((width, height, pixels)) = view.frame() else {
            return rpc_err(ERR_APP_FAILED, "the application failed to produce a frame");
        };
        if width == 0 || height == 0 {
            return rpc_err(ERR_APP_FAILED, "the frame size is invalid");
        }
        let count = u64::from(width) * u64::from(height);
        if count > MAX_FRAME_PIXELS {
            return rpc_err(ERR_APP_FAILED, "the frame is too large");
        }
        if pixels.len() as u64 != count * 4 {
            return rpc_err(ERR_APP_FAILED, "the application failed to produce a frame");
        }
        let result = json!({"frame": self.frame, "width": width, "height": height,
            "format": "rgba8"});
        if fault == Some(FaultKind::FrameMissing) {
            return Ok(result);
        }
        let data = if fault == Some(FaultKind::FrameShort) {
            &pixels[..pixels.len() - 1]
        } else {
            &pixels[..]
        };
        // `create_new` and O_NOFOLLOW: never write to an existing file or through a symlink.
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(f) => f,
            Err(e) => {
                return rpc_err(
                    ERR_APP_FAILED,
                    format!("the frame could not be written: {e}"),
                );
            }
        };
        if let Err(e) = io::Write::write_all(&mut file, data) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return rpc_err(
                ERR_APP_FAILED,
                format!("the frame could not be written: {e}"),
            );
        }
        Ok(result)
    }

    /// `Input.dispatchEvent` (doc/phase5.md §6.5): check the shape of every event, then queue
    /// them for the application (the next `poll` result), in order.
    fn dispatch_event(&mut self, params: &Value) -> Rpc {
        let p = params_object(params)?;
        let events = match p.get("events") {
            Some(Value::Array(a)) if (1..=MAX_EVENTS).contains(&a.len()) => a,
            _ => {
                return rpc_err(
                    ERR_INVALID_PARAMS,
                    "'events' must be an array of 1 to 64 events",
                );
            }
        };
        for (i, e) in events.iter().enumerate() {
            check_event(e).map_err(|m| (ERR_INVALID_PARAMS, format!("event {i}: {m}")))?;
        }
        self.delivered.extend(events.iter().cloned());
        Ok(json!({"frame": self.frame, "events": events.len()}))
    }

    fn metrics(&self) -> Value {
        let n = self.intervals.len();
        let (last, avg, max) = if n == 0 {
            (0.0, 0.0, 0.0)
        } else {
            let sum: f64 = self.intervals.iter().sum();
            let max = self.intervals.iter().copied().fold(0.0, f64::max);
            (self.intervals[n - 1], sum / n as f64, max)
        };
        let fps = if avg > 0.0 { 1000.0 / avg } else { 0.0 };
        let r = |x: f64| (x * 100.0).round() / 100.0;
        json!({
            "frame": self.frame,
            "fps": r(fps),
            "frame_time_ms": {"last": r(last), "avg": r(avg), "max": r(max)},
            "extra": {"requests": self.requests},
        })
    }

    fn answer_due(&mut self) {
        let frame = self.frame;
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| p.due <= frame);
        self.pending = wait;
        for p in due {
            self.respond(p.id, Ok(json!({"frame": frame})), p.fault);
        }
    }

    /// Queue the response to request `id`, or the misbehaviour `fault` selects instead.
    fn respond(&mut self, id: Value, body: Rpc, fault: Option<FaultKind>) {
        let id = match fault {
            Some(FaultKind::BadJson) => return self.queue_raw(b"{not json\n"),
            Some(FaultKind::BadResponse) => {
                return self.queue(&json!({"jsonrpc": "2.0", "id": id}));
            }
            Some(FaultKind::Notify) => {
                self.queue(&json!({"jsonrpc": "2.0", "method": "Log.message", "params": {}}));
                id
            }
            Some(FaultKind::UnknownId) => match id.as_i64() {
                Some(n) => json!(n + UNKNOWN_ID_OFFSET),
                None => id,
            },
            _ => id,
        };
        let msg = match body {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
            }
        };
        let mut bytes = line_of(&msg);
        if bytes.len() > MAX_LINE {
            // The supervisor ends the connection on a longer line, and the adapter never
            // reconnects: answer with an error instead.
            let err = json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": ERR_APP_FAILED, "message": RESULT_TOO_LARGE}});
            bytes = line_of(&err);
            if bytes.len() > MAX_LINE {
                return; // even the error does not fit (a request id of nearly 16 MiB)
            }
        }
        self.queue_raw(&bytes);
    }

    fn queue(&mut self, v: &Value) {
        self.queue_raw(&line_of(v));
    }

    fn queue_raw(&mut self, bytes: &[u8]) {
        self.wbuf.extend_from_slice(bytes);
        if self.wbuf.len() - self.wpos > MAX_WRITE_BACKLOG {
            self.close();
        }
    }

    /// Send as much of the write buffer as the socket takes; the rest waits for the next poll.
    fn flush(&mut self) {
        while self.wpos < self.wbuf.len() {
            let Some(fd) = self.sock.as_ref().map(AsRawFd::as_raw_fd) else {
                return;
            };
            match send_some(fd, &self.wbuf[self.wpos..]) {
                Ok(n) => self.wpos += n,
                Err(SendError::WouldBlock) => return,
                Err(SendError::Closed) => return self.close(),
            }
        }
        self.wbuf.clear();
        self.wpos = 0;
    }

    /// The `oversize` fault: unterminated bytes, as many as the socket takes, every poll.
    fn stream_oversize(&mut self) {
        static CHUNK: [u8; 64 * 1024] = [b'x'; 64 * 1024];
        if self.wpos < self.wbuf.len() {
            return; // earlier output goes first
        }
        for _ in 0..64 {
            let Some(fd) = self.sock.as_ref().map(AsRawFd::as_raw_fd) else {
                return;
            };
            match send_some(fd, &CHUNK) {
                Ok(_) => {}
                Err(SendError::WouldBlock) => return,
                Err(SendError::Closed) => return self.close(),
            }
        }
    }

    #[cfg(test)]
    fn is_inert(&self) -> bool {
        self.sock.is_none()
    }

    #[cfg(test)]
    fn unsent(&self) -> usize {
        self.backlog()
    }
}

/// A message as one line: its JSON and the line feed.
fn line_of(v: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(v).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    struct FakeView {
        nodes: Vec<Node>,
        /// Bytes of padding in the state, to make a response of a chosen size.
        pad: usize,
    }

    impl AppView for FakeView {
        fn state(&self) -> Value {
            if self.pad == 0 {
                json!({"a": 1})
            } else {
                json!({"a": 1, "pad": "x".repeat(self.pad)})
            }
        }
        fn nodes(&self) -> Vec<Node> {
            self.nodes.clone()
        }
    }

    fn node(id: &str, kind: &str, parent: Option<&str>, label: Option<&str>) -> Node {
        Node {
            id: id.into(),
            kind: kind.into(),
            parent: parent.map(Into::into),
            label: label.map(Into::into),
            visible: true,
            bounds: Some(Bounds {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }),
            bounds_json: None,
            props: None,
        }
    }

    /// window > (a > (a1, a2), b > b1)
    fn sample() -> Vec<Node> {
        vec![
            node("window", "window", None, Some("Win")),
            node("a", "item", Some("window"), Some("alpha")),
            node("a1", "leaf", Some("a"), Some("alpha one")),
            node("a2", "leaf", Some("a"), Some("beta")),
            node("b", "item", Some("window"), Some("bravo")),
            node("b1", "leaf", Some("b"), Some("alpha b1")),
        ]
    }

    fn tree(p: Value) -> Result<(Vec<Value>, bool), (i64, String)> {
        build_tree(&sample(), &tree_params(&p)?)
    }

    fn ids(nodes: &[Value]) -> Vec<&str> {
        nodes.iter().map(|n| n["id"].as_str().unwrap()).collect()
    }

    #[test]
    fn tree_without_filters_is_preorder_with_parents() {
        let (nodes, truncated) = tree(json!({})).unwrap();
        assert_eq!(ids(&nodes), ["window", "a", "a1", "a2", "b", "b1"]);
        assert!(!truncated);
        assert!(nodes[0]["parent"].is_null());
        assert_eq!(nodes[2]["parent"], "a");
        assert!(nodes.iter().all(|n| n.get("child_count").is_none()));
        assert_eq!(
            nodes[0]["bounds"],
            json!({"x": 1, "y": 2, "width": 3, "height": 4})
        );
    }

    #[test]
    fn tree_depth_without_root_counts_top_level_as_one() {
        let (nodes, _) = tree(json!({"depth": 1})).unwrap();
        assert_eq!(ids(&nodes), ["window"]);
        assert_eq!(nodes[0]["child_count"], 2);
        let (nodes, _) = tree(json!({"depth": 2})).unwrap();
        assert_eq!(ids(&nodes), ["window", "a", "b"]);
        assert!(nodes[0].get("child_count").is_none());
        assert_eq!(nodes[1]["child_count"], 2);
        assert_eq!(nodes[2]["child_count"], 1);
        let (nodes, _) = tree(json!({"depth": 3})).unwrap();
        assert_eq!(nodes.len(), 6);
        assert!(nodes.iter().all(|n| n.get("child_count").is_none()));
    }

    #[test]
    fn tree_root_is_included_at_depth_zero() {
        let (nodes, _) = tree(json!({"root": "a"})).unwrap();
        assert_eq!(ids(&nodes), ["a", "a1", "a2"]);
        assert_eq!(nodes[0]["parent"], "window", "original parent is kept");
        let (nodes, _) = tree(json!({"root": "window", "depth": 1})).unwrap();
        assert_eq!(ids(&nodes), ["window", "a", "b"]);
        assert_eq!(nodes[1]["child_count"], 2);
        assert!(nodes[0].get("child_count").is_none());
        // a leaf root with depth: nothing was cut, so no child_count
        let (nodes, _) = tree(json!({"root": "a1", "depth": 1})).unwrap();
        assert_eq!(ids(&nodes), ["a1"]);
        assert!(nodes[0].get("child_count").is_none());
    }

    #[test]
    fn tree_filters_do_not_prune_and_keep_original_parents() {
        let (nodes, _) = tree(json!({"type": "leaf"})).unwrap();
        assert_eq!(ids(&nodes), ["a1", "a2", "b1"]);
        assert_eq!(nodes[2]["parent"], "b", "ancestor b is not in the result");
        let (nodes, _) = tree(json!({"label": "alpha"})).unwrap();
        assert_eq!(ids(&nodes), ["a", "a1", "b1"]);
        let (nodes, _) = tree(json!({"label": "Alpha"})).unwrap();
        assert!(nodes.is_empty(), "label match is case-sensitive");
        let (nodes, _) = tree(json!({"label": "alpha", "type": "leaf"})).unwrap();
        assert_eq!(ids(&nodes), ["a1", "b1"]);
        let (nodes, _) = tree(json!({"root": "a", "type": "item"})).unwrap();
        assert_eq!(ids(&nodes), ["a"]);
        // depth cuts below a filtered-out node too
        let (nodes, _) = tree(json!({"depth": 2, "type": "item"})).unwrap();
        assert_eq!(ids(&nodes), ["a", "b"]);
        assert_eq!(nodes[0]["child_count"], 2);
    }

    #[test]
    fn tree_limit_truncates_after_filtering() {
        let (nodes, t) = tree(json!({"limit": 2})).unwrap();
        assert_eq!(ids(&nodes), ["window", "a"]);
        assert!(t);
        let (nodes, t) = tree(json!({"limit": 6})).unwrap();
        assert_eq!(nodes.len(), 6);
        assert!(!t, "no further node existed");
        let (_, t) = tree(json!({"limit": 5})).unwrap();
        assert!(t);
        let (nodes, t) = tree(json!({"type": "leaf", "limit": 3})).unwrap();
        assert_eq!(nodes.len(), 3);
        assert!(!t);
        let (nodes, t) = tree(json!({"type": "leaf", "limit": 2})).unwrap();
        assert_eq!(ids(&nodes), ["a1", "a2"]);
        assert!(t);
    }

    #[test]
    fn tree_param_errors() {
        assert_eq!(
            tree(json!({"root": "nope"})).unwrap_err().0,
            ERR_NODE_NOT_FOUND
        );
        for bad in [
            json!({"depth": 0}),
            json!({"limit": 0}),
            json!({"limit": "x"}),
            json!({"depth": 1.5}),
            json!({"root": 3}),
            json!({"type": []}),
            json!({"label": null}),
            json!([]),
        ] {
            assert_eq!(
                tree(bad.clone()).unwrap_err().0,
                ERR_INVALID_PARAMS,
                "{bad}"
            );
        }
    }

    #[test]
    fn fault_and_hide_flags_parse() {
        assert_eq!(
            parse_fault("stall@1"),
            Ok(Fault {
                kind: FaultKind::Stall,
                at: 1
            })
        );
        assert_eq!(parse_fault("bad-json@12").unwrap().at, 12);
        for bad in [
            "stall", "stall@0", "stall@x", "stall@-1", "nope@1", "@1", "",
        ] {
            assert!(parse_fault(bad).is_err(), "{bad}");
        }
        assert!(parse_hidden("Scene.getTree").is_ok());
        assert!(parse_hidden("Application.getInfo").is_err());
        assert!(parse_hidden("Scene.nope").is_err());
    }

    /// An adapter connected to a listener that plays the supervisor.
    struct Rig {
        _dir: tempfile::TempDir,
        peer: Option<UnixStream>,
        buf: Vec<u8>,
        eof: bool,
        adapter: Adapter,
        view: FakeView,
        next_id: i64,
    }

    impl Rig {
        fn new(cfg: Config) -> Rig {
            let dir = tempfile::Builder::new()
                .prefix("ea")
                .tempdir_in("/tmp")
                .unwrap();
            let path = dir.path().join("d.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let adapter = Adapter::connect_path(&path, cfg).expect("connect");
            let (peer, _) = listener.accept().unwrap();
            peer.set_nonblocking(true).unwrap();
            Rig {
                _dir: dir,
                peer: Some(peer),
                buf: Vec::new(),
                eof: false,
                adapter,
                view: FakeView {
                    nodes: sample(),
                    pad: 0,
                },
                next_id: 0,
            }
        }

        fn write(&mut self, bytes: &[u8]) {
            use std::io::Write;
            let peer = self.peer.as_mut().unwrap();
            let mut left = bytes;
            while !left.is_empty() {
                match peer.write(left) {
                    Ok(n) => left = &left[n..],
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("peer write: {e}"),
                }
            }
        }

        /// Send a request and return its id.
        fn req(&mut self, method: &str, params: Value) -> i64 {
            self.next_id += 1;
            let id = self.next_id;
            let mut line =
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
            line.push('\n');
            self.write(line.as_bytes());
            id
        }

        fn poll(&mut self) {
            self.adapter.poll(&self.view);
        }

        /// Read what the adapter has sent so far into `buf`.
        fn fill(&mut self) {
            let Some(peer) = self.peer.as_mut() else {
                return;
            };
            let mut chunk = [0u8; 65536];
            loop {
                match peer.read(&mut chunk) {
                    Ok(0) => {
                        self.eof = true;
                        return;
                    }
                    Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                    Err(e) => panic!("peer read: {e}"),
                }
            }
        }

        /// Complete lines received so far (consumed).
        fn lines(&mut self) -> Vec<String> {
            self.fill();
            let mut out = Vec::new();
            while let Some(p) = self.buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=p).collect();
                out.push(String::from_utf8(line[..line.len() - 1].to_vec()).unwrap());
            }
            out
        }

        fn msgs(&mut self) -> Vec<Value> {
            self.lines()
                .iter()
                .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l:?}: {e}")))
                .collect()
        }

        /// Request, poll once and return the single response.
        fn call(&mut self, method: &str, params: Value) -> Value {
            let id = self.req(method, params);
            self.poll();
            let mut m = self.msgs();
            assert_eq!(m.len(), 1, "{m:?}");
            let m = m.remove(0);
            assert_eq!(m["id"], id);
            m
        }

        fn handshake(&mut self) -> Value {
            self.call(
                "Application.getInfo",
                json!({"protocol": 1, "session": "t"}),
            )
        }
    }

    #[test]
    fn handshake_shape() {
        let mut rig = Rig::new(Config::default());
        let m = rig.handshake();
        assert_eq!(m["jsonrpc"], "2.0");
        assert_eq!(
            m["result"],
            json!({
                "protocol": 1,
                "adapter": {"name": "scryport-echo-adapter", "version": "0.1.0"},
                "app": {"name": "scryport-echo", "version": "0.1.0"},
                "methods": &METHODS[..6],
            })
        );
        assert!(m.get("error").is_none());
    }

    #[test]
    fn protocol_override_and_hidden_methods() {
        let cfg = Config {
            protocol: 7,
            hidden: vec!["Scene.getNode".into(), "Renderer.waitFrames".into()],
            faults: vec![],
            ext: false,
        };
        let mut rig = Rig::new(cfg);
        let m = rig.handshake();
        assert_eq!(m["result"]["protocol"], 7);
        let methods: Vec<&str> = m["result"]["methods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            methods,
            [
                "Application.getInfo",
                "Runtime.getState",
                "Scene.getTree",
                "Renderer.getMetrics"
            ]
        );
        let m = rig.call("Scene.getNode", json!({"id": "a"}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
        let m = rig.call("Renderer.waitFrames", json!({"count": 1}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
        let m = rig.call("Runtime.getState", json!(null));
        assert_eq!(m["result"]["state"], json!({"a": 1}));
    }

    #[test]
    fn methods_over_the_socket() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        let m = rig.call("Runtime.getState", json!({}));
        assert_eq!(m["result"], json!({"frame": 2, "state": {"a": 1}}));
        let m = rig.call("Scene.getTree", json!({"type": "item"}));
        assert_eq!(m["result"]["frame"], 3);
        assert_eq!(m["result"]["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(m["result"]["truncated"], false);
        let m = rig.call("Scene.getNode", json!({"id": "a1"}));
        assert_eq!(m["result"]["node"]["id"], "a1");
        assert_eq!(m["result"]["node"]["parent"], "a");
        assert_eq!(m["result"]["frame"], 4);
        let m = rig.call("Scene.getNode", json!({"id": "nope"}));
        assert_eq!(m["error"]["code"], ERR_NODE_NOT_FOUND);
        let m = rig.call("Scene.getNode", json!({}));
        assert_eq!(m["error"]["code"], ERR_INVALID_PARAMS);
        let m = rig.call("Scene.getTree", json!({"root": "nope"}));
        assert_eq!(m["error"]["code"], ERR_NODE_NOT_FOUND);
        let m = rig.call("Scene.getTree", json!({"depth": 0}));
        assert_eq!(m["error"]["code"], ERR_INVALID_PARAMS);
        let m = rig.call("Scene.nope", json!({}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
    }

    #[test]
    fn malformed_lines_get_standard_errors() {
        let mut rig = Rig::new(Config::default());
        rig.write(b"garbage\n[]\n{\"jsonrpc\":\"2.0\",\"id\":9}\n\n");
        rig.write(b"{\"jsonrpc\":\"2.0\",\"method\":\"Runtime.getState\"}\n");
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m.len(), 3, "the notification gets no response: {m:?}");
        assert_eq!(m[0]["error"]["code"], ERR_PARSE);
        assert!(m[0]["id"].is_null());
        assert_eq!(m[1]["error"]["code"], ERR_INVALID_REQUEST);
        assert_eq!(m[2]["error"]["code"], ERR_INVALID_REQUEST);
        assert_eq!(m[2]["id"], 9);
        // a request split over two writes and polls is reassembled
        rig.write(b"{\"jsonrpc\":\"2.0\",\"id\":5,");
        rig.poll();
        assert!(rig.msgs().is_empty());
        rig.write(b"\"method\":\"Runtime.getState\"}\n");
        rig.poll();
        assert_eq!(rig.msgs()[0]["id"], 5);
    }

    #[test]
    fn metrics_shape_and_window() {
        let mut rig = Rig::new(Config::default());
        let m = rig.call("Renderer.getMetrics", json!({}));
        assert_eq!(m["result"]["frame"], 1);
        assert_eq!(m["result"]["fps"], 0.0, "no interval yet");
        assert_eq!(
            m["result"]["frame_time_ms"],
            json!({"last": 0.0, "avg": 0.0, "max": 0.0})
        );
        assert!(m["result"]["extra"].is_object());

        let base = Instant::now();
        let ms = Duration::from_millis;
        let mut rig = Rig::new(Config::default());
        for t in [0, 16, 36] {
            rig.adapter.poll_at(&rig.view, base + ms(t));
        }
        let r = rig.adapter.metrics();
        assert_eq!(r["frame"], 3);
        assert_eq!(
            r["frame_time_ms"],
            json!({"last": 20.0, "avg": 18.0, "max": 20.0})
        );
        assert_eq!(r["fps"], 55.56);

        // only the last 60 intervals count
        let mut rig = Rig::new(Config::default());
        for i in 0..=70u64 {
            let t = if i < 10 { 100 * i } else { 1000 + 10 * i };
            rig.adapter.poll_at(&rig.view, base + ms(t));
        }
        assert_eq!(rig.adapter.intervals.len(), METRIC_WINDOW);
        let r = rig.adapter.metrics();
        assert_eq!(
            r["frame_time_ms"]["max"], 10.0,
            "the early 100 ms frames fell out"
        );
    }

    #[test]
    fn wait_frames_counts_polls_after_the_reading_poll() {
        let mut rig = Rig::new(Config::default());
        rig.handshake(); // frame 1
        let id = rig.req("Renderer.waitFrames", json!({"count": 3}));
        rig.poll(); // frame 2 reads the request (k = 2)
        assert_eq!(rig.adapter.frame, 2);
        assert!(rig.msgs().is_empty());
        rig.poll(); // 3
        assert!(rig.msgs().is_empty());
        rig.poll(); // 4
        assert!(rig.msgs().is_empty());
        rig.poll(); // 5 = k + count
        let m = rig.msgs();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["id"], id);
        assert_eq!(m[0]["result"], json!({"frame": 5}));
        rig.poll();
        assert!(rig.msgs().is_empty(), "answered once");
    }

    #[test]
    fn wait_frames_may_answer_after_later_requests() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        let w = rig.req("Renderer.waitFrames", json!({"count": 1}));
        let s = rig.req("Runtime.getState", json!({}));
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["id"], s);
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m[0]["id"], w);
        assert_eq!(m[0]["result"]["frame"], 3);
    }

    #[test]
    fn wait_frames_bounds() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        for bad in [
            json!({"count": 0}),
            json!({"count": 601}),
            json!({"count": -1}),
            json!({"count": 1.5}),
            json!({"count": "2"}),
            json!({}),
            json!(null),
        ] {
            let m = rig.call("Renderer.waitFrames", bad.clone());
            assert_eq!(m["error"]["code"], ERR_INVALID_PARAMS, "{bad}");
        }
        for ok in [1, 600] {
            rig.req("Renderer.waitFrames", json!({"count": ok}));
        }
        rig.poll();
        assert!(rig.msgs().is_empty());
        assert_eq!(rig.adapter.pending.len(), 2);
    }

    #[test]
    fn fault_bad_json() {
        let cfg = Config {
            faults: vec![parse_fault("bad-json@2").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        rig.handshake();
        rig.req("Runtime.getState", json!({}));
        rig.poll();
        assert_eq!(rig.lines(), ["{not json"]);
        let m = rig.call("Runtime.getState", json!({}));
        assert!(m["result"].is_object(), "later requests are normal again");
    }

    #[test]
    fn fault_bad_response_and_unknown_id() {
        let cfg = Config {
            faults: vec![
                parse_fault("bad-response@1").unwrap(),
                parse_fault("unknown-id@2").unwrap(),
            ],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        let id = rig.req("Application.getInfo", json!({"protocol": 1}));
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m, [json!({"jsonrpc": "2.0", "id": id})]);
        let id = rig.req("Runtime.getState", json!({}));
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["id"], id + 1_000_000);
        assert!(m[0]["result"].is_object());
    }

    #[test]
    fn fault_notify_then_normal_response() {
        let cfg = Config {
            faults: vec![parse_fault("notify@1").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        let id = rig.req("Application.getInfo", json!({"protocol": 1}));
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m.len(), 2);
        assert_eq!(
            m[0],
            json!({"jsonrpc": "2.0", "method": "Log.message", "params": {}})
        );
        assert_eq!(m[1]["id"], id);
        assert!(m[1]["result"].is_object());
    }

    #[test]
    fn fault_on_a_wait_frames_response_applies_when_it_is_written() {
        let cfg = Config {
            faults: vec![parse_fault("unknown-id@2").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        rig.handshake();
        let id = rig.req("Renderer.waitFrames", json!({"count": 1}));
        rig.poll();
        assert!(rig.msgs().is_empty());
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m[0]["id"], id + 1_000_000);
    }

    #[test]
    fn fault_disconnect_closes_and_goes_inert() {
        let cfg = Config {
            faults: vec![parse_fault("disconnect@2").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        rig.handshake();
        rig.req("Runtime.getState", json!({}));
        rig.poll();
        assert!(rig.adapter.is_inert());
        assert!(rig.lines().is_empty());
        assert!(rig.eof, "the peer saw end of file");
        rig.poll(); // harmless
    }

    #[test]
    fn fault_stall_stops_reading_and_writing() {
        let cfg = Config {
            faults: vec![parse_fault("stall@2").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        rig.handshake();
        rig.req("Runtime.getState", json!({}));
        rig.req("Runtime.getState", json!({}));
        for _ in 0..3 {
            rig.poll();
        }
        assert!(rig.lines().is_empty());
        assert_eq!(rig.adapter.requests, 2, "later requests are never read");
        assert!(!rig.adapter.is_inert());
        assert!(!rig.eof);
    }

    #[test]
    fn stall_at_one_never_answers_the_handshake() {
        let cfg = Config {
            faults: vec![parse_fault("stall@1").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        rig.req("Application.getInfo", json!({"protocol": 1}));
        for _ in 0..3 {
            rig.poll();
        }
        assert!(rig.lines().is_empty());
    }

    /// Poll and read until a whole line has arrived (a response of megabytes takes several polls).
    fn read_one_line(rig: &mut Rig) -> Vec<u8> {
        for _ in 0..10_000 {
            rig.poll();
            rig.fill();
            if let Some(p) = rig.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = rig.buf.drain(..=p).collect();
                line.pop();
                return line;
            }
        }
        panic!("no response line");
    }

    #[test]
    fn a_response_over_the_cap_becomes_an_error_and_keeps_the_connection() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        // Measure a small state response, then pad it to exactly MAX_LINE bytes with the line feed.
        rig.view.pad = 1000;
        let id = rig.req("Runtime.getState", json!({}));
        let small = read_one_line(&mut rig);
        assert_eq!(serde_json::from_slice::<Value>(&small).unwrap()["id"], id);
        rig.view.pad = 1000 + (MAX_LINE - (small.len() + 1));
        rig.req("Runtime.getState", json!({}));
        let exact = read_one_line(&mut rig);
        assert_eq!(
            exact.len() + 1,
            MAX_LINE,
            "a line of the cap length is sent"
        );
        assert!(serde_json::from_slice::<Value>(&exact).unwrap()["result"].is_object());

        // One byte more: the same id gets an error, and the connection stays usable.
        rig.view.pad += 1;
        let id = rig.req("Runtime.getState", json!({}));
        let line = read_one_line(&mut rig);
        let m: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(m["id"], id);
        assert_eq!(m["error"]["code"], ERR_APP_FAILED);
        assert_eq!(m["error"]["message"], RESULT_TOO_LARGE);
        assert!(m.get("result").is_none());
        assert!(!rig.adapter.is_inert());
        assert_eq!(rig.adapter.unsent(), 0);
        rig.view.pad = 0;
        let m = rig.call("Runtime.getState", json!({}));
        assert_eq!(m["result"]["state"]["a"], 1);
    }

    #[test]
    fn a_request_id_that_makes_even_the_error_too_long_gets_no_response() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        rig.adapter
            .respond(json!("y".repeat(MAX_LINE)), Ok(json!({"state": 1})), None);
        assert_eq!(rig.adapter.unsent(), 0);
        assert!(!rig.adapter.is_inert());
    }

    #[test]
    fn fault_oversize_streams_without_a_newline_until_the_send_fails() {
        let cfg = Config {
            faults: vec![parse_fault("oversize@2").unwrap()],
            ..Config::default()
        };
        let mut rig = Rig::new(cfg);
        rig.handshake();
        rig.req("Runtime.getState", json!({}));
        rig.poll();
        let mut total = 0;
        for _ in 0..3 {
            rig.poll();
            rig.fill();
            total += rig.buf.len();
            assert!(rig.buf.iter().all(|&b| b == b'x'));
            rig.buf.clear();
        }
        assert!(total > 0, "bytes were streamed");
        assert!(!rig.adapter.is_inert());
        rig.peer = None; // the supervisor gives up
        for _ in 0..50 {
            rig.poll();
        }
        assert!(rig.adapter.is_inert(), "a failed send ends the stream");
    }

    #[test]
    fn partial_writes_survive_eagain() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        rig.view.nodes = (0..6000)
            .map(|i| node(&format!("n{i}"), "item", None, Some(&format!("label {i}"))))
            .collect();
        let id = rig.req("Scene.getTree", json!({}));
        rig.poll();
        assert!(rig.adapter.unsent() > 0, "the socket buffer filled up");
        for _ in 0..1000 {
            if rig.buf.last() == Some(&b'\n') {
                break;
            }
            rig.fill();
            rig.poll();
        }
        let lines = rig.lines();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].len() > 400_000, "{}", lines[0].len());
        let m: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(m["id"], id);
        assert_eq!(m["result"]["nodes"].as_array().unwrap().len(), 6000);
        assert_eq!(rig.adapter.unsent(), 0);
    }

    #[test]
    fn inert_after_the_peer_closes() {
        let mut rig = Rig::new(Config::default());
        rig.handshake();
        rig.peer = None;
        rig.poll();
        assert!(rig.adapter.is_inert());
        rig.poll();
        rig.poll();
    }

    #[test]
    fn connect_is_a_single_quiet_attempt() {
        let dir = tempfile::Builder::new()
            .prefix("ea")
            .tempdir_in("/tmp")
            .unwrap();
        let missing = dir.path().join("none.sock");
        assert!(Adapter::connect_path(&missing, Config::default()).is_none());
        assert!(Adapter::connect_opt(None, Config::default()).is_none());
        assert!(Adapter::connect_opt(Some(OsString::new()), Config::default()).is_none());
        let long = dir.path().join("x".repeat(200));
        assert!(Adapter::connect_path(&long, Config::default()).is_none());
        // a plain file is not a socket
        let file = dir.path().join("f");
        std::fs::write(&file, b"").unwrap();
        assert!(Adapter::connect_path(&file, Config::default()).is_none());
        // the real thing, through the env-style entry point
        let path = dir.path().join("d.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let a = Adapter::connect_opt(Some(path.into_os_string()), Config::default());
        assert!(a.is_some());
        drop(listener);
    }

    #[test]
    fn socket_is_close_on_exec_and_nonblocking() {
        let rig = Rig::new(Config::default());
        let fd = rig.adapter.sock.as_ref().unwrap().as_raw_fd();
        // SAFETY: fcntl queries on a descriptor owned by `rig`.
        let (fd_flags, fl_flags) = unsafe {
            (
                libc::fcntl(fd, libc::F_GETFD),
                libc::fcntl(fd, libc::F_GETFL),
            )
        };
        assert_ne!(fd_flags & libc::FD_CLOEXEC, 0);
        assert_ne!(fl_flags & libc::O_NONBLOCK, 0);
    }

    // ---- the optional methods (doc/phase5.md §6) ------------------------------------------

    /// A view with a small frame: 3x2 pixels, each pixel's four bytes are its index repeated.
    struct FrameView {
        inner: FakeView,
        frame: Option<(u32, u32, Vec<u8>)>,
    }

    impl AppView for FrameView {
        fn state(&self) -> Value {
            self.inner.state()
        }
        fn nodes(&self) -> Vec<Node> {
            self.inner.nodes()
        }
        fn frame(&self) -> Option<(u32, u32, Vec<u8>)> {
            self.frame.clone()
        }
    }

    fn pixels(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| [i as u8; 4]).collect()
    }

    fn ext_rig(faults: &[&str]) -> Rig {
        Rig::new(Config {
            ext: true,
            faults: faults.iter().map(|f| parse_fault(f).unwrap()).collect(),
            ..Config::default()
        })
    }

    fn capture(rig: &mut Rig, view: &FrameView, params: Value) -> Value {
        let id = rig.req("Renderer.captureFrame", params);
        rig.adapter.poll(view);
        let mut m = rig.msgs();
        assert_eq!(m.len(), 1, "{m:?}");
        let m = m.remove(0);
        assert_eq!(m["id"], id);
        m
    }

    fn frame_view(w: u32, h: u32) -> FrameView {
        FrameView {
            inner: FakeView {
                nodes: sample(),
                pad: 0,
            },
            frame: Some((w, h, pixels(w, h))),
        }
    }

    #[test]
    fn the_new_methods_are_listed_only_with_ext_and_in_the_spec_order() {
        let methods = |cfg: Config| -> Vec<String> {
            let mut rig = Rig::new(cfg);
            rig.handshake()["result"]["methods"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(methods(Config::default()), &METHODS[..6]);
        let ext = Config {
            ext: true,
            ..Config::default()
        };
        assert_eq!(methods(ext.clone()), METHODS);
        assert_eq!(METHODS[6], "Renderer.captureFrame");
        assert_eq!(METHODS[7], "Input.dispatchEvent");
        assert_eq!(METHODS[8], "Log.subscribe");
        let hidden = Config {
            hidden: vec!["Input.dispatchEvent".into()],
            ..ext
        };
        let listed = methods(hidden);
        assert_eq!(listed.len(), 8);
        assert!(!listed.iter().any(|m| m == "Input.dispatchEvent"));
        assert!(parse_hidden("Renderer.captureFrame").is_ok());
        assert!(parse_hidden("Input.dispatchEvent").is_ok());
        // without ext, calling them is "method not found"
        let mut rig = Rig::new(Config::default());
        let m = rig.call("Input.dispatchEvent", json!({"events": []}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
        let m = rig.call("Renderer.captureFrame", json!({"path": "/nope"}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
    }

    #[test]
    fn the_frame_faults_parse() {
        assert_eq!(
            parse_fault("frame-short@1"),
            Ok(Fault {
                kind: FaultKind::FrameShort,
                at: 1
            })
        );
        assert_eq!(
            parse_fault("frame-missing@3").unwrap().kind,
            FaultKind::FrameMissing
        );
        assert!(parse_fault("frame-short@0").is_err());
    }

    #[test]
    fn capture_frame_writes_the_exact_bytes_and_refuses_an_existing_file() {
        let mut rig = ext_rig(&[]);
        let view = frame_view(3, 2);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1.rgba");
        let m = capture(&mut rig, &view, json!({"path": path}));
        assert_eq!(
            m["result"],
            json!({"frame": 1, "width": 3, "height": 2, "format": "rgba8"})
        );
        assert_eq!(std::fs::read(&path).unwrap(), pixels(3, 2));
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&path).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        // the file exists now: it is not overwritten, and not removed
        let m = capture(&mut rig, &view, json!({"path": path}));
        assert_eq!(m["error"]["code"], ERR_APP_FAILED);
        assert!(
            m["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("the frame could not be written:")
        );
        assert_eq!(std::fs::read(&path).unwrap(), pixels(3, 2));
        // a symbolic link is not followed
        let target = dir.path().join("target");
        let link = dir.path().join("link.rgba");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let m = capture(&mut rig, &view, json!({"path": link}));
        assert_eq!(m["error"]["code"], ERR_APP_FAILED);
        assert!(!target.exists());
        // a path in a directory that is missing
        let m = capture(
            &mut rig,
            &view,
            json!({"path": dir.path().join("no/such/dir.rgba")}),
        );
        assert_eq!(m["error"]["code"], ERR_APP_FAILED);
    }

    #[test]
    fn capture_frame_parameter_and_size_errors() {
        let mut rig = ext_rig(&[]);
        let view = frame_view(3, 2);
        for bad in [
            json!({}),
            json!({"path": 5}),
            json!(null),
            json!({"path": null}),
        ] {
            let m = capture(&mut rig, &view, bad.clone());
            assert_eq!(m["error"]["code"], ERR_INVALID_PARAMS, "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let none = FrameView {
            frame: None,
            ..frame_view(1, 1)
        };
        let m = capture(&mut rig, &none, json!({"path": dir.path().join("a")}));
        assert_eq!(m["error"]["code"], ERR_APP_FAILED);
        assert_eq!(
            m["error"]["message"],
            "the application failed to produce a frame"
        );
        let zero = FrameView {
            frame: Some((0, 5, Vec::new())),
            ..frame_view(1, 1)
        };
        let m = capture(&mut rig, &zero, json!({"path": dir.path().join("b")}));
        assert_eq!(m["error"]["message"], "the frame size is invalid");
        let huge = FrameView {
            frame: Some((1 << 14, (1 << 12) + 1, Vec::new())),
            ..frame_view(1, 1)
        };
        let m = capture(&mut rig, &huge, json!({"path": dir.path().join("c")}));
        assert_eq!(m["error"]["message"], "the frame is too large");
        assert!(!dir.path().join("b").exists() && !dir.path().join("c").exists());
    }

    #[test]
    fn the_frame_faults_count_only_capture_requests() {
        let mut rig = ext_rig(&["frame-short@2", "frame-missing@3"]);
        let view = frame_view(3, 2);
        rig.handshake();
        rig.call("Runtime.getState", json!({})); // not a captureFrame request
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c, d) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("c"),
            dir.path().join("d"),
        );
        // request 1: a good file
        let m = capture(&mut rig, &view, json!({"path": a}));
        assert!(m.get("error").is_none());
        assert_eq!(std::fs::metadata(&a).unwrap().len(), 24);
        // request 2: one byte short, and the result still reports the full size
        let m = capture(&mut rig, &view, json!({"path": b}));
        assert_eq!(m["result"]["width"], 3);
        assert_eq!(m["result"]["height"], 2);
        assert_eq!(std::fs::metadata(&b).unwrap().len(), 23);
        // request 3: answered, no file
        let m = capture(&mut rig, &view, json!({"path": c}));
        assert_eq!(m["result"]["format"], "rgba8");
        assert!(!c.exists());
        // request 4: back to normal
        capture(&mut rig, &view, json!({"path": d}));
        assert_eq!(std::fs::metadata(&d).unwrap().len(), 24);
    }

    #[test]
    fn a_frame_fault_does_not_hit_other_methods_with_the_same_number() {
        // frame-short@1 would be the handshake if it counted every request
        let mut rig = ext_rig(&["frame-short@1"]);
        let m = rig.handshake();
        assert!(m.get("result").is_some(), "{m}");
        let m = rig.call("Runtime.getState", json!({}));
        assert!(m.get("result").is_some(), "{m}");
    }

    fn dispatch(rig: &mut Rig, params: Value) -> (Value, Vec<Value>) {
        let id = rig.req("Input.dispatchEvent", params);
        let delivered = rig.adapter.poll(&rig.view);
        let mut m = rig.msgs();
        assert_eq!(m.len(), 1, "{m:?}");
        let m = m.remove(0);
        assert_eq!(m["id"], id);
        (m, delivered)
    }

    #[test]
    fn dispatch_event_delivers_the_events_in_order_through_poll() {
        let mut rig = ext_rig(&[]);
        let events = json!([
            {"type": "pointer_move", "x": 1, "y": -2},
            {"type": "pointer_down", "x": 3, "y": 4, "button": "left", "extra": true},
            {"type": "pointer_up", "x": 3, "y": 4, "button": "right"},
            {"type": "wheel", "x": 0, "y": 0, "dx": 0, "dy": -1},
            {"type": "key_down", "key": "Return"},
            {"type": "key_up", "key": "Return"},
            {"type": "text", "text": "é"},
        ]);
        let (m, delivered) = dispatch(&mut rig, json!({"events": events}));
        assert_eq!(m["result"], json!({"frame": 1, "events": 7}));
        assert_eq!(Value::Array(delivered), events);
        // delivered once
        assert!(rig.adapter.poll(&rig.view).is_empty());
    }

    #[test]
    fn dispatch_event_checks_every_event_before_delivering_any() {
        let mut rig = ext_rig(&[]);
        let ok = json!({"type": "pointer_move", "x": 1, "y": 1});
        let sixty_five = Value::Array(vec![ok.clone(); 65]);
        for (bad, needle) in [
            (json!({}), "'events' must be an array"),
            (json!({"events": "x"}), "'events' must be an array"),
            (json!({"events": []}), "1 to 64"),
            (json!({"events": sixty_five}), "1 to 64"),
            (json!({"events": [ok, 3]}), "event 1: must be an object"),
            (json!({"events": [ok, {"x": 1}]}), "event 1: 'type'"),
            (
                json!({"events": [{"type": "zoom"}]}),
                "event 0: unknown type",
            ),
            (json!({"events": [{"type": "pointer_move", "x": 1}]}), "'y'"),
            (
                json!({"events": [{"type": "pointer_move", "x": 1.5, "y": 1}]}),
                "'x'",
            ),
            (
                json!({"events": [{"type": "pointer_move", "x": 2147483648_i64, "y": 1}]}),
                "'x'",
            ),
            (
                json!({"events": [{"type": "pointer_down", "x": 1, "y": 1, "button": "back"}]}),
                "'button'",
            ),
            (
                json!({"events": [{"type": "pointer_up", "x": 1, "y": 1}]}),
                "'button'",
            ),
            (
                json!({"events": [{"type": "wheel", "x": 1, "y": 1, "dx": 1}]}),
                "'dy'",
            ),
            (json!({"events": [{"type": "key_down", "key": 5}]}), "'key'"),
            (json!({"events": [{"type": "text"}]}), "'text'"),
        ] {
            let (m, delivered) = dispatch(&mut rig, bad.clone());
            assert_eq!(m["error"]["code"], ERR_INVALID_PARAMS, "{bad}");
            assert!(
                m["error"]["message"].as_str().unwrap().contains(needle),
                "{bad}: {m}"
            );
            assert!(delivered.is_empty(), "{bad}");
        }
        // a bad event after good ones delivers none of them
        let (_, delivered) = dispatch(
            &mut rig,
            json!({"events": [{"type": "pointer_move", "x": 1, "y": 1}, {"type": "zoom"}]}),
        );
        assert!(delivered.is_empty());
    }

    // ---- logs (doc/phase5.md §6.4) ---------------------------------------------------------

    /// The `Log.entryAdded` params of every notification in `msgs`.
    fn entries(msgs: &[Value]) -> Vec<Value> {
        msgs.iter()
            .filter(|m| m["method"] == "Log.entryAdded")
            .map(|m| m["params"].clone())
            .collect()
    }

    /// Send `Log.subscribe`, poll once and return everything the adapter wrote (the response
    /// first).
    fn subscribe(rig: &mut Rig) -> Vec<Value> {
        let id = rig.req("Log.subscribe", json!({}));
        rig.poll();
        let m = rig.msgs();
        assert_eq!(m[0]["id"], id, "{m:?}");
        assert_eq!(m[0]["result"], json!({"frame": rig.adapter.frame}));
        m
    }

    #[test]
    fn logs_queued_before_the_subscription_follow_its_response() {
        let mut rig = ext_rig(&[]);
        rig.adapter.log("info", "first");
        rig.poll();
        rig.adapter.log("warn", "second");
        rig.poll();
        assert!(
            rig.msgs().is_empty(),
            "nothing is sent before Log.subscribe"
        );
        let m = subscribe(&mut rig);
        assert_eq!(m.len(), 3);
        assert!(m[1].get("id").is_none() && m[1]["jsonrpc"] == "2.0");
        let e = entries(&m);
        assert_eq!(
            e,
            [
                json!({"frame": 0, "level": "info", "message": "first"}),
                json!({"frame": 1, "level": "warn", "message": "second"}),
            ]
        );
        // idempotent; later logs are sent in the next poll
        let m = subscribe(&mut rig);
        assert_eq!(m.len(), 1);
        rig.adapter.log("error", "third");
        rig.poll();
        let e = entries(&rig.msgs());
        assert_eq!(e.len(), 1);
        assert_eq!(e[0]["message"], "third");
        assert_eq!(e[0]["frame"], rig.adapter.frame - 1);
    }

    #[test]
    fn at_most_256_logs_go_out_per_poll() {
        let mut rig = ext_rig(&[]);
        for i in 0..600 {
            rig.adapter.log("debug", &format!("m{i}"));
        }
        let m = subscribe(&mut rig);
        assert_eq!(entries(&m).len(), 256);
        rig.poll();
        assert_eq!(entries(&rig.msgs()).len(), 256);
        rig.poll();
        let last = entries(&rig.msgs());
        assert_eq!(last.len(), 88);
        assert_eq!(last[87]["message"], "m599");
        rig.poll();
        assert!(rig.msgs().is_empty());
    }

    #[test]
    fn the_queue_holds_1000_and_the_overflow_is_counted_on_the_next_queued_entry() {
        let mut rig = ext_rig(&[]);
        for i in 0..1002 {
            rig.adapter.log("info", &format!("m{i}"));
        }
        assert_eq!(rig.adapter.log_queue.len(), 1000);
        let mut got = entries(&subscribe(&mut rig));
        for _ in 0..4 {
            rig.poll();
            got.extend(entries(&rig.msgs()));
        }
        assert_eq!(got.len(), 1000);
        assert_eq!(got[999]["message"], "m999");
        // nothing carries the count while no further log arrives
        assert!(got.iter().all(|e| e.get("dropped").is_none()));
        rig.poll();
        assert!(rig.msgs().is_empty());
        rig.adapter.log("info", "after");
        rig.adapter.log("info", "after2");
        rig.poll();
        let e = entries(&rig.msgs());
        assert_eq!(e[0]["message"], "after");
        assert_eq!(e[0]["dropped"], 2);
        assert!(e[1].get("dropped").is_none());
    }

    #[test]
    fn long_messages_are_cut_at_a_character_boundary_and_get_an_ellipsis() {
        let mut rig = ext_rig(&[]);
        let ascii = "a".repeat(MAX_LOG_MESSAGE + 1);
        let exact = "b".repeat(MAX_LOG_MESSAGE);
        // 3 bytes each: 65,536 is inside the 21,846th character, so the cut is at 65,535
        let wide = "\u{3042}".repeat(30_000);
        for m in [&ascii, &exact, &wide] {
            rig.adapter.log("info", m);
        }
        let e = entries(&subscribe(&mut rig));
        let msg = |i: usize| e[i]["message"].as_str().unwrap().to_string();
        assert_eq!(msg(0), format!("{}\u{2026}", "a".repeat(MAX_LOG_MESSAGE)));
        assert_eq!(msg(1), exact);
        let cut = msg(2);
        assert_eq!(cut.len(), 65_535 + 3);
        assert_eq!(cut, format!("{}\u{2026}", "\u{3042}".repeat(21_845)));
    }

    #[test]
    fn nothing_is_logged_without_ext_or_when_the_method_is_hidden() {
        let mut rig = Rig::new(Config::default());
        rig.adapter.log("info", "ignored");
        assert!(rig.adapter.log_queue.is_empty());
        let m = rig.call("Log.subscribe", json!({}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
        let mut rig = Rig::new(Config {
            ext: true,
            hidden: vec!["Log.subscribe".into()],
            ..Config::default()
        });
        rig.adapter.log("info", "ignored");
        assert!(rig.adapter.log_queue.is_empty());
        let m = rig.call("Log.subscribe", json!({}));
        assert_eq!(m["error"]["code"], ERR_METHOD_NOT_FOUND);
        // an adapter that lost its connection keeps nothing either
        let mut rig = ext_rig(&[]);
        rig.peer = None;
        rig.adapter.close();
        rig.adapter.log("info", "gone");
        assert!(rig.adapter.log_queue.is_empty());
    }

    #[test]
    fn logs_wait_while_a_megabyte_is_unsent() {
        let mut rig = ext_rig(&[]);
        let big = "x".repeat(60_000);
        for _ in 0..60 {
            rig.adapter.log("info", &big);
        }
        // The peer does not read: the output stacks up past the limit.
        let id = rig.req("Log.subscribe", json!({}));
        rig.poll();
        assert!(
            rig.adapter.unsent() >= LOG_BACKLOG_LIMIT,
            "{}",
            rig.adapter.unsent()
        );
        rig.adapter.log("info", "late");
        let queued = rig.adapter.log_queue.len();
        rig.poll();
        assert_eq!(
            rig.adapter.log_queue.len(),
            queued,
            "nothing moved while backed up"
        );
        // Reading frees the socket; then everything goes out, in order.
        let mut m = Vec::new();
        for _ in 0..200 {
            m.extend(rig.msgs());
            rig.poll();
            if rig.adapter.log_queue.is_empty() && rig.adapter.unsent() == 0 {
                break;
            }
        }
        m.extend(rig.msgs());
        assert_eq!(m[0]["id"], id);
        let e = entries(&m);
        assert_eq!(e.len(), 61);
        assert_eq!(e[60]["message"], "late");
    }
}
