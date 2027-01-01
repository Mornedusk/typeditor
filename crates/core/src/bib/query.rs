use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{
    BibDocument, BibEntry,
    edit::{line_ending, remove_fields},
    parse_bibtex,
};

/// Exports exactly cited entries alongside all string and preamble definitions.
/// Records retain their source order and spelling. Private fields are optional.
/// The caller's document is a snapshot. Export reparses `source` once so that
/// citation order, spans, and private-field names come from the source text.
pub fn export_slim_bibtex(
    source: &str,
    _doc: &BibDocument,
    cited_keys: &HashSet<String>,
    strip_private_fields: bool,
) -> String {
    let doc = parse_bibtex(source);
    let newline = line_ending(source);

    let mut output = String::new();
    let mut append = |record: &str| {
        if record.is_empty() {
            return;
        }
        if !output.is_empty() {
            output.push_str(newline);
        }
        output.push_str(record);
        output.push_str(newline);
    };

    let mut definitions = doc.definitions.iter().peekable();
    for entry in doc
        .entries
        .iter()
        .filter(|entry| cited_keys.contains(&entry.key))
    {
        while let Some(span) = definitions.next_if(|span| span.start < entry.span.start) {
            append(&source[span.clone()]);
        }
        if strip_private_fields {
            append(&remove_fields(source, entry, |name| {
                matches!(
                    name,
                    "file"
                        | "abstract"
                        | "keywords"
                        | "groups"
                        | "bdsk-url-1"
                        | "mendeley-tags"
                        | "timestamp"
                        | "owner"
                )
            }));
        } else {
            append(&source[entry.span.clone()]);
        }
    }
    for span in definitions {
        append(&source[span.clone()]);
    }
    output
}

/// Matches every whitespace-separated query token against the entry's searchable
/// metadata using case-insensitive substrings. A blank query matches any entry.
pub fn matches_query(entry: &BibEntry, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }

    let keywords = entry
        .field("keywords")
        .map_or("", |field| field.display_value.as_str());
    let fields = [
        entry.key.as_str(),
        entry.title(),
        entry.author(),
        entry.year(),
        entry.venue(),
        keywords,
        entry.entry_type.as_str(),
    ]
    .map(fold_for_search);

    fold_for_search(query)
        .split_whitespace()
        .all(|token| fields.iter().any(|field| field.contains(token)))
}

fn fold_for_search(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return if text.bytes().any(|byte| byte.is_ascii_lowercase()) {
            Cow::Owned(text.to_ascii_uppercase())
        } else {
            Cow::Borrowed(text)
        };
    }

    let mut folded = String::with_capacity(text.len());
    // Lowercase first for characters with a distinct capital form, then uppercase
    // to bring alternate lowercase forms such as final sigma together.
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch == 'ı' {
            // Default caseless matching keeps the Turkic dotless i distinct.
            folded.push(ch);
        } else {
            folded.extend(ch.to_uppercase());
        }
    }
    Cow::Owned(folded)
}

/// User preferences for a single bibliography file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct BibSidecarMeta {
    pub pinned_keys: Vec<String>,
}

/// Per-file bibliography preferences keyed by slash-separated relative paths.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(transparent)]
pub struct BibSidecar(pub BTreeMap<String, BibSidecarMeta>);

impl BibSidecar {
    /// Decodes sidecar JSON, returning an empty sidecar if decoding fails.
    pub fn from_json(json: &str) -> Self {
        serde_json::from_str(json).unwrap_or_default()
    }

    /// Serializes the sidecar for storage by the caller.
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    /// Gets metadata for a valid relative path after normalizing separators.
    pub fn get(&self, relative_path: &Path) -> Option<&BibSidecarMeta> {
        self.0.get(&sidecar_key(relative_path)?)
    }

    /// Inserts metadata for a valid relative path, returning whether it was stored.
    pub fn set(&mut self, relative_path: &Path, meta: BibSidecarMeta) -> bool {
        let Some(key) = sidecar_key(relative_path) else {
            return false;
        };
        self.0.insert(key, meta);
        true
    }
}

fn sidecar_key(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    if path.starts_with(['/', '\\']) || path.contains('\0') {
        return None;
    }

    let mut key = String::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        if key.is_empty() {
            if let [letter, b':', ..] = part.as_bytes()
                && letter.is_ascii_alphabetic()
            {
                return None;
            }
        } else {
            key.push('/');
        }
        key.push_str(part);
    }
    (!key.is_empty()).then_some(key)
}
