//! Visual comparison of two compiled Typst documents.

mod alignment;
mod geometry;
mod plan;

#[cfg(all(test, feature = "vfs", feature = "compiler"))]
mod tests;

use std::{
    ops::Range,
    path::PathBuf,
    ptr,
    time::{Duration, Instant},
    vec::IntoIter,
};

use geometry::GeometryCache;
use similar::DiffTag;
use typst::layout::Frame;
use typst_layout::{Page, PagedDocument};
use typst_syntax::Span;

/// An existing source-review hunk with half-open UTF-8 byte ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHunkRef {
    pub path: PathBuf,
    pub hunk_id: u64,
    pub baseline_utf8: Range<usize>,
    pub current_utf8: Range<usize>,
}

/// A page-local rectangle in Typst points, with its origin at the top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectPt {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The paint item represented by a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualMarkKind {
    Glyph,
    Image,
    Shape,
}

/// The page-local bounds of an added or deleted paint item.
#[derive(Debug, Clone, PartialEq)]
pub struct VisualMark {
    pub rect_pt: RectPt,
    pub kind: VisualMarkKind,
}

/// A review command target. The byte offset locates the hunk in current source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BandHunkLink {
    pub path: PathBuf,
    pub hunk_id: u64,
    pub line_hint_utf8: usize,
}

/// A vertical interval in points within a one-based physical page.
#[derive(Debug, Clone, PartialEq)]
pub struct BandSlice {
    pub page_1based: u32,
    pub y0_pt: f64,
    pub y1_pt: f64,
    pub marks: Vec<VisualMark>,
}

/// A current-page segment or a group of neighboring visual edits.
#[derive(Debug, Clone, PartialEq)]
pub enum PageBand {
    Untouched {
        after_page_1based: u32,
        y0_pt: f64,
        y1_pt: f64,
    },
    Change {
        band_id: u64,
        before: Option<BandSlice>,
        after: Option<BandSlice>,
        hunks: Vec<BandHunkLink>,
    },
}

/// One row of the stacked comparison, including rows for removed pages.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffPagePlan {
    pub after_page_1based: Option<u32>,
    pub width_pt: f64,
    pub bands: Vec<PageBand>,
}

/// Physical page pairing and page-local marks for a side-by-side comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct SideBySidePair {
    pub before_page_1based: Option<u32>,
    pub after_page_1based: Option<u32>,
    pub before_marks: Vec<VisualMark>,
    pub after_marks: Vec<VisualMark>,
}

/// The complete comparison in physical page order.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameDiffPlan {
    pub pages: Vec<DiffPagePlan>,
    pub side_by_side: Vec<SideBySidePair>,
    /// Number of visual change bands, including whole-page changes.
    pub change_count: usize,
    /// Number of added visual marks.
    pub added_marks: usize,
    /// Number of deleted visual marks.
    pub deleted_marks: usize,
}

/// Resolves the full span into a path and UTF-8 byte range for one document
/// version. Glyph cluster offsets are relative to that range.
pub type SpanResolver<'a> = &'a dyn Fn(Span) -> Option<(PathBuf, Range<usize>)>;

#[derive(Clone, Debug)]
struct Token {
    key: u128,
    page: usize,
    mark: VisualMark,
    // Page-local, transformed and clipped bounds of the enclosing block.
    atomic_block_y: Option<(f64, f64)>,
    span: Span,
    cluster: Option<Range<usize>>,
}

#[derive(Default)]
struct Row {
    before: Option<usize>,
    after: Option<usize>,
    added_blank: bool,
    edits: Vec<Edit>,
}

struct Edit {
    before: Vec<Token>,
    after: Vec<Token>,
    seam: f64,
}

#[derive(Clone, Default)]
struct PageGeometry {
    retained_glyphs: Vec<RectPt>,
    vertical_components: Vec<Range<f64>>,
}

struct DiffGeometry {
    before: Vec<PageGeometry>,
    after: Vec<PageGeometry>,
}

