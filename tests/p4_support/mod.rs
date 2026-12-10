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
use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
