mod backend;
mod frame;
mod glyph_cache;
mod patch;
mod pdf_assets;
mod resample;
mod stroke;
pub(super) use backend::{RasterBackend, RasterRequest, RasterTarget, TypstCpuBackend};
pub(super) use pdf_assets::PdfAssetCache;
mod thumbnail;
use super::geometry::density;
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey, TileRect};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[cfg(test)]
pub(super) use thumbnail::downsample;
pub(super) use thumbnail::{THUMB_EDGE, ThumbnailPlan};
use typst_layout::Page;
use typst_library::{
    foundations::Smart,
    layout::{Abs, Frame, FrameItem, Point, Size, Transform},
    visualize::{Color, Geometry, Gradient, ImageKind, Paint, RelativeTo},
};

pub(crate) const MAX_BYTES: usize = 32 << 20;
const MAX_EDGE: u32 = 4096;

/// Matches GPUI 0.3.0 including its floating point truncation. The input
/// must contain one premultiplied RGBA pixel. Do not convert a second time.
fn swap_rgba_pa_to_bgra(pixel: &mut [u8]) {
    pixel.swap(0, 2);
    if pixel[3] > 0 && pixel[3] < 255 {
        let alpha = f32::from(pixel[3]) / 255.;
        for c in &mut pixel[..3] {
            *c = (f32::from(*c) / alpha) as u8
        }
    }
}

// Match typst-render's f32 multiplication and rounding exactly, including
// 1px minimums. Never compute the output after entering render().
fn dimensions(size: Size, k: i16) -> Option<TileRect> {
    dimensions_at(size, density(k))
}

pub(super) fn dimensions_at(size: Size, p: f32) -> Option<TileRect> {
    let axis = |pt: f64| {
        let n = pt as f32 * p;
        (n.is_finite() && n > 0. && n < u32::MAX as f32).then(|| n.round().max(1.) as u32)
    };
    Some(TileRect {
        x: 0,
        y: 0,
        width: axis(size.x.to_pt())?,
        height: axis(size.y.to_pt())?,
    })
}

/// Only split pages that exceed a single native image or scratch budget.
pub(super) const TILE_EDGE: u32 = 1024;
// Keep the scan converter's clip outside the visible AA fringe. Clamp at
// paper edges so a crop never reveals content outside the original page.
const OVERSCAN: u32 = 8;
pub(super) const TILE_SCRATCH: usize = 4 * ((TILE_EDGE + 2 * OVERSCAN) as usize).pow(2);
pub(crate) const UPLOAD_LIMIT: usize = MAX_BYTES;
const _: () = assert!(TILE_EDGE as usize * TILE_EDGE as usize * 4 <= UPLOAD_LIMIT);
const MIN_EDGE: u32 = 128;
const PATCH_BUDGET: usize = SCRATCH_PER_WORKER / 4;

#[derive(Clone, Copy)]
enum Grid {
    Whole,
    Fixed,
    Clipped(u32),
}

/// Physical extent and drawing identity at one exact density. A bucket
/// remains useful for proximity search, but even two identical integer
/// extents in the same bucket can contain different subpixel glyph positions.
#[derive(Clone, Copy)]
pub(super) struct NativePage {
    pub full: RasterKey,
    grid: Grid,
    patch_edge: u32,
}

impl NativePage {
    pub fn tiled(self) -> bool {
        !matches!(self.grid, Grid::Whole)
    }

    pub fn clipped(self) -> bool {
        matches!(self.grid, Grid::Clipped(_))
    }

    // The first subdivision budgets the whole image stack. A rotated image
    // or unusual mask can need more than that estimate. Halve the edge again
    // until each actual worker preflight fits or the minimum edge is reached.
    pub fn refine(&mut self) -> bool {
        let edge = match self.grid {
            Grid::Whole | Grid::Fixed => self.patch_edge,
            Grid::Clipped(n) if n > MIN_EDGE => n / 2,
            Grid::Clipped(_) => return false,
        };
        self.grid = Grid::Clipped(edge);
        true
    }

