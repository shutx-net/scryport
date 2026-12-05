//! A4: the Odin + raylib fixture under scryport (spec §12.2). Ignored by default; needs
//! `SCRYPORT_RAYLIB_FIXTURE` pointing at the fixture (`nix build .#raylib-odin`).
mod common;
use common::*;
use std::collections::HashSet;

fn fixture() -> String {
    let p = std::env::var("SCRYPORT_RAYLIB_FIXTURE").unwrap_or_else(|_| {
        panic!("SCRYPORT_RAYLIB_FIXTURE is not set; run `nix build .#raylib-odin` and point it at result/bin/scryport-raylib-odin")
    });
    assert!(
        std::path::Path::new(&p).is_file(),
        "SCRYPORT_RAYLIB_FIXTURE={p} does not exist; run `nix build .#raylib-odin`"
    );
    p
}

fn distinct_colors(img: &Pixels) -> usize {
    img.2
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]]))
        .collect::<HashSet<_>>()
        .len()
}

#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE (nix build .#raylib-odin)"]
fn raylib_window_renders_and_reacts_to_drag() {
    let fixture = fixture();
    let h = Harness::new("ray");
    let l = h.cmd(&["--timeout", "30000", "launch", "--", &fixture]);
    assert!(l.ok(), "launch failed: {}", l.json);
    assert_eq!(l.json["window"]["width"], 800, "{}", l.json);
    assert_eq!(l.json["window"]["height"], 600, "{}", l.json);
    let id = l.json["window"]["id"].as_str().unwrap().to_string();

    // The cube is continuously redrawn on llvmpipe; if no quiet period shows up, just wait.
    let w = h.cmd(&["--timeout", "10000", "wait", "stable"]);
    if !w.ok() {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }

    let first = h.screenshot_pixels(&["--window", &id]);
    assert_eq!((first.0, first.1), (800, 600));
    let colors = distinct_colors(&first);
    assert!(colors >= 3, "window screenshot has only {colors} colors");

    let d = h.cmd(&[
        "drag",
        "--window",
        &id,
        "400",
        "300",
        "600",
        "350",
        "--duration-ms",
        "500",
    ]);
    assert!(d.ok(), "drag failed: {}", d.json);
    std::thread::sleep(std::time::Duration::from_millis(500));

    let second = h.screenshot_pixels(&["--window", &id]);
    let differing = first
        .2
        .as_chunks::<4>()
        .0
        .iter()
        .zip(second.2.as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count();
    let total = (first.0 * first.1) as usize;
    assert!(
        differing * 100 >= total,
        "only {differing} of {total} pixels changed after the drag"
    );

    let logs = h.cmd(&["logs", "--stream", "stdout", "--tail", "100000"]);
    assert!(logs.ok(), "{}", logs.json);
    let out = logs.json["stdout"]["lines"].to_string();
    assert!(out.contains(r#"\"event\":\"mouse_down\""#), "{out}");
    assert!(out.contains(r#"\"event\":\"drag_end\""#), "{out}");

    let s = h.cmd(&["stop"]);
    assert!(s.ok(), "{}", s.json);
}
