mod links;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use links::HunkIndex;
use typst_layout::PagedDocument;

use super::{
    BandHunkLink, BandSlice, DiffPagePlan, FrameDiffPlan, PageBand, RectPt, RetainedGlyphs, Row,
    SideBySidePair, SourceHunkRef, SpanResolver, Token, VisualMark, VisualMarkKind,
};

const GLYPH_MIN_GAP_PT: f64 = 18.0;
const GLYPH_HEIGHT_GAP: f64 = 1.8;
const SHAPE_GAP_PT: f64 = 4.0;
const BAND_PAD_PT: f64 = 4.0;
const BAND_GAP_PT: f64 = 10.0;

pub(super) fn assemble(
    rows: Vec<Row>,
    before: &PagedDocument,
    after: &PagedDocument,
    source_hunks: &[SourceHunkRef],
    before_span: SpanResolver<'_>,
    after_span: SpanResolver<'_>,
    mut retained: RetainedGlyphs,
) -> FrameDiffPlan {
    for glyphs in retained.before.iter_mut().chain(&mut retained.after) {
        glyphs.sort_unstable_by(|a, b| center_x(*a).total_cmp(&center_x(*b)));
    }
    let hunks = HunkIndex::new(source_hunks);
    let mut side_by_side = Vec::with_capacity(rows.len());
    let mut before_rows = vec![0; before.pages().len()];
    for (index, row) in rows.iter().enumerate() {
        if let Some(page) = row.before {
            before_rows[page] = index;
        }
        side_by_side.push(SideBySidePair {
            before_page_1based: row.before.map(number),
            after_page_1based: row.after.map(number),
            before_marks: Vec::new(),
            after_marks: Vec::new(),
        });
    }
    let mut pages = Vec::with_capacity(rows.len());
    let (mut change_count, mut added_marks, mut deleted_marks) = (0, 0, 0);

    for (row_index, row) in rows.into_iter().enumerate() {
        let old_page = row.before.map(|page| page_size(before, page));
        let new_page = row.after.map(|page| page_size(after, page));
        let (Some(dimensions), after_page) = (
            new_page.or(old_page),
            side_by_side[row_index].after_page_1based,
        ) else {
            continue;
        };

        let mut visible = Vec::new();
        let mut removed = Vec::new();
        for edit in row.edits {
            let mut old = groups(edit.before, before).into_iter();
            let mut new = groups(edit.after, after).into_iter();
            let seam = if edit.seam.is_finite() {
                edit.seam.clamp(0.0, dimensions.height)
            } else {
                0.0
            };
            loop {
                let (old, new) = (old.next(), new.next());
                if old.is_none() && new.is_none() {
                    break;
                }
                let change = Change {
                    before: old,
                    after: new,
                    seam,
                };
                if change.after.is_some() {
                    visible.push(change);
                } else {
                    removed.push(change);
                }
            }
        }
        let full_page = |page| Group {
            page,
            range: 0.0..dimensions.height,
            tokens: Vec::new(),
        };
        if let Some(page) = after_page.filter(|_| row.added_blank) {
            visible.push(Change {
                before: None,
                after: Some(full_page(page)),
                seam: 0.0,
            });
        } else if after_page.is_none()
            && removed.is_empty()
            && let Some(page) = side_by_side[row_index].before_page_1based
        {
            removed.push(Change {
                before: Some(full_page(page)),
                after: None,
                seam: 0.0,
            });
        }
        let changes = coalesce(visible, removed, after_page.is_some());
        let mut page_links = hunks.page(before_span, after_span);
        let mut bands = Vec::new();
        let mut cursor = 0.0;
        for change in changes {
            let start = change.start();
            if let Some(page) = after_page {
                push_untouched(&mut bands, page, cursor, start);
                cursor = change
                    .after
                    .as_ref()
                    .map_or(cursor.max(start), |group| group.range.end);
            }
            let links = page_links.for_change(&change);
            let old = change
                .before
                .map(|group| group.into_slice(&retained.before));
            let new = change.after.map(|group| group.into_slice(&retained.after));
            if let Some(slice) = &old {
                deleted_marks += slice.marks.len();
                let index = before_rows[slice.page_1based as usize - 1];
                side_by_side[index]
                    .before_marks
                    .extend(slice.marks.iter().cloned());
            }
            if let Some(slice) = &new {
                added_marks += slice.marks.len();
                side_by_side[row_index]
                    .after_marks
                    .extend(slice.marks.iter().cloned());
            }
            change_count += 1;
            bands.push(PageBand::Change {
                band_id: change_count as u64,
                before: old,
                after: new,
                hunks: links,
            });
        }
        if let Some(page) = after_page {
            if bands.is_empty() {
                bands.push(PageBand::Untouched {
                    after_page_1based: page,
                    y0_pt: 0.0,
                    y1_pt: dimensions.height,
                });
            } else {
                push_untouched(&mut bands, page, cursor, dimensions.height);
            }
        }
        pages.push(DiffPagePlan {
            after_page_1based: after_page,
            width_pt: dimensions.width,
            bands,
        });
    }

    FrameDiffPlan {
        pages,
        side_by_side,
        change_count,
        added_marks,
        deleted_marks,
    }
}

