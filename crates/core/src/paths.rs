use std::path::{Path, PathBuf};

/// Keep normal Windows paths usable by notify and by the editor. All
/// comparisons involving actual files still use canonical paths.
pub(crate) fn normal(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = path.to_str() {
        if let Some(p) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{p}"));
        }
        if let Some(p) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(p);
        }
    }
    path.to_path_buf()
}

pub(crate) fn key(path: &Path) -> PathBuf {
    let path = normal(path);
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        return PathBuf::from(text.to_lowercase());
    }
    path
}
