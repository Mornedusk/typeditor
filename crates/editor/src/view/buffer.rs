//! The platform's temporary composition overlays the committed rope via
//! copy-on-write. Undo and the VFS see just the final replacement.
use super::*;
use std::collections::VecDeque;

mod sparse;

type Ends = (usize, usize);

#[derive(Clone, Copy)]
pub(super) enum SelectionOrigin {
    Programmatic,
    User,
    Click,
    External,
}

/// A copied interval between replacements. The VFS sees one bounding
/// transaction, while decoration positions survive in both directions.
#[derive(Clone, Copy)]
pub(super) struct Gap {
    pub before: usize,
    pub after: usize,
    pub len: usize,
}

/// Translate source-backed decorations through a half-open replacement.
/// An insertion at a start belongs before the item, at its end after it.
/// Zero-width anchors follow the text immediately to their right.
#[derive(Default)]
pub(super) struct EditShift<'a> {
    pub removed: Range<usize>,
    pub inserted: usize,
    pub gaps: &'a [Gap],
    pub undo: bool,
}

impl EditShift<'_> {
    fn gap(&self, span: Range<usize>) -> Option<usize> {
        let source = |g: &Gap| if self.undo { g.after } else { g.before };
        let i = self.gaps.partition_point(|g| source(g) <= span.start);
        let gap = self.gaps.get(i.checked_sub(1)?)?;
        let base = source(gap);
        let target = if self.undo { gap.before } else { gap.after };
        (span.end <= base + gap.len && span.start < base + gap.len)
            .then_some(target + (span.start - base))
    }
    pub fn hint(&self, at: &mut usize) -> bool {
        if *at >= self.removed.end {
            *at = *at - self.removed.len() + self.inserted;
            true
        } else if *at <= self.removed.start {
            true
        } else if let Some(mapped) = self.gap(*at..*at) {
            *at = mapped;
            true
        } else {
            false
        }
    }

    pub fn range(&self, span: &mut Range<usize>) -> bool {
        if span.start >= self.removed.end {
            span.start = span.start - self.removed.len() + self.inserted;
            span.end = span.end - self.removed.len() + self.inserted;
            true
        } else if span.end <= self.removed.start {
            true
        } else if let Some(mapped) = self.gap(span.clone()) {
            *span = mapped..mapped + span.len();
            true
        } else {
            false
        }
    }

    /// Syntax is provisional ink, unlike a source-verified atom. Keep the
    /// surviving sides of a token and let an enclosing token own new bytes.
    /// At a shared edge only the token on the left can grow.
    fn syntax(&self, span: &mut SyntaxSpan) -> bool {
        let r = &mut span.range_utf8;
        let old = &self.removed;
        if old.is_empty()
            && r.end == old.start
            && !matches!(
                span.role,
                SyntaxRole::Text
                    | SyntaxRole::Punctuation
                    | SyntaxRole::MathDelimiter
                    | SyntaxRole::MathOperator
                    | SyntaxRole::Error
            )
        {
            r.end += self.inserted;
        } else if self.range(r) {
            return true;
        } else if r.start <= old.start && old.end <= r.end {
            r.end = r.end - old.len() + self.inserted;
        } else if r.start < old.start {
            r.end = old.start;
        } else if r.end > old.end {
            r.start = old.start + self.inserted;
            r.end = r.end - old.len() + self.inserted;
        } else {
            return false;
        }
        r.start < r.end
    }
    pub fn projected_range(&self, source: &Range<usize>) -> Option<Range<usize>> {
        let mut range = source.clone();
        self.range(&mut range).then_some(range)
    }
    /// A fold spans half-open rows. Its body may change without touching
    /// the heading. Translate start and end boundaries independently.
    fn folds(&self, folds: &mut Vec<FoldRange>, old: &Rope, delta: isize) {
        let first = old.offset_to_point(self.removed.start);
        let last = old.offset_to_point(self.removed.end);
        let removed =
            first.row + usize::from(first.column > 0)..last.row + usize::from(last.column > 0);
        folds.retain_mut(|fold| {
            if removed.contains(&fold.start_line)
                || (fold.end_line > first.row && fold.end_line < removed.end)
            {
                return false;
            }
            if fold.start_line >= removed.end {
                fold.start_line = fold.start_line.saturating_add_signed(delta);
            }
            if fold.end_line > first.row {
                fold.end_line = fold.end_line.saturating_add_signed(delta);
            }
            fold.end_line > fold.start_line + 1
        });
    }
}

