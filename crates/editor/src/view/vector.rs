//! Convert a single micro-document to immutable drawing data on the worker.
//! Retain neither a font nor a document in the editor's display cache.
mod path;
#[cfg(test)]
pub(super) mod tests;

use gpui::{Bounds, ContentMask, Pixels, RenderImage, Window, point, px};
use image::imageops::FilterType;
use path::Outline;
use rustc_hash::FxHashSet;
use std::time::{Duration, Instant};
use std::{ops::Range, sync::Arc};
use typeditor_core::contracts::PagedDocument;
use typst::{
    World, WorldExt,
    foundations::Smart,
    layout::{Abs, Frame, FrameItem, Point, Size, Transform},
    text::{TextItem, is_default_ignorable},
    visualize::{FillRule, Geometry, ImageKind, Shape},
};
use typst_syntax::Span;
use unicode_segmentation::UnicodeSegmentation;

/// GPUI keeps residency private. Treat a gap in painting as a possible
/// re-upload, when a formula returns. A synchronous upload cannot be preempted.
#[derive(Default)]
pub(super) struct Uploads {
    previous: FxHashSet<gpui::ImageId>,
    drawn: FxHashSet<gpui::ImageId>,
    bytes: usize,
    elapsed: Duration,
}
impl Uploads {
    pub fn begin(&mut self) {
        std::mem::swap(&mut self.previous, &mut self.drawn);
        self.drawn.clear();
        self.bytes = 0;
        self.elapsed = Duration::ZERO;
    }
    pub fn clear(&mut self) {
        self.previous.clear();
        self.drawn.clear();
    }
    pub(super) fn admit(&mut self, bytes: usize) -> bool {
        if bytes > (16 << 20) - self.bytes || self.elapsed >= Duration::from_micros(2500) {
            return false;
        }
        self.bytes += bytes;
        true
    }
    pub fn paint(&mut self, rect: Rect, image: &Arc<RenderImage>, window: &mut Window) {
        let cold = !self.previous.contains(&image.id) && !self.drawn.contains(&image.id);
        if cold && !self.admit(image.as_bytes(0).map_or(0, <[u8]>::len)) {
            window.request_animation_frame();
            return;
        }
        let started = cold.then(Instant::now);
        if window
            .paint_image(rect, rect, Default::default(), image.clone(), 0, false)
            .is_ok()
        {
            self.drawn.insert(image.id);
        }
        if let Some(started) = started {
            self.elapsed += started.elapsed();
        }
    }
}

const K: f64 = 96. / 72.;
type P = gpui::Point<Pixels>;
type Rect = Bounds<Pixels>;

pub(super) struct VectorMathDisplayList {
    pub advance: f32,
    pub ascent: f32,
    pub descent: f32,
    pub display: bool,
    baseline: P,
    ops: Box<[Op]>,
    hits: Box<[Hit]>,
    boundaries: Box<[usize]>,
}

enum Drawing {
    Path(path::Path),
    Image(Rect, Arc<RenderImage>),
}

struct Op {
    clip: Option<Rect>,
    ink: Rect,
    drawing: Drawing,
}

struct Hit {
    bounds: Rect,
    source: Option<Range<usize>>,
}

