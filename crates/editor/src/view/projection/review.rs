//! A baseline line has one fixed-height row. The index belongs to review
//! data, so layout can seek into a deletion without walking its text.
use super::{Group, Piece, Row, RowKind, Shaper};
use crate::view::{AppliedInlineHunk, RopeExt, text::line_end};
use std::{ops::Range, rc::Rc};

const ACTION_HEIGHT: f32 = 26.;

#[derive(Default)]
pub(super) struct Band {
    prefix: usize,
    suffix: usize,
    step: f64,
    epoch: u64,
    window: Option<Range<f64>>,
    deleted: Option<Rc<Vec<Row>>>,
    actions: Option<Rc<Vec<Row>>>,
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
        previous: Option<&Self>,
    ) -> Self {
        if let Some(old) = previous.filter(|b| b.epoch == epoch) {
            return Self {
                prefix: old.prefix,
                suffix: old.suffix,
                step: old.step,
                epoch,
                ..Self::default()
            };
        }
        let Some(review) = shape.review() else {
            return Self {
                epoch,
                ..Self::default()
            };
        };
        let anchors = Self::anchors(shape, first, lines);
        let before = anchors.before();
        let prefix = before
            .first()
            .zip(before.last())
            .map_or(0, |(first, last)| {
                review.deleted_prefix(last.id) + review.deleted_lines(last.id).len()
                    - review.deleted_prefix(first.id)
            });
        Self {
            prefix,
            suffix: anchors.after().len(),
            step: shape.baseline_row_height(),
            epoch,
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
        self.prefix_height() + self.suffix as f64 * f64::from(ACTION_HEIGHT)
    }

    pub fn prefix_rows(&self) -> usize {
        self.prefix
    }

    pub fn deleted(&self) -> &[Row] {
        self.deleted.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn actions(&self) -> &[Row] {
        self.actions.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn row_index(&self, source: &Group, row: &Row, top: f64) -> usize {
        match row.kind {
            RowKind::Deleted => (top / self.step).round() as usize,
            RowKind::Actions(_) if top >= self.prefix_height() + source.metrics.height => {
                self.prefix
                    + source.metrics.rows
                    + ((top - self.prefix_height() - source.metrics.height)
                        / f64::from(ACTION_HEIGHT))
                    .round() as usize
            }
            _ => self.prefix + source.skipped + source.rows.partition_point(|r| r.top < row.top),
        }
    }

    pub fn layout(
        &mut self,
        shape: &Shaper,
        source: &Group,
        visible: Range<f64>,
        old: Option<&Self>,
    ) {
        if self.extra_rows() == 0 {
            return;
        }
        if let Some(old) = old.filter(|old| {
            old.epoch == self.epoch
                && old.window.as_ref().is_some_and(|window| {
                    window.start <= visible.start && visible.end <= window.end
                })
        }) {
            self.window = old.window.clone();
            self.deleted = old.deleted.clone();
            self.actions = old.actions.clone();
            return;
        }
        let pad = self.step.max(f64::from(ACTION_HEIGHT)) * 2.;
        let window = visible.start - pad..visible.end + pad;
        let slot_range = |base: f64, step: f64, count: usize| {
            let start = (((window.start - base) / step).floor() as usize).min(count);
            let end = (((window.end - base) / step).ceil() as usize).min(count);
            start..end
        };
        let action_top = self.prefix_height() + source.metrics.height;
        let deleted = slot_range(0., self.step, self.prefix);
        let actions = slot_range(action_top, f64::from(ACTION_HEIGHT), self.suffix);
        self.window = Some(window);
        if deleted.is_empty() && actions.is_empty() {
            return;
        }
        let Some(review) = shape.review() else { return };
        let anchors = Self::anchors(shape, source.first, source.metrics.lines);
        if !deleted.is_empty() {
            let hunks = anchors.before();
            let base = review.deleted_prefix(hunks[0].id);
            let mut rows = Vec::with_capacity(deleted.len());
            let mut at = deleted.start;
            while at < deleted.end {
                let i = hunks.partition_point(|h| {
                    review.deleted_prefix(h.id) + review.deleted_lines(h.id).len() <= base + at
                });
                let h = &hunks[i];
                let starts = review.deleted_lines(h.id);
                let index = review.deleted_prefix(h.id) - base;
                let lo = at - index;
                let hi = (deleted.end - index).min(starts.len());
                for i in lo..hi {
                    let start = starts[i];
                    let stop = starts
                        .get(i + 1)
                        .copied()
                        .unwrap_or(h.baseline_removed.len());
                    let text = &h.baseline_removed[start..stop];
                    let text = text
                        .strip_suffix('\n')
                        .map_or(text, |text| text.strip_suffix('\r').unwrap_or(text));
                    let mut row = virtual_row(
                        RowKind::Deleted,
                        anchors.start,
                        source.first,
                        (index + i) as f64 * self.step,
                        self.step as f32,
                        shape.baseline() as f32,
                    );
                    if !text.is_empty() {
                        let (ink, width) = shape.deleted_ink(text);
                        row.width = width;
                        row.pieces.push(Piece {
                            source: row.source.clone(),
                            x: 0.,
                            width: row.width,
                            ink,
                        });
                    }
                    rows.push(row);
                }
                at = index + hi;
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
