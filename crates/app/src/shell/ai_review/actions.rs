use super::checkpoint::rope_matches;
use super::*;
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    sync::atomic::{AtomicU64, Ordering},
};
use typeditor_editor::view::ReviewHunkAction;

impl Workbench {
    pub(in crate::shell) fn project_ai_tab(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let view = tab.view.clone();
        let editor = view.read(cx);
        let file = self.session.ai_changes.files.get(&tab.path).filter(|file| {
            !file.deleted
                && !tab.conflict
                && if tab.dirty(cx) {
                    editor.applied_diff_hunks() == file.hunks
                        || rope_matches(&editor.snapshot(), &file.current)
                } else {
                    tab.disk == file.stamp
                }
        });
        let jump_ready = self.session.active == Some(TabId::Text(id))
            && self.session.ai_changes.pending_jump.as_ref() == Some(&tab.path)
            && !editor.is_composing(cx)
            && self
                .session
                .project
                .as_ref()
                .is_some_and(|project| project.vfs.revision(id) == Some(editor.revision()));
        if let Some(file) = file {
            if editor.applied_diff_hunks() != file.hunks {
                view.update(cx, |editor, cx| {
                    editor.set_applied_diff(file.hunks.clone(), w, cx)
                });
            }
            let target = file.hunks.first().map(|hunk| hunk.current_utf8.start);
            if jump_ready && target.is_none_or(|byte| self.jump(byte, self.now(), w, cx)) {
                self.session.ai_changes.pending_jump = None;
            }
        } else if !editor.applied_diff_hunks().is_empty() {
            view.update(cx, |editor, cx| editor.set_applied_diff(Vec::new(), w, cx));
        }
    }

    pub(in crate::shell) fn review_hunk_action(
        &mut self,
        view: &Editor,
        action: &ReviewHunkAction,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(tab) = self.session.tabs.iter().find(|tab| tab.view == *view) else {
            return;
        };
        let (id, path) = (tab.id, tab.path.clone());
        match *action {
            ReviewHunkAction::Keep(hunk) => self.keep_ai(Some(&path), Some(hunk), w, cx),
            ReviewHunkAction::Revert(hunk) => {
                let editor = view.read(cx);
                let rev = editor.revision();
                let was_clean = tab.saved.0.checked_add(1) == Some(rev.0);
                // The editor emits Revert only after applying the replacement.
                // Its Committed event may already have queued the review scan.
                let changes = &mut self.session.ai_changes;
                if self.session.project.is_some()
                    && (changes.tracking || changes.request.is_some())
                    && changes.files.contains_key(&path)
                {
                    changes.immediate = true;
                }
                if was_clean
                    && editor.snapshot().len() == 0
                    && let Some(file) = changes.files.get(&path)
                    && file.baseline.is_none()
                    && file.hunks.iter().any(|lease| lease.id == hunk)
                {
                    let edit = DiskRevert {
                        path,
                        current: Some(file.current.clone()),
                        baseline: None,
                    };
                    let tab = OpenRevert {
                        view: view.clone(),
                        id,
                        rev,
                        inline: true,
                    };
                    self.revert_ai_disk(vec![(edit, Some(tab))], w, cx);
                    return;
                }
                self.ai_tab_changed(id, w, cx);
                if was_clean {
                    self.save_ai_revert(view.clone(), id, rev, w, cx);
                }
            }
            ReviewHunkAction::Comment(hunk) => {
                let editor = view.read(cx);
                let Some(hunk) = editor.applied_diff_hunks().iter().find(|h| h.id == hunk) else {
                    return;
                };
                let snapshot = editor.snapshot();
                let Ok(added) = snapshot.try_slice(hunk.current_utf8.clone()) else {
                    return;
                };
                let excerpt = format!(
                    "{} · #{} {:?}\n- {}\n+ {}",
                    self.ai_comment_path(&path).display(),
                    hunk.id,
                    hunk.current_utf8,
                    hunk.baseline_removed,
                    added
                );
                self.begin_ai_diff_comment(self.session.ai_changes.turn, excerpt, w, cx);
            }
        }
    }

