use super::*;
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{fs, io::Write, sync::Weak, time::Duration};

/// Dropping this guard unregisters the native watcher. No worker join on UI.
pub struct WatchGuard {
    _watcher: Arc<Mutex<RecommendedWatcher>>,
}

struct WatchRoots {
    project: PathBuf,
    project_key: PathBuf,
    packages: Vec<PathBuf>,
}

impl WatchRoots {
    fn new<'a>(project: &Path, packages: impl Iterator<Item = &'a Path>) -> Self {
        Self {
            project: project.to_path_buf(),
            project_key: disk::key(project),
            packages: packages.map(disk::key).collect(),
        }
    }
}

/// Missing package directories can be outside the project watcher. Follow
/// the nearest existing parent until the package root itself can be watched.
fn watch_packages(
    inner: &Inner,
    watcher: &mut RecommendedWatcher,
    watched: &mut HashMap<PathBuf, RecursiveMode>,
) -> notify::Result<()> {
    let mut desired = HashMap::new();
    let project = disk::key(&inner.config.root);
    for root in inner.packages.directories() {
        if disk::key(root).starts_with(&project) {
            continue;
        }
        if root.is_dir() {
            desired.insert(root.to_path_buf(), RecursiveMode::Recursive);
        } else if let Some(parent) = root.ancestors().skip(1).find(|p| p.is_dir()) {
            desired
                .entry(parent.to_path_buf())
                .or_insert(RecursiveMode::NonRecursive);
        }
    }
    watched.retain(|path, mode| {
        if desired.get(path) == Some(mode) {
            return true;
        }
        let _ = watcher.unwatch(path);
        false
    });
    for (path, mode) in desired {
        if let std::collections::hash_map::Entry::Vacant(slot) = watched.entry(path) {
            watcher.watch(slot.key(), mode)?;
            slot.insert(mode);
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Batch {
    // The latest event for each path. A global sequence alone cannot tell
    // whether an older ancestor notification overlaps a later read.
    paths: HashMap<PathBuf, u64>,
    rescan: Option<u64>,
    tree_changed: bool,
}

const MAX_PENDING_PATHS: usize = 4096;

/// Directory names excluded by project discovery and tree notifications.
/// This list does not limit explicit compiler inputs.
pub const IGNORED_TREE_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".ruff_cache",
    ".mypy_cache",
    ".pytest_cache",
    ".tox",
    ".cache",
    "dist",
    "build",
];

// Paths within the known watch roots already have the right lexical identity,
// including symlinks whose targets may have changed by the time we see them.
fn event_key(roots: &WatchRoots, path: &Path) -> PathBuf {
    let lexical = disk::key(path);
    if !path.is_absolute()
        || lexical.starts_with(&roots.project_key)
        || roots
            .packages
            .iter()
            .any(|root| lexical.starts_with(root) || root.starts_with(&lexical))
    {
        return lexical;
    }
    // A project alias can contain a symlink that has just changed. Keep its
    // project-relative name so the index can find the old probe.
    if let Ok(rebased) = disk::rebase_project_alias(&roots.project, path) {
        return disk::key(&rebased);
    }
    // Notify can report another spelling of the watch path. Resolving the
    // nearest existing ancestor also handles a deleted or renamed entry.
    match disk::canonical_missing(path) {
        Ok(real) => disk::key(&real),
        Err(_) => lexical,
    }
}

// Match the Workbench's directory exclusions relative to the keyed root.
fn visible_in_tree(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative.iter().all(|part| {
            part.to_str()
                .is_none_or(|name| name != ".." && !IGNORED_TREE_DIRS.contains(&name))
        })
    })
}

impl Batch {
    pub(super) fn matches_since(&self, probe: &Probe, sequence: u64) -> bool {
        self.rescan.is_some_and(|last| last > sequence)
            || [&probe.path, &probe.real].into_iter().any(|path| {
                disk::key(path).ancestors().any(|ancestor| {
                    self.paths
                        .get(ancestor)
                        .is_some_and(|&last| last > sequence)
                })
            })
    }
}

#[derive(Default)]
pub(super) struct Events {
    sequence: AtomicU64,
    pub(super) pending: Mutex<Batch>,
    tree: Mutex<Subscribers>,
}

