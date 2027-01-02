//! Review leases track disjoint UTF-8 ranges through committed buffer edits.
use super::*;
use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
mod gutter_tests;
#[cfg(test)]
mod math_tests;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineDiffHunk {
    pub id: u64,
    pub replace_utf8: Range<usize>,
    pub inserted: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedInlineHunk {
    pub id: u64,
    pub current_utf8: Range<usize>,
    pub baseline_removed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewHunkAction {
    Keep(u64),
    Revert(u64),
    Comment(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviewControl {
    Accept(u64),
    Reject(u64),
    Applied(ReviewHunkAction),
}

#[derive(Default)]
pub(super) struct Review {
    proposed: Vec<InlineDiffHunk>,
    applied: Vec<AppliedInlineHunk>,
    deleted: FxHashMap<u64, DeletedLines>,
}

#[derive(Default)]
struct DeletedLines {
    starts: Vec<usize>,
    prefix: usize,
    current_prefix: usize,
}

impl Review {
    pub(super) fn is_empty(&self) -> bool {
        self.proposed.is_empty() && self.applied.is_empty()
    }

    pub fn touching(&self, range: Range<usize>) -> &[InlineDiffHunk] {
        touching(&self.proposed, range, |h| &h.replace_utf8)
    }

    pub(super) fn applied_touching(&self, range: Range<usize>) -> &[AppliedInlineHunk] {
        touching(&self.applied, range, |h| &h.current_utf8)
    }

    /// Test a nonempty replacement source without treating adjacent leases as overlap.
    pub(super) fn overlaps(&self, source: &Range<usize>) -> bool {
        fn intersects<T>(
            hunks: &[T],
            source: &Range<usize>,
            range: impl Fn(&T) -> &Range<usize>,
        ) -> bool {
            let first = hunks.partition_point(|h| range(h).end <= source.start);
            hunks
                .get(first)
                .is_some_and(|h| range(h).start < source.end)
        }

        !source.is_empty()
            && (intersects(&self.proposed, source, |h| &h.replace_utf8)
                || intersects(&self.applied, source, |h| &h.current_utf8))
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

    fn reindex_deleted_prefixes(&mut self) {
        let mut prefix = 0;
        let mut current_prefix = 0;
        for h in &self.applied {
            if let Some(lines) = self.deleted.get_mut(&h.id) {
                lines.prefix = prefix;
                lines.current_prefix = current_prefix;
                prefix += lines.starts.len();
                current_prefix += usize::from(!h.current_utf8.is_empty());
            }
        }
    }

    pub fn edit(&mut self, edit: &buffer::EditShift, mut removed: impl FnMut(usize)) {
        self.proposed.retain_mut(|h| {
            let r = &mut h.replace_utf8;
            let last = last_byte(r);
            if !rebase(r, edit) {
                removed(last);
                return false;
            }
            true
        });
        let len = self.applied.len();
        self.applied.retain_mut(|h| {
            let r = &mut h.current_utf8;
            let (start, last) = (r.start, last_byte(r));
            if !rebase(r, edit) {
                self.deleted.remove(&h.id);
                removed(start);
                if last != start {
                    removed(last);
                }
                return false;
            }
            true
        });
        if self.applied.len() != len {
            self.reindex_deleted_prefixes();
        }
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
                projection.forget_proposal(text, at);
                previous = Some(line);
            }
        }
    }
    projection.replacements_changed();
}

fn rebase(range: &mut Range<usize>, edit: &buffer::EditShift) -> bool {
    !(range.start == range.end && range.start == edit.removed.start) && edit.range(range)
}

fn touching<T>(hunks: &[T], range: Range<usize>, source: impl Fn(&T) -> &Range<usize>) -> &[T] {
    let start = hunks.partition_point(|h| source(h).end < range.start);
    let end = hunks.partition_point(|h| source(h).start <= range.end);
    &hunks[start..end.max(start)]
}

fn validate<T>(
    hunks: &mut Vec<T>,
    committed: &Rope,
    parts: impl Fn(&T) -> (u64, &Range<usize>, &str),
) {
    hunks.sort_by_key(|h| {
        let (_, r, _) = parts(h);
        (r.start, r.end)
    });
    let mut ids = FxHashSet::default();
    let mut previous = None;
    hunks.retain(|h| {
        let (id, r, replacement) = parts(h);
        if r.start > r.end
            || !text::valid(committed, r.start)
            || !text::valid(committed, r.end)
            || previous.is_some_and(|(start, end)| start == r.start || end > r.start)
            || committed.slice(r.clone()) == replacement
            || !ids.insert(id)
        {
            return false;
        }
        previous = Some((r.start, r.end));
        true
    });
}

impl EditorView {
    pub fn set_inline_diff(&mut self, mut hunks: Vec<InlineDiffHunk>, cx: &mut Context<Self>) {
        validate(&mut hunks, &self.committed, |h| {
            (h.id, &h.replace_utf8, &h.inserted)
        });
        self.review = Review {
            proposed: hunks,
            ..Review::default()
        };
        self.chrome.action_hover = None;
        self.projection.invalidate();
        cx.notify();
    }

    /// Show a review of already-committed edits. This replaces the proposed
    /// review and discards invalid, overlapping, duplicate and no-op leases.
    /// The overlay is suspended while the platform owns an IME composition.
    pub fn set_applied_diff(
        &mut self,
        mut hunks: Vec<AppliedInlineHunk>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        validate(&mut hunks, &self.committed, |h| {
            (h.id, &h.current_utf8, &h.baseline_removed)
        });
        if self.review.proposed.is_empty() && self.review.applied == hunks {
            return;
        }
        if self.projection.scroll_metrics().0 == 0. {
            self.projection.scroll(0., 0.);
        }
        let mut prefix = 0;
        let mut current_prefix = 0;
        let deleted = hunks
            .iter()
            .map(|h| {
                let bytes = h.baseline_removed.as_bytes();
                let starts: Vec<_> = if let Some((_, body)) = bytes.split_last() {
                    std::iter::once(0)
                        .chain(
                            body.iter()
                                .enumerate()
                                .filter_map(|(i, byte)| (*byte == b'\n').then_some(i + 1)),
                        )
                        .collect()
                } else {
                    Vec::new()
                };
                let lines = DeletedLines {
                    prefix,
                    starts,
                    current_prefix,
                };
                prefix += lines.starts.len();
                current_prefix += usize::from(!h.current_utf8.is_empty());
                (h.id, lines)
            })
            .collect();
        if self.review.proposed.is_empty() {
            forget_applied_anchors(&mut self.projection, &self.committed, &self.review.applied);
            forget_applied_anchors(&mut self.projection, &self.committed, &hunks);
        } else {
            self.projection.invalidate();
        }
        self.review = Review {
            applied: hunks,
            deleted,
            ..Review::default()
        };
        self.chrome.action_hover = None;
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
        let Some(i) = self.review.applied.iter().position(|h| h.id == id) else {
            return false;
        };
        match action {
            ReviewHunkAction::Keep(_) => {
                let h = self.review.applied.remove(i);
                self.review.deleted.remove(&id);
                self.review.reindex_deleted_prefixes();
                self.chrome.action_hover = None;
                forget_applied_anchors(
                    &mut self.projection,
                    &self.committed,
                    std::slice::from_ref(&h),
                );
                cx.notify();
            }
            ReviewHunkAction::Revert(_) => {
                let h = &mut self.review.applied[i];
                let range = h.current_utf8.clone();
                let baseline = std::mem::take(&mut h.baseline_removed);
                if !self.replace(range, &baseline, None, window, cx) {
                    self.review.applied[i].baseline_removed = baseline;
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
        self.chrome.action_hover = None;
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
        let mut hunks = std::mem::take(&mut self.review.applied);
        forget_applied_anchors(&mut self.projection, &self.committed, &hunks);
        let edits: Vec<_> = hunks
            .iter_mut()
            .map(|h| {
                (
                    h.current_utf8.clone(),
                    std::mem::take(&mut h.baseline_removed),
                )
            })
            .collect();
        if !self.replace_many(&edits, window, cx) {
            for (h, (_, baseline)) in hunks.iter_mut().zip(edits) {
                h.baseline_removed = baseline;
            }
            self.review.applied = hunks;
            cx.notify();
            return 0;
        }
        self.review.deleted.clear();
        self.chrome.action_hover = None;
        cx.notify();
        for h in hunks {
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
        fn next<T>(
            hunks: &[T],
            caret: usize,
            forward: bool,
            range: impl Fn(&T) -> &Range<usize>,
        ) -> Option<Range<usize>> {
            let h = if forward {
                let i = hunks.partition_point(|h| range(h).start <= caret);
                hunks.get(i).or_else(|| hunks.first())
            } else {
                let i = hunks.partition_point(|h| range(h).start < caret);
                i.checked_sub(1)
                    .and_then(|i| hunks.get(i))
                    .or_else(|| hunks.last())
            };
            h.map(|h| range(h).clone())
        }
        if self.ime.composing {
            return false;
        }
        let caret = self.selection.head_utf8;
        let Some(range) = next(&self.review.applied, caret, forward, |h| &h.current_utf8)
            .or_else(|| next(&self.review.proposed, caret, forward, |h| &h.replace_utf8))
        else {
            return false;
        };
        self.select_range(range, window, cx);
        true
    }

    /// Pending review anchors in source order, adjusted for accepted edits.
    pub fn inline_diff_hunks(&self) -> &[InlineDiffHunk] {
        &self.review.proposed
    }

    pub fn inline_diff_count(&self) -> usize {
        self.inline_diff_hunks().len()
    }
    pub fn accept_diff_hunk(
        &mut self,
        hunk_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(h) = self
            .review
            .proposed
            .iter()
            .find(|h| h.id == hunk_id)
            .cloned()
        else {
            return false;
        };
        self.replace(h.replace_utf8, &h.inserted, None, window, cx)
    }
    pub fn reject_diff_hunk(&mut self, hunk_id: u64, cx: &mut Context<Self>) -> bool {
        if self.ime.composing {
            return false;
        }
        let Some(i) = self.review.proposed.iter().position(|h| h.id == hunk_id) else {
            return false;
        };
        self.review.proposed.remove(i);
        self.chrome.action_hover = None;
        self.projection.invalidate();
        cx.notify();
        true
    }
    pub fn accept_all_diff_hunks(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let count = self.inline_diff_count();
        let Some(first) = self.review.proposed.first() else {
            return 0;
        };
        let start = first.replace_utf8.start;
        let mut pos = start;
        let mut value = String::new();
        for h in &self.review.proposed {
            value.extend(self.committed.slice(pos..h.replace_utf8.start).chunks());
            value.push_str(&h.inserted);
            pos = h.replace_utf8.end;
        }
        if !self.replace(start..pos, &value, None, window, cx) {
            return 0;
        }
        self.reject_all_diff_hunks(cx);
        count
    }
    pub fn reject_all_diff_hunks(&mut self, cx: &mut Context<Self>) {
        if !self.ime.composing && !self.review.proposed.is_empty() {
            self.review.proposed.clear();
            self.chrome.action_hover = None;
            self.projection.invalidate();
            cx.notify();
        }
    }
}
