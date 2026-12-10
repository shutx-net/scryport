//! `compare` and `wait stable --mask` (doc/phase3.md P3-A1 and the `wait stable` half of P3-A3).
//!
//! The synthetic tests write PNGs and need no display; the echo tests launch the fixture on an
//! 800x600 screen.
mod common;
mod p2_support;
mod p3_support;

use common::{Harness, Run};
use p3_support::{read_png, run, run_without_session, write_png};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GREY: [u8; 4] = [30, 30, 30, 255];

struct Dir(tempfile::TempDir);

impl Dir {
    fn new() -> Dir {
        Dir(tempfile::Builder::new()
            .prefix("spcmp")
            .tempdir_in("/tmp")
            .unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// A 4x3 grey image, with `changes` applied: (x, y, colour).
    fn image(&self, name: &str, changes: &[(u32, u32, [u8; 4])]) -> PathBuf {
        let p = self.path(name);
        write_png(&p, 4, 3, |x, y| {
            changes
                .iter()
                .find(|(cx, cy, _)| (*cx, *cy) == (x, y))
                .map_or(GREY, |c| c.2)
        });
        p
    }

    /// `compare EXPECTED ACTUAL extra...` without a session.
    fn compare(&self, expected: &Path, actual: &Path, extra: &[&str]) -> Run {
        let mut args = vec![
            "compare",
            expected.to_str().unwrap(),
            actual.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        run_without_session(self.0.path(), &args, &[])
    }
}

fn assert_mismatch(r: &Run) -> &Value {
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "image_mismatch", "{}", r.json);
    assert_eq!(r.code, 6, "{}", r.json);
    &r.json["error"]["details"]
}

fn assert_usage(r: &Run, reason: &str) {
    assert!(!r.ok(), "{}", r.json);
    assert_eq!(r.error_code(), "usage", "{}", r.json);
    assert_eq!(r.code, 2);
    assert_eq!(r.json["error"]["details"]["reason"], reason, "{}", r.json);
}

#[test]
fn identical_images_match() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let b = d.image("b.png", &[]);
    let diff = d.path("diff.png");
    let r = d.compare(&a, &b, &["--diff", diff.to_str().unwrap()]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.code, 0);
    assert_eq!(
        r.json,
        json!({"ok": true, "expected": a.to_str().unwrap(), "actual": b.to_str().unwrap(),
               "width": 4, "height": 3, "diff_pixels": 0, "max_delta": 0, "bbox": null,
               "threshold": 0, "max_diff_pixels": 0, "diff": null})
    );
    assert!(!diff.exists(), "no diff image for identical images");
}

#[test]
fn an_identical_pair_leaves_an_existing_diff_file_alone() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let diff = d.path("diff.png");
    std::fs::write(&diff, "keep me").unwrap();
    let r = d.compare(&a, &a, &["--diff", diff.to_str().unwrap()]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["diff"], Value::Null);
    assert_eq!(std::fs::read_to_string(&diff).unwrap(), "keep me");
}

