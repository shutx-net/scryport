//! `expect_screenshot`, baselines and mismatch artifacts of `scryport test` (doc/phase3.md P3-A3
//! for `expect_screenshot`, P3-A5 and P3-A6).
//!
//! The scenarios run against the echo fixture (a 640x480 window at (0,0) on an 800x600 screen;
//! a click moves a 9x9 marker, a key changes the background). Every test has a private runtime
//! directory, passes `--session` explicitly and gives each `test` run an artifacts directory of
//! its own from `p3_support::artifacts_dir`.
mod common;
mod p2_support;
mod p3_support;

use common::{Harness, Run, echo_bin, path_str, procs_matching, wait_until};
use p3_support::{Artifacts, artifacts_dir, read_png, run};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One test's world: a harness, a directory for scenario files and baselines, and a counter for
/// artifacts directories.
struct T {
    h: Harness,
    dir: tempfile::TempDir,
    /// Unique window title, so that leftover processes of this test can be found.
    title: String,
}

impl T {
    fn new(tag: &str) -> T {
        let h = Harness::new(tag);
        let title = format!("t{}", h.session);
        T {
            dir: tempfile::Builder::new()
                .prefix("spvs")
                .tempdir_in("/tmp")
                .unwrap(),
            h,
            title,
        }
    }

    /// A new artifacts directory path for the run called `label`.
    fn art(&self, label: &str) -> Artifacts {
        artifacts_dir(&format!("{}-{label}", self.h.session))
    }

