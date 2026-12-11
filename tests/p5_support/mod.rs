//! Helpers for the Phase 5 integration tests, used as
//! `mod common; mod p2_support; mod p3_support; mod p4_support; mod p5_support;`.
//!
//! Phase 5 adds no error code (doc/phase5.md P5-D5), so the exit codes are the ones of Phase 4.
#![allow(
    dead_code,
    reason = "each integration-test crate uses a different subset of the shared helpers"
)]
use crate::common::{Harness, Run};
use crate::p4_support;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Exit code required for an `error.code` (Phase 5 adds none: the table of Phase 4).
pub fn p5_exit_code_for(code: &str) -> i32 {
    p4_support::p4_exit_code_for(code)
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
        p5_exit_code_for(json["error"]["code"].as_str().expect("error.code"))
    };
    assert_eq!(code, expected, "exit code for {args:?}: {stdout}");
    Run {
        code,
        json,
        elapsed,
    }
}

/// Run the scryport CLI for `h`'s session; same contract as `Harness::cmd`.
pub fn run(h: &Harness, args: &[&str]) -> Run {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
    c.arg("--session")
        .arg(&h.session)
        .args(args)
        .env("XDG_RUNTIME_DIR", h.rt.path())
        .env_remove("SCRYPORT_SESSION");
    execute(c, args)
}

/// Run a command without `--session`: `XDG_RUNTIME_DIR` is `rt` and `SCRYPORT_SESSION` is
/// removed. `envs` are set on top.
pub fn run_without_session(rt: &Path, args: &[&str], envs: &[(&str, &str)]) -> Run {
    p4_support::run_without_session(rt, args, envs)
}

fn drain(mut r: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = r.read_to_string(&mut s);
        s
    })
}

/// `scryport [extra_args] mcp` whose stdout the test holds as a plain pipe end, so that it can
/// close it while the server runs (the server's next write then fails with EPIPE). stderr is
/// drained by a thread from the start. The process is killed when the value is dropped.
pub struct RawMcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    err: Option<JoinHandle<String>>,
    stderr: Option<String>,
    status: Option<ExitStatus>,
}

impl RawMcp {
    /// Start `scryport <extra_args> mcp` with `XDG_RUNTIME_DIR` set to `rt` and no
    /// `SCRYPORT_SESSION`.
    pub fn start(rt: &Path, extra_args: &[&str]) -> RawMcp {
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
        let stdout = child.stdout.take();
        let err = drain(child.stderr.take().unwrap());
        RawMcp {
            child,
            stdin,
            stdout,
            err: Some(err),
            stderr: None,
            status: None,
        }
    }

    /// Write one message as a line.
    pub fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin is closed");
        stdin.write_all(message.to_string().as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    /// Close the test's end of the server's stdout.
    pub fn close_stdout(&mut self) {
        self.stdout = None;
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
}

impl Drop for RawMcp {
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
