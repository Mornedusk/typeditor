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
}

impl Frozen {
    fn access(&self, id: FileId) -> (Arc<FileVersion>, Option<Bytes>) {
        if let Some(version) = self.reads.lock().get(&id) {
            return (version.clone(), None);
        }
        let (version, fresh) = self.inner.lookup(&self.snapshot, id);
        (
            self.reads.lock().entry(id).or_insert(version).clone(),
            fresh,
        )
    }

    fn asset(&self, id: FileId, hash: blake3::Hash, fresh: Option<Bytes>) -> FileResult<Bytes> {
        if let Some(data) = fresh {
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
        Ok(Arc::new(Frozen {
            inner: self.0.clone(),
            id,
            snapshot: state.snapshot.clone(),
            fonts: state.fonts.clone(),
            date,
            reads: Mutex::default(),
            changed_assets: Mutex::default(),
            navigation: Arc::new(()),
        }))
    }

    fn validate_read_set(
        &self,
        world: &dyn FrozenWorld,
        outcome: CompileOutcome,
    ) -> Result<ReadSetStatus, ServiceError> {
        let world = (world as &dyn std::any::Any)
            .downcast_ref::<Frozen>()
            .ok_or(ServiceError::Stale)?;
        if !Arc::ptr_eq(&self.0, &world.inner) {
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
