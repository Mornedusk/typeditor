//! Versioned project inputs for the app and the headless benchmark.
//!
//! * On an I/O worker construct `Arc::new(Vfs::new(config)?)` per pinned
//!   entry/configuration. Keep the guard from [Vfs::watch] while live.
//!   Pass the same Arc as a [WorldProvider] to the compiler.
//! * Open with [Vfs::file_id] then [Vfs::source] on a worker. File revisions
//!   start at zero. The latter returns a revision and source together.
//! * On commit call [Vfs::apply_edit] with the editor's cheap post-edit Rope
//!   clone. This updates the persistent root immediately without parsing or
//!   disk access. Send a compiler request only if the build ID changed.
//! * Subscribe before sampling [Vfs::build_id]. On each capacity-one hint,
//!   reread the ID. Use [Vfs::subscribe_file_state] for editor reloads
//!   and conflicts. The watcher, package worker, and
//!   validation may also advance it. Use [Vfs::save_async] for Ctrl+S.
//! * Headless callers can drive [Vfs::rescan]
//!   directly. Freeze on the compile worker and validate each attempt,
//!   including errors, before publishing. Retry a conflict at the returned ID.

mod assets;
mod dir;
mod disk;
mod edit_log;
mod resources;
mod save;
#[cfg(test)]
mod tests;
mod universe;
mod version;
mod watch;
mod world;

use crate::contracts::{
    BuildId, EditError, EditTxn, FileId, FileRev, ProjectConfig, Rope, WorldProvider,
};
use crate::subscribers::Subscribers;
use crossbeam_channel::{Receiver, Sender, bounded};
pub use dir::{DirEntryInfo, list_project_dir};
use disk::{DiskRead, Probe, Record};
pub use disk::{canonical_root, inspect_path_for_editor};
use parking_lot::Mutex;
use resources::Packages;
pub use resources::shared_font_store;
use rpds::HashTrieMapSync;
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use typst::{
    Library, LibraryExt,
    diag::{FileError, FileResult},
    foundations::{Bytes, Dict, Value},
    utils::LazyHash,
};
use typst_kit::fonts::FontStore;
use typst_syntax::{Source, package::PackageSpec};
pub use universe::{
    UniverseError, UniverseTemplate, create_empty_project, fetch_universe_templates,
    init_universe_template, load_cached_universe_templates, parse_universe_templates,
    scaffold_template_from_dir, validate_project_name,
};
use version::FileVersion;
use watch::Events;
pub use watch::{IGNORED_TREE_DIRS, WatchGuard};
pub use world::OverlayWorld;

/// Disk size and a bounded prefix check for interactive editor admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileKindCheck {
    Text { bytes: u64 },
    TooLarge { bytes: u64, limit: u64 },
    Binary { bytes: u64 },
}

/// Clean text from one file revision and its validated disk digest.
/// Together, `text.len()` and `digest` form the complete workbench disk stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadedFile {
    pub rev: FileRev,
    pub text: String,
    pub digest: [u8; 32],
}

