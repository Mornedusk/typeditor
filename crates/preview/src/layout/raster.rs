use super::geometry::density;
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey, TileRect};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use typst_layout::Page;
use typst_library::{
    foundations::Smart,
    layout::{Abs, Frame, FrameItem, Size, Transform},
    visualize::{Color, Gradient, Paint, RelativeTo},
};

const MAX_BYTES: usize = 2 << 20;
const MAX_EDGE: u32 = 4096;

/// Matches GPUI 0.3.0 including its floating point truncation. The input
/// must contain one premultiplied RGBA pixel. Do not convert a second time.
pub fn swap_rgba_pa_to_bgra(pixel: &mut [u8]) {
    pixel.swap(0, 2);
    if pixel[3] > 0 {
        let alpha = f32::from(pixel[3]) / 255.;
        for c in &mut pixel[..3] {
            *c = (f32::from(*c) / alpha) as u8
        }
    }
}

// Match typst-render's f32 multiplication and rounding exactly, including
// 1px minimums. Never compute the output after entering render().
fn dimensions(size: Size, k: i16) -> Option<TileRect> {
    let p = density(k);
    let axis = |pt: f64| {
        let n = pt as f32 * p;
        (n.is_finite() && n > 0.).then(|| n.round().max(1.) as u32)
    };
    Some(TileRect {
        x: 0,
        y: 0,
        width: axis(size.x.to_pt())?,
        height: axis(size.y.to_pt())?,
    })
}

/// Prepared once by the indexer. Smaller requests require only two rounded
/// multiplications at the selected density, never a walk of the page frame.
#[derive(Clone, Copy)]
pub(super) struct OutputPlan {
    size: Size,
    main: Option<(i16, TileRect)>,
    thumb: Option<(i16, TileRect)>,
}

impl OutputPlan {
    pub fn new(page: &Page) -> Self {
        let size = page.frame.size();
        Self {
            size,
            main: output_limit(size, false),
            thumb: output_limit(size, true),
        }
    }

    pub fn key(&self, page_digest: [u8; 32], requested: i16, thumbnail: bool) -> Option<RasterKey> {
        let (ceiling, rect) = if thumbnail { self.thumb? } else { self.main? };
        let dpi_bucket = if thumbnail {
            ceiling
        } else {
            requested.clamp(-504, ceiling)
        };
        let tile_rect = if dpi_bucket == ceiling {
            rect
        } else {
            dimensions(self.size, dpi_bucket)?
        };
        Some(RasterKey {
            page_digest,
            dpi_bucket,
            tile_rect,
        })
    }
}

fn output_limit(size: Size, thumbnail: bool) -> Option<(i16, TileRect)> {
    let long = size.x.to_pt().max(size.y.to_pt());
    if !long.is_finite() || long <= 0. || !(long as f32).is_finite() {
        return None;
    }
    let edge = if thumbnail { 160 } else { MAX_EDGE };
    let limit = (4. * (f64::from(edge) / long).log2()).floor() as i16;
    // No region API in the locked renderer. A small page at high zoom
    // still falls back to the last whole-page density below 2x at 1 DPI.
    let start = if thumbnail { limit } else { limit.min(5) }.clamp(-504, 504);
    for k in (-504..=start).rev() {
        let rect = dimensions(size, k)?;
        if rect.width.max(rect.height) <= edge && rect.byte_len().is_some_and(|n| n <= MAX_BYTES) {
            return Some((k, rect));
        }
    }
    None
}

// Invert luminance while maintaining channel differences. Highly chromatic
// paint carries semantic information and is left unchanged.
fn invert(color: &mut Color) {
    let (r, g, b, a) = color.to_rgb().into_components();
    if r.max(g).max(b) - r.min(g).min(b) > 0.32 {
        return;
    }
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let shift = 0.93 - 1.81 * y;
    let byte = |c: f32| (c * 255.).round() as u8;
    *color = Color::from_u8(byte(r + shift), byte(g + shift), byte(b + shift), byte(a));
}

fn darken(paint: &mut Paint) {
    match paint {
        Paint::Solid(c) => invert(c),
        Paint::Gradient(g) => {
            let stops = match g {
                Gradient::Linear(g) => &mut Arc::make_mut(g).stops,
                Gradient::Radial(g) => &mut Arc::make_mut(g).stops,
                Gradient::Conic(g) => &mut Arc::make_mut(g).stops,
            };
            for (color, _) in stops {
                invert(color)
            }
        }
        // Tiling can contain arbitrary photographs.
        Paint::Tiling(_) => {}
    }
}

