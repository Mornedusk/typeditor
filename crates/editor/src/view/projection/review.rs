//! Review data indexes logical baseline lines. A measured band adds a
//! sparse index of their continuations for the current wrapping width.
use super::{Group, Piece, Row, RowKind, Shaper, shape::MAX_RUN};
use crate::view::{AppliedInlineHunk, RopeExt, diff::Review, text::line_end};
use rustc_hash::FxHashMap;
use std::{ops::Range, rc::Rc};

const ACTION_HEIGHT: f32 = 36.;
// Preserve the measured two-control-row shaping budget independently of spacer height.
const MIN_OVERSCAN: f64 = 52.;
const EXACT_BYTES: usize = 4 * MAX_RUN;

pub(super) enum EndAnchor {
    Group(f64),
    Reveal,
}

#[derive(Default)]
pub(super) struct Band {
    prefix: usize,
    suffix: usize,
    step: f64,
    epoch: u64,
    window: Option<Range<f64>>,
    deleted: Option<Rc<Vec<Row>>>,
    actions: Option<Rc<Vec<Row>>>,
    wrap_revision: usize,
    forward_growth: bool,
}

#[derive(Clone)]
struct LongWindow {
    first: usize,
    bytes: Vec<Range<usize>>,
}

impl LongWindow {
    fn end(&self) -> usize {
        self.first + self.bytes.len()
    }

    fn reaches_end(&self, text: &str) -> bool {
        self.bytes.last().is_some_and(|last| last.end == text.len())
    }

    fn anchors(&self, row: usize) -> bool {
        !self.bytes.is_empty() && self.first <= row && row <= self.end()
    }

    fn measure(
        shape: &Shaper,
        text: &str,
        rows: Range<usize>,
        total: usize,
        previous: Option<Self>,
        require_tail: bool,
    ) -> Self {
        if let Some(mut window) = previous.filter(|old| old.anchors(rows.start)) {
            // Keep one window behind the requested start. If EOF shrinks
            // the estimate, clamping can expose those same rows again.
            let first = window.first.max(rows.start.saturating_sub(rows.len()));
            let end = window.end();
            if first > window.first {
                window.bytes.drain(..first - window.first);
                window.first = first;
            }
            if end < rows.end
                && let Some(last) = window.bytes.last()
                && last.end < text.len()
            {
                let anchor = last.end;
                window
                    .bytes
                    .extend(shape.deleted_window(text, end..rows.end, total, Some(anchor)));
            }
            if !require_tail || window.reaches_end(text) {
                return window;
            }
        }

        let anchor = (rows.start == 0).then_some(0);
        Self {
            first: rows.start,
            bytes: shape.deleted_window(text, rows, total, anchor),
        }
    }
}

#[derive(Default)]
pub(super) struct WrapCache(FxHashMap<usize, WrapIndex>);

impl WrapCache {
    pub fn release_window(&mut self, first: usize) {
        if let Some(index) = self.0.get_mut(&first)
            && !index.exact
        {
            index.breaks = FxHashMap::default();
            index.long_windows = FxHashMap::default();
        }
    }
}

struct WrapIndex {
    exact: bool,
    extra: usize,
    revision: usize,
    // Sparse Fenwick tree. Each logical line contributes one implicit row.
    sums: FxHashMap<usize, usize>,
    continuations: FxHashMap<usize, usize>,
    // Exact bands retain their breaks. Large bands retain the last window.
    breaks: FxHashMap<usize, Rc<[usize]>>,
    long_windows: FxHashMap<usize, LongWindow>,
}

struct Deleted<'a> {
    review: &'a Review,
    hunks: &'a [AppliedInlineHunk],
    base: usize,
    count: usize,
}

impl<'a> Deleted<'a> {
    fn new(review: &'a Review, hunks: &'a [AppliedInlineHunk]) -> Self {
        let base = hunks.first().map_or(0, |h| review.deleted_prefix(h.id));
        let count = hunks.last().map_or(0, |h| {
            review.deleted_prefix(h.id) + review.deleted_lines(h.id).len() - base
        });
        Self {
            review,
            hunks,
            base,
            count,
        }
    }

    fn hunk(&self, logical: usize) -> (&'a AppliedInlineHunk, &'a [usize], usize) {
        let logical = self.base + logical;
        let i = self.hunks.partition_point(|h| {
            self.review.deleted_prefix(h.id) + self.review.deleted_lines(h.id).len() <= logical
        });
        let h = &self.hunks[i];
        (
            h,
            self.review.deleted_lines(h.id),
            self.review.deleted_prefix(h.id) - self.base,
        )
    }

