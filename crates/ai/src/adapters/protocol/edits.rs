//! Normalize only pending edits. A hunk's line numbers are not byte offsets;
//! retain its original context so the editor can verify the frozen revision.
use super::{Event, Result, Ui};
use serde_json::Value;

pub(super) fn unapplied(v: &Value) -> bool {
    v["applied"] != true
        && v["isApplied"] != true
        && v["alreadyApplied"] != true
        && v["truncated"] != true
        && matches!(
            v["status"].as_str(),
            None | Some(
                "pending"
                    | "in_progress"
                    | "inProgress"
                    | "proposed"
                    | "unapplied"
                    | "awaitingApproval"
            )
        )
}

fn byte_range(v: &Value) -> Option<(Option<usize>, Option<usize>)> {
    let start = &v["startUtf8"];
    let end = &v["endUtf8"];
    if start.is_null() && end.is_null() {
        return Some((None, None));
    }
    let start = usize::try_from(start.as_u64()?).ok()?;
    let end = usize::try_from(end.as_u64()?).ok()?;
    (start <= end).then_some((Some(start), Some(end)))
}

pub(super) fn publish(ui: &mut Ui, v: &Value) -> Result<()> {
    if !unapplied(v) {
        return Ok(());
    }
    let Some(path) = v["path"]
        .as_str()
        .or_else(|| v["file"].as_str())
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let event = |old_text, replacement, start_utf8, end_utf8| Event::ProposedEdit {
        file: path.into(),
        old_text,
        replacement,
        start_utf8,
        end_utf8,
    };
    if let Some(new) = v["newText"].as_str() {
        let Some((start, end)) = byte_range(v) else {
            return Ok(());
        };
        if !v["oldText"].is_null() && !v["oldText"].is_string() {
            return Ok(());
        }
        return ui.emit(event(
            v["oldText"].as_str().map(str::to_owned),
            new.into(),
            start,
            end,
        ));
    }
    if let Some(diff) = v["diff"].as_str().or_else(|| v["patch"].as_str())
        && let Some(hunks) = unified(diff)
    {
        for (old, new) in hunks {
            ui.emit(event(Some(old), new, None, None))?;
        }
    }
    Ok(())
}

fn count(range: &str, sign: char) -> Option<usize> {
    let range = range.strip_prefix(sign)?;
    let (line, count) = range.split_once(',').unwrap_or((range, "1"));
    line.parse::<usize>().ok()?;
    count.parse().ok()
}

fn unified(diff: &str) -> Option<Vec<(String, String)>> {
    let mut result = vec![];
    let mut lines = diff.split_inclusive('\n').peekable();
    while let Some(header) = lines.next() {
        if !header.starts_with("@@ ") {
            if result.is_empty()
                && (header.starts_with("--- ")
                    || header.starts_with("+++ ")
                    || header.starts_with("diff --git ")
                    || header.starts_with("index "))
            {
                continue;
            }
            return None;
        }
        let mut fields = header.split_whitespace().skip(1);
        let mut removed = count(fields.next()?, '-')?;
        let mut added = count(fields.next()?, '+')?;
        if fields.next()? != "@@" {
            return None;
        }
        let (mut old, mut new) = (String::new(), String::new());
        while removed > 0 || added > 0 {
            let line = lines.next()?;
            let sign = *line.as_bytes().first()?;
            if !matches!(sign, b' ' | b'+' | b'-') {
                return None;
            }
            let mut text = &line[1..];
            if lines
                .next_if(|s| s.trim_end() == r"\ No newline at end of file")
                .is_some()
            {
                text = text.strip_suffix('\n').unwrap_or(text);
            }
            if sign != b'+' {
                removed = removed.checked_sub(1)?;
                old.push_str(text);
            }
            if sign != b'-' {
                added = added.checked_sub(1)?;
                new.push_str(text);
            }
        }
        if old != new {
            result.push((old, new))
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_finalized_changes_and_malformed_ranges() {
        use serde_json::json;
        for state in ["completed", "applied", "failed", "rejected", "cancelled"] {
            assert!(!unapplied(&json!({"status":state})));
        }
        assert_eq!(
            byte_range(&json!({"startUtf8":4,"endUtf8":9})),
            Some((Some(4), Some(9)))
        );
        assert_eq!(byte_range(&json!({"startUtf8":4,"endUtf8":3})), None);
        assert_eq!(byte_range(&json!({"startUtf8":"4","endUtf8":"9"})), None);
    }

    #[test]
    fn hunks_preserve_context_line_endings_and_reject_partial_data() {
        let diff = "--- book\n+++ book\n@@ -1,2 +1,2 @@\n x\r\n-甲\r\n+乙\r\n@@ -4 +4 @@\n-y\n\\ No newline at end of file\n+z\n\\ No newline at end of file\n";
        assert_eq!(
            unified(diff),
            Some(vec![
                ("x\r\n甲\r\n".into(), "x\r\n乙\r\n".into()),
                ("y".into(), "z".into())
            ])
        );
        assert_eq!(unified("@@ -1 +1 @@\n-old\n"), None);
    }
}
