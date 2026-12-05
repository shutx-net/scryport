//! Cleanup, orphans, crashes, parallel sessions and the JSON/exit-code/timeout contract of
//! every command (phase 7, acceptance criteria A5-A9).
mod common;
use common::*;
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(5);

fn ok(h: &Harness, args: &[&str]) -> Value {
    let r = h.cmd(args);
    assert!(r.ok(), "{args:?} failed: {}", r.json);
    r.json
}

fn x_socket(display: &str) -> PathBuf {
    PathBuf::from(format!(
        "/tmp/.X11-unix/X{}",
        display.trim_start_matches(':')
    ))
}

fn session_markers(h: &Harness) -> Vec<u32> {
    procs_matching(path_str(&h.session_dir()))
}

// ---------------------------------------------------------------------------------------------
// A5: stop removes everything
// ---------------------------------------------------------------------------------------------

fn stop_cleans_everything(tag: &str, echo_args: &[&str]) {
    let h = Harness::new(tag);
    h.launch_echo(echo_args);
    let status = ok(&h, &["status"]);
    let display = status["display"].as_str().unwrap().to_string();
    let (sup, xvfb, app) = h.pids();
    let sock = x_socket(&display);
    assert!(sock.exists(), "{} missing while running", sock.display());
    assert!(h.session_dir().join("ctl.sock").exists());

    let r = h.cmd(&["stop"]);
    assert!(r.ok(), "{}", r.json);
    assert!(
        r.elapsed < Duration::from_secs(6),
        "stop took {:?}",
        r.elapsed
    );
    for (name, pid) in [("supervisor", sup), ("xvfb", xvfb), ("app", app)] {
        assert!(
            wait_until(Duration::from_secs(1), || !pid_alive(pid)),
            "{name} {pid} still alive after stop"
        );
    }
    assert!(!h.session_dir().exists(), "session dir remains");
    assert!(!h.session_dir().join("ctl.sock").exists());
    assert!(
        wait_until(Duration::from_secs(1), || !sock.exists()),
        "{} remains",
        sock.display()
    );
    assert!(session_markers(&h).is_empty(), "{:?}", session_markers(&h));
    assert_eq!(h.cmd(&["status"]).error_code(), "session_not_found");
}

#[test]
fn stop_removes_processes_socket_and_directory() {
    stop_cleans_everything("a5a", &[]);
}

#[test]
fn stop_escalates_when_the_app_ignores_sigterm() {
    stop_cleans_everything("a5b", &["--ignore-sigterm"]);
}

// ---------------------------------------------------------------------------------------------
// A6: SIGKILL of the supervisor
// ---------------------------------------------------------------------------------------------