#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    #[error("invalid or uncontained project path: {0}")]
    InvalidPath(PathBuf),
    #[error("open this source on an I/O worker before editing")]
    NotOpen,
    #[error("file was changed on disk, reload it or explicitly resolve the conflict")]
    Conflict,
    #[error("save queue full or stopped")]
    SaveUnavailable,
    #[error(transparent)]
    Edit(#[from] EditError),
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Watch(#[from] notify::Error),
}

/// One immutable configuration and pinned main per epoch. Clones share state.
#[derive(Clone)]
pub struct Vfs(Arc<Inner>);

struct Inner {
    config: ProjectConfig,
    #[cfg(test)]
    scan_system_fonts: bool,
    main: FileId,
    library: LazyHash<Library>,
    packages: Packages,
    events: Events,
    saves: Sender<save::Save>,
    // Serialize I/O writers, never held by the foreground. Lock order is
    // io -> state. Parsing and disk/network access do not hold state.
    io: Mutex<()>,
    assets: Mutex<assets::Assets>,
    state: Mutex<State>,
}

type Files = HashTrieMapSync<FileId, Arc<FileVersion>>;
type Roots = HashTrieMapSync<PackageSpec, FileResult<PathBuf>>;
type RevisionFences = HashTrieMapSync<FileId, FileRev>;
type Slot = Arc<OnceLock<Arc<FileVersion>>>;

#[derive(Default)]
struct Discoveries {
    slots: Mutex<HashMap<FileId, Slot>>,
    packages: Mutex<HashMap<PackageSpec, FileResult<PathBuf>>>,
}

#[derive(Clone)]
struct Snapshot {
    files: Files,
    overlays: HashTrieMapSync<PathBuf, Arc<FileVersion>>,
    roots: Roots,
    discoveries: Arc<Discoveries>,
    // A reopened file must not reuse a revision held by an old tab or world.
    next_rev: RevisionFences,
}

struct State {
    build: BuildId,
    snapshot: Snapshot,
    fonts: Arc<FontStore>,
    records: HashMap<FileId, Record>,
    aliases: HashMap<PathBuf, HashSet<FileId>>,
    // Single pinned entry: membership is the reverse FileId -> entry index.
    dependencies: HashSet<FileId>,
    signals: Subscribers,
    file_signals: Subscribers,
    watched: watch::PathIndex,
    edits: HashMap<FileId, edit_log::EditLog>,
    navigation_base: std::sync::Weak<()>,
}

impl State {
    fn commit(&mut self, rebuild: bool) -> BuildId {
        self.snapshot.discoveries = Arc::default();
        if rebuild {
            self.build.r#gen += 1;
            self.signals.notify();
        }
        self.build
    }

    fn forget_record(&mut self, id: FileId) {
        if let Some(old) = self.records.remove(&id) {
            self.watched.remove(id, &old.probe);
            if package(id).is_none() {
                watch::remove_id(&mut self.aliases, &disk::key(&old.probe.real), id);
            }
        }
    }

    fn remove_clean(&mut self, id: FileId) -> Option<Arc<FileVersion>> {
        if self.dependencies.contains(&id) || self.records.get(&id).is_none_or(|r| r.dirty) {
            return None;
        }
        let version = self.snapshot.files.get(&id)?.clone();
        self.snapshot
            .next_rev
            .insert_mut(id, FileRev(version.rev.0.saturating_add(1)));
        self.snapshot.files.remove_mut(&id);
        self.edits.remove(&id);
        self.forget_record(id);
        Some(version)
    }

    fn record(&mut self, id: FileId, read: DiskRead) {
        self.forget_record(id);
        self.watched.insert(id, &read.probe);
        if package(id).is_none() && !read.probe.real.as_os_str().is_empty() {
            self.aliases
                .entry(disk::key(&read.probe.real))
                .or_default()
                .insert(id);
        }
        self.records.insert(id, Record::new(read));
    }

    fn publish_edits(&mut self, changes: Vec<Arc<FileVersion>>, path: PathBuf) -> BuildId {
        let rebuild = changes.iter().any(|v| self.dependencies.contains(&v.id));
        for version in changes {
            if let Some(record) = self.records.get_mut(&version.id) {
                record.dirty = true;
            }
            self.snapshot
                .overlays
                .insert_mut(path.clone(), version.clone());
            self.snapshot.files.insert_mut(version.id, version);
        }
        self.commit(rebuild)
    }
}

static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

fn package(id: FileId) -> Option<&'static PackageSpec> {
    match id.get().root() {
        typst_syntax::VirtualRoot::Project => None,
        typst_syntax::VirtualRoot::Package(spec) => Some(spec),
    }
}

impl Vfs {
    /// Worker-only initialization. A missing main is a tracked failed read,
    /// allowing creation/restore to recover without reconstructing the VFS.
    pub fn new(config: ProjectConfig) -> Result<Self, VfsError> {
        Self::with_system_fonts(config, true)
    }

    /// Construct on a worker. Custom font paths take precedence and embedded
    /// fonts remain available even when system scanning is disabled.
    pub fn with_system_fonts(
        config: ProjectConfig,
        scan_system_fonts: bool,
    ) -> Result<Self, VfsError> {
        Self::open(
            config,
            scan_system_fonts,
            typst_kit::downloader::SystemDownloader::new(concat!(
                "typeditor/",
                env!("CARGO_PKG_VERSION")
            )),
        )
    }

