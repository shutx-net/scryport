//! Window tracking, screenshot and `wait window` against the echo fixture (phase 5).
mod common;
use common::*;
use serde_json::Value;
use std::time::Duration;

fn windows(h: &Harness) -> Vec<Value> {
    let r = h.cmd(&["windows"]);
    assert!(r.ok(), "{}", r.json);
    r.json["windows"].as_array().unwrap().clone()
}

fn by_id<'a>(list: &'a [Value], id: &str) -> &'a Value {
    list.iter()
        .find(|w| w["id"] == id)
        .unwrap_or_else(|| panic!("window {id} not listed: {list:?}"))
}

fn is_hex_id(v: &Value) -> bool {
    v.as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .is_some_and(|h| u32::from_str_radix(h, 16).is_ok())
}

#[test]
fn launch_reports_main_window_and_windows_lists_it() {
    let h = Harness::new("win1");
    let r = h.launch_echo(&[]);
    let w = &r.json["window"];
    assert!(is_hex_id(&w["id"]), "{w}");
    assert_eq!(
        (&w["x"], &w["y"], &w["width"], &w["height"]),
        (&0.into(), &0.into(), &640.into(), &480.into())
    );
    let id = w["id"].as_str().unwrap();

    // The focus request follows the MapNotify the launch waited for.
    assert!(wait_until(Duration::from_secs(5), || {
        by_id(&windows(&h), id)["focused"] == true
    }));
    let list = windows(&h);
    assert_eq!(list.len(), 1);
    let w = &list[0];
    assert_eq!(w["title"], "scryport-echo");
    assert_eq!(w["class"], "ScryportEcho");
    assert_eq!(w["instance"], "scryport-echo");
    assert_eq!(
        (&w["x"], &w["y"], &w["width"], &w["height"]),
        (&0.into(), &0.into(), &640.into(), &480.into())
    );
    assert_eq!(w["visible"], true);
    assert_eq!(w["focused"], true);
    assert_eq!(w["main"], true);
    assert_eq!(w["override_redirect"], false);

    assert!(wait_until(Duration::from_secs(5), || {
        h.echo_events()
            .iter()
            .any(|e| e["event"] == "focus_in" && e["win"] == 0)
    }));
    let s = h.cmd(&["status"]);
    assert_eq!(s.json["window"]["id"], id);
}

#[test]
fn popup_is_listed_but_never_main() {
    let h = Harness::new("win2");
    let r = h.launch_echo(&["--popup"]);
    let main_id = r.json["window"]["id"].as_str().unwrap().to_string();
    assert_eq!(r.json["window"]["width"], 640);
    assert!(wait_until(Duration::from_secs(5), || windows(&h).len() == 2));
    let list = windows(&h);
    let popup = list
        .iter()
        .find(|w| w["override_redirect"] == true)
        .unwrap();
    assert_eq!(popup["main"], false);
    assert_eq!(popup["visible"], true);
    assert_eq!(
        (&popup["x"], &popup["y"], &popup["width"], &popup["height"]),
        (&50.into(), &50.into(), &100.into(), &50.into())
    );
    let main = by_id(&list, &main_id);
    assert_eq!(main["main"], true);
    assert_eq!(h.cmd(&["status"]).json["window"]["id"], main_id.as_str());
    // wait window without a title is the main window, never the popup.
    let w = h.cmd(&["wait", "window"]);
    assert!(w.ok(), "{}", w.json);
    assert_eq!(w.json["window"]["id"], main_id.as_str());
}

#[test]
fn second_window_is_found_by_title_and_main_stays() {
    let h = Harness::new("win3");
    let r = h.launch_echo(&["--second-window"]);
    let main_id = r.json["window"]["id"].as_str().unwrap().to_string();
    let w = h.cmd(&["wait", "window", "--title", "-2$"]);
    assert!(w.ok(), "{}", w.json);
    assert_eq!(w.json["window"]["x"], 650);
    assert_eq!(w.json["window"]["width"], 320);
    assert_ne!(w.json["window"]["id"], main_id.as_str());
    let list = windows(&h);
    assert_eq!(list.len(), 2);
    assert_eq!(by_id(&list, &main_id)["main"], true);
    assert_eq!(
        by_id(&list, w.json["window"]["id"].as_str().unwrap())["main"],
        false
    );
    // A title regex that matches the first window only.
    let first = h.cmd(&["wait", "window", "--title", "^scryport-echo$"]);
    assert_eq!(first.json["window"]["id"], main_id.as_str());
}

