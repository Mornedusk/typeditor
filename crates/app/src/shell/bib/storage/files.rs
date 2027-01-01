use super::{HashMap, HashSet, export_slim_bibtex, flip};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use typeditor_core::{
    bib::{BibDocument, BibSidecar, BibSidecarMeta},
    vfs::canonical_root,
};

mod identity;

const META_DIR: &str = ".typeditor";
const META_FILE: &str = "bib-meta.json";

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn metadata_if_exists(path: &Path) -> io::Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn metadata_dir(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    let dir = root.join(META_DIR);
    if create {
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    if let Some(metadata) = metadata_if_exists(&dir)? {
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(denied("bibliography metadata directory must not be a link"));
        }
        let real = canonical_root(&dir)?;
        if real.parent() == Some(root) {
            return Ok(Some(real));
        }
        return Err(denied(
            "bibliography metadata directory escaped the project",
        ));
    }
    Ok(None)
}

fn read_sidecar(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let Some(metadata) = metadata_if_exists(path)? else {
        return Ok(None);
    };
    if !metadata.is_file() || is_link(&metadata) {
        return Err(denied("bibliography metadata must be a regular file"));
    }
    fs::read(path).map(Some)
}

pub(super) fn update_pins(
    root: &Path,
    path: &Path,
    changes: &HashSet<String>,
) -> io::Result<HashSet<String>> {
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(denied("bibliography path contains a parent traversal"));
    }
    let path = canonical_root(&root.join(path))?;
    let root = canonical_root(root)?;
    let relative = path
        .strip_prefix(&root)
        .map_err(|_| denied("bibliography path escaped the project"))?;
    let valid = relative.to_str().is_some_and(|relative| {
        !relative.is_empty() && (cfg!(windows) || !relative.contains('\\'))
    });
    if !valid || !path.metadata()?.is_file() {
        return Err(denied("bibliography must be an addressable project file"));
    }
    let Some(dir) = metadata_dir(&root, !changes.is_empty())? else {
        return Ok(HashSet::new());
    };
    let sidecar_path = dir.join(META_FILE);
    let original = read_sidecar(&sidecar_path)?;
    let mut sidecar: BibSidecar = original.as_deref().map_or_else(
        || Ok(BibSidecar::default()),
        |bytes| {
            serde_json::from_slice(bytes)
                .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
        },
    )?;
    let mut pins: HashSet<_> = sidecar
        .get(relative)
        .into_iter()
        .flat_map(|meta| meta.pinned_keys.iter().cloned())
        .collect();
    if !changes.is_empty() {
        for key in changes {
            flip(&mut pins, key.clone());
        }
        let mut pinned_keys: Vec<_> = pins.iter().cloned().collect();
        pinned_keys.sort_unstable();
        if !sidecar.set(relative, BibSidecarMeta { pinned_keys }) {
            return Err(denied("invalid bibliography sidecar key"));
        }
        let json = sidecar.to_json()?;
        write_atomic(&sidecar_path, json.as_bytes(), || {
            if metadata_dir(&root, false)?.as_ref() != Some(&dir)
                || read_sidecar(&sidecar_path)? != original
            {
                return Err(io::Error::other(
                    "bibliography metadata changed during save",
                ));
            }
            Ok(())
        })?;
    }
    Ok(pins)
}

pub(super) fn write_slim(
    original: &Path,
    destination: &Path,
    text: &str,
    doc: &BibDocument,
    counts: &HashMap<String, usize>,
    strip: bool,
) -> io::Result<()> {
    let (parent, name) = destination
        .parent()
        .zip(destination.file_name())
        .ok_or_else(|| denied("missing export filename"))?;
    #[cfg(windows)]
    if name.to_string_lossy().contains(':') {
        return Err(denied("invalid export filename"));
    }
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let dir = canonical_root(parent)?;
    let output = dir.join(name);
    let check = || {
        if canonical_root(parent)? != dir {
            return Err(denied("export directory changed"));
        }
        let source = canonical_root(original)?;
        if let Some(metadata) = metadata_if_exists(&output)? {
            if is_link(&metadata) || (metadata.is_file() && identity::same_file(&source, &output)?)
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "export destination aliases the source or is a link",
                ));
            }
            if !metadata.is_file() {
                return Err(denied("export destination must be a regular file"));
            }
        }
        Ok(())
    };
    check()?;
    let cited = counts
        .iter()
        .filter(|&(_, count)| *count > 0)
        .map(|(key, _)| key.clone())
        .collect();
    let slim = export_slim_bibtex(text, doc, &cited, strip);
    write_atomic(&output, slim.as_bytes(), check)
}

struct TempPath(Option<PathBuf>);

impl Drop for TempPath {
    fn drop(&mut self) {
        if let Some(path) = &self.0
            && let Err(error) = fs::remove_file(path)
            && error.kind() != ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "could not remove bibliography temporary file");
        }
    }
}

pub(super) fn write_atomic(
    destination: &Path,
    bytes: &[u8],
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = destination
        .parent()
        .ok_or_else(|| denied("missing output directory"))?;
    let (mut temporary, mut file) = loop {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(
            ".typeditor-bib-{}-{sequence}.tmp",
            std::process::id()
        ));
        if path == destination {
            continue;
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => break (TempPath(Some(path)), file),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let synced = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    synced?;
    validate()?;
    let path = temporary.0.as_deref().expect("temporary file is armed");
    fs::rename(path, destination)?;
    temporary.0 = None;
    Ok(())
}
