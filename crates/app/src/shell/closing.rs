//! A save may produce one formatting revision before disk admission. Once
//! admitted, both the operation and exact written revision must still match.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseTarget {
    Tab(FileId),
    Window,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    Preparing(FileRev),
    Writing(FileRev),
}

pub(super) struct CloseTransaction {
    target: CloseTarget,
    op_id: u64,
    pending: HashMap<FileId, Expected>,
}
impl CloseTransaction {
    pub(super) fn includes(&self, id: FileId) -> bool {
        self.pending.contains_key(&id)
    }
    fn admit(&mut self, id: FileId, rev: FileRev) -> bool {
        let Some(entry) = self.pending.get_mut(&id) else {
            return false;
        };
        let Expected::Preparing(base) = *entry else {
            return false;
        };
        if rev != base && base.0.checked_add(1) != Some(rev.0) {
            return false;
        }
        *entry = Expected::Writing(rev);
        true
    }
    fn complete(&mut self, op: u64, id: FileId, rev: FileRev) -> Option<CloseTarget> {
        if op != self.op_id || self.pending.get(&id) != Some(&Expected::Writing(rev)) {
            return None;
        }
        self.pending.remove(&id);
        self.pending.is_empty().then_some(self.target)
    }
}
#[derive(Default)]
pub(super) struct AutoSave {
    timer: Option<Task<()>>,
    blocked: bool,
    writing: Option<FileRev>,
}
fn editing(view: &EditorView, cx: &App) -> bool {
    view.is_composing(cx)
        || view.inline_diff_count() != 0
        || view.format_status() == typeditor_editor::view::FormatStatus::Running
}
fn chat_saveable(tab: &Tab, cx: &App) -> bool {
    tab.path.is_absolute() && tab.dirty(cx) && !tab.conflict && !editing(tab.view.read(cx), cx)
}
impl Workbench {
    pub(super) fn schedule_auto_save(&mut self, id: FileId, w: &Window, cx: &mut Cx) {
        let Some(tab) = self.session.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.auto_save.blocked = false;
        tab.auto_save.timer = None;
        if !self.settings.auto_save || tab.conflict || !tab.dirty(cx) || !tab.path.is_absolute() {
            return;
        }
        let rev = tab.view.read(cx).revision();
        let timer = cx.background_executor().timer(Duration::from_secs(1));
        tab.auto_save.timer = Some(cx.spawn_in(w, async move |weak, cx| {
            timer.await;
            let _ = weak.update_in(cx, |s, w, cx| {
                if s.session
                    .tabs
                    .iter()
                    .any(|t| t.id == id && t.view.read(cx).revision() == rev)
                {
                    s.flush_auto_save(id, w, cx)
                }
            });
        }));
    }
    pub(super) fn resume_auto_save(&mut self, view: &Editor, w: &Window, cx: &mut Cx) {
        if let Some(t) = self
            .session
            .tabs
            .iter()
            .find(|t| t.auto_save.blocked && t.view == *view)
            && !editing(view.read(cx), cx)
        {
            self.schedule_auto_save(t.id, w, cx)
        }
    }
    pub(super) fn flush_dirty_tabs(&mut self, w: &mut Window, cx: &mut Cx) {
        let ids = self
            .session
            .tabs
            .iter()
            .filter(|t| t.dirty(cx))
            .map(|t| t.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.flush_auto_save(id, w, cx)
        }
    }
    pub(super) fn flush_auto_save(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        if !self.settings.auto_save || self.session.closing.is_some() {
            return;
        }
        let Some(t) = self.session.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        t.auto_save.timer = None;
        let editor = t.view.clone();
        let v = editor.read(cx);
        if t.conflict
            || !t.path.is_absolute()
            || !t.dirty(cx)
            || t.auto_save.writing == Some(v.revision())
        {
            return;
        }
        t.auto_save.blocked = editing(v, cx);
        if t.auto_save.blocked {
            return;
        }
        // A snapshot goes straight to disk admission, bypassing manual-save formatting.
        let ready = SaveReady {
            file_id: id,
            rev: v.revision(),
            text: v.snapshot(),
        };
        self.save_ready(&editor, &ready, w, cx)
    }