fn number(page: usize) -> u32 {
    (page + 1) as u32
}

struct PageSize {
    width: f64,
    height: f64,
}

fn page_size(document: &PagedDocument, page: usize) -> PageSize {
    let frame = &document.pages()[page].frame;
    let dimension = |value: f64| {
        if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        }
    };
    PageSize {
        width: dimension(frame.width().to_pt()),
        height: dimension(frame.height().to_pt()),
    }
}

fn push_untouched(bands: &mut Vec<PageBand>, page: u32, start: f64, end: f64) {
    if start < end {
        bands.push(PageBand::Untouched {
            after_page_1based: page,
            y0_pt: start,
            y1_pt: end,
        });
    }
}

struct Group {
    page: u32,
    range: Range<f64>,
    tokens: Vec<Token>,
}

impl Group {
    fn extend(&mut self, other: Self) {
        self.range.start = self.range.start.min(other.range.start);
        self.range.end = self.range.end.max(other.range.end);
        self.tokens.extend(other.tokens);
    }

    fn into_slice(self, retained: &[Vec<RectPt>]) -> BandSlice {
        BandSlice {
            page_1based: self.page,
            y0_pt: self.range.start,
            y1_pt: self.range.end,
            marks: merge_marks(&self.tokens, &retained[self.page as usize - 1]),
        }
    }
}

fn groups(mut tokens: Vec<Token>, document: &PagedDocument) -> Vec<Group> {
    let Some(first) = tokens.first() else {
        return Vec::new();
    };
    let page = page_size(document, first.page);
    if page.width == 0.0 || page.height == 0.0 {
        return Vec::new();
    }
    let page_number = number(first.page);
    // An edit side is split by physical page before reaching the planner.
    // Geometry has already discarded empty marks and clipped to page bounds.
    tokens.sort_by(|a, b| a.mark.rect_pt.y.total_cmp(&b.mark.rect_pt.y));
    let mut result: Vec<Group> = Vec::new();
    for token in tokens {
        let rect = token.mark.rect_pt;
        let start = (rect.y - BAND_PAD_PT).max(0.0);
        let end = (bottom(rect) + BAND_PAD_PT).min(page.height);
        if let Some(last) = result
            .last_mut()
            .filter(|last| last.page == page_number && start <= last.range.end + BAND_GAP_PT)
        {
            last.range.end = last.range.end.max(end);
            last.tokens.push(token);
        } else {
            result.push(Group {
                page: page_number,
                range: start..end,
                tokens: vec![token],
            });
        }
    }
    result
}

struct Change {
    before: Option<Group>,
    after: Option<Group>,
    seam: f64,
}

impl Change {
    fn start(&self) -> f64 {
        self.after
            .as_ref()
            .map_or(self.seam, |group| group.range.start)
    }

    fn merge_before(&mut self, incoming: Option<Group>) {
        if let Some(incoming) = incoming {
            if let Some(group) = &mut self.before {
                group.extend(incoming);
            } else {
                self.before = Some(incoming);
            }
        }
    }

    fn compatible_before(&self, other: &Self) -> bool {
        self.before
            .as_ref()
            .zip(other.before.as_ref())
            .is_none_or(|(a, b)| a.page == b.page)
    }
}

