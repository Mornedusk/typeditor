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
            let (read, _) =
                DiskRead::for_version(inner, old.id, &inner.root(old.id), &inner.assets);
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
