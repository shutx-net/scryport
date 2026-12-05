//! Lifecycle integration tests with non-GUI applications (phase 4).
mod common;
use common::*;
use serde_json::Value;
use std::time::Duration;

fn sh() -> String {
    path_str(&find_on_path("sh")).to_string()
}

fn lines(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

/// Poll `logs` until `needle` appears in `stream` ("stdout" or "stderr").
fn wait_log(h: &Harness, stream: &str, needle: &str) -> bool {
    wait_until(Duration::from_secs(5), || {
        let r = h.cmd(&["logs", "--stream", stream, "--tail", "1000"]);
        r.ok()
            && lines(&r.json[stream]["lines"])
                .iter()
                .any(|l| l.contains(needle))
    })
}

#[test]
fn launch_status_logs_stop() {
    let h = Harness::new("life");
    let sh = sh();
    let r = h.launch_no_wait(&[], &[&sh, "-c", "echo out; echo err >&2; sleep 60"]);
    assert_eq!(r.code, 0);
    assert_eq!(r.json["session"], h.session.as_str());
    let display = r.json["display"].as_str().unwrap();
    assert!(display.starts_with(':') && display[1..].parse::<u32>().is_ok());
    assert!(r.json["window"].is_null());
    assert_eq!(
        r.json["session_dir"].as_str().unwrap(),
        path_str(&h.session_dir())
    );
    let app_pid = r.json["pid"].as_u64().unwrap() as u32;

    let s = h.cmd(&["status"]);
    assert!(s.ok(), "{}", s.json);
    assert_eq!(s.json["state"], "running");
    assert_eq!(s.json["display"], display);
    assert_eq!(s.json["width"], 1280);
    assert_eq!(s.json["height"], 800);
    assert_eq!(s.json["app"]["pid"], app_pid);
    assert_eq!(s.json["app"]["command"][0], sh.as_str());
    assert!(s.json["window"].is_null());
    assert_eq!(s.json["idle_timeout_s"], 1800);
    assert_eq!(s.json["logs"]["stdout_truncated"], false);
    let sup = s.json["supervisor_pid"].as_u64().unwrap() as u32;
    let xvfb = s.json["xvfb_pid"].as_u64().unwrap() as u32;
    assert!(pid_alive(sup) && pid_alive(xvfb) && pid_alive(app_pid));

    assert!(wait_log(&h, "stdout", "out"));
    assert!(wait_log(&h, "stderr", "err"));
    let all = h.cmd(&["logs"]);
    assert!(all.json["stdout"].is_object() && all.json["stderr"].is_object());
    let one = h.cmd(&["logs", "--stream", "stderr", "--tail", "1"]);
    assert!(one.json["stdout"].is_null());
    assert_eq!(lines(&one.json["stderr"]["lines"]), ["err"]);
    assert_eq!(one.json["stderr"]["truncated"], false);

    let st = h.cmd(&["stop"]);
    assert!(st.ok(), "{}", st.json);
    assert_eq!(st.json["stopped"], true);
    // stop returns only after everything is gone (A5, non-GUI)
    assert!(!pid_alive(sup) && !pid_alive(xvfb) && !pid_alive(app_pid));
    assert!(!h.session_dir().exists());
    let after = h.cmd(&["status"]);
    assert_eq!(after.error_code(), "session_not_found");
    assert_eq!(after.code, 3);
}

#[test]
fn session_exists_and_replace() {
    let h = Harness::new("repl");
    let first = h.launch_no_wait(&[], &["sleep", "60"]);
    let pid1 = first.json["pid"].as_u64().unwrap();
    let (sup1, xvfb1, _) = h.pids();

    let dup = h.cmd(&["launch", "--no-wait", "--", "sleep", "60"]);
    assert_eq!(dup.error_code(), "session_exists");
    assert_eq!(dup.code, 3);
    assert!(
        dup.json["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--replace")
    );
    // the existing session is untouched
    assert!(h.cmd(&["status"]).ok());

    let second = h.cmd(&["launch", "--no-wait", "--replace", "--", "sleep", "61"]);
    assert!(second.ok(), "{}", second.json);
    assert_ne!(second.json["pid"].as_u64().unwrap(), pid1);
    assert!(!pid_alive(pid1 as u32) && !pid_alive(sup1) && !pid_alive(xvfb1));
    assert_eq!(h.cmd(&["status"]).json["app"]["command"][1], "61");
}

#[test]
fn app_exit_keeps_session_in_exited_state() {
    let h = Harness::new("exit");
    let sh = sh();
    h.launch_no_wait(&[], &[&sh, "-c", "echo bye; sleep 0.3; exit 7"]);
    let mut last = Value::Null;
    assert!(
        wait_until(Duration::from_secs(3), || {
            let s = h.cmd(&["status"]);
            last = s.json.clone();
            s.ok() && s.json["state"] == "exited"
        }),
        "status: {last}"
    );
    assert_eq!(last["app"]["exit_code"], 7);
    assert!(last["app"]["signal"].is_null());
    let l = h.cmd(&["logs", "--stream", "stdout"]);
    assert!(l.ok());
    assert_eq!(lines(&l.json["stdout"]["lines"]), ["bye"]);
    let sessions = h.cmd(&["sessions"]);
    assert_eq!(sessions.json["sessions"][0]["state"], "exited");
    assert!(h.cmd(&["stop"]).ok());
    assert!(!h.session_dir().exists());
}

#[test]
fn app_killed_by_signal_is_reported() {
    let h = Harness::new("sig");
    let sh = sh();
    h.launch_no_wait(&[], &[&sh, "-c", "kill -9 $$"]);
    assert!(wait_until(Duration::from_secs(3), || {
        h.cmd(&["status"]).json["state"] == "exited"
    }));
    let s = h.cmd(&["status"]);
    assert!(s.json["app"]["exit_code"].is_null());
    assert_eq!(s.json["app"]["signal"], 9);
}

#[test]
fn launch_wait_reports_early_app_exit() {
    let h = Harness::new("early");
    let sh = sh();
    let r = h.cmd(&["launch", "--", &sh, "-c", "echo boom >&2; exit 3"]);
    assert_eq!(r.error_code(), "app_exited", "{}", r.json);
    assert_eq!(r.code, 5);
    let d = &r.json["error"]["details"];
    assert_eq!(d["exit_code"], 3);
    assert!(d["stderr_tail"].as_str().unwrap().contains("boom"));
    assert!(!h.session_dir().exists());
}

#[test]
fn launch_wait_timeout_tears_down() {
    let h = Harness::new("tmo");
    let sh = sh();
    let marker = format!("tmo-marker-{}", h.session);
    let script = format!(": {marker}; sleep 60");
    let r = h.cmd(&["--timeout", "1000", "launch", "--", &sh, "-c", &script]);
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert_eq!(r.code, 4);
    assert_eq!(r.json["error"]["details"]["timeout_ms"], 1000);
    assert!(r.elapsed < Duration::from_secs(4), "took {:?}", r.elapsed);
    assert!(!h.session_dir().exists());
    assert!(
        wait_until(Duration::from_secs(2), || procs_matching(&marker)
            .is_empty()),
        "leftover: {:?}",
        procs_matching(&marker)
    );
    assert_eq!(h.cmd(&["status"]).error_code(), "session_not_found");
}

/// A fake host display that the app must not inherit.
const HOST_DISPLAY: &str = "host.invalid:0";

#[test]
fn app_environment_is_pinned() {
    let h = Harness::new("env");
    let sh = sh();
    let dir = h.session_dir();
    let r = h.cmd_env(
        &[
            "launch",
            "--no-wait",
            "--env",
            "FOO=bar",
            "--",
            &sh,
            "-c",
            "env; echo ENV-DONE; sleep 60",
        ],
        &[
            // Never equal to a display Xvfb picks (":N"), even when it picks :0 in a
            // clean container.
            ("DISPLAY", HOST_DISPLAY),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("WAYLAND_SOCKET", "3"),
            ("GDK_BACKEND", "wayland"),
            ("QT_QPA_PLATFORM", "wayland"),
            ("SDL_VIDEODRIVER", "wayland"),
            ("XDG_SESSION_TYPE", "wayland"),
        ],
        &[],
    );
    assert!(r.ok(), "{}", r.json);
    let display = r.json["display"].as_str().unwrap().to_string();
    assert_ne!(display, HOST_DISPLAY);
    assert!(wait_log(&h, "stdout", "ENV-DONE"));
    let out =
        lines(&h.cmd(&["logs", "--stream", "stdout", "--tail", "500"]).json["stdout"]["lines"]);
    let has = |l: &str| out.iter().any(|x| x == l);
    let dirs = path_str(&dir);
    assert!(has(&format!("DISPLAY={display}")), "{out:?}");
    assert!(has(&format!("XAUTHORITY={dirs}/Xauthority")));
    assert!(has(&format!("SCRYPORT_SESSION={}", h.session)));
    assert!(has(&format!("SCRYPORT_SESSION_DIR={dirs}")));
    assert!(has(&format!("SCRYPORT_DEBUG_SOCKET={dirs}/debug.sock")));
    for l in [
        "GDK_BACKEND=x11",
        "QT_QPA_PLATFORM=xcb",
        "SDL_VIDEODRIVER=x11",
        "SDL_VIDEO_DRIVER=x11",
        "XDG_SESSION_TYPE=x11",
        "LIBGL_ALWAYS_SOFTWARE=1",
        "FOO=bar",
    ] {
        assert!(has(l), "missing {l} in {out:?}");
    }
    assert!(!out.iter().any(|l| l.starts_with("WAYLAND_DISPLAY=")));
    assert!(!out.iter().any(|l| l.starts_with("WAYLAND_SOCKET=")));
}

#[test]
fn user_env_overrides_pinned_values() {
    let h = Harness::new("envo");
    let sh = sh();
    h.launch_no_wait(
        &["--env", "LIBGL_ALWAYS_SOFTWARE=0"],
        &[&sh, "-c", "env; sleep 60"],
    );
    assert!(wait_log(&h, "stdout", "LIBGL_ALWAYS_SOFTWARE=0"));
}

#[test]
fn missing_xvfb_is_dependency_missing() {
    let h = Harness::new("nox");
    let empty = tempfile::Builder::new()
        .prefix("sp")
        .tempdir_in("/tmp")
        .unwrap();
    let sh = sh();
    let r = h.cmd_env(
        &["launch", "--no-wait", "--", &sh, "-c", "true"],
        &[("PATH", path_str(empty.path()))],
        &[],
    );
    assert_eq!(r.error_code(), "dependency_missing", "{}", r.json);
    assert_eq!(r.code, 1);
    let hint = r.json["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("install Xvfb"));
    assert!(!h.session_dir().exists());
}

#[test]
fn unstartable_command_is_app_start_failed() {
    let h = Harness::new("nostart");
    for argv in [
        vec!["/nonexistent/app"],
        vec!["definitely-not-a-command-xyz"],
    ] {
        let mut args = vec!["launch", "--no-wait", "--"];
        args.extend(argv);
        let r = h.cmd(&args);
        assert_eq!(r.error_code(), "app_start_failed", "{}", r.json);
        assert_eq!(r.code, 1);
        assert!(!h.session_dir().exists());
    }
    let r = h.cmd(&["launch", "--cwd", "/nonexistent-dir", "--", "sleep", "1"]);
    assert_eq!(r.error_code(), "app_start_failed");
}

#[test]
fn overlong_socket_path_is_usage() {
    let h = Harness::new("long");
    let long = h.rt.path().join("a".repeat(100));
    std::fs::create_dir_all(&long).unwrap();
    let r = h.cmd_env(
        &["launch", "--no-wait", "--", "sleep", "1"],
        &[("XDG_RUNTIME_DIR", path_str(&long))],
        &[],
    );
    assert_eq!(r.error_code(), "usage", "{}", r.json);
    assert_eq!(r.code, 2);
    assert!(
        r.json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too long")
    );
}

#[test]
fn unknown_session_is_not_found() {
    let h = Harness::new("none");
    for args in [&["status"][..], &["logs"], &["stop"]] {
        let r = h.cmd(args);
        assert_eq!(r.error_code(), "session_not_found", "{args:?}");
        assert_eq!(r.code, 3);
    }
    let s = h.cmd(&["sessions"]);
    assert!(s.ok());
    assert_eq!(s.json["sessions"].as_array().unwrap().len(), 0);
    let all = h.cmd(&["stop", "--all"]);
    assert!(all.ok());
    assert_eq!(all.json["stopped"].as_array().unwrap().len(), 0);
}

#[test]
fn idle_timeout_stops_the_session() {
    let h = Harness::new("idle");
    h.launch_no_wait(&["--idle-timeout", "1"], &["sleep", "60"]);
    let (sup, xvfb, app) = h.pids();
    // poll the directory: every request would reset the idle timer
    assert!(
        wait_until(Duration::from_secs(5), || !h.session_dir().exists()),
        "session directory still there"
    );
    assert!(wait_until(Duration::from_secs(2), || {
        !pid_alive(sup) && !pid_alive(xvfb) && !pid_alive(app)
    }));
    assert_eq!(h.cmd(&["status"]).error_code(), "session_not_found");
}

#[test]
fn idle_timeout_zero_disables() {
    let h = Harness::new("idle0");
    h.launch_no_wait(&["--idle-timeout", "0"], &["sleep", "60"]);
    std::thread::sleep(Duration::from_millis(1500));
    let s = h.cmd(&["status"]);
    assert!(s.ok());
    assert_eq!(s.json["idle_timeout_s"], 0);
}

#[test]
fn display_loss_is_reported_once() {
    let h = Harness::new("dlost");
    h.launch_no_wait(&[], &["sleep", "60"]);
    let (sup, xvfb, app) = h.pids();
    kill9(xvfb);
    let mut got = None;
    assert!(
        wait_until(Duration::from_secs(3), || {
            let s = h.cmd(&["status"]);
            if s.error_code() == "display_lost" {
                got = Some(s);
                true
            } else {
                false
            }
        }),
        "display_lost not reported"
    );
    assert_eq!(got.unwrap().code, 1);
    let next = h.cmd(&["status"]);
    assert_eq!(next.error_code(), "session_not_found", "{}", next.json);
    assert!(wait_until(Duration::from_secs(5), || {
        !pid_alive(app) && !pid_alive(sup)
    }));
    assert!(!h.session_dir().exists());
}

#[test]
fn killing_the_supervisor_kills_children_and_is_swept() {
    let h = Harness::new("pdeath");
    h.launch_no_wait(&[], &["sleep", "60"]);
    let (sup, xvfb, app) = h.pids();
    kill9(sup);
    assert!(
        wait_until(Duration::from_secs(3), || !pid_alive(app)
            && !pid_alive(xvfb)),
        "children survived the supervisor"
    );
    let s = h.cmd(&["status"]);
    assert_eq!(s.error_code(), "session_not_found", "{}", s.json);
    assert!(!h.session_dir().exists());
}

#[test]
fn sessions_and_stop_all() {
    let a = Harness::new("multa");
    let b = a.sibling("multb");
    a.launch_no_wait(&[], &["sleep", "60"]);
    b.launch_no_wait(&[], &["sleep", "61"]);
    let (_, xa, _) = a.pids();
    let (_, xb, _) = b.pids();
    assert_ne!(
        a.cmd(&["status"]).json["display"],
        b.cmd(&["status"]).json["display"]
    );

    let s = a.cmd(&["sessions"]);
    assert!(s.ok(), "{}", s.json);
    let rows = s.json["sessions"].as_array().unwrap();
    let names: Vec<&str> = rows
        .iter()
        .map(|r| r["session"].as_str().unwrap())
        .collect();
    assert!(names.contains(&a.session.as_str()) && names.contains(&b.session.as_str()));
    assert_eq!(rows.len(), 2);
    let ra = rows
        .iter()
        .find(|r| r["session"] == a.session.as_str())
        .unwrap();
    assert_eq!(ra["state"], "running");
    assert_eq!(ra["command"][0], "sleep");
    assert!(ra["pid"].is_u64() && ra["supervisor_pid"].is_u64());
    assert_eq!(
        ra["session_dir"].as_str().unwrap(),
        path_str(&a.session_dir())
    );

    let all = a.cmd(&["stop", "--all"]);
    assert!(all.ok(), "{}", all.json);
    let mut stopped: Vec<String> = lines(&all.json["stopped"]);
    stopped.sort();
    let mut want = vec![a.session.clone(), b.session.clone()];
    want.sort();
    assert_eq!(stopped, want);
    assert!(!pid_alive(xa) && !pid_alive(xb));
    assert!(!a.session_dir().exists() && !b.session_dir().exists());
    assert_eq!(
        a.cmd(&["sessions"]).json["sessions"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn launch_failure_leaves_other_sessions_alone() {
    let a = Harness::new("keepa");
    let b = a.sibling("keepb");
    a.launch_no_wait(&[], &["sleep", "60"]);
    let r = b.cmd(&["launch", "--", &sh(), "-c", "exit 2"]);
    assert_eq!(r.error_code(), "app_exited");
    assert!(a.cmd(&["status"]).ok());
}

#[test]
fn usage_error_names_missing_arguments() {
    let h = Harness::new("usage");
    let r = h.cmd(&["click", "5"]);
    assert_eq!(r.error_code(), "usage");
    assert!(r.json["error"]["message"].as_str().unwrap().contains("<Y>"));
}

#[test]
fn output_is_capped_at_16_mib() {
    let h = Harness::new("cap");
    let sh = sh();
    h.launch_no_wait(
        &[],
        &[
            &sh,
            "-c",
            "head -c 17000000 /dev/zero | tr '\\0' a; echo done >&2; sleep 60",
        ],
    );
    assert!(wait_log(&h, "stderr", "done"));
    let s = h.cmd(&["status"]);
    assert_eq!(s.json["logs"]["stdout_truncated"], true, "{}", s.json);
    assert_eq!(s.json["logs"]["stderr_truncated"], false);
    let len = std::fs::metadata(s.json["logs"]["stdout"].as_str().unwrap())
        .unwrap()
        .len();
    assert_eq!(len, 16 * 1024 * 1024);
    let l = h.cmd(&["logs", "--stream", "stdout", "--tail", "1"]);
    assert_eq!(l.json["stdout"]["truncated"], true);
}

#[test]
fn stop_escalates_to_sigkill_for_apps_ignoring_sigterm() {
    let h = Harness::new("kill");
    let sh = sh();
    let marker = format!("kill-marker-{}", h.session);
    let script = format!("trap '' TERM; : {marker}; echo ready; while true; do sleep 1; done");
    h.launch_no_wait(&[], &[&sh, "-c", &script]);
    // the trap is installed once the shell prints `ready`
    assert!(wait_log(&h, "stdout", "ready"));
    let r = h.cmd(&["--timeout", "10000", "stop"]);
    assert!(r.ok(), "{}", r.json);
    assert!(
        r.elapsed >= Duration::from_millis(2500) && r.elapsed < Duration::from_secs(8),
        "took {:?}",
        r.elapsed
    );
    assert!(procs_matching(&marker).is_empty());
    assert!(!h.session_dir().exists());
}
