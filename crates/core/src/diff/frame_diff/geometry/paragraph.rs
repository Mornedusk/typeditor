use super::{Token, VisualMarkKind};
use std::ops::Range;
use typst::{
    introspection::{Location, Tag},
    model::ParElem,
};

#[derive(Default)]
pub(super) struct Paragraphs {
    open: Option<(Location, Option<usize>)>,
    previous: Option<(Range<usize>, Option<Line>)>,
}

impl Paragraphs {
    pub(super) fn tag(&mut self, tag: &Tag, out: &mut [Token]) {
        match tag {
            Tag::Start(content, ..) if content.is::<ParElem>() => {
                if let Some((_, start)) = &mut self.open {
                    // Nested paragraph tags make the outer range ambiguous.
                    *start = None;
                    self.previous = None;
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
        let current = start..out.len();
        if current.is_empty() {
            return;
        }
        let mut trailing = None;
        if let Some((tokens, cached)) = previous
            && tokens.end == current.start
        {
            let Some((first, last)) = edge_lines(out, current.clone()) else {
                return;
            };
            if let Some(upper) = cached.or_else(|| edge_lines(out, tokens).map(|(_, last)| last)) {
                trim_overlap(upper, first, out);
            }
            // A single line can participate in both seams. Preserve its original
            // metrics while keeping any top trim already applied to its tokens.
            trailing = Some(last);
        }
        self.previous = Some((current, trailing));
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

fn trim_overlap(upper: Line, lower: Line, out: &mut [Token]) {
    if lower.top >= upper.bottom || !upper.precedes(lower.top, lower.bottom) {
        return;
    }
    let seam = lower.top.midpoint(upper.bottom);
    let upper_top = out[upper.tokens.start].mark.rect_pt.y;
    let upper_height = height_through(upper_top, seam);
    let lower_height = height_through(seam, lower.bottom);
    if upper_top + upper_height <= upper_top || seam + lower_height <= seam {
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

    #[test]
    fn separated_lines_and_overlap_reaching_a_midpoint_keep_their_bounds() {
        for lower_top in [11., 10., 5., 4.] {
            let mut out = [glyph(0.), glyph(lower_top)];
            let expected = out.each_ref().map(|token| token.mark.rect_pt);
            let mut paragraphs = Paragraphs::default();
            paragraphs.close(0, &mut out[..1]);
            paragraphs.close(1, &mut out);
            assert_eq!(out.map(|token| token.mark.rect_pt), expected);
        }
    }

    #[test]
    fn three_consecutive_paragraphs_keep_both_seams() {
        let mut out = [glyph(0.), glyph(5.25), glyph(10.5)];
        let mut paragraphs = Paragraphs::default();
        for index in 0..out.len() {
            paragraphs.close(index, &mut out[..=index]);
        }
        let [first, second, third] = out.map(|token| token.mark.rect_pt);
        assert_eq!(first.y + first.height, 7.625);
        assert_eq!(second.y, 7.625);
        assert_eq!(second.y + second.height, 12.875);
        assert_eq!(third.y, 12.875);
    }
}
