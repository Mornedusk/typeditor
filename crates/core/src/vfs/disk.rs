use super::*;
use std::fs;
use std::io::Read;
use std::path::Component;
use std::time::SystemTime;
use typst::diag::PackageError;
use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};

/// Keep normal Windows paths usable by notify and by the editor. All
/// comparisons involving actual files still use canonical paths.
pub(super) fn normal(path: &Path) -> PathBuf {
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

pub(super) fn key(path: &Path) -> PathBuf {
    let path = normal(path);
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        return PathBuf::from(text.to_lowercase());
    }
    path
}

/// Preserve the lexical identity for Typst and return the checked disk target
/// for callers that need to inspect the file immediately.
pub(super) fn project_id(root: &Path, path: &Path) -> Result<(FileId, PathBuf), VfsError> {
    let path = normal(path);
    let full = root.join(path);
    let vpath =
        VirtualPath::virtualize(root, &full).map_err(|_| VfsError::InvalidPath(full.clone()))?;
    if vpath.is_root() {
        return Err(VfsError::InvalidPath(full));
    }
    let lexical = vpath.realize(root).map_err(FileError::from)?;
    let real = contained(root, &lexical).map_err(|_| VfsError::InvalidPath(lexical))?;
    Ok((RootedPath::new(VirtualRoot::Project, vpath).intern(), real))
}

/// Canonicalize the nearest existing ancestor too. This protects new files
/// below a symlink, and keeps missing paths addressable for create events.
pub(super) fn contained(root: &Path, path: &Path) -> FileResult<PathBuf> {
    let mut prefix = path;
    let mut tail = Vec::new();
    loop {
        match prefix.canonicalize() {
            Ok(real) => {
                let mut real = normal(&real);
                if !real.starts_with(root) {
                    return Err(FileError::AccessDenied);
                }
                for name in tail.into_iter().rev() {
                    real.push(name);
                }
                return Ok(real);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // A dangling link must never become a save target.
                if prefix.symlink_metadata().is_ok() {
                    return Err(FileError::AccessDenied);
                }
                if let Some(Component::Normal(name)) = prefix.components().next_back() {
                    tail.push(name);
                } else {
                    return Err(FileError::NotFound(path.to_owned()));
                }
                prefix = prefix.parent().ok_or(FileError::AccessDenied)?;
            }
            Err(e) => return Err(FileError::from_io(e, prefix)),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn new(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Probe {
    pub path: PathBuf,
    pub real: PathBuf,
    stamp: FileResult<Stamp>,
}

impl Probe {
    pub fn new(id: FileId, root: &FileResult<PathBuf>) -> Self {
        let mut path = PathBuf::new();
        let mut real = PathBuf::new();
        let stamp = (|| {
            let root = root.as_ref().map_err(Clone::clone)?;
            path = id.vpath().realize(root)?;
            real = contained(root, &path)?;
            let meta = fs::metadata(&real).map_err(|e| FileError::from_io(e, &path))?;
            if meta.is_dir() {
                return Err(FileError::IsDirectory);
            }
            if !meta.is_file() {
                return Err(FileError::AccessDenied);
            }
            Ok(Stamp::new(&meta))
        })();
        Self { path, real, stamp }
    }

    pub fn missing_package(&self) -> bool {
        matches!(
            self.stamp,
            Err(FileError::Package(PackageError::NotFound(_)))
        )
    }

    pub fn load(&self) -> FileResult<Bytes> {
        self.stamp.as_ref().map_err(Clone::clone)?;
        fs::read(&self.real)
            .map(Bytes::new)
            .map_err(|e| FileError::from_io(e, &self.path))
    }
}

/// Worker-only disk inspection for paths selected before a project exists.
/// This does not enforce a project root. Use [Vfs::inspect_for_editor] for
/// project-relative paths or when containment is required.
pub fn inspect_path_for_editor(path: &Path, limit: u64) -> Result<FileKindCheck, VfsError> {
    let meta = fs::metadata(path)?;
    if meta.is_dir() {
        return Err(FileError::IsDirectory.into());
    }
    if !meta.is_file() {
        return Err(FileError::AccessDenied.into());
    }
    // Reject oversized files before opening a handle for content access.
    let bytes = meta.len();
    if bytes > limit {
        return Ok(FileKindCheck::TooLarge { bytes, limit });
    }
    let mut buffer = [0; 8192];
    let len = bytes.min(buffer.len() as u64) as usize;
    let prefix = &mut buffer[..len];
    fs::File::open(path)?.read_exact(prefix)?;
    // A partial final scalar is inconclusive only at the sampling boundary.
    let invalid = std::str::from_utf8(prefix)
        .is_err_and(|error| error.error_len().is_some() || bytes == len as u64);
    if prefix.contains(&0) || invalid {
        Ok(FileKindCheck::Binary { bytes })
    } else {
        Ok(FileKindCheck::Text { bytes })
    }
}

pub(super) struct DiskRead {
    pub probe: Probe,
    pub data: FileResult<Bytes>,
    pub digest: FileResult<blake3::Hash>,
    pub stable: bool,
}

impl DiskRead {
    pub fn read(inner: &Inner, id: FileId, root: &FileResult<PathBuf>) -> Self {
        let mut probe = Probe::new(id, root);
        // A file may be replaced while the handle is open. Do not publish a
        // torn version. A continuously changing file forces another build.
        for _ in 0..3 {
            let seq = inner.events.sequence();
            let data = probe.load();
            let after = Probe::new(id, root);
            if probe == after && !inner.events.changed_since(seq, &probe) {
                let digest = data
                    .as_ref()
                    .map(|bytes| blake3::hash(bytes.as_slice()))
                    .map_err(Clone::clone);
                return Self {
                    probe,
                    data,
                    digest,
                    stable: true,
                };
            }
            probe = after;
        }
        let err = FileError::Other(Some("file changed during read".into()));
        Self {
            probe,
            data: Err(err.clone()),
            digest: Err(err),
            stable: false,
        }
    }
}

pub(super) struct Record {
    /// Survives ordinary edits and serial saves. Replaced on reload or discard.
    pub lineage: Arc<()>,
    pub probe: Probe,
    pub digest: FileResult<blake3::Hash>,
    pub stable: bool,
    pub dirty: bool,
    pub conflict: bool,
}

impl Record {
    pub fn new(read: DiskRead) -> Self {
        Self {
            lineage: Arc::new(()),
            probe: read.probe,
            digest: read.digest,
            stable: read.stable,
            dirty: false,
            conflict: false,
        }
    }
}
