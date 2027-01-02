//! Review leases track disjoint UTF-8 ranges through committed buffer edits.
use super::*;
use rustc_hash::{FxHashMap, FxHashSet};
use typeditor_core::diff::{MAX_EMPHASIS_BYTES, inline_emphasis};

#[cfg(test)]
mod gutter_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod math_tests;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedInlineHunk {
    pub id: u64,
    pub current_utf8: Range<usize>,
    pub baseline_removed: String,
    pub removed_emphasis: Vec<Range<usize>>,
    pub added_emphasis: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewHunkAction {
    Keep(u64),
    Revert(u64),
    Comment(u64),
}

#[derive(Default)]
pub(super) struct Review {
    applied: Vec<AppliedInlineHunk>,
    deleted: FxHashMap<u64, DeletedLines>,
}

#[derive(Default)]
struct DeletedLines {
    starts: Vec<usize>,
    index: usize,
    prefix: usize,
    current_prefix: usize,
    mismatch: Option<usize>,
}

impl DeletedLines {
    fn new(baseline: &str) -> Self {
        let starts = baseline
            .as_bytes()
            .split_last()
            .map_or_else(Vec::new, |(_, body)| {
                std::iter::once(0)
                    .chain(
                        body.iter()
                            .enumerate()
                            .filter_map(|(i, b)| (*b == b'\n').then_some(i + 1)),
                    )
                    .collect()
            });
        Self {
            starts,
            ..Self::default()
        }
    }

    fn matches(&mut self, hunk: &AppliedInlineHunk, text: &Rope) -> bool {
        let baseline = hunk.baseline_removed.as_bytes();
        let range = &hunk.current_utf8;
        if baseline.len() != range.len() {
            return false;
        }
        // Reuse a known differing byte across edits. Only compare the full
        // range in place when the splice can have restored equality.
        if let Some(i) = self.mismatch
            && text.bytes_at(range.start + i).next() != Some(baseline[i])
        {
            return false;
        }
        let mut at = 0;
        self.mismatch = text.slice(range.clone()).chunks().find_map(|chunk| {
            let old = &baseline[at..at + chunk.len()];
            let start = at;
            at += chunk.len();
            if old == chunk.as_bytes() {
                return None;
            }
            old.iter()
                .zip(chunk.as_bytes())
                .position(|(a, b)| a != b)
                .map(|i| start + i)
        });
        self.mismatch.is_none()
    }
}

impl Review {
    pub(super) fn is_empty(&self) -> bool {
        self.applied.is_empty()
    }

    pub fn applied_by_id(&self, id: u64) -> Option<&AppliedInlineHunk> {
        self.deleted
            .get(&id)
            .map(|lines| &self.applied[lines.index])
    }

    pub fn contains_interior(&self, at: usize) -> bool {
        let end = self.applied.partition_point(|h| h.current_utf8.start < at);
        end.checked_sub(1)
            .is_some_and(|i| at < self.applied[i].current_utf8.end)
    }

    pub(super) fn applied_touching(&self, range: Range<usize>) -> &[AppliedInlineHunk] {
        let start = self
            .applied
            .partition_point(|h| h.current_utf8.end < range.start);
        let end = self
            .applied
            .partition_point(|h| h.current_utf8.start <= range.end);
        &self.applied[start..end.max(start)]
    }

    /// Test a nonempty replacement source without treating adjacent leases as overlap.
    pub(super) fn overlaps(&self, source: &Range<usize>) -> bool {
        let first = self
            .applied
            .partition_point(|h| h.current_utf8.end <= source.start);
        !source.is_empty()
            && self
                .applied
                .get(first)
                .is_some_and(|h| h.current_utf8.start < source.end)
    }

    pub(super) fn deleted_lines(&self, id: u64) -> &[usize] {
        self.deleted.get(&id).map_or(&[], |lines| &lines.starts)
    }

    pub(super) fn deleted_prefix(&self, id: u64) -> usize {
        self.deleted.get(&id).map_or(0, |lines| lines.prefix)
    }

