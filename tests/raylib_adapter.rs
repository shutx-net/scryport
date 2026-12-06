//! The Odin adapter embedded in the raylib fixture (phase2 §8, §9.2): inspect access, selecting a
//! cube by its label and the input synchronisation under animation (P2-A4, P2-A5, P2-A6), the frame
//! time under `inspect tree` (P2-A8) and the compile-time switch (P2-A7). Ignored by default; needs `SCRYPORT_RAYLIB_FIXTURE` and
//! `SCRYPORT_RAYLIB_NOADAPTER_FIXTURE` pointing at the two builds (`nix build .#raylib-odin`,
//! `nix build .#raylib-odin-noadapter`).
mod common;
mod p2_support;
use common::*;
use p2_support::{adapter_log, adapter_status, run, wait_adapter};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const MARKER: &str = "SCRYPORT_DEBUG_SOCKET";
const SOCKET_SYMBOLS: [&str; 4] = ["socket", "connect", "send", "recv"];

/// The fixture named by `var`; panics (never skips) when it is unset or missing.
fn fixture_from(var: &str, attr: &str) -> String {
    let p = std::env::var(var).unwrap_or_else(|_| {
        panic!("{var} is not set; run `nix build .#{attr}` and point it at result/bin/scryport-raylib-odin")
    });
    assert!(
        Path::new(&p).is_file(),
        "{var}={p} does not exist; run `nix build .#{attr}`"
    );
    p
}

fn fixture() -> String {
    fixture_from("SCRYPORT_RAYLIB_FIXTURE", "raylib-odin")
}

fn noadapter_fixture() -> String {
    fixture_from("SCRYPORT_RAYLIB_NOADAPTER_FIXTURE", "raylib-odin-noadapter")
}

/// `<bin dir>/.scryport-raylib-odin-wrapped`: the real ELF behind the `wrapProgram` script.
fn elf_of(fixture: &str) -> PathBuf {
    let elf = Path::new(fixture)
        .parent()
        .expect("fixture has a directory")
        .join(".scryport-raylib-odin-wrapped");
    assert!(
        elf.is_file(),
        "{} does not exist; the fixture must be a wrapProgram script next to the real ELF",
        elf.display()
    );
    elf
}

fn tool_output(tool: &str, args: &[&str], elf: &Path) -> String {
    let out = Command::new(tool)
        .args(args)
        .arg(elf)
        .output()
        .unwrap_or_else(|e| panic!("cannot run {tool}: {e}"));
    assert!(
        out.status.success(),
        "{tool} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Whether the ELF contains the marker string.
fn has_marker(elf: &Path) -> bool {
    tool_output("strings", &["-a"], elf).contains(MARKER)
}

/// The socket functions the ELF imports (`nm -D --undefined-only`, names up to the `@`).
fn socket_imports(elf: &Path) -> BTreeSet<String> {
    tool_output("nm", &["-D", "--undefined-only"], elf)
        .lines()
        .filter_map(|l| l.split_whitespace().last())
        .map(|sym| sym.split('@').next().unwrap_or(sym).to_string())
        .filter(|name| SOCKET_SYMBOLS.contains(&name.as_str()))
        .collect()
}

fn ok_json(h: &Harness, args: &[&str]) -> Value {
    let r = run(h, args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    r.json
}

fn launch(h: &Harness, extra: &[&str], fixture: &str) -> Value {
    launch_with_args(h, extra, fixture, &[])
}

/// `launch [extra] -- fixture [app_args]`: asserts success and the 800x600 window.
fn launch_with_args(h: &Harness, extra: &[&str], fixture: &str, app_args: &[&str]) -> Value {
    let mut args = vec!["--timeout", "30000", "launch"];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--", fixture]);
    args.extend_from_slice(app_args);
    let l = run(h, &args);
    assert!(l.ok(), "launch failed: {}", l.json);
    assert_eq!(l.json["window"]["width"], 800, "{}", l.json);
    assert_eq!(l.json["window"]["height"], 600, "{}", l.json);
    l.json
}

fn camera_of(state: &Value) -> (f64, f64, f64) {
    let c = &state["state"]["camera"];
    let f = |k: &str| {
        c[k].as_f64()
            .unwrap_or_else(|| panic!("state.camera.{k} is not a number: {state}"))
    };
    (f("yaw"), f("pitch"), f("distance"))
}

/// The colour of the selected cube in the fixture (`SELECTED_COLOR`), used nowhere else.
const SELECTED_RGB: [u8; 3] = [255, 0, 220];

/// The cubes of `inspect tree`, in tree order.
fn cubes(h: &Harness) -> Vec<Value> {
    let tree = ok_json(h, &["inspect", "tree", "--type", "graph_node"]);
    tree["nodes"].as_array().expect("nodes").clone()
}

/// The centre of the node's `screen_bounds`.
fn centre(node: &Value) -> (i64, i64) {
    let b = &node["screen_bounds"];
    let n = |k: &str| {
        b[k].as_i64()
            .unwrap_or_else(|| panic!("screen_bounds.{k} is missing: {node}"))
    };
    (n("x") + n("width") / 2, n("y") + n("height") / 2)
}

fn click(h: &Harness, x: i64, y: i64) {
    let r = run(h, &["click", &x.to_string(), &y.to_string()]);
    assert!(r.ok(), "click {x},{y} failed: {}", r.json);
}

/// How many pixels of `img` inside the node's `screen_bounds` have the colour `rgb`.
fn count_in_screen_bounds(img: &Pixels, node: &Value, rgb: [u8; 3]) -> usize {
    let b = &node["screen_bounds"];
    let n = |k: &str| b[k].as_i64().unwrap_or_else(|| panic!("no {k}: {node}"));
    let (x0, y0) = (n("x").max(0), n("y").max(0));
    let x1 = (n("x") + n("width")).min(i64::from(img.0));
    let y1 = (n("y") + n("height")).min(i64::from(img.1));
    let mut count = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y as usize * img.0 as usize + x as usize) * 4;
            if img.2[i..i + 3] == rgb {
                count += 1;
            }
        }
    }
    count
}

