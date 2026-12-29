use super::*;
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{fs, io::Write, sync::Weak, time::Duration};

/// Dropping this guard unregisters the native watcher. No worker join on UI.
pub struct WatchGuard {
    _watcher: Arc<Mutex<RecommendedWatcher>>,
}

/// Missing package directories can be outside the project watcher. Follow
/// the nearest existing parent until the package root itself can be watched.
fn watch_packages(
    inner: &Inner,
    watcher: &mut RecommendedWatcher,
    watched: &mut HashMap<PathBuf, RecursiveMode>,
) -> notify::Result<()> {
    let mut desired = HashMap::new();
    for root in inner.packages.directories() {
        if root.starts_with(&inner.config.root) {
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
    paths: HashSet<PathBuf>,
    rescan: bool,
    tree_changed: bool,
}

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

// Compare lexical keys because deleted paths and rename sources no longer
// exist. Match the Workbench's directory exclusions relative to this root.
fn visible_in_tree(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative.iter().all(|part| {
            part.to_str()
                .is_none_or(|name| name != ".." && !IGNORED_TREE_DIRS.contains(&name))
        })
    })
}

impl Batch {
    pub(super) fn matches(&self, probe: &Probe) -> bool {
        self.rescan
            || [&probe.path, &probe.real].into_iter().any(|path| {
                disk::key(path)
                    .ancestors()
                    .any(|ancestor| self.paths.contains(ancestor))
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
        self.sequence() != seq && self.pending.lock().matches(probe)
    }

    fn enqueue(&self, root: &Path, event: notify::Result<Event>) -> bool {
        let mut batch = self.pending.lock();
        match event {
            Ok(event) if event.need_rescan() || event.paths.is_empty() => {
                batch.rescan = true;
                batch.tree_changed = true;
            }
            Ok(event) if matches!(event.kind, EventKind::Access(kind) if kind != AccessKind::Close(AccessMode::Write)) =>
            {
                return false;
            }
            Ok(event) => {
                let structural = matches!(
                    event.kind,
                    EventKind::Create(_)
                        | EventKind::Remove(_)
                        | EventKind::Modify(ModifyKind::Name(_))
                        | EventKind::Any
                );
                batch.rescan |= batch.paths.len().saturating_add(event.paths.len()) > 4096;
                for path in &event.paths {
                    if batch.rescan && (!structural || batch.tree_changed) {
                        break;
                    }
                    let path = disk::key(path);
                    if structural && !batch.tree_changed && visible_in_tree(root, &path) {
                        batch.tree_changed = true;
                    }
                    if !batch.rescan {
                        batch.paths.insert(path);
                    }
                }
            }
            Err(_) => {
                batch.rescan = true;
                batch.tree_changed = true;
            }
        }
        self.sequence.fetch_add(1, Ordering::Release);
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
            let read = DiskRead::read(inner, old.id, &inner.root(old.id));
            if !read.stable {
                return Err(VfsError::Conflict);
            }
            let rev = FileRev(old.rev.0.checked_add(1).ok_or(EditError::NonIncreasing)?);
            let version =
                FileVersion::disk(old.id, rev, read.probe.path.clone(), read.data.clone());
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
        let root = disk::key(&self.0.config.root);
        let (tx, rx) = bounded(1);
        let mut watcher = notify::recommended_watcher(move |event| {
            if let Some(inner) = callback.upgrade()
                && inner.events.enqueue(&root, event)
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
                    if (batch.rescan
                        || inner.packages.directories().any(|root| {
                            disk::key(root).ancestors().any(|p| batch.paths.contains(p))
                        }))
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
    pub fn refresh_paths<P: AsRef<Path>>(&self, paths: impl IntoIterator<Item = P>) -> BuildId {
        let batch = Batch {
            paths: paths
                .into_iter()
                .map(|p| disk::key(&self.0.config.root.join(p)))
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
            rescan: true,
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

impl Inner {
    fn refresh_batch(&self, batch: &Batch) -> BuildId {
        let state = self.state.lock();
        let package_roots: Vec<_> = self.packages.directories().map(disk::key).collect();
        let ids: Vec<_> = state
            .records
            .iter()
            .filter_map(|(&id, record)| {
                // An installation can also change precedence from cache to
                // data. Test both package roots without rereading other specs.
                (batch.matches(&record.probe)
                    || package(id).is_some_and(|spec| {
                        package_roots.iter().any(|base| {
                            let root = base
                                .join(spec.namespace.as_str())
                                .join(spec.name.as_str())
                                .join(spec.version.to_string());
                            let root = disk::key(&root);
                            root.ancestors().any(|p| batch.paths.contains(p))
                                || (record.probe.missing_package()
                                    && batch.paths.iter().any(|p| p.starts_with(&root)))
                        })
                    }))
                .then_some(id)
            })
            .collect();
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
                && !self.events.pending.lock().matches(&probe)
            {
                if probe.missing_package()
                    && let Some(spec) = package(id)
                {
                    self.packages.request(spec);
                }
                continue;
            }
            drop(state);
            let read = DiskRead::read(self, id, &root);
            updates.push((id, root, read));
        }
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
            let same = record.digest == read.digest
                && record.probe.real == read.probe.real
                && record.stable;
            if record.dirty {
                if record.conflict == same {
                    record.conflict = !same;
                    state.signals.notify();
                }
                continue;
            }
            if same {
                record.probe = read.probe;
                continue;
            }
            let next = FileVersion::disk(
                id,
                FileRev(old.rev.0.saturating_add(1)),
                read.probe.path.clone(),
                read.data.clone(),
            );
            state.snapshot.files.insert_mut(id, Arc::new(next));
            if let Some(spec) = package(id) {
                state.snapshot.roots.insert_mut(spec.clone(), root);
            }
            rebuild |= state.dependencies.contains(&id);
            changed = true;
            state.record(id, read);
        }
        if changed {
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
        let bytes = version.bytes()?;
        let root = self.root(id);
        let before = DiskRead::read(self, id, &root);
        let path = before.probe.real.clone();
        let mut state = self.state.lock();
        let record = state.records.get_mut(&id).ok_or(VfsError::NotOpen)?;
        if !before.stable || before.digest != record.digest || path != record.probe.real {
            record.conflict = true;
            state.signals.notify();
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
                r.conflict = false;
                r.dirty = !clean;
            }
        }
        if clean {
            state.snapshot.overlays.remove_mut(&key);
            state.snapshot.discoveries = Arc::default();
        }
        state.signals.notify();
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
        let root = Path::new("target/project");
        let create = EventKind::Create(CreateKind::Any);
        let remove = EventKind::Remove(RemoveKind::Any);
        let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
        let write = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        let batch = |event| {
            assert!(events.enqueue(root, Ok(event)));
            std::mem::take(&mut *events.pending.lock())
        };
        for name in IGNORED_TREE_DIRS {
            let path = root.join("nested").join(name).join("file.typ");
            let ignored = batch(Event::new(create).add_path(path.clone()));
            assert!(!ignored.tree_changed);
            // Tree exclusions must never hide an explicit compiler input.
            assert!(ignored.paths.contains(&disk::key(&path)));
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
