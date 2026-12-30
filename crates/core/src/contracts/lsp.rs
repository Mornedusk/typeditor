//! Language service boundary. Paths are absolute, ranges are half-open UTF-8
//! byte offsets into the corresponding document revision.
use serde::{Deserialize, Serialize};
use std::{ops::Range, path::PathBuf};

pub const BUNDLED_TINYMIST_VERSION: &str = "0.15.14";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LspConfig {
    pub enabled: bool,
    pub override_path: Option<PathBuf>,
    pub font_paths: Vec<PathBuf>,
    pub system_fonts: bool,
    pub inlay_parameter_hints: bool,
    pub inlay_type_hints: bool,
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            override_path: None,
            font_paths: vec![],
            system_fonts: true,
            inlay_parameter_hints: true,
            inlay_type_hints: true,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum LspStatus {
    #[default]
    Stopped,
    Starting,
    Ready {
        version: String,
    },
    Unavailable {
        reason: String,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspLogLevel {
    Lifecycle,
    Request,
    Response,
    Notification,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LspLogEntry {
    /// Monotonic across restarts and log clears within one client.
    pub id: u64,
    /// Milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    pub level: LspLogLevel,
    pub method: String,
    pub detail: String,
    pub elapsed_ms: Option<f64>,
}

/// Counters cover user queries, including any auxiliary requests as one query.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LspTelemetry {
    pub status: LspStatus,
    pub pid: Option<u32>,
    pub main_file: Option<PathBuf>,
    pub open_documents: usize,
    pub requests_completed: u64,
    /// Includes cancellations, timeouts and rejected requests.
    pub requests_failed: u64,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum LspError {
    #[error("Tinymist stopped")]
    Stopped,
    #[error("Tinymist queue full")]
    Busy,
    #[error("Request cancelled or superseded")]
    Cancelled,
    #[error("Tinymist request timed out")]
    Timeout,
    #[error("Invalid document position or range")]
    InvalidRange,
    #[error("{0}")]
    Protocol(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextEdit {
    pub range_utf8: Range<usize>,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCompletionItem {
    pub label: String,
    /// LSP CompletionItemKind, including values from newer servers.
    pub kind: Option<u32>,
    pub detail: Option<String>,
    pub documentation_markdown: Option<String>,
    pub filter_text: Option<String>,
    pub sort_text: Option<String>,
    pub insert_text: String,
    pub is_snippet: bool,
    /// Standard TextEdit or the replacement half of an InsertReplaceEdit.
    pub text_edit: Option<LspTextEdit>,
    /// Optional insertion prefix of that same edit, sharing its new text.
    pub insert_range_utf8: Option<Range<usize>>,
    pub additional_text_edits: Vec<LspTextEdit>,
    pub commit_characters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspHover {
    pub signature: Option<String>,
    pub markdown: String,
    pub range_utf8: Option<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSignatureInfo {
    pub label: String,
    pub documentation_markdown: Option<String>,
    pub parameters: Vec<String>,
    pub active_parameter: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSignatureHelp {
    pub signatures: Vec<LspSignatureInfo>,
    pub active_signature: Option<usize>,
    pub active_parameter: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspInlayKind {
    Type,
    Parameter,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInlayHint {
    pub byte_offset: usize,
    pub label: String,
    pub kind: LspInlayKind,
    pub padding_left: bool,
    pub padding_right: bool,
    pub tooltip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspLocation {
    pub path: PathBuf,
    pub range_utf8: Range<usize>,
    pub line_1based: usize,
    /// Unicode scalar column.
    pub col_1based: usize,
    pub preview_line: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspFileTextEdit {
    pub path: PathBuf,
    /// Open document version, if supplied by the server.
    pub version: Option<i64>,
    /// BLAKE3 of the exact UTF-8 snapshot used to decode the edit ranges.
    pub base_digest: Option<[u8; 32]>,
    /// Ascending and non-overlapping. Apply in reverse order.
    pub edits: Vec<LspTextEdit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LspWorkspaceEdit {
    pub changes: Vec<LspFileTextEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCodeAction {
    pub title: String,
    pub kind: Option<String>,
    pub is_preferred: bool,
    pub edit: Option<LspWorkspaceEdit>,
}
