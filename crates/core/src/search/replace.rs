use super::{
    FileSearchResult, Pattern, ReplaceResult, ReplaceSpec, SearchDismissals, SearchError,
    SearchQuery, buffers, pattern::Hit, root_path,
};
use crate::paths::key;
use grep_matcher::{Captures, Matcher};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempPath};

/// Replace all occurrences in a buffer, independent of the workspace
/// reporting limit. Returns the resulting text and replacement count.
pub fn replace_in_text(
    text: &str,
    query: &SearchQuery,
    spec: &ReplaceSpec,
) -> Result<(String, usize), SearchError> {
    Replacer::new(query, spec)?.apply(text, |_| true)
}

struct Replacer<'a> {
    pattern: Pattern,
    spec: &'a ReplaceSpec,
    template: Option<String>,
}

impl<'a> Replacer<'a> {
    fn new(query: &SearchQuery, spec: &'a ReplaceSpec) -> Result<Self, SearchError> {
        Ok(Self {
            pattern: Pattern::new(query)?,
            spec,
            template: query.use_regex.then(|| template(&spec.replacement)),
        })
    }

    fn apply(
        &self,
        text: &str,
        mut selected: impl FnMut(&Hit<'_>) -> bool,
    ) -> Result<(String, usize), SearchError> {
        let mut output = String::new();
        let mut count = 0;
        let mut cursor = 0;
        let matcher = &self.pattern.matcher;
        let mut captures = matcher.new_captures().map_err(io::Error::from)?;
        let mut expanded = Vec::new();
        let mut invalid = false;
        self.pattern
            .scan(&mut Pattern::searcher(), text.as_bytes(), |hit| {
                if !selected(&hit) {
                    return true;
                }
                let replacement = if let Some(template) = &self.template {
                    let bytes = hit.subject.as_bytes();
                    if !matcher
                        .captures_at(bytes, hit.range.start - hit.start, &mut captures)
                        .unwrap_or(false)
                    {
                        invalid = true;
                        return false;
                    }
                    expanded.clear();
                    captures.interpolate(
                        |name| matcher.capture_index(name),
                        bytes,
                        template.as_bytes(),
                        &mut expanded,
                    );
                    let Ok(value) = std::str::from_utf8(&expanded) else {
                        invalid = true;
                        return false;
                    };
                    value
                } else {
                    &self.spec.replacement
                };
                output.push_str(&text[cursor..hit.range.start]);
                if self.spec.preserve_case {
                    output.push_str(&preserve(&text[hit.range.clone()], replacement));
                } else {
                    output.push_str(replacement);
                }
                count += 1;
                cursor = hit.range.end;
                true
            })?;
        if invalid {
            return Err(SearchError::InvalidPattern(
                "capture is not valid UTF-8".into(),
            ));
        }
        output.push_str(&text[cursor..]);
        Ok((output, count))
    }
}

// Delimit numeric references so that "$1suffix" retains the literal suffix.
fn template(source: &str) -> String {
    let mut result = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.peek() {
                Some('n') => {
                    chars.next();
                    result.push('\n');
                }
                Some('t') => {
                    chars.next();
                    result.push('\t');
                }
                Some('\\') => {
                    chars.next();
                    result.push('\\');
                }
                _ => result.push(c),
            },
            '$' if chars.next_if_eq(&'$').is_some() => result.push_str("$$"),
            '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                result.push_str("${");
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    result.push(digit);
                }
                result.push('}');
            }
            _ => result.push(c),
        }
    }
    result
}

fn preserve<'a>(matched: &str, replacement: &'a str) -> Cow<'a, str> {
    let mut letters = matched
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase());
    let Some(first) = letters.next() else {
        return Cow::Borrowed(replacement);
    };
    if first.is_uppercase() && letters.clone().all(char::is_uppercase) {
        return Cow::Owned(replacement.to_uppercase());
    }
    if letters.all(char::is_lowercase) {
        if first.is_lowercase() {
            return Cow::Owned(replacement.to_lowercase());
        }
        let mut chars = replacement.chars();
        if let Some(initial) = chars.next() {
            let mut output = initial.to_uppercase().to_string();
            output.push_str(&chars.as_str().to_lowercase());
            return Cow::Owned(output);
        }
    }
    Cow::Borrowed(replacement)
}

