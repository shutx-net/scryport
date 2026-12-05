//! Input commands against the echo fixture (phase 6): XTEST events as the application sees
//! them, coordinates, focus and the error cases.
mod common;
use common::*;
use serde_json::Value;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

fn named(h: &Harness, name: &str) -> Vec<Value> {
    h.echo_events()
        .into_iter()
        .filter(|e| e["event"] == name)
        .collect()
}

/// Wait until at least `n` events called `name` were logged, then return all of them.
fn wait_events(h: &Harness, name: &str, n: usize) -> Vec<Value> {
    assert!(
        wait_until(WAIT, || named(h, name).len() >= n),
        "expected {n} '{name}' events, got {:?}",
        h.echo_events()
    );
    named(h, name)
}

fn int(e: &Value, k: &str) -> i64 {
    e[k].as_i64().unwrap_or_else(|| panic!("{k} in {e}"))
}

/// Launch the echo fixture and wait until its main window holds the keyboard focus.
fn launch(h: &Harness, args: &[&str]) {
    h.launch_echo(args);
    assert!(
        wait_until(WAIT, || {
            h.cmd(&["windows"]).json["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["focused"] == true)
        }),
        "no window got the focus"
    );
}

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

fn input_event_count(h: &Harness) -> usize {
    h.echo_events()
        .iter()
        .filter(|e| {
            let n = e["event"].as_str().unwrap_or("");
            n.starts_with("key_") || n.starts_with("button_") || n == "motion"
        })
        .count()
}

#[test]
fn click_presses_and_releases_with_hold() {
    let h = Harness::new("in1");
    launch(&h, &[]);
    let r = ok(&h, &["click", "100", "50"]);
    assert_eq!(r["position"], serde_json::json!({"x": 100, "y": 50}));
    assert_eq!((&r["button"], &r["count"]), (&"left".into(), &1.into()));
    let press = &wait_events(&h, "button_press", 1)[0];
    let release = &wait_events(&h, "button_release", 1)[0];
    for e in [press, release] {
        assert_eq!(
            (int(e, "button"), int(e, "x"), int(e, "y"), int(e, "win")),
            (1, 100, 50, 0)
        );
    }
    let held = int(release, "time") - int(press, "time");
    assert!(held >= 40, "held only {held} ms");
}

#[test]
fn buttons_and_count() {
    let h = Harness::new("in2");
    launch(&h, &[]);
    let r = ok(
        &h,
        &["click", "60", "60", "--button", "right", "--count", "2"],
    );
    assert_eq!((&r["button"], &r["count"]), (&"right".into(), &2.into()));
    let presses = wait_events(&h, "button_press", 2);
    let releases = wait_events(&h, "button_release", 2);
    assert_eq!(presses.len(), 2);
    assert_eq!(releases.len(), 2);
    assert!(
        presses
            .iter()
            .chain(&releases)
            .all(|e| int(e, "button") == 3)
    );
    // press, release, press, release in order, 50 ms apart
    let (p0, r0, p1) = (
        int(&presses[0], "time"),
        int(&releases[0], "time"),
        int(&presses[1], "time"),
    );
    assert!(p0 < r0 && r0 < p1);
    assert!(p1 - r0 >= 40, "gap between clicks {} ms", p1 - r0);

    ok(&h, &["click", "70", "70", "--button", "middle"]);
    let presses = wait_events(&h, "button_press", 3);
    assert_eq!(int(&presses[2], "button"), 2);
}

#[test]
fn hold_ms_is_honoured() {
    let h = Harness::new("in3");
    launch(&h, &[]);
    ok(&h, &["click", "120", "60", "--hold-ms", "300"]);
    let press = &wait_events(&h, "button_press", 1)[0];
    let release = &wait_events(&h, "button_release", 1)[0];
    let held = int(release, "time") - int(press, "time");
    assert!(held >= 250, "held only {held} ms");
}

#[test]
fn move_reaches_the_app() {
    let h = Harness::new("in4");
    launch(&h, &[]);
    let r = ok(&h, &["move", "200", "100"]);
    assert_eq!(r["position"], serde_json::json!({"x": 200, "y": 100}));
    let m = wait_events(&h, "motion", 1);
    assert!(m.iter().any(|e| int(e, "x") == 200 && int(e, "y") == 100));
}

#[test]
fn drag_interpolates_motion() {
    let h = Harness::new("in5");
    launch(&h, &[]);
    let r = ok(&h, &["drag", "100", "100", "300", "200"]);
    assert_eq!(r["from"], serde_json::json!({"x": 100, "y": 100}));
    assert_eq!(r["to"], serde_json::json!({"x": 300, "y": 200}));
    assert_eq!(r["duration_ms"], 300);
    let press = &wait_events(&h, "button_press", 1)[0];
    assert_eq!((int(press, "x"), int(press, "y")), (100, 100));
    let release = &wait_events(&h, "button_release", 1)[0];
    assert_eq!((int(release, "x"), int(release, "y")), (300, 200));
    assert!(wait_until(WAIT, || {
        named(&h, "motion")
            .iter()
            .any(|e| int(e, "x") == 300 && int(e, "y") == 200)
    }));
    let drag: Vec<Value> = named(&h, "motion")
        .into_iter()
        .filter(|e| int(e, "state") & 0x100 != 0)
        .collect();
    assert!(drag.len() >= 5, "only {} drag motions", drag.len());
    let xs: Vec<i64> = drag.iter().map(|e| int(e, "x")).collect();
    assert!(
        xs.windows(2).all(|w| w[0] < w[1]),
        "not progressing: {xs:?}"
    );
    let last = drag.last().unwrap();
    assert_eq!((int(last, "x"), int(last, "y")), (300, 200));
    let span = int(release, "time") - int(press, "time");
    assert!(span >= 250, "drag took only {span} ms");
}

#[test]
fn scroll_presses_wheel_buttons() {
    let h = Harness::new("in6");
    launch(&h, &[]);
    let r = ok(&h, &["scroll", "down", "--count", "3", "--at", "50,50"]);
    assert_eq!(r["position"], serde_json::json!({"x": 50, "y": 50}));
    assert_eq!((&r["direction"], &r["count"]), (&"down".into(), &3.into()));
    let presses = wait_events(&h, "button_press", 3);
    let releases = wait_events(&h, "button_release", 3);
    assert_eq!((presses.len(), releases.len()), (3, 3));
    assert!(
        presses
            .iter()
            .chain(&releases)
            .all(|e| int(e, "button") == 5)
    );
    assert!(
        presses
            .iter()
            .all(|e| (int(e, "x"), int(e, "y")) == (50, 50))
    );

    let mut total = 3;
    for (dir, btn) in [("up", 4), ("left", 6), ("right", 7)] {
        let r = ok(&h, &["scroll", dir]);
        assert_eq!(r["position"], Value::Null);
        total += 1;
        let presses = wait_events(&h, "button_press", total);
        assert_eq!(int(&presses[total - 1], "button"), btn, "{dir}");
        let releases = wait_events(&h, "button_release", total);
        assert_eq!(int(&releases[total - 1], "button"), btn, "{dir}");
    }
}

fn key_presses(h: &Harness) -> Vec<Value> {
    named(h, "key_press")
}

#[test]
fn keys_and_modifiers() {
    let h = Harness::new("in7");
    launch(&h, &[]);
    let r = ok(&h, &["key", "ctrl+s"]);
    assert_eq!(r["key"], "ctrl+s");
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["keysym"] == "0x73")
    }));
    let s = key_presses(&h)
        .into_iter()
        .find(|e| e["keysym"] == "0x73")
        .unwrap();
    assert_eq!(int(&s, "state") & 4, 4, "ControlMask missing: {s}");
    assert_eq!(s["char"], "s");
    // Control was pressed before and released after the key
    assert!(wait_until(WAIT, || named(&h, "key_release").len() >= 2));

    ok(&h, &["key", "Return"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["keysym"] == "0xff0d")
    }));
    ok(&h, &["key", "esc"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["keysym"] == "0xff1b")
    }));
    ok(&h, &["key", "Tab"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["keysym"] == "0xff09")
    }));
    let tab = key_presses(&h)
        .iter()
        .find(|e| e["keysym"] == "0xff09")
        .unwrap()["keycode"]
        .clone();
    ok(&h, &["key", "shift+Tab"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h)
            .iter()
            .any(|e| e["keycode"] == tab && int(e, "state") & 1 == 1)
    }));
    // A shifted keysym adds Shift by itself
    ok(&h, &["key", "A"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h)
            .iter()
            .any(|e| e["char"] == "A" && int(e, "state") & 1 == 1)
    }));
}

