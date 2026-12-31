//! The UI captures persistent rope snapshots. All conversion, walking,
//! matching, range validation, staging and disk writes happen off-thread.
use super::*;
use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};
use typeditor_core::search::{self, SearchEvent, SearchMatch, SearchQuery};
use typeditor_sidebar::panels::search::{Replacement, Request, SearchPanel};

const DEBOUNCE: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(super) struct Controller {
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    root: Option<PathBuf>,
    search_stale: bool,
    jump: Option<(PathBuf, SearchMatch, u64)>,
}

impl Controller {
    fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task = None;
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel();
    }
}

type Buffers = Vec<(PathBuf, Rope)>;

async fn stream(
    root: PathBuf,
    query: SearchQuery,
    buffers: Buffers,
    clean_open: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
    tx: async_channel::Sender<Vec<SearchEvent>>,
) {
    let mut overlays = HashMap::new();
    for (path, rope) in buffers {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        overlays.insert(path, rope.to_string());
    }
    // The core open-only mode enumerates the supplied map and skips walking.
    // Source clean entries directly from disk without snapshotting any editors.
    for path in clean_open {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            overlays.insert(path, text);
        }
    }
    let rx = search::search_workspace(root, query, Some(overlays), cancel.clone());
    // A single bounded async handoff per batch. Never poll an idle window.
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        let until = Instant::now() + Duration::from_millis(12);
        while batch.len() < 1024
            && let Ok(event) = rx.recv_deadline(until)
        {
            batch.push(event);
        }
        if cancel.load(Ordering::Relaxed) || tx.send(batch).await.is_err() {
            break;
        }
    }
}

struct Edit {
    path: PathBuf,
    range: Range<usize>,
    text: String,
}
struct Changes {
    edits: Vec<Edit>,
    count: usize,
    files: usize,
}

// A single undo record per buffer, excluding the untouched prefix and suffix.
// Cut at scalar boundaries even when two characters share UTF-8 bytes.
fn difference(path: PathBuf, before: &str, mut after: String) -> Edit {
    let prefix = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let start = before.floor_char_boundary(prefix);
    let suffix = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let end = before.ceil_char_boundary(before.len() - suffix);
    after.truncate(after.len() - (before.len() - end));
    after.drain(..start);
    Edit {
        path,
        range: start..end,
        text: after,
    }
}

fn apply(root: &Path, plan: Replacement, buffers: Buffers) -> Result<Changes, String> {
    let overlays: HashMap<_, _> = buffers
        .into_iter()
        .map(|(path, rope)| (path, rope.to_string()))
        .collect();
    // The panel already removed dismissed files and offsets from its batches.
    let files: Vec<_> = plan.files.into_iter().map(Arc::unwrap_or_clone).collect();
    let changed = search::replace_in_files(
        root,
        &files,
        &plan.query,
        &plan.spec,
        Some(&overlays),
        &Default::default(),
    )
    .map_err(|e| e.to_string())?;
    let mut edits = Vec::new();
    for (path, text) in changed.updated_overlays {
        let before = overlays
            .get(&path)
            .ok_or_else(|| search::SearchError::Stale(path.clone()).to_string())?;
        edits.push(difference(path, before, text));
    }
    Ok(Changes {
        edits,
        count: changed.replacements_made,
        files: changed.files_modified,
    })
}

impl Workbench {
    fn search_panel(&self, cx: &App) -> Entity<SearchPanel> {
        self.session.sidebar.read(cx).workspace_search.clone()
    }

    pub(super) fn show_workspace_search(&mut self, expand: bool, w: &mut Window, cx: &mut Cx) {
        if self.explorer().is_none() {
            return;
        }
        self.session.sidebar.update(cx, |s, cx| {
            s.update_model(cx, |m| m.show(SidebarTab::Search))
        });
        self.search_panel(cx)
            .update(cx, |s, cx| s.focus_query(Some(expand), w, cx));
        cx.notify();
    }

