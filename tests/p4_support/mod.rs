//! Helpers for the Phase 4 integration tests, used as
//! `mod common; mod p2_support; mod p3_support; mod p4_support;`.
//!
//! Phase 4 adds the error code `interrupted` (exit code 1; phase4 §8.2). `p3_support::run` and
//! `run_without_session` check the exit code with the Phase 3 table and refuse a process that
//! was killed by a signal, so a test that may see `interrupted` runs its commands through the
//! functions here, and a test that sends signals to `scryport test` uses [`Background`].
#![allow(
    dead_code,
    reason = "each integration-test crate uses a different subset of the shared helpers"
)]
use crate::common::Run;
use crate::p3_support;
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Once;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Path of a program of the `scryport-c-fixture` package (`scryport-c-fixture`,
/// `scryport-c-fixture-noadapter` or `scryport-c-adapter-test`): next to the scryport binary,
/// built on demand with `cargo build -p scryport-c-fixture` when it is missing (the container
/// job builds it beforehand with `cargo build --workspace`).
pub fn c_bin(name: &str) -> PathBuf {
    static BUILD: Once = Once::new();
    let path = Path::new(env!("CARGO_BIN_EXE_scryport"))
        .parent()
        .unwrap()
        .join(name);
    if !path.exists() {
        BUILD.call_once(|| {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let status = Command::new(cargo)
                .args(["build", "-p", "scryport-c-fixture"])
                .status();
            assert!(
                status.is_ok_and(|s| s.success()),
                "cargo build -p scryport-c-fixture failed"
            );
        });
    }
    assert!(
        path.exists(),
        "{} not found; build it with `cargo build -p scryport-c-fixture`",
        path.display()
    );
    path
}

/// Exit code required by phase4 §8.2 (and phases 1 to 3) for an `error.code`.
pub fn p4_exit_code_for(code: &str) -> i32 {
    match code {
        "interrupted" => 1,
        other => p3_support::p3_exit_code_for(other),
    }
}

/// Run `c` and check the one-line JSON on stdout, the empty stderr and the exit code.
fn execute(mut c: Command, args: &[&str]) -> Run {
    let t = Instant::now();
    let out = c.output().unwrap();
    let elapsed = t.elapsed();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.matches('\n').count(), 1, "stdout: {stdout:?}");
    let json: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {stdout:?}"));
    assert!(json.is_object());
    assert!(
        out.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = out.status.code().expect("killed by signal");
    let expected = if json["ok"] == true {
        0
    } else {
        p4_exit_code_for(json["error"]["code"].as_str().expect("error.code"))
    };
    assert_eq!(code, expected, "exit code for {args:?}: {stdout}");
    Run {
        code,
        json,
        elapsed,
    }
}

/// Run a command without `--session` (`test`, `sessions`, `stop --all`): `XDG_RUNTIME_DIR` is
/// `rt` and `SCRYPORT_SESSION` is removed. `envs` are set on top.
pub fn run_without_session(rt: &Path, args: &[&str], envs: &[(&str, &str)]) -> Run {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
    c.args(args)
        .env("XDG_RUNTIME_DIR", rt)
        .env_remove("SCRYPORT_SESSION");
    for (k, v) in envs {
        c.env(k, v);
    }
    execute(c, args)
}

/// The names of the sessions that `scryport sessions` lists in the runtime directory `rt`.
pub fn sessions(rt: &Path) -> Vec<String> {
    let r = run_without_session(rt, &["sessions"], &[]);
    assert!(r.ok(), "{}", r.json);
    r.json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session"].as_str().unwrap().to_string())
        .collect()
}

/// Wait until a session whose name starts with `prefix` is listed and its application has
/// printed its `ready` event (so `launch` is over or about to be); returns the session's name.
pub fn wait_for_session(rt: &Path, prefix: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(name) = sessions(rt).into_iter().find(|n| n.starts_with(prefix)) {
            let log = rt.join("scryport").join(&name).join("app.stdout.log");
            if std::fs::read_to_string(log).is_ok_and(|s| s.contains("\"ready\"")) {
                return name;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no session with the prefix {prefix:?} became ready within {timeout:?}: {:?}",
            sessions(rt)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How a background `scryport` ended.
pub struct Finished {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
    /// From the last signal sent to the process until it ended.
    pub elapsed: Duration,
}

impl Finished {
    /// The signal that ended the process, if one did.
    pub fn signal(&self) -> Option<i32> {
        self.status.signal()
    }

    /// The one JSON line of stdout.
    pub fn json(&self) -> Value {
        assert_eq!(
            self.stdout.matches('\n').count(),
            1,
            "stdout: {:?}",
            self.stdout
        );
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?}", self.stdout))
    }
}

/// A `scryport` process that runs while the test sends signals to it.
pub struct Background {
    child: Child,
    out: Option<JoinHandle<String>>,
    err: Option<JoinHandle<String>>,
    signalled_at: Option<Instant>,
}

fn drain(mut r: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = r.read_to_string(&mut s);
        s
    })
}

impl Background {
    /// Start `scryport args...` with `XDG_RUNTIME_DIR` set to `rt` and no `SCRYPORT_SESSION`.
    pub fn spawn(rt: &Path, args: &[&str]) -> Background {
        let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
        c.args(args);
        Background::start(c, rt)
    }

    /// Like [`Background::spawn`], but SIGHUP is ignored when `scryport` starts (as `nohup`
    /// leaves it).
    pub fn spawn_ignoring_sighup(rt: &Path, args: &[&str]) -> Background {
        let mut c = Command::new("sh");
        c.args(["-c", "trap '' HUP; exec \"$@\"", "sh"])
            .arg(env!("CARGO_BIN_EXE_scryport"))
            .args(args);
        Background::start(c, rt)
    }

    fn start(mut c: Command, rt: &Path) -> Background {
        c.env("XDG_RUNTIME_DIR", rt)
            .env_remove("SCRYPORT_SESSION")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[expect(
            clippy::disallowed_methods,
            reason = "the test sends signals to the process, which `output()` cannot do"
        )]
        let mut child = c.spawn().unwrap();
        let out = drain(child.stdout.take().unwrap());
        let err = drain(child.stderr.take().unwrap());
        Background {
            child,
            out: Some(out),
            err: Some(err),
            signalled_at: None,
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Send `sig` to the process.
    pub fn signal(&mut self, sig: i32) {
        // SAFETY: plain kill(2) on the pid of a child that this value has not reaped yet.
        let r = unsafe { libc::kill(self.child.id() as i32, sig) };
        assert_eq!(r, 0, "kill failed: {}", std::io::Error::last_os_error());
        self.signalled_at = Some(Instant::now());
    }

    /// The process is still running.
    pub fn running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Wait for the process to end (it is killed, and the test fails, after `limit`).
    pub fn wait(mut self, limit: Duration) -> Finished {
        let deadline = Instant::now() + limit;
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("scryport (pid {}) did not end within {limit:?}", self.pid());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let ended = Instant::now();
        Finished {
            status,
            stdout: self.out.take().unwrap().join().unwrap(),
            stderr: self.err.take().unwrap().join().unwrap(),
            elapsed: ended.saturating_duration_since(self.signalled_at.unwrap_or(ended)),
        }
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        // A test that failed half-way must not leave the process behind.
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Stops every session in a runtime directory when dropped, so that a test that fails leaves no
/// session and no application behind (the `test` sessions have names the harness does not know).
pub struct StopAll(pub std::path::PathBuf);

impl Drop for StopAll {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_scryport"))
            .args(["stop", "--all"])
            .env("XDG_RUNTIME_DIR", &self.0)
            .env_remove("SCRYPORT_SESSION")
            .output();
    }
}

/// The MCP revision whose requests carry their own `_meta` (doc/phase4.md §5.3).
pub const MODERN_VERSION: &str = "2026-07-28";

/// `scryport [extra_args] mcp` as a child process that a test talks to over stdio.
///
/// Every read has a deadline. A reader thread forwards the raw lines of stdout; they are checked
/// (one JSON object with `"jsonrpc": "2.0"` per line) on the test thread, so that a malformed
/// line fails the test instead of looking like a timeout. The process is killed when the value
/// is dropped (its children then get SIGTERM from the parent-death signal).
pub struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    /// Messages that arrived while the test waited for another one.
    inbox: VecDeque<Value>,
    err: Option<JoinHandle<String>>,
    stderr: Option<String>,
    status: Option<ExitStatus>,
}

impl McpClient {
    /// Start `scryport <extra_args> mcp` with `XDG_RUNTIME_DIR` set to `rt` and no
    /// `SCRYPORT_SESSION`.
    pub fn start(rt: &Path, extra_args: &[&str]) -> McpClient {
        let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
        c.args(extra_args)
            .arg("mcp")
            .env("XDG_RUNTIME_DIR", rt)
            .env_remove("SCRYPORT_SESSION")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[expect(
            clippy::disallowed_methods,
            reason = "the test talks to the server over its stdin and stdout, which `output()` cannot do"
        )]
        let mut child = c.spawn().unwrap();
        let stdin = child.stdin.take();
        let out = child.stdout.take().unwrap();
        let err = drain(child.stderr.take().unwrap());
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).split(b'\n') {
                let Ok(line) = line else { break };
                if tx
                    .send(String::from_utf8_lossy(&line).into_owned())
                    .is_err()
                {
                    break;
                }
            }
        });
        McpClient {
            child,
            stdin,
            lines,
            inbox: VecDeque::new(),
            err: Some(err),
            stderr: None,
            status: None,
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Write one raw line (a newline is added).
    pub fn send_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin is closed");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    pub fn send(&mut self, message: &Value) {
        self.send_raw(&message.to_string());
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(&serde_json::json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn request(&mut self, id: impl Into<Value>, method: &str, params: Value) {
        self.send(
            &serde_json::json!({"jsonrpc": "2.0", "id": id.into(), "method": method, "params": params}),
        );
    }

    /// A request of revision 2026-07-28: `params._meta` gets the version and empty capabilities.
    pub fn request_modern(&mut self, id: impl Into<Value>, method: &str, params: Value) {
        let mut params = params;
        params["_meta"] = serde_json::json!({
            "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        self.request(id, method, params);
    }

    /// `tools/call` of revision 2026-07-28.
    pub fn call(&mut self, id: impl Into<Value>, tool: &str, arguments: Value) {
        self.request_modern(
            id,
            "tools/call",
            serde_json::json!({"name": tool, "arguments": arguments}),
        );
    }

    fn parse(line: &str) -> Value {
        let v: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line:?}"));
        assert!(v.is_object(), "stdout line is not an object: {line:?}");
        assert_eq!(v["jsonrpc"], "2.0", "stdout line: {line:?}");
        v
    }

    /// The next message, from the ones that were set aside first; `None` after `timeout` or when
    /// the server's stdout is closed.
    pub fn recv(&mut self, timeout: Duration) -> Option<Value> {
        if let Some(v) = self.inbox.pop_front() {
            return Some(v);
        }
        match self.lines.recv_timeout(timeout) {
            Ok(line) => Some(Self::parse(&line)),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }

    /// The message with this `id`; the others that arrive meanwhile are kept for later. `None`
    /// after `timeout`.
    pub fn try_response(&mut self, id: impl Into<Value>, timeout: Duration) -> Option<Value> {
        let id = id.into();
        if let Some(i) = self.inbox.iter().position(|m| m["id"] == id) {
            return self.inbox.remove(i);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let v = Self::parse(&line);
                    if v["id"] == id {
                        return Some(v);
                    }
                    self.inbox.push_back(v);
                }
                Err(_) => return None,
            }
        }
    }

    /// Like [`McpClient::try_response`], but a missing response fails the test.
    pub fn response(&mut self, id: impl Into<Value>, timeout: Duration) -> Value {
        let id = id.into();
        self.try_response(id.clone(), timeout)
            .unwrap_or_else(|| panic!("no response to id {id} within {timeout:?}"))
    }

    /// The messages that were set aside while waiting for others.
    pub fn pending(&self) -> Vec<Value> {
        self.inbox.iter().cloned().collect()
    }

    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Wait for the server to end; `None` if it is still running after `timeout`.
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                self.status = Some(s);
                return Some(s);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Everything the server wrote to stderr; only after it ended.
    pub fn stderr(&mut self) -> String {
        assert!(self.status.is_some(), "stderr() needs wait_exit() first");
        if let Some(t) = self.err.take() {
            self.stderr = Some(t.join().unwrap());
        }
        self.stderr.clone().unwrap_or_default()
    }

    /// The messages the server wrote after the last one the test took; only after it ended.
    pub fn leftover(&mut self) -> Vec<Value> {
        assert!(self.status.is_some(), "leftover() needs wait_exit() first");
        let mut v: Vec<Value> = self.inbox.drain(..).collect();
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(2)) {
            v.push(Self::parse(&line));
        }
        v
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        // A test that failed half-way must not leave the server (or, through its parent-death
        // signal, its children) behind.
        self.stdin = None;
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Run `scryport args...` (no `--session`; `XDG_RUNTIME_DIR` is `rt`) and return its one line of
/// stdout without the newline, and that line parsed. The exit code is not checked.
pub fn run_cli(rt: &Path, args: &[&str]) -> (String, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_scryport"))
        .args(args)
        .env("XDG_RUNTIME_DIR", rt)
        .env_remove("SCRYPORT_SESSION")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let line = stdout
        .strip_suffix('\n')
        .unwrap_or_else(|| panic!("stdout has no final newline: {stdout:?}"));
    assert!(!line.contains('\n'), "stdout: {stdout:?}");
    let json = serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}"));
    (line.to_string(), json)
}

/// Decode standard base64 with padding (the image of a `screenshot` result).
pub fn base64_decode(s: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("not a base64 character: {:?}", c as char),
    };
    assert_eq!(s.len() % 4, 0, "base64 length");
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for quad in s.as_bytes().chunks(4) {
        let pad = quad.iter().rev().take_while(|c| **c == b'=').count();
        assert!(pad <= 2, "base64 padding");
        let mut n = 0u32;
        for c in &quad[..4 - pad] {
            n = (n << 6) | u32::from(value(*c));
        }
        n <<= 6 * pad as u32;
        out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
    }
    out
}
