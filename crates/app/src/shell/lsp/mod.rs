//! Shell orchestration for Tinymist editor events and workspace transactions.
mod client;
mod console;
mod references;
mod workspace_edit;

pub(super) use client::{LanguageService, LspUpdate};
pub(super) use console::Console;
pub(super) use references::References;

use super::*;
use drawer::Page;
use std::io;
use typeditor_editor::view::{
    LspEditorEvent, WorkspaceBufferEdit, WorkspaceHistoryAction, WorkspaceHistoryRequest,
};
use workspace_edit::{OpenBuffers, Transaction, WorkspaceOperation};

impl Workbench {
    pub(super) fn bilingual(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.settings.english { en } else { zh }
    }
    fn lsp_notice(&mut self, msg: String, cx: &mut Cx) {
        self.session.drawer.service.notice = Some(msg.chars().take(220).collect());
        self.overlay.notice = Some(K::Error);
        self.notify_drawer(cx);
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
                        s.notify_drawer(cx);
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

impl Workbench {
    fn workspace_changed(&mut self, cx: &mut Cx) {
        self.session.drawer.service.notice = Some(self.t(K::WorkspaceChanged));
        self.overlay.notice = Some(K::WorkspaceChanged);
        self.notify_drawer(cx);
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
                    let Some(edit) = entry.replay(&open, undo, &active)? else {
                        return Ok(None);
                    };
                    edit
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
            let evicted = p.language.history.commit(action, &mut tx);
            tx.accept();
            retire((tx, evicted), cx);
            s.focus_editor(w, cx);
            cx.notify()
        });
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::*;
    use crate::shell::tests::{Temp, WORKFLOW, project_window};
    use std::fs;
    use typeditor_core::lsp::LspClient;

    use workspace_edit::tests::edit;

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
                    locations: vec![location(temp.0.join("main.typ")), location(target.clone())],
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
    fn workspace_edit_keeps_dirty_buffers_undoable_and_replaces_closed_file() -> io::Result<()> {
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
        v.update(|w, cx| second.update(cx, |e, cx| assert!(e.insert_text(Some(0..0), "!", w, cx))));
        v.run_until_parked();
        v.simulate_keystrokes(undo);
        v.run_until_parked();
        assert_eq!(contents(&mut v), after);
        v.update(|w, cx| {
            second
                .read(cx)
                .focus_handle(cx)
                .dispatch_action(&gpui_component::input::Undo, w, cx)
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
        v.update(|w, cx| first.update(cx, |e, cx| assert!(e.insert_text(Some(0..0), "!", w, cx))));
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

    pub(super) fn sidecar() -> Option<PathBuf> {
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
        let result = Transaction::stage(&root.0, open, batch, true).and_then(Transaction::publish);
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::ResourceBusy));
        assert_eq!(fs::read_to_string(lib)?, newer);
        assert_eq!(fs::read_to_string(main)?, source);
        Ok(())
    }
}
