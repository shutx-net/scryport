//! `Renderer.captureFrame` and `Input.dispatchEvent` end to end against the echo fixture
//! (doc/phase5.md §6.3, §6.5, §7; P5-A3, P5-A6, P5-A7 in part, P5-A10 in part): `inspect frame`
//! transfers a raw RGBA8 file through the session directory and writes a PNG, `dispatch` hands
//! events to the application without X, an adapter without the methods gets
//! `method_not_supported`, a broken frame is `adapter_error` with `invalid_frame`, and the MCP
//! tools `inspect_frame` and `dispatch` run them.
//!
//! The C and Odin adapters run the same methods in their own suites; echo (`--adapter-ext`)
//! runs in the required jobs.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;
mod p5_support;

use common::{Harness, wait_until};
use p4_support::{McpClient, StopAll, base64_decode};
use p5_support::{
    assert_png_equal, button_presses, dispatched, echo_window_id, frames_dir_is_empty,
    launch_echo_adapter, run, wait_adapter,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const FAST: Duration = Duration::from_secs(30);

/// A session with the echo adapter connected (`--adapter-ext`, the window drawn).
fn start(tag: &str, echo_args: &[&str]) -> Harness {
    let h = Harness::new(tag);
    let mut args = vec!["--adapter-ext"];
    args.extend_from_slice(echo_args);
    launch_echo_adapter(&h, &[], &args);
    let w = wait_adapter(&h, 10_000);
    assert!(w.ok(), "wait adapter failed: {}", w.json);
    settle(&h);
    h
}

/// Wait until the window has been drawn and stopped changing.
fn settle(h: &Harness) {
    let r = run(
        h,
        &["--timeout", "20000", "wait", "stable", "--quiet-ms", "200"],
    );
    assert!(r.ok(), "wait stable failed: {}", r.json);
}

fn ok_json(h: &Harness, args: &[&str]) -> Value {
    let r = run(h, args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    assert_eq!(r.code, 0);
    r.json
}

fn path_of(v: &Value) -> PathBuf {
    PathBuf::from(
        v["path"]
            .as_str()
            .unwrap_or_else(|| panic!("no path in {v}")),
    )
}

/// `inspect frame` (with extra arguments) and its PNG path.
fn frame(h: &Harness, extra: &[&str]) -> (Value, PathBuf) {
    let mut args = vec!["inspect", "frame"];
    args.extend_from_slice(extra);
    let v = ok_json(h, &args);
    let p = path_of(&v);
    (v, p)
}

/// `screenshot --window <the echo window>` and its PNG path.
fn window_shot(h: &Harness, id: &str) -> PathBuf {
    path_of(&ok_json(h, &["screenshot", "--window", id]))
}

fn dispatch(h: &Harness, events: &str) -> Value {
    ok_json(h, &["dispatch", events])
}

fn failure(h: &Harness, args: &[&str], code: &str, exit: i32) -> Value {
    let r = run(h, args);
    assert!(!r.ok(), "{args:?} succeeded: {}", r.json);
    assert_eq!(r.error_code(), code, "{args:?}: {}", r.json);
    assert_eq!(r.code, exit, "{args:?}: {}", r.json);
    r.json
}

#[test]
fn inspect_frame_equals_the_screenshot_of_the_window() {
    let h = start("fd-frame", &["--adapter-nodes", "4"]);
    let status = ok_json(&h, &["status"]);
    let methods: Vec<&str> = status["adapter"]["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert!(methods.contains(&"Renderer.captureFrame"), "{methods:?}");
    assert!(methods.contains(&"Input.dispatchEvent"), "{methods:?}");

    let id = echo_window_id(&h);
    let (first, first_png) = frame(&h, &[]);
    assert_eq!(first["ok"], true);
    assert_eq!(first["session"], h.session.as_str());
    assert!(
        first_png.starts_with(h.session_dir().join("shots")),
        "{first_png:?}"
    );
    assert_eq!(
        (first["width"].as_u64(), first["height"].as_u64()),
        (Some(640), Some(480))
    );
    assert!(first["frame"].as_u64().unwrap() >= 1, "{first}");
    assert_png_equal(&first_png, &window_shot(&h, &id));
    assert!(frames_dir_is_empty(&h), "raw frame left behind");

    // After a click the marker moves: the new frame still equals the screenshot, and differs
    // from the first one.
    ok_json(&h, &["click", "100", "100"]);
    ok_json(&h, &["wait", "frames"]);
    let (second, second_png) = frame(&h, &[]);
    assert!(
        second["frame"].as_u64() > first["frame"].as_u64(),
        "{second}"
    );
    assert_png_equal(&second_png, &window_shot(&h, &id));
    let (a, b) = (
        p3_support::read_png(&first_png),
        p3_support::read_png(&second_png),
    );
    assert_ne!(a.2, b.2, "the marker did not show in the frame");
    assert!(frames_dir_is_empty(&h));

    // --output names the file.
    let out = h.rt.path().join("f.png");
    let (_, third_png) = frame(&h, &["--output", common::path_str(&out)]);
    assert_eq!(third_png, out);
    assert!(out.is_file());
    assert_png_equal(&out, &second_png);
    assert!(frames_dir_is_empty(&h));

    // A directory that does not exist is a usage error, and nothing is left behind.
    let missing = h.rt.path().join("nope").join("f.png");
    failure(
        &h,
        &["inspect", "frame", "--output", common::path_str(&missing)],
        "usage",
        2,
    );
    let dir = h.rt.path().to_path_buf();
    failure(
        &h,
        &["inspect", "frame", "--output", common::path_str(&dir)],
        "usage",
        2,
    );
    assert!(frames_dir_is_empty(&h));
}

#[test]
fn dispatch_reaches_the_application_without_x() {
    let h = start("fd-disp", &["--adapter-nodes", "4"]);

    let r = dispatch(
        &h,
        r#"{"type":"pointer_down","x":30,"y":40,"button":"left"}"#,
    );
    assert_eq!(r["ok"], true);
    assert_eq!(r["session"], h.session.as_str());
    assert_eq!(r["events"], 1, "{r}");
    assert!(r["frame"].is_u64(), "{r}");
    ok_json(&h, &["wait", "frames"]);
    assert!(wait_until(Duration::from_secs(10), || !dispatched(&h).is_empty()));
    let lines = dispatched(&h);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], "pointer_down");
    assert_eq!(
        (lines[0]["x"].as_i64(), lines[0]["y"].as_i64()),
        (Some(30), Some(40))
    );
    // X was not involved: no button press reached the application.
    assert!(button_presses(&h).is_empty(), "{:?}", button_presses(&h));
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(
        state["state"]["last_click"],
        json!({"x": 30, "y": 40}),
        "{state}"
    );
    assert_eq!(state["state"]["event_count"], 1, "{state}");
    // (30, 40) is inside item-0 of the 2x2 grid.
    assert_eq!(state["state"]["last_clicked_node"], "item-0", "{state}");

    // Several events: delivered in order, the key name made canonical.
    let r = dispatch(
        &h,
        r#"[{"type":"pointer_move","x":5,"y":6},{"type":"key_down","key":"enter"},{"type":"text","text":"é"}]"#,
    );
    assert_eq!(r["events"], 3, "{r}");
    assert!(wait_until(Duration::from_secs(10), || dispatched(&h).len() >= 4));
    let lines = dispatched(&h);
    let types: Vec<&str> = lines.iter().map(|l| l["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        ["pointer_down", "pointer_move", "key_down", "text"],
        "{lines:?}"
    );
    assert_eq!(lines[2]["key"], "Return", "{lines:?}");
    assert_eq!(lines[3]["text"], "é");

    // Mistakes are usage errors, and nothing is sent.
    let many = format!(
        "[{}]",
        vec![r#"{"type":"pointer_move","x":1,"y":1}"#; 65].join(",")
    );
    for bad in [
        "not json",
        r#"{"type":"zoom"}"#,
        r#"{"type":"pointer_move","x":1,"y":2,"z":3}"#,
        many.as_str(),
        r#"{"type":"wheel","x":0,"y":0,"dx":0,"dy":0}"#,
        r#"{"type":"key_down","key":"ctrl"}"#,
        r#"{"type":"text","text":""}"#,
    ] {
        let j = failure(&h, &["dispatch", bad], "usage", 2);
        assert!(j["error"]["message"].is_string(), "{j}");
    }
    ok_json(&h, &["wait", "frames"]);
    assert_eq!(
        dispatched(&h).len(),
        4,
        "a rejected dispatch reached the application"
    );
    assert_eq!(
        ok_json(&h, &["inspect", "state"])["state"]["event_count"],
        1
    );
}

#[test]
fn a_broken_frame_is_an_invalid_frame_and_leaves_no_file() {
    for fault in ["frame-short@1", "frame-missing@1"] {
        let h = start("fd-fault", &["--adapter-fault", fault]);
        let j = failure(&h, &["inspect", "frame"], "adapter_error", 1);
        assert_eq!(
            j["error"]["details"]["reason"], "invalid_frame",
            "{fault}: {j}"
        );
        assert!(j["error"]["details"]["message"].is_string(), "{fault}: {j}");
        assert!(
            frames_dir_is_empty(&h),
            "{fault}: a raw frame is left behind"
        );
        // The fault hit the first captureFrame request only.
        let (ok, png) = frame(&h, &[]);
        assert_eq!(ok["ok"], true, "{fault}");
        assert!(png.is_file());
        assert!(frames_dir_is_empty(&h));
    }
}

#[test]
fn an_adapter_without_the_methods_gives_method_not_supported() {
    let h = Harness::new("fd-none");
    launch_echo_adapter(&h, &[], &[]);
    let w = wait_adapter(&h, 10_000);
    assert!(w.ok(), "{}", w.json);
    for args in [
        &["inspect", "frame"][..],
        &["dispatch", r#"{"type":"pointer_move","x":1,"y":1}"#],
    ] {
        let j = failure(&h, args, "method_not_supported", 2);
        let method = if args[0] == "dispatch" {
            "Input.dispatchEvent"
        } else {
            "Renderer.captureFrame"
        };
        assert_eq!(j["error"]["details"]["method"], method, "{j}");
    }
    assert!(frames_dir_is_empty(&h));

    // A method the adapter hides is not sent either.
    let h = Harness::new("fd-hide");
    launch_echo_adapter(
        &h,
        &[],
        &["--adapter-ext", "--adapter-hide", "Renderer.captureFrame"],
    );
    assert!(wait_adapter(&h, 10_000).ok());
    let j = failure(&h, &["inspect", "frame"], "method_not_supported", 2);
    assert_eq!(
        j["error"]["details"]["method"], "Renderer.captureFrame",
        "{j}"
    );
    // The other one still works.
    let r = dispatch(&h, r#"{"type":"pointer_move","x":1,"y":1}"#);
    assert_eq!(r["events"], 1);
}

/// The first file called `name` below `dir`.
fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
    }
    None
}

#[test]
fn the_commands_work_in_scenario_steps() {
    let h = Harness::new("fd-sc");
    let art = p3_support::artifacts_dir(&h.session);
    let dir = tempfile::Builder::new()
        .prefix("spfd")
        .tempdir_in("/tmp")
        .unwrap();
    let title = format!("fd{}", h.session);
    let launch = json!([
        "--width",
        "800",
        "--height",
        "600",
        "--",
        common::path_str(&common::echo_bin()),
        "--title",
        title,
        "--adapter",
        "--adapter-ext"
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
            {"run": ["dispatch", r#"{"type":"pointer_down","x":10,"y":20,"button":"left"}"#]},
            {"run": ["wait", "frames"]},
            {"run": ["inspect", "state"], "expect": {"/state/last_click/x": 10}},
            {"run": ["inspect", "frame", "--output", "f.png"]}
        ]),
    );
    let r = run(
        &h,
        &[
            "test",
            common::path_str(&good),
            "--artifacts",
            common::path_str(&art.path),
        ],
    );
    assert!(r.ok(), "{}", r.json);
    assert_eq!(
        (r.json["passed"].as_u64(), r.json["failed"].as_u64()),
        (Some(1), Some(0)),
        "{}",
        r.json
    );
    // The relative --output went into the scenario's artifacts directory.
    let f = find_file(&art.path, "f.png")
        .unwrap_or_else(|| panic!("f.png is not below {}", art.path.display()));
    let png = p3_support::read_png(&f);
    assert_eq!((png.0, png.1), (640, 480));

    // A dispatch that is not valid JSON fails when the scenario is loaded, before any launch.
    let bad = write("bad.json", json!([{"run": ["dispatch", "nope"]}]));
    let r = run(
        &h,
        &[
            "test",
            common::path_str(&bad),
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
fn the_mcp_tools_inspect_frame_and_dispatch() {
    let h = start("fd-mcp", &["--adapter-nodes", "4"]);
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

    let r = call(&mut c, "inspect_frame", json!({"session": session}));
    assert_eq!(r["isError"], false, "{r}");
    let content = r["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "{r}");
    assert_eq!(content[1]["type"], "image", "{r}");
    assert_eq!(content[1]["mimeType"], "image/png");
    let png = base64_decode(content[1]["data"].as_str().unwrap());
    let path = path_of(&r["structuredContent"]);
    assert_eq!(png, std::fs::read(&path).unwrap());

    // image: false leaves the image out.
    let r = call(
        &mut c,
        "inspect_frame",
        json!({"session": session, "image": false}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["content"].as_array().unwrap().len(), 1, "{r}");

    let r = call(
        &mut c,
        "dispatch",
        json!({"session": session, "events": [{"type": "pointer_move", "x": 1, "y": 1}]}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["events"], 1, "{r}");
    // The catalogue checks the type, the CLI the contents: both are usage errors.
    for events in [json!({"type": "pointer_move"}), json!([{"type": "zoom"}])] {
        let r = call(
            &mut c,
            "dispatch",
            json!({"session": session, "events": events}),
        );
        assert_eq!(r["isError"], true, "{r}");
        assert_eq!(r["structuredContent"]["error"]["code"], "usage", "{r}");
    }
    assert!(frames_dir_is_empty(&h));
}