    fn ai_comment_path<'a>(&self, path: &'a Path) -> &'a Path {
        self.assistant
            .origin
            .as_deref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path)
    }

    pub(in crate::shell) fn comment_ai_file(&mut self, path: &Path, w: &mut Window, cx: &mut Cx) {
        let Some(file) = self.session.ai_changes.files.get(path) else {
            return;
        };
        let excerpt = format!(
            "{}\n+{} −{}",
            self.ai_comment_path(path).display(),
            file.added,
            file.removed
        );
        self.begin_ai_diff_comment(self.session.ai_changes.turn, excerpt, w, cx);
    }

    pub(in crate::shell) fn revert_ai(&mut self, path: Option<&Path>, w: &mut Window, cx: &mut Cx) {
        if self.ai_review_pending() {
            self.notify_error(K::FileChanged, path.map(name).unwrap_or_default(), cx);
            return;
        }
        let files: Vec<_> = if let Some(path) = path {
            self.session
                .ai_changes
                .files
                .get_key_value(path)
                .into_iter()
                .collect()
        } else {
            self.session.ai_changes.files.iter().collect()
        };
        let files: Vec<_> = files
            .into_iter()
            .map(|(path, file)| {
                let current = (!file.deleted).then(|| file.current.clone());
                (path.clone(), current, file.baseline.clone(), file.stamp)
            })
            .collect();
        let mut disk = Vec::new();
        for (path, current, baseline, stamp) in files {
            let tab = self.session.tabs.iter().find(|tab| tab.path == path);
            if let Some(tab) = tab
                && let Some(current) = &current
                && baseline.is_some()
            {
                let view = tab.view.clone();
                let editor = view.read(cx);
                let id = tab.id;
                let was_clean = !tab.dirty(cx);
                if tab.conflict
                    || editor.is_composing(cx)
                    || !self.session.project.as_ref().is_some_and(|project| {
                        project.vfs.revision(id) == Some(editor.revision())
                            && !project.vfs.has_conflict(id)
                    })
                    || self
                        .session
                        .ai_changes
                        .files
                        .get(&path)
                        .is_none_or(|file| editor.applied_diff_hunks() != file.hunks)
                    || if was_clean {
                        tab.disk != stamp
                    } else {
                        !rope_matches(&editor.snapshot(), current)
                    }
                {
                    self.notify_error(K::FileChanged, name(&path), cx);
                    continue;
                }
                let count = view.update(cx, |editor, cx| editor.revert_all_applied_diff(w, cx));
                if count > 1 && was_clean {
                    let rev = view.read(cx).revision();
                    self.save_ai_revert(view, id, rev, w, cx);
                }
                continue;
            }
            if let Some(tab) = tab
                && (tab.dirty(cx)
                    || tab.view.read(cx).is_composing(cx)
                    || !current
                        .as_deref()
                        .or(baseline.as_deref())
                        .is_some_and(|text| rope_matches(&tab.view.read(cx).snapshot(), text)))
            {
                self.notify_error(K::FileChanged, name(&path), cx);
                continue;
            }
            let open = tab.map(|tab| OpenRevert {
                view: tab.view.clone(),
                id: tab.id,
                rev: tab.view.read(cx).revision(),
                inline: false,
            });
            disk.push((
                DiskRevert {
                    path,
                    current,
                    baseline,
                },
                open,
            ));
        }
        if !disk.is_empty() {
            self.revert_ai_disk(disk, w, cx);
        }
    }

    fn save_ai_revert(&self, view: Editor, id: FileId, rev: FileRev, w: &mut Window, cx: &mut Cx) {
        // The editor's Committed event publishes the new VFS revision first.
        let shell = cx.weak_entity();
        w.defer(cx, move |w, cx| {
            if let Err(error) = shell.update(cx, |s, cx| {
                let editor = view.read(cx);
                if editor.revision() != rev || editor.is_composing(cx) {
                    return;
                }
                let ready = SaveReady {
                    file_id: id,
                    rev,
                    text: editor.snapshot(),
                };
                s.save_ready(&view, &ready, w, cx);
            }) {
                tracing::debug!("AI revert save owner disappeared: {error}");
            }
        });
    }

    fn revert_ai_disk(
        &mut self,
        edits: Vec<(DiskRevert, Option<OpenRevert>)>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(project) = &self.session.project else {
            return;
        };
        let epoch = project.wanted.project_epoch;
        let root = project.root().to_owned();
        let turn = self.session.ai_changes.turn;
        let request = self.session.ai_changes.request;
        let lease = Arc::downgrade(&self.session.ai_changes.lease);
        let staging_lease = lease.clone();
        let (edits, open): (Vec<_>, Vec<_>) = edits.into_iter().unzip();
        work(
            w,
            cx,
            move || {
                edits
                    .into_iter()
                    .map(|edit| {
                        let staged = if staging_lease.strong_count() == 0 {
                            Err(io::ErrorKind::Interrupted.into())
                        } else {
                            edit.stage(&root)
                        };
                        (edit, staged)
                    })
                    .collect::<Vec<_>>()
            },
            move |s, edits, w, cx| {
                if !lease_matches(&lease, &s.session.ai_changes.lease)
                    || s.session.ai_changes.turn != turn
                    || s.session.ai_changes.request != request
                    || s.session
                        .project
                        .as_ref()
                        .is_none_or(|p| p.wanted.project_epoch != epoch)
                {
                    retire(edits, cx);
                    return;
                }
                let mut publish = Vec::new();
                let mut close = Vec::new();
                for ((edit, staged), open) in edits.into_iter().zip(open) {
                    let tab = s.session.tabs.iter().find(|tab| tab.path == edit.path);
                    let same_tab = match (tab, &open) {
                        (None, None) => true,
                        (Some(tab), Some(open)) => open.matches(tab, cx),
                        _ => false,
                    };
                    let same_row = match s.session.ai_changes.files.get(&edit.path) {
                        Some(file) => edit.matches(file),
                        None => open.as_ref().is_some_and(|tab| tab.inline),
                    };
                    if !same_tab || !same_row {
                        s.notify_error(K::FileChanged, name(&edit.path), cx);
                        retire((edit, staged), cx);
                        continue;
                    }
                    let staged = match staged {
                        Ok(staged) => staged,
                        Err(error) => {
                            s.notify_error(K::FileChanged, error, cx);
                            continue;
                        }
                    };
                    let revision = open.as_ref().map(|tab| (tab.id, tab.rev, tab.inline));
                    let remove = if edit.baseline.is_none() { open } else { None };
                    close.push(remove);
                    publish.push((edit, staged, revision));
                }
                let Some(project) = s.session.project.as_mut() else {
                    retire(publish, cx);
                    return;
                };
                if publish.is_empty() {
                    return;
                }
                let publish_lease = lease.clone();
                let task = project.tab_task(cx, move |vfs| {
                    let mut changed = false;
                    let results = publish
                        .into_iter()
                        .map(|(edit, staged, revision)| -> io::Result<()> {
                            let check_current = || {
                                if publish_lease.strong_count() == 0 {
                                    return Err(io::ErrorKind::Interrupted.into());
                                }
                                if revision
                                    .is_some_and(|(id, rev, _)| vfs.revision(id) != Some(rev))
                                {
                                    return Err(io::Error::new(
                                        io::ErrorKind::ResourceBusy,
                                        edit.path.display().to_string(),
                                    ));
                                }
                                Ok(())
                            };
                            edit.publish(vfs.config().root.as_path(), staged, check_current)?;
                            changed = true;
                            if let Some((id, rev, true)) = revision {
                                vfs.discard(id, rev).map_err(io::Error::other)?;
                            }
                            Ok(())
                        })
                        .collect::<Vec<_>>();
                    if changed {
                        vfs.rescan();
                    }
                    (changed, results)
                });
                deliver(w, cx, task, move |s, (changed, results), w, cx| {
                    if !s
                        .session
                        .project
                        .as_ref()
                        .is_some_and(|p| p.wanted.project_epoch == epoch)
                    {
                        return;
                    }
                    for (result, open) in results.into_iter().zip(close) {
                        if let Err(error) = result {
                            s.notify_error(K::FileChanged, error, cx);
                        } else if let Some(open) = open
                            && s.session.tabs.iter().any(|tab| open.matches(tab, cx))
                        {
                            s.remove_tab(open.id, w, cx);
                        }
                    }
                    let changes = &mut s.session.ai_changes;
                    if changed
                        && lease_matches(&lease, &changes.lease)
                        && (changes.tracking || changes.request.is_some())
                    {
                        changes.immediate = true;
                    }
                    s.refresh_file_state(w, cx);
                });
            },
        );
    }
}