    pub(super) fn applied_in_line(&self, line: Range<usize>) -> bool {
        let start = self
            .applied
            .partition_point(|h| h.current_utf8.end <= line.start);
        let end = self
            .applied
            .partition_point(|h| h.current_utf8.start < line.end);
        let Some(last) = self
            .applied
            .get(end.saturating_sub(1))
            .filter(|_| start < end)
        else {
            return false;
        };
        let first = &self.applied[start];
        let prefix = |id| {
            self.deleted
                .get(&id)
                .map_or(0, |lines| lines.current_prefix)
        };
        prefix(first.id) < prefix(last.id) + usize::from(!last.current_utf8.is_empty())
    }

    fn reindex(&mut self, start: usize) {
        let (mut prefix, mut current_prefix) = start.checked_sub(1).map_or((0, 0), |i| {
            let h = &self.applied[i];
            let lines = &self.deleted[&h.id];
            (
                lines.prefix + lines.starts.len(),
                lines.current_prefix + usize::from(!h.current_utf8.is_empty()),
            )
        });
        for (index, h) in self.applied.iter().enumerate().skip(start) {
            let lines = self.deleted.get_mut(&h.id).expect("indexed review hunk");
            lines.index = index;
            lines.prefix = prefix;
            lines.current_prefix = current_prefix;
            prefix += lines.starts.len();
            current_prefix += usize::from(!h.current_utf8.is_empty());
        }
    }

    pub fn edit(
        &mut self,
        edit: &buffer::EditShift,
        before: &Rope,
        after: &Rope,
        mut removed: impl FnMut(usize),
    ) {
        if edit.gaps.is_empty() || self.applied_touching(edit.removed.clone()).is_empty() {
            if let Some(id) = self.edit_splice(
                edit.removed.clone(),
                edit.inserted,
                before,
                Some(after),
                &mut removed,
            ) {
                self.refresh(id, after);
            }
            return;
        }

        let first = self
            .applied
            .partition_point(|h| h.current_utf8.end < edit.removed.start);
        let affected = &mut self.applied[first..];
        if affected
            .iter()
            .all(|h| !h.current_utf8.is_empty() && edit.projected_range(&h.current_utf8).is_some())
        {
            for h in affected {
                let rebased = edit.range(&mut h.current_utf8);
                debug_assert!(rebased);
            }
            return;
        }

        // Apply sparse changes from right to left. All newly included plain
        // bytes still use the original coordinates, and emphasis can wait
        // until ranges are in the final rope.
        let mut changed = FxHashSet::default();
        let suffix = before.len() - edit.removed.end;
        let mut current_len = before.len();
        let mut old_end = edit.removed.end;
        let mut new_end = edit.removed.start + edit.inserted;
        let gaps = edit.gaps.iter().rev().map(|gap| {
            if edit.undo {
                (gap.after, gap.before, gap.len)
            } else {
                (gap.before, gap.after, gap.len)
            }
        });
        for (old, new, len) in
            gaps.chain(std::iter::once((edit.removed.start, edit.removed.start, 0)))
        {
            let range = old + len..old_end;
            let replacement = new + len..new_end;
            if range.len() != replacement.len()
                || !before
                    .bytes_at(range.start)
                    .take(range.len())
                    .eq(after.bytes_at(replacement.start).take(replacement.len()))
            {
                let suffix_start = current_len - suffix;
                current_len = current_len - range.len() + replacement.len();
                if let Some(id) =
                    self.edit_splice(range, replacement.len(), before, None, &mut |at| {
                        // The enclosing projection edit already forgets its rows.
                        if at <= edit.removed.start {
                            removed(at);
                        } else if at >= suffix_start {
                            removed(edit.removed.end + at - suffix_start);
                        }
                    })
                {
                    changed.insert(id);
                }
            }
            old_end = old;
            new_end = new;
        }
        for id in changed {
            self.refresh(id, after);
        }
    }

