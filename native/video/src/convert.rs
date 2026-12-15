//! Pixel conversion: 32-bit BGRX/BGRA rows (any pitch, top-down or bottom-up)
//! to tightly packed RGBA, optionally box-filtered down to a maximum height.
use crate::Frame;

/// Output size for a source of `w`×`h` limited to `max_height` (0 = no limit).
/// Keeps the aspect ratio and even dimensions; never scales up.
pub fn fit(w: u32, h: u32, max_height: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    if max_height == 0 || h <= max_height {
        return (w, h);
    }
    let oh = max_height.max(2) & !1;
    let ow = ((w as u64 * oh as u64 + h as u64 / 2) / h as u64) as u32;
    ((ow.max(2)) & !1, oh)
}

/// Convert `h` rows of 32-bit BGR(X/A) pixels into an RGBA frame.
///
/// `row(y)` returns source row `y` (top to bottom) as at least `w * 4` bytes,
/// so callers handle pitch and bottom-up layouts. Alpha is always 255.
pub fn bgra_rows<'a>(w: u32, h: u32, max_height: u32, row: impl Fn(u32) -> &'a [u8]) -> Frame {
    let (ow, oh) = fit(w, h, max_height);
    let mut rgba = vec![0u8; ow as usize * oh as usize * 4];
    if ow == w && oh == h {
        for y in 0..h {
            let src = &row(y)[..w as usize * 4];
            let dst = &mut rgba[(y * w) as usize * 4..(y * w + w) as usize * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        return Frame { width: ow, height: oh, rgba };
    }
    // Box filter: every output pixel averages the source area it covers, so
    // small text shrinks without aliasing.
    let spans = |src: u32, out: u32| -> Vec<(u32, u32)> {
        (0..out)
            .map(|i| {
                let a = (i as u64 * src as u64 / out as u64) as u32;
                let b = (((i + 1) as u64 * src as u64).div_ceil(out as u64) as u32).clamp(a + 1, src);
                (a, b)
            })
            .collect()
    };
    let xs = spans(w, ow);
    let ys = spans(h, oh);
    let mut acc = vec![0u32; ow as usize * 3];
    for (oy, &(y0, y1)) in ys.iter().enumerate() {
        acc.fill(0);
        for y in y0..y1 {
            let src = row(y);
            for (ox, &(x0, x1)) in xs.iter().enumerate() {
                let (mut b, mut g, mut r) = (0u32, 0u32, 0u32);
                for p in src[x0 as usize * 4..x1 as usize * 4].chunks_exact(4) {
                    b += p[0] as u32;
                    g += p[1] as u32;
                    r += p[2] as u32;
                }
                let a = &mut acc[ox * 3..ox * 3 + 3];
                a[0] += r;
                a[1] += g;
                a[2] += b;
            }
        }
        let rows = y1 - y0;
        let dst = &mut rgba[oy * ow as usize * 4..(oy + 1) * ow as usize * 4];
        for (ox, &(x0, x1)) in xs.iter().enumerate() {
            let n = (x1 - x0) * rows;
            let half = n / 2;
            let a = &acc[ox * 3..ox * 3 + 3];
            let d = &mut dst[ox * 4..ox * 4 + 4];
            d[0] = ((a[0] + half) / n) as u8;
            d[1] = ((a[1] + half) / n) as u8;
            d[2] = ((a[2] + half) / n) as u8;
            d[3] = 255;
        }
    }
    Frame { width: ow, height: oh, rgba }
}

/// Convert from a raw buffer with a signed pitch: a negative pitch means the
/// first row in memory is the bottom of the picture (Media Foundation RGB32).
pub fn bgra_pitched(data: &[u8], w: u32, h: u32, pitch: i32, max_height: u32) -> Option<Frame> {
    let stride = pitch.unsigned_abs() as usize;
    if w == 0 || h == 0 || stride < w as usize * 4 || data.len() < stride * (h as usize - 1) + w as usize * 4 {
        return None;
    }
    Some(bgra_rows(w, h, max_height, |y| {
        let r = if pitch < 0 { h - 1 - y } else { y } as usize;
        &data[r * stride..r * stride + w as usize * 4]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(w: u32, h: u32, pad: usize) -> (Vec<u8>, usize) {
        let stride = w as usize * 4 + pad;
        let mut v = vec![0xEE; stride * h as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = y * stride + x * 4;
                v[p] = (x * 7) as u8; // B
                v[p + 1] = (y * 5) as u8; // G
                v[p + 2] = (x + y) as u8; // R
                v[p + 3] = 0; // desktop alpha can be 0
            }
        }
        (v, stride)
    }

    #[test]
    fn swizzles_bgra_to_opaque_rgba_with_padding() {
        let (v, stride) = pattern(37, 11, 12);
        let f = bgra_pitched(&v, 37, 11, stride as i32, 0).unwrap();
        assert_eq!((f.width, f.height, f.rgba.len()), (37, 11, 37 * 11 * 4));
        for (x, y) in [(0, 0), (36, 10), (13, 7)] {
            let p = (y * 37 + x) * 4;
            assert_eq!(&f.rgba[p..p + 4], &[(x + y) as u8, (y * 5) as u8, (x * 7) as u8, 255]);
        }
    }

    #[test]
    fn bottom_up_rows_are_flipped() {
        let (v, stride) = pattern(8, 6, 0);
        let up = bgra_pitched(&v, 8, 6, stride as i32, 0).unwrap();
        let down = bgra_pitched(&v, 8, 6, -(stride as i32), 0).unwrap();
        for y in 0..6 {
            assert_eq!(up.rgba[y * 32..y * 32 + 32], down.rgba[(5 - y) * 32..(5 - y) * 32 + 32]);
        }
    }

    #[test]
    fn scales_down_with_area_average_and_even_sizes() {
        assert_eq!(fit(3840, 2160, 1080), (1920, 1080));
        assert_eq!(fit(2560, 1440, 1080), (1920, 1080));
        assert_eq!(fit(1366, 768, 720), (1280, 720));
        assert_eq!(fit(1920, 1080, 2160), (1920, 1080), "never scales up");
        assert_eq!(fit(1001, 999, 0), (1001, 999), "0 means native");
        // 2x2 checkerboard of black/white averages to mid grey
        let w = 64;
        let mut v = vec![0u8; w * w * 4];
        for y in 0..w {
            for x in 0..w {
                let c = if (x + y) % 2 == 0 { 255 } else { 0 };
                v[(y * w + x) * 4..(y * w + x) * 4 + 3].fill(c);
            }
        }
        let f = bgra_pitched(&v, 64, 64, 256, 32).unwrap();
        assert_eq!((f.width, f.height), (32, 32));
        assert!(f.rgba.chunks(4).all(|p| p[0] == 128 && p[1] == 128 && p[2] == 128 && p[3] == 255));
        // non-integer ratio keeps a flat colour exact
        let flat = [10u8, 20, 30, 0].repeat(1366 * 768);
        let f = bgra_pitched(&flat, 1366, 768, 1366 * 4, 720).unwrap();
        assert!(f.rgba.chunks(4).all(|p| p == [30, 20, 10, 255]));
    }

    /// Cost per frame on this CPU (release build), for planning frame rates.
    #[test]
    fn conversion_speed_at_4k() {
        let (w, h) = (3840u32, 2160u32);
        let v = vec![90u8; (w * h * 4) as usize];
        for max_height in [0, 1440, 1080] {
            let t = std::time::Instant::now();
            let n = 5;
            for _ in 0..n {
                std::hint::black_box(bgra_pitched(&v, w, h, (w * 4) as i32, max_height).unwrap());
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
            eprintln!("3840x2160 -> max_height {max_height}: {ms:.1} ms per frame");
            if !cfg!(debug_assertions) {
                assert!(ms < 100.0, "{ms} ms");
            }
        }
    }

    #[test]
    fn rejects_short_buffers() {
        assert!(bgra_pitched(&[0; 10], 4, 4, 16, 0).is_none());
        assert!(bgra_pitched(&[0; 64], 4, 4, 8, 0).is_none(), "pitch smaller than a row");
        assert!(bgra_pitched(&[], 0, 0, 0, 0).is_none());
    }
}
