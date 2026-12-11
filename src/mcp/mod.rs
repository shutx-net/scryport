//! The MCP server of `scryport mcp` (doc/phase4.md §5).
//!
//! `tools` is the pure part: the tool catalogue, the translation of tool arguments into a CLI
//! argument list and the mapping of the CLI's output into a `tools/call` result. `base64` encodes
//! the screenshot a result carries.
//!
//! This module is the stdio server. Messages are one JSON-RPC message per line. Three kinds of
//! threads feed one channel of events: a stdin reader, and one reader per running call that
//! collects the stdout of that call's `scryport` child. The main thread alone decodes the
//! messages, spawns and reaps the children, signals them and writes the responses. Everything
//! that decides what a message means (`Protocol::process`, `decide_era`, `decorate`,
//! `parse_message`) is pure and is unit-tested without any process.

pub mod base64;
pub mod tools;

use crate::cli::error::CliError;
use crate::cli::output;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// The protocol versions the server answers, newest first (§5.3).
const SUPPORTED: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];
/// The version of the per-request protocol; the others use the `initialize` handshake.
const MODERN: &str = SUPPORTED[0];
/// The answer of `initialize` when the requested version is not one of the legacy ones.
const LEGACY_FALLBACK: &str = SUPPORTED[1];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";

const INSTRUCTIONS: &str = "scryport runs Linux X11 GUI applications on a private Xvfb display and lets you drive and inspect them. Each tool runs the scryport CLI command of the same name (wait_* and inspect_* are `wait <kind>` and `inspect <kind>`) and returns its JSON: ok:true on success, otherwise ok:false with error.code to branch on. Start with launch and finish with stop. Pass `session` to work with several applications at once. Relative paths are resolved against the server's working directory.";

/// A line longer than this is discarded and answered with `-32600` (§5.1).
const MAX_LINE: usize = 16 * 1024 * 1024;
/// How long a call that was sent SIGTERM may take before it gets SIGKILL (§5.9).
const KILL_GRACE: Duration = Duration::from_secs(20);
/// How often the main loop wakes up when nothing happens (to escalate to SIGKILL).
const TICK: Duration = Duration::from_millis(200);
/// How often it wakes up while a call's output is complete and its exit is awaited.
const REAP_TICK: Duration = Duration::from_millis(10);

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_VERSION: i64 = -32022;

/// A JSON-RPC error response (§5.8).
#[derive(Debug, PartialEq)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn invalid_request(message: impl Into<String>) -> RpcError {
        RpcError::new(INVALID_REQUEST, message)
    }

    fn invalid_params(message: impl Into<String>) -> RpcError {
        RpcError::new(INVALID_PARAMS, message)
    }

    fn unsupported_version(requested: &str) -> RpcError {
        RpcError {
            code: UNSUPPORTED_VERSION,
            message: "Unsupported protocol version".into(),
            data: Some(json!({"supported": SUPPORTED, "requested": requested})),
        }
    }

    fn to_json(&self, id: &Value) -> Value {
        let mut error = Map::new();
        error.insert("code".into(), json!(self.code));
        error.insert("message".into(), json!(self.message));
        if let Some(data) = &self.data {
            error.insert("data".into(), data.clone());
        }
        json!({"jsonrpc": "2.0", "id": id, "error": error})
    }
}

fn response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// What a line of input is (§5.4).
#[derive(Debug, PartialEq)]
enum Incoming {
    /// A response of the client (the server sends no requests), or nothing to answer.
    Ignore,
    /// The line is not JSON.
    ParseError,
    /// Valid JSON that is not a JSON-RPC request or notification.
    Invalid { id: Value, message: String },
    Notification {
        method: String,
        params: Option<Value>,
    },
    Request {
        id: Value,
        method: String,
        params: Option<Value>,
    },
}

/// A request id is a string or an integer.
fn valid_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

/// The key of a running call: the id's JSON text, so that `1` and `"1"` differ.
fn id_key(id: &Value) -> String {
    id.to_string()
}

fn parse_message(line: &[u8]) -> Incoming {
    let Ok(value) = serde_json::from_slice::<Value>(line) else {
        return Incoming::ParseError;
    };
    let Value::Object(mut message) = value else {
        return Incoming::Invalid {
            id: Value::Null,
            message: "a JSON-RPC message must be a single object (batches are not supported)"
                .into(),
        };
    };
    let id = message.remove("id");
    let readable_id = match &id {
        Some(id) if valid_id(id) => id.clone(),
        _ => Value::Null,
    };
    let invalid = |message: &str| Incoming::Invalid {
        id: readable_id.clone(),
        message: message.into(),
    };
    if !message.contains_key("method")
        && (message.contains_key("result") || message.contains_key("error"))
    {
        return Incoming::Ignore;
    }
    if message.get("jsonrpc") != Some(&json!("2.0")) {
        return invalid("jsonrpc must be \"2.0\"");
    }
    let Some(Value::String(method)) = message.remove("method") else {
        return invalid("method must be a string");
    };
    let params = message.remove("params");
    match id {
        None => Incoming::Notification { method, params },
        Some(id) if valid_id(&id) => Incoming::Request { id, method, params },
        Some(_) => Incoming::Invalid {
            id: Value::Null,
            message: "id must be a string or an integer".into(),
        },
    }
}

/// The era of a request (§5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Era {
    /// Version 2026-07-28: per-request `_meta`, results carry `resultType` and `serverInfo`.
    Modern,
    /// The `initialize` handshake versions: plain results.
    Legacy,
}

