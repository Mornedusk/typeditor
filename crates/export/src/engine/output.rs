use super::{ExportError, ExportFormat, ExportJobRequest, checkpoint, encode};
use std::{
    collections::HashSet,
    fmt::Display,
    fs,
    io::ErrorKind,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use tempfile::NamedTempFile;
use typeditor_core::contracts::Severity;

/// Ordered physical outputs and the subset that already exist.
/// `files.len()` is the file count, including one for any PDF range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPreview {
    pub files: Vec<PathBuf>,
    pub conflicts: Vec<PathBuf>,
}

impl ExportPreview {
    pub(super) fn approved<'a>(
        &self,
        overwrite: &'a [PathBuf],
        output_path: &Path,
    ) -> Result<HashSet<&'a Path>, ExportError> {
        let approved: HashSet<_> = overwrite.iter().map(PathBuf::as_path).collect();
        for conflict in &self.conflicts {
            if !approved.contains(conflict.as_path()) {
                return Err(error(
                    conflict,
                    "file already exists and replacement was not approved",
                ));
            }
        }
        // Require the entire current conflict set to match before writing even
        // the first page. An obsolete approval must not enable clobber later.
        if approved.len() != self.conflicts.len() {
            return Err(error(
                output_path,
                "overwrite approvals changed, confirm the current conflicts again",
            ));
        }
        Ok(approved)
    }
}

pub(super) fn error(path: &Path, reason: impl Display) -> ExportError {
    ExportError::Output {
        path: path.into(),
        message: reason.to_string(),
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn exists(path: &Path) -> Result<bool, ExportError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(error(path, "export target must be a regular file")),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(error(path, err)),
    }
}

pub(super) fn inspect(
    request: &ExportJobRequest,
    pages: RangeInclusive<u32>,
    cancelled: &AtomicBool,
) -> Result<ExportPreview, ExportError> {
    checkpoint(cancelled)?;
    let snapshot = &request.snapshot;
    if snapshot
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return Err(ExportError::Document);
    }
    let base = &request.output_path;
    let stem = base
        .file_stem()
        .ok_or_else(|| error(base, "missing export filename"))?;
    let dir = parent(base);
    if !fs::metadata(dir).map_err(|err| error(dir, err))?.is_dir() {
        return Err(error(dir, "export directory does not exist"));
    }
    let mut files = Vec::new();
    let mut conflicts = Vec::new();
    let ext = match request.format {
        ExportFormat::Pdf { pdf_standard } => {
            encode::pdf_options(snapshot.doc.pages().len(), &pages, pdf_standard)?;
            None
        }
        ExportFormat::Png { .. } => Some("png"),
        ExportFormat::Svg => Some("svg"),
    };
    for number in pages {
        checkpoint(cancelled)?;
        let i = (number - 1) as usize;
        let page = &snapshot.doc.pages()[i];
        let size = page.frame.size();
        if snapshot.pages.widths.get(i) != Some(&size.x.to_pt())
            || snapshot.pages.heights.get(i) != Some(&size.y.to_pt())
        {
            return Err(ExportError::Document);
        }
        if let ExportFormat::Png { dpi } = request.format {
            encode::dimensions(page, number, dpi)?;
        }
        let path = match ext {
            Some(ext) => {
                let mut name = stem.to_os_string();
                name.push(format!("-{number}.{ext}"));
                base.with_file_name(name)
            }
            None if files.is_empty() => base.clone(),
            None => continue,
        };
        if exists(&path)? {
            conflicts.push(path.clone());
        }
        files.push(path);
    }
    Ok(ExportPreview { files, conflicts })
}

pub(super) fn create(path: &Path) -> Result<NamedTempFile, ExportError> {
    NamedTempFile::new_in(parent(path)).map_err(|err| error(path, err))
}

/// The temporary file owns cleanup on every early return, including unwinding.
/// Publication uses a same-directory rename or atomic no-clobber operation.
pub(super) fn publish(
    temp: NamedTempFile,
    path: &Path,
    approved: bool,
    cancelled: &AtomicBool,
) -> Result<(), ExportError> {
    checkpoint(cancelled)?;
    temp.as_file().sync_all().map_err(|err| error(path, err))?;
    // Approval belongs to this exact destination path. Never infer it from a
    // late existence check, even if another target in this job was approved.
    let replace = approved && exists(path)?;
    checkpoint(cancelled)?;
    let result = if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    };
    result.map(|_| ()).map_err(|err| error(path, err.error))
}