/// Compare page frames and attach source review links to the resulting bands.
pub fn frame_diff(
    before: &PagedDocument,
    after: &PagedDocument,
    source_hunks: &[SourceHunkRef],
    before_span: SpanResolver<'_>,
    after_span: SpanResolver<'_>,
) -> FrameDiffPlan {
    let before_pages = before.pages();
    let after_pages = after.pages();
    let mut geometry = GeometryCache::default();
    let old_hashes = page_fingerprints(before_pages);
    let new_hashes = page_fingerprints(after_pages);
    // Share the existing exact line patch search budget across all alignments.
    let deadline = Instant::now() + Duration::from_millis(250);
    let ops = alignment::align_fingerprints(&old_hashes, &new_hashes, deadline);
    drop((old_hashes, new_hashes));
    let mut rows = Vec::with_capacity(before_pages.len().max(after_pages.len()));
    let mut page_geometry = DiffGeometry {
        before: vec![PageGeometry::default(); before_pages.len()],
        after: vec![PageGeometry::default(); after_pages.len()],
    };
    for op in ops {
        let (old, new) = (op.old_range(), op.new_range());
        let start = rows.len();
        for i in 0..old.len().max(new.len()) {
            rows.push(Row {
                before: (i < old.len()).then_some(old.start + i),
                after: (i < new.len()).then_some(new.start + i),
                ..Row::default()
            });
        }
        if op.tag() != DiffTag::Equal {
            align_window(
                &mut geometry,
                before_pages,
                after_pages,
                (old, new),
                deadline,
                &mut rows[start..],
                &mut page_geometry,
            );
        }
    }
    plan::assemble(
        rows,
        before,
        after,
        source_hunks,
        before_span,
        after_span,
        page_geometry,
    )
}

fn shares_frame(previous: &Frame, current: &Frame) -> bool {
    let items = current.items().as_slice();
    // Empty slices need not have distinct addresses. For nonempty slices, the
    // borrowed frames keep both allocations alive throughout the comparison.
    !items.is_empty()
        && ptr::eq(previous.items().as_slice(), items)
        && previous.size() == current.size()
        && previous.kind() == current.kind()
}

fn page_fingerprints(pages: &[Page]) -> Vec<u128> {
    let mut previous = None;
    pages
        .iter()
        .map(|page| {
            let frame = &page.frame;
            let hash = match previous {
                Some((last, hash)) if shares_frame(last, frame) => hash,
                _ => geometry::fingerprint(frame),
            };
            previous = Some((frame, hash));
            hash
        })
        .collect()
}

fn extract_window(
    geometry: &mut GeometryCache,
    pages: &[Page],
    range: Range<usize>,
) -> (Vec<Token>, Vec<usize>) {
    let mut tokens: Vec<Token> = Vec::new();
    let mut ends = Vec::with_capacity(range.len());
    let mut previous = None;
    for physical_page in range {
        let frame = &pages[physical_page].frame;
        let start = tokens.len();
        match previous {
            Some((last, last_start)) if shares_frame(last, frame) => {
                tokens.extend_from_within(last_start..start);
                for token in &mut tokens[start..] {
                    token.page = physical_page;
                }
            }
            _ => geometry.extract(frame, physical_page, &mut tokens),
        }
        previous = Some((frame, start));
        ends.push(tokens.len());
    }
    (tokens, ends)
}

