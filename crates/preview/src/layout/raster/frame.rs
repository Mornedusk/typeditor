//! Frame traversal in point space. Only the device transform changes for a
//! crop. Hard frames establish paint coordinates independently of clipping.
mod ink;
#[cfg(test)]
mod text_tests;

use super::{
    PdfAssetCache, glyph_cache,
    resample::resize,
    stroke::{PATH_LIMIT, band_path, stroke_style},
};
use crate::contracts::{PaperColorMode, TileRect};
use ink::{Ink, LINEAR};
use sk::{Mask, Path, PathBuilder, Pixmap, Transform};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tiny_skia as sk;
use ttf_parser::{GlyphId, OutlineBuilder};
use typst_layout::Page;
use typst_library::{
    foundations::Smart,
    layout::{Abs, Frame, FrameItem, Size, Transform as LayoutTransform},
    text::{
        TextItem,
        color::{glyph_frame, should_outline},
    },
    visualize::{
        Color, Curve, CurveItem, FillRule, FixedStroke, Geometry, Image, ImageKind, ImageScaling,
        Paint, RelativeTo, Shape,
    },
};

pub(super) fn pt(n: Abs) -> f32 {
    n.to_pt() as f32
}
fn transform(t: typst_library::layout::Transform) -> Transform {
    Transform::from_row(
        t.sx.get() as _,
        t.ky.get() as _,
        t.kx.get() as _,
        t.sy.get() as _,
        pt(t.tx),
        pt(t.ty),
    )
}
fn rgba(color: &Color) -> [u8; 4] {
    let (r, g, b, a) = color.to_rgb().into_components();
    [r, g, b, a].map(|c| (c * 255.).round() as u8)
}

fn round_device(position: f64) -> f64 {
    // Match tiny-skia's six fractional coordinate bits before snapping.
    let subpixels = 64.;
    let coordinate = (position * subpixels + 0.5).floor() / subpixels;
    (coordinate + 0.5).floor()
}

#[derive(Clone, Copy)]
struct Snap {
    page: LayoutTransform,
    density: f64,
    crop: [u32; 2],
}

impl Snap {
    fn new(density: f32, crop: [u32; 2]) -> Self {
        let density = f64::from(density);
        // The crop wrapper of a hard page has the opposite point
        // translation. Cancel it before scaling to device coordinates.
        let [x, y] = crop.map(|px| Abs::pt(f64::from(px) / density));
        Self {
            page: LayoutTransform::translate(x, y),
            density,
            crop,
        }
    }

    fn then(self, transform: LayoutTransform) -> Self {
        Self {
            page: self.page.pre_concat(transform),
            ..self
        }
    }

    fn glyph_x(self, x: f64) -> f32 {
        let device = (self.page.tx.to_pt() + self.page.sx.get() * x) * self.density;
        ((device * 4.).round() * 0.25 - f64::from(self.crop[0])) as f32
    }

    fn glyph_y(self, y: f64) -> i32 {
        let device = (self.page.ty.to_pt() + self.page.sy.get() * y) * self.density;
        ((device + 0.5).floor() - f64::from(self.crop[1])) as i32
    }
}

fn extent(
    ts: Transform,
    size: Size,
    snap: bool,
    phase: Option<Snap>,
) -> (u32, u32, Option<Transform>) {
    if snap && ts.kx == 0. && ts.ky == 0. && ts.sx > 0. && ts.sy > 0. {
        // Round both edges on the device grid. Half ties follow the same
        // direction on either side of a tile's local origin.
        let axis = |origin: f64, scale: f64, length: Abs, crop: u32| {
            let start = round_device(origin);
            let end = round_device(origin + scale * length.to_pt());
            ((start - f64::from(crop)) as f32, (end - start) as u32)
        };
        let (x, y, sx, sy, [cx, cy]) = phase.map_or(
            (
                f64::from(ts.tx),
                f64::from(ts.ty),
                f64::from(ts.sx),
                f64::from(ts.sy),
                [0, 0],
            ),
            |p| {
                (
                    p.page.tx.to_pt() * p.density,
                    p.page.ty.to_pt() * p.density,
                    p.page.sx.get() * p.density,
                    p.page.sy.get() * p.density,
                    p.crop,
                )
            },
        );
        let (x, w) = axis(x, sx, size.x, cx);
        let (y, h) = axis(y, sy, size.y, cy);
        if w > 0 && h > 0 && x.is_finite() && y.is_finite() {
            return (w, h, Some(Transform::from_translate(x, y)));
        }
    }
    let axis =
        |a: f32, b: f32, length: Abs| (libm::hypotf(a, b) * pt(length)).ceil().max(1.) as u32;
    (axis(ts.sx, ts.ky, size.x), axis(ts.kx, ts.sy, size.y), None)
}

