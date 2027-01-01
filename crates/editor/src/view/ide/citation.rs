//! Local bibliography results share the language service's completion edit contract.
use super::*;
use rustc_hash::FxHashSet;
use std::borrow::Cow;
use typst::foundations::Repr;
use typst_syntax::{ast, is_id_continue, is_valid_label_literal_id};

/// Bibliography metadata for citation completion and documentation.
/// Keys are inserted as `@key`, `#cite(<key>)`, or `#cite(label("key"))`
/// according to Typst's reference and label syntax.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CitationCatalogEntry {
    pub key: String,
    pub entry_type: String,
    pub title: String,
    pub authors: String,
    pub year: String,
    pub venue: String,
    pub doi: String,
    pub url: String,
    pub abstract_snippet: String,
    pub tags: Vec<String>,
    pub cited_count: usize,
}

// Lookup rows top out at 560 px. A documentation card docks at 280–340 px
// with an 18 px line height. Keep row text to about one line, metadata to
// a few wrapped lines and the abstract to roughly one card of scrolling.
const ROW_CHARS: usize = 52;
const METADATA_CHARS: usize = 72;
const ABSTRACT_CHARS: usize = 360;
const TAGS_SHOWN: usize = 4;
// Ten pages of the lookup's ten visible rows. Every query still considers
// the full catalog until the window fills with highest-priority matches.
const RESULT_LIMIT: usize = 100;

