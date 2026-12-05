//! `wait stable`, `wait exit` and `resize` against the echo fixture (phase 7).
mod common;
use common::*;
use serde_json::Value;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

fn ok(h: &Harness, args: &[&str]) -> Value {
    let r = h.cmd(args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    r.json
}

fn fails(h: &Harness, args: &[&str], code: &str) -> Run {
    let r = h.cmd(args);
    assert!(!r.ok(), "{args:?} unexpectedly succeeded: {}", r.json);
    assert_eq!(r.error_code(), code, "{}", r.json);
    r
}

#[test]
fn wait_stable_returns_for_a_static_screen() {
    let h = Harness::new("stab1");
    h.launch_echo(&[]);
    let j = ok(&h, &["wait", "stable"]);
    assert_eq!(j["session"], h.session.as_str());
    let elapsed = j["elapsed_ms"].as_u64().unwrap();
    assert!((300..3000).contains(&elapsed), "elapsed_ms {elapsed}");
    // The quiet period is honoured.
    let j = ok(&h, &["wait", "stable", "--quiet-ms", "600"]);
    assert!(j["elapsed_ms"].as_u64().unwrap() >= 600, "{j}");
    // A window works too.
    let id = h.cmd(&["status"]).json["window"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    ok(
        &h,
        &["wait", "stable", "--window", &id, "--quiet-ms", "100"],
    );
}

#[test]
fn wait_stable_times_out_on_an_animating_app() {
    let h = Harness::new("stab2");
    h.launch_echo(&["--animate"]);
    // The animation starts with the first Expose; before that the window is static.
    assert!(
        wait_until(WAIT, || h
            .echo_events()
            .iter()
            .any(|e| e["event"] == "ready")),
        "echo never drew its window"
    );
    let r = fails(&h, &["--timeout", "1000", "wait", "stable"], "timeout");
    assert_eq!(r.code, 4);
    assert!(r.elapsed < Duration::from_secs(2), "took {:?}", r.elapsed);
    assert!(r.elapsed >= Duration::from_millis(900), "{:?}", r.elapsed);
    let id = h.cmd(&["status"]).json["window"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = fails(
        &h,
        &["--timeout", "1000", "wait", "stable", "--window", &id],
        "timeout",
    );
    assert!(r.elapsed < Duration::from_secs(2), "took {:?}", r.elapsed);
}

#[test]
fn wait_stable_reports_unknown_window_and_exit() {
    let h = Harness::new("stab3");
    h.launch_echo(&[]);
    fails(
        &h,
        &["wait", "stable", "--window", "0xdeadbeef"],
        "window_not_found",
    );
    let h = Harness::new("stab4");
    h.launch_echo(&["--exit-after-ms", "400", "--exit-code", "7", "--animate"]);
    // Animation keeps the screen busy until the app exits during the wait.
    let r = fails(&h, &["wait", "stable", "--quiet-ms", "5000"], "app_exited");
    assert_eq!(r.code, 5);
    assert_eq!(r.json["error"]["details"]["exit_code"], 7);
}

#[test]
fn wait_exit_returns_the_exit_code() {
    let h = Harness::new("exit1");
    h.launch_echo(&["--exit-after-ms", "500", "--exit-code", "42"]);
    let j = ok(&h, &["wait", "exit"]);
    assert_eq!(j["session"], h.session.as_str());
    assert_eq!(j["exit_code"], 42);
    assert!(j["signal"].is_null());
    // Already exited: immediate, same answer.
    let r = h.cmd(&["wait", "exit"]);
    assert!(r.ok());
    assert_eq!(r.json["exit_code"], 42);
    assert!(r.elapsed < Duration::from_secs(1), "{:?}", r.elapsed);
}

#[test]
fn wait_exit_times_out_while_running() {
    let h = Harness::new("exit2");
    h.launch_echo(&[]);
    let r = fails(&h, &["--timeout", "500", "wait", "exit"], "timeout");
    assert_eq!(r.code, 4);
    assert!(r.elapsed < Duration::from_millis(1500), "{:?}", r.elapsed);
    assert_eq!(r.json["error"]["details"]["timeout_ms"], 500);
}

#[test]
fn wait_exit_reports_a_signal() {
    let h = Harness::new("exit3");
    let (_, _, app) = {
        h.launch_no_wait(&[], &["sleep", "60"]);
        h.pids()
    };
    kill9(app);
    let j = ok(&h, &["wait", "exit"]);
    assert!(j["exit_code"].is_null(), "{j}");
    assert_eq!(j["signal"], 9);
}

#[test]
fn resize_changes_the_main_window() {
    let h = Harness::new("rsz1");
    let launched = h.launch_echo(&[]);
    let id = launched.json["window"]["id"].as_str().unwrap().to_string();
    let r = ok(&h, &["resize", "400", "300"]);
    assert_eq!(r["window"]["id"], id.as_str());
    assert_eq!(r["window"]["width"], 400);
    assert_eq!(r["window"]["height"], 300);
    assert_eq!(r["window"]["x"], 0);
    assert_eq!(r["window"]["y"], 0);

    let w = h.cmd(&["windows"]).json["windows"][0].clone();
    assert_eq!((&w["width"], &w["height"]), (&400.into(), &300.into()));
    assert_eq!((&w["x"], &w["y"]), (&0.into(), &0.into()));
    assert!(wait_until(WAIT, || {
        h.echo_events().iter().any(|e| {
            e["event"] == "configure" && e["width"] == 400 && e["height"] == 300 && e["win"] == 0
        })
    }));
    let shot = h.screenshot_pixels(&["--window", &id]);
    assert_eq!((shot.0, shot.1), (400, 300));
    assert_eq!(h.cmd(&["status"]).json["window"]["width"], 400);

    // Resizing to the current size succeeds, and so does an explicit --window.
    ok(&h, &["resize", "400", "300"]);
    let r = ok(&h, &["resize", "500", "350", "--window", &id]);
    assert_eq!(r["window"]["width"], 500);
}

#[test]
fn resize_rejects_unknown_windows_and_bad_sizes() {
    let h = Harness::new("rsz2");
    h.launch_echo(&[]);
    let r = fails(
        &h,
        &["resize", "400", "300", "--window", "0xdeadbeef"],
        "window_not_found",
    );
    assert_eq!(r.code, 1);
    let r = fails(&h, &["resize", "0", "300"], "usage");
    assert_eq!(r.code, 2);
    let r = fails(&h, &["resize", "70000", "300"], "usage");
    assert_eq!(r.code, 2);
    // Without a main window there is nothing to resize.
    let h2 = Harness::new("rsz3");
    h2.launch_no_wait(&[], &["sleep", "60"]);
    fails(&h2, &["resize", "400", "300"], "window_not_found");
}