fn coalesce(mut visible: Vec<Change>, mut removed: Vec<Change>, has_after: bool) -> Vec<Change> {
    visible.sort_by(|a, b| a.start().total_cmp(&b.start()));
    let mut result: Vec<Change> = Vec::new();
    for mut change in visible {
        let Some(next) = change.after.take() else {
            continue;
        };
        if let Some(last) = result
            .last_mut()
            .filter(|last| last.compatible_before(&change))
            && let Some(group) = &mut last.after
            && next.range.start <= group.range.end + BAND_GAP_PT
        {
            group.extend(next);
            last.merge_before(change.before);
        } else {
            change.after = Some(next);
            result.push(change);
        }
    }
    // A deletion inside a replacement shares its crop where the original pages agree.
    // Different original pages require independent slices, so use the closest crop edge.
    let visible_count = result.len();
    removed.sort_by(|a, b| {
        a.seam
            .total_cmp(&b.seam)
            .then_with(|| match (&a.before, &b.before) {
                (Some(a), Some(b)) => a
                    .page
                    .cmp(&b.page)
                    .then_with(|| a.range.start.total_cmp(&b.range.start)),
                _ => Ordering::Equal,
            })
    });
    let mut deletions: Vec<Change> = Vec::new();
    for mut deletion in removed {
        let index =
            result[..visible_count].partition_point(|change| change.start() <= deletion.seam);
        if let Some(change) = index.checked_sub(1).and_then(|index| result.get_mut(index))
            && let Some(crop) = change.after.as_ref().map(|group| group.range.clone())
            && crop.start < deletion.seam
            && deletion.seam < crop.end
        {
            if change.compatible_before(&deletion) {
                change.merge_before(deletion.before);
                continue;
            }
            deletion.seam = if deletion.seam - crop.start <= crop.end - deletion.seam {
                crop.start
            } else {
                crop.end
            };
        }
        deletions.push(deletion);
    }
    deletions.sort_by(|a, b| a.seam.total_cmp(&b.seam));
    let mut compact: Vec<Change> = Vec::new();
    for deletion in deletions {
        if let Some(last) = compact.last_mut().filter(|last| {
            (!has_after || last.seam == deletion.seam)
                && last
                    .before
                    .as_ref()
                    .zip(deletion.before.as_ref())
                    .is_some_and(|(a, b)| {
                        a.page == b.page
                            && b.range.start <= a.range.end + BAND_GAP_PT
                            && a.range.start <= b.range.end + BAND_GAP_PT
                    })
        }) {
            last.merge_before(deletion.before);
        } else {
            compact.push(deletion);
        }
    }
    result.extend(compact);
    result.sort_by(|a, b| {
        a.start()
            .total_cmp(&b.start())
            .then_with(|| a.after.is_some().cmp(&b.after.is_some()))
    });
    result
}

fn right(rect: RectPt) -> f64 {
    rect.x + rect.width
}

fn bottom(rect: RectPt) -> f64 {
    rect.y + rect.height
}

fn union(a: RectPt, b: RectPt) -> RectPt {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    RectPt {
        x,
        y,
        width: right(a).max(right(b)) - x,
        height: bottom(a).max(bottom(b)) - y,
    }
}

fn center_x(rect: RectPt) -> f64 {
    rect.x + rect.width / 2.0
}

fn same_glyph_line(a: RectPt, b: RectPt) -> bool {
    bottom(a).min(bottom(b)) - a.y.max(b.y) >= a.height.min(b.height) / 2.0
}

fn retained_in_gap(retained: &[RectPt], left: RectPt, right_glyph: RectPt) -> bool {
    let start = right(left);
    let end = right_glyph.x;
    if start >= end {
        return false;
    }
    // The retained glyphs are sorted by horizontal center on this physical page.
    let first = retained.partition_point(|&glyph| center_x(glyph) <= start);
    retained[first..]
        .iter()
        .take_while(|&&glyph| center_x(glyph) < end)
        .any(|&glyph| same_glyph_line(glyph, left) && same_glyph_line(glyph, right_glyph))
}

