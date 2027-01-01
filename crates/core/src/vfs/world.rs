use super::*;
use crate::contracts::{
    CompileOutcome, FrozenWorld, ReadSetStatus, ServiceError, SourceMap, SourceVersion,
};
use time::{OffsetDateTime, UtcOffset};
use typst::{
    World,
    foundations::{Datetime, Duration},
    text::{Font, FontBook},
};
use typst_ide::IdeWorld;

struct Frozen {
    inner: Arc<Inner>,
    id: BuildId,
    snapshot: Snapshot,
    fonts: Arc<FontStore>,
    date: OffsetDateTime,
    reads: Mutex<HashMap<FileId, Arc<FileVersion>>>,
    changed_assets: Mutex<HashSet<FileId>>,
    navigation: Arc<()>,
    detached_assets: Option<Mutex<assets::Assets>>,
}

impl Frozen {
    fn new(
        inner: Arc<Inner>,
        id: BuildId,
        mut snapshot: Snapshot,
        fonts: Arc<FontStore>,
        date: OffsetDateTime,
        reads: HashMap<FileId, Arc<FileVersion>>,
        detached: bool,
    ) -> Self {
        if detached {
            snapshot.discoveries = Arc::default();
        }
        Self {
            inner,
            id,
            snapshot,
            fonts,
            date,
            reads: Mutex::new(reads),
            changed_assets: Mutex::default(),
            navigation: Arc::new(()),
            detached_assets: detached.then(Mutex::default),
        }
    }

    fn override_version(&self, id: FileId) -> Option<SourceVersion> {
        if let Some(version) = self
            .reads
            .lock()
            .get(&id)
            .or_else(|| self.snapshot.files.get(&id))
        {
            return (!version.path.as_os_str().is_empty()).then(|| SourceVersion {
                path: version.path.clone(),
                rev: version.rev,
            });
        }
        // An override supplies the payload. Resolve only its path and revision.
        let probe = Probe::new(id, &self.inner.snapshot_root(&self.snapshot, id));
        if probe.path.as_os_str().is_empty() {
            return None;
        }
        let mut rev = self.snapshot.next_rev.get(&id).copied().unwrap_or_default();
        if let Some(alias) = self.snapshot.overlay_at(id, &probe.real) {
            rev = rev.max(alias.rev);
        }
        Some(SourceVersion {
            path: probe.path,
            rev,
        })
    }

    fn access(&self, id: FileId) -> (Arc<FileVersion>, Option<Bytes>) {
        if let Some(version) = self.reads.lock().get(&id) {
            return (version.clone(), None);
        }
        let (version, fresh) = self
            .inner
            .lookup(&self.snapshot, id, self.detached_assets.as_ref());
        (
            self.reads.lock().entry(id).or_insert(version).clone(),
            fresh,
        )
    }

    fn asset(&self, id: FileId, hash: blake3::Hash, fresh: Option<Bytes>) -> FileResult<Bytes> {
        if let Some(data) = fresh {
            return Ok(data);
        }
        if let Some(assets) = &self.detached_assets {
            if let Some(data) = assets.lock().get(hash) {
                return Ok(data);
            }
            let cached = self.inner.assets.lock().peek(hash);
            let data = match cached {
                Some(data) => data,
                None => {
                    let root = self.inner.snapshot_root(&self.snapshot, id);
                    self.inner.read_asset(id, hash, &root)?
                }
            };
            assets.lock().insert(hash, &data);
            return Ok(data);
        }
        self.inner.asset(id, hash).inspect_err(|_| {
            self.changed_assets.lock().insert(id);
        })
    }
}

impl World for Frozen {
    fn library(&self) -> &LazyHash<Library> {
        &self.inner.library
    }
    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }
    fn main(&self) -> FileId {
        self.inner.main
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        let (version, fresh) = self.access(id);
        version.source(|hash| self.asset(id, hash, fresh))
    }
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        let (version, fresh) = self.access(id);
        version.bytes(|hash| self.asset(id, hash, fresh))
    }
    fn font(&self, index: usize) -> Option<Font> {
        resources::font(&self.fonts, index)
    }
    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        let date = if let Some(offset) = offset {
            let seconds = offset.seconds().trunc();
            if !(-86399.0..=86399.0).contains(&seconds) {
                return None;
            }
            self.date
                .to_offset(UtcOffset::from_whole_seconds(seconds as i32).ok()?)
        } else {
            self.date
        };
        Datetime::from_ymd(date.year(), date.month() as u8, date.day())
    }
}

impl IdeWorld for Frozen {
    fn upcast(&self) -> &dyn World {
        self
    }
    fn files(&self) -> Vec<FileId> {
        let mut files: HashSet<_> = self.snapshot.files.keys().copied().collect();
        files.extend(self.reads.lock().keys().copied());
        files
            .into_iter()
            .filter(|&id| package(id).is_none())
            .collect()
    }
}

