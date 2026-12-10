//! `scryport test`: the scenario format and the runner (doc/phase3.md P3-A2 for `test` and P3-A4).
//!
//! Scenarios are written as JSON into a temporary directory and run against the echo fixture
//! (640x480 window at (0,0) on an 800x600 screen). Every test has a private runtime directory
//! (so its sessions cannot meet another test's) and passes `--session` explicitly unless it
//! says otherwise.
mod common;
mod p2_support;
mod p3_support;

use common::{Harness, Run, echo_bin, path_str, procs_matching, wait_until};
use p3_support::{Artifacts, artifacts_dir, read_png, run, run_without_session};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One test's world: a harness, a directory for scenario files and an artifacts directory.
struct T {
    h: Harness,
    dir: tempfile::TempDir,
    art: Artifacts,
    /// Unique window title, so that leftover processes of this test can be found.
    title: String,
}

impl T {
    fn new(tag: &str) -> T {
        let h = Harness::new(tag);
        let title = format!("t{}", h.session);
        T {
            art: artifacts_dir(&h.session),
            dir: tempfile::Builder::new()
                .prefix("spsc")
                .tempdir_in("/tmp")
                .unwrap(),
            h,
            title,
        }
    }

    /// `launch` arguments for the echo fixture (800x600 screen, this test's title).
    fn launch(&self, launch_extra: &[&str], echo_args: &[&str]) -> Value {
        let mut v: Vec<String> = ["--width", "800", "--height", "600"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        v.extend(launch_extra.iter().map(|s| s.to_string()));
        v.push("--".into());
        v.push(path_str(&echo_bin()).to_string());
        v.push("--title".into());
        v.push(self.title.clone());
        v.extend(echo_args.iter().map(|s| s.to_string()));
        json!(v)
    }

    fn write_json(&self, file: &str, v: &Value) -> PathBuf {
        let p = self.dir.path().join(file);
        std::fs::write(&p, v.to_string()).unwrap();
        p
    }

    /// A scenario `name` that launches the echo fixture and runs `steps`.
    fn scenario(&self, name: &str, echo_args: &[&str], steps: Value) -> PathBuf {
        self.write_json(
            &format!("{name}.json"),
            &json!({"scenario": 1, "name": name, "launch": self.launch(&[], echo_args), "steps": steps}),
        )
    }

    /// `test FILES... --artifacts <this test's> EXTRA...` with this test's session.
    fn test(&self, files: &[&Path], extra: &[&str]) -> Run {
        self.test_in(files, &self.art.path, extra)
    }

    fn test_in(&self, files: &[&Path], artifacts: &Path, extra: &[&str]) -> Run {
        self.test_as(Some(&self.h), &[], files, artifacts, extra)
    }

    /// Like `test_in`, with the `--session` of `session` (none: no `--session`, and `envs` set).
    fn test_as(
        &self,
        session: Option<&Harness>,
        envs: &[(&str, &str)],
        files: &[&Path],
        artifacts: &Path,
        extra: &[&str],
    ) -> Run {
        let mut args = vec!["test"];
        args.extend(files.iter().map(|f| path_str(f)));
        args.push("--artifacts");
        args.push(path_str(artifacts));
        args.extend_from_slice(extra);
        match session {
            Some(h) => run(h, &args),
            None => run_without_session(self.h.rt.path(), &args, envs),
        }
    }

    fn no_sessions(&self) -> bool {
        let r = self.h.cmd(&["sessions"]);
        r.ok() && r.json["sessions"].as_array().unwrap().is_empty()
    }

    /// No session and no process of this test is left.
    fn assert_clean(&self) {
        assert!(self.no_sessions(), "a session is left");
        assert!(!self.h.session_dir().exists());
        assert!(
            wait_until(Duration::from_secs(5), || procs_matching(&self.title)
                .is_empty()),
            "echo is still running"
        );
    }
}

/// The result object of `test`: the stdout itself on success, `error.details` otherwise.
fn result(r: &Run) -> &Value {
    if r.ok() {
        &r.json
    } else {
        &r.json["error"]["details"]
    }
}

fn failure(r: &Run, i: usize) -> &Value {
    &result(r)["scenarios"][i]["failure"]
}

fn assert_error(r: &Run, code: &str, exit: i32) {
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), code, "{}", r.json);
    assert_eq!(r.code, exit, "{}", r.json);
}

