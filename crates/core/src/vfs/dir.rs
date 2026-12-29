//! Worker-only, one directory at a time. Listing never opens file contents
//! or registers paths as compiler inputs.
use super::{IGNORED_TREE_DIRS, Vfs, VfsError, disk};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub path: PathBuf,
    pub relative: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// File length. Directory sizes are never aggregated.
    pub bytes: u64,
    pub ignored: bool,
}

impl Vfs {
    /// List immediate children of a relative directory on a worker. Pass
    /// an empty path for the root. The VFS retains its original root fence.
    pub fn list_dir(
        &self,
        rel_dir: impl AsRef<Path>,
        include_ignored: bool,
    ) -> Result<Vec<DirEntryInfo>, VfsError> {
        list(&self.config().root, rel_dir.as_ref(), include_ignored)
    }
}

/// Worker-only listing before a VFS exists. Outside or broken symlinks are
/// omitted from the results. Requesting an escaping directory is an error.
pub fn list_project_dir(
    root: &Path,
    rel_dir: impl AsRef<Path>,
    include_ignored: bool,
) -> Result<Vec<DirEntryInfo>, VfsError> {
    let root = disk::normal(&root.canonicalize()?);
    list(&root, rel_dir.as_ref(), include_ignored)
}

fn ignored(path: &Path) -> bool {
    disk::key(path).iter().any(|part| {
        part.to_str()
            .is_some_and(|name| IGNORED_TREE_DIRS.contains(&name))
    })
}

fn is_link(meta: &fs::Metadata) -> bool {
    // Junctions and other Windows reparse points may redirect a directory
    // without being reported as a symbolic link.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn list(root: &Path, rel: &Path, include_ignored: bool) -> Result<Vec<DirEntryInfo>, VfsError> {
    let mut relative_dir = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => relative_dir.push(name),
            _ => return Err(VfsError::InvalidPath(rel.to_owned())),
        }
    }
    let dir = root.join(&relative_dir);
    let real = disk::contained(root, &dir).map_err(|_| VfsError::InvalidPath(dir.clone()))?;
    let parent_ignored = ignored(&relative_dir);
    if parent_ignored && !include_ignored {
        return Ok(Vec::new());
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(real)? {
        let entry = entry?;
        let name = entry.file_name();
        let mut meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if is_link(&meta) {
            let Ok(target) = disk::contained(root, &entry.path()) else {
                continue;
            };
            let Ok(resolved) = target.metadata() else {
                continue;
            };
            meta = resolved;
        }
        if !(meta.is_dir() || meta.is_file()) {
            continue;
        }
        let is_dir = meta.is_dir();
        let ignored = parent_ignored || (is_dir && ignored(Path::new(&name)));
        if ignored && !include_ignored {
            continue;
        }
        let relative = relative_dir.join(&name);
        children.push(DirEntryInfo {
            path: root.join(&relative),
            relative,
            name: name.to_string_lossy().into_owned(),
            is_dir,
            bytes: if is_dir { 0 } else { meta.len() },
            ignored,
        });
    }
    children.sort_by_cached_key(|child| {
        (
            !child.is_dir,
            child.name.to_lowercase(),
            child.relative.file_name().unwrap_or_default().to_owned(),
        )
    });
    Ok(children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::tests::project;

    #[test]
    fn single_level_sorted_listing_honors_exclusions_and_root()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, vfs) = project("main");
        let root = dir.path();
        fs::create_dir_all(root.join("zebra/nested/deeper"))?;
        fs::create_dir(root.join("Alpha"))?;
        fs::write(root.join("zebra/nested/deeper/deep.typ"), "deep")?;
        fs::write(root.join("zebra/sample.txt"), "text")?;
        fs::write(root.join("a.txt"), "abc")?;
        fs::write(root.join("B.txt"), "abc")?;
        for name in IGNORED_TREE_DIRS {
            fs::create_dir(root.join(name))?;
        }
        let rows = vfs.list_dir("", false)?;
        assert_eq!(rows, list_project_dir(root, ".", false)?);
        assert_eq!(
            rows.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Alpha", "zebra", "a.txt", "B.txt", "main.typ"]
        );
        assert!(
            rows.iter()
                .all(|e| !e.ignored && e.path == vfs.config().root.join(&e.relative))
        );
        assert!(rows[0].is_dir);
        assert_eq!(rows[0].bytes, 0);
        assert_eq!(rows[2].bytes, 3);
        let all = vfs.list_dir(".", true)?;
        assert_eq!(all.len(), rows.len() + IGNORED_TREE_DIRS.len());
        assert_eq!(
            all.iter().filter(|e| e.ignored && e.is_dir).count(),
            IGNORED_TREE_DIRS.len()
        );
        let nested = vfs.list_dir("zebra", false)?;
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].relative, Path::new("zebra/nested"));
        assert_eq!(nested[1].relative, Path::new("zebra/sample.txt"));
        assert_eq!(nested[1].bytes, 4);
        for bad in [
            Path::new(".."),
            Path::new("zebra/../Alpha"),
            root,
            Path::new("a.txt"),
        ] {
            assert!(vfs.list_dir(bad, true).is_err());
            assert!(list_project_dir(root, bad, false).is_err());
        }
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn external_directory_links_are_never_exposed() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("project");
        let outside = dir.path().join("external");
        fs::create_dir(&root)?;
        fs::create_dir_all(outside.join("sub"))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("escape"))?;
        #[cfg(windows)]
        {
            // A junction exercises real Windows redirection without requiring
            // administrator privileges or Developer Mode for symlink creation.
            use std::os::windows::process::CommandExt;
            let link = std::process::Command::new("cmd.exe")
                .current_dir(dir.path())
                .args(["/D", "/C", "mklink", "/J", r"project\escape", "external"])
                .creation_flags(0x0800_0000)
                .output()?;
            assert!(link.status.success(), "{link:?}");
        }
        assert!(root.join("escape/sub").is_dir());
        let vfs = Vfs::with_system_fonts(
            crate::contracts::ProjectConfig::new(&root, "main.typ"),
            false,
        )?;
        assert!(vfs.list_dir("escape", true).is_err());
        assert!(list_project_dir(&root, "escape/sub", true).is_err());
        assert!(
            vfs.list_dir("", true)?
                .iter()
                .all(|entry| entry.name != "escape")
        );
        Ok(())
    }
}
