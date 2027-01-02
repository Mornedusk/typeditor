//! Reversible source projection. The row tree stores compact estimates and
//! measurements. Only the viewport retains shaped text and vector resources.
mod review;
pub(super) mod shape;
mod tree;
#[cfg(test)]
mod typing;

// Keep GPUI and access to the private row index out of the headless binary.
#[cfg(test)]
#[path = "../../../bench/src/long_line.rs"]
mod long_line;

use super::{AtomVisual, EditorView, Rope, RopeExt, SyntaxSpan, vector::VectorMathDisplayList};
use gpui::{Bounds, Pixels, Point, ShapedLine, Window, point, px, size};
pub(in crate::view) use shape::ClusterIndex;
use shape::Shaper;
use std::{
    cell::{Cell, OnceCell},
    collections::VecDeque,
    ops::Range,
    rc::Rc,
    sync::Arc,
};
use tree::{Metrics, RowTree};

#[cfg(test)]
thread_local! {
    static METRIC_RESOLVES: Cell<usize> = const { Cell::new(0) };
    static REPLACEMENT_BUILDS: Cell<usize> = const { Cell::new(0) };
    static HINT_SLICES: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone)]
struct Replacement {
    source: Range<usize>,
    visual: ReplacementKind,
}

#[derive(Clone)]
enum ReplacementKind {
    Fold,
    Cluster,
    Atom(AtomVisual),
}

impl PartialEq for Replacement {
    fn eq(&self, other: &Self) -> bool {
        use AtomVisual::*;
        use ReplacementKind::*;
        self.source == other.source
            && match (&self.visual, &other.visual) {
                (Fold, Fold) | (Cluster, Cluster) => true,
                (Atom(Hint(a, k)), Atom(Hint(b, l))) => a == b && k == l,
                (Atom(Math(a)), Atom(Math(b))) => Arc::ptr_eq(a, b),
                (Atom(RefOrCitation { label: a, .. }), Atom(RefOrCitation { label: b, .. }))
                | (Atom(Footnote { label: a, .. }), Atom(Footnote { label: b, .. })) => a == b,
                _ => false,
            }
    }
}

fn outermost(ranges: &mut Vec<Replacement>) {
    ranges.sort_unstable_by_key(|r| (r.source.start, std::cmp::Reverse(r.source.end)));
    let mut end = 0;
    ranges.retain(|r| {
        if r.source.is_empty() || r.source.start < end {
            return false;
        }
        end = r.source.end;
        true
    });
}

fn replacements(view: &EditorView, result: &mut Vec<Replacement>) {
    #[cfg(test)]
    REPLACEMENT_BUILDS.set(REPLACEMENT_BUILDS.get() + 1);
    result.clear();
    result.extend(view.visible_folds().map(|source| Replacement {
        source,
        visual: ReplacementKind::Fold,
    }));
    outermost(result);
    let folds = result.len();
    for atom in view.visible_atoms() {
        let i = result[..folds].partition_point(|r| r.source.end <= atom.source.start);
        if i < folds && result[i].source.start < atom.source.end {
            continue;
        }
        result.push(Replacement {
            source: atom.source.clone(),
            visual: ReplacementKind::Atom(atom.visual.clone()),
        });
    }
    let text = view.text();
    result.retain(|r| {
        r.source.end <= text.len()
            && r.source.start < r.source.end
            && text.is_char_boundary(r.source.start)
            && text.is_char_boundary(r.source.end)
    });
    outermost(result);
    if !view.ime.composing {
        result.retain(|r| {
            view.review.touching(r.source.clone()).is_empty()
                && view.review.applied_touching(r.source.clone()).is_empty()
        });
    }
    let shift = view.display_shift();
    if !view.clusters.ranges.is_empty() {
        result.extend(view.clusters.ranges.iter().filter_map(|range| {
            let source = shift.projected_range(range)?;
            Some(Replacement {
                source,
                visual: ReplacementKind::Cluster,
            })
        }));
        outermost(result);
    }
}

/// Layout walks contiguous groups in both directions from a scroll anchor.
/// Seek once on a jump, then reuse the preceding slice boundary. Never
/// linearly seek through source hidden by a fold or IME replacement.
#[derive(Default)]
struct HintCursor(Cell<usize>);

impl HintCursor {
    fn slice<'a>(
        &self,
        hints: &'a [super::inlay::Hint],
        source: Range<usize>,
        concealed: bool,
    ) -> &'a [super::inlay::Hint] {
        let i = self.0.get();
        let (before, after) = hints.split_at(i);
        if !concealed
            && before.last().is_none_or(|h| h.at < source.start)
            && after.first().is_none_or(|h| h.at >= source.start)
        {
            let n = after.iter().take_while(|h| h.at <= source.end).count();
            self.0.set(i + n);
            return &after[..n];
        }
        if !concealed
            && before.last().is_none_or(|h| h.at <= source.end)
            && after.first().is_none_or(|h| h.at > source.end)
        {
            let n = before
                .iter()
                .rev()
                .take_while(|h| h.at >= source.start)
                .count();
            self.0.set(i - n);
            return &before[i - n..];
        }
        let first = hints.partition_point(|h| h.at < source.start);
        let end = hints.partition_point(|h| h.at <= source.end);
        self.0.set(if end <= i { first } else { end });
        &hints[first..end]
    }
}

