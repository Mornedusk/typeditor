//! Requests and progress for paged and source export jobs.
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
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

/// Owns a lease on one successful document, independent of preview state.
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

/// Controls the TeX document wrapper and bundled dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatexExportOptions {
    /// Emit a standalone document when enabled, or a TeX fragment otherwise.
    pub full_document: bool,
    /// LaTeX document class used for a standalone document.
    pub document_class: String,
    /// Bundle a bibliography restricted to cited entries.
    pub bundle_slim_bib: bool,
    /// Bundle assets referenced by the source.
    pub bundle_assets: bool,
    /// Omit private fields from the bundled bibliography.
    pub strip_private_bib_fields: bool,
}

impl Default for LatexExportOptions {
    fn default() -> Self {
        let tylax::T2LOptions {
            full_document,
            document_class,
            ..
        } = tylax::T2LOptions::full_document();
        Self {
            full_document,
            document_class,
            bundle_slim_bib: false,
            bundle_assets: false,
            strip_private_bib_fields: true,
        }
    }
}

/// Exports the main Typst buffer as LaTeX through static conversion.
#[derive(Debug, Clone, Default)]
pub struct LatexExportRequest {
    /// Caller-provided job identifier reported in progress events.
    pub job_id: u64,
    /// Source build identifier reported in progress events.
    pub build_id: BuildId,
    /// Contents of the main source file, including unsaved edits.
    /// Literal dependency paths are resolved relative to this file's location.
    pub main_source: Arc<str>,
    /// Absolute directory that anchors project-relative paths.
    pub source_root: PathBuf,
    /// Main source path, absolute under the source root or relative to it.
    pub main_path: PathBuf,
    /// Absolute `.tex` output path with an existing parent directory.
    pub output_path: PathBuf,
    /// Only these specific preflight conflicts were approved for replacement.
    pub overwrite: Arc<[PathBuf]>,
    /// Document and bundle settings.
    pub options: LatexExportOptions,
    /// The full, authoritative citation list when nonempty, including any computed keys.
    /// An empty list discovers main-buffer `@reference` and literal `cite` keys.
    pub cited_keys: Arc<[String]>,
    /// In-memory overrides for referenced BibTeX files, keyed by normalized paths
    /// relative to `source_root`.
    pub bibliography_sources: Arc<BTreeMap<PathBuf, Arc<str>>>,
    /// In-memory overrides for referenced images, keyed by normalized paths
    /// relative to `source_root`.
    pub asset_sources: Arc<BTreeMap<PathBuf, Arc<[u8]>>>,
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