pub(super) fn has_cold_pdf(frame: &Frame, density: f32, assets: &PdfAssetCache) -> bool {
    fn visit(frame: &Frame, ts: Transform, phase: Snap, assets: &PdfAssetCache) -> bool {
        frame.items().any(|(pos, item)| {
            let ts = ts.pre_translate(pt(pos.x), pt(pos.y));
            let phase = phase.then(LayoutTransform::translate(pos.x, pos.y));
            match item {
                FrameItem::Group(g) => visit(
                    &g.frame,
                    ts.pre_concat(transform(g.transform)),
                    phase.then(g.transform),
                    assets,
                ),
                FrameItem::Image(img, size, _) => match img.kind() {
                    ImageKind::Pdf(pdf) => {
                        let (w, h, _) = extent(ts, *size, true, Some(phase));
                        !assets.has_warm_pdf(pdf, PdfAssetCache::target_edge(pdf, w, h))
                    }
                    _ => false,
                },
                _ => false,
            }
        })
    }
    visit(
        frame,
        Transform::from_scale(density, density),
        Snap::new(density, [0, 0]),
        assets,
    )
}

#[derive(Clone, Copy)]
pub(super) struct State<'a> {
    pub(super) ts: Transform,
    phase: Option<Snap>,
    parent: Transform,
    size: Size,
    pub(super) clip: Option<&'a Mask>,
}

impl State<'_> {
    fn root(ts: Transform, size: Size) -> Self {
        Self {
            ts,
            phase: None,
            parent: ts,
            size,
            clip: None,
        }
    }
}

pub(super) struct Renderer<'a> {
    pub(super) cancel: &'a AtomicBool,
    assets: &'a PdfAssetCache,
    density: f32,
    paper: PaperColorMode,
    lcd_text: bool,
    pub(super) pixels: Pixmap,
}

pub(super) const CHUNK: usize = 64;
// Bound both rows and work on a wide destination. A 1024 px tile uses
// 64 rows, i.e. at most 256 KiB of RGBA output per pass.
pub(super) const BAND_PIXELS: u32 = super::TILE_EDGE * 64;

fn band_height(width: u32) -> u32 {
    (BAND_PIXELS / width).clamp(1, 128)
}

pub(super) fn render(
    page: &Page,
    rect: TileRect,
    density: f32,
    paper: PaperColorMode,
    lcd_text: bool,
    cancel: &AtomicBool,
    assets: &PdfAssetCache,
) -> Option<Pixmap> {
    let mut fill = page.fill_or_white();
    if paper == PaperColorMode::DarkPaper
        && let Some(paint) = &mut fill
    {
        super::darken(paint);
    }
    // The page can be reused over an arbitrary background if its paper is
    // transparent. Restrict LCD to a known opaque solid paper in every tile.
    let lcd_text = lcd_text && matches!(&fill, Some(Paint::Solid(color)) if rgba(color)[3] == 255);
    let size = page.frame.size();
    let phase = Snap::new(density, [rect.x, rect.y]);
    let state = State {
        phase: Some(phase),
        ..State::root(Transform::from_scale(density, density), size)
    };
    let initialize = || {
        let mut renderer = Renderer {
            cancel,
            assets,
            density,
            paper,
            lcd_text,
            pixels: Pixmap::new(rect.width, rect.height)?,
        };
        match fill {
            Some(Paint::Solid(c)) => {
                let [r, g, b, a] = rgba(&c);
                let pixel = sk::ColorU8::from_rgba(r, g, b, a).premultiply();
                for block in renderer
                    .pixels
                    .pixels_mut()
                    .chunks_mut(BAND_PIXELS as usize)
                {
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    block.fill(pixel);
                }
            }
            Some(paint) => renderer.shape(state, &Geometry::Rect(size).filled(paint))?,
            None => {}
        }
        Some(renderer)
    };
    // Overlap cold glyph work with buffer allocation and paper fill on the
    // current raster lane. Drawing and compositing stay strictly in order.
    let mut renderer = if lcd_text && let Some(mut batch) = glyph_cache::begin_prefetch() {
        rayon::join(
            || {
                let mut remaining = glyph_cache::PREFETCH_VISITS;
                collect_glyphs(
                    &page.frame,
                    state.ts,
                    phase,
                    cancel,
                    &mut remaining,
                    &mut batch,
                );
                batch.rasterize(cancel);
            },
            initialize,
        )
        .1?
    } else {
        initialize()?
    };
    renderer.render_frame(&page.frame, state)?;
    renderer.active()?;
    Some(renderer.pixels)
}

