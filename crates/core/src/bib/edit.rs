use std::collections::HashSet;
use std::ops::Range;

use super::parse::split_tags;
use super::{BibDocument, BibEntry, parse_bibtex};

/// One UTF-8 byte range and the text that replaces it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextPatch {
    pub range: Range<usize>,
    pub replacement: String,
}

/// A new entry. Field values are plain BibTeX content and are enclosed in braces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewBibEntry {
    pub entry_type: String,
    pub key: String,
    pub fields: Vec<(String, String)>,
}

/// Changes to an entry. A field with a value of `None` is removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BibEntryUpdate {
    pub entry_type: Option<String>,
    pub key: Option<String>,
    pub fields: Vec<(String, Option<String>)>,
}

/// A rejected bibliography edit.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BibEditError {
    #[error("citation key is empty")]
    EmptyKey,
    #[error("citation key already exists: {0}")]
    DuplicateKey(String),
    #[error("invalid citation key")]
    InvalidKey,
    #[error("invalid or reserved entry type")]
    InvalidEntryType,
    #[error("invalid field name")]
    InvalidFieldName,
    #[error("invalid field value")]
    InvalidValue,
    #[error("entry index is out of bounds")]
    InvalidIndex,
    #[error("bibliography source differs from the parsed document")]
    StaleDocument,
    #[error("field appears more than once: {0}")]
    AmbiguousField(String),
    #[error("malformed bibliography")]
    MalformedDocument,
}

/// Append a new entry using the first CRLF, LF, or CR line ending in the source.
/// A source without line endings uses LF.
pub fn patch_create_entry(source: &str, spec: &NewBibEntry) -> Result<TextPatch, BibEditError> {
    validate_type(&spec.entry_type)?;
    validate_key(&spec.key)?;
    let fields = spec.fields.iter().map(|(name, value)| (name, Some(value)));
    validate_fields(fields)?;
    let doc = parse_bibtex(source);
    ensure_unique_key(&doc, None, &spec.key)?;
    let eol = line_ending(source);
    let mut replacement = String::new();
    if !source.is_empty() {
        let before_ending = strip_line_ending(source);
        let last_line = before_ending.unwrap_or(source);
        if before_ending.is_none() {
            replacement.push_str(eol);
        }
        if !last_line[line_start(last_line, last_line.len())..]
            .trim()
            .is_empty()
        {
            // A preceding bare CR must stay separate from the new blank line.
            replacement.push_str(if eol == "\n" && source.ends_with('\r') {
                "\r\n"
            } else {
                eol
            });
        }
    }
    let entry_start = source.len() + replacement.len();
    replacement.push('@');
    replacement.push_str(&spec.entry_type);
    replacement.push('{');
    replacement.push_str(&spec.key);
    for (name, value) in &spec.fields {
        replacement.push(',');
        replacement.push_str(eol);
        replacement.push_str("  ");
        push_field(&mut replacement, name, value);
    }
    if spec.fields.is_empty() {
        replacement.push(',');
    } else {
        replacement.push_str(eol);
    }
    replacement.push('}');
    replacement.push_str(eol);
    if !doc.diagnostics.is_empty() {
        // Verify that recovery still reaches the appended entry as its own directive.
        let candidate = [source, &replacement].concat();
        let parsed = parse_bibtex(&candidate);
        if !parsed
            .entries
            .split_last()
            .is_some_and(|(entry, previous)| {
                entry.span == (entry_start..candidate.len() - eol.len())
                    && entry.key == spec.key
                    && previous == doc.entries.as_slice()
            })
        {
            return Err(BibEditError::MalformedDocument);
        }
    }
    Ok(patch(source.len()..source.len(), replacement))
}

