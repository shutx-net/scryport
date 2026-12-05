use serde_json::Value;
use std::process::{Command, Output};

fn run(args: &[&str]) -> (Output, tempfile::TempDir) {
    let xdg = tempfile::Builder::new()
        .prefix("sp")
        .tempdir_in("/tmp")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_scryport"))
        .args(args)
        .env("XDG_RUNTIME_DIR", xdg.path())
        .env_remove("SCRYPORT_SESSION")
        .output()
        .unwrap();
    (out, xdg)
}

fn one_json(out: &Output) -> Value {
    let s = String::from_utf8(out.stdout.clone()).unwrap();
    assert_eq!(s.matches('\n').count(), 1, "stdout: {s:?}");
    assert!(s.ends_with('\n'));
    serde_json::from_str(&s).unwrap()
}

#[test]
fn version() {
    let (o, _x) = run(&["version"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stderr.is_empty());
    let v = one_json(&o);
    assert_eq!(v["ok"], true);
    assert_eq!(v["version"], "0.1.0");
    assert_eq!(v["protocol"], 1);
}

#[test]
fn help_is_json() {
    let (o, _x) = run(&["--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stderr.is_empty());
    let v = one_json(&o);
    assert_eq!(v["ok"], true);
    assert!(!v["help"].as_str().unwrap().is_empty());
}

#[test]
fn usage_errors() {
    for args in [
        &["bogus"][..],
        &["click", "abc", "1"],
        &["--session", "bad/name", "status"],
        &["wait", "window", "--title", "("],
    ] {
        let (o, _x) = run(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(o.stderr.is_empty(), "{args:?}");
        let v = one_json(&o);
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["code"], "usage");
    }
}

#[test]
fn not_implemented_yet() {
    let (o, _x) = run(&["status"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(o.stderr.is_empty());
    let v = one_json(&o);
    assert_eq!(v["error"]["code"], "internal");
    assert_eq!(v["error"]["message"], "not implemented yet");
}
