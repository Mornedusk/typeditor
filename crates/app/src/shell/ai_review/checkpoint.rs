use super::*;
use std::{
    fs,
    io::{self, Read},
    path::Component,
    sync::Weak,
    time::SystemTime,
};
use typeditor_core::vfs::{IGNORED_TREE_DIRS, canonical_root};

pub(super) const FILE_TEXT_LIMIT: u64 = 4 << 20;
// Keep peer hints and retained missing targets within the same budget.
pub(super) const PATH_LIMIT: usize = 4096;
const PATH_BYTES_LIMIT: usize = 4096;

pub(super) type FrozenFiles = Box<dyn FnOnce() -> Vec<(PathBuf, typst::foundations::Bytes)> + Send>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DiskText {
    Text(Arc<str>),
    Excluded,
}

pub(super) type Snapshot = BTreeMap<PathBuf, DiskText>;

pub(super) struct OpenText {
    pub(super) path: PathBuf,
    pub(super) rope: Rope,
    pub(super) stamp: project::DiskStamp,
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Reported,
    Added,
    Created,
    Missing,
}

pub(super) type Targets = BTreeMap<PathBuf, Target>;

#[derive(Clone)]
pub(super) struct Sources {
    pub(super) cursor: u64,
    since: SystemTime,
    stamps: BTreeMap<PathBuf, project::DiskStamp>,
    targets: Targets,
}

impl Sources {
    pub(super) fn freeze(
        root: &Path,
        cursor: u64,
        since: SystemTime,
        files: FrozenFiles,
        tabs: Vec<OpenText>,
    ) -> (Self, Snapshot, BTreeMap<PathBuf, Rope>) {
        let mut sources = Self {
            cursor,
            since,
            stamps: BTreeMap::new(),
            targets: BTreeMap::new(),
        };
        let mut disk = Snapshot::new();
        let mut local = BTreeMap::new();
        let mut left = media::TEXT_LIMIT;
        // Tabs take precedence, including clean tabs whose contents have
        // diverged from disk and snapshots containing an active composition.
        for OpenText { path, rope, stamp } in tabs {
            if !eligible_path(root, &path) || disk.contains_key(&path) || path_size(&path) > left {
                continue;
            }
            left -= path_size(&path);
            let len = rope.len() as u64;
            let entry = if len <= FILE_TEXT_LIMIT {
                let text = rope.chunks().collect::<String>();
                bounded_text(&text, &mut left)
            } else {
                DiskText::Excluded
            };
            if matches!(entry, DiskText::Text(_)) {
                sources.stamps.insert(path.clone(), stamp);
                local.insert(path.clone(), rope);
            }
            disk.insert(path, entry);
        }
        for (path, bytes) in files() {
            if eligible_path(root, &path) && path_size(&path) <= left && !disk.contains_key(&path) {
                left -= path_size(&path);
                disk.insert(path, {
                    std::str::from_utf8(bytes.as_slice())
                        .map_or(DiskText::Excluded, |text| bounded_text(text, &mut left))
                });
            }
        }
        (sources, disk, local)
    }

    pub(super) fn inherit_targets(&mut self, previous: &Self) {
        self.targets.clone_from(&previous.targets);
        for evidence in self.targets.values_mut() {
            if matches!(evidence, Target::Missing) {
                *evidence = Target::Reported;
            }
        }
    }