fn collect_glyphs<'a>(
    frame: &'a Frame,
    ts: Transform,
    phase: Snap,
    cancel: &AtomicBool,
    remaining: &mut usize,
    batch: &mut glyph_cache::Prefetch<'a>,
) {
    for (pos, item) in frame.items() {
        if *remaining == 0 || cancel.load(Ordering::Relaxed) {
            return;
        }
        *remaining -= 1;
        let ts = ts.pre_translate(pt(pos.x), pt(pos.y));
        let phase = phase.then(LayoutTransform::translate(pos.x, pos.y));
        match item {
            FrameItem::Group(group) if group.clip.is_none() => {
                collect_glyphs(
                    &group.frame,
                    ts.pre_concat(transform(group.transform)),
                    phase.then(group.transform),
                    cancel,
                    remaining,
                    batch,
                );
            }
            FrameItem::Text(text)
                if let Paint::Solid(color) = &text.fill
                    && let Some(ppem) = Renderer::glyph_ppem(ts, text) =>
            {
                let run = glyph_cache::run(&text.font, ppem, rgba(color)[3] == 255);
                let mut x = 0.;
                for glyph in &text.glyphs {
                    if *remaining == 0 || cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    *remaining -= 1;
                    let id = GlyphId(glyph.id);
                    if should_outline(&text.font, id) {
                        let gx = x + glyph.x_offset.at(text.size).to_pt();
                        batch.add(&run, id, phase.glyph_x(gx));
                    }
                    x += glyph.x_advance.at(text.size).to_pt();
                }
            }
            _ => {}
        }
    }
}