impl VectorMathDisplayList {
    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>()
            + size_of_val(self.boundaries.as_ref())
            + size_of_val(self.hits.as_ref())
            + size_of_val(self.ops.as_ref())
            + self
                .ops
                .iter()
                .map(|op| match &op.drawing {
                    Drawing::Path(path) => path.bytes(),
                    Drawing::Image(_, image) => {
                        size_of::<RenderImage>() + image.as_bytes(0).map_or(0, <[u8]>::len)
                    }
                })
                .sum::<usize>()
    }

    pub(super) fn images(&self) -> impl Iterator<Item = &Arc<RenderImage>> {
        self.ops.iter().filter_map(|op| match &op.drawing {
            Drawing::Image(_, image) => Some(image),
            _ => None,
        })
    }

    pub(super) fn paint(&self, origin: P, window: &mut Window, uploads: &mut Uploads) {
        let offset = origin - self.baseline;
        let translate = |bounds: Rect| Bounds::new(bounds.origin + offset, bounds.size);
        let visible = window.content_mask().bounds;
        for op in &self.ops {
            if !visible.intersects(&translate(op.ink)) {
                continue;
            }
            let mask = op.clip.map(|clip| ContentMask {
                bounds: translate(clip),
            });
            window.with_content_mask(mask, |window| match &op.drawing {
                Drawing::Path(path) => path.paint(offset, window),
                Drawing::Image(rect, image) => {
                    let rect = snapped_image(rect.origin + offset, image, window.scale_factor());
                    uploads.paint(rect, image, window);
                }
            });
        }
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> usize {
        let p = self.baseline + point(px(x), px(y));
        // The vertical distance is primary so that the denominator wins
        // over a wider numerator, even just outside the last glyph.
        let nearest = self.hits.iter().min_by_key(|h| {
            let b = h.bounds;
            let dy = (b.top() - p.y).max(p.y - b.bottom()).max(px(0.));
            let dx = (b.left() - p.x).max(p.x - b.right()).max(px(0.));
            (dy, dx, (p.x - b.center().x).abs())
        });
        if let Some(hit) = nearest
            && let Some(range) = &hit.source
        {
            return if p.x < hit.bounds.center().x {
                range.start
            } else {
                range.end
            };
        }
        let last = self.boundaries.len() - 1;
        self.boundaries[((x / self.advance).clamp(0., 1.) * last as f32).round() as usize]
    }
}

fn snapped_image(origin: P, image: &RenderImage, scale: f32) -> Rect {
    let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
    let dimensions = image.size(0);
    Rect::new(
        point(snap(origin.x), snap(origin.y)),
        gpui::size(
            px(dimensions.width.0 as f32 / scale),
            px(dimensions.height.0 as f32 / scale),
        ),
    )
}

/// The marker boxes locate the inline baseline. Remove only the exact
/// source spans validated by the geometry pass, even inside nested groups.
fn remove_probes(frame: &mut Frame, spans: &[Option<Span>; 2]) {
    frame.retain(|item| match item {
        FrameItem::Shape(_, span) => !spans.contains(&Some(*span)),
        FrameItem::Group(group) => {
            remove_probes(&mut group.frame, spans);
            true
        }
        _ => true,
    });
}

fn coverage_table(fg: u32) -> &'static [u8; 256] {
    use std::sync::LazyLock;
    static TABLES: LazyLock<[[u8; 256]; 2]> = LazyLock::new(|| {
        [0.84, 0.76].map(|exponent| {
            std::array::from_fn(|i| ((i as f32 / 255.).powf(exponent) * 255.).round() as u8)
        })
    });
    let channel = |shift: u32| ((fg >> shift) & 255) as f32 / 255.;
    let light = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0) > 0.5;
    &TABLES[usize::from(light)]
}

fn straight_bgra(bytes: &mut [u8], coverage: Option<&[u8; 256]>) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 {
            continue;
        }
        pixel.swap(0, 2);
        if alpha < 255 {
            let a = u16::from(alpha);
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + a / 2) / a).min(255) as u8;
            }
            if let Some(table) = coverage {
                pixel[3] = table[usize::from(alpha)];
            }
        }
    }
}

/// Keep source hit geometry independent of the device-resolution paint
/// representation. Oversized equations retain the bounded path display list.
pub(super) fn convert(
    doc: &PagedDocument,
    world: &dyn World,
    formula: Range<usize>,
    display: bool,
    scale: f32,
    fg: u32,
) -> Option<VectorMathDisplayList> {
    let [page] = doc.pages() else {
        return None;
    };
    let Measured {
        mut list,
        probes,
        min,
        max,
        has_image,
    } = geometry(
        &page.frame,
        world,
        formula.clone(),
        display,
        scale,
        Output::Raster,
    )?;
    // Snap outwards, allowing one transparent texel for the antialias fringe.
    let axis = |lo: Pixels, hi: Pixels| {
        let start = (f32::from(lo) * scale).floor() - 1.;
        (start, ((f32::from(hi) * scale).ceil() + 1. - start) as u32)
    };
    let (x, w) = axis(min.x, max.x);
    let (y, h) = axis(min.y, max.y);
    let p = K as f32 * scale;
    if !p.is_finite() || w == 0 || h == 0 || w > 4096 || h > 4096 || w * h > 4_194_304 {
        // Only oversized equations need an actual GPUI path display list.
        return Some(geometry(&page.frame, world, formula, display, scale, Output::Paths)?.list);
    }
    let mut transparent = page.clone();
    transparent.fill = Smart::Custom(None);
    let frame = &mut transparent.frame;
    if !display {
        remove_probes(frame, &probes);
    }
    let pt = |v: f32| Abs::pt(f64::from(v) / f64::from(p));
    frame.translate(Point::new(pt(-x), pt(-y)));
    frame.set_size(Size::new(pt(w as f32), pt(h as f32)));
    let options = typst_render::RenderOptions {
        pixel_per_pt: f64::from(p).into(),
        render_bleed: false,
    };
    let pixmap = typst_render::render(&transparent, &options);
    let mut pixels = pixmap.take();
    // Preserve embedded raster transparency. Optical weight is for glyph ink.
    let coverage = (!has_image).then(|| coverage_table(fg));
    straight_bgra(&mut pixels, coverage);
    let raw = image::RgbaImage::from_raw(w, h, pixels)?;
    let image = Arc::new(RenderImage::new([image::Frame::new(raw)]));
    let ink = Rect::new(
        point(px(x / scale), px(y / scale)),
        gpui::size(px(w as f32 / scale), px(h as f32 / scale)),
    );
    list.ops = Box::new([Op {
        drawing: Drawing::Image(ink, image),
        ink,
        clip: None,
    }]);
    Some(list)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Raster,
    Paths,
}