impl FrozenWorld for Frozen {
    fn build_id(&self) -> BuildId {
        self.id
    }
    fn path_for(&self, id: FileId) -> Option<PathBuf> {
        let (version, _) = self.access(id);
        (!version.path.as_os_str().is_empty()).then(|| version.path.clone())
    }
    fn source_map(&self) -> Arc<SourceMap> {
        Arc::new(
            self.reads
                .lock()
                .iter()
                .filter(|(_, v)| !v.path.as_os_str().is_empty())
                .map(|(&id, v)| {
                    (
                        id,
                        SourceVersion {
                            path: v.path.clone(),
                            rev: v.rev,
                        },
                    )
                })
                .collect(),
        )
    }
}

/// Sources supplied by a caller for an isolated compile against a frozen base.
pub struct OverlayWorld {
    base: Arc<dyn FrozenWorld>,
    overrides: HashMap<FileId, Source>,
    main: Option<FileId>,
    used_overrides: Mutex<HashSet<FileId>>,
}

impl OverlayWorld {
    /// Keep caller-supplied sources separate from the base. A live VFS world
    /// is detached at its original build, including reads it already made.
    pub fn new(
        base: Arc<dyn FrozenWorld>,
        mut overrides: HashMap<FileId, Source>,
        main: Option<FileId>,
    ) -> Self {
        for (&id, source) in &mut overrides {
            if source.id() != id {
                *source = Source::new(id, source.text().to_owned());
            }
        }
        Self {
            base: Self::detached_base(base),
            overrides,
            main,
            used_overrides: Mutex::default(),
        }
    }

    pub(crate) fn detached_base(base: Arc<dyn FrozenWorld>) -> Arc<dyn FrozenWorld> {
        match (&*base as &dyn std::any::Any).downcast_ref::<Frozen>() {
            Some(live) if live.detached_assets.is_none() => {
                let reads = live.reads.lock().clone();
                let reads = reads
                    .into_iter()
                    .map(|(id, version)| (id, Arc::new(version.detached())))
                    .collect();
                Arc::new(Frozen::new(
                    live.inner.clone(),
                    live.id,
                    live.snapshot.clone(),
                    live.fonts.clone(),
                    live.date,
                    reads,
                    true,
                ))
            }
            _ => base,
        }
    }

    fn override_source(&self, id: FileId) -> Option<&Source> {
        self.overrides.get(&id).inspect(|_| {
            self.used_overrides.lock().insert(id);
        })
    }
}

impl World for OverlayWorld {
    fn library(&self) -> &LazyHash<Library> {
        self.base.library()
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.base.book()
    }