fn read_json(p: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

#[test]
fn a_passing_scenario() {
    let t = T::new("sc1");
    let f = t.scenario(
        "pass",
        &[],
        json!([
            {"run": ["windows"], "expect": {"/windows/0/width": 640, "/ok": true}},
            {"run": ["windows"], "expect": {"/windows/0/width": 640.0, "/windows/0/height": 480.0}},
            {"run": ["click", "100", "100"]},
            {"run": ["wait", "stable"]},
            {"run": ["status"], "expect": {"/state": "running"}},
            {"sleep_ms": 50}
        ]),
    );
    let r = t.test(&[&f], &[]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.code, 0);
    assert_eq!(
        (r.json["passed"].as_u64(), r.json["failed"].as_u64()),
        (Some(1), Some(0))
    );
    assert_eq!(
        (r.json["errors"].as_u64(), r.json["skipped"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(r.json["updated"], 0);
    let sc = &r.json["scenarios"][0];
    assert_eq!(sc["name"], "pass");
    assert_eq!(sc["status"], "passed");
    assert_eq!(sc["steps"], 6);
    assert_eq!(sc["failure"], Value::Null);
    assert_eq!(sc["updated"], json!([]));
    assert_eq!(sc["file"], path_str(&f));
    assert_eq!(sc["artifacts"], path_str(&t.art.path.join("pass")));
    assert!(t.art.path.join("pass").is_dir());
    // report.json is the result object without `ok`
    let report = read_json(&t.art.path.join("report.json"));
    let mut expected = r.json.clone();
    expected.as_object_mut().unwrap().shift_remove("ok");
    assert_eq!(report, expected);
    assert_eq!(r.json["report"], path_str(&t.art.path.join("report.json")));
    assert_eq!(r.json["artifacts"], path_str(&t.art.path));
    assert!(t.art.path.join(".scryport-artifacts").is_file());
    // a passing scenario leaves no logs
    assert!(!t.art.path.join("pass/app.stdout.log").exists());
    t.assert_clean();
}

#[test]
fn a_mismatching_expect_fails_the_scenario() {
    let t = T::new("sc2");
    let f = t.scenario(
        "mismatch",
        &[],
        json!([
            {"run": ["status"]},
            {"run": ["windows"], "expect": {"/windows/0/width": 999, "/windows/9": 1}},
            {"sleep_ms": 60000}
        ]),
    );
    let r = t.test(&[&f], &[]);
    assert_error(&r, "test_failed", 6);
    let d = result(&r);
    assert_eq!(
        (
            d["passed"].as_u64(),
            d["failed"].as_u64(),
            d["errors"].as_u64()
        ),
        (Some(0), Some(1), Some(0))
    );
    assert_eq!(d["scenarios"][0]["status"], "failed");
    // the failing step counts, the rest is not run
    assert_eq!(d["scenarios"][0]["steps"], 2);
    let f0 = failure(&r, 0);
    assert_eq!(f0["step"], 1);
    assert_eq!(f0["action"], "run");
    assert_eq!(f0["error"]["code"], "expect_mismatch");
    let m = &f0["error"]["details"]["mismatches"];
    assert_eq!(
        *m,
        json!([
            {"pointer": "/windows/0/width", "expected": 999, "actual": 640},
            {"pointer": "/windows/9", "expected": 1, "actual": null, "missing": true}
        ])
    );
    // the log of the session is kept for a scenario that did not pass
    assert!(t.art.path.join("mismatch/app.stdout.log").is_file());
    assert_eq!(read_json(&t.art.path.join("report.json")), *d);
    t.assert_clean();
}

#[test]
fn a_step_error_is_an_error_not_a_failure() {
    let t = T::new("sc3");
    let f = t.scenario(
        "no-window",
        &[],
        json!([{"run": ["wait", "window", "--title", "nomatch", "--timeout", "500"]}]),
    );
    let r = t.test(&[&f], &[]);
    assert_error(&r, "test_error", 1);
    let d = result(&r);
    assert_eq!(d["scenarios"][0]["status"], "error");
    assert_eq!(d["errors"], 1);
    assert_eq!(failure(&r, 0)["step"], 0);
    assert_eq!(failure(&r, 0)["action"], "run");
    assert_eq!(failure(&r, 0)["error"]["code"], "timeout");
    // a step's own timeout is not the run's: the run goes on to report test_error
    t.assert_clean();

    // the app exits during a sleep: the next command finds it gone
    let f = t.scenario(
        "exits",
        &["--exit-after-ms", "1000"],
        json!([{"sleep_ms": 2500}, {"run": ["click", "1", "1"]}]),
    );
    let r = t.test(&[&f], &[]);
    assert_error(&r, "test_error", 1);
    assert_eq!(failure(&r, 0)["step"], 1);
    assert!(
        ["app_not_running", "app_exited"]
            .contains(&failure(&r, 0)["error"]["code"].as_str().unwrap()),
        "{}",
        r.json
    );
    t.assert_clean();
}

#[test]
fn a_failing_launch_is_an_error_without_a_step() {
    let t = T::new("sc4");
    let f = t.write_json(
        "nolaunch.json",
        &json!({"scenario": 1, "launch": ["--", "/nonexistent/program"], "steps": [{"sleep_ms": 1}]}),
    );
    let r = t.test(&[&f], &[]);
    assert_error(&r, "test_error", 1);
    let f0 = failure(&r, 0);
    assert_eq!(f0["step"], Value::Null);
    assert_eq!(f0["action"], "launch");
    assert_eq!(f0["error"]["code"], "app_start_failed");
    assert_eq!(result(&r)["scenarios"][0]["name"], "nolaunch");
    assert_eq!(result(&r)["scenarios"][0]["steps"], 0);
    t.assert_clean();
}

#[test]
fn invalid_scenarios_are_usage_errors_before_anything_runs() {
    let t = T::new("sc5");
    let app = json!(["--", "app"]);
    let base = |steps: Value| json!({"scenario": 1, "launch": app, "steps": steps});
    let mut bad: Vec<(&str, Value, &str)> = vec![
        (
            "top",
            json!({"scenario": 1, "launch": app, "steps": [], "bogus": 1}),
            "/bogus",
        ),
        (
            "step-key",
            base(json!([{"sleep_ms": 1}, {"run": ["status"], "thresold": 1}])),
            "/steps/1/thresold",
        ),
        (
            "version",
            json!({"scenario": 2, "launch": app, "steps": []}),
            "/scenario",
        ),
        ("no-launch", json!({"scenario": 1, "steps": []}), ""),
        ("stop", base(json!([{"run": ["stop"]}])), "/steps/0/run"),
        (
            "session",
            base(json!([{"run": ["--session", "x", "status"]}])),
            "/steps/0/run",
        ),
        (
            "replace",
            json!({"scenario": 1, "launch": ["--replace", "--", "app"], "steps": []}),
            "/launch",
        ),
        (
            "expect-key",
            base(json!([{"run": ["status"], "expect": {"a/b": 1}}])),
            "/steps/0/expect/a~1b",
        ),
        (
            "sleep",
            base(json!([{"sleep_ms": 60001}])),
            "/steps/0/sleep_ms",
        ),
        // the report is `<artifacts>/report.json`: no scenario directory may take its name
        (
            "report",
            json!({"scenario": 1, "name": "report.json", "launch": app, "steps": []}),
            "/name",
        ),
        (
            "impossible-timing",
            base(json!([{"expect_screenshot": "a.png", "stable_ms": 300, "timeout_ms": 300}])),
            "/steps/0/timeout_ms",
        ),
        (
            "mask-key",
            base(json!([{"expect_screenshot": "a.png",
                         "mask": [{"x": 0, "y": 0, "width": 1, "height": 1, "w": 2}]}])),
            "/steps/0/mask/0/w",
        ),
    ];
    bad.push(("not-an-object", json!([1]), ""));
    for (name, v, pointer) in &bad {
        let f = t.write_json(&format!("{name}.json"), v);
        let r = t.test(&[&f], &[]);
        assert_error(&r, "usage", 2);
        let d = &r.json["error"]["details"];
        assert_eq!(d["file"], path_str(&f), "{name}: {}", r.json);
        assert_eq!(d["pointer"], *pointer, "{name}: {}", r.json);
    }
    // a file that is not JSON
    let f = t.dir.path().join("broken.json");
    std::fs::write(&f, "{").unwrap();
    let r = t.test(&[&f], &[]);
    assert_error(&r, "usage", 2);
    assert_eq!(r.json["error"]["details"]["pointer"], "");

    // duplicate names in two files
    let a = t.write_json(
        "a.json",
        &json!({"scenario": 1, "name": "same", "launch": app, "steps": []}),
    );
    let b = t.write_json(
        "b.json",
        &json!({"scenario": 1, "name": "same", "launch": app, "steps": []}),
    );
    let r = t.test(&[&a, &b], &[]);
    assert_error(&r, "usage", 2);
    assert_eq!(r.json["error"]["details"]["file"], path_str(&b));
    // a nonexistent file, and a directory without *.json
    let missing = t.dir.path().join("missing.json");
    let r = t.test(&[&missing], &[]);
    assert_error(&r, "usage", 2);
    let empty = t.dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let r = t.test(&[&empty], &[]);
    assert_error(&r, "usage", 2);
    assert_eq!(r.json["error"]["details"]["file"], path_str(&empty));
    // an invalid --session
    let ok = t.write_json("ok.json", &base(json!([])));
    let r = run_without_session(
        t.h.rt.path(),
        &["--session", "bad/name", "test", path_str(&ok)],
        &[],
    );
    assert_error(&r, "usage", 2);

    // nothing was launched or created
    assert!(!t.art.path.exists(), "the artifacts directory was created");
    t.assert_clean();
}

#[test]
fn the_run_deadline_stops_the_scenario_and_skips_the_rest() {
    let t = T::new("sc6");
    let first = t.scenario("first", &[], json!([{"sleep_ms": 10000}]));
    let second = t.scenario("second", &[], json!([{"sleep_ms": 1}]));
    let r = t.test(&[&first, &second], &["--timeout", "3000"]);
    assert_error(&r, "timeout", 4);
    let d = result(&r);
    assert_eq!(d["scenarios"][0]["status"], "error");
    assert_eq!(failure(&r, 0)["error"]["code"], "timeout");
    assert_eq!(failure(&r, 0)["step"], 0);
    assert_eq!(failure(&r, 0)["action"], "sleep_ms");
    assert_eq!(d["scenarios"][1]["status"], "skipped");
    assert_eq!(d["scenarios"][1]["steps"], 0);
    assert_eq!(
        (
            d["errors"].as_u64(),
            d["skipped"].as_u64(),
            d["passed"].as_u64()
        ),
        (Some(1), Some(1), Some(0))
    );
    assert!(
        r.elapsed < Duration::from_millis(3000 + 5000 + 2000),
        "{:?}",
        r.elapsed
    );
    assert_eq!(read_json(&t.art.path.join("report.json")), *d);
    t.assert_clean();
}

#[test]
fn the_artifacts_directory_is_only_cleared_when_it_is_ours() {
    let t = T::new("sc7");
    let f = t.scenario("quick", &[], json!([]));
    let root = tempfile::Builder::new()
        .prefix("spart")
        .tempdir_in("/tmp")
        .unwrap();

    // not empty, no marker: refused, nothing deleted
    let mine = root.path().join("mine");
    std::fs::create_dir(&mine).unwrap();
    std::fs::write(mine.join("keep.txt"), "precious").unwrap();
    let r = t.test_in(&[&f], &mine, &[]);
    assert_error(&r, "usage", 2);
    assert_eq!(
        std::fs::read_to_string(mine.join("keep.txt")).unwrap(),
        "precious"
    );
    assert!(!mine.join(".scryport-artifacts").exists());
    assert!(!mine.join("quick").exists());
    t.assert_clean();

    // marker: the stale contents go, the marker stays
    let ours = root.path().join("ours");
    std::fs::create_dir_all(ours.join("old-scenario/deeper")).unwrap();
    std::fs::write(ours.join(".scryport-artifacts"), "").unwrap();
    std::fs::write(ours.join("stale.txt"), "x").unwrap();
    let r = t.test_in(&[&f], &ours, &[]);
    assert!(r.ok(), "{}", r.json);
    assert!(!ours.join("stale.txt").exists());
    assert!(!ours.join("old-scenario").exists());
    assert!(ours.join(".scryport-artifacts").is_file());
    assert!(ours.join("report.json").is_file());

    // missing: created with the marker
    let fresh = root.path().join("a/b/fresh");
    let r = t.test_in(&[&f], &fresh, &[]);
    assert!(r.ok(), "{}", r.json);
    assert!(fresh.join(".scryport-artifacts").is_file());
    assert!(fresh.join("quick").is_dir());

    // empty: used, and marked
    let empty = root.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let r = t.test_in(&[&f], &empty, &[]);
    assert!(r.ok(), "{}", r.json);
    assert!(empty.join(".scryport-artifacts").is_file());
    t.assert_clean();
}

#[test]
fn test_never_touches_a_session_it_did_not_start() {
    let t = T::new("sc8");
    // an interactive session of the user
    let mine = t.h.sibling("sc8mine");
    mine.launch_echo(&["--title", &format!("mine{}", t.title)]);
    let f = t.scenario(
        "other",
        &[],
        json!([{"run": ["windows"], "expect": {"/windows/0/width": 640}}]),
    );

    // another --session: the interactive one keeps running
    let r = t.test(&[&f], &[]);
    assert!(r.ok(), "{}", r.json);
    let s = mine.cmd(&["status"]);
    assert!(s.ok() && s.json["state"] == "running", "{}", s.json);

    // the same --session as the running one: an error, and the session is not stopped
    let r = t.test_as(Some(&mine), &[], &[&f], &t.art.path, &[]);
    assert_error(&r, "test_error", 1);
    assert_eq!(failure(&r, 0)["action"], "launch");
    assert_eq!(failure(&r, 0)["error"]["code"], "session_exists");
    // the other session's logs are not ours to copy into the artifacts
    let copied: Vec<_> = std::fs::read_dir(t.art.path.join("other"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(copied.is_empty(), "{copied:?}");
    let s = mine.cmd(&["status"]);
    assert!(s.ok() && s.json["state"] == "running", "{}", s.json);

    // without --session, even with SCRYPORT_SESSION naming it
    let r = t.test_as(
        None,
        &[("SCRYPORT_SESSION", mine.session.as_str())],
        &[&f],
        &t.art.path,
        &[],
    );
    assert!(r.ok(), "{}", r.json);
    let s = mine.cmd(&["status"]);
    assert!(s.ok() && s.json["state"] == "running", "{}", s.json);
    let listed = t.h.cmd(&["sessions"]);
    assert_eq!(
        listed.json["sessions"].as_array().unwrap().len(),
        1,
        "{}",
        listed.json
    );
}

#[test]
fn without_session_the_run_uses_its_own_names() {
    let t = T::new("sc9");
    let f = t.scenario(
        "auto",
        &[],
        json!([{"run": ["windows"], "expect": {"/windows/0/width": 640}}]),
    );
    let r = t.test_as(None, &[], &[&f], &t.art.path, &[]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["passed"], 1);
    assert!(t.no_sessions());
    assert!(
        wait_until(Duration::from_secs(5), || procs_matching(&t.title)
            .is_empty()),
        "echo is still running"
    );
}

#[test]
fn relative_output_paths_land_in_the_scenario_artifacts() {
    let t = T::new("sc10");
    let f = t.scenario(
        "shots",
        &[],
        json!([
            {"run": ["screenshot", "--output", "shot.png"], "expect": {"/width": 800, "/height": 600}},
            {"run": ["inspect", "state", "--output", "state.json"]}
        ]),
    );
    let r = t.test(&[&f], &[]);
    // the echo fixture has no Debug Adapter: inspect fails, the screenshot was written first
    assert_error(&r, "test_error", 1);
    assert_eq!(failure(&r, 0)["step"], 1);
    let png = t.art.path.join("shots/shot.png");
    let (w, h, _) = read_png(&png);
    assert_eq!((w, h), (800, 600));
    assert!(!Path::new("shot.png").exists());

    // an absolute path is kept as it is
    let abs = t.dir.path().join("abs.png");
    let f = t.scenario(
        "abs",
        &[],
        json!([{"run": ["screenshot", "--output", path_str(&abs)]}]),
    );
    let r = t.test(&[&f], &[]);
    assert!(r.ok(), "{}", r.json);
    assert!(abs.is_file());
    t.assert_clean();
}

#[test]
fn the_app_starts_with_the_test_environment() {
    let t = T::new("sc11");
    let failing = json!([{"run": ["windows"], "expect": {"/windows/0/width": 1}}]);
    let a = t.write_json(
        "a-env.json",
        &json!({"scenario": 1, "launch": t.launch(&[], &["--print-env"]), "steps": failing}),
    );
    let b = t.write_json(
        "b-env.json",
        &json!({"scenario": 1, "launch": t.launch(&["--env", "TZ=Asia/Tokyo"], &["--print-env"]), "steps": failing}),
    );
    let r = t.test(&[&a, &b], &[]);
    assert_error(&r, "test_failed", 6);
    assert_eq!(result(&r)["failed"], 2);
    let vars = |name: &str| -> Value {
        let log = std::fs::read_to_string(t.art.path.join(name).join("app.stdout.log")).unwrap();
        log.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v["event"] == "env")
            .unwrap_or_else(|| panic!("no env event in {log}"))["vars"]
            .clone()
    };
    let v = vars("a-env");
    assert_eq!(v["LC_ALL"], "C.UTF-8");
    assert_eq!(v["TZ"], "UTC");
    // the scenario's own --env wins
    let v = vars("b-env");
    assert_eq!(v["LC_ALL"], "C.UTF-8");
    assert_eq!(v["TZ"], "Asia/Tokyo");
    t.assert_clean();
}

#[test]
fn a_directory_runs_its_files_in_name_order() {
    let t = T::new("sc12");
    let d = t.dir.path().join("suite");
    std::fs::create_dir(&d).unwrap();
    for n in ["b", "a"] {
        let v = json!({"scenario": 1, "launch": t.launch(&[], &[]), "steps": []});
        std::fs::write(d.join(format!("{n}.json")), v.to_string()).unwrap();
    }
    std::fs::write(d.join("notes.txt"), "not a scenario").unwrap();
    let r = t.test(&[&d], &[]);
    assert!(r.ok(), "{}", r.json);
    let names: Vec<&str> = r.json["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(r.json["passed"], 2);
    t.assert_clean();
}

#[test]
fn the_top_level_verdict_follows_the_precedence() {
    let t = T::new("sc13");
    let pass = t.scenario("pass", &[], json!([]));
    let fail = t.scenario(
        "fail",
        &[],
        json!([{"run": ["windows"], "expect": {"/windows/0/width": 1}}]),
    );
    let error = t.scenario(
        "error",
        &[],
        json!([{"run": ["wait", "window", "--title", "nomatch", "--timeout", "300"]}]),
    );
    let r = t.test(&[&pass, &fail], &[]);
    assert_error(&r, "test_failed", 6);
    assert_eq!(result(&r)["passed"], 1);
    assert_eq!(result(&r)["failed"], 1);

    let r = t.test(&[&pass, &error], &[]);
    assert_error(&r, "test_error", 1);
    assert_eq!(result(&r)["errors"], 1);

    let r = t.test(&[&fail, &error], &[]);
    assert_error(&r, "test_error", 1);
    assert_eq!(
        (result(&r)["failed"].as_u64(), result(&r)["errors"].as_u64()),
        (Some(1), Some(1))
    );
    // the scenarios keep their order and statuses
    let st: Vec<&str> = result(&r)["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(st, ["failed", "error"]);
    t.assert_clean();
}
