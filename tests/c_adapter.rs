//! The C ABI Debug Adapter (doc/phase4.md §6, P4-A7) through the C fixture `scryport-c-fixture`
//! (fixtures/c-adapter/app.c): the C unit-test program, the adapter's connection and methods
//! through the CLI, a click on a box that the adapter's bounds point to, the scene filters, the
//! metrics and the build with the adapter compiled out.
//!
//! These tests run in the required jobs: the programs are built by `cargo build --workspace`
//! (fixtures/c-adapter/build.rs), and in the container job they run from the host's build.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;

use common::{Harness, path_str, pixel, procs_matching, wait_until};
use p2_support::{adapter_status, run, wait_adapter};
use p4_support::c_bin;
use serde_json::Value;
use std::process::Command;
use std::time::Duration;

const MARKER: &[u8] = b"SCRYPORT_DEBUG_SOCKET";

fn ok_json(h: &Harness, args: &[&str]) -> Value {
    let r = run(h, args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    r.json
}

/// A title no other test (or process) uses: the session name is unique per test and process.
fn title_of(h: &Harness) -> String {
    format!("c-fixture-{}", h.session)
}

/// `launch --width 800 --height 600 -- <fixture> --title <title>`; returns the launch result.
fn launch(h: &Harness, bin: &str, title: &str) -> Value {
    let program = c_bin(bin);
    let l = run(
        h,
        &[
            "--timeout",
            "30000",
            "launch",
            "--width",
            "800",
            "--height",
            "600",
            "--",
            path_str(&program),
            "--title",
            title,
        ],
    );
    assert!(l.ok(), "launch failed: {}", l.json);
    assert_eq!(l.json["window"]["width"], 640, "{}", l.json);
    assert_eq!(l.json["window"]["height"], 480, "{}", l.json);
    l.json
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn nodes_of(v: &Value) -> &Vec<Value> {
    v["nodes"].as_array().expect("nodes")
}

fn ids_of(v: &Value) -> Vec<&str> {
    nodes_of(v)
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect()
}

fn rect_of(node: &Value, key: &str) -> [i64; 4] {
    ["x", "y", "width", "height"].map(|k| {
        node[key][k]
            .as_i64()
            .unwrap_or_else(|| panic!("{key}.{k} is missing: {node}"))
    })
}

#[test]
fn the_c_unit_tests_pass() {
    let out = Command::new(c_bin("scryport-c-adapter-test"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "exit status {:?}\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let last = stdout.lines().last().unwrap_or_default();
    assert!(last.contains("tests passed"), "stdout: {stdout}");
}

#[test]
fn the_adapter_connects_and_serves_the_scene() {
    let h = Harness::new("cad");
    let title = title_of(&h);
    launch(&h, "scryport-c-fixture", &title);

    let w = wait_adapter(&h, 15000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);
    let status = adapter_status(&h);
    assert_eq!(status["state"], "connected", "{status}");
    assert_eq!(status["name"], "scryport-c", "{status}");
    assert_eq!(status["version"], "0.1.0", "{status}");
    assert_eq!(status["protocol"], 1, "{status}");
    assert_eq!(status["app"]["name"], "scryport-c-fixture", "{status}");
    assert_eq!(status["app"]["version"], "0.1.0", "{status}");
    let methods: Vec<&str> = status["methods"]
        .as_array()
        .expect("methods")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        methods,
        [
            "Application.getInfo",
            "Runtime.getState",
            "Scene.getTree",
            "Scene.getNode",
            "Renderer.getMetrics",
            "Renderer.waitFrames"
        ],
        "{status}"
    );

    // The state before any click.
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(state["state"]["selected"], Value::Null, "{state}");
    assert_eq!(state["state"]["clicks"], 0, "{state}");

    // The blue box: its bounds come from the adapter, and so does the place to click.
    let found = ok_json(&h, &["inspect", "tree", "--label", "blue"]);
    assert_eq!(ids_of(&found), ["box-2"], "{found}");
    let blue = &nodes_of(&found)[0];
    assert_eq!(blue["parent"], "panel", "{blue}");
    assert_eq!(blue["type"], "box", "{blue}");
    assert_eq!(rect_of(blue, "bounds"), [340, 180, 120, 120], "{blue}");
    assert_eq!(
        rect_of(blue, "screen_bounds"),
        [340, 180, 120, 120],
        "{blue}"
    );
    let [x, y, width, height] = rect_of(blue, "screen_bounds");
    let (cx, cy) = (x + width / 2, y + height / 2);
    let r = run(&h, &["click", &cx.to_string(), &cy.to_string()]);
    assert!(r.ok(), "click failed: {}", r.json);
    ok_json(&h, &["wait", "frames"]);

    let selected = ok_json(&h, &["inspect", "state", "--pointer", "/selected"]);
    assert_eq!(selected["state"], "box-2", "{selected}");
    let clicks = ok_json(&h, &["inspect", "state", "--pointer", "/clicks"]);
    assert_eq!(clicks["state"], 1, "{clicks}");
    let node = ok_json(&h, &["inspect", "node", "box-2"]);
    assert_eq!(node["node"]["props"]["selected"], true, "{node}");
    assert_eq!(node["node"]["props"]["color"], "#1e88e5", "{node}");
    let other = ok_json(&h, &["inspect", "node", "box-1"]);
    assert_eq!(other["node"]["props"]["selected"], false, "{other}");

    // The pixels agree with the bounds: a white frame in the corner, the box colour in the middle.
    let img = h.screenshot_pixels(&[]);
    assert_eq!(pixel(&img, (x + 2) as u32, (y + 2) as u32), 0xFFFFFF);
    assert_eq!(pixel(&img, cx as u32, cy as u32), 0x1E88E5);
    // The other boxes are not framed.
    let green = ok_json(&h, &["inspect", "node", "box-1"]);
    let [gx, gy, gw, gh] = rect_of(&green["node"], "screen_bounds");
    assert_eq!(pixel(&img, (gx + 2) as u32, (gy + 2) as u32), 0x43A047);
    assert_eq!(
        pixel(&img, (gx + gw / 2) as u32, (gy + gh / 2) as u32),
        0x43A047
    );

    // Scene.getTree: only the panel with the number of its children, then the filters.
    let top = ok_json(&h, &["inspect", "tree", "--depth", "1"]);
    assert_eq!(ids_of(&top), ["panel"], "{top}");
    assert_eq!(nodes_of(&top)[0]["child_count"], 4, "{top}");
    assert_eq!(nodes_of(&top)[0]["parent"], Value::Null, "{top}");
    let limited = ok_json(
        &h,
        &[
            "inspect", "tree", "--root", "panel", "--type", "box", "--limit", "2",
        ],
    );
    assert_eq!(ids_of(&limited), ["box-0", "box-1"], "{limited}");
    assert_eq!(limited["truncated"], true, "{limited}");
    let all = ok_json(&h, &["inspect", "tree"]);
    assert_eq!(
        ids_of(&all),
        ["panel", "box-0", "box-1", "box-2", "box-3"],
        "{all}"
    );
    assert_eq!(all["truncated"], false, "{all}");

    // A click outside the boxes clears the selection and still counts.
    let r = run(&h, &["click", "10", "10"]);
    assert!(r.ok(), "click failed: {}", r.json);
    ok_json(&h, &["wait", "frames"]);
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(state["state"]["selected"], Value::Null, "{state}");
    assert_eq!(state["state"]["clicks"], 2, "{state}");
    let img = h.screenshot_pixels(&[]);
    assert_eq!(pixel(&img, (x + 2) as u32, (y + 2) as u32), 0x1E88E5);

    // Renderer.waitFrames and Renderer.getMetrics.
    ok_json(&h, &["wait", "frames", "--count", "10"]);
    let metrics = ok_json(&h, &["inspect", "metrics"]);
    let fps = metrics["fps"].as_f64().expect("fps");
    assert!(fps.is_finite() && fps > 0.0, "{metrics}");
    for key in ["last", "avg", "max"] {
        let t = metrics["frame_time_ms"][key]
            .as_f64()
            .unwrap_or_else(|| panic!("frame_time_ms.{key} is missing: {metrics}"));
        assert!(t.is_finite() && t >= 0.0, "{metrics}");
    }
    assert_eq!(metrics["extra"]["boxes"], 4, "{metrics}");

    let missing = run(&h, &["inspect", "node", "box-9"]);
    assert_eq!(missing.error_code(), "node_not_found", "{}", missing.json);

    // Nothing is left behind.
    let stopped = h.cmd(&["stop"]);
    assert!(stopped.ok(), "{}", stopped.json);
    assert!(
        wait_until(Duration::from_secs(5), || procs_matching(&title).is_empty()),
        "the fixture is still running: {:?}",
        procs_matching(&title)
    );
}

#[test]
fn the_build_without_the_adapter_never_connects() {
    let with = std::fs::read(c_bin("scryport-c-fixture")).unwrap();
    let without = std::fs::read(c_bin("scryport-c-fixture-noadapter")).unwrap();
    assert!(
        contains(&with, MARKER),
        "the adapter build does not contain SCRYPORT_DEBUG_SOCKET"
    );
    assert!(
        !contains(&without, MARKER),
        "the build without the adapter contains SCRYPORT_DEBUG_SOCKET"
    );

    let h = Harness::new("cnoad");
    let title = title_of(&h);
    launch(&h, "scryport-c-fixture-noadapter", &title);
    let w = wait_adapter(&h, 1500);
    assert!(!w.ok(), "an adapter connected: {}", w.json);
    assert_eq!(w.error_code(), "timeout", "{}", w.json);
    assert_eq!(w.code, 4, "{}", w.json);
    assert_eq!(adapter_status(&h)["state"], "waiting");

    // The window works; only the adapter is missing.
    let img = h.screenshot_pixels(&[]);
    assert_eq!(pixel(&img, 340 + 60, 180 + 60), 0x1E88E5);

    let stopped = h.cmd(&["stop"]);
    assert!(stopped.ok(), "{}", stopped.json);
    assert!(
        wait_until(Duration::from_secs(5), || procs_matching(&title).is_empty()),
        "the fixture is still running: {:?}",
        procs_matching(&title)
    );
}