impl Renderer<'_> {
    /// Test the entire transformed control hull, including a device pixel
    /// for AA. Unknown or unrepresentable bounds must never drop a draw.
    fn outside(&self, ts: Transform, bounds: sk::Rect, stroke: Option<&FixedStroke>) -> bool {
        let pad = stroke.map_or(0., |s| {
            pt(s.thickness).abs() * s.miter_limit.get().max(2.) as f32
        });
        sk::Rect::from_ltrb(
            bounds.left() - pad,
            bounds.top() - pad,
            bounds.right() + pad,
            bounds.bottom() + pad,
        )
        .and_then(|r| r.transform(ts))
        .is_some_and(|r| {
            r.right() < -1.
                || r.bottom() < -1.
                || r.left() > self.pixels.width() as f32 + 1.
                || r.top() > self.pixels.height() as f32 + 1.
        })
    }

    // An unclipped group may overflow. Only prune a disjoint nominal box
    // when all its children are also provably outside. Limit lookahead to
    // a single level to keep deep display-list traversal linear.
    fn outside_group(&self, ts: Transform, frame: &Frame) -> bool {
        let size = frame.size();
        let disjoint = |ts, size: Size, stroke| {
            sk::Rect::from_xywh(0., 0., pt(size.x), pt(size.y))
                .is_some_and(|r| self.outside(ts, r, stroke))
        };
        disjoint(ts, size, None)
            && frame.items().len() <= 32
            && frame.items().all(|(pos, item)| {
                let ts = ts.pre_translate(pt(pos.x), pt(pos.y));
                match item {
                    FrameItem::Image(_, size, _) => disjoint(ts, *size, None),
                    FrameItem::Shape(s, _) => match s.geometry {
                        Geometry::Rect(size) => disjoint(ts, size, s.stroke.as_ref()),
                        _ => false,
                    },
                    FrameItem::Link(..) | FrameItem::Tag(_) => true,
                    FrameItem::Group(_) | FrameItem::Text(_) => false,
                }
            })
    }

    pub(super) fn active(&self) -> Option<()> {
        (!self.cancel.load(Ordering::Relaxed)).then_some(())
    }

    // Use contiguous row views, so each destination pixel is composited
    // exactly once. The shader and path share the translated transform.
    fn bands(
        &mut self,
        state: State,
        mut draw: impl FnMut(&mut sk::PixmapMut<'_>, Transform, Option<&Mask>) -> Option<()>,
    ) -> Option<()> {
        let w = self.pixels.width();
        let h = self.pixels.height();
        let rows = band_height(w);
        for y in (0..h).step_by(rows as usize) {
            self.active()?;
            let height = rows.min(h - y);
            let start = (y * w) as usize;
            let end = start + (height * w) as usize;
            let clip = match state.clip {
                Some(mask) => Some(Mask::from_vec(
                    mask.data()[start..end].to_vec(),
                    sk::IntSize::from_wh(w, height)?,
                )?),
                None => None,
            };
            let mut dst = sk::PixmapMut::from_bytes(
                &mut self.pixels.data_mut()[start * 4..end * 4],
                w,
                height,
            )?;
            draw(
                &mut dst,
                state.ts.post_translate(0., -(y as f32)),
                clip.as_ref(),
            )?;
        }
        self.active()
    }

    fn mask(&self, path: &Path, ts: Transform, parent: Option<&Mask>) -> Option<Mask> {
        self.active()?;
        let (w, h) = (self.pixels.width(), self.pixels.height());
        let mut mask = Mask::new(w, h)?;
        let rows = band_height(w);
        if h <= rows {
            if let Some(local) = band_path(path, ts, h, None, None, self.cancel)? {
                mask.fill_path(&local, sk::FillRule::Winding, true, ts);
            }
        } else {
            for y in (0..h).step_by(rows as usize) {
                self.active()?;
                let mut strip = Mask::new(w, rows.min(h - y))?;
                let ts = ts.post_translate(0., -(y as f32));
                if let Some(local) = band_path(path, ts, strip.height(), None, None, self.cancel)? {
                    strip.fill_path(&local, sk::FillRule::Winding, true, ts);
                }
                let start = (w * y) as usize;
                mask.data_mut()[start..start + strip.data().len()].copy_from_slice(strip.data());
            }
        }
        if let Some(parent) = parent {
            for (a, b) in mask
                .data_mut()
                .chunks_mut(4096)
                .zip(parent.data().chunks(4096))
            {
                self.active()?;
                for (a, b) in a.iter_mut().zip(b) {
                    *a = ((u16::from(*a) * u16::from(*b) + 127) / 255) as u8;
                }
            }
        }
        self.active()?;
        Some(mask)
    }

    fn render_frame(&mut self, frame: &Frame, state: State) -> Option<()> {
        for (pos, item) in frame.items() {
            self.active()?;
            let mut child = State {
                ts: state.ts.pre_translate(pt(pos.x), pt(pos.y)),
                phase: state
                    .phase
                    .map(|p| p.then(LayoutTransform::translate(pos.x, pos.y))),
                ..state
            };
            match item {
                FrameItem::Group(g) => {
                    child.ts = child.ts.pre_concat(transform(g.transform));
                    child.phase = child.phase.map(|p| p.then(g.transform));
                    if child.ts.invert().is_none()
                        || (g.clip.is_none() && self.outside_group(child.ts, &g.frame))
                    {
                        continue;
                    }
                    if g.frame.kind().is_hard() {
                        child.parent = child.ts;
                        child.size = g.frame.size();
                    }
                    let mask;
                    if let Some(curve) = &g.clip {
                        let Some(path) = self.curve(curve)? else {
                            continue;
                        };
                        if self.outside(child.ts, path.bounds(), None) {
                            continue;
                        }
                        mask = self.mask(&path, child.ts, state.clip)?;
                        child.clip = Some(&mask);
                    }
                    self.render_frame(&g.frame, child)?;
                }
                FrameItem::Text(text) => self.render_text(child, text)?,
                FrameItem::Shape(shape, _) => self.shape(child, shape)?,
                FrameItem::Image(image, size, _) => self.image(child, image, *size)?,
                FrameItem::Link(..) | FrameItem::Tag(_) => {}
            }
        }
        Some(())
    }

    fn curve(&self, curve: &Curve) -> Option<Option<Path>> {
        let mut b = PathBuilder::new();
        for (i, item) in curve.0.iter().enumerate() {
            if i % 128 == 0 {
                self.active()?;
            }
            match item {
                CurveItem::Move(p) => b.move_to(pt(p.x), pt(p.y)),
                CurveItem::Line(p) => b.line_to(pt(p.x), pt(p.y)),
                CurveItem::Cubic(p, q, r) => {
                    b.cubic_to(pt(p.x), pt(p.y), pt(q.x), pt(q.y), pt(r.x), pt(r.y))
                }
                CurveItem::Close => b.close(),
            }
        }
        Some(b.finish())
    }

    fn shape(&mut self, state: State, shape: &Shape) -> Option<()> {
        self.active()?;
        let path = match &shape.geometry {
            Geometry::Rect(size) => {
                sk::Rect::from_xywh(0., 0., pt(size.x), pt(size.y)).map(PathBuilder::from_rect)
            }
            Geometry::Line(p) => {
                let mut b = PathBuilder::new();
                b.move_to(0., 0.);
                b.line_to(pt(p.x), pt(p.y));
                b.finish()
            }
            Geometry::Curve(curve) => self.curve(curve)?,
        };
        if let Some(path) = path
            && !self.outside(state.ts, path.bounds(), shape.stroke.as_ref())
        {
            let mut state = state;
            let ts = &mut state.ts;
            if ts.kx == 0. && ts.ky == 0. && ts.sx > 0. && ts.sy > 0. {
                let snap = |origin: &mut f32, width: f32, centered: bool, vertical_axis: bool| {
                    if width > 0. && width <= 2. {
                        let half = width * 0.5;
                        let offset = match (centered, width <= 1.) {
                            (true, true) => 0.,
                            (true, false) => -half,
                            (false, true) => half,
                            (false, false) => 0.,
                        };
                        // Keep coverage in one pixel when possible. For
                        // wider rules, align an edge to use only two pixels.
                        let phase = if width <= 1. { 0.5 } else { 0. };
                        let (page_origin, crop) =
                            state.phase.map_or((f64::from(*origin), 0), |p| {
                                if vertical_axis {
                                    (p.page.ty.to_pt() * p.density, p.crop[1])
                                } else {
                                    (p.page.tx.to_pt() * p.density, p.crop[0])
                                }
                            });
                        let edge = page_origin + f64::from(offset);
                        let target = round_device(edge - phase) + phase;
                        *origin = (target - f64::from(crop) - f64::from(offset)) as f32;
                    }
                };
                match (&shape.geometry, &shape.fill, &shape.stroke) {
                    (Geometry::Line(end), None, Some(stroke))
                        if stroke.dash.is_none() && matches!(stroke.paint, Paint::Solid(_)) =>
                    {
                        let width = pt(stroke.thickness);
                        if end.y == Abs::zero() && end.x != Abs::zero() {
                            snap(&mut ts.ty, width * ts.sy, true, true);
                        } else if end.x == Abs::zero() && end.y != Abs::zero() {
                            snap(&mut ts.tx, width * ts.sx, true, false);
                        }
                    }
                    (Geometry::Rect(size), Some(Paint::Solid(_)), None) => {
                        let w = pt(size.x) * ts.sx;
                        let h = pt(size.y) * ts.sy;
                        if w > h {
                            snap(&mut ts.ty, h, false, true);
                        } else if h > w {
                            snap(&mut ts.tx, w, false, false);
                        }
                    }
                    _ => {}
                }
            }
            self.path(
                state,
                &path,
                shape.fill.as_ref(),
                shape.stroke.as_ref(),
                shape.fill_rule,
                false,
            )?;
        }
        Some(())
    }

    fn path(
        &mut self,
        state: State,
        path: &Path,
        fill: Option<&Paint>,
        stroke: Option<&FixedStroke>,
        rule: FillRule,
        text: bool,
    ) -> Option<()> {
        let fill_rule = match rule {
            FillRule::NonZero => sk::FillRule::Winding,
            FillRule::EvenOdd => sk::FillRule::EvenOdd,
        };
        for (source, outline) in fill
            .map(|f| (f, None))
            .into_iter()
            .chain(stroke.map(|s| (&s.paint, Some(s))))
        {
            self.active()?;
            let mut paint = sk::Paint::default();
            let texture;
            if let Paint::Solid(c) = source {
                let [r, g, b, a] = rgba(c);
                paint.set_color_rgba8(r, g, b, a);
            } else {
                let relative = match source {
                    Paint::Gradient(g) => g.unwrap_relative(text),
                    Paint::Tiling(t) => t.unwrap_relative(text),
                    Paint::Solid(_) => unreachable!(),
                };
                let bounds = path.bounds();
                let pad = outline.map_or(0., |s| pt(s.thickness) * 0.5);
                let (mut mapping, w, h) = match relative {
                    RelativeTo::Parent => (
                        state.ts.invert()?.pre_concat(state.parent),
                        pt(state.size.x),
                        pt(state.size.y),
                    ),
                    RelativeTo::Self_ => (
                        Transform::from_translate(bounds.left() - pad, bounds.top() - pad),
                        bounds.width() + 2. * pad,
                        bounds.height() + 2. * pad,
                    ),
                };
                let (spread, quality) = match source {
                    Paint::Gradient(g) => {
                        let w = w.max(1.);
                        let h = h.max(1.);
                        let nx = (w * self.density).ceil().max(1.) as u32;
                        let ny = (h * self.density).ceil().max(1.) as u32;
                        mapping = mapping.pre_scale(w / nx as f32, h / ny as f32);
                        texture = self.gradient(g, nx, ny)?;
                        (
                            sk::SpreadMode::Pad,
                            if g.anti_alias() {
                                sk::FilterQuality::Bilinear
                            } else {
                                sk::FilterQuality::Nearest
                            },
                        )
                    }
                    Paint::Tiling(t) => {
                        let cell = t.size() + t.spacing();
                        let nx = (pt(cell.x) * self.density).round().max(1.) as u32;
                        let ny = (pt(cell.y) * self.density).round().max(1.) as u32;
                        let sx = pt(cell.x) / nx as f32;
                        let sy = pt(cell.y) / ny as f32;
                        let mut pattern = Renderer {
                            paper: PaperColorMode::Standard,
                            lcd_text: false,
                            pixels: Pixmap::new(nx, ny)?,
                            ..*self
                        };
                        pattern.render_frame(
                            t.frame(),
                            State::root(Transform::from_scale(1. / sx, 1. / sy), t.size()),
                        )?;
                        texture = pattern.pixels;
                        mapping = mapping
                            .pre_translate(pt(t.offset().x), pt(t.offset().y))
                            .pre_scale(sx, sy);
                        (sk::SpreadMode::Repeat, sk::FilterQuality::Bilinear)
                    }
                    Paint::Solid(_) => unreachable!(),
                };
                paint.shader = sk::Pattern::new(texture.as_ref(), spread, quality, 1., mapping);
            }
            self.active()?;
            if outline.is_some_and(|s| s.thickness <= Abs::zero()) {
                continue;
            }
            let stroke = outline.map(stroke_style);
            if let Some(style) = &stroke
                && path.len() > CHUNK
                && self.stroke_chunks(state, path, &paint, style)?
            {
                continue;
            }
            let cancel = self.cancel;
            let draw = |dst: &mut sk::PixmapMut<'_>, ts, clip: Option<&Mask>| {
                if let Some(local) =
                    band_path(path, ts, dst.height(), stroke.as_ref(), None, cancel)?
                {
                    match &stroke {
                        Some(style) => dst.stroke_path(&local, &paint, style, ts, clip),
                        None => dst.fill_path(&local, &paint, fill_rule, ts, clip),
                    }
                }
                Some(())
            };
            if path.len() > PATH_LIMIT
                || path
                    .bounds()
                    .transform(state.ts)
                    .is_some_and(|r| r.width() * r.height() > BAND_PIXELS as f32)
            {
                self.bands(state, draw)?;
            } else {
                draw(&mut self.pixels.as_mut(), state.ts, state.clip)?;
            }
        }
        self.active()
    }

    fn gradient(&self, g: &typst_library::visualize::Gradient, w: u32, h: u32) -> Option<Pixmap> {
        let mut image = Pixmap::new(w, h)?;
        for (y, row) in image.pixels_mut().chunks_exact_mut(w as usize).enumerate() {
            self.active()?;
            for (x, p) in row.iter_mut().enumerate() {
                let [r, g, b, a] =
                    rgba(&g.sample_at((x as f32 + 0.5, y as f32 + 0.5), (w as f32, h as f32)));
                *p = sk::ColorU8::from_rgba(r, g, b, a).premultiply();
            }
        }
        Some(image)
    }

    // Sample the painted backdrop before drawing any glyph in the run. Device
    // coordinates include group transforms and tile offsets. Transparent areas
    // of an image still show the paper and should use the paper ink.
    fn bright_backdrop(&self, state: State, text: &TextItem) -> Option<bool> {
        let (mut x, mut y) = (0., 0.);
        let mut sum = 0.;
        let mut count = 0;
        for (i, g) in text.glyphs.iter().enumerate() {
            if i % CHUNK == 0 {
                self.active()?;
            }
            let dx = g.x_advance.at(text.size).to_pt();
            let tx = (x + g.x_offset.at(text.size).to_pt() + 0.5 * dx) as f32;
            let ty = (y - g.y_offset.at(text.size).to_pt()) as f32;
            x += dx;
            y -= g.y_advance.at(text.size).to_pt();
            // Sample across the x-height and ascender, away from the baseline.
            for fraction in [0.125, 0.375, 0.625] {
                let mut p = sk::Point::from_xy(tx, ty - fraction * pt(text.size));
                state.ts.map_point(&mut p);
                if p.x < 0. || p.y < 0. || p.x >= self.pixels.width() as f32 {
                    continue;
                }
                let (px, py) = (p.x as u32, p.y as u32);
                if let Some(pixel) = self.pixels.pixel(px, py) {
                    if state
                        .clip
                        .is_some_and(|m| m.data()[(py * self.pixels.width() + px) as usize] == 0)
                    {
                        continue;
                    }
                    sum += 0.2126 * LINEAR[pixel.red() as usize]
                        + 0.7152 * LINEAR[pixel.green() as usize]
                        + 0.0722 * LINEAR[pixel.blue() as usize];
                    count += 1;
                }
            }
        }
        Some(sum > 0.65 * count as f32)
    }

    fn glyph_ppem(ts: Transform, text: &TextItem) -> Option<f32> {
        let ppem = pt(text.size) * ts.sx;
        (text.stroke.is_none() && !ts.has_skew() && ts.sx == ts.sy && ppem > 0. && ppem <= 96.)
            .then_some(ppem)
    }

    fn render_text(&mut self, state: State, text: &TextItem) -> Option<()> {
        let em = pt(text.size);
        if em <= 0. {
            return Some(());
        }
        let scale = em / text.font.units_per_em() as f32;
        // Invert only the active paints. Cloning a long glyph run or the
        // whole frame here would make cancellation depend on document size.
        let (mut dark_fill, mut dark_stroke);
        let (fill, stroke) =
            if self.paper == PaperColorMode::DarkPaper && !self.bright_backdrop(state, text)? {
                dark_fill = text.fill.clone();
                super::darken(&mut dark_fill);
                dark_stroke = text.stroke.clone();
                if let Some(s) = &mut dark_stroke {
                    super::darken(&mut s.paint);
                }
                (&dark_fill, dark_stroke.as_ref())
            } else {
                (&text.fill, text.stroke.as_ref())
            };
        let fast = match (fill, Self::glyph_ppem(state.ts, text)) {
            (Paint::Solid(color), Some(ppem)) => {
                let color = rgba(color);
                let lcd = self.lcd_text && color[3] == 255;
                Some((
                    glyph_cache::run(&text.font, ppem, lcd),
                    Ink::new(color, ppem, lcd),
                ))
            }
            _ => None,
        };
        let (mut x, mut y) = (0., 0.);
        for (i, g) in text.glyphs.iter().enumerate() {
            if i % 32 == 0 {
                self.active()?;
            }
            let gx = x + g.x_offset.at(text.size).to_pt();
            let gy = y - g.y_offset.at(text.size).to_pt();
            let ts = state.ts.pre_translate(gx as f32, gy as f32);
            x += g.x_advance.at(text.size).to_pt();
            y -= g.y_advance.at(text.size).to_pt();
            let id = GlyphId(g.id);
            if !should_outline(&text.font, id) {
                if let Some(frame) = glyph_frame(&text.font, g.id) {
                    self.render_frame(
                        &frame.into(),
                        State {
                            ts: ts.pre_scale(scale, scale),
                            phase: None,
                            ..state
                        },
                    )?;
                }
            } else if let Some((origin, bitmap, ink)) = fast.as_ref().and_then(|(run, ink)| {
                let (x, y) = state.phase.map_or_else(
                    || (ts.tx, (f64::from(ts.ty) + 0.5).floor() as i32),
                    |phase| (phase.glyph_x(gx), phase.glyph_y(gy)),
                );
                run.bitmap(id, x).map(|(x, bitmap)| ([x, y], bitmap, ink))
            }) {
                self.blend(&bitmap, origin, ink, state.clip);
            } else {
                let mut builder = Outline(PathBuilder::new(), scale);
                if text.font.ttf().outline_glyph(id, &mut builder).is_some()
                    && let Some(path) = builder.0.finish()
                {
                    self.path(
                        State { ts, ..state },
                        &path,
                        Some(fill),
                        stroke,
                        FillRule::NonZero,
                        true,
                    )?;
                }
            }
        }
        Some(())
    }

    fn blend(
        &mut self,
        bitmap: &glyph_cache::Bitmap,
        [x, y]: [i32; 2],
        ink: &Ink,
        clip: Option<&Mask>,
    ) {
        let left = x.saturating_add(bitmap.left);
        let top = y.saturating_add(bitmap.top);
        let w = self.pixels.width() as i32;
        let h = self.pixels.height() as i32;
        let start = left.max(0);
        let end = left.saturating_add(bitmap.width as i32).min(w);
        if start >= end {
            return;
        }
        let output = self.pixels.data_mut().as_chunks_mut::<4>().0;
        for y in top.max(0)..top.saturating_add(bitmap.height as i32).min(h) {
            let src = (y - top) as usize * bitmap.width as usize + (start - left) as usize;
            let dst = (y * w + start) as usize;
            let len = (end - start) as usize;
            let pixels = &mut output[dst..dst + len];
            let clip_at = |i| clip.map_or(255, |mask| mask.data()[dst + i]);
            if bitmap.lcd {
                let packed = &bitmap.coverage[src * 3..(src + len) * 3];
                for (i, (pixel, &coverage)) in
                    pixels.iter_mut().zip(packed.as_chunks::<3>().0).enumerate()
                {
                    ink.lcd(pixel, coverage, clip_at(i));
                }
            } else {
                let coverage = &bitmap.coverage[src..src + len];
                for (i, (pixel, &coverage)) in pixels.iter_mut().zip(coverage).enumerate() {
                    ink.gray(pixel, coverage, clip_at(i));
                }
            }
        }
    }

    fn image(&mut self, state: State, image: &Image, size: Size) -> Option<()> {
        self.active()?;
        let Some(area) = sk::Rect::from_xywh(0., 0., pt(size.x), pt(size.y)) else {
            return Some(());
        };
        if self.outside(state.ts, area, None) {
            return Some(());
        }
        let (w, h, snapped) = extent(
            state.ts,
            size,
            matches!(image.kind(), ImageKind::Pdf(_)),
            state.phase,
        );
        let nearest = image.scaling() == Smart::Custom(ImageScaling::Pixelated);
        let texture = match image.kind() {
            ImageKind::Pdf(pdf) => self.assets.texture(pdf, w, h, self.cancel)?,
            ImageKind::Svg(svg) => {
                let mut map = Pixmap::new(w, h)?;
                let scale = Transform::from_scale(
                    w as f32 / svg.width() as f32,
                    h as f32 / svg.height() as f32,
                );
                let rows = band_height(w);
                for y in (0..h).step_by(rows as usize) {
                    self.active()?;
                    let offset = (y * w) as usize * 4;
                    let mut strip = sk::PixmapMut::from_bytes(
                        &mut map.data_mut()[offset..],
                        w,
                        rows.min(h - y),
                    )?;
                    resvg::render(
                        svg.tree(),
                        scale.post_translate(0., -(y as f32)),
                        &mut strip,
                    );
                }
                Arc::new(map)
            }
            ImageKind::Raster(raster) => {
                let src = raster.dynamic();
                // A constant swatch is a common stand-in for a large backing
                // layer. Avoid building a device-size intermediate for it.
                let first = src
                    .as_bytes()
                    .get(..usize::from(src.color().bytes_per_pixel()))?;
                let mut uniform = true;
                for block in src.as_bytes().chunks(4096 * first.len()) {
                    self.active()?;
                    if !block.chunks_exact(first.len()).all(|pixel| pixel == first) {
                        uniform = false;
                        break;
                    }
                }
                if uniform {
                    use image::GenericImageView;
                    let [r, g, b, a] = src.get_pixel(0, 0).0;
                    let mut paint = sk::Paint::default();
                    paint.set_color_rgba8(r, g, b, a);
                    return self.bands(state, |dst, ts, clip| {
                        dst.fill_rect(area, &paint, ts, clip);
                        Some(())
                    });
                }
                Arc::new(resize(src, w, h, nearest, self.cancel)?)
            }
        };
        self.active()?;
        let integral = snapped.filter(|_| (w, h) == (texture.width(), texture.height()));
        let ts = integral.unwrap_or_else(|| {
            state.ts.pre_scale(
                pt(size.x) / texture.width() as f32,
                pt(size.y) / texture.height() as f32,
            )
        });
        let quality = if nearest || integral.is_some() {
            sk::FilterQuality::Nearest
        } else {
            sk::FilterQuality::Bilinear
        };
        let paint = sk::PixmapPaint {
            quality,
            ..Default::default()
        };
        let draw = |dst: &mut sk::PixmapMut<'_>, ts, clip: Option<&Mask>| {
            dst.draw_pixmap(0, 0, texture.as_ref().as_ref(), &paint, ts, clip);
            Some(())
        };
        if w.saturating_mul(h) > BAND_PIXELS {
            self.bands(State { ts, ..state }, draw)
        } else {
            draw(&mut self.pixels.as_mut(), ts, state.clip)?;
            self.active()
        }
    }
}