    fn line(&self, logical: usize) -> &'a str {
        let (h, starts, first) = self.hunk(logical);
        deleted_line(h, starts, logical - first)
    }
}

impl WrapIndex {
    fn new(shape: &Shaper, deleted: &Deleted) -> Self {
        let mut index = Self {
            exact: false,
            extra: 0,
            revision: 0,
            sums: FxHashMap::default(),
            continuations: FxHashMap::default(),
            breaks: FxHashMap::default(),
            long_windows: FxHashMap::default(),
        };
        // One baseline byte per logical line is a lower bound. For smaller
        // line counts, spend at most EXACT_BYTES probing nonempty hunks.
        let mut largest = deleted.hunk(deleted.count / 2);
        if deleted.count <= EXACT_BYTES {
            let mut bytes = 0;
            let mut logical = 0;
            while logical < deleted.count {
                let hunk = deleted.hunk(logical);
                if hunk.0.baseline_removed.len() > largest.0.baseline_removed.len() {
                    largest = hunk;
                }
                bytes += hunk.0.baseline_removed.len();
                if bytes > EXACT_BYTES {
                    break;
                }
                logical += hunk.1.len();
            }
            index.exact = logical == deleted.count;
        } else {
            for logical in [0, deleted.count - 1] {
                let hunk = deleted.hunk(logical);
                if hunk.0.baseline_removed.len() > largest.0.baseline_removed.len() {
                    largest = hunk;
                }
            }
        }
        if index.exact {
            let mut previous = ("", Rc::<[usize]>::from([]));
            for logical in 0..deleted.count {
                let text = deleted.line(logical);
                if text != previous.0 {
                    previous = (text, exact_breaks(shape, text));
                }
                let breaks = &previous.1;
                if !breaks.is_empty() {
                    index.record(deleted.count, logical, breaks.len());
                    index.breaks.insert(logical, breaks.clone());
                }
            }
        } else {
            // A line occupying more than half of this hunk spans its byte
            // midpoint, even when far outside the logical midpoint.
            let (h, starts, first) = largest;
            let line = starts.partition_point(|&at| at <= h.baseline_removed.len() / 2) - 1;
            let text = deleted_line(h, starts, line);
            if text.len() > MAX_RUN {
                index.record(
                    deleted.count,
                    first + line,
                    shape.deleted_estimate(text).saturating_sub(1),
                );
            }
        }
        index
    }

    fn record(&mut self, count: usize, logical: usize, extra: usize) {
        let old = self.rows(logical) - 1;
        if extra == old {
            return;
        }
        if extra == 0 {
            self.continuations.remove(&logical);
        } else {
            self.continuations.insert(logical, extra);
        }
        self.extra = self.extra - old + extra;
        self.revision += 1;
        let mut i = logical + 1;
        while i <= count {
            let sum = self.sums.get(&i).copied().unwrap_or(0) - old + extra;
            if sum == 0 {
                self.sums.remove(&i);
            } else {
                self.sums.insert(i, sum);
            }
            i += i.isolate_lowest_one();
        }
    }

    // Find the logical line containing a visual row and that line's top.
    fn seek(&self, count: usize, row: usize) -> (usize, usize) {
        let mut logical = 0;
        let mut top = 0;
        let mut bit = 1 << count.ilog2();
        while bit != 0 {
            let next = logical + bit;
            if next <= count {
                let end = top + bit + self.sums.get(&next).copied().unwrap_or(0);
                if end <= row {
                    logical = next;
                    top = end;
                }
            }
            bit >>= 1;
        }
        (logical, top)
    }

    fn rows(&self, logical: usize) -> usize {
        1 + self.continuations.get(&logical).copied().unwrap_or(0)
    }