struct OpenRevert {
    view: Editor,
    id: FileId,
    rev: FileRev,
    inline: bool,
}

impl OpenRevert {
    fn matches(&self, tab: &Tab, cx: &App) -> bool {
        tab.view == self.view
            && (self.inline || !tab.dirty(cx))
            && self.view.read(cx).revision() == self.rev
            && !self.view.read(cx).is_composing(cx)
    }
}

struct DiskRevert {
    path: PathBuf,
    current: Option<Arc<str>>,
    baseline: Option<Arc<str>>,
}

struct StagedRevert(PathBuf);

struct DiskPlan {
    expected: Option<fs::Metadata>,
    staged: Option<StagedRevert>,
}

impl Drop for StagedRevert {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!("AI revert staging cleanup: {error}");
        }
    }
}

impl DiskRevert {
    fn matches(&self, file: &ChangedFile) -> bool {
        fn same_snapshot(a: Option<&Arc<str>>, b: Option<&Arc<str>>) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
        }
        same_snapshot(file.baseline.as_ref(), self.baseline.as_ref())
            && same_snapshot(
                (!file.deleted).then_some(&file.current),
                self.current.as_ref(),
            )
    }

    fn verify(&self, root: &Path) -> io::Result<Option<fs::Metadata>> {
        let changed =
            || io::Error::new(io::ErrorKind::ResourceBusy, self.path.display().to_string());
        if !self.path.starts_with(root) || project::canonical_or_clean(&self.path)? != self.path {
            return Err(changed());
        }
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && self.current.is_none() => {
                return Ok(None);
            }
            Err(error) => return Err(error),
            Ok(_) => return Err(changed()),
        };
        let expected = self.current.as_ref().ok_or_else(changed)?;
        if metadata.len() != expected.len() as u64 {
            return Err(changed());
        }
        let mut input = BufReader::new(fs::File::open(&self.path)?);
        let mut remaining = expected.as_bytes();
        while !remaining.is_empty() {
            let chunk = input.fill_buf()?;
            if chunk.is_empty() || !remaining.starts_with(chunk) {
                return Err(changed());
            }
            let len = chunk.len();
            remaining = &remaining[len..];
            input.consume(len);
        }
        if !input.fill_buf()?.is_empty()
            || !same_disk_file(&metadata, &input.get_ref().metadata()?)?
            || !same_disk_file(&metadata, &fs::symlink_metadata(&self.path)?)?
        {
            return Err(changed());
        }
        Ok(Some(metadata))
    }

    fn stage(&self, root: &Path) -> io::Result<DiskPlan> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let expected = self.verify(root)?;
        let Some(baseline) = &self.baseline else {
            return Ok(DiskPlan {
                expected,
                staged: None,
            });
        };
        let path = self.path.with_file_name(format!(
            ".typeditor-ai-revert-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = fs::File::create_new(&path)?;
        let staged = StagedRevert(path);
        file.write_all(baseline.as_bytes())?;
        if let Some(metadata) = &expected {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        Ok(DiskPlan {
            expected,
            staged: Some(staged),
        })
    }

    fn publish(
        &self,
        root: &Path,
        plan: DiskPlan,
        check_current: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        retry_disk_publish(|| {
            check_current()?;
            let actual = self.verify(root)?;
            if let (Some(expected), Some(actual)) = (&plan.expected, actual)
                && !same_disk_file(expected, &actual)?
            {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    self.path.display().to_string(),
                ));
            }
            check_current()?;
            match (self.current.is_some(), &plan.staged) {
                (true, Some(staged)) => fs::rename(&staged.0, &self.path),
                (false, Some(staged)) => fs::hard_link(&staged.0, &self.path),
                (true, None) => fs::remove_file(&self.path),
                (false, None) => Ok(()),
            }
        })
    }
}