    pub(super) fn chat_save_pending(&self, cx: &App) -> bool {
        self.session.tabs.iter().any(|tab| chat_saveable(tab, cx))
    }

    pub(super) fn flush_for_chat(
        &mut self,
        active: impl Fn(&Self) -> bool + 'static,
        done: impl FnOnce(&mut Self, bool, &mut Window, &mut Cx) + 'static,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !active(self) || self.session.closing.is_some() {
            done(self, false, w, cx);
            return;
        }
        let Some(tab) = self.session.tabs.iter().find(|t| chat_saveable(t, cx)) else {
            done(self, true, w, cx);
            return;
        };
        let editor = tab.view.clone();
        let view = editor.read(cx);
        let ready = SaveReady {
            file_id: tab.id,
            rev: view.revision(),
            text: view.snapshot(),
        };
        // Admit one save at a time and recheck the live tabs after each acknowledgement.
        self.save_ready_then(&editor, &ready, w, cx, move |s, saved, w, cx| {
            if saved {
                s.flush_for_chat(active, done, w, cx);
            } else {
                done(s, false, w, cx);
            }
        });
    }

    pub(super) fn abort_close(&mut self, cx: &mut Cx) {
        if self.session.closing.take().is_some() {
            self.session.close_queue.clear();
            cx.notify();
        }
    }
    pub(super) fn save_and_close(&mut self, target: Option<FileId>, w: &mut Window, cx: &mut Cx) {
        let target = target.map_or(CloseTarget::Window, CloseTarget::Tab);
        let mut pending = HashMap::new();
        let mut editors = Vec::new();
        for tab in &self.session.tabs {
            if matches!(target,CloseTarget::Tab(id) if id!=tab.id) {
                continue;
            }
            let view = tab.view.read(cx);
            if tab.conflict || view.is_composing(cx) {
                self.session.close_queue.clear();
                self.notify_error(K::FileChanged, "", cx);
                return;
            }
            if tab.dirty(cx) {
                pending.insert(tab.id, Expected::Preparing(view.revision()));
                editors.push(tab.view.clone());
            }
        }
        if pending.is_empty() {
            self.finish_close(target, w, cx);
            return;
        }
        self.session.close_serial += 1;
        self.session.closing = Some(CloseTransaction {
            target,
            op_id: self.session.close_serial,
            pending,
        });
        for editor in editors {
            if !editor.update(cx, |v, cx| v.request_save(w, cx)) {
                self.abort_close(cx);
                return;
            }
        }
    }
    fn finish_close(&mut self, target: CloseTarget, w: &mut Window, cx: &mut Cx) {
        self.session.closing = None;
        match target {
            CloseTarget::Tab(id) => {
                self.remove_tab(id, w, cx);
                self.close_next(w, cx)
            }
            CloseTarget::Window => {
                if self.can_close(w, cx) {
                    w.remove_window();
                }
            }
        }
    }
    pub(super) fn save_ready(
        &mut self,
        view: &Editor,
        ready: &SaveReady,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.save_ready_then(view, ready, w, cx, |_, _, _, _| {});
    }

    fn save_ready_then(
        &mut self,
        view: &Editor,
        ready: &SaveReady,
        w: &mut Window,
        cx: &mut Cx,
        done: impl FnOnce(&mut Self, bool, &mut Window, &mut Cx) + 'static,
    ) {
        let Some(p) = &self.session.project else {
            done(self, false, w, cx);
            return;
        };
        let id = ready.file_id;
        let rev = ready.rev;
        let Some(tab) = self
            .session
            .tabs
            .iter()
            .find(|t| t.view == *view && t.id == id)
        else {
            done(self, false, w, cx);
            return;
        };
        if tab.conflict || view.read(cx).revision() != rev || p.vfs.revision(id) != Some(rev) {
            self.abort_close(cx);
            self.notify_error(K::FileChanged, "", cx);
            done(self, false, w, cx);
            return;
        }
        let op = if let Some(tx) = self
            .session
            .closing
            .as_mut()
            .filter(|tx| tx.pending.contains_key(&id))
        {
            if !tx.admit(id, rev) {
                self.abort_close(cx);
                done(self, false, w, cx);
                return;
            }
            Some(tx.op_id)
        } else {
            None
        };
        let epoch = p.wanted.project_epoch;
        let rx = match p.vfs.save_async(id) {
            Ok(rx) => rx,
            Err(e) => {
                self.abort_close(cx);
                self.notify_error(K::SaveFailed, e, cx);
                done(self, false, w, cx);
                return;
            }
        };
        let ai_save = self.ai_tab_saving(id, ready.text.clone());
        if let Some(tab) = self.session.tabs.iter_mut().find(|t| t.id == id) {
            tab.auto_save.timer = None;
            tab.auto_save.blocked = false;
            tab.auto_save.writing = Some(rev);
        }
        let disk = ready.text.clone();
        let editor = view.clone();
        work(
            w,
            cx,
            move || {
                rx.recv()
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                    .map(|saved| (saved, project::DiskStamp::from_rope(&disk)))
            },
            move |s, result, w, cx| {
                if s.session
                    .project
                    .as_ref()
                    .is_none_or(|p| p.wanted.project_epoch != epoch)
                {
                    done(s, false, w, cx);
                    return;
                }
                s.ai_tab_save_finished(id, ai_save, result.is_ok(), w, cx);
                let Some(p) = s.session.project.as_ref() else {
                    done(s, false, w, cx);
                    return;
                };
                let closing = op.is_some() && s.session.closing.as_ref().map(|t| t.op_id) == op;
                let Some(tab) = s.session.tabs.iter_mut().find(|t| t.view == editor) else {
                    if closing {
                        s.abort_close(cx);
                    }
                    done(s, false, w, cx);
                    return;
                };
                if tab.auto_save.writing == Some(rev) {
                    tab.auto_save.writing = None
                }
                let Some((_, stamp)) = result
                    .as_ref()
                    .ok()
                    .filter(|(saved, _)| *saved == rev && rev >= tab.saved)
                else {
                    if closing {
                        s.abort_close(cx);
                    }
                    if let Err(e) = result {
                        s.notify_error(K::SaveFailed, e, cx)
                    } else {
                        s.notify_error(K::FileChanged, "", cx)
                    }
                    done(s, false, w, cx);
                    return;
                };
                tab.saved = rev;
                p.sync_lsp(lsp_panel::LspUpdate::Save(tab.path.clone()), cx);
                s.layout.tab_strip.dirty(id, tab.dirty(cx));
                tab.disk = *stamp;
                let stale = editor.read(cx).revision() != rev
                    || editor.read(cx).is_composing(cx)
                    || tab.conflict
                    || p.vfs.revision(id) != Some(rev)
                    || p.vfs.has_conflict(id);
                s.compile_after_save(w, cx);
                if closing && stale {
                    s.abort_close(cx);
                } else if let (Some(op), Some(tx)) = (op, s.session.closing.as_mut())
                    && let Some(target) = tx.complete(op, id, rev)
                {
                    s.finish_close(target, w, cx);
                }
                cx.notify();
                done(s, !stale, w, cx);
            },
        )
    }
}

#[::core::prelude::v1::test]
fn window_close_requires_every_written_revision_and_matching_operation() {
    use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};
    let id = |name: &str| {
        RootedPath::new(VirtualRoot::Project, VirtualPath::new(name).unwrap()).intern()
    };
    let (a, b) = (id("a.typ"), id("b.typ"));
    let mut tx = CloseTransaction {
        target: CloseTarget::Window,
        op_id: 5,
        pending: HashMap::from([
            (a, Expected::Preparing(FileRev(1))),
            (b, Expected::Preparing(FileRev(8))),
        ]),
    };
    assert!(tx.admit(a, FileRev(2)));
    assert!(tx.admit(b, FileRev(8)));
    assert_eq!(tx.complete(4, b, FileRev(8)), None);
    assert_eq!(tx.complete(5, b, FileRev(9)), None);
    assert_eq!(tx.complete(5, a, FileRev(2)), None);
    assert_eq!(tx.complete(5, b, FileRev(8)), Some(CloseTarget::Window));
}