    /// Use a caller-provided transport (e.g. for offline or proxy policy).
    /// Only the background install worker calls the supplied downloader.
    #[cfg(test)]
    pub fn with_downloader(
        config: ProjectConfig,
        downloader: impl typst_kit::downloader::Downloader,
    ) -> Result<Self, VfsError> {
        Self::open(config, true, downloader)
    }

    fn open(
        mut config: ProjectConfig,
        scan_system_fonts: bool,
        downloader: impl typst_kit::downloader::Downloader,
    ) -> Result<Self, VfsError> {
        if !config.root.is_absolute() || config.main.has_root() {
            return Err(VfsError::InvalidPath(config.root.join(&config.main)));
        }
        config.root = canonical_root(&config.root)?;
        if !config.root.is_dir() {
            return Err(VfsError::InvalidPath(config.root));
        }
        let (main, _) = disk::project_id(&config.root, &config.main)?;
        for path in config
            .font_paths
            .iter_mut()
            .chain(config.package_path.iter_mut())
            .chain(config.package_cache_path.iter_mut())
        {
            *path = config.root.join(&*path);
        }
        let mut inputs = Dict::new();
        for (name, value) in &config.inputs {
            inputs.insert(name.as_str().into(), Value::Str(value.as_str().into()));
        }
        let library = LazyHash::new(Library::builder().with_inputs(inputs).build());
        let (packages, rx) = Packages::new(&config, downloader);
        let (saves, jobs) = bounded(16);
        let state = State {
            build: BuildId::new(NEXT_EPOCH.fetch_add(1, Ordering::Relaxed), 0),
            snapshot: Snapshot {
                files: Files::new_sync(),
                overlays: HashTrieMapSync::new_sync(),
                roots: Roots::new_sync(),
                discoveries: Arc::default(),
                next_rev: RevisionFences::new_sync(),
            },
            fonts: resources::fonts(&config.font_paths, scan_system_fonts, false),
            records: HashMap::new(),
            aliases: HashMap::new(),
            dependencies: HashSet::from([main]),
            signals: Subscribers::default(),
            file_signals: Subscribers::default(),
            watched: watch::PathIndex::new(&packages),
            edits: HashMap::new(),
            navigation_base: Default::default(),
        };
        let inner = Arc::new(Inner {
            config,
            #[cfg(test)]
            scan_system_fonts,
            main,
            library,
            packages,
            saves,
            events: Events::default(),
            io: Mutex::new(()),
            assets: Mutex::default(),
            state: Mutex::new(state),
        });
        inner.packages.start(Arc::downgrade(&inner), rx)?;
        save::start_saves(Arc::downgrade(&inner), jobs)?;
        let vfs = Self(inner);
        // Cache missing or non-UTF8 entry errors as a normal file version.
        let _ = vfs.source(main);
        Ok(vfs)
    }

    pub fn build_id(&self) -> BuildId {
        self.0.state.lock().build
    }
    pub fn main(&self) -> FileId {
        self.0.main
    }
    pub fn config(&self) -> &ProjectConfig {
        &self.0.config
    }