    fn edit_splice(
        &mut self,
        source: Range<usize>,
        inserted: usize,
        before: &Rope,
        after: Option<&Rope>,
        removed: &mut impl FnMut(usize),
    ) -> Option<u64> {
        let (first, end) = if source.is_empty() {
            let at = source.start;
            let first = self.applied.partition_point(|h| {
                let r = &h.current_utf8;
                r.end < at || (r.end == at && !r.is_empty())
            });
            let end = self.applied.partition_point(|h| {
                let r = &h.current_utf8;
                r.start < at || (r.start == at && r.is_empty())
            });
            (first, end)
        } else {
            (
                self.applied
                    .partition_point(|h| h.current_utf8.end <= source.start),
                self.applied
                    .partition_point(|h| h.current_utf8.start < source.end),
            )
        };
        if source.len() != inserted {
            for h in &mut self.applied[end..] {
                let r = &mut h.current_utf8;
                r.start = r.start - source.len() + inserted;
                r.end = r.end - source.len() + inserted;
            }
        }
        if let Some(after) = after
            && end == first + 1
        {
            let h = &mut self.applied[first];
            let old = h.current_utf8.clone();
            if old.start < source.start && source.end < old.end {
                // Both endpoint rows survive as source. Projection rebases
                // them with the splice, retaining their measured review rows.
                h.current_utf8.end = old.end - source.len() + inserted;
                let id = h.id;
                if self.refresh(id, after) {
                    removed(old.start);
                    let last = last_byte(&old);
                    if last != old.start {
                        removed(last);
                    }
                }
                return None;
            }
        }

        let mut changed = None;
        if first < end {
            for h in &self.applied[first..end] {
                let start = h.current_utf8.start;
                let last = last_byte(&h.current_utf8);
                removed(start);
                if last != start {
                    removed(last);
                }
            }
            let start = source.start.min(self.applied[first].current_utf8.start);
            let old_end = source.end.max(self.applied[end - 1].current_utf8.end);
            let range = start..old_end - source.len() + inserted;
            let id = self.applied[first].id;
            let expanded = first + 1 != end
                || start < self.applied[first].current_utf8.start
                || old_end > self.applied[first].current_utf8.end;
            let was_empty = self.applied[first].current_utf8.is_empty();
            if expanded {
                // Only ordinary source bytes newly included by the replacement
                // come from the old rope. Reviewed bytes use their baselines.
                let mut baseline = String::new();
                let mut at = start;
                for h in &self.applied[first..end] {
                    if at < h.current_utf8.start {
                        baseline.extend(before.slice(at..h.current_utf8.start).chunks());
                    }
                    baseline.push_str(&h.baseline_removed);
                    at = h.current_utf8.end;
                }
                if at < old_end {
                    baseline.extend(before.slice(at..old_end).chunks());
                }
                self.applied[first].baseline_removed = baseline;
                self.rebuild(first, end);
            }

            let is_empty = range.is_empty();
            let h = &mut self.applied[first];
            h.current_utf8 = range;
            if is_empty && h.baseline_removed.is_empty() {
                self.applied.remove(first);
                self.deleted.remove(&id);
                self.reindex(first);
            } else {
                changed = Some(id);
                if expanded || was_empty != is_empty {
                    self.reindex(first);
                }
            }
        }

        // A deletion can bring independently anchored baselines together,
        // including when the deleted gap belongs to neither review.
        if inserted == 0 && !source.is_empty() {
            let at = source.start;
            let first = self.applied.partition_point(|h| h.current_utf8.start < at);
            let end = self.applied.partition_point(|h| h.current_utf8.end <= at);
            if first + 1 < end {
                removed(source.start);
                removed(source.end);
                let (head, tail) = self.applied[first..end]
                    .split_first_mut()
                    .expect("collapsed anchors");
                for h in tail {
                    head.baseline_removed.push_str(&h.baseline_removed);
                }
                let id = head.id;
                self.rebuild(first, end);
                self.reindex(first);
                return Some(id);
            }
        }
        changed
    }

