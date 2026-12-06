//! Shared integration-test harness. Every harness owns a short private XDG_RUNTIME_DIR under /tmp
//! (the control socket path must fit into sun_path) and a unique session name.
#![allow(
    dead_code,
    reason = "each integration-test crate uses a different subset of the shared harness"
)]
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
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

/// Path of the `scryport-echo` fixture: `SCRYPORT_ECHO_BIN`, else next to the scryport binary
/// (built on demand with `cargo build -p scryport-echo`).
pub fn echo_bin() -> PathBuf {
    static BUILD: Once = Once::new();
    if let Some(p) = std::env::var_os("SCRYPORT_ECHO_BIN") {
        return PathBuf::from(p);
    }
    let path = Path::new(env!("CARGO_BIN_EXE_scryport"))
        .parent()
        .unwrap()
        .join("scryport-echo");
    if !path.exists() {
        BUILD.call_once(|| {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let status = Command::new(cargo)
                .args(["build", "-p", "scryport-echo"])
                .status();
            assert!(
                status.is_ok_and(|s| s.success()),
                "cargo build -p scryport-echo failed"
            );
        });
    }
    assert!(
        path.exists(),
        "echo fixture not found at {}; build it with `cargo build -p scryport-echo` or set SCRYPORT_ECHO_BIN",
        path.display()
    );
    path
}

/// Decoded screenshot: (width, height, RGBA bytes).
pub type Pixels = (u32, u32, Vec<u8>);

/// 0xRRGGBB of the pixel at (x, y).
pub fn pixel(img: &Pixels, x: u32, y: u32) -> u32 {
    assert!(
        x < img.0 && y < img.1,
        "pixel ({x},{y}) outside {}x{}",
        img.0,
        img.1
    );
    let i = ((y * img.0 + x) * 4) as usize;
    assert_eq!(img.2[i + 3], 255, "alpha must be opaque");
    (u32::from(img.2[i]) << 16) | (u32::from(img.2[i + 1]) << 8) | u32::from(img.2[i + 2])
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

    /// `launch -- <echo> <echo_args>` with the default window wait; asserts success.
    pub fn launch_echo(&self, echo_args: &[&str]) -> Run {
        self.launch_echo_with(&[], echo_args)
    }

    /// Like `launch_echo` with extra `launch` options before `--`.
    pub fn launch_echo_with(&self, launch_args: &[&str], echo_args: &[&str]) -> Run {
        let echo = echo_bin();
        let mut args = vec!["launch"];
        args.extend_from_slice(launch_args);
        args.extend_from_slice(&["--", path_str(&echo)]);
        args.extend_from_slice(echo_args);
        let r = self.cmd(&args);
        assert!(r.ok(), "launch failed: {}", r.json);
        r
    }

    /// The echo fixture's JSON events (stdout lines starting with `{`).
    pub fn echo_events(&self) -> Vec<Value> {
        let r = self.cmd(&["logs", "--stream", "stdout", "--tail", "100000"]);
        assert!(r.ok(), "{}", r.json);
        r.json["stdout"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|l| l.as_str())
            .filter(|l| l.starts_with('{'))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Take a screenshot (extra args after `screenshot`) and decode the PNG.
    pub fn screenshot_pixels(&self, extra_args: &[&str]) -> Pixels {
        let mut args = vec!["screenshot"];
        args.extend_from_slice(extra_args);
        let r = self.cmd(&args);
        assert!(r.ok(), "screenshot failed: {}", r.json);
        let path = r.json["path"].as_str().unwrap();
        let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        buf.truncate(info.buffer_size());
        assert_eq!(r.json["width"], info.width);
        assert_eq!(r.json["height"], info.height);
        (info.width, info.height, buf)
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