    fn main(&self) -> FileId {
        self.main.unwrap_or_else(|| self.base.main())
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        self.override_source(id)
            .map_or_else(|| self.base.source(id), |source| Ok(source.clone()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.override_source(id).map_or_else(
            || self.base.file(id),
            |source| Ok(Bytes::from_string(source.clone())),
        )
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.base.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        self.base.today(offset)
    }
}

impl IdeWorld for OverlayWorld {
    fn upcast(&self) -> &dyn World {
        self
    }

    fn files(&self) -> Vec<FileId> {
        let mut files: HashSet<_> = self.base.files().into_iter().collect();
        files.extend(
            self.overrides
                .keys()
                .copied()
                .filter(|&id| package(id).is_none()),
        );
        files.into_iter().collect()
    }
}

impl FrozenWorld for OverlayWorld {
    fn build_id(&self) -> BuildId {
        self.base.build_id()
    }

    fn path_for(&self, id: FileId) -> Option<PathBuf> {
        if self.override_source(id).is_some()
            && let Some(base) = (&*self.base as &dyn std::any::Any).downcast_ref::<Frozen>()
        {
            return base.override_version(id).map(|version| version.path);
        }
        self.base.path_for(id)
    }

    fn source_map(&self) -> Arc<SourceMap> {
        let mut ids = self.used_overrides.lock().clone();
        let main = self.main();
        if self.overrides.contains_key(&main) {
            ids.insert(main);
        }
        let native = (&*self.base as &dyn std::any::Any).downcast_ref::<Frozen>();
        let versions = ids
            .into_iter()
            .filter_map(|id| {
                let version = if let Some(base) = native {
                    base.override_version(id)
                } else {
                    self.base.path_for(id).map(|path| SourceVersion {
                        path,
                        rev: FileRev(0),
                    })
                };
                version.map(|version| (id, version))
            })
            .collect::<Vec<_>>();
        let mut sources = self.base.source_map();
        for (id, version) in versions {
            if !sources.contains_key(&id) {
                Arc::make_mut(&mut sources).insert(id, version);
            }
        }
        sources
    }
}

impl Vfs {
    /// Freeze the current build, overlays and fonts for a detached compile.
    /// Unknown files are observed on first read. Those discoveries stay local
    /// to this world and are never validated or promoted.
    pub fn freeze_latest(&self) -> Arc<dyn FrozenWorld> {
        let date = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let state = self.0.state.lock();
        Arc::new(Frozen::new(
            self.0.clone(),
            state.build,
            state.snapshot.clone(),
            state.fonts.clone(),
            date,
            HashMap::new(),
            true,
        ))
    }
}

impl WorldProvider for Vfs {
    fn evict_binary_assets(&self, max_bytes: usize) {
        Vfs::evict_binary_assets(self, max_bytes);
    }

    fn freeze(&self, id: BuildId) -> Result<Arc<dyn FrozenWorld>, ServiceError> {
        let date = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let state = self.0.state.lock();
        if id != state.build {
            return Err(ServiceError::Stale);
        }
        Ok(Arc::new(Frozen::new(
            self.0.clone(),
            id,
            state.snapshot.clone(),
            state.fonts.clone(),
            date,
            HashMap::new(),
            false,
        )))
    }

    fn validate_read_set(
        &self,
        world: &dyn FrozenWorld,
        outcome: CompileOutcome,
    ) -> Result<ReadSetStatus, ServiceError> {
        let world = (world as &dyn std::any::Any)
            .downcast_ref::<Frozen>()
            .ok_or(ServiceError::Stale)?;
        if world.detached_assets.is_some() || !Arc::ptr_eq(&self.0, &world.inner) {
            return Err(ServiceError::Stale);
        }
        let _serial = self.0.io.lock();
        let reads = world.reads.lock();
        let current = self.build_id();
        if current != world.id {
            return Ok(ReadSetStatus::Conflict(current));
        }

        // An evicted payload failed to match this snapshot. Force a digest
        // check even if timestamps were preserved. A temporary replacement
        // that has since been reverted must still invalidate this attempt.
        let changed = world.changed_assets.lock();
        if !changed.is_empty() {
            self.0.refresh(changed.iter().copied(), Refresh::Force);
            let mut state = self.0.state.lock();
            if state.build == world.id {
                state.commit(true);
            }
            return Ok(ReadSetStatus::Conflict(state.build));
        }

        // Check metadata and pending events outside the state lock. A new
        // dependency may have changed before it entered the reverse index.
        let seq = self.0.events.sequence();
        self.0.refresh(reads.keys().copied(), Refresh::Validate);
        let mut state = self.0.state.lock();
        if state.build != world.id {
            return Ok(ReadSetStatus::Conflict(state.build));
        }
        // Linearization point with notify. Hold the pending batch stable
        // through the dependency swap, including the last sequence check.
        let pending = self.0.events.pending.lock();
        let conflict = reads.iter().any(|(id, observed)| {
            let Some(latest) = state.snapshot.files.get(id) else {
                return true;
            };
            !Arc::ptr_eq(latest, observed)
        });
        if conflict {
            return Ok(ReadSetStatus::Conflict(state.commit(true)));
        }
        // A notification is a reason to recheck, not proof of a new
        // generation. Retry this ID until the disk observation is stable.
        if reads.keys().any(|id| {
            state
                .records
                .get(id)
                .is_none_or(|record| !record.stable || pending.matches_since(&record.probe, seq))
        }) {
            return Err(ServiceError::NotReady);
        }
        if outcome == CompileOutcome::Success {
            // Validation precedes publication. A cancellation between the
            // two can leave the old world displayed, so keep its deltas
            // until that lease is retired. No journal retains a world.
            state.edits.retain(|_, log| log.prune());
            state.navigation_base = Arc::downgrade(&world.navigation);
            state.dependencies.clear();
            state.dependencies.insert(self.main());
        }
        state.dependencies.extend(reads.keys().copied());
        drop(pending);
        if outcome == CompileOutcome::Success {
            // Include discoveries from superseded attempts. Frozen worlds keep
            // their own file maps and discovery slots until retirement.
            let stale: Vec<_> = state
                .snapshot
                .files
                .iter()
                .filter_map(|(&id, file)| {
                    (!state.dependencies.contains(&id) && file.raw_asset()).then_some(id)
                })
                .collect();
            if !stale.is_empty() {
                let released: Vec<_> = stale
                    .into_iter()
                    .filter_map(|id| state.remove_clean(id))
                    .collect();
                let discoveries = std::mem::take(&mut state.snapshot.discoveries);
                drop(state);
                drop(_serial);
                drop((released, discoveries));
            }
        }
        Ok(ReadSetStatus::Valid)
    }
}