/// Apply only the reviewed matches still present in the supplied batches.
/// Pass the current open buffers, including clean tabs. All selected ranges
/// are checked before committing any file. Each rename is atomic, but an I/O
/// error during the commit phase can leave earlier files already committed.
pub fn replace_in_files(
    root: &Path,
    files: &[FileSearchResult],
    query: &SearchQuery,
    spec: &ReplaceSpec,
    overlays: Option<&HashMap<PathBuf, String>>,
    dismissed: &SearchDismissals,
) -> Result<ReplaceResult, SearchError> {
    let replacer = Replacer::new(query, spec)?;
    let root = root_path(root)?;
    let canonical = root
        .canonicalize()
        .map_err(|e| SearchError::Io(root.clone(), e))?;
    let buffers = buffers(&root, overlays);
    let root_id = key(&root);
    let mut result = ReplaceResult::default();
    let mut pending = Vec::new();
    let mut seen = HashSet::new();

    for file in files {
        let path = &file.path;
        if dismissed.files.contains(path) {
            continue;
        }
        let skipped = dismissed.matches.get(path);
        let mut selected: HashMap<_, _> = file
            .matches
            .iter()
            .filter(|m| !skipped.is_some_and(|set| set.contains(&m.byte_range)))
            .map(|m| (m.byte_range.clone(), m))
            .collect();
        if selected.is_empty() {
            continue;
        }
        let id = key(path);
        if !id.starts_with(&root_id) || !seen.insert(id.clone()) {
            return Err(SearchError::InvalidPath(path.clone()));
        }
        let overlay = buffers.get(&id);
        let disk;
        let text = if let Some((_, text)) = overlay {
            *text
        } else {
            if query.only_open_files {
                return Err(SearchError::Stale(path.clone()));
            }
            check_path(&canonical, path)?;
            disk = fs::read_to_string(path).map_err(|e| SearchError::Io(path.clone(), e))?;
            if disk.contains('\0') {
                return Err(SearchError::Stale(path.clone()));
            }
            &disk
        };
        let (updated, count) = replacer.apply(text, |hit| {
            if selected
                .get(&hit.range)
                .is_some_and(|m| **m == hit.preview())
            {
                selected.remove(&hit.range);
                return true;
            }
            false
        })?;
        if !selected.is_empty() {
            return Err(SearchError::Stale(path.clone()));
        }
        if updated == text {
            continue;
        }
        if let Some((open_path, _)) = overlay {
            result.updated_overlays.push((open_path.clone(), updated));
        } else {
            let temp = stage(path, &updated).map_err(|e| SearchError::Io(path.clone(), e))?;
            pending.push((path, temp, blake3::hash(text.as_bytes())));
        }
        result.files_modified += 1;
        result.replacements_made += count;
    }
    for (path, temp, before) in pending {
        check_path(&canonical, path)?;
        let current = fs::read(path).map_err(|e| SearchError::Io(path.clone(), e))?;
        if blake3::hash(&current) != before {
            return Err(SearchError::Stale(path.clone()));
        }
        temp.persist(path)
            .map_err(|e| SearchError::Io(path.clone(), e.error))?;
    }
    Ok(result)
}

fn check_path(root: &Path, path: &Path) -> Result<(), SearchError> {
    let real = path
        .canonicalize()
        .map_err(|e| SearchError::Io(path.to_owned(), e))?;
    if !real.starts_with(root) || path.is_symlink() || !path.is_file() {
        return Err(SearchError::InvalidPath(path.to_owned()));
    }
    Ok(())
}

fn stage(path: &Path, updated: &str) -> io::Result<TempPath> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(updated.as_bytes())?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    // Close the handle so large edits do not exhaust descriptor limits.
    Ok(temp.into_temp_path())
}
