//! Suggestions are leases on disjoint UTF-8 source ranges. Only acceptance
//! crosses the ordinary edit/undo boundary.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineDiffHunk {
    pub id: u64,
    pub replace_utf8: Range<usize>,
    pub inserted: String,
}

#[derive(Default)]
pub(super) struct Review(pub Vec<InlineDiffHunk>);

impl Review {
    pub fn touching(&self, range: Range<usize>) -> &[InlineDiffHunk] {
        let i = self.0.partition_point(|h| h.replace_utf8.end < range.start);
        let j = self
            .0
            .partition_point(|h| h.replace_utf8.start <= range.end);
        &self.0[i..j.max(i)]
    }

    // Drop proposals that conflict with edits and translate unaffected suffixes.
    pub fn edit(&mut self, old: Range<usize>, len: usize, mut removed: impl FnMut(usize)) {
        self.0.retain_mut(|h| {
            let r = &mut h.replace_utf8;
            if r.start == r.end && r.start == old.start {
                removed(r.start);
                return false;
            }
            if r.end <= old.start {
                return true;
            }
            if r.start < old.end {
                removed(r.end - usize::from(r.start != r.end));
                return false;
            }
            r.start = r.start - old.len() + len;
            r.end = r.end - old.len() + len;
            true
        });
    }
}

impl EditorView {
    pub fn set_inline_diff(&mut self, mut hunks: Vec<InlineDiffHunk>, cx: &mut Context<Self>) {
        hunks.sort_by_key(|h| (h.replace_utf8.start, h.replace_utf8.end));
        let mut ids = rustc_hash::FxHashSet::default();
        let mut previous = None;
        hunks.retain(|h| {
            let r = &h.replace_utf8;
            if r.start > r.end
                || !text::valid(&self.committed, r.start)
                || !text::valid(&self.committed, r.end)
                || previous.is_some_and(|(start, end)| start == r.start || end > r.start)
                || self.committed.slice(r.clone()) == h.inserted.as_str()
                || !ids.insert(h.id)
            {
                return false;
            }
            previous = Some((r.start, r.end));
            true
        });
        self.review = Review(hunks);
        self.chrome.action_hover = None;
        self.projection.invalidate();
        cx.notify();
    }
    /// Pending review anchors in source order, adjusted for accepted edits.
    pub fn inline_diff_hunks(&self) -> &[InlineDiffHunk] {
        &self.review.0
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
        let Some(h) = self.review.0.iter().find(|h| h.id == hunk_id).cloned() else {
            return false;
        };
        self.replace(h.replace_utf8, &h.inserted, None, window, cx)
    }
    pub fn reject_diff_hunk(&mut self, hunk_id: u64, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.review.0.iter().position(|h| h.id == hunk_id) else {
            return false;
        };
        self.review.0.remove(i);
        self.chrome.action_hover = None;
        self.projection.invalidate();
        cx.notify();
        true
    }
    pub fn accept_all_diff_hunks(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let count = self.inline_diff_count();
        let Some(first) = self.review.0.first() else {
            return 0;
        };
        let start = first.replace_utf8.start;
        let mut pos = start;
        let mut value = String::new();
        for h in &self.review.0 {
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
        if !self.review.0.is_empty() {
            self.review.0.clear();
            self.chrome.action_hover = None;
            self.projection.invalidate();
            cx.notify();
        }
    }
}