/// Edit the entry's type, key, and selected fields with one contiguous patch.
pub fn patch_update_entry(
    source: &str,
    doc: &BibDocument,
    index: usize,
    update: &BibEntryUpdate,
) -> Result<TextPatch, BibEditError> {
    let entry = checked_entry(source, doc, index)?;
    let layout = EntryLayout::read(source, entry)?;
    let fields = update
        .fields
        .iter()
        .map(|(name, value)| (name, value.as_ref()));
    validate_fields(fields)?;
    let mut edits = Vec::new();

    if let Some(entry_type) = &update.entry_type {
        validate_type(entry_type)?;
        if source[layout.entry_type.clone()] != *entry_type {
            edits.push(patch(layout.entry_type.clone(), entry_type.clone()));
        }
    }
    if let Some(key) = &update.key {
        validate_key(key)?;
        ensure_unique_key(doc, Some(index), key)?;
        if entry.key != *key {
            edits.push(patch(entry.key_span.clone(), key.clone()));
        }
    }

    let mut remove = vec![false; entry.fields.len()];
    let mut add = Vec::new();
    for (name, value) in &update.fields {
        let mut matches = entry
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.name.eq_ignore_ascii_case(name));
        match (matches.next(), value) {
            (Some(_), _) if matches.next().is_some() => {
                return Err(BibEditError::AmbiguousField(name.to_ascii_lowercase()));
            }
            (Some((_, field)), Some(value)) => {
                let mut replacement = syntax_comments(&field.raw_value);
                if !replacement.is_empty() {
                    let start = line_start(source, field.span.start);
                    let indent = &source[start..field.span.start];
                    replacement.push_str(if horizontal_space(indent) {
                        indent
                    } else {
                        "  "
                    });
                }
                push_value(&mut replacement, value);
                edits.push(patch(field.value_span.clone(), replacement));
            }
            (Some((index, _)), None) => remove[index] = true,
            (None, Some(value)) => add.push((name, value)),
            (None, None) => {}
        }
    }
    edits.extend(removal_edits(source, entry, &layout.commas, &remove));
    if !add.is_empty() {
        add_fields(source, entry, &layout, &remove, &add, &mut edits);
    }
    Ok(merge_edits(source, entry.span.start, edits))
}

/// Delete an entry and its line when the line contains only that entry.
pub fn patch_delete_entry(
    source: &str,
    doc: &BibDocument,
    index: usize,
) -> Result<TextPatch, BibEditError> {
    let entry = checked_entry(source, doc, index)?;
    let mut range = entry.span.clone();
    let start = line_start(source, range.start);
    let end = first_line_break(&source[range.end..])
        .map_or(source.len(), |line_break| range.end + line_break.end);
    if horizontal_space(&source[start..range.start]) && source[range.end..end].trim().is_empty() {
        range = start..end;
        if let Some(line_break) = first_line_break(&source[end..]) {
            if source[end..end + line_break.start].trim().is_empty() {
                range.end = end + line_break.end;
            }
        } else if end < source.len() && source[end..].trim().is_empty() {
            range.end = source.len();
        }
        if range.end == end
            && let Some(before_ending) = strip_line_ending(&source[..start])
        {
            let previous = line_start(before_ending, before_ending.len());
            if before_ending[previous..].trim().is_empty() {
                range.start = previous;
            }
        }
    }
    Ok(patch(range, String::new()))
}

/// Move an entry between slots, preserving every byte between those slots.
pub fn patch_reorder_entries(
    source: &str,
    doc: &BibDocument,
    from_index: usize,
    to_index: usize,
) -> Result<TextPatch, BibEditError> {
    check_source(source, doc)?;
    let from = entry_at(source, doc, from_index)?;
    entry_at(source, doc, to_index)?;
    if from_index == to_index {
        return Ok(patch(from.span.start..from.span.start, String::new()));
    }

    let first = from_index.min(to_index);
    let last = from_index.max(to_index);
    let slots = &doc.entries[first..=last];
    let mut entries = slots
        .iter()
        .map(|entry| {
            source
                .get(entry.span.clone())
                .ok_or(BibEditError::MalformedDocument)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if from_index < to_index {
        entries.rotate_left(1);
    } else {
        entries.rotate_right(1);
    }
    let start = slots[0].span.start;
    let end = slots[slots.len() - 1].span.end;
    let mut replacement = String::new();
    let mut cursor = start;
    for (slot, raw) in slots.iter().zip(entries) {
        replacement.push_str(
            source
                .get(cursor..slot.span.start)
                .ok_or(BibEditError::MalformedDocument)?,
        );
        replacement.push_str(raw);
        cursor = slot.span.end;
    }
    Ok(minimal_patch(source, patch(start..end, replacement)))
}

/// Set canonical `keywords`, or remove that field when the normalized list is empty.
pub fn patch_set_tags(
    source: &str,
    doc: &BibDocument,
    index: usize,
    tags: &[String],
) -> Result<TextPatch, BibEditError> {
    let tags = split_tags(tags.iter().map(String::as_str));
    let update = BibEntryUpdate {
        fields: vec![(
            "keywords".to_owned(),
            (!tags.is_empty()).then(|| tags.join(", ")),
        )],
        ..BibEntryUpdate::default()
    };
    patch_update_entry(source, doc, index, &update)
}

/// Render the entry after removing the selected fields without reserializing it.
pub(super) fn remove_fields(
    source: &str,
    entry: &BibEntry,
    remove: impl Fn(&str) -> bool,
) -> String {
    let Ok(layout) = EntryLayout::read(source, entry) else {
        return String::new();
    };
    let remove: Vec<_> = entry
        .fields
        .iter()
        .map(|field| remove(&field.name))
        .collect();
    let mut edits = removal_edits(source, entry, &layout.commas, &remove);
    // Typst's BibTeX reader requires braces and a comma after the key.
    if source.as_bytes()[layout.open] == b'(' {
        edits.push(patch(layout.open..layout.open + 1, "{".to_owned()));
        edits.push(patch(layout.close..layout.close + 1, "}".to_owned()));
    }
    if layout.commas.is_empty() {
        edits.push(patch(
            entry.key_span.end..entry.key_span.end,
            ",".to_owned(),
        ));
    }
    let edit = merge_edits(source, entry.span.start, edits);
    let mut result = String::new();
    result.push_str(&source[entry.span.start..edit.range.start]);
    result.push_str(&edit.replacement);
    result.push_str(&source[edit.range.end..entry.span.end]);
    result
}

fn validate_key(key: &str) -> Result<(), BibEditError> {
    if key.trim().is_empty() {
        return Err(BibEditError::EmptyKey);
    }
    if key
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || "@{}(),=%#\"".contains(ch))
    {
        return Err(BibEditError::InvalidKey);
    }
    Ok(())
}

fn identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_-:.".contains(&byte))
}

