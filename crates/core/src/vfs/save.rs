use super::*;
use std::{fs, io::Write, sync::Weak};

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
    versions: Vec<(Arc<FileVersion>, Arc<()>)>,
}

impl Discard {
    fn capture(state: &State, id: FileId) -> Result<Self, VfsError> {
        let record = state.records.get(&id).ok_or(VfsError::NotOpen)?;
        let key = disk::key(&record.probe.real);
        let capture = |id| {
            let version = state.snapshot.files.get(&id).ok_or(VfsError::NotOpen)?;
            let record = state.records.get(&id).ok_or(VfsError::NotOpen)?;
            Ok::<_, VfsError>((version.clone(), record.lineage.clone()))
        };
        let versions = if let Some(aliases) = state.aliases.get(&key) {
            aliases
                .iter()
                .copied()
                .map(capture)
                .collect::<Result<_, _>>()?
        } else {
            vec![capture(id)?]
        };
        Ok(Self { key, versions })
    }

    fn recheck(&self, state: &State) -> Result<(), VfsError> {
        if state.aliases.get(&self.key).map_or(1, HashSet::len) != self.versions.len()
            || self.versions.iter().any(|(old, lineage)| {
                !state
                    .snapshot
                    .files
                    .get(&old.id)
                    .is_some_and(|v| Arc::ptr_eq(v, old))
                    || !state
                        .records
                        .get(&old.id)
                        .is_some_and(|r| Arc::ptr_eq(&r.lineage, lineage))
            })
        {
            return Err(EditError::RevisionGap.into());
        }
        Ok(())
    }

    // The caller holds the I/O writer lock while staging and committing.
    fn apply(self, inner: &Inner) -> Result<BuildId, VfsError> {
        let mut replacements = Vec::with_capacity(self.versions.len());
        for (old, _) in &self.versions {
            let (read, _) =
                DiskRead::for_version(inner, old.id, &inner.root(old.id), &inner.assets);
            if !read.stable {
                return Err(VfsError::Conflict);
            }
            let rev = FileRev(old.rev.0.checked_add(1).ok_or(EditError::NonIncreasing)?);
            let version = old.refreshed(rev, &read);
            replacements.push((Arc::new(version), read));
        }
        self.commit(inner, replacements, None)
    }

    fn reload(self, inner: &Inner, id: FileId) -> Result<ReloadedFile, VfsError> {
        self.recheck(&inner.state.lock())?;
        let root = inner.root(id);
        let mut replacements = Vec::with_capacity(self.versions.len());
        let mut paths = HashMap::new();
        let mut output = None;
        for (old, _) in &self.versions {
            let mut read = DiskRead::read(inner, old.id, &root);
            if !read.stable {
                return Err(VfsError::Conflict);
            }
            let digest = *read.digest.as_ref().map_err(Clone::clone)?;
            if !read.is_text_payload() {
                let data = read.data.as_ref().ok_or(FileError::NotSource)?;
                data.as_str().map_err(FileError::from)?;
                return Err(FileError::NotSource.into());
            }
            let key = disk::key(&read.probe.real);
            if paths
                .insert(key, digest)
                .is_some_and(|previous| previous != digest)
            {
                return Err(VfsError::Conflict);
            }
            let rev = FileRev(old.rev.0.checked_add(1).ok_or(EditError::NonIncreasing)?);
            let version = FileVersion::disk(old.id, rev, &read);
            let source = version.source(|_| Err(FileError::NotSource))?;
            if old.id == id {
                output = Some(ReloadedFile {
                    rev,
                    text: source.text().to_owned(),
                    digest: *digest.as_bytes(),
                });
            }
            read.data = None;
            replacements.push((Arc::new(version), read));
        }
        if replacements
            .iter()
            .any(|(version, read)| Probe::new(version.id, &root) != read.probe)
        {
            return Err(VfsError::Conflict);
        }
        let output = output.ok_or(VfsError::NotOpen)?;
        self.commit(inner, replacements, Some(&paths))?;
        Ok(output)
    }