#[test]
fn supervisor_sigkill_leaves_no_orphans_and_the_next_call_cleans_up() {
    let h = Harness::new("a6");
    h.launch_echo(&[]);
    let (sup, xvfb, app) = h.pids();
    kill9(sup);
    assert!(
        wait_until(Duration::from_secs(2), || !pid_alive(app)
            && !pid_alive(xvfb)),
        "orphans: app alive={} xvfb alive={}",
        pid_alive(app),
        pid_alive(xvfb)
    );
    assert!(!pid_alive(sup));
    // Nothing removed the directory yet: only a CLI call does.
    assert!(h.session_dir().exists());
    let r = h.cmd(&["sessions"]);
    assert!(r.ok(), "{}", r.json);
    assert!(
        r.json["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["session"] != h.session.as_str()),
        "{}",
        r.json
    );
    assert!(!h.session_dir().exists(), "stale directory not swept");
    let r = h.cmd(&["status"]);
    assert_eq!(r.error_code(), "session_not_found");
    assert_eq!(r.code, 3);
}

// ---------------------------------------------------------------------------------------------
// A7: crashes
// ---------------------------------------------------------------------------------------------

#[test]
fn crash_is_reported_with_exit_code_and_stderr_tail() {
    let h = Harness::new("a7");
    h.launch_echo(&["--exit-after-ms", "300", "--exit-code", "42"]);
    assert!(
        wait_until(WAIT, || h.cmd(&["status"]).json["state"] == "exited"),
        "never exited"
    );
    let s = ok(&h, &["status"]);
    assert_eq!(s["state"], "exited");
    assert_eq!(s["app"]["exit_code"], 42);
    assert!(s["app"]["signal"].is_null());

    let cases: &[&[&str]] = &[
        &["screenshot"],
        &["move", "10", "10"],
        &["click", "10", "10"],
        &["drag", "10", "10", "20", "20"],
        &["scroll", "up"],
        &["key", "a"],
        &["type", "x"],
        &["wait", "window"],
        &["wait", "stable"],
        &["resize", "300", "200"],
    ];
    for args in cases {
        let r = h.cmd(args);
        assert_eq!(r.error_code(), "app_not_running", "{args:?}: {}", r.json);
        assert_eq!(r.code, 5, "{args:?}");
        let d = &r.json["error"]["details"];
        assert_eq!(d["exit_code"], 42, "{args:?}: {}", r.json);
        assert!(
            d["stderr_tail"]
                .as_str()
                .unwrap()
                .contains("exiting with 42"),
            "{args:?}: {}",
            r.json
        );
    }
    assert!(h.cmd(&["windows"]).ok());
    let logs = ok(&h, &["logs", "--stream", "stderr"]);
    assert!(
        logs["stderr"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l.as_str().unwrap().contains("exiting with 42"))
    );
    let w = ok(&h, &["wait", "exit"]);
    assert_eq!(w["exit_code"], 42);
    ok(&h, &["stop"]);
    assert!(!h.session_dir().exists());
}

#[test]
fn crash_during_launch_and_waits_is_app_exited() {
    let h = Harness::new("a7b");
    let echo = echo_bin();
    let r = h.cmd(&["launch", "--", path_str(&echo), "--exit-before-window", "9"]);
    assert_eq!(r.error_code(), "app_exited", "{}", r.json);
    assert_eq!(r.code, 5);
    assert_eq!(r.json["error"]["details"]["exit_code"], 9);
    assert!(
        r.json["error"]["details"]["stderr_tail"]
            .as_str()
            .unwrap()
            .contains("exiting before window")
    );
    assert!(!h.session_dir().exists());

    let h = Harness::new("a7c");
    h.launch_echo(&["--exit-after-ms", "400", "--exit-code", "3"]);
    let r = h.cmd(&["wait", "window", "--title", "zzz-nothing"]);
    assert_eq!(r.error_code(), "app_exited", "{}", r.json);
    assert_eq!(r.json["error"]["details"]["exit_code"], 3);
    assert!(r.elapsed < Duration::from_secs(5), "{:?}", r.elapsed);
}

// ---------------------------------------------------------------------------------------------
// A8: parallel sessions
// ---------------------------------------------------------------------------------------------

fn button_press_at(h: &Harness) -> Vec<(i64, i64)> {
    h.echo_events()
        .iter()
        .filter(|e| e["event"] == "button_press")
        .map(|e| (e["x"].as_i64().unwrap(), e["y"].as_i64().unwrap()))
        .collect()
}

#[test]
fn two_sessions_run_in_parallel_without_interfering() {
    let a = Harness::new("a8a");
    let b = a.sibling("a8b");
    std::thread::scope(|s| {
        let ta = s.spawn(|| a.launch_echo(&[]));
        let tb = s.spawn(|| b.launch_echo(&[]));
        ta.join().unwrap();
        tb.join().unwrap();
    });
    let da = ok(&a, &["status"])["display"].as_str().unwrap().to_string();
    let db = ok(&b, &["status"])["display"].as_str().unwrap().to_string();
    assert_ne!(da, db);
    let list = ok(&a, &["sessions"]);
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2, "{list}");

    std::thread::scope(|s| {
        let ta = s.spawn(|| ok(&a, &["click", "100", "100"]));
        let tb = s.spawn(|| ok(&b, &["click", "300", "300"]));
        ta.join().unwrap();
        tb.join().unwrap();
    });
    assert!(wait_until(WAIT, || {
        button_press_at(&a).len() == 1 && button_press_at(&b).len() == 1
    }));
    assert_eq!(button_press_at(&a), vec![(100, 100)]);
    assert_eq!(button_press_at(&b), vec![(300, 300)]);

    let marker = 0xFFEB3B;
    assert!(wait_until(WAIT, || {
        pixel(&a.screenshot_pixels(&[]), 100, 100) == marker
    }));
    assert!(wait_until(WAIT, || {
        pixel(&b.screenshot_pixels(&[]), 300, 300) == marker
    }));
    let (ia, ib) = (a.screenshot_pixels(&[]), b.screenshot_pixels(&[]));
    assert_ne!(pixel(&ia, 300, 300), marker, "A shows B's click");
    assert_ne!(pixel(&ib, 100, 100), marker, "B shows A's click");

    let (sup_a, xvfb_a, app_a) = a.pids();
    ok(&a, &["stop"]);
    assert!(!pid_alive(sup_a) && !pid_alive(xvfb_a) && !pid_alive(app_a));
    assert!(!a.session_dir().exists());
    // B is fully working.
    let s = ok(&b, &["status"]);
    assert_eq!(s["state"], "running");
    assert_eq!(s["display"], db.as_str());
    let shot = b.screenshot_pixels(&[]);
    assert_eq!((shot.0, shot.1), (1280, 800));
    ok(&b, &["click", "50", "50"]);
    ok(&b, &["stop"]);
}

// ---------------------------------------------------------------------------------------------
// A9: every command emits one JSON object and respects its timeout
// ---------------------------------------------------------------------------------------------

/// (args, expected error code on a running session or "" for ok, same for a missing session).
type Case = (&'static [&'static str], &'static str, &'static str);