impl Events {
    pub fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    pub fn changed_since(&self, seq: u64, probe: &Probe) -> bool {
        self.sequence() != seq && self.pending.lock().matches_since(probe, seq)
    }

    fn enqueue(&self, roots: &WatchRoots, event: notify::Result<Event>) -> bool {
        let (paths, tree_changed, rescan) = match event {
            Err(_) => (Vec::new(), true, true),
            Ok(event) if event.need_rescan() || event.paths.is_empty() => (Vec::new(), true, true),
            Ok(event) if matches!(event.kind, EventKind::Access(kind) if kind != AccessKind::Close(AccessMode::Write)) =>
            {
                return false;
            }
            Ok(mut event) => {
                let structural = matches!(
                    event.kind,
                    EventKind::Create(_)
                        | EventKind::Remove(_)
                        | EventKind::Modify(ModifyKind::Name(_))
                        | EventKind::Any
                );
                let overflow = event.paths.len() > MAX_PENDING_PATHS;
                let mut tree_changed = false;
                for path in &mut event.paths {
                    if overflow && (!structural || tree_changed) {
                        break;
                    }
                    let key = event_key(roots, path);
                    tree_changed =
                        tree_changed || (structural && visible_in_tree(&roots.project_key, &key));
                    if !overflow {
                        *path = key;
                    }
                }
                (event.paths, tree_changed, overflow)
            }
        };
        let mut batch = self.pending.lock();
        let seq = self.sequence() + 1;
        if rescan || batch.paths.len().saturating_add(paths.len()) > MAX_PENDING_PATHS {
            batch.rescan = Some(seq);
            batch.paths.clear();
        } else {
            batch
                .paths
                .extend(paths.into_iter().map(|path| (path, seq)));
        }
        batch.tree_changed |= tree_changed;
        self.sequence.store(seq, Ordering::Release);
        true
    }
}

pub(super) struct Save {
    version: Arc<FileVersion>,
    lineage: Arc<()>,
    result: Sender<Result<FileRev, VfsError>>,
}

impl Save {
    fn capture(
        state: &State,
        id: FileId,
        result: Sender<Result<FileRev, VfsError>>,
    ) -> Result<Self, VfsError> {
        let version = state
            .snapshot
            .files
            .get(&id)
            .cloned()
            .ok_or(VfsError::NotOpen)?;
        let lineage = state
            .records
            .get(&id)
            .ok_or(VfsError::NotOpen)?
            .lineage
            .clone();
        Ok(Self {
            version,
            lineage,
            result,
        })
    }
}

struct Discard {
    key: PathBuf,
    versions: Vec<Arc<FileVersion>>,
}

impl Discard {
    fn capture(state: &State, id: FileId, expected: FileRev) -> Result<Self, VfsError> {
        if state.snapshot.files.get(&id).map(|v| v.rev) != Some(expected) {
            return Err(EditError::RevisionGap.into());
        }
        let record = state.records.get(&id).ok_or(VfsError::NotOpen)?;
        let key = disk::key(&record.probe.real);
        let versions = state
            .aliases
            .get(&key)
            .ok_or(VfsError::NotOpen)?
            .iter()
            .map(|alias| {
                state
                    .snapshot
                    .files
                    .get(alias)
                    .cloned()
                    .ok_or(VfsError::NotOpen)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { key, versions })
    }

    // Caller retains the I/O writer lock throughout capture and apply.
    fn apply(self, inner: &Inner) -> Result<BuildId, VfsError> {
        let mut replacements = Vec::with_capacity(self.versions.len());
        for old in &self.versions {
            let (read, _) = DiskRead::for_version(inner, old.id, &inner.root(old.id));
            if !read.stable {
                return Err(VfsError::Conflict);
            }
            let rev = FileRev(old.rev.0.checked_add(1).ok_or(EditError::NonIncreasing)?);
            let version = FileVersion::disk(old.id, rev, &read);
            replacements.push((Arc::new(version), read));
        }
        let mut state = inner.state.lock();
        if self.versions.iter().any(|old| {
            !state
                .snapshot
                .files
                .get(&old.id)
                .is_some_and(|v| Arc::ptr_eq(v, old))
        }) {
            return Err(EditError::RevisionGap.into());
        }
        let rebuild = self
            .versions
            .iter()
            .any(|v| state.dependencies.contains(&v.id));
        state.snapshot.overlays.remove_mut(&self.key);
        for (version, read) in replacements {
            state.record(version.id, read);
            state.snapshot.files.insert_mut(version.id, version);
        }
        state.file_signals.notify();
        Ok(state.commit(rebuild))
    }
}

pub(super) fn start_saves(owner: Weak<Inner>, jobs: Receiver<Save>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("typeditor-save".into())
        .spawn(move || {
            for job in jobs {
                let Some(inner) = owner.upgrade() else { break };
                let _ = job.result.try_send(inner.save(&job));
            }
        })?;
    Ok(())
}

impl Vfs {
    /// Subscribe before the initial directory scan and retain a [WatchGuard].
    /// Each receiver holds at most one wake for project creates, renames,
    /// deletes or lost native events, independent of compiler dependencies.
    /// Drain the wake before rescanning so changes during a scan queue another.
    pub fn subscribe_tree(&self) -> Receiver<()> {
        self.0.events.tree.lock().subscribe()
    }

