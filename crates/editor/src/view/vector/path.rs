//! Retain only transformed logical-pixel path verbs. GPUI requires absolute
//! coordinates when building a path, even while the viewport is scrolling.
use super::{K, P, Rect, mapped, page_point};
use gpui::{FillOptions, PathBuilder, PathStyle, Pixels, StrokeOptions, Window, px, rgba};
use typst::{
    layout::{Abs, Point, Transform},
    visualize::{Curve, CurveItem, FillRule, FixedStroke, Geometry, LineCap, LineJoin, Paint},
};

#[derive(Clone, Copy)]
enum Verb {
    Move(P),
    Line(P),
    Quad(P, P),
    Cubic(P, P, P),
    Close,
}

pub(super) struct Outline {
    verbs: Vec<Verb>,
    ts: Transform,
    em: f64,
}

impl Outline {
    pub(super) fn glyph(ts: Transform, em: f64) -> Self {
        Self {
            verbs: Vec::new(),
            ts,
            em,
        }
    }

    fn font_point(&self, x: f32, y: f32) -> P {
        page_point(
            Point::new(Abs::pt(x as f64 * self.em), Abs::pt(-y as f64 * self.em))
                .transform(self.ts),
        )
    }

    pub(super) fn shape(ts: Transform, geometry: &Geometry) -> Option<Self> {
        let mut path = Self::glyph(ts, 1.);
        let map = |p: Point| page_point(p.transform(ts));
        let rect;
        let curve = match geometry {
            Geometry::Line(end) => {
                path.verbs
                    .extend([Verb::Move(map(Point::zero())), Verb::Line(map(*end))]);
                return Some(path);
            }
            Geometry::Rect(size) => {
                rect = Curve::rect(*size);
                &rect
            }
            Geometry::Curve(c) => c,
        };
        if curve.0.len() > MAX_VERBS || !matches!(curve.0.first(), Some(CurveItem::Move(_))) {
            return None;
        }
        path.verbs.extend(curve.0.iter().map(|item| match *item {
            CurveItem::Move(p) => Verb::Move(map(p)),
            CurveItem::Line(p) => Verb::Line(map(p)),
            CurveItem::Cubic(a, b, p) => Verb::Cubic(map(a), map(b), map(p)),
            CurveItem::Close => Verb::Close,
        }));
        Some(path)
    }

    pub(super) fn finish(
        self,
        fill: Option<&Paint>,
        rule: FillRule,
        stroke: Option<&FixedStroke>,
        remaining: &mut usize,
    ) -> Option<Path> {
        if self.verbs.is_empty() || self.verbs.len() > MAX_VERBS {
            return None;
        }
        *remaining = remaining.checked_sub(self.verbs.len())?;
        let fill = match fill {
            None => None,
            Some(paint) => Some((
                color(paint)?,
                FillOptions {
                    fill_rule: match rule {
                        FillRule::NonZero => gpui::FillRule::NonZero,
                        FillRule::EvenOdd => gpui::FillRule::EvenOdd,
                    },
                },
            )),
        };
        let stroke = match stroke {
            None => None,
            Some(s) => Some(Stroke::new(self.ts, s)?),
        };
        if fill.is_none() && stroke.is_none() {
            return None;
        }
        let valid = |p: P| f32::from(p.x).abs() <= 65536. && f32::from(p.y).abs() <= 65536.;
        if !self.verbs.iter().all(|v| match *v {
            Verb::Move(p) | Verb::Line(p) => valid(p),
            Verb::Quad(a, b) => valid(a) && valid(b),
            Verb::Cubic(a, b, c) => valid(a) && valid(b) && valid(c),
            Verb::Close => true,
        }) {
            return None;
        }
        Some(Path {
            verbs: self.verbs.into_boxed_slice(),
            fill,
            stroke,
        })
    }

    fn push(&mut self, v: Verb) {
        if self.verbs.len() <= MAX_VERBS {
            self.verbs.push(v)
        }
    }
}

const MAX_VERBS: usize = 8192;
impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.push(Verb::Move(self.font_point(x, y)))
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.push(Verb::Line(self.font_point(x, y)))
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.push(Verb::Quad(self.font_point(x1, y1), self.font_point(x, y)))
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.push(Verb::Cubic(
            self.font_point(x1, y1),
            self.font_point(x2, y2),
            self.font_point(x, y),
        ))
    }
    fn close(&mut self) {
        self.push(Verb::Close)
    }
}

pub(super) fn color(paint: &Paint) -> Option<u32> {
    let Paint::Solid(c) = paint else { return None };
    let (r, g, b, a) = c.to_rgb().into_format::<u8, u8>().into_components();
    Some(u32::from_be_bytes([r, g, b, a]))
}

