//! `inspect state|tree|node|metrics` and `wait frames` through the CLI, against the Debug
//! Adapter of `scryport-echo --adapter` (phase2 §7; P2-A1, A2, A3, A4, A5).
mod common;
mod p2_support;

use common::{Harness, pixel, wait_until};
use p2_support::{
    adapter_log, adapter_status, launch_echo_adapter, logged_messages, run, wait_adapter,
    wait_for_state,
};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Generous: this suite runs next to other heavy test binaries.
const STATE_WAIT: Duration = Duration::from_secs(20);
const MARKER: u32 = 0xFFEB3B;

/// The Phase 1 commands keep working whatever the adapter does.
fn phase1_still_works(h: &Harness) {
    let shot = run(h, &["screenshot"]);
    assert!(shot.ok(), "screenshot failed: {}", shot.json);
    let click = run(h, &["click", "20", "20"]);
    assert!(click.ok(), "click failed: {}", click.json);
}

/// A session with the echo adapter connected.
fn start(tag: &str, launch_args: &[&str], echo_args: &[&str]) -> Harness {
    let h = Harness::new(tag);
    launch_echo_adapter(&h, launch_args, echo_args);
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

fn sorted_keys(v: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

fn frame_of(v: &Value) -> u64 {
    v["frame"]
        .as_u64()
        .unwrap_or_else(|| panic!("no frame in {v}"))
}

fn nodes_of(v: &Value) -> &Vec<Value> {
    v["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("no nodes in {v}"))
}

fn ids_of(v: &Value) -> Vec<&str> {
    nodes_of(v)
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect()
}

/// Position of the main window from `status`.
fn window_origin(h: &Harness) -> (i64, i64) {
    let s = ok_json(h, &["status"]);
    (
        s["window"]["x"].as_i64().unwrap(),
        s["window"]["y"].as_i64().unwrap(),
    )
}

/// `screen_bounds` is `bounds` shifted by the window origin; nodes without bounds have none.
fn assert_screen_bounds(node: &Value, origin: (i64, i64)) {
    let b = &node["bounds"];
    if b.is_null() {
        assert!(node.get("screen_bounds").is_none(), "{node}");
        return;
    }
    assert_eq!(
        node["screen_bounds"],
        json!({
            "x": b["x"].as_i64().unwrap() + origin.0,
            "y": b["y"].as_i64().unwrap() + origin.1,
            "width": b["width"],
            "height": b["height"],
        }),
        "{node}"
    );
}

/// The centre of a `screen_bounds` rectangle.
fn centre(node: &Value) -> (i64, i64) {
    let b = &node["screen_bounds"];
    (
        b["x"].as_i64().unwrap() + b["width"].as_i64().unwrap() / 2,
        b["y"].as_i64().unwrap() + b["height"].as_i64().unwrap() / 2,
    )
}

fn click(h: &Harness, x: i64, y: i64) {
    let r = run(h, &["click", &x.to_string(), &y.to_string()]);
    assert!(r.ok(), "click {x},{y} failed: {}", r.json);
}

#[test]
fn all_six_methods_return_spec_json() {
    let h = start("in-all", &[], &["--adapter-nodes", "5"]);
    let origin = window_origin(&h);

    // Runtime.getState
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(sorted_keys(&state), ["frame", "ok", "state"]);
    assert!(!state.as_object().unwrap().contains_key("session"));
    assert_eq!(state["state"]["background"], "#1e1e1e");
    assert_eq!(state["state"]["last_click"], Value::Null);
    assert_eq!(state["state"]["last_clicked_node"], Value::Null);
    assert!(state["state"]["event_count"].is_u64());
    let mut frames = vec![frame_of(&state)];
    assert!(frames[0] >= 1);

    // Scene.getTree: the window and the five items, in pre-order, with screen_bounds.
    let tree = ok_json(&h, &["inspect", "tree"]);
    assert_eq!(sorted_keys(&tree), ["frame", "nodes", "ok", "truncated"]);
    assert_eq!(tree["truncated"], false);
    assert_eq!(
        ids_of(&tree),
        ["window", "item-0", "item-1", "item-2", "item-3", "item-4"]
    );
    let nodes = nodes_of(&tree);
    assert_eq!(nodes[0]["type"], "window");
    assert_eq!(nodes[0]["parent"], Value::Null);
    assert_eq!(nodes[0]["label"], "scryport-echo");
    assert_eq!(nodes[0]["visible"], true);
    assert_eq!(
        nodes[0]["bounds"],
        json!({"x": 0, "y": 0, "width": 640, "height": 480})
    );
    assert_eq!(nodes[3]["type"], "item");
    assert_eq!(nodes[3]["parent"], "window");
    assert_eq!(nodes[3]["label"], "item 2");
    assert_eq!(nodes[3]["props"], json!({"index": 2}));
    for n in nodes {
        assert_screen_bounds(n, origin);
        assert!(n.get("child_count").is_none(), "{n}");
    }
    frames.push(frame_of(&tree));

    // Scene.getTree filters.
    let top = ok_json(&h, &["inspect", "tree", "--depth", "1"]);
    assert_eq!(ids_of(&top), ["window"]);
    assert_eq!(nodes_of(&top)[0]["child_count"], 5);
    let below = ok_json(&h, &["inspect", "tree", "--root", "window", "--depth", "1"]);
    assert_eq!(nodes_of(&below).len(), 6);
    let limited = ok_json(&h, &["inspect", "tree", "--limit", "2"]);
    assert_eq!(ids_of(&limited), ["window", "item-0"]);
    assert_eq!(limited["truncated"], true);
    let exact = ok_json(&h, &["inspect", "tree", "--limit", "6"]);
    assert_eq!(nodes_of(&exact).len(), 6);
    assert_eq!(exact["truncated"], false);
    let items = ok_json(&h, &["inspect", "tree", "--type", "item"]);
    assert_eq!(nodes_of(&items).len(), 5);
    let one = ok_json(&h, &["inspect", "tree", "--label", "item 3"]);
    assert_eq!(ids_of(&one), ["item-3"]);
    assert_eq!(nodes_of(&one)[0]["parent"], "window");
    let sub = ok_json(&h, &["inspect", "tree", "--root", "item-2"]);
    assert_eq!(ids_of(&sub), ["item-2"]);
    frames.push(frame_of(&sub));

    // Scene.getNode
    let node = ok_json(&h, &["inspect", "node", "item-2"]);
    assert_eq!(sorted_keys(&node), ["frame", "node", "ok"]);
    assert_eq!(node["node"]["id"], "item-2");
    assert_eq!(node["node"]["props"], json!({"index": 2}));
    assert_screen_bounds(&node["node"], origin);
    assert_eq!(node["node"], nodes[3], "the same node as in the tree");
    frames.push(frame_of(&node));

    // Renderer.getMetrics
    let metrics = ok_json(&h, &["inspect", "metrics"]);
    assert_eq!(
        sorted_keys(&metrics),
        ["extra", "fps", "frame", "frame_time_ms", "ok"]
    );
    assert!(metrics["fps"].is_number());
    assert_eq!(
        sorted_keys(&metrics["frame_time_ms"]),
        ["avg", "last", "max"]
    );
    assert!(metrics["frame_time_ms"]["avg"].as_f64().unwrap() > 0.0);
    frames.push(frame_of(&metrics));

    // The frame counter never goes back.
    assert!(frames.windows(2).all(|w| w[0] <= w[1]), "{frames:?}");

    // Renderer.waitFrames: never earlier than `count` polls after the request.
    let before = *frames.last().unwrap();
    let w = ok_json(&h, &["wait", "frames", "--count", "3"]);
    assert_eq!(sorted_keys(&w), ["frame", "ok"]);
    assert!(frame_of(&w) >= before + 3, "{w} vs {before}");
    let before = frame_of(&w);
    let w = ok_json(&h, &["wait", "frames"]);
    assert!(frame_of(&w) >= before + 3, "default count is 3: {w}");
    let before = frame_of(&w);
    let w = ok_json(&h, &["wait", "frames", "--count", "1"]);
    assert!(frame_of(&w) > before, "{w}");

    // Inspecting never changes the adapter's state or resets anything else.
    assert_eq!(adapter_status(&h)["state"], "connected");
}

#[test]
fn inspect_without_adapter_is_adapter_not_connected() {
    let h = Harness::new("in-none");
    h.launch_echo(&[]);
    let commands: [&[&str]; 5] = [
        &["inspect", "state"],
        &["inspect", "tree"],
        &["inspect", "node", "window"],
        &["inspect", "metrics"],
        &["wait", "frames"],
    ];
    for args in commands {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "adapter_not_connected", "{args:?}");
        assert_eq!(r.code, 3, "{args:?}");
        assert_eq!(
            r.json["error"]["details"],
            json!({"state": "waiting", "reason": null}),
            "{args:?}"
        );
        assert!(
            r.elapsed < Duration::from_secs(3),
            "{args:?}: {:?}",
            r.elapsed
        );
    }
    // Phase 1 commands are unaffected.
    phase1_still_works(&h);
}

#[test]
fn hidden_method_is_method_not_supported() {
    let h = start("in-hide", &[], &["--adapter-hide", "Scene.getTree"]);
    let r = run(&h, &["inspect", "tree"]);
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "method_not_supported");
    assert_eq!(r.code, 2);
    assert_eq!(r.json["error"]["details"]["method"], "Scene.getTree");
    // Nothing was sent: the method is in neither the handshake nor any request.
    let log = adapter_log(&h).expect("adapter.log");
    assert!(!log.contains("Scene.getTree"), "{log}");
    // The other methods still work, and the adapter stays connected.
    ok_json(&h, &["inspect", "state"]);
    ok_json(&h, &["inspect", "node", "window"]);
    assert_eq!(adapter_status(&h)["state"], "connected");
}

#[test]
fn unknown_node_is_node_not_found() {
    let h = start("in-node", &[], &[]);
    for args in [
        &["inspect", "node", "nope"][..],
        &["inspect", "tree", "--root", "nope"],
    ] {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "node_not_found", "{args:?}");
        assert_eq!(r.code, 1);
        assert_eq!(r.json["error"]["details"]["code"], -32001);
    }
    // An error response is not a protocol violation.
    assert_eq!(adapter_status(&h)["state"], "connected");
    ok_json(&h, &["inspect", "state"]);
}