#[test]
fn one_pixel_off_is_an_image_mismatch_with_exit_code_6() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let b = d.image("b.png", &[(2, 1, [80, 30, 30, 255])]);
    let r = d.compare(&a, &b, &[]);
    let det = assert_mismatch(&r);
    assert_eq!(det["reason"], "pixels");
    assert_eq!(det["expected"], a.to_str().unwrap());
    assert_eq!(det["actual"], b.to_str().unwrap());
    assert_eq!(
        (det["width"].as_u64(), det["height"].as_u64()),
        (Some(4), Some(3))
    );
    assert_eq!(det["diff_pixels"], 1);
    assert_eq!(det["max_delta"], 50);
    assert_eq!(
        det["bbox"],
        json!({"x": 2, "y": 1, "width": 1, "height": 1})
    );
    assert_eq!(
        (det["threshold"].as_u64(), det["max_diff_pixels"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(det["diff"], Value::Null);
    assert_eq!(
        r.json["error"]["message"],
        "1 pixels differ (at most 0 allowed)"
    );
    assert_eq!(
        r.json["error"]["hint"],
        "pass --diff PATH to get an image of the differences"
    );
}

#[test]
fn threshold_max_diff_pixels_and_masks_decide_the_match() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let b = d.image("b.png", &[(2, 1, [80, 30, 30, 255])]);

    let r = d.compare(&a, &b, &["--threshold", "50"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(
        (r.json["diff_pixels"].as_u64(), r.json["max_delta"].as_u64()),
        (Some(0), Some(50))
    );
    assert_eq!(r.json["bbox"], Value::Null);
    assert_eq!(r.json["threshold"], 50);

    let r = d.compare(&a, &b, &["--threshold", "49"]);
    let det = assert_mismatch(&r);
    assert_eq!(
        (det["diff_pixels"].as_u64(), det["max_delta"].as_u64()),
        (Some(1), Some(50))
    );

    let r = d.compare(&a, &b, &["--max-diff-pixels", "1"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["diff_pixels"], 1);
    assert_eq!(r.json["max_diff_pixels"], 1);

    // a mask over the changed pixel; masks hanging over the image edge are fine
    let r = d.compare(&a, &b, &["--mask", "2,1,1,1"]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(
        (r.json["diff_pixels"].as_u64(), r.json["max_delta"].as_u64()),
        (Some(0), Some(0))
    );
    let r = d.compare(&a, &b, &["--mask", "0,0,1,1", "--mask", "1,1,100,100"]);
    assert!(r.ok(), "{}", r.json);
    // a mask elsewhere does not hide it
    let r = d.compare(&a, &b, &["--mask", "0,0,2,3"]);
    assert_mismatch(&r);
}

#[test]
fn the_diff_image_uses_the_documented_colours() {
    let d = Dir::new();
    // expected: (0,0) black, (1,0) white, (2,0) the default grey, (3,0) the default grey
    let expected = d.path("expected.png");
    write_png(&expected, 4, 2, |x, y| match (x, y) {
        (0, _) => [0, 0, 0, 255],
        (1, _) => [255, 255, 255, 255],
        _ => GREY,
    });
    // row 0 identical except (2,0) off by 10 and (3,0) off by 3; (0,1) off by 200, inside a mask
    let actual = d.path("actual.png");
    write_png(&actual, 4, 2, |x, y| match (x, y) {
        (2, 0) => [40, 30, 30, 255],
        (3, 0) => [30, 33, 30, 255],
        (0, 1) => [200, 0, 0, 255],
        (0, _) => [0, 0, 0, 255],
        (1, _) => [255, 255, 255, 255],
        _ => GREY,
    });
    let diff = d.path("diff.png");
    let r = d.compare(
        &expected,
        &actual,
        &[
            "--threshold",
            "5",
            "--mask",
            "0,1,1,1",
            "--diff",
            diff.to_str().unwrap(),
        ],
    );
    let det = assert_mismatch(&r);
    assert_eq!(
        (det["diff_pixels"].as_u64(), det["max_delta"].as_u64()),
        (Some(1), Some(10))
    );
    assert_eq!(det["diff"], diff.to_str().unwrap());
    assert_eq!(
        r.json["error"]["hint"],
        format!("see where in the diff image: {}", diff.display())
    );
    let (w, h, px) = read_png(&diff);
    assert_eq!((w, h), (4, 2));
    let at = |x: usize, y: usize| px[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].to_vec();
    // matching pixels: grey 192 + L / 4 of the expected pixel
    assert_eq!(at(0, 0), [192, 192, 192, 255]);
    assert_eq!(at(1, 0), [255, 255, 255, 255]);
    assert_eq!(at(2, 0), [255, 0, 0, 255], "delta 10 > threshold 5 is red");
    assert_eq!(
        at(3, 0),
        [255, 200, 0, 255],
        "delta 3 <= threshold 5 is yellow"
    );
    assert_eq!(at(0, 1), [0, 0, 160, 255], "inside the mask is blue");
    // (30*299 + 30*587 + 30*114) / 1000 = 30; 192 + 30 / 4 = 199
    assert_eq!(at(2, 1), [199, 199, 199, 255]);
}

#[test]
fn a_tolerated_difference_still_writes_the_diff_image() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let b = d.image("b.png", &[(0, 0, [31, 30, 30, 255])]);
    let diff = d.path("diff.png");
    let r = d.compare(
        &a,
        &b,
        &["--threshold", "1", "--diff", diff.to_str().unwrap()],
    );
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["diff"], diff.to_str().unwrap());
    let (_, _, px) = read_png(&diff);
    assert_eq!(px[..4], [255, 200, 0, 255]);
}

#[test]
fn different_sizes_are_a_size_mismatch_without_a_diff_image() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let b = d.path("b.png");
    write_png(&b, 5, 3, |_, _| GREY);
    let diff = d.path("diff.png");
    let r = d.compare(&a, &b, &["--diff", diff.to_str().unwrap()]);
    let det = assert_mismatch(&r);
    assert_eq!(det["reason"], "size");
    assert_eq!(det["expected_size"], json!({"width": 4, "height": 3}));
    assert_eq!(det["actual_size"], json!({"width": 5, "height": 3}));
    assert_eq!(det["diff"], Value::Null);
    assert!(!diff.exists());
    assert_eq!(
        r.json["error"]["message"],
        "image sizes differ: expected 4x3, actual 5x3"
    );
    // the tolerances never excuse a size mismatch
    let r = d.compare(&a, &b, &["--threshold", "255", "--max-diff-pixels", "1000"]);
    assert_eq!(assert_mismatch(&r)["reason"], "size");
}

#[test]
fn unusable_input_is_a_usage_error() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let missing = d.path("missing.png");
    let r = d.compare(&a, &missing, &[]);
    assert_usage(&r, "not_found");
    assert_eq!(
        r.json["error"]["details"]["path"],
        missing.to_str().unwrap()
    );
    assert!(
        r.json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("missing.png")
    );
    assert_usage(&d.compare(&missing, &a, &[]), "not_found");

    let text = d.path("text.png");
    std::fs::write(&text, "not a png").unwrap();
    let r = d.compare(&a, &text, &[]);
    assert_usage(&r, "decode");
    assert_eq!(r.json["error"]["details"]["path"], text.to_str().unwrap());

    // the --diff directory must exist, also when the images would match
    let r = d.compare(
        &a,
        &a,
        &["--diff", d.path("nodir/diff.png").to_str().unwrap()],
    );
    assert_usage(&r, "no_such_directory");
}

#[test]
fn oversized_images_are_refused() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    // 2^13 x (2^13 + 1) one-bit grey pixels: more than 2^26, a few KiB on disk
    let big = d.path("big.png");
    let (w, h) = (1u32 << 13, (1u32 << 13) + 1);
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&big).unwrap()),
        w,
        h,
    );
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::One);
    let mut sw = enc.write_header().unwrap().into_stream_writer().unwrap();
    let row = vec![0u8; (w / 8) as usize];
    for _ in 0..h {
        std::io::Write::write_all(&mut sw, &row).unwrap();
    }
    sw.finish().unwrap();
    assert_usage(&d.compare(&a, &big, &[]), "too_large");
}

