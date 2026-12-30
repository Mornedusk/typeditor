use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::PathBuf,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub pattern: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub files_to_include: String,
    pub files_to_exclude: String,
    pub use_ignore_files: bool,
    pub only_open_files: bool,
    /// Limits reported matches across the entire workspace.
    pub max_results: usize,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            files_to_include: String::new(),
            files_to_exclude: String::new(),
            use_ignore_files: true,
            only_open_files: false,
            max_results: 20_000,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplaceSpec {
    pub replacement: String,
    pub preserve_case: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    /// One-based, as displayed by the search panel.
    pub line_number: usize,
    /// Full half-open UTF-8 byte range in the source.
    pub byte_range: Range<usize>,
    /// File offset of the start of the original line, before preview cropping.
    pub line_byte_offset: usize,
    /// At most 512 UTF-8 bytes from the first line of the match.
    pub line_text: String,
    /// Visible portion of the match, relative to `line_text`.
    pub match_in_preview: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSearchResult {
    pub path: PathBuf,
    /// Slash-separated path relative to the workspace root.
    pub rel_path: String,
    /// BLAKE3 of the complete disk or open-buffer bytes read by this scan.
    pub content_digest: [u8; 32],
    pub matches: Vec<SearchMatch>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEvent {
    /// One batch per matching file. Files arrive in completion order.
    File(FileSearchResult),
    /// A non-fatal traversal or file read error.
    Error(String),
    /// Counts reflect only the files and matches emitted to the receiver.
    Completed {
        total_files: usize,
        total_matches: usize,
        elapsed_ms: u64,
        truncated: bool,
    },
    Cancelled,
    InvalidPattern(String),
}

/// Use the paths and original ranges from the search stream.
#[derive(Clone, Debug, Default)]
pub struct SearchDismissals {
    pub files: HashSet<PathBuf>,
    pub matches: HashMap<PathBuf, HashSet<Range<usize>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplaceResult {
    pub files_modified: usize,
    pub replacements_made: usize,
    /// Apply on the editor thread only if the corresponding buffer is current.
    pub updated_overlays: Vec<(PathBuf, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("cannot search text: {0}")]
    Text(#[from] std::io::Error),
    #[error("{0}")]
    InvalidPattern(String),
    #[error("search results are out of date for {0}")]
    Stale(PathBuf),
    #[error("invalid workspace search path: {0}")]
    InvalidPath(PathBuf),
    #[error("{0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
}
