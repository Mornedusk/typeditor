use super::{SearchError, SearchQuery};
use crate::paths::{key, normal};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::IncrementalIgnore;
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
};

pub(super) struct Filters {
    includes: GlobSet,
    excludes: GlobSet,
}

impl Filters {
    pub fn new(query: &SearchQuery) -> Result<Self, SearchError> {
        Ok(Self {
            includes: globs(&query.files_to_include)?,
            excludes: globs(&query.files_to_exclude)?,
        })
    }

    pub fn excluded(&self, relative: &Path) -> bool {
        relative
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
            || self.excludes.is_match(relative)
    }

    /// Disk traversal already pruned excluded directories and applied ignore
    /// files. Replay both checks for buffers using the same walker's rules.
    pub fn accepts(&self, relative: &Path, rules: Option<&mut IncrementalIgnore>) -> bool {
        !self.excluded(relative)
            && (self.includes.is_empty() || self.includes.is_match(relative))
            && rules.is_none_or(|rules| {
                !relative.ancestors().skip(1).any(|dir| self.excluded(dir))
                    && !rules.matched(relative, false).is_ignore()
            })
    }
}

fn globs(list: &str) -> Result<GlobSet, SearchError> {
    let invalid = |e: globset::Error| SearchError::InvalidPattern(e.to_string());
    let mut builder = GlobSetBuilder::new();
    let mut depth = 0usize;
    // Commas inside {a,b} and character classes belong to the glob.
    for raw in list.split(|ch| {
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        ch == ',' && depth == 0
    }) {
        let raw = raw.trim().replace('\\', "/");
        let rooted = raw.starts_with("./") || raw.starts_with('/');
        let pattern = raw.trim_start_matches("./").trim_matches('/');
        if pattern.is_empty() {
            continue;
        }
        let prefix = if rooted || pattern.starts_with("**/") {
            ""
        } else {
            "**/"
        };
        let mut add = |suffix: &str| -> Result<(), SearchError> {
            builder.add(
                GlobBuilder::new(&format!("{prefix}{pattern}{suffix}"))
                    .literal_separator(true)
                    .case_insensitive(cfg!(any(windows, target_os = "macos")))
                    .build()
                    .map_err(invalid)?,
            );
            Ok(())
        };
        add("")?;
        if !pattern.contains(['*', '?', '[', '{']) || raw.ends_with('/') {
            add("/**")?;
        }
    }
    builder.build().map_err(invalid)
}

pub(super) fn root_path(root: &Path) -> Result<PathBuf, SearchError> {
    std::path::absolute(root)
        .map(|p| normal(&p))
        .map_err(|e| SearchError::Io(root.to_owned(), e))
}

/// Retain display spelling while comparing paths exactly as the VFS does.
/// Overlay keys can be absolute or workspace-relative, including new files.
pub(super) fn buffers<'a>(
    root: &Path,
    overlays: Option<&'a HashMap<PathBuf, String>>,
) -> HashMap<PathBuf, (PathBuf, &'a str)> {
    let mut buffers = HashMap::new();
    let root_id = key(root);
    let depth = root.components().count();
    for (path, text) in overlays.into_iter().flatten() {
        let full = root.join(normal(path));
        let Ok(full) = std::path::absolute(full) else {
            continue;
        };
        let id = key(&full);
        if id.starts_with(&root_id) && !full.components().any(|c| c == Component::ParentDir) {
            // Windows callers may use a different drive or directory case.
            // Use the walker's root spelling so strip_prefix also succeeds.
            let full = root.join(full.components().skip(depth).collect::<PathBuf>());
            buffers.insert(id, (full, text.as_str()));
        }
    }
    buffers
}