/// Decide how to serve a request from its `_meta` and from whether `initialize` came before.
fn decide_era(method: &str, params: Option<&Value>, initialized: bool) -> Result<Era, RpcError> {
    let meta = match params.and_then(|p| p.get("_meta")) {
        None => None,
        Some(Value::Object(meta)) => Some(meta),
        Some(_) => return Err(RpcError::invalid_params("_meta must be an object")),
    };
    let Some(version) = meta.and_then(|m| m.get(META_VERSION)) else {
        return if initialized || method == "ping" {
            Ok(Era::Legacy)
        } else {
            Err(RpcError::invalid_params(format!(
                "this request needs `_meta` with {META_VERSION} and {META_CAPABILITIES} \
                 (protocol {MODERN}), or an `initialize` request before it"
            )))
        };
    };
    let Some(version) = version.as_str() else {
        return Err(RpcError::invalid_params(format!(
            "{META_VERSION} must be a string"
        )));
    };
    if !SUPPORTED.contains(&version) {
        return Err(RpcError::unsupported_version(version));
    }
    if version != MODERN {
        return Ok(Era::Legacy);
    }
    match meta.and_then(|m| m.get(META_CAPABILITIES)) {
        Some(Value::Object(_)) => Ok(Era::Modern),
        _ => Err(RpcError::invalid_params(format!(
            "_meta needs {META_CAPABILITIES} (an object) with protocol {MODERN}"
        ))),
    }
}

fn server_info() -> Value {
    json!({"name": "scryport", "version": env!("CARGO_PKG_VERSION")})
}

/// Add what a result of a 2026-07-28 request carries (§5.3); a legacy result stays as it is.
/// `cacheable` is for `server/discover` and `tools/list`.
fn decorate(mut result: Value, era: Era, cacheable: bool) -> Value {
    if era == Era::Modern
        && let Value::Object(fields) = &mut result
    {
        fields.insert("resultType".into(), json!("complete"));
        if cacheable {
            fields.insert("ttlMs".into(), json!(3_600_000));
            fields.insert("cacheScope".into(), json!("public"));
        }
        fields.insert(
            "_meta".into(),
            json!({"io.modelcontextprotocol/serverInfo": server_info()}),
        );
    }
    result
}

/// The version `initialize` answers: the requested one if it is a legacy version.
fn negotiate(requested: &str) -> &'static str {
    SUPPORTED[1..]
        .iter()
        .find(|v| **v == requested)
        .copied()
        .unwrap_or(LEGACY_FALLBACK)
}

/// What the main loop does after a line was decoded.
#[derive(Debug, PartialEq)]
enum Action {
    Nothing,
    /// Write this JSON-RPC message.
    Write(Value),
    /// Run a tool call as a child process; its response comes when it ends.
    Call {
        id: Value,
        era: Era,
        invocation: tools::Invocation,
    },
    /// `notifications/cancelled` for the call with this key (an unknown key is ignored).
    Cancel(String),
}

/// The only state of the server between messages: the version `initialize` negotiated.
#[derive(Default)]
struct Protocol {
    legacy_version: Option<&'static str>,
}

impl Protocol {
    /// Decide what to do with one line. `is_running` tells whether a call with that id key is
    /// still running.
    fn process(&mut self, line: &[u8], is_running: &dyn Fn(&str) -> bool) -> Action {
        match parse_message(line) {
            Incoming::Ignore => Action::Nothing,
            Incoming::ParseError => Action::Write(
                RpcError::new(PARSE_ERROR, "Parse error: the line is not valid JSON")
                    .to_json(&Value::Null),
            ),
            Incoming::Invalid { id, message } => {
                Action::Write(RpcError::invalid_request(message).to_json(&id))
            }
            Incoming::Notification { method, params } => {
                output::verbose(format!("mcp: notification {method}"));
                match (method.as_str(), params) {
                    ("notifications/cancelled", Some(params)) => params
                        .get("requestId")
                        .filter(|id| valid_id(id))
                        .map_or(Action::Nothing, |id| Action::Cancel(id_key(id))),
                    _ => Action::Nothing,
                }
            }
            Incoming::Request { id, method, params } => {
                match self.request(&id, &method, params.as_ref(), is_running) {
                    Ok(Outcome::Result(result)) => Action::Write(response(&id, result)),
                    Ok(Outcome::Call { era, invocation }) => Action::Call {
                        id,
                        era,
                        invocation,
                    },
                    Err(e) => Action::Write(e.to_json(&id)),
                }
            }
        }
    }

