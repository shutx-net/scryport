//! Helpers for the Phase 2 integration tests, used as `mod common; mod p2_support;`.
//!
//! `common::exit_code_for` panics on error codes it does not know, so a test that may see one
//! of the four Phase 2 codes runs its commands through [`run`] instead of `Harness::cmd`.
#![allow(
    dead_code,
    reason = "each integration-test crate uses a different subset of the shared helpers"
)]
use crate::common::{self, Harness, Run};
use serde_json::Value;
use std::process::Command;
use std::time::{Duration, Instant};

/// Exit code required by phase2 §7.3 and phase1 §7.2 for an `error.code`.
pub fn p2_exit_code_for(code: &str) -> i32 {
    match code {
        "adapter_not_connected" => 3,
        "method_not_supported" => 2,
        "node_not_found" | "adapter_error" => 1,
        other => common::exit_code_for(other),
    }
}

/// Run the scryport CLI for `h`'s session; same contract as `Harness::cmd`.
pub fn run(h: &Harness, args: &[&str]) -> Run {
    run_env(h, args, &[], &[])
}

/// Like `Harness::cmd_env`, but the exit code is checked with [`p2_exit_code_for`].
pub fn run_env(h: &Harness, args: &[&str], envs: &[(&str, &str)], removes: &[&str]) -> Run {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
    c.arg("--session")
        .arg(&h.session)
        .args(args)
        .env("XDG_RUNTIME_DIR", h.rt.path())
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
        p2_exit_code_for(json["error"]["code"].as_str().expect("error.code"))
    };
    assert_eq!(code, expected, "exit code for {args:?}: {stdout}");
    Run {
        code,
        json,
        elapsed,
    }
}

/// `launch [launch_args] -- scryport-echo --adapter [echo_args]`; asserts success.
pub fn launch_echo_adapter(h: &Harness, launch_args: &[&str], echo_args: &[&str]) -> Run {
    let echo = common::echo_bin();
    let mut args = vec!["launch"];
    args.extend_from_slice(launch_args);
    args.extend_from_slice(&["--", common::path_str(&echo), "--adapter"]);
    args.extend_from_slice(echo_args);
    let r = run(h, &args);
    assert!(r.ok(), "launch failed: {}", r.json);
    r
}

/// `scryport wait adapter` with the given timeout in milliseconds.
pub fn wait_adapter(h: &Harness, timeout_ms: u64) -> Run {
    run(
        h,
        &["--timeout", &timeout_ms.to_string(), "wait", "adapter"],
    )
}

/// `status.adapter` of the session.
pub fn adapter_status(h: &Harness) -> Value {
    let s = run(h, &["status"]);
    assert!(s.ok(), "status failed: {}", s.json);
    s.json["adapter"].clone()
}

/// Poll `status` until `adapter.state` is `state` (or panic after `timeout`).
pub fn wait_for_state(h: &Harness, state: &str, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let a = adapter_status(h);
        if a["state"] == state {
            return a;
        }
        assert!(
            Instant::now() < deadline,
            "adapter did not reach state {state} within {timeout:?}: {a}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The contents of `<session dir>/adapter.log`, or None when it does not exist.
pub fn adapter_log(h: &Harness) -> Option<String> {
    std::fs::read_to_string(h.session_dir().join("adapter.log")).ok()
}

/// The messages `adapter.log` records in one direction (`"->"` to the adapter, `"<-"` from it),
/// parsed as JSON. Key order is not part of the protocol (the echo fixture's order depends on
/// the serde_json features it was built with), so tests compare values, not text.
pub fn logged_messages(log: &str, direction: &str) -> Vec<Value> {
    let marker = format!(" {direction} ");
    log.lines()
        .filter_map(|l| l.split_once(&marker))
        .filter_map(|(_, msg)| serde_json::from_str(msg).ok())
        .collect()
}
