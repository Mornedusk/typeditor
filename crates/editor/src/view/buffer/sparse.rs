//! Sparse transactions retain only the bytes actually removed or inserted.
use super::*;

struct Splice {
    before: usize,
    after: usize,
    removed: Arc<str>,
    inserted: Arc<str>,
}

impl Splice {
    fn parts(&self, undo: bool) -> (Range<usize>, &Arc<str>) {
        if undo {
            (self.after..self.after + self.inserted.len(), &self.removed)
        } else {
            (
                self.before..self.before + self.removed.len(),
                &self.inserted,
            )
        }
    }
}

#[derive(Clone)]
pub(super) struct Change {
    splices: Arc<[Splice]>,
    before: Ends,
    after: Ends,
}

impl Change {
    fn prepare<'a>(
        old: &Rope,
        before: Ends,
        edits: impl IntoIterator<Item = (Range<usize>, &'a str)>,
    ) -> Option<Self> {
        let mut previous_end = 0;
        let mut old_end = 0;
        let mut new_end = 0;
        let mut splices = Vec::new();
        for (range, inserted) in edits {
            if range.start < previous_end
                || range.start > range.end
                || !text::valid(old, range.start)
                || !text::valid(old, range.end)
            {
                return None;
            }
            previous_end = range.end;
            let removed = old.slice(range.clone());
            if removed == inserted {
                continue;
            }
            let after = new_end + (range.start - old_end);
            new_end = after + inserted.len();
            old_end = range.end;
            splices.push(Splice {
                before: range.start,
                after,
                removed: removed.to_string().into(),
                inserted: inserted.into(),
            });
        }
        let mut change = Self {
            splices: splices.into(),
            before,
            after: before,
        };
        change.after = (change.map(before.0), change.map(before.1));
        Some(change)
    }

    pub(super) fn weight(&self) -> usize {
        std::mem::size_of_val(self.splices.as_ref())
            + self
                .splices
                .iter()
                .map(|splice| splice.removed.len() + splice.inserted.len())
                .sum::<usize>()
    }

    fn map(&self, at: usize) -> usize {
        // Source edits are applied back to front. Both a caret and a row
        // anchor follow the original bytes at an insertion boundary.
        self.splices.iter().rev().fold(at, |at, splice| {
            let (range, inserted) = splice.parts(false);
            map_point(at, &range, inserted.len())
        })
    }

    fn apply(&self, old: &Rope, undo: bool) -> Option<Vec<Rope>> {
        let mut next = old.clone();
        let mut snapshots = Vec::with_capacity(self.splices.len());
        for splice in self.splices.iter().rev() {
            let (range, inserted) = splice.parts(undo);
            next.try_remove(range.clone()).ok()?;
            next.try_insert(range.start, inserted).ok()?;
            snapshots.push(next.clone());
        }
        Some(snapshots)
    }
}

fn map_point(at: usize, range: &Range<usize>, inserted: usize) -> usize {
    if at >= range.end {
        at - range.len() + inserted
    } else if at <= range.start {
        at
    } else {
        range.start + inserted
    }
}

impl EditorView {
    /// Apply a disk update in coordinates from the current committed rope.
    /// The edits must be sorted and disjoint and the revision must advance
    /// whenever the text changes. Returns true only for a text change.
    /// The disk already owns the revision, so no Committed event is sent.
    pub fn apply_external_reload(
        &mut self,
        rev: FileRev,
        edits: &[(Range<usize>, String)],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if edits.is_empty() {
            self.sync_reload_revision(rev);
            return false;
        }
        self.reload_splices(
            rev,
            edits.iter().map(|(r, s)| (r.clone(), s.as_str())),
            w,
            cx,
        )
    }

    /// Use a single UTF-8 splice when the caller only has a full snapshot.
    pub fn reload_document_incremental(
        &mut self,
        rev: FileRev,
        new_text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing || rev < self.rev {
            return false;
        }
        let (old, new) = changed_ranges(&self.committed, new_text);
        self.reload_splices(rev, [(old, &new_text[new])], w, cx)
    }