    fn request(
        &mut self,
        id: &Value,
        method: &str,
        params: Option<&Value>,
        is_running: &dyn Fn(&str) -> bool,
    ) -> Result<Outcome, RpcError> {
        if method == "initialize" {
            // `initialize` always selects the legacy semantics; its `_meta` is not looked at.
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RpcError::invalid_params("initialize needs params.protocolVersion (a string)")
                })?;
            let version = negotiate(requested);
            self.legacy_version = Some(version);
            output::verbose(format!(
                "mcp: initialize requested={requested} answered={version}"
            ));
            return Ok(Outcome::Result(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": server_info(),
                "instructions": INSTRUCTIONS,
            })));
        }
        // Logged on receipt, so that a request rejected below leaves a trace as well.
        let named = params
            .and_then(|p| p.get("_meta"))
            .and_then(|m| m.get(META_VERSION))
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string));
        output::verbose(format!(
            "mcp: request {method} id={id} version={}",
            named
                .or_else(|| self.legacy_version.map(str::to_string))
                .unwrap_or_else(|| "none".into())
        ));
        let era = decide_era(method, params, self.legacy_version.is_some())?;
        let result =
            |result: Value, cacheable: bool| Ok(Outcome::Result(decorate(result, era, cacheable)));
        match method {
            "server/discover" => result(
                json!({
                    "supportedVersions": SUPPORTED,
                    "capabilities": {"tools": {}},
                    "instructions": INSTRUCTIONS,
                }),
                true,
            ),
            "ping" => result(json!({}), false),
            "tools/list" => {
                if params
                    .and_then(|p| p.get("cursor"))
                    .is_some_and(|c| !c.is_null())
                {
                    return Err(RpcError::invalid_params(
                        "tools/list has a single page; `cursor` must be absent",
                    ));
                }
                result(json!({"tools": tools::definitions()}), true)
            }
            "tools/call" => tools_call(id, era, params, is_running),
            _ => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("Method not found: {method}"),
            )),
        }
    }
}

enum Outcome {
    Result(Value),
    Call {
        era: Era,
        invocation: tools::Invocation,
    },
}

fn tools_call(
    id: &Value,
    era: Era,
    params: Option<&Value>,
    is_running: &dyn Fn(&str) -> bool,
) -> Result<Outcome, RpcError> {
    if is_running(&id_key(id)) {
        return Err(RpcError::invalid_request(
            "a tools/call with this id is still running",
        ));
    }
    let params = params
        .and_then(Value::as_object)
        .ok_or_else(|| RpcError::invalid_params("tools/call needs params (an object)"))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("params.name must be a string"))?;
    let tool = tools::find(name)
        .ok_or_else(|| RpcError::invalid_params(format!("Unknown tool: {name}")))?;
    let no_arguments = Map::new();
    let arguments = match params.get("arguments") {
        None => &no_arguments,
        Some(Value::Object(arguments)) => arguments,
        Some(_) => {
            return Err(RpcError::invalid_params(
                "params.arguments must be an object",
            ));
        }
    };
    Ok(match tools::invocation(tool, arguments) {
        // A wrong argument is a tool result the agent can read and correct (§5.7).
        Err(e) => Outcome::Result(decorate(
            tools::call_result(&tools::usage_output(&e), None),
            era,
            false,
        )),
        Ok(invocation) => Outcome::Call { era, invocation },
    })
}

/// What the reader threads report to the main loop.
enum Event {
    /// A complete line of stdin, without its newline.
    Line(Vec<u8>),
    /// A line over [`MAX_LINE`] was discarded.
    TooLong,
    /// End of stdin, or a read error.
    Eof,
    /// Everything the call with this key wrote to stdout (its pipe is closed).
    Output { key: String, stdout: Vec<u8> },
}

/// Split `r` into lines of at most `cap` bytes and report them. An over-long line is read to its
/// newline without being kept, and reported as [`Event::TooLong`]. Ends with [`Event::Eof`]; a
/// last line without a newline is dropped (the server is shutting down anyway).
fn read_lines(mut r: impl BufRead, cap: usize, tx: &Sender<Event>) {
    let mut line: Vec<u8> = Vec::new();
    let mut too_long = false;
    loop {
        let chunk = match r.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if chunk.is_empty() {
            break;
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        if !too_long {
            if line.len() + part.len() > cap {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(part);
            }
        }
        let consumed = end.map_or(chunk.len(), |i| i + 1);
        r.consume(consumed);
        if end.is_some() {
            let event = if too_long {
                too_long = false;
                Event::TooLong
            } else {
                Event::Line(std::mem::take(&mut line))
            };
            if tx.send(event).is_err() {
                return;
            }
        }
    }
    let _ = tx.send(Event::Eof);
}

/// The one function that writes to stdout: one message, one line, flushed (§5.2, §8.3).
#[expect(
    clippy::disallowed_methods,
    reason = "the MCP transport writer: one JSON-RPC message per line on stdout (doc/phase4.md §8.3)"
)]
fn write_message(message: &Value) -> std::io::Result<()> {
    let mut line = message.to_string();
    line.push('\n');
    let mut out = std::io::stdout().lock();
    out.write_all(line.as_bytes())?;
    out.flush()
}

/// Runs in the forked child before exec: die with the parent (SIGTERM, so that `test` stops its
/// session first), and refuse to start if the parent died before PDEATHSIG was armed.
fn child_setup(parent: libc::pid_t) -> std::io::Result<()> {
    // SAFETY: only async-signal-safe libc calls (prctl, getppid), and no allocation.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::getppid() != parent {
            return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
        }
    }
    Ok(())
}

/// Start `scryport <argv>` (this executable) with stdin from /dev/null and stdout piped. It runs
/// from the main thread: PR_SET_PDEATHSIG fires when the thread that spawned the child exits.
fn spawn_child(argv: &[String]) -> std::io::Result<Child> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if output::is_verbose() {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the closure only calls child_setup, which makes async-signal-safe calls.
    unsafe {
        cmd.pre_exec(move || child_setup(parent));
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the MCP server spawns its tool calls from its main thread with PR_SET_PDEATHSIG (doc/phase4.md §8.3)"
    )]
    let child = cmd.spawn()?;
    Ok(child)
}

fn signal(child: &Child, sig: i32) {
    // SAFETY: plain kill(2) on the pid of a child that has not been reaped yet (a call leaves
    // the map of running calls in the same step that reaps it).
    unsafe { libc::kill(child.id() as libc::pid_t, sig) };
}

