//! The committed echo regression scenario against its committed baselines (doc/phase3.md §10,
//! P3-A7), and a modified copy of it that must fail.
mod common;
mod p2_support;
mod p3_support;

use common::{Harness, echo_bin, path_str};
use p3_support::{artifacts_dir, run_env};
use std::path::PathBuf;

fn visual_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/visual")
}

/// `PATH` with the directory of the echo fixture first, so that `scryport-echo` resolves.
fn path_with_echo() -> String {
    let dir = echo_bin().parent().unwrap().to_path_buf();
    let old = std::env::var("PATH").unwrap_or_default();
    format!("{}:{old}", dir.display())
}

#[test]
fn the_committed_echo_scenario_passes() {
    let h = Harness::new("vr1");
    let art = artifacts_dir(&h.session);
    let scenario = visual_dir().join("echo-basic.json");
    let path = path_with_echo();
    let r = run_env(
        &h,
        &[
            "test",
            path_str(&scenario),
            "--artifacts",
            path_str(&art.path),
        ],
        &[("PATH", &path)],
        &[],
    );
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["passed"], 1, "{}", r.json);
}

#[test]
fn a_modified_scenario_fails_against_the_committed_baselines() {
    let h = Harness::new("vr2");
    let art = artifacts_dir(&h.session);
    let tmp = tempfile::Builder::new()
        .prefix("spvr")
        .tempdir_in("/tmp")
        .unwrap();
    let text = std::fs::read_to_string(visual_dir().join("echo-basic.json")).unwrap();
    let modified = text.replace(r#"["click", "100", "100"]"#, r#"["click", "200", "200"]"#);
    assert_ne!(modified, text);
    let scenario = tmp.path().join("echo-basic.json");
    std::fs::write(&scenario, modified).unwrap();
    let path = path_with_echo();
    let baselines = visual_dir();
    let r = run_env(
        &h,
        &[
            "test",
            path_str(&scenario),
            "--baselines",
            path_str(&baselines),
            "--artifacts",
            path_str(&art.path),
        ],
        &[("PATH", &path)],
        &[],
    );
    assert_eq!(r.code, 6, "{}", r.json);
    assert_eq!(r.json["error"]["code"], "test_failed", "{}", r.json);
    let failure = &r.json["error"]["details"]["scenarios"][0]["failure"];
    assert_eq!(failure["error"]["code"], "image_mismatch", "{}", r.json);
    let diff = failure["error"]["details"]["diff"]
        .as_str()
        .expect("diff path");
    assert!(std::path::Path::new(diff).is_file(), "{diff}");
}
