//! Worker-only thumbnail sampling. Coordinates use integer subpixels so
//! fractional edge contributions never depend on accumulated float error.
use super::{dimensions_at, render_region};
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey, TileRect};
use std::sync::atomic::{AtomicBool, Ordering};
use typst_layout::Page;

pub(in crate::layout) const THUMB_EDGE: u32 = 320;

// Hayro widens thin strokes to a device pixel. At low densities
// the uncovered space between grid lines is lost before averaging.
#[derive(Clone, Copy)]
pub(in crate::layout) struct ThumbnailPlan {
    pub(super) has_pdf: bool,
}

impl ThumbnailPlan {
    pub fn min_fallback(self) -> u32 {
        if self.has_pdf { 6 * THUMB_EDGE } else { 0 }
    }

    pub fn min_source(self) -> u32 {
        self.min_fallback().max(2 * THUMB_EDGE)
    }

    pub fn cold_edge(self) -> u32 {
        if self.has_pdf {
            8 * THUMB_EDGE
        } else {
            3 * THUMB_EDGE
        }
    }
}

pub(in crate::layout) fn render_thumbnail(
    page: &Page,
    key: RasterKey,
    paper: PaperColorMode,
    plan: ThumbnailPlan,
    cancel: &AtomicBool,
) -> Option<(RasterKey, BgraBuffer)> {
    let size = page.frame.size();
    let long = size.x.to_pt().max(size.y.to_pt()) as f32;
    // Charge the temporary target as well as renderer scratch. On a
    // preflight miss (e.g. oversized clipped artwork), try 6x then the
    // remaining integer ratios from largest to smallest.
    let fallback = (1..=plan.min_fallback() / THUMB_EDGE)
        .rev()
        .map(|n| n * THUMB_EDGE);
    let (rect, source) = std::iter::once(plan.cold_edge())
        .chain(fallback)
        .find_map(|edge| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let p = edge as f32 / long;
            let rect = dimensions_at(size, p)?;
            let (_, source) = render_region(
                page,
                RasterKey {
                    tile_rect: rect,
                    ..key
                },
                paper,
                p,
                cancel,
                rect.byte_len()?,
            )?;
            Some((rect, source))
        })?;
    let thumb = downsample(source.pixels(), rect, key.tile_rect, paper, cancel)?;
    Some((key, thumb))
}

// Each input pixel spans dst units and each output spans src units.
// A source row contributes to at most two destination rows.
pub(in crate::layout) fn downsample(
    bytes: &[u8],
    source: TileRect,
    dest: TileRect,
    paper: PaperColorMode,
    cancel: &AtomicBool,
) -> Option<BgraBuffer> {
    let (w, h) = (source.width, source.height);
    let (dw, dh) = (dest.width, dest.height);
    if w < dw || h < dh || w.max(h) > super::MAX_EDGE || bytes.len() != source.byte_len()? {
        return None;
    }
    let len = dest.byte_len()?;
    let mut output = vec![0; len];
    let stride = w as usize * 4;
    let reduced = if w == dw * 8 && h == dh * 8 {
        reduce_eight(bytes, &mut output, stride, cancel)
    } else if w == dw * 3 && h == dh * 3 {
        reduce_three(bytes, &mut output, stride, cancel)
    } else {
        false
    };
    if reduced {
        return BgraBuffer::new(dw, dh, output);
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Fractional edges or transparency need exact source-over weighting.
    let bg = match paper {
        PaperColorMode::Standard => 255,
        PaperColorMode::DarkPaper => 13, // invert(white) in the paper transform
    };
    let pixels = bytes.as_chunks::<4>().0;
    let opaque = pixels.iter().fold(255, |alpha, pixel| alpha & pixel[3]) == 255;
    let norm = u64::from(w) * u64::from(h) * if opaque { 1 } else { 255 };
    // Keep all horizontal rounding until the end. Even with the alpha
    // factor, one vertical sum is at most 4096 * 255 * 255, fitting u32.
    let mut columns = vec![[0u32; 4]; w as usize];
    let spans: Vec<_> = (0..dw).map(|x| Span::new(x, w, dw)).collect();
    for (y, row) in output.chunks_exact_mut(dw as usize * 4).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        columns.fill([0; 4]);
        let span = Span::new(y as u32, h, dh);
        for sy in span.first..=span.last {
            let weight = span.weight(sy, dh);
            let input = &pixels[sy * w as usize..][..w as usize];
            if opaque {
                for (column, pixel) in columns.iter_mut().zip(input) {
                    for i in 0..4 {
                        column[i] += u32::from(pixel[i]) * weight;
                    }
                }
            } else {
                for (column, pixel) in columns.iter_mut().zip(input) {
                    let alpha = u32::from(pixel[3]);
                    let base = bg * (255 - alpha);
                    for i in 0..3 {
                        column[i] += (u32::from(pixel[i]) * alpha + base) * weight;
                    }
                }
            }
        }
        for (dst, span) in row.as_chunks_mut::<4>().0.iter_mut().zip(&spans) {
            let mut sum = [norm / 2; 3];
            for (offset, column) in columns[span.first..=span.last].iter().enumerate() {
                let weight = u64::from(span.weight(span.first + offset, dw));
                for i in 0..3 {
                    sum[i] += u64::from(column[i]) * weight;
                }
            }
            *dst = [
                (sum[0] / norm) as u8,
                (sum[1] / norm) as u8,
                (sum[2] / norm) as u8,
                255,
            ];
        }
    }
    BgraBuffer::new(dw, dh, output)
}