/// The adapter never connected: `wait adapter` times out and adapter.log has no connection.
fn assert_never_connects(h: &Harness) {
    let w = wait_adapter(h, 3000);
    assert!(!w.ok(), "an adapter connected: {}", w.json);
    assert_eq!(w.error_code(), "timeout", "{}", w.json);
    assert_eq!(w.code, 4, "{}", w.json);
    let a = adapter_status(h);
    assert_eq!(a["state"], "waiting", "{a}");
    if let Some(log) = adapter_log(h) {
        assert!(!log.contains("connection accepted"), "{log}");
    }
}

#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE and SCRYPORT_RAYLIB_NOADAPTER_FIXTURE (nix build .#raylib-odin / .#raylib-odin-noadapter)"]
fn raylib_adapter_connects_and_serves_inspect() {
    let fixture = fixture();
    let _ = noadapter_fixture(); // both builds are required
    let h = Harness::new("rayad");
    let launched = launch(&h, &[], &fixture);
    let window_id = launched["window"]["id"]
        .as_str()
        .expect("window id")
        .to_string();

    let w = wait_adapter(&h, 15000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);
    let status = adapter_status(&h);
    assert_eq!(status["state"], "connected", "{status}");
    assert_eq!(status["name"], "scryport-odin", "{status}");
    assert_eq!(status["app"]["name"], "scryport-raylib-odin", "{status}");
    assert_eq!(status["app"]["version"], "0.1.0", "{status}");
    assert_eq!(status["protocol"], 1, "{status}");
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

    // Runtime.getState: the camera and no selection.
    let state = ok_json(&h, &["inspect", "state"]);
    let (yaw, pitch, distance) = camera_of(&state);
    assert!((yaw - 0.7).abs() < 1e-3, "{state}");
    assert!((pitch - 0.5).abs() < 1e-3, "{state}");
    assert!((distance - 10.0).abs() < 1e-3, "{state}");
    assert_eq!(state["state"]["selected"], Value::Null, "{state}");
    assert!(state["frame"].as_u64().unwrap() >= 1, "{state}");

    // Scene.getTree: the five cubes, with window and screen bounds.
    let tree = ok_json(&h, &["inspect", "tree", "--type", "graph_node"]);
    let nodes = tree["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 5, "{tree}");
    assert_eq!(tree["truncated"], false, "{tree}");
    let ids: Vec<&str> = nodes.iter().filter_map(|n| n["id"].as_str()).collect();
    assert_eq!(
        ids,
        ["cube-0", "cube-1", "cube-2", "cube-3", "cube-4"],
        "{tree}"
    );
    let labels: Vec<&str> = nodes.iter().filter_map(|n| n["label"].as_str()).collect();
    assert_eq!(
        labels,
        ["alpha", "beta", "gamma", "delta", "epsilon"],
        "{tree}"
    );
    for cube in nodes {
        assert_eq!(cube["type"], "graph_node", "{tree}");
        assert_eq!(cube["parent"], Value::Null, "{tree}");
        assert_eq!(cube["visible"], true, "{tree}");
        assert_eq!(cube["props"]["selected"], false, "{tree}");
        assert_eq!(
            cube["props"]["position"].as_array().map(Vec::len),
            Some(3),
            "{tree}"
        );
        let b = &cube["bounds"];
        let (bx, by, bw, bh) = (
            b["x"].as_i64().expect("bounds.x"),
            b["y"].as_i64().expect("bounds.y"),
            b["width"].as_i64().expect("bounds.width"),
            b["height"].as_i64().expect("bounds.height"),
        );
        assert!(bw > 20 && bh > 20 && bw < 800 && bh < 600, "{tree}");
        assert!(
            bx >= 0 && by >= 0 && bx + bw <= 800 && by + bh <= 600,
            "{tree}"
        );
        let s = &cube["screen_bounds"];
        assert!(s.is_object(), "no screen_bounds: {tree}");
        assert_eq!(s["width"], b["width"], "{tree}");
        assert_eq!(s["height"], b["height"], "{tree}");
    }
    let position: Vec<f64> = nodes[0]["props"]["position"]
        .as_array()
        .expect("position")
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    assert!(
        position
            .iter()
            .zip([1.25, -0.6, 2.8])
            .all(|(got, want)| (got - want).abs() < 1e-4),
        "{tree}"
    );

    // Scene.getNode, and the unfiltered tree has the same nodes.
    let node = ok_json(&h, &["inspect", "node", "cube-0"]);
    assert_eq!(node["node"]["id"], "cube-0", "{node}");
    assert_eq!(node["node"]["label"], "alpha", "{node}");
    assert!(node["node"]["bounds"]["width"].as_i64().is_some(), "{node}");
    assert!(node["node"]["screen_bounds"].is_object(), "{node}");
    let all = ok_json(&h, &["inspect", "tree"]);
    assert_eq!(all["nodes"].as_array().unwrap().len(), 5, "{all}");
    let missing = run(&h, &["inspect", "node", "nope"]);
    assert_eq!(missing.error_code(), "node_not_found", "{}", missing.json);

    // Renderer.waitFrames, then Renderer.getMetrics (so that at least one frame interval exists).
    let before = state["frame"].as_u64().unwrap();
    let waited = ok_json(&h, &["wait", "frames", "--count", "5"]);
    assert!(waited["frame"].as_u64().unwrap() >= before + 5, "{waited}");
    let metrics = ok_json(&h, &["inspect", "metrics"]);
    assert!(metrics["fps"].as_f64().unwrap() > 0.0, "{metrics}");
    assert!(
        metrics["frame_time_ms"]["avg"].as_f64().unwrap() > 0.0,
        "{metrics}"
    );
    assert!(metrics["extra"].is_object(), "{metrics}");

    // The state follows the application: a drag turns the camera.
    let d = run(
        &h,
        &[
            "drag",
            "--window",
            &window_id,
            "400",
            "300",
            "600",
            "350",
            "--duration-ms",
            "500",
        ],
    );
    assert!(d.ok(), "drag failed: {}", d.json);
    ok_json(&h, &["wait", "frames"]);
    let after = ok_json(&h, &["inspect", "state"]);
    let (yaw2, pitch2, _) = camera_of(&after);
    assert!(
        (yaw2 - yaw).abs() > 0.1 || (pitch2 - pitch).abs() > 0.01,
        "the camera did not change after the drag: {state} -> {after}"
    );

    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
}

/// P2-A6 and P2-A4 on raylib: pick a cube by its label, click the centre of its `screen_bounds`
/// and read the selection back through the adapter; a click on empty space clears it.
#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE and SCRYPORT_RAYLIB_NOADAPTER_FIXTURE (nix build .#raylib-odin / .#raylib-odin-noadapter)"]
fn raylib_select_cube_by_label() {
    let fixture = fixture();
    let _ = noadapter_fixture();
    let h = Harness::new("raysel");
    launch(&h, &[], &fixture);
    let w = wait_adapter(&h, 15000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);

    for label in ["gamma", "delta"] {
        let found = ok_json(&h, &["inspect", "tree", "--label", label]);
        let nodes = found["nodes"].as_array().expect("nodes");
        assert_eq!(
            nodes.len(),
            1,
            "exactly one cube is labelled {label}: {found}"
        );
        let id = nodes[0]["id"].as_str().expect("id").to_string();
        assert_eq!(nodes[0]["props"]["selected"], false, "{found}");

        let (x, y) = centre(&nodes[0]);
        click(&h, x, y);
        ok_json(&h, &["wait", "frames"]);

        let node = ok_json(&h, &["inspect", "node", &id]);
        assert_eq!(node["node"]["props"]["selected"], true, "{label}: {node}");
        let state = ok_json(&h, &["inspect", "state"]);
        assert_eq!(state["state"]["selected"], id.as_str(), "{label}: {state}");
        let selected = cubes(&h)
            .iter()
            .filter(|n| n["props"]["selected"] == true)
            .count();
        assert_eq!(selected, 1, "{label}: only the clicked cube is selected");
        let logs = ok_json(&h, &["logs", "--stream", "stdout", "--tail", "100000"]);
        let out = logs["stdout"]["lines"].to_string();
        assert!(
            out.contains(&format!(r#"\"event\":\"select\",\"id\":\"{id}\""#)),
            "no select event for {id}: {out}"
        );
    }

    // Empty space: a window corner that no cube covers.
    let status = ok_json(&h, &["status"]);
    let (ox, oy) = (
        status["window"]["x"].as_i64().unwrap(),
        status["window"]["y"].as_i64().unwrap(),
    );
    let (ex, ey) = (ox + 20, oy + 580);
    for cube in cubes(&h) {
        let b = &cube["screen_bounds"];
        let (bx, by) = (b["x"].as_i64().unwrap(), b["y"].as_i64().unwrap());
        let inside = (bx..bx + b["width"].as_i64().unwrap()).contains(&ex)
            && (by..by + b["height"].as_i64().unwrap()).contains(&ey);
        assert!(!inside, "the empty-space point is inside {cube}");
    }
    click(&h, ex, ey);
    ok_json(&h, &["wait", "frames"]);
    let state = ok_json(&h, &["inspect", "state"]);
    assert_eq!(state["state"]["selected"], Value::Null, "{state}");
    assert!(
        cubes(&h).iter().all(|n| n["props"]["selected"] == false),
        "a cube is still selected"
    );

    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
}

/// P2-A5 on raylib: the camera never stops turning, so `wait stable` cannot be used; `wait frames`
/// alone makes the state and the screenshot show the click that came before it. No sleep anywhere.
#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE and SCRYPORT_RAYLIB_NOADAPTER_FIXTURE (nix build .#raylib-odin / .#raylib-odin-noadapter)"]
fn raylib_wait_frames_syncs_input_while_animating() {
    let fixture = fixture();
    let _ = noadapter_fixture();
    let h = Harness::new("rayan");
    launch_with_args(&h, &[], &fixture, &["--animate"]);
    let w = wait_adapter(&h, 15000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);

    // The camera really turns.
    let yaw_before = camera_of(&ok_json(&h, &["inspect", "state"])).0;
    ok_json(&h, &["wait", "frames", "--count", "30"]);
    let yaw_after = camera_of(&ok_json(&h, &["inspect", "state"])).0;
    assert!(yaw_after > yaw_before, "yaw {yaw_before} -> {yaw_after}");

    let ids: Vec<String> = cubes(&h)
        .iter()
        .map(|n| n["id"].as_str().expect("id").to_string())
        .collect();
    assert_eq!(ids.len(), 5, "{ids:?}");
    for round in 0..2 {
        for id in &ids {
            let node = ok_json(&h, &["inspect", "node", id]);
            assert!(node["node"]["screen_bounds"].is_object(), "{node}");
            let (x, y) = centre(&node["node"]);
            click(&h, x, y);
            ok_json(&h, &["wait", "frames"]);

            let state = ok_json(&h, &["inspect", "state"]);
            assert_eq!(
                state["state"]["selected"],
                id.as_str(),
                "round {round}, {id}: {state}"
            );
            let node = ok_json(&h, &["inspect", "node", id]);
            assert_eq!(node["node"]["props"]["selected"], true, "{id}: {node}");
            let shot = h.screenshot_pixels(&[]);
            let selected = count_in_screen_bounds(&shot, &node["node"], SELECTED_RGB);
            assert!(
                selected >= 200,
                "round {round}, {id}: only {selected} selection-colour pixels inside {}",
                node["node"]["screen_bounds"]
            );
        }
    }

    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
}

/// P2-A8 on raylib: calling `inspect tree` every second must not stretch a frame beyond the limit
/// of P2-S3 (50 ms; M0 measured an idle maximum of 19.7 ms and about 100 ms for a 10000-node stall).
#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE and SCRYPORT_RAYLIB_NOADAPTER_FIXTURE (nix build .#raylib-odin / .#raylib-odin-noadapter)"]
fn raylib_inspect_tree_every_second_keeps_frame_time() {
    const LIMIT_MS: f64 = 50.0;
    let fixture = fixture();
    let _ = noadapter_fixture();
    let h = Harness::new("raytim");
    launch(&h, &[], &fixture);
    let w = wait_adapter(&h, 15000);
    assert!(w.ok(), "the adapter did not connect: {}", w.json);
    // The frames of the start-up leave the 60-frame metrics window.
    ok_json(&h, &["wait", "frames", "--count", "120"]);

    let mut worst = 0.0f64;
    for _ in 0..10 {
        ok_json(&h, &["inspect", "tree"]);
        let metrics = ok_json(&h, &["inspect", "metrics"]);
        let max = metrics["frame_time_ms"]["max"]
            .as_f64()
            .unwrap_or_else(|| panic!("frame_time_ms.max is missing: {metrics}"));
        worst = worst.max(max);
        std::thread::sleep(Duration::from_secs(1));
    }
    assert!(
        worst <= LIMIT_MS,
        "frame_time_ms.max reached {worst} ms (limit {LIMIT_MS} ms) while inspect tree ran every second"
    );
    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
}

#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE and SCRYPORT_RAYLIB_NOADAPTER_FIXTURE (nix build .#raylib-odin / .#raylib-odin-noadapter)"]
fn raylib_empty_debug_socket_env_never_connects() {
    let fixture = fixture();
    let _ = noadapter_fixture();
    let h = Harness::new("rayem");
    launch(&h, &["--env", "SCRYPORT_DEBUG_SOCKET="], &fixture);
    assert_never_connects(&h);
    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
}

#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE and SCRYPORT_RAYLIB_NOADAPTER_FIXTURE (nix build .#raylib-odin / .#raylib-odin-noadapter)"]
fn adapter_disabled_build_has_no_socket_code() {
    let enabled = elf_of(&fixture());
    let disabled_fixture = noadapter_fixture();
    let disabled = elf_of(&disabled_fixture);
    assert_ne!(enabled, disabled);

    // The marker string and the socket imports are in the enabled build only.
    assert!(
        has_marker(&enabled),
        "{MARKER} is missing from the enabled build"
    );
    assert!(
        !has_marker(&disabled),
        "{MARKER} is present in the build with the adapter compiled out"
    );
    let on = socket_imports(&enabled);
    assert_eq!(
        on,
        SOCKET_SYMBOLS.iter().map(|s| s.to_string()).collect(),
        "the enabled build should import socket, connect, send and recv"
    );
    let off = socket_imports(&disabled);
    assert!(off.is_empty(), "the disabled build imports {off:?}");

    // Under scryport the disabled build runs normally and never connects.
    let h = Harness::new("raynoad");
    launch(&h, &[], &disabled_fixture);
    assert_never_connects(&h);
    let stop = run(&h, &["stop"]);
    assert!(stop.ok(), "{}", stop.json);
}