fn align_window(
    geometry: &mut GeometryCache,
    before_pages: &[Page],
    after_pages: &[Page],
    (old, new): (Range<usize>, Range<usize>),
    deadline: Instant,
    rows: &mut [Row],
    page_geometry: &mut DiffGeometry,
) {
    let (before, before_page_ends) = extract_window(geometry, before_pages, old.clone());
    let (after, after_page_ends) = extract_window(geometry, after_pages, new.clone());
    let mut start = 0;
    for (row, &end) in rows.iter_mut().zip(&after_page_ends) {
        row.added_blank = row.before.is_none() && start == end;
        start = end;
    }

    let ops = alignment::align_tokens(
        &before,
        &after,
        &before_page_ends,
        &after_page_ends,
        deadline,
    );
    // Reflow can match whole pages inside this window. Build components only
    // where there were changes, and retain glyphs only for mark separation.
    let edits = || ops.iter().filter(|op| op.tag() != DiffTag::Equal);
    let before_counts = index_changed_pages(
        &before,
        &before_page_ends,
        old.start,
        edits().map(|op| op.old_range()),
        &mut page_geometry.before[old.clone()],
    );
    let after_counts = index_changed_pages(
        &after,
        &after_page_ends,
        new.start,
        edits().map(|op| op.new_range()),
        &mut page_geometry.after[new.clone()],
    );
    let mut before = before.into_iter();
    let mut after = after.into_iter();
    let mut preceding = None;
    for op in ops {
        let mut old_left = op.old_range().len();
        let mut new_left = op.new_range().len();
        if op.tag() == DiffTag::Equal {
            for token in before.by_ref().take(old_left) {
                if before_counts[token.page - old.start].is_some_and(|count| count >= 2)
                    && token.mark.kind == VisualMarkKind::Glyph
                {
                    page_geometry.before[token.page]
                        .retained_glyphs
                        .push(token.mark.rect_pt);
                }
            }
            for token in after.by_ref().take(new_left) {
                if after_counts[token.page - new.start].is_some_and(|count| count >= 2)
                    && token.mark.kind == VisualMarkKind::Glyph
                {
                    page_geometry.after[token.page]
                        .retained_glyphs
                        .push(token.mark.rect_pt);
                }
                preceding = Some((token.page, token.mark.rect_pt));
            }
            continue;
        }
        let following = after
            .as_slice()
            .get(new_left)
            .map(|token| (token.page, token.mark.rect_pt));
        let deletion_page = match (op.tag(), preceding, following) {
            (DiffTag::Delete, Some((previous, _)), Some((next, _))) if previous == next => {
                Some(next - new.start)
            }
            (DiffTag::Delete, Some((page, _)), None) | (DiffTag::Delete, None, Some((page, _))) => {
                Some(page - new.start)
            }
            _ => None,
        };
        loop {
            let old_row = (old_left != 0).then(|| before.as_slice()[0].page - old.start);
            let new_row = (new_left != 0).then(|| after.as_slice()[0].page - new.start);
            let Some(index) = old_row.into_iter().chain(new_row).min() else {
                break;
            };
            let before_marks = take_page(&mut before, &mut old_left, old.start + index);
            let after_marks = take_page(&mut after, &mut new_left, new.start + index);
            // An unambiguous equal neighbor can move a deletion to its
            // current page. Keep surplus baseline pages as separate rows.
            let landing = if rows[index].after.is_some() {
                deletion_page.unwrap_or(index)
            } else {
                index
            };
            let row = &mut rows[landing];
            let seam = row.after.map_or(0.0, |page| {
                let height = after_pages[page].frame.height().to_pt();
                deletion_seam(page, height, preceding, following)
            });
            row.edits.push(Edit {
                before: before_marks,
                after: after_marks,
                seam,
            });
        }
    }
}

fn index_changed_pages(
    tokens: &[Token],
    page_ends: &[usize],
    first_page: usize,
    edits: impl Iterator<Item = Range<usize>>,
    pages: &mut [PageGeometry],
) -> Vec<Option<usize>> {
    let mut counts = vec![None; pages.len()];
    for range in edits {
        for token in &tokens[range] {
            *counts[token.page - first_page].get_or_insert(0) +=
                usize::from(token.mark.kind == VisualMarkKind::Glyph);
        }
    }
    let mut start = 0;
    for ((&end, count), page) in page_ends.iter().zip(&counts).zip(pages) {
        if count.is_some() {
            plan::build_vertical_components(&mut page.vertical_components, &tokens[start..end]);
        }
        start = end;
    }
    counts
}

fn take_page(tokens: &mut IntoIter<Token>, remaining: &mut usize, page: usize) -> Vec<Token> {
    let count = tokens
        .as_slice()
        .iter()
        .take(*remaining)
        .take_while(|token| token.page == page)
        .count();
    *remaining -= count;
    tokens.by_ref().take(count).collect()
}