#[derive(Clone)]
struct Change {
    start: usize,
    removed: Arc<str>,
    inserted: Arc<str>,
    before: Ends,
    after: Ends,
    gaps: Option<Arc<[Gap]>>,
}
impl Change {
    fn weight(&self) -> usize {
        self.inserted.len()
            + self.removed.len()
            + self.gaps.as_deref().map_or(0, std::mem::size_of_val)
    }
    fn range(&self, undo: bool) -> Range<usize> {
        self.start
            ..self.start
                + if undo {
                    self.inserted.len()
                } else {
                    self.removed.len()
                }
    }
    fn apply(&self, text: &Rope, undo: bool) -> Option<(Rope, Ends)> {
        let mut next = text.clone();
        next.try_remove(self.range(undo)).ok()?;
        let (insert, sel) = if undo {
            (&self.removed, self.before)
        } else {
            (&self.inserted, self.after)
        };
        next.try_insert(self.start, insert).ok()?;
        Some((next, sel))
    }
}

/// A workspace step is a barrier in local history. Only the owner of the
/// complete transaction may move it, after checking every participant.
enum Entry {
    Local(Change),
    Sparse(sparse::Change),
    Workspace(u64),
}
impl Entry {
    fn weight(&self) -> usize {
        match self {
            Self::Local(c) => c.weight(),
            Self::Sparse(c) => c.weight(),
            Self::Workspace(_) => 0,
        }
    }
}

pub struct WorkspaceHistoryRequest {
    pub undo: bool,
    /// A freshly reopened document has no marker. The owner can still
    /// recognize it by canonical path and content.
    pub transaction: Option<u64>,
}
impl EventEmitter<WorkspaceHistoryRequest> for EditorView {}

#[derive(Clone, Copy)]
pub enum WorkspaceHistoryAction {
    Local,
    Record(u64),
    Undo(u64),
    Redo(u64),
}

pub struct WorkspaceBufferEdit {
    pub view: gpui::Entity<EditorView>,
    pub range: Range<usize>,
    pub replacement: Arc<str>,
}

#[derive(Default)]
pub(super) struct History {
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    bytes: usize,
}
impl History {
    fn push(&mut self, c: Change) {
        self.record(Entry::Local(c));
    }
    fn record(&mut self, entry: Entry) {
        self.redo.clear();
        self.append(entry);
    }
    fn append(&mut self, entry: Entry) {
        self.bytes += entry.weight();
        self.undo.push_back(entry);
        while self.undo.len() > 512 || self.undo.len() > 1 && self.bytes > 8 * 1024 * 1024 {
            if let Some(expired) = self.undo.pop_front() {
                self.bytes -= expired.weight();
            }
        }
    }
    fn top(&self, undo: bool) -> Option<&Entry> {
        if undo {
            self.undo.back()
        } else {
            self.redo.last()
        }
    }
    fn step(&mut self, undo: bool) {
        if undo {
            if let Some(entry) = self.undo.pop_back() {
                self.bytes -= entry.weight();
                self.redo.push(entry);
            }
        } else if let Some(entry) = self.redo.pop() {
            self.append(entry);
        }
    }
    fn accept(&mut self, action: WorkspaceHistoryAction, change: Change) {
        use WorkspaceHistoryAction::*;
        match action {
            Local => self.push(change),
            Record(id) => {
                self.redo.clear();
                self.append(Entry::Workspace(id));
            }
            Undo(id) | Redo(id) => {
                let undo = matches!(action, Undo(_));
                // A reopened or independently reconstructed snapshot has no
                // corresponding local step. Never replay offsets across it.
                if !matches!(self.top(undo), Some(Entry::Workspace(token)) if *token == id) {
                    *self = Self::default();
                }
                if undo {
                    self.undo.pop_back();
                    self.redo.push(Entry::Workspace(id));
                } else {
                    self.redo.pop();
                    self.append(Entry::Workspace(id));
                }
            }
        }
    }
}
pub(super) struct Preedit {
    pub text: Rope,
    pub original: Ends,
    pub spans: Vec<SyntaxSpan>,
    unchanged: text::Unchanged,
}
impl Preedit {
    /// A conservative inverse window for source decorations. Projection
    /// below discards the few hits overlapping the composition itself.
    pub fn source_window(&self, len: usize, range: Range<usize>) -> Range<usize> {
        let (old, new) = self.unchanged.ranges(len, self.text.len());
        let map = |b: usize, edge: usize| {
            if b < new.start {
                b
            } else if b > new.end {
                b - new.len() + old.len()
            } else {
                edge
            }
        };
        map(range.start, old.start)..map(range.end, old.end)
    }
    fn new(source: &Rope, original: Ends) -> Self {
        Self {
            text: source.clone(),
            original,
            spans: Vec::new(),
            unchanged: Default::default(),
        }
    }
    pub fn shift(&self, committed_len: usize) -> EditShift<'static> {
        let (old, new) = self.unchanged.ranges(committed_len, self.text.len());
        EditShift {
            removed: old,
            inserted: new.len(),
            ..Default::default()
        }
    }
    pub fn project_spans(&mut self, committed_len: usize, spans: &[SyntaxSpan]) {
        // Always project from source, even when the marked range moves or
        // analysis of the last committed revision finishes during preedit.
        let shift = self.shift(committed_len);
        spans.clone_into(&mut self.spans);
        self.spans.retain_mut(|s| shift.syntax(s));
    }
    fn update(&mut self, range: Range<usize>, value: &str) -> Option<Range<usize>> {
        let suffix = self.text.len().checked_sub(range.end)?;
        self.text.try_remove(range.clone()).ok()?;
        self.text.try_insert(range.start, value).ok()?;
        self.unchanged.merge(range.start, suffix);
        Some(range.start..range.start + value.len())
    }
    fn resolve(self, source: &Rope) -> (Range<usize>, String, Ends) {
        let (old, new) = self.unchanged.ranges(source.len(), self.text.len());
        (old, self.text.slice(new).to_string(), self.original)
    }
}

