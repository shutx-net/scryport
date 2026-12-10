//! `scryport test` and signals, load-time checks and the artifacts guard
//! (doc/phase4.md §7; acceptance criteria P4-A8 and P4-A9).
//!
//! Every test has a private runtime directory (its sessions cannot meet another test's), starts
//! `scryport test` without `--session` (so the sessions are named `test-<pid>-<n>`) and marks the
//! echo fixture's window title, so that a process that was left behind can be found.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;

use common::{Harness, echo_bin, path_str, procs_matching, wait_until};
use p3_support::{Artifacts, artifacts_dir};
use p4_support::{Background, StopAll, run_without_session, sessions, wait_for_session};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

/// One test's world: a runtime directory, a directory for scenario files, an artifacts directory.
struct T {
    h: Harness,
    dir: tempfile::TempDir,
    art: Artifacts,
    /// Unique window title of the echo fixture of this test.
    title: String,
    _stop: StopAll,
}

impl T {
    fn new(tag: &str) -> T {
        let h = Harness::new(tag);
        let title = format!("t{}", h.session);
        let stop = StopAll(h.rt.path().to_path_buf());
        T {
            art: artifacts_dir(&h.session),
            dir: tempfile::Builder::new()
                .prefix("spsf")
                .tempdir_in("/tmp")
                .unwrap(),
            title,
            h,
            _stop: stop,
        }
    }

    fn rt(&self) -> &Path {
        self.h.rt.path()
    }

    /// `launch` arguments that start the echo fixture with `echo_args`.
    fn launch(&self, echo_args: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = ["--width", "800", "--height", "600", "--"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        v.push(path_str(&echo_bin()).to_string());
        v.extend(["--title".to_string(), self.title.clone()]);
        v.extend(echo_args.iter().map(|s| s.to_string()));
        v
    }

    fn write(&self, name: &str, launch: Vec<String>, steps: Value) -> PathBuf {
        let p = self.dir.path().join(format!("{name}.json"));
        let v = json!({"scenario": 1, "name": name, "launch": launch, "steps": steps});
        std::fs::write(&p, v.to_string()).unwrap();
        p
    }

    /// A scenario that launches the echo fixture and runs `steps`.
    fn scenario(&self, name: &str, echo_args: &[&str], steps: Value) -> PathBuf {
        self.write(name, self.launch(echo_args), steps)
    }

    /// Start `scryport test FILES... --artifacts <this test's>` in the background.
    fn start(&self, files: &[&Path]) -> Background {
        Background::spawn(self.rt(), &self.test_args(files))
    }

    fn test_args<'a>(&'a self, files: &'a [&'a Path]) -> Vec<&'a str> {
        let mut args = vec!["test"];
        args.extend(files.iter().map(|f| path_str(f)));
        args.extend(["--artifacts", path_str(&self.art.path)]);
        args
    }

    /// Run `scryport test FILES...` to the end (not in the background).
    fn test(&self, files: &[&Path], envs: &[(&str, &str)]) -> common::Run {
        run_without_session(self.rt(), &self.test_args(files), envs)
    }

    fn assert_clean(&self) {
        assert_eq!(
            sessions(self.rt()),
            Vec::<String>::new(),
            "a session is left"
        );
        assert!(
            wait_until(Duration::from_secs(10), || procs_matching(&self.title)
                .is_empty()),
            "echo is still running"
        );
    }
}

/// The `error.details` of the one JSON line (the result object of `test`).
fn details(v: &Value) -> &Value {
    &v["error"]["details"]
}