    pub(super) fn add_targets(
        &mut self,
        root: &Path,
        paths: impl IntoIterator<Item = (PathBuf, Target)>,
    ) {
        for (mut path, evidence) in paths {
            if !eligible_path(root, &path) {
                continue;
            }
            if let Ok(real) = canonical_root(&path) {
                if !same_path(&path, &real) || !eligible_path(root, &real) {
                    continue;
                }
                path = real;
            }
            if let Some(current) = self.targets.get_mut(&path) {
                if !matches!(current, Target::Missing)
                    && (matches!(evidence, Target::Created)
                        || matches!((*current, evidence), (Target::Reported, Target::Added)))
                {
                    *current = evidence;
                }
            } else if self.targets.len() < PATH_LIMIT {
                self.targets.insert(path, evidence);
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        root: &Path,
        lease: &Weak<()>,
        model: &mut super::Model,
        reset: &BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        check_lease(lease)?;
        if !same_path(root, &canonical_root(root)?) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.observe_with_budget(root, lease, model, reset, media::TEXT_LIMIT)
    }

    fn observe_with_budget(
        &mut self,
        root: &Path,
        lease: &Weak<()>,
        model: &mut super::Model,
        reset: &BTreeSet<PathBuf>,
        limit: u64,
    ) -> io::Result<()> {
        let mut disk = Snapshot::new();
        let mut left = limit.saturating_sub(snapshot_size(model.disk()));
        let mut seeds = Snapshot::new();
        #[cfg(windows)]
        let known_keys = model
            .disk()
            .keys()
            .chain(model.deleted_paths())
            .chain(model.newly_saved_paths())
            .filter_map(|path| windows_path_key(path))
            .collect::<BTreeSet<_>>();
        for path in model.disk().keys().chain(model.deleted_paths()).chain(
            model
                .newly_saved_paths()
                .filter(|path| !model.has_row(path)),
        ) {
            check_lease(lease)?;
            self.targets.remove(path);
            let cost = path_size(path);
            {
                let old = model.disk().get(path);
                left += old.map_or(0, text_size);
                if old.is_some() {
                    left += cost;
                }
                if cost > left {
                    continue;
                }
                left -= cost;
                match sample_text(root, path, left) {
                    Ok(ReadText::Text(text, _, _)) => {
                        let unchanged = self.stamps.get(path).is_some_and(|stamp| {
                            *stamp == project::DiskStamp::new(&text) && !model.is_saving(path)
                        });
                        let entry = if unchanged && !reset.contains(path) {
                            old.cloned().unwrap_or(DiskText::Excluded)
                        } else {
                            self.stamps.remove(path);
                            let entry = DiskText::Text(text);
                            if unchanged && !model.has_row(path) {
                                seeds.insert(path.clone(), entry.clone());
                            }
                            entry
                        };
                        retain_text(&mut disk, path, entry, &mut left);
                    }
                    Ok(ReadText::Missing) => {
                        self.stamps.remove(path);
                        left += cost;
                    }
                    Ok(ReadText::Unavailable) | Err(_) => {
                        if let Some(old) = old {
                            retain_text(&mut disk, path, old.clone(), &mut left);
                        } else if model.is_saving(path) {
                            disk.insert(path.clone(), DiskText::Excluded);
                        } else {
                            left += cost;
                        }
                    }
                }
            }
        }
        self.targets.retain(|path, evidence| {
            #[cfg(windows)]
            if windows_path_key(path).is_some_and(|key| known_keys.contains(&key)) {
                return false;
            }
            if lease.strong_count() == 0 || path_size(path) > left {
                return true;
            }
            match sample_text(root, path, left - path_size(path)) {
                Ok(ReadText::Text(text, born, real)) => {
                    let created = match evidence {
                        Target::Created => born.is_none_or(|time| time >= self.since),
                        Target::Added => born.is_some_and(|time| time >= self.since),
                        Target::Missing => true,
                        Target::Reported if born.is_some_and(|time| time >= self.since) => {
                            return true;
                        }
                        Target::Reported => false,
                    };
                    let entry = DiskText::Text(text);
                    if !disk.contains_key(&real) {
                        if !created {
                            seeds.insert(real.clone(), entry.clone());
                        }
                        left -= path_size(path);
                        retain_text(&mut disk, &real, entry, &mut left);
                    }
                    false
                }
                Ok(ReadText::Missing) if matches!(evidence, Target::Created) => false,
                Ok(ReadText::Missing) => {
                    *evidence = Target::Missing;
                    true
                }
                _ => true,
            }
        });
        check_lease(lease)?;
        model.seed(seeds);
        model.observe(disk);
        Ok(())
    }
}

pub(super) fn collect_targets(
    root: &Path,
    targets: &mut Targets,
    locations: &[typeditor_ai::ToolLocation],
    diff: Option<&str>,
) {
    let mut add = |raw: &str, evidence| {
        if targets.len() == PATH_LIMIT || raw.len() > PATH_BYTES_LIMIT || raw.contains('\0') {
            return;
        }
        let path = root.join(raw);
        if eligible_path(root, &path) {
            targets
                .entry(path)
                .and_modify(|old| {
                    if matches!(evidence, Target::Added) {
                        *old = evidence;
                    }
                })
                .or_insert(evidence);
        }
    };
    // Only paired file headers supply paths. Hunk payloads are never used as
    // either content or creation evidence.
    if let Some(diff) = diff.filter(|diff| diff.len() as u64 <= FILE_TEXT_LIMIT) {
        let mut old = None;
        let mut hunk = false;
        let mut git = false;
        for line in diff.lines() {
            if line.starts_with("diff --git ") {
                git = true;
                hunk = false;
                old = None;
            } else if line.starts_with("@@") {
                hunk = true;
            } else if !hunk {
                if let Some(previous) = line.strip_prefix("--- ") {
                    old = Some(previous.split('\t').next().unwrap_or_default());
                } else if let Some(next) = line.strip_prefix("+++ ")
                    && let Some(previous) = old.take()
                {
                    let next = next.split('\t').next().unwrap_or_default();
                    let (path, prefix) = if next == "/dev/null" {
                        (previous, "a/")
                    } else {
                        (next, "b/")
                    };
                    let path = if git || previous == "/dev/null" || previous.starts_with("a/") {
                        path.strip_prefix(prefix).unwrap_or(path)
                    } else {
                        path
                    };
                    let evidence = if previous == "/dev/null" {
                        Target::Added
                    } else {
                        Target::Reported
                    };
                    add(path, evidence);
                }
            }
        }
    }
    for location in locations.iter().take(PATH_LIMIT) {
        add(&location.path, Target::Reported);
    }
}

#[cfg(windows)]
fn windows_path_key(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    Some(if let Some(unc) = text.strip_prefix(r"UNC\") {
        PathBuf::from(format!(r"\\{}", unc.to_lowercase()))
    } else {
        PathBuf::from(text.to_lowercase())
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    #[cfg(windows)]
    if let (Some(left), Some(right)) = (windows_path_key(left), windows_path_key(right)) {
        return left == right;
    }
    false
}

pub(super) fn in_workspace(root: &Path, path: &Path) -> bool {
    if let Ok(relative) = path.strip_prefix(root) {
        return eligible_relative(relative);
    }
    #[cfg(windows)]
    if let (Some(root), Some(path)) = (windows_path_key(root), windows_path_key(path)) {
        return path.strip_prefix(root).is_ok_and(eligible_relative);
    }
    false
}

fn eligible_relative(relative: &Path) -> bool {
    !relative.as_os_str().is_empty()
        && relative.components().all(|part| {
            let Component::Normal(name) = part else {
                return false;
            };
            #[cfg(windows)]
            if let Some(name) = name.to_str() {
                let stem = name
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .trim_end()
                    .to_ascii_uppercase();
                if name.contains(':')
                    || name.ends_with(['.', ' '])
                    || matches!(
                        stem.as_str(),
                        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                    )
                    || (stem.starts_with("COM") || stem.starts_with("LPT"))
                        && matches!(
                            &stem[3..],
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                {
                    return false;
                }
            }
            !IGNORED_TREE_DIRS.iter().any(|ignored| {
                if cfg!(windows) {
                    name.eq_ignore_ascii_case(ignored)
                } else {
                    name == *ignored
                }
            })
        })
}

fn eligible_path(root: &Path, path: &Path) -> bool {
    path.as_os_str().len() <= PATH_BYTES_LIMIT
        && in_workspace(root, path)
        && !binary_extension(path)
        && !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_staging_file)
}

fn path_size(path: &Path) -> u64 {
    (path.as_os_str().len() + size_of::<(PathBuf, DiskText)>()) as u64
}

fn bounded_text(text: &str, left: &mut u64) -> DiskText {
    let len = text.len() as u64;
    if len > (*left).min(FILE_TEXT_LIMIT) || !looks_like_text(text.as_bytes()) {
        return DiskText::Excluded;
    }
    *left -= len;
    DiskText::Text(Arc::from(text))
}

fn text_size(entry: &DiskText) -> u64 {
    match entry {
        DiskText::Text(text) => text.len() as u64,
        DiskText::Excluded => 0,
    }
}

fn snapshot_size(disk: &Snapshot) -> u64 {
    disk.iter()
        .map(|(path, text)| path_size(path) + text_size(text))
        .sum()
}

pub(super) fn merge_baseline(
    disk: &mut Snapshot,
    incoming: Snapshot,
    replace: impl Fn(&Path) -> bool,
) {
    let mut left = media::TEXT_LIMIT.saturating_sub(snapshot_size(disk));
    for (path, next) in incoming {
        let old = disk.get(&path);
        let available = left + old.map_or(0, |text| path_size(&path) + text_size(text));
        let cost = path_size(&path) + text_size(&next);
        if cost <= available && (old.is_none() || replace(&path)) {
            left = available - cost;
            disk.insert(path, next);
        }
    }
}

fn retain_text(disk: &mut Snapshot, path: &Path, entry: DiskText, left: &mut u64) {
    *left -= text_size(&entry);
    disk.insert(path.to_owned(), entry);
}

enum ReadText {
    Text(Arc<str>, Option<SystemTime>, PathBuf),
    Missing,
    Unavailable,
}

fn sample_text(root: &Path, path: &Path, left: u64) -> io::Result<ReadText> {
    read_text(root, path, left).inspect_err(|error| {
        tracing::debug!(%error, ?path, "could not read AI review path");
    })
}

fn read_text(root: &Path, path: &Path, left: u64) -> io::Result<ReadText> {
    if !eligible_path(root, path) {
        return Ok(ReadText::Unavailable);
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(ReadText::Unavailable),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A removed parent is also a deletion. A renamed or redirected
            // ancestor must never turn a path into a review deletion.
            for parent in path
                .ancestors()
                .skip(1)
                .take_while(|parent| same_path(root, parent) || in_workspace(root, parent))
            {
                match canonical_root(parent) {
                    Ok(real) if same_path(parent, &real) => return Ok(ReadText::Missing),
                    Ok(_) => return Ok(ReadText::Unavailable),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        if fs::symlink_metadata(parent).is_ok() {
                            return Ok(ReadText::Unavailable);
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            return Ok(ReadText::Unavailable);
        }
        Err(error) => return Err(error),
    };
    let limit = FILE_TEXT_LIMIT.min(left);
    if meta.len() > limit {
        return Ok(ReadText::Unavailable);
    }
    let real = canonical_root(path)?;
    if !same_path(path, &real) {
        return Ok(ReadText::Unavailable);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !super::actions::same_disk_file(&meta, &file.metadata()?)?
        || !same_path(path, &canonical_root(path)?)
    {
        return Ok(ReadText::Unavailable);
    }
    let mut bytes = Vec::new();
    (&file).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit
        || !super::actions::same_disk_file(&meta, &file.metadata()?)?
        || !super::actions::same_disk_file(&meta, &fs::symlink_metadata(path)?)?
        || !same_path(path, &canonical_root(path)?)
        || !looks_like_text(&bytes)
    {
        return Ok(ReadText::Unavailable);
    }
    Ok(match std::str::from_utf8(&bytes) {
        Ok(text) => {
            let born = match meta.created() {
                Ok(born) => Some(born),
                Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
                Err(error) => return Err(error),
            };
            ReadText::Text(Arc::from(text), born, real)
        }
        Err(_) => ReadText::Unavailable,
    })
}

fn looks_like_text(bytes: &[u8]) -> bool {
    const MAGIC: &[&[u8]] = &[
        b"%PDF-",
        b"PK\x03\x04",
        b"\x7fELF",
        b"SQLite format 3\0",
        b"RIFF",
    ];
    let prefix = &bytes[..bytes.len().min(8192)];
    !bytes.contains(&0)
        && !MAGIC.iter().any(|magic| prefix.starts_with(magic))
        && prefix
            .iter()
            .filter(|&&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0c))
            .count()
            * 10
            <= prefix.len()
}

fn check_lease(lease: &Weak<()>) -> io::Result<()> {
    if lease.strong_count() == 0 {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn is_staging_file(name: &str) -> bool {
    name.starts_with(".typeditor-ai-revert-") && name.ends_with(".tmp")
        // VFS saves use the default tempfile::NamedTempFile prefix and suffix.
        || name.strip_prefix(".tmp").is_some_and(|suffix| {
            suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn binary_extension(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        [
            "pdf", "png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "tif", "tiff", "avif",
            "heic", "mp4", "m4v", "mov", "avi", "mkv", "webm", "mp3", "wav", "flac", "ogg", "m4a",
            "zip", "gz", "bz2", "xz", "zst", "tar", "7z", "rar", "docx", "xlsx", "pptx", "exe",
            "dll", "pdb", "so", "dylib", "o", "obj", "a", "lib", "rlib", "wasm", "bin", "ttf",
            "otf", "woff", "woff2",
        ]
        .iter()
        .any(|name| ext.eq_ignore_ascii_case(name))
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;

    #[::core::prelude::v1::test]
    fn frozen_tab_retains_local_text_until_disk_actually_changes() -> io::Result<()> {
        let root = Temp::new();
        let path = root.0.join("main.typ");
        let closed = root.0.join("chapter.typ");
        fs::write(&path, "old disk")?;
        fs::write(&closed, "agent wrote this before materialization")?;
        let files = {
            let closed = closed.clone();
            Box::new(move || vec![(closed, typst::foundations::Bytes::new(b"old chapter"))])
        };
        let (mut sources, disk, open) = Sources::freeze(
            &root.0,
            0,
            SystemTime::now(),
            files,
            vec![OpenText {
                path: path.clone(),
                rope: Rope::from("local draft"),
                stamp: project::DiskStamp::new("old disk"),
            }],
        );
        let DiskText::Text(frozen) = &disk[&path] else {
            panic!("frozen tab text missing");
        };
        let frozen = frozen.clone();
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert_eq!(
            model.row_refs()[&closed].baseline.as_deref(),
            Some("old chapter")
        );
        assert!(!model.has_row(&path));
        assert!(matches!(&model.disk()[&path], DiskText::Text(text) if Arc::ptr_eq(text, &frozen)));
        fs::write(&path, "agent disk")?;
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert_eq!(
            model.row_refs()[&path].baseline.as_deref(),
            Some("local draft")
        );
        drop(active);
        assert_eq!(
            sources
                .observe(&root.0, &lease, &mut model, &BTreeSet::new())
                .expect_err("expired review lease")
                .kind(),
            io::ErrorKind::Interrupted
        );
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn old_reported_files_are_seeded_and_native_creation_keeps_empty_identity() -> io::Result<()> {
        let root = Temp::new();
        let existing = root.0.join("existing.typ");
        let empty = root.0.join("empty.typ");
        let lookalike = root.0.join("empty2.typ");
        fs::write(&existing, "existing")?;
        fs::write(&lookalike, "untouched")?;
        let (since, evidence) = match fs::metadata(&existing)?.created() {
            Ok(birth) => (birth + std::time::Duration::from_secs(1), Target::Created),
            Err(_) => (SystemTime::now(), Target::Added),
        };
        let (mut sources, disk, open) =
            Sources::freeze(&root.0, 0, since, Box::new(Vec::new), Vec::new());
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        sources.add_targets(&root.0, [(existing.clone(), evidence)]);
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert!(!model.has_row(&existing));
        fs::write(&existing, "changed")?;
        fs::write(&empty, "")?;
        sources.since = SystemTime::UNIX_EPOCH;
        sources.add_targets(&root.0, [(empty.clone(), Target::Created)]);
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        let rows = model.row_refs();
        assert_eq!(rows[&existing].baseline.as_deref(), Some("existing"));
        assert!(rows[&empty].baseline.is_none() && rows[&empty].current.is_empty());
        assert!(!model.disk().contains_key(&lookalike));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn reported_absence_is_creation_evidence_for_this_turn_only() -> io::Result<()> {
        let root = Temp::new();
        let new = root.0.join("new.typ");
        let existing = root.0.join("existing.typ");
        let later = root.0.join("later.typ");
        fs::write(&existing, "initial")?;
        let since = SystemTime::now() + std::time::Duration::from_secs(1);
        let (mut sources, disk, open) =
            Sources::freeze(&root.0, 0, since, Box::new(Vec::new), Vec::new());
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        sources.add_targets(
            &root.0,
            [&new, &existing, &later].map(|path| (path.clone(), Target::Reported)),
        );
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        fs::write(&new, "appeared")?;
        fs::write(&existing, "modified")?;
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert!(model.row_refs()[&new].baseline.is_none());
        assert_eq!(
            model.row_refs()[&existing].baseline.as_deref(),
            Some("initial")
        );

        fs::write(&later, "exists before next turn")?;
        let since = fs::metadata(&later)?
            .created()
            .unwrap_or_else(|_| SystemTime::now())
            + std::time::Duration::from_secs(1);
        let (mut next, _, _) = Sources::freeze(&root.0, 0, since, Box::new(Vec::new), Vec::new());
        next.inherit_targets(&sources);
        next.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert!(!model.has_row(&later));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn file_growth_reserves_space_for_an_unavailable_snapshot() -> io::Result<()> {
        let root = Temp::new();
        let growing = root.0.join("first.typ");
        let unavailable = root.0.join("second.typ");
        let held: Arc<str> = Arc::from("keep this");
        let disk = Snapshot::from([
            (growing.clone(), DiskText::Text(Arc::from("old"))),
            (unavailable.clone(), DiskText::Text(held.clone())),
        ]);
        let budget = snapshot_size(&disk) + 3;
        fs::write(&growing, "123456")?;
        fs::create_dir(&unavailable)?;
        let (mut sources, _, _) = Sources::freeze(
            &root.0,
            0,
            SystemTime::now(),
            Box::new(Vec::new),
            Vec::new(),
        );
        let mut model = Model::default();
        model.start(disk, BTreeMap::new());
        let active = Arc::new(());
        sources.observe_with_budget(
            &root.0,
            &Arc::downgrade(&active),
            &mut model,
            &BTreeSet::new(),
            budget,
        )?;
        assert_eq!(snapshot_size(model.disk()), budget);
        assert!(
            matches!(&model.disk()[&unavailable], DiskText::Text(text) if Arc::ptr_eq(text, &held))
        );
        assert_eq!(model.row_refs().len(), 1);
        assert_eq!(model.row_refs()[&growing].current.as_ref(), "123456");
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn peer_headers_only_supply_bounded_workspace_paths() {
        let root = Temp::new();
        let mut targets = Targets::new();
        let diff = "--- /dev/null\n+++ b/new.typ\n@@ -0,0 +1,2 @@\n--- unrelated.typ\n+++ fake.typ";
        let locations = [
            "../escape.typ",
            "target/build.typ",
            ".tmp123456",
            "asset.PDF",
            "docs/main.typ",
        ]
        .map(|path| typeditor_ai::ToolLocation {
            path: path.to_owned(),
            line: None,
        });
        collect_targets(&root.0, &mut targets, &locations, Some(diff));
        assert_eq!(targets.len(), 2);
        assert!(matches!(targets[&root.0.join("new.typ")], Target::Added));
        assert!(matches!(
            targets[&root.0.join("docs/main.typ")],
            Target::Reported
        ));
        #[cfg(windows)]
        {
            let verbatim = PathBuf::from(format!(r"\\?\{}", root.0.display()).to_uppercase());
            assert!(eligible_path(&root.0, &verbatim.join("MAIN.typ")));
            assert!(!eligible_path(&root.0, &root.0.join("main.typ:stream")));
            assert!(!eligible_path(&root.0, &root.0.join("COM1.typ")));
            assert!(!eligible_path(&root.0, Path::new(r"\\.\NUL")));
            assert!(!eligible_path(
                &root.0,
                &PathBuf::from(format!("{}-neighbor", root.0.display())).join("main.typ")
            ));
        }
        let many = (0..=PATH_LIMIT)
            .map(|i| typeditor_ai::ToolLocation {
                path: format!("file{i}.typ"),
                line: None,
            })
            .collect::<Vec<_>>();
        collect_targets(&root.0, &mut targets, &many, None);
        assert_eq!(targets.len(), PATH_LIMIT);
    }
}