fn merge_marks(tokens: &[Token], retained: &[RectPt]) -> Vec<VisualMark> {
    let (mut glyphs, mut shapes, mut result) = (Vec::new(), Vec::new(), Vec::new());
    for token in tokens {
        match token.mark.kind {
            VisualMarkKind::Glyph => glyphs.push(token.mark.rect_pt),
            VisualMarkKind::Shape => shapes.push(token.mark.rect_pt),
            VisualMarkKind::Image => result.push(token.mark.clone()),
        }
    }
    result.extend(
        merge_glyphs(glyphs, retained)
            .into_iter()
            .map(|rect_pt| VisualMark {
                kind: VisualMarkKind::Glyph,
                rect_pt,
            }),
    );
    result.extend(merge_shapes(shapes).into_iter().map(|rect_pt| VisualMark {
        kind: VisualMarkKind::Shape,
        rect_pt,
    }));
    result.sort_by(|a, b| {
        a.rect_pt
            .y
            .total_cmp(&b.rect_pt.y)
            .then_with(|| a.rect_pt.x.total_cmp(&b.rect_pt.x))
    });
    result
}

// A new glyph is no taller than any member of a line. Its center must
// therefore lie inside every member to overlap each by half its own height.
fn merge_glyphs(mut glyphs: Vec<RectPt>, retained: &[RectPt]) -> Vec<RectPt> {
    glyphs.sort_by(|a, b| {
        b.height
            .total_cmp(&a.height)
            .then_with(|| a.y.total_cmp(&b.y))
    });
    let mut lines: Vec<(Range<f64>, Vec<RectPt>)> = Vec::new();
    let mut active = VerticalIndex::default();
    for glyph in glyphs {
        let center = glyph.y + glyph.height / 2.0;
        let candidate = active
            .candidates(center, center)
            .filter(|&i| lines[i].0.end >= center)
            .min_by(|&a, &b| {
                let midpoint =
                    |i: usize| lines[i].0.start + (lines[i].0.end - lines[i].0.start) / 2.0;
                (midpoint(a) - center)
                    .abs()
                    .total_cmp(&(midpoint(b) - center).abs())
            });
        if let Some(index) = candidate {
            let (common, members) = &mut lines[index];
            active.remove(common, index);
            common.start = common.start.max(glyph.y);
            common.end = common.end.min(bottom(glyph));
            members.push(glyph);
            active.insert(common, index);
        } else {
            let common = glyph.y..bottom(glyph);
            active.insert(&common, lines.len());
            lines.push((common, vec![glyph]));
        }
    }
    let mut result = Vec::new();
    for (_, mut line) in lines {
        line.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut line = line.into_iter();
        let Some(mut mark) = line.next() else {
            continue;
        };
        let mut edge = mark;
        let mut reach = right(mark) + GLYPH_MIN_GAP_PT.max(GLYPH_HEIGHT_GAP * mark.height);
        for glyph in line {
            let glyph_gap = GLYPH_MIN_GAP_PT.max(GLYPH_HEIGHT_GAP * glyph.height);
            if glyph.x <= (right(mark) + glyph_gap).max(reach)
                && !retained_in_gap(retained, edge, glyph)
            {
                mark = union(mark, glyph);
                if right(glyph) > right(edge) {
                    edge = glyph;
                }
                reach = reach.max(right(glyph) + glyph_gap);
            } else {
                result.push(mark);
                reach = right(glyph) + glyph_gap;
                mark = glyph;
                edge = glyph;
            }
        }
        result.push(mark);
    }
    result
}