    /// The baselines directory of this test.
    fn baselines(&self) -> PathBuf {
        self.dir.path().join("baselines")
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

    fn write_scenario(
        &self,
        name: &str,
        launch_extra: &[&str],
        echo_args: &[&str],
        steps: Value,
    ) -> PathBuf {
        let p = self.dir.path().join(format!("{name}.json"));
        let v = json!({"scenario": 1, "name": name,
                       "launch": self.launch(launch_extra, echo_args), "steps": steps});
        std::fs::write(&p, v.to_string()).unwrap();
        p
    }

    /// A scenario `name` that launches the echo fixture and runs `steps`.
    fn scenario(&self, name: &str, steps: Value) -> PathBuf {
        self.write_scenario(name, &[], &[], steps)
    }

    /// `test FILE --artifacts <artifacts> EXTRA...` with this test's session.
    fn test(&self, file: &Path, artifacts: &Path, extra: &[&str]) -> Run {
        self.test_as(&self.h, file, artifacts, extra)
    }

    fn test_as(&self, h: &Harness, file: &Path, artifacts: &Path, extra: &[&str]) -> Run {
        let mut args = vec!["test", path_str(file), "--artifacts", path_str(artifacts)];
        args.extend_from_slice(extra);
        run(h, &args)
    }

    /// `test` with `--baselines` (this test's directory) and `extra`.
    fn test_b(&self, file: &Path, artifacts: &Path, extra: &[&str]) -> Run {
        let b = self.baselines();
        let mut args = vec!["--baselines", path_str(&b)];
        args.extend_from_slice(extra);
        self.test(file, artifacts, &args)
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

/// An `expect_screenshot` step with extra keys.
fn shot(baseline: &str, extra: Value) -> Value {
    let mut s = json!({"expect_screenshot": baseline});
    s.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    s
}

/// The base scenario: the initial screen, the screen after a click, and after a key. `after`
/// holds extra keys of the two steps that come after the click.
fn base_steps(click: (u32, u32), after: Value) -> Value {
    let (x, y) = (click.0.to_string(), click.1.to_string());
    json!([
        shot("initial.png", json!({})),
        {"run": ["click", x, y]},
        shot("clicked.png", after.clone()),
        {"run": ["key", "a"]},
        shot("key.png", after),
    ])
}

/// The result object of `test`: the stdout itself on success, `error.details` otherwise.
fn result(r: &Run) -> &Value {
    if r.ok() {
        &r.json
    } else {
        &r.json["error"]["details"]
    }
}

fn failure(r: &Run) -> &Value {
    &result(r)["scenarios"][0]["failure"]
}

fn assert_error(r: &Run, code: &str, exit: i32) {
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), code, "{}", r.json);
    assert_eq!(r.code, exit, "{}", r.json);
}

fn updated(r: &Run) -> Vec<String> {
    result(r)["scenarios"][0]["updated"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn names(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|p| {
            Path::new(p)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// Create the baselines of the base scenario with the marker at (100, 100).
fn make_baselines(t: &T, name: &str) -> PathBuf {
    let f = t.scenario(name, base_steps((100, 100), json!({})));
    let a = t.art("mk");
    let r = t.test_b(&f, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 3, "{}", r.json);
    f
}

#[test]
fn baselines_are_created_and_then_match() {
    let t = T::new("vs1");
    let f = t.scenario("echo", base_steps((100, 100), json!({})));
    let b = t.baselines();

    // missing baselines are created, with their directory
    let a = t.art("update");
    let r = t.test_b(&f, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 3);
    assert_eq!(r.json["passed"], 1);
    let want: Vec<String> = ["initial.png", "clicked.png", "key.png"]
        .iter()
        .map(|n| path_str(&b.join(n)).to_string())
        .collect();
    assert_eq!(updated(&r), want);
    for p in &want {
        let img = read_png(Path::new(p));
        assert_eq!((img.0, img.1), (800, 600), "{p}");
    }
    // the baselines differ from each other
    let bytes = |n: &str| std::fs::read(b.join(n)).unwrap();
    assert_ne!(bytes("initial.png"), bytes("clicked.png"));
    assert_ne!(bytes("clicked.png"), bytes("key.png"));
    // no capture is left behind
    assert!(!a.path.join("echo/0-initial.actual.png").exists());
    assert_eq!(std::fs::read_dir(a.path.join("echo")).unwrap().count(), 0);

    // the same scenario passes again and again, and leaves no actual file
    for i in 0..3 {
        let a = t.art(&format!("run{i}"));
        let r = t.test_b(&f, &a.path, &[]);
        assert!(r.ok(), "run {i}: {}", r.json);
        assert_eq!(r.json["updated"], 0);
        assert_eq!(r.json["scenarios"][0]["status"], "passed");
        assert_eq!(r.json["scenarios"][0]["steps"], 5);
        assert_eq!(std::fs::read_dir(a.path.join("echo")).unwrap().count(), 0);
    }

    // a second update run writes nothing and keeps the bytes
    let before: Vec<Vec<u8>> = ["initial.png", "clicked.png", "key.png"]
        .iter()
        .map(|n| bytes(n))
        .collect();
    let a = t.art("update2");
    let r = t.test_b(&f, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 0);
    assert_eq!(r.json["scenarios"][0]["updated"], json!([]));
    let after: Vec<Vec<u8>> = ["initial.png", "clicked.png", "key.png"]
        .iter()
        .map(|n| bytes(n))
        .collect();
    assert_eq!(before, after);
    t.assert_clean();
}

#[test]
fn the_same_scenario_passes_in_parallel_sessions() {
    let t = T::new("vs2");
    let f = make_baselines(&t, "echo");
    let other = t.h.sibling("vs2b");
    let (a1, a2) = (t.art("p1"), t.art("p2"));
    let (r1, r2) = std::thread::scope(|s| {
        let one = s.spawn(|| {
            t.test_as(
                &t.h,
                &f,
                &a1.path,
                &["--baselines", path_str(&t.baselines())],
            )
        });
        let two = s.spawn(|| {
            t.test_as(
                &other,
                &f,
                &a2.path,
                &["--baselines", path_str(&t.baselines())],
            )
        });
        (one.join().unwrap(), two.join().unwrap())
    });
    assert!(r1.ok(), "{}", r1.json);
    assert!(r2.ok(), "{}", r2.json);
    assert_eq!(r1.json["scenarios"][0]["status"], "passed");
    assert_eq!(r2.json["scenarios"][0]["status"], "passed");
    assert!(!other.session_dir().exists());
    t.assert_clean();
}

#[test]
fn a_changed_scenario_fails_with_artifacts_and_update_fixes_it() {
    let t = T::new("vs3");
    make_baselines(&t, "echo");
    let b = t.baselines();
    let clicked_before = std::fs::read(b.join("clicked.png")).unwrap();
    let initial_before = std::fs::read(b.join("initial.png")).unwrap();

    // the click moved: a short timeout keeps the retries of the failing step brief
    let f = t.scenario("echo", base_steps((200, 200), json!({"timeout_ms": 1500})));
    let a = t.art("fail");
    let r = t.test_b(&f, &a.path, &[]);
    assert_error(&r, "test_failed", 6);
    assert_eq!(r.json["error"]["details"]["failed"], 1);
    let sc = &r.json["error"]["details"]["scenarios"][0];
    assert_eq!(sc["status"], "failed");
    // initial.png matched, then the click, then clicked.png failed; key.png never ran
    assert_eq!(sc["steps"], 3);
    let f0 = failure(&r);
    assert_eq!(f0["step"], 2);
    assert_eq!(f0["action"], "expect_screenshot");
    let e = &f0["error"];
    assert_eq!(e["code"], "image_mismatch");
    let d = &e["details"];
    assert_eq!(d["reason"], "pixels");
    assert_eq!(d["baseline"], path_str(&b.join("clicked.png")));
    // both markers (9x9 at 100,100 and at 200,200): the box around the two
    assert_eq!(
        d["bbox"],
        json!({"x": 96, "y": 96, "width": 109, "height": 109})
    );
    assert_eq!(d["diff_pixels"], 162);
    assert_eq!(
        (d["width"].as_u64(), d["height"].as_u64()),
        (Some(800), Some(600))
    );
    assert_eq!(
        (d["threshold"].as_u64(), d["max_diff_pixels"].as_u64()),
        (Some(0), Some(0))
    );
    let dir = a.path.join("echo");
    for (key, name) in [
        ("actual", "2-clicked.actual.png"),
        ("expected", "2-clicked.expected.png"),
        ("diff", "2-clicked.diff.png"),
    ] {
        assert_eq!(d[key], path_str(&dir.join(name)), "{key}");
        assert!(dir.join(name).is_file(), "{name}");
    }
    // the expected image is a copy of the baseline; the diff has the screen's size
    assert_eq!(
        std::fs::read(dir.join("2-clicked.expected.png")).unwrap(),
        clicked_before
    );
    let diff = read_png(&dir.join("2-clicked.diff.png"));
    assert_eq!((diff.0, diff.1), (800, 600));
    let actual = read_png(&dir.join("2-clicked.actual.png"));
    assert_eq!((actual.0, actual.1), (800, 600));
    // the step before the failure left nothing, and the baselines were not touched
    assert!(!dir.join("0-initial.actual.png").exists());
    assert_eq!(
        std::fs::read(b.join("clicked.png")).unwrap(),
        clicked_before
    );
    // logs of a scenario that did not pass are kept next to the images
    let has_log = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".log"));
    assert!(has_log, "no log copied into {}", dir.display());

    // after the update the scenario passes; only the baselines that changed were written
    // (the marker is in key.png, too; initial.png has none)
    let a = t.art("fix");
    let r = t.test_b(&f, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 2);
    assert_eq!(
        names(&updated(&r)),
        ["clicked.png", "key.png"],
        "{}",
        r.json
    );
    assert_ne!(
        std::fs::read(b.join("clicked.png")).unwrap(),
        clicked_before
    );
    assert_eq!(
        std::fs::read(b.join("initial.png")).unwrap(),
        initial_before
    );
    let a = t.art("again");
    let r = t.test_b(&f, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);
    t.assert_clean();
}

#[test]
fn a_mismatch_cut_short_by_the_run_deadline_is_a_timeout_error() {
    let t = T::new("vs14");
    make_baselines(&t, "echo");
    // the click moved, and the step may retry far longer than the whole run lasts
    let f = t.scenario("echo", base_steps((200, 200), json!({"timeout_ms": 60000})));
    let a = t.art("cut");
    let r = t.test_b(&f, &a.path, &["--timeout", "4000"]);
    assert_error(&r, "timeout", 4);
    let res = result(&r);
    assert_eq!(res["scenarios"][0]["status"], "error", "{}", r.json);
    assert_eq!(
        (res["failed"].as_u64(), res["errors"].as_u64()),
        (Some(0), Some(1))
    );
    let f0 = failure(&r);
    assert_eq!(f0["step"], 2);
    assert_eq!(f0["action"], "expect_screenshot");
    assert_eq!(f0["error"]["code"], "timeout");
    // Usually the last compared capture is what the deadline cut short. When the deadline ends
    // in the middle of a capture, that capture is itself the `timeout` and nothing was cut.
    if let Some(cut) = f0["error"]["details"].get("cut_short") {
        assert_eq!(cut["code"], "image_mismatch", "{}", r.json);
        assert_eq!(cut["details"]["diff_pixels"], 162, "{}", r.json);
    }
    t.assert_clean();
}

#[test]
fn a_missing_baseline_fails_and_is_not_created() {
    let t = T::new("vs4");
    let f = t.scenario("echo", json!([shot("nope/none.png", json!({}))]));
    let b = t.baselines();
    let a = t.art("missing");
    let r = t.test_b(&f, &a.path, &[]);
    assert_error(&r, "test_failed", 6);
    let f0 = failure(&r);
    assert_eq!(f0["step"], 0);
    assert_eq!(f0["error"]["code"], "image_mismatch");
    let d = &f0["error"]["details"];
    assert_eq!(d["reason"], "baseline_missing");
    assert_eq!(d["baseline"], path_str(&b.join("nope/none.png")));
    let actual = a.path.join("echo/0-none.actual.png");
    assert_eq!(d["actual"], path_str(&actual));
    assert!(actual.is_file());
    let hint = f0["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("--update-baselines"), "{hint}");
    assert!(!b.join("nope").exists());
    assert!(!b.join("nope/none.png").exists());
    assert!(!a.path.join("echo/0-none.expected.png").exists());
    t.assert_clean();
}

#[test]
fn an_animating_window_needs_a_mask() {
    let t = T::new("vs5");
    let mask = json!([{"x": 0, "y": 0, "width": 640, "height": 480}]);
    let masked = t.write_scenario(
        "masked",
        &[],
        &["--animate"],
        json!([shot("anim.png", json!({"mask": mask}))]),
    );
    let a = t.art("m1");
    let r = t.test_b(&masked, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 1);
    let a = t.art("m2");
    let r = t.test_b(&masked, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 0);

    // without the mask the screen never settles: an error, not a mismatch
    let open = t.write_scenario(
        "open",
        &[],
        &["--animate"],
        json!([shot("anim.png", json!({"timeout_ms": 1500}))]),
    );
    let a = t.art("o1");
    let r = t.test_b(&open, &a.path, &[]);
    assert_error(&r, "test_error", 1);
    assert_eq!(result(&r)["scenarios"][0]["status"], "error");
    let f0 = failure(&r);
    assert_eq!(f0["step"], 0);
    assert_eq!(f0["action"], "expect_screenshot");
    assert_eq!(f0["error"]["code"], "timeout");
    assert!(f0["error"]["hint"].as_str().unwrap().contains("mask"));
    assert!(!a.path.join("open/0-anim.actual.png").exists());
    // updating cannot capture it either
    let a = t.art("o2");
    let r = t.test_b(&open, &a.path, &["--update-baselines"]);
    assert_error(&r, "test_error", 1);
    assert_eq!(failure(&r)["error"]["code"], "timeout");
    assert_eq!(result(&r)["updated"], 0);
    t.assert_clean();
}

#[test]
fn a_screenshot_is_retried_until_the_screen_matches() {
    let t = T::new("vs6");
    // the baseline: the window as it looks once shown
    let early = t.write_scenario(
        "early",
        &[],
        &["--delay-ms", "1500"],
        json!([shot("late.png", json!({}))]),
    );
    let a = t.art("base");
    let r = t.test_b(&early, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 1);

    // launched without waiting, the window appears 1.5 s later; the first captures differ
    let late = t.write_scenario(
        "late",
        &["--no-wait"],
        &["--delay-ms", "1500"],
        json!([shot("late.png", json!({"timeout_ms": 8000}))]),
    );
    let a = t.art("late");
    let r = t.test_b(&late, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["scenarios"][0]["status"], "passed");
    assert!(
        r.elapsed >= Duration::from_millis(1400),
        "passed before the window could exist: {:?}",
        r.elapsed
    );
    // a pass leaves no actual file
    assert_eq!(std::fs::read_dir(a.path.join("late")).unwrap().count(), 0);

    // the same scenario with too little time fails with the last capture
    let hasty = t.write_scenario(
        "hasty",
        &["--no-wait"],
        &["--delay-ms", "6000"],
        json!([shot("late.png", json!({"timeout_ms": 1500}))]),
    );
    let a = t.art("hasty");
    let r = t.test_b(&hasty, &a.path, &[]);
    assert_error(&r, "test_failed", 6);
    assert_eq!(failure(&r)["error"]["code"], "image_mismatch");
    assert!(a.path.join("hasty/0-late.actual.png").is_file());
    assert!(a.path.join("hasty/0-late.expected.png").is_file());
    t.assert_clean();
}

#[test]
fn max_diff_pixels_tolerates_the_two_markers() {
    let t = T::new("vs7");
    make_baselines(&t, "echo");
    // the markers at (100, 100) and (200, 200) differ in 81 + 81 pixels in each of the two
    // screens that have one
    // a run that must pass has 3000 ms for each check (doc/phase4.md §7.5); one that must fail
    // keeps 1500, so that it fails sooner
    let run_with = |max: u64, timeout_ms: u64, label: &str| {
        let f = t.scenario(
            "echo",
            base_steps(
                (200, 200),
                json!({"max_diff_pixels": max, "timeout_ms": timeout_ms}),
            ),
        );
        let a = t.art(label);
        t.test_b(&f, &a.path, &[])
    };
    let r = run_with(162, 3000, "ok");
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["scenarios"][0]["steps"], 5);
    let r = run_with(161, 1500, "bad");
    assert_error(&r, "test_failed", 6);
    let d = &failure(&r)["error"]["details"];
    assert_eq!(d["diff_pixels"], 162);
    assert_eq!(d["max_diff_pixels"], 161);
    t.assert_clean();
}

#[test]
fn threshold_and_masks_apply_to_the_comparison() {
    let t = T::new("vs8");
    make_baselines(&t, "echo");
    // masking both markers makes the moved click irrelevant
    let masks = json!([
        {"x": 90, "y": 90, "width": 30, "height": 30},
        {"x": 190, "y": 190, "width": 30, "height": 30}
    ]);
    let f = t.scenario(
        "echo",
        base_steps((200, 200), json!({"mask": masks, "timeout_ms": 3000})),
    );
    let a = t.art("masked");
    let r = t.test_b(&f, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);
    // a threshold of 255 accepts every difference
    let f = t.scenario(
        "echo",
        base_steps((200, 200), json!({"threshold": 255, "timeout_ms": 3000})),
    );
    let a = t.art("thr");
    let r = t.test_b(&f, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);
    t.assert_clean();
}

#[test]
fn a_relative_baseline_resolves_next_to_the_scenario_file() {
    let t = T::new("vs9");
    let f = t.scenario("echo", json!([shot("sub/one.png", json!({}))]));
    let next_to = t.dir.path().join("sub/one.png");
    let a = t.art("u");
    let r = t.test(&f, &a.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(updated(&r), [path_str(&next_to)]);
    assert!(next_to.is_file());
    assert!(!t.baselines().exists());
    let a = t.art("n");
    let r = t.test(&f, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);

    // an absolute baseline is used as written, whatever --baselines says
    let abs = t.dir.path().join("abs.png");
    std::fs::copy(&next_to, &abs).unwrap();
    let f2 = t.scenario("echo2", json!([shot(path_str(&abs), json!({}))]));
    let a = t.art("abs");
    let r = t.test_b(&f2, &a.path, &[]);
    assert!(r.ok(), "{}", r.json);
    t.assert_clean();
}

#[test]
fn baselines_inside_the_artifacts_directory_are_refused() {
    let t = T::new("vs10");
    let f = t.scenario("echo", json!([shot("one.png", json!({}))]));
    let art = t.art("safe");
    let keep = |p: &Path| std::fs::read(p).unwrap();
    // an artifacts directory that a previous run marked
    std::fs::create_dir_all(&art.path).unwrap();
    std::fs::write(art.path.join(".scryport-artifacts"), b"").unwrap();
    std::fs::create_dir_all(art.path.join("base")).unwrap();
    let baseline = art.path.join("base/one.png");
    std::fs::write(&baseline, b"precious").unwrap();

    // --baselines inside it
    let r = t.test(
        &f,
        &art.path,
        &["--baselines", path_str(&art.path.join("base"))],
    );
    assert_error(&r, "usage", 2);
    assert_eq!(keep(&baseline), b"precious");
    // a spelling with `..` is the same place
    let sneaky = art
        .path
        .join("..")
        .join(art.path.file_name().unwrap())
        .join("base");
    let r = t.test(&f, &art.path, &["--baselines", path_str(&sneaky)]);
    assert_error(&r, "usage", 2);
    assert_eq!(keep(&baseline), b"precious");
    // an absolute baseline path inside it, with --update-baselines
    let g = t.scenario("abs", json!([shot(path_str(&baseline), json!({}))]));
    let r = t.test(&g, &art.path, &["--update-baselines"]);
    assert_error(&r, "usage", 2);
    assert_eq!(keep(&baseline), b"precious");
    // the artifacts directory itself as the baselines directory
    let r = t.test(&f, &art.path, &["--baselines", path_str(&art.path)]);
    assert_error(&r, "usage", 2);
    assert_eq!(keep(&baseline), b"precious");
    // nothing was launched
    assert!(t.no_sessions());
}

#[test]
fn an_update_run_does_not_overwrite_a_baseline_that_another_scenario_set() {
    let t = T::new("vs12");
    // two scenarios in the same directory, which share `shared.png` but show different screens
    let a = t.scenario(
        "a-click100",
        json!([{"run": ["click", "100", "100"]}, shot("shared.png", json!({}))]),
    );
    let b = t.scenario(
        "b-click200",
        json!([
            {"run": ["click", "200", "200"]},
            shot("shared.png", json!({"timeout_ms": 1500}))
        ]),
    );
    let art = t.art("shared");
    let r = run(
        &t.h,
        &[
            "test",
            path_str(&a),
            path_str(&b),
            "--artifacts",
            path_str(&art.path),
            "--baselines",
            path_str(&t.baselines()),
            "--update-baselines",
        ],
    );
    assert_error(&r, "test_failed", 6);
    let res = result(&r);
    assert_eq!(
        (res["passed"].as_u64(), res["failed"].as_u64()),
        (Some(1), Some(1))
    );
    // only the first scenario wrote it
    assert_eq!(res["updated"], 1);
    let shared = t.baselines().join("shared.png");
    assert_eq!(res["scenarios"][0]["updated"], json!([path_str(&shared)]));
    assert_eq!(res["scenarios"][1]["updated"], json!([]));
    assert_eq!(res["scenarios"][1]["status"], "failed");
    let f = &res["scenarios"][1]["failure"];
    assert_eq!(
        (f["step"].as_u64(), f["action"].as_str()),
        (Some(1), Some("expect_screenshot"))
    );
    assert_eq!(f["error"]["code"], "image_mismatch");
    let d = &f["error"]["details"];
    assert_eq!(d["reason"], "baseline_conflict");
    assert_eq!(d["set_by"], json!({"scenario": "a-click100", "step": 1}));
    assert_eq!(d["baseline"], path_str(&shared));
    assert_eq!(d["diff_pixels"], 162);
    assert_eq!(
        d["bbox"],
        json!({"x": 96, "y": 96, "width": 109, "height": 109})
    );
    let dir = art.path.join("b-click200");
    for n in [
        "1-shared.actual.png",
        "1-shared.expected.png",
        "1-shared.diff.png",
    ] {
        assert!(dir.join(n).is_file(), "{n}");
    }
    // the baseline is still the first scenario's screen: it passes, the other one does not
    let a1 = t.art("shared-a");
    let r = t.test_b(&a, &a1.path, &[]);
    assert!(r.ok(), "{}", r.json);
    let a2 = t.art("shared-b");
    let r = t.test_b(&b, &a2.path, &[]);
    assert_error(&r, "test_failed", 6);
    assert_eq!(failure(&r)["error"]["details"]["reason"], "pixels");
    t.assert_clean();
}

#[test]
fn a_baseline_used_twice_in_one_scenario_is_set_once_and_must_match_each_time() {
    let t = T::new("vs13");
    // the same screen twice (a key that changes nothing visible is not needed: no input at all)
    let same = t.scenario(
        "same",
        json!([shot("same.png", json!({})), shot("same.png", json!({}))]),
    );
    let art = t.art("same");
    let r = t.test_b(&same, &art.path, &["--update-baselines"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["updated"], 1);
    assert_eq!(
        updated(&r),
        [path_str(&t.baselines().join("same.png")).to_string()]
    );
    let a2 = t.art("same-replay");
    assert!(t.test_b(&same, &a2.path, &[]).ok());

    // a different screen the second time is a conflict that names the first step
    let other = t.scenario(
        "other",
        json!([
            shot("back.png", json!({})),
            {"run": ["click", "100", "100"]},
            shot("back.png", json!({}))
        ]),
    );
    let a3 = t.art("conflict");
    let r = t.test_b(&other, &a3.path, &["--update-baselines"]);
    assert_error(&r, "test_failed", 6);
    let f = failure(&r);
    assert_eq!(f["step"], 2);
    let d = &f["error"]["details"];
    assert_eq!(d["reason"], "baseline_conflict");
    assert_eq!(d["set_by"], json!({"scenario": "other", "step": 0}));
    assert_eq!(result(&r)["updated"], 1);
    assert_eq!(updated(&r).len(), 1);
    // the file is the initial screen, as the first step wanted
    let a4 = t.art("conflict-replay");
    let first_only = t.scenario("first", json!([shot("back.png", json!({}))]));
    assert!(t.test_b(&first_only, &a4.path, &[]).ok());
    t.assert_clean();
}
