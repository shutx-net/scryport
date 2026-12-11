//! Node-targeted input (doc/phase5.md §5, P5-A1 and P5-A2): `move`, `click` and `scroll` with
//! `--node ID` act at the floor-centre of the node's `screen_bounds`, report the node, fail with
//! the existing error codes of §5.3 without sending anything to the X server, and work from a
//! scenario step and from the MCP tools.
//!
//! The echo fixture (`--adapter-nodes`, `--adapter-odd-nodes`) and the C fixture (no `--ext`
//! needed) run in the required jobs.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;
mod p5_support;

use common::{Harness, echo_bin, path_str, procs_matching, wait_until};
use p4_support::{McpClient, StopAll, sessions};
use p5_support::{
    button_presses, launch_c_fixture, launch_echo_adapter, node_screen_centre, run,
    run_without_session, wait_adapter,
};
use serde_json::{Value, json};
use std::time::Duration;

const FAST: Duration = Duration::from_secs(30);

/// A session with the echo adapter connected, its window at (100, 60) of the screen.
fn start(tag: &str, echo_args: &[&str]) -> Harness {
    let h = Harness::new(tag);
    let mut args = vec!["--x", "100", "--y", "60"];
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

fn position(v: &Value) -> (i64, i64) {
    (
        v["position"]["x"].as_i64().expect("position.x"),
        v["position"]["y"].as_i64().expect("position.y"),
    )
}

/// The echo events that satisfy `pred`, once at least `n` of them have arrived.
fn events_where(h: &Harness, n: usize, pred: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut found = Vec::new();
    assert!(
        wait_until(Duration::from_secs(10), || {
            found = h.echo_events().into_iter().filter(|e| pred(e)).collect();
            found.len() >= n
        }),
        "expected {n} matching echo events, got {found:?}"
    );
    found
}

fn root_at(e: &Value) -> (i64, i64) {
    (e["root_x"].as_i64().unwrap(), e["root_y"].as_i64().unwrap())
}

#[test]
fn input_at_the_centre_of_a_node_on_echo() {
    let h = start("ni-echo", &["--adapter-nodes", "4"]);

    // click: the integer-division centre of the node's screen_bounds.
    let centre = node_screen_centre(&h, "item-2");
    let bounds = ok_json(&h, &["inspect", "node", "item-2"])["node"]["screen_bounds"].clone();
    let c = ok_json(&h, &["click", "--node", "item-2"]);
    assert_eq!(position(&c), centre, "{c}");
    assert_eq!(c["node"]["id"], "item-2", "{c}");
    assert!(c["node"]["frame"].is_u64(), "{c}");
    assert_eq!(c["node"]["screen_bounds"], bounds, "{c}");
    assert_eq!(c["button"], "left");
    assert_eq!(c["count"], 1);
    // The success output keeps its keys and adds `node` last.
    let keys: Vec<&str> = c.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["ok", "session", "position", "button", "count", "node"],
        "{c}"
    );
    let presses = events_where(&h, 1, |e| e["event"] == "button_press");
    assert_eq!(presses.len(), 1);
    assert_eq!(root_at(&presses[0]), centre);
    let clicks = events_where(&h, 1, |e| e["event"] == "node_click");
    assert_eq!(clicks[0]["id"], "item-2", "{clicks:?}");

    // move: a motion event at the centre.
    let centre = node_screen_centre(&h, "item-1");
    let m = ok_json(&h, &["move", "--node", "item-1"]);
    assert_eq!(position(&m), centre, "{m}");
    assert_eq!(m["node"]["id"], "item-1", "{m}");
    let keys: Vec<&str> = m.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["ok", "session", "position", "node"], "{m}");
    let motions = events_where(&h, 1, |e| e["event"] == "motion" && root_at(e) == centre);
    assert!(!motions.is_empty());

    // scroll: the wheel (button 5 for down) at the centre.
    let centre = node_screen_centre(&h, "item-3");
    let s = ok_json(&h, &["scroll", "down", "--node", "item-3", "--count", "2"]);
    assert_eq!(position(&s), centre, "{s}");
    assert_eq!(s["node"]["id"], "item-3", "{s}");
    assert_eq!(
        (s["direction"].as_str(), s["count"].as_u64()),
        (Some("down"), Some(2))
    );
    let wheel = events_where(&h, 2, |e| e["event"] == "button_press" && e["button"] == 5);
    assert!(wheel.iter().all(|e| root_at(e) == centre), "{wheel:?}");
    // Exactly the click and the two wheel steps were pressed.
    assert_eq!(button_presses(&h).len(), 3);
}

