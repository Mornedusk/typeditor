//! Frame traversal in point space. Only the device transform changes for a
//! crop. Hard frames establish paint coordinates independently of clipping.
use super::{PdfAssetCache, glyph_cache};
use crate::contracts::{PaperColorMode, TileRect};
use sk::{Mask, Path, PathBuilder, Pixmap, Transform};
use std::borrow::Cow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tiny_skia as sk;
use ttf_parser::{GlyphId, OutlineBuilder};
use typst_layout::Page;
use typst_library::{
    foundations::Smart,
    layout::{Abs, Frame, FrameItem, Size},
    text::{
        TextItem,
        color::{glyph_frame, should_outline},
    },
    visualize::{
        Color, Curve, CurveItem, FillRule, FixedStroke, Geometry, Image, ImageKind, ImageScaling,
        LineCap, LineJoin, Paint, RelativeTo, Shape,
    },
};

fn pt(n: Abs) -> f32 {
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

fn extent(ts: Transform, size: Size) -> (u32, u32) {
    let axis =
        |a: f32, b: f32, length: Abs| (libm::hypotf(a, b) * pt(length)).ceil().max(1.) as u32;
    (axis(ts.sx, ts.ky, size.x), axis(ts.kx, ts.sy, size.y))
}

pub(super) fn has_cold_pdf(frame: &Frame, density: f32, assets: &PdfAssetCache) -> bool {
    fn visit(frame: &Frame, ts: Transform, assets: &PdfAssetCache) -> bool {
        frame.items().any(|(_, item)| match item {
            FrameItem::Group(g) => visit(&g.frame, ts.pre_concat(transform(g.transform)), assets),
            FrameItem::Image(img, size, _) => match img.kind() {
                ImageKind::Pdf(pdf) => {
                    let (w, h) = extent(ts, *size);
                    !assets.has_warm_pdf(pdf, w.max(h))
                }
                _ => false,
            },
            _ => false,
        })
    }
    visit(frame, Transform::from_scale(density, density), assets)
}

#[derive(Clone, Copy)]
struct State<'a> {
    ts: Transform,
    parent: Transform,
    size: Size,
    clip: Option<&'a Mask>,
}

impl State<'_> {
    fn root(ts: Transform, size: Size) -> Self {
        Self {
            ts,
            parent: ts,
            size,
            clip: None,
        }
    }
}

struct Renderer<'a> {
    cancel: &'a AtomicBool,
    assets: &'a PdfAssetCache,
    density: f32,
    paper: PaperColorMode,
    pixels: Pixmap,
}

const CHUNK: usize = 64;
const PATH_LIMIT: usize = 512;
// Bound both rows and work on a wide destination. A 1024 px tile uses
// 64 rows, i.e. at most 256 KiB of RGBA output per pass.
pub(super) const BAND_PIXELS: u32 = super::TILE_EDGE * 64;

fn band_height(width: u32) -> u32 {
    (BAND_PIXELS / width).clamp(1, 128)
}

fn push_segment(b: &mut PathBuilder, segment: sk::PathSegment) {
    use sk::PathSegment::*;
    match segment {
        MoveTo(p) => b.move_to(p.x, p.y),
        LineTo(p) => b.line_to(p.x, p.y),
        QuadTo(a, p) => b.quad_to(a.x, a.y, p.x, p.y),
        CubicTo(a, c, p) => b.cubic_to(a.x, a.y, c.x, c.y, p.x, p.y),
        Close => b.close(),
    }
}

// Miter limits are multiples of the half-width. Two radii also cover
// square caps at any angle. Include the outer antialiasing pixel.
fn stroke_pad(stroke: Option<&sk::Stroke>, a: f32, b: f32) -> f32 {
    1. + stroke.map_or(0., |s| {
        0.5 * s.width * s.miter_limit.max(2.) * (a.abs() + b.abs())
    })
}