/// One request-level fault: the echo flag and the expected outcome of `inspect state`.
struct Fault {
    flag: &'static str,
    /// `error.code` of the failed request.
    error: &'static str,
    /// The adapter state afterwards: (state, reason).
    after: (&'static str, Option<&'static str>),
}

fn check_fault(f: &Fault) {
    let h = start("in-flt", &[], &["--adapter-fault", f.flag]);
    // Request 1 was the handshake; the first inspect request is request 2.
    let timeout = if f.error == "timeout" { "1000" } else { "4000" };
    let r = run(&h, &["--timeout", timeout, "inspect", "state"]);
    assert!(!r.ok(), "{}: {}", f.flag, r.json);
    assert_eq!(r.error_code(), f.error, "{}: {}", f.flag, r.json);
    let limit = if f.error == "timeout" {
        Duration::from_millis(2000)
    } else {
        Duration::from_millis(4000)
    };
    assert!(r.elapsed < limit, "{}: took {:?}", f.flag, r.elapsed);
    match f.error {
        "adapter_error" => {
            assert_eq!(r.code, 1);
            assert_eq!(r.json["error"]["details"]["reason"], "protocol_error");
            assert!(r.json["error"]["details"]["message"].is_string());
        }
        "adapter_not_connected" => {
            assert_eq!(r.code, 3);
            assert_eq!(
                r.json["error"]["details"],
                json!({"state": "closed", "reason": "disconnected"})
            );
        }
        "timeout" => {
            assert_eq!(r.code, 4);
            assert_eq!(r.json["error"]["details"]["timeout_ms"], 1000);
        }
        other => panic!("unexpected {other}"),
    }
    let a = wait_for_state(&h, f.after.0, STATE_WAIT);
    assert_eq!(
        a["reason"],
        f.after.1.map_or(Value::Null, Value::from),
        "{}",
        f.flag
    );
    if f.after.0 == "closed" {
        // Further requests are refused with the state and reason.
        let again = run(&h, &["inspect", "state"]);
        assert_eq!(again.error_code(), "adapter_not_connected", "{}", f.flag);
        assert_eq!(
            again.json["error"]["details"],
            json!({"state": "closed", "reason": f.after.1})
        );
    }
    phase1_still_works(&h);
}

