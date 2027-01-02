mod clip;
mod paragraph;

use super::{Token, VisualMark, VisualMarkKind};
use clip::ClipStack;
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    slice,
};
use typst::{
    introspection::{Location, Tag},
    layout::{Abs, Frame, FrameItem, GroupItem, Point, Rect, Size, Transform},
    math::EquationElem,
    model::{FigureElem, TableElem},
    text::{Glyph, TextItem},
    utils::{Numeric, hash128},
    visualize::{Curve, CurveItem, FixedStroke, Geometry, Image, ImageKind, LineCap, Paint, Shape},
};

// Minimum annotation size for hairlines, measured in document points.
const THIN_MARK_PT: f64 = 2.0;
const BACKGROUND_COVERAGE: f64 = 0.9;

#[derive(Default)]
pub(super) struct GeometryCache {
    // The image lease keeps its byte address valid for the lifetime of this map.
    image_bytes: HashMap<(usize, usize), (Image, blake3::Hash)>,
}

pub(super) fn fingerprint(frame: &Frame) -> u128 {
    hash128(&Draw::Frame(frame))
}

// Visit groups and tiling frames with a continuation stack proportional to
// nesting depth. Visit text runs in place without allocating glyph tokens.
impl Hash for Draw<'_> {
    fn hash<H: Hasher>(&self, hash: &mut H) {
        // Page, flow, block and line continuations, plus the current
        // continuation, paint and stroke. Initialize the larger stack only
        // if the frame actually nests farther than this.
        let mut inline = [Self::Paint(None); 4 + 3];
        inline[0] = *self;
        Self::hash_pending(hash, &mut inline, 1, true);
    }
}

impl<'a> Draw<'a> {
    #[inline(never)]
    fn hash_deep<H: Hasher>(hash: &mut H, pending: &[Self]) {
        // Typst's Route::MAX_LAYOUT_DEPTH is 72. A nested tiling fill
        // can leave both an item list and stroke pending at every level.
        const LAYOUT_DEPTH: usize = 72;
        let mut inline = [Self::Paint(None); 2 * LAYOUT_DEPTH + 3];
        inline[..pending.len()].copy_from_slice(pending);
        Self::hash_pending(hash, &mut inline, pending.len(), false);
    }

    fn hash_pending<H: Hasher>(hash: &mut H, inline: &mut [Self], mut len: usize, shallow: bool) {
        let mut overflow = Vec::new();
        while len != 0 || !overflow.is_empty() {
            // Replacing an item command with its remainder, paint and
            // stroke can add two entries. Promote before any heap spill.
            if shallow && len + 2 > inline.len() {
                Self::hash_deep(hash, &inline[..len]);
                return;
            }
            let command = overflow.pop().unwrap_or_else(|| {
                len -= 1;
                inline[len]
            });
            let mut push = |draw| {
                if len < inline.len() {
                    inline[len] = draw;
                    len += 1;
                } else {
                    overflow.push(draw);
                }
            };
            match command {
                Draw::Frame(frame) => {
                    (frame.size(), frame.kind()).hash(hash);
                    push(Draw::Items(frame.items().as_slice()));
                }
                Draw::Items(items) => {
                    let Some(((pos, item), rest)) = items.split_first() else {
                        hash.write_u8(0);
                        continue;
                    };
                    push(Draw::Items(rest));
                    match item {
                        FrameItem::Group(group) => {
                            hash.write_u8(1);
                            (pos, group.transform, &group.clip).hash(hash);
                            push(Draw::Frame(&group.frame));
                        }
                        FrameItem::Text(text) => {
                            hash.write_u8(2);
                            (pos, &text.font, text.size, &text.text, text.glyphs.len()).hash(hash);
                            for glyph in &text.glyphs {
                                (
                                    &glyph.range,
                                    glyph.id,
                                    glyph.x_offset,
                                    glyph.y_offset,
                                    glyph.x_advance,
                                    glyph.y_advance,
                                )
                                    .hash(hash);
                            }
                            push(Draw::Stroke(text.stroke.as_ref()));
                            push(Draw::Paint(Some(&text.fill)));
                        }
                        FrameItem::Image(image, size, _) => {
                            hash.write_u8(3);
                            (pos, size, image.kind(), image.scaling()).hash(hash);
                        }
                        FrameItem::Shape(shape, _) => {
                            hash.write_u8(4);
                            (pos, &shape.geometry, shape.fill_rule).hash(hash);
                            push(Draw::Stroke(shape.stroke.as_ref()));
                            push(Draw::Paint(shape.fill.as_ref()));
                        }
                        FrameItem::Link(..) | FrameItem::Tag(_) => {}
                    }
                }
                Draw::Paint(paint) => match paint {
                    None => hash.write_u8(0),
                    Some(Paint::Tiling(tiling)) => {
                        hash.write_u8(1);
                        (
                            tiling.size(),
                            tiling.spacing(),
                            tiling.offset(),
                            tiling.relative(),
                        )
                            .hash(hash);
                        push(Draw::Frame(tiling.frame()));
                    }
                    Some(paint) => {
                        hash.write_u8(2);
                        paint.hash(hash);
                    }
                },
                Draw::Stroke(stroke) => {
                    stroke.is_some().hash(hash);
                    if let Some(stroke) = stroke {
                        (
                            stroke.thickness,
                            stroke.cap,
                            stroke.join,
                            &stroke.dash,
                            stroke.miter_limit,
                        )
                            .hash(hash);
                        push(Draw::Paint(Some(&stroke.paint)));
                    }
                }
            }
        }
    }
}

