use super::*;
use std::fs;
use std::io::Read;
use std::path::Component;
use std::time::{Duration, SystemTime};
use typst::diag::PackageError;
use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};

pub(super) use crate::paths::{key, normal};

/// Resolve an existing root on an I/O worker using the VFS and watcher path format.
pub fn canonical_root(path: &Path) -> io::Result<PathBuf> {
    Ok(normal(&path.canonicalize()?))
}

/// Preserve the lexical identity for Typst and return the checked disk target
/// for callers that need to inspect the file immediately.
pub(super) fn project_id(root: &Path, path: &Path) -> Result<(FileId, PathBuf), VfsError> {
    let path = normal(path);
    let full = if path.is_absolute() && !path.starts_with(root) {
        rebase_project_alias(root, &path)?
    } else {
        root.join(path)
    };
    let vpath =
        VirtualPath::virtualize(root, &full).map_err(|_| VfsError::InvalidPath(full.clone()))?;
    if vpath.is_root() {
        return Err(VfsError::InvalidPath(full));
    }
    let lexical = vpath.realize(root).map_err(FileError::from)?;
    let real = contained(root, &lexical).map_err(|_| VfsError::InvalidPath(lexical))?;
    Ok((RootedPath::new(VirtualRoot::Project, vpath).intern(), real))
}

/// Rebase an absolute alias against a canonical project root, preserving the
/// lexical suffix. Validate the rebased path with [contained] before disk I/O.
pub(super) fn rebase_project_alias(root: &Path, path: &Path) -> Result<PathBuf, VfsError> {
    let invalid = || VfsError::InvalidPath(path.to_owned());
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(invalid());
    }

    // Keep the outermost project directory before rebasing the suffix, so
    // even an internal symlink back to the root keeps its lexical identity.
    let mut candidate = None;
    let mut found_root = false;
    for ancestor in path.ancestors().skip(1) {
        match canonical_root(ancestor) {
            Ok(real) if real.starts_with(root) => {
                found_root |= real == root;
                candidate = Some((ancestor, real));
            }
            Ok(_) if found_root => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let (ancestor, real) = candidate.ok_or_else(invalid)?;
    let suffix = path.strip_prefix(ancestor).map_err(|_| invalid())?;
    Ok(real.join(suffix))
}

/// Canonicalize the nearest existing ancestor too. This protects new files
/// below a symlink, and keeps missing paths addressable for create events.
pub(super) fn contained(root: &Path, path: &Path) -> FileResult<PathBuf> {
    canonical_with_missing(path, Some(root)).map_err(|failure| failure.error)
}

/// Resolve aliases while preserving a missing suffix for disk events and roots.
pub(super) fn canonical_missing(path: &Path) -> FileResult<PathBuf> {
    canonical_with_missing(path, None).map_err(|failure| failure.error)
}

fn canonical_with_missing(path: &Path, root: Option<&Path>) -> DiskResult<PathBuf> {
    let mut prefix = path;
    let mut tail = Vec::new();
    loop {
        match canonical_root(prefix) {
            Ok(mut real) => {
                if root.is_some_and(|root| !real.starts_with(root)) {
                    return Err(FileError::AccessDenied.into());
                }
                for name in tail.into_iter().rev() {
                    real.push(name);
                }
                return Ok(real);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // A dangling link must never become a save target.
                match prefix.components().as_path().symlink_metadata() {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(FileError::AccessDenied.into());
                    }
                    // A normal entry appeared between the two probes.
                    Ok(_) => return Err(DiskFailure::io(e, prefix)),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(DiskFailure::io(e, prefix)),
                }
                if let Some(Component::Normal(name)) = prefix.components().next_back() {
                    tail.push(name);
                } else {
                    return Err(DiskFailure::io(e, path));
                }
                prefix = prefix.parent().ok_or(FileError::AccessDenied)?;
            }
            Err(e) => return Err(DiskFailure::io(e, prefix)),
        }
    }
}