    /// Worker-only setup. Handles rename pairs, missing parents and overflow.
    pub fn watch(&self) -> Result<WatchGuard, VfsError> {
        let owner = Arc::downgrade(&self.0);
        let callback = owner.clone();
        let roots = Arc::new(WatchRoots::new(
            &self.0.config.root,
            self.0.packages.directories(),
        ));
        let event_roots = roots.clone();
        let (tx, rx) = bounded(1);
        let mut watcher = notify::recommended_watcher(move |event| {
            if let Some(inner) = callback.upgrade()
                && inner.events.enqueue(&event_roots, event)
            {
                let _ = tx.try_send(());
            }
        })?;
        watcher.watch(&self.0.config.root, RecursiveMode::Recursive)?;
        let mut watched = HashMap::new();
        watch_packages(&self.0, &mut watcher, &mut watched)?;
        let watcher = Arc::new(Mutex::new(watcher));
        let weak = Arc::downgrade(&watcher);
        std::thread::Builder::new()
            .name("typeditor-watch".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(30));
                    let Some(inner) = owner.upgrade() else { break };
                    let _serial = inner.io.lock();
                    let batch = std::mem::take(&mut *inner.events.pending.lock());
                    if batch.tree_changed {
                        inner.events.tree.lock().notify();
                    }
                    if (batch.rescan.is_some()
                        || roots
                            .packages
                            .iter()
                            .any(|root| root.ancestors().any(|p| batch.paths.contains_key(p))))
                        && let Some(watcher) = weak.upgrade()
                        && let Err(error) =
                            watch_packages(&inner, &mut watcher.lock(), &mut watched)
                    {
                        tracing::warn!(%error, "could not refresh package watches");
                    }
                    inner.refresh_batch(&batch);
                }
            })?;
        // Close the gap between opening the project and subscribing.
        self.rescan();
        Ok(WatchGuard { _watcher: watcher })
    }

    /// Worker-only, deterministic equivalent of a debounced batch. Pass
    /// both the old and new path for a rename. Returns the latest target.
    #[cfg(test)]
    pub fn refresh_paths<P: AsRef<Path>>(&self, paths: impl IntoIterator<Item = P>) -> BuildId {
        let root = &self.0.config.root;
        let roots = WatchRoots::new(root, self.0.packages.directories());
        let batch = Batch {
            paths: paths
                .into_iter()
                .map(|p| (event_key(&roots, &root.join(p)), 1))
                .collect(),
            ..Batch::default()
        };
        let _serial = self.0.io.lock();
        self.0.refresh_batch(&batch)
    }

    /// Recheck all known files, including failed reads and dirty buffers.
    pub fn rescan(&self) -> BuildId {
        let _serial = self.0.io.lock();
        self.0.refresh_batch(&Batch {
            rescan: Some(1),
            ..Batch::default()
        })
    }

    /// Resolve a conflict by explicitly discarding the local overlay and
    /// reloading its aliases. Revision check protects edits during the prompt.
    pub fn discard(&self, id: FileId, expected: FileRev) -> Result<BuildId, VfsError> {
        if package(id).is_some() {
            return Err(FileError::AccessDenied.into());
        }
        let _serial = self.0.io.lock();
        let discard = Discard::capture(&self.0.state.lock(), id, expected)?;
        discard.apply(&self.0)
    }

    /// Nonblocking. The result contains the revision actually persisted.
    /// Later edits remain dirty. Disk conflicts fail closed.
    pub fn save_async(&self, id: FileId) -> Result<Receiver<Result<FileRev, VfsError>>, VfsError> {
        if package(id).is_some() {
            return Err(FileError::AccessDenied.into());
        }
        let (result, rx) = bounded(1);
        let state = self.0.state.lock();
        self.0
            .saves
            .try_send(Save::capture(&state, id, result)?)
            .map_err(|_| VfsError::SaveUnavailable)?;
        Ok(rx)
    }
}