fn retry_disk_publish(mut attempt: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    #[cfg(windows)]
    for delay_ms in [10, 25, 50] {
        match attempt() {
            // ERROR_ACCESS_DENIED or ERROR_SHARING_VIOLATION.
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            result => return result,
        }
    }
    attempt()
}

pub(super) fn same_disk_file(first: &fs::Metadata, second: &fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if first.dev() != second.dev()
            || first.ino() != second.ino()
            || first.mode() != second.mode()
        {
            return Ok(false);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if first.creation_time() != second.creation_time()
            || first.file_attributes() != second.file_attributes()
        {
            return Ok(false);
        }
    }
    Ok(
        second.is_file()
            && first.len() == second.len()
            && first.modified()? == second.modified()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;
    #[cfg(windows)]
    use std::cell::Cell;

    #[cfg(windows)]
    fn deny_delete(path: &Path) -> io::Result<fs::File> {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_SHARE_READ: u32 = 1;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
    }

    #[cfg(windows)]
    #[::core::prelude::v1::test]
    fn disk_revert_recovers_from_sharing_denied_on_replace_and_remove() -> io::Result<()> {
        let tmp = Temp::new();
        let path = tmp.0.join("review.typ");
        for baseline in [Some("base"), None] {
            fs::write(&path, "agent")?;
            let edit = DiskRevert {
                path: path.clone(),
                current: Some(Arc::from("agent")),
                baseline: baseline.map(Arc::from),
            };
            let plan = edit.stage(&tmp.0)?;
            let lock = Cell::new(Some(deny_delete(&path)?));
            let checks = Cell::new(0);
            edit.publish(&tmp.0, plan, || {
                checks.set(checks.get() + 1);
                // Each attempt checks before verification and before mutation.
                if checks.get() == 3 {
                    assert_eq!(fs::read_to_string(&path)?, "agent");
                    drop(lock.take());
                }
                Ok(())
            })?;
            assert_eq!(checks.get(), 4);
            if let Some(baseline) = baseline {
                assert_eq!(fs::read_to_string(&path)?, baseline);
            } else {
                assert!(!path.exists());
            }
        }
        assert_eq!(fs::read_dir(&tmp.0)?.count(), 0, "orphaned staged file");
        Ok(())
    }

    #[cfg(windows)]
    #[::core::prelude::v1::test]
    fn disk_revert_exhausts_sharing_retries_and_cleans_up() -> io::Result<()> {
        let tmp = Temp::new();
        let path = tmp.0.join("review.typ");
        fs::write(&path, "agent")?;
        let edit = DiskRevert {
            path: path.clone(),
            current: Some(Arc::from("agent")),
            baseline: Some(Arc::from("base")),
        };
        let plan = edit.stage(&tmp.0)?;
        let lock = deny_delete(&path)?;
        let staged = &plan.staged.as_ref().expect("staged baseline").0;
        let expected =
            fs::rename(staged, &path).expect_err("the destination denies delete sharing");
        let checks = Cell::new(0);
        let error = edit
            .publish(&tmp.0, plan, || {
                checks.set(checks.get() + 1);
                Ok(())
            })
            .expect_err("the destination still denies delete sharing");
        assert_eq!(checks.get(), 8);
        assert!(matches!(expected.raw_os_error(), Some(5 | 32)));
        assert_eq!(error.raw_os_error(), expected.raw_os_error());
        drop(lock);
        assert_eq!(fs::read_to_string(&path)?, "agent");
        assert_eq!(fs::read_dir(&tmp.0)?.count(), 1, "orphaned staged file");
        Ok(())
    }

    #[cfg(windows)]
    #[::core::prelude::v1::test]
    fn disk_revert_stops_on_a_disk_edit_between_attempts() -> io::Result<()> {
        let tmp = Temp::new();
        let path = tmp.0.join("review.typ");
        fs::write(&path, "agent")?;
        let edit = DiskRevert {
            path: path.clone(),
            current: Some(Arc::from("agent")),
            baseline: Some(Arc::from("base")),
        };
        let plan = edit.stage(&tmp.0)?;
        let lock = Cell::new(Some(deny_delete(&path)?));
        let checks = Cell::new(0);
        let error = edit
            .publish(&tmp.0, plan, || {
                checks.set(checks.get() + 1);
                if checks.get() == 3 {
                    drop(lock.take());
                    fs::write(&path, "owner")?;
                }
                Ok(())
            })
            .expect_err("the target content changed after staging");
        assert_eq!(checks.get(), 3);
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
        assert_eq!(fs::read_to_string(&path)?, "owner");
        assert_eq!(fs::read_dir(&tmp.0)?.count(), 1, "orphaned staged file");
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn disk_revert_refuses_a_new_external_revision_after_staging() -> io::Result<()> {
        let tmp = Temp::new();
        let path = tmp.0.join("review.typ");
        for (before, after, replacement) in [
            (Some("agent"), Some("base"), "owner"),
            (Some("agent"), None, "owner"),
            (None, Some("base"), "owner"),
        ] {
            if let Some(before) = before {
                fs::write(&path, before)?;
            }
            let edit = DiskRevert {
                path: path.clone(),
                current: before.map(Arc::from),
                baseline: after.map(Arc::from),
            };
            let staged = edit.stage(&tmp.0)?;
            fs::write(&path, replacement)?;
            assert!(edit.publish(&tmp.0, staged, || Ok(())).is_err());
            assert_eq!(fs::read_to_string(&path)?, replacement);
            assert_eq!(fs::read_dir(&tmp.0)?.count(), 1, "orphaned staged file");
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn disk_revert_restores_and_removes_files() -> io::Result<()> {
        let tmp = Temp::new();
        let path = tmp.0.join("review.typ");
        for (before, after) in [
            (None, Some("初稿")),
            (Some("初稿"), Some("原稿")),
            (Some("原稿"), None),
        ] {
            let edit = DiskRevert {
                path: path.clone(),
                current: before.map(Arc::from),
                baseline: after.map(Arc::from),
            };
            let stage = edit.stage(&tmp.0)?;
            edit.publish(&tmp.0, stage, || Ok(()))?;
            if let Some(after) = after {
                assert_eq!(fs::read_to_string(&path)?, after);
            } else {
                assert!(!path.exists());
            }
        }
        assert_eq!(fs::read_dir(&tmp.0)?.count(), 0, "orphaned staged file");
        Ok(())
    }
}
