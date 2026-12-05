//! Shared integration-test harness. Every harness owns a short private XDG_RUNTIME_DIR under /tmp
//! (the control socket path must fit into sun_path) and a unique session name.
#![allow(dead_code)]
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub struct Run {
    pub code: i32,
    pub json: Value,
    pub elapsed: Duration,
}

impl Run {
    pub fn ok(&self) -> bool {
        self.json["ok"] == true
    }

    pub fn error_code(&self) -> &str {
        self.json["error"]["code"].as_str().unwrap_or("")
    }
}

/// Exit code required by spec §7.2 for an `error.code`.
pub fn exit_code_for(code: &str) -> i32 {
    match code {
        "dependency_missing"
        | "display_start_failed"
        | "display_lost"
        | "app_start_failed"
        | "window_not_found"
        | "version_mismatch"
        | "internal" => 1,
        "usage" | "out_of_bounds" | "unknown_key" | "unsupported_character" => 2,
        "session_not_found" | "session_exists" => 3,
        "timeout" => 4,
        "app_exited" | "app_not_running" => 5,
        other => panic!("unknown error code {other:?}"),
    }
}

pub struct Harness {
    pub rt: Arc<tempfile::TempDir>,
    pub session: String,
}

fn unique_name(tag: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = format!("{tag}-{}-{n}", std::process::id());
    assert!(name.len() <= 30, "session name too long: {name}");
    name
}

impl Harness {
    pub fn new(tag: &str) -> Harness {
        let rt = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        Harness {
            rt: Arc::new(rt),
            session: unique_name(tag),
        }
    }

    /// Another session in the same runtime directory.
    pub fn sibling(&self, tag: &str) -> Harness {
        Harness {
            rt: self.rt.clone(),
            session: unique_name(tag),
        }
    }

    pub fn session_dir(&self) -> PathBuf {
        self.rt.path().join("scryport").join(&self.session)
    }

    pub fn cmd(&self, args: &[&str]) -> Run {
        self.cmd_env(args, &[], &[])
    }

    pub fn cmd_env(&self, args: &[&str], envs: &[(&str, &str)], removes: &[&str]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
        c.arg("--session")
            .arg(&self.session)
            .args(args)
            .env("XDG_RUNTIME_DIR", self.rt.path())
            .env_remove("SCRYPORT_SESSION");
        for (k, v) in envs {
            c.env(k, v);
        }
        for k in removes {
            c.env_remove(k);
        }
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
            exit_code_for(json["error"]["code"].as_str().expect("error.code"))
        };
        assert_eq!(code, expected, "exit code for {args:?}: {stdout}");
        Run {
            code,
            json,
            elapsed,
        }
    }

    /// Launch `argv` with `--no-wait` and assert success.
    pub fn launch_no_wait(&self, extra: &[&str], argv: &[&str]) -> Run {
        let mut args = vec!["launch", "--no-wait"];
        args.extend_from_slice(extra);
        args.push("--");
        args.extend_from_slice(argv);
        let r = self.cmd(&args);
        assert!(r.ok(), "launch failed: {}", r.json);
        r
    }

    /// (supervisor, xvfb, app) pids from `status`.
    pub fn pids(&self) -> (u32, u32, u32) {
        let s = self.cmd(&["status"]);
        assert!(s.ok(), "{}", s.json);
        (
            s.json["supervisor_pid"].as_u64().unwrap() as u32,
            s.json["xvfb_pid"].as_u64().unwrap() as u32,
            s.json["app"]["pid"].as_u64().unwrap() as u32,
        )
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // Best effort: stop the session, then kill whatever the session file still names.
        let _ = Command::new(env!("CARGO_BIN_EXE_scryport"))
            .args(["--session", &self.session, "stop"])
            .env("XDG_RUNTIME_DIR", self.rt.path())
            .env_remove("SCRYPORT_SESSION")
            .output();
        if let Ok(data) = std::fs::read(self.session_dir().join("session.json"))
            && let Ok(v) = serde_json::from_slice::<Value>(&data)
        {
            for key in ["app_pid", "xvfb_pid", "supervisor_pid"] {
                if let Some(pid) = v[key].as_u64() {
                    kill9(pid as u32);
                }
            }
        }
    }
}

pub fn kill9(pid: u32) {
    // SAFETY: plain kill(2); the pids come from a session this test started.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

/// True if the process exists and is not a zombie.
pub fn pid_alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat
        .rfind(')')
        .and_then(|i| stat[i + 1..].split_whitespace().next().map(str::to_owned));
    state.as_deref() != Some("Z")
}

pub fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Pids (other than this process) whose command line contains `marker`.
pub fn procs_matching(marker: &str) -> Vec<u32> {
    let me = std::process::id();
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == me {
            continue;
        }
        if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline"))
            && String::from_utf8_lossy(&cmdline).contains(marker)
            && pid_alive(pid)
        {
            out.push(pid);
        }
    }
    out
}

/// Absolute path of `name` found on the test process's PATH.
pub fn find_on_path(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH");
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} not on PATH"))
}

pub fn path_str(p: &Path) -> &str {
    p.to_str().unwrap()
}
