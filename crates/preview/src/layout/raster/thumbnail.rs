//! Worker-only thumbnail sampling. Coordinates use integer subpixels so
//! fractional edge contributions never depend on accumulated float error.
use super::super::cache::PixelSource;
use super::{PdfAssetCache, dimensions_at, render_region};
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey, TileRect};
use std::sync::atomic::{AtomicBool, Ordering};
use typst_layout::Page;

pub(in crate::layout) const THUMB_EDGE: u32 = 320;

// PDF stroke quality is determined by the independent asset tier.
#[derive(Clone, Copy)]
pub(crate) struct ThumbnailPlan {
    pub(in crate::layout) has_pdf: bool,
    edge: u32,
}

impl ThumbnailPlan {
    pub fn new(has_pdf: bool) -> Self {
        Self {
            has_pdf,
            edge: THUMB_EDGE,
        }
    }

    pub fn for_extent(self, rect: TileRect) -> Self {
        Self {
            edge: rect.width.max(rect.height),
            ..self
        }
    }

    pub fn min_fallback(self) -> u32 {
        if self.has_pdf { 2 * THUMB_EDGE } else { 0 }
    }

    pub fn min_source(self) -> u32 {
        (2 * self.edge).max(self.min_fallback())
    }

    pub fn cold_edge(self) -> u32 {
        3 * if self.has_pdf {
            self.edge.max(THUMB_EDGE)
        } else {
            self.edge
        }
    }

    pub fn density(page: &Page, edge: u32) -> f32 {
        let size = page.frame.size();
        edge as f32 / size.x.to_pt().max(size.y.to_pt()) as f32
    }
}

pub(in crate::layout) fn render_thumbnail(
    page: &Page,
    key: RasterKey,
    paper: PaperColorMode,
    plan: ThumbnailPlan,
    cancel: &AtomicBool,
    assets: &PdfAssetCache,
) -> Option<(RasterKey, BgraBuffer)> {
    let size = page.frame.size();
    let dest = key.tile_rect;
    // Keep the established PDF sampling density for fine strokes. If
    // preflight rejects it, try the smaller PDF intermediate sizes.
    let fallback = (1..=if plan.has_pdf { 2 } else { 0 })
        .rev()
        .map(|factor| factor * plan.edge.max(THUMB_EDGE));
    let (rect, source) = std::iter::once(plan.cold_edge())
        .chain(fallback)
        .find_map(|edge| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let p = ThumbnailPlan::density(page, edge);
            let rect = dimensions_at(size, p)?;
            if rect.width < dest.width || rect.height < dest.height {
                return None;
            }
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
                assets,
            )?;
            Some((rect, source))
        })?;
    let thumb = downsample(source.pixels(), rect, dest, paper, cancel)?;
    Some((key, thumb))
}

// Each input pixel spans dst units and each output spans src units.
// A source row contributes to at most two destination rows.
pub(in crate::layout) fn downsample(
    bytes: &(impl PixelSource + ?Sized),
    source: TileRect,
    dest: TileRect,
    paper: PaperColorMode,
    cancel: &AtomicBool,
) -> Option<BgraBuffer> {
    let (w, h) = (source.width, source.height);
    let (dw, dh) = (dest.width, dest.height);
    if w < dw || h < dh || w.max(h) > super::MAX_EDGE || bytes.byte_len() != source.byte_len()? {
        return None;
    }
    let len = dest.byte_len()?;
    let mut output = vec![0; len];
    let stride = w as usize * 4;
    let reduced = if w == dw * 8 && h == dh * 8 {
        reduce_eight(bytes, &mut output, stride, cancel)?
    } else if w == dw * 3 && h == dh * 3 {
        reduce_three(bytes, &mut output, stride, cancel)?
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
    let mut opaque = true;
    for y in 0..h as usize {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let pixels = bytes.row(y, stride)?.as_chunks::<4>().0;
        if pixels.iter().fold(255, |alpha, pixel| alpha & pixel[3]) != 255 {
            opaque = false;
            break;
        }
    }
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
            let input = bytes.row(sy, stride)?.as_chunks::<4>().0;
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

pub(super) struct Span {
    pub(super) first: usize,
    pub(super) last: usize,
    left: u32,
    right: u32,
}

impl Span {
    pub(super) fn new(i: u32, src: u32, dst: u32) -> Self {
        let from = i * src;
        let to = from + src;
        Self {
            first: (from / dst) as usize,
            last: ((to - 1) / dst) as usize,
            left: dst - from % dst,
            right: (to - 1) % dst + 1,
        }
    }

    pub(super) fn weight(&self, index: usize, unit: u32) -> u32 {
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
fn reduce_three(
    bytes: &(impl PixelSource + ?Sized),
    output: &mut [u8],
    stride: usize,
    cancel: &AtomicBool,
) -> Option<bool> {
    // Sum full contiguous scanlines first so the compiler can vectorize
    // the widening adds independently of the three-column reduction.
    let mut vertical = vec![0u16; stride];
    let mut opaque = true;
    for (y, out) in output.chunks_exact_mut(stride / 3).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let a = bytes.row(y * 3, stride)?;
        let b = bytes.row(y * 3 + 1, stride)?;
        let c = bytes.row(y * 3 + 2, stride)?;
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
    Some(opaque)
}

#[inline(never)]
fn reduce_eight(
    bytes: &(impl PixelSource + ?Sized),
    output: &mut [u8],
    stride: usize,
    cancel: &AtomicBool,
) -> Option<bool> {
    // Independent contiguous lanes for the widening adds. Even the final
    // rounded sum fits u16 (64 * 255 + 32).
    let mut vertical = vec![0u16; stride];
    let mut opaque = true;
    for (y, out) in output.chunks_exact_mut(stride / 8).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        vertical.fill(0);
        for i in 0..8 {
            let row = bytes.row(y * 8 + i, stride)?;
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
    Some(opaque)
}