type DiskResult<T> = Result<T, DiskFailure>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RetryKind {
    Never,
    Transient,
    Missing,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DiskFailure {
    error: FileError,
    retry: RetryKind,
}

impl DiskFailure {
    fn io(error: io::Error, path: &Path) -> Self {
        #[cfg(windows)]
        let sharing_violation = matches!(error.raw_os_error(), Some(32 | 33));
        #[cfg(not(windows))]
        let sharing_violation = false;
        let retry = match error.kind() {
            io::ErrorKind::NotFound => RetryKind::Missing,
            io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock => RetryKind::Transient,
            _ if sharing_violation => RetryKind::Transient,
            _ => RetryKind::Never,
        };
        Self {
            error: FileError::from_io(error, path),
            retry,
        }
    }
}

impl From<FileError> for DiskFailure {
    fn from(error: FileError) -> Self {
        Self {
            error,
            retry: RetryKind::Never,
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
    stamp: DiskResult<Stamp>,
}

impl Probe {
    pub fn new(id: FileId, root: &FileResult<PathBuf>) -> Self {
        let mut path = PathBuf::new();
        let mut real = PathBuf::new();
        let stamp = (|| {
            let root = root.as_ref().map_err(Clone::clone)?;
            path = id.vpath().realize(root).map_err(FileError::from)?;
            real = canonical_with_missing(&path, Some(root))?;
            let meta = fs::metadata(&real).map_err(|e| DiskFailure::io(e, &path))?;
            if meta.is_dir() {
                return Err(FileError::IsDirectory.into());
            }
            if !meta.is_file() {
                return Err(FileError::AccessDenied.into());
            }
            Ok(Stamp::new(&meta))
        })();
        Self { path, real, stamp }
    }

    pub fn missing_package(&self) -> bool {
        matches!(
            self.stamp,
            Err(DiskFailure {
                error: FileError::Package(PackageError::NotFound(_)),
                ..
            })
        )
    }

    pub fn load(&self) -> DiskResult<Bytes> {
        self.stamp.as_ref().map_err(Clone::clone)?;
        fs::read(&self.real)
            .map(Bytes::new)
            .map_err(|e| DiskFailure::io(e, &self.path))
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
    let mut file = fs::File::open(path)?;
    let bytes = file.metadata()?.len();
    inspect_prefix(&mut file, bytes, limit)
}

fn inspect_prefix(
    reader: &mut impl Read,
    bytes: u64,
    limit: u64,
) -> Result<FileKindCheck, VfsError> {
    const MAGIC: &[&[u8]] = &[
        b"PK\x03\x04",
        b"\x7fELF",
        b"%PDF-",
        b"\x89PNG",
        b"\xff\xd8\xff",
        b"\x1f\x8b",
        b"\x28\xb5\x2f\xfd",
        b"\x89HDF\r\n\x1a\n",
        b"SQLite format 3\0",
        b"MATLAB ",
        b"RIFF",
    ];
    let mut buffer = [0; 8192];
    let len = bytes.min(buffer.len() as u64) as usize;
    let prefix = &mut buffer[..len];
    reader.read_exact(prefix)?;
    if prefix.contains(&0) || MAGIC.iter().any(|magic| prefix.starts_with(magic)) {
        return Ok(FileKindCheck::Binary { bytes });
    }
    // A partial final scalar is inconclusive only at the sampling boundary.
    let invalid = std::str::from_utf8(prefix)
        .is_err_and(|error| error.error_len().is_some() || bytes == len as u64);
    let controls = prefix
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0c))
        .count();
    if invalid || controls * 10 > len || (prefix.starts_with(b"MZ") && controls != 0) {
        Ok(FileKindCheck::Binary { bytes })
    } else if bytes > limit {
        Ok(FileKindCheck::TooLarge { bytes, limit })
    } else {
        Ok(FileKindCheck::Text { bytes })
    }
}

#[cfg(test)]
#[test]
fn binary_detection_reads_one_bounded_prefix_even_for_large_assets() -> Result<(), VfsError> {
    let bytes = 88_u64 << 30;
    let mut data = [b'a'; 9000];
    data[..4].copy_from_slice(b"PK\x03\x04");
    let mut reader = io::Cursor::new(data);
    assert_eq!(
        inspect_prefix(&mut reader, bytes, 1024)?,
        FileKindCheck::Binary { bytes }
    );
    assert_eq!(reader.position(), 8192);
    Ok(())
}

pub(super) struct DiskRead {
    pub probe: Probe,
    pub data: Option<Bytes>,
    pub digest: FileResult<blake3::Hash>,
    pub stable: bool,
    pub sequence: u64,
    pub exhausted: bool,
}

impl DiskRead {
    /// Detach binary payloads before batching watcher updates or promoting
    /// discoveries. The discovering caller can consume even an oversized
    /// file directly without a second read or a persistent snapshot pin.
    pub fn for_version(
        inner: &Inner,
        id: FileId,
        root: &FileResult<PathBuf>,
        assets: &Mutex<assets::Assets>,
    ) -> (Self, Option<Bytes>) {
        let mut read = Self::read(inner, id, root);
        let fresh = read.detach_asset(id, assets);
        (read, fresh)
    }

    pub fn detach_asset(&mut self, id: FileId, assets: &Mutex<assets::Assets>) -> Option<Bytes> {
        let mut fresh = None;
        if id.vpath().extension() != Some("typ")
            && let Ok(hash) = self.digest
            && let Some(data) = self.data.take()
        {
            assets.lock().insert(hash, &data);
            fresh = Some(data);
        }
        fresh
    }

    pub fn is_text_payload(&self) -> bool {
        self.data.as_ref().is_some_and(|data| {
            let bytes = data.as_slice();
            let mut sample = bytes;
            !bytes.contains(&0)
                && std::str::from_utf8(bytes).is_ok()
                && matches!(
                    inspect_prefix(&mut sample, bytes.len() as u64, u64::MAX),
                    Ok(FileKindCheck::Text { .. })
                )
        })
    }

    pub fn read(inner: &Inner, id: FileId, root: &FileResult<PathBuf>) -> Self {
        Self::read_with(inner, id, root, None, Probe::load)
    }

    pub fn read_watch(
        inner: &Inner,
        id: FileId,
        root: &FileResult<PathBuf>,
        retry_missing: bool,
    ) -> Self {
        Self::read_with(inner, id, root, Some(retry_missing), Probe::load)
    }

    pub(super) fn read_with(
        inner: &Inner,
        id: FileId,
        root: &FileResult<PathBuf>,
        watch: Option<bool>,
        mut load: impl FnMut(&Probe) -> DiskResult<Bytes>,
    ) -> Self {
        let mut delays = [10, 25, 50, 100].into_iter();
        let mut unstable = 0;
        let (probe, error, sequence, stable, exhausted) = loop {
            let seq = inner.events.sequence();
            let probe = Probe::new(id, root);
            let data = load(&probe);
            let after = Probe::new(id, root);
            let retry = [data.as_ref().err(), after.stamp.as_ref().err()]
                .into_iter()
                .flatten()
                .find(|failure| {
                    failure.retry == RetryKind::Transient
                        || (watch == Some(true) && failure.retry == RetryKind::Missing)
                });
            if let Some(failure) = retry {
                if let Some(delay) = delays.next() {
                    std::thread::sleep(Duration::from_millis(delay));
                    continue;
                }
                let error = failure.error.clone();
                let stable =
                    watch.is_none() && probe == after && !inner.events.changed_since(seq, &probe);
                break (after, error, seq, stable, true);
            }
            // A file can be replaced while the handle is open. Recheck both
            // its metadata and native events before accepting the payload.
            if probe == after && !inner.events.changed_since(seq, &probe) {
                let digest = data
                    .as_ref()
                    .map(|bytes| blake3::hash(bytes.as_slice()))
                    .map_err(|failure| failure.error.clone());
                return Self {
                    probe,
                    data: data.ok(),
                    digest,
                    stable: true,
                    sequence: seq,
                    exhausted: false,
                };
            }
            unstable += 1;
            if unstable == 3 {
                let error = FileError::Other(Some("file changed during read".into()));
                break (after, error, seq, false, false);
            }
        };
        Self {
            probe,
            data: None,
            digest: Err(error),
            stable,
            sequence,
            exhausted,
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
    /// Latest conflicting disk state, separate from the save baseline.
    pub conflict: Option<(FileResult<blake3::Hash>, PathBuf)>,
}

impl Record {
    pub fn new(read: DiskRead) -> Self {
        Self {
            lineage: Arc::new(()),
            probe: read.probe,
            digest: read.digest,
            stable: read.stable,
            dirty: false,
            conflict: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::tests::project;

    #[test]
    fn retry_classification_preserves_io_and_logical_errors() {
        let path = Path::new("file.typ");
        for (kind, expected) in [
            (io::ErrorKind::PermissionDenied, RetryKind::Transient),
            (io::ErrorKind::WouldBlock, RetryKind::Transient),
            (io::ErrorKind::NotFound, RetryKind::Missing),
            (io::ErrorKind::InvalidData, RetryKind::Never),
            (io::ErrorKind::Interrupted, RetryKind::Never),
        ] {
            assert_eq!(DiskFailure::io(kind.into(), path).retry, expected);
        }
        assert_eq!(
            DiskFailure::from(FileError::AccessDenied).retry,
            RetryKind::Never
        );
        #[cfg(windows)]
        for code in [32, 33] {
            assert_eq!(
                DiskFailure::io(io::Error::from_raw_os_error(code), path).retry,
                RetryKind::Transient,
            );
        }
    }

    #[test]
    fn a_read_retries_transient_errors_through_the_cap_but_skips_ordinary_missing() {
        let (_dir, vfs) = project("main");
        let id = vfs.main();
        let inner = &vfs.0;
        let root = inner.root(id);
        let mut calls = 0;
        let read = DiskRead::read_with(inner, id, &root, Some(false), |probe| {
            calls += 1;
            Err(DiskFailure::io(
                io::ErrorKind::WouldBlock.into(),
                &probe.path,
            ))
        });
        assert_eq!(calls, 5);
        assert!(read.exhausted && !read.stable);

        calls = 0;
        let read = DiskRead::read_with(inner, id, &root, None, |probe| {
            calls += 1;
            Err(DiskFailure::io(
                io::ErrorKind::PermissionDenied.into(),
                &probe.path,
            ))
        });
        assert_eq!(calls, 5);
        assert!(read.exhausted && read.stable);
        assert_eq!(read.digest, Err(FileError::AccessDenied));

        calls = 0;
        let read = DiskRead::read_with(inner, id, &root, None, |probe| {
            calls += 1;
            Err(DiskFailure::io(io::ErrorKind::NotFound.into(), &probe.path))
        });
        assert_eq!(calls, 1);
        assert!(read.stable);
        assert!(matches!(read.digest, Err(FileError::NotFound(_))));
    }
}
