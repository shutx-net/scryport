//! Helpers for the Phase 3 integration tests, used as `mod common; mod p2_support; mod p3_support;`.
//!
//! Phase 3 adds exit code 6 (`image_mismatch`, `expect_mismatch`, `test_failed`; phase3 §7.4) and
//! `test_error` (1). `common::exit_code_for` and `p2_support::p2_exit_code_for` panic or
//! mis-check them, so a test that may see one of these runs its commands through [`run`] or
//! [`run_without_session`].
#![allow(
    dead_code,
    reason = "each integration-test crate uses a different subset of the shared helpers"
)]
use crate::common::{Harness, Pixels, Run};
use crate::p2_support;
use serde_json::Value;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// Exit code required by phase3 §7.4 (and phase 1 and 2) for an `error.code`.
pub fn p3_exit_code_for(code: &str) -> i32 {
    match code {
        "image_mismatch" | "expect_mismatch" | "test_failed" => 6,
        "test_error" => 1,
        other => p2_support::p2_exit_code_for(other),
    }
}

/// Run `c` and check the one-line JSON on stdout, the empty stderr and the exit code.
fn execute(mut c: Command, args: &[&str]) -> Run {
    let t = Instant::now();
    let out = c.output().unwrap();
    let elapsed = t.elapsed();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.matches('\n').count(), 1, "stdout: {stdout:?}");
    let json: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {stdout:?}"));
    assert!(json.is_object());
    assert!(
        out.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = out.status.code().expect("killed by signal");
    let expected = if json["ok"] == true {
        0
    } else {
        p3_exit_code_for(json["error"]["code"].as_str().expect("error.code"))
    };
    assert_eq!(code, expected, "exit code for {args:?}: {stdout}");
    Run {
        code,
        json,
        elapsed,
    }
}

/// Run the scryport CLI for `h`'s session; same contract as `Harness::cmd`, but with the Phase 3
/// exit codes.
pub fn run(h: &Harness, args: &[&str]) -> Run {
    run_env(h, args, &[], &[])
}

/// Like `Harness::cmd_env`, but the exit code is checked with [`p3_exit_code_for`].
pub fn run_env(h: &Harness, args: &[&str], envs: &[(&str, &str)], removes: &[&str]) -> Run {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
    c.arg("--session")
        .arg(&h.session)
        .args(args)
        .env("XDG_RUNTIME_DIR", h.rt.path())
        .env_remove("SCRYPORT_SESSION");
    for (k, v) in envs {
        c.env(k, v);
    }
    for k in removes {
        c.env_remove(k);
    }
    execute(c, args)
}

/// Run a command that must not get `--session` (`compare`, `test`): `XDG_RUNTIME_DIR` is `rt`
/// and `SCRYPORT_SESSION` is removed unless `envs` sets it.
pub fn run_without_session(rt: &Path, args: &[&str], envs: &[(&str, &str)]) -> Run {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scryport"));
    c.args(args)
        .env("XDG_RUNTIME_DIR", rt)
        .env_remove("SCRYPORT_SESSION");
    for (k, v) in envs {
        c.env(k, v);
    }
    execute(c, args)
}

/// Write an RGBA8 PNG of `width` x `height` pixels; `f(x, y)` gives each pixel.
pub fn write_png(path: &Path, width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 4]) {
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&f(x, y));
        }
    }
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    w.write_image_data(&data).unwrap();
    w.finish().unwrap();
}

/// Decode an RGBA8 PNG.
pub fn read_png(path: &Path) -> Pixels {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = dec.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

/// Where a `test` run writes its artifacts.
pub struct Artifacts {
    pub path: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

/// The artifacts directory for the test called `name` (unique per test).
///
/// With `SCRYPORT_TEST_ARTIFACTS` set it is `<that>/<name>` (`scryport test` creates it), so CI
/// can upload what a failing visual test left behind. Otherwise it is a path in a fresh
/// temporary directory under /tmp that is removed when the value is dropped. Every `test` run in
/// the Phase 3 integration tests passes `--artifacts` from this helper.
pub fn artifacts_dir(name: &str) -> Artifacts {
    match std::env::var_os("SCRYPORT_TEST_ARTIFACTS") {
        Some(base) => {
            let base = PathBuf::from(base);
            std::fs::create_dir_all(&base).unwrap();
            Artifacts {
                path: base.join(name),
                _tmp: None,
            }
        }
        None => {
            let tmp = tempfile::Builder::new()
                .prefix("spart")
                .tempdir_in("/tmp")
                .unwrap();
            Artifacts {
                path: tmp.path().join(name),
                _tmp: Some(tmp),
            }
        }
    }
}