const CASES: &[Case] = &[
    (&["version"], "", ""),
    (&["sessions"], "", ""),
    (&["status"], "", "session_not_found"),
    (&["logs"], "", "session_not_found"),
    (&["windows"], "", "session_not_found"),
    (&["screenshot"], "", "session_not_found"),
    (&["move", "10", "10"], "", "session_not_found"),
    (&["click", "10", "10"], "", "session_not_found"),
    (
        &["drag", "10", "10", "20", "20", "--duration-ms", "50"],
        "",
        "session_not_found",
    ),
    (&["scroll", "down"], "", "session_not_found"),
    (&["key", "a"], "", "session_not_found"),
    (&["type", "x"], "", "session_not_found"),
    (&["resize", "320", "240"], "", "session_not_found"),
    (&["wait", "window"], "", "session_not_found"),
    (
        &["wait", "stable", "--quiet-ms", "100"],
        "",
        "session_not_found",
    ),
    (&["wait", "exit"], "timeout", "session_not_found"),
    (
        &["launch", "--no-wait", "--", "sleep", "60"],
        "session_exists",
        "",
    ),
    (
        &["move", "99999", "10"],
        "out_of_bounds",
        "session_not_found",
    ),
    (&["key", "NoSuchKeysym"], "unknown_key", "session_not_found"),
    (
        &["type", "é"],
        "unsupported_character",
        "unsupported_character",
    ),
    (&["bogus"], "usage", "usage"),
    (&["click", "abc", "1"], "usage", "usage"),
    (&["--timeout", "x", "status"], "usage", "usage"),
    (&["resize", "0", "5"], "usage", "usage"),
    (&["wait", "window", "--title", "("], "usage", "usage"),
    (&["stop"], "", "session_not_found"),
];

fn run_case(h: &Harness, args: &[&str], expected_for: &str) {
    // Default timeout 3000 ms, except where the case sets its own flag.
    let mut full: Vec<&str> = Vec::new();
    if !args.contains(&"--timeout") {
        full.extend_from_slice(&["--timeout", "3000"]);
    }
    full.extend_from_slice(args);
    let r = h.cmd(&full);
    if expected_for.is_empty() {
        assert!(r.ok(), "{args:?} should succeed: {}", r.json);
        assert_eq!(r.code, 0);
    } else {
        assert!(!r.ok(), "{args:?} should fail: {}", r.json);
        assert_eq!(r.error_code(), expected_for, "{args:?}: {}", r.json);
        assert!(r.json["error"]["message"].is_string(), "{}", r.json);
    }
    let limit = Duration::from_millis(3000 + 1000);
    assert!(r.elapsed <= limit, "{args:?} took {:?}", r.elapsed);
}

#[test]
fn every_command_conforms_on_a_running_session() {
    let h = Harness::new("a9r");
    h.launch_echo(&[]);
    // `wait exit` runs while the app still lives; `stop` comes last.
    for (args, expected, _) in CASES {
        run_case(&h, args, expected);
    }
    assert!(!h.session_dir().exists(), "stop did not clean up");
}

#[test]
fn every_command_conforms_on_a_missing_session() {
    let h = Harness::new("a9m");
    // The launch case creates a session; keep it for last so the others see none.
    for (args, _, expected) in CASES.iter().filter(|c| c.0[0] != "launch") {
        run_case(&h, args, expected);
    }
    let (args, _, expected) = CASES.iter().find(|c| c.0[0] == "launch").unwrap();
    run_case(&h, args, expected);
    ok(&h, &["stop"]);
}

#[test]
fn launch_timeout_tears_down_and_returns_in_time() {
    let h = Harness::new("a9t");
    let echo = echo_bin();
    let marker = format!("a9t-marker-{}", h.session);
    let r = h.cmd(&[
        "--timeout",
        "1000",
        "launch",
        "--",
        path_str(&echo),
        "--delay-ms",
        "5000",
        "--title",
        &marker,
    ]);
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert_eq!(r.code, 4);
    assert!(r.elapsed < Duration::from_millis(2500), "{:?}", r.elapsed);
    assert!(!h.session_dir().exists());
    assert!(
        wait_until(Duration::from_secs(2), || {
            procs_matching(&marker).is_empty() && session_markers(&h).is_empty()
        }),
        "leftovers: {:?} {:?}",
        procs_matching(&marker),
        session_markers(&h)
    );
}

#[test]
fn wait_window_timeout_is_prompt() {
    let h = Harness::new("a9w");
    h.launch_echo(&[]);
    let start = Instant::now();
    let r = h.cmd(&["--timeout", "500", "wait", "window", "--title", "zzz"]);
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert_eq!(r.code, 4);
    assert!(r.elapsed < Duration::from_millis(1500), "{:?}", r.elapsed);
    assert!(start.elapsed() < Duration::from_millis(1500));
}