struct Outline(PathBuilder, f32);
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x * self.1, -y * self.1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x * self.1, -y * self.1);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let s = self.1;
        self.0.quad_to(a * s, -b * s, x * s, -y * s);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        let s = self.1;
        self.0.cubic_to(a * s, -b * s, c * s, -d * s, x * s, -y * s);
    }
    fn close(&mut self) {
        self.0.close();
    }
}
#[test]
fn cancel_during_frame_stops_before_the_final_item() {
    use std::time::Duration;
    use typst::{layout::Point, syntax::Span};
    let cancel = AtomicBool::new(false);
    let size = Size::splat(Abs::pt(256.));
    let mut frame = Frame::hard(size);
    let item = FrameItem::Shape(Geometry::Rect(size).filled(Color::RED), Span::detached());
    for _ in 0..8192 {
        frame.push(Point::zero(), item.clone());
    }
    frame.push(
        Point::zero(),
        FrameItem::Shape(Geometry::Rect(size).filled(Color::BLUE), Span::detached()),
    );
    let assets = PdfAssetCache::new();
    let mut renderer = Renderer {
        cancel: &cancel,
        assets: &assets,
        density: 1.,
        paper: PaperColorMode::Standard,
        lcd_text: true,
        pixels: Pixmap::new(256, 256).unwrap(),
    };
    std::thread::scope(|s| {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let other = barrier.clone();
        let flag = &cancel;
        s.spawn(move || {
            other.wait();
            std::thread::sleep(Duration::from_millis(10));
            flag.store(true, Ordering::Relaxed);
        });
        barrier.wait();
        assert!(
            renderer
                .render_frame(&frame, State::root(Transform::identity(), size))
                .is_none()
        );
        assert_eq!(&renderer.pixels.data()[..4], &rgba(&Color::RED));
    });
}
