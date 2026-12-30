//! Resolve Typst's baseline point against the page that is actually on screen.
use super::{BeaconTarget, Context, PreviewCanvas};
use gpui::AppContext;
use std::ops::Range;
use typst::{
    introspection::{Location, Tag},
    layout::{Abs, Frame, FrameItem, Point, Rect, Transform},
    model::HeadingElem,
    text::TextItem,
};

/// Owned by one navigation. Replacing it cancels the foreground continuation,
/// even if the next jump happens to have the same coordinates.
#[derive(Default)]
pub(super) struct Probe {
    task: Option<gpui::Task<()>>,
    pub limits: Option<Range<f64>>,
}

impl PreviewCanvas {
    pub(super) fn prepare_beacon(&mut self, cx: &mut Context<Self>) {
        let (Some(mark), Some(book)) = (self.nav.beacon, &self.book) else {
            return;
        };
        if self.nav.probe.task.is_some() || self.nav.probe.limits.is_some() {
            return;
        }
        let Some(page) = mark
            .page_1based
            .checked_sub(1)
            .and_then(|i| book.snapshot.doc.pages().get(i as usize))
        else {
            self.nav.beacon = None;
            return;
        };
        // Frame items are Arc-backed. A jump only visits its target page,
        // without adding a document-wide text index to every recompile.
        let frame = page.frame.clone();
        let sequence = book.snapshot.sequence;
        let task = cx.background_spawn(async move { resolve(&frame, mark) });
        self.nav.probe.task = Some(cx.spawn(async move |entity, cx| {
            let line = task.await;
            let _ = entity.update(cx, |this, cx| {
                if this.nav.beacon != Some(mark) || this.builds.success_sequence != Some(sequence) {
                    return;
                }
                this.nav.probe.task = None;
                if let Some((target, limits)) = line {
                    this.nav.beacon = Some(target);
                    this.nav.probe.limits = Some(limits);
                    cx.notify();
                } else {
                    // The point lies outside the published page.
                    this.nav.beacon = None;
                }
            });
        }));
    }
}

struct Run {
    transform: Transform,
    bounds: Rect,
    advance: Abs,
    heading: Option<Location>,
}

impl Run {
    fn new(text: &TextItem, transform: Transform, heading: Option<Location>) -> Option<Self> {
        if text.glyphs.is_empty() || text.text.trim().is_empty() {
            return None;
        }
        let metrics = text.font.metrics();
        let mut ascent = metrics.ascender.at(text.size).abs();
        let mut descent = metrics.descender.at(text.size).abs();
        if ascent == Abs::zero() {
            ascent = text.size * 0.82;
            descent = text.size - ascent;
        }
        let advance = text.width();
        let mut bounds = Rect::new(Point::with_y(-ascent), Point::new(advance, descent));
        // Typst's glyph bbox includes shaping offsets and converts Y-up ink
        // to Y-down coordinates without reordering its two vertical edges.
        let ink = text.bbox();
        if ink.min.x < ink.max.x {
            bounds.min.x = ink.min.x;
            bounds.max.x = ink.max.x;
            bounds.min.y.set_min(ink.min.y.min(ink.max.y));
            bounds.max.y.set_max(ink.min.y.max(ink.max.y));
        }
        (bounds.min.x < bounds.max.x && bounds.min.y < bounds.max.y).then_some(Self {
            transform,
            bounds,
            advance,
            heading,
        })
    }

    // jump_from_cursor returns the pen position of the first glyph in
    // the source span. Side bearings must not exclude that point.
    fn distance(&self, point: Point) -> Option<Abs> {
        let local = point.transform(self.transform.invert()?);
        let b = self.bounds;
        let dx = (b.min.x.min(Abs::zero()) - local.x)
            .max(local.x - b.max.x.max(self.advance))
            .max(Abs::zero());
        let tolerance = b.size().y * 0.25;
        if dx > tolerance || local.y < b.min.y - tolerance || local.y > b.max.y + tolerance {
            return None;
        }
        let pen = Point::with_x(local.x.max(Abs::zero()).min(self.advance));
        Some((point - pen.transform(self.transform)).hypot())
    }
}

#[derive(Default)]
struct PageText {
    runs: Vec<Run>,
    heading: Option<Location>,
}

impl PageText {
    fn collect(&mut self, frame: &Frame, parent: Transform) {
        for (pos, item) in frame.items() {
            let at = parent.pre_concat(Transform::translate(pos.x, pos.y));
            match item {
                FrameItem::Group(group) => {
                    self.collect(&group.frame, at.pre_concat(group.transform))
                }
                FrameItem::Tag(Tag::Start(content, _)) if content.is::<HeadingElem>() => {
                    self.heading = content.location();
                }
                FrameItem::Tag(Tag::End(loc, ..)) if self.heading == Some(*loc) => {
                    self.heading = None;
                }
                FrameItem::Text(text) => self.runs.extend(Run::new(text, at, self.heading)),
                _ => {}
            }
        }
    }
}

