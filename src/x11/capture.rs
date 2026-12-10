//! Root-window capture (spec §10): GetImage on the root window converted to opaque RGBA8.
use super::conn::X;
use crate::cli::error::CliError;
use std::io::BufWriter;
use std::path::Path;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder};

/// A rectangle in screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Intersection with `other`, `None` when empty.
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.width as i32).min(other.x + other.width as i32);
        let y1 = (self.y + self.height as i32).min(other.y + other.height as i32);
        (x1 > x0 && y1 > y0).then(|| Rect {
            x: x0,
            y: y0,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    /// The part inside a `width` x `height` image at the origin, as `(x0, y0, x1, y1)` with
    /// `x1`, `y1` exclusive; `None` when it is empty. Safe for any coordinates and sizes.
    pub fn clip_to_size(&self, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
        let x0 = i64::from(self.x).max(0);
        let y0 = i64::from(self.y).max(0);
        let x1 = (i64::from(self.x) + i64::from(self.width)).min(i64::from(width));
        let y1 = (i64::from(self.y) + i64::from(self.height)).min(i64::from(height));
        (x1 > x0 && y1 > y0).then_some((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
    }
}

/// Opaque RGBA8 image, row-major, 4 bytes per pixel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Masks {
    red: u32,
    green: u32,
    blue: u32,
}

fn channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let bits = mask.count_ones();
    let v = (pixel & mask) >> mask.trailing_zeros();
    if bits >= 8 {
        (v >> (bits - 8)) as u8
    } else {
        (v * 255 / ((1 << bits) - 1)) as u8
    }
}

/// Convert 32-bit ZPixmap data into RGBA8 with alpha 255.
fn convert(data: &[u8], little_endian: bool, m: Masks) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data.as_chunks::<4>().0 {
        let p = if little_endian {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        };
        out.extend_from_slice(&[
            channel(p, m.red),
            channel(p, m.green),
            channel(p, m.blue),
            255,
        ]);
    }
    out
}

/// Raw GetImage data with what is needed to interpret it.
struct Raw {
    data: Vec<u8>,
    little_endian: bool,
    masks: Masks,
}

fn fetch(x: &X, rect: Rect) -> Result<Raw, CliError> {
    let setup = x.conn.setup();
    let screen = &setup.roots[0];
    let format = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == screen.root_depth)
        .ok_or_else(|| {
            CliError::internal(format!("no pixmap format for depth {}", screen.root_depth))
        })?;
    if format.bits_per_pixel != 32 || format.scanline_pad != 32 {
        return Err(CliError::internal(format!(
            "unsupported pixmap format: depth {} with {} bits per pixel (pad {}); expected 32",
            format.depth, format.bits_per_pixel, format.scanline_pad
        )));
    }
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.visual_id == screen.root_visual)
        .ok_or_else(|| CliError::internal("root visual not found"))?;
    let masks = Masks {
        red: visual.red_mask,
        green: visual.green_mask,
        blue: visual.blue_mask,
    };
    let fits = |v: i64, max: i64| (0..=max).contains(&v);
    if !(fits(rect.x as i64, i16::MAX as i64)
        && fits(rect.y as i64, i16::MAX as i64)
        && (1..=u16::MAX as i64).contains(&(rect.width as i64))
        && (1..=u16::MAX as i64).contains(&(rect.height as i64)))
    {
        return Err(CliError::internal(format!(
            "bad capture rectangle {rect:?}"
        )));
    }
    let reply = x
        .conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            x.root,
            rect.x as i16,
            rect.y as i16,
            rect.width as u16,
            rect.height as u16,
            !0,
        )
        .map_err(|e| CliError::internal(format!("GetImage failed: {e}")))?
        .reply()
        .map_err(|e| CliError::internal(format!("GetImage failed: {e}")))?;
    let expected = rect.width as usize * rect.height as usize * 4;
    if reply.data.len() != expected {
        return Err(CliError::internal(format!(
            "GetImage returned {} bytes, expected {expected}",
            reply.data.len()
        )));
    }
    Ok(Raw {
        data: reply.data,
        little_endian: setup.image_byte_order == ImageOrder::LSB_FIRST,
        masks,
    })
}

/// Capture `rect` (already clipped to the screen) from the root window.
pub fn capture(x: &X, rect: Rect) -> Result<Image, CliError> {
    let raw = fetch(x, rect)?;
    Ok(Image {
        width: rect.width,
        height: rect.height,
        rgba: convert(&raw.data, raw.little_endian, raw.masks),
    })
}

/// Hash of the colour content of `rect` (FNV-1a over the pixels' colour bits), without the
/// conversion to RGBA: `wait stable` samples every few milliseconds. Pixels inside `masks`
/// (relative to `rect`'s top-left) are left out; without masks the hash is the plain one.
pub fn capture_hash(x: &X, rect: Rect, masks: &[Rect]) -> Result<u64, CliError> {
    let raw = fetch(x, rect)?;
    let m = raw.masks;
    Ok(hash_pixels_masked(
        &raw.data,
        rect.width,
        raw.little_endian,
        m.red | m.green | m.blue,
        masks,
    ))
}