#[test]
fn request_faults_are_reported_in_time() {
    let protocol = ("closed", Some("protocol_error"));
    let faults = [
        Fault {
            flag: "bad-json@2",
            error: "adapter_error",
            after: protocol,
        },
        Fault {
            flag: "oversize@2",
            error: "adapter_error",
            after: protocol,
        },
        Fault {
            flag: "bad-response@2",
            error: "adapter_error",
            after: protocol,
        },
        Fault {
            flag: "unknown-id@2",
            error: "adapter_error",
            after: protocol,
        },
        Fault {
            flag: "disconnect@2",
            error: "adapter_not_connected",
            after: ("closed", Some("disconnected")),
        },
        Fault {
            flag: "stall@2",
            error: "timeout",
            after: ("connected", None),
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
fn late_response_after_timeout_keeps_connection() {
    let h = start("in-late", &[], &[]);
    // 120 frames take about 2 s; the deadline passes first.
    let r = run(
        &h,
        &["--timeout", "300", "wait", "frames", "--count", "120"],
    );
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "timeout");
    assert_eq!(r.code, 4);
    assert_eq!(r.json["error"]["details"]["timeout_ms"], 300);
    assert!(r.elapsed < Duration::from_millis(1300), "{:?}", r.elapsed);
    // The late response (request id 2: the handshake was id 1) arrives and is dropped.
    let dropped = wait_until(Duration::from_secs(15), || {
        adapter_log(&h).is_some_and(|l| l.contains("dropped a response to abandoned id 2"))
    });
    let log = adapter_log(&h).unwrap_or_default();
    assert!(dropped, "the late response never arrived: {log}");
    assert!(
        logged_messages(&log, "<-")
            .iter()
            .any(|m| m["id"] == 2 && m["result"]["frame"].is_u64()),
        "{log}"
    );
    // The connection is intact.
    assert_eq!(adapter_status(&h)["state"], "connected");
    ok_json(&h, &["inspect", "state"]);
    ok_json(&h, &["wait", "frames", "--count", "1"]);
    phase1_still_works(&h);
}

#[test]
fn version_mismatch_is_reported_by_inspect() {
    let h = Harness::new("in-ver");
    launch_echo_adapter(&h, &[], &["--adapter-protocol", "2"]);
    wait_for_state(&h, "closed", STATE_WAIT);
    let commands: [&[&str]; 3] = [
        &["inspect", "state"],
        &["inspect", "tree"],
        &["wait", "frames"],
    ];
    for args in commands {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "version_mismatch", "{args:?}");
        assert_eq!(r.code, 1);
        assert_eq!(
            r.json["error"]["details"],
            json!({"adapter_protocol": 2, "supported": [1]})
        );
    }
    phase1_still_works(&h);
}

#[test]
fn inspect_after_app_exit_is_app_not_running() {
    let h = start("in-exit", &[], &["--exit-after-ms", "6000"]);
    let exited = run(&h, &["--timeout", "15000", "wait", "exit"]);
    assert!(exited.ok(), "{}", exited.json);
    let commands: [&[&str]; 3] = [
        &["inspect", "state"],
        &["inspect", "node", "window"],
        &["wait", "frames"],
    ];
    for args in commands {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "app_not_running", "{args:?}");
        assert_eq!(r.code, 5);
    }
}

