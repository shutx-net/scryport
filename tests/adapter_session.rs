//! The supervisor's side of the Debug Protocol: the adapter connection, `status.adapter`,
//! `wait adapter` and the handshake-level faults (phase2 §4, §5.6, §7; P2-A1/A2/A3/A7), driven
//! by `scryport-echo --adapter`.
mod common;
mod p2_support;

use common::Harness;
use p2_support::{
    adapter_log, adapter_status, launch_echo_adapter, logged_messages, run, wait_adapter,
    wait_for_state,
};
use serde_json::{Value, json};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::time::Duration;

/// Generous: this suite runs next to other heavy test binaries.
const STATE_WAIT: Duration = Duration::from_secs(20);

const METHODS: [&str; 6] = [
    "Application.getInfo",
    "Runtime.getState",
    "Scene.getTree",
    "Scene.getNode",
    "Renderer.getMetrics",
    "Renderer.waitFrames",
];

/// The Phase 1 commands keep working whatever the adapter does.
fn phase1_still_works(h: &Harness) {
    let shot = run(h, &["screenshot"]);
    assert!(shot.ok(), "screenshot failed: {}", shot.json);
    let click = run(h, &["click", "20", "20"]);
    assert!(click.ok(), "click failed: {}", click.json);
}

fn assert_waiting_and_null(a: &Value) {
    assert_eq!(
        *a,
        json!({"state": "waiting", "reason": null, "protocol": null, "name": null,
               "version": null, "app": null, "methods": null, "connected_at_ms": null})
    );
}

#[test]
fn status_reports_waiting_and_wait_adapter_times_out_without_adapter() {
    let h = Harness::new("a3-none");
    h.launch_echo(&[]);
    assert_waiting_and_null(&adapter_status(&h));

    let r = wait_adapter(&h, 1500);
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "timeout");
    assert_eq!(r.code, 4);
    assert_eq!(r.json["error"]["details"]["timeout_ms"], 1500);
    assert!(
        r.json["error"]["hint"]
            .as_str()
            .is_some_and(|h| h.contains("Debug Adapter")),
        "{}",
        r.json
    );
    assert!(
        r.elapsed < Duration::from_millis(1500 + 1000),
        "{:?}",
        r.elapsed
    );
    assert_waiting_and_null(&adapter_status(&h));
    // The listener exists even though nobody connects.
    assert!(h.session_dir().join("debug.sock").exists());
    phase1_still_works(&h);
}

#[test]
fn handshake_connects_and_status_shows_adapter() {
    let h = Harness::new("a3-hs");
    launch_echo_adapter(&h, &[], &[]);
    let w = wait_adapter(&h, 10_000);
    assert!(w.ok(), "wait adapter failed: {}", w.json);
    assert_eq!(w.json["session"], h.session.as_str());

    let a = &w.json["adapter"];
    assert_eq!(a["state"], "connected");
    assert_eq!(a["reason"], Value::Null);
    assert_eq!(a["protocol"], 1);
    assert_eq!(a["name"], "scryport-echo-adapter");
    assert_eq!(a["version"], "0.1.0");
    assert_eq!(
        a["app"],
        json!({"name": "scryport-echo", "version": "0.1.0"})
    );
    assert_eq!(a["methods"], json!(METHODS));
    assert!(a["connected_at_ms"].as_u64().unwrap() > 1_600_000_000_000);
    // `status` reports the same object.
    assert_eq!(adapter_status(&h), *a);

    // debug.sock is a private socket in the session directory.
    let md = std::fs::metadata(h.session_dir().join("debug.sock")).unwrap();
    assert!(md.file_type().is_socket());
    assert_eq!(md.permissions().mode() & 0o777, 0o600);

    // adapter.log has the traffic of both directions.
    let log = adapter_log(&h).expect("adapter.log");
    assert!(
        logged_messages(&log, "->")
            .iter()
            .any(|m| m["jsonrpc"] == "2.0" && m["id"] == 1 && m["method"] == "Application.getInfo"),
        "{log}"
    );
    assert!(
        logged_messages(&log, "<-")
            .iter()
            .any(|m| m["jsonrpc"] == "2.0" && m["id"] == 1 && m["result"].is_object()),
        "{log}"
    );
    assert!(log.contains("connection accepted"), "{log}");
    // A repeated wait returns at once.
    assert!(wait_adapter(&h, 2000).ok());
    phase1_still_works(&h);
}

#[test]
fn empty_debug_socket_env_never_connects() {
    let h = Harness::new("a3-empty");
    launch_echo_adapter(&h, &["--env", "SCRYPORT_DEBUG_SOCKET="], &[]);
    let r = wait_adapter(&h, 2000);
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert_waiting_and_null(&adapter_status(&h));
    if let Some(log) = adapter_log(&h) {
        assert!(!log.contains("connection accepted"), "{log}");
    }
    phase1_still_works(&h);
}

/// One handshake fault: the echo flags, the expected close reason and the `wait adapter` error.
struct Fault {
    flags: &'static [&'static str],
    reason: &'static str,
}

