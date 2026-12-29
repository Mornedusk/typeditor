//! UTF-8 is authoritative. Reject interior offsets instead of rounding an
//! invalid replacement outwards (especially important at a surrogate pair).
use super::*;
use gpui_component::input::InputEdit;

/// Convert an absolute platform offset, rejecting a split surrogate pair.
pub fn utf16_to_byte(text: &Rope, units: usize) -> Option<usize> {
    if units > text.len_utf16() {
        return None;
    }
    let byte = text.offset_utf16_to_offset(units);
    (text.offset_to_offset_utf16(byte) == units).then_some(byte)
}

/// Convert an absolute UTF-8 offset for GPUI's text input protocol.
pub fn byte_to_utf16(text: &Rope, byte: usize) -> Option<usize> {
    valid(text, byte).then(|| text.offset_to_offset_utf16(byte))
}

pub(super) fn valid(text: &Rope, offset: usize) -> bool {
    offset <= text.len() && text.is_char_boundary(offset)
}

pub(super) fn location(text: &Rope, loc: &SourceLocation) -> Option<usize> {
    if loc.line >= text.lines_len() {
        return None;
    }
    let line = text.slice_line(loc.line);
    if loc.col > line.len_chars() {
        return None;
    }
    let pos = text.line_start_offset(loc.line) + line.char_to_byte_idx(loc.col);
    (pos == loc.byte_offset).then_some(pos)
}

pub(super) fn endpoints(state: &EditorState) -> (usize, usize) {
    let sel = state.selected_range();
    if state.is_selection_reversed() {
        (sel.end, sel.start)
    } else {
        (sel.start, sel.end)
    }
}

/// Every change preserves a prefix and a suffix. The intersection of those
/// unchanged regions covers arbitrary successive replacements, even if an IME
/// moves its marked range. Only offsets are kept, never another writable Rope.
#[derive(Default, Copy, Clone, Debug)]
pub(super) struct Unchanged(Option<(usize, usize)>);

impl Unchanged {
    pub fn is_dirty(self) -> bool {
        self.0.is_some()
    }

    pub fn include(&mut self, edit: InputEdit, after: &Rope) {
        if edit.start_byte == edit.old_end_byte && edit.start_byte == edit.new_end_byte {
            return;
        }
        self.merge(edit.start_byte, after.len() - edit.new_end_byte);
    }

    pub fn merge(&mut self, prefix: usize, suffix: usize) {
        self.0 = Some(
            self.0
                .map_or((prefix, suffix), |(p, s)| (p.min(prefix), s.min(suffix))),
        );
    }

    pub fn ranges(self, old_len: usize, new_len: usize) -> (Range<usize>, Range<usize>) {
        let (p, s) = self.0.unwrap_or_default();
        if p + s > old_len.min(new_len) {
            return (0..old_len, 0..new_len);
        }
        (p..old_len - s, p..new_len - s)
    }
}

/// Collapse one component change (including batched undo of IME edits)
/// before exposing its final state. No intermediate marked text escapes.
pub(super) fn batch(
    id: FileId,
    rev: FileRev,
    before: &Rope,
    edits: &[(InputEdit, Rope)],
    hints: Unchanged,
) -> Option<EditTxn> {
    let (edit, after) = edits.last()?;
    if edits.len() == 1 {
        return transaction(id, rev, before, after, *edit, hints);
    }
    let mut edges = Unchanged::default();
    for (edit, snapshot) in edits {
        edges.include(*edit, snapshot);
    }
    let (old, new) = edges.ranges(before.len(), after.len());
    replace(id, rev, before, after, old, new)
}

pub(super) fn transaction(
    id: FileId,
    base_rev: FileRev,
    before: &Rope,
    after: &Rope,
    edit: InputEdit,
    hints: Unchanged,
) -> Option<EditTxn> {
    // gpui-base emits one synthetic full replacement on composition commit.
    // Its highlighter, in contrast, sees each exact preedit replacement.
    let (old, new) = if edit.start_byte == 0
        && edit.old_end_byte == before.len()
        && edit.new_end_byte == after.len()
    {
        hints.ranges(before.len(), after.len())
    } else {
        (
            edit.start_byte..edit.old_end_byte,
            edit.start_byte..edit.new_end_byte,
        )
    };
    replace(id, base_rev, before, after, old, new)
}