#[test]
fn old_forms_print_no_node() {
    let h = start("ni-old", &["--adapter-nodes", "2"]);
    for args in [&["click", "300", "200"][..], &["move", "310", "210"]] {
        let r = ok_json(&h, args);
        assert!(r.get("node").is_none(), "{r}");
    }
    let r = ok_json(&h, &["scroll", "up", "--at", "300,200"]);
    assert!(r.get("node").is_none(), "{r}");
    let r = ok_json(&h, &["scroll", "up"]);
    assert!(r.get("node").is_none(), "{r}");
    assert_eq!(r["position"], Value::Null, "{r}");
}

#[test]
fn node_combinations_are_usage_errors_before_any_session() {
    // No session exists: a usage error must not need one.
    let h = Harness::new("ni-usage");
    for args in [
        &["click", "--node", "a", "1", "2"][..],
        &["click", "--node", "a", "--window", "0x1"],
        &["move", "--node", "a", "1"],
        &["move", "--node", "a", "1", "2"],
        &["move", "--node", "a", "--window", "0x1"],
        &["scroll", "down", "--node", "a", "--at", "1,2"],
        &["scroll", "down", "--node", "a", "--window", "0x1"],
        &["click"],
        &["click", "5"],
        &["move"],
        &["move", "5"],
    ] {
        let mut full = vec!["--session", "no-such-session"];
        full.extend_from_slice(args);
        let r = run_without_session(h.rt.path(), &full, &[]);
        assert_eq!(r.code, 2, "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "usage", "{args:?}: {}", r.json);
    }
    assert!(sessions(h.rt.path()).is_empty());
}

#[test]
fn nodes_that_cannot_take_input_fail_without_sending_any() {
    let h = start("ni-odd", &["--adapter-odd-nodes"]);

    let fail = |args: &[&str], code: &str, exit: i32| -> Value {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?} succeeded: {}", r.json);
        assert_eq!(r.error_code(), code, "{args:?}: {}", r.json);
        assert_eq!(r.code, exit, "{args:?}: {}", r.json);
        r.json["error"]["details"].clone()
    };
    let reason = |id: &str, reason: &str| {
        for cmd in [&["click"][..], &["move"], &["scroll", "down"]] {
            let mut args = cmd.to_vec();
            args.extend_from_slice(&["--node", id]);
            let d = fail(&args, "out_of_bounds", 2);
            assert_eq!(d["reason"], reason, "{args:?}: {d}");
            assert_eq!(d["node"], id, "{args:?}: {d}");
            assert!(d["frame"].is_u64(), "{args:?}: {d}");
        }
    };
    reason("odd-nobounds", "no_bounds");
    reason("odd-hidden", "not_visible");
    reason("odd-empty", "empty_bounds");
    let d = fail(&["click", "--node", "odd-empty"], "out_of_bounds", 2);
    assert_eq!(
        d["bounds"],
        json!({"x": 120, "y": 120, "width": 0, "height": 10})
    );

    // The centre is off the screen: the existing out_of_bounds details, plus the node.
    let d = fail(&["click", "--node", "odd-offscreen"], "out_of_bounds", 2);
    assert_eq!(
        (d["x"].as_i64(), d["y"].as_i64()),
        (Some(-890), Some(-930)),
        "{d}"
    );
    assert!(d["screen"]["width"].is_u64(), "{d}");
    assert_eq!(d["node"], "odd-offscreen", "{d}");
    assert!(d.get("reason").is_none(), "{d}");

    // Malformed bounds are the adapter's fault.
    let d = fail(&["click", "--node", "odd-bad"], "adapter_error", 1);
    assert_eq!(d["reason"], "invalid_result", "{d}");
    assert_eq!(d["node"], "odd-bad", "{d}");
    assert_eq!(d["bounds"]["x"], "a", "{d}");

    // A node that does not exist.
    let d = fail(&["click", "--node", "nope"], "node_not_found", 1);
    assert_eq!(d["node"], "nope", "{d}");
    assert!(d["code"].is_i64(), "{d}");
    fail(&["scroll", "up", "--node", "nope"], "node_not_found", 1);

    // Nothing was sent to the X server by any of the failures.
    assert!(button_presses(&h).is_empty());
    assert!(
        h.echo_events().iter().all(|e| e["event"] != "motion"),
        "{:?}",
        h.echo_events()
    );

    // Fractional bounds {10.5, 20.25, 21, 9.5} at the window origin (100, 60):
    // floor(110.5 + 10.5) = 121, floor(80.25 + 4.75) = 85.
    let c = ok_json(&h, &["click", "--node", "odd-float"]);
    assert_eq!(position(&c), (121, 85), "{c}");
    assert_eq!(c["node"]["screen_bounds"]["x"], json!(110.5), "{c}");
    assert_eq!(c["node"]["screen_bounds"]["y"], json!(80.25), "{c}");
    let presses = events_where(&h, 1, |e| e["event"] == "button_press");
    assert_eq!(presses.len(), 1, "{presses:?}");
    assert_eq!(root_at(&presses[0]), (121, 85));
}

