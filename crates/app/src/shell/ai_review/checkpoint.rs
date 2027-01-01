use super::*;
use std::{
    fs,
    io::{self, Read},
    sync::Weak,
};
use typeditor_core::vfs::{
    FileKindCheck, IGNORED_TREE_DIRS, canonical_root, inspect_path_for_editor,
};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum DiskText {
    Text(Arc<str>),
    Excluded,
}

pub(super) type Snapshot = BTreeMap<PathBuf, DiskText>;

pub(super) fn in_workspace(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        !relative.as_os_str().is_empty()
            && relative.iter().all(|part| {
                part.to_str().is_none_or(|name| {
                    !IGNORED_TREE_DIRS.iter().any(|ignored| {
                        if cfg!(windows) {
                            name.eq_ignore_ascii_case(ignored)
                        } else {
                            name == *ignored
                        }
                    })
                })
            })
    })
}

pub(super) fn snapshot(root: &Path, lease: &Weak<()>, old: &Snapshot) -> io::Result<Snapshot> {
    if canonical_root(root)? != root {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "workspace root moved",
        ));
    }
    let mut result = BTreeMap::new();
    let mut dirs = vec![root.to_owned()];
    let mut bytes_left = media::TEXT_LIMIT;
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if dir != root && error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            if lease.strong_count() == 0 {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            let entry = entry?;
            let path = entry.path();
            if !in_workspace(root, &path) {
                continue;
            }
            if entry.file_name().to_str().is_some_and(is_staging_file) {
                continue;
            }
            let metadata_bytes = path.as_os_str().len() + size_of::<(PathBuf, DiskText)>();
            bytes_left = bytes_left
                .checked_sub(metadata_bytes as u64)
                .ok_or_else(capacity_error)?;
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if kind.is_symlink() {
                result.insert(path, DiskText::Excluded);
                continue;
            }
            if !kind.is_file() && !kind.is_dir() {
                result.insert(path, DiskText::Excluded);
                continue;
            }
            let real = match canonical_root(&path) {
                Ok(real) => real,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            // Internal aliases are discovered through the real entry. This also
            // rejects junctions and prevents cycles during directory traversal.
            if real != path || !in_workspace(root, &real) {
                result.insert(path, DiskText::Excluded);
            } else if kind.is_dir() {
                dirs.push(real);
            } else {
                match read_text(&real, old.get(&real), &mut bytes_left) {
                    Ok(text) => {
                        result.insert(real, text);
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }
    Ok(result)
}

fn is_staging_file(name: &str) -> bool {
    name.starts_with(".typeditor-ai-revert-") && name.ends_with(".tmp")
        // VFS saves use the default tempfile::NamedTempFile prefix and suffix.
        || name.strip_prefix(".tmp").is_some_and(|suffix| {
            suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn read_text(path: &Path, old: Option<&DiskText>, budget: &mut u64) -> io::Result<DiskText> {
    let file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size > media::TEXT_LIMIT {
        return Ok(DiskText::Excluded);
    }
    let kind = match inspect_path_for_editor(path, media::TEXT_LIMIT) {
        Ok(kind) => kind,
        Err(typeditor_core::vfs::VfsError::Io(error)) => return Err(error),
        Err(error) => return Err(io::Error::other(error)),
    };
    if !matches!(kind, FileKindCheck::Text { .. }) {
        return Ok(DiskText::Excluded);
    }
    if size > *budget {
        return Err(capacity_error());
    }
    let mut bytes = Vec::new();
    file.take(*budget + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > *budget {
        return Err(capacity_error());
    }
    if bytes.contains(&0) {
        return Ok(DiskText::Excluded);
    }
    if let Some(DiskText::Text(old)) = old
        && old.as_bytes() == bytes
    {
        *budget -= bytes.len() as u64;
        return Ok(DiskText::Text(old.clone()));
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) => {
            *budget -= text.len() as u64;
            DiskText::Text(Arc::from(text))
        }
        Err(_) => DiskText::Excluded,
    })
}

pub(super) struct OpenText {
    pub(super) path: PathBuf,
    pub(super) rope: Rope,
    pub(super) dirty: bool,
}

pub(super) fn open_text(
    root: &Path,
    tabs: Vec<OpenText>,
    disk: &Snapshot,
) -> io::Result<BTreeMap<PathBuf, Rope>> {
    let mut result = BTreeMap::new();
    let mut bytes_left = media::TEXT_LIMIT;
    for tab in tabs {
        let path = match project::canonical_or_clean(&tab.path) {
            Ok(path) => path,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !in_workspace(root, &path) {
            continue;
        }
        if let Some(DiskText::Text(text)) = disk.get(&path) {
            if rope_matches(&tab.rope, text) {
                continue;
            }
            if !tab.dirty {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "an open file changed while preparing the AI review checkpoint",
                ));
            }
        }
        if tab.dirty {
            bytes_left = bytes_left
                .checked_sub(tab.rope.len() as u64)
                .ok_or_else(capacity_error)?;
            result.insert(path, tab.rope);
        }
    }
    Ok(result)
}

pub(super) fn rope_matches(rope: &Rope, text: &str) -> bool {
    if rope.len() != text.len() {
        return false;
    }
    let mut offset = 0;
    rope.chunks().all(|chunk| {
        let start = offset;
        offset += chunk.len();
        text.as_bytes()[start..offset] == *chunk.as_bytes()
    })
}

fn capacity_error() -> io::Error {
    io::Error::other("workspace exceeds the AI review text snapshot limit")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;

    #[::core::prelude::v1::test]
    fn scans_fenced_text_and_reuses_unchanged_contents() -> io::Result<()> {
        let root = Temp::new();
        let source = root.0.join("main.typ");
        let empty = root.0.join("empty.typ");
        let asset = root.0.join("asset.bin");
        let staging = root.0.join(".typeditor-ai-revert-1-1.tmp");
        let build = root.0.join("target");
        fs::create_dir(&build)?;
        fs::write(build.join("generated.typ"), "excluded")?;
        fs::write(&source, "λ\r\n")?;
        fs::write(&empty, "")?;
        fs::write(&asset, b"\0binary")?;
        fs::write(&staging, "excluded")?;
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        let before = snapshot(&root.0, &lease, &Snapshot::default())?;
        let after = snapshot(&root.0, &lease, &before)?;
        assert_eq!(after.len(), 3);
        assert!(matches!(after[&asset], DiskText::Excluded));
        assert!(matches!(&after[&empty], DiskText::Text(text) if text.is_empty()));
        assert!(matches!(
            (&before[&source], &after[&source]),
            (DiskText::Text(old), DiskText::Text(new)) if Arc::ptr_eq(old, new)
        ));

        let open = OpenText {
            path: source,
            rope: Rope::from("older text"),
            dirty: false,
        };
        assert_eq!(
            open_text(&root.0, vec![open], &after).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        drop(active);
        assert_eq!(
            snapshot(&root.0, &lease, &after).err().map(|e| e.kind()),
            Some(io::ErrorKind::Interrupted)
        );
        Ok(())
    }
}