#[test]
fn key_hold_ms_holds_the_key() {
    let h = Harness::new("in7b");
    launch(&h, &[]);
    ok(&h, &["key", "w", "--hold-ms", "400"]);
    let press = &wait_events(&h, "key_press", 1)[0];
    let release = &wait_events(&h, "key_release", 1)[0];
    let held = int(release, "time") - int(press, "time");
    assert!(held >= 350, "held only {held} ms");
}

#[test]
fn type_ascii_text() {
    let h = Harness::new("in8");
    launch(&h, &[]);
    let text = "Hello, World! ~{}";
    let r = ok(&h, &["type", text]);
    assert_eq!(r["typed"], text.chars().count());
    let typed = || -> String {
        key_presses(&h)
            .iter()
            .filter_map(|e| e["char"].as_str())
            .collect()
    };
    assert!(
        wait_until(WAIT, || typed().len() >= text.len()),
        "typed so far: {:?}",
        typed()
    );
    assert_eq!(typed(), text);
    // every printable ASCII character comes out as itself
    let all: String = (' '..='~').collect();
    ok(&h, &["--timeout", "10000", "type", &all]);
    let expected = format!("{text}{all}");
    assert!(wait_until(WAIT, || typed().len() >= expected.len()));
    assert_eq!(typed(), expected);
    // empty text is fine
    let r = ok(&h, &["type", ""]);
    assert_eq!(r["typed"], 0);
}