fn validate_type(value: &str) -> Result<(), BibEditError> {
    if !identifier(value)
        || ["comment", "preamble", "string"]
            .iter()
            .any(|reserved| value.eq_ignore_ascii_case(reserved))
    {
        return Err(BibEditError::InvalidEntryType);
    }
    Ok(())
}

fn validate_fields<'a>(
    fields: impl IntoIterator<Item = (&'a String, Option<&'a String>)>,
) -> Result<(), BibEditError> {
    let mut names = HashSet::new();
    for (name, value) in fields {
        if !identifier(name) {
            return Err(BibEditError::InvalidFieldName);
        }
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(BibEditError::AmbiguousField(name.to_ascii_lowercase()));
        }
        if let Some(value) = value {
            validate_value(value)?;
        }
    }
    Ok(())
}

fn validate_value(value: &str) -> Result<(), BibEditError> {
    let mut depth = 0usize;
    let mut escaped = false;
    for ch in value.chars() {
        if ch.is_control() && !matches!(ch, '\r' | '\n' | '\t') {
            return Err(BibEditError::InvalidValue);
        }
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '{' => depth += 1,
            '}' if depth == 0 => return Err(BibEditError::InvalidValue),
            '}' => depth -= 1,
            _ => {}
        }
    }
    if depth != 0 || escaped {
        return Err(BibEditError::InvalidValue);
    }
    Ok(())
}

fn ensure_unique_key(
    doc: &BibDocument,
    editing: Option<usize>,
    key: &str,
) -> Result<(), BibEditError> {
    if doc
        .entries
        .iter()
        .enumerate()
        .any(|(index, entry)| editing != Some(index) && entry.key == key)
    {
        return Err(BibEditError::DuplicateKey(key.to_owned()));
    }
    Ok(())
}

fn checked_entry<'a>(
    source: &str,
    doc: &'a BibDocument,
    index: usize,
) -> Result<&'a BibEntry, BibEditError> {
    check_source(source, doc)?;
    entry_at(source, doc, index)
}

fn check_source(source: &str, doc: &BibDocument) -> Result<(), BibEditError> {
    if blake3::hash(source.as_bytes()) != doc.source_hash {
        return Err(BibEditError::StaleDocument);
    }
    Ok(())
}

fn entry_at<'a>(
    source: &str,
    doc: &'a BibDocument,
    index: usize,
) -> Result<&'a BibEntry, BibEditError> {
    let entry = doc.entries.get(index).ok_or(BibEditError::InvalidIndex)?;
    if source.get(entry.span.clone()).is_none_or(str::is_empty) {
        return Err(BibEditError::MalformedDocument);
    }
    Ok(entry)
}

struct EntryLayout {
    entry_type: Range<usize>,
    open: usize,
    close: usize,
    // One comma before each field, followed by the optional trailing comma.
    commas: Vec<usize>,
}

