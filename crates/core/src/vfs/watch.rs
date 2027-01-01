use super::*;
use crossbeam_channel::{after, never, select_biased};
use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Dropping this guard unregisters the native watcher. No worker join on UI.
pub struct WatchGuard {
    _registration: Arc<WatchRegistration>,
}

struct WatchRegistration {
    _stop: Sender<()>,
    watcher: Mutex<RecommendedWatcher>,
    wake: Sender<()>,
    retries: Arc<Mutex<HashMap<FileId, Retry>>>,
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

    fn outside_ancestor(&self, path: &Path) -> bool {
        let roots = || std::iter::once(&self.project_key).chain(&self.packages);
        !roots().any(|root| path.starts_with(root)) && roots().any(|root| root.starts_with(path))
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
    paths: HashMap<PathBuf, PathEvent>,
    rescan: Option<u64>,
    tree_changed: bool,
}

struct PathEvent {
    sequence: u64,
    structural_sequence: Option<u64>,
    retry_missing: bool,
}

#[derive(Clone, Copy)]
struct Retry {
    due: Instant,
    remaining: u8,
    retry_missing: bool,
}

const MAX_PENDING_PATHS: usize = 4096;
// Retain the full pending path count when paths average at most 256 encoded bytes.
const MAX_CREATION_PATH_BYTES: usize = MAX_PENDING_PATHS * 256;
const RETRY_DELAY: Duration = Duration::from_millis(100);
const WATCH_RETRIES: u8 = 3;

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
            || self.matches_path(probe, |path| {
                self.paths
                    .get(path)
                    .is_some_and(|event| event.sequence > sequence)
                    || path.ancestors().skip(1).any(|ancestor| {
                        self.paths.get(ancestor).is_some_and(|event| {
                            event
                                .structural_sequence
                                .is_some_and(|last| last > sequence)
                        })
                    })
            })
    }

    fn matches_exact(&self, probe: &Probe, predicate: impl Fn(&PathEvent) -> bool) -> bool {
        self.matches_path(probe, |path| self.paths.get(path).is_some_and(&predicate))
    }

    fn matches_path(&self, probe: &Probe, predicate: impl Fn(&Path) -> bool) -> bool {
        !self.paths.is_empty()
            && (predicate(&disk::key(&probe.path))
                || (probe.real != probe.path && predicate(&disk::key(&probe.real))))
    }
}

#[derive(Default)]
pub(super) struct Events {
    sequence: AtomicU64,
    pub(super) pending: Mutex<Batch>,
    creations: Mutex<Creations>,
    registration: Mutex<std::sync::Weak<WatchRegistration>>,
    tree: Mutex<Subscribers>,
}

#[derive(Default)]
struct Creations {
    cursor: u64,
    path_bytes: usize,
    paths: VecDeque<(u64, Arc<Path>)>,
}

impl Creations {
    fn push(&mut self, path: Arc<Path>) {
        let len = path.as_os_str().len();
        if len > MAX_CREATION_PATH_BYTES {
            return;
        }
        while self.paths.len() == MAX_PENDING_PATHS
            || self.path_bytes + len > MAX_CREATION_PATH_BYTES
        {
            if let Some((_, oldest)) = self.paths.pop_front() {
                self.path_bytes -= oldest.as_os_str().len();
            }
        }
        self.cursor += 1;
        self.path_bytes += len;
        self.paths.push_back((self.cursor, path));
    }
}

impl Events {
    pub fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    pub fn changed_since(&self, seq: u64, probe: &Probe) -> bool {
        self.sequence() != seq && self.pending.lock().matches_since(probe, seq)
    }

