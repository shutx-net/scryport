//! `compare EXPECTED ACTUAL` (doc/phase3.md §5, §7.2): compares two PNG files; needs no session.
//!
//! [`mismatch_error`] and [`stats_fields`] are shared with the scenario runner, so a mismatch
//! reads the same wherever it is reported.
use super::absolute;
use super::error::{CliError, ErrorCode};
use super::runner::resolve_lenient;
use crate::visual::diff::{self, Comparison, Options, Stats};
use crate::visual::image::load_png;
use crate::x11::capture::{self, Rect};
use serde_json::{Map, Value, json};
use std::path::Path;

pub struct Opts<'a> {
    pub expected: &'a Path,
    pub actual: &'a Path,
    pub threshold: u8,
    pub max_diff_pixels: u64,
    pub masks: &'a [Rect],
    pub diff: Option<&'a Path>,
}

fn path_value(p: &Path) -> Value {
    json!(p.display().to_string())
}

/// The measurements of `s` and the values that were used to judge them: `width`, `height`,
/// `diff_pixels`, `max_delta`, `bbox`, `threshold`, `max_diff_pixels` (doc/phase3.md §5.3).
pub fn stats_fields(s: &Stats, opts: &Options) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("width".into(), json!(s.width));
    m.insert("height".into(), json!(s.height));
    m.insert("diff_pixels".into(), json!(s.diff_pixels));
    m.insert("max_delta".into(), json!(s.max_delta));
    m.insert(
        "bbox".into(),
        s.bbox.as_ref().map_or(Value::Null, diff::rect_json),
    );
    m.insert("threshold".into(), json!(opts.threshold));
    m.insert("max_diff_pixels".into(), json!(opts.max_diff_pixels));
    m
}

/// The `image_mismatch` error for a comparison that did not match (doc/phase3.md §7.2).
/// `diff` is the diff image that was written, if any. `details` holds `reason` (`pixels` or
/// `size`), `expected`, `actual`, the fields of [`stats_fields`] or, for a size mismatch,
/// `expected_size` and `actual_size`, and `diff`.
pub fn mismatch_error(
    expected: &Path,
    actual: &Path,
    c: &Comparison,
    opts: &Options,
    diff: Option<&Path>,
) -> CliError {
    let mut d = Map::new();
    let (message, hint) = match c {
        Comparison::SizeMismatch {
            expected: e,
            actual: a,
        } => {
            d.insert("reason".into(), json!("size"));
            d.insert("expected".into(), path_value(expected));
            d.insert("actual".into(), path_value(actual));
            d.insert("expected_size".into(), json!({"width": e.0, "height": e.1}));
            d.insert("actual_size".into(), json!({"width": a.0, "height": a.1}));
            (
                format!(
                    "image sizes differ: expected {}x{}, actual {}x{}",
                    e.0, e.1, a.0, a.1
                ),
                "the images come from different screen or window sizes".to_string(),
            )
        }
        Comparison::Compared(s) => {
            d.insert("reason".into(), json!("pixels"));
            d.insert("expected".into(), path_value(expected));
            d.insert("actual".into(), path_value(actual));
            d.extend(stats_fields(s, opts));
            (
                format!(
                    "{} pixels differ (at most {} allowed)",
                    s.diff_pixels, opts.max_diff_pixels
                ),
                match diff {
                    Some(p) => format!("see where in the diff image: {}", p.display()),
                    None => "pass --diff PATH to get an image of the differences".to_string(),
                },
            )
        }
    };
    d.insert("diff".into(), diff.map_or(Value::Null, path_value));
    CliError::new(ErrorCode::ImageMismatch, message)
        .hint(hint)
        .details(Value::Object(d))
}

/// Whether `a` and `b` are one file: the same place once symlinks are resolved (the file need not
/// exist yet, only its directory), or two names of one file.
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if resolve_lenient(a) == resolve_lenient(b) {
        return true;
    }
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => (x.dev(), x.ino()) == (y.dev(), y.ino()),
        _ => false,
    }
}