// A narrow destination alone does not bound the path stroker's input.
// Collapse runs wholly above or below this band to their chord. The convex
// hull stays on the same side, so this preserves winding and every join
// that can reach the band. Dashed contours need their original arc length.
fn band_path<'p>(
    path: &'p Path,
    ts: Transform,
    height: u32,
    stroke: Option<&sk::Stroke>,
    clip_point: Option<sk::Point>,
    cancel: &AtomicBool,
) -> Option<Option<Cow<'p, Path>>> {
    use sk::PathSegment::*;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if path.len() <= PATH_LIMIT {
        return Some(Some(Cow::Borrowed(path)));
    }
    let pad = stroke_pad(stroke, ts.ky, ts.sy);
    let side = |p: sk::Point| {
        let y = ts.ky * p.x + ts.sy * p.y + ts.ty;
        if y < -pad {
            -1
        } else if y > height as f32 + pad {
            1
        } else {
            0
        }
    };
    let mut b = PathBuilder::new();
    let mut last = sk::Point::from_xy(0., 0.);
    let mut start = last;
    let mut emitted = false;
    let mut skipped = false;
    for (i, seg) in path.segments().enumerate() {
        if i % CHUNK == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if matches!(seg, MoveTo(_) | Close) {
            if emitted && skipped {
                push_segment(&mut b, LineTo(last));
            }
            if emitted && matches!(seg, Close) {
                b.close();
            }
            if let MoveTo(p) = seg {
                start = p;
            }
            last = start;
            emitted = false;
            skipped = false;
            continue;
        }
        let from = side(last);
        let (end, controls_outside) = match seg {
            LineTo(p) => (p, true),
            QuadTo(a, p) => (p, side(a) == from),
            CubicTo(a, c, p) => (p, side(a) == from && side(c) == from),
            _ => unreachable!(),
        };
        if from != 0 && controls_outside && side(end) == from {
            skipped = true;
        } else {
            if !emitted {
                push_segment(&mut b, MoveTo(start));
                emitted = true;
            }
            if skipped {
                push_segment(&mut b, LineTo(last));
            }
            push_segment(&mut b, seg);
            skipped = false;
        }
        last = end;
    }
    if emitted && skipped {
        push_segment(&mut b, LineTo(last));
    }
    // A move without an edge preserves the original clip decision without
    // adding coverage or changing the winding number.
    if let Some(p) = clip_point {
        b.move_to(p.x, p.y);
    }
    let local = b.finish();
    (!cancel.load(Ordering::Relaxed)).then(|| local.map(Cow::Owned))
}