struct Stroke {
    options: StrokeOptions,
    color: u32,
    dash: Box<[Pixels]>,
}

impl Stroke {
    fn new(ts: Transform, s: &FixedStroke) -> Option<Self> {
        let (a, b, c, d) = (ts.sx.get(), ts.ky.get(), ts.kx.get(), ts.sy.get());
        let scale = a.hypot(b);
        // Only similarities commute with stroking. A skewed stroke requires
        // expansion in local coordinates before the transform.
        if scale <= 0.
            || (scale - c.hypot(d)).abs() > 1e-8 * scale
            || (a * c + b * d).abs() > 1e-8 * scale * scale
        {
            return None;
        }
        let logical = |length: Abs| (length.to_pt() * scale * K) as f32;
        let mut dash = Vec::new();
        if let Some(pattern) = &s.dash {
            if pattern.phase != Abs::zero() || pattern.array.len() > 128 {
                return None;
            }
            for &value in &pattern.array {
                let v = logical(value);
                if !(0.0..=65536.).contains(&v) {
                    return None;
                }
                dash.push(px(v));
            }
            if !dash.is_empty() && dash.iter().map(|d| f32::from(*d)).sum::<f32>() < 0.1 {
                return None;
            }
        }
        let options = StrokeOptions {
            line_width: logical(s.thickness),
            miter_limit: s.miter_limit.get() as f32,
            line_join: match s.join {
                LineJoin::Round => gpui::LineJoin::Round,
                LineJoin::Bevel => gpui::LineJoin::Bevel,
                LineJoin::Miter => gpui::LineJoin::Miter,
            },
            line_cap: match s.cap {
                LineCap::Round => gpui::LineCap::Round,
                LineCap::Square => gpui::LineCap::Square,
                LineCap::Butt => gpui::LineCap::Butt,
            },
        };
        if !(0.0..=4096.).contains(&options.line_width)
            || !(1.0..=1024.).contains(&options.miter_limit)
        {
            return None;
        }
        Some(Self {
            color: color(&s.paint)?,
            options,
            dash: dash.into_boxed_slice(),
        })
    }
}

pub(super) struct Path {
    verbs: Box<[Verb]>,
    fill: Option<(u32, FillOptions)>,
    stroke: Option<Stroke>,
}

impl Path {
    pub(super) fn bytes(&self) -> usize {
        size_of_val(self.verbs.as_ref())
            + self
                .stroke
                .as_ref()
                .map_or(0, |s| size_of_val(s.dash.as_ref()))
    }

    pub(super) fn paint(&self, origin: P, window: &mut Window) {
        if let Some((color, options)) = self.fill {
            let builder = PathBuilder::fill().with_style(PathStyle::Fill(options));
            if let Some(path) = self.build(origin, builder) {
                window.paint_path(path, rgba(color))
            }
        }
        if let Some(stroke) = &self.stroke {
            let mut builder = PathBuilder::stroke(px(stroke.options.line_width))
                .with_style(PathStyle::Stroke(stroke.options));
            if !stroke.dash.is_empty() {
                builder = builder.dash_array(&stroke.dash)
            }
            if let Some(path) = self.build(origin, builder) {
                window.paint_path(path, rgba(stroke.color))
            }
        }
    }

    pub(super) fn build(&self, origin: P, mut builder: PathBuilder) -> Option<gpui::Path> {
        for &cmd in &self.verbs {
            match cmd {
                Verb::Move(p) => builder.move_to(origin + p),
                Verb::Line(p) => builder.line_to(origin + p),
                Verb::Quad(c, p) => builder.curve_to(origin + p, origin + c),
                Verb::Cubic(a, b, p) => builder.cubic_bezier_to(origin + p, origin + a, origin + b),
                Verb::Close => builder.close(),
            }
        }
        builder.build().ok()
    }
}

// Accept only actual axis-aligned rectangles. In particular a rounded rect
// must never silently lose its curved corners.
pub(super) fn clip(curve: &Curve, ts: Transform) -> Option<Rect> {
    let [
        CurveItem::Move(a),
        CurveItem::Line(b),
        CurveItem::Line(c),
        CurveItem::Line(d),
        CurveItem::Close,
    ] = curve.0.as_slice()
    else {
        return None;
    };
    let [a, b, c, d] = [*a, *b, *c, *d].map(|p| p.transform(ts));
    let horizontal = a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x;
    let vertical = a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y;
    (horizontal || vertical).then(|| mapped(a, c, Transform::identity()))
}