    pub(super) fn bind_workspace_search(&self, w: &mut Window, cx: &mut Cx) -> Subscription {
        cx.subscribe_in(
            &self.search_panel(cx),
            w,
            |s, _, event: &Request, w, cx| match event {
                Request::Run { immediate } => s.run_workspace_search(*immediate, cx),
                Request::Replace(plan) => s.replace_workspace(plan.clone(), w, cx),
                Request::Open(path, hit) => {
                    s.find.clear(cx);
                    s.intent(AppIntent::OpenFile(path.clone()), w, cx);
                    s.workspace_search.jump = Some((path.clone(), hit.clone(), s.nav.nav_serial));
                    s.sync_search_target(w, cx);
                    cx.notify();
                }
                Request::FocusEditor => {
                    s.session
                        .sidebar
                        .update(cx, |s, cx| s.update_model(cx, |m| m.dismiss_overlay()));
                    s.focus_editor(w, cx);
                }
            },
        )
    }

    fn buffers(&self, cx: &App) -> Buffers {
        self.session
            .tabs
            .iter()
            .filter(|t| t.dirty(cx))
            .map(|t| (t.path.clone(), t.view.read(cx).snapshot()))
            .collect()
    }

    fn search_visible(&self, cx: &App) -> bool {
        let model = self.session.sidebar.read(cx).model();
        model.placement().visible && model.active() == SidebarTab::Search
    }

    pub(super) fn search_visibility_changed(&mut self, cx: &mut Cx) {
        if !self.search_visible(cx) {
            if self.workspace_search.task.is_some() {
                self.workspace_search.cancel();
                self.workspace_search.search_stale = true;
            }
        } else if self.workspace_search.search_stale
            || self.workspace_search.root.as_deref()
                != self.explorer().map(|tree| tree.root.as_path())
        {
            self.run_workspace_search(false, cx);
        }
    }

    pub(super) fn search_changed(&mut self, cx: &mut Cx) {
        self.workspace_search.search_stale = true;
        if self.search_visible(cx) {
            self.run_workspace_search(false, cx);
        }
    }

    pub(super) fn search_tab_changed(&mut self, cx: &mut Cx) {
        if self.search_panel(cx).read(cx).query().only_open_files {
            self.search_changed(cx);
        }
    }

    fn run_workspace_search(&mut self, immediate: bool, cx: &mut Cx) {
        if !self.search_visible(cx) {
            self.workspace_search.search_stale = true;
            return;
        }
        self.workspace_search.search_stale = false;
        self.workspace_search.cancel();
        let panel = self.search_panel(cx);
        let query = panel.read(cx).query().clone();
        panel.update(cx, |s, cx| s.begin(cx));
        self.workspace_search.root = self.explorer().map(|tree| tree.root.clone());
        let Some(root) = self.workspace_search.root.clone() else {
            return;
        };
        if query.pattern.is_empty() {
            return;
        }
        let clean_open = if query.only_open_files {
            self.session
                .tabs
                .iter()
                .filter(|t| !t.dirty(cx))
                .map(|t| t.path.clone())
                .collect()
        } else {
            Vec::new()
        };
        let buffers = self.buffers(cx);
        let cancel = Arc::new(AtomicBool::new(false));
        self.workspace_search.cancel = cancel.clone();
        self.workspace_search.task = Some(cx.spawn(async move |shell, cx| {
            if !immediate {
                cx.background_executor().timer(DEBOUNCE).await;
            }
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let (tx, rx) = async_channel::bounded(2);
            let flag = cancel.clone();
            cx.background_spawn(stream(root, query, buffers, clean_open, flag, tx))
                .detach();
            while let Ok(batch) = rx.recv().await {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                panel.update(cx, |s, cx| s.receive(batch, cx));
            }
            let _ = shell.update(cx, |s, _| {
                if Arc::ptr_eq(&cancel, &s.workspace_search.cancel)
                    && let Some(task) = s.workspace_search.task.take()
                {
                    task.detach();
                }
            });
        }));
    }