    /// Capacity-one hints that the build ID has advanced.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.state.lock().signals.subscribe()
    }

    /// Capacity-one hints for disk reloads and conflicts, including tabs
    /// outside the compile read set. Recheck revisions and conflict flags.
    pub fn subscribe_file_state(&self) -> Receiver<()> {
        self.0.state.lock().file_signals.subscribe()
    }

    /// Shed least-recently-used disk payloads on a maintenance worker.
    /// Passing zero empties the cache without invalidating dependencies.
    pub fn evict_binary_assets(&self, max_bytes: usize) {
        self.0.assets.lock().trim(max_bytes);
    }

    /// On an I/O worker after closing a tab, release clean, unpinned data.
    /// Frozen worlds retain their own immutable versions until retirement.
    pub fn release_clean(&self, id: FileId) {
        let _serial = self.0.io.lock();
        let mut state = self.0.state.lock();
        let Some(version) = state.remove_clean(id) else {
            return;
        };
        let discoveries = std::mem::take(&mut state.snapshot.discoveries);
        drop(state);
        drop(_serial);
        drop((version, discoveries));
    }

    /// Worker-only preflight before opening a disk file with [Self::file_id].
    /// Classify at most 8192 bytes before applying the text size limit.
    /// The check neither caches the file nor changes the compiler read set.
    /// Later reads can still encounter changed data or invalid UTF-8.
    pub fn inspect_for_editor(
        &self,
        path: impl AsRef<Path>,
        max_text_bytes: u64,
    ) -> Result<FileKindCheck, VfsError> {
        let (_, path) = disk::project_id(&self.0.config.root, path.as_ref())?;
        inspect_path_for_editor(&path, max_text_bytes)
    }

    /// Worker-only. Accepts relative and absolute paths, including missing files.
    pub fn file_id(&self, path: impl AsRef<Path>) -> Result<FileId, VfsError> {
        let (id, _) = disk::project_id(&self.0.config.root, path.as_ref())?;
        let version = self.0.current(id);
        if id.vpath().extension() == Some("typ") {
            let _ = version.source(|hash| self.0.asset(id, hash));
        }
        Ok(id)
    }

    /// Worker-only. Pins both outputs to the same immutable file version.
    pub fn source(&self, id: FileId) -> FileResult<(FileRev, Source)> {
        let version = self.0.current(id);
        Ok((version.rev, version.source(|hash| self.0.asset(id, hash))?))
    }

    /// Pin the current project file versions in constant time. Run the
    /// returned work on a background thread and supply open tabs separately.
    /// Assets are included if their exact digest is still cached on the worker.
    pub fn tracked_text_files(
        &self,
    ) -> impl FnOnce() -> Vec<(PathBuf, Bytes)> + Send + 'static + use<> {
        let (files, overlays) = {
            let state = self.0.state.lock();
            (
                state.snapshot.files.clone(),
                state.snapshot.overlays.clone(),
            )
        };
        let inner = self.0.clone();
        move || {
            let dirty: HashSet<_> = overlays.values().map(|version| version.id).collect();
            files
                .iter()
                .filter(|(id, version)| {
                    package(**id).is_none()
                        && !dirty.contains(id)
                        && (overlays.is_empty()
                            || !overlays.contains_key(&disk::key(&version.path)))
                        && !version.path.as_os_str().is_empty()
                })
                .filter_map(|(id, version)| {
                    if id.vpath().extension().is_some_and(|extension| {
                        [
                            "pdf", "png", "jpg", "jpeg", "gif", "webp", "zip", "ttf", "otf",
                            "woff", "woff2",
                        ]
                        .iter()
                        .any(|binary| extension.eq_ignore_ascii_case(binary))
                    }) {
                        return None;
                    }
                    let Ok(bytes) = version.bytes(|digest| {
                        inner.assets.lock().peek(digest).ok_or(FileError::NotSource)
                    }) else {
                        return None;
                    };
                    // A few binary signatures can themselves be valid UTF-8.
                    let data = bytes.as_slice();
                    if data.starts_with(b"%PDF-")
                        || data.starts_with(b"RIFF")
                        || data.iter().any(|&byte| {
                            byte.is_ascii_control() && !matches!(byte, b'\t' | b'\r' | b'\n' | 0x0c)
                        })
                    {
                        return None;
                    }
                    bytes
                        .as_str()
                        .is_ok()
                        .then(|| (version.path.clone(), bytes))
                })
                .collect()
        }
    }

    /// Return a validated clean revision from memory without consulting the disk.
    /// Materializing a refreshed source and copying its text can take time.
    pub fn current_clean_snapshot(&self, id: FileId) -> Option<ReloadedFile> {
        let (version, digest) = {
            let state = self.0.state.lock();
            let record = state.records.get(&id)?;
            if record.dirty || record.conflict.is_some() {
                return None;
            }
            // An unstable refresh leaves the preceding verified version intact.
            let digest = *record.digest.as_ref().ok()?.as_bytes();
            (state.snapshot.files.get(&id)?.clone(), digest)
        };
        if !version.has_text() {
            return None;
        }
        let source = version.source(|_| Err(FileError::NotSource)).ok()?;
        Some(ReloadedFile {
            rev: version.rev,
            text: source.text().to_owned(),
            digest,
        })
    }

    pub fn revision(&self, id: FileId) -> Option<FileRev> {
        self.0.state.lock().snapshot.files.get(&id).map(|v| v.rev)
    }

    /// New-text ranges in replay order. Each range refers to the text after
    /// that operation. None until parsing finishes or when superseded.
    #[cfg(test)]
    pub fn reparsed_ranges(&self, id: FileId, rev: FileRev) -> Option<Vec<std::ops::Range<usize>>> {
        let state = self.0.state.lock();
        state
            .snapshot
            .files
            .get(&id)
            .filter(|v| v.rev == rev)?
            .reparsed()
    }

    pub fn is_dirty(&self, id: FileId) -> bool {
        self.0
            .state
            .lock()
            .records
            .get(&id)
            .is_some_and(|r| r.dirty)
    }
    pub fn has_conflict(&self, id: FileId) -> bool {
        self.0
            .state
            .lock()
            .records
            .get(&id)
            .is_some_and(|r| r.conflict.is_some())
    }
    #[cfg(test)]
    pub fn is_dependency(&self, id: FileId) -> bool {
        self.0.state.lock().dependencies.contains(&id)
    }

    pub fn apply_edit(&self, edit: EditTxn) -> Result<BuildId, VfsError> {
        self.commit_edits(std::slice::from_ref(&edit))
    }

    /// Apply disjoint ranges from one base revision to one target revision.
    /// Any supplied Rope must represent the complete post-batch text.
    #[cfg(test)]
    pub fn apply_batch(&self, mut edits: Vec<EditTxn>) -> Result<BuildId, VfsError> {
        edits.sort_by_key(|e| std::cmp::Reverse(e.range_utf8.start));
        self.commit_edits(&edits)
    }

    fn commit_edits(&self, edits: &[EditTxn]) -> Result<BuildId, VfsError> {
        let first = edits.first().ok_or(EditError::InvalidRange)?;
        let id = first.id;
        if package(id).is_some() {
            return Err(FileError::AccessDenied.into());
        }
        if edits
            .iter()
            .any(|e| e.id != id || e.base_rev != first.base_rev || e.new_rev != first.new_rev)
        {
            return Err(EditError::RevisionGap.into());
        }
        let mut state = self.0.state.lock();
        let old = state.snapshot.files.get(&id).ok_or(VfsError::NotOpen)?;
        let next = Arc::new(old.edited(edits)?);
        let path = disk::key(&state.records.get(&id).ok_or(VfsError::NotOpen)?.probe.real);
        if path.as_os_str().is_empty() {
            return Err(FileError::AccessDenied.into());
        }
        let mut changes = Vec::new();
        if let Some(aliases) = state.aliases.get(&path) {
            for alias in aliases.iter().filter(|&&alias| alias != id) {
                if let Some(old) = state.snapshot.files.get(alias) {
                    let rev = FileRev(old.rev.0.checked_add(1).ok_or(EditError::NonIncreasing)?);
                    changes.push(Arc::new(next.alias(*alias, rev, old.path.clone())?));
                }
            }
        }
        changes.push(next);
        // Only contiguous, validated transactions have meaningful offsets.
        // A recovery snapshot following a revision gap replaces the buffer.
        let contiguous = old.rev == first.base_rev;
        for version in &changes {
            if contiguous
                && (state.dependencies.contains(&version.id)
                    || state.edits.contains_key(&version.id))
            {
                let base = state.snapshot.files[&version.id].rev;
                let pin = state.navigation_base.clone();
                state
                    .edits
                    .entry(version.id)
                    .or_default()
                    .push(base, version.rev, edits, pin);
            } else {
                state.edits.remove(&version.id);
            }
        }
        Ok(state.publish_edits(changes, path))
    }

    /// Worker-only. Existing leases keep their font book.
    #[cfg(test)]
    pub fn reload_fonts(&self) -> BuildId {
        let fonts = resources::fonts(&self.0.config.font_paths, self.0.scan_system_fonts, true);
        let mut state = self.0.state.lock();
        state.fonts = fonts;
        state.commit(true)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Validate,
    Force,
}