    fn refine(
        &mut self,
        shape: &Shaper,
        deleted: &Deleted,
        window: Range<usize>,
        reverse: bool,
        require_tail: bool,
    ) -> bool {
        if self.exact || window.is_empty() {
            return false;
        }
        let row = if reverse {
            window.end - 1
        } else {
            window.start
        };
        let row = row.min(deleted.count + self.extra - 1);
        let (mut logical, top) = self.seek(deleted.count, row);
        let mut edge = if reverse {
            top + self.rows(logical)
        } else {
            top
        };
        let first = logical;
        let mut lower = window.start;
        let mut upper = window.end;
        let mut forward_growth = false;
        while logical < deleted.count {
            let text = deleted.line(logical);
            let old = self.rows(logical);
            if text.len() > MAX_RUN {
                let total = if old == 1 {
                    shape.deleted_estimate(text)
                } else {
                    old
                };
                let top = if reverse { edge - old } else { edge };
                let start = if reverse && total != old {
                    total.saturating_sub(edge.saturating_sub(lower))
                } else {
                    lower.saturating_sub(top).min(total - 1)
                };
                let previous = self.long_windows.get(&logical);
                let joined = previous.is_some_and(|old| old.anchors(start));
                // A cold middle seek estimates the row number. Once the
                // next window joins it, the byte boundary is still usable.
                let forward = (start == 0 || joined) && !require_tail;
                let end = if reverse && total != old {
                    total.saturating_sub(edge.saturating_sub(upper))
                } else {
                    upper.saturating_sub(top)
                };
                let end = if forward { end } else { end.min(total) };
                let parts = start..end;
                let mut rows = total;
                if !parts.is_empty() {
                    let tail = require_tail && end == total;
                    if previous.is_some_and(|old| !joined || (tail && !old.reaches_end(text))) {
                        self.revision += 1;
                    }
                    let window = LongWindow::measure(
                        shape,
                        text,
                        parts,
                        total,
                        self.long_windows.remove(&logical),
                        tail,
                    );
                    if forward && !window.bytes.is_empty() {
                        rows = if window.reaches_end(text) {
                            window.end()
                        } else {
                            total.max(window.end() + 1)
                        };
                        forward_growth |= rows > old && joined;
                    }
                    self.long_windows.insert(logical, window);
                }
                self.record(deleted.count, logical, rows - 1);
            } else if !self.breaks.contains_key(&logical) {
                let breaks = exact_breaks(shape, text);
                self.record(deleted.count, logical, breaks.len());
                self.breaks.insert(logical, breaks);
            }
            let rows = self.rows(logical);
            if reverse {
                // Keep the remaining window relative to the group's end
                // when a line changes the prefix in either direction.
                edge -= old;
                let shift = |row: usize| (row + rows).saturating_sub(old);
                lower = shift(lower);
                upper = shift(upper);
                if edge <= lower || logical == 0 {
                    break;
                }
                logical -= 1;
            } else {
                edge += rows;
                if edge >= window.end {
                    break;
                }
                logical += 1;
            }
        }
        let measured = first.min(logical)..=first.max(logical);
        self.breaks.retain(|line, _| measured.contains(line));
        self.long_windows.retain(|line, _| measured.contains(line));
        forward_growth
    }
}

fn exact_breaks(shape: &Shaper, text: &str) -> Rc<[usize]> {
    let mut breaks = Vec::new();
    shape.deleted_breaks(text, |at| breaks.push(at));
    breaks.into()
}

struct Anchors<'a> {
    hunks: &'a [AppliedInlineHunk],
    start: usize,
    next: usize,
    eof: bool,
}

impl Anchors<'_> {
    fn owned(&self, position: impl Fn(&AppliedInlineHunk) -> usize) -> &[AppliedInlineHunk] {
        let first = self.hunks.partition_point(|h| position(h) < self.start);
        let count = self.hunks[first..].partition_point(|h| {
            let byte = position(h);
            byte < self.next || self.eof && byte == self.next
        });
        &self.hunks[first..first + count]
    }

    fn before(&self) -> &[AppliedInlineHunk] {
        self.owned(|h| h.current_utf8.start)
    }

    fn after(&self) -> &[AppliedInlineHunk] {
        self.owned(|h| {
            let range = &h.current_utf8;
            range.end - usize::from(!range.is_empty())
        })
    }
}