#[test]
fn click_lands_on_the_exact_pixel_and_key_changes_the_screen() {
    let h = Harness::new("in9");
    launch(&h, &[]);
    ok(&h, &["click", "123", "77"]);
    assert!(wait_until(WAIT, || {
        let img = h.screenshot_pixels(&[]);
        pixel(&img, 123, 77) == 0xFFEB3B
    }));
    let img = h.screenshot_pixels(&[]);
    assert_eq!(pixel(&img, 123, 77), 0xFFEB3B);
    assert_eq!(pixel(&img, 123 + 10, 77), 0x1E1E1E);
    // marker is 9x9 around the click point
    assert_eq!(pixel(&img, 119, 73), 0xFFEB3B);
    assert_eq!(pixel(&img, 127, 81), 0xFFEB3B);
    assert_eq!(pixel(&img, 128, 77), 0x1E1E1E);
    ok(&h, &["key", "a"]);
    assert!(wait_until(WAIT, || {
        pixel(&h.screenshot_pixels(&[]), 300, 300) == 0x2E7D32
    }));
}

#[test]
fn window_relative_coordinates() {
    let h = Harness::new("in10");
    let r = h.launch_echo(&["--x", "200", "--y", "100"]);
    let id = r.json["window"]["id"].as_str().unwrap().to_string();
    let r = ok(&h, &["click", "10", "10", "--window", &id]);
    assert_eq!(r["position"], serde_json::json!({"x": 210, "y": 110}));
    let press = &wait_events(&h, "button_press", 1)[0];
    assert_eq!(
        (
            int(press, "x"),
            int(press, "y"),
            int(press, "root_x"),
            int(press, "root_y")
        ),
        (10, 10, 210, 110)
    );
    let r = ok(&h, &["move", "20", "30", "--window", &id]);
    assert_eq!(r["position"], serde_json::json!({"x": 220, "y": 130}));
    let r = ok(
        &h,
        &[
            "drag",
            "1",
            "1",
            "5",
            "5",
            "--window",
            &id,
            "--duration-ms",
            "50",
        ],
    );
    assert_eq!(r["from"], serde_json::json!({"x": 201, "y": 101}));
    let r = ok(&h, &["scroll", "up", "--at", "3,4", "--window", &id]);
    assert_eq!(r["position"], serde_json::json!({"x": 203, "y": 104}));

    // window-relative points are bounds-checked after conversion
    let e = fails(
        &h,
        &["click", "5000", "10", "--window", &id],
        "out_of_bounds",
    );
    assert_eq!(e.json["error"]["details"]["x"], 5200);
    fails(
        &h,
        &["click", "-201", "10", "--window", &id],
        "out_of_bounds",
    );
    fails(
        &h,
        &["click", "1", "1", "--window", "0x7fffffff"],
        "window_not_found",
    );
    fails(&h, &["scroll", "up", "--window", &id], "usage");
}

#[test]
fn out_of_bounds_sends_nothing() {
    let h = Harness::new("in11");
    launch(&h, &[]);
    let before = input_event_count(&h);
    let e = fails(&h, &["click", "5000", "10"], "out_of_bounds");
    assert_eq!(e.code, 2);
    let d = &e.json["error"]["details"];
    assert_eq!((&d["x"], &d["y"]), (&5000.into(), &10.into()));
    assert_eq!(
        (&d["screen"]["width"], &d["screen"]["height"]),
        (&1280.into(), &800.into())
    );
    fails(&h, &["click", "-1", "10"], "out_of_bounds");
    fails(&h, &["click", "10", "800"], "out_of_bounds");
    fails(&h, &["click", "1280", "10"], "out_of_bounds");
    fails(&h, &["move", "10", "5000"], "out_of_bounds");
    fails(&h, &["drag", "10", "10", "5000", "20"], "out_of_bounds");
    fails(&h, &["drag", "-5", "10", "50", "20"], "out_of_bounds");
    fails(&h, &["scroll", "down", "--at", "9999,1"], "out_of_bounds");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(input_event_count(&h), before);
    // the corners are inside
    ok(&h, &["click", "1279", "799"]);
    ok(&h, &["click", "0", "0"]);
}