impl Inner {
    fn root(&self, id: FileId) -> FileResult<PathBuf> {
        match package(id) {
            None => Ok(self.config.root.clone()),
            Some(spec) => self.packages.resolve(spec),
        }
    }

    fn current(&self, id: FileId) -> Arc<FileVersion> {
        loop {
            let snapshot = self.state.lock().snapshot.clone();
            if let Some(version) = snapshot.files.get(&id) {
                return version.clone();
            }
            self.lookup(&snapshot, id, None);
            // An overlapping edit may have installed a different alias
            // overlay while we were reading. Always return the live version.
            if let Some(version) = self.state.lock().snapshot.files.get(&id) {
                return version.clone();
            }
        }
    }

    fn snapshot_root(&self, snapshot: &Snapshot, id: FileId) -> FileResult<PathBuf> {
        let Some(spec) = package(id) else {
            return self.root(id);
        };
        snapshot.roots.get(spec).cloned().unwrap_or_else(|| {
            snapshot
                .discoveries
                .packages
                .lock()
                .entry(spec.clone())
                .or_insert_with(|| self.packages.resolve(spec))
                .clone()
        })
    }

    fn lookup(
        &self,
        snapshot: &Snapshot,
        id: FileId,
        detached_assets: Option<&Mutex<assets::Assets>>,
    ) -> (Arc<FileVersion>, Option<Bytes>) {
        if let Some(version) = snapshot.files.get(&id) {
            let version = if detached_assets.is_some() {
                Arc::new(version.detached())
            } else {
                version.clone()
            };
            return (version, None);
        }
        let slot = snapshot
            .discoveries
            .slots
            .lock()
            .entry(id)
            .or_default()
            .clone();
        let mut fresh = None;
        let version = slot.get_or_init(|| {
            let _serial = detached_assets.is_none().then(|| self.io.lock());
            let root = self.snapshot_root(snapshot, id);
            let assets = detached_assets.unwrap_or(&self.assets);
            let (read, payload) = DiskRead::for_version(self, id, &root, assets);
            fresh = payload;
            let path = read.probe.path.clone();
            let missing = read.probe.missing_package();
            let overlay = snapshot.overlay_at(id, &read.probe.real);
            let rev = if detached_assets.is_some() {
                snapshot.next_rev.get(&id).copied()
            } else {
                self.state.lock().snapshot.next_rev.get(&id).copied()
            }
            .unwrap_or_default();
            let version = Arc::new(
                overlay
                    .and_then(|v| v.alias(id, v.rev.max(rev), path.clone()).ok())
                    .unwrap_or_else(|| FileVersion::disk(id, rev, &read)),
            );
            if detached_assets.is_some() {
                return version;
            }
            let mut state = self.state.lock();
            // Unrelated edits can rotate the discovery table during I/O.
            // Promote the read if its inputs still match the current root.
            let same_inputs = if let Some(spec) = package(id) {
                state
                    .snapshot
                    .roots
                    .get(spec)
                    .is_none_or(|latest| latest == &root)
            } else {
                let live = state.snapshot.overlays.get(&disk::key(&read.probe.real));
                match (overlay, live) {
                    (None, None) => true,
                    (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                    _ => false,
                }
            };
            if !state.snapshot.files.contains_key(&id) && same_inputs {
                if let Some(spec) = package(id) {
                    state.snapshot.roots.insert_mut(spec.clone(), root);
                }
                // An alias discovered after an external change must use the
                // editor's disk baseline, never silently accept the new bytes.
                let baseline = overlay
                    .and_then(|v| state.records.get(&v.id))
                    .map(|r| r.digest.clone());
                state.snapshot.next_rev.remove_mut(&id);
                state.record(id, read);
                if let Some(digest) = baseline
                    && let Some(record) = state.records.get_mut(&id)
                {
                    record.dirty = true;
                    record.conflict = (digest != record.digest)
                        .then(|| (record.digest.clone(), record.probe.real.clone()));
                    record.digest = digest;
                }
                state.snapshot.files.insert_mut(id, version.clone());
            } else if !same_inputs
                && Arc::ptr_eq(&state.snapshot.discoveries, &snapshot.discoveries)
            {
                state.snapshot.discoveries = Arc::default();
            }
            drop(state);
            if missing && let Some(spec) = package(id) {
                self.packages.request(spec);
            }
            version
        });
        (version.clone(), fresh)
    }
}

impl Snapshot {
    fn overlay_at(&self, id: FileId, real: &Path) -> Option<&Arc<FileVersion>> {
        if package(id).is_some() || real.as_os_str().is_empty() {
            return None;
        }
        self.overlays.get(&disk::key(real))
    }
}

#[cfg(test)]
#[test]
fn tracked_text_uses_the_captured_project_versions_and_resident_payloads()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{fs, time::Instant};

