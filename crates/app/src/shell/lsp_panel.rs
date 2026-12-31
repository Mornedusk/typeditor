//! Project-scoped Tinymist transport, journal, navigation and edit transactions.
use super::*;
use build_log::EventTime;
use drawer::Page;
use settings::Label as L;
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
};
use typeditor_core::{
    lsp::{LspClient, apply_text_edits},
    vfs::canonical_root,
};
use typeditor_editor::view::{
    LspEditorEvent, WorkspaceBufferEdit, WorkspaceHistoryAction, WorkspaceHistoryRequest,
};

pub(super) enum LspUpdate {
    Open(PathBuf, Rope),
    Change(PathBuf, Rope),
    Save(PathBuf),
    Close(PathBuf),
    Configure(LspConfig),
    Restart,
}
impl LspUpdate {
    fn send(&self, client: &LspClient) -> Result<(), LspError> {
        match self {
            Self::Open(p, r) => client.open_document(p, r.clone()),
            Self::Change(p, r) => client.change_document(p, r.clone()),
            Self::Save(p) => client.save_document(p),
            Self::Close(p) => client.close_document(p),
            Self::Configure(config) => client.update_config(config.clone()),
            Self::Restart => client.restart(),
        }
    }
}

#[derive(Default)]
pub(super) struct LanguageService {
    history: WorkspaceEditHistory,
    references: Option<Task<()>>,
    stop: Option<crossbeam_channel::Sender<()>>,
    pending: Arc<parking_lot::Mutex<VecDeque<LspUpdate>>>,
}

