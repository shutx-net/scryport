//! PNG loading: any colour type and bit depth becomes opaque-or-alpha RGBA8 (doc/phase3.md §5.1).
use crate::cli::error::CliError;
use crate::x11::capture::Image;
use serde_json::json;
use std::io::{BufReader, ErrorKind};
use std::path::Path;

/// Largest image that is read, in pixels (2^26: 256 MiB as RGBA8).
pub const MAX_PIXELS: u64 = 1 << 26;

fn fail(path: &Path, reason: &str, what: impl std::fmt::Display) -> CliError {
    CliError::usage(format!("cannot use {} as an image: {what}", path.display()))
        .details(json!({"path": path.display().to_string(), "reason": reason}))
}

fn decode_error(path: &Path, e: &png::DecodingError) -> CliError {
    match e {
        png::DecodingError::IoError(io) if io.kind() != ErrorKind::UnexpectedEof => {
            fail(path, "unreadable", io)
        }
        _ => fail(path, "decode", format!("not a valid PNG ({e})")),
    }
}

/// Read the PNG at `path` as RGBA8.
///
/// Errors are `usage` with `details.path` and `details.reason`: `not_found`, `unreadable`,
/// `decode` (not a PNG, or damaged) or `too_large` (more than [`MAX_PIXELS`] pixels).
pub fn load_png(path: &Path) -> Result<Image, CliError> {
    let file = std::fs::File::open(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            fail(path, "not_found", "no such file")
        } else {
            fail(path, "unreadable", e)
        }
    })?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| decode_error(path, &e))?;
    let (width, height) = reader.info().size();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(fail(
            path,
            "too_large",
            format!("{width}x{height} pixels exceed the limit of {MAX_PIXELS} pixels (2^26)"),
        ));
    }
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| fail(path, "too_large", "the image does not fit into memory"))?;
    let mut buf = vec![0; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| decode_error(path, &e))?;
    buf.truncate(info.buffer_size());
    let pixels = width as usize * height as usize;
    let mut rgba = Vec::with_capacity(pixels * 4);
    match info.color_type {
        png::ColorType::Rgba => rgba = buf,
        png::ColorType::Rgb => {
            for p in buf.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in &buf {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for p in buf.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
        }
        png::ColorType::Indexed => {
            return Err(fail(path, "decode", "palette image was not expanded"));
        }
    }
    if rgba.len() != pixels * 4 {
        return Err(fail(path, "decode", "unexpected amount of pixel data"));
    }
    Ok(Image {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufWriter;

    fn tmp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap()
    }

    fn write(
        path: &Path,
        w: u32,
        h: u32,
        color: png::ColorType,
        depth: png::BitDepth,
        data: &[u8],
    ) {
        let mut enc = png::Encoder::new(BufWriter::new(std::fs::File::create(path).unwrap()), w, h);
        enc.set_color(color);
        enc.set_depth(depth);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
        wr.finish().unwrap();
    }

    fn reason(e: &CliError) -> &str {
        e.details.as_ref().unwrap()["reason"].as_str().unwrap()
    }

    #[test]
    fn rgb_grey_and_rgba_decode_to_the_same_rgba() {
        let d = tmp();
        let (rgb, grey, rgba) = (
            d.path().join("rgb.png"),
            d.path().join("grey.png"),
            d.path().join("rgba.png"),
        );
        write(
            &rgb,
            2,
            1,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            &[10, 20, 30, 7, 7, 7],
        );
        write(
            &grey,
            2,
            1,
            png::ColorType::Grayscale,
            png::BitDepth::Eight,
            &[7, 7],
        );
        write(
            &rgba,
            2,
            1,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            &[10, 20, 30, 255, 7, 7, 7, 255],
        );
        let a = load_png(&rgb).unwrap();
        let b = load_png(&rgba).unwrap();
        assert_eq!(a, b);
        assert_eq!((a.width, a.height), (2, 1));
        assert_eq!(a.rgba, [10, 20, 30, 255, 7, 7, 7, 255]);
        let g = load_png(&grey).unwrap();
        assert_eq!(g.rgba, [7, 7, 7, 255, 7, 7, 7, 255]);
    }

    #[test]
    fn grey_alpha_sixteen_bit_and_one_bit_decode() {
        let d = tmp();
        let ga = d.path().join("ga.png");
        write(
            &ga,
            1,
            1,
            png::ColorType::GrayscaleAlpha,
            png::BitDepth::Eight,
            &[9, 100],
        );
        assert_eq!(load_png(&ga).unwrap().rgba, [9, 9, 9, 100]);
        let wide = d.path().join("wide.png");
        // 16-bit RGB: big-endian samples; the high byte is kept.
        write(
            &wide,
            1,
            1,
            png::ColorType::Rgb,
            png::BitDepth::Sixteen,
            &[0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC],
        );
        assert_eq!(load_png(&wide).unwrap().rgba, [0x12, 0x56, 0x9A, 255]);
        // 1-bit grey: 1 is white, 0 is black.
        let bits = d.path().join("bits.png");
        write(
            &bits,
            2,
            1,
            png::ColorType::Grayscale,
            png::BitDepth::One,
            &[0b0100_0000],
        );
        assert_eq!(
            load_png(&bits).unwrap().rgba,
            [0, 0, 0, 255, 255, 255, 255, 255]
        );
    }

    #[test]
    fn palette_images_are_expanded() {
        let d = tmp();
        let p = d.path().join("pal.png");
        let mut enc = png::Encoder::new(BufWriter::new(std::fs::File::create(&p).unwrap()), 2, 1);
        enc.set_color(png::ColorType::Indexed);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_palette(vec![1, 2, 3, 4, 5, 6]);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[1, 0]).unwrap();
        w.finish().unwrap();
        assert_eq!(load_png(&p).unwrap().rgba, [4, 5, 6, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn a_text_file_is_a_decode_error() {
        let d = tmp();
        let p = d.path().join("a.png");
        std::fs::write(&p, "this is not a PNG file at all").unwrap();
        let e = load_png(&p).unwrap_err();
        assert_eq!(e.code, crate::cli::error::ErrorCode::Usage);
        assert_eq!(reason(&e), "decode");
        assert!(e.message.contains("a.png"), "{}", e.message);
        assert_eq!(e.details.as_ref().unwrap()["path"], p.display().to_string());
    }

    #[test]
    fn a_truncated_png_is_a_decode_error() {
        let d = tmp();
        let p = d.path().join("t.png");
        write(
            &p,
            4,
            4,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            &[1; 64],
        );
        let bytes = std::fs::read(&p).unwrap();
        std::fs::write(&p, &bytes[..bytes.len() - 20]).unwrap();
        assert_eq!(reason(&load_png(&p).unwrap_err()), "decode");
    }

    #[test]
    fn a_missing_file_is_not_found() {
        let d = tmp();
        let e = load_png(&d.path().join("missing.png")).unwrap_err();
        assert_eq!(e.code, crate::cli::error::ErrorCode::Usage);
        assert_eq!(reason(&e), "not_found");
        assert!(e.message.contains("missing.png"));
    }

    #[test]
    fn a_directory_is_unreadable() {
        let d = tmp();
        assert_eq!(reason(&load_png(d.path()).unwrap_err()), "unreadable");
    }

    #[test]
    fn an_oversized_image_is_refused_before_allocation() {
        // 1-bit grey, 2^13 x (2^13 + 1) pixels: the header alone says it is too large, and
        // the compressed rows (all zero) are a few KiB.
        let d = tmp();
        let p = d.path().join("big.png");
        let (w, h) = (1u32 << 13, (1u32 << 13) + 1);
        let row = vec![0u8; (w / 8) as usize];
        let mut enc = png::Encoder::new(BufWriter::new(std::fs::File::create(&p).unwrap()), w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::One);
        let wr = enc.write_header().unwrap();
        let mut sw = wr.into_stream_writer().unwrap();
        for _ in 0..h {
            std::io::Write::write_all(&mut sw, &row).unwrap();
        }
        sw.finish().unwrap();
        let e = load_png(&p).unwrap_err();
        assert_eq!(reason(&e), "too_large");
        assert!(MAX_PIXELS < u64::from(w) * u64::from(h));
    }
}
