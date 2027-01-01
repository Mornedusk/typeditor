use std::{sync::LazyLock, time::Instant};

use regex::Regex;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use typst::foundations::{Str, Value};
use typst_syntax::is_newline;

use super::{DiffStats, Markers, blocks::normalize_lines};

// Words are grouped outside East Asian scripts. The intervening runs are
// segmented into graphemes using Typst's own Unicode segmentation.
static WORD_OR_SPACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"[\p{Alphabetic}\p{Number}&&[^\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]]",
        r"[\p{Alphabetic}\p{Number}\p{Mark}&&[^\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]]*|\s+",
    ))
    .expect("valid redline token pattern")
});

fn units(source: &str) -> Vec<&str> {
    let mut units = Vec::new();
    let mut offset = 0;
    for word in WORD_OR_SPACE.find_iter(source) {
        push_graphemes(&mut units, &source[offset..word.start()]);
        units.push(word.as_str());
        offset = word.end();
    }
    push_graphemes(&mut units, &source[offset..]);
    units
}

fn push_graphemes<'a>(units: &mut Vec<&'a str>, source: &'a str) {
    if source.is_ascii() {
        units.extend((0..source.len()).map(|offset| &source[offset..offset + 1]));
        return;
    }
    let mut offset = 0;
    for cluster in Str::from(source).clusters().iter() {
        if let Value::Str(cluster) = cluster {
            units.push(&source[offset..offset + cluster.as_str().len()]);
            offset += cluster.as_str().len();
        }
    }
}

fn counted(units: &[&str]) -> usize {
    units.iter().filter(|unit| !unit.trim().is_empty()).count()
}

pub(super) fn count(source: &str) -> usize {
    counted(&units(source))
}

pub(super) fn render(
    output: &mut String,
    markers: &Markers,
    old: &str,
    new: &str,
    stats: &mut DiffStats,
    deadline: Instant,
) {
    let old_units = units(old);
    let new_units = units(new);
    let old_keys: Vec<_> = old_units.iter().map(|unit| normalize_lines(unit)).collect();
    let new_keys: Vec<_> = new_units.iter().map(|unit| normalize_lines(unit)).collect();
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old_keys, &new_keys, Some(deadline));
    let mut old_offset = 0;
    let mut new_offset = 0;
    for op in ops {
        let old_slice = &old_units[op.old_range()];
        let new_slice = &new_units[op.new_range()];
        let old_end = old_offset + old_slice.iter().map(|unit| unit.len()).sum::<usize>();
        let new_end = new_offset + new_slice.iter().map(|unit| unit.len()).sum::<usize>();
        let removed = &old[old_offset..old_end];
        let added = &new[new_offset..new_end];
        if op.tag() == DiffTag::Equal {
            output.push_str(added);
        } else {
            stats.deleted_units += counted(old_slice);
            stats.added_units += counted(new_slice);
            if !removed.is_empty() {
                let (prefix, body, suffix) = edges(removed);
                if !prefix.is_empty()
                    && !body.is_empty()
                    && new_offset > 0
                    && !new[..new_offset].ends_with(char::is_whitespace)
                {
                    output.push(' ');
                }
                markers.deleted(output, body);
                let current_tail = &new[new_offset..];
                let latin_replacement = body.ends_with(|c: char| c.is_ascii_alphanumeric())
                    && added.starts_with(|c: char| c.is_ascii_alphanumeric());
                if latin_replacement
                    || (!suffix.is_empty()
                        && !body.is_empty()
                        && !current_tail.is_empty()
                        && !current_tail.starts_with(char::is_whitespace))
                {
                    output.push(' ');
                }
            }
            if !added.is_empty() {
                render_added(output, markers, added);
            }
        }
        old_offset = old_end;
        new_offset = new_end;
    }
}

fn edges(source: &str) -> (&str, &str, &str) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return ("", source, "");
    }
    let start = source.len() - source.trim_start().len();
    let end = start + trimmed.len();
    (&source[..start], trimmed, &source[end..])
}

fn render_added(output: &mut String, markers: &Markers, source: &str) {
    // Keep current physical newlines and continuation indentation in markup.
    // In particular, removing a newline from a list changes the item's extent.
    for part in source.split_inclusive(is_newline) {
        let (line, newline) = part.split_at(part.trim_end_matches(is_newline).len());
        if line.trim().is_empty() && !newline.is_empty() {
            output.push_str(line);
        } else if !line.is_empty() {
            let (prefix, body, suffix) = edges(line);
            output.push_str(prefix);
            markers.added(output, body);
            output.push_str(suffix);
        }
        output.push_str(newline);
    }
}