impl GeometryCache {
    fn image_key(&mut self, image: &Image) -> u128 {
        let bytes = match image.kind() {
            ImageKind::Raster(raster) => raster.data().as_slice(),
            ImageKind::Svg(svg) => svg.data().as_slice(),
            ImageKind::Pdf(pdf) => pdf.document().pdf().data().as_ref(),
        };
        let (_, digest) = self
            .image_bytes
            .entry((bytes.as_ptr() as usize, bytes.len()))
            .or_insert_with(|| (image.clone(), blake3::hash(bytes)));
        // Hash the decoded kind as well for PDF page index, SVG font identity,
        // and raster format and color profile. Alt text has no visible effect.
        hash128(&(digest.as_bytes(), image.kind(), image.scaling()))
    }

    pub(super) fn extract(&mut self, frame: &Frame, page: usize, out: &mut Vec<Token>) {
        let Some(page_bounds) = Bounds::from_size(frame.size()).filter(|b| b.positive()) else {
            return;
        };
        let mut stack = vec![FrameVisit {
            items: frame.items(),
            state: Some(State {
                transform: Transform::identity(),
                clip: page_bounds,
                masks: 0,
            }),
            group: None,
            track_paragraphs: true,
        }];
        let mut masks = ClipStack::default();
        let mut paragraphs = paragraph::Paragraphs::default();
        let mut block: Option<AtomicBlock> = None;
        let mut generation = 0;
        while let Some(visit) = stack.last_mut() {
            let Some((position, item)) = visit.items.next() else {
                // The Start and End may straddle group boundaries. Only a group
                // fully traversed in this block can contribute its frame size.
                if let Some(group) = visit.group
                    && let Some(block) = &mut block
                    && generation == group.generation
                    && group.first_token < out.len()
                {
                    block.include(group.bounds.top, group.bounds.bottom);
                }
                stack.pop();
                continue;
            };
            if let FrameItem::Tag(tag) = item {
                if block.is_some() {
                    if let Tag::End(location, ..) = tag
                        && let Some(active) = block.take_if(|block| block.location == *location)
                    {
                        active.finish(out);
                    }
                } else {
                    if let Tag::Start(content, _) = tag
                        && let Some(location) = content.location()
                    {
                        let equation = content.is::<EquationElem>();
                        if equation || content.is::<TableElem>() || content.is::<FigureElem>() {
                            paragraphs.interrupt();
                            generation += 1;
                            block = Some(AtomicBlock {
                                location,
                                equation,
                                first_token: out.len(),
                                y: None,
                            });
                            continue;
                        }
                    }
                    if visit.track_paragraphs {
                        paragraphs.tag(tag, out);
                    }
                }
                continue;
            }

            let state = visit.state.and_then(|state| {
                masks.truncate(state.masks);
                state.placed(*position)
            });
            if let FrameItem::Group(group) = item {
                let track_paragraphs =
                    visit.track_paragraphs && group.transform.is_identity() && group.clip.is_none();
                if visit.track_paragraphs && !track_paragraphs {
                    paragraphs.interrupt();
                }
                let state = state.and_then(|state| state.enter(group, &mut masks));
                let bounds = state
                    .filter(|_| block.is_some())
                    .and_then(|state| {
                        Bounds::from_size(group.frame.size())?
                            .transformed(state.transform)?
                            .intersection(state.clip)
                    })
                    .filter(|bounds| bounds.positive());
                // Keep reading tags in clipped frames so a hidden End can
                // close the scope before traversal reaches visible siblings.
                stack.push(FrameVisit {
                    items: group.frame.items(),
                    state,
                    group: bounds.map(|bounds| BlockGroup {
                        generation,
                        first_token: out.len(),
                        bounds,
                    }),
                    track_paragraphs,
                });
                continue;
            }
            let Some(state) = state else {
                continue;
            };
            match item {
                FrameItem::Text(text) => {
                    let flattened = block.as_mut().filter(|block| {
                        block.equation
                            && visit
                                .group
                                .is_none_or(|group| group.generation != generation)
                    });
                    let start = out.len();
                    let complete = self.text(text, state, &mut masks, page, out, flattened);
                    if visit.track_paragraphs && block.is_none() {
                        if complete {
                            paragraphs.text(text, state.transform.ty, start..out.len());
                        } else {
                            paragraphs.interrupt();
                        }
                    }
                }
                FrameItem::Image(image, size, span) => {
                    paragraphs.interrupt();
                    if let Some((bounds, clipping)) = Bounds::from_size(*size)
                        .filter(|bounds| bounds.positive())
                        .and_then(|bounds| bounds.transformed(state.transform))
                        .and_then(|bounds| state.visible(bounds, &mut masks, false))
                    {
                        out.push(Token {
                            key: hash128(&(
                                VisualMarkKind::Image as u8,
                                self.image_key(image),
                                size,
                                linear(state.transform),
                                clipping,
                            )),
                            page,
                            mark: bounds.mark(VisualMarkKind::Image),
                            span: *span,
                            cluster: None,
                            atomic_block_y: None,
                        });
                    }
                }
                FrameItem::Shape(shape, span) => {
                    paragraphs.interrupt();
                    let Some((bounds, clipping)) = shape_bounds(shape, state.transform)
                        .and_then(|bounds| state.visible(bounds, &mut masks, true))
                    else {
                        continue;
                    };
                    if matches!(shape.geometry, Geometry::Rect(_))
                        && shape.fill.is_some()
                        && shape.stroke.is_none()
                        && axis_aligned(state.transform)
                        && bounds.width() >= page_bounds.width() * BACKGROUND_COVERAGE
                        && bounds.height() >= page_bounds.height() * BACKGROUND_COVERAGE
                    {
                        continue;
                    }
                    let style = self.style(shape.fill.as_ref(), shape.stroke.as_ref());
                    out.push(Token {
                        key: hash128(&(
                            VisualMarkKind::Shape as u8,
                            &shape.geometry,
                            shape.fill_rule,
                            style,
                            linear(state.transform),
                            clipping,
                        )),
                        page,
                        mark: bounds.mark(VisualMarkKind::Shape),
                        span: *span,
                        cluster: None,
                        atomic_block_y: None,
                    });
                }
                FrameItem::Group(_) | FrameItem::Link(..) | FrameItem::Tag(_) => {}
            }
        }
        if let Some(block) = block {
            block.finish(out);
        }
    }