#[cfg(test)]
thread_local! {
    pub(super) static STROKE_STARTED: std::cell::RefCell<Option<crossbeam_channel::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn stroke_started() {
    if let Some(started) = STROKE_STARTED.take() {
        started.send(()).expect("cancellation observer");
    }
}

pub(super) fn render(
    page: &Page,
    rect: TileRect,
    density: f32,
    paper: PaperColorMode,
    cancel: &AtomicBool,
    assets: &PdfAssetCache,
) -> Option<Pixmap> {
    let mut renderer = Renderer {
        cancel,
        assets,
        density,
        paper,
        pixels: Pixmap::new(rect.width, rect.height)?,
    };
    let size = page.frame.size();
    let state = State::root(Transform::from_scale(density, density), size);
    let mut fill = page.fill_or_white();
    if paper == PaperColorMode::DarkPaper
        && let Some(paint) = &mut fill
    {
        super::darken(paint);
    }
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
    renderer.render_frame(&page.frame, state)?;
    renderer.active()?;
    Some(renderer.pixels)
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

    fn active(&self) -> Option<()> {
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
                ..state
            };
            match item {
                FrameItem::Group(g) => {
                    child.ts = child.ts.pre_concat(transform(g.transform));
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

    // Hairlines are composited segment by segment. For wider strokes,
    // expand complete contours in batches, then fill the union with one
    // winding calculation per strip, including for translucent paints.
    fn stroke_chunks(
        &mut self,
        state: State,
        path: &Path,
        paint: &sk::Paint<'_>,
        stroke: &sk::Stroke,
    ) -> Option<bool> {
        use sk::PathSegment::*;
        let ts = state.ts;
        // Match tiny-skia's device-axis hairline test under skew/rotation.
        let length = |x: f32, y: f32| {
            let (x, y) = ((stroke.width * x).abs(), (stroke.width * y).abs());
            x.max(y) + 0.5 * x.min(y)
        };
        let hairline = paint.anti_alias && length(ts.sx, ts.ky).max(length(ts.kx, ts.sy)) <= 1.;
        if !hairline && path.len() <= PATH_LIMIT {
            return Some(false);
        }
        let split_lines = hairline && stroke.line_cap == sk::LineCap::Butt && stroke.dash.is_none();
        let scale = sk::PathStroker::compute_resolution_scale(&ts);
        if !split_lines {
            let mut count = 0;
            for (i, segment) in path.segments().enumerate() {
                if i % CHUNK == 0 {
                    self.active()?;
                }
                if matches!(segment, MoveTo(_)) {
                    count = 0;
                }
                count += 1;
                if count > CHUNK {
                    // Compute dash positions before hull culling changes arc lengths.
                    if let Some(dash) = &stroke.dash {
                        if let Some(dashed) = path.dash(dash, scale) {
                            let solid = sk::Stroke {
                                dash: None,
                                ..stroke.clone()
                            };
                            self.stroke_strips(state, &dashed, paint, Some(&solid))?;
                        }
                    } else {
                        self.stroke_strips(state, path, paint, Some(stroke))?;
                    }
                    return Some(true);
                }
            }
        }
        let mut outlines = PathBuilder::new();
        let mut stroker = sk::PathStroker::new();
        let mut draw = |chunk: &Path| -> Option<()> {
            self.active()?;
            if hairline {
                self.pixels
                    .stroke_path(chunk, paint, stroke, ts, state.clip);
            } else {
                let dashed;
                let input = if let Some(dash) = &stroke.dash {
                    dashed = chunk.dash(dash, scale);
                    dashed.as_ref()
                } else {
                    Some(chunk)
                };
                if let Some(outline) = input.and_then(|p| stroker.stroke(p, stroke, scale)) {
                    outlines.push_path(&outline);
                }
            }
            #[cfg(test)]
            if hairline {
                stroke_started();
            }
            self.active()
        };
        let mut builder = PathBuilder::new();
        let mut origin = sk::Point::from_xy(0., 0.);
        for segment in path.segments() {
            let at_move = matches!(segment, MoveTo(_));
            if builder.len() >= CHUNK && (at_move || split_lines) {
                let chunk = builder.finish()?;
                draw(&chunk)?;
                let last = *chunk.points().last()?;
                builder = chunk.clear();
                if !at_move {
                    builder.move_to(last.x, last.y);
                }
            }
            if let MoveTo(p) = segment {
                origin = p;
            }
            push_segment(
                &mut builder,
                if split_lines && matches!(segment, Close) {
                    LineTo(origin)
                } else {
                    segment
                },
            );
        }
        if let Some(chunk) = builder.finish() {
            draw(&chunk)?;
        }
        if let Some(outlines) = outlines.finish() {
            self.stroke_strips(state, &outlines, paint, None)?;
        }
        Some(true)
    }

    fn stroke_strips(
        &mut self,
        state: State,
        path: &Path,
        paint: &sk::Paint<'_>,
        stroke: Option<&sk::Stroke>,
    ) -> Option<()> {
        let (w, h) = (self.pixels.width(), self.pixels.height());
        // Keep the original coordinates even at strip edges. Clipping the
        // destination changes the fixed-point slope of diagonal edges.
        let mut mask = Mask::new(w, h)?;
        let ts = state.ts;
        // Tiny-skia flattens curves differently when the full outline extends
        // beyond the canvas. Keep one such control point in each culled fill.
        let mut clip_point = None;
        if stroke.is_none() {
            for points in path.points().chunks(CHUNK) {
                self.active()?;
                clip_point = points.iter().copied().find(|&point| {
                    let mut p = point;
                    ts.map_point(&mut p);
                    p.x < 0. || p.y < 0. || p.x > w as f32 || p.y > h as f32
                });
                if clip_point.is_some() {
                    break;
                }
            }
        }
        // Tighten the cell when the join halo alone covers a half strip.
        let pad = stroke_pad(stroke, ts.sx, ts.kx);
        let rows = if pad.max(stroke_pad(stroke, ts.ky, ts.sy)) >= 8. {
            8
        } else {
            16
        };
        for top in (0..h).step_by(rows as usize) {
            let bottom = h.min(top + rows);
            let down = ts.post_translate(0., -(top as f32));
            let Some(strip) = band_path(path, down, bottom - top, stroke, clip_point, self.cancel)?
            else {
                continue;
            };
            // Apply the same hull test along x, using the strip's verb
            // density to choose a width no smaller than its height.
            let (left, right) = strip.bounds().transform(ts).map_or((0, w), |r| {
                (
                    ((r.left() - pad) as u32).min(w),
                    ((r.right() + pad).ceil() as u32).min(w),
                )
            });
            let columns = ((right - left) as usize * PATH_LIMIT / strip.len()).max(rows as usize);
            for x in (left..right).step_by(columns) {
                let end = right.min(x + columns as u32);
                let across = Transform::from_row(0., ts.sx, 0., ts.kx, 0., ts.tx - x as f32);
                let Some(local) =
                    band_path(&strip, across, end - x, stroke, clip_point, self.cancel)?
                else {
                    continue;
                };
                let spans = (top..bottom).map(|y| (y * w + x) as usize..(y * w + end) as usize);
                for range in spans.clone() {
                    if let Some(clip) = state.clip {
                        mask.data_mut()[range.clone()].copy_from_slice(&clip.data()[range]);
                    } else {
                        mask.data_mut()[range].fill(255);
                    }
                }
                match stroke {
                    Some(style) => self
                        .pixels
                        .stroke_path(&local, paint, style, ts, Some(&mask)),
                    None => {
                        self.pixels
                            .fill_path(&local, paint, sk::FillRule::Winding, ts, Some(&mask))
                    }
                }
                #[cfg(test)]
                stroke_started();
                for range in spans {
                    mask.data_mut()[range].fill(0);
                }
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
        static LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
            std::array::from_fn(|i| {
                let c = i as f32 / 255.;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            })
        });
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

    fn render_text(&mut self, state: State, text: &TextItem) -> Option<()> {
        let em = pt(text.size);
        if em <= 0. {
            return Some(());
        }
        let scale = em / text.font.units_per_em() as f32;
        let ppem = em * state.ts.sx;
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
        let fast = match fill {
            Paint::Solid(color)
                if stroke.is_none()
                    && !state.ts.has_skew()
                    && state.ts.sx == state.ts.sy
                    && (0.0..=96.).contains(&ppem) =>
            {
                Some((glyph_cache::run(&text.font, ppem), rgba(color)))
            }
            _ => None,
        };
        let (mut x, mut y) = (0., 0.);
        for (i, g) in text.glyphs.iter().enumerate() {
            if i % 32 == 0 {
                self.active()?;
            }
            let ts = state.ts.pre_translate(
                (x + g.x_offset.at(text.size).to_pt()) as f32,
                (y - g.y_offset.at(text.size).to_pt()) as f32,
            );
            x += g.x_advance.at(text.size).to_pt();
            y -= g.y_advance.at(text.size).to_pt();
            let id = GlyphId(g.id);
            if !should_outline(&text.font, id) {
                if let Some(frame) = glyph_frame(&text.font, g.id) {
                    self.render_frame(
                        &frame.into(),
                        State {
                            ts: ts.pre_scale(scale, scale),
                            ..state
                        },
                    )?;
                }
            } else if let Some((ref run, color)) = fast {
                if let Some(bitmap) = run.bitmap(id, ts.tx, ts.ty) {
                    self.blend(&bitmap, ts, color, state.clip);
                }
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
        bitmap: &pixglyph::Bitmap,
        ts: Transform,
        color: [u8; 4],
        clip: Option<&Mask>,
    ) {
        let left = (ts.tx.floor() as i32).saturating_add(bitmap.left);
        let top = (ts.ty.floor() as i32).saturating_add(bitmap.top);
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
            for (i, p) in output[dst..dst + (end - start) as usize]
                .iter_mut()
                .enumerate()
            {
                let mul = |a: u32, b: u8| (a * u32::from(b) + 127) / 255;
                let mut alpha = mul(u32::from(color[3]), bitmap.coverage[src + i]);
                if let Some(mask) = clip {
                    alpha = mul(alpha, mask.data()[dst + i]);
                }
                if alpha == 0 {
                    continue;
                }
                for c in 0..3 {
                    p[c] = ((alpha * u32::from(color[c]) + (255 - alpha) * u32::from(p[c]) + 127)
                        / 255) as u8;
                }
                p[3] = (alpha + mul(255 - alpha, p[3])) as u8;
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
        let (w, h) = extent(state.ts, size);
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
        let ts = state.ts.pre_scale(
            pt(size.x) / texture.width() as f32,
            pt(size.y) / texture.height() as f32,
        );
        let quality = if nearest {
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

// The global pixel centres and kernel support must not change at a row
// boundary. Retain just one vertically filtered row instead of a floating
// point source-width by target-height intermediate.
type Taps = smallvec::SmallVec<[f32; 8]>;

pub(super) fn resize_scratch(source: &image::DynamicImage, width: f64) -> f64 {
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
    src: &image::DynamicImage,
    w: u32,
    h: u32,
    nearest: bool,
    cancel: &AtomicBool,
) -> Option<Pixmap> {
    use image::GenericImageView;
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut output = Pixmap::new(w, h)?;
    if nearest || (sw, sh) == (w, h) {
        let index = |i: usize, src: u32, dst: u32| {
            (((i as f32 + 0.5) * (src as f32 / dst as f32)) as u32).min(src - 1)
        };
        for (y, row) in output.pixels_mut().chunks_exact_mut(w as usize).enumerate() {
            let sy = index(y, sh, h);
            for (x, pixel) in row.iter_mut().enumerate() {
                if x % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let [r, g, b, a] = src.get_pixel(index(x, sw, w), sy).0;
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
            for (x, pixel) in line.iter_mut().enumerate() {
                if x % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let sample = src.get_pixel(x as u32, (top + i) as u32).0;
                if i == 0 {
                    *pixel = [0.; 4];
                }
                for c in 0..4 {
                    pixel[c] += f32::from(sample[c]) * weight;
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

fn stroke_style(s: &FixedStroke) -> sk::Stroke {
    sk::Stroke {
        width: pt(s.thickness),
        miter_limit: s.miter_limit.get() as f32,
        line_cap: match s.cap {
            LineCap::Round => sk::LineCap::Round,
            LineCap::Square => sk::LineCap::Square,
            LineCap::Butt => sk::LineCap::Butt,
        },
        line_join: match s.join {
            LineJoin::Miter => sk::LineJoin::Miter,
            LineJoin::Bevel => sk::LineJoin::Bevel,
            LineJoin::Round => sk::LineJoin::Round,
        },
        dash: s.dash.as_ref().and_then(|d| {
            let mut intervals: Vec<_> = d.array.iter().copied().map(pt).collect();
            if intervals.len() % 2 == 1 {
                intervals.extend_from_within(..);
            }
            sk::StrokeDash::new(intervals, pt(d.phase))
        }),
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