fn merge_shapes(mut shapes: Vec<RectPt>) -> Vec<RectPt> {
    shapes.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut result: Vec<Option<RectPt>> = Vec::new();
    let mut active = VerticalIndex::default();
    let mut ends: BTreeSet<(Coord, usize)> = BTreeSet::new();
    let mut neighbors = Vec::new();
    for shape in shapes {
        while ends
            .first()
            .is_some_and(|&(Coord(end), _)| end + SHAPE_GAP_PT < shape.x)
        {
            let Some((_, index)) = ends.pop_first() else {
                break;
            };
            if let Some(rect) = result[index] {
                active.remove(&(rect.y..bottom(rect)), index);
            }
        }
        neighbors.extend(
            active
                .candidates(shape.y - SHAPE_GAP_PT, bottom(shape) + SHAPE_GAP_PT)
                .filter(|&index| {
                    result[index].is_some_and(|rect| {
                        let dx = (shape.x - right(rect)).max(0.0);
                        let dy = (shape.y - bottom(rect))
                            .max(rect.y - bottom(shape))
                            .max(0.0);
                        dx.hypot(dy) <= SHAPE_GAP_PT
                    })
                }),
        );
        let mut merged = shape;
        let index = neighbors.first().copied().unwrap_or(result.len());
        for neighbor in neighbors.drain(..) {
            if let Some(rect) = result[neighbor].take() {
                merged = union(merged, rect);
                active.remove(&(rect.y..bottom(rect)), neighbor);
                ends.remove(&(Coord(right(rect)), neighbor));
            }
        }
        active.insert(&(merged.y..bottom(merged)), index);
        ends.insert((Coord(right(merged)), index));
        if index == result.len() {
            result.push(Some(merged));
        } else {
            result[index] = Some(merged);
        }
    }
    result.into_iter().flatten().collect()
}

#[derive(Clone, Copy)]
struct Coord(f64);

impl Ord for Coord {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for Coord {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Coord {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Coord {}

#[derive(Default)]
struct VerticalIndex(BTreeMap<u64, BTreeSet<(Coord, usize)>>);

impl VerticalIndex {
    // Bucket by the IEEE 754 exponent so a search only visits intervals
    // whose starts can reach its lower bound, even alongside tall images.
    fn bucket(range: &Range<f64>) -> u64 {
        (range.end - range.start).to_bits() >> 52
    }

    fn insert(&mut self, range: &Range<f64>, index: usize) {
        self.0
            .entry(Self::bucket(range))
            .or_default()
            .insert((Coord(range.start), index));
    }

    fn remove(&mut self, range: &Range<f64>, index: usize) {
        let bucket = Self::bucket(range);
        if let Some(starts) = self.0.get_mut(&bucket) {
            starts.remove(&(Coord(range.start), index));
            if starts.is_empty() {
                self.0.remove(&bucket);
            }
        }
    }

