//! `Log.subscribe` and `Log.entryAdded` end to end against the echo fixture (doc/phase5.md §6.4,
//! §7.2, §7.3; P5-A4, P5-A5, P5-A7): the supervisor subscribes right after the handshake and keeps
//! the entries in a bounded buffer (`inspect log`, `wait log`), the buffer outlives the
//! application, an adapter without the method gets `method_not_supported`, a notification that
//! is not a log entry is ignored, and the MCP tools `inspect_log` and `wait_log` read the same
//! buffer.
//!
//! The C and Odin adapters run the same methods in their own suites; echo (`--adapter-ext`)
//! runs in the required jobs.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;
mod p5_support;

use common::{Harness, wait_until};
use p2_support::adapter_log;
use p4_support::{McpClient, StopAll};
use p5_support::{inspect_log, last_seq, launch_echo_adapter, messages, run, wait_adapter};
use serde_json::{Value, json};
use std::time::Duration;

const FAST: Duration = Duration::from_secs(30);

/// The nine methods of `--adapter-ext`, in the order of doc/phase5.md §6.1.
const NINE: [&str; 9] = [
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

/// A session with the echo adapter (`--adapter-ext` and `echo_args`) connected.
fn start(tag: &str, echo_args: &[&str]) -> Harness {
    let h = Harness::new(tag);
    let mut args = vec!["--adapter-ext"];
    args.extend_from_slice(echo_args);
    launch_echo_adapter(&h, &[], &args);
    let w = wait_adapter(&h, 10_000);
    assert!(w.ok(), "wait adapter failed: {}", w.json);
    h
}

fn ok_json(h: &Harness, args: &[&str]) -> Value {
    let r = run(h, args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    assert_eq!(r.code, 0);
    r.json
}

fn failure(h: &Harness, args: &[&str], code: &str, exit: i32) -> Value {
    let r = run(h, args);
    assert!(!r.ok(), "{args:?} succeeded: {}", r.json);
    assert_eq!(r.error_code(), code, "{args:?}: {}", r.json);
    assert_eq!(r.code, exit, "{args:?}: {}", r.json);
    r.json
}

/// `wait log --match <pattern>`, which also waits for the first entries to arrive.
fn wait_entry(h: &Harness, pattern: &str) -> Value {
    let j = ok_json(
        h,
        &["--timeout", "20000", "wait", "log", "--match", pattern],
    );
    assert_eq!(j["ok"], true);
    j
}

#[test]
fn the_supervisor_subscribes_and_serves_the_buffer() {
    let h = start("al-basic", &["--adapter-nodes", "4"]);

    let status = ok_json(&h, &["status"]);
    let methods: Vec<&str> = status["adapter"]["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert_eq!(methods, NINE);

    // `echo started` is the first entry; the supervisor had subscribed before `connected`.
    let first = wait_entry(&h, "echo started");
    assert_eq!(first["session"], h.session.as_str());
    assert_eq!(first["entry"]["seq"], 1, "{first}");
    assert_eq!(first["last_seq"], 1, "{first}");
    let log = inspect_log(&h, &[]);
    assert_eq!(log["ok"], true);
    assert_eq!(log["session"], h.session.as_str());
    assert_eq!(log["subscribed"], true, "{log}");
    assert_eq!(log["missed"], 0);
    assert_eq!(log["truncated"], false);
    let e = &log["entries"][0];
    assert_eq!(e["seq"], 1);
    assert!(e["frame"].is_u64(), "{e}");
    assert_eq!(e["level"], "info");
    assert_eq!(e["message"], "echo started");
    assert!(e["time_ms"].as_u64().unwrap() > 1_600_000_000_000, "{e}");
    assert!(e.get("dropped").is_none(), "{e}");
    let keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["seq", "frame", "time_ms", "level", "message"]);
    let keys: Vec<&str> = log
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "ok",
            "session",
            "entries",
            "last_seq",
            "missed",
            "truncated",
            "subscribed"
        ]
    );

    // An entry that arrives after the call is waited for with --since.
    let before = last_seq(&h);
    assert_eq!(before, 1);
    ok_json(&h, &["click", "100", "100"]);
    let r = ok_json(
        &h,
        &[
            "wait",
            "log",
            "--since",
            &before.to_string(),
            "--match",
            "^button_press 1 100 100$",
        ],
    );
    assert_eq!(r["entry"]["message"], "button_press 1 100 100");
    assert_eq!(r["entry"]["seq"], 2, "{r}");
    assert_eq!(r["last_seq"], 2);
    assert_eq!(r["entry"]["level"], "info");

    // What is already buffered is returned at once, even with a short timeout.
    let t = std::time::Instant::now();
    let r = ok_json(
        &h,
        &["--timeout", "500", "wait", "log", "--match", "echo started"],
    );
    assert_eq!(r["entry"]["seq"], 1);
    assert!(t.elapsed() < Duration::from_secs(3));
    // No --match: the oldest entry after --since.
    let r = ok_json(&h, &["wait", "log", "--since", "1"]);
    assert_eq!(r["entry"]["seq"], 2);

    // Nothing matches: timeout (4) within the deadline.
    let t = std::time::Instant::now();
    let j = failure(
        &h,
        &["--timeout", "500", "wait", "log", "--match", "nope"],
        "timeout",
        4,
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert_eq!(j["error"]["details"]["timeout_ms"], 500, "{j}");

    // --level: the echo entries are info and debug, so warn finds none.
    let warn = inspect_log(&h, &["--level", "warn"]);
    assert!(warn["entries"].as_array().unwrap().is_empty(), "{warn}");
    assert_eq!(warn["last_seq"], 2);
    assert_eq!(warn["subscribed"], true);
    failure(
        &h,
        &["--timeout", "300", "wait", "log", "--level", "warn"],
        "timeout",
        4,
    );
    let info = inspect_log(&h, &["--level", "info"]);
    assert_eq!(messages(&info), ["echo started", "button_press 1 100 100"]);

    // --tail keeps the newest and says so.
    let tail = inspect_log(&h, &["--tail", "1"]);
    assert_eq!(messages(&tail), ["button_press 1 100 100"]);
    assert_eq!(tail["truncated"], true);
    assert_eq!(tail["last_seq"], 2);
    let since = inspect_log(&h, &["--since", "1"]);
    assert_eq!(messages(&since), ["button_press 1 100 100"]);
    assert_eq!(since["truncated"], false);

    // A key press and a dispatched event are logged too.
    ok_json(&h, &["key", "a"]);
    let k = wait_entry(&h, "^key_press 0x");
    assert!(k["entry"]["seq"].as_u64().unwrap() >= 3, "{k}");
    ok_json(&h, &["dispatch", r#"{"type":"pointer_move","x":1,"y":2}"#]);
    wait_entry(&h, "^dispatched pointer_move$");

    // The requests are in adapter.log, the entries are not.
    let log = adapter_log(&h).expect("adapter.log");
    assert!(log.contains("Log.subscribe"), "{log}");
    assert!(log.contains("log subscription active"), "{log}");
    assert!(!log.contains("Log.entryAdded"), "{log}");
    assert!(!log.contains("echo started"), "{log}");
}

#[test]
fn an_overflowing_adapter_queue_reports_what_it_dropped() {
    // 1 + 1500 logs before the adapter exists in the supervisor's eyes: the queue keeps 1000
    // and counts the other 501.
    let h = start("al-burst", &["--adapter-log-burst", "1500"]);
    assert!(
        wait_until(Duration::from_secs(30), || last_seq(&h) == 1000),
        "last_seq is {}",
        last_seq(&h)
    );
    // It stays there: nothing more is queued.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(last_seq(&h), 1000);
    let all = inspect_log(&h, &["--tail", "10000"]);
    let entries = all["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1000);
    assert_eq!(entries[0]["message"], "echo started");
    assert_eq!(entries[1]["message"], "burst 0");
    assert_eq!(entries[999]["message"], "burst 998");
    assert!(entries.iter().all(|e| e.get("dropped").is_none()));
    assert_eq!(entries[1]["level"], "debug");

    // The count rides on the first entry queued after the overflow.
    ok_json(&h, &["click", "10", "10"]);
    let r = ok_json(
        &h,
        &["wait", "log", "--since", "1000", "--match", "^button_press"],
    );
    assert_eq!(r["entry"]["message"], "button_press 1 10 10");
    let dropped = r["entry"]["dropped"]
        .as_u64()
        .unwrap_or_else(|| panic!("{r}"));
    assert_eq!(entries.len() as u64 + dropped, 1501, "{r}");
    // Only that entry has it.
    ok_json(&h, &["click", "11", "11"]);
    let r = ok_json(
        &h,
        &["wait", "log", "--since", "1001", "--match", "^button_press"],
    );
    assert!(r["entry"].get("dropped").is_none(), "{r}");
}

#[test]
fn the_buffer_is_bounded_and_missed_entries_are_counted() {
    let h = start("al-rate", &["--adapter-log-rate", "200"]);
    assert!(
        wait_until(Duration::from_secs(30), || last_seq(&h) > 10_000),
        "last_seq is {}",
        last_seq(&h)
    );
    let log = inspect_log(&h, &["--since", "0", "--tail", "10000"]);
    let entries = log["entries"].as_array().unwrap();
    assert!(entries.len() <= 10_000, "{}", entries.len());
    assert!(
        log["missed"].as_u64().unwrap() > 0,
        "missed: {}",
        log["missed"]
    );
    let seqs: Vec<u64> = entries.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "seqs are not increasing"
    );
    // The numbers that were evicted are exactly the ones before the first that is kept.
    assert_eq!(log["missed"].as_u64().unwrap(), seqs[0] - 1);
    // Entries that are newer than --since and still in the buffer are not missed (the buffer
    // turns over in under a second, so --since is just behind the newest entry).
    let since = last_seq(&h) - 100;
    let recent = inspect_log(&h, &["--since", &since.to_string(), "--tail", "5"]);
    assert_eq!(recent["missed"], 0);
    // The flood did not take adapter.log with it.
    let log = adapter_log(&h).expect("adapter.log");
    assert!(!log.contains("Log.entryAdded"), "adapter.log holds entries");
    assert!(!log.contains("log limit reached"), "adapter.log is full");
}

#[test]
fn the_buffer_outlives_the_application() {
    let h = Harness::new("al-exit");
    launch_echo_adapter(&h, &[], &["--adapter-ext", "--exit-after-ms", "6000"]);
    assert!(wait_adapter(&h, 10_000).ok());
    wait_entry(&h, "echo started");

    // Waiting while the application exits: app_exited (5).
    let t = std::time::Instant::now();
    let j = failure(
        &h,
        &["--timeout", "20000", "wait", "log", "--match", "nope"],
        "app_exited",
        5,
    );
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    assert!(j["error"]["details"].get("exit_code").is_some(), "{j}");

    let r = run(&h, &["--timeout", "10000", "wait", "exit"]);
    assert!(r.ok(), "{}", r.json);
    // The entries are still there, no longer subscribed.
    let log = inspect_log(&h, &[]);
    assert_eq!(messages(&log)[0], "echo started");
    assert_eq!(log["subscribed"], false, "{log}");
    // Entries already buffered are found; nothing new can come.
    let r = ok_json(&h, &["wait", "log", "--match", "echo started"]);
    assert_eq!(r["entry"]["seq"], 1);
    let j = run(&h, &["--timeout", "2000", "wait", "log", "--match", "nope"]);
    assert!(!j.ok(), "{}", j.json);
    assert!(
        ["app_not_running", "app_exited"].contains(&j.error_code()),
        "{}",
        j.json
    );
    assert_eq!(j.code, 5);
}

#[test]
fn an_adapter_without_log_subscribe_and_other_notifications() {
    // Without --adapter-ext the method is not listed.
    let h = Harness::new("al-none");
    launch_echo_adapter(&h, &[], &[]);
    assert!(wait_adapter(&h, 10_000).ok());
    for args in [&["inspect", "log"][..], &["wait", "log"]] {
        let j = failure(&h, args, "method_not_supported", 2);
        assert_eq!(j["error"]["details"]["method"], "Log.subscribe", "{j}");
    }

    // A hidden Log.subscribe is not sent either.
    let h = Harness::new("al-hide");
    launch_echo_adapter(
        &h,
        &[],
        &["--adapter-ext", "--adapter-hide", "Log.subscribe"],
    );
    assert!(wait_adapter(&h, 10_000).ok());
    failure(&h, &["inspect", "log"], "method_not_supported", 2);

    // The `notify` fault sends `Log.message` before the response to request 2, which is the
    // Log.subscribe response: it is ignored and the adapter stays connected.
    let h = start("al-notify", &["--adapter-fault", "notify@2"]);
    let r = wait_entry(&h, "echo started");
    assert_eq!(r["entry"]["seq"], 1, "{r}");
    let log = inspect_log(&h, &[]);
    assert_eq!(log["subscribed"], true, "{log}");
    assert!(
        messages(&log).iter().all(|m| !m.contains("Log.message")),
        "{log}"
    );
    assert_eq!(ok_json(&h, &["status"])["adapter"]["state"], "connected");
    ok_json(&h, &["inspect", "state"]);
}

#[test]
fn a_bad_regex_is_a_usage_error_before_the_supervisor_is_contacted() {
    // No session exists: a session error would come first if the supervisor were contacted.
    let h = Harness::new("al-re");
    let j = failure(&h, &["wait", "log", "--match", "("], "usage", 2);
    assert!(
        j["error"]["message"].as_str().unwrap().contains("--match"),
        "{j}"
    );

    // In a scenario it is a load-time error at the step's `run`.
    let dir = tempfile::Builder::new()
        .prefix("spal")
        .tempdir_in("/tmp")
        .unwrap();
    let doc = json!({
        "scenario": 1,
        "name": "bad",
        "launch": ["--", common::path_str(&common::echo_bin()), "--adapter", "--adapter-ext"],
        "steps": [{"run": ["wait", "log", "--match", "("]}],
    });
    let p = dir.path().join("bad.json");
    std::fs::write(&p, doc.to_string()).unwrap();
    let art = p3_support::artifacts_dir(&h.session);
    let r = run(
        &h,
        &[
            "test",
            common::path_str(&p),
            "--artifacts",
            common::path_str(&art.path),
        ],
    );
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "usage", "{}", r.json);
    assert_eq!(r.code, 2);
    assert_eq!(
        r.json["error"]["details"]["pointer"], "/steps/0/run",
        "{}",
        r.json
    );
}

#[test]
fn the_mcp_tools_inspect_log_and_wait_log() {
    let h = start("al-mcp", &[]);
    wait_entry(&h, "echo started");
    let _stop = StopAll(h.rt.path().to_path_buf());
    let mut c = McpClient::start(h.rt.path(), &[]);
    let session = h.session.as_str();
    let mut next = 0;
    let mut call = |c: &mut McpClient, tool: &str, args: Value| -> Value {
        next += 1;
        c.call(next, tool, args);
        let r = c.response(next, FAST);
        assert!(r.get("error").is_none(), "{tool}: {r}");
        r["result"].clone()
    };

    let r = call(&mut c, "inspect_log", json!({"session": session}));
    assert_eq!(r["isError"], false, "{r}");
    let s = &r["structuredContent"];
    assert_eq!(s["entries"][0]["message"], "echo started", "{r}");
    assert_eq!(s["last_seq"], 1);
    assert_eq!(s["subscribed"], true);

    let r = call(
        &mut c,
        "wait_log",
        json!({"session": session, "match": "echo started", "level": "info", "since": 0}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["entry"]["seq"], 1, "{r}");

    // A wait that times out is a tool error with the CLI's code.
    let r = call(
        &mut c,
        "wait_log",
        json!({"session": session, "match": "nope", "timeout_ms": 300}),
    );
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(r["structuredContent"]["error"]["code"], "timeout", "{r}");

    let r = call(
        &mut c,
        "inspect_log",
        json!({"session": session, "tail": 1, "level": "error"}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["entries"], json!([]), "{r}");
}

#[test]
fn a_disconnect_while_waiting_is_adapter_not_connected_and_the_buffer_stays() {
    // Request 3 (the first one after the handshake and the subscription) makes echo close the
    // connection while the application keeps running.
    let h = start("al-disc", &["--adapter-fault", "disconnect@3"]);
    wait_entry(&h, "echo started");
    std::thread::scope(|s| {
        let waiter = s.spawn(|| {
            run(
                &h,
                &["--timeout", "20000", "wait", "log", "--match", "nope"],
            )
        });
        // Let the waiter reach the supervisor, then hit the fault.
        std::thread::sleep(Duration::from_millis(500));
        let r = run(&h, &["inspect", "state"]);
        assert!(!r.ok(), "{}", r.json);
        let w = waiter.join().unwrap();
        assert!(!w.ok(), "{}", w.json);
        assert_eq!(w.error_code(), "adapter_not_connected", "{}", w.json);
        assert_eq!(w.code, 3);
    });
    // The application is still running; the entries can be read, the subscription is gone.
    let log = inspect_log(&h, &[]);
    assert_eq!(messages(&log)[0], "echo started");
    assert_eq!(log["subscribed"], false, "{log}");
    let r = ok_json(&h, &["wait", "log", "--match", "echo started"]);
    assert_eq!(r["entry"]["seq"], 1);
    failure(
        &h,
        &["--timeout", "2000", "wait", "log", "--match", "nope"],
        "adapter_not_connected",
        3,
    );
}
