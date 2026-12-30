//! A job owns a lease on exactly one successful document, independent of
//! preview DPI, paper mode and cache residency.
use std::{path::PathBuf, sync::Arc};
use typeditor_core::contracts::{BuildId, PreviewSnapshot};

pub use typeditor_core::contracts::{PageRangeError, PageRangeSpec};
pub use typst_pdf::PdfStandard;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// None selects Typst's normal PDF output. Never downgrade a specified standard.
    Pdf {
        pdf_standard: Option<PdfStandard>,
    },
    Png {
        dpi: u32,
    },
    Svg,
}

impl Default for ExportFormat {
    fn default() -> Self {
        Self::Pdf { pdf_standard: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportVersion {
    /// Exact publication, including refreshes of the same source generation.
    Current { id: BuildId, sequence: u64 },
    /// Consent binds both the requested publication and the displayed success.
    ConfirmedPrevious {
        requested: BuildId,
        requested_sequence: u64,
        confirmed: BuildId,
        confirmed_sequence: u64,
        page_count: u32,
        compiled_at_unix_ms: u64,
    },
}

#[derive(Debug, Clone)]
pub struct ExportJobRequest {
    pub job_id: u64,
    pub snapshot: Arc<PreviewSnapshot>,
    pub version: ExportVersion,
    pub format: ExportFormat,
    pub range: PageRangeSpec,
    /// Full target filename. Page-wise encoders append the page to its stem.
    pub output_path: PathBuf,
    /// Only these specific preflight conflicts were approved for replacement.
    pub overwrite: Arc<[PathBuf]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportStage {
    Validating,
    Encoding,
    Writing,
    Finalizing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportProgress {
    pub job_id: u64,
    pub build_id: BuildId,
    pub stage: ExportStage,
    pub completed_files: u32,
    /// None indicates an indeterminate stage such as writing a PDF.
    pub total_files: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportOutcome {
    Completed {
        files: Vec<PathBuf>,
    },
    Cancelled {
        completed_files: u32,
    },
    Failed {
        completed_files: u32,
        message: String,
    },
}