    fn rebuild(&mut self, first: usize, end: usize) {
        let h = &self.applied[first];
        self.deleted
            .insert(h.id, DeletedLines::new(&h.baseline_removed));
        for h in self.applied.drain(first + 1..end) {
            self.deleted.remove(&h.id);
        }
    }

    /// Returns whether the current text restored the baseline.
    fn refresh(&mut self, id: u64, after: &Rope) -> bool {
        let Some(lines) = self.deleted.get_mut(&id) else {
            return false;
        };
        let index = lines.index;
        let h = &mut self.applied[index];
        if lines.matches(h, after) {
            self.applied.remove(index);
            self.deleted.remove(&id);
            self.reindex(index);
            return true;
        }
        (h.removed_emphasis, h.added_emphasis) = if h
            .baseline_removed
            .len()
            .saturating_add(h.current_utf8.len())
            <= MAX_EMPHASIS_BYTES
        {
            let slice = after.slice(h.current_utf8.clone());
            if let Some(added) = slice.as_str() {
                inline_emphasis(&h.baseline_removed, added)
            } else {
                inline_emphasis(&h.baseline_removed, &slice.to_string())
            }
        } else {
            (Vec::new(), Vec::new())
        };
        false
    }
}

fn last_byte(range: &Range<usize>) -> usize {
    range.end - usize::from(!range.is_empty())
}

fn forget_applied_anchors(
    projection: &mut projection::SourceProjection,
    text: &Rope,
    hunks: &[AppliedInlineHunk],
) {
    // Only the endpoints can change geometry: deleted rows attach at the start
    // and actions at the end. Gutter painting selects the current color from
    // the label cache on every visible row, including retained interior rows.
    let mut previous = None;
    for h in hunks {
        for at in [h.current_utf8.start, last_byte(&h.current_utf8)] {
            let line = text.offset_to_point(at).row;
            if previous != Some(line) {
                projection.forget_review(text, at);
                previous = Some(line);
            }
        }
    }
    projection.replacements_changed();
}

fn validate_emphasis(
    ranges: &mut Vec<Range<usize>>,
    len: usize,
    is_boundary: impl Fn(usize) -> bool,
) {
    let mut end = 0;
    ranges.retain(|r| {
        if r.start < end
            || r.start >= r.end
            || r.end > len
            || !is_boundary(r.start)
            || !is_boundary(r.end)
        {
            return false;
        }
        end = r.end;
        true
    });
}

impl EditorView {
    /// Show a review of committed edits. The overlay is suspended while the
    /// platform owns an IME composition.
    pub fn set_applied_diff(
        &mut self,
        mut hunks: Vec<AppliedInlineHunk>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        hunks.sort_by_key(|h| (h.current_utf8.start, h.current_utf8.end));
        if self.review.applied == hunks {
            return;
        }
        let mut deleted = FxHashMap::default();
        let mut previous = None;
        hunks.retain_mut(|h| {
            let r = &h.current_utf8;
            if r.start > r.end
                || !text::valid(&self.committed, r.start)
                || !text::valid(&self.committed, r.end)
                || previous
                    .is_some_and(|(start, end)| end > r.start || (start == r.start && r.is_empty()))
                || deleted.contains_key(&h.id)
            {
                return false;
            }
            let mut lines = DeletedLines::default();
            if lines.matches(h, &self.committed) {
                return false;
            }
            lines.starts = DeletedLines::new(&h.baseline_removed).starts;
            validate_emphasis(&mut h.removed_emphasis, h.baseline_removed.len(), |at| {
                h.baseline_removed.is_char_boundary(at)
            });
            validate_emphasis(&mut h.added_emphasis, r.len(), |at| {
                text::valid(&self.committed, r.start + at)
            });
            previous = Some((r.start, r.end));
            deleted.insert(h.id, lines);
            true
        });
        if self.review.applied == hunks {
            return;
        }
        if self.projection.scroll_metrics().0 == 0. {
            self.projection.scroll(0., 0.);
        }
        forget_applied_anchors(&mut self.projection, &self.committed, &self.review.applied);
        forget_applied_anchors(&mut self.projection, &self.committed, &hunks);
        self.review = Review {
            applied: hunks,
            deleted,
        };
        self.review.reindex(0);
        cx.notify();
    }