fn read_json(p: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

#[test]
fn sigint_while_sleeping_stops_the_session_and_ends_by_the_signal() {
    let t = T::new("sf1");
    let a = t.scenario("a", &[], json!([{"sleep_ms": 60000}]));
    let b = t.scenario("b", &[], json!([{"sleep_ms": 1}]));
    let mut bg = t.start(&[&a, &b]);
    wait_for_session(t.rt(), "test-", Duration::from_secs(30));
    bg.signal(libc::SIGINT);
    let fin = bg.wait(Duration::from_secs(30));

    assert_eq!(fin.signal(), Some(libc::SIGINT), "{:?}", fin.status);
    assert!(fin.elapsed < Duration::from_secs(10), "{:?}", fin.elapsed);
    assert_eq!(fin.stderr, "");
    let v = fin.json();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "interrupted");
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("SIGINT"), "{msg}");
    assert!(msg.contains("1 of 2 scenarios were not run"), "{msg}");
    let d = details(&v);
    let first = &d["scenarios"][0];
    assert_eq!(first["status"], "error");
    assert_eq!(first["failure"]["step"], 0);
    assert_eq!(first["failure"]["action"], "sleep_ms");
    assert_eq!(first["failure"]["error"]["code"], "interrupted");
    assert_eq!(first["failure"]["error"]["details"]["signal"], "SIGINT");
    assert_eq!(d["scenarios"][1]["status"], "skipped");
    assert_eq!(d["skipped"], 1);
    assert_eq!(d["errors"], 1);
    assert_eq!(&read_json(&t.art.path.join("report.json")), d);
    assert!(t.art.path.join("a/app.stdout.log").is_file());
    t.assert_clean();
}

#[test]
fn sigterm_while_a_wait_step_blocks_cuts_the_step_short() {
    let t = T::new("sf2");
    let a = t.scenario(
        "a",
        &[],
        json!([{"run": ["--timeout", "60000", "wait", "window", "--title", "zzznomatchzzz"]}]),
    );
    let mut bg = t.start(&[&a]);
    wait_for_session(t.rt(), "test-", Duration::from_secs(30));
    // let the step start to block in the supervisor
    std::thread::sleep(SECOND);
    bg.signal(libc::SIGTERM);
    let fin = bg.wait(Duration::from_secs(30));

    assert_eq!(fin.signal(), Some(libc::SIGTERM), "{:?}", fin.status);
    assert!(fin.elapsed < Duration::from_secs(10), "{:?}", fin.elapsed);
    assert_eq!(fin.stderr, "");
    let v = fin.json();
    assert_eq!(v["error"]["code"], "interrupted");
    assert!(v["error"]["message"].as_str().unwrap().contains("SIGTERM"));
    let failure = &details(&v)["scenarios"][0]["failure"];
    assert_eq!(failure["step"], 0);
    assert_eq!(failure["action"], "run");
    assert_eq!(failure["error"]["code"], "interrupted");
    assert_eq!(failure["error"]["details"]["signal"], "SIGTERM");
    assert!(
        failure["error"]["details"]["cut_short"]["code"].is_string(),
        "the error the step ended with is kept: {failure}"
    );
    assert_eq!(&read_json(&t.art.path.join("report.json")), details(&v));
    t.assert_clean();
}

#[test]
fn a_second_signal_ends_the_process_at_once() {
    let t = T::new("sf3");
    // stopping this application takes the supervisor's grace period of 3 s
    let a = t.scenario("a", &["--ignore-sigterm"], json!([{"sleep_ms": 60000}]));
    let mut bg = t.start(&[&a]);
    wait_for_session(t.rt(), "test-", Duration::from_secs(30));
    bg.signal(libc::SIGINT);
    std::thread::sleep(Duration::from_millis(500));
    assert!(bg.running(), "the clean-up is still going on");
    bg.signal(libc::SIGINT);
    let fin = bg.wait(Duration::from_secs(10));
    assert_eq!(fin.signal(), Some(libc::SIGINT), "{:?}", fin.status);
    assert!(
        fin.elapsed < Duration::from_millis(1500),
        "{:?}",
        fin.elapsed
    );
    // the session may be left; stop it the documented way
    let r = run_without_session(t.rt(), &["stop", "--all"], &[]);
    assert!(r.ok(), "{}", r.json);
    t.assert_clean();
}

#[test]
fn an_ignored_sighup_stays_ignored() {
    let t = T::new("sf6");
    let a = t.scenario("a", &[], json!([{"sleep_ms": 60000}]));
    let files = [a.as_path()];
    let mut bg = Background::spawn_ignoring_sighup(t.rt(), &t.test_args(&files));
    wait_for_session(t.rt(), "test-", Duration::from_secs(30));
    bg.signal(libc::SIGHUP);
    std::thread::sleep(2 * SECOND);
    assert!(
        bg.running(),
        "SIGHUP must not interrupt a run that started with it ignored"
    );
    assert_eq!(sessions(t.rt()).len(), 1);
    // the other signals still do, and clean up
    bg.signal(libc::SIGTERM);
    let fin = bg.wait(Duration::from_secs(30));
    assert_eq!(fin.signal(), Some(libc::SIGTERM), "{:?}", fin.status);
    let v = fin.json();
    assert_eq!(v["error"]["code"], "interrupted");
    assert!(v["error"]["message"].as_str().unwrap().contains("SIGTERM"));
    t.assert_clean();
}

