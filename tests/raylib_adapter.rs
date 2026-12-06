//! The Odin adapter embedded in the raylib fixture (phase2 §8, §9.2): inspect access (P2-A6) and
//! the compile-time switch (P2-A7). Ignored by default; needs `SCRYPORT_RAYLIB_FIXTURE` and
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
    let mut args = vec!["--timeout", "30000", "launch"];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--", fixture]);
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

    // Scene.getTree: the cube, with window and screen bounds.
    let tree = ok_json(&h, &["inspect", "tree", "--type", "graph_node"]);
    let nodes = tree["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 1, "{tree}");
    assert_eq!(tree["truncated"], false, "{tree}");
    let cube = &nodes[0];
    assert_eq!(cube["id"], "cube-0", "{tree}");
    assert_eq!(cube["type"], "graph_node", "{tree}");
    assert_eq!(cube["parent"], Value::Null, "{tree}");
    assert_eq!(cube["label"], "cube", "{tree}");
    assert_eq!(cube["visible"], true, "{tree}");
    assert_eq!(
        cube["props"]["position"],
        serde_json::json!([0.0, 0.0, 0.0]),
        "{tree}"
    );
    assert_eq!(cube["props"]["selected"], false, "{tree}");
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

    // Scene.getNode, and the unfiltered tree has the same node.
    let node = ok_json(&h, &["inspect", "node", "cube-0"]);
    assert_eq!(node["node"]["id"], "cube-0", "{node}");
    assert!(node["node"]["bounds"]["width"].as_i64().is_some(), "{node}");
    assert!(node["node"]["screen_bounds"].is_object(), "{node}");
    let all = ok_json(&h, &["inspect", "tree"]);
    assert_eq!(all["nodes"].as_array().unwrap().len(), 1, "{all}");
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