fn hash_pixels(data: &[u8], little_endian: bool, colour_bits: u32) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data.as_chunks::<4>().0 {
        let p = if little_endian {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        };
        h ^= u64::from(p & colour_bits);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Like [`hash_pixels`] for rows of `width` pixels, skipping the pixels inside `masks`. Equal to
/// `hash_pixels` when `masks` is empty (or lies outside the image).
fn hash_pixels_masked(
    data: &[u8],
    width: u32,
    little_endian: bool,
    colour_bits: u32,
    masks: &[Rect],
) -> u64 {
    let width = width as usize;
    let height = (data.len() / 4).checked_div(width).unwrap_or(0);
    let clipped: Vec<_> = masks
        .iter()
        .filter_map(|m| m.clip_to_size(width as u32, height as u32))
        .collect();
    if clipped.is_empty() {
        return hash_pixels(data, little_endian, colour_bits);
    }
    let mut h: u64 = 0xcbf29ce484222325;
    let pixels = data.as_chunks::<4>().0;
    // The x-intervals masked on the current row, sorted and merged. They are rebuilt once per row,
    // so the inner loop only walks unmasked runs and never tests a mask per pixel.
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(clipped.len());
    for (y, row) in pixels.chunks(width).enumerate() {
        spans.clear();
        spans.extend(
            clipped
                .iter()
                .filter(|&&(_, y0, _, y1)| (y0 as usize..y1 as usize).contains(&y))
                .map(|&(x0, _, x1, _)| (x0 as usize, x1 as usize)),
        );
        spans.sort_unstable();
        let mut from = 0;
        for &(x0, x1) in spans.iter().chain(std::iter::once(&(row.len(), row.len()))) {
            if x0 > from {
                for &b in &row[from..x0.min(row.len())] {
                    let p = if little_endian {
                        u32::from_le_bytes(b)
                    } else {
                        u32::from_be_bytes(b)
                    };
                    h ^= u64::from(p & colour_bits);
                    h = h.wrapping_mul(0x100000001b3);
                }
            }
            from = from.max(x1);
        }
    }
    h
}

/// Write `img` as an 8-bit RGBA PNG.
pub fn write_png(path: &Path, img: &Image) -> Result<(), CliError> {
    let fail = |e: &dyn std::fmt::Display| {
        CliError::internal(format!("cannot write {}: {e}", path.display()))
    };
    let file = std::fs::File::create(path).map_err(|e| fail(&e))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| fail(&e))?;
    w.write_image_data(&img.rgba).map_err(|e| fail(&e))?;
    w.finish().map_err(|e| fail(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BGRX: Masks = Masks {
        red: 0xFF0000,
        green: 0x00FF00,
        blue: 0x0000FF,
    };

    #[test]
    fn converts_little_endian_bgrx() {
        // pixel 0x1E2F3C stored little endian: B G R X
        let out = convert(&[0x3C, 0x2F, 0x1E, 0x00], true, BGRX);
        assert_eq!(out, vec![0x1E, 0x2F, 0x3C, 255]);
    }

    #[test]
    fn converts_big_endian() {
        let out = convert(&[0x00, 0x1E, 0x2F, 0x3C], false, BGRX);
        assert_eq!(out, vec![0x1E, 0x2F, 0x3C, 255]);
    }

    #[test]
    fn narrow_channels_scale() {
        assert_eq!(channel(0b11111, 0b11111), 255);
        assert_eq!(channel(0, 0b11111), 0);
        assert_eq!(channel(0x3FF, 0x3FF), 255);
    }

    #[test]
    fn rect_intersection() {
        let s = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 50,
        };
        let w = Rect {
            x: 90,
            y: -10,
            width: 30,
            height: 30,
        };
        assert_eq!(
            w.intersect(&s),
            Some(Rect {
                x: 90,
                y: 0,
                width: 10,
                height: 20
            })
        );
        let off = Rect {
            x: 200,
            y: 0,
            width: 5,
            height: 5,
        };
        assert_eq!(off.intersect(&s), None);
    }

    #[test]
    fn pixel_hash_is_stable_and_sensitive() {
        let a = [0x3C, 0x2F, 0x1E, 0x00, 1, 2, 3, 0];
        let mut b = a;
        assert_eq!(
            hash_pixels(&a, true, 0xFFFFFF),
            hash_pixels(&b, true, 0xFFFFFF)
        );
        // the unused byte does not matter ...
        b[3] = 0x77;
        assert_eq!(
            hash_pixels(&a, true, 0xFFFFFF),
            hash_pixels(&b, true, 0xFFFFFF)
        );
        // ... a colour bit does
        b[0] = 9;
        assert_ne!(
            hash_pixels(&a, true, 0xFFFFFF),
            hash_pixels(&b, true, 0xFFFFFF)
        );
        assert_eq!(hash_pixels(&[], true, 0xFFFFFF), 0xcbf29ce484222325);
    }

    #[test]
    fn masked_hash_equals_plain_hash_without_masks_and_ignores_masked_pixels() {
        // 3x2 pixels, little endian BGRX
        let px = |v: u8| [v, v, v, 0];
        let mut data = Vec::new();
        for v in 1..=6u8 {
            data.extend_from_slice(&px(v));
        }
        let plain = hash_pixels(&data, true, 0xFFFFFF);
        assert_eq!(hash_pixels_masked(&data, 3, true, 0xFFFFFF, &[]), plain);
        let outside = Rect {
            x: 10,
            y: 10,
            width: 2,
            height: 2,
        };
        assert_eq!(
            hash_pixels_masked(&data, 3, true, 0xFFFFFF, &[outside]),
            plain
        );
        // mask the pixel at (1, 0), which is 2
        let mask = [Rect {
            x: 1,
            y: 0,
            width: 1,
            height: 1,
        }];
        let masked = hash_pixels_masked(&data, 3, true, 0xFFFFFF, &mask);
        assert_ne!(masked, plain);
        let mut inside = data.clone();
        inside[4] = 99;
        assert_eq!(
            hash_pixels_masked(&inside, 3, true, 0xFFFFFF, &mask),
            masked
        );
        let mut outside_change = data.clone();
        outside_change[0] = 99;
        assert_ne!(
            hash_pixels_masked(&outside_change, 3, true, 0xFFFFFF, &mask),
            masked
        );
        // a mask that hangs over the edge only covers the inside
        let wide = [Rect {
            x: 2,
            y: 1,
            width: 50,
            height: 50,
        }];
        let mut last = data.clone();
        last[20] = 99;
        assert_eq!(
            hash_pixels_masked(&last, 3, true, 0xFFFFFF, &wide),
            hash_pixels_masked(&data, 3, true, 0xFFFFFF, &wide)
        );
    }

    /// The per-pixel definition of the masked hash, which the row-based code must reproduce.
    fn naive_masked_hash(data: &[u8], width: u32, masks: &[Rect]) -> u64 {
        let height = (data.len() / 4) as u32 / width;
        let clipped: Vec<_> = masks
            .iter()
            .filter_map(|m| m.clip_to_size(width, height))
            .collect();
        let mut h: u64 = 0xcbf29ce484222325;
        for (i, b) in data.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i as u32 % width, i as u32 / width);
            if clipped
                .iter()
                .any(|&(x0, y0, x1, y1)| (x0..x1).contains(&x) && (y0..y1).contains(&y))
            {
                continue;
            }
            h ^= u64::from(u32::from_le_bytes(*b) & 0xFFFFFF);
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    #[test]
    fn masked_hash_matches_the_per_pixel_definition_for_overlapping_masks() {
        let (w, h) = (13u32, 9u32);
        let mut data = Vec::new();
        for i in 0..w * h {
            data.extend_from_slice(&[(i * 7) as u8, (i * 3) as u8, i as u8, 0]);
        }
        let r = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let sets: Vec<Vec<Rect>> = vec![
            vec![r(2, 1, 4, 3)],
            // overlapping and touching intervals on the same rows, given out of order
            vec![r(8, 0, 3, 9), r(1, 2, 5, 4), r(4, 3, 6, 2), r(6, 3, 1, 1)],
            // hanging over every edge, and fully outside
            vec![r(-3, -3, 6, 6), r(10, 7, 50, 50), r(100, 100, 5, 5)],
            // the whole image
            vec![r(0, 0, 13, 9)],
        ];
        for masks in sets {
            assert_eq!(
                hash_pixels_masked(&data, w, true, 0xFFFFFF, &masks),
                naive_masked_hash(&data, w, &masks),
                "{masks:?}"
            );
        }
    }

    #[test]
    fn clip_to_size_is_safe_for_extreme_values() {
        let r = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(r(1, 1, 2, 2).clip_to_size(10, 10), Some((1, 1, 3, 3)));
        assert_eq!(r(8, 8, 100, 100).clip_to_size(10, 10), Some((8, 8, 10, 10)));
        assert_eq!(r(-5, -5, 7, 7).clip_to_size(10, 10), Some((0, 0, 2, 2)));
        assert_eq!(r(10, 0, 1, 1).clip_to_size(10, 10), None);
        assert_eq!(r(i32::MAX, 0, u32::MAX, 1).clip_to_size(10, 10), None);
        assert_eq!(
            r(0, 0, u32::MAX, u32::MAX).clip_to_size(10, 10),
            Some((0, 0, 10, 10))
        );
    }

    #[test]
    fn png_round_trip() {
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let p = d.path().join("a.png");
        let img = Image {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
        };
        write_png(&p, &img).unwrap();
        let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap()));
        let mut r = dec.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(&buf[..8], &img.rgba[..]);
    }
}