#[test]
fn launch_waits_for_a_delayed_window() {
    let h = Harness::new("win4");
    let r = h.launch_echo(&["--delay-ms", "1500"]);
    assert!(r.elapsed >= Duration::from_millis(1500), "{:?}", r.elapsed);
    assert!(is_hex_id(&r.json["window"]["id"]));
}

#[test]
fn exit_before_window_is_app_exited() {
    let h = Harness::new("win5");
    let echo = echo_bin();
    let r = h.cmd(&["launch", "--", path_str(&echo), "--exit-before-window", "9"]);
    assert!(!r.ok());
    assert_eq!(r.error_code(), "app_exited");
    assert_eq!(r.code, 5);
    assert_eq!(r.json["error"]["details"]["exit_code"], 9);
    assert!(
        r.json["error"]["details"]["stderr_tail"]
            .as_str()
            .unwrap()
            .contains("exiting before window"),
        "{}",
        r.json
    );
    assert!(!h.session_dir().exists());
}

#[test]
fn screenshot_default_path_pixels_and_cleanup() {
    let h = Harness::new("win6");
    h.launch_echo(&[]);
    let r = h.cmd(&["screenshot"]);
    assert!(r.ok(), "{}", r.json);
    let shots = h.session_dir().join("shots");
    assert_eq!(
        r.json["path"].as_str().unwrap(),
        path_str(&shots.join("0001.png"))
    );
    assert_eq!(
        (&r.json["width"], &r.json["height"]),
        (&1280.into(), &800.into())
    );
    assert_eq!(r.json["origin"], serde_json::json!({"x": 0, "y": 0}));
    assert!(r.json["window"].is_null());
    let img = h.screenshot_pixels(&[]);
    assert!(
        h.session_dir().join("shots/0002.png").exists(),
        "the counter advances"
    );
    assert_eq!((img.0, img.1), (1280, 800));
    assert_eq!(pixel(&img, 10, 10), 0x1E1E1E);
    assert_eq!(pixel(&img, 639, 479), 0x1E1E1E);
    // Xvfb's root window is black outside the application window.
    assert_eq!(pixel(&img, 700, 10), 0x000000);
    assert_eq!(pixel(&img, 10, 500), 0x000000);
    assert_eq!(pixel(&img, 1279, 799), 0x000000);
    let first = shots.join("0001.png");
    assert!(first.exists());
    assert!(h.cmd(&["stop"]).ok());
    assert!(!first.exists() && !h.session_dir().exists());
}

#[test]
fn screenshot_of_a_window_crops_and_keeps_the_file() {
    let h = Harness::new("win7");
    let r = h.launch_echo_with(
        &[],
        &[
            "--x", "100", "--y", "50", "--width", "300", "--height", "200",
        ],
    );
    let id = r.json["window"]["id"].as_str().unwrap().to_string();
    assert_eq!(r.json["window"]["x"], 100);
    let out = h.rt.path().join("w.png");
    let img = h.screenshot_pixels(&["--window", &id, "--output", path_str(&out)]);
    assert_eq!((img.0, img.1), (300, 200));
    assert_eq!(pixel(&img, 0, 0), 0x1E1E1E);
    assert_eq!(pixel(&img, 299, 199), 0x1E1E1E);
    let r = h.cmd(&["screenshot", "--window", &id, "--output", path_str(&out)]);
    assert_eq!(r.json["origin"], serde_json::json!({"x": 100, "y": 50}));
    assert_eq!(r.json["window"], id.as_str());
    assert_eq!(r.json["path"], path_str(&out));
    // The full-screen shot maps 1:1: the window starts at (100, 50).
    let full = h.screenshot_pixels(&[]);
    assert_eq!(pixel(&full, 99, 60), 0x000000);
    assert_eq!(pixel(&full, 100, 60), 0x1E1E1E);
    assert_eq!(pixel(&full, 150, 49), 0x000000);
    assert_eq!(pixel(&full, 150, 50), 0x1E1E1E);
    assert!(h.cmd(&["stop"]).ok());
    assert!(out.exists(), "--output files survive stop");
}

#[test]
fn window_screenshot_is_a_window_sized_crop_at_origin() {
    let h = Harness::new("win7b");
    let r = h.launch_echo(&[]);
    let id = r.json["window"]["id"].as_str().unwrap().to_string();
    let out = h.rt.path().join("w.png");
    let s = h.cmd(&["screenshot", "--window", &id, "--output", path_str(&out)]);
    assert!(s.ok(), "{}", s.json);
    assert_eq!(
        (&s.json["width"], &s.json["height"]),
        (&640.into(), &480.into())
    );
    assert_eq!(s.json["origin"], serde_json::json!({"x": 0, "y": 0}));
}

