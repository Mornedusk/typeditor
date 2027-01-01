use std::{borrow::Cow, sync::LazyLock, time::Instant};

use regex::Regex;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use typst::foundations::{Str, Value};
use typst_syntax::is_newline;

use super::{
    DiffStats, LexicalEquations, Markers,
    blocks::{Equation, normalize_lines},
};

// Prose ranges come from Text, Space and Linebreak nodes. Keep a forced
// break with its following whitespace so a splice cannot turn it into an escape.
// Group words outside East Asian scripts and segment the rest with Typst.
static PROSE_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"[\p{Alphabetic}\p{Number}&&[^\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]]",
        r"[\p{Alphabetic}\p{Number}\p{Mark}&&[^\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]]*|\\\s*|\s+",
    ))
    .expect("valid redline token pattern")
});

#[derive(Clone, Copy)]
struct Unit<'a> {
    source: &'a str,
    equation: Option<bool>,
}

fn units<'a>(source: &'a str, equations: &[Equation]) -> Vec<Unit<'a>> {
    let mut units = Vec::new();
    let mut start = 0;
    for equation in equations {
        prose_units(&mut units, &source[start..equation.range.start]);
        units.push(Unit {
            source: &source[equation.range.clone()],
            equation: Some(equation.block),
        });
        start = equation.range.end;
    }
    prose_units(&mut units, &source[start..]);
    units
}

fn prose_units<'a>(units: &mut Vec<Unit<'a>>, source: &'a str) {
    let mut offset = 0;
    for word in PROSE_TOKEN.find_iter(source) {
        push_graphemes(units, &source[offset..word.start()]);
        units.push(prose(word.as_str()));
        offset = word.end();
    }
    push_graphemes(units, &source[offset..]);
}

fn prose(source: &str) -> Unit<'_> {
    Unit {
        source,
        equation: None,
    }
}

fn push_graphemes<'a>(units: &mut Vec<Unit<'a>>, source: &'a str) {
    if source.is_ascii() {
        units.extend((0..source.len()).map(|offset| prose(&source[offset..offset + 1])));
        return;
    }
    let mut offset = 0;
    for cluster in Str::from(source).clusters().iter() {
        if let Value::Str(cluster) = cluster {
            units.push(prose(&source[offset..offset + cluster.as_str().len()]));
            offset += cluster.as_str().len();
        }
    }
}

fn counted(units: &[Unit<'_>]) -> usize {
    units
        .iter()
        .filter(|unit| !unit.source.starts_with('\\') && !unit.source.trim().is_empty())
        .count()
}

type BodyText<'a> = (&'a str, &'a [Equation]);

fn keys<'a>(units: &[Unit<'a>]) -> Vec<(Cow<'a, str>, Option<bool>)> {
    units
        .iter()
        .map(|unit| (normalize_lines(unit.source), unit.equation))
        .collect()
}

fn byte_len(units: &[Unit<'_>]) -> usize {
    units.iter().map(|unit| unit.source.len()).sum()
}

pub(super) fn render(
    output: &mut String,
    markers: &Markers,
    lexical: &mut LexicalEquations,
    old: BodyText<'_>,
    new: BodyText<'_>,
    stats: &mut DiffStats,
    deadline: Instant,
) {
    let (old, old_equations) = old;
    let (new, new_equations) = new;
    if old == new || normalize_lines(old) == normalize_lines(new) {
        output.push_str(new);
        return;
    }
    let old_units = units(old, old_equations);
    let new_units = units(new, new_equations);
    let old_keys = keys(&old_units);
    let new_keys = keys(&new_units);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old_keys, &new_keys, Some(deadline));
    let mut old_offset = 0;
    let mut new_offset = 0;
    let mut remaining = ops.as_slice();
    while let Some((op, rest)) = remaining.split_first() {
        let mut old_range = op.old_range();
        let mut new_range = op.new_range();
        remaining = rest;
        if op.tag() != DiffTag::Equal && !old_equations.is_empty() && !new_equations.is_empty() {
            let mut old_count = equation_count(&old_units[old_range.clone()]);
            let mut new_count = equation_count(&new_units[new_range.clone()]);
            // Horizontal whitespace can align after one equation and before
            // its replacement when surrounding words also change. Recover
            // that pair without crossing unchanged words or line boundaries.
            while old_count != new_count
                && let [space, next, rest @ ..] = remaining
                && space.tag() == DiffTag::Equal
                && next.tag() != DiffTag::Equal
                && new_units[space.new_range()].iter().all(|unit| {
                    unit.source
                        .chars()
                        .all(|c| c.is_whitespace() && !is_newline(c))
                })
            {
                let old_next = equation_count(&old_units[next.old_range()]);
                let new_next = equation_count(&new_units[next.new_range()]);
                if old_count.cmp(&new_count).reverse() != old_next.cmp(&new_next) {
                    break;
                }
                old_count += old_next;
                new_count += new_next;
                old_range.end = next.old_range().end;
                new_range.end = next.new_range().end;
                remaining = rest;
            }
        }
        let old_slice = &old_units[old_range];
        let new_slice = &new_units[new_range];
        let old_end = old_offset + byte_len(old_slice);
        let new_end = new_offset + byte_len(new_slice);
        if op.tag() == DiffTag::Equal {
            output.push_str(&new[new_offset..new_end]);
        } else {
            stats.deleted_units += counted(old_slice);
            stats.added_units += counted(new_slice);
            render_change(
                output,
                markers,
                lexical,
                (&old[old_offset..old_end], old_slice),
                (new, new_offset, new_slice),
            );
        }
        old_offset = old_end;
        new_offset = new_end;
    }
}