    /// Intersect with the page first. Anchor crops to the paper, never the
    /// viewport, so panning only requests newly exposed grid cells.
    pub fn tiles(self, region: TileRect) -> impl Iterator<Item = RasterKey> {
        let full = self.full.tile_rect;
        let edge = match self.grid {
            Grid::Whole => full.width.max(full.height),
            Grid::Fixed => TILE_EDGE,
            Grid::Clipped(edge) => edge,
        };
        let cells = |start: u32, length: u32, max: u32| {
            let end = start.saturating_add(length).min(max);
            let first = start / edge;
            first..if end > start {
                end.div_ceil(edge)
            } else {
                first
            }
        };
        let cols = cells(region.x, region.width, full.width);
        cells(region.y, region.height, full.height).flat_map(move |row| {
            cols.clone().map(move |col| {
                let (x, y) = (col * edge, row * edge);
                let right = x.saturating_add(edge).min(full.width);
                let bottom = y.saturating_add(edge).min(full.height);
                let tile_rect = if self.clipped() {
                    let x = x.max(region.x);
                    let y = y.max(region.y);
                    TileRect {
                        x,
                        y,
                        width: right.min(region.x.saturating_add(region.width)) - x,
                        height: bottom.min(region.y.saturating_add(region.height)) - y,
                    }
                } else {
                    TileRect {
                        x,
                        y,
                        width: right - x,
                        height: bottom - y,
                    }
                };
                RasterKey {
                    tile_rect,
                    ..self.full
                }
            })
        })
    }
}

/// Prepared once by the indexer. Smaller requests require only two rounded
/// multiplications at the selected density, never a walk of the page frame.
#[derive(Clone, Copy)]
pub(super) struct OutputPlan {
    size: Size,
    images: ImageProfile,
    pub requires_scratch: bool,
    main: Option<(i16, TileRect)>,
    thumb: Option<(i16, TileRect)>,
}

impl OutputPlan {
    pub fn new(page: &Page) -> Self {
        let size = page.frame.size();
        let mut images = ImageProfile::default();
        images.measure(&page.frame);
        Self {
            size,
            images,
            requires_scratch: images.scratch
                || matches!(
                    page.fill_or_white(),
                    Some(Paint::Gradient(_) | Paint::Tiling(_))
                ),
            main: output_limit(size, false),
            thumb: output_limit(size, true),
        }
    }

    pub fn thumbnail(&self) -> ThumbnailPlan {
        ThumbnailPlan::new(self.images.has_pdf)
    }

    pub fn thumbnail_key(
        &self,
        page_digest: [u8; 32],
        target: Option<(u32, u32)>,
    ) -> Option<RasterKey> {
        let Some(target) = target else {
            return self.key(page_digest, 0, true);
        };
        let (width, height) =
            super::engine::ThumbnailDemand::fit(target, self.size.x.to_pt(), self.size.y.to_pt())?;
        let tile_rect = TileRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        if width.max(height) > MAX_EDGE || tile_rect.byte_len()? > MAX_BYTES {
            return None;
        }
        let density = f64::from(width.max(height)) / self.size.x.to_pt().max(self.size.y.to_pt());
        Some(RasterKey {
            page_digest,
            dpi_bucket: (4. * (density as f32).log2()).round() as i16,
            tile_rect,
        })
    }