    fn enqueue(&self, roots: &WatchRoots, event: notify::Result<Event>) -> bool {
        let (paths, tree_changed, rescan, structural, retry_missing) = match event {
            Err(_) => (Vec::new(), true, true, false, false),
            Ok(event) if event.need_rescan() || event.paths.is_empty() => {
                (Vec::new(), true, true, false, false)
            }
            Ok(event) if matches!(event.kind, EventKind::Access(kind) if kind != AccessKind::Close(AccessMode::Write)) =>
            {
                return false;
            }
            Ok(mut event) => {
                if matches!(
                    event.kind,
                    EventKind::Create(CreateKind::File | CreateKind::Any)
                ) {
                    let start = event.paths.len().saturating_sub(MAX_PENDING_PATHS);
                    for path in &event.paths[start..] {
                        let key = disk::key(path);
                        if path.is_absolute()
                            && key != roots.project_key
                            && visible_in_tree(&roots.project_key, &key)
                        {
                            let path = Arc::<Path>::from(path.as_path());
                            self.creations.lock().push(path);
                        }
                    }
                }
                let structural = matches!(
                    event.kind,
                    EventKind::Create(_)
                        | EventKind::Remove(_)
                        | EventKind::Modify(ModifyKind::Name(_))
                        | EventKind::Any
                );
                let overflow = event.paths.len() > MAX_PENDING_PATHS;
                let mut tree_changed = false;
                if overflow {
                    tree_changed = structural
                        && event.paths.iter().any(|path| {
                            visible_in_tree(&roots.project_key, &event_key(roots, path))
                        });
                } else {
                    event.paths.retain_mut(|path| {
                        let key = event_key(roots, path);
                        // Non-recursive package watches on a missing root's parent
                        // also hear ordinary metadata updates to sibling trees.
                        if !structural
                            && matches!(event.kind, EventKind::Modify(_))
                            && roots.outside_ancestor(&key)
                        {
                            return false;
                        }
                        tree_changed |= structural && visible_in_tree(&roots.project_key, &key);
                        *path = key;
                        true
                    });
                    if event.paths.is_empty() {
                        return false;
                    }
                }
                let retry_missing = matches!(
                    event.kind,
                    EventKind::Modify(_) | EventKind::Access(AccessKind::Close(AccessMode::Write))
                );
                (
                    event.paths,
                    tree_changed,
                    overflow,
                    structural,
                    retry_missing,
                )
            }
        };
        let mut batch = self.pending.lock();
        let seq = self.sequence() + 1;
        if rescan || batch.paths.len().saturating_add(paths.len()) > MAX_PENDING_PATHS {
            batch.rescan = Some(seq);
            batch.paths.clear();
        } else {
            for path in paths {
                let event = batch.paths.entry(path).or_insert(PathEvent {
                    sequence: seq,
                    structural_sequence: None,
                    retry_missing: false,
                });
                event.sequence = seq;
                if structural {
                    event.structural_sequence = Some(seq);
                }
                event.retry_missing |= retry_missing;
            }
        }
        batch.tree_changed |= tree_changed;
        self.sequence.store(seq, Ordering::Release);
        true
    }
}

impl Vfs {
    /// Capture a cursor into the native project creation journal.
    pub fn creation_cursor(&self) -> u64 {
        self.0.events.creations.lock().cursor
    }

    /// Read the retained creation candidates strictly after the cursor, together
    /// with the new cursor. Older entries can fall out of the bounded journal.
    /// Backends may report directories as untyped creates. Validate the path
    /// and file type before use. Readers never consume watcher notifications.
    pub fn created_paths_since(&self, cursor: u64) -> (u64, Vec<PathBuf>) {
        let (latest, retained) = {
            let journal = self.0.events.creations.lock();
            let start = journal.paths.partition_point(|(seq, _)| *seq <= cursor);
            let retained = journal
                .paths
                .range(start..)
                .map(|(_, path)| path.clone())
                .collect::<Vec<_>>();
            (journal.cursor, retained)
        };
        let mut seen = HashSet::new();
        let mut paths: Vec<_> = retained
            .into_iter()
            .rev()
            .filter(|path| seen.insert(disk::key(path)))
            .map(|path| path.to_path_buf())
            .collect();
        paths.reverse();
        (latest, paths)
    }

    /// Subscribe before the initial directory scan and retain a [WatchGuard].
    /// Each receiver holds at most one wake for project creates, renames,
    /// deletes or lost native events, independent of compiler dependencies.
    /// Drain the wake before rescanning so changes during a scan queue another.
    pub fn subscribe_tree(&self) -> Receiver<()> {
        self.0.events.tree.lock().subscribe()
    }