    fn style(&mut self, fill: Option<&Paint>, stroke: Option<&FixedStroke>) -> u128 {
        fn leaf(paint: &Paint) -> bool {
            !matches!(paint, Paint::Tiling(_))
        }

        if fill.is_none_or(leaf) && stroke.is_none_or(|stroke| leaf(&stroke.paint)) {
            return hash128(&(fill, stroke));
        }
        hash128(&(hash128(&Draw::Paint(fill)), hash128(&Draw::Stroke(stroke))))
    }

    fn text(
        &mut self,
        text: &TextItem,
        state: State,
        masks: &mut ClipStack,
        page: usize,
        out: &mut Vec<Token>,
        mut flattened: Option<&mut AtomicBlock>,
    ) -> bool {
        let size = text.size;
        if !size.is_finite() || size <= Abs::zero() {
            return false;
        }
        let metrics = text.font.metrics();
        let ascender = metrics.ascender.at(size).to_pt();
        let descender = metrics.descender.at(size).to_pt();
        let cluster_width = metrics.x_height.at(size).to_pt().abs();
        let style = self.style(Some(&text.fill), text.stroke.as_ref());
        let run = hash128(&(
            VisualMarkKind::Glyph as u8,
            &text.font,
            size,
            style,
            linear(state.transform),
        ));
        let mut complete = true;
        let (mut x, mut y) = (0., 0.);
        for glyph in &text.glyphs {
            let baseline_x = x + glyph.x_offset.at(size).to_pt();
            let baseline_y = y - glyph.y_offset.at(size).to_pt();
            let advance = glyph.x_advance.at(size).to_pt();
            x += advance;
            y -= glyph.y_advance.at(size).to_pt();
            let Some(slice) = text.text.get(glyph.range()) else {
                complete = false;
                continue;
            };
            if !slice.is_empty() && slice.chars().all(char::is_whitespace) {
                continue;
            }
            let end_x = baseline_x
                + if advance == 0. {
                    cluster_width
                } else {
                    advance
                };
            let Some(local) = Bounds::new(
                baseline_x.min(end_x),
                baseline_y - ascender,
                baseline_x.max(end_x),
                baseline_y - descender,
            ) else {
                complete = false;
                continue;
            };
            if let Some((bounds, clipping)) = local
                .transformed(state.transform)
                .and_then(|bounds| state.visible(bounds, masks, false))
            {
                complete &= clipping == 0;
                let start = usize::from(glyph.span.1);
                out.push(Token {
                    key: hash128(&(run, glyph.id, slice, clipping)),
                    page,
                    mark: bounds.mark(VisualMarkKind::Glyph),
                    span: glyph.span.0,
                    cluster: Some(start..start + slice.len()),
                    atomic_block_y: None,
                });
            } else {
                complete = false;
            }
            if let Some(block) = &mut flattened
                && let Some((top, bottom)) = vertical_variant(text, glyph, slice, baseline_y)
                && (top < local.top || bottom > local.bottom)
                && let Some(extent) = Bounds::new(local.left, top, local.right, bottom)
                    .and_then(|extent| extent.transformed(state.transform))
                && let Some(clipped) = extent.intersection(state.clip).filter(|b| b.positive())
                && let Some((visible, _)) = masks.clip(clipped, extent)
            {
                block.include(visible.top, visible.bottom);
            }
        }
        complete
    }
}

fn vertical_variant(
    text: &TextItem,
    glyph: &Glyph,
    slice: &str,
    baseline: f64,
) -> Option<(f64, f64)> {
    // When the layout frame was flattened, the OpenType MATH advance still
    // describes the size of the vertically stretched, axis-centered variant.
    let font = &text.font;
    let constructions = font.ttf().tables().math?.variants?.vertical_constructions;
    let mut chars = slice.chars();
    let base = font.ttf().glyph_index(chars.next()?)?;
    if chars.next().is_some() || base.0 == glyph.id {
        return None;
    }
    let variant = constructions
        .get(base)?
        .variants
        .into_iter()
        .find(|variant| variant.variant_glyph.0 == glyph.id)?;
    let radius = font
        .to_em(variant.advance_measurement)
        .at(text.size)
        .to_pt()
        / 2.;
    let center = baseline - font.math().axis_height.at(text.size).to_pt();
    Some((center - radius, center + radius))
}

struct AtomicBlock {
    location: Location,
    equation: bool,
    first_token: usize,
    y: Option<(f64, f64)>,
}

impl AtomicBlock {
    fn include(&mut self, top: f64, bottom: f64) {
        self.y = Some(
            self.y
                .map_or((top, bottom), |(lo, hi)| (lo.min(top), hi.max(bottom))),
        );
    }