#[test]
fn without_an_adapter_the_node_is_not_looked_up() {
    let h = Harness::new("ni-none");
    h.launch_echo(&[]);
    let r = run(&h, &["click", "--node", "x"]);
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "adapter_not_connected", "{}", r.json);
    assert_eq!(r.code, 3);
    assert!(r.elapsed < Duration::from_secs(3), "{:?}", r.elapsed);
    for args in [
        &["move", "--node", "x"][..],
        &["scroll", "down", "--node", "x"],
    ] {
        let r = run(&h, args);
        assert_eq!(r.error_code(), "adapter_not_connected", "{}", r.json);
        assert_eq!(r.code, 3);
    }
    assert!(button_presses(&h).is_empty());
}

#[test]
fn a_hidden_scene_get_node_is_method_not_supported() {
    let h = start(
        "ni-hide",
        &["--adapter-nodes", "2", "--adapter-hide", "Scene.getNode"],
    );
    for args in [
        &["click", "--node", "item-0"][..],
        &["move", "--node", "item-0"],
        &["scroll", "down", "--node", "item-0"],
    ] {
        let r = run(&h, args);
        assert!(!r.ok(), "{args:?}: {}", r.json);
        assert_eq!(r.error_code(), "method_not_supported", "{}", r.json);
        assert_eq!(r.code, 2);
        assert_eq!(r.json["error"]["details"]["method"], "Scene.getNode");
    }
    assert!(button_presses(&h).is_empty());
}

#[test]
fn a_click_on_a_node_selects_it_in_the_c_fixture() {
    let h = Harness::new("ni-c");
    let title = format!("c-fixture-{}", h.session);
    launch_c_fixture(&h, &[], &title);
    let w = wait_adapter(&h, 15_000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);
    let state = ok_json(&h, &["inspect", "state", "--pointer", "/selected"]);
    assert_eq!(state["state"], Value::Null, "{state}");

    let c = ok_json(&h, &["click", "--node", "box-2"]);
    assert_eq!(c["node"]["id"], "box-2", "{c}");
    assert_eq!(position(&c), node_screen_centre(&h, "box-2"), "{c}");
    ok_json(&h, &["wait", "frames"]);
    let selected = ok_json(&h, &["inspect", "state", "--pointer", "/selected"]);
    assert_eq!(selected["state"], "box-2", "{selected}");
    let clicks = ok_json(&h, &["inspect", "state", "--pointer", "/clicks"]);
    assert_eq!(clicks["state"], 1, "{clicks}");
}

