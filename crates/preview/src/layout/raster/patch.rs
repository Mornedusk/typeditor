//! Device windows of decoded raster images and resolved vector drawings.
//! The parent group retains its transform and original position in the scene.
use super::*;
use typst::{
    foundations::Bytes,
    visualize::{Image, ImageScaling, PixelEncoding, PixelFormat, RasterImage, SvgImage},
};

/// Re-viewport the resolved tree, including outlined text and embedded
/// resources. Typst renders the resulting vector directly into the bounded
/// texture. It never has to allocate an intermediate full-size pixmap.
pub(super) fn svg(
    source: &SvgImage,
    size: Size,
    bounds: [f64; 4],
    scale: f64,
    scaling: Smart<ImageScaling>,
    remaining: &mut usize,
) -> Option<(Point, Size, Image)> {
    let [x, y, right, bottom] = bounds;
    let width = right - x;
    let height = bottom - y;
    let sx = source.width() / size.x.to_pt();
    let sy = source.height() / size.y.to_pt();
    if ![sx, sy, width, height, scale]
        .into_iter()
        .all(|n| n.is_finite() && n > 0.)
    {
        return None;
    }
    // Charge retained XML and parsing workspace to the same allowance as
    // the other image patches. The texture is accounted by Preflight.
    if source.data().as_slice().len() > *remaining {
        return None;
    }
    let mut drawing = source.tree().to_string(&Default::default());
    let header = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="{} {} {} {}" preserveAspectRatio="none">"#,
        width * scale,
        height * scale,
        x * sx,
        y * sy,
        width * sx,
        height * sy
    );
    let extra = header.len() + 6;
    let bytes = drawing.len().checked_add(extra)?;
    *remaining = remaining.checked_sub(bytes.checked_mul(4)?)?;
    drawing.reserve_exact(extra);
    drawing.insert_str(0, &header);
    drawing.push_str("</svg>");
    let sub = SvgImage::new(Bytes::new(drawing.into_bytes())).ok()?;
    Some((
        Point::new(Abs::pt(x), Abs::pt(y)),
        Size::new(Abs::pt(width), Abs::pt(height)),
        Image::new(sub, None, scaling),
    ))
}

pub(super) fn raster(
    source: &RasterImage,
    size: Size,
    bounds: [f64; 4],
    scale: f64,
    scaling: Smart<ImageScaling>,
    remaining: &mut usize,
    cancel: &AtomicBool,
) -> Option<(Point, Size, Image)> {
    if !(size.x.to_pt() as f32).is_finite() || !(size.y.to_pt() as f32).is_finite() {
        return None;
    }
    let input = source.dynamic();
    let [x, y, right, bottom] = bounds;
    let channels = usize::from(input.color().channel_count());
    let stride = usize::from(input.color().bytes_per_pixel());
    if channels == 0 || !matches!(stride / channels, 1 | 2) {
        return None;
    }
    let bytes = input.as_bytes();
    let texel = |x: u32, y: u32| {
        let i = (y as usize * input.width() as usize + x as usize) * stride;
        let channel = |c: usize| {
            if stride == channels {
                bytes[i + c]
            } else {
                u16::from_ne_bytes([bytes[i + c * 2], bytes[i + c * 2 + 1]]).div_ceil(257) as u8
            }
        };
        let r = channel(0);
        match channels {
            1 => [r, r, r, 255],
            2 => [r, r, r, channel(1)],
            3 => [r, channel(1), channel(2), 255],
            _ => [r, channel(1), channel(2), channel(3)],
        }
    };
    // Preserve original texel edges when possible. If a boundary falls
    // inside a magnified texel, stretching the enclosing pair into the
    // crop would move its color transition. In that case sample both
    // axes on the device grid. Uniform one-texel windows need no resample.
    let axis = |a: f64, b: f64, length: f64, pixels: u32| {
        let step = length / f64::from(pixels);
        let lo = (a / step).floor().max(0.);
        let hi = (b / step).ceil().min(f64::from(pixels));
        let span = ((b - a) * scale).ceil().max(1.);
        let bounded = (hi - lo) * step * scale <= span + 4. && hi - lo <= span;
        (lo * step, hi * step, (hi - lo) as u32, span as u32, bounded)
    };
    let ax = axis(x, right, size.x.to_pt(), input.width());
    let ay = axis(y, bottom, size.y.to_pt(), input.height());
    let (x, right, width, y, bottom, height) = if ax.4 && ay.4 {
        (ax.0, ax.1, ax.2, ay.0, ay.1, ay.2)
    } else if ax.2 == 1 && ay.2 == 1 && scaling == Smart::Custom(ImageScaling::Pixelated) {
        (x, right, 1, y, bottom, 1)
    } else {
        (x, right, ax.3, y, bottom, ay.3)
    };
    let count = (width as usize).checked_mul(height as usize)?;
    if count == 0 || !scale.is_finite() || scale <= 0. {
        return None;
    }
    *remaining = remaining.checked_sub(count.checked_mul(8)?)?;
    let mut output = Vec::with_capacity(count * 4);
    let sample = |a: f64, b: f64, i: u32, n: u32, len: f64, limit: u32| {
        let position = a + (f64::from(i) + 0.5) * (b - a) / f64::from(n);
        (position * f64::from(limit) / len - 0.5).clamp(0., f64::from(limit - 1))
    };
    for row in 0..height {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let v = sample(y, bottom, row, height, size.y.to_pt(), input.height());
        for col in 0..width {
            let u = sample(x, right, col, width, size.x.to_pt(), input.width());
            if scaling == Smart::Custom(ImageScaling::Pixelated)
                || (u.fract() == 0. && v.fract() == 0.)
            {
                output.extend_from_slice(&texel(u.round() as u32, v.round() as u32));
            } else {
                let a = u as u32;
                let b = v as u32;
                let c = u.ceil() as u32;
                let d = v.ceil() as u32;
                let (dx, dy) = (u.fract(), v.fract());
                let mut sum = [0.; 4];
                for (pixel, w) in [
                    (texel(a, b), (1. - dx) * (1. - dy)),
                    (texel(c, b), dx * (1. - dy)),
                    (texel(a, d), (1. - dx) * dy),
                    (texel(c, d), dx * dy),
                ] {
                    let alpha = f64::from(pixel[3]) * w;
                    sum[3] += alpha;
                    for k in 0..3 {
                        sum[k] += f64::from(pixel[k]) * alpha;
                    }
                }
                for channel in &sum[..3] {
                    output.push((channel / sum[3].max(f64::EPSILON)).round() as u8);
                }
                output.push(sum[3].round() as u8);
            }
        }
    }
    let patch = RasterImage::plain(
        Bytes::new(output),
        PixelFormat {
            encoding: PixelEncoding::Rgba8,
            width,
            height,
        },
    )
    .ok()?;
    Some((
        Point::new(Abs::pt(x), Abs::pt(y)),
        Size::new(Abs::pt(right - x), Abs::pt(bottom - y)),
        Image::new(patch, None, scaling),
    ))
}