struct Span {
    first: usize,
    last: usize,
    left: u32,
    right: u32,
}

impl Span {
    fn new(i: u32, src: u32, dst: u32) -> Self {
        let from = i * src;
        let to = from + src;
        Self {
            first: (from / dst) as usize,
            last: ((to - 1) / dst) as usize,
            left: dst - from % dst,
            right: (to - 1) % dst + 1,
        }
    }

    fn weight(&self, index: usize, unit: u32) -> u32 {
        if index == self.first {
            self.left
        } else if index == self.last {
            self.right
        } else {
            unit
        }
    }
}

#[inline(never)]
fn reduce_three(bytes: &[u8], output: &mut [u8], stride: usize, cancel: &AtomicBool) -> bool {
    // Sum full contiguous scanlines first so the compiler can vectorize
    // the widening adds independently of the three-column reduction.
    let mut vertical = vec![0u16; stride];
    let mut opaque = true;
    for (rows, out) in bytes
        .chunks_exact(stride * 3)
        .zip(output.chunks_exact_mut(stride / 3))
    {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let (a, rest) = rows.split_at(stride);
        let (b, c) = rest.split_at(stride);
        for (((dst, &x), &y), &z) in vertical.iter_mut().zip(a).zip(b).zip(c) {
            *dst = u16::from(x) + u16::from(y) + u16::from(z);
        }
        for (src, dst) in vertical
            .as_chunks::<12>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0)
        {
            let sum = |i: usize| src[i] + src[i + 4] + src[i + 8];
            opaque &= sum(3) == 9 * 255;
            *dst = [0, 1, 2, 3].map(|i| ((sum(i) + 4) / 9) as u8);
        }
    }
    opaque
}

#[inline(never)]
fn reduce_eight(bytes: &[u8], output: &mut [u8], stride: usize, cancel: &AtomicBool) -> bool {
    // Independent contiguous lanes for the widening adds. Even the final
    // rounded sum fits u16 (64 * 255 + 32).
    let mut vertical = vec![0u16; stride];
    let mut opaque = true;
    for (rows, out) in bytes
        .chunks_exact(stride * 8)
        .zip(output.chunks_exact_mut(stride / 8))
    {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        vertical.fill(0);
        for row in rows.chunks_exact(stride) {
            for (sum, &value) in vertical.iter_mut().zip(row) {
                *sum += u16::from(value);
            }
        }
        for (src, dst) in vertical
            .as_chunks::<32>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0)
        {
            let mut sums = [0u16; 4];
            for pixel in src.as_chunks::<4>().0 {
                for i in 0..4 {
                    sums[i] += pixel[i];
                }
            }
            opaque &= sums[3] == 64 * 255;
            *dst = sums.map(|sum| ((sum + 32) >> 6) as u8);
        }
    }
    opaque
}