    fn select_search_match(&mut self, path: &Path, hit: SearchMatch, w: &mut Window, cx: &mut Cx) {
        let Some(tab) = self.active().filter(|t| t.path == path) else {
            return;
        };
        let rope = tab.view.read(cx).snapshot();
        let r = hit.byte_range;
        // The file may have changed during asynchronous tab activation.
        // Compare the bounded preview at its original (possibly cropped) offset.
        let start = r.start.checked_sub(hit.match_in_preview.start);
        let current = start.is_some_and(|start| {
            let end = start + hit.line_text.len();
            end <= rope.len()
                && rope.is_char_boundary(start)
                && rope.is_char_boundary(end)
                && rope.slice(start..end) == hit.line_text.as_str()
        });
        if !current
            || tab.conflict
            || r.end > rope.len()
            || !rope.is_char_boundary(r.end)
            || navigation::coordinates(&rope, r.start)
                .is_none_or(|(line, _)| line + 1 != hit.line_number)
        {
            self.notify_error(K::FileChanged, name(path), cx);
            self.run_workspace_search(true, cx);
            return;
        }
        tab.view.update(cx, |e, cx| e.select_range(r, w, cx));
        // SelectionChanged retires older follow requests. Wait for that event
        // before issuing the explicit jump, keeping the editor in view.
        let serial = self.nav.nav_serial;
        let weak = cx.weak_entity();
        w.defer(cx, move |w, cx| {
            let _ = weak.update(cx, |s, cx| {
                if s.nav.nav_serial == serial
                    && s.layout.preview_visible
                    && s.layout.grid.fits_pair()
                    && s.layout.preset == LayoutPreset::Split
                {
                    s.jump_to_preview(w, cx);
                    s.focus_editor(w, cx);
                }
            });
        });
    }

    /// Normal navigation may finish synchronously or on a later frame.
    pub(super) fn sync_search_target(&mut self, w: &mut Window, cx: &mut Cx) {
        self.find.sync_target(self.editor(), cx);
        if let Some((path, hit, serial)) = self.workspace_search.jump.take() {
            if self.active().is_some_and(|tab| tab.path == path) {
                let serial = self.nav.nav_serial;
                let weak = cx.weak_entity();
                w.defer(cx, move |w, cx| {
                    let _ = weak.update(cx, |s, cx| {
                        if s.nav.nav_serial == serial {
                            s.select_search_match(&path, hit, w, cx);
                        }
                    });
                });
            } else if serial == self.nav.nav_serial || self.session.loading {
                self.workspace_search.jump = Some((path, hit, serial));
            }
        }
    }