fn dark_frame(frame: &mut Frame, cancel: &AtomicBool) {
    frame.retain(|item| {
        if cancel.load(Ordering::Relaxed) {
            return true;
        }
        match item {
            FrameItem::Group(g) => dark_frame(&mut g.frame, cancel),
            FrameItem::Text(text) => {
                darken(&mut text.fill);
                if let Some(stroke) = &mut text.stroke {
                    darken(&mut stroke.paint)
                }
            }
            FrameItem::Image(..)
            | FrameItem::Shape(..)
            | FrameItem::Tag(_)
            | FrameItem::Link(..) => {}
        }
        true
    })
}

// A smaller density can recover texture and mask space. It cannot fix
// invalid content, a cancelled request, or the size of a dark frame copy.
// A tiny density can also round a tiling to zero pixels.
enum PreflightError {
    TooLarge,
    TooSmall,
    Stop,
}

type Check = Result<(), PreflightError>;

pub(super) const SCRATCH_PER_WORKER: usize = 32 << 20;

// Each of the two workers gets 32 MiB. Preflight the allocations the pinned
// renderer exposes in its model before materializing a dark copy or entering
// render(). Native decoder internals and global comemo still need RSS monitoring.
struct Preflight<'a> {
    p: f32,
    cancel: &'a AtomicBool,
    copy_remaining: Option<usize>,
}

impl Preflight<'_> {
    fn copy(&mut self, bytes: usize) -> Check {
        if let Some(n) = &mut self.copy_remaining {
            *n = n.checked_sub(bytes).ok_or(PreflightError::Stop)?
        }
        Ok(())
    }

    fn paint(
        &mut self,
        paint: &Paint,
        container: Size,
        item: Option<Size>,
        available: usize,
    ) -> Check {
        match paint {
            Paint::Solid(_) => Ok(()),
            Paint::Gradient(g) => {
                self.copy(size_of_val(g.stops_ref()))?;
                let size = match g.unwrap_relative(item.is_none()) {
                    RelativeTo::Self_ => item.unwrap_or_default(),
                    RelativeTo::Parent => container,
                };
                let edge = |n: Abs| (n.to_pt().abs() as f32 * self.p).ceil().max(self.p.ceil());
                (edge(size.x) * edge(size.y) * 4. <= available as f32)
                    .then_some(())
                    .ok_or(PreflightError::TooLarge)
            }
            Paint::Tiling(t) => {
                let size = t.size() + t.spacing();
                let edge = |n: Abs| (n.to_pt() as f32 * self.p).round() as usize;
                let pixels = edge(size.x)
                    .checked_mul(edge(size.y))
                    .ok_or(PreflightError::TooLarge)?;
                if pixels == 0 {
                    return Err(PreflightError::TooSmall);
                }
                let remaining = pixels
                    .checked_mul(4)
                    .and_then(|bytes| available.checked_sub(bytes))
                    .ok_or(PreflightError::TooLarge)?;
                self.frame(
                    t.frame(),
                    t.size(),
                    Transform::identity(),
                    pixels,
                    remaining,
                )
            }
        }
    }

    fn frame(
        &mut self,
        frame: &Frame,
        container: Size,
        ts: Transform,
        mask: usize,
        available: usize,
    ) -> Check {
        self.copy(size_of_val(frame.items().as_slice()))?;
        for (i, (_, item)) in frame.items().enumerate() {
            if i % 128 == 0 && self.cancel.load(Ordering::Relaxed) {
                return Err(PreflightError::Stop);
            }
            match item {
                FrameItem::Group(g) => {
                    let cost = if g.clip.is_some() { mask } else { 0 };
                    let parent = if g.frame.kind().is_hard() {
                        g.frame.size()
                    } else {
                        container
                    };
                    self.frame(
                        &g.frame,
                        parent,
                        ts.pre_concat(g.transform),
                        mask,
                        available
                            .checked_sub(cost)
                            .ok_or(PreflightError::TooLarge)?,
                    )?;
                }
                FrameItem::Image(image, size, _) => {
                    let aspect = image.width() / image.height();
                    let scale = ts.sx.get().hypot(ts.kx.get()) * f64::from(self.p);
                    let w = (scale * size.x.to_pt().max(aspect * size.y.to_pt())).ceil() + 1.;
                    let h = (w / aspect).ceil() + 1.;
                    if !w.is_finite() || !h.is_finite() {
                        return Err(PreflightError::Stop);
                    }
                    if w * h * 12. > available as f64 {
                        return Err(PreflightError::TooLarge);
                    }
                }
                FrameItem::Text(t) => {
                    self.copy(size_of_val(t.glyphs.as_slice()))?;
                    self.paint(&t.fill, container, None, available)?;
                    if let Some(s) = &t.stroke {
                        self.paint(&s.paint, container, None, available)?
                    }
                }
                FrameItem::Shape(s, _) => {
                    if let Some(fill) = &s.fill
                        && !matches!(fill, Paint::Solid(_))
                    {
                        self.paint(fill, container, Some(s.bbox(false).size()), available)?;
                    }
                    if let Some(stroke) = &s.stroke
                        && !matches!(stroke.paint, Paint::Solid(_))
                    {
                        self.paint(
                            &stroke.paint,
                            container,
                            Some(s.bbox(true).size()),
                            available,
                        )?;
                    }
                }
                FrameItem::Tag(_) | FrameItem::Link(..) => {}
            }
        }
        Ok(())
    }

    fn check(
        page: &Page,
        paper: PaperColorMode,
        p: f32,
        mask: usize,
        cancel: &AtomicBool,
    ) -> Check {
        if cancel.load(Ordering::Relaxed) {
            return Err(PreflightError::Stop);
        }
        let copy_remaining = (paper == PaperColorMode::DarkPaper).then_some(16 << 20);
        let available = SCRATCH_PER_WORKER - copy_remaining.unwrap_or_default();
        let mut check = Preflight {
            p,
            cancel,
            copy_remaining,
        };
        let size = page.frame.size();
        if let Some(fill) = page.fill_or_white() {
            check.paint(&fill, size, Some(size), available)?
        }
        check.frame(&page.frame, size, Transform::identity(), mask, available)
    }
}