fn replace(
    id: FileId,
    base_rev: FileRev,
    before: &Rope,
    after: &Rope,
    old: Range<usize>,
    new: Range<usize>,
) -> Option<EditTxn> {
    if before.slice(old.clone()) == after.slice(new.clone()) {
        return None;
    }
    Some(EditTxn {
        id,
        base_rev,
        new_rev: FileRev(base_rev.0.checked_add(1).expect("exhausted file revisions")),
        range_utf8: old,
        inserted: after.slice(new).to_string().into(),
        rope_snapshot: Some(after.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::input::Point;
    #[test]
    fn cjk_and_surrogates() {
        let text = Rope::from("中文🙂a\u{301}\r\n甲");
        for (units, byte) in [
            (0, 0),
            (1, 3),
            (2, 6),
            (4, 10),
            (5, 11),
            (6, 13),
            (8, 15),
            (9, 18),
        ] {
            assert_eq!(utf16_to_byte(&text, units), Some(byte));
            assert_eq!(byte_to_utf16(&text, byte), Some(units));
        }
        assert_eq!(utf16_to_byte(&text, 3), None);
        assert_eq!(byte_to_utf16(&text, 7), None);
        assert_eq!(byte_to_utf16(&text, 19), None);
        assert_eq!(utf16_to_byte(&text, 10), None);
    }

    #[test]
    fn jump_rejects_inconsistent_byte_and_scalar_column() {
        let text = Rope::from("ab\r\n甲🙂乙");
        let mut loc = SourceLocation {
            file_id: Source::detached("").id(),
            path: "a.typ".into(),
            byte_offset: 11,
            line: 1,
            col: 2,
        };
        assert_eq!(location(&text, &loc), Some(11));
        loc.byte_offset -= 1;
        assert_eq!(location(&text, &loc), None);
        loc.col = 3;
        assert_eq!(location(&text, &loc), None);
    }

    fn input(start: usize, old: usize, new: usize) -> InputEdit {
        let p = Point::new(0, start);
        InputEdit {
            start_byte: start,
            old_end_byte: old,
            new_end_byte: new,
            start_position: p,
            old_end_position: Point::new(0, old),
            new_end_position: Point::new(0, new),
        }
    }

    #[test]
    fn ime_marked_changes_are_one_local_transaction() {
        let mut hints = Unchanged::default();
        let old = Rope::from("甲🙂乙");
        let after = Rope::from("甲中乙");
        hints.include(input(3, 7, 4), &Rope::from("甲z乙"));
        hints.include(input(3, 4, 6), &Rope::from("甲zho乙"));
        hints.include(input(3, 6, 6), &after);
        let id = Source::detached("").id();
        let tx = transaction(id, FileRev(6), &old, &after, input(0, 10, 9), hints).unwrap();
        assert_eq!(tx.range_utf8, 3..7);
        assert_eq!(&*tx.inserted, "中");
        assert_eq!(tx.new_rev, FileRev(7));
        assert!(tx.validate(FileRev(6), "甲🙂乙").is_ok());
        assert_eq!(tx.rope_snapshot.unwrap(), after);
        assert!(transaction(id, FileRev(6), &old, &old, input(0, 10, 10), hints).is_none());
    }

    #[test]
    fn undo_never_publishes_intermediate_preedit() {
        let id = Source::detached("").id();
        let tx = batch(
            id,
            FileRev(7),
            &Rope::from("甲中乙"),
            &[
                (input(3, 6, 6), Rope::from("甲zho乙")),
                (input(3, 6, 4), Rope::from("甲z乙")),
                (input(3, 4, 7), Rope::from("甲🙂乙")),
            ],
            Default::default(),
        )
        .unwrap();
        assert_eq!(tx.range_utf8, 3..6);
        assert_eq!(&*tx.inserted, "🙂");
        assert_eq!(tx.new_rev, FileRev(8));
    }
}
