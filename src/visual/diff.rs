//! Pixel comparison with a threshold, a tolerated number of pixels and masks, and the diff image
//! (doc/phase3.md §5.2-§5.4). Pure functions over RGBA8 images.
use crate::x11::capture::{Image, Rect};
use serde_json::{Value, json};

/// Default `threshold` and `max_diff_pixels`: an exact match. M0 showed that static screens are
/// pixel-identical within and across environments (doc/phase3.md §5.2, §13).
pub const DEFAULT_THRESHOLD: u8 = 0;
pub const DEFAULT_MAX_DIFF_PIXELS: u64 = 0;

/// What counts as a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// A pixel differs when its delta is greater than this.
    pub threshold: u8,
    /// The images match when at most this many pixels differ.
    pub max_diff_pixels: u64,
    /// Rectangles (x, y >= 0, image coordinates) that are not compared.
    pub masks: Vec<Rect>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            threshold: DEFAULT_THRESHOLD,
            max_diff_pixels: DEFAULT_MAX_DIFF_PIXELS,
            masks: Vec::new(),
        }
    }
}

/// The measurements of two images of the same size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    pub width: u32,
    pub height: u32,
    /// Unmasked pixels whose delta is greater than the threshold.
    pub diff_pixels: u64,
    /// Largest delta of an unmasked pixel (0 when there is none).
    pub max_delta: u8,
    /// Smallest rectangle around the `diff_pixels`; `None` when there are none.
    pub bbox: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comparison {
    SizeMismatch {
        expected: (u32, u32),
        actual: (u32, u32),
    },
    Compared(Stats),
}

impl Comparison {
    /// Whether the images match under `opts` (sizes equal and at most `max_diff_pixels` differ).
    pub fn matches(&self, opts: &Options) -> bool {
        match self {
            Comparison::SizeMismatch { .. } => false,
            Comparison::Compared(s) => s.diff_pixels <= opts.max_diff_pixels,
        }
    }
}

/// Largest absolute difference over the four channels of the pixels at byte offset `i`.
fn delta(expected: &[u8], actual: &[u8], i: usize) -> u8 {
    (0..4)
        .map(|c| expected[i + c].abs_diff(actual[i + c]))
        .max()
        .unwrap_or(0)
}

/// One flag per pixel, true inside a mask; `None` without masks. Masks are clipped to the image.
fn mask_bitmap(width: u32, height: u32, masks: &[Rect]) -> Option<Vec<bool>> {
    if masks.is_empty() {
        return None;
    }
    let w = width as usize;
    let mut bitmap = vec![false; w * height as usize];
    for m in masks {
        let Some((x0, y0, x1, y1)) = m.clip_to_size(width, height) else {
            continue;
        };
        for y in y0..y1 {
            bitmap[y as usize * w + x0 as usize..y as usize * w + x1 as usize].fill(true);
        }
    }
    Some(bitmap)
}

fn is_masked(bitmap: &Option<Vec<bool>>, pixel: usize) -> bool {
    bitmap.as_ref().is_some_and(|b| b[pixel])
}