// Run only on a raster worker. The output reservation remains an upper
// bound throughout. Six probes cover 56 lower quarter-octaves, enough to
// reduce even the longest admissible 4096 px edge below one pixel. Search
// for the highest fitting bucket and allocate exactly one output pixmap.
fn scratch_plan(
    page: &Page,
    requested: RasterKey,
    paper: PaperColorMode,
    cancel: &AtomicBool,
) -> Option<RasterKey> {
    let check = |k, rect: TileRect| {
        let pixels = rect.byte_len().ok_or(PreflightError::TooLarge)? / 4;
        Preflight::check(page, paper, density(k), pixels, cancel)
    };
    match check(requested.dpi_bucket, requested.tile_rect) {
        Ok(()) => return Some(requested),
        Err(PreflightError::TooLarge) => {}
        Err(PreflightError::TooSmall | PreflightError::Stop) => return None,
    }
    let mut lo = requested.dpi_bucket.saturating_sub(56).max(-504);
    let mut hi = requested.dpi_bucket.checked_sub(1)?;
    let mut best = None;
    while lo <= hi {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let k = lo + (hi - lo) / 2;
        let Some(rect) = dimensions(page.frame.size(), k) else {
            lo = k + 1;
            continue;
        };
        match check(k, rect) {
            Ok(()) => {
                best = Some(RasterKey {
                    dpi_bucket: k,
                    tile_rect: rect,
                    ..requested
                });
                lo = k + 1;
            }
            Err(PreflightError::TooSmall) => lo = k + 1,
            Err(PreflightError::TooLarge) => hi = k - 1,
            Err(PreflightError::Stop) => return None,
        }
    }
    best
}

pub(super) fn render(
    page: &Page,
    key: RasterKey,
    paper: PaperColorMode,
    cancel: &AtomicBool,
) -> Option<(RasterKey, BgraBuffer)> {
    let rect = key.tile_rect;
    let len = rect.byte_len()?;
    if cancel.load(Ordering::Relaxed)
        || dimensions(page.frame.size(), key.dpi_bucket) != Some(rect)
        || len > MAX_BYTES
        || rect.width.max(rect.height) > MAX_EDGE
    {
        return None;
    }
    let key = scratch_plan(page, key, paper, cancel)?;
    let rect = key.tile_rect;
    let p = f64::from(density(key.dpi_bucket));
    let len = rect.byte_len()?;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut copy;
    let page = if paper == PaperColorMode::DarkPaper {
        copy = page.clone();
        let mut fill = page.fill_or_white();
        if let Some(paint) = &mut fill {
            darken(paint)
        }
        copy.fill = Smart::Custom(fill);
        dark_frame(&mut copy.frame, cancel);
        &copy
    } else {
        page
    };
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let options = typst_render::RenderOptions {
        pixel_per_pt: p.into(),
        render_bleed: false,
    };
    let pixmap = typst_render::render(page, &options);
    if cancel.load(Ordering::Relaxed)
        || (pixmap.width(), pixmap.height()) != (rect.width, rect.height)
    {
        return None;
    }
    let mut pixels = pixmap.take();
    if pixels.capacity() > len {
        return None;
    }
    for block in pixels.chunks_mut(4 * 128) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for pixel in block.as_chunks_mut::<4>().0 {
            swap_rgba_pa_to_bgra(pixel)
        }
    }
    Some((key, BgraBuffer::new(rect.width, rect.height, pixels)?))
}