    fn candidates(&self, start: f64, end: f64) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().flat_map(move |(&bucket, starts)| {
            let max_height = f64::from_bits((bucket + 1) << 52);
            starts
                .range((Coord(start - max_height), 0)..=(Coord(end), usize::MAX))
                .map(|&(_, i)| i)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::frame_diff::Edit;
    use typst::{
        foundations::{Content, Smart},
        layout::{Abs, Frame, Size},
    };
    use typst_layout::Page;
    use typst_syntax::Span;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> RectPt {
        RectPt {
            x,
            y,
            width,
            height,
        }
    }

    fn token(page: usize, kind: VisualMarkKind, rect_pt: RectPt) -> Token {
        Token {
            key: 0,
            page,
            mark: VisualMark { rect_pt, kind },
            span: Span::detached(),
            cluster: None,
        }
    }

    fn document(count: usize) -> PagedDocument {
        let pages = (0..count)
            .map(|number| Page {
                frame: Frame::hard(Size::new(Abs::pt(100.0), Abs::pt(100.0))),
                fill: Smart::Auto,
                bleed: Default::default(),
                numbering: None,
                supplement: Content::empty(),
                number: number as u64 + 1,
            })
            .collect();
        PagedDocument::new(pages, Default::default())
    }

    #[test]
    fn glyph_thresholds_and_line_branches() {
        let left = rect(0.0, 0.0, 4.0, 10.0);
        let at_threshold = rect(22.0, 5.0, 4.0, 10.0);
        let beyond = rect(44.001, 5.0, 4.0, 10.0);
        let other_line = rect(22.0, 5.001, 4.0, 10.0);
        assert_eq!(
            merge_glyphs(vec![left, at_threshold], &[]),
            vec![union(left, at_threshold)]
        );
        assert_eq!(merge_glyphs(vec![left, other_line], &[]).len(), 2);
        assert_eq!(merge_glyphs(vec![left, at_threshold, beyond], &[]).len(), 2);
        let branch = rect(44.0, 10.0, 4.0, 10.0);
        assert_eq!(merge_glyphs(vec![left, at_threshold, branch], &[]).len(), 2);
        let tall = rect(0.0, 0.0, 4.0, 20.0);
        assert_eq!(
            merge_glyphs(vec![tall, rect(40.0, 0.0, 5.0, 12.0)], &[]).len(),
            1
        );
    }

    #[test]
    fn shapes_use_exact_gap_and_images_keep_individual_bounds() {
        let left = rect(0.0, 0.0, 4.0, 10.0);
        let right = rect(8.0, 0.0, 4.0, 10.0);
        let beyond = rect(16.001, 0.0, 4.0, 10.0);
        let tokens = [
            token(0, VisualMarkKind::Shape, left),
            token(0, VisualMarkKind::Shape, right),
            token(0, VisualMarkKind::Shape, beyond),
            token(0, VisualMarkKind::Image, left),
            token(0, VisualMarkKind::Image, right),
        ];
        let marks = merge_marks(&tokens, &[]);
        assert_eq!(
            marks
                .iter()
                .filter(|mark| mark.kind == VisualMarkKind::Shape)
                .map(|mark| mark.rect_pt)
                .collect::<Vec<_>>(),
            [union(left, right), beyond]
        );
        assert_eq!(
            marks
                .iter()
                .filter(|mark| mark.kind == VisualMarkKind::Image)
                .map(|mark| mark.rect_pt)
                .collect::<Vec<_>>(),
            [left, right]
        );
    }

    #[test]
    fn distant_groups_preserve_coverage_and_foreign_seam() {
        let before = document(3);
        let after = document(2);
        let rows = vec![
            Row {
                before: Some(0),
                after: Some(0),
                ..Row::default()
            },
            Row {
                before: Some(1),
                after: Some(1),
                edits: vec![
                    Edit {
                        before: vec![],
                        after: [0.0, 22.0, 44.001, 96.0]
                            .map(|y| token(1, VisualMarkKind::Image, rect(0.0, y, 4.0, 4.0)))
                            .to_vec(),
                        seam: 0.0,
                    },
                    Edit {
                        before: vec![token(0, VisualMarkKind::Image, rect(0.0, 40.0, 4.0, 4.0))],
                        after: Vec::new(),
                        seam: 70.0,
                    },
                ],
                ..Row::default()
            },
            Row {
                before: Some(2),
                ..Row::default()
            },
        ];
        let retained = RetainedGlyphs {
            before: vec![Vec::new(); before.pages().len()],
            after: vec![Vec::new(); after.pages().len()],
        };
        let plan = assemble(rows, &before, &after, &[], &|_| None, &|_| None, retained);
        assert_eq!(
            (plan.change_count, plan.deleted_marks, plan.added_marks),
            (5, 1, 4)
        );
        assert_eq!(plan.side_by_side[0].before_marks.len(), 1);
        assert!(plan.side_by_side[1].before_marks.is_empty());
        let mut coverage = Vec::new();
        for band in &plan.pages[1].bands {
            match band {
                PageBand::Untouched { y0_pt, y1_pt, .. } => coverage.push(*y0_pt..*y1_pt),
                PageBand::Change {
                    after: Some(slice), ..
                } => coverage.push(slice.y0_pt..slice.y1_pt),
                PageBand::Change {
                    before: Some(slice),
                    after: None,
                    ..
                } => {
                    assert_eq!(slice.page_1based, 1);
                    assert_eq!(coverage.last().map(|r| r.end), Some(70.0));
                }
                PageBand::Change { .. } => panic!("empty change"),
            }
        }
        assert_eq!(coverage[0], 0.0..30.0);
        assert_eq!(coverage.last(), Some(&(92.0..100.0)));
        assert!(coverage.windows(2).all(|pair| pair[0].end == pair[1].start));
        assert!(
            matches!(&plan.pages[2].bands[..], [PageBand::Change { before: Some(slice), after: None, .. }]
            if slice.page_1based == 3 && slice.y0_pt == 0.0 && slice.y1_pt == 100.0 && slice.marks.is_empty())
        );
    }
}