#[test]
fn argument_errors_are_usage_errors() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    for extra in [
        &["--threshold", "256"][..],
        &["--mask", "1,2,3"],
        &["--mask", "0,0,0,5"],
        &["--max-diff-pixels", "-1"],
    ] {
        let r = d.compare(&a, &a, extra);
        assert!(!r.ok(), "{extra:?}: {}", r.json);
        assert_eq!(r.error_code(), "usage");
        assert_eq!(r.code, 2);
    }
}

#[test]
fn an_rgb_png_equals_its_rgba_twin() {
    let d = Dir::new();
    let rgba = d.image("rgba.png", &[(1, 1, [200, 100, 50, 255])]);
    let rgb = d.path("rgb.png");
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&rgb).unwrap()),
        4,
        3,
    );
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    let mut data = Vec::new();
    for y in 0..3 {
        for x in 0..4 {
            data.extend_from_slice(&if (x, y) == (1, 1) {
                [200, 100, 50]
            } else {
                [30, 30, 30]
            });
        }
    }
    w.write_image_data(&data).unwrap();
    w.finish().unwrap();
    let r = d.compare(&rgb, &rgba, &[]);
    assert!(r.ok(), "{}", r.json);
    assert_eq!(r.json["diff_pixels"], 0);
    let r = d.compare(&rgba, &rgb, &[]);
    assert!(r.ok(), "{}", r.json);
}