struct Measured {
    list: VectorMathDisplayList,
    probes: [Option<Span>; 2],
    min: P,
    max: P,
    has_image: bool,
}

fn geometry(
    frame: &Frame,
    world: &dyn World,
    formula: Range<usize>,
    display: bool,
    scale: f32,
    output: Output,
) -> Option<Measured> {
    let source = world.source(world.main()).ok()?;
    let text = source.text().get(formula.clone())?;
    let body = text.strip_prefix('$')?.strip_suffix('$')?;
    if body.is_empty() || body.len() > 65536 || !scale.is_finite() || scale <= 0. {
        return None;
    }
    let boundaries: Vec<_> = body
        .grapheme_indices(true)
        .map(|(i, _)| i + 1)
        .chain([body.len() + 1])
        .collect();
    let mut state = Converter {
        world,
        formula,
        display,
        scale,
        boundaries: &boundaries,
        text,
        output,
        ink: None,
        has_image: false,
        ops: Vec::new(),
        hits: Vec::new(),
        probes: [None, None],
        remaining_verbs: 32768,
        remaining_items: 8192,
        remaining_pixels: 512 * 1024,
    };
    state.visit(frame, Transform::identity(), None, 0)?;
    let extent = page_point(frame.size().to_point());
    let (baseline, advance) = if display {
        // A block occupies its own row, so anchor it at the natural bottom.
        (point(px(0.), extent.y), extent.x)
    } else {
        let [Some((left, _)), Some((right, _))] = state.probes else {
            return None;
        };
        if (left.y - right.y).abs() > px(0.001) {
            return None;
        }
        (left, right.x - left.x)
    };
    if !(0.0..=65536.).contains(&f32::from(advance)) || advance == px(0.) {
        return None;
    }
    // Keep both edges explicit. Reconstructing the bottom as top + height
    // loses a fraction of a pixel for tall equations with negative top ink.
    let (min, max) = state.ink?;
    let min = min.min(&P::default());
    let max = max.max(&extent);
    let ascent = f32::from(baseline.y - min.y);
    let descent = f32::from(max.y - baseline.y);
    if ![ascent, descent].iter().all(|n| (0.0..=65536.).contains(n)) {
        return None;
    }
    let probes = state.probes.map(|p| p.map(|(_, span)| span));
    Some(Measured {
        has_image: state.has_image,
        list: VectorMathDisplayList {
            advance: advance.into(),
            ascent,
            descent,
            display,
            baseline,
            ops: state.ops.into_boxed_slice(),
            hits: state.hits.into_boxed_slice(),
            boundaries: boundaries.into_boxed_slice(),
        },
        probes,
        min,
        max,
    })
}

struct Converter<'a> {
    world: &'a dyn World,
    formula: Range<usize>,
    text: &'a str,
    boundaries: &'a [usize],
    display: bool,
    scale: f32,
    output: Output,
    ink: Option<(P, P)>,
    has_image: bool,
    ops: Vec<Op>,
    hits: Vec<Hit>,
    probes: [Option<(P, Span)>; 2],
    remaining_verbs: usize,
    remaining_items: usize,
    remaining_pixels: usize,
}