type Paths = HashMap<PathBuf, HashSet<FileId>>;

pub(super) fn remove_id(paths: &mut Paths, key: &Path, id: FileId) {
    if let Some(ids) = paths.get_mut(key) {
        ids.remove(&id);
        if ids.is_empty() {
            paths.remove(key);
        }
    }
}

/// Index both lexical and resolved names, including directory prefixes so a
/// directory rename finds just its descendants. Multiple aliases may share a key.
pub(super) struct PathIndex {
    paths: Paths,
    package_bases: Vec<PathBuf>,
    missing: Paths,
}

impl PathIndex {
    pub fn new(packages: &Packages) -> Self {
        Self {
            paths: HashMap::new(),
            package_bases: packages.directories().map(disk::key).collect(),
            missing: HashMap::new(),
        }
    }

    fn package_key(base: &Path, spec: &PackageSpec) -> PathBuf {
        disk::key(
            &base
                .join(spec.namespace.as_str())
                .join(spec.name.as_str())
                .join(spec.version.to_string()),
        )
    }

    // Every package input is indexed under both possible store roots.
    // A completed download can reuse either root without scanning records.
    pub fn package_inputs(&self, spec: &PackageSpec) -> Vec<FileId> {
        self.package_bases
            .first()
            .and_then(|base| self.paths.get(&Self::package_key(base, spec)))
            .into_iter()
            .flatten()
            .copied()
            .filter(|&id| package(id) == Some(spec))
            .collect()
    }

    fn keys(&mut self, id: FileId, probe: &Probe, mut visit: impl FnMut(&mut Paths, &Path)) {
        let mut index_path = |path: &Path| {
            if !path.as_os_str().is_empty() {
                for prefix in disk::key(path).ancestors() {
                    visit(&mut self.paths, prefix);
                }
            }
        };
        index_path(&probe.path);
        if probe.real != probe.path {
            index_path(&probe.real);
        }
        if let Some(spec) = package(id) {
            // Either store can gain precedence during a package install.
            for base in &self.package_bases {
                let root = Self::package_key(base, spec);
                for prefix in root.ancestors() {
                    visit(&mut self.paths, prefix);
                }
                if probe.missing_package() {
                    visit(&mut self.missing, &root);
                }
            }
        }
    }

    pub fn insert(&mut self, id: FileId, probe: &Probe) {
        self.keys(id, probe, |paths, key| {
            paths.entry(key.to_owned()).or_default().insert(id);
        });
    }

    pub fn remove(&mut self, id: FileId, probe: &Probe) {
        self.keys(id, probe, |paths, key| remove_id(paths, key, id));
    }

    fn affected<'a>(&self, paths: impl IntoIterator<Item = &'a PathBuf>) -> HashSet<FileId> {
        let mut ids = HashSet::new();
        for path in paths {
            if let Some(matches) = self.paths.get(path) {
                ids.extend(matches);
            }
            if !self.missing.is_empty() {
                for prefix in path.ancestors() {
                    if let Some(matches) = self.missing.get(prefix) {
                        ids.extend(matches);
                    }
                }
            }
        }
        ids
    }
}

