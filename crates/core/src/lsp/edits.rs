use super::{LspError, LspTextEdit, Result};
use std::borrow::Borrow;

pub(super) fn sort_and_validate(edits: &mut [impl Borrow<LspTextEdit>]) -> Result<()> {
    // Stable order preserves the server's ordering for coincident insertions.
    edits.sort_by_key(|edit| {
        let range = &edit.borrow().range_utf8;
        (range.start, range.end)
    });
    let mut end = 0;
    for edit in edits.iter() {
        let range = &edit.borrow().range_utf8;
        if range.start < end || range.start > range.end {
            return Err(LspError::InvalidRange);
        }
        end = range.end;
    }
    Ok(())
}

/// Stage one document without mutating the source. Validate the revision and
/// stage all documents in a workspace edit before committing any of them.
pub fn apply_text_edits(text: &str, edits: &[LspTextEdit]) -> Result<String> {
    let mut ordered: Vec<_> = edits.iter().collect();
    sort_and_validate(&mut ordered)?;
    if ordered
        .iter()
        .any(|edit| text.get(edit.range_utf8.clone()).is_none())
    {
        return Err(LspError::InvalidRange);
    }
    let mut result = text.to_owned();
    for edit in ordered.into_iter().rev() {
        result.replace_range(edit.range_utf8.clone(), &edit.new_text);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_unsorted_utf8_edits_and_rejects_invalid_batches() {
        let edit = |range_utf8, value: &str| LspTextEdit {
            range_utf8,
            new_text: value.into(),
        };
        let text = "中🙂abc";
        assert_eq!(
            apply_text_edits(
                text,
                &[
                    edit(7..10, "Z"),
                    edit(3..3, "A"),
                    edit(0..3, ""),
                    edit(3..3, "B")
                ]
            )
            .unwrap(),
            "AB🙂Z"
        );
        for range in [
            1..3,
            3..6,
            10..11,
            3..7,
            7..7,
            std::ops::Range { start: 7, end: 3 },
        ] {
            assert_eq!(
                apply_text_edits(text, &[edit(3..8, "x"), edit(range, "y")]),
                Err(LspError::InvalidRange)
            );
        }
    }
}
