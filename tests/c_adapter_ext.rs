//! The C adapter's optional methods of Phase 5 (doc/phase5.md §9.2; P5-A1, P5-A3, P5-A6 in the C
//! parts, P5-A7, P5-A8 end to end) through `scryport-c-fixture --ext`: `inspect frame` equals the
//! window's screenshot, `click --node` and `dispatch` select boxes, the adapter's log is read with
//! `inspect log` and `wait log`, and without `--ext` the new methods are `method_not_supported`.
//!
//! These tests run in the required jobs (the fixture is built by `cargo build --workspace`).
mod common;
mod p2_support;
mod p3_support;
mod p4_support;
mod p5_support;

use common::Harness;
use p2_support::{adapter_status, wait_adapter};
use p5_support::{
    assert_png_equal, echo_window_id, inspect_log, last_seq, launch_c_fixture, messages, run,
};
use serde_json::{Value, json};
use std::path::PathBuf;

fn ok_json(h: &Harness, args: &[&str]) -> Value {
    let r = run(h, args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    r.json
}

fn failure(h: &Harness, args: &[&str], code: &str, exit: i32) -> Value {
    let r = run(h, args);
    assert!(!r.ok(), "{args:?} succeeded: {}", r.json);
    assert_eq!(r.error_code(), code, "{args:?}: {}", r.json);
    assert_eq!(r.code, exit, "{args:?}: {}", r.json);
    r.json
}

fn start(tag: &str, fixture_args: &[&str]) -> Harness {
    let h = Harness::new(tag);
    let title = format!("c-ext-{}", h.session);
    launch_c_fixture(&h, fixture_args, &title);
    let w = wait_adapter(&h, 15_000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);
    ok_json(&h, &["wait", "frames"]);
    h
}

fn path_of(v: &Value) -> PathBuf {
    PathBuf::from(
        v["path"]
            .as_str()
            .unwrap_or_else(|| panic!("no path in {v}")),
    )
}

/// `inspect frame` and `screenshot --window <id>` must show the same image.
fn assert_frame_equals_window(h: &Harness, id: &str) -> Value {
    let frame = ok_json(h, &["inspect", "frame"]);
    assert_eq!(
        (frame["width"].as_u64(), frame["height"].as_u64()),
        (Some(640), Some(480)),
        "{frame}"
    );
    let shot = ok_json(h, &["screenshot", "--window", id]);
    assert_png_equal(&path_of(&frame), &path_of(&shot));
    frame
}

fn state(h: &Harness) -> Value {
    ok_json(h, &["inspect", "state"])["state"].clone()
}

#[test]
fn the_ext_adapter_offers_nine_methods() {
    let h = start("cext-methods", &["--ext"]);
    let status = adapter_status(&h);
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
            "Renderer.waitFrames",
            "Renderer.captureFrame",
            "Input.dispatchEvent",
            "Log.subscribe"
        ],
        "{status}"
    );
}

#[test]
fn inspect_frame_equals_the_screenshot_of_the_window() {
    let h = start("cext-frame", &["--ext"]);
    let id = echo_window_id(&h);
    assert_frame_equals_window(&h, &id);

    ok_json(&h, &["click", "--node", "box-2"]);
    ok_json(&h, &["wait", "frames"]);
    let frame = assert_frame_equals_window(&h, &id);
    // box-2 (340, 180, 120x120) has the white selection frame.
    let (_, _, px) = p3_support::read_png(&path_of(&frame));
    let at = |x: usize, y: usize| {
        let i = (y * 640 + x) * 4;
        [px[i], px[i + 1], px[i + 2]]
    };
    assert_eq!(at(342, 182), [0xFF, 0xFF, 0xFF]);
    assert_eq!(at(400, 240), [0x1E, 0x88, 0xE5]);
    assert!(p5_support::frames_dir_is_empty(&h));
}

#[test]
fn the_adapter_logs_the_selection() {
    let h = start("cext-log", &["--ext"]);
    assert!(
        messages(&inspect_log(&h, &[])).contains(&"started".to_string()),
        "no `started` entry"
    );
    let last = last_seq(&h).to_string();
    ok_json(&h, &["click", "--node", "box-2"]);
    let w = ok_json(
        &h,
        &[
            "--timeout",
            "20000",
            "wait",
            "log",
            "--since",
            &last,
            "--match",
            "^selected box-2$",
        ],
    );
    assert_eq!(w["entry"]["message"], "selected box-2", "{w}");
    assert_eq!(state(&h)["selected"], "box-2");
}

#[test]
fn dispatch_selects_without_x() {
    let h = start("cext-dispatch", &["--ext"]);
    let node = ok_json(&h, &["inspect", "node", "box-3"]);
    let b = &node["node"]["bounds"];
    let n = |k: &str| {
        b[k].as_i64()
            .unwrap_or_else(|| panic!("bounds.{k}: {node}"))
    };
    let (cx, cy) = (n("x") + n("width") / 2, n("y") + n("height") / 2);
    let clicks = state(&h)["clicks"].as_i64().unwrap();

    let events = json!([
        {"type": "pointer_down", "x": cx, "y": cy, "button": "left"},
        {"type": "pointer_up", "x": cx, "y": cy, "button": "left"}
    ])
    .to_string();
    let r = ok_json(&h, &["dispatch", &events]);
    assert_eq!(r["events"], 2, "{r}");
    ok_json(&h, &["wait", "frames"]);
    let s = state(&h);
    assert_eq!(s["selected"], "box-3", "{s}");
    assert_eq!(s["clicks"].as_i64().unwrap(), clicks + 1, "{s}");

    // The dispatched selection is in the next captured frame.
    let id = echo_window_id(&h);
    assert_frame_equals_window(&h, &id);

    let last = last_seq(&h).to_string();
    ok_json(&h, &["dispatch", r#"{"type":"key_down","key":"Escape"}"#]);
    ok_json(
        &h,
        &[
            "--timeout",
            "20000",
            "wait",
            "log",
            "--since",
            &last,
            "--match",
            "^selection cleared$",
        ],
    );
    assert_eq!(state(&h)["selected"], Value::Null);

    // A text event is not handled: adapter_error, the first event's index.
    let j = failure(
        &h,
        &["dispatch", r#"{"type":"text","text":"x"}"#],
        "adapter_error",
        1,
    );
    assert_eq!(j["error"]["details"]["data"]["index"], 0, "{j}");
}

#[test]
fn without_ext_the_new_methods_are_not_supported() {
    let h = start("cext-off", &[]);
    let methods = adapter_status(&h)["methods"].as_array().unwrap().len();
    assert_eq!(methods, 6);
    failure(&h, &["inspect", "frame"], "method_not_supported", 2);
    failure(&h, &["inspect", "log"], "method_not_supported", 2);
    failure(
        &h,
        &["wait", "log", "--match", "x"],
        "method_not_supported",
        2,
    );
    failure(
        &h,
        &["dispatch", r#"{"type":"pointer_move","x":1,"y":1}"#],
        "method_not_supported",
        2,
    );
}