#[test]
fn app_exit_during_wait_frames_is_app_exited() {
    // 600 frames would take about 10 s; the application exits after 3 s.
    let h = start("in-exwf", &[], &["--exit-after-ms", "3000"]);
    let r = run(
        &h,
        &["--timeout", "20000", "wait", "frames", "--count", "600"],
    );
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "app_exited", "{}", r.json);
    assert_eq!(r.code, 5);
    assert!(r.elapsed < Duration::from_secs(9), "{:?}", r.elapsed);
}

#[test]
fn click_at_screen_bounds_center_hits_the_marker() {
    // The window is not at the screen origin: screen_bounds must add its position.
    let h = start(
        "in-hit",
        &[],
        &["--x", "100", "--y", "60", "--adapter-nodes", "4"],
    );
    let origin = window_origin(&h);
    assert_eq!(origin, (100, 60));

    // The first click creates the marker; it lands on item-0 (there is no marker yet).
    click(&h, 300, 200);
    ok_json(&h, &["wait", "frames"]);
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(state["state"]["last_click"], json!({"x": 200, "y": 140}));
    assert_eq!(state["state"]["last_clicked_node"], "item-0");

    let marker = ok_json(&h, &["inspect", "tree", "--type", "marker"]);
    assert_eq!(ids_of(&marker), ["marker"]);
    let m = &nodes_of(&marker)[0];
    assert_eq!(
        m["bounds"],
        json!({"x": 196, "y": 136, "width": 9, "height": 9})
    );
    assert_eq!(
        m["screen_bounds"],
        json!({"x": 296, "y": 196, "width": 9, "height": 9})
    );
    assert_screen_bounds(m, origin);

    // Click the centre of the marker's screen_bounds: the app reports the marker.
    let (cx, cy) = centre(m);
    assert_eq!((cx, cy), (300, 200));
    click(&h, cx, cy);
    ok_json(&h, &["wait", "frames"]);
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(state["state"]["last_clicked_node"], "marker");

    // The same for an item, found by label.
    let found = ok_json(&h, &["inspect", "tree", "--label", "item 3"]);
    assert_eq!(ids_of(&found), ["item-3"]);
    let item = &nodes_of(&found)[0];
    assert_screen_bounds(item, origin);
    let (ix, iy) = centre(item);
    assert_eq!((ix, iy), (580, 420));
    click(&h, ix, iy);
    ok_json(&h, &["wait", "frames"]);
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(state["state"]["last_clicked_node"], "item-3");
    let node = ok_json(&h, &["inspect", "node", "item-3"]);
    assert_screen_bounds(&node["node"], origin);

    // The application's own report of the hits, in order.
    let hits: Vec<String> = h
        .echo_events()
        .iter()
        .filter(|e| e["event"] == "node_click")
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(hits, ["item-0", "marker", "item-3"]);
}