#[test]
fn scenario_steps_take_node() {
    let h = Harness::new("ni-sc");
    let art = p3_support::artifacts_dir(&h.session);
    let dir = tempfile::Builder::new()
        .prefix("spni")
        .tempdir_in("/tmp")
        .unwrap();
    let title = format!("ni{}", h.session);
    let launch = json!([
        "--width",
        "800",
        "--height",
        "600",
        "--",
        path_str(&echo_bin()),
        "--title",
        title,
        "--adapter",
        "--adapter-nodes",
        "4"
    ]);
    let write = |name: &str, steps: Value| {
        let p = dir.path().join(name);
        let doc = json!({"scenario": 1, "name": name, "launch": launch, "steps": steps});
        std::fs::write(&p, doc.to_string()).unwrap();
        p
    };

    let good = write(
        "good.json",
        json!([
            {"run": ["wait", "adapter"]},
            {"run": ["click", "--node", "item-1"]},
            {"run": ["wait", "frames"]},
            {"run": ["inspect", "state"], "expect": {"/state/last_clicked_node": "item-1"}}
        ]),
    );
    let r = run(
        &h,
        &["test", path_str(&good), "--artifacts", path_str(&art.path)],
    );
    assert!(r.ok(), "{}", r.json);
    assert_eq!(
        (r.json["passed"].as_u64(), r.json["failed"].as_u64()),
        (Some(1), Some(0)),
        "{}",
        r.json
    );

    // A step that mixes --node and coordinates is a load-time usage error.
    let bad = write(
        "bad.json",
        json!([
            {"run": ["wait", "adapter"]},
            {"run": ["click", "--node", "a", "1", "2"]}
        ]),
    );
    let r = run(
        &h,
        &["test", path_str(&bad), "--artifacts", path_str(&art.path)],
    );
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "usage", "{}", r.json);
    assert_eq!(r.code, 2);
    assert_eq!(r.json["error"]["details"]["pointer"], "/steps/1/run");
    // Nothing was started.
    assert!(
        wait_until(Duration::from_secs(5), || procs_matching(&title).is_empty()),
        "echo is still running"
    );
    assert!(
        sessions(h.rt.path()).is_empty(),
        "{:?}",
        sessions(h.rt.path())
    );
}

#[test]
fn mcp_tools_take_node() {
    let h = start("ni-mcp", &["--adapter-nodes", "4"]);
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

    let r = call(
        &mut c,
        "click",
        json!({"session": session, "node": "item-0"}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["ok"], true, "{r}");
    assert_eq!(r["structuredContent"]["node"]["id"], "item-0", "{r}");
    assert_eq!(
        position(&r["structuredContent"]),
        node_screen_centre(&h, "item-0")
    );
    let r = call(
        &mut c,
        "move",
        json!({"session": session, "node": "item-1"}),
    );
    assert_eq!(r["structuredContent"]["node"]["id"], "item-1", "{r}");
    let r = call(
        &mut c,
        "scroll",
        json!({"session": session, "direction": "up", "node": "item-2"}),
    );
    assert_eq!(r["structuredContent"]["node"]["id"], "item-2", "{r}");

    // x alone is refused by the catalogue, node with x and y by the CLI: both are usage errors.
    for args in [
        json!({"session": session, "node": "item-0", "x": 1}),
        json!({"session": session, "node": "item-0", "x": 1, "y": 2}),
        json!({"session": session, "y": 2}),
    ] {
        let r = call(&mut c, "click", args.clone());
        assert_eq!(r["isError"], true, "{args}: {r}");
        assert_eq!(
            r["structuredContent"]["error"]["code"], "usage",
            "{args}: {r}"
        );
    }
    let r = call(
        &mut c,
        "move",
        json!({"session": session, "node": "item-0", "window": "0x1"}),
    );
    assert_eq!(r["structuredContent"]["error"]["code"], "usage", "{r}");
    // The failures pressed nothing: the click and the wheel step are the only presses.
    assert_eq!(button_presses(&h).len(), 2);
}