fn mapped(rect: Rect, transform: Transform) -> Rect {
    let a = rect.min.transform(transform);
    let b = rect.max.transform(transform);
    let c = Point::new(rect.min.x, rect.max.y).transform(transform);
    let d = Point::new(rect.max.x, rect.min.y).transform(transform);
    Rect::new(a.min(b).min(c).min(d), a.max(b).max(c).max(d))
}

fn resolve(frame: &Frame, mut mark: BeaconTarget) -> Option<(BeaconTarget, Range<f64>)> {
    let mut page = PageText::default();
    page.collect(frame, Transform::identity());
    let point = Point::new(Abs::pt(mark.x_pt), Abs::pt(mark.y_pt));
    let Some((_, hit)) = page
        .runs
        .iter()
        .filter_map(|run| Some((run.distance(point)?, run)))
        .min_by_key(|&(distance, _)| distance)
    else {
        // Graphics, outlines at the page origin and empty margins have
        // no text baseline. Keep zero-size targets as points for painting.
        if mark.width_pt > 0. && mark.height_pt > 0. {
            mark.y_pt -= 0.82 * mark.height_pt;
        } else if !(0.0..=frame.width().to_pt()).contains(&mark.x_pt)
            || !(0.0..=frame.height().to_pt()).contains(&mark.y_pt)
        {
            return None;
        }
        return Some((mark, 0.0..frame.height().to_pt()));
    };

    // Group in the hit's own axes, so rotation and shear do not turn the
    // next line into a continuation. Include lifted scripts and math runs.
    let inverse = hit.transform.invert()?;
    let height = hit.bounds.size().y;
    let mut row = Vec::new();
    let mut neighbors = Vec::new();
    for run in &page.runs {
        let relative = inverse.pre_concat(run.transform);
        let local = mapped(run.bounds, relative);
        let paper = mapped(run.bounds, run.transform);
        if relative.ty.abs() <= height.max(local.size().y) * 0.6 {
            row.push((local, paper, run));
        } else {
            neighbors.push(paper);
        }
    }
    // Separate columns by their whitespace. Numbering may be in its own
    // group with a hanging indent, outside the normal inter-word gap.
    row.sort_unstable_by_key(|(local, ..)| local.min.x);
    let mut line = mapped(hit.bounds, hit.transform);
    let mut left = hit.bounds.min.x;
    let mut right = hit.bounds.max.x;
    let gap = height * 1.25;
    let split = row.partition_point(|(local, ..)| local.min.x < left);
    for (local, paper, run) in row[..split].iter().rev().chain(&row[split..]) {
        let same_heading = hit.heading.is_some() && hit.heading == run.heading;
        if !same_heading && (local.max.x + gap < left || local.min.x > right + gap) {
            continue;
        }
        left.set_min(local.min.x);
        right.set_max(local.max.x);
        line.min = line.min.min(paper.min);
        line.max = line.max.max(paper.max);
    }

    mark.x_pt = line.min.x.to_pt();
    mark.y_pt = line.min.y.to_pt();
    mark.width_pt = line.size().x.to_pt();
    mark.height_pt = line.size().y.to_pt();
    let mut limits = 0.0..frame.height().to_pt();
    let center = (line.min.y + line.max.y) * 0.5;
    for other in neighbors {
        if other.max.x <= line.min.x || other.min.x >= line.max.x {
            continue;
        }
        // Tight leading can make font metrics overlap. Split that overlap
        // too, but never bisect a rotated line with a coincident Y range.
        if other.max.y < center {
            limits.start = limits.start.max((other.max.y + line.min.y).to_pt() / 2.);
        } else if other.min.y > center {
            limits.end = limits.end.min((other.min.y + line.max.y).to_pt() / 2.);
        }
    }
    Some((mark, limits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use typst::layout::Size;

    fn at(x: f64, y: f64) -> BeaconTarget {
        BeaconTarget {
            page_1based: 1,
            x_pt: x,
            y_pt: y,
            width_pt: 0.,
            height_pt: 0.,
            started_at_ms: 0,
        }
    }

    #[test]
    fn blank_point_keeps_its_position_and_measured_fallback_uses_baseline() {
        let frame = Frame::hard(Size::splat(Abs::pt(200.)));
        assert_eq!(resolve(&frame, at(12., 48.)).unwrap().0, at(12., 48.));
        assert!(resolve(&frame, at(201., 48.)).is_none());
        let mark = BeaconTarget {
            width_pt: 29.,
            height_pt: 10.,
            ..at(12., 48.)
        };
        let (line, _) = resolve(&frame, mark).unwrap();
        assert_eq!(line, BeaconTarget { y_pt: 39.8, ..mark });
    }

    #[cfg(target_os = "windows")]
    mod native {
        use super::*;
        use typst::{
            foundations::{Bytes, Content},
            introspection::TagFlags,
            layout::{Angle, Em, GroupItem, Ratio},
            syntax::Span,
            text::{Font, Glyph, Lang},
            visualize::Color,
        };

        fn text(ch: char, size: f64) -> TextItem {
            let path = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap())
                .join("Fonts/arial.ttf");
            let size = Abs::pt(size);
            let font = Font::new(Bytes::new(std::fs::read(path).unwrap()), 0)
                .unwrap()
                .instantiate(Default::default(), size, &Default::default());
            let id = font.ttf().glyph_index(ch).unwrap().0;
            TextItem {
                size,
                fill: Color::BLACK.into(),
                stroke: None,
                lang: Lang::ENGLISH,
                region: None,
                text: ch.to_string().into(),
                glyphs: vec![Glyph {
                    id,
                    x_advance: font.x_advance(id).unwrap(),
                    y_advance: Em::zero(),
                    x_offset: Em::zero(),
                    y_offset: Em::zero(),
                    range: 0..1,
                    span: (Span::detached(), 0),
                }],
                font,
            }
        }

        fn pos(x: f64, y: f64) -> Point {
            Point::new(Abs::pt(x), Abs::pt(y))
        }

        #[test]
        fn rotated_scaled_heading_includes_hanging_number_and_excludes_body() {
            let size = Size::splat(Abs::pt(400.));
            let mut inner = Frame::hard(size);
            let flags = TagFlags {
                introspectable: true,
                tagged: true,
            };
            let mut heading = Content::new(HeadingElem::new(Content::empty()));
            let loc = Location::new(1);
            heading.set_location(loc);
            inner.push(Point::zero(), FrameItem::Tag(Tag::Start(heading, flags)));
            let number = text('1', 16.);
            let title = text('A', 16.);
            let left = number.bbox().min.x.to_pt();
            let right = 48. + title.bbox().max.x.to_pt();
            let metrics = title.font.metrics();
            let ascent = metrics.ascender.at(title.size).to_pt();
            let descent = metrics.descender.at(title.size).to_pt().abs();
            inner.push(pos(0., 20.), FrameItem::Text(number));
            inner.push(pos(48., 20.), FrameItem::Text(title.clone()));
            inner.push(pos(60., 20.), FrameItem::Tag(Tag::End(loc, 0, flags)));
            inner.push(pos(48., 43.), FrameItem::Text(title.clone()));
            inner.push(pos(120., 20.), FrameItem::Text(title));
            let mut group = GroupItem::new(inner);
            group.transform = Transform::scale(Ratio::new(1.5), Ratio::new(2.));
            let mut outer = Frame::hard(size);
            outer.push(pos(10., 5.), FrameItem::Group(group));
            let mut group = GroupItem::new(outer);
            group.transform = Transform::rotate(Angle::deg(90.));
            let mut page = Frame::hard(size);
            page.push(pos(200., 60.), FrameItem::Group(group));
            // (48,20) -> (82,45) -> (155,142)
            let (line, _) = resolve(&page, at(155., 142.)).unwrap();
            assert!((line.x_pt - (155. - 2. * descent)).abs() < 1e-6);
            assert!((line.width_pt - 2. * (ascent + descent)).abs() < 1e-6);
            assert!((line.y_pt - (70. + 1.5 * left)).abs() < 1e-6);
            assert!((line.height_pt - 1.5 * (right - left)).abs() < 1e-6);
        }

        #[test]
        fn superscript_ink_and_next_line_gap_use_the_same_page_coordinates() {
            let mut page = Frame::hard(Size::splat(Abs::pt(200.)));
            let base = text('x', 16.);
            let mut script = text('2', 10.);
            script.glyphs[0].y_offset = Em::new(0.4);
            let ink_top = 41. + script.bbox().max.y.to_pt();
            let metrics = base.font.metrics();
            let bottom = 48. + metrics.descender.at(base.size).to_pt().abs();
            let next = bottom + 0.5 + metrics.ascender.at(base.size).to_pt();
            page.push(pos(20., 48.), FrameItem::Text(base.clone()));
            page.push(pos(29., 41.), FrameItem::Text(script));
            page.push(pos(20., next), FrameItem::Text(base));
            let (line, limits) = resolve(&page, at(20., 48.)).unwrap();
            assert!((line.y_pt - ink_top).abs() < 1e-6);
            assert!((line.y_pt + line.height_pt - bottom).abs() < 1e-6);
            assert!((limits.end - bottom - 0.25).abs() < 1e-6);
        }
    }
}