#[test]
fn wait_frames_syncs_input_on_an_animating_app() {
    // The screen never settles, so `wait stable` cannot be used; `wait frames` is the sync.
    let h = start("in-sync", &[], &["--animate"]);
    for i in 0..10i64 {
        let (x, y) = (60 + i * 50, 90 + i * 30);
        click(&h, x, y);
        // No sleep: input, wait frames, then look.
        ok_json(&h, &["wait", "frames"]);
        let state = ok_json(&h, &["inspect", "state"]);
        assert_eq!(
            state["state"]["last_click"],
            json!({"x": x, "y": y}),
            "iteration {i}"
        );
        let shot = h.screenshot_pixels(&[]);
        assert_eq!(
            pixel(&shot, x as u32, y as u32),
            MARKER,
            "iteration {i}: the marker is not on the screen at ({x}, {y})"
        );
    }
}

/// Run the CLI in `dir` (for relative `--output` paths); returns the parsed stdout.
fn run_in(h: &Harness, dir: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_scryport"))
        .arg("--session")
        .arg(&h.session)
        .args(args)
        .current_dir(dir)
        .env("XDG_RUNTIME_DIR", h.rt.path())
        .env_remove("SCRYPORT_SESSION")
        .output()
        .unwrap();
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn read_json(path: &Path) -> (String, Value) {
    let text = std::fs::read_to_string(path).unwrap();
    let v = serde_json::from_str(&text).unwrap();
    (text, v)
}

#[test]
fn pointer_and_output() {
    let h = start("in-ptr", &[], &["--adapter-nodes", "3"]);
    click(&h, 50, 40);
    ok_json(&h, &["wait", "frames"]);

    // --pointer
    let x = ok_json(&h, &["inspect", "state", "--pointer", "/last_click/x"]);
    assert_eq!(sorted_keys(&x), ["frame", "ok", "state"]);
    assert_eq!(x["state"], 50);
    let both = ok_json(&h, &["inspect", "state", "--pointer", "/last_click"]);
    assert_eq!(both["state"], json!({"x": 50, "y": 40}));
    let whole = ok_json(&h, &["inspect", "state", "--pointer", ""]);
    assert_eq!(whole["state"]["background"], "#1e1e1e");
    assert_eq!(whole["state"]["last_click"], json!({"x": 50, "y": 40}));

    // A pointer that does not resolve is a usage error that names the pointer and the frame.
    let r = run(&h, &["inspect", "state", "--pointer", "/nope"]);
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "usage");
    assert_eq!(r.code, 2);
    assert_eq!(r.json["error"]["details"]["pointer"], "/nope");
    assert!(r.json["error"]["details"]["frame"].is_u64());
    // A malformed pointer is refused before the supervisor is asked.
    let r = run(&h, &["inspect", "state", "--pointer", "last_click"]);
    assert_eq!(r.error_code(), "usage");
    assert_eq!(r.code, 2);
    assert!(r.json["error"]["details"].is_null(), "{}", r.json);

    // --output: the file holds what stdout would have carried, stdout a summary.
    let dir = tempfile::Builder::new()
        .prefix("in")
        .tempdir_in("/tmp")
        .unwrap();
    let state_path = dir.path().join("state.json");
    let state_arg = state_path.to_str().unwrap();
    let s = ok_json(&h, &["inspect", "state", "--output", state_arg]);
    assert_eq!(sorted_keys(&s), ["frame", "ok", "path"]);
    assert_eq!(s["path"], state_arg);
    let (text, full) = read_json(&state_path);
    assert_eq!(text.matches('\n').count(), 1);
    assert_eq!(sorted_keys(&full), ["frame", "ok", "state"]);
    assert_eq!(full["ok"], true);
    assert!(frame_of(&full) >= 1);
    assert_eq!(full["state"]["last_click"], json!({"x": 50, "y": 40}));

    let tree_path = dir.path().join("tree.json");
    let tree_arg = tree_path.to_str().unwrap();
    let t = ok_json(
        &h,
        &["inspect", "tree", "--limit", "2", "--output", tree_arg],
    );
    assert_eq!(
        sorted_keys(&t),
        ["frame", "node_count", "ok", "path", "truncated"]
    );
    assert_eq!(t["path"], tree_arg);
    assert_eq!(t["node_count"], 2);
    assert_eq!(t["truncated"], true);
    let (text, full) = read_json(&tree_path);
    assert_eq!(text.matches('\n').count(), 1);
    assert_eq!(full["ok"], true);
    assert_eq!(nodes_of(&full).len(), 2);
    assert!(nodes_of(&full)[0].get("screen_bounds").is_some());
    assert_eq!(full["truncated"], true);

    // Pointer and output together: the file carries the picked value.
    let ptr_path = dir.path().join("ptr.json");
    let p = ok_json(
        &h,
        &[
            "inspect",
            "state",
            "--pointer",
            "/last_click/y",
            "--output",
            ptr_path.to_str().unwrap(),
        ],
    );
    assert_eq!(sorted_keys(&p), ["frame", "ok", "path"]);
    let (_, full) = read_json(&ptr_path);
    assert_eq!(full["state"], 40);

    // A relative path is relative to the CLI's working directory, and the summary is absolute.
    let rel = run_in(
        &h,
        dir.path(),
        &["inspect", "state", "--output", "rel.json"],
    );
    assert_eq!(rel["ok"], true, "{rel}");
    let reported = Path::new(rel["path"].as_str().unwrap());
    assert!(reported.is_absolute());
    assert_eq!(reported.file_name().unwrap(), "rel.json");
    assert!(dir.path().join("rel.json").is_file());

    // A missing directory, or a directory as the target, is a usage error; nothing is created.
    let missing = dir.path().join("no-such-dir").join("x.json");
    let r = run(
        &h,
        &["inspect", "state", "--output", missing.to_str().unwrap()],
    );
    assert_eq!(r.error_code(), "usage", "{}", r.json);
    assert_eq!(r.code, 2);
    assert!(!dir.path().join("no-such-dir").exists());
    let r = run(
        &h,
        &["inspect", "tree", "--output", dir.path().to_str().unwrap()],
    );
    assert_eq!(r.error_code(), "usage", "{}", r.json);
    assert_eq!(r.code, 2);
}

#[test]
fn usage_errors_never_reach_the_supervisor() {
    // The session does not exist: contacting it would be `session_not_found` (exit 3).
    let h = Harness::new("in-usage");
    let cases: [&[&str]; 8] = [
        &["wait", "frames", "--count", "0"],
        &["wait", "frames", "--count", "601"],
        &["inspect", "tree", "--limit", "0"],
        &["inspect", "tree", "--depth", "0"],
        &["inspect", "state", "--pointer", "no-slash"],
        &["inspect", "node"],
        &["inspect", "tree", "--output", "/no/such/dir/t.json"],
        &["inspect", "state", "--output", "/no/such/dir/s.json"],
    ];
    for args in cases {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "usage", "{args:?}: {}", r.json);
        assert_eq!(r.code, 2, "{args:?}");
    }
    // With a valid command the same session is reported as missing.
    let r = run(&h, &["wait", "frames"]);
    assert_eq!(r.error_code(), "session_not_found");
}