impl EntryLayout {
    fn read(source: &str, entry: &BibEntry) -> Result<Self, BibEditError> {
        let raw = source
            .get(entry.span.clone())
            .and_then(|raw| raw.strip_prefix('@'))
            .ok_or(BibEditError::MalformedDocument)?;
        let header = skip_trivia(raw);
        let (kind, tail) = header
            .split_at_checked(entry.entry_type.len())
            .ok_or(BibEditError::MalformedDocument)?;
        let tail = skip_trivia(tail);
        let close_delimiter = match tail.as_bytes().first() {
            Some(b'{') => '}',
            Some(b'(') => ')',
            _ => return Err(BibEditError::MalformedDocument),
        };
        let open = entry.span.end - tail.len();
        let close = entry.span.end - 1;
        let start = entry.span.end - header.len();
        let entry_type = start..start + kind.len();
        if !tail.ends_with(close_delimiter)
            || open >= entry.key_span.start
            || entry.key_span.end > close
            || source.get(entry.key_span.clone()) != Some(entry.key.as_str())
            || !kind.eq_ignore_ascii_case(&entry.entry_type)
        {
            return Err(BibEditError::MalformedDocument);
        }
        let mut previous_end = entry.key_span.end;
        let mut commas = Vec::with_capacity(entry.fields.len() + 1);
        for field in &entry.fields {
            let comma = trivia_comma(source, previous_end..field.span.start)?
                .ok_or(BibEditError::MalformedDocument)?;
            if field.span.start >= field.value_span.start
                || field.value_span.end != field.span.end
                || field.span.end > close
                || source.get(field.value_span.clone()) != Some(field.raw_value.as_str())
                || source.get(field.span.clone()).is_none()
            {
                return Err(BibEditError::MalformedDocument);
            }
            commas.push(comma);
            previous_end = field.span.end;
        }
        commas.extend(trivia_comma(source, previous_end..close)?);
        Ok(Self {
            entry_type,
            open,
            close,
            commas,
        })
    }
}

fn trivia_comma(source: &str, range: Range<usize>) -> Result<Option<usize>, BibEditError> {
    let mut cursor = range.start;
    let mut rest = source.get(range).ok_or(BibEditError::MalformedDocument)?;
    let mut comma = None;
    while !rest.is_empty() {
        let trimmed = skip_trivia(rest);
        cursor += rest.len() - trimmed.len();
        rest = trimmed;
        if rest.starts_with(',') && comma.is_none() {
            comma = Some(cursor);
            cursor += 1;
            rest = &rest[1..];
        } else if !rest.is_empty() {
            return Err(BibEditError::MalformedDocument);
        }
    }
    Ok(comma)
}

fn skip_trivia(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        if !text.starts_with('%') {
            return text;
        }
        text = &text[text.find(['\r', '\n']).unwrap_or(text.len())..];
    }
}

fn removal_edits(
    source: &str,
    entry: &BibEntry,
    commas: &[usize],
    remove: &[bool],
) -> Vec<TextPatch> {
    let mut edits = Vec::new();
    // A terminal run without a trailing comma consumes the separators on its left,
    // except for the comma after the citation key.
    let terminal_start = if commas.len() == remove.len() {
        remove
            .iter()
            .rposition(|removed| !removed)
            .map_or(0, |index| index + 1)
    } else {
        remove.len()
    };
    for (index, field) in entry.fields.iter().enumerate() {
        if !remove[index] {
            continue;
        }
        let preceding = commas[index];
        let comma = if index >= terminal_start {
            (index != 0).then_some(preceding)
        } else {
            Some(commas[index + 1])
        };
        let comments = syntax_comments(&source[field.span.clone()]);
        let mut range = field.span.clone();
        let leading = &source[preceding + 1..range.start];
        let trim_leading = comments.is_empty() && leading.trim().is_empty();
        if trim_leading {
            range.start = preceding + 1;
        }
        if let Some(comma) = comma {
            if comma == preceding && trim_leading {
                range.start = comma;
            } else if comma >= range.end && source[range.end..comma].trim().is_empty() {
                range.end = comma + 1;
            } else {
                edits.push(patch(comma..comma + 1, String::new()));
            }
        }
        edits.push(patch(range, comments));
    }
    edits
}