impl Band {
    fn anchors<'a>(shape: &'a Shaper, first: usize, lines: usize) -> Anchors<'a> {
        let start = shape.text.line_start_offset(first);
        let next = shape.text.line_start_offset(first + lines);
        Anchors {
            hunks: shape
                .review()
                .map_or(&[], |r| r.applied_touching(start..next)),
            start,
            next,
            eof: first + lines == shape.text.lines_len(),
        }
    }

    pub fn measure(
        shape: &Shaper,
        first: usize,
        lines: usize,
        epoch: u64,
        y: f64,
        end: Option<EndAnchor>,
        cache: &mut WrapCache,
    ) -> Self {
        let Some(review) = shape.review() else {
            return Self {
                epoch,
                ..Self::default()
            };
        };
        let anchors = Self::anchors(shape, first, lines);
        let deleted = Deleted::new(review, anchors.before());
        let mut prefix = deleted.count;
        let mut wrap_revision = 0;
        let mut forward_growth = false;
        let suffix = anchors.after().len();
        let step = shape.baseline_row_height();
        if shape.limit.is_finite() && prefix > 0 {
            let wraps = cache
                .0
                .entry(first)
                .or_insert_with(|| WrapIndex::new(shape, &deleted));
            prefix += wraps.extra;
            let height = f64::from(shape.viewport.size.height).max(1.);
            let bottom = prefix as f64 * step;
            let pad = (step * 2.).max(MIN_OVERSCAN);
            // A width change can invalidate the previous prefix. Resolve
            // the end window if the old seek now lies past the deletion.
            let require_tail = end.is_some();
            let (top, reverse) = end.map_or_else(
                || {
                    if y >= bottom {
                        ((bottom - height).max(0.), true)
                    } else {
                        (y, false)
                    }
                },
                |end| {
                    let top = match end {
                        EndAnchor::Group(offset) => {
                            bottom + offset + suffix as f64 * f64::from(ACTION_HEIGHT)
                        }
                        // A reveal can land anywhere from the first source
                        // row to the document's clamped bottom.
                        EndAnchor::Reveal => (bottom - height).max(0.),
                    };
                    (top, true)
                },
            );
            let limit = if require_tail { prefix } else { usize::MAX };
            let window = slots(top - pad..top + height + pad, 0., step, limit);
            forward_growth = wraps.refine(shape, &deleted, window, reverse, require_tail);
            prefix = deleted.count + wraps.extra;
            wrap_revision = wraps.revision;
        }
        Self {
            prefix,
            suffix,
            step,
            epoch,
            wrap_revision,
            forward_growth,
            ..Self::default()
        }
    }

    pub fn extra_rows(&self) -> usize {
        self.prefix + self.suffix
    }

    pub fn prefix_height(&self) -> f64 {
        self.prefix as f64 * self.step
    }

    pub fn extra_height(&self) -> f64 {
        self.prefix_height() + self.suffix_height()
    }

    pub fn suffix_height(&self) -> f64 {
        self.suffix as f64 * f64::from(ACTION_HEIGHT)
    }

    pub fn prefix_rows(&self) -> usize {
        self.prefix
    }

    pub fn forward_growth(&self) -> bool {
        self.forward_growth
    }

    pub fn deleted(&self) -> &[Row] {
        self.deleted.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn actions(&self) -> &[Row] {
        self.actions.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn row_index(&self, source: &Group, row: &Row, top: f64) -> usize {
        match row.kind {
            RowKind::Deleted(_) => (top / self.step).round() as usize,
            RowKind::Actions(_) => {
                self.prefix
                    + source.metrics.rows
                    + ((top - self.prefix_height() - source.metrics.height)
                        / f64::from(ACTION_HEIGHT))
                    .round() as usize
            }
            RowKind::Source => {
                self.prefix + source.skipped + source.rows.partition_point(|r| r.top < row.top)
            }
        }
    }

    pub fn layout(
        &mut self,
        shape: &Shaper,
        source: &Group,
        visible: Range<f64>,
        old: Option<&Self>,
        cache: &WrapCache,
    ) {
        if self.extra_rows() == 0 {
            return;
        }
        let old = old.filter(|old| old.epoch == self.epoch);
        let wraps = cache.0.get(&source.first);
        if let Some(old) = old.filter(|old| {
            old.prefix == self.prefix
                && old.suffix == self.suffix
                && old.wrap_revision == self.wrap_revision
                && old.window.as_ref().is_some_and(|window| {
                    window.start <= visible.start && visible.end <= window.end
                })
        }) {
            self.window = old.window.clone();
            self.deleted = old.deleted.clone();
            self.actions = old.actions.clone();
            return;
        }
        let pad = (self.step * 2.).max(MIN_OVERSCAN);
        let window = visible.start - pad..visible.end + pad;
        let action_top = self.prefix_height() + source.metrics.height;
        let deleted = slots(window.clone(), 0., self.step, self.prefix);
        let actions = slots(
            window.clone(),
            action_top,
            f64::from(ACTION_HEIGHT),
            self.suffix,
        );
        self.window = Some(window);
        if deleted.is_empty() && actions.is_empty() {
            return;
        }
        let Some(review) = shape.review() else { return };
        let anchors = Self::anchors(shape, source.first, source.metrics.lines);
        if !deleted.is_empty() {
            let baseline = Deleted::new(review, anchors.before());
            let mut rows = Vec::with_capacity(deleted.len());
            let (mut logical, mut top) = wraps.map_or((deleted.start, deleted.start), |index| {
                index.seek(baseline.count, deleted.start)
            });
            while top < deleted.end {
                let (hunk, starts, first) = baseline.hunk(logical);
                let line = logical - first;
                let line_start = starts[line];
                let text = deleted_line(hunk, starts, line);
                let total = wraps.map_or(1, |index| index.rows(logical));
                let parts = deleted.start.saturating_sub(top)..(deleted.end - top).min(total);
                let mut emit = |part, bytes: Range<usize>| {
                    let mut row = virtual_row(
                        RowKind::Deleted(hunk.id),
                        anchors.start,
                        source.first,
                        (top + part) as f64 * self.step,
                        self.step as f32,
                        shape.baseline() as f32,
                    );
                    let start = line_start + bytes.start;
                    shape.deleted_ink(&text[bytes], |range, ink, width| {
                        row.pieces.push(Piece {
                            source: start + range.start..start + range.end,
                            x: row.width,
                            width,
                            ink,
                        });
                        row.width += width;
                    });
                    rows.push(row);
                };
                if let Some(index) = wraps.filter(|index| !index.exact && text.len() > MAX_RUN) {
                    let cached = index.long_windows.get(&logical);
                    let measured;
                    let window = if let Some(cached) = cached
                        .filter(|window| window.first <= parts.start && parts.end <= window.end())
                    {
                        cached
                    } else {
                        // Source positioning can move the final viewport
                        // after band measurement (for example on reveal).
                        measured = LongWindow::measure(
                            shape,
                            text,
                            parts.clone(),
                            total,
                            cached.cloned(),
                            parts.end == total,
                        );
                        &measured
                    };
                    let first = parts.start - window.first;
                    for (part, bytes) in parts.zip(window.bytes[first..].iter().cloned()) {
                        emit(part, bytes);
                    }
                } else {
                    let measured;
                    let breaks: &[usize] = match wraps {
                        Some(index) if let Some(breaks) = index.breaks.get(&logical) => breaks,
                        Some(index) if !index.exact => {
                            // A source reveal can move the viewport after
                            // measurement. Compute exact slices even there.
                            measured = exact_breaks(shape, text);
                            &measured
                        }
                        _ => &[],
                    };
                    for part in parts {
                        let start = part.checked_sub(1).map_or(0, |i| breaks[i]);
                        let end = breaks.get(part).copied().unwrap_or(text.len());
                        emit(part, start..end);
                    }
                }
                logical += 1;
                top += total;
            }
            self.deleted = Some(Rc::new(rows));
        }
        if !actions.is_empty() {
            let last = source.first + source.metrics.lines - 1;
            let anchor = line_end(shape.text, last);
            self.actions = Some(Rc::new(
                anchors.after()[actions.clone()]
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        virtual_row(
                            RowKind::Actions(h.id),
                            anchor,
                            last,
                            action_top + (actions.start + i) as f64 * f64::from(ACTION_HEIGHT),
                            ACTION_HEIGHT,
                            18.,
                        )
                    })
                    .collect(),
            ));
        }
    }

    pub fn rebase(&mut self, bytes: isize, lines: isize) {
        for rows in [&mut self.deleted, &mut self.actions].into_iter().flatten() {
            for row in Rc::get_mut(rows).expect("exclusive frame between layouts") {
                row.rebase(bytes, lines);
            }
        }
    }
}

fn slots(window: Range<f64>, base: f64, step: f64, count: usize) -> Range<usize> {
    let start = (((window.start - base) / step).floor() as usize).min(count);
    let end = (((window.end - base) / step).ceil() as usize).min(count);
    start..end
}

fn deleted_line<'a>(h: &'a AppliedInlineHunk, starts: &[usize], line: usize) -> &'a str {
    let stop = starts
        .get(line + 1)
        .copied()
        .unwrap_or(h.baseline_removed.len());
    let text = &h.baseline_removed[starts[line]..stop];
    text.strip_suffix('\n')
        .map_or(text, |text| text.strip_suffix('\r').unwrap_or(text))
}

fn virtual_row(
    kind: RowKind,
    anchor: usize,
    line: usize,
    top: f64,
    height: f32,
    baseline: f32,
) -> Row {
    Row {
        kind,
        source: anchor..anchor,
        lines: line..line + 1,
        pieces: vec![],
        top,
        height,
        baseline,
        width: 0.,
        end_of_line: false,
        labels: Default::default(),
        sign: Default::default(),
        diagnostic: Default::default(),
    }
}
