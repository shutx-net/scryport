//! `scryport mcp --help` and the end of the MCP server when its stdout cannot be written
//! (doc/phase5.md §10.4, §10.5, P5-A11). The SIGKILL escalation has a unit test in
//! src/mcp/mod.rs.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;
mod p5_support;

use common::{Harness, procs_matching, wait_until};
use p4_support::StopAll;
use p5_support::RawMcp;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Run `scryport args...` and return its exit code, stderr and the parsed line of stdout.
fn run_plain(rt: &Path, args: &[&str]) -> (Option<i32>, String, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_scryport"))
        .args(args)
        .env("XDG_RUNTIME_DIR", rt)
        .env_remove("SCRYPORT_SESSION")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.matches('\n').count(), 1, "stdout: {stdout:?}");
    let json = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}"));
    (
        out.status.code(),
        String::from_utf8(out.stderr).unwrap(),
        json,
    )
}

#[test]
fn the_mcp_help_lists_only_its_own_flags() {
    let rt = tempfile::tempdir().unwrap();
    for args in [&["mcp", "--help"], &["help", "mcp"]] {
        let (code, stderr, json) = run_plain(rt.path(), args);
        assert_eq!(code, Some(0), "{args:?}: {json}");
        assert_eq!(stderr, "", "{args:?}");
        assert_eq!(json["ok"], true, "{args:?}: {json}");
        let help = json["help"].as_str().unwrap();
        assert!(help.contains("--verbose"), "{args:?}: {help}");
        assert!(!help.contains("--session"), "{args:?}: {help}");
        assert!(!help.contains("--timeout"), "{args:?}: {help}");
    }
    let (code, _, json) = run_plain(rt.path(), &["--help"]);
    assert_eq!(code, Some(0));
    let help = json["help"].as_str().unwrap();
    assert!(
        help.contains("--session") && help.contains("--timeout"),
        "{help}"
    );
}

#[test]
fn a_stdout_that_cannot_be_written_ends_the_server() {
    let h = Harness::new("mcpsd");
    let _stop = StopAll(h.rt.path().to_path_buf());
    h.launch_echo(&[]);
    let marker = format!("zznomatch-{}", h.session);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": p4_support::MODERN_VERSION,
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let mut s = RawMcp::start(h.rt.path(), &["--verbose"]);
    s.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "wait_window",
            "arguments": {"session": h.session, "title": marker, "timeout_ms": 60000},
            "_meta": meta,
        },
    }));
    assert!(
        wait_until(Duration::from_secs(15), || !procs_matching(&marker)
            .is_empty()),
        "the child of the call did not start"
    );
    // The reader is gone: the response to the next request cannot be written (EPIPE), which
    // ends the server like EOF on stdin (doc/phase4.md §5.9).
    s.close_stdout();
    s.send(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "ping",
        "params": {"_meta": meta},
    }));
    let status = s
        .wait_exit(Duration::from_secs(25))
        .expect("the server did not end");
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(
        wait_until(Duration::from_secs(10), || procs_matching(&marker)
            .is_empty()),
        "a child is left: {:?}",
        procs_matching(&marker)
    );
    let stderr = s.stderr();
    assert!(stderr.contains("mcp: cannot write to stdout"), "{stderr}");
}