    fn reload_splices<'a>(
        &mut self,
        rev: FileRev,
        edits: impl IntoIterator<Item = (Range<usize>, &'a str)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing || rev < self.rev {
            return false;
        }
        let Some(change) = Change::prepare(&self.committed, self.ends(), edits) else {
            return false;
        };
        if change.splices.is_empty() {
            self.sync_reload_revision(rev);
            return false;
        }
        if rev == self.rev || !self.commit_sparse(&change, false, Some(rev), w, cx) {
            return false;
        }
        self.history.record(Entry::Sparse(change));
        true
    }

    /// Apply one local history entry while emitting the individual VFS edits.
    pub(in crate::view) fn replace_many(
        &mut self,
        edits: &[(Range<usize>, String)],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing {
            return false;
        }
        let Some(change) = Change::prepare(
            &self.committed,
            self.ends(),
            edits.iter().map(|(r, s)| (r.clone(), s.as_str())),
        ) else {
            return false;
        };
        if change.splices.is_empty() {
            return true;
        }
        if !self.commit_sparse(&change, false, None, w, cx) {
            return false;
        }
        self.history.record(Entry::Sparse(change));
        true
    }

    fn sync_reload_revision(&mut self, rev: FileRev) {
        self.rev = rev;
        self.selection.rev = rev;
    }

    pub(super) fn commit_sparse(
        &mut self,
        change: &Change,
        undo: bool,
        external: Option<FileRev>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let count = change.splices.len();
        if external.is_none() && self.rev.0.checked_add(count as u64).is_none() {
            return false;
        }
        let Some(snapshots) = change.apply(&self.committed, undo) else {
            return false;
        };
        let ends = if undo { change.before } else { change.after };
        let Some(last) = snapshots.last() else {
            return false;
        };
        if !text::valid(last, ends.0) || !text::valid(last, ends.1) {
            return false;
        }

        let anchor = external
            .and_then(|_| self.projection.external_anchor())
            .map(|(byte, baseline)| (change.map(byte), baseline));
        let mut head = self.selection.head_utf8;
        for (i, (splice, next)) in change.splices.iter().rev().zip(snapshots).enumerate() {
            let (range, inserted) = splice.parts(undo);
            head = if i + 1 == count {
                ends.1
            } else {
                map_point(head, &range, inserted.len())
            };
            let edit = EditShift {
                removed: range,
                inserted: inserted.len(),
                ..Default::default()
            };
            self.commit_splice(&edit, next, head, cx);
            if external.is_none() {
                self.emit_splice(edit.removed, inserted.clone(), cx);
            }
        }
        if let Some(rev) = external {
            self.rev = rev;
            self.format.abort(self.id, cx);
        }
        self.finish_commit(ends, false, external.is_some(), Some(w), cx);
        if external.is_some() {
            self.projection.restore_external_anchor(anchor);
        }
        true
    }
}

fn changed_ranges(old: &Rope, new: &str) -> (Range<usize>, Range<usize>) {
    let mut prefix = 0;
    for chunk in old.chunks() {
        let remaining = &new.as_bytes()[prefix..];
        if remaining.starts_with(chunk.as_bytes()) {
            prefix += chunk.len();
        } else {
            prefix += chunk
                .bytes()
                .zip(remaining)
                .take_while(|(a, b)| a == *b)
                .count();
            break;
        }
    }
    let start = new.floor_char_boundary(prefix);
    let mut end = old.len();
    let mut new_end = new.len();
    for chunk in old.slice(start..).chunks_at(old.len() - start).0.reversed() {
        let remaining = &new.as_bytes()[start..new_end];
        if remaining.ends_with(chunk.as_bytes()) {
            end -= chunk.len();
            new_end -= chunk.len();
        } else {
            let equal = chunk
                .bytes()
                .rev()
                .zip(remaining.iter().rev())
                .take_while(|(a, b)| a == *b)
                .count();
            end -= equal;
            new_end -= equal;
            break;
        }
    }
    let boundary = new.ceil_char_boundary(new_end);
    (start..end + (boundary - new_end), start..boundary)
}

#[cfg(test)]
mod tests;