fn compact(value: &str, limit: usize) -> String {
    let mut output = String::new();
    let mut pending_space = false;
    let mut remaining = limit;
    for ch in value.chars() {
        if ch.is_whitespace() {
            pending_space = !output.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        let width = 1 + usize::from(pending_space);
        if width > remaining {
            output.push('…');
            break;
        }
        if pending_space {
            output.push(' ');
            pending_space = false;
        }
        output.push(ch);
        remaining -= width;
    }
    output
}

fn escape_markdown(value: &str) -> String {
    let mut escaped = String::new();
    let leading_digits = value.bytes().take_while(u8::is_ascii_digit).count();
    for (index, ch) in value.char_indices() {
        let block_marker = index == 0 && matches!(ch, '#' | '-' | '+' | '=');
        let ordered_list = leading_digits > 0 && index == leading_digits && matches!(ch, '.' | ')');
        if block_marker
            || ordered_list
            || matches!(
                ch,
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '!' | '~' | '|'
            )
        {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn joined(values: &[String]) -> String {
    let mut line = String::new();
    for value in values.iter().filter(|value| !value.is_empty()) {
        if !line.is_empty() {
            line.push_str(" · ");
        }
        line.push_str(value);
    }
    line
}

fn paragraph(output: &mut String, value: &str) {
    if !value.is_empty() {
        output.push_str("\n\n");
        output.push_str(&escape_markdown(value));
    }
}

pub(super) fn markdown(entry: &CitationCatalogEntry) -> String {
    let mut title = compact(&entry.title, METADATA_CHARS);
    if title.is_empty() {
        title.push('@');
        title.push_str(&compact(&entry.key, METADATA_CHARS - 1));
    }
    let mut output = format!("**{}**", escape_markdown(&title));
    paragraph(
        &mut output,
        &joined(&[
            compact(&entry.authors, METADATA_CHARS),
            compact(&entry.year, METADATA_CHARS),
            compact(&entry.venue, METADATA_CHARS),
        ]),
    );
    let mut extra = vec![compact(&entry.entry_type, METADATA_CHARS)];
    extra.extend(
        entry
            .tags
            .iter()
            .map(|tag| compact(tag, ROW_CHARS))
            .filter(|tag| !tag.is_empty())
            .take(TAGS_SHOWN),
    );
    extra.push(format!("{}×", entry.cited_count));
    paragraph(&mut output, &joined(&extra));
    for (label, value) in [("DOI", &entry.doi), ("URL", &entry.url)] {
        let value = compact(value, METADATA_CHARS);
        if !value.is_empty() {
            paragraph(&mut output, &format!("{label} {value}"));
        }
    }
    paragraph(
        &mut output,
        &compact(&entry.abstract_snippet, ABSTRACT_CHARS),
    );
    output
}

fn detail(entry: &CitationCatalogEntry) -> Option<String> {
    // Leave room for the year and the title even with a long author list.
    let mut authors = compact(&entry.authors, ROW_CHARS / 2);
    let year = compact(&entry.year, ROW_CHARS / 6);
    let title = compact(&entry.title, ROW_CHARS);
    let line = if authors.is_empty() {
        joined(&[title, year])
    } else {
        if !year.is_empty() {
            authors.push_str(" (");
            authors.push_str(&year);
            authors.push(')');
        }
        joined(&[authors, title])
    };
    (!line.is_empty()).then(|| compact(&line, ROW_CHARS))
}

fn folded(value: &str) -> Cow<'_, str> {
    if value.chars().any(char::is_uppercase) {
        Cow::Owned(value.chars().flat_map(char::to_lowercase).collect())
    } else {
        Cow::Borrowed(value)
    }
}

fn rank(entry: &CitationCatalogEntry, query: &str) -> Option<usize> {
    if query.is_empty() {
        return Some(0);
    }
    let key = folded(&entry.key);
    if key == query {
        return Some(0);
    }
    if key.starts_with(query) {
        return Some(1);
    }
    let fields = [&entry.title, &entry.authors, &entry.venue, &entry.year];
    let metadata = fields.into_iter().chain(&entry.tags);
    if key.contains(query) || metadata.clone().any(|field| folded(field).contains(query)) {
        return Some(2);
    }
    std::iter::once(&entry.key)
        .chain(metadata)
        .any(|field| lookup::matches_prefix(field, query))
        .then_some(3)
}

fn text_edit(key: &str, mut range: Range<usize>) -> LspTextEdit {
    // Both tokens require an identifier continuation character immediately
    // after the delimiter. The @ token also leaves final punctuation outside.
    let literal = key.chars().next().is_some_and(is_id_continue) && is_valid_label_literal_id(key);
    let new_text = if literal && !key.ends_with(['.', ':']) {
        key.to_owned()
    } else {
        range.start -= 1;
        if literal {
            format!("#cite(<{key}>)")
        } else {
            format!("#cite(label({}))", key.repr())
        }
    };
    LspTextEdit {
        range_utf8: range,
        new_text,
    }
}

pub(super) fn completions(
    entries: &[CitationCatalogEntry],
    query: &str,
    range: Range<usize>,
) -> Vec<LspCompletionItem> {
    if range.start == 0 || range.start > range.end {
        return Vec::new();
    }
    let query = folded(query.trim());
    let mut seen = FxHashSet::default();
    let mut ranked = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for entry in entries {
        if entry.key.trim().is_empty() || entry.key.chars().any(char::is_control) {
            continue;
        }
        if let Some(index) = rank(entry, &query)
            && ranked[index].len() < RESULT_LIMIT
            && seen.insert(entry.key.as_str())
        {
            ranked[index].push(entry);
            if ranked[0].len() == RESULT_LIMIT {
                break;
            }
        }
    }
    ranked
        .into_iter()
        .flatten()
        .take(RESULT_LIMIT)
        .map(|entry| {
            let edit = text_edit(&entry.key, range.clone());
            LspCompletionItem {
                label: entry.key.clone(),
                kind: Some(18), // LSP Reference.
                detail: detail(entry),
                documentation_markdown: Some(markdown(entry)),
                filter_text: None,
                sort_text: None,
                insert_text: edit.new_text.clone(),
                is_snippet: false,
                text_edit: Some(edit),
                insert_range_utf8: None,
                additional_text_edits: Vec::new(),
                commit_characters: Vec::new(),
            }
        })
        .collect()
}

fn label_key(value: &str) -> Option<Cow<'_, str>> {
    if let Some(key) = value.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        return is_valid_label_literal_id(key).then_some(Cow::Borrowed(key));
    }
    if let Some(arg) = value
        .strip_prefix("label(")
        .and_then(|s| s.strip_suffix(')'))
        && arg.starts_with('"')
        && arg.ends_with('"')
    {
        let code = typst_syntax::parse_code(arg);
        let mut nodes = code.children();
        if let Some(value) = nodes.next().and_then(|node| node.cast::<ast::Str>())
            && nodes.next().is_none()
        {
            return Some(Cow::Owned(value.get().into()));
        }
    }
    None
}

fn edit_key(value: &str) -> Cow<'_, str> {
    let label = value
        .strip_prefix("#cite(")
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(value);
    label_key(label).unwrap_or_else(|| Cow::Borrowed(value.strip_prefix('@').unwrap_or(value)))
}

fn replacement(item: &LspCompletionItem) -> &str {
    item.text_edit
        .as_ref()
        .map_or(&item.insert_text, |edit| &edit.new_text)
}

pub(super) fn merge(local: &mut Vec<LspCompletionItem>, remote: Vec<LspCompletionItem>) {
    let mut keys = FxHashSet::default();
    local.retain(|item| keys.insert(item.label.clone()));
    // Tinymist's title aliases have a different label and the same edit as
    // the key row. Keep surviving items intact, including their extra edits.
    local.extend(remote.into_iter().filter(|item| {
        let value = replacement(item);
        let value = if item.is_snippet {
            Cow::Owned(edits::snippet(value).0)
        } else {
            Cow::Borrowed(value)
        };
        !keys.contains(edit_key(&value).as_ref())
    }));
}

#[cfg(test)]
mod tests;