    /// Worker-only setup. Handles rename pairs, missing parents and overflow.
    pub fn watch(&self) -> Result<WatchGuard, VfsError> {
        let mut registration = self.0.events.registration.lock();
        if let Some(active) = registration.upgrade() {
            return Ok(WatchGuard {
                _registration: active,
            });
        }
        let owner = Arc::downgrade(&self.0);
        let callback = owner.clone();
        let roots = Arc::new(WatchRoots::new(
            &self.0.config.root,
            self.0.packages.directories(),
        ));
        let event_roots = roots.clone();
        let (tx, rx) = bounded(1);
        let (stop, stopped) = bounded::<()>(0);
        let wake = tx.clone();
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
        let retries = Arc::new(Mutex::new(HashMap::new()));
        let active = Arc::new(WatchRegistration {
            _stop: stop,
            watcher: Mutex::new(watcher),
            wake,
            retries: retries.clone(),
        });
        let weak = Arc::downgrade(&active);
        std::thread::Builder::new()
            .name("typeditor-watch".into())
            .spawn(move || {
                let mut deadline: Option<Instant> = None;
                loop {
                    let timer = deadline
                        .map(|due| after(due.saturating_duration_since(Instant::now())))
                        .unwrap_or_else(never);
                    select_biased! {
                        recv(stopped) -> _ => break,
                        recv(timer) -> _ => {},
                        recv(rx) -> wake => {
                            if wake.is_err()
                                || stopped.recv_timeout(Duration::from_millis(30))
                                    != Err(crossbeam_channel::RecvTimeoutError::Timeout)
                            {
                                break;
                            }
                        }
                    }
                    let Some(inner) = owner.upgrade() else { break };
                    let _serial = inner.io.lock();
                    if stopped.try_recv() == Err(crossbeam_channel::TryRecvError::Disconnected) {
                        break;
                    }
                    let batch = std::mem::take(&mut *inner.events.pending.lock());
                    if batch.tree_changed {
                        inner.events.tree.lock().notify();
                    }
                    if (batch.rescan.is_some()
                        || roots
                            .packages
                            .iter()
                            .any(|root| root.ancestors().any(|p| batch.paths.contains_key(p))))
                        && let Some(active) = weak.upgrade()
                        && let Err(error) =
                            watch_packages(&inner, &mut active.watcher.lock(), &mut watched)
                    {
                        tracing::warn!(%error, "could not refresh package watches");
                    }
                    deadline = inner.refresh_watch(&batch, &retries, Instant::now());
                }
            })?;
        *registration = Arc::downgrade(&active);
        drop(registration);
        // Close the gap between opening the project and subscribing.
        self.rescan();
        Ok(WatchGuard {
            _registration: active,
        })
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
                .map(|p| {
                    (
                        event_key(&roots, &root.join(p)),
                        PathEvent {
                            sequence: 1,
                            structural_sequence: None,
                            retry_missing: false,
                        },
                    )
                })
                .collect(),
            ..Batch::default()
        };
        let _serial = self.0.io.lock();
        self.0.refresh_batch(&batch)
    }

    /// Recheck all known files, including failed reads and dirty buffers.
    pub fn rescan(&self) -> BuildId {
        let _serial = self.0.io.lock();
        let ids: Vec<_> = self.0.state.lock().records.keys().copied().collect();
        self.0
            .refresh_disk(ids, Refresh::Force, UpdateSource::Explicit)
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateSource {
    Internal,
    Explicit,
    Watch,
}

impl Inner {
    fn affected(&self, batch: &Batch) -> HashSet<FileId> {
        let state = self.state.lock();
        if batch.rescan.is_some() {
            state.records.keys().copied().collect()
        } else {
            state.watched.affected(batch.paths.keys())
        }
    }

    #[cfg(test)]
    fn refresh_batch(&self, batch: &Batch) -> BuildId {
        self.refresh_disk(self.affected(batch), Refresh::Force, UpdateSource::Explicit)
    }

    fn refresh_watch(
        &self,
        batch: &Batch,
        retries: &Mutex<HashMap<FileId, Retry>>,
        now: Instant,
    ) -> Option<Instant> {
        self.refresh_watch_with(batch, retries, now, |id, root, retry_missing| {
            self.read_update(id, root, Some(retry_missing))
        })
    }

    fn refresh_watch_with(
        &self,
        batch: &Batch,
        retries: &Mutex<HashMap<FileId, Retry>>,
        now: Instant,
        mut read: impl FnMut(FileId, &FileResult<PathBuf>, bool) -> DiskRead,
    ) -> Option<Instant> {
        let fresh = self.affected(batch);
        let mut scheduled = HashMap::new();
        {
            let state = self.state.lock();
            let mut retries = retries.lock();
            retries.retain(|id, _| state.records.contains_key(id));
            for (&id, &retry) in retries.iter() {
                if retry.due <= now {
                    scheduled.insert(id, retry);
                }
            }
            for id in fresh {
                let Some(record) = state.records.get(&id) else {
                    continue;
                };
                let retry = retries.get(&id);
                if retry.is_some() && !batch.matches_since(&record.probe, 0) {
                    continue;
                }
                // Directory events can select many tracked descendants. Only
                // an exact file event can put a missing read into backoff.
                let retry_missing = record.digest.is_ok()
                    && batch.matches_exact(&record.probe, |event| {
                        event.retry_missing || retry.is_some_and(|retry| retry.retry_missing)
                    });
                scheduled.insert(
                    id,
                    Retry {
                        due: now,
                        remaining: WATCH_RETRIES,
                        retry_missing,
                    },
                );
            }
        }
        let updates = scheduled
            .iter()
            .map(|(&id, retry)| {
                let root = self.root(id);
                let read = read(id, &root, retry.retry_missing && retry.remaining > 0);
                (id, root, read)
            })
            .collect();
        let (_, unsettled) = self.apply_updates(updates, UpdateSource::Watch, None);
        let mut retries = retries.lock();
        for (id, retry) in scheduled {
            if unsettled.contains_key(&id) && retry.remaining > 0 {
                retries.insert(
                    id,
                    Retry {
                        due: Instant::now() + RETRY_DELAY,
                        remaining: retry.remaining - 1,
                        retry_missing: retry.retry_missing,
                    },
                );
            } else {
                retries.remove(&id);
            }
        }
        retries.values().map(|retry| retry.due).min()
    }

    fn read_update(&self, id: FileId, root: &FileResult<PathBuf>, watch: Option<bool>) -> DiskRead {
        let known_text = self
            .state
            .lock()
            .snapshot
            .files
            .get(&id)
            .is_some_and(|version| version.was_text());
        let mut read = match watch {
            Some(retry_missing) => DiskRead::read_watch(self, id, root, retry_missing),
            None => DiskRead::read(self, id, root),
        };
        if id.vpath().extension() != Some("typ") && !(known_text && read.is_text_payload()) {
            read.detach_asset(id, &self.assets);
        }
        read
    }

    // The caller holds io, not state. Inspect metadata before opening a file
    // for read-set validation. Native events and explicit rescans force a
    // content digest check even on filesystems with coarse timestamp ticks.
    pub(super) fn refresh(&self, ids: impl IntoIterator<Item = FileId>, mode: Refresh) -> BuildId {
        self.refresh_disk(ids, mode, UpdateSource::Internal)
    }

    fn refresh_disk(
        &self,
        ids: impl IntoIterator<Item = FileId>,
        mode: Refresh,
        source: UpdateSource,
    ) -> BuildId {
        let recovery = self
            .events
            .registration
            .lock()
            .upgrade()
            .map(|active| (active.retries.clone(), active.wake.clone()));
        let mut updates = Vec::new();
        for id in ids {
            let root = self.root(id);
            if mode == Refresh::Validate {
                let probe = Probe::new(id, &root);
                let state = self.state.lock();
                let Some(record) = state.records.get(&id) else {
                    continue;
                };
                if record.stable
                    && probe == record.probe
                    && !self.events.pending.lock().matches_since(&probe, 0)
                {
                    drop(state);
                    if probe.missing_package()
                        && let Some(spec) = package(id)
                    {
                        self.packages.request(spec);
                    }
                    continue;
                }
            }
            let watch = (source == UpdateSource::Explicit && recovery.is_some()).then_some(false);
            let read = self.read_update(id, &root, watch);
            updates.push((id, root, read));
        }
        let retries = recovery.as_ref().map(|(retries, _)| retries.as_ref());
        let (build, unsettled) = self.apply_updates(updates, source, retries);
        if source == UpdateSource::Explicit
            && !unsettled.is_empty()
            && let Some((retries, wake)) = recovery
        {
            let due = Instant::now() + RETRY_DELAY;
            {
                let mut retries = retries.lock();
                for (id, retry_missing) in unsettled {
                    retries
                        .entry(id)
                        .and_modify(|retry| retry.retry_missing |= retry_missing)
                        .or_insert(Retry {
                            due,
                            remaining: WATCH_RETRIES - 1,
                            retry_missing,
                        });
                }
            }
            match wake.try_send(()) {
                Ok(()) | Err(crossbeam_channel::TrySendError::Full(())) => {}
                Err(crossbeam_channel::TrySendError::Disconnected(())) => {
                    tracing::debug!("watch worker disconnected before scheduling rescan retry");
                }
            }
        }
        build
    }

    fn apply_updates(
        &self,
        updates: Vec<(FileId, FileResult<PathBuf>, DiskRead)>,
        source: UpdateSource,
        retries: Option<&Mutex<HashMap<FileId, Retry>>>,
    ) -> (BuildId, HashMap<FileId, bool>) {
        let mut state = self.state.lock();
        let mut unsettled = HashMap::new();
        if updates.is_empty() {
            return (state.build, unsettled);
        }
        let pending = self.events.pending.lock();
        let latest = self.events.sequence();
        let mut retries = retries.map(Mutex::lock);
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
            let overlapped = latest > read.sequence
                && (pending.matches_since(&read.probe, read.sequence)
                    || pending.matches_since(&record.probe, read.sequence));
            let retry = retries.as_ref().and_then(|retries| retries.get(&id));
            let missing_in_replacement = source != UpdateSource::Watch
                && record.digest.is_ok()
                && matches!(read.digest, Err(FileError::NotFound(_)))
                && (retry.is_some_and(|retry| retry.retry_missing)
                    || pending.matches_exact(&read.probe, |event| event.retry_missing)
                    || pending.matches_exact(&record.probe, |event| event.retry_missing));
            let transient_in_watch = source == UpdateSource::Internal
                && read.exhausted
                && (retry.is_some()
                    || pending.matches_since(&read.probe, 0)
                    || pending.matches_since(&record.probe, 0));
            record.stable =
                read.stable && !overlapped && !missing_in_replacement && !transient_in_watch;
            if !record.stable {
                if source != UpdateSource::Internal {
                    unsettled.insert(id, missing_in_replacement);
                }
                continue;
            }
            if let Some(retries) = &mut retries {
                retries.remove(&id);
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
            let next = old.refreshed(FileRev(old.rev.0.saturating_add(1)), &read);
            state.snapshot.files.insert_mut(id, Arc::new(next));
            if let Some(spec) = package(id) {
                state.snapshot.roots.insert_mut(spec.clone(), root);
            }
            rebuild |= state.dependencies.contains(&id);
            changed = true;
            state.record(id, read);
        }
        let build = if changed {
            state.file_signals.notify();
            state.commit(rebuild)
        } else {
            state.build
        };
        (build, unsettled)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{project, txn};
    use super::*;
    use notify::event::{DataChange, RemoveKind, RenameMode};
    use std::fs;
    use std::io::Write;

    fn modified(inner: &Inner, path: &Path) -> Batch {
        let roots = WatchRoots::new(&inner.config.root, inner.packages.directories());
        let kind = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        assert!(
            inner
                .events
                .enqueue(&roots, Ok(Event::new(kind).add_path(path.to_owned())))
        );
        std::mem::take(&mut *inner.events.pending.lock())
    }

    #[test]
    fn directory_rename_confirms_missing_descendants_without_file_backoff() -> Result<(), VfsError>
    {
        let (dir, vfs) = project("main");
        let inner = &vfs.0;
        let folder = dir.path().join("chapters");
        let moved = dir.path().join("moved");
        let chapter = folder.join("intro.typ");
        fs::create_dir(&folder)?;
        fs::write(&chapter, "intro")?;
        let id = vfs.file_id(&chapter)?;
        let retries = Mutex::new(HashMap::new());

        fs::remove_file(&chapter)?;
        let exact = modified(inner, &chapter);
        let now = Instant::now();
        let due = inner
            .refresh_watch_with(&exact, &retries, now, |file, root, retry_missing| {
                assert_eq!(file, id);
                assert!(retry_missing);
                inner.read_update(file, root, Some(retry_missing))
            })
            .ok_or(VfsError::NotOpen)?;
        let parent_modify = modified(inner, &folder);
        assert!(!parent_modify.matches_since(&inner.state.lock().records[&id].probe, 0));
        assert_eq!(
            inner.refresh_watch_with(&parent_modify, &retries, now, |_, _, _| {
                panic!("metadata on a directory must not restart a file retry")
            }),
            Some(due)
        );
        assert_eq!(vfs.source(id)?.1.text(), "intro");

        fs::rename(&folder, &moved)?;
        let roots = WatchRoots::new(&inner.config.root, inner.packages.directories());
        let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(folder)
            .add_path(moved);
        assert!(inner.events.enqueue(&roots, Ok(rename)));
        let batch = std::mem::take(&mut *inner.events.pending.lock());
        assert!(batch.matches_since(&inner.state.lock().records[&id].probe, 0));
        assert!(
            inner
                .refresh_watch_with(&batch, &retries, now, |file, root, retry_missing| {
                    assert_eq!(file, id);
                    assert!(!retry_missing);
                    inner.read_update(file, root, Some(retry_missing))
                })
                .is_none()
        );
        assert!(matches!(vfs.source(id), Err(FileError::NotFound(_))));
        Ok(())
    }

    #[test]
    fn native_watcher_publishes_the_final_atomic_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, vfs) = project("initial");
        let guard = vfs.watch()?;
        let surviving_guard = vfs.watch()?;
        drop(guard);
        let id = vfs.main();
        let original = vfs.revision(id).ok_or(VfsError::NotOpen)?;
        let signals = vfs.subscribe_file_state();
        let path = dir.path().join("main.typ");
        for text in ["first write", "second write", "final write"] {
            let mut replacement = tempfile::NamedTempFile::new_in(dir.path())?;
            replacement.write_all(text.as_bytes())?;
            replacement.persist(&path)?;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            signals.recv_deadline(deadline)?;
            let (rev, source) = vfs.source(id)?;
            if source.text() == "final write" {
                assert!(rev.0 > original.0);
                assert!(!vfs.has_conflict(id));
                break;
            }
        }
        drop(surviving_guard);
        Ok(())
    }

    #[test]
    fn retries_run_without_a_new_event_and_stop_at_the_cap() -> Result<(), VfsError> {
        let (dir, vfs) = project("original");
        let inner = &vfs.0;
        let id = vfs.main();
        let path = dir.path().join("main.typ");
        let retries = Mutex::new(HashMap::new());
        let batch = modified(inner, &path);
        let signals = vfs.subscribe_file_state();
        let empty = Batch::default();
        let mut write_count = 0;
        let mut next = Some(Instant::now());
        for attempt in 0..=WATCH_RETRIES {
            let due = next.ok_or(VfsError::NotOpen)?;
            next = inner.refresh_watch_with(
                if attempt == 0 { &batch } else { &empty },
                &retries,
                due,
                |id, root, retry_missing| {
                    DiskRead::read_with(inner, id, root, Some(retry_missing), |probe| {
                        let bytes = probe.load();
                        write_count += 1;
                        fs::write(&path, "x".repeat(write_count))
                            .expect("test file can be rewritten");
                        bytes
                    })
                },
            );
            assert_eq!(vfs.source(id)?.1.text(), "original");
            assert!(signals.is_empty());
        }
        assert_eq!(write_count, 3 * (usize::from(WATCH_RETRIES) + 1));
        assert!(next.is_none() && retries.lock().is_empty());

        // A new native input resets the cap. A final unstable read still
        // recovers from its own deadline after the system goes quiet.
        let mut changed_during_read = 0;
        let deadline = inner
            .refresh_watch_with(
                &modified(inner, &path),
                &retries,
                Instant::now(),
                |id, root, retry_missing| {
                    DiskRead::read_with(inner, id, root, Some(retry_missing), |probe| {
                        let bytes = probe.load();
                        changed_during_read += 1;
                        fs::write(&path, "settled ".repeat(changed_during_read))
                            .expect("test file can be rewritten");
                        bytes
                    })
                },
            )
            .ok_or(VfsError::NotOpen)?;
        assert!(signals.is_empty());
        let unrelated = modified(inner, &path.with_file_name("untracked.typ"));
        assert!(
            inner
                .refresh_watch(&unrelated, &retries, deadline)
                .is_none()
        );
        assert!(signals.try_recv().is_ok());
        assert_eq!(vfs.source(id)?.1.text(), "settled settled settled ");
        Ok(())
    }

    #[test]
    fn replacement_gap_preserves_dirty_baseline_then_confirms_real_deletion()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, vfs) = project("baseline");
        let inner = &vfs.0;
        let id = vfs.main();
        let path = dir.path().join("main.typ");
        let signals = vfs.subscribe_file_state();
        let retries = Mutex::new(HashMap::new());
        let empty = Batch::default();
        vfs.apply_edit(txn(id, 0, 0..0, "editor "))?;
        while signals.try_recv().is_ok() {}
        fs::remove_file(&path)?;
        let mut next = inner.refresh_watch(&modified(inner, &path), &retries, Instant::now());
        assert!(next.is_some());
        assert!(signals.is_empty() && !vfs.has_conflict(id));
        // Read-set validation can run after the batch has been drained.
        for source in [UpdateSource::Internal, UpdateSource::Explicit] {
            let root = inner.root(id);
            let missing = DiskRead::read(inner, id, &root);
            let (_, unsettled) =
                inner.apply_updates(vec![(id, root, missing)], source, Some(&retries));
            if source == UpdateSource::Explicit {
                assert_eq!(unsettled.get(&id), Some(&true));
            }
            assert!(signals.is_empty() && !vfs.has_conflict(id));
        }

        fs::write(&path, "baseline")?;
        assert!(
            inner
                .refresh_watch(&empty, &retries, next.ok_or(VfsError::NotOpen)?)
                .is_none()
        );
        assert!(signals.is_empty() && !vfs.has_conflict(id));
        assert_eq!(vfs.source(id)?.1.text(), "editor baseline");

        fs::remove_file(&path)?;
        next = inner.refresh_watch(&modified(inner, &path), &retries, Instant::now());
        for retry in 0..WATCH_RETRIES {
            assert!(signals.is_empty() && !vfs.has_conflict(id));
            next = inner.refresh_watch(&empty, &retries, next.ok_or(VfsError::NotOpen)?);
            assert_eq!(next.is_none(), retry + 1 == WATCH_RETRIES);
        }
        assert!(vfs.has_conflict(id));
        assert!(signals.try_recv().is_ok());
        fs::write(&path, "baseline")?;
        vfs.rescan();
        assert!(!vfs.has_conflict(id));
        assert!(signals.try_recv().is_ok());
        fs::remove_file(&path)?;
        vfs.rescan();
        assert!(vfs.has_conflict(id));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_sharing_violation_recovers_on_the_watch_deadline()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        let (dir, vfs) = project("original");
        let id = vfs.main();
        let path = dir.path().join("main.typ");
        let signals = vfs.subscribe_file_state();
        fs::write(&path, "replacement")?;
        let exclusive = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)?;
        // Initial rescan encounters a real sharing violation. The write
        // predates native registration, so only the retry can see its bytes.
        let _guard = vfs.watch()?;
        assert_eq!(vfs.source(id)?.1.text(), "original");
        assert!(signals.is_empty());
        drop(exclusive);
        signals.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(vfs.source(id)?.1.text(), "replacement");
        Ok(())
    }

    #[test]
    fn native_tree_wakes_for_untracked_changes_even_with_a_full_subscriber()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir, vfs) = project("main");
        let slow = vfs.subscribe_tree();
        let tree = vfs.subscribe_tree();
        let builds = vfs.subscribe();
        let initial = vfs.build_id();
        let _guard = vfs.watch()?;
        let cursor = vfs.creation_cursor();
        let old = dir.path().join("untracked.txt");
        let new = dir.path().join("renamed.txt");
        let timeout = Duration::from_secs(5);
        fs::write(&old, "")?;
        tree.recv_timeout(timeout)?;
        let (after_create, paths) = vfs.created_paths_since(cursor);
        assert!(after_create > cursor);
        assert_eq!(paths, [vfs.config().root.join("untracked.txt")]);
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
    fn creation_cursors_read_candidates_without_draining_the_watch_batch() {
        let (_dir, vfs) = project("main");
        let root = &vfs.config().root;
        let roots = WatchRoots::new(root, std::iter::empty());
        let events = &vfs.0.events;
        let publish = |kind, path| {
            assert!(events.enqueue(&roots, Ok(Event::new(kind).add_path(path))));
        };
        let first = root.join("Empty");
        let second = root.join("src").join("Added.typ");
        let cursor = vfs.creation_cursor();
        publish(EventKind::Create(CreateKind::Any), first.clone());
        let middle = vfs.creation_cursor();
        publish(EventKind::Create(CreateKind::File), second.clone());
        let latest = vfs.creation_cursor();
        for (kind, path) in [
            (EventKind::Create(CreateKind::Folder), root.join("folder")),
            (
                EventKind::Create(CreateKind::File),
                root.join(".git").join("config"),
            ),
            (
                EventKind::Create(CreateKind::File),
                root.with_extension("outside").join("next.typ"),
            ),
            (
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
                root.join("main.typ"),
            ),
            (
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                second.clone(),
            ),
            (EventKind::Remove(RemoveKind::File), first.clone()),
        ] {
            publish(kind, path);
        }
        assert!(cursor < middle && middle < latest);
        assert_eq!(
            vfs.created_paths_since(middle),
            (latest, vec![second.clone()])
        );
        assert_eq!(vfs.created_paths_since(latest), (latest, vec![]));
        assert_eq!(vfs.created_paths_since(u64::MAX), (latest, vec![]));
        assert_eq!(
            vfs.created_paths_since(cursor),
            (latest, vec![first.clone(), second.clone()])
        );
        let batch = std::mem::take(&mut *events.pending.lock());
        assert!(batch.tree_changed);
        assert!(batch.paths.contains_key(&disk::key(&second)));
        assert_eq!(
            vfs.created_paths_since(cursor),
            (latest, vec![first, second])
        );
    }

    #[test]
    fn creation_journal_keeps_the_latest_entries_within_both_budgets() {
        let mut journal = Creations::default();
        for index in 0..=MAX_PENDING_PATHS {
            journal.push(Arc::from(PathBuf::from(index.to_string()).as_path()));
        }
        assert_eq!(journal.cursor as usize, MAX_PENDING_PATHS + 1);
        assert_eq!(journal.paths.len(), MAX_PENDING_PATHS);
        assert_eq!(journal.paths.front().map(|(seq, _)| *seq), Some(2));
        let half_budget = "x".repeat(MAX_CREATION_PATH_BYTES / 2);
        let long = Arc::<Path>::from(Path::new(&half_budget));
        journal.push(long.clone());
        journal.push(long.clone());
        assert_eq!(journal.paths.len(), 2);
        assert_eq!(journal.path_bytes, MAX_CREATION_PATH_BYTES);
        let cursor = journal.cursor;
        journal.push(Arc::from(Path::new(
            &"x".repeat(MAX_CREATION_PATH_BYTES + 1),
        )));
        assert_eq!(journal.cursor, cursor);
        journal.push(Arc::from(Path::new("z")));
        assert_eq!(journal.paths.front().map(|(seq, _)| *seq), Some(cursor));
        assert_eq!(journal.path_bytes, half_budget.len() + 1);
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

    #[test]
    fn shared_parent_metadata_churn_cannot_dirty_watched_inputs() {
        let events = Events::default();
        let project = Path::new("target/shared/busy/project");
        let package = Path::new("target/shared/missing/cache");
        let roots = WatchRoots::new(project, std::iter::once(package));
        let ancestor = PathBuf::from("target/shared/busy");
        let package_parent = PathBuf::from("target/shared/missing");
        let plain = EventKind::Modify(ModifyKind::Any);
        let before = events.sequence();
        for path in [&ancestor, &package_parent] {
            assert!(!events.enqueue(&roots, Ok(Event::new(plain).add_path(path.clone()))));
        }
        assert_eq!(events.sequence(), before);
        let root = project.to_owned();
        let child = project.join("notes.typ");
        for path in [&root, &child] {
            assert!(events.enqueue(&roots, Ok(Event::new(plain).add_path(path.clone()))));
        }
        for kind in [
            EventKind::Create(CreateKind::Folder),
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            EventKind::Remove(RemoveKind::Folder),
        ] {
            assert!(events.enqueue(
                &roots,
                Ok(Event::new(kind).add_path(package_parent.clone()))
            ));
        }
        let pending = events.pending.lock();
        assert!(!pending.paths.contains_key(&disk::key(&ancestor)));
        for path in [root, child, package_parent] {
            assert!(pending.paths.contains_key(&disk::key(&path)));
        }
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
        let read = DiskRead::read_with(inner, main, &inner.root(main), None, |probe| {
            let bytes = probe.load();
            assert!(event(&notes));
            bytes
        });
        let verified = read.stable;
        inner.apply_updates(
            vec![(main, inner.root(main), read)],
            UpdateSource::Watch,
            None,
        );
        let batch = std::mem::take(&mut *inner.events.pending.lock());
        assert_eq!(inner.refresh_batch(&batch), build);
        assert!(verified);
        assert_eq!(vfs.source(other)?.1.text(), "changed");
        assert!(files.try_recv().is_ok());

        // A genuinely overlapping main event is inconclusive, not a
        // transition to an error followed by a second transition to "Main".
        let path = dir.path().join("main.typ");
        let torn = DiskRead::read_with(inner, main, &inner.root(main), None, |probe| {
            let bytes = probe.load();
            assert!(event(&path));
            bytes
        });
        assert!(!torn.stable);
        inner.apply_updates(
            vec![(main, inner.root(main), torn)],
            UpdateSource::Watch,
            None,
        );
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
}
