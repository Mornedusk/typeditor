//! UTF-8 is authoritative. Reject interior offsets instead of rounding an
//! invalid replacement outwards (especially important at a surrogate pair).
use super::*;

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

/// RopeExt splits on LF. Treat a preceding CR as part of the same break.
pub(super) fn line_end(text: &Rope, line: usize) -> usize {
    let end = text.line_end_offset(line);
    if end > 0 && end < text.len() && text.byte(end - 1) == b'\r' {
        end - 1
    } else {
        end
    }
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

/// Every change preserves a prefix and a suffix. The intersection of those
/// unchanged regions covers arbitrary successive replacements, even if an IME
/// moves its marked range. Only offsets are kept, never another writable Rope.
#[derive(Default, Copy, Clone, Debug)]
pub(super) struct Unchanged(Option<(usize, usize)>);

impl Unchanged {
    pub fn is_dirty(self) -> bool {
        self.0.is_some()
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