    fn commit(
        self,
        inner: &Inner,
        replacements: Vec<(Arc<FileVersion>, DiskRead)>,
        reload_paths: Option<&HashMap<PathBuf, blake3::Hash>>,
    ) -> Result<BuildId, VfsError> {
        let mut state = inner.state.lock();
        self.recheck(&state)?;
        let pending = reload_paths.map(|_| inner.events.pending.lock());
        if pending.as_ref().is_some_and(|events| {
            replacements
                .iter()
                .any(|(_, read)| events.matches_since(&read.probe, read.sequence))
        }) {
            return Err(VfsError::Conflict);
        }
        // A retargeted alias may now share a path with another editor.
        // Only the aliases captured at the start can be replaced safely.
        if reload_paths.is_some_and(|paths| {
            paths
                .keys()
                .any(|key| key != &self.key && state.aliases.contains_key(key))
        }) {
            return Err(VfsError::Conflict);
        }
        let rebuild = reload_paths.is_some()
            || self
                .versions
                .iter()
                .any(|(v, _)| state.dependencies.contains(&v.id));
        state.snapshot.overlays.remove_mut(&self.key);
        for (version, read) in replacements {
            if reload_paths.is_some() {
                state.edits.remove(&version.id);
            }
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
    /// Resolve a conflict by explicitly discarding the local overlay and
    /// reloading its aliases. Revision check protects edits during the prompt.
    pub fn discard(&self, id: FileId, expected: FileRev) -> Result<BuildId, VfsError> {
        if package(id).is_some() {
            return Err(FileError::AccessDenied.into());
        }
        let _serial = self.0.io.lock();
        let discard = {
            let state = self.0.state.lock();
            if state.snapshot.files.get(&id).map(|v| v.rev) != Some(expected) {
                return Err(EditError::RevisionGap.into());
            }
            let discard = Discard::capture(&state, id)?;
            if !state.aliases.contains_key(&discard.key) {
                return Err(VfsError::NotOpen);
            }
            discard
        };
        discard.apply(&self.0)
    }

    /// On an I/O worker, replace the tracked project text with a fresh disk
    /// revision. Failed reads and concurrent edits leave the buffer intact.
    pub fn reload_from_disk(&self, id: FileId) -> Result<ReloadedFile, VfsError> {
        if package(id).is_some() {
            return Err(FileError::AccessDenied.into());
        }
        let discard = Discard::capture(&self.0.state.lock(), id)?;
        let _serial = self.0.io.lock();
        discard.reload(&self.0, id)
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
        if !before.stable || before.exhausted {
            return Err(before
                .digest
                .err()
                .map_or(VfsError::Conflict, VfsError::File));
        }
        let path = before.probe.real.clone();
        let mut state = self.state.lock();
        let record = state.records.get_mut(&id).ok_or(VfsError::NotOpen)?;
        if before.digest != record.digest || path != record.probe.real {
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
        let discard = Discard::capture(&vfs.0.state.lock(), id).unwrap();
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
    fn explicit_reload_fences_captured_saves_and_edits_for_every_alias() -> Result<(), VfsError> {
        let (dir, vfs) = project("old");
        let id = vfs.main();
        let alias = FileId::unique(id.get().clone());
        vfs.source(alias)?;
        vfs.apply_edit(txn(id, 0, 0..3, "mine"))?;
        let stale = capture(&vfs);
        let stale_alias = Save::capture(&vfs.0.state.lock(), alias, bounded(1).0)?;
        let captured = Discard::capture(&vfs.0.state.lock(), id)?;
        let build = vfs.apply_edit(txn(alias, 1, 0..0, "new "))?;
        {
            let _serial = vfs.0.io.lock();
            assert!(matches!(
                captured.reload(&vfs.0, id),
                Err(VfsError::Edit(EditError::RevisionGap))
            ));
        }
        assert_eq!(vfs.build_id(), build);
        assert_eq!(vfs.source(id)?.1.text(), "new mine");

        let path = dir.path().join("main.typ");
        fs::write(&path, "external")?;
        let reloaded = vfs.reload_from_disk(alias)?;
        assert_eq!(reloaded.rev, FileRev(3));
        assert_eq!(reloaded.text, "external");
        for file in [id, alias] {
            assert_eq!(vfs.current_clean_snapshot(file).as_ref(), Some(&reloaded));
            assert!(!vfs.is_dirty(file));
        }
        vfs.apply_edit(txn(alias, 3, 0..0, "current "))?;
        for job in [&stale, &stale_alias] {
            assert!(matches!(
                vfs.0.save(job),
                Err(VfsError::Edit(EditError::RevisionGap))
            ));
        }
        assert_eq!(fs::read_to_string(path)?, "external");
        assert_eq!(vfs.source(id)?.1.text(), "current external");
        Ok(())
    }

    #[test]
    fn clean_snapshot_materializes_an_alias_overlay_after_save() -> Result<(), VfsError> {
        let (dir, vfs) = project("old");
        let id = vfs.main();
        let alias = FileId::unique(id.get().clone());
        vfs.source(alias)?;
        vfs.apply_edit(txn(id, 0, 0..3, "saved"))?;
        assert!(vfs.current_clean_snapshot(alias).is_none());
        assert_eq!(vfs.0.save(&capture(&vfs))?, FileRev(1));
        fs::remove_file(dir.path().join("main.typ"))?;
        assert_eq!(
            vfs.current_clean_snapshot(alias),
            Some(ReloadedFile {
                rev: FileRev(1),
                text: "saved".into(),
                digest: *blake3::hash(b"saved").as_bytes(),
            })
        );
        Ok(())
    }

    #[test]
    fn explicit_reload_rejects_utf8_binary_without_discarding_local_text() -> Result<(), VfsError> {
        let (dir, vfs) = project("old");
        let id = vfs.main();
        let build = vfs.apply_edit(txn(id, 0, 0..3, "mine"))?;
        let path = dir.path().join("main.typ");
        let files = vfs.subscribe_file_state();
        let builds = vfs.subscribe();
        for bytes in [b"%PDF-1.7\n".as_slice(), b"text\0".as_slice()] {
            fs::write(&path, bytes)?;
            assert!(matches!(
                vfs.reload_from_disk(id),
                Err(VfsError::File(FileError::NotSource))
            ));
            assert_eq!(vfs.revision(id), Some(FileRev(1)));
            assert_eq!(vfs.source(id)?.1.text(), "mine");
            assert!(vfs.is_dirty(id));
            assert!(!vfs.has_conflict(id));
            assert_eq!(vfs.build_id(), build);
            assert!(files.is_empty());
            assert!(builds.is_empty());
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn exhausted_sharing_violation_preserves_save_state_and_allows_retry()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::{os::windows::fs::OpenOptionsExt, time::Duration};

        let (dir, vfs) = project("old");
        let id = vfs.main();
        let path = dir.path().join("main.typ");
        let build = vfs.apply_edit(txn(id, 0, 0..3, "mine"))?;
        let files = vfs.subscribe_file_state();
        let builds = vfs.subscribe();
        let timeout = Duration::from_secs(5);
        for existing_conflict in [false, true] {
            if existing_conflict {
                fs::write(&path, "external")?;
                assert!(matches!(
                    vfs.save_async(id)?.recv_timeout(timeout)?,
                    Err(VfsError::Conflict)
                ));
                assert_eq!(files.try_recv(), Ok(()));
            }
            let conflict = vfs.0.state.lock().records[&id].conflict.clone();
            assert_eq!(conflict.is_some(), existing_conflict);
            let exclusive = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&path)?;
            let expected = FileError::from_io(fs::read(&path).unwrap_err(), &path);
            assert!(matches!(
                vfs.save_async(id)?.recv_timeout(timeout)?,
                Err(VfsError::File(error)) if error == expected
            ));
            assert_eq!(vfs.0.state.lock().records[&id].conflict, conflict);
            assert_eq!(vfs.revision(id), Some(FileRev(1)));
            assert!(vfs.is_dirty(id));
            assert_eq!(vfs.source(id)?.1.text(), "mine");
            assert_eq!(vfs.build_id(), build);
            assert!(files.is_empty());
            assert!(builds.is_empty());
            drop(exclusive);
        }
        fs::write(&path, "old")?;
        assert_eq!(vfs.save_async(id)?.recv_timeout(timeout)??, FileRev(1));
        assert_eq!(fs::read_to_string(path)?, "mine");
        assert!(!vfs.is_dirty(id));
        assert!(!vfs.has_conflict(id));
        assert_eq!(files.try_recv(), Ok(()));
        assert!(builds.is_empty());
        Ok(())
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