#[test]
fn compare_does_not_look_at_the_session_name() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let args = ["compare", a.to_str().unwrap(), a.to_str().unwrap()];
    let r = run_without_session(
        d.0.path(),
        &args,
        &[("SCRYPORT_SESSION", "not a valid/name")],
    );
    assert!(r.ok(), "{}", r.json);
    // a relative path is resolved against the working directory and reported as absolute
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_scryport"));
    let out = c
        .args(["compare", "a.png", "a.png"])
        .current_dir(d.0.path())
        .env("XDG_RUNTIME_DIR", d.0.path())
        .env_remove("SCRYPORT_SESSION")
        .output()
        .unwrap();
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["expected"], a.to_str().unwrap());
}

// ---- against the echo fixture -------------------------------------------------------------

fn launch_echo(h: &Harness, echo_args: &[&str]) {
    h.launch_echo_with(&["--width", "800", "--height", "600"], echo_args);
}

fn screenshot(h: &Harness, path: &Path) {
    let r = run(h, &["screenshot", "--output", path.to_str().unwrap()]);
    assert!(r.ok(), "screenshot failed: {}", r.json);
}

#[test]
fn compare_finds_the_click_marker_in_echo_screenshots() {
    let h = Harness::new("cmpclick");
    launch_echo(&h, &[]);
    let d = Dir::new();
    assert!(run(&h, &["wait", "stable"]).ok());
    let before = d.path("before.png");
    screenshot(&h, &before);
    assert!(run(&h, &["click", "100", "100"]).ok());
    assert!(run(&h, &["wait", "stable"]).ok());
    let after = d.path("after.png");
    screenshot(&h, &after);

    let diff = d.path("diff.png");
    let r = d.compare(&before, &after, &["--diff", diff.to_str().unwrap()]);
    let det = assert_mismatch(&r);
    assert_eq!(det["reason"], "pixels");
    assert_eq!(
        det["bbox"],
        json!({"x": 96, "y": 96, "width": 9, "height": 9})
    );
    assert_eq!(det["diff_pixels"], 81);
    assert_eq!(
        (det["width"].as_u64(), det["height"].as_u64()),
        (Some(800), Some(600))
    );
    let (w, hgt, _) = read_png(&diff);
    assert_eq!((w, hgt), (800, 600));

    // masking the marker's rectangle makes the two screenshots equal
    let r = d.compare(&before, &after, &["--mask", "96,96,9,9"]);
    assert!(r.ok(), "{}", r.json);
    // and so does a screenshot of the unchanged screen compared with itself
    let again = d.path("again.png");
    screenshot(&h, &again);
    let r = d.compare(&after, &again, &[]);
    assert!(r.ok(), "{}", r.json);
}

fn wait_for_echo(h: &Harness) {
    assert!(
        common::wait_until(Duration::from_secs(5), || h
            .echo_events()
            .iter()
            .any(|e| e["event"] == "ready")),
        "echo never drew its window"
    );
}

