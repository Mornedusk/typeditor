//! Ropey's line and UTF-16 metrics keep both directions logarithmic.
use super::*;
use ropey::LineType::LF_CR;

#[derive(Clone, Copy, Default, Debug)]
pub(super) enum Encoding {
    Utf8,
    #[default]
    Utf16,
}

fn boundary(text: &Rope, byte: usize) -> bool {
    byte <= text.len()
        && text.is_char_boundary(byte)
        && !(byte > 0
            && byte < text.len()
            && text.byte(byte - 1) == b'\r'
            && text.byte(byte) == b'\n')
}

impl Encoding {
    pub fn position(self, text: &Rope, byte: usize) -> Result<Value> {
        if !boundary(text, byte) {
            return Err(LspError::InvalidRange);
        }
        let line = text.byte_to_line_idx(byte, LF_CR);
        let start = text.line_to_byte_idx(line, LF_CR);
        let character = match self {
            Self::Utf8 => byte - start,
            Self::Utf16 => text.byte_to_utf16_idx(byte) - text.byte_to_utf16_idx(start),
        };
        Ok(json!({"line":line,"character":character}))
    }

    pub fn offset(self, text: &Rope, pos: &Value) -> Result<usize> {
        let line = index(&pos["line"]).ok_or(LspError::InvalidRange)?;
        let character = index(&pos["character"]).ok_or(LspError::InvalidRange)?;
        if line >= text.len_lines(LF_CR) {
            return Err(LspError::InvalidRange);
        }
        let start = text.line_to_byte_idx(line, LF_CR);
        let byte = match self {
            Self::Utf8 => start.checked_add(character),
            Self::Utf16 => text
                .byte_to_utf16_idx(start)
                .checked_add(character)
                .filter(|&n| n <= text.len_utf16())
                .and_then(|n| {
                    let byte = text.utf16_to_byte_idx(n);
                    (text.byte_to_utf16_idx(byte) == n).then_some(byte)
                }),
        }
        .ok_or(LspError::InvalidRange)?;
        if !boundary(text, byte) || text.byte_to_line_idx(byte, LF_CR) != line {
            return Err(LspError::InvalidRange);
        }
        Ok(byte)
    }

    pub fn range(self, text: &Rope, range: &Value) -> Result<Range<usize>> {
        let start = self.offset(text, &range["start"])?;
        let end = self.offset(text, &range["end"])?;
        if start > end {
            return Err(LspError::InvalidRange);
        }
        Ok(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cjk_emoji_crlf() {
        let text = Rope::from("中🍵\r\n好🙂\na");
        for enc in [Encoding::Utf8, Encoding::Utf16] {
            for byte in [0, 3, 7, 9, 12, 16, 17, 18] {
                assert_eq!(
                    enc.offset(&text, &enc.position(&text, byte).unwrap()),
                    Ok(byte)
                );
            }
            for byte in [1, 5, 8, 19] {
                assert!(enc.position(&text, byte).is_err());
            }
            for (line, character) in [(0, 2), (1, 10), (3, 0)] {
                assert!(
                    enc.offset(&text, &json!({"line":line,"character":character}))
                        .is_err()
                );
            }
        }
    }
}