    pub fn native(&self, digest: [u8; 32], dpi_bucket: i16, p: f32) -> Option<NativePage> {
        let tile_rect = dimensions_at(self.size, p)?;
        let tiled = tile_rect.width.max(tile_rect.height) > MAX_EDGE
            || tile_rect.byte_len()? > UPLOAD_LIMIT;
        // Bind the exact IEEE density to the visual digest. Tiles (including
        // the upper left at 0,0) must never alias a whole-page cache entry.
        // Keep thumbnails in their own namespace even if an exact native
        // render happens to round to the same size and quarter octave.
        let page_digest = *blake3::Hasher::new()
            .update(b"typeditor/native/v1")
            .update(&digest)
            .update(&p.to_bits().to_le_bytes())
            .finalize()
            .as_bytes();
        Some(NativePage {
            full: RasterKey {
                page_digest,
                dpi_bucket,
                tile_rect,
            },
            grid: if tiled { Grid::Fixed } else { Grid::Whole },
            patch_edge: self.images.patch_edge(),
        })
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

// Collected once off the UI thread. Textures are built serially, but all
// cropped RGBA inputs live together until the renderer finishes the tile.
#[derive(Default, Clone, Copy)]
struct ImageProfile {
    raster_layers: usize,
    has_pdf: bool,
    scratch: bool,
}

impl ImageProfile {
    fn measure(&mut self, frame: &Frame) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Group(g) => {
                    self.scratch |= g.clip.is_some();
                    self.measure(&g.frame);
                }
                FrameItem::Shape(s, _) => {
                    self.scratch |= s
                        .fill
                        .as_ref()
                        .is_some_and(|p| !matches!(p, Paint::Solid(_)))
                        || s.stroke
                            .as_ref()
                            .is_some_and(|s| !matches!(s.paint, Paint::Solid(_)));
                }
                FrameItem::Text(t) => {
                    self.scratch |= !matches!(t.fill, Paint::Solid(_))
                        || t.stroke
                            .as_ref()
                            .is_some_and(|s| !matches!(s.paint, Paint::Solid(_)));
                }
                FrameItem::Image(image, ..) => {
                    self.scratch = true;
                    match image.kind() {
                        ImageKind::Raster(_) => self.raster_layers += 1,
                        ImageKind::Pdf(_) => self.has_pdf = true,
                        ImageKind::Svg(_) => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn patch_edge(self) -> u32 {
        let mut edge = TILE_EDGE;
        // Two texels of filter support on either side, and both the raw
        // bytes and the decoded RGBA pixels for each overlapping layer.
        while edge > MIN_EDGE
            && self.raster_layers > PATCH_BUDGET / (8 * (edge as usize + 4).pow(2))
        {
            edge /= 2;
        }
        edge
    }
}

fn output_limit(size: Size, thumbnail: bool) -> Option<(i16, TileRect)> {
    let long = size.x.to_pt().max(size.y.to_pt());
    if !long.is_finite() || long <= 0. || !(long as f32).is_finite() {
        return None;
    }
    if thumbnail {
        let p = THUMB_EDGE as f32 / long as f32;
        return Some(((4. * p.log2()).round() as i16, dimensions_at(size, p)?));
    }
    let edge = MAX_EDGE;
    let limit = (4. * (f64::from(edge) / long).log2()).floor() as i16;
    let start = limit.clamp(-504, 504);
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

#[cfg(test)]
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
// invalid content, a cancelled request, or invalid device dimensions.
// A tiny density can also round a tiling to zero pixels.
enum PreflightError {
    TooLarge,
    TooSmall,
    Stop,
}

type Check = Result<(), PreflightError>;

pub(super) const SCRATCH_PER_WORKER: usize = 64 << 20;

// Each worker gets 64 MiB of scratch in addition to its cache-reserved
// output (up to 32 MiB). Only nested masks, tiling cells and the active
// draw's temporary textures overlap. Cached PDFs have a separate ledger.
struct Preflight<'a> {
    p: f32,
    cancel: &'a AtomicBool,
}

impl Preflight<'_> {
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
        for (i, (_, item)) in frame.items().enumerate() {
            if i % 128 == 0 && self.cancel.load(Ordering::Relaxed) {
                return Err(PreflightError::Stop);
            }
            match item {
                FrameItem::Group(g) => {
                    let cost = if g.clip.is_some() {
                        mask + mask.min(frame::BAND_PIXELS as usize)
                    } else {
                        0
                    };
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
                    let width = ts.sx.get().hypot(ts.ky.get()) * size.x.to_pt() * f64::from(self.p);
                    let height =
                        ts.kx.get().hypot(ts.sy.get()) * size.y.to_pt() * f64::from(self.p);
                    if !width.is_finite() || !height.is_finite() {
                        return Err(PreflightError::Stop);
                    }
                    let w = width.ceil() + 1.;
                    let h = height.ceil() + 1.;
                    let bytes = match image.kind() {
                        // Only a reduced copy is worker scratch. A magnified
                        // PDF is sampled directly from the capped LRU surface.
                        ImageKind::Pdf(_) if width.min(height) >= f64::from(MAX_EDGE) => 0.,
                        ImageKind::Pdf(_) => w.min(MAX_EDGE.into()) * h.min(MAX_EDGE.into()) * 4.,
                        ImageKind::Raster(src) => (w * h * 12.)
                            .max(w * h * 4. + resample::resize_scratch(src.dynamic(), w)),
                        ImageKind::Svg(_) => w * h * 12.,
                    };
                    if bytes > available as f64 {
                        return Err(PreflightError::TooLarge);
                    }
                }
                FrameItem::Text(t) => {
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

    fn check(page: &Page, p: f32, mask: usize, cancel: &AtomicBool, copied: usize) -> Check {
        if cancel.load(Ordering::Relaxed) {
            return Err(PreflightError::Stop);
        }
        let available = SCRATCH_PER_WORKER
            .checked_sub(copied)
            .ok_or(PreflightError::TooLarge)?;
        let mut check = Preflight { p, cancel };
        let size = page.frame.size();
        if let Some(fill) = page.fill_or_white() {
            check.paint(&fill, size, Some(size), available)?
        }
        check.frame(&page.frame, size, Transform::identity(), mask, available)
    }
}

// Keep the original hard frame as the paint coordinate system (notably
// for gradients). The outer frame is the renderer's bounded destination.
fn crop(page: &Page, rect: TileRect, p: f32, paper: PaperColorMode) -> Page {
    let pt = |n: u32| Abs::pt(f64::from(n) / f64::from(p));
    let mut tile = page.clone();
    let mut frame = Frame::hard(Size::new(pt(rect.width), pt(rect.height)));
    let origin = Point::new(-pt(rect.x), -pt(rect.y));
    if let Some(mut paint) = page
        .fill_or_white()
        .filter(|f| !matches!(f, Paint::Solid(_)))
    {
        if paper == PaperColorMode::DarkPaper {
            darken(&mut paint);
        }
        tile.fill = Smart::Custom(None);
        frame.push(
            origin,
            FrameItem::Shape(
                Geometry::Rect(page.frame.size()).filled(paint),
                typst::syntax::Span::detached(),
            ),
        );
    }
    frame.push_frame(origin, page.frame.clone());
    tile.frame = frame;
    tile
}

// On a scratch miss, drop disjoint draws and bound visible image windows.
// Share one allocation ledger across the complete transformed layer stack.
fn window_images(
    frame: &mut Frame,
    ts: Transform,
    clip: Size,
    density: f64,
    remaining: &mut usize,
    cancel: &AtomicBool,
) -> Option<()> {
    let original = frame.clone();
    *remaining = remaining.checked_sub(size_of_val(original.items().as_slice()))?;
    for (_, item) in original.items() {
        if let FrameItem::Text(text) = item {
            *remaining = remaining.checked_sub(size_of_val(text.glyphs.as_slice()))?;
        }
    }
    let mut positions = original.items().map(|(pos, _)| *pos);
    let mut ok = true;
    frame.retain(|item| {
        let Some(pos) = positions.next() else {
            ok = false;
            return true;
        };
        if !ok || cancel.load(Ordering::Relaxed) {
            ok = false;
            return true;
        }
        match item {
            FrameItem::Group(group) => {
                let child = ts
                    .pre_concat(Transform::translate(pos.x, pos.y))
                    .pre_concat(group.transform);
                ok = window_images(&mut group.frame, child, clip, density, remaining, cancel)
                    .is_some();
                true
            }
            FrameItem::Image(image, size, span) => {
                let transform = ts.pre_concat(Transform::translate(pos.x, pos.y));
                let Some(inv) = transform.invert() else {
                    return false;
                };
                let corners = [
                    Point::zero(),
                    Point::new(clip.x, Abs::zero()),
                    Point::new(Abs::zero(), clip.y),
                    Point::new(clip.x, clip.y),
                ]
                .map(|pt| pt.transform(inv));
                let scale = density * transform.sx.get().hypot(transform.kx.get());
                let axis = |values: [Abs; 4], length: Abs| {
                    let n = length.to_pt();
                    let start = values
                        .iter()
                        .map(|v| v.to_pt())
                        .fold(f64::INFINITY, f64::min);
                    let end = values
                        .iter()
                        .map(|v| v.to_pt())
                        .fold(f64::NEG_INFINITY, f64::max);
                    let margin = 2. / scale;
                    ((start - margin).max(0.), (end + margin).min(n))
                };
                let (left, right) = axis(corners.map(|pt| pt.x), size.x);
                let (top, bottom) = axis(corners.map(|pt| pt.y), size.y);
                if right <= left || bottom <= top {
                    return false;
                }
                let bounds = [left, top, right, bottom];
                let patch = match image.kind() {
                    ImageKind::Raster(source) => patch::raster(
                        source,
                        *size,
                        bounds,
                        scale,
                        image.scaling(),
                        remaining,
                        cancel,
                    ),
                    ImageKind::Svg(source) => {
                        patch::svg(source, *size, bounds, scale, image.scaling(), remaining)
                    }
                    ImageKind::Pdf(_) => return true,
                };
                let Some((offset, extent, sub)) = patch else {
                    ok = false;
                    return false;
                };
                let mut layer = Frame::soft(*size);
                layer.push(offset, FrameItem::Image(sub, extent, *span));
                *item = FrameItem::Group(typst::layout::GroupItem::new(layer));
                true
            }
            _ => true,
        }
    });
    ok.then_some(())
}

#[cfg(test)]
pub(super) fn render_native(
    page: &Page,
    key: RasterKey,
    paper: PaperColorMode,
    p: f32,
    cancel: &AtomicBool,
) -> Option<(RasterKey, BgraBuffer)> {
    render_region(page, key, paper, p, cancel, 0, &PdfAssetCache::new())
}

fn render_region(
    page: &Page,
    key: RasterKey,
    paper: PaperColorMode,
    p: f32,
    cancel: &AtomicBool,
    scratch: usize,
    assets: &PdfAssetCache,
) -> Option<(RasterKey, BgraBuffer)> {
    let rect = key.tile_rect;
    let full = dimensions_at(page.frame.size(), p)?;
    let len = rect.byte_len()?;
    if len > MAX_BYTES
        || rect.width.max(rect.height) > MAX_EDGE
        || rect.x.checked_add(rect.width)? > full.width
        || rect.y.checked_add(rect.height)? > full.height
    {
        return None;
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Only the CPU thumbnail caller reserves an intermediate surface at
    // this boundary. Tile scratch is added after choosing the sampling mode.
    let lcd_text = scratch == 0;
    let options = RenderOptions { scratch, lcd_text };
    let mut pixels = if rect == full {
        render_at(page, full, paper, p, cancel, options, assets)?.take()
    } else {
        // Clipping a long edge at different positions changes tiny-skia's
        // fixed-point slope even well beyond its AA fringe. Split arbitrary
        // overlapping requests at the same page-anchored cell boundaries.
        // Refined cells retain their smaller scratch footprint.
        let edge = rect
            .width
            .max(rect.height)
            .next_power_of_two()
            .clamp(MIN_EDGE, TILE_EDGE);
        let mut output = vec![0; len];
        let cells = |start: u32, length: u32| start / edge..(start + length).div_ceil(edge);
        for row in cells(rect.y, rect.height) {
            for col in cells(rect.x, rect.width) {
                let (x, y) = (col * edge, row * edge);
                let right = x.saturating_add(edge).min(full.width);
                let bottom = y.saturating_add(edge).min(full.height);
                let left = x.saturating_sub(OVERSCAN);
                let top = y.saturating_sub(OVERSCAN);
                let padded = TileRect {
                    x: left,
                    y: top,
                    width: right.saturating_add(OVERSCAN).min(full.width) - left,
                    height: bottom.saturating_add(OVERSCAN).min(full.height) - top,
                };
                let tile = crop(page, padded, p, paper);
                let map = render_at(
                    &tile,
                    padded,
                    paper,
                    p,
                    cancel,
                    RenderOptions {
                        scratch: scratch.checked_add(padded.byte_len()?)?,
                        ..options
                    },
                    assets,
                )?;
                let x0 = x.max(rect.x);
                let bytes = (right.min(rect.x + rect.width) - x0) as usize * 4;
                for dy in y.max(rect.y)..bottom.min(rect.y + rect.height) {
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    let src = ((dy - top) * padded.width + (x0 - left)) as usize * 4;
                    let dst = ((dy - rect.y) * rect.width + (x0 - rect.x)) as usize * 4;
                    output[dst..dst + bytes].copy_from_slice(&map.data()[src..src + bytes]);
                }
            }
        }
        output
    };
    if pixels.capacity() > len {
        return None;
    }
    // Crop preserves solid paper, dark paper preserves its alpha, and all
    // draws onto the paper preserve an opaque destination.
    let opaque = matches!(page.fill_or_white(), Some(Paint::Solid(color))
        if color.to_rgb().into_components().3 == 1.);
    for block in pixels.chunks_mut(4 * 4096) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (block, _) = block.as_chunks_mut::<4>();
        if opaque {
            for pixel in block {
                pixel.swap(0, 2);
            }
        } else {
            for pixel in block {
                swap_rgba_pa_to_bgra(pixel);
            }
        }
    }
    Some((key, BgraBuffer::new(rect.width, rect.height, pixels)?))
}

#[derive(Clone, Copy)]
struct RenderOptions {
    scratch: usize,
    lcd_text: bool,
}

fn render_at(
    page: &Page,
    rect: TileRect,
    paper: PaperColorMode,
    p: f32,
    cancel: &AtomicBool,
    RenderOptions { scratch, lcd_text }: RenderOptions,
    assets: &PdfAssetCache,
) -> Option<tiny_skia::Pixmap> {
    let mask = rect.byte_len()? / 4;
    let filtered;
    let source = match Preflight::check(page, p, mask, cancel, scratch) {
        Ok(()) => page,
        Err(PreflightError::TooLarge) => {
            let mut clipped = page.clone();
            let clip = clipped.frame.size();
            let mut remaining = PATCH_BUDGET;
            window_images(
                &mut clipped.frame,
                Transform::identity(),
                clip,
                f64::from(p),
                &mut remaining,
                cancel,
            )?;
            let copied = scratch + PATCH_BUDGET - remaining;
            Preflight::check(&clipped, p, mask, cancel, copied).ok()?;
            filtered = clipped;
            &filtered
        }
        Err(_) => return None,
    };
    frame::render(source, rect, p, paper, lcd_text, cancel, assets)
}

#[cfg(test)]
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
    render_native(page, key, paper, density(key.dpi_bucket), cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use typst_library::foundations::Content;

    #[test]
    fn straight_bgra_matches_gpui_at_every_alpha() {
        for alpha in 0..=255u8 {
            let mut pixel = [alpha / 3, alpha / 2, alpha, alpha];
            let mut expected = pixel;
            gpui::swap_rgba_pa_to_bgra(&mut expected);
            swap_rgba_pa_to_bgra(&mut pixel);
            assert_eq!(pixel, expected);
        }
    }

    #[test]
    fn region_conversion_matches_gpui_across_block_boundary() {
        let mut frame = Frame::hard(Size::new(Abs::pt(65.), Abs::pt(65.)));
        frame.push(
            Point::new(Abs::pt(1.), Abs::pt(63.)),
            FrameItem::Shape(
                Geometry::Rect(Size::new(Abs::pt(2.), Abs::pt(2.)))
                    .filled(Color::from_u8(210, 118, 36, 128)),
                typst::syntax::Span::detached(),
            ),
        );
        let mut page = Page {
            frame,
            bleed: Default::default(),
            fill: Smart::Auto,
            numbering: None,
            supplement: Content::empty(),
            number: 1,
        };
        let full = dimensions_at(page.frame.size(), 1.).unwrap();
        let tile = TileRect {
            x: 1,
            width: 64,
            ..full
        };
        let cancel = AtomicBool::new(false);
        let assets = PdfAssetCache::new();
        for fill in [Smart::Auto, Smart::Custom(None)] {
            let opaque = matches!(fill, Smart::Auto);
            page.fill = fill;
            for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
                let rgba = frame::render(&page, full, 1., paper, true, &cancel, &assets).unwrap();
                for rect in [full, tile] {
                    let key = RasterKey {
                        page_digest: [0; 32],
                        dpi_bucket: 0,
                        tile_rect: rect,
                    };
                    let (_, bgra) =
                        render_region(&page, key, paper, 1., &cancel, 0, &assets).unwrap();
                    let (pixels, _) = bgra.pixels().as_chunks::<4>();
                    assert_eq!(pixels[0][3], if opaque { 255 } else { 0 });
                    assert_eq!(pixels[4096][3], if opaque { 255 } else { 128 });
                    let expected = rgba
                        .data()
                        .chunks_exact(full.width as usize * 4)
                        .flat_map(|row| row[rect.x as usize * 4..].as_chunks::<4>().0);
                    for (actual, mut expected) in pixels.iter().zip(expected.copied()) {
                        gpui::swap_rgba_pa_to_bgra(&mut expected);
                        assert_eq!(*actual, expected);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod regressions;