impl EditorView {
    pub(super) fn display_shift(&self) -> EditShift<'static> {
        self.ime
            .preedit
            .as_ref()
            .map(|p| p.shift(self.committed.len()))
            .unwrap_or_default()
    }
    pub(super) fn selected_range(&self) -> Range<usize> {
        let (a, b) = self.ends();
        a.min(b)..a.max(b)
    }
    fn ends(&self) -> Ends {
        (self.selection.anchor_utf8, self.selection.head_utf8)
    }
    pub fn insert_text(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ok = self.replace(
            range.unwrap_or_else(|| self.selected_range()),
            text,
            None,
            window,
            cx,
        );
        if ok {
            self.focus(window, cx);
        }
        ok
    }
    /// Insert a prepared figure in one undoable edit and focus its caret.
    /// The range and snippet-relative caret both use UTF-8 byte offsets.
    pub fn insert_figure_snippet(
        &mut self,
        range: Range<usize>,
        snippet: &str,
        caret_in_snippet: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !snippet.is_char_boundary(caret_in_snippet)
            || range.start.checked_add(snippet.len()).is_none()
        {
            return false;
        }
        let caret = range.start + caret_in_snippet;
        // The shared replacement path validates both document boundaries.
        let ok = self.replace(range, snippet, Some((caret, caret)), window, cx);
        if ok {
            self.focus(window, cx);
        }
        ok
    }
    pub(super) fn replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        selection: Option<Ends>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_replacement(range, text, selection, Some(window), Vec::new(), cx)
    }
    /// Search commands run from a different focus owner. They share the
    /// transaction and undo path but must not open a completion popup.
    pub(super) fn apply_replacement(
        &mut self,
        range: Range<usize>,
        text: &str,
        selection: Option<Ends>,
        window: Option<&mut Window>,
        gaps: Vec<Gap>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing
            || range.start > range.end
            || !text::valid(&self.committed, range.start)
            || !text::valid(&self.committed, range.end)
        {
            return false;
        }
        let end = range.start + text.len();
        let after = selection.unwrap_or((end, end));
        let removed = self.committed.slice(range.clone());
        if removed == text {
            self.select_source(after.0, after.1, !self.format.applying, window, cx);
            return true;
        }
        let change = Change {
            start: range.start,
            removed: removed.to_string().into(),
            inserted: text.into(),
            before: self.ends(),
            after,
            gaps: (!gaps.is_empty()).then(|| gaps.into()),
        };
        if !self.commit(&change, false, window, cx) {
            return false;
        }
        self.history.push(change);
        true
    }
    pub(super) fn history_step(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.composing {
            return;
        }
        let applied = match self.history.top(undo) {
            Some(Entry::Local(change)) => {
                let change = change.clone();
                self.commit(&change, undo, Some(window), cx)
            }
            Some(Entry::Sparse(change)) => {
                let change = change.clone();
                self.commit_sparse(&change, undo, None, window, cx)
            }
            entry => {
                let transaction = match entry {
                    Some(Entry::Workspace(id)) => Some(*id),
                    _ => None,
                };
                cx.emit(WorkspaceHistoryRequest { undo, transaction });
                return;
            }
        };
        if applied {
            self.history.step(undo);
        }
    }

    /// Prepare every rope before emitting any event. The commit loop is
    /// infallible and does not yield focus or dispatch typing completions.
    pub fn apply_workspace_edits(
        edits: Vec<WorkspaceBufferEdit>,
        action: WorkspaceHistoryAction,
        cx: &mut App,
    ) -> bool {
        let mut prepared = Vec::with_capacity(edits.len());
        let mut seen = std::collections::HashSet::new();
        for WorkspaceBufferEdit {
            view,
            range,
            replacement,
        } in edits
        {
            let editor = view.read(cx);
            if !seen.insert(view.entity_id())
                || editor.ime.composing
                || editor.rev.0 == u64::MAX
                || range.start > range.end
                || !text::valid(&editor.committed, range.start)
                || !text::valid(&editor.committed, range.end)
            {
                return false;
            }
            let end = range.start + replacement.len();
            let change = Change {
                start: range.start,
                removed: editor.committed.slice(range).to_string().into(),
                inserted: replacement,
                before: editor.ends(),
                after: (end, end),
                gaps: None,
            };
            let Some(next) = change.apply(&editor.committed, false) else {
                return false;
            };
            prepared.push((view, change, next));
        }
        for (view, change, next) in prepared {
            view.update(cx, |editor, cx| {
                editor.commit_prepared(&change, false, next, None, cx);
                editor.history.accept(action, change);
            });
        }
        true
    }

    fn commit(
        &mut self,
        c: &Change,
        undo: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.rev.0 == u64::MAX {
            return false;
        };
        let Some((next, (a, h))) = c.apply(&self.committed, undo) else {
            return false;
        };
        if !text::valid(&next, a) || !text::valid(&next, h) {
            return false;
        }
        self.commit_prepared(c, undo, (next, (a, h)), window, cx);
        true
    }

    fn commit_prepared(
        &mut self,
        c: &Change,
        undo: bool,
        (next, (a, h)): (Rope, Ends),
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let range = c.range(undo);
        let inserted = if undo {
            c.removed.clone()
        } else {
            c.inserted.clone()
        };
        let edit = EditShift {
            removed: range,
            inserted: inserted.len(),
            gaps: c.gaps.as_deref().unwrap_or_default(),
            undo,
        };
        self.commit_splice(&edit, next, h, cx);
        self.emit_splice(edit.removed, inserted, cx);
        self.finish_commit((a, h), !undo, false, window, cx);
    }

    fn commit_splice(&mut self, edit: &EditShift, next: Rope, head: usize, cx: &mut Context<Self>) {
        let range = edit.removed.clone();
        self.dirty
            .merge(range.start, self.committed.len() - range.end);
        if !self.review.is_empty() {
            self.chrome.action_hover = None;
            self.review.edit(edit, |at| {
                self.projection.forget_proposal(&self.committed, at);
            });
        }
        self.chrome.map.edit(&self.committed, range.clone(), &next);
        self.clusters.edit(range.clone(), edit.inserted, &next);
        self.projection.edit(&self.committed, range, &next);
        self.decorations.folded.retain_mut(|r| edit.range(r));
        self.decorations.spans.retain_mut(|s| edit.syntax(s));
        self.decorations.pair = self
            .decorations
            .pair
            .take()
            .and_then(|mut pair| pair.iter_mut().all(|r| edit.range(r)).then_some(pair));
        let delta = next.lines_len() as isize - self.committed.lines_len() as isize;
        edit.folds(&mut self.decorations.folds, &self.committed, delta);
        self.decorations.diagnostics_serial += 1;
        Arc::make_mut(&mut self.decorations.diagnostics).edit(edit, delta, &next);
        self.analysis.edit(edit, cx);
        self.find.edit(edit, &next, head);
        self.committed = next;
    }

    fn emit_splice(
        &mut self,
        range_utf8: Range<usize>,
        inserted: Arc<str>,
        cx: &mut Context<Self>,
    ) {
        let base_rev = self.rev;
        self.rev = FileRev(base_rev.0 + 1);
        cx.emit(EditorEvent::Committed(EditTxn {
            id: self.id,
            base_rev,
            new_rev: self.rev,
            range_utf8,
            inserted,
            rope_snapshot: Some(self.committed.clone()),
        }));
    }

    fn finish_commit(
        &mut self,
        (a, h): Ends,
        typed: bool,
        external: bool,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.schedule_find(cx);
        self.pulse = None;
        self.goal_x = None;
        let origin = if external {
            SelectionOrigin::External
        } else if self.format.applying {
            SelectionOrigin::Programmatic
        } else {
            SelectionOrigin::User
        };
        self.apply_selection(a, h, origin, window.as_deref_mut(), cx);
        if let Some(window) = window {
            window.notify_text_input_changed(&self.focus);
            if typed && !self.format.applying {
                self.typed(window, cx);
            }
        } else {
            self.ime.pending_input = true;
        }
    }
    pub(super) fn select(
        &mut self,
        a: usize,
        h: usize,
        user: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_source(a, h, user, Some(window), cx);
    }
    pub(super) fn select_source(
        &mut self,
        a: usize,
        h: usize,
        user: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let origin = if user {
            SelectionOrigin::User
        } else {
            SelectionOrigin::Programmatic
        };
        self.apply_selection(a, h, origin, window, cx);
    }

    pub(super) fn apply_selection(
        &mut self,
        a: usize,
        h: usize,
        origin: SelectionOrigin,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if !text::valid(self.text(), a) || !text::valid(self.text(), h) {
            return;
        }
        let changed = self.ends() != (a, h) || self.selection.rev != self.rev;
        if changed && (!self.decorations.folded.is_empty() || self.analysis.atoms.iter().len() != 0)
        {
            self.projection.replacements_changed();
        }
        self.selection.anchor_utf8 = a;
        self.selection.head_utf8 = h;
        self.selection.rev = self.rev;
        self.cursor_serial = self.cursor_serial.wrapping_add(1);
        self.ide.dismiss(cx);
        self.follow = None;
        if !matches!(origin, SelectionOrigin::External) {
            self.projection.reveal(h, false);
        }
        if let Some(window) = window {
            window.notify_text_selection_changed(&self.focus);
        } else {
            self.ime.pending_selection = true;
        }
        if !self.ime.composing {
            let count = self.decorations.folded.len();
            self.decorations
                .folded
                .retain(|r| !intersects(&self.selection, r));
            if self.decorations.folded.len() != count {
                self.analysis.refresh();
            }
            if changed {
                cx.emit(EditorEvent::SelectionChanged(self.selection));
            }
            // A deliberate repeat click also resumes preview following.
            if matches!(origin, SelectionOrigin::User | SelectionOrigin::Click) {
                self.pulse = None;
                let serial = self.cursor_serial;
                self.follow = Some(cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    let _ = view.update(cx, |this, cx| {
                        if serial == this.cursor_serial
                            && !this.ime.composing
                            && this.selection.head_utf8 == h
                        {
                            cx.emit(CursorSettled {
                                query: this.query(serial, h),
                                from_click: matches!(origin, SelectionOrigin::Click),
                            });
                        }
                    });
                }));
            }
        }
        cx.notify();
    }
    pub(super) fn cancel_preedit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.ime.preedit.take() {
            self.ime.marked = None;
            self.ime.composing = false;
            let (_, projected) = p.unchanged.ranges(self.committed.len(), p.text.len());
            self.projection.edit(&p.text, projected, &self.committed);
            self.select(p.original.0, p.original.1, false, w, cx);
            w.notify_text_input_changed(&self.focus);
        }
    }
    pub(super) fn ime_update(
        &mut self,
        range: Range<usize>,
        s: &str,
        selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if s.is_empty() {
            self.cancel_preedit(w, cx);
            return;
        }
        let original = self.ends();
        let p = self
            .ime
            .preedit
            .get_or_insert_with(|| Preedit::new(&self.committed, original));
        let old = p.text.clone();
        let Some(mark) = p.update(range.clone(), s) else {
            return;
        };
        p.project_spans(self.committed.len(), &self.decorations.spans);
        let base = p.text.offset_to_offset_utf16(mark.start);
        let offset = |n: usize| {
            base.checked_add(n)
                .and_then(|idx| utf16_to_byte(&p.text, idx))
                .unwrap_or(mark.end)
                .clamp(mark.start, mark.end)
        };
        let (a, h) = selected.map_or((mark.end, mark.end), |r| (offset(r.start), offset(r.end)));
        self.ime.composing = true;
        self.ime.marked = Some(mark);
        self.projection.edit(&old, range, &p.text);
        self.select(a, h, false, w, cx);
        w.notify_text_input_changed(&self.focus);
    }
    pub(super) fn ime_commit(
        &mut self,
        range: Range<usize>,
        value: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut p) = self.ime.preedit.take() {
            self.ime.marked = None;
            self.ime.composing = false;
            self.selection.anchor_utf8 = p.original.0;
            self.selection.head_utf8 = p.original.1;
            let (_, projected) = p.unchanged.ranges(self.committed.len(), p.text.len());
            self.projection.edit(&p.text, projected, &self.committed);
            let Some(mark) = p.update(range, value) else {
                cx.notify();
                return;
            };
            let (old, s, _) = p.resolve(&self.committed);
            self.replace(old, &s, Some((mark.end, mark.end)), w, cx);
        } else {
            self.replace(range, value, None, w, cx);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ink_survives_utf8_splices_without_overlapping_its_neighbours() {
        let ink = |removed, inserted, range_utf8| {
            let shift = EditShift {
                removed,
                inserted,
                ..Default::default()
            };
            let mut s = SyntaxSpan {
                range_utf8,
                role: SyntaxRole::Comment,
            };
            shift.syntax(&mut s).then_some(s.range_utf8)
        };
        assert_eq!(ink(4..4, 3, 1..7), Some(1..10));
        assert_eq!(ink(7..7, 3, 1..7), Some(1..10));
        assert_eq!(ink(7..7, 3, 7..11), Some(10..14));
        assert_eq!(ink(4..7, 0, 1..10), Some(1..7));
        assert_eq!(ink(4..7, 4, 1..10), Some(1..11));
        assert_eq!(ink(4..10, 3, 1..7), Some(1..4));
        assert_eq!(ink(4..10, 3, 7..13), Some(7..10));
        assert_eq!(ink(4..10, 0, 4..10), None);
        let edit = EditShift {
            removed: 4..10,
            inserted: 3,
            ..Default::default()
        };
        assert_eq!(
            [1, 4, 7, 10, 13].map(|mut at| edit.hint(&mut at).then_some(at)),
            [Some(1), Some(4), None, Some(7), Some(10)]
        );
    }
    #[test]
    fn ime_replacements_are_one_undoable_commit() {
        let initial = Rope::from("甲🙂乙");
        let mut pre = Preedit::new(&initial, (7, 3));
        let mut range = 3..7;
        for word in ["z", "zhong", "中"] {
            range = pre.update(range, word).unwrap();
        }
        assert_eq!(initial.to_string(), "甲🙂乙");
        let (old, s, before) = pre.resolve(&initial);
        assert_eq!(old, 3..7);
        assert_eq!(s, "中");
        let mut history = History::default();
        let c = Change {
            start: 3,
            removed: "🙂".into(),
            inserted: s.into(),
            before,
            after: (6, 6),
            gaps: None,
        };
        let (next, sel) = c.apply(&initial, false).unwrap();
        history.push(c);
        assert_eq!(sel, (6, 6));
        let Some(Entry::Local(undo)) = history.top(true) else {
            panic!("missing undo entry");
        };
        let (old, sel) = undo.apply(&next, true).unwrap();
        history.step(true);
        assert_eq!(sel, (7, 3));
        assert_eq!(old, initial);
        let Some(Entry::Local(redo)) = history.top(false) else {
            panic!("missing redo entry");
        };
        assert_eq!(redo.apply(&old, false).unwrap(), (next, (6, 6)));
        history.step(false);
        assert!(matches!(history.top(true), Some(Entry::Local(_))));
    }
    #[test]
    fn caret_and_crossing_selection_expand_transiently() {
        let mut s = EditorSelection {
            file_id: Source::detached("").id(),
            rev: FileRev(7),
            anchor_utf8: 0,
            head_utf8: 0,
            mode: SyntaxMode::Markup,
        };
        for (a, h, expanded) in [
            (0, 0, false),
            (1, 1, true),
            (4, 4, true),
            (8, 0, true),
            (0, 7, true),
            (5, 5, false),
        ] {
            s.anchor_utf8 = a;
            s.head_utf8 = h;
            assert_eq!(intersects(&s, &(1..4)), expanded);
        }
    }
}