fn equation_count(units: &[Unit<'_>]) -> usize {
    units.iter().filter(|unit| unit.equation.is_some()).count()
}

fn render_change(
    output: &mut String,
    markers: &Markers,
    lexical: &mut LexicalEquations,
    (mut old, old_units): (&str, &[Unit<'_>]),
    (new, mut new_offset, new_units): (&str, usize, &[Unit<'_>]),
) {
    let mut old_spans = old_units.split_inclusive(|unit| unit.equation.is_some());
    let mut new_spans = new_units.split_inclusive(|unit| unit.equation.is_some());
    loop {
        let old_span = old_spans.next();
        let new_span = new_spans.next();
        if old_span.is_none() && new_span.is_none() {
            break;
        }
        let (old_len, old_eq) = prose_and_equation(old_span.unwrap_or_default());
        let (new_len, new_eq) = prose_and_equation(new_span.unwrap_or_default());
        render_prose_change(
            output,
            markers,
            &old[..old_len],
            new,
            new_offset..new_offset + new_len,
        );
        old = &old[old_len..];
        new_offset += new_len;
        if let Some((source, block)) = old_eq {
            lexical.delete(output, markers, source, block);
            old = &old[source.len()..];
        }
        if let Some((source, block)) = new_eq {
            markers.equation(output, "add", source, block);
            new_offset += source.len();
        }
    }
}

fn prose_and_equation<'a>(units: &[Unit<'a>]) -> (usize, Option<(&'a str, bool)>) {
    let equation = units
        .last()
        .and_then(|unit| unit.equation.map(|block| (unit.source, block)));
    (
        byte_len(&units[..units.len() - usize::from(equation.is_some())]),
        equation,
    )
}

fn render_prose_change(
    output: &mut String,
    markers: &Markers,
    removed: &str,
    current: &str,
    range: std::ops::Range<usize>,
) {
    let added = &current[range.clone()];
    if !removed.is_empty() {
        let (prefix, body, suffix) = edges(removed);
        if !prefix.is_empty()
            && !body.is_empty()
            && range.start > 0
            && !current[..range.start].ends_with(char::is_whitespace)
        {
            output.push(' ');
        }
        render_deleted(output, markers, body);
        let current_tail = &current[range.start..];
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

fn render_deleted(output: &mut String, markers: &Markers, source: &str) {
    if !source.contains('\\') {
        markers.deleted(output, source);
        return;
    }
    let mut parts = source
        .split('\\')
        .map(str::trim)
        .filter(|part| !part.is_empty());
    if let Some(first) = parts.next() {
        markers.deleted(output, first);
        for part in parts {
            output.push(' ');
            markers.deleted(output, part);
        }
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

fn render_added(output: &mut String, markers: &Markers, mut source: &str) {
    while let Some((before, after)) = source.split_once('\\') {
        render_added_text(output, markers, before);
        let rest = after.trim_start();
        output.push('\\');
        output.push_str(&after[..after.len() - rest.len()]);
        source = rest;
    }
    render_added_text(output, markers, source);
}

fn render_added_text(output: &mut String, markers: &Markers, source: &str) {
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