fn deletion_seam(
    page: usize,
    height: f64,
    preceding: Option<(usize, RectPt)>,
    following: Option<(usize, RectPt)>,
) -> f64 {
    if !height.is_finite() || height <= 0.0 {
        return 0.0;
    }
    let preceding = preceding
        .filter(|(index, _)| *index == page)
        .map(|(_, rect)| rect);
    let following = following
        .filter(|(index, _)| *index == page)
        .map(|(_, rect)| rect);
    let y = match (preceding, following) {
        (Some(before), Some(after)) if before.y + before.height <= after.y => {
            (before.y + before.height).midpoint(after.y)
        }
        (Some(before), Some(after)) => before.y.min(after.y),
        (Some(before), None) => before.y + before.height,
        (None, Some(after)) => after.y,
        (None, None) => 0.0,
    };
    y.clamp(0.0, height)
}

#[cfg(test)]
mod alignment_tests {
    use super::*;
    use std::cell::Cell;
    use typst::{
        foundations::{Content, Smart},
        layout::{Abs, FrameItem, FrameKind, Point, Size},
        visualize::{Color, Geometry},
    };
    use typst_syntax::Source;

    fn page(widths: &[f64], span: Span) -> Page {
        let mut frame = Frame::hard(Size::new(Abs::pt(100.0), Abs::pt(100.0)));
        for (index, width) in widths.iter().enumerate() {
            let shape = Geometry::Rect(Size::new(Abs::pt(*width), Abs::pt(4.0)));
            frame.push(
                Point::new(Abs::pt(2.0), Abs::pt(10.0 + 10.0 * index as f64)),
                FrameItem::Shape(shape.filled(Color::BLACK), span),
            );
        }
        Page {
            frame,
            fill: Smart::Auto,
            bleed: Default::default(),
            numbering: None,
            supplement: Content::empty(),
            number: 1,
        }
    }

    fn document(pages: &[&[f64]]) -> PagedDocument {
        PagedDocument::new(
            pages
                .iter()
                .map(|widths| page(widths, Span::detached()))
                .collect(),
            Default::default(),
        )
    }

    #[test]
    fn shared_items_with_different_frame_bounds_or_kind_use_distinct_hashes() {
        let original = page(&[8.0], Span::detached());
        let mut resized = original.clone();
        resized
            .frame
            .set_size(Size::new(Abs::pt(6.0), Abs::pt(100.0)));
        let mut softened = resized.clone();
        softened.frame.set_kind(FrameKind::Soft);
        assert!(ptr::eq(
            original.frame.items().as_slice(),
            softened.frame.items().as_slice()
        ));
        let pages = [original.clone(), original, resized, softened];
        let hashes = page_fingerprints(&pages);
        assert_eq!(hashes[0], hashes[1]);
        assert_ne!(hashes[1], hashes[2]);
        assert_ne!(hashes[2], hashes[3]);

        let (tokens, ends) = extract_window(&mut GeometryCache::default(), &pages, 0..4);
        assert_eq!(ends, [1, 2, 3, 4]);
        assert_eq!(tokens[0].mark.rect_pt.width, 8.0);
        assert_eq!(tokens[2].mark.rect_pt.width, 4.0);
        assert_eq!(tokens[3].mark, tokens[2].mark);
    }