/// A tool call whose child process has been started.
struct Running {
    child: Child,
    id: Value,
    era: Era,
    /// Attach the screenshot to the result.
    image: bool,
    /// SIGTERM was sent (cancellation or shutdown): no response will be written.
    cancelled: bool,
    /// When to send SIGKILL, if the child has not ended by then.
    kill_at: Option<Instant>,
    started: Instant,
    /// The child's complete stdout, once its pipe is closed.
    stdout: Option<Vec<u8>>,
}

impl Running {
    fn cancel(&mut self, grace: Duration) {
        if self.cancelled {
            return;
        }
        self.cancelled = true;
        self.kill_at = Some(Instant::now() + grace);
        signal(&self.child, libc::SIGTERM);
        output::verbose(format!("mcp: cancelled id={} (SIGTERM)", self.id));
    }
}

struct Server {
    protocol: Protocol,
    tx: Sender<Event>,
    running: HashMap<String, Running>,
    /// stdin ended or stdout failed: nothing more is read or written, the calls are stopped.
    closing: bool,
    /// How long a call that was sent SIGTERM may take before it gets SIGKILL (§5.9). `serve`
    /// sets it to `KILL_GRACE`; the unit tests use a short one.
    kill_grace: Duration,
}

impl Server {
    fn write(&mut self, message: &Value) {
        if self.closing {
            return;
        }
        if let Err(e) = write_message(message) {
            output::verbose(format!("mcp: cannot write to stdout: {e}"));
            self.shut_down();
        }
    }

    fn shut_down(&mut self) {
        self.closing = true;
        for call in self.running.values_mut() {
            call.cancel(self.kill_grace);
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Eof => {
                output::verbose("mcp: stdin closed");
                self.shut_down();
            }
            Event::Line(_) | Event::TooLong if self.closing => {}
            Event::TooLong => self.write(
                &RpcError::invalid_request("the line is longer than 16 MiB").to_json(&Value::Null),
            ),
            Event::Line(line) => self.on_line(&line),
            Event::Output { key, stdout } => {
                if let Some(call) = self.running.get_mut(&key) {
                    call.stdout = Some(stdout);
                }
            }
        }
    }

    fn on_line(&mut self, line: &[u8]) {
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let running = &self.running;
        let action = self
            .protocol
            .process(line, &|key| running.contains_key(key));
        match action {
            Action::Nothing => {}
            Action::Write(message) => self.write(&message),
            Action::Cancel(key) => {
                if let Some(call) = self.running.get_mut(&key) {
                    call.cancel(self.kill_grace);
                }
            }
            Action::Call {
                id,
                era,
                invocation,
            } => self.start_call(id, era, invocation),
        }
    }

    fn start_call(&mut self, id: Value, era: Era, invocation: tools::Invocation) {
        let mut argv = invocation.argv;
        if output::is_verbose() {
            argv.insert(0, "--verbose".into());
        }
        output::verbose(format!("mcp: run id={id} scryport {argv:?}"));
        let key = id_key(&id);
        match self.spawn_call(&key, &argv) {
            Ok(child) => {
                self.running.insert(
                    key,
                    Running {
                        child,
                        id,
                        era,
                        image: invocation.image,
                        cancelled: false,
                        kill_at: None,
                        started: Instant::now(),
                        stdout: None,
                    },
                );
            }
            Err(e) => {
                let error = CliError::internal(format!("cannot start scryport: {e}"));
                let result = tools::call_result(&tools::usage_output(&error), None);
                self.write(&response(&id, decorate(result, era, false)));
            }
        }
    }

    /// Start the child and the thread that collects its stdout.
    fn spawn_call(&self, key: &str, argv: &[String]) -> std::io::Result<Child> {
        let mut child = spawn_child(argv)?;
        let started = child.stdout.take().map(|mut pipe| {
            let tx = self.tx.clone();
            let key = key.to_string();
            std::thread::Builder::new()
                .name("mcp-child-stdout".into())
                .spawn(move || {
                    let mut stdout = Vec::new();
                    // A read error ends the output as well: what was read is what there is.
                    let _ = std::io::Read::read_to_end(&mut pipe, &mut stdout);
                    let _ = tx.send(Event::Output { key, stdout });
                })
        });
        match started {
            Some(Ok(_)) => Ok(child),
            other => {
                let _ = child.kill();
                let _ = child.wait();
                Err(match other {
                    Some(Err(e)) => e,
                    _ => std::io::Error::other("no stdout pipe"),
                })
            }
        }
    }