/// Compare `actual` with `expected` (doc/phase3.md §5.2).
pub fn compare(expected: &Image, actual: &Image, opts: &Options) -> Comparison {
    if (expected.width, expected.height) != (actual.width, actual.height) {
        return Comparison::SizeMismatch {
            expected: (expected.width, expected.height),
            actual: (actual.width, actual.height),
        };
    }
    let (width, height) = (expected.width, expected.height);
    let masked = mask_bitmap(width, height, &opts.masks);
    let mut diff_pixels = 0u64;
    let mut max_delta = 0u8;
    // (min x, min y, max x, max y) of the differing pixels
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in 0..height {
        for x in 0..width {
            let pixel = y as usize * width as usize + x as usize;
            if is_masked(&masked, pixel) {
                continue;
            }
            let d = delta(&expected.rgba, &actual.rgba, pixel * 4);
            max_delta = max_delta.max(d);
            if d > opts.threshold {
                diff_pixels += 1;
                bounds = Some(match bounds {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }
    Comparison::Compared(Stats {
        width,
        height,
        diff_pixels,
        max_delta,
        bbox: bounds.map(|(x0, y0, x1, y1)| Rect {
            x: x0 as i32,
            y: y0 as i32,
            width: x1 - x0 + 1,
            height: y1 - y0 + 1,
        }),
    })
}

const RED: [u8; 4] = [255, 0, 0, 255];
const YELLOW: [u8; 4] = [255, 200, 0, 255];
const BLUE: [u8; 4] = [0, 0, 160, 255];

/// The diff image of doc/phase3.md §5.4, or `None` when the sizes differ or every unmasked pixel
/// is identical.
pub fn diff_image(expected: &Image, actual: &Image, opts: &Options) -> Option<Image> {
    if (expected.width, expected.height) != (actual.width, actual.height) {
        return None;
    }
    let (width, height) = (expected.width, expected.height);
    let masked = mask_bitmap(width, height, &opts.masks);
    let pixels = width as usize * height as usize;
    let mut rgba = Vec::with_capacity(pixels * 4);
    let mut any = false;
    for pixel in 0..pixels {
        let colour = if is_masked(&masked, pixel) {
            BLUE
        } else {
            let d = delta(&expected.rgba, &actual.rgba, pixel * 4);
            if d > opts.threshold {
                any = true;
                RED
            } else if d > 0 {
                any = true;
                YELLOW
            } else {
                let p = &expected.rgba[pixel * 4..pixel * 4 + 3];
                let luma =
                    (299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2])) / 1000;
                let g = (192 + luma / 4) as u8;
                [g, g, g, 255]
            }
        };
        rgba.extend_from_slice(&colour);
    }
    any.then_some(Image {
        width,
        height,
        rgba,
    })
}

/// Parse `X,Y,W,H` (the value of `--mask`): X and Y are at least 0, W and H at least 1.
pub fn parse_mask(s: &str) -> Result<Rect, String> {
    let bad = || format!("invalid mask '{s}' (expected X,Y,W,H with X,Y >= 0 and W,H >= 1)");
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    let [x, y, w, h] = parts[..] else {
        return Err(bad());
    };
    let coord = |v: &str| v.parse::<i32>().ok().filter(|n| *n >= 0).ok_or_else(bad);
    let size = |v: &str| {
        v.parse::<u32>()
            .ok()
            .filter(|n| (1..=i32::MAX as u32).contains(n))
            .ok_or_else(bad)
    };
    Ok(Rect {
        x: coord(x)?,
        y: coord(y)?,
        width: size(w)?,
        height: size(h)?,
    })
}

/// Read a mask from its `{x, y, width, height}` JSON form (same limits as [`parse_mask`]).
pub fn mask_from_json(v: &Value) -> Result<Rect, String> {
    let bad = || {
        format!(
            "invalid mask {v} (expected {{\"x\", \"y\", \"width\", \"height\"}} with x, y >= 0 and width, height >= 1)"
        )
    };
    let field = |name: &str, min: i64| {
        v.get(name)
            .and_then(Value::as_i64)
            .filter(|n| (min..=i64::from(i32::MAX)).contains(n))
            .ok_or_else(bad)
    };
    Ok(Rect {
        x: field("x", 0)? as i32,
        y: field("y", 0)? as i32,
        width: field("width", 1)? as u32,
        height: field("height", 1)? as u32,
    })
}

/// A rectangle as the `{x, y, width, height}` object used in every JSON result.
pub fn rect_json(r: &Rect) -> Value {
    json!({"x": r.x, "y": r.y, "width": r.width, "height": r.height})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Image {
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&f(x, y));
            }
        }
        Image {
            width,
            height,
            rgba,
        }
    }

    fn flat(width: u32, height: u32, c: [u8; 4]) -> Image {
        img(width, height, |_, _| c)
    }

    fn with_pixel(base: &Image, x: u32, y: u32, c: [u8; 4]) -> Image {
        let mut out = base.clone();
        let i = (y * base.width + x) as usize * 4;
        out.rgba[i..i + 4].copy_from_slice(&c);
        out
    }

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn stats(c: Comparison) -> Stats {
        match c {
            Comparison::Compared(s) => s,
            other => panic!("{other:?}"),
        }
    }

    fn pixel(i: &Image, x: u32, y: u32) -> [u8; 4] {
        let k = (y * i.width + x) as usize * 4;
        [i.rgba[k], i.rgba[k + 1], i.rgba[k + 2], i.rgba[k + 3]]
    }

    #[test]
    fn defaults_are_an_exact_match() {
        let o = Options::default();
        assert_eq!((o.threshold, o.max_diff_pixels), (0, 0));
        assert!(o.masks.is_empty());
    }

    #[test]
    fn identical_images_match() {
        let a = flat(4, 3, [1, 2, 3, 255]);
        let o = Options::default();
        let c = compare(&a, &a.clone(), &o);
        assert!(c.matches(&o));
        assert_eq!(
            stats(c),
            Stats {
                width: 4,
                height: 3,
                diff_pixels: 0,
                max_delta: 0,
                bbox: None
            }
        );
        assert_eq!(diff_image(&a, &a.clone(), &o), None);
    }

    #[test]
    fn delta_is_the_largest_channel_difference_including_alpha() {
        let a = flat(2, 1, [100, 100, 100, 255]);
        for (changed, expected) in [
            ([150, 100, 100, 255], 50),
            ([100, 60, 100, 255], 40),
            ([100, 100, 130, 255], 30),
            ([100, 100, 100, 200], 55),
        ] {
            let b = with_pixel(&a, 1, 0, changed);
            let s = stats(compare(&a, &b, &Options::default()));
            assert_eq!((s.diff_pixels, s.max_delta), (1, expected), "{changed:?}");
            assert_eq!(s.bbox, Some(rect(1, 0, 1, 1)));
        }
    }

    #[test]
    fn threshold_decides_which_pixels_differ_but_max_delta_is_always_reported() {
        let a = flat(3, 3, [0, 0, 0, 255]);
        let b = with_pixel(&a, 1, 1, [50, 0, 0, 255]);
        let at = |t| {
            let o = Options {
                threshold: t,
                ..Options::default()
            };
            (stats(compare(&a, &b, &o)), o)
        };
        let (s, o) = at(50);
        assert_eq!((s.diff_pixels, s.max_delta, s.bbox), (0, 50, None));
        assert!(compare(&a, &b, &o).matches(&o));
        let (s, o) = at(49);
        assert_eq!((s.diff_pixels, s.max_delta), (1, 50));
        assert!(!compare(&a, &b, &o).matches(&o));
    }

    #[test]
    fn max_diff_pixels_tolerates_a_number_of_pixels() {
        let a = flat(3, 3, [0, 0, 0, 255]);
        let b = with_pixel(&with_pixel(&a, 0, 0, [9, 9, 9, 255]), 2, 2, [9, 9, 9, 255]);
        let s = stats(compare(&a, &b, &Options::default()));
        assert_eq!(s.diff_pixels, 2);
        assert_eq!(s.bbox, Some(rect(0, 0, 3, 3)));
        let with = |n| Options {
            max_diff_pixels: n,
            ..Options::default()
        };
        let c = compare(&a, &b, &with(1));
        assert!(!c.matches(&with(1)));
        assert!(c.matches(&with(2)));
    }

    #[test]
    fn size_mismatch_never_matches() {
        let a = flat(4, 3, [0, 0, 0, 255]);
        let b = flat(3, 4, [0, 0, 0, 255]);
        let o = Options {
            threshold: 255,
            max_diff_pixels: u64::MAX,
            masks: vec![rect(0, 0, 100, 100)],
        };
        let c = compare(&a, &b, &o);
        assert_eq!(
            c,
            Comparison::SizeMismatch {
                expected: (4, 3),
                actual: (3, 4)
            }
        );
        assert!(!c.matches(&o));
        assert_eq!(diff_image(&a, &b, &o), None);
    }

    #[test]
    fn masked_pixels_are_not_compared() {
        let a = flat(6, 4, [0, 0, 0, 255]);
        let b = with_pixel(
            &with_pixel(&a, 1, 1, [200, 0, 0, 255]),
            5,
            3,
            [30, 0, 0, 255],
        );
        let o = Options {
            masks: vec![rect(1, 1, 1, 1)],
            ..Options::default()
        };
        let s = stats(compare(&a, &b, &o));
        // only the pixel outside the mask counts, also for max_delta and bbox
        assert_eq!(
            (s.diff_pixels, s.max_delta, s.bbox),
            (1, 30, Some(rect(5, 3, 1, 1)))
        );
        let both = Options {
            masks: vec![rect(1, 1, 1, 1), rect(4, 2, 2, 2)],
            ..Options::default()
        };
        let s = stats(compare(&a, &b, &both));
        assert_eq!((s.diff_pixels, s.max_delta, s.bbox), (0, 0, None));
        assert!(compare(&a, &b, &both).matches(&both));
    }

    #[test]
    fn a_mask_hanging_over_the_edge_covers_only_the_inside() {
        let a = flat(4, 4, [0, 0, 0, 255]);
        let b = with_pixel(&with_pixel(&a, 3, 3, [9, 0, 0, 255]), 0, 0, [9, 0, 0, 255]);
        let o = Options {
            masks: vec![rect(2, 2, 100, 100)],
            ..Options::default()
        };
        let s = stats(compare(&a, &b, &o));
        assert_eq!((s.diff_pixels, s.bbox), (1, Some(rect(0, 0, 1, 1))));
        // entirely outside: no effect
        let o = Options {
            masks: vec![rect(10, 10, 5, 5), rect(0, 100, 1, 1)],
            ..Options::default()
        };
        assert_eq!(stats(compare(&a, &b, &o)).diff_pixels, 2);
        // huge values do not overflow
        let o = Options {
            masks: vec![
                rect(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
                rect(3, 3, u32::MAX, u32::MAX),
            ],
            ..Options::default()
        };
        assert_eq!(stats(compare(&a, &b, &o)).diff_pixels, 1);
    }

    #[test]
    fn bbox_surrounds_all_differing_pixels() {
        let a = flat(10, 10, [0, 0, 0, 255]);
        let b = with_pixel(&with_pixel(&a, 2, 7, [1, 0, 0, 255]), 6, 3, [1, 0, 0, 255]);
        let s = stats(compare(&a, &b, &Options::default()));
        assert_eq!(s.bbox, Some(rect(2, 3, 5, 5)));
    }

    #[test]
    fn diff_image_colours() {
        let a = img(5, 1, |x, _| match x {
            0 => [0, 0, 0, 255],
            1 => [255, 255, 255, 255],
            _ => [100, 100, 100, 255],
        });
        // pixel 2: delta 10 (> threshold 5: red); pixel 3: delta 3 (<= 5: yellow);
        // pixel 4: masked although it differs.
        let b = with_pixel(
            &with_pixel(
                &with_pixel(&a, 2, 0, [110, 100, 100, 255]),
                3,
                0,
                [100, 103, 100, 255],
            ),
            4,
            0,
            [0, 0, 0, 255],
        );
        let o = Options {
            threshold: 5,
            max_diff_pixels: 0,
            masks: vec![rect(4, 0, 1, 1)],
        };
        let d = diff_image(&a, &b, &o).unwrap();
        assert_eq!((d.width, d.height), (5, 1));
        // grey 192 + L / 4 with L the luminance of the expected pixel
        assert_eq!(pixel(&d, 0, 0), [192, 192, 192, 255]);
        assert_eq!(pixel(&d, 1, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&d, 2, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&d, 3, 0), [255, 200, 0, 255]);
        assert_eq!(pixel(&d, 4, 0), [0, 0, 160, 255]);
    }

    #[test]
    fn grey_uses_integer_luminance_of_the_expected_pixel() {
        let a = flat(2, 1, [255, 0, 0, 255]);
        let b = with_pixel(&a, 1, 0, [255, 0, 1, 255]);
        let d = diff_image(&a, &b, &Options::default()).unwrap();
        // L = (299 * 255) / 1000 = 76; 192 + 76 / 4 = 211
        assert_eq!(pixel(&d, 0, 0), [211, 211, 211, 255]);
        assert_eq!(pixel(&d, 1, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn diff_image_is_none_when_only_masked_pixels_differ() {
        let a = flat(3, 3, [5, 5, 5, 255]);
        let b = with_pixel(&a, 1, 1, [99, 5, 5, 255]);
        let o = Options {
            masks: vec![rect(1, 1, 1, 1)],
            ..Options::default()
        };
        assert_eq!(diff_image(&a, &b, &o), None);
        assert!(compare(&a, &b, &o).matches(&o));
    }

    #[test]
    fn diff_image_exists_for_a_tolerated_difference() {
        let a = flat(2, 2, [5, 5, 5, 255]);
        let b = with_pixel(&a, 0, 1, [6, 5, 5, 255]);
        let o = Options {
            threshold: 1,
            ..Options::default()
        };
        let d = diff_image(&a, &b, &o).unwrap();
        assert_eq!(pixel(&d, 0, 1), [255, 200, 0, 255]);
        assert!(compare(&a, &b, &o).matches(&o));
    }

    #[test]
    fn parse_mask_accepts_and_rejects() {
        assert_eq!(parse_mask("1,2,3,4"), Ok(rect(1, 2, 3, 4)));
        assert_eq!(parse_mask(" 0, 0 ,1,1 "), Ok(rect(0, 0, 1, 1)));
        for bad in [
            "",
            "1,2,3",
            "1,2,3,4,5",
            "-1,0,1,1",
            "0,-1,1,1",
            "0,0,0,1",
            "0,0,1,0",
            "a,0,1,1",
            "0,0,1.5,1",
            "0,0,-1,1",
            "0,0,4294967296,1",
        ] {
            assert!(parse_mask(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mask_json_round_trip_and_limits() {
        let r = rect(3, 4, 5, 6);
        assert_eq!(mask_from_json(&rect_json(&r)), Ok(r));
        assert_eq!(
            rect_json(&r),
            json!({"x": 3, "y": 4, "width": 5, "height": 6})
        );
        for bad in [
            json!({"x": -1, "y": 0, "width": 1, "height": 1}),
            json!({"x": 0, "y": 0, "width": 0, "height": 1}),
            json!({"x": 0, "y": 0, "width": 1}),
            json!({"x": 0.5, "y": 0, "width": 1, "height": 1}),
            json!({"x": "0", "y": 0, "width": 1, "height": 1}),
            json!([0, 0, 1, 1]),
            json!(null),
        ] {
            assert!(mask_from_json(&bad).is_err(), "{bad}");
        }
    }
}