impl Inner {
    fn refresh_batch(&self, batch: &Batch) -> BuildId {
        let state = self.state.lock();
        let ids = if batch.rescan.is_some() {
            state.records.keys().copied().collect()
        } else {
            state.watched.affected(batch.paths.keys())
        };
        drop(state);
        self.refresh(ids, Refresh::Force)
    }

    // The caller holds io, not state. Inspect metadata before opening a file
    // for read-set validation. Native events and explicit rescans force a
    // content digest check even on filesystems with coarse timestamp ticks.
    pub(super) fn refresh(&self, ids: impl IntoIterator<Item = FileId>, mode: Refresh) -> BuildId {
        let mut updates = Vec::new();
        for id in ids {
            let root = self.root(id);
            let probe = Probe::new(id, &root);
            let state = self.state.lock();
            let Some(record) = state.records.get(&id) else {
                continue;
            };
            if mode == Refresh::Validate
                && record.stable
                && probe == record.probe
                && !self.events.pending.lock().matches_since(&probe, 0)
            {
                if probe.missing_package()
                    && let Some(spec) = package(id)
                {
                    self.packages.request(spec);
                }
                continue;
            }
            drop(state);
            let (read, _) = DiskRead::for_version(self, id, &root);
            updates.push((id, root, read));
        }
        self.apply_updates(updates)
    }

    fn apply_updates(&self, updates: Vec<(FileId, FileResult<PathBuf>, DiskRead)>) -> BuildId {
        let mut state = self.state.lock();
        let mut rebuild = false;
        let mut changed = false;
        for (id, root, read) in updates {
            let Some(old) = state.snapshot.files.get(&id).cloned() else {
                continue;
            };
            let Some(record) = state.records.get_mut(&id) else {
                continue;
            };
            // Exhausted attempts are not an observed file transition. Keep
            // the last verified bytes and force validation to retry, even
            // if the next metadata stamp happens to equal the old one.
            record.stable = read.stable;
            if !read.stable {
                continue;
            }
            let same = record.digest == read.digest && record.probe.real == read.probe.real;
            if record.dirty {
                let conflict = (!same).then_some((read.digest, read.probe.real));
                if record.conflict != conflict {
                    record.conflict = conflict;
                    state.file_signals.notify();
                }
                continue;
            }
            if same {
                record.probe = read.probe;
                continue;
            }
            let next = FileVersion::disk(id, FileRev(old.rev.0.saturating_add(1)), &read);
            state.snapshot.files.insert_mut(id, Arc::new(next));
            if let Some(spec) = package(id) {
                state.snapshot.roots.insert_mut(spec.clone(), root);
            }
            rebuild |= state.dependencies.contains(&id);
            changed = true;
            state.record(id, read);
        }
        if changed {
            state.file_signals.notify();
            state.commit(rebuild)
        } else {
            state.build
        }
    }