#[test]
fn wait_stable_ignores_masked_pixels() {
    let h = Harness::new("stabmask");
    launch_echo(&h, &["--animate"]);
    wait_for_echo(&h);

    // the whole 640x480 window is masked: the rest of the screen is static
    let r = run(&h, &["wait", "stable", "--mask", "0,0,640,480"]);
    assert!(r.ok(), "{}", r.json);
    assert!(r.json["elapsed_ms"].as_u64().unwrap() >= 300, "{}", r.json);

    // several masks that together cover the window work too
    let r = run(
        &h,
        &[
            "wait",
            "stable",
            "--mask",
            "0,0,320,480",
            "--mask",
            "320,0,320,480",
        ],
    );
    assert!(r.ok(), "{}", r.json);

    // without a mask the animation keeps the screen from settling, as before
    let r = run(&h, &["--timeout", "1500", "wait", "stable"]);
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert_eq!(r.code, 4);

    // a mask over only half of the window is not enough
    let r = run(
        &h,
        &[
            "--timeout",
            "1500",
            "wait",
            "stable",
            "--mask",
            "0,0,320,480",
        ],
    );
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
    assert_eq!(r.code, 4);
}

#[test]
fn wait_stable_masks_are_relative_to_the_window_with_window() {
    let h = Harness::new("stabwin");
    launch_echo(&h, &["--animate"]);
    wait_for_echo(&h);
    let id = h.cmd(&["status"]).json["window"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // the window is 640x480; the mask is in the window's own coordinates
    let r = run(
        &h,
        &["wait", "stable", "--window", &id, "--mask", "0,0,640,480"],
    );
    assert!(r.ok(), "{}", r.json);
    let r = run(
        &h,
        &[
            "--timeout",
            "1500",
            "wait",
            "stable",
            "--window",
            &id,
            "--mask",
            "0,0,100,100",
        ],
    );
    assert_eq!(r.error_code(), "timeout", "{}", r.json);
}

#[test]
fn wait_stable_without_masks_still_works_on_a_static_screen() {
    let h = Harness::new("stabplain");
    launch_echo(&h, &[]);
    let r = run(&h, &["wait", "stable"]);
    assert!(r.ok(), "{}", r.json);
    // a mask outside the screen changes nothing
    let r = run(&h, &["wait", "stable", "--mask", "5000,5000,10,10"]);
    assert!(r.ok(), "{}", r.json);
}

#[test]
fn diff_over_an_input_is_refused_and_writes_nothing() {
    let d = Dir::new();
    let a = d.image("a.png", &[]);
    let b = d.image("b.png", &[(1, 1, [255, 0, 0, 255])]);
    let (a_bytes, b_bytes) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    // a spelling with `..`, a symlink and a hard link of the inputs are the same files
    std::fs::create_dir(d.path("sub")).unwrap();
    std::os::unix::fs::symlink(&b, d.path("sub/b-link.png")).unwrap();
    std::fs::hard_link(&a, d.path("a-hard.png")).unwrap();
    let dotdot = d.path("sub/../a.png");
    let sub_b = d.path("sub/b-link.png");
    let hard = d.path("a-hard.png");
    for (diff, input) in [
        (&a, "EXPECTED"),
        (&b, "ACTUAL"),
        (&dotdot, "EXPECTED"),
        (&sub_b, "ACTUAL"),
        (&hard, "EXPECTED"),
    ] {
        let r = d.compare(&a, &b, &["--diff", diff.to_str().unwrap()]);
        assert_usage(&r, "diff_is_input");
        assert!(
            r.json["error"]["message"].as_str().unwrap().contains(input),
            "{}",
            r.json
        );
        assert_eq!(std::fs::read(&a).unwrap(), a_bytes, "{}", r.json);
        assert_eq!(std::fs::read(&b).unwrap(), b_bytes, "{}", r.json);
    }
    // the check is also made when the images would match, and a fresh path still works
    assert_usage(
        &d.compare(&a, &a, &["--diff", a.to_str().unwrap()]),
        "diff_is_input",
    );
    let fresh = d.path("diff.png");
    let r = d.compare(&a, &b, &["--diff", fresh.to_str().unwrap()]);
    assert_eq!(assert_mismatch(&r)["diff"], fresh.to_str().unwrap());
}