impl Converter<'_> {
    fn visit(
        &mut self,
        frame: &Frame,
        parent: Transform,
        clip: Option<Rect>,
        depth: usize,
    ) -> Option<()> {
        if depth > 48 {
            return None;
        }
        for (pos, item) in frame.items() {
            self.remaining_items = self.remaining_items.checked_sub(1)?;
            let ts = parent.pre_concat(Transform::translate(pos.x, pos.y));
            match item {
                FrameItem::Group(group) => {
                    let ts = ts.pre_concat(group.transform);
                    let mut mask = clip;
                    if let Some(curve) = &group.clip {
                        let child = path::clip(curve, ts)?;
                        let rect = clip.map_or(child, |r| r.intersect(&child));
                        if rect.is_empty() {
                            continue;
                        }
                        mask = Some(rect);
                    }
                    self.visit(&group.frame, ts, mask, depth + 1)?;
                }
                FrameItem::Text(run) => self.text_run(run, ts, clip)?,
                FrameItem::Shape(shape, span) => {
                    if !self.display && self.probe(shape, *span, ts, clip)? {
                        continue;
                    }
                    let bounds = shape.bbox(true);
                    let ink = mapped(bounds.min, bounds.max, ts);
                    self.push(ink, clip, |remaining| {
                        let path = Outline::shape(ts, &shape.geometry)?.finish(
                            shape.fill.as_ref(),
                            shape.fill_rule,
                            shape.stroke.as_ref(),
                            remaining,
                        )?;
                        Some(Drawing::Path(path))
                    })?;
                }
                FrameItem::Image(image, size, _) => {
                    let ImageKind::Raster(raster) = image.kind() else {
                        return None;
                    };
                    if ts.kx.get() != 0.
                        || ts.ky.get() != 0.
                        || ts.sx.get() <= 0.
                        || ts.sy.get() <= 0.
                    {
                        return None;
                    }
                    let bounds = mapped(Point::zero(), size.to_point(), ts);
                    let w = (f32::from(bounds.size.width) * self.scale).ceil() as u32;
                    let h = (f32::from(bounds.size.height) * self.scale).ceil() as u32;
                    if w == 0 || h == 0 || w > 4096 || h > 4096 {
                        return None;
                    }
                    self.remaining_pixels = self.remaining_pixels.checked_sub((w * h) as usize)?;
                    let src = raster.dynamic();
                    if u64::from(src.width()) * u64::from(src.height()) > 16_777_216 {
                        return None;
                    }
                    self.has_image = true;
                    self.push(bounds, clip, |_| {
                        let img = src.resize_exact(w, h, FilterType::Triangle);
                        Some(Drawing::Image(bounds, render_image(img.into_rgba8())))
                    })?;
                }
                FrameItem::Tag(_) | FrameItem::Link(..) => {}
            }
        }
        Some(())
    }

    fn push(
        &mut self,
        ink: Rect,
        clip: Option<Rect>,
        draw: impl FnOnce(&mut usize) -> Option<Drawing>,
    ) -> Option<()> {
        if !self.display && (self.probes[0].is_none() || self.probes[1].is_some()) {
            return None;
        }
        let ink = clip.map_or(ink, |mask| ink.intersect(&mask));
        if !ink.is_empty() {
            let (min, max) = self.ink.get_or_insert((ink.origin, ink.bottom_right()));
            *min = min.min(&ink.origin);
            *max = max.max(&ink.bottom_right());
            if self.output == Output::Paths {
                let drawing = draw(&mut self.remaining_verbs)?;
                self.ops.push(Op { drawing, clip, ink });
            }
        }
        Some(())
    }

    fn probe(
        &mut self,
        shape: &Shape,
        span: Span,
        ts: Transform,
        clip: Option<Rect>,
    ) -> Option<bool> {
        if !matches!(shape.geometry,Geometry::Rect(size) if size==Size::splat(Abs::pt(1.)))
            || shape.stroke.is_some()
            || !ts.is_only_translate()
            || clip.is_some()
            || span.id() != Some(self.world.main())
        {
            return Some(false);
        }
        let side = match shape.fill.as_ref().and_then(path::color) {
            Some(0x010203ff) => 0,
            Some(0x030201ff) => 1,
            _ => return Some(false),
        };
        let range = self.world.range(span)?;
        if range.start >= self.formula.start && range.end <= self.formula.end {
            return Some(false);
        }
        // Typst spans omit the leading hash of a function call.
        if (side == 0 && range.end != self.formula.start)
            || (side == 1 && !(self.formula.end..=self.formula.end + 1).contains(&range.start))
            || self.probes[side].is_some()
            || (side == 1 && self.probes[0].is_none())
        {
            return None;
        }
        self.probes[side] = Some((
            page_point(Point::new(
                ts.tx + Abs::pt((1 - side) as f64),
                ts.ty + Abs::pt(1.),
            )),
            span,
        ));
        Some(true)
    }

    fn text_run(&mut self, run: &TextItem, ts: Transform, clip: Option<Rect>) -> Option<()> {
        let em = run.size.to_pt() / run.font.units_per_em();
        let mut pen = Point::zero();
        self.remaining_items = self.remaining_items.checked_sub(run.glyphs.len())?;
        for glyph in &run.glyphs {
            let transform = ts.pre_concat(Transform::translate(
                pen.x + glyph.x_offset.at(run.size),
                pen.y - glyph.y_offset.at(run.size),
            ));
            pen.x += glyph.x_advance.at(run.size);
            pen.y -= glyph.y_advance.at(run.size);
            let label = run.text.get(glyph.range())?;
            let face = run.font.ttf();
            let id = ttf_parser::GlyphId(glyph.id);
            let Some(bbox) = face.glyph_bounding_box(id) else {
                if label
                    .chars()
                    .all(|c| c.is_whitespace() || is_default_ignorable(c))
                {
                    continue;
                }
                return None;
            };
            let pad = run
                .stroke
                .as_ref()
                .map_or(Abs::zero(), |s| s.thickness * 0.5);
            let a = Point::new(
                Abs::pt(bbox.x_min as f64 * em) - pad,
                Abs::pt(-(bbox.y_max as f64) * em) - pad,
            );
            let b = Point::new(
                Abs::pt(bbox.x_max as f64 * em) + pad,
                Abs::pt(-(bbox.y_min as f64) * em) + pad,
            );
            let ink = mapped(a, b, transform);
            self.push(ink, clip, |remaining| {
                let mut builder = Outline::glyph(transform, em);
                face.outline_glyph(id, &mut builder)?;
                Some(Drawing::Path(builder.finish(
                    Some(&run.fill),
                    FillRule::NonZero,
                    run.stroke.as_ref(),
                    remaining,
                )?))
            })?;
            let bounds = clip.map_or(ink, |mask| ink.intersect(&mask));
            if !bounds.is_empty() {
                self.hits.push(Hit {
                    bounds,
                    source: self.relative(glyph.span, label),
                });
            }
        }
        Some(())
    }

    fn relative(&self, (span, offset): (Span, u16), label: &str) -> Option<Range<usize>> {
        if span.id() != Some(self.world.main()) {
            return None;
        }
        let range = self.world.range(span)?;
        if range.start <= self.formula.start || range.end >= self.formula.end {
            return None;
        }
        let mut r = range.start - self.formula.start..range.end - self.formula.start;
        let raw = self.text.get(r.clone())?;
        if raw.get(usize::from(offset)..)?.starts_with(label) && !label.is_empty() {
            if label.graphemes(true).nth(1).is_some() {
                return None;
            }
            r.start += usize::from(offset);
            r.end = r.start + label.len();
        } else if offset != 0 || raw.len() > 64 || raw.contains(['(', ')', '[', ']', '#', ' ']) {
            return None;
        }
        (self.boundaries.binary_search(&r.start).is_ok()
            && self.boundaries.binary_search(&r.end).is_ok())
        .then_some(r)
    }
}

fn page_point(p: Point) -> P {
    point(px((p.x.to_pt() * K) as f32), px((p.y.to_pt() * K) as f32))
}

fn mapped(a: Point, b: Point, ts: Transform) -> Rect {
    let corners = [a, b, Point::new(a.x, b.y), Point::new(b.x, a.y)].map(|p| p.transform(ts));
    let min = corners.into_iter().fold(corners[0], Point::min);
    let max = corners.into_iter().fold(corners[0], Point::max);
    Rect::from_corners(page_point(min), page_point(max))
}

pub(super) fn render_image(mut rgba: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2)
    }
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
}