pub fn run(o: &Opts) -> Result<Map<String, Value>, CliError> {
    let expected_path = absolute(o.expected)?;
    let actual_path = absolute(o.actual)?;
    let diff_path = o.diff.map(absolute).transpose()?;
    if let Some(p) = &diff_path {
        let parent = p.parent().unwrap_or(Path::new("/"));
        if !parent.is_dir() {
            return Err(CliError::usage(format!(
                "the directory for --diff does not exist: {}",
                parent.display()
            ))
            .details(json!({"path": path_value(p), "reason": "no_such_directory"})));
        }
    }
    if let Some(p) = &diff_path
        && let Some((name, input)) = [("EXPECTED", &expected_path), ("ACTUAL", &actual_path)]
            .into_iter()
            .find(|(_, input)| same_file(p, input))
    {
        return Err(CliError::usage(format!(
            "--diff {} is the same file as {name}; the diff image would overwrite it",
            p.display()
        ))
        .hint("choose another path for --diff; nothing was written")
        .details(json!({
            "path": path_value(p),
            "reason": "diff_is_input",
            "input": path_value(input),
        })));
    }
    let expected = load_png(&expected_path)?;
    let actual = load_png(&actual_path)?;
    let opts = Options {
        threshold: o.threshold,
        max_diff_pixels: o.max_diff_pixels,
        masks: o.masks.to_vec(),
    };
    let comparison = diff::compare(&expected, &actual, &opts);
    let mut written = None;
    if let Some(p) = &diff_path
        && let Some(img) = diff::diff_image(&expected, &actual, &opts)
    {
        capture::write_png(p, &img)?;
        written = Some(p.as_path());
    }
    match &comparison {
        Comparison::Compared(s) if comparison.matches(&opts) => {
            let mut m = Map::new();
            m.insert("expected".into(), path_value(&expected_path));
            m.insert("actual".into(), path_value(&actual_path));
            m.extend(stats_fields(s, &opts));
            m.insert("diff".into(), written.map_or(Value::Null, path_value));
            Ok(m)
        }
        _ => Err(mismatch_error(
            &expected_path,
            &actual_path,
            &comparison,
            &opts,
            written,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(diff_pixels: u64) -> Stats {
        Stats {
            width: 800,
            height: 600,
            diff_pixels,
            max_delta: 226,
            bbox: Some(Rect {
                x: 96,
                y: 96,
                width: 9,
                height: 9,
            }),
        }
    }

    #[test]
    fn pixel_mismatch_error_has_the_documented_shape() {
        let opts = Options::default();
        let c = Comparison::Compared(stats(81));
        let e = mismatch_error(
            Path::new("/w/base.png"),
            Path::new("/w/now.png"),
            &c,
            &opts,
            Some(Path::new("/w/diff.png")),
        );
        assert_eq!(e.code, ErrorCode::ImageMismatch);
        assert_eq!(e.message, "81 pixels differ (at most 0 allowed)");
        assert_eq!(
            e.hint.as_deref(),
            Some("see where in the diff image: /w/diff.png")
        );
        assert_eq!(
            e.details.unwrap(),
            json!({"reason": "pixels", "expected": "/w/base.png", "actual": "/w/now.png",
                   "width": 800, "height": 600, "diff_pixels": 81, "max_delta": 226,
                   "bbox": {"x": 96, "y": 96, "width": 9, "height": 9},
                   "threshold": 0, "max_diff_pixels": 0, "diff": "/w/diff.png"})
        );
    }

    #[test]
    fn pixel_mismatch_without_a_diff_image_asks_for_one() {
        let e = mismatch_error(
            Path::new("/a.png"),
            Path::new("/b.png"),
            &Comparison::Compared(stats(2)),
            &Options::default(),
            None,
        );
        assert_eq!(
            e.hint.as_deref(),
            Some("pass --diff PATH to get an image of the differences")
        );
        assert_eq!(e.details.unwrap()["diff"], Value::Null);
    }

    #[test]
    fn size_mismatch_error_names_both_sizes() {
        let c = Comparison::SizeMismatch {
            expected: (800, 600),
            actual: (640, 480),
        };
        let e = mismatch_error(
            Path::new("/a.png"),
            Path::new("/b.png"),
            &c,
            &Options::default(),
            None,
        );
        assert_eq!(
            e.message,
            "image sizes differ: expected 800x600, actual 640x480"
        );
        assert_eq!(
            e.hint.as_deref(),
            Some("the images come from different screen or window sizes")
        );
        let d = e.details.unwrap();
        assert_eq!(d["reason"], "size");
        assert_eq!(d["expected_size"], json!({"width": 800, "height": 600}));
        assert_eq!(d["actual_size"], json!({"width": 640, "height": 480}));
        assert_eq!(d["diff"], Value::Null);
        assert!(d.get("diff_pixels").is_none());
    }

    #[test]
    fn stats_fields_hold_the_judging_values() {
        let opts = Options {
            threshold: 3,
            max_diff_pixels: 7,
            masks: vec![],
        };
        let m = stats_fields(&stats(0), &opts);
        assert_eq!(m["threshold"], 3);
        assert_eq!(m["max_diff_pixels"], 7);
        assert_eq!(m["bbox"]["width"], 9);
    }
}
