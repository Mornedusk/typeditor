use crate::contracts::{BUNDLED_TINYMIST_VERSION, LspConfig, LspStatus};
use std::path::{Path, PathBuf};

const BINARY: &str = if cfg!(windows) {
    "tinymist.exe"
} else {
    "tinymist"
};

pub(super) fn explicit_path(config: &LspConfig) -> Option<&Path> {
    config
        .override_path
        .as_deref()
        .filter(|p| !p.as_os_str().is_empty())
}

pub(super) fn locate(config: &LspConfig) -> Result<PathBuf, LspStatus> {
    let exe = std::env::current_exe().ok();
    let mut candidates = Vec::new();
    if let Some(dir) = exe.as_deref().and_then(Path::parent) {
        candidates.extend([dir.join(BINARY), dir.join("bin").join(BINARY)]);
    }
    #[cfg(test)]
    if let Some(p) = std::env::var_os("TYPEDITOR_TINYMIST_PATH") {
        candidates.push(PathBuf::from(p));
    }
    #[cfg(any(test, debug_assertions))]
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sidecar")
            .join(BINARY),
    );
    select(explicit_path(config), candidates)
}

fn select(explicit: Option<&Path>, candidates: Vec<PathBuf>) -> Result<PathBuf, LspStatus> {
    if let Some(path) = explicit {
        return (path.is_absolute() && path.is_file())
            .then(|| path.to_owned())
            .ok_or_else(|| LspStatus::Unavailable {
                reason: format!(
                    "Expected an absolute path to Tinymist, got {}",
                    path.display()
                ),
            });
    }
    candidates.into_iter()
        .find(|p| p.is_absolute() && p.is_file())
        .ok_or_else(|| LspStatus::Unavailable {
            reason: format!("Tinymist {BUNDLED_TINYMIST_VERSION} is missing. Build the bundled sidecar or configure its absolute path."),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_path_search_or_fallback_from_broken_override() {
        let exe = std::env::current_exe().unwrap();
        assert!(select(None, vec![]).is_err());
        assert!(select(Some(Path::new("git")), vec![exe.clone()]).is_err());
        let config = LspConfig {
            override_path: Some(PathBuf::new()),
            ..Default::default()
        };
        assert_eq!(select(explicit_path(&config), vec![exe.clone()]), Ok(exe));
    }
}
