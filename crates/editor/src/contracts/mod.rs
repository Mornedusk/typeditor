//! The GPUI editor is the sole writer. Every committed mutation crosses
//! the VFS boundary once as an EditTxn, including an IME commit.
use std::ops::Range;
use typeditor_core::contracts::{AppIntent, EditTxn, FileId, FileRev};
use typeditor_core::lsp::{LspLocation, LspWorkspaceEdit};
use typeditor_theme::contracts::SyntaxRole;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxMode {
    Markup,
    Math,
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub range_utf8: Range<usize>,
    pub role: SyntaxRole,
}

/// Preserve direction across formatting and composition cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorSelection {
    pub file_id: FileId,
    pub rev: FileRev,
    pub anchor_utf8: usize,
    pub head_utf8: usize,
    pub mode: SyntaxMode,
}

#[derive(Debug, Clone)]
pub enum EditorEvent {
    Committed(EditTxn),
    SelectionChanged(EditorSelection),
    /// Analysis updated the insertion context without moving the selection.
    SyntaxModeChanged,
    Intent(AppIntent),
}

/// Workbench-owned operations. The editor never writes other documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspEditorEvent {
    NavigateLocation(LspLocation),
    ReferencesReady {
        symbol: String,
        locations: Vec<LspLocation>,
    },
    ApplyWorkspaceEdit {
        title: String,
        edit: LspWorkspaceEdit,
    },
    LspNotice(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlayHintsConfig {
    pub enabled: bool,
    pub parameter_names: bool,
    pub type_hints: bool,
}

impl Default for InlayHintsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            parameter_names: true,
            type_hints: true,
        }
    }
}