#[test]
fn screenshot_argument_errors() {
    let h = Harness::new("win7c");
    h.launch_echo(&[]);
    let r = h.cmd(&["screenshot", "--window", "0x1"]);
    assert_eq!(r.error_code(), "window_not_found");
    let missing = h.rt.path().join("nope/x.png");
    let r = h.cmd(&["screenshot", "--output", path_str(&missing)]);
    assert_eq!(r.error_code(), "usage");
    // A relative --output is resolved against the CLI's working directory.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_scryport"))
        .args(["--session", &h.session, "screenshot", "--output", "rel.png"])
        .env("XDG_RUNTIME_DIR", h.rt.path())
        .current_dir(h.rt.path())
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["path"], path_str(&h.rt.path().join("rel.png")));
    assert!(h.rt.path().join("rel.png").exists());
}

#[test]
fn launch_size_sets_the_screen_size() {
    let h = Harness::new("win8");
    h.launch_echo_with(&["--width", "1024", "--height", "768"], &[]);
    let img = h.screenshot_pixels(&[]);
    assert_eq!((img.0, img.1), (1024, 768));
    assert_eq!(pixel(&img, 10, 10), 0x1E1E1E);
}

#[test]
fn wait_window_times_out() {
    let h = Harness::new("win9");
    h.launch_echo(&[]);
    let r = h.cmd(&["--timeout", "500", "wait", "window", "--title", "nomatch"]);
    assert_eq!(r.error_code(), "timeout");
    assert_eq!(r.code, 4);
    assert!(r.elapsed >= Duration::from_millis(450), "{:?}", r.elapsed);
    assert!(r.elapsed < Duration::from_secs(2), "{:?}", r.elapsed);
    assert_eq!(r.json["error"]["details"]["timeout_ms"], 500);
}

#[test]
fn wait_window_reports_app_exit() {
    let h = Harness::new("win9b");
    h.launch_echo(&["--exit-after-ms", "700", "--exit-code", "3"]);
    let r = h.cmd(&["--timeout", "5000", "wait", "window", "--title", "nomatch"]);
    assert_eq!(r.error_code(), "app_exited", "{}", r.json);
    assert_eq!(r.code, 5);
    assert_eq!(r.json["error"]["details"]["exit_code"], 3);
}

#[test]
fn exited_state_rejects_screenshot_and_wait_but_lists_windows() {
    let h = Harness::new("win10");
    h.launch_echo(&["--exit-after-ms", "300", "--exit-code", "4"]);
    assert!(wait_until(Duration::from_secs(5), || {
        h.cmd(&["status"]).json["state"] == "exited"
    }));
    for args in [&["screenshot"][..], &["wait", "window"][..]] {
        let r = h.cmd(args);
        assert_eq!(r.error_code(), "app_not_running", "{args:?}: {}", r.json);
        assert_eq!(r.code, 5);
        assert_eq!(r.json["error"]["details"]["exit_code"], 4);
        assert!(
            r.json["error"]["details"]["stderr_tail"]
                .as_str()
                .unwrap()
                .contains("exiting with 4")
        );
    }
    let list = windows(&h);
    assert!(list.is_empty(), "{list:?}");
}

#[test]
fn echo_fixture_flags() {
    // Unknown flags exit 2 with a message, without needing a display.
    let out = std::process::Command::new(echo_bin())
        .arg("--bogus")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--bogus"));

    let h = Harness::new("win11");
    h.launch_echo(&["--print-env", "--title", "Hello", "--animate"]);
    let events = h.echo_events();
    assert_eq!(events[0]["event"], "env");
    assert!(
        events[0]["vars"]["DISPLAY"]
            .as_str()
            .unwrap()
            .starts_with(':')
    );
    assert!(wait_until(Duration::from_secs(5), || {
        h.echo_events()
            .iter()
            .any(|e| e["event"] == "ready" && e["win"] == 0)
    }));
    assert_eq!(windows(&h)[0]["title"], "Hello");
    // --animate alternates the background between two colors.
    let mut seen = std::collections::HashSet::new();
    for _ in 0..12 {
        seen.insert(pixel(&h.screenshot_pixels(&[]), 300, 300));
        std::thread::sleep(Duration::from_millis(37));
    }
    assert!(
        seen.contains(&0x101010) && seen.contains(&0xF0F0F0),
        "{seen:x?}"
    );
}