impl Project {
    // In the common case enqueue synchronously before the editor can issue its next query.
    // After backpressure a single worker preserves save/close ordering and coalesces typing.
    fn enqueue_lsp(&self, doc: LspUpdate, cx: &App) -> Result<(), LspError> {
        let client = self.lsp.as_ref().ok_or(LspError::Stopped)?;
        let mut queue = self.language.pending.lock();
        if !queue.is_empty() {
            if let (Some(LspUpdate::Change(path, rope)), LspUpdate::Change(next, text)) =
                (queue.back_mut(), &doc)
                && path == next
            {
                *rope = text.clone();
                return Ok(());
            }
            queue.push_back(doc);
            return Ok(());
        }
        match doc.send(client) {
            Err(LspError::Busy) => {}
            result => return result,
        }
        queue.push_back(doc);
        let pending = self.language.pending.clone();
        let client = client.clone();
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            loop {
                {
                    let mut queue = pending.lock();
                    while let Some(doc) = queue.front() {
                        if doc.send(&client) == Err(LspError::Busy) {
                            break;
                        }
                        queue.pop_front();
                    }
                    if queue.is_empty() {
                        return;
                    }
                }
                executor.timer(Duration::from_millis(8)).await;
            }
        })
        .detach();
        Ok(())
    }

    pub(super) fn sync_lsp(&self, doc: LspUpdate, cx: &App) {
        let _ = self.enqueue_lsp(doc, cx);
    }

    pub(super) fn bind_lsp(
        &self,
        view: &mut EditorView,
        path: &Path,
        enabled: bool,
        cx: &mut Context<EditorView>,
    ) {
        self.sync_lsp(LspUpdate::Open(path.to_owned(), view.snapshot()), cx);
        view.set_lsp_client(
            self.lsp.clone().filter(|_| enabled),
            Some(path.to_owned()),
            cx,
        );
    }

    pub(super) fn start_lsp(&mut self, config: LspConfig, cx: &mut Cx) {
        let client = LspClient::start(self.root(), config);
        let events = client.subscribe_events();
        typeditor_core::compiler::register_child_pid(client.pid());
        let _ = client.set_main_file(Some(self.root().join(self.main())));
        self.lsp = Some(client.clone());
        let epoch = self.wanted.project_epoch;
        let (stop, shutdown) = crossbeam_channel::bounded::<()>(0);
        self.language.stop = Some(stop);
        let (send, updates) = async_channel::bounded(1);
        let root = self.root().to_owned();
        // Subscribe before reading the initial state. An idle bridge holds no GPUI executor.
        let bridge = std::thread::Builder::new()
            .name("tinymist-journal".into())
            .spawn(move || {
                let mut cursor = 0;
                loop {
                    let entries = client.logs_since(cursor);
                    if let Some(last) = entries.last() {
                        cursor = last.id;
                    }
                    let entries = entries
                        .into_iter()
                        .filter_map(|mut event| {
                            sanitize(&mut event, &root);
                            let at = EventTime::from_epoch_ms(event.timestamp_ms)?;
                            Some(ServiceRecord { event, at })
                        })
                        .collect();
                    if send.send_blocking((client.telemetry(), entries)).is_err() {
                        break;
                    }
                    crossbeam_channel::select! {
                        recv(shutdown) -> _ => break,
                        recv(events) -> result => if result.is_err(){break},
                    }
                }
            });
        if let Err(e) = bridge {
            tracing::warn!("Tinymist journal: {e}");
            return;
        }
        cx.spawn(async move |view, cx| {
            while let Ok((telemetry, entries)) = updates.recv().await {
                if !view
                    .update(cx, |s, cx| {
                        let Some(project) = s
                            .session
                            .project
                            .as_ref()
                            .filter(|p| p.wanted.project_epoch == epoch)
                        else {
                            return false;
                        };
                        // Re-read the live PID after the epoch fence. Queued journal
                        // entries can outlive the process that emitted them.
                        typeditor_core::compiler::register_child_pid(
                            project.lsp.as_ref().and_then(LspClient::pid),
                        );
                        let drawer = &mut s.session.drawer;
                        drawer.service.update(
                            telemetry,
                            entries,
                            &drawer.scroll[Page::Lsp as usize],
                        );
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Workbench {
    pub(super) fn bilingual(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.settings.english { en } else { zh }
    }
    pub(super) fn lsp_status(&self) -> LspStatus {
        self.session
            .project
            .as_ref()
            .and_then(|p| p.lsp.as_ref())
            .map_or(LspStatus::Stopped, LspClient::status)
    }
    pub(super) fn lsp_settings_changed(
        &mut self,
        change: &settings::LspSettingsChanged,
        cx: &mut Cx,
    ) {
        match change {
            settings::LspSettingsChanged::Restart => self.restart_lsp(cx),
            settings::LspSettingsChanged::Configure(config) => {
                let Some(project) = &self.session.project else {
                    return;
                };
                if let Err(e) = project.enqueue_lsp(LspUpdate::Configure(config.clone()), cx) {
                    self.lsp_notice(e.to_string(), cx);
                    return;
                }
                self.refresh_lsp_bindings(config.enabled, cx);
            }
        }
    }
    // Fence requests and refresh hints even if only the executable changed.
    // The client retains open snapshots while disabled.
    fn refresh_lsp_bindings(&self, enabled: bool, cx: &mut Cx) {
        let Some(project) = &self.session.project else {
            return;
        };
        for tab in &self.session.tabs {
            tab.view.update(cx, |view, cx| {
                view.set_lsp_client(
                    project.lsp.clone().filter(|_| enabled),
                    Some(tab.path.clone()),
                    cx,
                );
            });
        }
    }
    pub(super) fn restart_lsp(&mut self, cx: &mut Cx) {
        let Some(project) = &self.session.project else {
            return;
        };
        if !self.settings.lsp_enabled || self.session.drawer.service.restarting {
            return;
        }
        match project.enqueue_lsp(LspUpdate::Restart, cx) {
            Ok(()) => {
                self.session.drawer.service.restarting = true;
                self.refresh_lsp_bindings(true, cx);
                cx.notify();
            }
            Err(e) => self.lsp_notice(e.to_string(), cx),
        }
    }
    fn lsp_notice(&mut self, msg: String, cx: &mut Cx) {
        self.session.drawer.service.notice = Some(msg.chars().take(220).collect());
        self.overlay.notice = Some(K::Error);
        cx.notify()
    }
    pub(super) fn lsp_editor_event(
        &mut self,
        view: &Editor,
        event: &LspEditorEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !self.session.tabs.iter().any(|t| &t.view == view) {
            return;
        }
        match event {
            LspEditorEvent::NavigateLocation(loc) => self.navigate_lsp(loc, w, cx),
            LspEditorEvent::ReferencesReady { symbol, locations } => {
                let Some(p) = &mut self.session.project else {
                    return;
                };
                let build = p.vfs.build_id();
                let symbol = symbol.clone();
                let targets = locations.clone();
                // Resolving and grouping large reference sets belongs off the UI
                // thread. Replacing this task cancels delivery of older results.
                let task =
                    cx.background_spawn(async move { References::new(symbol, targets, build) });
                p.language.references = Some(cx.spawn_in(w, async move |this, cx| {
                    let refs = task.await;
                    let _ = this.update(cx, |s, cx| {
                        if s.session.project.as_ref().map(|p| p.vfs.build_id()) != Some(build) {
                            return;
                        }
                        s.session.drawer.references = refs;
                        s.session.drawer.scroll[Page::References as usize] =
                            UniformListScrollHandle::new();
                        cx.notify();
                    });
                }));
                self.session.drawer.references = References::default();
                self.show_page(Page::References, w, cx);
                if let [single] = locations.as_slice() {
                    self.navigate_lsp(single, w, cx)
                }
            }
            LspEditorEvent::ApplyWorkspaceEdit { title, edit } => {
                self.workspace_edit(title.clone(), edit.clone(), w, cx)
            }
            LspEditorEvent::LspNotice(msg) => self.lsp_notice(msg.clone(), cx),
        }
    }
}

// Core validates optional LSP versions while decoding. Here we fence the later
// disk and UI commit against tab switches, concurrent editing and project swaps.
struct BufferEdit {
    id: FileId,
    revision: FileRev,
    range: std::ops::Range<usize>,
    replacement: Arc<str>,
}

const HISTORY_BYTES: usize = 8 * 1024 * 1024;

struct Delta {
    start: usize,
    old: Box<str>,
    new: Box<str>,
}

struct HistoryFile {
    path: PathBuf,
    pre: [u8; 32],
    post: [u8; 32],
    committed: Option<(FileId, FileRev)>,
    deltas: Box<[Delta]>,
}

impl HistoryFile {
    fn bytes(&self) -> usize {
        self.deltas
            .iter()
            .map(|d| d.old.len() + d.new.len() + size_of::<Delta>())
            .sum::<usize>()
            + size_of::<Self>()
            + self.path.as_os_str().len()
    }

    // Ranges were validated against the original buffer by apply_text_edits.
    // Match its stable ordering, including multiple inserts at a single offset.
    fn deltas(before: &str, mut edits: Vec<LspTextEdit>) -> Box<[Delta]> {
        edits.sort_by_key(|e| (e.range_utf8.start, e.range_utf8.end));
        edits
            .into_iter()
            .filter_map(|e| {
                let old = &before[e.range_utf8.clone()];
                let new = e.new_text.as_str();
                if old == new {
                    return None;
                }
                let prefix = old.floor_char_boundary(
                    old.bytes()
                        .zip(new.bytes())
                        .take_while(|(a, b)| a == b)
                        .count(),
                );
                let suffix = old[prefix..]
                    .bytes()
                    .rev()
                    .zip(new[prefix..].bytes().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                let end = old.ceil_char_boundary(old.len() - suffix);
                Some(Delta {
                    start: e.range_utf8.start + prefix,
                    old: old[prefix..end].into(),
                    new: new[prefix..new.len() - (old.len() - end)].into(),
                })
            })
            .collect()
    }

    fn replay(&self, undo: bool) -> LspFileTextEdit {
        let mut shift = 0isize;
        let edits = self
            .deltas
            .iter()
            .map(|d| {
                let (start, from, to) = if undo {
                    let start = d.start.wrapping_add_signed(shift);
                    shift += d.new.len() as isize - d.old.len() as isize;
                    (start, &d.new, &d.old)
                } else {
                    (d.start, &d.old, &d.new)
                };
                LspTextEdit {
                    range_utf8: start..start + from.len(),
                    new_text: to.to_string(),
                }
            })
            .collect();
        LspFileTextEdit {
            path: self.path.clone(),
            base_digest: Some(if undo { self.post } else { self.pre }),
            version: None,
            edits,
        }
    }
}

struct WorkspaceEntry {
    id: u64,
    files: Vec<HistoryFile>,
    bytes: usize,
}

#[derive(Default)]
struct WorkspaceEditHistory {
    next: u64,
    undo: VecDeque<Arc<WorkspaceEntry>>,
    redo: Vec<Arc<WorkspaceEntry>>,
    busy: bool,
    pending: VecDeque<(String, WorkspaceOperation)>,
}

impl WorkspaceEditHistory {
    fn top(&self, undo: bool) -> Option<&Arc<WorkspaceEntry>> {
        if undo {
            self.undo.back()
        } else {
            self.redo.last()
        }
    }

    // Moving between stacks never duplicates deltas or increases the total.
    fn commit(&mut self, action: WorkspaceHistoryAction, tx: &mut Transaction, cx: &mut Cx) {
        use WorkspaceHistoryAction::*;
        match action {
            Local => {}
            Record(_) if tx.history.is_empty() => {}
            Record(id) => {
                let files = std::mem::take(&mut tx.history);
                retire(std::mem::take(&mut self.redo), cx);
                let bytes = tx.history_bytes;
                self.undo
                    .push_back(Arc::new(WorkspaceEntry { id, files, bytes }));
                let mut total: usize = self.undo.iter().map(|e| e.bytes).sum();
                while self.undo.len() > 32 || total > HISTORY_BYTES {
                    if let Some(old) = self.undo.pop_front() {
                        total -= old.bytes;
                        retire(old, cx);
                    }
                }
            }
            Undo(_) => {
                if let Some(entry) = self.undo.pop_back() {
                    self.redo.push(entry);
                }
            }
            Redo(_) => {
                if let Some(entry) = self.redo.pop() {
                    self.undo.push_back(entry);
                }
            }
        }
    }
}

enum WorkspaceOperation {
    Apply(LspWorkspaceEdit),
    Replay {
        entry: Arc<WorkspaceEntry>,
        undo: bool,
        active: PathBuf,
    },
}

struct StagedFile(PathBuf);
impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
impl StagedFile {
    fn write(path: &Path, text: &str, permissions: fs::Permissions) -> io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = path.with_file_name(format!(
            ".typeditor-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = fs::File::create_new(&path)?;
        let staged = Self(path);
        f.write_all(text.as_bytes())?;
        f.set_permissions(permissions)?;
        f.sync_all()?;
        Ok(staged)
    }
}
struct DiskEdit {
    path: PathBuf,
    before: Arc<str>,
    after: Arc<str>,
    next: StagedFile,
    backup: StagedFile,
    written: bool,
}
impl Drop for DiskEdit {
    fn drop(&mut self) {
        if self.written
            && fs::read_to_string(&self.path).as_deref().ok() == Some(self.after.as_ref())
            && let Err(error) = fs::rename(&self.backup.0, &self.path)
        {
            tracing::error!("Workspace rollback: {error}");
        }
    }
}
#[derive(Default)]
struct Transaction {
    buffers: Vec<BufferEdit>,
    files: Vec<DiskEdit>,
    history: Vec<HistoryFile>,
    history_bytes: usize,
}
type OpenBuffers = HashMap<PathBuf, (FileId, FileRev, Rope)>;
impl Transaction {
    fn stage(
        root: &Path,
        open: OpenBuffers,
        edit: LspWorkspaceEdit,
        record: bool,
    ) -> io::Result<Self> {
        let root = canonical_root(root)?;
        let mut buffers = HashMap::new();
        for (path, buffer) in open {
            if let Ok(path) = canonical_root(&path)
                && buffers.insert(path, buffer).is_some()
            {
                return Err(io::Error::other("Ambiguous editor path"));
            }
        }
        let mut seen = HashSet::new();
        let mut transaction = Self::default();
        let mut pending = Vec::new();
        for change in edit.changes {
            if !change.path.is_absolute() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let path = canonical_root(&change.path)?;
            if !path.starts_with(&root) || !seen.insert(path.clone()) || !path.is_file() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let open = buffers.remove(&path);
            let (bytes, permissions) = if let Some((_, _, rope)) = &open {
                (rope.to_string().into_bytes(), None)
            } else {
                if change.version.is_some() {
                    return Err(io::ErrorKind::ResourceBusy.into());
                }
                (fs::read(&path)?, Some(path.metadata()?.permissions()))
            };
            let digest = *blake3::hash(&bytes).as_bytes();
            if change.base_digest.is_some_and(|base| base != digest) {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            let before: Arc<str> = String::from_utf8(bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                .into();
            let after: Arc<str> = apply_text_edits(&before, &change.edits)
                .map_err(io::Error::other)?
                .into();
            if before == after {
                continue;
            }
            let start = change
                .edits
                .iter()
                .map(|e| e.range_utf8.start)
                .min()
                .unwrap_or(0);
            let end = change
                .edits
                .iter()
                .map(|e| e.range_utf8.end)
                .max()
                .unwrap_or(0);
            let suffix = before.len() - end;
            let committed = if let Some((id, revision, _)) = open {
                let next = revision
                    .0
                    .checked_add(1)
                    .ok_or(io::ErrorKind::InvalidData)?;
                transaction.buffers.push(BufferEdit {
                    id,
                    revision,
                    range: start..end,
                    replacement: after[start..after.len() - suffix].into(),
                });
                Some((id, FileRev(next)))
            } else {
                None
            };
            if let Some(permissions) = permissions {
                if permissions.readonly() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                pending.push((path.clone(), before.clone(), after.clone(), permissions));
            }
            if record {
                let file = HistoryFile {
                    path,
                    pre: digest,
                    post: blake3::hash(after.as_bytes()).into(),
                    committed,
                    deltas: HistoryFile::deltas(&before, change.edits),
                };
                transaction.history_bytes += file.bytes();
                // Fail before staging disk writes or creating editor undo markers.
                if transaction.history_bytes > HISTORY_BYTES {
                    return Err(io::Error::other(
                        "Workspace edit exceeds the 8 MiB undo budget",
                    ));
                }
                transaction.history.push(file);
            }
        }
        // No temporary files until every decoded snapshot and range has passed.
        for (path, before, after, permissions) in pending {
            transaction.files.push(DiskEdit {
                backup: StagedFile::write(&path, &before, permissions.clone())?,
                next: StagedFile::write(&path, &after, permissions)?,
                path,
                before,
                after,
                written: false,
            });
        }
        Ok(transaction)
    }
    fn publish(mut self) -> io::Result<Self> {
        for item in &mut self.files {
            if canonical_root(&item.path)? != item.path
                || fs::read_to_string(&item.path)? != item.before.as_ref()
            {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            fs::rename(&item.next.0, &item.path)?;
            item.written = true;
        }
        Ok(self)
    }
}
impl Workbench {
    fn workspace_changed(&mut self, cx: &mut Cx) {
        self.session.drawer.service.notice = Some(self.t(K::WorkspaceChanged));
        self.overlay.notice = Some(K::WorkspaceChanged);
        cx.notify();
    }

    fn workspace_edit(
        &mut self,
        title: String,
        edit: LspWorkspaceEdit,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.run_workspace_operation(title, WorkspaceOperation::Apply(edit), w, cx);
    }

    pub(super) fn workspace_history_request(
        &mut self,
        view: &Editor,
        request: &WorkspaceHistoryRequest,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(tab) = self.active().filter(|t| &t.view == view) else {
            return;
        };
        let Some(entry) = self
            .session
            .project
            .as_ref()
            .and_then(|p| p.language.history.top(request.undo))
            .cloned()
        else {
            return;
        };
        if request.transaction.is_some_and(|id| id != entry.id) {
            self.workspace_changed(cx);
            return;
        }
        let active = tab.path.clone();
        let title = if request.undo {
            self.bilingual("撤销", "Undo")
        } else {
            self.bilingual("重做", "Redo")
        };
        self.run_workspace_operation(
            title.into(),
            WorkspaceOperation::Replay {
                entry,
                undo: request.undo,
                active,
            },
            w,
            cx,
        );
    }

    fn run_workspace_operation(
        &mut self,
        title: String,
        operation: WorkspaceOperation,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        use WorkspaceHistoryAction::*;
        let Some(p) = &mut self.session.project else {
            return;
        };
        let history = &mut p.language.history;
        if history.busy {
            history.pending.push_back((title, operation));
            return;
        }
        history.busy = true;
        let action = match &operation {
            WorkspaceOperation::Apply(edit) if edit.changes.len() > 1 => {
                history.next += 1;
                Record(history.next)
            }
            WorkspaceOperation::Apply(_) => Local,
            WorkspaceOperation::Replay {
                entry, undo: true, ..
            } => Undo(entry.id),
            WorkspaceOperation::Replay {
                entry, undo: false, ..
            } => Redo(entry.id),
        };
        let epoch = p.wanted.project_epoch;
        let open: OpenBuffers = self
            .session
            .tabs
            .iter()
            .map(|t| {
                (
                    t.path.clone(),
                    (t.id, t.view.read(cx).revision(), t.view.read(cx).snapshot()),
                )
            })
            .collect();
        let ids: Vec<_> = self
            .session
            .tabs
            .iter()
            .map(|t| t.view.entity_id())
            .collect();
        let still_current = match &operation {
            WorkspaceOperation::Replay { entry, undo, .. } => history
                .top(*undo)
                .is_some_and(|top| Arc::ptr_eq(top, entry)),
            WorkspaceOperation::Apply(_) => true,
        };
        let task = p.tab_task(cx, move |vfs| {
            if !still_current {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            let edit = match operation {
                WorkspaceOperation::Apply(edit) => edit,
                WorkspaceOperation::Replay {
                    entry,
                    undo,
                    active,
                } => {
                    let Some((id, rev, _)) = open.get(&active) else {
                        return Ok(None);
                    };
                    let active = canonical_root(&active)?;
                    if !entry.files.iter().any(|f| f.path == active) {
                        return Ok(None);
                    }
                    // A matching marker/revision identifies the normal path.
                    // Reopened tabs and local undo may have a different rev.
                    // Both cases still go through full digest verification.
                    for file in &entry.files {
                        if canonical_root(&file.path)? != file.path
                            || (undo && file.committed == Some((*id, *rev)) && file.path != active)
                        {
                            return Err(io::ErrorKind::ResourceBusy.into());
                        }
                    }
                    LspWorkspaceEdit {
                        changes: entry.files.iter().map(|file| file.replay(undo)).collect(),
                    }
                }
            };
            let tx =
                Transaction::stage(&vfs.config().root, open, edit, matches!(action, Record(_)))?;
            if tx
                .buffers
                .iter()
                .any(|b| vfs.has_conflict(b.id) || vfs.revision(b.id) != Some(b.revision))
            {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            tx.publish().map(Some)
        });
        deliver(w, cx, task, move |s, result, w, cx| {
            let Some(p) = s
                .session
                .project
                .as_mut()
                .filter(|p| p.wanted.project_epoch == epoch)
            else {
                retire(result, cx);
                return;
            };
            // Run queued work after Committed events have updated the VFS.
            // Never carry a queued operation across a project switch.
            p.language.history.busy = false;
            if let Some((title, operation)) = p.language.history.pending.pop_front() {
                let weak = cx.weak_entity();
                w.defer(cx, move |w, cx| {
                    let _ = weak.update(cx, |s, cx| {
                        if s.session
                            .project
                            .as_ref()
                            .is_some_and(|p| p.wanted.project_epoch == epoch)
                        {
                            s.run_workspace_operation(title, operation, w, cx);
                        }
                    });
                });
            }
            let mut tx = match result {
                Ok(Some(tx)) => tx,
                Ok(None) => return,
                Err(e) if e.kind() == io::ErrorKind::ResourceBusy => {
                    s.workspace_changed(cx);
                    return;
                }
                Err(e) => {
                    s.lsp_notice(format!("{title} · {} ({e})", s.t(K::SaveFailed)), cx);
                    return;
                }
            };
            let views: Option<Vec<_>> = tx
                .buffers
                .iter()
                .map(|edit| {
                    s.session
                        .tabs
                        .iter()
                        .find(|t| {
                            t.id == edit.id
                                && !t.conflict
                                && !t.view.read(cx).is_composing(cx)
                                && t.view.read(cx).revision() == edit.revision
                                && p.vfs.revision(t.id) == Some(edit.revision)
                                && !p.vfs.has_conflict(t.id)
                        })
                        .map(|t| WorkspaceBufferEdit {
                            view: t.view.clone(),
                            range: edit.range.clone(),
                            replacement: edit.replacement.clone(),
                        })
                })
                .collect();
            let Some(views) =
                views.filter(|_| s.session.tabs.iter().map(|t| t.view.entity_id()).eq(ids))
            else {
                retire(tx, cx);
                s.workspace_changed(cx);
                return;
            };
            if !EditorView::apply_workspace_edits(views, action, cx) {
                retire(tx, cx);
                s.workspace_changed(cx);
                return;
            }
            p.language.history.commit(action, &mut tx, cx);
            for file in &mut tx.files {
                file.written = false;
            }
            retire(tx, cx);
            s.focus_editor(w, cx);
            cx.notify()
        });
    }
}

// Retain protocol metadata only. Server logMessage, stderr and error strings
// are free-form, potentially containing document text or environment values.
fn sanitize(e: &mut LspLogEntry, root: &Path) {
    use LspLogLevel::*;
    match e.level {
        Request | Notification
            if Path::new(&e.detail).is_absolute()
                && (e.method.starts_with("textDocument/") || e.method == "setMain") =>
        {
            let path = Path::new(&e.detail);
            e.detail = path
                .strip_prefix(root)
                .map_or_else(|_| name(path), |p| p.display().to_string());
        }
        Lifecycle | Response => {}
        Warning | Error
            if matches!(
                e.detail.as_str(),
                "Request cancelled or superseded"
                    | "Tinymist request timed out"
                    | "Tinymist queue full"
                    | "Tinymist stopped"
                    | "Invalid document position or range"
            ) => {}
        Notification if e.method == "workspace/didChangeConfiguration" => {}
        _ => e.detail = "[redacted]".into(),
    }
}
/// Keep a single narrow glyph column. Speech and support logs use full names.
fn level(level: LspLogLevel) -> (&'static str, &'static str) {
    match level {
        LspLogLevel::Lifecycle => ("◆", "LIFECYCLE"),
        LspLogLevel::Request => ("→", "REQUEST"),
        LspLogLevel::Response => ("←", "RESPONSE"),
        LspLogLevel::Notification => ("i", "NOTIFICATION"),
        LspLogLevel::Warning => ("!", "WARNING"),
        LspLogLevel::Error => ("×", "ERROR"),
    }
}

struct ServiceRecord {
    event: LspLogEntry,
    at: EventTime,
}

fn latency(e: &LspLogEntry) -> String {
    e.elapsed_ms
        .map_or_else(String::new, |v| format!("{v:.1} ms"))
}
impl ServiceRecord {
    fn line(&self) -> String {
        let e = &self.event;
        format!(
            "{} {} {} {} {}",
            self.at.full(),
            level(e.level).1,
            e.method,
            e.detail,
            latency(e)
        )
    }
}

fn service_log(entries: &[Arc<ServiceRecord>], exported: EventTime) -> String {
    use std::fmt::Write as _;
    let mut text = format!("Typeditor Tinymist Log\nExported: {}\n\n", exported.full());
    for record in entries {
        let _ = writeln!(text, "{}", record.line());
    }
    text
}

#[derive(Default)]
pub(super) struct Console {
    telemetry: LspTelemetry,
    entries: VecDeque<Arc<ServiceRecord>>,
    issues: VecDeque<Arc<ServiceRecord>>,
    filtered: bool,
    selected: Option<u64>,
    unread: usize,
    restarting: bool,
    pub(super) notice: Option<String>,
}
impl Console {
    pub(super) fn len(&self) -> usize {
        self.visible().len()
    }
    fn visible(&self) -> &VecDeque<Arc<ServiceRecord>> {
        if self.filtered {
            &self.issues
        } else {
            &self.entries
        }
    }
    fn update(
        &mut self,
        t: LspTelemetry,
        entries: Vec<ServiceRecord>,
        scroll: &UniformListScrollHandle,
    ) {
        if entries.iter().any(|e| e.event.method == "restart") {
            self.restarting = false
        }
        self.telemetry = t;
        let mut added = 0;
        let before = self.len();
        for entry in entries {
            let issue = matches!(entry.event.level, LspLogLevel::Warning | LspLogLevel::Error);
            let entry = Arc::new(entry);
            if issue {
                self.issues.push_back(entry.clone())
            }
            added += usize::from(!self.filtered || issue);
            self.entries.push_back(entry);
            if self.entries.len() > 1000
                && let Some(old) = self.entries.pop_front()
            {
                if self
                    .issues
                    .front()
                    .is_some_and(|e| e.event.id == old.event.id)
                {
                    self.issues.pop_front();
                }
                if self.selected == Some(old.event.id) {
                    self.selected = None
                }
            }
        }
        if scroll.is_scrolled_to_end() != Some(false) {
            scroll.scroll_to_bottom();
            self.unread = 0;
        } else {
            self.unread += added;
            let removed = before + added - self.len();
            if removed > 0 {
                let handle = &scroll.0.borrow().base_handle;
                let mut offset = handle.offset();
                offset.y = (offset.y + px(24. * removed as f32)).min(px(0.));
                handle.set_offset(offset);
            }
        }
    }
}
impl Workbench {
    pub(super) fn language_label(&self, status: &LspStatus) -> String {
        match status {
            LspStatus::Ready { version } => {
                format!("{} · Tinymist v{version}", self.bilingual("就绪", "Ready"))
            }
            LspStatus::Starting => self.bilingual("启动中", "Starting").into(),
            LspStatus::Stopped => self.bilingual("已停止", "Stopped").into(),
            LspStatus::Failed { message } => {
                format!("{} · {message}", self.bilingual("失败", "Failed"))
            }
            LspStatus::Unavailable { reason } => {
                format!("{} · {reason}", self.bilingual("不可用", "Unavailable"))
            }
        }
    }
    pub(super) fn lsp_actions(&self, cx: &mut Cx) -> Div {
        let active = self.session.drawer.service.filtered;
        row()
            .gap(px(2.))
            .child(
                self.tool_toggle(
                    "filter-lsp",
                    active,
                    self.ui().bg_sidebar,
                    cx,
                    Some(|s: &mut Self, _: &mut Window, cx: &mut Cx| {
                        let d = &mut s.session.drawer;
                        d.service.filtered = !d.service.filtered;
                        d.service.selected = None;
                        d.service.unread = 0;
                        d.scroll[Page::Lsp as usize].scroll_to_bottom();
                        cx.notify()
                    }),
                )
                .size(px(24.))
                .p_0()
                .icon_hint(self.settings.label(L::LogIssues))
                .child(chrome::icon("warning", 14., self.ui().text_secondary)),
            )
            .children(
                [(L::CopyLog, "copy"), (L::ExportLog, "export")].map(|(key, glyph)| {
                    self.icon_button(
                        ("lsp", key as usize),
                        glyph,
                        self.settings.label(key),
                        false,
                        cx,
                        move |s, w, cx| s.share_service(key == L::ExportLog, w, cx),
                    )
                }),
            )
            .child(self.icon_button(
                "clear-lsp",
                "clear-log",
                self.t(K::ClearLog),
                false,
                cx,
                |s, _, cx| {
                    let c = &mut s.session.drawer.service;
                    c.entries.clear();
                    c.issues.clear();
                    c.selected = None;
                    c.unread = 0;
                    cx.notify()
                },
            ))
    }
    fn share_service(&self, export: bool, w: &Window, cx: &mut Cx) {
        let c = &self.session.drawer.service;
        let entries: Vec<_> = c
            .visible()
            .iter()
            .filter(|e| c.selected.is_none_or(|id| id == e.event.id))
            .cloned()
            .collect();
        if entries.is_empty() {
            return;
        }
        let title = self.settings.label(L::ExportLog);
        work(
            w,
            cx,
            move || -> io::Result<Option<String>> {
                let text = service_log(&entries, EventTime::now());
                if !export {
                    return Ok(Some(text));
                }
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("LOG", &["log"])
                    .set_file_name("tinymist.log")
                    .save_file()
                {
                    if !path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("log"))
                    {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    fs::write(path, text)?;
                }
                Ok(None)
            },
            |s, result, _, cx| match result {
                Ok(Some(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Ok(None) => {}
                Err(e) => s.notify_error(K::SaveFailed, e, cx),
            },
        )
    }
    pub(super) fn lsp_summary(&self, cx: &mut Cx) -> Div {
        let console = &self.session.drawer.service;
        let t = &console.telemetry;
        let status = self.language_label(&t.status);
        let pid = t.pid.map_or_else(|| "—".into(), |p| p.to_string());
        let main = t.main_file.as_deref().map_or_else(|| "—".into(), name);
        let info = format!(
            "{} {}   OK {}   ERR {}",
            self.bilingual("文档", "Docs"),
            t.open_documents,
            t.requests_completed,
            t.requests_failed
        );
        let compact = self.layout.grid.center < 680.;
        let color = chrome::Signal::language(&t.status)
            .map_or(self.ui().text_muted, |s| s.color(self.theme));
        let enabled =
            self.settings.lsp_enabled && t.status != LspStatus::Starting && !console.restarting;
        let restart = self.bilingual("重启 Tinymist", "Restart Tinymist");
        let pid = div()
            .debug_selector(|| "lsp-pid".into())
            .flex_shrink_0()
            .text_color(rgb(self.ui().text_secondary))
            .child(format!("PID {pid}"));
        let details = div()
            .debug_selector(|| "lsp-counts".into())
            .min_w_0()
            .truncate()
            .text_color(rgb(self.ui().text_secondary))
            .child(info);
        let mut pid = Some(pid);
        let mut bar = row()
            .gap(px(12.))
            .h(px(34.))
            .flex_shrink_0()
            .child(
                div()
                    .size(px(6.))
                    .rounded(px(3.))
                    .flex_shrink_0()
                    .bg(rgb(color)),
            )
            .child(
                div()
                    .id("service-status")
                    .debug_selector(|| "lsp-status".into())
                    .min_w_0()
                    .truncate()
                    .child(status.clone())
                    .tooltip(move |w, cx| Tooltip::new(status.clone()).build(w, cx)),
            )
            .when(!compact, |bar| bar.children(pid.take()))
            .child(
                div()
                    .debug_selector(|| "lsp-main".into())
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis_middle()
                    .overflow_hidden()
                    .child(main),
            )
            .when(console.unread > 0, |bar| {
                bar.child(
                    self.action(
                        "lsp-unread",
                        format!("↓ {}", console.unread),
                        false,
                        cx,
                        |s, _, cx| {
                            let d = &mut s.session.drawer;
                            d.service.unread = 0;
                            d.scroll[Page::Lsp as usize].scroll_to_bottom();
                            cx.notify()
                        },
                    )
                    .h(px(24.)),
                )
            });
        let mut details = Some(details);
        if !compact {
            bar = bar.children(details.take())
        }
        bar = bar.child(
            self.tool_toggle(
                "restart-lsp",
                false,
                self.ui().bg_sidebar,
                cx,
                enabled.then_some(|s: &mut Self, _: &mut Window, cx: &mut Cx| s.restart_lsp(cx)),
            )
            .debug_selector(|| "restart-lsp".into())
            .size(px(26.))
            .p_0()
            .icon_hint(restart)
            .child(chrome::icon("retry", 14., self.ui().text_secondary)),
        );
        col()
            .debug_selector(|| "lsp-summary".into())
            .text_size(px(12.))
            .px(px(12.))
            .h(px(if compact { 58. } else { 34. }))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(self.ui().border_subtle))
            .child(bar)
            .when_some(details, |d, counts| {
                d.child(row().gap(px(12.)).children(pid).child(counts))
            })
    }
    pub(super) fn lsp_row(&self, i: usize, base: Stateful<Div>, cx: &mut Cx) -> Option<AnyElement> {
        let c = &self.session.drawer.service;
        let record = c.visible().get(i)?;
        let e = &record.event;
        let id = e.id;
        let selected = c.selected == Some(id);
        let palette = self.theme.mode().surfaces();
        let color = match e.level {
            LspLogLevel::Error => palette.crimson,
            LspLogLevel::Warning => palette.amber,
            LspLogLevel::Response => palette.emerald,
            _ => palette.neutral,
        };
        let hint = record.line();
        let compact = self.layout.grid.center < 570.;
        let time = record.at.clock();
        let (tag, _) = level(e.level);
        Some(
            base.when(i + 1 == c.len(), |row| {
                row.debug_selector(|| "lsp-tail".into())
            })
            .map(|d| keyboard_focus(d, self.theme.mode()))
            .tab_index(0)
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .aria_label(hint.clone())
            .cursor_pointer()
            .text_size(px(12.))
            .font_family("monospace")
            .gap(px(8.))
            .when(selected, |d| {
                d.bg(rgb(self.theme.active_surface(self.ui().bg_sidebar)))
            })
            .child(
                div()
                    .debug_selector(move || format!("lsp-clock-{i}"))
                    .min_w(px(96.))
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .text_color(rgb(self.ui().text_muted))
                    .child(time),
            )
            .child(
                div()
                    .text_color(rgb(color))
                    .font_weight(FontWeight::SEMIBOLD)
                    .debug_selector(move || format!("lsp-level-{i}"))
                    .w(px(20.))
                    .text_center()
                    .flex_shrink_0()
                    .child(tag),
            )
            .child(
                div()
                    .min_w_0()
                    .w(px(if compact { 92. } else { 168. }))
                    .truncate()
                    .child(e.method.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(self.ui().text_secondary))
                    .child(e.detail.clone()),
            )
            .child(div().flex_shrink_0().mr(px(10.)).child(latency(e)))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, _, cx| {
                let c = &mut s.session.drawer.service;
                c.selected = (c.selected != Some(id)).then_some(id);
                cx.notify()
            }))
            .into_any_element(),
        )
    }
}

#[derive(Default)]
pub(super) struct References {
    symbol: String,
    build: Option<BuildId>,
    locations: Vec<LspLocation>,
    groups: Vec<std::ops::Range<usize>>,
    rows: Vec<Reference>,
    collapsed: HashSet<usize>,
    selected: Option<usize>,
    gutter: f32,
}
#[derive(Clone, Copy)]
enum Reference {
    Group(usize),
    Hit(usize),
}
impl References {
    fn new(symbol: String, mut locations: Vec<LspLocation>, build: BuildId) -> Self {
        let mut paths = HashMap::new();
        for loc in &mut locations {
            if loc.path.is_absolute() {
                let path = paths.entry(loc.path.clone()).or_insert_with(|| {
                    project::canonical_or_clean(&loc.path).unwrap_or_else(|_| loc.path.clone())
                });
                loc.path.clone_from(path);
            }
        }
        locations.sort_by(|a, b| (&a.path, a.range_utf8.start).cmp(&(&b.path, b.range_utf8.start)));
        let mut refs = Self {
            symbol,
            build: Some(build),
            locations,
            ..Self::default()
        };
        let mut start = 0;
        for group in refs.locations.chunk_by(|a, b| a.path == b.path) {
            refs.groups.push(start..start + group.len());
            start += group.len();
        }
        refs.gutter = refs
            .locations
            .iter()
            .map(|l| format!("{}:{}", l.line_1based, l.col_1based).len())
            .max()
            .unwrap_or(0) as f32
            * 8.;
        refs.rebuild();
        refs
    }
    fn rebuild(&mut self) {
        self.rows.clear();
        for (i, group) in self.groups.iter().enumerate() {
            self.rows.push(Reference::Group(i));
            if !self.collapsed.contains(&i) {
                self.rows.extend(group.clone().map(Reference::Hit))
            }
        }
    }
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }
}
impl Workbench {
    pub(super) fn references_summary(&self) -> Div {
        let refs = &self.session.drawer.references;
        let n = refs.locations.len();
        let m = refs.groups.len();
        let summary = if self.settings.english {
            format!("{n} references in {m} files")
        } else {
            format!("{n} 处引用，{m} 个文件")
        };
        row()
            .debug_selector(|| "references-summary".into())
            .px(px(12.))
            .gap(px(8.))
            .text_size(px(12.))
            .h(px(28.))
            .flex_shrink_0()
            .child(chrome::icon("references", 16., self.ui().text_secondary))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(refs.symbol.clone()),
            )
            .child(
                div()
                    .text_color(rgb(self.ui().text_secondary))
                    .child(summary),
            )
    }
    fn visit_reference(&mut self, index: usize, w: &mut Window, cx: &mut Cx) {
        let refs = &mut self.session.drawer.references;
        if self.session.project.as_ref().map(|p| p.vfs.build_id()) != refs.build {
            self.lsp_notice(
                self.bilingual(
                    "引用已过期，请重新查找",
                    "References changed. Run Find References again.",
                )
                .into(),
                cx,
            );
            return;
        }
        refs.selected = Some(index);
        if let Some(loc) = refs.locations.get(index).cloned() {
            self.navigate_lsp(&loc, w, cx)
        }
    }
    pub(super) fn reference_row(
        &self,
        i: usize,
        base: Stateful<Div>,
        cx: &mut Cx,
    ) -> Option<AnyElement> {
        let refs = &self.session.drawer.references;
        let ui = self.ui();
        let base = keyboard_focus(base, self.theme.mode())
            .cursor_pointer()
            .tab_index(0)
            .role(Role::Button);
        Some(
            match *refs.rows.get(i)? {
                Reference::Group(index) => {
                    let group = refs.groups.get(index)?;
                    let path = &refs.locations.get(group.start)?.path;
                    let path = path
                        .strip_prefix(self.session.project.as_ref()?.root())
                        .unwrap_or(path)
                        .display()
                        .to_string();
                    let glyph = if refs.collapsed.contains(&index) {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    };
                    base.gap(px(4.))
                        .aria_label(path.clone())
                        .child(chrome::icon(glyph, 12., ui.text_secondary))
                        .child(chrome::icon("document", 16., ui.text_secondary))
                        .child(div().flex_1().min_w_0().truncate().child(path))
                        .child(
                            div()
                                .mr(px(10.))
                                .h(px(18.))
                                .px(px(5.))
                                .rounded(px(4.))
                                .bg(rgb(ui.bg_elevated))
                                .child(group.len().to_string()),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let refs = &mut s.session.drawer.references;
                            if !refs.collapsed.remove(&index) {
                                refs.collapsed.insert(index);
                            }
                            refs.rebuild();
                            cx.notify()
                        }))
                }
                Reference::Hit(index) => {
                    let loc = refs.locations.get(index)?;
                    let pos = format!("{}:{}", loc.line_1based, loc.col_1based);
                    let text = loc.preview_line.as_deref().unwrap_or_default();
                    let col = loc.col_1based.saturating_sub(1);
                    let start = text.char_indices().nth(col).map_or(text.len(), |(n, _)| n);
                    let prefix = &text[..start];
                    let prefix = prefix
                        .chars()
                        .skip(col.saturating_sub(18))
                        .collect::<String>();
                    let suffix = &text[start..];
                    let (hit, tail) = suffix
                        .split_at_checked(loc.range_utf8.len())
                        .unwrap_or((&refs.symbol, ""));
                    let click = cx.listener(move |s, _, w, cx| s.visit_reference(index, w, cx));
                    base.debug_selector(move || format!("reference-hit-{index}"))
                        .pl(px(14.))
                        .gap(px(8.))
                        .font_family("monospace")
                        .aria_label(format!("{pos} {text}"))
                        .when(refs.selected == Some(index), |b| {
                            b.bg(rgb(self.theme.active_surface(ui.bg_sidebar)))
                        })
                        .child(
                            div()
                                .w(px(refs.gutter))
                                .text_right()
                                .text_color(rgb(ui.text_muted))
                                .child(pos),
                        )
                        .child(
                            row()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(prefix)
                                .child(
                                    div()
                                        .underline()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(self.theme.mode().surfaces().blue))
                                        .child(hit.to_owned()),
                                )
                                .child(tail.to_owned()),
                        )
                        .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
                            if e.keystroke.key == "enter" {
                                s.visit_reference(index, w, cx);
                                cx.stop_propagation()
                            }
                        }))
                        .on_click(click)
                }
            }
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;
    fn edit(path: PathBuf, end: usize) -> LspFileTextEdit {
        LspFileTextEdit {
            path,
            version: None,
            base_digest: None,
            edits: vec![LspTextEdit {
                range_utf8: 0..end,
                new_text: "New".into(),
            }],
        }
    }

    #[::core::prelude::v1::test]
    fn preflight_refuses_outside_and_invalid_utf8_and_rolls_back_a_concurrent_writer()
    -> io::Result<()> {
        let root = Temp::new();
        let other = Temp::new();
        let a = root.0.join("a.typ");
        let b = root.0.join("b.typ");
        let outside = other.0.join("other.typ");
        for p in [&a, &b, &outside] {
            fs::write(p, "文档")?;
        }
        let stage = |second| {
            Transaction::stage(
                &root.0,
                HashMap::new(),
                LspWorkspaceEdit {
                    changes: vec![edit(a.clone(), 3), second],
                },
                true,
            )
        };
        for invalid in [
            edit(outside.clone(), 3),
            edit(b.clone(), 1),
            edit(a.clone(), 3),
        ] {
            assert!(stage(invalid).is_err());
            assert_eq!(fs::read_to_string(&a)?, "文档");
        }
        let mut large = edit(b.clone(), 3);
        large.edits[0].new_text = "a".repeat(HISTORY_BYTES);
        assert!(stage(large).is_err());
        assert_eq!(fs::read_dir(&root.0)?.count(), 2);
        let tx = stage(edit(b.clone(), 3))?;
        fs::write(&b, "concurrent")?;
        assert!(tx.publish().is_err());
        assert_eq!(fs::read_to_string(&a)?, "文档");
        assert_eq!(fs::read_to_string(&b)?, "concurrent");
        assert_eq!(fs::read_dir(&root.0)?.count(), 2);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn both_drawers_agree_across_midnight_and_distinguish_utc_fallback() {
        use time::{OffsetDateTime, UtcOffset};
        let east = UtcOffset::from_hms(8, 0, 0).unwrap();
        for (ms, date, clock) in [
            (57_599_999_u64, "1970-01-01", "[23:59:59.999]"),
            (57_600_000, "1970-01-02", "[00:00:00.000]"),
            (62_852_931, "1970-01-02", "[01:27:32.931]"),
        ] {
            let utc =
                OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).unwrap();
            let at = EventTime::at_offset(utc, Some(east));
            let event = LspLogEntry {
                id: 1,
                timestamp_ms: ms,
                level: LspLogLevel::Request,
                method: "initialize".into(),
                detail: String::new(),
                elapsed_ms: None,
            };
            let record = Arc::new(ServiceRecord { event, at });
            assert!(build_log::tests::build_clock(at).starts_with(clock));
            assert_eq!(record.at.clock(), clock);
            assert!(record.line().contains("REQUEST initialize"));
            assert!(
                service_log(&[record], at).contains(&format!("Exported: {date} {clock} +08:00"))
            );
            assert!(
                !EventTime::at_offset(utc, Some(UtcOffset::UTC))
                    .full()
                    .contains("fallback")
            );
            assert!(
                EventTime::at_offset(utc, None)
                    .full()
                    .contains("UTC fallback")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn console_redacts_untrusted_text_and_caps_filtered_history() {
        let mut c = Console::default();
        let entries = (1..=1100)
            .map(|id| {
                let mut e = LspLogEntry {
                    id,
                    timestamp_ms: 1234,
                    level: if id % 2 == 0 {
                        LspLogLevel::Warning
                    } else {
                        LspLogLevel::Notification
                    },
                    method: "stderr".into(),
                    detail: "TOKEN=secret".into(),
                    elapsed_ms: None,
                };
                sanitize(&mut e, Path::new("."));
                let record = ServiceRecord {
                    at: EventTime::from_epoch_ms(e.timestamp_ms).unwrap(),
                    event: e,
                };
                assert!(!record.line().contains("secret"));
                record
            })
            .collect();
        c.update(Default::default(), entries, &UniformListScrollHandle::new());
        assert_eq!(c.len(), 1000);
        c.filtered = true;
        assert_eq!(c.len(), 500);
        assert_eq!(c.visible()[0].event.id, 102);
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    mod desktop {
        use super::*;
        use crate::shell::tests::{WORKFLOW, project_window};

        #[::core::prelude::v1::test]
        fn service_summary_and_direction_column_preserve_order_and_full_level() {
            let _guard = WORKFLOW.lock();
            let (_tmp, app, mut v, shell) = project_window("Hello");
            v.simulate_accessibility_activation();
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.show_page(Page::Lsp, w, cx);
                    let service = &mut s.session.drawer.service;
                    service.entries.clear();
                    service.entries.push_back(Arc::new(ServiceRecord {
                        at: EventTime::from_epoch_ms(1234).unwrap(),
                        event: LspLogEntry {
                            id: 1,
                            timestamp_ms: 1234,
                            level: LspLogLevel::Response,
                            method: "initialize".into(),
                            detail: String::new(),
                            elapsed_ms: Some(2.),
                        },
                    }));
                })
            });
            v.run_until_parked();
            let status = v.debug_bounds("lsp-status").unwrap();
            let pid = v.debug_bounds("lsp-pid").unwrap();
            let main = v.debug_bounds("lsp-main").unwrap();
            let docs = v.debug_bounds("lsp-counts").unwrap();
            assert!(
                status.right() <= pid.left()
                    && pid.right() <= main.left()
                    && main.right() <= docs.left()
            );
            assert_eq!(v.debug_bounds("lsp-level-0").unwrap().size.width, px(20.));
            assert!(v.debug_bounds("lsp-clock-0").unwrap().size.width >= px(96.));
            v.update(|w, _| {
                assert!(
                    w.debug_a11y_tree_json()
                        .unwrap()
                        .contains("RESPONSE initialize")
                )
            });
            app.quit();
        }

        #[::core::prelude::v1::test]
        fn reference_rows_navigate_to_the_exact_utf8_offset() {
            let _guard = WORKFLOW.lock();
            let (temp, app, mut v, shell) = project_window("= Intro");
            let target = temp.0.join("src/chapter.typ");
            let location = |path| LspLocation {
                path,
                range_utf8: 2..5,
                line_1based: 1,
                col_1based: 3,
                preview_line: Some("= Nested".into()),
            };
            v.update(|_, cx| {
                let editor = shell.read(cx).editor().expect("editor");
                editor.update(cx, |_, cx| {
                    cx.emit(LspEditorEvent::ReferencesReady {
                        symbol: "Nes".into(),
                        locations: vec![
                            location(temp.0.join("main.typ")),
                            location(target.clone()),
                        ],
                    })
                });
            });
            v.run_until_parked();
            let hit = v.debug_bounds("reference-hit-1").expect("second reference");
            assert_eq!(hit.size.height, px(24.));
            v.simulate_click(hit.center(), Default::default());
            v.run_until_parked();
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert_eq!(s.session.drawer.tab, Page::References);
                let tab = s.active().expect("active target");
                assert_eq!(tab.path, target);
                assert_eq!(tab.view.read(cx).selection().head_utf8, 2);
            });
            app.quit();
        }

        #[::core::prelude::v1::test]
        fn workspace_edit_keeps_dirty_buffers_undoable_and_replaces_closed_file() -> io::Result<()>
        {
            let _guard = WORKFLOW.lock();
            let (temp, app, mut v, shell) = project_window("Old text");
            let disk = temp.0.join("src/chapter.typ");
            let main = temp.0.join("main.typ");
            let editor = v.update(|_, cx| shell.read(cx).editor().expect("editor"));
            v.update(|_, cx| {
                editor.update(cx, |_, cx| {
                    cx.emit(LspEditorEvent::ApplyWorkspaceEdit {
                        title: "Rename".into(),
                        edit: LspWorkspaceEdit {
                            changes: vec![edit(main.clone(), 3), edit(disk.clone(), 1)],
                        },
                    })
                });
            });
            v.run_until_parked();
            assert_eq!(fs::read_to_string(disk)?, "New Nested");
            assert_eq!(fs::read_to_string(main)?, "Old text");
            assert_eq!(
                v.update(|_, cx| editor.read(cx).snapshot().to_string()),
                "New text"
            );
            v.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-z"
            } else {
                "ctrl-z"
            });
            v.run_until_parked();
            assert_eq!(
                v.update(|_, cx| editor.read(cx).snapshot().to_string()),
                "Old text"
            );
            app.quit();
            Ok(())
        }

        #[::core::prelude::v1::test]
        fn workspace_undo_redo_validates_two_tabs_and_closed_disk_as_one() -> io::Result<()> {
            let _guard = WORKFLOW.lock();
            let (temp, app, mut v, shell) = project_window("Old text");
            let main = temp.0.join("main.typ");
            let chapter = temp.0.join("src/chapter.typ");
            let disk = temp.0.join("src/deeper/part.typ");
            // Switching tabs normally flushes auto-save. Isolate disk writes
            // made by this transaction from that independent user preference.
            v.update(|_, cx| shell.update(cx, |s, _| s.settings.auto_save = false));
            let first = v.update(|_, cx| shell.read(cx).editor().expect("main"));
            v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(chapter.clone(), Some(0), w, cx)));
            v.run_until_parked();
            let second = v.update(|_, cx| shell.read(cx).editor().expect("chapter"));
            let contents = |v: &mut gpui::VisualTestContext| {
                v.update(|_, cx| {
                    [
                        first.read(cx).snapshot().to_string(),
                        second.read(cx).snapshot().to_string(),
                        fs::read_to_string(&disk).unwrap(),
                    ]
                })
            };
            let before = contents(&mut v);
            assert_eq!(before, ["Old text", "= Nested", "= Later"]);
            let apply = |v: &mut gpui::VisualTestContext, batch| {
                v.update(|_, cx| {
                    second.update(cx, |_, cx| {
                        cx.emit(LspEditorEvent::ApplyWorkspaceEdit {
                            title: "Rename".into(),
                            edit: LspWorkspaceEdit { changes: batch },
                        });
                    })
                });
                v.run_until_parked();
            };
            // A stale open document must cancel even a valid earlier disk edit.
            let mut stale = edit(chapter.clone(), 1);
            stale.base_digest = Some(*blake3::hash(b"= Older").as_bytes());
            apply(&mut v, vec![edit(disk.clone(), 1), stale]);
            assert_eq!(contents(&mut v), before);
            v.update(|_, cx| {
                shell.update(cx, |s, _| {
                    assert_eq!(s.overlay.notice.take(), Some(K::WorkspaceChanged));
                    assert_eq!(
                        s.session.drawer.service.notice.take(),
                        Some(s.t(K::WorkspaceChanged))
                    );
                })
            });
            apply(
                &mut v,
                vec![
                    edit(main.clone(), 3),
                    edit(chapter.clone(), 1),
                    edit(disk.clone(), 1),
                ],
            );
            let after = contents(&mut v);
            assert_eq!(after, ["New text", "New Nested", "New Later"]);
            let undo = if cfg!(target_os = "macos") {
                "cmd-z"
            } else {
                "ctrl-z"
            };
            let redo = if cfg!(target_os = "macos") {
                "cmd-shift-z"
            } else {
                "ctrl-shift-z"
            };
            v.simulate_keystrokes(undo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), before);
            fs::write(&disk, "external")?;
            v.simulate_keystrokes(redo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), ["Old text", "= Nested", "external"]);
            v.update(|_, cx| {
                shell.update(cx, |s, _| {
                    assert_eq!(s.overlay.notice.take(), Some(K::WorkspaceChanged))
                })
            });
            fs::write(&disk, &before[2])?;
            v.simulate_keystrokes(redo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), after);
            // A later local edit stays above the workspace step. The
            // subsequent digest match must work despite a newer revision.
            v.update(|w, cx| {
                second.update(cx, |e, cx| assert!(e.insert_text(Some(0..0), "!", w, cx)))
            });
            v.run_until_parked();
            v.simulate_keystrokes(undo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), after);
            v.update(|w, cx| {
                second.read(cx).focus_handle(cx).dispatch_action(
                    &gpui_component::input::Undo,
                    w,
                    cx,
                )
            });
            v.run_until_parked();
            assert_eq!(contents(&mut v), before);
            v.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-y"
            } else {
                "ctrl-y"
            });
            v.run_until_parked();
            assert_eq!(contents(&mut v), after);
            // An independently edited sibling also fences the entire batch.
            v.update(|w, cx| {
                first.update(cx, |e, cx| assert!(e.insert_text(Some(0..0), "!", w, cx)))
            });
            v.run_until_parked();
            v.update(|w, cx| shell.update(cx, |s, cx| s.focus_editor(w, cx)));
            v.simulate_keystrokes(undo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), ["!New text", "New Nested", "New Later"]);
            v.update(|w, cx| {
                shell.update(cx, |s, _| {
                    assert_eq!(s.overlay.notice.take(), Some(K::WorkspaceChanged))
                });
                shell.update(cx, |s, cx| s.navigate(main.clone(), Some(0), w, cx));
            });
            v.run_until_parked();
            v.simulate_keystrokes(undo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), after);
            fs::write(&disk, "newer")?;
            v.simulate_keystrokes(undo);
            v.run_until_parked();
            assert_eq!(contents(&mut v), ["New text", "New Nested", "newer"]);
            v.update(|_, cx| assert_eq!(shell.read(cx).overlay.notice, Some(K::WorkspaceChanged)));
            assert_eq!(fs::read_to_string(main)?, "Old text");
            assert_eq!(fs::read_to_string(chapter)?, "= Nested");
            app.quit();
            Ok(())
        }

        fn sidecar() -> Option<PathBuf> {
            std::env::var_os("TYPEDITOR_TINYMIST_PATH")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("CARGO_TARGET_DIR")
                        .map(PathBuf::from)
                        .map(|dir| {
                            dir.join("sidecar")
                                .join(format!("tinymist{}", std::env::consts::EXE_SUFFIX))
                        })
                        .filter(|file| file.is_file())
                })
                .or_else(|| {
                    let bundled = Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../target/sidecar")
                        .join(format!("tinymist{}", std::env::consts::EXE_SUFFIX));
                    bundled.is_file().then_some(bundled)
                })
        }

        #[::core::prelude::v1::test]
        fn live_rename_rejects_disk_change_after_decode() -> gpui::Result<()> {
            let Some(binary) = sidecar() else {
                return Ok(());
            };
            let _guard = WORKFLOW.lock();
            let root = Temp::new();
            let main = root.0.join("main.typ");
            let lib = root.0.join("utils.typ");
            let source = "#import \"utils.typ\": calc\n#calc(1, 2)\n";
            let original = "#let calc(left, right) = left + right\n";
            fs::write(&main, source)?;
            fs::write(&lib, original)?;
            let client = LspClient::start(
                &root.0,
                LspConfig {
                    override_path: Some(binary.canonicalize()?),
                    ..Default::default()
                },
            );
            client.open_document(&main, source)?;
            client.set_main_file(Some(main.clone()))?;
            let batch = client
                .rename(&main, source.find("#calc").unwrap() + 2, "sum")
                .recv_timeout(Duration::from_secs(15))?;
            client.shutdown();
            assert_eq!(batch.changes.len(), 2);
            assert!(batch.changes.iter().all(|file| file.base_digest.is_some()));
            let newer = original.replace("calc", "safe");
            fs::write(&lib, &newer)?;
            let project = root.open();
            let open = HashMap::from([(
                main.clone(),
                (project.vfs.main(), FileRev(0), Rope::from(source)),
            )]);
            let result =
                Transaction::stage(&root.0, open, batch, true).and_then(Transaction::publish);
            assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::ResourceBusy));
            assert_eq!(fs::read_to_string(lib)?, newer);
            assert_eq!(fs::read_to_string(main)?, source);
            Ok(())
        }

        #[::core::prelude::v1::test]
        fn real_tinymist_reports_ready_and_reaps_process() -> gpui::Result<()> {
            let Some(binary) = sidecar() else {
                return Ok(());
            };
            let _guard = WORKFLOW.lock();
            let (temp, app, mut v, shell) = project_window("#let count = 42\n#count");
            let client = v.update(|_, cx| {
                shell
                    .read(cx)
                    .session
                    .project
                    .as_ref()
                    .and_then(|p| p.lsp.clone())
                    .expect("client")
            });
            let events = client.subscribe_events();
            let until = Instant::now() + Duration::from_secs(30);
            while client.status() == LspStatus::Starting {
                events.recv_deadline(until)?;
            }
            if !matches!(client.status(), LspStatus::Ready { .. }) {
                client.update_config(LspConfig {
                    override_path: Some(binary.canonicalize()?),
                    ..Default::default()
                })?;
            }
            while !matches!(client.status(), LspStatus::Ready { .. })
                || client.telemetry().open_documents != 1
            {
                events.recv_deadline(until)?;
            }
            let pid = client.process_id().expect("live PID");
            let button = v.debug_bounds("left-tool-lsp").expect("rail");
            v.simulate_click(button.center(), Default::default());
            loop {
                v.run_until_parked();
                if v.update(|_, cx| {
                    let s = shell.read(cx);
                    let c = &s.session.drawer.service;
                    matches!(&c.telemetry.status,LspStatus::Ready{version} if version=="0.15.14")
                        && c.entries
                            .iter()
                            .any(|e| e.event.method == "textDocument/didOpen")
                }) {
                    break;
                }
                assert!(Instant::now() < until, "journal wake timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(v.debug_bounds("lsp-summary").is_some());
            assert_eq!(
                v.debug_bounds("lsp-tail")
                    .expect("live log row")
                    .size
                    .height,
                px(24.)
            );
            let dot = v.debug_bounds("status-dot-lsp").expect("ready badge");
            assert_eq!(dot.size, size(px(6.), px(6.)));
            assert_eq!(
                dot.center() - button.origin,
                point(button.size.width - px(7.), px(7.))
            );
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert_eq!(s.session.drawer.tab, Page::Lsp);
                assert_eq!(
                    chrome::Signal::language(&s.lsp_status()),
                    Some(chrome::Signal::Good)
                );
                assert_eq!(s.session.drawer.service.telemetry.pid, Some(pid));
            });
            let main = temp.0.join("main.typ");
            let perf = v.debug_bounds("perf-trigger").expect("HUD button");
            v.simulate_click(perf.center(), Default::default());
            v.run_until_parked();
            assert!(v.debug_bounds("process-1").is_some());
            // The HUD groups RSS by process. Tinymist follows the app.
            assert!(v.debug_bounds("resource-segment-1").is_some());
            let close = v.debug_bounds("close-hud").expect("close HUD");
            v.simulate_click(close.center(), Default::default());
            v.run_until_parked();
            assert!(
                client
                    .hover(&main, 18)
                    .recv_timeout(Duration::from_secs(10))?
                    .is_some()
            );
            v.update(|w, cx| {
                let editor = shell.read(cx).editor().expect("editor");
                editor.update(cx, |e, cx| {
                    assert!(e.insert_text(Some(0..0), " ", w, cx));
                    e.request_save(w, cx);
                });
            });
            v.run_until_parked();
            while !client
                .logs_since(0)
                .iter()
                .any(|e| e.method == "textDocument/didSave")
            {
                events.recv_deadline(until)?;
            }
            let restart = v.debug_bounds("restart-lsp").expect("restart control");
            v.simulate_click(restart.center(), Default::default());
            v.run_until_parked();
            while client.process_id().is_none_or(|current| current == pid)
                || !matches!(client.status(), LspStatus::Ready { .. })
            {
                events.recv_deadline(until)?;
            }
            assert_eq!(client.telemetry().open_documents, 1);
            assert!(client.logs_since(0).iter().any(|e| e.method == "restart"));
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    let id = s.active().expect("active tab").id;
                    s.remove_tab(id, w, cx);
                })
            });
            while client.telemetry().open_documents != 0 {
                events.recv_deadline(until)?;
            }
            v.update(|_, cx| shell.update(cx, |s, _| drop(s.session.project.take())));
            while client.status() != LspStatus::Stopped {
                events.recv_deadline(until)?;
            }
            assert_eq!(client.process_id(), None);
            app.quit();
            Ok(())
        }
    }
}

#[::core::prelude::v1::test]
fn sparse_utf8_history_excludes_unchanged_gaps_and_reverses_offsets() {
    let before = format!("甲{}abc", "x".repeat(1024 * 1024));
    let changes = vec![
        LspTextEdit {
            range_utf8: before.len() - 3..before.len(),
            new_text: "ab🙂".into(),
        },
        LspTextEdit {
            range_utf8: 0..3,
            new_text: String::new(),
        },
        LspTextEdit {
            range_utf8: 3..3,
            new_text: "B".into(),
        },
    ];
    let after = apply_text_edits(&before, &changes).unwrap();
    let file = HistoryFile {
        path: "test.typ".into(),
        pre: blake3::hash(before.as_bytes()).into(),
        post: blake3::hash(after.as_bytes()).into(),
        committed: None,
        deltas: HistoryFile::deltas(&before, changes),
    };
    assert!(file.bytes() < 512);
    assert_eq!(
        apply_text_edits(&after, &file.replay(true).edits).unwrap(),
        before
    );
    assert_eq!(
        apply_text_edits(&before, &file.replay(false).edits).unwrap(),
        after
    );
}
