use super::{FileId, PageIndex, PagedDocument, Rope};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};
use thiserror::Error;

/// Epoch changes isolate roots, entry points and compilation settings. Within
/// an epoch, advance the generation on commit, before starting debounce.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct BuildId {
    pub project_epoch: u64,
    pub r#gen: u64,
}

impl BuildId {
    pub const fn new(project_epoch: u64, generation: u64) -> Self {
        Self {
            project_epoch,
            r#gen: generation,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct FileRev(pub u64);

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct ViewEpoch(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectConfig {
    /// Absolute project directory. Main is relative to this directory.
    pub root: PathBuf,
    pub main: PathBuf,
    pub font_paths: Vec<PathBuf>,
    pub package_path: Option<PathBuf>,
    pub package_cache_path: Option<PathBuf>,
    pub inputs: BTreeMap<String, String>,
}

impl ProjectConfig {
    pub fn new(root: impl Into<PathBuf>, main: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            main: main.into(),
            font_paths: Vec::new(),
            package_path: None,
            package_cache_path: None,
            inputs: BTreeMap::new(),
        }
    }
}

/// One committed operation. The snapshot, if present, is a cheap clone of
/// the editor Rope AFTER this operation and is used to recover missing deltas.
#[derive(Clone, Debug)]
pub struct EditTxn {
    pub id: FileId,
    pub base_rev: FileRev,
    pub new_rev: FileRev,
    pub range_utf8: Range<usize>,
    pub inserted: Arc<str>,
    pub rope_snapshot: Option<Rope>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EditError {
    #[error("base revision no longer matches the file")]
    RevisionGap,
    #[error("edit must advance the revision")]
    NonIncreasing,
    #[error("invalid UTF-8 byte range")]
    InvalidRange,
}

impl EditTxn {
    /// Check before applying to the VFS source. Recovery from a revision gap
    /// uses the snapshot independently, never this unchecked byte range.
    pub fn validate(&self, current: FileRev, text: &str) -> Result<(), EditError> {
        if current != self.base_rev {
            return Err(EditError::RevisionGap);
        }
        if self.new_rev <= current {
            return Err(EditError::NonIncreasing);
        }
        if text.get(self.range_utf8.clone()).is_none() {
            return Err(EditError::InvalidRange);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceVersion {
    pub path: PathBuf,
    pub rev: FileRev,
}

pub type SourceMap = HashMap<FileId, SourceVersion>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutlineKind {
    Heading,
    Figure,
    Table,
    Equation,
    Label,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    /// Stable layout instance identity, including repeated includes.
    pub id: u64,
    pub level: u32,
    pub title: String,
    pub page: Option<u32>,
    pub file_id: FileId,
    pub byte_offset: usize,
    pub kind: OutlineKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticHint {
    pub message: String,
    pub location: Option<SourceLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub file_id: FileId,
    pub path: PathBuf,
    pub byte_offset: usize,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticItem {
    /// Project-level diagnostics have no source coordinates.
    pub file_path: Option<PathBuf>,
    pub severity: Severity,
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub byte_range: Option<Range<usize>>,
    pub message: String,
    pub hints: Vec<DiagnosticHint>,
}

#[derive(Debug, Clone)]
pub struct PreviewSnapshot {
    pub id: BuildId,
    /// Sequence of the successful publication that produced this snapshot.
    /// A later failure retaining this snapshot does not change its sequence.
    pub sequence: u64,
    /// Milliseconds since the Unix epoch, recorded once by the compiler on success.
    pub compiled_at_unix_ms: u64,
    pub doc: Arc<PagedDocument>,
    pub pages: Arc<PageIndex>,
    pub source_map: Arc<SourceMap>,
    pub outline: Arc<[OutlineEntry]>,
    pub diagnostics: Arc<[DiagnosticItem]>,
    pub compile_ms: f64,
    pub is_incremental: bool,
}

/// None means unmeasured. Zero is a real sample.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PerfSnapshot {
    pub compile_ms: Option<f64>,
    pub raster_ms: Option<f64>,
    pub cache_used_bytes: Option<u64>,
    pub cache_budget_bytes: Option<u64>,
    pub gpu_used_bytes: Option<u64>,
    pub total_pages: Option<u32>,
    pub current_page: Option<u32>,
    pub active_workers: Option<u32>,
    pub total_workers: Option<u32>,
    pub rss_bytes: Option<u64>,
    pub comemo_active: Option<bool>,
}
