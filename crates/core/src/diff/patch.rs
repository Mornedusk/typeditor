use std::{
    ops::Range,
    time::{Duration, Instant},
};

use similar::{Algorithm, DiffTag, DiffableStr, TextDiff, capture_diff_slices_deadline};

const SEARCH_BUDGET: Duration = Duration::from_millis(250);
// Use only the slack between the 3.5 ms UI target and a 240 Hz frame.
const EMPHASIS_BUDGET: Duration = Duration::from_micros(1_000_000 / 240 - 3_500);
const MAX_EMPHASIS_LINES: usize = 64;
/// Maximum combined UTF-8 byte length accepted by `inline_emphasis`.
pub const MAX_EMPHASIS_BYTES: usize = 16 * 1024;

type Emphasis = (Vec<Range<usize>>, Vec<Range<usize>>);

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
    /// UTF-8 byte ranges relative to `baseline_removed`.
    pub removed_emphasis: Vec<Range<usize>>,
    /// UTF-8 byte ranges relative to the start of `current_utf8`.
    pub added_emphasis: Vec<Range<usize>>,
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
        .map(|change| {
            let removed = &baseline[change.old];
            let added = &current[change.new.clone()];
            let emphasis_deadline = deadline.min(Instant::now() + EMPHASIS_BUDGET);
            let (removed_emphasis, added_emphasis) =
                inline_emphasis_until(removed, added, emphasis_deadline);
            AppliedDiffHunk {
                baseline_removed: removed.to_owned(),
                current_utf8: change.new,
                added_lines: change.added_lines,
                removed_lines: change.removed_lines,
                removed_emphasis,
                added_emphasis,
            }
        })
        .collect()
}

/// Find disjoint changed runs within paired lines, in UTF-8 byte offsets
/// relative to each input. Unpaired lines and line endings use the line fill.
/// Oversized inputs and expired searches return two empty vectors.
pub fn inline_emphasis(removed: &str, added: &str) -> Emphasis {
    inline_emphasis_until(removed, added, Instant::now() + EMPHASIS_BUDGET)
}

fn inline_emphasis_until(removed: &str, added: &str, deadline: Instant) -> Emphasis {
    if removed.is_empty()
        || added.is_empty()
        || removed.len().saturating_add(added.len()) > MAX_EMPHASIS_BYTES
        || Instant::now() >= deadline
    {
        return Emphasis::default();
    }

    let mut old_lines = emphasis_lines(removed).peekable();
    let mut new_lines = emphasis_lines(added).peekable();
    let (Some(old_first), Some(new_first)) = (old_lines.next(), new_lines.next()) else {
        return Emphasis::default();
    };
    let mut emphasis = Emphasis::default();
    if old_lines.peek().is_none() && new_lines.peek().is_none() {
        return if emphasize_line_pair(&mut emphasis, old_first, new_first, 0, 0, deadline) {
            emphasis
        } else {
            Emphasis::default()
        };
    }

    let old_lines: Vec<_> = std::iter::once(old_first)
        .chain(old_lines)
        .take(MAX_EMPHASIS_LINES)
        .collect();
    let new_limit = MAX_EMPHASIS_LINES + 1 - old_lines.len();
    let new_lines: Vec<_> = std::iter::once(new_first)
        .chain(new_lines)
        .take(new_limit)
        .collect();
    if old_lines.len() + new_lines.len() > MAX_EMPHASIS_LINES || Instant::now() >= deadline {
        return Emphasis::default();
    }
    let line_ops =
        capture_diff_slices_deadline(Algorithm::Myers, &old_lines, &new_lines, Some(deadline));
    let mut old_offset = 0;
    let mut new_offset = 0;
    for op in line_ops {
        let old = &old_lines[op.old_range()];
        let new = &new_lines[op.new_range()];
        if op.tag() == DiffTag::Replace {
            let mut old_base = old_offset;
            let mut new_base = new_offset;
            for (old_line, new_line) in old.iter().zip(new) {
                if !emphasize_line_pair(
                    &mut emphasis,
                    old_line,
                    new_line,
                    old_base,
                    new_base,
                    deadline,
                ) {
                    return Emphasis::default();
                }
                old_base += old_line.len();
                new_base += new_line.len();
            }
        }
        old_offset = span_bytes(old_offset, old).end;
        new_offset = span_bytes(new_offset, new).end;
    }
    if Instant::now() >= deadline {
        return Emphasis::default();
    }
    emphasis
}

fn emphasis_lines(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        // Match Similar's exact line boundaries, including bare CR and CRLF.
        let end = text.find(['\r', '\n']).map_or(text.len(), |index| {
            index + 1 + usize::from(text[index..].starts_with("\r\n"))
        });
        let (line, rest) = text.split_at(end);
        text = rest;
        Some(line)
    })
}

fn emphasize_line_pair(
    emphasis: &mut Emphasis,
    old: &str,
    new: &str,
    mut old_pos: usize,
    mut new_pos: usize,
    deadline: Instant,
) -> bool {
    if Instant::now() >= deadline {
        return false;
    }
    let old = old.trim_end_matches(['\r', '\n']);
    let new = new.trim_end_matches(['\r', '\n']);
    if old == new {
        return Instant::now() < deadline;
    }
    let old = inline_tokens(old);
    let new = inline_tokens(new);
    if Instant::now() >= deadline {
        return false;
    }
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(deadline));
    if Instant::now() >= deadline {
        return false;
    }
    for op in ops {
        let old_span = span_bytes(old_pos, &old[op.old_range()]);
        let new_span = span_bytes(new_pos, &new[op.new_range()]);
        old_pos = old_span.end;
        new_pos = new_span.end;
        if op.tag() != DiffTag::Equal {
            emphasis
                .0
                .extend((!old_span.is_empty()).then_some(old_span));
            emphasis
                .1
                .extend((!new_span.is_empty()).then_some(new_span));
        }
    }
    Instant::now() < deadline
}

fn inline_tokens(line: &str) -> Vec<&str> {
    fn word_char(ch: char) -> bool {
        ch.is_ascii_alphanumeric()
            || (ch.is_alphabetic()
                && matches!(ch, '\u{00c0}'..='\u{024f}' | '\u{1e00}'..='\u{1eff}'))
    }

    let mut chars = line.char_indices().peekable();
    let mut tokens = Vec::new();
    while let Some((start, ch)) = chars.next() {
        // Latin words stay intact. CJK, whitespace and Typst punctuation
        // use individual scalars so surrounding text can stay unmarked.
        if word_char(ch) {
            while chars.next_if(|&(_, next)| word_char(next)).is_some() {}
        }
        let end = chars.peek().map_or(line.len(), |&(offset, _)| offset);
        tokens.push(&line[start..end]);
    }
    tokens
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
        let old_bytes = span_bytes(old_offset, old);
        let new_bytes = span_bytes(new_offset, new);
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
    let start = span_bytes(0, &old[..prefix]).end;
    let old = &old[prefix..old.len() - suffix];
    let new = &new[prefix..new.len() - suffix];
    LineChange {
        old: span_bytes(start, old),
        new: span_bytes(start, new),
        removed_lines: old.len(),
        added_lines: new.len(),
    }
}

fn span_bytes(start: usize, slices: &[&str]) -> Range<usize> {
    start..start + slices.iter().map(|slice| slice.len()).sum::<usize>()
}

#[cfg(test)]
mod tests;