#[test]
fn mistakes_in_type_key_and_pointer_are_usage_errors_before_anything_starts() {
    let t = T::new("sf4");
    for (i, (run, needle)) in [
        (json!(["type", "a\u{e9}"]), "unsupported character"),
        (json!(["key", "ctrl+nosuchkey"]), "nosuchkey"),
        (
            json!(["inspect", "state", "--pointer", "abc"]),
            "invalid --pointer",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let f = t.scenario(&format!("bad{i}"), &[], json!([{"run": run}]));
        let r = t.test(&[&f], &[]);
        assert!(!r.ok(), "{}", r.json);
        assert_eq!(r.error_code(), "usage", "{}", r.json);
        assert_eq!(r.code, 2);
        assert_eq!(r.json["error"]["details"]["pointer"], "/steps/0/run");
        let msg = r.json["error"]["message"].as_str().unwrap();
        assert!(msg.contains(needle), "{msg}");
        assert!(r.elapsed < Duration::from_secs(2), "{:?}", r.elapsed);
        t.assert_clean();
    }
    assert!(!t.art.path.exists(), "nothing was created");
}

#[test]
fn the_application_may_not_live_in_the_artifacts_directory() {
    let t = T::new("sf5");
    let art = &t.art.path;
    std::fs::create_dir_all(art.join("sub")).unwrap();
    std::fs::write(art.join(".scryport-artifacts"), b"").unwrap();
    std::fs::write(art.join("stale.txt"), b"keep").unwrap();
    let still_there = || {
        assert!(art.join("stale.txt").is_file(), "something was deleted");
        assert!(art.join(".scryport-artifacts").is_file());
    };
    let refused = |r: common::Run| {
        assert!(!r.ok(), "{}", r.json);
        assert_eq!(r.error_code(), "usage", "{}", r.json);
        assert_eq!(r.code, 2);
        assert_eq!(r.json["error"]["details"]["path"], json!(art));
        still_there();
    };
    let echo = echo_bin();
    // the working directory is inside the artifacts directory
    let mut launch = vec!["--cwd".to_string(), art.join("sub").display().to_string()];
    launch.extend(["--".to_string(), path_str(&echo).to_string()]);
    let f = t.write("cwd", launch, json!([{"sleep_ms": 1}]));
    refused(t.test(&[&f], &[]));
    // it is the artifacts directory itself
    let mut launch = vec!["--cwd".to_string(), art.display().to_string()];
    launch.extend(["--".to_string(), path_str(&echo).to_string()]);
    let f = t.write("cwd2", launch, json!([{"sleep_ms": 1}]));
    refused(t.test(&[&f], &[]));
    // the program is a path that leads into it
    let launch = ["--cwd", path_str(art), "--", "./sub/app"]
        .map(String::from)
        .to_vec();
    let f = t.write("prog", launch, json!([{"sleep_ms": 1}]));
    refused(t.test(&[&f], &[]));
    t.assert_clean();

    // a program that is a bare name (looked up in PATH) is not checked, and a working directory
    // outside is fine: the run goes on, and clears the stale file as usual
    let outside = t.dir.path().join("work");
    std::fs::create_dir(&outside).unwrap();
    let path = format!(
        "{}:{}",
        echo.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let name = echo.file_name().unwrap().to_str().unwrap();
    let launch = ["--cwd", path_str(&outside), "--", name, "--title", &t.title]
        .map(String::from)
        .to_vec();
    let f = t.write("path", launch, json!([{"sleep_ms": 100}]));
    let r = t.test(&[&f], &[("PATH", &path)]);
    assert!(r.ok(), "{}", r.json);
    assert!(!art.join("stale.txt").exists());
    t.assert_clean();
}