// Hints cannot join lines or affect long-line slot estimates. Merge them
// only into the exact band we are shaping, including a hint at end of line.
// Both inputs are already sorted, including after an IME projection.
fn band_items<'a>(
    view: &EditorView,
    cursor: &HintCursor,
    band: &Range<usize>,
    mut items: &'a [Replacement],
) -> std::borrow::Cow<'a, [Replacement]> {
    let hints = &view.analysis.hints;
    if hints.is_empty() {
        return items.into();
    }
    #[cfg(test)]
    HINT_SLICES.set(HINT_SLICES.get() + 1);
    let source = view.ime.preedit.as_ref().map_or_else(
        || band.clone(),
        |p| p.source_window(view.committed.len(), band.clone()),
    );
    let mut pending = cursor.slice(hints, source, !items.is_empty() || view.ime.composing);
    if pending.is_empty() {
        return items.into();
    }
    let shift = view.display_shift();
    let mut merged = Vec::new();
    while let Some((hint, rest)) = pending.split_first() {
        pending = rest;
        let mut at = hint.at;
        if !shift.hint(&mut at) {
            pending = &pending[pending.partition_point(|h| h.at < shift.removed.end)..];
            continue;
        }
        if at < band.start || at > band.end {
            continue;
        }
        while let Some((item, rest)) = items.split_first() {
            if item.source.end > at {
                break;
            }
            merged.push(item.clone());
            items = rest;
        }
        if let Some(item) = items.first()
            && item.source.start <= at
        {
            // Jump over the hidden body of a multiline fold.
            let stop = view.ime.preedit.as_ref().map_or(item.source.end, |p| {
                p.source_window(view.committed.len(), item.source.clone())
                    .end
            });
            pending = &pending[pending.partition_point(|h| h.at < stop)..];
            continue;
        }
        if !view.ime.composing && !view.review.touching(at..at).is_empty() {
            continue;
        }
        merged.push(Replacement {
            source: at..at,
            visual: ReplacementKind::Atom(AtomVisual::Hint(hint.label.clone(), hint.kind)),
        });
    }
    merged.extend_from_slice(items);
    merged.into()
}

/// Connected components of source lines joined by multiline replacements.
fn joined_lines(text: &Rope, items: &[Replacement], groups: &mut Vec<Range<usize>>) {
    groups.clear();
    for r in items {
        if r.source.is_empty() {
            continue;
        }
        let first = text.offset_to_point(r.source.start).row;
        let last = text.offset_to_point(r.source.end).row;
        if first == last {
            continue;
        }
        if let Some(previous) = groups.last_mut()
            && first < previous.end
        {
            previous.end = last + 1;
        } else {
            groups.push(first..last + 1);
        }
    }
}

pub(super) enum Ink {
    Text(Box<ShapedLine>, shape::Carets),
    Math(Arc<VectorMathDisplayList>),
    Badge { line: Box<ShapedLine>, lift: f32 },
    Hint(Box<ShapedLine>, bool),
    Tab,
}

pub(super) struct Piece {
    pub source: Range<usize>,
    pub x: f32,
    pub width: f32,
    pub ink: Ink,
}

impl Piece {
    fn hit(&self, x: f32, y: f32) -> usize {
        let dx = x - self.x;
        let offset = match &self.ink {
            Ink::Text(line, stops) => stops.hit(line, dx),
            Ink::Math(list) => list.hit(dx, y),
            // Both halves belong to the same hover target. Returning its
            // exclusive end would open the adjoining atom instead.
            Ink::Badge { .. } | Ink::Hint(..) => 0,
            Ink::Tab => {
                if dx < self.width * 0.5 {
                    0
                } else {
                    self.source.len()
                }
            }
        };
        self.source.start + offset.min(self.source.len())
    }

    fn caret(&self, byte: usize) -> f32 {
        let offset = byte
            .saturating_sub(self.source.start)
            .min(self.source.len());
        self.x
            + match &self.ink {
                Ink::Text(line, stops) => stops.x(line, offset),
                _ if offset == 0 => 0.,
                _ => self.width,
            }
    }

