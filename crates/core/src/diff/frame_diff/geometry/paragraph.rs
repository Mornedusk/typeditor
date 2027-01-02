use super::{Token, VisualMarkKind};
use std::ops::Range;
use typst::{
    introspection::{Location, Tag},
    layout::Abs,
    model::ParElem,
    text::{TextItem, color::should_outline},
};

#[derive(Default)]
pub(super) struct Paragraphs<'a> {
    open: Option<(Location, Option<usize>)>,
    previous: Option<Line>,
    runs: Vec<TextRun<'a>>,
}

impl<'a> Paragraphs<'a> {
    pub(super) fn interrupt(&mut self) {
        self.open = None;
        self.previous = None;
        self.runs.clear();
    }

    pub(super) fn text(&mut self, text: &'a TextItem, baseline: Abs, tokens: Range<usize>) {
        if self.open.is_some_and(|(_, start)| start.is_some()) && !tokens.is_empty() {
            self.runs.push(TextRun {
                text,
                baseline,
                tokens,
            });
        }
    }

    pub(super) fn tag(&mut self, tag: &Tag, out: &mut [Token]) {
        match tag {
            Tag::Start(content, ..) if content.is::<ParElem>() => {
                if let Some((_, start)) = &mut self.open {
                    // Nested paragraph tags make the outer range ambiguous.
                    *start = None;
                    self.previous = None;
                    self.runs.clear();
                } else {
                    self.open = content
                        .location()
                        .map(|location| (location, Some(out.len())));
                }
            }
            Tag::End(location, ..) if self.open.is_some_and(|(open, _)| open == *location) => {
                if let Some((_, Some(start))) = self.open.take() {
                    self.close(start, out);
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, start: usize, out: &mut [Token]) {
        let previous = self.previous.take();
        let Some((first, last)) = edge_lines(out, start..out.len()) else {
            self.runs.clear();
            return;
        };
        if let Some(upper) = previous
            && upper.tokens.end == first.tokens.start
            && first.top < upper.bottom
            && upper.precedes(first.top, first.bottom)
            && let Some(upper_ink) = self.ink(&upper)
            && let Some(lower_ink) = self.ink(&first)
        {
            trim_overlap(upper, first, upper_ink, lower_ink, out);
        }
        self.runs.retain(|run| run.tokens.end > last.tokens.start);
        // Use the original bounds for the next ordering check. A single-line
        // paragraph can participate in both seams.
        self.previous = Some(last);
    }

    fn ink(&self, line: &Line) -> Option<Ink> {
        let mut token = line.tokens.start;
        let first = self.runs.partition_point(|run| run.tokens.end <= token);
        let mut ink: Option<Ink> = None;
        for run in &self.runs[first..] {
            if run.tokens.start > token {
                return None;
            }
            let end = line.tokens.end.min(run.tokens.end);
            let extent = run.ink(token..end)?;
            ink = Some(ink.map_or(extent, |ink| ink.union(extent)));
            token = end;
            if token == line.tokens.end {
                return ink;
            }
        }
        None
    }
}

struct TextRun<'a> {
    text: &'a TextItem,
    baseline: Abs,
    tokens: Range<usize>,
}

impl TextRun<'_> {
    fn ink(&self, tokens: Range<usize>) -> Option<Ink> {
        let text = self.text;
        if text.stroke.is_some() {
            return None;
        }
        let font = &text.font;
        let face = font.ttf();
        // Infer the glyph ID type from the face API. Typst does not export it.
        fn default_argument<T: Default, U>(_: impl Fn(T) -> U) -> T {
            T::default()
        }
        let mut id = default_argument(|id| face.glyph_bounding_box(id));
        let mut pen = self.baseline;
        let mut token = self.tokens.start;
        let mut ink: Option<Ink> = None;
        for glyph in &text.glyphs {
            let origin = pen;
            pen -= glyph.y_advance.at(text.size);
            let slice = text.text.get(glyph.range())?;
            if !slice.is_empty() && slice.chars().all(char::is_whitespace) {
                continue;
            }
            if token >= tokens.start {
                id.0 = glyph.id;
                if !should_outline(font, id) {
                    return None;
                }
                let bounds = face.glyph_bounding_box(id)?;
                let offset = glyph.y_offset.at(text.size);
                let extent = Ink {
                    top: (origin - (offset + font.to_em(bounds.y_max).at(text.size))).to_pt(),
                    bottom: (origin - (offset + font.to_em(bounds.y_min).at(text.size))).to_pt(),
                };
                if !extent.top.is_finite()
                    || !extent.bottom.is_finite()
                    || extent.top >= extent.bottom
                {
                    return None;
                }
                ink = Some(ink.map_or(extent, |ink| ink.union(extent)));
            }
            token += 1;
            if token == tokens.end {
                return ink;
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
struct Ink {
    top: f64,
    bottom: f64,
}

impl Ink {
    fn union(self, other: Self) -> Self {
        Self {
            top: self.top.min(other.top),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

#[derive(Clone)]
struct Line {
    tokens: Range<usize>,
    top: f64,
    bottom: f64,
}

impl Line {
    fn precedes(&self, top: f64, bottom: f64) -> bool {
        self.top.midpoint(self.bottom) < top && self.bottom < top.midpoint(bottom)
    }
}

fn edge_lines(out: &[Token], tokens: Range<usize>) -> Option<(Line, Line)> {
    let mut first = None;
    let mut last: Option<Line> = None;
    for (index, token) in tokens.clone().zip(&out[tokens]) {
        if token.mark.kind != VisualMarkKind::Glyph || token.atomic_block_y.is_some() {
            return None;
        }
        let rect = &token.mark.rect_pt;
        let (top, bottom) = (rect.y, rect.y + rect.height);
        if let Some(line) = &mut last {
            if (line.top, line.bottom) == (top, bottom) {
                line.tokens.end = index + 1;
                continue;
            }
            if !line.precedes(top, bottom) {
                return None;
            }
            first.get_or_insert_with(|| line.clone());
        }
        last = Some(Line {
            tokens: index..index + 1,
            top,
            bottom,
        });
    }
    let last = last?;
    Some((first.unwrap_or_else(|| last.clone()), last))
}

fn trim_overlap(upper: Line, lower: Line, upper_ink: Ink, lower_ink: Ink, out: &mut [Token]) {
    if upper_ink.bottom > lower_ink.top {
        return;
    }
    let seam = upper_ink.bottom.midpoint(lower_ink.top);
    let upper_top = out[upper.tokens.start].mark.rect_pt.y;
    let upper_height = height_through(upper_top, seam);
    let upper_bottom = upper_top + upper_height;
    let mut lower_height = lower.bottom - seam;
    if seam + lower_height < lower.bottom {
        lower_height = lower_height.next_up();
    }
    if upper_bottom <= upper_top
        || upper_bottom < upper_ink.bottom
        || seam + lower_height <= seam
        || seam + lower_height < lower.bottom
    {
        return;
    }
    for token in &mut out[upper.tokens] {
        token.mark.rect_pt.height = upper_height;
    }
    for token in &mut out[lower.tokens] {
        token.mark.rect_pt.y = seam;
        token.mark.rect_pt.height = lower_height;
    }
}

fn height_through(top: f64, bottom: f64) -> f64 {
    let height = bottom - top;
    // Strict overlap tests reconstruct the bottom from y + height.
    if top + height > bottom {
        height.next_down()
    } else {
        height
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::frame_diff::{RectPt, VisualMark};
    use typst::{
        layout::Em,
        text::{FontVariations, Glyph, Lang},
        visualize::Color,
    };
    use typst_syntax::Span;

    fn glyph(y: f64) -> Token {
        Token {
            key: 0,
            page: 1,
            mark: VisualMark {
                kind: VisualMarkKind::Glyph,
                rect_pt: RectPt {
                    x: 0.,
                    y,
                    width: 3.,
                    height: 10.,
                },
            },
            atomic_block_y: None,
            span: Span::detached(),
            cluster: None,
        }
    }

    fn run() -> TextItem {
        let (font, _) = typst_kit::fonts::embedded()
            .next()
            .expect("an embedded font");
        let size = Abs::pt(5.);
        let font = font.instantiate(Default::default(), size, &FontVariations::default());
        let id = font.ttf().glyph_index('A').expect("capital A").0;
        TextItem {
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
        }
    }

    fn append<'a>(
        paragraphs: &mut Paragraphs<'a>,
        text: &'a TextItem,
        baseline: f64,
        out: &mut [Token],
    ) {
        let index = out.len() - 1;
        paragraphs.open = Some((Location::new(index as u128), Some(index)));
        paragraphs.text(text, Abs::pt(baseline), index..out.len());
        paragraphs.open = None;
        paragraphs.close(index, out);
    }

    #[test]
    fn separated_lines_and_overlap_reaching_a_midpoint_keep_their_bounds() {
        let text = run();
        for lower_top in [11., 10., 5., 4.] {
            let mut out = [glyph(0.), glyph(lower_top)];
            let expected = out.each_ref().map(|token| token.mark.rect_pt);
            let mut paragraphs = Paragraphs::default();
            append(&mut paragraphs, &text, 8., &mut out[..1]);
            append(&mut paragraphs, &text, 8. + lower_top, &mut out);
            assert_eq!(out.map(|token| token.mark.rect_pt), expected);
        }
    }

    #[test]
    fn overlapping_or_missing_ink_leaves_logical_bounds() {
        let text = run();
        let mut missing = text.clone();
        missing.glyphs[0].id = u16::MAX;
        for (lower, baseline) in [(&text, 8.5), (&missing, 15.5)] {
            let mut out = [glyph(0.), glyph(7.5)];
            let expected = out.each_ref().map(|token| token.mark.rect_pt);
            let mut paragraphs = Paragraphs::default();
            append(&mut paragraphs, &text, 8., &mut out[..1]);
            append(&mut paragraphs, lower, baseline, &mut out);
            assert_eq!(out.map(|token| token.mark.rect_pt), expected);
        }
    }

    #[test]
    fn touching_ink_splits_at_the_shared_edge() {
        let mut out = [glyph(0.), glyph(7.5)];
        let (_, upper) = edge_lines(&out, 0..1).expect("upper line");
        let (lower, _) = edge_lines(&out, 1..2).expect("lower line");
        trim_overlap(
            upper,
            lower,
            Ink {
                top: 4.,
                bottom: 8.,
            },
            Ink {
                top: 8.,
                bottom: 12.,
            },
            &mut out,
        );
        let [first, second] = out.map(|token| token.mark.rect_pt);
        assert_eq!(first.y + first.height, 8.);
        assert_eq!(second.y, 8.);
        assert_eq!(second.y + second.height, 17.5);
    }

    #[test]
    fn three_consecutive_paragraphs_keep_both_seams() {
        let text = run();
        let face = text.font.ttf();
        let bounds = face
            .glyph_bounding_box(face.glyph_index('A').expect("capital A"))
            .expect("capital A outline");
        let ink_top = text.font.to_em(bounds.y_max).at(text.size);
        let ink_bottom = text.font.to_em(bounds.y_min).at(text.size);
        let baselines = [8., 15.5, 23.];
        let mut out = [glyph(0.), glyph(7.5), glyph(15.)];
        let mut paragraphs = Paragraphs::default();
        for (index, baseline) in baselines.into_iter().enumerate() {
            append(&mut paragraphs, &text, baseline, &mut out[..=index]);
        }
        let [a, b, c] = baselines.map(Abs::pt);
        let first_seam = (a - ink_bottom).to_pt().midpoint((b - ink_top).to_pt());
        let second_seam = (b - ink_bottom).to_pt().midpoint((c - ink_top).to_pt());
        assert_ne!(first_seam, 8.75);
        let [first, second, third] = out.map(|token| token.mark.rect_pt);
        assert_eq!(first.y, 0.);
        assert_eq!(first.y + first.height, first_seam);
        assert_eq!(second.y, first_seam);
        assert!(second.y + second.height <= second_seam);
        assert!(second.y + second.height >= (b - ink_bottom).to_pt());
        assert_eq!(third.y, second_seam);
        assert!(third.y + third.height >= 25.);
    }
}
