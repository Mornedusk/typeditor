use super::{BuildId, FileId, FileRev, SourceLocation, ViewEpoch};
use std::{ops::Range, path::PathBuf};
use typst::introspection::PagedPosition;
use typst::layout::{Abs, Point};
pub use typst_ide::CompletionKind;

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionItem {
    pub kind: CompletionKind,
    pub label: String,
    /// Snippet syntax is retained. Use the label when Typst omits apply.
    pub insert_text: String,
    pub detail: Option<String>,
    pub replace_utf8: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverInfo {
    pub range_utf8: Range<usize>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PagePosition {
    pub page_1based: u32,
    pub x_pt: f64,
    pub y_pt: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PositionError {
    #[error("physical page number is zero or out of range")]
    InvalidPage,
    #[error("coordinates must be finite")]
    NonFinite,
}

impl TryFrom<PagedPosition> for PagePosition {
    type Error = PositionError;

    fn try_from(pos: PagedPosition) -> Result<Self, PositionError> {
        let page_1based = u32::try_from(pos.page.get()).map_err(|_| PositionError::InvalidPage)?;
        let (x_pt, y_pt) = (pos.point.x.to_pt(), pos.point.y.to_pt());
        if !x_pt.is_finite() || !y_pt.is_finite() {
            return Err(PositionError::NonFinite);
        }
        Ok(Self {
            page_1based,
            x_pt,
            y_pt,
        })
    }
}

impl TryFrom<PagePosition> for PagedPosition {
    type Error = PositionError;

    fn try_from(pos: PagePosition) -> Result<Self, PositionError> {
        let page = std::num::NonZeroUsize::new(pos.page_1based as usize)
            .ok_or(PositionError::InvalidPage)?;
        if !pos.x_pt.is_finite() || !pos.y_pt.is_finite() {
            return Err(PositionError::NonFinite);
        }
        Ok(Self {
            page,
            point: Point::new(Abs::pt(pos.x_pt), Abs::pt(pos.y_pt)),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JumpTarget {
    File {
        file_id: FileId,
        path: PathBuf,
        byte_offset: usize,
        line: usize,
        col: usize,
    },
    Page {
        page_1based: u32,
        x_pt: f64,
        y_pt: f64,
    },
    Url(String),
    None,
}

impl From<SourceLocation> for JumpTarget {
    fn from(loc: SourceLocation) -> Self {
        Self::File {
            file_id: loc.file_id,
            path: loc.path,
            byte_offset: loc.byte_offset,
            line: loc.line,
            col: loc.col,
        }
    }
}

impl From<PagePosition> for JumpTarget {
    fn from(pos: PagePosition) -> Self {
        Self::Page {
            page_1based: pos.page_1based,
            x_pt: pos.x_pt,
            y_pt: pos.y_pt,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SyncLockState {
    #[default]
    Following,
    PausedByScroll,
    ClickOnly,
}

/// All pulse timestamps use the same monotonic session clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeaconTarget {
    pub page_1based: u32,
    pub x_pt: f64,
    pub y_pt: f64,
    pub width_pt: f64,
    pub height_pt: f64,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorPulseTarget {
    pub file_path: PathBuf,
    pub line_0based: usize,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CursorQuery {
    pub build_id: BuildId,
    pub query_id: u64,
    pub file_id: FileId,
    pub rev: FileRev,
    pub byte_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClickQuery {
    pub build_id: BuildId,
    /// Publication sequence of the snapshot displayed when the click occurred.
    pub sequence: u64,
    pub query_id: u64,
    pub view_epoch: ViewEpoch,
    pub position: PagePosition,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum LayoutPreset {
    #[default]
    Split,
    Write,
    Review,
}

/// Commands cross layer boundaries without importing any UI or encoder type.
/// Export opens the confirmation dialog. Theme switching toggles light/dark.
#[derive(Debug, Clone, PartialEq)]
pub enum AppIntent {
    OpenFile(PathBuf),
    SetMainEntry(PathBuf),
    JumpToSource(SourceLocation),
    JumpToPage(PagePosition),
    InsertText(String),
    InsertImport(String),
    TriggerExport,
    ToggleDarkPaper,
    SetLayoutPreset(LayoutPreset),
    FormatDocument,
    SwitchTheme,
}