    fn save(&self, job: &Save) -> Result<FileRev, VfsError> {
        let version = &job.version;
        let _serial = self.io.lock();
        let id = version.id;
        {
            let state = self.state.lock();
            let record = state.records.get(&id).ok_or(VfsError::NotOpen)?;
            if !Arc::ptr_eq(&job.lineage, &record.lineage) {
                return Err(EditError::RevisionGap.into());
            }
        }
        let bytes = version.bytes(|hash| self.asset(id, hash))?;
        let root = self.root(id);
        let before = DiskRead::read(self, id, &root);
        let path = before.probe.real.clone();
        let mut state = self.state.lock();
        let record = state.records.get_mut(&id).ok_or(VfsError::NotOpen)?;
        if !before.stable || before.digest != record.digest || path != record.probe.real {
            record.conflict = Some((before.digest, path));
            state.file_signals.notify();
            return Err(VfsError::Conflict);
        }
        if !record.dirty {
            return Ok(version.rev);
        }
        let key = disk::key(&path);
        let aliases = state.aliases.get(&key).cloned().ok_or(VfsError::NotOpen)?;
        drop(state);
        let digest = blake3::hash(bytes.as_slice());
        if before.digest != Ok(digest) {
            let parent = path.parent().ok_or(FileError::AccessDenied)?;
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            if let Ok(meta) = fs::metadata(&path) {
                file.as_file().set_permissions(meta.permissions())?;
            }
            file.write_all(bytes.as_slice())?;
            file.as_file().sync_all()?;
            if Probe::new(id, &root) != before.probe {
                self.refresh(aliases, Refresh::Force);
                return Err(VfsError::Conflict);
            }
            if matches!(before.digest, Err(FileError::NotFound(_))) {
                file.persist_noclobber(&path).map_err(|e| e.error)?;
            } else {
                file.persist(&path).map_err(|e| e.error)?;
            }
        }
        let probes: Vec<_> = aliases
            .into_iter()
            .map(|id| (id, Probe::new(id, &root)))
            .collect();
        let mut state = self.state.lock();
        let clean = state
            .snapshot
            .files
            .get(&id)
            .is_some_and(|v| v.rev == version.rev);
        for (alias, probe) in probes {
            if let Some(r) = state.records.get_mut(&alias) {
                r.digest = Ok(digest);
                r.probe = probe;
                r.conflict = None;
                r.dirty = !clean;
            }
        }
        if clean {
            state.snapshot.overlays.remove_mut(&key);
            state.snapshot.discoveries = Arc::default();
        }
        state.file_signals.notify();
        Ok(version.rev)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{project, txn};
    use super::*;
    use notify::event::{CreateKind, DataChange, RemoveKind, RenameMode};

    #[test]
    fn native_tree_wakes_for_untracked_changes_even_with_a_full_subscriber()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, vfs) = project("main");
        let slow = vfs.subscribe_tree();
        let tree = vfs.subscribe_tree();
        let builds = vfs.subscribe();
        let initial = vfs.build_id();
        let _guard = vfs.watch()?;
        let old = dir.path().join("untracked.txt");
        let new = dir.path().join("renamed.txt");
        let timeout = Duration::from_secs(5);
        fs::write(&old, "new")?;
        tree.recv_timeout(timeout)?;
        fs::rename(&old, &new)?;
        tree.recv_timeout(timeout)?;
        fs::remove_file(&new)?;
        tree.recv_timeout(timeout)?;
        assert_eq!(slow.capacity(), Some(1));
        assert_eq!(slow.len(), 1);
        assert!(builds.is_empty());
        assert_eq!(vfs.build_id(), initial);
        Ok(())
    }

    #[test]
    fn tree_filter_distinguishes_external_ignored_and_cross_boundary_events() {
        let events = Events::default();
        let roots = WatchRoots::new(Path::new("target/project"), std::iter::empty());
        let root = &roots.project;
        let create = EventKind::Create(CreateKind::Any);
        let remove = EventKind::Remove(RemoveKind::Any);
        let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
        let write = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        let batch = |event| {
            assert!(events.enqueue(&roots, Ok(event)));
            std::mem::take(&mut *events.pending.lock())
        };
        for name in IGNORED_TREE_DIRS {
            let path = root.join("nested").join(name).join("file.typ");
            let ignored = batch(Event::new(create).add_path(path.clone()));
            assert!(!ignored.tree_changed);
            // Tree exclusions must never hide an explicit compiler input.
            assert!(ignored.paths.contains_key(&disk::key(&path)));
        }
        let outside = PathBuf::from("target/project-other/file.typ");
        let visible = root.join("targeted/file.typ");
        let hidden = root.join(".git/file.typ");
        assert!(!batch(Event::new(remove).add_path(outside.clone())).tree_changed);
        assert!(!batch(Event::new(write).add_path(visible.clone())).tree_changed);
        assert!(
            !batch(
                Event::new(rename)
                    .add_path(hidden.clone())
                    .add_path(outside)
            )
            .tree_changed
        );
        assert!(
            batch(
                Event::new(rename)
                    .add_path(visible.clone())
                    .add_path(hidden.clone())
            )
            .tree_changed
        );
        assert!(batch(Event::new(rename).add_path(hidden).add_path(visible)).tree_changed);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rename_aliases_and_package_ancestors_keep_their_watch_keys() -> io::Result<()> {
        use super::super::tests::directory_link;

        let dir = tempfile::tempdir()?;
        let base = canonical_root(dir.path())?;
        let project = base.join("project");
        let package_parent = base.join("external");
        let package = package_parent.join("store");
        fs::create_dir_all(project.join("store"))?;
        fs::write(project.join("new.typ"), "new")?;
        let roots = WatchRoots::new(&project, std::iter::once(package.as_path()));
        directory_link(&base, Path::new("alias"), Path::new("project"))?;
        directory_link(&base, Path::new("external"), Path::new("project"))?;

        let events = Events::default();
        let batch = |event| {
            assert!(events.enqueue(&roots, Ok(event)));
            std::mem::take(&mut *events.pending.lock())
        };
        let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
        let changes = batch(
            Event::new(rename)
                .add_path(base.join("alias/old.typ"))
                .add_path(base.join("alias/new.typ")),
        );
        assert!(changes.tree_changed);
        assert_eq!(changes.paths.len(), 2);
        for name in ["old.typ", "new.typ"] {
            assert!(changes.paths.contains_key(&disk::key(&project.join(name))));
        }
        for path in [package_parent, package] {
            let changes =
                batch(Event::new(EventKind::Create(CreateKind::Any)).add_path(path.clone()));
            assert!(!changes.tree_changed);
            assert!(changes.paths.contains_key(&disk::key(&path)));
        }
        Ok(())
    }

    #[test]
    fn non_dependency_overlap_does_not_invalidate_a_verified_main() -> Result<(), VfsError> {
        let (dir, vfs) = project("Main");
        let inner = &vfs.0;
        let root = &inner.config.root;
        let roots = WatchRoots::new(root, inner.packages.directories());
        let notes = dir.path().join("notes.typ");
        fs::write(&notes, "old")?;
        let other = vfs.file_id(&notes)?;
        let main = vfs.main();
        let original = inner.current(main);
        let build = vfs.build_id();
        let builds = vfs.subscribe();
        let files = vfs.subscribe_file_state();
        let _serial = inner.io.lock();

        // An earlier root notification requests a broad refresh. During
        // each main read, only the unrelated notes path receives a write.
        let event = |path: &Path| {
            let write = EventKind::Modify(ModifyKind::Data(DataChange::Any));
            inner
                .events
                .enqueue(&roots, Ok(Event::new(write).add_path(path.to_owned())))
        };
        assert!(event(root));
        fs::write(&notes, "changed")?;
        let read = DiskRead::read_with(inner, main, &inner.root(main), |probe| {
            let bytes = probe.load();
            assert!(event(&notes));
            bytes
        });
        let verified = read.stable;
        inner.apply_updates(vec![(main, inner.root(main), read)]);
        let batch = std::mem::take(&mut *inner.events.pending.lock());
        assert_eq!(inner.refresh_batch(&batch), build);
        assert!(verified);
        assert_eq!(vfs.source(other)?.1.text(), "changed");
        assert!(files.try_recv().is_ok());

        // A genuinely overlapping main event is inconclusive, not a
        // transition to an error followed by a second transition to "Main".
        let path = dir.path().join("main.typ");
        let torn = DiskRead::read_with(inner, main, &inner.root(main), |probe| {
            let bytes = probe.load();
            assert!(event(&path));
            bytes
        });
        assert!(!torn.stable);
        inner.apply_updates(vec![(main, inner.root(main), torn)]);
        let batch = std::mem::take(&mut *inner.events.pending.lock());
        assert_eq!(inner.refresh_batch(&batch), build);
        assert!(Arc::ptr_eq(&original, &inner.current(main)));
        assert!(builds.is_empty() && files.is_empty());

        fs::write(&path, "real change")?;
        assert_eq!(inner.refresh_batch(&batch).r#gen, build.r#gen + 1);
        assert_eq!(inner.refresh_batch(&batch).r#gen, build.r#gen + 1);
        assert_eq!(vfs.source(main)?.1.text(), "real change");
        Ok(())
    }

    #[test]
    fn indexed_batch_selects_only_matching_file_or_directory_descendants() -> Result<(), VfsError> {
        let (dir, vfs) = project("Main");
        fs::create_dir(dir.path().join("chapters"))?;
        let a = vfs.file_id("chapters/a.typ")?;
        let b = vfs.file_id("chapters/b.typ")?;
        let other = vfs.file_id("other.typ")?;
        let matches = |name: &str| {
            let key = disk::key(&vfs.config().root.join(name));
            vfs.0.state.lock().watched.affected([&key])
        };
        assert_eq!(matches("chapters/a.typ"), HashSet::from([a]));
        assert_eq!(matches("chapters"), HashSet::from([a, b]));
        assert_eq!(matches("other.typ"), HashSet::from([other]));
        assert!(matches("chapters/unknown.typ").is_empty());
        vfs.release_clean(a);
        assert!(matches("chapters/a.typ").is_empty());
        assert_eq!(matches("chapters"), HashSet::from([b]));
        fs::write(dir.path().join("chapters/b.typ"), "created")?;
        vfs.refresh_paths(["chapters"]);
        assert_eq!(vfs.source(b)?.1.text(), "created");
        Ok(())
    }

    fn capture(vfs: &Vfs) -> Save {
        Save::capture(&vfs.0.state.lock(), vfs.main(), bounded(1).0).unwrap()
    }

    #[test]
    fn discard_rechecks_original_alias_versions_after_concurrent_edit() {
        let (_dir, vfs) = project("old");
        let id = vfs.main();
        let alias = FileId::unique(id.get().clone());
        vfs.source(alias).unwrap();
        vfs.apply_edit(txn(id, 0, 0..3, "unsaved")).unwrap();
        let _serial = vfs.0.io.lock();
        let discard = Discard::capture(&vfs.0.state.lock(), id, FileRev(1)).unwrap();
        let target = vfs.apply_edit(txn(alias, 1, 0..0, "new ")).unwrap();
        assert!(matches!(
            discard.apply(&vfs.0),
            Err(VfsError::Edit(EditError::RevisionGap))
        ));
        assert_eq!(vfs.build_id(), target);
        for file in [id, alias] {
            assert_eq!(vfs.source(file).unwrap().1.text(), "new unsaved");
            assert!(vfs.is_dirty(file));
        }
    }

    #[test]
    fn queued_save_fenced_after_discard_and_after_external_reload() {
        let (dir, vfs) = project("old");
        let id = vfs.main();
        vfs.apply_edit(txn(id, 0, 0..3, "obsolete")).unwrap();
        let stale = capture(&vfs);
        vfs.discard(id, FileRev(1)).unwrap();
        assert!(matches!(
            vfs.0.save(&stale),
            Err(VfsError::Edit(EditError::RevisionGap))
        ));
        let stale_clean = capture(&vfs);
        let path = dir.path().join("main.typ");
        fs::write(&path, "external").unwrap();
        vfs.rescan();
        vfs.source(id).unwrap();
        vfs.apply_edit(txn(id, 3, 0..0, "current ")).unwrap();
        for job in [&stale, &stale_clean] {
            assert!(matches!(
                vfs.0.save(job),
                Err(VfsError::Edit(EditError::RevisionGap))
            ));
        }
        assert_eq!(fs::read_to_string(path).unwrap(), "external");
        assert_eq!(vfs.source(id).unwrap().1.text(), "current external");
        assert!(vfs.is_dirty(id));
    }

    #[test]
    fn ordinary_later_edits_survive_first_save_and_serial_save_persists_them() {
        let (dir, vfs) = project("A");
        let id = vfs.main();
        vfs.apply_edit(txn(id, 0, 1..1, "B")).unwrap();
        let first = capture(&vfs);
        vfs.apply_edit(txn(id, 1, 2..2, "C")).unwrap();
        let second = capture(&vfs);
        assert_eq!(vfs.0.save(&first).unwrap(), FileRev(1));
        let path = dir.path().join("main.typ");
        assert_eq!(fs::read_to_string(&path).unwrap(), "AB");
        assert!(vfs.is_dirty(id));
        assert_eq!(vfs.source(id).unwrap().1.text(), "ABC");
        vfs.rescan();
        assert_eq!(vfs.0.save(&second).unwrap(), FileRev(2));
        assert_eq!(fs::read_to_string(&path).unwrap(), "ABC");
        assert!(!vfs.is_dirty(id));
    }
}
