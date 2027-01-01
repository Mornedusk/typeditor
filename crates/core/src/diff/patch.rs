use std::{
    ops::Range,
    time::{Duration, Instant},
};

use similar::{DiffTag, DiffableStr, TextDiff};

const SEARCH_BUDGET: Duration = Duration::from_millis(250);

/// A replacement at UTF-8 byte offsets in the original text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPatchEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

/// A run of changed lines with the bytes needed to revert it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedDiffHunk {
    /// UTF-8 byte range in the current text. Empty for a pure deletion.
    pub current_utf8: Range<usize>,
    pub baseline_removed: String,
    pub added_lines: usize,
    pub removed_lines: usize,
}

/// Find disjoint replacements in ascending byte order. Apply them in reverse
/// order to turn `old` into `new`. If alignment times out, use one trimmed edit.
pub fn minimal_text_edits(old: &str, new: &str) -> Vec<TextPatchEdit> {
    minimal_text_edits_until(old, new, Instant::now() + SEARCH_BUDGET)
}

fn minimal_text_edits_until(old: &str, new: &str, deadline: Instant) -> Vec<TextPatchEdit> {
    if old == new {
        return Vec::new();
    }

    let (old_range, new_range) = trim_equal_bytes(old, new);
    let start = old_range.start;
    let old = &old[old_range];
    let new = &new[new_range];
    let Ok(changes) = line_changes(old, new, deadline) else {
        return vec![TextPatchEdit {
            range: start..start + old.len(),
            replacement: new.to_owned(),
        }];
    };

    changes
        .into_iter()
        .map(|change| {
            let offset = start + change.old.start;
            let new = &new[change.new];
            let (before, after) = trim_equal_bytes(&old[change.old], new);
            TextPatchEdit {
                range: offset + before.start..offset + before.end,
                replacement: new[after].to_owned(),
            }
        })
        .collect()
}

/// Compare exact lines in ascending order without context lines. Replacing a
/// hunk's current range with its baseline bytes reverts that hunk. Revert all
/// hunks in reverse order to recover the baseline. If alignment times out,
/// return a single hunk between the common leading and trailing lines.
pub fn applied_hunks(baseline: &str, current: &str) -> Vec<AppliedDiffHunk> {
    applied_hunks_until(baseline, current, Instant::now() + SEARCH_BUDGET)
}

fn applied_hunks_until(baseline: &str, current: &str, deadline: Instant) -> Vec<AppliedDiffHunk> {
    if baseline == current {
        return Vec::new();
    }

    let changes = line_changes(baseline, current, deadline).unwrap_or_else(|expired| {
        let fallback = match expired {
            Some(diff) => line_fallback(diff.old_slices(), diff.new_slices()),
            // Use the same tokenizer as diff_lines, including its CRLF and EOF rules.
            None => line_fallback(&baseline.tokenize_lines(), &current.tokenize_lines()),
        };
        vec![fallback]
    });
    changes
        .into_iter()
        .map(|change| AppliedDiffHunk {
            baseline_removed: baseline[change.old].to_owned(),
            current_utf8: change.new,
            added_lines: change.added_lines,
            removed_lines: change.removed_lines,
        })
        .collect()
}

pub(crate) fn trim_equal_bytes(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let start = old.floor_char_boundary(prefix);
    let suffix = old[start..]
        .bytes()
        .rev()
        .zip(new[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_end = old.ceil_char_boundary(old.len() - suffix);
    let suffix = old.len() - old_end;
    (start..old_end, start..new.len() - suffix)
}

struct LineChange {
    old: Range<usize>,
    new: Range<usize>,
    removed_lines: usize,
    added_lines: usize,
}

type ExactLineDiff<'a> = TextDiff<'a, 'a, 'a, str>;

fn line_changes<'a>(
    old: &'a str,
    new: &'a str,
    deadline: Instant,
) -> Result<Vec<LineChange>, Option<ExactLineDiff<'a>>> {
    if Instant::now() >= deadline {
        return Err(None);
    }
    let diff = TextDiff::configure()
        .deadline(deadline)
        .diff_lines(old, new);
    // Similar can return a usable but partial alignment when its search
    // expires. Use the caller's deterministic fallback in that case.
    if Instant::now() >= deadline {
        return Err(Some(diff));
    }

    let mut changes = Vec::new();
    let mut old_offset = 0;
    let mut new_offset = 0;
    for run in diff
        .ops()
        .chunk_by(|left, right| (left.tag() == DiffTag::Equal) == (right.tag() == DiffTag::Equal))
    {
        let first = run[0];
        let last = run[run.len() - 1];
        let old = &diff.old_slices()[first.old_range().start..last.old_range().end];
        let new = &diff.new_slices()[first.new_range().start..last.new_range().end];
        let old_bytes = line_bytes(old_offset, old);
        let new_bytes = line_bytes(new_offset, new);
        old_offset = old_bytes.end;
        new_offset = new_bytes.end;
        if first.tag() != DiffTag::Equal {
            changes.push(LineChange {
                old: old_bytes,
                new: new_bytes,
                removed_lines: old.len(),
                added_lines: new.len(),
            });
        }
    }
    Ok(changes)
}

fn line_fallback(old: &[&str], new: &[&str]) -> LineChange {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let start = line_bytes(0, &old[..prefix]).end;
    let old = &old[prefix..old.len() - suffix];
    let new = &new[prefix..new.len() - suffix];
    LineChange {
        old: line_bytes(start, old),
        new: line_bytes(start, new),
        removed_lines: old.len(),
        added_lines: new.len(),
    }
}

fn line_bytes(start: usize, lines: &[&str]) -> Range<usize> {
    start..start + lines.iter().map(|line| line.len()).sum::<usize>()
}

#[cfg(test)]
mod tests;