    fn finish(mut self, out: &mut [Token]) {
        let tokens = &mut out[self.first_token..];
        for token in &*tokens {
            let rect = token.mark.rect_pt;
            self.include(rect.y, rect.y + rect.height);
        }
        for token in tokens {
            token.atomic_block_y = self.y;
        }
    }
}

struct FrameVisit<'a> {
    items: slice::Iter<'a, (Point, FrameItem)>,
    state: Option<State>,
    group: Option<BlockGroup>,
    track_paragraphs: bool,
}

#[derive(Clone, Copy)]
struct BlockGroup {
    generation: usize,
    first_token: usize,
    bounds: Bounds,
}

#[derive(Clone, Copy)]
enum Draw<'a> {
    Frame(&'a Frame),
    Items(&'a [(Point, FrameItem)]),
    Paint(Option<&'a Paint>),
    Stroke(Option<&'a FixedStroke>),
}

#[derive(Clone, Copy)]
struct State {
    transform: Transform,
    clip: Bounds,
    masks: usize,
}

impl State {
    fn placed(mut self, position: Point) -> Option<Self> {
        if !position.is_finite() {
            return None;
        }
        self.transform = self
            .transform
            .pre_concat(Transform::translate(position.x, position.y));
        valid_transform(self.transform).then_some(self)
    }

    fn enter(mut self, group: &GroupItem, masks: &mut ClipStack) -> Option<Self> {
        if !valid_transform(group.transform) {
            return None;
        }
        self.transform = self.transform.pre_concat(group.transform);
        if !valid_transform(self.transform) {
            return None;
        }
        if let Some(curve) = &group.clip {
            if !valid_curve(curve) {
                return None;
            }
            self.clip = Bounds::from_rect(curve.bbox(None))
                .filter(|bounds| bounds.positive())?
                .transformed(self.transform)?
                .intersection(self.clip)
                .filter(|bounds| bounds.positive())?;
            if !axis_aligned(self.transform) || !rectangular_curve(curve) {
                self.masks = masks.push(curve, self.transform)?;
            }
        }
        Some(self)
    }

    fn visible(self, bounds: Bounds, masks: &mut ClipStack, pad: bool) -> Option<(Bounds, u128)> {
        let clipped = bounds.intersection(self.clip).filter(|b| b.positive())?;
        let (clipped, polygon_key) = masks.clip(clipped, bounds)?;
        let cut = [
            clipped.left - bounds.left,
            clipped.top - bounds.top,
            bounds.right - clipped.right,
            bounds.bottom - clipped.bottom,
        ];
        let key = if cut == [0.; 4] {
            0
        } else {
            hash128(&cut.map(f64::to_bits))
        };
        let key = polygon_key.map_or(key, |polygon| hash128(&(key, polygon)));
        if !pad || (clipped.width() >= THIN_MARK_PT && clipped.height() >= THIN_MARK_PT) {
            return Some((clipped, key));
        }
        let (left, right) =
            pad_interval(clipped.left, clipped.right, self.clip.left, self.clip.right);
        let (top, bottom) =
            pad_interval(clipped.top, clipped.bottom, self.clip.top, self.clip.bottom);
        let padded = Bounds::new(left, top, right, bottom)?;
        masks.clip(padded, bounds).map(|(mark, _)| (mark, key))
    }
}

fn pad_interval(start: f64, end: f64, low: f64, high: f64) -> (f64, f64) {
    let span = end - start;
    if span >= THIN_MARK_PT {
        return (start, end);
    }
    let width = THIN_MARK_PT.min(high - low);
    let start = (start - (width - span) / 2.).max(low).min(high - width);
    (start, (start + width).min(high))
}

#[derive(Clone, Copy)]
struct Bounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Bounds {
    fn new(left: f64, top: f64, right: f64, bottom: f64) -> Option<Self> {
        ([left, top, right, bottom].into_iter().all(f64::is_finite)
            && left <= right
            && top <= bottom)
            .then_some(Self {
                left,
                top,
                right,
                bottom,
            })
    }

    fn from_rect(rect: Rect) -> Option<Self> {
        Self::new(
            rect.min.x.to_pt(),
            rect.min.y.to_pt(),
            rect.max.x.to_pt(),
            rect.max.y.to_pt(),
        )
    }

    fn from_size(size: Size) -> Option<Self> {
        Self::new(0., 0., size.x.to_pt(), size.y.to_pt())
    }

    fn width(self) -> f64 {
        self.right - self.left
    }

    fn height(self) -> f64 {
        self.bottom - self.top
    }

    fn positive(self) -> bool {
        self.left < self.right && self.top < self.bottom
    }

    fn contains(self, (x, y): (f64, f64)) -> bool {
        self.left <= x && x <= self.right && self.top <= y && y <= self.bottom
    }

    fn intersection(self, other: Self) -> Option<Self> {
        Self::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        )
    }

    fn transformed(self, transform: Transform) -> Option<Self> {
        let [sx, ky, kx, sy] = linear(transform).map(f64::from_bits);
        let (tx, ty) = (transform.tx.to_pt(), transform.ty.to_pt());
        let [a, b, c, d] = [
            (self.left, self.top),
            (self.left, self.bottom),
            (self.right, self.top),
            (self.right, self.bottom),
        ]
        .map(|(x, y)| (sx * x + kx * y + tx, ky * x + sy * y + ty));
        if ![a, b, c, d]
            .into_iter()
            .all(|(x, y)| x.is_finite() && y.is_finite())
        {
            return None;
        }
        Self::new(
            a.0.min(b.0).min(c.0).min(d.0),
            a.1.min(b.1).min(c.1).min(d.1),
            a.0.max(b.0).max(c.0).max(d.0),
            a.1.max(b.1).max(c.1).max(d.1),
        )
    }

    fn mark(self, kind: VisualMarkKind) -> VisualMark {
        VisualMark {
            kind,
            rect_pt: super::RectPt {
                x: self.left,
                y: self.top,
                width: self.width(),
                height: self.height(),
            },
        }
    }
}

fn linear(transform: Transform) -> [u64; 4] {
    [transform.sx, transform.ky, transform.kx, transform.sy].map(|ratio| {
        if ratio.is_zero() {
            0
        } else {
            ratio.get().to_bits()
        }
    })
}

fn valid_transform(transform: Transform) -> bool {
    let [sx, ky, kx, sy] = linear(transform).map(f64::from_bits);
    let determinant = sx * sy - kx * ky;
    determinant.is_finite()
        && determinant != 0.
        && transform.tx.is_finite()
        && transform.ty.is_finite()
}

fn axis_aligned(transform: Transform) -> bool {
    (transform.kx.is_zero() && transform.ky.is_zero())
        || (transform.sx.is_zero() && transform.sy.is_zero())
}

fn valid_curve(curve: &Curve) -> bool {
    matches!(curve.0.first(), Some(CurveItem::Move(_)))
        && curve.0.iter().all(|item| match *item {
            CurveItem::Move(point) | CurveItem::Line(point) => point.is_finite(),
            CurveItem::Cubic(a, b, c) => a.is_finite() && b.is_finite() && c.is_finite(),
            CurveItem::Close => true,
        })
}

fn rectangular_curve(curve: &Curve) -> bool {
    let [
        CurveItem::Move(a),
        CurveItem::Line(b),
        CurveItem::Line(c),
        CurveItem::Line(d),
        CurveItem::Close,
    ] = &curve.0[..]
    else {
        return false;
    };
    (a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x)
        || (a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y)
}

fn shape_bounds(shape: &Shape, transform: Transform) -> Option<Bounds> {
    let stroke = shape
        .stroke
        .as_ref()
        .filter(|s| s.thickness.is_finite() && s.thickness > Abs::zero());
    if stroke.is_none() && shape.fill.is_none() {
        return None;
    }
    let geometry = &shape.geometry;
    match geometry {
        Geometry::Rect(size) => {
            if !Bounds::from_size(*size)?.positive() {
                return None;
            }
        }
        Geometry::Line(point) => {
            return line_bounds(*point, stroke?, transform);
        }
        Geometry::Curve(curve) => {
            if !valid_curve(curve) {
                return None;
            }
        }
    }
    Bounds::from_rect(geometry.bbox(stroke))?
        .transformed(transform)
        .filter(|b| b.positive())
}

fn line_bounds(end: Point, stroke: &FixedStroke, transform: Transform) -> Option<Bounds> {
    let (x, y) = (end.x.to_pt(), end.y.to_pt());
    let length = x.hypot(y);
    if !length.is_finite() || length == 0. {
        return None;
    }
    let radius = stroke.thickness.to_pt() / 2.;
    let (ux, uy) = (x / length, y / length);
    // Project the two endpoints and the local stroke cap onto each output axis.
    // Transforming the local bounding rectangle would invent two extra corners.
    let extent = |a: f64, b: f64, start: f64| {
        let end = start + a * x + b * y;
        let normal = (-a * uy + b * ux).abs();
        let reach = radius
            * match stroke.cap {
                LineCap::Butt => normal,
                LineCap::Round => a.hypot(b),
                LineCap::Square => normal + (a * ux + b * uy).abs(),
            };
        (start.min(end) - reach, start.max(end) + reach)
    };
    let [sx, ky, kx, sy] = linear(transform).map(f64::from_bits);
    let (left, right) = extent(sx, kx, transform.tx.to_pt());
    let (top, bottom) = extent(ky, sy, transform.ty.to_pt());
    Bounds::new(left, top, right, bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::frame_diff::RectPt;
    use typst::{
        foundations::{Bytes, Content, Smart},
        introspection::TagFlags,
        layout::{Em, GroupItem, Ratio},
        model::{Destination, ParElem, Url},
        text::{FontVariations, Glyph, Lang},
        visualize::{Color, ImageScaling, SvgImage},
    };
    use typst_syntax::{Source, Span};

    fn point(x: f64, y: f64) -> Point {
        Point::new(Abs::pt(x), Abs::pt(y))
    }

    fn size(w: f64, h: f64) -> Size {
        point(w, h).to_size()
    }

    fn page() -> Frame {
        Frame::hard(size(100., 100.))
    }

    fn rectangle(frame: &mut Frame, x: f64, y: f64, w: f64, h: f64) {
        frame.push(
            point(x, y),
            FrameItem::Shape(
                Geometry::Rect(size(w, h)).filled(Color::RED),
                Span::detached(),
            ),
        );
    }

    fn tokens(cache: &mut GeometryCache, frame: &Frame) -> Vec<Token> {
        let mut out = vec![];
        cache.extract(frame, 1, &mut out);
        out
    }

    const TEST_TAG_FLAGS: TagFlags = TagFlags {
        introspectable: true,
        tagged: true,
    };

    fn start(mut content: Content, location: Location) -> FrameItem {
        content.set_location(location);
        FrameItem::Tag(Tag::Start(content, TEST_TAG_FLAGS))
    }

    fn end(location: Location) -> FrameItem {
        FrameItem::Tag(Tag::End(location, 0, TEST_TAG_FLAGS))
    }

    #[test]
    fn outer_compound_unions_transformed_clipped_groups_and_flattened_marks() {
        let outer = Location::new(1);
        let inner = Location::new(2);
        let mut flow = Frame::hard(size(80., 90.));
        rectangle(&mut flow, 0., 0., 3., 3.);
        flow.push(
            point(0., 81.),
            start(Content::new(FigureElem::new(Content::empty())), outer),
        );
        flow.push(
            Point::zero(),
            start(Content::new(EquationElem::new(Content::empty())), inner),
        );
        let mut compound = GroupItem::new(Frame::soft(size(20., 30.)));
        compound.transform = Transform::scale(Ratio::new(1.), Ratio::new(2.));
        compound.clip = Some(Curve::rect(size(20., 12.)));
        rectangle(&mut compound.frame, 2., 3., 4., 3.);
        flow.push(point(5., 20.), FrameItem::Group(compound));
        flow.push(point(0., 82.), end(inner));
        rectangle(&mut flow, 5., 49., 4., 4.);
        flow.push(point(0., 83.), end(outer));
        rectangle(&mut flow, 0., 70., 3., 3.);
        let mut frame = page();
        frame.push(point(10., 10.), FrameItem::Group(GroupItem::new(flow)));

        let result = tokens(&mut GeometryCache::default(), &frame);
        let [before, grouped, flattened, after] = result.as_slice() else {
            panic!("expected four visible rectangles");
        };
        assert_eq!(before.atomic_block_y, None);
        assert_eq!(after.atomic_block_y, None);
        assert_eq!(grouped.atomic_block_y, Some((30., 63.)));
        assert_eq!(flattened.atomic_block_y, grouped.atomic_block_y);
        assert_eq!(grouped.mark.rect_pt.y, 36.);
        assert_eq!(grouped.mark.rect_pt.height, 6.);
    }

    #[test]
    fn hidden_end_tag_closes_scope_inside_a_flow_wrapper() {
        let location = Location::new(1);
        let mut frame = page();
        frame.push(
            Point::zero(),
            start(Content::new(EquationElem::new(Content::empty())), location),
        );
        let mut flow = Frame::soft(size(100., 100.));
        rectangle(&mut flow, 0., 20., 4., 4.);
        let mut hidden = GroupItem::new(Frame::soft(size(10., 10.)));
        hidden.clip = Some(Curve::rect(size(10., 10.)));
        hidden.frame.push(Point::zero(), end(location));
        flow.push(point(0., 110.), FrameItem::Group(hidden));
        rectangle(&mut flow, 0., 60., 4., 4.);
        frame.push(Point::zero(), FrameItem::Group(GroupItem::new(flow)));

        let result = tokens(&mut GeometryCache::default(), &frame);
        let [inside, outside] = result.as_slice() else {
            panic!("expected two visible rectangles");
        };
        assert_eq!(inside.atomic_block_y, Some((20., 24.)));
        assert_eq!(outside.atomic_block_y, None);
    }

    #[test]
    fn page_end_flushes_a_block_without_carrying_it_to_the_next_page() {
        let location = Location::new(1);
        let mut first = page();
        rectangle(&mut first, 0., 4., 4., 4.);
        first.push(
            Point::zero(),
            start(Content::new(EquationElem::new(Content::empty())), location),
        );
        rectangle(&mut first, 0., 20., 4., 4.);
        rectangle(&mut first, 0., 80., 4., 4.);
        let mut next = page();
        rectangle(&mut next, 0., 4., 4., 4.);
        next.push(Point::zero(), end(location));
        rectangle(&mut next, 0., 20., 4., 4.);

        let mut cache = GeometryCache::default();
        let mut result = tokens(&mut cache, &first);
        cache.extract(&next, 2, &mut result);
        assert_eq!(
            result
                .iter()
                .map(|token| token.atomic_block_y)
                .collect::<Vec<_>>(),
            [None, Some((20., 84.)), Some((20., 84.)), None, None]
        );
    }

    #[test]
    fn transformed_and_clipped_paragraphs_keep_overlapping_logical_margins() {
        let (font, _) = typst_kit::fonts::embedded()
            .next()
            .expect("an embedded font");
        let size = Abs::pt(10.);
        let font = font.instantiate(Default::default(), size, &FontVariations::default());
        let metrics = font.metrics();
        let height = (metrics.ascender - metrics.descender).at(size).to_pt();
        let id = font.ttf().glyph_index('A').expect("capital A").0;
        let text = TextItem {
            font,
            size,
            fill: Color::BLACK.into(),
            stroke: None,
            lang: Lang::ENGLISH,
            region: None,
            text: "A".into(),
            glyphs: vec![Glyph {
                id,
                range: 0..1,
                x_advance: Em::new(1.),
                y_advance: Em::zero(),
                x_offset: Em::zero(),
                y_offset: Em::zero(),
                span: (Span::detached(), 0),
            }],
        };
        let make = |transform, clip| {
            let mut frame = page();
            let mut group = GroupItem::new(page());
            group.transform = transform;
            group.clip = clip;
            for index in 0..3 {
                let location = Location::new(index);
                let position = point(10., 20. + index as f64 * height * 0.8);
                let target = if index == 0 {
                    &mut frame
                } else {
                    &mut group.frame
                };
                target.push(
                    position,
                    start(Content::new(ParElem::new(Content::empty())), location),
                );
                target.push(position, FrameItem::Text(text.clone()));
                target.push(position, end(location));
            }
            frame.push(Point::zero(), FrameItem::Group(group));
            frame
        };
        let mut cache = GeometryCache::default();
        let plain = tokens(&mut cache, &make(Transform::identity(), None));
        let scaled = tokens(
            &mut cache,
            &make(Transform::scale(Ratio::new(2.), Ratio::new(1.)), None),
        );
        let clipped = tokens(
            &mut cache,
            &make(
                Transform::identity(),
                Some(Curve::rect(point(80., 80.).to_size())),
            ),
        );
        assert_eq!(plain.len(), 3);
        assert_eq!(scaled.len(), 3);
        assert_eq!(clipped.len(), 3);
        for pair in plain.windows(2) {
            let [upper, lower] = [pair[0].mark.rect_pt, pair[1].mark.rect_pt];
            assert!(upper.y + upper.height <= lower.y);
        }
        for result in [scaled, clipped] {
            for pair in result.windows(2) {
                let [upper, lower] = [pair[0].mark.rect_pt, pair[1].mark.rect_pt];
                assert!(upper.y + upper.height > lower.y);
            }
        }
    }

    #[test]
    fn clipped_triangle_removes_hidden_corners_and_tracks_visible_subset() {
        let mut clip = Curve::new();
        clip.move_(point(0., 0.));
        clip.line(point(20., 0.));
        clip.line(point(0., 20.));
        clip.close();
        let make = |shift, x, y| {
            let mut group = GroupItem::new(Frame::soft(size(20., 20.)));
            group.clip = Some(clip.clone());
            rectangle(&mut group.frame, x, y, 10., 10.);
            rectangle(&mut group.frame, 16., 16., 2., 2.);
            let mut target = page();
            target.push(point(10., shift), FrameItem::Group(group));
            target
        };
        let mut cache = GeometryCache::default();
        let original = tokens(&mut cache, &make(10., 8., 8.));
        assert_eq!(original.len(), 1);
        assert_eq!(
            original[0].mark.rect_pt,
            RectPt {
                x: 18.,
                y: 18.,
                width: 4.,
                height: 4.
            }
        );
        assert_eq!(
            tokens(&mut cache, &make(30., 8., 8.))[0].key,
            original[0].key
        );
        assert_ne!(
            tokens(&mut cache, &make(10., 9., 8.))[0].key,
            original[0].key
        );
    }

    #[test]
    fn projected_line_keeps_its_tight_bounds_and_pads_inward_at_page_edge() {
        let mut group = GroupItem::new(Frame::soft(size(2., 2.)));
        group.transform = Transform {
            ky: Ratio::new(-1.),
            ..Transform::identity()
        };
        group.frame.push(
            Point::zero(),
            FrameItem::Shape(
                Geometry::Line(point(10., 10.))
                    .stroked(FixedStroke::from_pair(Color::BLACK, Abs::pt(0.5))),
                Span::detached(),
            ),
        );
        let mut frame = page();
        frame.push(point(5., 0.), FrameItem::Group(group));
        let result = tokens(&mut GeometryCache::default(), &frame);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].mark.rect_pt.y, 0.);
        assert_eq!(result[0].mark.rect_pt.height, 2.);
        assert!(result[0].mark.rect_pt.width > 10. && result[0].mark.rect_pt.width < 11.);
    }

    #[test]
    fn ellipse_culls_outside_corner_and_nonzero_winding_preserves_holes() {
        let mut group = GroupItem::new(Frame::soft(size(20., 20.)));
        let mut mask = Curve::ellipse(size(20., 20.));
        // The outer ellipse and the inner rectangle wind in opposite directions.
        mask.move_(point(8., 8.));
        mask.line(point(8., 12.));
        mask.line(point(12., 12.));
        mask.line(point(12., 8.));
        mask.close();
        group.clip = Some(mask);
        rectangle(&mut group.frame, 0.5, 0.5, 1.5, 1.5);
        rectangle(&mut group.frame, 9., 9., 2., 2.);
        rectangle(&mut group.frame, 13., 11., 2., 2.);
        let mut frame = page();
        frame.push(point(30., 30.), FrameItem::Group(group));
        let result = tokens(&mut GeometryCache::default(), &frame);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].mark.rect_pt,
            RectPt {
                x: 43.,
                y: 41.,
                width: 2.,
                height: 2.
            }
        );
    }

    #[test]
    fn background_and_malformed_geometry_do_not_create_marks() {
        let mut frame = page();
        rectangle(&mut frame, 0., 0., 90., 90.);
        rectangle(&mut frame, 0., 0., 95., 3.);
        rectangle(&mut frame, 40., 40., 0., 5.);
        frame.push(
            point(10., 10.),
            FrameItem::Shape(
                Geometry::Curve(Curve(vec![CurveItem::Close])).filled(Color::RED),
                Span::detached(),
            ),
        );
        let mut cache = GeometryCache::default();
        for sx in [0., f64::INFINITY] {
            let mut group = GroupItem::new(Frame::soft(size(4., 4.)));
            group.transform.sx = Ratio::new(sx);
            rectangle(&mut group.frame, 0., 0., 2., 3.);
            frame.push(point(40., 40.), FrameItem::Group(group));
        }
        assert_eq!(tokens(&mut cache, &frame).len(), 1);
        assert!(tokens(&mut cache, &Frame::hard(size(100., 0.))).is_empty());
    }

    #[test]
    fn glyph_offsets_and_advances_affect_marks_but_kerning_does_not_change_keys() {
        let (font, _) = typst_kit::fonts::embedded()
            .next()
            .expect("an embedded font");
        let ten = Abs::pt(10.);
        let font = font.instantiate(Default::default(), ten, &FontVariations::default());
        let glyph = |range, x_advance, y_advance, x_offset, y_offset, offset| Glyph {
            id: 0,
            range,
            x_advance: Em::new(x_advance),
            y_advance: Em::new(y_advance),
            x_offset: Em::new(x_offset),
            y_offset: Em::new(y_offset),
            span: (Span::detached(), offset),
        };
        let text = TextItem {
            font,
            size: ten,
            fill: Color::BLACK.into(),
            stroke: None,
            lang: Lang::ENGLISH,
            region: None,
            text: "é a".into(),
            glyphs: vec![
                glyph(0..2, 1., 0.2, 0.2, 0.1, 4),
                glyph(2..3, 0.5, 0.1, 0., 0., 6),
                glyph(3..4, 1., 0., 0., 0.2, 7),
            ],
        };
        let make = |text| {
            let mut frame = page();
            frame.push(point(10., 30.), FrameItem::Text(text));
            frame
        };
        let mut cache = GeometryCache::default();
        let first = tokens(&mut cache, &make(text.clone()));
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].cluster, Some(4..6));
        assert_eq!(first[1].cluster, Some(7..8));
        assert_eq!(first[0].mark.rect_pt.x, 12.);
        assert_eq!(first[1].mark.rect_pt.x, 25.);
        assert!((first[0].mark.rect_pt.y - first[1].mark.rect_pt.y - 4.).abs() < 1e-10);
        let mut changed = text;
        changed.glyphs[0].x_advance = Em::new(0.9);
        changed.glyphs[2].x_offset = Em::new(0.2);
        changed.text = "â a".into();
        let second = tokens(&mut cache, &make(changed));
        assert_ne!(first[0].key, second[0].key);
        assert_eq!(first[1].key, second[1].key);
        assert_ne!(first[1].mark.rect_pt.x, second[1].mark.rect_pt.x);
    }

    #[test]
    fn fingerprint_ignores_spans_and_links_but_tracks_order_and_style() {
        let source = Source::detached("an authored rectangle");
        let mut first = page();
        first.push(
            point(3., 4.),
            FrameItem::Shape(
                Geometry::Rect(size(20., 20.)).filled(Color::RED),
                source.root().span(),
            ),
        );
        let mut second = page();
        rectangle(&mut second, 3., 4., 20., 20.);
        second.push(
            Point::zero(),
            FrameItem::Link(
                Destination::Url(Url::new("https://example.com").expect("well-formed URL")),
                size(100., 100.),
            ),
        );
        assert_eq!(fingerprint(&first), fingerprint(&second));
        let dark = FrameItem::Shape(
            Geometry::Rect(size(20., 20.)).filled(Color::BLACK),
            Span::detached(),
        );
        first.push(point(3., 4.), dark.clone());
        second.prepend(point(3., 4.), dark);
        assert_ne!(fingerprint(&first), fingerprint(&second));
    }

    #[test]
    fn fingerprint_keeps_deep_group_transforms_clips_and_strokes() {
        fn drawing(transform: Transform, clip: Option<Curve>, thickness: f64) -> Frame {
            let mut leaf = page();
            leaf.push(
                point(3., 4.),
                FrameItem::Shape(
                    Geometry::Rect(size(20., 20.))
                        .stroked(FixedStroke::from_pair(Color::BLACK, Abs::pt(thickness))),
                    Span::detached(),
                ),
            );
            let mut group = GroupItem::new(leaf);
            group.transform = transform;
            group.clip = clip;
            let mut nested = page();
            nested.push(Point::zero(), FrameItem::Group(group));
            // Group-only nesting beyond the inline continuation capacity.
            for _ in 0..256 {
                let mut parent = page();
                parent.push(Point::zero(), FrameItem::Group(GroupItem::new(nested)));
                nested = parent;
            }
            nested
        }

        let identity = Transform::identity();
        let baseline = fingerprint(&drawing(identity, None, 1.));
        assert_eq!(baseline, fingerprint(&drawing(identity, None, 1.)));
        assert_ne!(baseline, fingerprint(&drawing(identity, None, 2.)));
        assert_ne!(
            baseline,
            fingerprint(&drawing(identity, Some(Curve::rect(size(21., 21.))), 1.))
        );
        assert_ne!(
            baseline,
            fingerprint(&drawing(
                Transform::scale(Ratio::new(2.), Ratio::new(1.)),
                None,
                1.
            ))
        );
    }

    #[test]
    fn image_keys_cache_shared_bytes_and_distinguish_content_and_scaling() {
        let svg = |fill| {
            SvgImage::new(Bytes::new(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12" fill="{fill}"/></svg>"#).into_bytes()))
                .expect("well-formed SVG")
        };
        let red = svg("red");
        let blue = svg("blue");
        let mut frame = page();
        for (i, image) in [
            Image::plain(red.clone()),
            Image::new(red.clone(), Some("different alt text".into()), Smart::Auto),
            Image::new(red, None, Smart::Custom(ImageScaling::Pixelated)),
            Image::plain(blue),
        ]
        .into_iter()
        .enumerate()
        {
            frame.push(
                point(10. * i as f64, 5.),
                FrameItem::Image(image, size(6., 6.), Span::detached()),
            );
        }
        let mut cache = GeometryCache::default();
        let result = tokens(&mut cache, &frame);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0].key, result[1].key);
        assert_ne!(result[0].key, result[2].key);
        assert_ne!(result[0].key, result[3].key);
        assert_eq!(cache.image_bytes.len(), 2);
    }
}