    #[test]
    fn equal_drawings_keep_distinct_spans_and_skip_untouched_pages() {
        let source = Source::detached("A shape");
        let first_span = source.root().span();
        let second_span = source.root().children().next().expect("text node").span();
        assert_ne!(first_span, second_span);
        let first = page(&[8.0], first_span);
        let second = page(&[8.0], second_span);
        let before = PagedDocument::new(
            vec![second.clone(), first.clone(), second.clone(), second].into(),
            Default::default(),
        );
        let changed = page(&[12.0], Span::detached());
        let after = PagedDocument::new(
            vec![first.clone(), changed.clone(), changed.clone(), changed].into(),
            Default::default(),
        );
        assert!(
            page_fingerprints(before.pages())
                .windows(2)
                .all(|pair| pair[0] == pair[1])
        );
        assert!(!shares_frame(
            &before.pages()[1].frame,
            &before.pages()[2].frame
        ));

        let path = PathBuf::from("main.typ");
        let resolve_before = |span| {
            let range = if span == first_span { 0..1 } else { 2..3 };
            Some((path.clone(), range))
        };
        let hunks = [(1, 0..1), (2, 2..3)].map(|(hunk_id, baseline_utf8)| SourceHunkRef {
            path: path.clone(),
            hunk_id,
            baseline_utf8,
            current_utf8: 0..0,
        });
        let plan = frame_diff(&before, &after, &hunks, &resolve_before, &|_| None);
        assert_eq!(
            (plan.change_count, plan.deleted_marks, plan.added_marks),
            (3, 3, 3)
        );
        assert!(plan.side_by_side[0].before_marks.is_empty());
        assert!(plan.side_by_side[0].after_marks.is_empty());
        for (index, (row, expected_hunk)) in plan.pages.iter().skip(1).zip([1, 2, 2]).enumerate() {
            let number = index as u32 + 2;
            let changes: Vec<_> = row
                .bands
                .iter()
                .filter_map(|band| match band {
                    PageBand::Change {
                        before: Some(old),
                        after: Some(new),
                        hunks,
                        ..
                    } => Some((old, new, hunks)),
                    _ => None,
                })
                .collect();
            let [(old, new, links)] = changes.as_slice() else {
                panic!("expected a single replacement on page {number}");
            };
            assert_eq!((old.page_1based, new.page_1based), (number, number));
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].hunk_id, expected_hunk);
        }
    }

    #[test]
    fn three_thousand_pages_resolve_only_the_middle_edit() {
        let source = Source::detached("The shape");
        let edited = source.root().span();
        let unchanged = source.root().children().next().expect("text node").span();
        assert_ne!(edited, unchanged);
        let original = page(&[8.0], unchanged);
        let before_edit = page(&[10.0], edited);
        let after_edit = page(&[12.0], edited);
        let make_document = |middle: &Page| {
            PagedDocument::new(
                (1..=3_000)
                    .map(|page| if page == 1_500 { middle } else { &original })
                    .cloned()
                    .collect(),
                Default::default(),
            )
        };
        let path = PathBuf::from("main.typ");
        let calls = Cell::new(0);
        let resolve = |span| {
            assert_eq!(span, edited);
            calls.set(calls.get() + 1);
            Some((path.clone(), 0..9))
        };
        let hunks = [SourceHunkRef {
            path: path.clone(),
            hunk_id: 1,
            baseline_utf8: 0..9,
            current_utf8: 0..9,
        }];
        let plan = frame_diff(
            &make_document(&before_edit),
            &make_document(&after_edit),
            &hunks,
            &resolve,
            &resolve,
        );
        assert_eq!(plan.pages.len(), 3_000);
        assert_eq!(plan.side_by_side.len(), 3_000);
        assert_eq!(
            (plan.change_count, plan.added_marks, plan.deleted_marks),
            (1, 1, 1)
        );
        assert_eq!(calls.get(), 2);
        for (index, (page, pair)) in plan.pages.iter().zip(&plan.side_by_side).enumerate() {
            let physical = Some(index as u32 + 1);
            assert_eq!(
                (
                    page.after_page_1based,
                    pair.before_page_1based,
                    pair.after_page_1based
                ),
                (physical, physical, physical)
            );
            let marks = usize::from(index == 1_499);
            assert_eq!(
                (pair.before_marks.len(), pair.after_marks.len()),
                (marks, marks)
            );
        }
    }

    #[test]
    fn a_middle_replacement_in_repeated_pages_keeps_every_page_paired() {
        const PAGES: usize = 3_000;
        const EDITED: usize = 1_499;
        let original = page(&[8.0], Span::detached());
        let edited = page(&[12.0], Span::detached());
        let before = PagedDocument::new(
            (0..PAGES).map(|_| original.clone()).collect(),
            Default::default(),
        );
        let after = PagedDocument::new(
            (0..PAGES)
                .map(|index| if index == EDITED { &edited } else { &original })
                .cloned()
                .collect(),
            Default::default(),
        );

        for (old, new) in [(&before, &after), (&after, &before)] {
            let plan = frame_diff(old, new, &[], &|_| None, &|_| None);
            assert_eq!((plan.pages.len(), plan.side_by_side.len()), (PAGES, PAGES));
            assert_eq!(
                (plan.change_count, plan.added_marks, plan.deleted_marks),
                (1, 1, 1)
            );
            for (index, (row, pair)) in plan.pages.iter().zip(&plan.side_by_side).enumerate() {
                let page = Some(index as u32 + 1);
                assert_eq!(
                    (pair.before_page_1based, pair.after_page_1based),
                    (page, page)
                );
                let marks = usize::from(index == EDITED);
                assert_eq!(
                    (pair.before_marks.len(), pair.after_marks.len()),
                    (marks, marks)
                );
                if index != EDITED {
                    assert!(matches!(row.bands.as_slice(), [PageBand::Untouched { .. }]));
                }
            }
            let replacement = plan.pages[EDITED].bands.iter().find_map(|band| match band {
                PageBand::Change {
                    before: Some(old),
                    after: Some(new),
                    ..
                } => Some((old.page_1based, new.page_1based)),
                _ => None,
            });
            let physical = EDITED as u32 + 1;
            assert_eq!(replacement, Some((physical, physical)));
        }
    }

    #[test]
    fn inserted_and_removed_pages_keep_the_equal_suffix_paired() {
        let shorter = document(&[&[8.0], &[12.0], &[16.0]]);
        let longer = document(&[&[8.0], &[10.0], &[12.0], &[16.0]]);
        let insert = frame_diff(&shorter, &longer, &[], &|_| None, &|_| None);
        let delete = frame_diff(&longer, &shorter, &[], &|_| None, &|_| None);
        let pairs = |plan: &FrameDiffPlan| {
            plan.side_by_side
                .iter()
                .map(|pair| (pair.before_page_1based, pair.after_page_1based))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pairs(&insert),
            [
                (Some(1), Some(1)),
                (None, Some(2)),
                (Some(2), Some(3)),
                (Some(3), Some(4))
            ]
        );
        assert_eq!(
            pairs(&delete),
            [
                (Some(1), Some(1)),
                (Some(2), None),
                (Some(3), Some(2)),
                (Some(4), Some(3))
            ]
        );
        assert_eq!((insert.added_marks, insert.deleted_marks), (1, 0));
        assert_eq!((delete.added_marks, delete.deleted_marks), (0, 1));
    }

    #[test]
    fn reflow_across_pages_keeps_equal_marks_out_of_the_diff() {
        let before = document(&[&[8.0, 12.0], &[16.0]]);
        let after = document(&[&[8.0], &[12.0, 16.0]]);
        let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
        assert_eq!(
            (plan.change_count, plan.added_marks, plan.deleted_marks),
            (0, 0, 0)
        );
    }

    #[test]
    fn reflow_keeps_cross_page_matches_among_real_edits() {
        let before = document(&[&[6.0], &[8.0, 12.0, 14.0], &[16.0], &[22.0]]);
        let after = document(&[&[4.0], &[6.0], &[8.0], &[14.0, 16.0, 18.0], &[22.0]]);
        let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
        assert_eq!((plan.added_marks, plan.deleted_marks), (2, 1));
        let pairs = &plan.side_by_side;
        assert_eq!(pairs[2].before_page_1based, Some(2));
        assert_eq!(pairs[2].after_page_1based, Some(3));
        assert_eq!(pairs[2].before_marks[0].rect_pt.width, 12.0);
        assert_eq!(pairs[3].after_marks[0].rect_pt.width, 18.0);
        assert!(pairs[2].after_marks.is_empty() && pairs[3].before_marks.is_empty());
    }

    #[test]
    fn bulk_mixed_edits_preserve_matches_with_shared_keys() {
        let repeated = |widths: &[f64]| {
            PagedDocument::new(
                vec![page(widths, Span::detached()); 3_000].into(),
                Default::default(),
            )
        };
        let before = repeated(&[8.0, 12.0, 16.0, 20.0, 24.0]);
        let after = repeated(&[8.0, 20.0, 16.0, 24.0]);
        let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
        assert_eq!((plan.added_marks, plan.deleted_marks), (3_000, 6_000));
        assert_eq!(plan.side_by_side.len(), 3_000);
        for (i, pair) in plan.side_by_side.iter().enumerate() {
            assert_eq!(pair.before_page_1based, Some(i as u32 + 1));
            assert_eq!(pair.after_page_1based, pair.before_page_1based);
            assert_eq!((pair.before_marks.len(), pair.after_marks.len()), (2, 1));
            let moved = pair.after_marks[0].rect_pt.width;
            assert!(matches!(moved, 16.0 | 20.0));
            assert_eq!(pair.before_marks[0].rect_pt.width, 12.0);
            assert_eq!(pair.before_marks[1].rect_pt.width, moved);
        }
    }

    #[test]
    fn bulk_deletions_keep_a_reflowed_line_with_an_expired_deadline() {
        const PAGES: usize = 3_000;
        let make_document = |regular: &[f64], moved: &[f64], index| {
            let mut pages = vec![page(regular, Span::detached()); PAGES];
            pages[index] = page(moved, Span::detached());
            PagedDocument::new(pages.into(), Default::default())
        };
        // Width 12 is deleted in the regular content and retained in the moved line.
        let before = make_document(
            &[8.0, 12.0, 16.0, 20.0, 24.0],
            &[8.0, 12.0, 16.0, 20.0, 24.0, 28.0, 12.0],
            PAGES / 2 - 1,
        );
        let after = make_document(
            &[8.0, 16.0, 24.0],
            &[28.0, 12.0, 8.0, 16.0, 24.0],
            PAGES / 2,
        );
        let mut rows: Vec<_> = (0..PAGES)
            .map(|index| Row {
                before: Some(index),
                after: Some(index),
                ..Row::default()
            })
            .collect();
        let mut retained = DiffGeometry {
            before: vec![PageGeometry::default(); PAGES],
            after: vec![PageGeometry::default(); PAGES],
        };
        align_window(
            &mut GeometryCache::default(),
            before.pages(),
            after.pages(),
            (0..PAGES, 0..PAGES),
            Instant::now(),
            &mut rows,
            &mut retained,
        );
        let plan = plan::assemble(rows, &before, &after, &[], &|_| None, &|_| None, retained);
        assert_eq!((plan.added_marks, plan.deleted_marks), (0, 2 * PAGES));
        assert_eq!(plan.side_by_side.len(), PAGES);
        for pair in &plan.side_by_side {
            assert!(pair.after_marks.is_empty());
            let marks = &pair.before_marks;
            assert_eq!(marks.len(), 2);
            assert_eq!(
                (marks[0].rect_pt.width, marks[1].rect_pt.width),
                (12.0, 20.0)
            );
        }
    }

    #[test]
    fn sparse_fingerprints_keep_equal_pages_at_an_expired_deadline() {
        let ops = alignment::align_fingerprints(&[0, 1, 2, 3, 4], &[5, 6, 1, 3, 7], Instant::now());
        let equal: Vec<_> = ops
            .into_iter()
            .filter(|op| op.tag() == DiffTag::Equal)
            .flat_map(|op| op.old_range().zip(op.new_range()))
            .collect();
        assert_eq!(equal, [(1, 2), (3, 3)]);
    }

    #[test]
    fn anchored_fingerprints_keep_interior_matches_at_an_expired_deadline() {
        let ops =
            alignment::align_fingerprints(&[1, 1, 2, 3, 4, 1], &[1, 1, 5, 3, 6, 1], Instant::now());
        let equal: Vec<_> = ops
            .into_iter()
            .filter(|op| op.tag() == DiffTag::Equal)
            .flat_map(|op| op.old_range().zip(op.new_range()))
            .collect();
        assert_eq!(equal, [(0, 0), (1, 1), (3, 3), (5, 5)]);
    }

    #[test]
    fn reflow_onto_an_unpaired_nonempty_page_has_no_change_bands() {
        let before = document(&[&[8.0, 12.0]]);
        let after = document(&[&[8.0], &[12.0]]);
        let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
        assert_eq!(
            (plan.change_count, plan.added_marks, plan.deleted_marks),
            (0, 0, 0)
        );
        assert!(matches!(
            plan.pages[1].bands.as_slice(),
            [PageBand::Untouched {
                after_page_1based: 2,
                y0_pt: 0.0,
                y1_pt: 100.0,
            }]
        ));
    }

    #[test]
    fn a_removed_empty_page_stays_explicit_without_marks() {
        let before = document(&[&[8.0], &[]]);
        let after = document(&[&[8.0]]);
        let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
        assert_eq!(plan.pages.len(), 2);
        let removed = &plan.side_by_side[1];
        assert_eq!(
            (removed.before_page_1based, removed.after_page_1based),
            (Some(2), None)
        );
        assert_eq!((plan.added_marks, plan.deleted_marks), (0, 0));
        assert_eq!(plan.change_count, 1);
        let no_pages = document(&[]);
        let no_changes = frame_diff(&no_pages, &no_pages, &[], &|_| None, &|_| None);
        assert!(no_changes.pages.is_empty() && no_changes.side_by_side.is_empty());
    }

    #[test]
    fn deletion_follows_equal_neighbors_while_keeping_its_old_page() {
        let before = document(&[&[8.0, 12.0, 16.0], &[20.0, 24.0]]);
        let after = document(&[&[28.0, 32.0], &[8.0, 16.0, 20.0, 24.0]]);
        let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
        assert_eq!((plan.added_marks, plan.deleted_marks), (2, 1));
        assert_eq!(plan.side_by_side[0].before_marks.len(), 1);
        assert!(plan.side_by_side[1].before_marks.is_empty());
        assert!(matches!(
            plan.pages[1].bands.as_slice(),
            [
                PageBand::Untouched { y1_pt: 17.0, .. },
                PageBand::Change {
                    before: Some(BandSlice { page_1based: 1, .. }),
                    after: None,
                    ..
                },
                PageBand::Untouched { y0_pt: 17.0, .. },
            ]
        ));
    }

    #[test]
    fn leading_and_trailing_deletions_follow_their_only_equal_neighbor() {
        for (before, after, after_index, old_page, seam) in [
            (
                document(&[&[12.0, 8.0], &[20.0, 24.0]]),
                document(&[&[], &[8.0, 20.0, 24.0]]),
                1,
                1,
                10.0,
            ),
            (
                document(&[&[8.0], &[12.0, 16.0]]),
                document(&[&[8.0, 12.0], &[]]),
                0,
                2,
                24.0,
            ),
        ] {
            let plan = frame_diff(&before, &after, &[], &|_| None, &|_| None);
            assert_eq!((plan.added_marks, plan.deleted_marks), (0, 1));
            assert!(matches!(
                plan.pages[after_index].bands.as_slice(),
                [
                    PageBand::Untouched { y1_pt, .. },
                    PageBand::Change {
                        before: Some(BandSlice { page_1based, .. }),
                        after: None,
                        ..
                    },
                    PageBand::Untouched { y0_pt, .. },
                ] if *y1_pt == seam && *y0_pt == seam && *page_1based == old_page
            ));
        }
    }

    #[test]
    fn deletion_seam_avoids_bisecting_retained_marks() {
        let rect = |y| RectPt {
            x: 2.0,
            y,
            width: 8.0,
            height: 6.0,
        };
        let previous = Some((1, rect(10.0)));
        assert_eq!(
            deletion_seam(1, 40.0, previous, Some((1, rect(20.0)))),
            18.0
        );
        assert_eq!(
            deletion_seam(1, 40.0, previous, Some((1, rect(11.0)))),
            10.0
        );
        assert_eq!(deletion_seam(1, 13.0, previous, None), 13.0);
        assert_eq!(deletion_seam(1, -1.0, previous, None), 0.0);
    }
}