    let (dir, vfs) = tests::project("#include \"Chapter.typ\"");
    fs::write(dir.path().join("Chapter.typ"), "closed chapter")?;
    fs::write(
        dir.path().join("Refs.bib"),
        "@book{example, title={A Book}}",
    )?;
    fs::write(dir.path().join("open.txt"), "original open text")?;
    fs::write(dir.path().join("dirty.typ"), "disk baseline")?;
    fs::write(dir.path().join("unknown"), "untracked")?;
    fs::write(dir.path().join("invalid.typ"), [0xff])?;
    fs::write(dir.path().join("binary.dat"), b"plain\0text")?;
    fs::write(dir.path().join("image.png"), "known binary extension")?;

    fn id(path: &str) -> FileId {
        use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};
        RootedPath::new(
            VirtualRoot::Project,
            VirtualPath::new(path).expect("test path"),
        )
        .intern()
    }

    let world = vfs.freeze(vfs.build_id())?;
    assert_eq!(
        world.upcast().source(id("Chapter.typ"))?.text(),
        "closed chapter"
    );
    assert_eq!(
        world.upcast().file(id("Refs.bib"))?.as_str()?,
        "@book{example, title={A Book}}"
    );
    for path in ["invalid.typ", "binary.dat", "image.png", "missing.typ"] {
        vfs.file_id(path)?;
    }
    let opened = vfs.file_id("open.txt")?;
    vfs.source(opened)?;
    let dirty = vfs.file_id("dirty.typ")?;
    vfs.apply_edit(tests::txn(dirty, 0, 0..0, "unsaved "))?;
    fs::write(dir.path().join("Chapter.typ"), "refreshed clean bytes")?;
    vfs.rescan();
    let chapter = vfs.0.current(id("Chapter.typ"));
    assert!(!chapter.parsed_only());

    let capture_start = Instant::now();
    let captured = vfs.tracked_text_files();
    let capture_elapsed = capture_start.elapsed();
    vfs.apply_edit(tests::txn(opened, 0, 0..0, "later "))?;
    for path in ["Chapter.typ", "Refs.bib", "open.txt"] {
        fs::remove_file(dir.path().join(path))?;
    }
    let worker_start = Instant::now();
    let captured = std::thread::spawn(captured)
        .join()
        .expect("snapshot worker");
    let worker_elapsed = worker_start.elapsed();
    eprintln!("VFS text capture {capture_elapsed:?}, worker including spawn {worker_elapsed:?}");
    let captured: HashMap<_, _> = captured.into_iter().collect();
    let root = &vfs.config().root;
    assert_eq!(captured.len(), 4);
    for (path, expected) in [
        ("main.typ", "#include \"Chapter.typ\""),
        ("Chapter.typ", "refreshed clean bytes"),
        ("Refs.bib", "@book{example, title={A Book}}"),
        ("open.txt", "original open text"),
    ] {
        assert_eq!(captured[&root.join(path)].as_str()?, expected);
    }
    assert!(!chapter.parsed_only());
    assert_eq!(vfs.0.current(dirty).pending_count(), Some(1));

    let captured = vfs.tracked_text_files();
    vfs.evict_binary_assets(0);
    assert!(
        !captured()
            .iter()
            .any(|(path, _)| path == &root.join("Refs.bib"))
    );
    Ok(())
}