    /// Pending applied leases, ordered by their current committed byte range.
    pub fn applied_diff_hunks(&self) -> &[AppliedInlineHunk] {
        &self.review.applied
    }

    /// Resolve or comment on a live applied lease. A successful action emits
    /// one review event. Revert also creates an undoable committed edit.
    pub fn review_hunk_action(
        &mut self,
        action: ReviewHunkAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing {
            return false;
        }
        let id = match action {
            ReviewHunkAction::Keep(id)
            | ReviewHunkAction::Revert(id)
            | ReviewHunkAction::Comment(id) => id,
        };
        let Some(i) = self.review.deleted.get(&id).map(|lines| lines.index) else {
            return false;
        };
        match action {
            ReviewHunkAction::Keep(_) => {
                let h = self.review.applied.remove(i);
                self.review.deleted.remove(&id);
                self.review.reindex(i);
                forget_applied_anchors(
                    &mut self.projection,
                    &self.committed,
                    std::slice::from_ref(&h),
                );
                cx.notify();
            }
            ReviewHunkAction::Revert(_) => {
                let h = &self.review.applied[i];
                let range = h.current_utf8.clone();
                let baseline = h.baseline_removed.clone();
                if !self.replace(range, &baseline, None, window, cx) {
                    return false;
                }
            }
            ReviewHunkAction::Comment(_) => {}
        }
        cx.emit(action);
        true
    }

    /// Drop all applied overlays and emit one Keep event per lease in source order.
    pub fn keep_all_applied_diff(&mut self, _: &mut Window, cx: &mut Context<Self>) -> usize {
        if self.ime.composing || self.review.applied.is_empty() {
            return 0;
        }
        let hunks = std::mem::take(&mut self.review.applied);
        self.review.deleted.clear();
        forget_applied_anchors(&mut self.projection, &self.committed, &hunks);
        cx.notify();
        let count = hunks.len();
        for h in hunks {
            cx.emit(ReviewHunkAction::Keep(h.id));
        }
        count
    }

    /// Restore all applied baselines as one history entry and emit Revert for
    /// each lease in source order once the replacements have committed.
    pub fn revert_all_applied_diff(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let count = self.review.applied.len();
        if self.ime.composing || count == 0 || self.rev.0.checked_add(count as u64).is_none() {
            return 0;
        }
        let mut review = std::mem::take(&mut self.review);
        forget_applied_anchors(&mut self.projection, &self.committed, &review.applied);
        let edits: Vec<_> = review
            .applied
            .iter_mut()
            .map(|h| {
                (
                    h.current_utf8.clone(),
                    std::mem::take(&mut h.baseline_removed),
                )
            })
            .collect();
        if !self.replace_many(&edits, window, cx) {
            for (h, (_, baseline)) in review.applied.iter_mut().zip(edits) {
                h.baseline_removed = baseline;
            }
            self.review = review;
            cx.notify();
            return 0;
        }
        cx.notify();
        for h in review.applied {
            cx.emit(ReviewHunkAction::Revert(h.id));
        }
        count
    }

    /// Select the next or previous lease in the active review, wrapping at the ends.
    pub fn jump_to_next_review_hunk(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing {
            return false;
        }
        let caret = self.selection.head_utf8;
        let hunks = &self.review.applied;
        let hunk = if forward {
            let i = hunks.partition_point(|h| h.current_utf8.start <= caret);
            hunks.get(i).or_else(|| hunks.first())
        } else {
            let i = hunks.partition_point(|h| h.current_utf8.start < caret);
            i.checked_sub(1)
                .and_then(|i| hunks.get(i))
                .or_else(|| hunks.last())
        };
        let Some(hunk) = hunk else {
            return false;
        };
        self.select_range(hunk.current_utf8.clone(), window, cx);
        true
    }
}