    /// Reap the calls whose output is complete and answer them.
    fn reap(&mut self) {
        let done: Vec<String> = self
            .running
            .iter()
            .filter(|(_, call)| call.stdout.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        for key in done {
            let Some(call) = self.running.get_mut(&key) else {
                continue;
            };
            let status = match call.child.try_wait() {
                Ok(None) => continue,
                Ok(Some(status)) => Some(status),
                Err(e) => {
                    output::verbose(format!("mcp: cannot wait for id={}: {e}", call.id));
                    None
                }
            };
            if let Some(call) = self.running.remove(&key) {
                self.finish(call, status);
            }
        }
    }

    fn finish(&mut self, call: Running, status: Option<std::process::ExitStatus>) {
        output::verbose(format!(
            "mcp: ended id={} status={} in {} ms{}",
            call.id,
            status.map_or("unknown".to_string(), |s| s.to_string()),
            call.started.elapsed().as_millis(),
            if call.cancelled { " (cancelled)" } else { "" },
        ));
        if call.cancelled || self.closing {
            return;
        }
        let stdout = call.stdout.unwrap_or_default();
        let out = tools::parse_output(
            &stdout,
            status.and_then(|s| s.code()),
            status.and_then(|s| s.signal()),
        );
        let image = if call.image {
            tools::attach_image(&out)
        } else {
            None
        };
        let result = decorate(tools::call_result(&out, image), call.era, false);
        self.write(&response(&call.id, result));
    }

    /// SIGKILL the calls that did not end in time after SIGTERM.
    fn escalate(&mut self) {
        let now = Instant::now();
        for call in self.running.values_mut() {
            if call.kill_at.is_some_and(|at| now >= at) {
                call.kill_at = None;
                signal(&call.child, libc::SIGKILL);
                output::verbose(format!("mcp: killed id={} (SIGKILL)", call.id));
            }
        }
    }
}

/// `scryport mcp`: serve MCP on stdin and stdout until stdin ends. Returns the exit code.
pub fn serve() -> i32 {
    let (tx, rx) = mpsc::channel();
    let stdin_tx = tx.clone();
    // Never joined: after a write error it may stay blocked in read(2) until the process exits.
    let reader = std::thread::Builder::new()
        .name("mcp-stdin".into())
        .spawn(move || read_lines(std::io::stdin().lock(), MAX_LINE, &stdin_tx));
    if let Err(e) = reader {
        output::verbose(format!("mcp: cannot start the stdin reader: {e}"));
        return 1;
    }
    let mut server = Server {
        protocol: Protocol::default(),
        tx,
        running: HashMap::new(),
        closing: false,
        kill_grace: KILL_GRACE,
    };
    loop {
        let waiting_for_exit = server.running.values().any(|call| call.stdout.is_some());
        match rx.recv_timeout(if waiting_for_exit { REAP_TICK } else { TICK }) {
            Ok(event) => server.on_event(event),
            Err(RecvTimeoutError::Timeout) => {}
            // Cannot happen (the server holds a sender), but ends the same way as EOF.
            Err(RecvTimeoutError::Disconnected) => server.shut_down(),
        }
        server.reap();
        server.escalate();
        if server.closing && server.running.is_empty() {
            output::verbose("mcp: all calls ended, exiting");
            return 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn modern_meta() -> Value {
        json!({META_VERSION: MODERN, META_CAPABILITIES: {}})
    }

    fn modern(params: Value) -> Value {
        let mut params = params;
        params["_meta"] = modern_meta();
        params
    }

    fn line(v: Value) -> Vec<u8> {
        v.to_string().into_bytes()
    }

    fn nothing_runs(_: &str) -> bool {
        false
    }

    fn written(action: Action) -> Value {
        match action {
            Action::Write(v) => v,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    fn error_of(v: &Value) -> (i64, &Value) {
        (v["error"]["code"].as_i64().unwrap(), &v["id"])
    }

    // ---- parse_message ----

    #[test]
    fn parses_requests_notifications_and_ignores_responses() {
        assert_eq!(
            parse_message(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
            Incoming::Request {
                id: json!(1),
                method: "ping".into(),
                params: None
            }
        );
        assert_eq!(
            parse_message(br#"{"jsonrpc":"2.0","id":"a","method":"m","params":{"x":1}}"#),
            Incoming::Request {
                id: json!("a"),
                method: "m".into(),
                params: Some(json!({"x": 1}))
            }
        );
        assert_eq!(
            parse_message(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            Incoming::Notification {
                method: "notifications/initialized".into(),
                params: None
            }
        );
        assert_eq!(
            parse_message(br#"{"jsonrpc":"2.0","id":1,"result":{}}"#),
            Incoming::Ignore
        );
        assert_eq!(
            parse_message(br#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"x"}}"#),
            Incoming::Ignore
        );
    }

    #[test]
    fn rejects_what_is_not_a_request() {
        assert_eq!(parse_message(b"{not json"), Incoming::ParseError);
        assert_eq!(parse_message(b"\xff\xfe"), Incoming::ParseError);
        let invalid = |line: &[u8], id: Value| match parse_message(line) {
            Incoming::Invalid { id: got, .. } => assert_eq!(got, id, "{line:?}"),
            other => panic!("{line:?}: {other:?}"),
        };
        invalid(b"[]", Value::Null);
        invalid(
            b"[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]",
            Value::Null,
        );
        invalid(b"5", Value::Null);
        invalid(br#"{"id":1,"method":"ping"}"#, json!(1));
        invalid(br#"{"jsonrpc":"1.0","id":"x","method":"ping"}"#, json!("x"));
        invalid(br#"{"jsonrpc":"2.0","id":7,"method":5}"#, json!(7));
        invalid(br#"{"jsonrpc":"2.0","id":7}"#, json!(7));
        // an id that is not a string or an integer is never echoed
        invalid(
            br#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
            Value::Null,
        );
        invalid(
            br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            Value::Null,
        );
        invalid(
            br#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#,
            Value::Null,
        );
        invalid(
            br#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
            Value::Null,
        );
    }

    #[test]
    fn ids_of_different_types_are_different_keys() {
        assert_ne!(id_key(&json!(1)), id_key(&json!("1")));
        assert_eq!(id_key(&json!("a")), id_key(&json!("a")));
    }

    // ---- era decision ----

    #[test]
    fn the_era_follows_the_meta_version() {
        let era = |method: &str, params: Value, initialized: bool| {
            decide_era(method, Some(&params), initialized)
        };
        assert_eq!(era("tools/list", modern(json!({})), false), Ok(Era::Modern));
        // `_meta` wins over an earlier initialize
        assert_eq!(era("tools/list", modern(json!({})), true), Ok(Era::Modern));
        assert_eq!(
            era(
                "tools/list",
                json!({"_meta": {META_VERSION: "2025-06-18"}}),
                false
            ),
            Ok(Era::Legacy)
        );
        assert_eq!(era("tools/list", json!({}), true), Ok(Era::Legacy));
        assert_eq!(decide_era("tools/list", None, true), Ok(Era::Legacy));
        assert_eq!(decide_era("ping", None, false), Ok(Era::Legacy));
    }

    #[test]
    fn a_request_without_a_version_needs_initialize() {
        let e = decide_era("tools/list", None, false).unwrap_err();
        assert_eq!(e.code, INVALID_PARAMS);
        assert!(e.message.contains("initialize"), "{}", e.message);
        assert!(e.message.contains(META_VERSION), "{}", e.message);
        let e = decide_era("tools/call", Some(&json!({"_meta": {}})), false).unwrap_err();
        assert_eq!(e.code, INVALID_PARAMS);
    }

    #[test]
    fn modern_requests_need_the_capabilities() {
        for meta in [
            json!({META_VERSION: MODERN}),
            json!({META_VERSION: MODERN, META_CAPABILITIES: "x"}),
            json!({META_VERSION: MODERN, META_CAPABILITIES: null}),
        ] {
            let e = decide_era("tools/list", Some(&json!({"_meta": meta})), false).unwrap_err();
            assert_eq!(e.code, INVALID_PARAMS);
            assert!(e.message.contains(META_CAPABILITIES), "{}", e.message);
        }
    }

    #[test]
    fn an_unsupported_version_lists_the_supported_ones() {
        let e = decide_era(
            "tools/list",
            Some(&json!({"_meta": {META_VERSION: "1900-01-01", META_CAPABILITIES: {}}})),
            true,
        )
        .unwrap_err();
        assert_eq!(e.code, UNSUPPORTED_VERSION);
        assert_eq!(
            e.data,
            Some(json!({"supported": SUPPORTED, "requested": "1900-01-01"}))
        );
        assert_eq!(
            e.to_json(&json!(1)),
            json!({"jsonrpc": "2.0", "id": 1, "error": {
                "code": -32022, "message": "Unsupported protocol version",
                "data": {"supported": SUPPORTED, "requested": "1900-01-01"}}})
        );
    }

    #[test]
    fn a_malformed_meta_is_invalid_params() {
        for params in [
            json!({"_meta": 5}),
            json!({"_meta": null}),
            json!({"_meta": {META_VERSION: 7}}),
        ] {
            let e = decide_era("tools/list", Some(&params), true).unwrap_err();
            assert_eq!(e.code, INVALID_PARAMS, "{params}");
        }
    }

    // ---- decoration and negotiation ----

    #[test]
    fn modern_results_carry_the_result_type_and_the_server_info() {
        let r = decorate(json!({"a": 1}), Era::Modern, false);
        assert_eq!(
            r,
            json!({"a": 1, "resultType": "complete",
                   "_meta": {"io.modelcontextprotocol/serverInfo":
                             {"name": "scryport", "version": "0.1.0"}}})
        );
        let r = decorate(json!({"a": 1}), Era::Modern, true);
        assert_eq!(r["ttlMs"], 3_600_000);
        assert_eq!(r["cacheScope"], "public");
        assert_eq!(
            decorate(json!({"a": 1}), Era::Legacy, true),
            json!({"a": 1})
        );
    }

    #[test]
    fn initialize_answers_a_legacy_version() {
        assert_eq!(negotiate("2025-11-25"), "2025-11-25");
        assert_eq!(negotiate("2025-06-18"), "2025-06-18");
        assert_eq!(negotiate("2025-03-26"), "2025-03-26");
        assert_eq!(negotiate("2024-11-05"), "2024-11-05");
        assert_eq!(negotiate("2026-07-28"), "2025-11-25");
        assert_eq!(negotiate("1999-01-01"), "2025-11-25");
        assert_eq!(negotiate(""), "2025-11-25");
    }

    // ---- Protocol::process ----

    #[test]
    fn discover_lists_the_versions_and_is_cacheable() {
        let mut p = Protocol::default();
        let r = written(p.process(
            &line(
                json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover",
                         "params": modern(json!({}))}),
            ),
            &nothing_runs,
        ));
        let result = &r["result"];
        assert_eq!(r["id"], 1);
        assert_eq!(result["supportedVersions"], json!(SUPPORTED));
        assert_eq!(result["capabilities"], json!({"tools": {}}));
        assert_eq!(result["instructions"], INSTRUCTIONS);
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["ttlMs"], 3_600_000);
        assert_eq!(result["cacheScope"], "public");
        assert_eq!(
            result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "scryport"
        );
        // without a version and without initialize
        let r = written(p.process(
            &line(json!({"jsonrpc": "2.0", "id": 2, "method": "server/discover"})),
            &nothing_runs,
        ));
        assert_eq!(error_of(&r), (-32602, &json!(2)));
    }

    #[test]
    fn initialize_selects_the_legacy_era() {
        let mut p = Protocol::default();
        let init = |p: &mut Protocol, version: &str| {
            written(p.process(
                &line(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                             "params": {"protocolVersion": version, "capabilities": {},
                                        "clientInfo": {"name": "t", "version": "1"}}})),
                &nothing_runs,
            ))
        };
        let r = init(&mut p, "2025-06-18");
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "scryport");
        assert_eq!(r["result"]["capabilities"], json!({"tools": {}}));
        assert!(r["result"].get("resultType").is_none());
        assert!(r["result"].get("_meta").is_none());
        // the legacy tools/list needs no `_meta` and carries no modern fields
        let r = written(p.process(
            &line(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})),
            &nothing_runs,
        ));
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 30);
        assert!(r["result"].get("resultType").is_none());
        assert!(r["result"].get("ttlMs").is_none());
        // a modern request is still served as modern
        let r = written(p.process(
            &line(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list",
                         "params": modern(json!({}))})),
            &nothing_runs,
        ));
        assert_eq!(r["result"]["resultType"], "complete");
        assert_eq!(
            init(&mut p, "1999-01-01")["result"]["protocolVersion"],
            "2025-11-25"
        );
        let bad = written(p.process(
            &line(json!({"jsonrpc": "2.0", "id": 4, "method": "initialize", "params": {}})),
            &nothing_runs,
        ));
        assert_eq!(error_of(&bad), (-32602, &json!(4)));
    }

    #[test]
    fn ping_always_answers() {
        let mut p = Protocol::default();
        let r = written(p.process(
            &line(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})),
            &nothing_runs,
        ));
        assert_eq!(r["result"], json!({}));
        let r = written(p.process(
            &line(json!({"jsonrpc": "2.0", "id": 2, "method": "ping",
                         "params": modern(json!({}))})),
            &nothing_runs,
        ));
        assert_eq!(r["result"]["resultType"], "complete");
    }

    #[test]
    fn tools_list_is_stable_and_has_a_single_page() {
        let mut p = Protocol::default();
        let list = |p: &mut Protocol, params: Value| {
            written(p.process(
                &line(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
                             "params": params})),
                &nothing_runs,
            ))
        };
        let a = list(&mut p, modern(json!({})));
        let b = list(&mut p, modern(json!({"cursor": null})));
        assert_eq!(a, b);
        assert_eq!(a["result"]["tools"].as_array().unwrap().len(), 30);
        let e = list(&mut p, modern(json!({"cursor": "next"})));
        assert_eq!(error_of(&e), (-32602, &json!(1)));
    }

    #[test]
    fn an_unknown_method_is_not_found() {
        let mut p = Protocol::default();
        for method in ["logging/setLevel", "resources/list", "prompts/list", "nope"] {
            let e = written(p.process(
                &line(json!({"jsonrpc": "2.0", "id": "m", "method": method,
                             "params": modern(json!({}))})),
                &nothing_runs,
            ));
            assert_eq!(error_of(&e), (-32601, &json!("m")), "{method}");
        }
    }

    #[test]
    fn notifications_get_no_response() {
        let mut p = Protocol::default();
        for method in [
            "notifications/initialized",
            "notifications/whatever",
            "tools/list",
        ] {
            // no `_meta` check for a notification, even for a method that needs one
            assert_eq!(
                p.process(
                    &line(json!({"jsonrpc": "2.0", "method": method})),
                    &nothing_runs
                ),
                Action::Nothing,
                "{method}"
            );
        }
        assert_eq!(
            p.process(
                &line(json!({"jsonrpc": "2.0", "id": 1, "result": {}})),
                &nothing_runs
            ),
            Action::Nothing
        );
    }

    #[test]
    fn cancellation_names_the_call_by_its_request_id() {
        let mut p = Protocol::default();
        let cancel = |p: &mut Protocol, id: Value| {
            p.process(
                &line(
                    json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                             "params": {"requestId": id, "reason": "x"}}),
                ),
                &nothing_runs,
            )
        };
        assert_eq!(cancel(&mut p, json!(5)), Action::Cancel("5".into()));
        assert_eq!(cancel(&mut p, json!("5")), Action::Cancel("\"5\"".into()));
        assert_eq!(cancel(&mut p, json!(null)), Action::Nothing);
        assert_eq!(
            p.process(
                &line(json!({"jsonrpc": "2.0", "method": "notifications/cancelled"})),
                &nothing_runs
            ),
            Action::Nothing
        );
    }

    fn call(p: &mut Protocol, params: Value, running: &dyn Fn(&str) -> bool) -> Action {
        p.process(
            &line(json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": params})),
            running,
        )
    }

    #[test]
    fn a_call_becomes_an_invocation() {
        let mut p = Protocol::default();
        let Action::Call {
            id,
            era,
            invocation,
        } = call(
            &mut p,
            modern(
                json!({"name": "click", "arguments": {"session": "s1", "x": -5, "y": 10,
                                                         "button": "right"}}),
            ),
            &nothing_runs,
        )
        else {
            panic!("expected a call");
        };
        assert_eq!(id, json!(9));
        assert_eq!(era, Era::Modern);
        assert_eq!(
            invocation.argv,
            ["--session=s1", "click", "--button=right", "--", "-5", "10"]
        );
        // arguments may be left out
        let Action::Call { invocation, .. } =
            call(&mut p, modern(json!({"name": "status"})), &nothing_runs)
        else {
            panic!("expected a call");
        };
        assert_eq!(invocation.argv, ["status"]);
    }

    #[test]
    fn call_errors_are_json_rpc_errors() {
        let mut p = Protocol::default();
        let e = written(call(&mut p, modern(json!({"name": "nope"})), &nothing_runs));
        assert_eq!(error_of(&e), (-32602, &json!(9)));
        assert_eq!(e["error"]["message"], "Unknown tool: nope");
        for params in [
            modern(json!({})),
            modern(json!({"name": 5})),
            modern(json!({"name": "status", "arguments": "x"})),
            modern(json!({"name": "status", "arguments": null})),
            modern(json!({"name": "status", "arguments": [1]})),
        ] {
            let e = written(call(&mut p, params.clone(), &nothing_runs));
            assert_eq!(error_of(&e), (-32602, &json!(9)), "{params}");
        }
        let e = written(call(&mut p, modern(json!({"name": "status"})), &|key| {
            key == "9"
        }));
        assert_eq!(error_of(&e), (-32600, &json!(9)));
    }

    #[test]
    fn a_wrong_argument_is_a_tool_result() {
        let mut p = Protocol::default();
        let r = written(call(
            &mut p,
            modern(json!({"name": "click", "arguments": {"x": "a", "y": 1}})),
            &nothing_runs,
        ));
        let result = &r["result"];
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"]["error"]["code"], "usage");
        assert_eq!(
            result["structuredContent"]["error"]["details"],
            json!({"argument": "x"})
        );
        assert_eq!(result["resultType"], "complete");
        assert_eq!(
            result["content"][0]["text"],
            result["structuredContent"].to_string()
        );
    }

    // ---- reading lines ----

    fn collect(input: &[u8], cap: usize) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        // a tiny buffer makes lines span several fill_buf calls
        read_lines(
            std::io::BufReader::with_capacity(4, Cursor::new(input.to_vec())),
            cap,
            &tx,
        );
        drop(tx);
        rx.iter()
            .map(|e| match e {
                Event::Line(l) => format!("line:{}", String::from_utf8_lossy(&l)),
                Event::TooLong => "too long".into(),
                Event::Eof => "eof".into(),
                Event::Output { .. } => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn lines_are_split_at_newlines() {
        assert_eq!(
            collect(b"abcdefghij\nxy\n\nlast", 100),
            ["line:abcdefghij", "line:xy", "line:", "eof"]
        );
        assert_eq!(collect(b"", 100), ["eof"]);
    }

    #[test]
    fn a_line_over_the_cap_is_discarded_up_to_its_newline() {
        assert_eq!(
            collect(b"0123456789\nabc\n0123456789abcdefghij\nxyz\n", 10),
            ["line:0123456789", "line:abc", "too long", "line:xyz", "eof"]
        );
        assert_eq!(collect(b"0123456789a", 10), ["eof"]);
        assert_eq!(collect(b"0123456789a\n", 10), ["too long", "eof"]);
    }

    // ---- cancellation: SIGTERM, then SIGKILL after the grace (§5.9) ----

    /// A server with a short kill grace and one running call whose child ignores SIGTERM.
    fn server_with_a_stubborn_call(grace: Duration) -> (Server, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let mut cmd = Command::new("sleep");
        cmd.arg("30").stdin(Stdio::null()).stdout(Stdio::null());
        // SAFETY: the closure only calls signal(2), which is async-signal-safe; the ignored
        // disposition survives exec.
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                Ok(())
            });
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "the test needs a child that ignores SIGTERM, which spawn_child cannot make"
        )]
        let child = cmd.spawn().expect("sleep starts");
        let mut server = Server {
            protocol: Protocol::default(),
            tx,
            running: HashMap::new(),
            closing: false,
            kill_grace: grace,
        };
        server.running.insert(
            "1".into(),
            Running {
                child,
                id: json!(1),
                era: Era::Modern,
                image: false,
                cancelled: false,
                kill_at: None,
                started: Instant::now(),
                stdout: None,
            },
        );
        (server, rx)
    }

    #[test]
    fn a_call_that_ignores_sigterm_is_killed_after_the_grace() {
        let grace = Duration::from_millis(300);
        let (mut server, _rx) = server_with_a_stubborn_call(grace);
        let cancelled_at = Instant::now();
        server.shut_down();
        assert!(server.running["1"].cancelled);
        // Within the grace the child ignores SIGTERM and is still running; nothing escalates.
        std::thread::sleep(Duration::from_millis(100));
        server.escalate();
        let call = server.running.get_mut("1").unwrap();
        assert!(call.kill_at.is_some(), "SIGKILL is not due yet");
        assert!(
            matches!(call.child.try_wait(), Ok(None)),
            "SIGTERM is ignored"
        );
        // After the grace, escalate() sends SIGKILL (and clears kill_at).
        while server.running["1"].kill_at.is_some() {
            assert!(cancelled_at.elapsed() < grace + Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(20));
            server.escalate();
        }
        assert!(
            cancelled_at.elapsed() >= grace,
            "killed before the grace ended"
        );
        let mut call = server.running.remove("1").unwrap();
        let status = call.child.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn a_cancelled_call_is_reaped_without_a_response() {
        let (mut server, _rx) = server_with_a_stubborn_call(Duration::from_millis(100));
        server.shut_down();
        let started = Instant::now();
        // The child's output is complete (as the stdout thread reports at its end).
        server.running.get_mut("1").unwrap().stdout = Some(Vec::new());
        while !server.running.is_empty() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the call was not reaped"
            );
            std::thread::sleep(Duration::from_millis(20));
            server.escalate();
            server.reap();
        }
        // finish() returns early for a cancelled call: the server stays closed and quiet.
        assert!(server.closing);
    }
}