fn check_fault(f: &Fault) {
    let h = Harness::new("a3-flt");
    launch_echo_adapter(&h, &[], f.flags);
    let a = wait_for_state(&h, "closed", STATE_WAIT);
    assert_eq!(a["reason"], f.reason, "{:?}: {a}", f.flags);
    let r = wait_adapter(&h, 3000);
    assert!(!r.ok(), "{:?}: {}", f.flags, r.json);
    assert!(
        r.elapsed < Duration::from_secs(3),
        "{:?}: wait adapter took {:?}",
        f.flags,
        r.elapsed
    );
    if f.reason == "version_mismatch" {
        assert_eq!(r.error_code(), "version_mismatch", "{}", r.json);
        assert_eq!(r.code, 1);
        assert_eq!(r.json["error"]["details"]["adapter_protocol"], 2);
        assert_eq!(r.json["error"]["details"]["supported"], json!([1]));
        assert_eq!(a["protocol"], 2, "status keeps the adapter's protocol: {a}");
        assert_eq!(a["connected_at_ms"], Value::Null);
    } else {
        assert_eq!(r.error_code(), "adapter_not_connected", "{}", r.json);
        assert_eq!(r.code, 3);
        assert_eq!(
            r.json["error"]["details"],
            json!({"state": "closed", "reason": f.reason}),
            "{:?}",
            f.flags
        );
    }
    phase1_still_works(&h);
}

#[test]
fn handshake_faults_close_the_adapter() {
    let faults = [
        Fault {
            flags: &["--adapter-fault", "bad-json@1"],
            reason: "protocol_error",
        },
        Fault {
            flags: &["--adapter-fault", "oversize@1"],
            reason: "protocol_error",
        },
        Fault {
            flags: &["--adapter-fault", "bad-response@1"],
            reason: "protocol_error",
        },
        Fault {
            flags: &["--adapter-fault", "unknown-id@1"],
            reason: "protocol_error",
        },
        Fault {
            flags: &["--adapter-fault", "disconnect@1"],
            reason: "disconnected",
        },
        Fault {
            flags: &["--adapter-protocol", "2"],
            reason: "version_mismatch",
        },
    ];
    std::thread::scope(|s| {
        let threads: Vec<_> = faults
            .iter()
            .map(|f| s.spawn(move || check_fault(f)))
            .collect();
        for t in threads {
            t.join().unwrap();
        }
    });
}

#[test]
fn stalled_handshake_stays_waiting() {
    let h = Harness::new("a3-stall");
    launch_echo_adapter(&h, &[], &["--adapter-fault", "stall@1"]);
    // The connection exists, but there is no deadline for the handshake.
    std::thread::sleep(Duration::from_millis(800));
    assert_waiting_and_null(&adapter_status(&h));
    let r = wait_adapter(&h, 1500);
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert!(
        r.elapsed < Duration::from_millis(1500 + 1000),
        "{:?}",
        r.elapsed
    );
    assert_waiting_and_null(&adapter_status(&h));
    let log = adapter_log(&h).expect("adapter.log");
    assert!(log.contains("connection accepted"), "{log}");
    phase1_still_works(&h);
}

#[test]
fn notification_is_ignored() {
    let h = Harness::new("a3-note");
    launch_echo_adapter(&h, &[], &["--adapter-fault", "notify@1"]);
    let w = wait_adapter(&h, 10_000);
    assert!(w.ok(), "{}", w.json);
    assert_eq!(w.json["adapter"]["state"], "connected");
    let log = adapter_log(&h).expect("adapter.log");
    assert!(log.contains("\"method\":\"Log.message\""), "{log}");
    phase1_still_works(&h);
}

#[test]
fn app_exit_closes_the_adapter() {
    let h = Harness::new("a3-exit");
    launch_echo_adapter(&h, &[], &["--exit-after-ms", "6000"]);
    let w = wait_adapter(&h, 10_000);
    assert!(w.ok(), "{}", w.json);
    let exited = run(&h, &["--timeout", "15000", "wait", "exit"]);
    assert!(exited.ok(), "{}", exited.json);
    let a = wait_for_state(&h, "closed", STATE_WAIT);
    assert_eq!(a["reason"], "disconnected");
    // The last handshake values are kept.
    assert_eq!(a["name"], "scryport-echo-adapter");
    assert!(a["connected_at_ms"].as_u64().is_some());
    let r = wait_adapter(&h, 2000);
    assert_eq!(r.error_code(), "app_not_running", "{}", r.json);
    assert_eq!(r.code, 5);
}

#[test]
fn app_exit_while_waiting_is_app_exited() {
    // No adapter: the application exits while `wait adapter` waits.
    let h = Harness::new("a3-wexit");
    h.launch_echo(&["--exit-after-ms", "3000"]);
    let r = wait_adapter(&h, 8000);
    assert_eq!(r.error_code(), "app_exited", "{}", r.json);
    assert_eq!(r.code, 5);
}

#[test]
fn debug_socket_is_removed_on_stop() {
    let h = Harness::new("a3-stop");
    launch_echo_adapter(&h, &[], &[]);
    assert!(wait_adapter(&h, 10_000).ok());
    let sock = h.session_dir().join("debug.sock");
    assert!(sock.exists());
    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
    assert!(!sock.exists(), "debug.sock must go away with the session");
    assert!(!h.session_dir().exists());
}