    pub fn segments(&self, range: &Range<usize>, mut emit: impl FnMut(f32, f32)) {
        let start = self.source.start.max(range.start);
        let end = self.source.end.min(range.end);
        if start >= end {
            return;
        }
        if let Ink::Text(_, stops) = &self.ink
            && stops.visual_segments(
                start - self.source.start..end - self.source.start,
                |x, w| emit(self.x + x, w),
            )
        {
            return;
        }
        let (a, b) = (self.caret(start), self.caret(end));
        emit(a.min(b), (a - b).abs());
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RowKind {
    #[default]
    Source,
    Inserted,
    Deleted,
    Actions(u64),
}
pub(super) struct Row {
    pub kind: RowKind,
    pub source: Range<usize>,
    pub lines: Range<usize>,
    pub pieces: Vec<Piece>,
    pub baseline: f32,
    pub height: f32,
    pub width: f32,
    pub end_of_line: bool,
    pub labels: [OnceCell<Box<ShapedLine>>; 3],
    pub sign: OnceCell<Box<ShapedLine>>,
    pub diagnostic: std::cell::RefCell<Option<Box<super::paint::DiagnosticCache>>>,
    top: f64,
}

impl Row {
    fn rebase(&mut self, bytes: isize, lines: isize) {
        if lines != 0 {
            shift_range(&mut self.lines, lines);
            self.labels = Default::default();
        }
        shift_range(&mut self.source, bytes);
        for piece in &mut self.pieces {
            shift_range(&mut piece.source, bytes);
        }
    }

    fn hit(&self, x: f32, y: f32) -> usize {
        if self.kind != RowKind::Source {
            return self.source.start;
        }
        let i = self.pieces.partition_point(|p| p.x + p.width <= x);
        let Some(piece) = self.pieces.get(i).or_else(|| self.pieces.last()) else {
            return self.source.start;
        };
        if x < piece.x && !matches!(piece.ink, Ink::Text(..)) {
            return piece.source.start;
        }
        if x >= piece.x + piece.width && !matches!(piece.ink, Ink::Text(..)) {
            return piece.source.end;
        }
        piece.hit(x, y - self.baseline)
    }

    pub(super) fn caret(&self, byte: usize) -> f32 {
        let i = self.pieces.partition_point(|p| p.source.end <= byte);
        self.pieces
            .get(i)
            .or_else(|| self.pieces.last())
            .map_or(0., |p| p.caret(byte))
    }
}

fn shift_range(range: &mut Range<usize>, delta: isize) {
    *range = range.start.saturating_add_signed(delta)..range.end.saturating_add_signed(delta);
}

struct Group {
    replacements_epoch: Cell<u64>,
    first: usize,
    metrics: Metrics,
    band: Range<usize>,
    skipped: usize,
    reversed: bool,
    rows: Vec<Row>,
    spans: Vec<SyntaxSpan>,
    items: Vec<Replacement>,
}

impl Group {
    // Shaped glyph positions and caret stops are relative to each piece.
    // Only source coordinates and cached line numbers depend on the prefix.
    fn rebase(&mut self, bytes: isize, lines: isize) {
        self.first = self.first.saturating_add_signed(lines);
        shift_range(&mut self.band, bytes);
        for span in &mut self.spans {
            shift_range(&mut span.range_utf8, bytes);
        }
        for item in &mut self.items {
            shift_range(&mut item.source, bytes);
        }
        for row in &mut self.rows {
            row.rebase(bytes, lines);
        }
    }

    fn source_rows(&self) -> &[Row] {
        &self.rows[..self.rows.partition_point(|r| r.kind == RowKind::Source)]
    }

    fn row(&self, offset: usize, upstream: bool) -> &Row {
        let rows = self.source_rows();
        let i = rows.partition_point(|r| {
            r.source.start < offset || (!upstream && r.source.start == offset)
        });
        &rows[i.saturating_sub(1)]
    }
}

struct FrameGroup {
    source: Rc<Group>,
    review: review::Band,
}

impl std::ops::Deref for FrameGroup {
    type Target = Group;

    fn deref(&self) -> &Self::Target {
        &self.source
    }
}

impl FrameGroup {
    fn metrics(&self) -> Metrics {
        let mut metrics = self.source.metrics;
        metrics.height += self.review.extra_height();
        metrics.rows += self.review.extra_rows();
        metrics
    }

    fn rows_in(&self, top: f64, bottom: f64) -> impl Iterator<Item = (&Row, f64)> {
        fn section(
            rows: &[Row],
            offset: f64,
            top: f64,
            bottom: f64,
        ) -> impl Iterator<Item = (&Row, f64)> {
            let first = rows.partition_point(|r| offset + r.top + f64::from(r.height) <= top);
            rows[first..]
                .iter()
                .take_while(move |r| offset + r.top < bottom)
                .map(move |r| (r, offset + r.top))
        }
        section(self.review.deleted(), 0., top, bottom)
            .chain(section(
                &self.rows,
                self.review.prefix_height(),
                top,
                bottom,
            ))
            .chain(section(self.review.actions(), 0., top, bottom))
    }
}

/// The next layout must distinguish an intentional scroll offset from the
/// absence of an anchor. Retained groups still have their pre-edit tops.
#[derive(Default, Debug, Copy, Clone, PartialEq)]
enum ViewAnchor {
    #[default]
    Infer,
    KeepScroll,
    ScrubEnd,
    Pin(usize, f64),
}

#[derive(Default)]
pub(super) struct SourceProjection {
    tree: RowTree,
    joined: Vec<Range<usize>>,
    next_joined: Vec<Range<usize>>,
    replacements: Vec<Replacement>,
    replacements_epoch: u64,
    cached_epoch: Option<u64>,
    review_wraps: review::WrapCache,
    frame: VecDeque<FrameGroup>,
    next_frame: VecDeque<FrameGroup>,
    tops: Vec<f64>,
    upstream: Option<usize>,
    last_hit: Cell<Option<usize>>,
    scroll_y: f64,
    scroll_x: f32,
    pending: Option<(usize, bool)>,
    anchor: ViewAnchor,
    dirty: bool,
    caret: usize,
    pub viewport: Bounds<Pixels>,
    pub gutter: f32,
    font_metrics: Option<shape::FontMetrics>,
    font: Option<gpui::Font>,
}

impl SourceProjection {
    #[cfg(test)]
    pub(super) fn edit_counts(&self) -> (usize, usize) {
        (self.tree.resets, self.tree.edits.len())
    }

    pub(super) fn minimap_font(&self) -> Option<&gpui::Font> {
        self.font.as_ref()
    }

    pub(super) fn minimap_rows(&self) -> usize {
        self.tree.total().rows
    }

    pub(super) fn minimap_first(&self, text: &Rope) -> usize {
        for (group, &top) in self.frame.iter().zip(&self.tops) {
            if let Some((row, y)) = group.rows_in(self.scroll_y - top, f64::INFINITY).next() {
                return self.minimap_prefix(text, group.first)
                    + group.review.row_index(group, row, y);
            }
        }
        0
    }

    pub(super) fn minimap_prefix(&self, text: &Rope, line: usize) -> usize {
        self.tree.line(text, line).rows
    }

    pub(super) fn minimap_line(&self, text: &Rope, row: usize) -> (usize, usize) {
        let p = self.tree.row(text, row);
        (p.lines, p.rows)
    }

    /// Source position of a visual row on the overview. Use measured wrap
    /// boundaries in the shaping band and interpolate only the unshaped tails.
    pub(super) fn minimap_row_start(&self, text: &Rope, row: usize) -> usize {
        let prefix = self.tree.row(text, row);
        let index = row - prefix.rows;
        if index == 0 {
            return prefix.bytes;
        }
        if let Ok(i) = self.frame.binary_search_by_key(&prefix.lines, |g| g.first) {
            let g = &self.frame[i];
            let first = g.review.prefix_rows();
            if index < first {
                return prefix.bytes;
            }
            let index = index - first;
            if index >= g.metrics.rows {
                return super::text::line_end(text, g.first + g.metrics.lines - 1);
            }
            if index < g.skipped {
                return prefix.bytes + index * (g.band.start - prefix.bytes) / g.skipped;
            }
            if let Some(measured) = g.rows.get(index - g.skipped) {
                return measured.source.start;
            }
            let first = g.skipped + g.rows.len();
            return g.band.end
                + (index - first) * (prefix.bytes + g.metrics.bytes - g.band.end)
                    / (g.metrics.rows - first);
        }
        let end = self.tree.line(text, prefix.lines + 1);
        prefix.bytes + index * (end.bytes - prefix.bytes) / (end.rows - prefix.rows).max(1)
    }

    pub fn reveal(&mut self, byte: usize, center: bool) {
        self.upstream = self.last_hit.take().filter(|b| *b == byte && !center);
        self.pending = Some((byte, center));
    }

    pub(super) fn external_anchor(&self) -> Option<(usize, f64)> {
        self.first_lock()
    }

    pub(super) fn restore_external_anchor(&mut self, anchor: Option<(usize, f64)>) {
        self.pending = None;
        self.upstream = None;
        self.last_hit.set(None);
        self.anchor = anchor.map_or(ViewAnchor::KeepScroll, |(byte, baseline)| {
            ViewAnchor::Pin(byte, baseline)
        });
    }

    pub fn scroll(&mut self, dx: f32, dy: f32) {
        self.pending = None;
        self.anchor = ViewAnchor::KeepScroll;
        self.scroll_y = (self.scroll_y + f64::from(dy)).clamp(0., self.max_scroll());
        self.scroll_x = (self.scroll_x + dx).clamp(0., self.max_x());
    }

    pub(super) fn scroll_metrics(&self) -> (f64, f64) {
        (self.scroll_y, self.tree.total().height)
    }

    pub(super) fn scrub(&mut self, progress: f64) {
        self.scroll(0., 0.);
        let progress = progress.clamp(0., 1.);
        if progress == 1. {
            self.anchor = ViewAnchor::ScrubEnd;
        }
        self.scroll_y = self.max_scroll() * progress;
    }

    /// A hidden line lands on its owning folded group. Prefixes include
    /// measured wraps, math blocks and diff rows as well as estimated runs.
    pub(super) fn seek_line(&mut self, text: &Rope, line: usize) {
        let prefix = self
            .tree
            .line(text, line.min(text.lines_len().saturating_sub(1)));
        self.scroll(0., 0.);
        self.scroll_y = (prefix.height - f64::from(self.viewport.size.height) * 0.4)
            .clamp(0., self.max_scroll());
    }

    fn max_scroll(&self) -> f64 {
        (self.tree.total().height - f64::from(f32::from(self.viewport.size.height))).max(0.)
    }

    fn max_x(&self) -> f32 {
        (self.tree.total().width + 8. - f32::from(self.viewport.size.width)).max(0.)
    }

    pub fn invalidate(&mut self) {
        self.replacements_changed();
        self.dirty = true;
    }

    pub fn replacements_changed(&mut self) {
        self.replacements_epoch = self.replacements_epoch.wrapping_add(1);
    }

    pub fn edit(&mut self, old: &Rope, replaced: Range<usize>, new: &Rope) {
        self.replacements_changed();
        // Keep the viewport fixed for local typing, paste and history. Only
        // offscreen changes should translate a surviving screen anchor.
        let visible = self
            .rows()
            .any(|(row, _)| row.source.start <= replaced.end && replaced.start <= row.source.end);
        self.anchor =
            if visible || matches!(self.anchor, ViewAnchor::KeepScroll | ViewAnchor::ScrubEnd) {
                ViewAnchor::KeepScroll
            } else {
                let lock = match self.anchor {
                    ViewAnchor::Pin(byte, baseline) => Some((byte, baseline)),
                    _ => self.lock(self.caret),
                };
                match lock {
                    Some((byte, y)) if byte < replaced.start => ViewAnchor::Pin(byte, y),
                    Some((byte, y)) if byte > replaced.end => {
                        ViewAnchor::Pin(new.len() - (old.len() - byte), y)
                    }
                    _ => ViewAnchor::KeepScroll,
                }
            };
        self.last_hit.set(None);
        self.upstream = None;
        let total = self.tree.total();
        if self.dirty || total.lines != old.lines_len() || total.bytes != old.len() {
            self.frame.clear();
            self.tops.clear();
            self.dirty = true;
            return;
        }
        let affected = self.tree.edit(old, replaced, new);
        let bytes = new.len() as isize - old.len() as isize;
        let lines = new.lines_len() as isize - old.lines_len() as isize;
        let first = self
            .frame
            .partition_point(|g| g.first + g.metrics.lines <= affected.start);
        let end = self.frame.partition_point(|g| g.first < affected.end);
        self.frame.drain(first..end);
        self.tops.drain(first..end);
        if bytes != 0 || lines != 0 {
            for g in self.frame.iter_mut().skip(first) {
                // next_frame releases its references at the end of layout.
                Rc::get_mut(&mut g.source)
                    .expect("exclusive frame between layouts")
                    .rebase(bytes, lines);
                g.review.rebase(bytes, lines);
            }
        }
        // The tree retains the suffix by relative length. Rebase only
        // the sparse set of multiline replacements, never every source line.
        let shift = |line| new.lines_len() - (total.lines - line);
        self.joined.retain_mut(|lines| {
            if lines.end <= affected.start {
                return true;
            }
            if lines.start < affected.end {
                return false;
            }
            *lines = shift(lines.start)..shift(lines.end);
            true
        });
    }

    /// A conflicting edit can remove virtual review rows anchored much
    /// farther down the document than the edited line.
    pub fn forget_proposal(&mut self, text: &Rope, offset: usize) {
        if self.dirty || self.tree.total().lines != text.lines_len() {
            return;
        }
        let line = text.offset_to_point(offset).row;
        self.tree.forget(text, line..line + 1);
        if let Ok(i) = self.frame.binary_search_by_key(&line, |g| g.first) {
            self.frame.remove(i);
            self.tops.remove(i);
        }
    }

    pub fn origin_x(&self) -> Pixels {
        self.viewport.left() - px(self.scroll_x)
    }

    /// Include a small margin in the measured frame for keyboard movement;
    /// painting and analysis use only rows actually intersecting the viewport.
    pub fn rows(&self) -> impl Iterator<Item = (&Row, Pixels)> {
        self.visible_rows()
            .map(|(row, y)| (row, self.viewport.top() + px(y as f32)))
    }

    fn visible_rows(&self) -> impl Iterator<Item = (&Row, f64)> {
        let height = f64::from(self.viewport.size.height);
        self.frame.iter().zip(&self.tops).flat_map(move |(g, y)| {
            let origin = y - self.scroll_y;
            g.rows_in(-origin, height - origin)
                .map(move |(r, top)| (r, origin + top))
        })
    }

    fn locate(&self, byte: usize) -> Option<(&Row, f64)> {
        let index = self
            .frame
            .partition_point(|g| g.rows[0].source.start <= byte)
            .checked_sub(1)?;
        let group = &self.frame[index];
        let row = group.row(byte, self.upstream == Some(byte));
        if byte > row.source.end {
            return None;
        }
        let y = self.tops[index];
        Some((
            row,
            y - self.scroll_y + group.review.prefix_height() + row.top,
        ))
    }

    pub fn bounds(&self, offset: usize) -> Option<Bounds<Pixels>> {
        let (row, y) = self.locate(offset)?;
        Some(self.caret_bounds(row, y, offset))
    }

    fn caret_bounds(&self, row: &Row, y: f64, offset: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(
                self.origin_x() + px(row.caret(offset)),
                self.viewport.top() + px(y as f32),
            ),
            size(px(1.), px(row.height)),
        )
    }

    fn hit_row(&self, p: Point<Pixels>) -> Option<(&Row, usize, f64)> {
        let y = f64::from(f32::from(p.y - self.viewport.top())) + self.scroll_y;
        let i = self.tops.partition_point(|&top| top <= y).saturating_sub(1);
        let g = self.frame.get(i)?;
        let y = y - self.tops[i];
        let (row, top) = g.rows_in(y, f64::INFINITY).next().or_else(|| {
            g.review
                .actions()
                .last()
                .map(|row| (row, row.top))
                .or_else(|| {
                    g.rows
                        .last()
                        .map(|row| (row, g.review.prefix_height() + row.top))
                })
        })?;
        let byte = row.hit(f32::from(p.x - self.origin_x()), (y - top) as f32);
        Some((row, byte, self.tops[i] - self.scroll_y + top))
    }

    pub fn hit(&self, p: Point<Pixels>) -> usize {
        let Some((row, byte, _)) = self.hit_row(p) else {
            return self.caret.min(self.tree.total().bytes);
        };
        self.remember_hit(row, byte);
        byte
    }

    fn remember_hit(&self, row: &Row, byte: usize) {
        self.last_hit.set(
            (row.kind == RowKind::Source && byte == row.source.end && !row.end_of_line)
                .then_some(byte),
        );
    }

    pub(super) fn vertical_hit(&self, point: Point<Pixels>, down: bool) -> Option<usize> {
        let y = f64::from(point.y - self.viewport.top()) + self.scroll_y;
        let index = self.tops.partition_point(|&top| top <= y).saturating_sub(1);
        let row = if down {
            self.frame
                .iter()
                .zip(&self.tops)
                .skip(index)
                .find_map(|(g, top)| {
                    let y = y - top - g.review.prefix_height();
                    let rows = g.source_rows();
                    rows.get(rows.partition_point(|row| row.top + f64::from(row.height) <= y))
                })
        } else {
            self.frame
                .iter()
                .zip(&self.tops)
                .take(index + 1)
                .rev()
                .find_map(|(g, top)| {
                    let y = y - top - g.review.prefix_height();
                    let rows = g.source_rows();
                    rows.partition_point(|row| row.top <= y)
                        .checked_sub(1)
                        .and_then(|i| rows.get(i))
                })
        }?;
        let byte = row.hit(f32::from(point.x - self.origin_x()), row.height * 0.5);
        self.remember_hit(row, byte);
        Some(byte)
    }

    pub(super) fn drop_hit(&self, p: Point<Pixels>) -> (usize, Option<Bounds<Pixels>>) {
        let Some((row, byte, y)) = self.hit_row(p) else {
            return (self.caret.min(self.tree.total().bytes), None);
        };
        // The pointer determines which side of a soft-wrap boundary owns the
        // preview. Review rows only refer to a committed source anchor.
        let bounds = if row.kind == RowKind::Source {
            Some(self.caret_bounds(row, y, byte))
        } else {
            self.bounds(byte)
        };
        (byte, bounds)
    }

    fn lock(&self, caret: usize) -> Option<(usize, f64)> {
        if let Some((row, y)) = self.locate(caret)
            && y + f64::from(row.height) > 0.
            && y < f64::from(f32::from(self.viewport.size.height))
        {
            return Some((caret, y + f64::from(row.baseline)));
        }
        self.first_lock()
    }

    fn first_lock(&self) -> Option<(usize, f64)> {
        let mut rows = self.visible_rows();
        let first = rows.next()?;
        let source = |(row, _): &(&Row, f64)| row.kind == RowKind::Source;
        let (row, top) = if source(&first) {
            first
        } else if let Some(visible) = rows.find(source) {
            visible
        } else {
            // A tall deletion can fill the viewport, and the anchor byte
            // can lie outside a horizontally clipped source band. Use
            // the matching frame group's shaped source baseline.
            let y = self.scroll_y + first.1;
            let i = self.tops.partition_point(|&top| top <= y).saturating_sub(1);
            let group = self.frame.get(i)?;
            let row = group.row(first.0.source.start, false);
            (
                row,
                self.tops[i] - self.scroll_y + group.review.prefix_height() + row.top,
            )
        };
        Some((row.source.start, top + f64::from(row.baseline)))
    }

    fn sync_groups(&mut self, text: &Rope, items: &[Replacement], step: f64) {
        joined_lines(text, items, &mut self.next_joined);
        if self.joined == self.next_joined {
            return;
        }
        std::mem::swap(&mut self.joined, &mut self.next_joined);
        for lines in &self.next_joined {
            if self
                .joined
                .binary_search_by_key(&lines.start, |r| r.start)
                .is_ok_and(|i| self.joined[i] == *lines)
            {
                continue;
            }
            self.tree.forget(text, lines.clone());
        }
        for lines in &self.joined {
            if self
                .next_joined
                .binary_search_by_key(&lines.start, |r| r.start)
                .is_ok_and(|i| self.next_joined[i] == *lines)
            {
                continue;
            }
            self.tree.measure(
                text,
                lines.start,
                Metrics {
                    lines: lines.len(),
                    bytes: text.line_start_offset(lines.end) - text.line_start_offset(lines.start),
                    rows: 1,
                    height: step,
                    width: 0.,
                },
            );
        }
    }

    fn measure(
        &mut self,
        line: usize,
        shape: &Shaper,
        y: f64,
        target: Option<(usize, Option<f64>)>,
        end: Option<f64>,
        revealing: bool,
    ) -> FrameGroup {
        let lines = self
            .joined
            .binary_search_by_key(&line, |r| r.start)
            .map_or(line..line + 1, |i| self.joined[i].clone());
        let previous = self
            .frame
            .binary_search_by_key(&line, |g| g.first)
            .ok()
            .map(|i| &self.frame[i])
            .filter(|g| g.metrics.lines == lines.len());
        let end = end.filter(|_| shape.review().is_some()).map(|scroll| {
            let source_height =
                previous.map_or_else(|| shape.baseline_row_height(), |g| g.source.metrics.height);
            scroll - self.tree.line(shape.text, lines.end).height + source_height
        });
        let review_end = if revealing {
            Some(review::EndAnchor::Reveal)
        } else {
            end.map(review::EndAnchor::Group)
        };
        let review = review::Band::measure(
            shape,
            line,
            lines.len(),
            self.replacements_epoch,
            y,
            review_end,
            &mut self.review_wraps,
        );
        let source_y = end
            .filter(|_| review.prefix_rows() > 0 && y.is_finite())
            .map_or_else(
                || y - review.prefix_height(),
                |end| end + review.suffix_height(),
            );
        let source = shape.group(
            lines,
            previous.map(|g| &g.source),
            self.scroll_x,
            source_y,
            target,
        );
        let group = FrameGroup { source, review };
        if !previous.is_some_and(|g| g.metrics() == group.metrics()) {
            self.tree.measure(shape.text, line, group.metrics());
        }
        group
    }

    /// Prepend one group and return the correction to positions below it.
    /// The caller chooses whether to apply it to content or to scroll.
    fn prepend_group(
        &mut self,
        shape: &Shaper,
        frame: &mut VecDeque<FrameGroup>,
        start: &mut Metrics,
    ) -> f64 {
        let previous = self.tree.line(shape.text, start.lines - 1);
        let group = self.measure(
            previous.lines,
            shape,
            f64::INFINITY,
            None,
            Some(self.scroll_y),
            false,
        );
        let delta = previous.height + group.metrics().height - start.height;
        *start = previous;
        frame.push_front(group);
        delta
    }

    pub fn layout(
        &mut self,
        view: &EditorView,
        bounds: Bounds<Pixels>,
        font: gpui::Font,
        window: &Window,
    ) -> Range<usize> {
        let text = view.text();
        let head = view.selection.head_utf8.min(text.len());
        let mut items = std::mem::take(&mut self.replacements);
        let changed = self.cached_epoch != Some(self.replacements_epoch);
        if changed {
            replacements(view, &mut items);
            self.cached_epoch = Some(self.replacements_epoch);
        }
        let size = view.palette.metrics.editor_font_size;
        let metrics = match &self.font_metrics {
            Some(m)
                if self.font.as_ref() == Some(&font) && m.matches(size, window.scale_factor()) =>
            {
                m
            }
            _ => {
                self.dirty = true;
                self.font = Some(font.clone());
                self.font_metrics
                    .insert(shape::FontMetrics::resolve(&font, size, window))
            }
        };
        let shape = Shaper::new(
            view,
            window,
            bounds,
            font,
            metrics,
            &items,
            self.replacements_epoch,
        );
        let resized = self.viewport.size.width != shape.viewport.size.width;
        let anchor = std::mem::take(&mut self.anchor);
        let at_end =
            shape.review().is_some() && self.scroll_y > 0. && self.scroll_y == self.max_scroll();
        let lock = match anchor {
            ViewAnchor::KeepScroll | ViewAnchor::ScrubEnd => None,
            ViewAnchor::Pin(byte, y) => Some((byte, y)),
            ViewAnchor::Infer
                if resized
                    && self.scroll_y == 0.
                    && self
                        .frame
                        .front()
                        .is_some_and(|g| g.review.prefix_rows() > 0) =>
            {
                None
            }
            ViewAnchor::Infer if resized => self.first_lock(),
            ViewAnchor::Infer => self.lock(head),
        };
        let total = self.tree.total();
        let reset = self.dirty || total.lines != text.lines_len() || total.bytes != text.len();
        if changed || reset || resized {
            self.review_wraps = review::WrapCache::default();
        }
        if reset {
            self.frame.clear();
            self.joined.clear();
            self.tree.reset(text, f64::from(shape.step));
        } else if resized {
            // Old heights are the best estimates until each line is shaped
            // at its new width. Only the viewport owns actual glyph buffers.
            self.frame.clear();
            self.upstream = None;
        }
        self.viewport = shape.viewport;
        self.gutter = f32::from(shape.viewport.left() - bounds.left());
        self.caret = head;
        self.dirty = false;
        if changed || reset {
            self.sync_groups(text, &items, f64::from(shape.step));
        }
        let height = f64::from(f32::from(bounds.size.height)).max(1.);
        let margin = f64::from(shape.step) * 2.;
        let reveal = self.pending.take();
        let target = reveal.map(|(b, _)| b).or_else(|| lock.map(|(b, _)| b));
        let mut prefix = if let Some(byte) = target {
            self.tree
                .line(text, text.offset_to_point(byte.min(text.len())).row)
        } else {
            self.tree.y(text, self.scroll_y.min(self.max_scroll()))
        };
        let mut frame = std::mem::take(&mut self.next_frame);
        let mut start = prefix;
        let keep_offset = anchor == ViewAnchor::KeepScroll && !resized;
        if matches!(anchor, ViewAnchor::KeepScroll | ViewAnchor::ScrubEnd)
            && reveal.is_some_and(|(_, center)| !center)
        {
            // Resolve edited or rewrapped rows above the caret before deciding
            // whether it overflows. Bound the work even for a very large paste.
            let guard = self.scroll_y.max(prefix.height - height) - margin;
            while start.lines > 0 && start.height > guard {
                prefix.height += self.prepend_group(&shape, &mut frame, &mut start);
            }
        }
        let focus = target
            .filter(|_| view.soft_wrap || reveal.is_some())
            .map(|byte| {
                let align = if reveal.is_some_and(|(_, center)| center) {
                    Some(height * 0.4)
                } else {
                    lock.filter(|&(b, _)| b == byte)
                        .map(|(_, baseline)| baseline - shape.baseline())
                };
                (byte, align)
            });
        let mut stick_to_end = at_end && target.is_none();
        let group = self.measure(
            prefix.lines,
            &shape,
            self.scroll_y - prefix.height,
            focus,
            (stick_to_end && !keep_offset).then_some(self.scroll_y),
            reveal.is_some(),
        );
        // A page scroll can clamp at the old maximum just as a measured
        // deletion grows. Keep this offset so the new rows enter in order.
        stick_to_end &= !(keep_offset && group.review.forward_growth());
        if let Some(byte) = target {
            let row = group.row(byte, self.upstream == Some(byte));
            let top = prefix.height + group.review.prefix_height() + row.top;
            let bottom = top + f64::from(row.height);
            if let Some((b, y)) = lock
                && b == byte
            {
                self.scroll_y = top + f64::from(row.baseline) - y;
            }
            if let Some((_, center)) = reveal {
                if center {
                    self.scroll_y = top - height * 0.4;
                } else if top < self.scroll_y {
                    self.scroll_y = top;
                } else if bottom > self.scroll_y + height {
                    self.scroll_y = (bottom - height).min(top);
                }
                let x = row.caret(byte);
                self.scroll_x = self
                    .scroll_x
                    .min(x)
                    .max(x + 6. - f32::from(self.viewport.size.width));
            }
        } else if !stick_to_end {
            // A manual scroll can arrive while the tall row under the
            // viewport shrinks. Don't shape the entire newly exposed gap.
            self.scroll_y = self
                .scroll_y
                .min(prefix.height + group.metrics().height - 1.);
        }
        if stick_to_end {
            self.scroll_y = self.max_scroll();
        }
        self.scroll_y = self.scroll_y.clamp(0., self.max_scroll());
        let mut next = prefix.lines + group.metrics.lines;
        let mut bottom = prefix.height + group.metrics().height;
        frame.push_back(group);
        while next < text.lines_len() && bottom < self.scroll_y + height + margin {
            let g = self.measure(
                next,
                &shape,
                self.scroll_y - bottom,
                None,
                (stick_to_end && !keep_offset).then_some(self.scroll_y),
                false,
            );
            next += g.metrics.lines;
            bottom += g.metrics().height;
            stick_to_end &= !(keep_offset && g.review.forward_growth());
            frame.push_back(g);
            if stick_to_end {
                self.scroll_y = self.max_scroll();
            }
        }
        self.scroll_y = self.scroll_y.min(self.max_scroll());
        while start.lines > 0 && start.height > self.scroll_y - margin {
            // Preserve every on-screen baseline as estimates above resolve.
            self.scroll_y += self.prepend_group(&shape, &mut frame, &mut start);
        }
        self.tops.clear();
        let mut y = start.height;
        self.scroll_y = self.scroll_y.clamp(0., self.max_scroll());
        self.scroll_x = self.scroll_x.clamp(0., self.max_x());
        for g in &mut frame {
            self.tops.push(y);
            let old = if g.review.extra_rows() == 0 {
                None
            } else {
                self.frame
                    .binary_search_by_key(&g.first, |other| other.first)
                    .ok()
                    .map(|i| &self.frame[i])
                    .filter(|old| Rc::ptr_eq(&old.source, &g.source))
                    .map(|old| &old.review)
            };
            let top = self.scroll_y - y;
            g.review.layout(
                &shape,
                &g.source,
                top..top + height,
                old,
                &self.review_wraps,
            );
            y += g.metrics().height;
        }
        for old in &self.frame {
            if old.review.prefix_rows() > 0
                && frame.binary_search_by_key(&old.first, |g| g.first).is_err()
            {
                self.review_wraps.release_window(old.first);
            }
        }
        self.replacements = items;
        std::mem::swap(&mut self.frame, &mut frame);
        frame.clear();
        self.next_frame = frame;
        let mut rows = self.rows();
        let Some((first, _)) = rows.next() else {
            return head..head;
        };
        first.source.start..rows.last().map_or(first.source.end, |(r, _)| r.source.end)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::math;
    use typst_syntax::Source;

    #[test]
    fn minimap_seeks_use_measured_math_and_fold_prefixes() {
        let text = Rope::from("x\n".repeat(100_100));
        let mut p = SourceProjection {
            viewport: Bounds::new(point(px(0.), px(0.)), size(px(400.), px(100.))),
            ..Default::default()
        };
        p.tree.reset(&text, 20.);
        p.tree.measure(
            &text,
            49999,
            Metrics {
                lines: 1,
                bytes: 2,
                rows: 1,
                height: 220.,
                width: 100.,
            },
        );
        p.tree.measure(
            &text,
            50000,
            Metrics {
                lines: 10,
                bytes: 20,
                rows: 1,
                height: 20.,
                width: 100.,
            },
        );
        p.seek_line(&text, 50007);
        assert_eq!(p.scroll_y, 1_000_160.);
        p.seek_line(&text, 50010);
        assert_eq!(p.scroll_y, 1_000_180.);
        p.seek_line(&text, 0);
        assert_eq!(p.scroll_y, 0.);
        p.seek_line(&text, 100100);
        assert_eq!(p.scroll_y, p.max_scroll());
    }

    #[test]
    fn disjoint_folds_and_connected_multiline_atoms_reopen_independently() {
        let text = Rope::from("a\nb\nc\nd\ne\nf\ng\nh\ni\nj");
        let fold = |source| Replacement {
            source,
            visual: ReplacementKind::Fold,
        };
        let mut items = vec![fold(1..5), fold(1..3), fold(7..11), fold(11..15)];
        outermost(&mut items);
        assert_eq!(items.len(), 3);
        let mut projection = SourceProjection::default();
        projection.tree.reset(&text, 20.);
        projection.sync_groups(&text, &items, 20.);
        assert_eq!(projection.joined, [0..3, 3..8]);
        assert_eq!(projection.tree.total().rows, 4);
        assert_eq!(projection.tree.line(&text, 7).lines, 3);
        assert_eq!(projection.tree.y(&text, 40.).bytes, 16);
        projection.sync_groups(&text, &items[1..], 20.);
        assert_eq!(projection.tree.total().rows, 6);
        assert_eq!(projection.tree.y(&text, 60.).lines, 3);
        projection.sync_groups(&text, &[], 20.);
        assert_eq!(projection.tree.total().rows, text.lines_len());
        assert_eq!(projection.tree.total().bytes, text.len());
    }

    #[test]
    fn edit_preserves_unaffected_fold_height_and_skips_hidden_tokens() {
        let old = Rope::from("a\nb\nc\nd\ne\nf\ng\nh\ni\nj");
        let new = Rope::from("a\nnew\nb\nc\nd\ne\nf\ng\nh\ni\nj");
        let mut p = SourceProjection::default();
        p.tree.reset(&old, 20.);
        let fold = Replacement {
            source: 9..15,
            visual: ReplacementKind::Fold,
        };
        let spans: Vec<_> = (8..17)
            .map(|i| SyntaxSpan {
                range_utf8: i..i + 1,
                role: crate::view::SyntaxRole::Text,
            })
            .collect();
        let items = [fold];
        let exposed: Vec<_> = shape::exposed(&spans, &items)
            .map(|s| s.range_utf8.start)
            .collect();
        assert_eq!(exposed, [8, 15, 16]);
        p.sync_groups(&old, &items, 20.);
        p.tree.measure(
            &old,
            4,
            Metrics {
                lines: 4,
                bytes: 8,
                rows: 2,
                height: 43.5,
                width: 238.,
            },
        );
        p.edit(&old, 2..2, &new);
        assert_eq!(p.joined.len(), 1);
        assert_eq!(p.joined[0], 5..9);
        assert_eq!(p.tree.y(&new, 143.4).lines, 5);
        assert_eq!(p.tree.y(&new, 143.5).lines, 9);
        p.sync_groups(&new, &[], 20.);
        assert_eq!(p.tree.total().height, 220.);
    }

    #[test]
    fn manual_scroll_cancels_reveal_and_edits_rebase_source_anchor() {
        let old = Rope::from("a\nb\nc\nd\ne\nf");
        let new = Rope::from("a\n中\nb\nc\nd\ne\nf");
        let mut projection = SourceProjection {
            viewport: Bounds::new(point(px(40.), px(15.)), size(px(80.), px(50.))),
            ..Default::default()
        };
        projection.tree.reset(&old, 20.);
        projection.tree.measure(
            &old,
            4,
            Metrics {
                lines: 1,
                rows: 1,
                bytes: 2,
                height: 30.,
                width: 200.,
            },
        );
        projection.reveal(10, true);
        projection.scroll(54.5, 61.25);
        assert!(projection.pending.is_none());
        assert_eq!(projection.origin_x(), px(-14.5));
        assert_eq!(projection.scroll_y, 61.25);
        projection.scroll(-120., -20.5);
        assert_eq!(projection.scroll_y, 40.75);
        assert_eq!(projection.origin_x(), px(40.));
        projection.anchor = ViewAnchor::Pin(8, 33.5);
        projection.edit(&old, 2..2, &new);
        assert_eq!(projection.anchor, ViewAnchor::Pin(12, 33.5));
        assert_eq!(projection.tree.total().height, 150.);
        projection.scroll(1000., 1000.);
        assert_eq!(projection.scroll_y, 100.);
        assert_eq!(projection.anchor, ViewAnchor::KeepScroll);
        projection.edit(&new, 2..6, &old);
        projection.scroll(0., 0.);
        assert_eq!(projection.scroll_y, 80.);
        projection.scroll(-1000., -1000.);
        assert_eq!(projection.scroll_y, 0.);
        assert_eq!(projection.scroll_x, 0.);
    }

    #[test]
    fn fraction_hits_include_source_base_scroll_window_origin_and_baseline() {
        let formula = "$frac(a,b)$";
        let source = Source::detached(format!("中文 {formula} prose"));
        let start = "中文 ".len();
        let range = start..start + formula.len();
        let list = math::Compiler::default()
            .compile(crate::view::math::FormulaRequest {
                source: &source,
                range: range.clone(),
                display: false,
                provider: None,
                build: Default::default(),
                size: 16.,
                fg: 0xd8dee9,
                scale: 1.25,
            })
            .expect("inline fraction");
        let width = list.advance;
        let baseline = list.ascent + 2.;
        let height = baseline + list.descent + 2.;
        let row = Row {
            kind: RowKind::Source,
            source: range.clone(),
            lines: 0..1,
            top: 0.,
            height,
            baseline,
            width: width + 45.,
            end_of_line: true,
            labels: Default::default(),
            sign: Default::default(),
            diagnostic: Default::default(),
            pieces: vec![Piece {
                source: range.clone(),
                x: 45.,
                width,
                ink: Ink::Math(list),
            }],
        };
        let deep = 100_000_000.25;
        let mut projection = SourceProjection {
            viewport: Bounds::new(point(px(100.), px(80.)), size(px(400.), px(100.))),
            scroll_x: 15.,
            scroll_y: deep,
            tops: vec![deep + 8.5],
            ..Default::default()
        };
        projection.frame.push_back(FrameGroup {
            review: Default::default(),
            source: Rc::new(Group {
                replacements_epoch: Cell::default(),
                first: 0,
                band: range.clone(),
                skipped: 0,
                reversed: false,
                metrics: Metrics {
                    height: height.into(),
                    lines: 1,
                    rows: 1,
                    bytes: range.len(),
                    width: row.width,
                },
                rows: vec![row],
                spans: vec![],
                items: vec![],
            }),
        });
        let top = projection.bounds(start).expect("projected start");
        assert_eq!(top.origin, point(px(130.), px(88.5)));
        let x = top.left() + px(width * 0.4);
        let numerator = projection.hit(point(x, top.top() + px(3.)));
        let denominator = projection.hit(point(x, top.bottom() - px(3.)));
        assert!((start + 6..=start + 7).contains(&numerator), "{numerator}");
        assert!(
            (start + 8..=start + 9).contains(&denominator),
            "{denominator}"
        );
        assert_eq!(
            projection.lock(denominator),
            Some((denominator, 8.5 + f64::from(baseline)))
        );
    }
}
