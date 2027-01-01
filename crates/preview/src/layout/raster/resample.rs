//! Row-local image resampling with global pixel centres.
use image::{DynamicImage, GenericImageView};
use std::sync::atomic::{AtomicBool, Ordering};
use tiny_skia as sk;
use tiny_skia::Pixmap;

// The global pixel centres and kernel support must not change at a row
// boundary. Retain just one vertically filtered row instead of a floating
// point source-width by target-height intermediate.
type Taps = smallvec::SmallVec<[f32; 8]>;

pub(super) fn resize_scratch(source: &DynamicImage, width: f64) -> f64 {
    // One RGBA float row, a column index per output pixel and kernel
    // weights. Lanczos support spans at most six source pixels per input
    // sample plus rounding at the two edges of each output footprint.
    let sw = f64::from(source.width());
    let sh = f64::from(source.height());
    16. * sw
        + width * size_of::<(usize, Taps)>() as f64
        + 4. * (6. * sw.max(width) + 2. * width + sh)
}

pub(super) fn resize(
    src: &DynamicImage,
    w: u32,
    h: u32,
    nearest: bool,
    cancel: &AtomicBool,
) -> Option<Pixmap> {
    let (sw, sh) = src.dimensions();
    let target_size = (w, h);
    if sw == 0 || sh == 0 || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let source_size = (sw, sh);
    match src {
        DynamicImage::ImageRgba8(src) => {
            let stride = sw as usize * 4;
            let data = src.as_raw();
            resize_rows(
                source_size,
                target_size,
                nearest,
                cancel,
                |y| &data[y * stride..][..stride],
                |row, x| {
                    let start = x * 4;
                    [row[start], row[start + 1], row[start + 2], row[start + 3]]
                },
            )
        }
        DynamicImage::ImageRgb8(src) => {
            let stride = sw as usize * 3;
            let data = src.as_raw();
            resize_rows(
                source_size,
                target_size,
                nearest,
                cancel,
                |y| &data[y * stride..][..stride],
                |row, x| {
                    let start = x * 3;
                    [row[start], row[start + 1], row[start + 2], 255]
                },
            )
        }
        _ => resize_rows(
            source_size,
            target_size,
            nearest,
            cancel,
            |y| y as u32,
            |y, x| src.get_pixel(x as u32, *y).0,
        ),
    }
}

fn resize_rows<Row>(
    (sw, sh): (u32, u32),
    (w, h): (u32, u32),
    nearest: bool,
    cancel: &AtomicBool,
    read_row: impl Fn(usize) -> Row,
    sample: impl Fn(&Row, usize) -> [u8; 4],
) -> Option<Pixmap> {
    let mut output = Pixmap::new(w, h)?;
    if nearest || (sw, sh) == (w, h) {
        let index = |i: usize, src: u32, dst: u32| {
            (((i as f32 + 0.5) * (src as f32 / dst as f32)) as u32).min(src - 1)
        };
        for (y, row) in output.pixels_mut().chunks_exact_mut(w as usize).enumerate() {
            let source_row = read_row(index(y, sh, h) as usize);
            for (x, pixel) in row.iter_mut().enumerate() {
                if x % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let [r, g, b, a] = sample(&source_row, index(x, sw, w) as usize);
                *pixel = sk::ColorU8::from_rgba(r, g, b, a).premultiply();
            }
        }
        return Some(output);
    }
    let shrinking = w < sw || h < sh;
    let taps = |index: u32, source: u32, target: u32| -> Option<(usize, Taps)> {
        let ratio = source as f32 / target as f32;
        let centre = (index as f32 + 0.5) * ratio;
        let scale = ratio.max(1.);
        let radius = if shrinking { 3. } else { 2. } * scale;
        let lo = ((centre - radius).floor() as u32).min(source - 1);
        let hi = ((centre + radius).ceil() as u32).clamp(lo + 1, source);
        let mut weights = Taps::with_capacity((hi - lo) as usize);
        let mut total = 0.;
        for i in lo..hi {
            if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let x = ((i as f32 - (centre - 0.5)) / scale).abs();
            let weight = if shrinking {
                // Lanczos-3
                let sinc = |x: f32| {
                    let t = x * std::f32::consts::PI;
                    if t == 0. { 1. } else { t.sin() / t }
                };
                if x < 3. { sinc(x) * sinc(x / 3.) } else { 0. }
            } else if x < 1. {
                // Catmull-Rom
                (9. * x.powi(3) - 15. * x.powi(2) + 6.) / 6.
            } else if x < 2. {
                (-3. * x.powi(3) + 15. * x.powi(2) - 24. * x + 12.) / 6.
            } else {
                0.
            };
            weights.push(weight);
            total += weight;
        }
        for block in weights.chunks_mut(1024) {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            for weight in block {
                *weight /= total;
            }
        }
        Some((lo as usize, weights))
    };
    let mut columns = Vec::with_capacity(w as usize);
    for x in 0..w {
        if x % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        columns.push(taps(x, sw, w)?);
    }
    let mut line = vec![[0.; 4]; sw as usize];
    for (y, row) in output.pixels_mut().chunks_exact_mut(w as usize).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (top, weights) = taps(y as u32, sh, h)?;
        for (i, weight) in weights.iter().enumerate() {
            let source_row = read_row(top + i);
            for (x, pixel) in line.iter_mut().enumerate() {
                if x % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let channels = sample(&source_row, x);
                if i == 0 {
                    *pixel = [0.; 4];
                }
                for c in 0..4 {
                    pixel[c] += f32::from(channels[c]) * weight;
                }
            }
        }
        for (x, (left, weights)) in columns.iter().enumerate() {
            if x % 256 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut color = [0.; 4];
            for (i, weight) in weights.iter().enumerate() {
                if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                for c in 0..4 {
                    color[c] += line[left + i][c] * weight;
                }
            }
            let [r, g, b, a] = color.map(|c| c.round() as u8);
            row[x] = sk::ColorU8::from_rgba(r, g, b, a).premultiply();
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    #[test]
    fn packed_rows_match_generic_pixel_reads_bit_for_bit() {
        let color = |x: u32, y: u32| [(7 * x + 11 * y) as u8, (5 * x * y) as u8, (23 * y) as u8];
        let (sw, sh) = (37, 29);
        let rgb = DynamicImage::ImageRgb8(RgbImage::from_fn(sw, sh, |x, y| Rgb(color(x, y))));
        let rgba = DynamicImage::ImageRgba8(RgbaImage::from_fn(sw, sh, |x, y| {
            let [r, g, b] = color(x, y);
            Rgba([r, g, b, (17 * x + 13 * y) as u8])
        }));
        let cancel = AtomicBool::new(false);
        for (format, src) in [("RGB8", rgb), ("RGBA8", rgba)] {
            for (w, h) in [(sw, sh), (11, 13), (73, 61), (17, 57), (53, 19)] {
                for nearest in [false, true] {
                    let packed = resize(&src, w, h, nearest, &cancel).unwrap();
                    let generic = resize_rows(
                        (sw, sh),
                        (w, h),
                        nearest,
                        &cancel,
                        |y| y as u32,
                        |y, x| src.get_pixel(x as u32, *y).0,
                    )
                    .unwrap();
                    assert_eq!(
                        packed.data(),
                        generic.data(),
                        "{format} {sw}x{sh} to {w}x{h}, nearest={nearest}"
                    );
                }
            }
        }
    }
}