    fn replace_workspace(&mut self, plan: Replacement, w: &mut Window, cx: &mut Cx) {
        let panel = self.search_panel(cx);
        let Some(root) = self
            .explorer()
            .map(|e| e.root.clone())
            .filter(|root| Some(root) == self.workspace_search.root.as_ref())
        else {
            panel.update(cx, |p, cx| {
                p.finish_replace(Err(self.t(K::FileChanged)), cx)
            });
            return;
        };
        // Replacement must route every targeted open file through the editor
        // undo stack, even when a clean file was searched on disk.
        let targets: std::collections::HashSet<_> =
            plan.files.iter().map(|file| &file.path).collect();
        let buffers = self
            .session
            .tabs
            .iter()
            .filter(|t| targets.contains(&t.path))
            .map(|t| (t.path.clone(), t.view.read(cx).snapshot()))
            .collect();
        let versions: HashMap<_, _> = self
            .session
            .tabs
            .iter()
            .map(|t| {
                (
                    t.path.clone(),
                    (t.view.entity_id(), t.view.read(cx).revision()),
                )
            })
            .collect();
        if self.session.tabs.iter().any(|tab| {
            (tab.conflict || tab.view.read(cx).is_composing(cx))
                && plan.files.iter().any(|f| f.path == tab.path)
        }) {
            panel.update(cx, |p, cx| {
                p.finish_replace(Err(self.t(K::FileChanged)), cx)
            });
            return;
        }
        work(
            w,
            cx,
            move || apply(&root, plan, buffers),
            move |s, changes, w, cx| {
                let result = changes.and_then(|changes| {
                    let mut staged = vec![];
                    for edit in changes.edits {
                        let Some(tab) = s.session.tabs.iter().find(|t| t.path == edit.path) else {
                            return Err(s.t(K::FileChanged));
                        };
                        let view = tab.view.read(cx);
                        if tab.conflict
                            || view.is_composing(cx)
                            || versions.get(&edit.path)
                                != Some(&(tab.view.entity_id(), view.revision()))
                        {
                            return Err(s.t(K::FileChanged));
                        }
                        staged.push((tab.view.clone(), edit));
                    }
                    let focus = w.focused(cx);
                    for (view, edit) in staged {
                        if !view.update(cx, |e, cx| {
                            e.insert_text(Some(edit.range), &edit.text, w, cx)
                        }) {
                            return Err(s.t(K::FileChanged));
                        }
                    }
                    if let Some(focus) = focus {
                        w.focus(&focus, cx);
                    }
                    Ok((changes.count, changes.files))
                });
                panel.update(cx, |p, cx| p.finish_replace(result, cx));
                // Drain the editor Committed events before the immediate refresh.
                // Otherwise a debounced edit cancels the replacement results.
                cx.defer_in(w, |s, _, cx| s.run_workspace_search(true, cx));
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{Controller, Ordering, difference};
    use std::path::PathBuf;

    #[test]
    fn minimal_edits_do_not_cut_shared_utf8_prefixes_or_suffixes() {
        for (before, after) in [
            ("A中α", "A串α"),
            ("A中", "A丮"),
            ("🌑 a 🌙", "🌒 a 🌙"),
            ("", "新"),
            ("文", ""),
            ("xyz", "xyz"),
        ] {
            let edit = difference(PathBuf::new(), before, after.to_owned());
            let mut text = before.to_owned();
            text.replace_range(edit.range, &edit.text);
            assert_eq!(text, after);
        }
    }

    #[test]
    fn dropping_controller_cancels_the_walk() {
        let controller = Controller::default();
        let flag = controller.cancel.clone();
        assert!(!flag.load(Ordering::Relaxed));
        drop(controller);
        assert!(flag.load(Ordering::Relaxed));
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    mod gpui_workflows {
        use super::super::{DEBOUNCE, Ordering, SidebarTab};
        use crate::shell::tests::{WORKFLOW, project_window};
        use gpui::{VisualTestContext, point, px};
        use std::fs;

        fn click(v: &mut VisualTestContext, selector: &'static str) {
            v.run_until_parked();
            let rect = v
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing {selector}"));
            v.simulate_click(rect.center(), Default::default());
            v.run_until_parked();
        }
        fn edit(v: &mut VisualTestContext, selector: &'static str, text: &str) {
            v.run_until_parked();
            let rect = v.debug_bounds(selector).unwrap();
            v.simulate_click(
                point(rect.left() + px(10.), rect.center().y),
                Default::default(),
            );
            v.simulate_input(text);
            v.run_until_parked();
        }
        fn hover(v: &mut VisualTestContext, row: &'static str) {
            let rect = v.debug_bounds(row).unwrap();
            v.simulate_mouse_move(rect.center(), None, Default::default());
            v.run_until_parked();
        }
        const FIND: &str = if cfg!(target_os = "macos") {
            "cmd-shift-f"
        } else {
            "ctrl-shift-f"
        };
        const REPLACE: &str = if cfg!(target_os = "macos") {
            "cmd-shift-h"
        } else {
            "ctrl-shift-h"
        };

        #[test]
        fn hidden_edits_only_invalidate_and_reopen_search_uses_one_dirty_overlay() {
            let _lane = WORKFLOW.lock();
            let (dir, app, mut v, shell) = project_window("clean");
            for path in ["src/chapter.typ", "src/deeper/part.typ"] {
                v.update(|w, cx| {
                    shell.update(cx, |s, cx| {
                        s.settings.auto_save = false;
                        s.navigate(dir.0.join(path), None, w, cx);
                    })
                });
                v.run_until_parked();
            }
            v.simulate_keystrokes(FIND);
            v.simulate_input("needle");
            v.simulate_keystrokes("enter");
            v.run_until_parked();
            click(&mut v, "left-tool-search");
            let previous = v.update(|w, cx| {
                let s = shell.read(cx);
                assert!(!s.search_visible(cx));
                assert_eq!(s.session.tabs.len(), 3);
                assert!(s.buffers(cx).is_empty());
                let previous = s.workspace_search.cancel.clone();
                let editor = s.editor().unwrap();
                editor.update(cx, |e, cx| {
                    assert!(e.insert_text(Some(0..0), "needle", w, cx))
                });
                previous
            });
            v.run_until_parked();
            v.executor().advance_clock(DEBOUNCE);
            v.run_until_parked();
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert!(s.workspace_search.search_stale);
                assert!(s.workspace_search.task.is_none());
                assert!(std::sync::Arc::ptr_eq(
                    &previous,
                    &s.workspace_search.cancel
                ));
                let overlays = s.buffers(cx);
                assert_eq!(overlays.len(), 1);
                assert_eq!(overlays[0].0, dir.0.join("src/deeper/part.typ"));
            });
            click(&mut v, "left-tool-search");
            v.executor().advance_clock(DEBOUNCE);
            v.run_until_parked();
            assert!(v.debug_bounds("workspace-result-1").is_some());
            v.update(|_, cx| assert!(!shell.read(cx).workspace_search.search_stale));
            app.quit();
        }

        #[test]
        fn workspace_shortcuts_globs_ignore_open_only_and_jump() {
            let _lane = WORKFLOW.lock();
            let (dir, app, mut v, shell) = project_window("needle");
            fs::write(dir.0.join("src/chapter.typ"), "= 章节\n前 needle").unwrap();
            fs::write(dir.0.join("src/deeper/part.typ"), "needle").unwrap();
            fs::write(dir.0.join(".gitignore"), "src/deeper/\n").unwrap();
            click(&mut v, "left-tool-search");
            assert!(v.debug_bounds("search-query").is_some());
            v.simulate_keystrokes(FIND);
            v.simulate_input("nee");
            v.run_until_parked();
            let old = v.update(|_, cx| shell.read(cx).workspace_search.cancel.clone());
            v.simulate_input("dle");
            v.run_until_parked();
            assert!(old.load(Ordering::Relaxed));
            assert!(v.debug_bounds("workspace-result-0").is_none());
            v.executor().advance_clock(DEBOUNCE);
            v.run_until_parked();
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert_eq!(
                    s.session.sidebar.read(cx).model().active(),
                    SidebarTab::Search
                );
                assert_eq!(s.search_panel(cx).read(cx).query().pattern, "needle");
            });
            assert!(v.debug_bounds("workspace-result-3").is_some());
            assert!(v.debug_bounds("workspace-result-4").is_none());
            v.simulate_keystrokes("down left");
            v.run_until_parked();
            assert!(v.debug_bounds("workspace-result-3").is_none());
            v.simulate_keystrokes("right");
            v.run_until_parked();
            assert!(v.debug_bounds("workspace-result-3").is_some());
            click(&mut v, "search-layout");
            assert!(v.debug_bounds("workspace-result-4").is_some());
            click(&mut v, "search-fold");
            assert!(v.debug_bounds("workspace-result-2").is_none());
            click(&mut v, "search-fold");
            click(&mut v, "search-layout");
            click(&mut v, "search-details");
            for (button, field) in [
                ("search-open", "search-include"),
                ("search-ignore", "search-exclude"),
            ] {
                let control = v.debug_bounds(button).unwrap();
                let input = v.debug_bounds(field).unwrap();
                assert_eq!(control.center().y, input.center().y);
                assert!(control.right() < input.right() && control.left() > input.left());
            }
            click(&mut v, "search-ignore");
            assert!(v.debug_bounds("workspace-result-5").is_some());
            click(&mut v, "search-open");
            assert!(v.debug_bounds("workspace-result-2").is_none());
            click(&mut v, "search-open");
            edit(&mut v, "search-include", "src/**");
            edit(&mut v, "search-exclude", "**/deeper/**");
            v.simulate_keystrokes("enter");
            v.run_until_parked();
            assert!(v.debug_bounds("workspace-result-1").is_some());
            assert!(v.debug_bounds("workspace-result-2").is_none());
            click(&mut v, "workspace-result-1");
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert_eq!(s.active().unwrap().path, dir.0.join("src/chapter.typ"));
                let editor = s.editor().unwrap();
                let (text, lines) = editor.read(cx).selected_text().unwrap();
                assert_eq!(text, "needle");
                assert_eq!(lines, (2, 2));
            });
            app.quit();
        }

        #[test]
        fn file_and_single_replacements_use_inactive_dirty_buffers_and_real_files() {
            let _lane = WORKFLOW.lock();
            let (dir, app, mut v, shell) = project_window("saved");
            let closed = dir.0.join("src/deeper/part.typ");
            fs::write(&closed, "MATCH match").unwrap();
            let editor = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    // A tab switch normally flushes auto-save. Keep this one dirty.
                    s.settings.auto_save = false;
                    let e = s.editor().unwrap();
                    e.update(cx, |e, cx| {
                        assert!(e.insert_text(Some(5..5), " MATCH match", w, cx))
                    });
                    s.navigate(dir.0.join("src/chapter.typ"), None, w, cx);
                    e
                })
            });
            v.run_until_parked();
            v.simulate_keystrokes(REPLACE);
            v.run_until_parked();
            let expand = v.debug_bounds("search-expand").unwrap();
            let query = v.debug_bounds("search-query").unwrap();
            let replacement = v.debug_bounds("search-replacement").unwrap();
            assert_eq!(expand.top(), query.top());
            assert_eq!(expand.bottom(), replacement.bottom());
            assert_eq!(query.left(), replacement.left());
            assert!(expand.right() <= query.left());
            v.simulate_input("match");
            v.simulate_keystrokes("enter");
            v.run_until_parked();
            assert!(v.debug_bounds("workspace-result-5").is_some());
            edit(&mut v, "search-replacement", "next");
            click(&mut v, "search-preserve");
            hover(&mut v, "workspace-result-4");
            click(&mut v, "search-replace-4");
            assert_eq!(fs::read_to_string(&closed).unwrap(), "NEXT match");
            hover(&mut v, "workspace-result-0");
            click(&mut v, "search-replace-0");
            v.update(|_, cx| {
                assert_ne!(shell.read(cx).editor().unwrap(), editor);
                assert!(
                    shell
                        .read(cx)
                        .session
                        .tabs
                        .iter()
                        .any(|t| t.view == editor && t.dirty(cx))
                );
                assert_eq!(editor.read(cx).snapshot().to_string(), "saved NEXT next");
            });
            assert_eq!(fs::read_to_string(dir.0.join("main.typ")).unwrap(), "saved");
            app.quit();
        }
        #[test]
        fn replace_reviewed_disk_and_dirty_tabs_then_undo() {
            let _lane = WORKFLOW.lock();
            let (dir, app, mut v, shell) = project_window("saved");
            let chapter = dir.0.join("src/chapter.typ");
            let ignored = dir.0.join("src/deeper/part.typ");
            fs::write(&chapter, "needle needle").unwrap();
            fs::write(&ignored, "needle").unwrap();
            let editor = v.update(|w, cx| {
                let e = shell.read(cx).editor().unwrap();
                e.update(cx, |e, cx| {
                    assert!(e.insert_text(Some(5..5), " needle needle", w, cx))
                });
                e
            });
            v.run_until_parked();
            v.simulate_keystrokes(REPLACE);
            v.simulate_input("needle");
            v.simulate_keystrokes("enter");
            v.run_until_parked();
            assert!(v.debug_bounds("workspace-result-7").is_some());
            edit(&mut v, "search-replacement", "done");
            hover(&mut v, "workspace-result-1");
            click(&mut v, "search-replace-1");
            v.update(|_, cx| {
                assert_eq!(editor.read(cx).snapshot().to_string(), "saved done needle")
            });
            hover(&mut v, "workspace-result-3");
            click(&mut v, "search-dismiss-3");
            hover(&mut v, "workspace-result-4");
            click(&mut v, "search-dismiss-4");
            click(&mut v, "search-replace-all");
            assert!(v.debug_bounds("search-confirm").is_some());
            assert_eq!(fs::read_to_string(&chapter).unwrap(), "needle needle");
            click(&mut v, "search-confirm");
            v.update(|w, cx| {
                assert_eq!(editor.read(cx).snapshot().to_string(), "saved done done");
                assert!(shell.read(cx).active().unwrap().dirty(cx));
                editor.update(cx, |e, cx| e.focus(w, cx));
            });
            assert_eq!(fs::read_to_string(dir.0.join("main.typ")).unwrap(), "saved");
            assert_eq!(fs::read_to_string(&chapter).unwrap(), "needle done");
            assert_eq!(fs::read_to_string(&ignored).unwrap(), "needle");
            v.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-z"
            } else {
                "ctrl-z"
            });
            v.update(|_, cx| {
                assert_eq!(editor.read(cx).snapshot().to_string(), "saved done needle")
            });
            app.quit();
        }
    }
}