#[test]
fn unknown_keys_are_rejected() {
    let h = Harness::new("in12");
    launch(&h, &[]);
    let before = input_event_count(&h);
    let e = fails(&h, &["key", "ctrl+nosuchkey"], "unknown_key");
    assert_eq!(e.code, 2);
    assert_eq!(e.json["error"]["details"]["name"], "nosuchkey");
    let e = fails(&h, &["key", "hyper+a"], "unknown_key");
    assert_eq!(e.json["error"]["details"]["name"], "hyper");
    fails(&h, &["key", "ctrl+"], "unknown_key");
    fails(&h, &["key", "f1"], "unknown_key"); // names are case-sensitive
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(input_event_count(&h), before, "nothing may be pressed");
    ok(&h, &["key", "F1"]);
}

#[test]
fn unsupported_characters_type_nothing() {
    let h = Harness::new("in13");
    launch(&h, &[]);
    let before = input_event_count(&h);
    let e = fails(&h, &["type", "h\u{e9}llo"], "unsupported_character");
    assert_eq!(e.code, 2);
    assert_eq!(e.json["error"]["details"]["index"], 1);
    assert_eq!(e.json["error"]["details"]["codepoint"], 0xe9);
    assert!(
        e.json["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("scryport key Return")
    );
    fails(&h, &["type", "a\nb"], "unsupported_character");
    fails(&h, &["type", "tab\there"], "unsupported_character");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(input_event_count(&h), before);
}

#[test]
fn click_focuses_the_window_under_the_pointer() {
    let h = Harness::new("in14");
    launch(&h, &["--second-window"]);
    assert!(wait_until(WAIT, || {
        h.cmd(&["windows"]).json["windows"]
            .as_array()
            .unwrap()
            .len()
            == 2
    }));
    // The second window sits right of the first one (x = 650..970).
    ok(&h, &["click", "700", "50"]);
    ok(&h, &["key", "b"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["char"] == "b")
    }));
    let b = key_presses(&h)
        .into_iter()
        .find(|e| e["char"] == "b")
        .unwrap();
    assert_eq!(int(&b, "win"), 1, "{b}");
    let focused = h.cmd(&["windows"]).json["windows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["focused"] == true)
        .count();
    assert_eq!(focused, 1);

    ok(&h, &["click", "100", "100"]);
    ok(&h, &["key", "c"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["char"] == "c")
    }));
    let c = key_presses(&h)
        .into_iter()
        .find(|e| e["char"] == "c")
        .unwrap();
    assert_eq!(int(&c, "win"), 0, "{c}");
    // a click into empty screen leaves the focus where it was
    ok(&h, &["click", "1200", "700"]);
    ok(&h, &["key", "d"]);
    assert!(wait_until(WAIT, || {
        key_presses(&h).iter().any(|e| e["char"] == "d")
    }));
    let d = key_presses(&h)
        .into_iter()
        .find(|e| e["char"] == "d")
        .unwrap();
    assert_eq!(int(&d, "win"), 0, "{d}");
}

#[test]
fn input_after_app_exit_is_app_not_running() {
    let h = Harness::new("in15");
    h.launch_echo(&["--exit-after-ms", "300"]);
    assert!(wait_until(WAIT, || {
        h.cmd(&["status"]).json["state"] == "exited"
    }));
    for args in [
        &["click", "10", "10"][..],
        &["move", "10", "10"],
        &["drag", "1", "1", "5", "5"],
        &["scroll", "up"],
        &["key", "a"],
        &["type", "abc"],
    ] {
        let e = fails(&h, args, "app_not_running");
        assert_eq!(e.code, 5, "{args:?}");
    }
}

#[test]
fn timeout_releases_everything() {
    let h = Harness::new("in16");
    launch(&h, &[]);
    // The hold cannot fit into the timeout: the key goes up again and nothing stays pressed.
    let r = fails(
        &h,
        &["--timeout", "500", "key", "ctrl+x", "--hold-ms", "5000"],
        "timeout",
    );
    assert_eq!(r.code, 4);
    assert!(r.elapsed < Duration::from_secs(3), "{:?}", r.elapsed);
    assert!(wait_until(WAIT, || {
        let ev = h.echo_events();
        let n = |name: &str| ev.iter().filter(|e| e["event"] == name).count();
        n("key_press") == n("key_release")
    }));
    // and a long `type` that exceeds the timeout ends the same way
    let r = fails(
        &h,
        &["--timeout", "300", "type", &"x".repeat(100)],
        "timeout",
    );
    assert_eq!(r.code, 4);
    std::thread::sleep(Duration::from_millis(300));
    let ev = h.echo_events();
    let n = |name: &str| ev.iter().filter(|e| e["event"] == name).count();
    assert_eq!(n("key_press"), n("key_release"));
    assert!(n("key_press") > 2);
    // the session still works
    ok(&h, &["key", "a"]);
}
