//! Tinymist transport, editor bindings, and journal delivery.
use super::{console::ServiceRecord, workspace_edit::WorkspaceEditHistory};
use crate::shell::*;
use drawer::Page;
use typeditor_core::lsp::LspClient;

pub(in crate::shell) enum LspUpdate {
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
pub(in crate::shell) struct LanguageService {
    pub(super) history: WorkspaceEditHistory,
    pub(super) references: Option<Task<()>>,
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

    pub(in crate::shell) fn sync_lsp(&self, doc: LspUpdate, cx: &App) {
        let _ = self.enqueue_lsp(doc, cx);
    }

    pub(in crate::shell) fn bind_lsp(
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

    pub(in crate::shell) fn start_lsp(&mut self, config: LspConfig, cx: &mut Cx) {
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
                        .filter_map(|event| ServiceRecord::new(event, &root))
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
                        let drawer_visible = s.drawer_visible();
                        let drawer = &mut s.session.drawer;
                        if drawer.service.update(
                            telemetry,
                            entries,
                            &drawer.scroll[Page::Lsp as usize],
                            drawer_visible,
                            drawer.tab,
                        ) {
                            cx.notify();
                        }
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
    pub(in crate::shell) fn lsp_status(&self) -> LspStatus {
        self.session
            .project
            .as_ref()
            .and_then(|p| p.lsp.as_ref())
            .map_or(LspStatus::Stopped, LspClient::status)
    }
    pub(in crate::shell) fn lsp_settings_changed(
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
    pub(in crate::shell) fn restart_lsp(&mut self, cx: &mut Cx) {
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
}