// Preserve percent comments between syntax tokens in a removed field.
fn syntax_comments(field: &str) -> String {
    let mut comments = String::new();
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut rest = field;
    while let Some(ch) = rest.chars().next() {
        if escaped {
            escaped = false;
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        match ch {
            '\\' if depth > 0 || quoted => escaped = true,
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            '"' if depth == 0 => quoted = !quoted,
            '%' if depth == 0 && !quoted => {
                let end = first_line_break(rest).map_or(rest.len(), |line_break| line_break.end);
                comments.push_str(&rest[..end]);
                rest = &rest[end..];
                continue;
            }
            _ => {}
        }
        rest = &rest[ch.len_utf8()..];
    }
    comments
}

fn add_fields(
    source: &str,
    entry: &BibEntry,
    layout: &EntryLayout,
    remove: &[bool],
    add: &[(&String, &String)],
    edits: &mut Vec<TextPatch>,
) {
    let last_end = entry
        .fields
        .last()
        .map_or(entry.key_span.end, |field| field.span.end);
    let trailing = layout.commas.get(entry.fields.len()).copied();
    // With no trailing comma, removing every field still leaves the key comma.
    let needs_separator = trailing.is_none() && (remove.is_empty() || remove.contains(&false));
    let insertion = trailing.map_or(last_end, |comma| comma + 1);
    let close_line = line_start(source, layout.close);
    let separate_close_line =
        close_line >= last_end && horizontal_space(&source[close_line..layout.close]);
    let mut replacement = String::new();

    if separate_close_line {
        // Leave existing inline comments on the line where they were written.
        if needs_separator {
            edits.push(patch(insertion..insertion, ",".to_owned()));
        }
        let raw = &source[entry.span.clone()];
        let eol = line_ending(raw);
        let indent = entry
            .fields
            .iter()
            .find_map(|field| {
                let start = line_start(source, field.span.start);
                let indent = &source[start..field.span.start];
                horizontal_space(indent).then_some(indent)
            })
            .unwrap_or("  ");
        for (index, (name, value)) in add.iter().enumerate() {
            replacement.push_str(indent);
            push_field(&mut replacement, name, value);
            if index + 1 < add.len() || trailing.is_some() {
                replacement.push(',');
            }
            replacement.push_str(eol);
        }
        edits.push(patch(close_line..close_line, replacement));
    } else {
        if needs_separator {
            replacement.push(',');
        }
        for (index, (name, value)) in add.iter().enumerate() {
            if index > 0 {
                replacement.push(',');
            }
            replacement.push(' ');
            push_field(&mut replacement, name, value);
        }
        if trailing.is_some() {
            replacement.push(',');
        }
        edits.push(patch(insertion..insertion, replacement));
    }
}

fn push_field(output: &mut String, name: &str, value: &str) {
    output.push_str(name);
    output.push_str(" = ");
    push_value(output, value);
}

fn push_value(output: &mut String, value: &str) {
    output.push('{');
    output.push_str(value);
    output.push('}');
}

fn line_start(source: &str, offset: usize) -> usize {
    source[..offset].rfind(['\r', '\n']).map_or(0, |at| at + 1)
}

/// Return the first line ending in the source, defaulting to LF.
pub(super) fn line_ending(source: &str) -> &'static str {
    match first_line_break(source).map(|line_break| &source[line_break]) {
        Some("\r\n") => "\r\n",
        Some("\r") => "\r",
        _ => "\n",
    }
}

fn first_line_break(source: &str) -> Option<Range<usize>> {
    let start = source.find(['\r', '\n'])?;
    let len = if source[start..].starts_with("\r\n") {
        2
    } else {
        1
    };
    Some(start..start + len)
}

fn strip_line_ending(source: &str) -> Option<&str> {
    source
        .strip_suffix("\r\n")
        .or_else(|| source.strip_suffix(['\r', '\n']))
}

fn horizontal_space(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

fn patch(range: Range<usize>, replacement: String) -> TextPatch {
    TextPatch { range, replacement }
}

fn merge_edits(source: &str, anchor: usize, mut edits: Vec<TextPatch>) -> TextPatch {
    edits.retain(|edit| source[edit.range.clone()] != edit.replacement);
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
        return patch(anchor..anchor, String::new());
    };
    let range = first.range.start..last.range.end;
    let mut cursor = range.start;
    let mut replacement = String::new();
    for edit in edits {
        replacement.push_str(&source[cursor..edit.range.start]);
        replacement.push_str(&edit.replacement);
        cursor = edit.range.end;
    }
    minimal_patch(source, patch(range, replacement))
}

fn minimal_patch(source: &str, mut edit: TextPatch) -> TextPatch {
    let mut original = &source[edit.range.clone()];
    let prefix = common_bytes(original.chars(), edit.replacement.chars());
    edit.range.start += prefix;
    original = &original[prefix..];
    let suffix = common_bytes(
        original.chars().rev(),
        edit.replacement[prefix..].chars().rev(),
    );
    edit.range.end -= suffix;
    edit.replacement.truncate(edit.replacement.len() - suffix);
    edit.replacement.drain(..prefix);
    edit
}

fn common_bytes(left: impl Iterator<Item = char>, right: impl Iterator<Item = char>) -> usize {
    left.zip(right)
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum()
}
