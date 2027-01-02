use crate::shell::{settings::BibView, *};
use gpui_component::input::{Redo, Undo};

use super::BibManagerView;

const ENTRIES_CONTEXT: &str = "BibEntries";

struct BibHistoryBindings;
impl Global for BibHistoryBindings {}

impl Tab {
    pub(in crate::shell) fn is_bib(path: &Path) -> bool {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bib"))
    }

    pub(in crate::shell) fn bib_entries(&self) -> Option<&Entity<BibManagerView>> {
        self.bib
            .as_ref()
            .filter(|_| self.bib_view == BibView::Entries)
    }

    pub(in crate::shell) fn make_bib_manager(
        &self,
        root: &Path,
        settings: &Settings,
        counts: Arc<HashMap<String, usize>>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Entity<BibManagerView> {
        let workbench = cx.weak_entity();
        let manager = cx.new(|cx| {
            BibManagerView::new(
                Some(workbench),
                self.view.clone(),
                root.to_owned(),
                self.path.clone(),
                settings,
                w,
                cx,
            )
        });
        manager.update(cx, |view, cx| view.set_counts(counts, cx));
        manager
    }

    pub(in crate::shell) fn bib_history_scope(&self, panel: Div, cx: &App) -> Div {
        let undo = self.view.focus_handle(cx);
        let redo = undo.clone();
        panel
            .key_context(ENTRIES_CONTEXT)
            .on_action(move |_: &Undo, w, cx| undo.dispatch_action(&Undo, w, cx))
            .on_action(move |_: &Redo, w, cx| redo.dispatch_action(&Redo, w, cx))
    }
}

impl Workbench {
    pub(super) fn show_bib_diagnostic_source(
        &mut self,
        manager: EntityId,
        byte: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(tab) = self.active().filter(|tab| {
            tab.bib_entries()
                .is_some_and(|view| view.entity_id() == manager)
        }) else {
            return;
        };
        let editor = tab.view.clone();
        self.set_bib_view(BibView::Source, w, cx);
        editor.update(cx, |view, cx| view.select_range(byte..byte, w, cx));
    }

    pub(in crate::shell) fn bind_bib_history(cx: &mut App) {
        if cx.has_global::<BibHistoryBindings>() {
            return;
        }
        let (undo, redo) = if cfg!(target_os = "macos") {
            ("cmd-z", "cmd-shift-z")
        } else {
            ("ctrl-z", "ctrl-y")
        };
        cx.bind_keys([
            KeyBinding::new(undo, Undo, Some(ENTRIES_CONTEXT)),
            KeyBinding::new(redo, Redo, Some(ENTRIES_CONTEXT)),
        ]);
        cx.set_global(BibHistoryBindings);
    }

    pub(in crate::shell) fn guard_bib_editor_focus(
        view: &Editor,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Subscription {
        let editor_focus = view.focus_handle(cx);
        let source = editor_focus.clone();
        cx.on_focus(&editor_focus, w, move |s, w, cx| {
            s.restore_bib_focus(&source, w, cx);
        })
    }

    pub(in crate::shell) fn restore_bib_focus(
        &self,
        editor_focus: &FocusHandle,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        // Editor edits can focus their caret before the window's focus listener runs.
        if editor_focus.is_focused(w)
            && let Some(tab) = self.active()
            && tab.bib_entries().is_some()
            && tab.view.focus_handle(cx) == *editor_focus
            && let Some(focus) = &tab.bib_focus
        {
            w.focus(focus, cx);
        }
    }

    pub(in crate::shell) fn attach_bib_manager(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        let Some(project) = &self.session.project else {
            return;
        };
        let Some(tab) = self.session.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if tab.bib_focus.is_none() || tab.bib_view != BibView::Entries || tab.bib.is_some() {
            return;
        }
        tab.bib = Some(tab.make_bib_manager(
            project.root(),
            &self.settings,
            self.session.citations.counts(),
            w,
            cx,
        ));
    }

    pub(in crate::shell) fn set_bib_view(&mut self, mode: BibView, w: &mut Window, cx: &mut Cx) {
        let Some(TabId::Text(id)) = self.session.active else {
            return;
        };
        let Some(tab) = self.session.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if tab.bib_focus.is_none() || tab.bib_view == mode {
            return;
        }
        tab.bib_view = mode;
        if mode == BibView::Entries {
            self.close_find(cx);
        }
        self.attach_bib_manager(id, w, cx);
        self.focus_editor(w, cx);
        cx.notify();
    }

    pub(in crate::shell) fn refresh_bib_settings(&mut self, w: &mut Window, cx: &mut Cx) {
        for manager in self.session.tabs.iter().filter_map(|tab| tab.bib.as_ref()) {
            manager.update(cx, |view, cx| view.settings_changed(&self.settings, w, cx));
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::*;
    use crate::shell::tests::{Temp, WORKFLOW, project_window, welcome_window};
    use std::fs;
    use std::prelude::v1::test;

    const BIB: &str = "@article{sample, title={Sample}}\n";

    fn open_bib(
        temp: &Temp,
        visual: &mut VisualTestContext,
        shell: &Entity<Workbench>,
        source: &str,
    ) -> FileId {
        let path = temp.0.join("sources.BIB");
        fs::write(&path, source).unwrap();
        let id = visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let p = s.session.project.as_ref().unwrap();
                let project::TabContent::Document(doc) = Opened::inspect(&p.vfs, &path).unwrap()
                else {
                    panic!("BibTeX file should open as an editable document");
                };
                let id = doc.id;
                s.add_tab(*doc, w, cx);
                s.activate(id, w, cx);
                id
            })
        });
        visual.run_until_parked();
        id
    }

    #[test]
    fn default_entries_routes_history_and_keeps_the_manager_across_tabs_and_modes() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut visual, shell) = project_window("Hello");
        assert!(visual.debug_bounds("bib-view-switch").is_none());
        let main = visual.update(|_, cx| {
            let tab = shell.read(cx).active().unwrap();
            assert!(tab.bib.is_none() && tab.bib_focus.is_none());
            tab.id
        });
        let bib = open_bib(&temp, &mut visual, &shell, BIB);
        let (editor, manager) = visual.update(|w, cx| {
            let tab = shell.read(cx).active().unwrap();
            assert_eq!(tab.bib_view, BibView::Entries);
            assert!(tab.bib_focus.as_ref().unwrap().is_focused(w));
            (tab.view.clone(), tab.bib_entries().unwrap().entity_id())
        });
        assert!(visual.debug_bounds("bib-manager-viewport").is_some());

        // Manager edits use this editor API and can request focus on the caret.
        visual.update(|w, cx| {
            editor.update(cx, |view, cx| {
                assert!(view.insert_text(Some(0..0), "% edit\n", w, cx))
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| assert!(!editor.focus_handle(cx).is_focused(w)));
        let read = |visual: &mut VisualTestContext| {
            visual.update(|_, cx| editor.read(cx).snapshot().to_string())
        };
        let edited = format!("% edit\n{BIB}");
        visual.simulate_keystrokes("x");
        assert_eq!(read(&mut visual), edited);
        visual.simulate_keystrokes("backspace delete");
        assert_eq!(read(&mut visual), edited);
        let (undo, redo) = if cfg!(target_os = "macos") {
            ("cmd-z", "cmd-shift-z")
        } else {
            ("ctrl-z", "ctrl-y")
        };
        visual.simulate_keystrokes(undo);
        assert_eq!(read(&mut visual), BIB);
        visual.simulate_keystrokes(redo);
        assert_eq!(read(&mut visual), edited);

        visual.update(|w, cx| shell.update(cx, |s, cx| s.layout(LayoutPreset::Write, w, cx)));
        visual.run_until_parked();
        let source = visual.debug_bounds("bib-source").unwrap();
        assert_eq!(source.size.height, px(26.));
        visual.simulate_click(source.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-manager-viewport").is_none());
        visual.update(|w, cx| {
            assert!(editor.focus_handle(cx).is_focused(w));
            assert_eq!(shell.read(cx).active().unwrap().bib_view, BibView::Source);
        });

        let entries = visual.debug_bounds("bib-entries").unwrap();
        visual.simulate_click(entries.center(), Default::default());
        visual.run_until_parked();
        visual.update(|w, cx| shell.update(cx, |s, cx| s.activate(main, w, cx)));
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-view-switch").is_none());
        visual.update(|w, cx| shell.update(cx, |s, cx| s.activate(bib, w, cx)));
        visual.run_until_parked();
        visual.update(|w, cx| {
            let tab = shell.read(cx).active().unwrap();
            assert_eq!(tab.bib_entries().unwrap().entity_id(), manager);
            assert!(tab.bib_focus.as_ref().unwrap().is_focused(w));
        });
        app.quit();
    }

    #[test]
    fn persisted_source_default_attaches_lazily_and_close_releases_the_manager() {
        let _lane = WORKFLOW.lock();
        let temp = Temp::new();
        fs::write(temp.0.join("main.typ"), "Hello").unwrap();
        let path = temp.0.join("settings.json");
        fs::write(&path, r#"{"bib_view":"source"}"#).unwrap();
        let mut settings = Settings::load_from(path);
        assert_eq!(settings.bib_view, BibView::Source);
        settings.reduce = true;
        settings.set_probe_state(false, true);
        let (project, doc) = Project::open(
            ProjectConfig::new(&temp.0, "main.typ"),
            vec![],
            settings.clone(),
        )
        .unwrap();
        let (app, mut visual, shell) = welcome_window(settings, size(px(1440.), px(900.)));
        visual.update(|w, cx| shell.update(cx, |s, cx| s.install(project, doc, false, w, cx)));
        let bib = open_bib(&temp, &mut visual, &shell, BIB);
        assert!(visual.debug_bounds("bib-manager-viewport").is_none());
        visual.update(|w, cx| {
            let tab = shell.read(cx).active().unwrap();
            assert_eq!(tab.bib_view, BibView::Source);
            assert!(tab.bib.is_none() && tab.view.focus_handle(cx).is_focused(w));
        });

        let entries = visual.debug_bounds("bib-entries").unwrap();
        visual.simulate_click(entries.center(), Default::default());
        visual.run_until_parked();
        let manager = visual.update(|w, cx| {
            let weak = shell
                .read(cx)
                .active()
                .unwrap()
                .bib_entries()
                .unwrap()
                .downgrade();
            shell.update(cx, |s, cx| s.close_tab(bib, false, w, cx));
            weak
        });
        visual.run_until_parked();
        assert!(manager.upgrade().is_none());
        app.quit();
    }

    #[test]
    fn find_from_entries_opens_source_with_input_focus() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut visual, shell) = project_window("Hello");
        open_bib(&temp, &mut visual, &shell, BIB);
        let manager = visual.update(|_, cx| {
            shell
                .read(cx)
                .active()
                .unwrap()
                .bib_entries()
                .unwrap()
                .entity_id()
        });

        visual.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-f"
        } else {
            "ctrl-f"
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("find-query").is_some());
        visual.update(|w, cx| {
            let s = shell.read(cx);
            let tab = s.active().unwrap();
            assert_eq!(tab.bib_view, BibView::Source);
            assert!(s.find_input_focused(&tab.view, w, cx));
        });
        visual.simulate_input("title");
        visual.run_until_parked();
        visual.update(|_, cx| {
            let editor = shell.read(cx).editor().unwrap();
            assert_eq!(editor.read(cx).find_status().total, 1);
            assert_eq!(editor.read(cx).snapshot().to_string(), BIB);
        });

        let entries = visual.debug_bounds("bib-entries").unwrap();
        visual.simulate_click(entries.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("find-query").is_none());
        visual.update(|w, cx| {
            let s = shell.read(cx);
            let tab = s.active().unwrap();
            assert!(s.find.is_none());
            assert_eq!(tab.bib_entries().unwrap().entity_id(), manager);
            assert!(tab.bib_focus.as_ref().unwrap().is_focused(w));
        });
        app.quit();
    }

    #[test]
    fn diagnostics_localize_and_both_source_buttons_focus_the_byte_offset() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut visual, shell) = project_window("Hello");
        let source = "% 文献\r\n@book{书}\r\n@comment{译📚} @misc{书}\r\n@article";
        open_bib(&temp, &mut visual, &shell, source);
        visual.update(|w, cx| shell.update(cx, |s, cx| s.layout(LayoutPreset::Write, w, cx)));
        visual.run_until_parked();
        let (editor, manager) = visual.update(|_, cx| {
            let tab = shell.read(cx).active().unwrap();
            (tab.view.clone(), tab.bib_entries().unwrap().clone())
        });
        visual.update(|_, cx| {
            let view = manager.read(cx);
            assert!(view.is_current(cx));
            assert_eq!(view.doc.diagnostics.len(), 2);
            assert_eq!(
                view.diagnostic_message().unwrap(),
                "发现 2 处 BibTeX 格式问题 · 第 3 行第 20 列：引用键已存在。"
            );
        });
        let locate_zh = visual.debug_bounds("bib-locate-source").unwrap();
        assert_eq!(locate_zh.size.height, px(26.));
        assert!(locate_zh.size.width > px(52.));
        assert!(visual.debug_bounds("bib-open-source").is_none());
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.use_builtin_locale(true);
                s.refresh_bib_settings(w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert_eq!(
                manager.read(cx).diagnostic_message().unwrap(),
                "BibTeX format issues: 2 · Line 3, column 20: This citation key already exists."
            );
        });
        let locate_en = visual.debug_bounds("bib-locate-source").unwrap();
        assert!(locate_en.size.width > px(80.));
        visual.simulate_click(locate_en.center(), Default::default());
        visual.run_until_parked();
        let assert_source = |visual: &mut VisualTestContext, offset| {
            visual.update(|w, cx| {
                assert_eq!(shell.read(cx).active().unwrap().bib_view, BibView::Source);
                assert!(editor.focus_handle(cx).is_focused(w));
                let selection = editor.read(cx).selection();
                assert_eq!(
                    (selection.anchor_utf8, selection.head_utf8),
                    (offset, offset)
                );
            });
        };
        assert_source(&mut visual, source.rfind('书').unwrap());

        let malformed = "% 文献\r\n@article";
        visual.update(|w, cx| {
            editor.update(cx, |view, cx| {
                assert!(view.insert_text(Some(0..source.len()), malformed, w, cx));
            });
            shell.update(cx, |s, cx| s.set_bib_view(BibView::Entries, w, cx));
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let view = manager.read(cx);
            assert_eq!(
                view.diagnostic_message().unwrap(),
                "BibTeX format issues: 1 · Line 2, column 9: Expected an opening brace or parenthesis"
            );
        });
        let open = visual.debug_bounds("bib-open-source").unwrap();
        assert_eq!(open.size.height, px(26.));
        assert!(open.size.width > px(70.));
        visual.simulate_click(open.center(), Default::default());
        visual.run_until_parked();
        assert_source(&mut visual, malformed.len());
        app.quit();
    }

    #[test]
    fn diagnostics_suppress_stale_navigation_and_distinguish_empty_and_filtered_states() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut visual, shell) = project_window("Hello");
        let main = visual.update(|_, cx| shell.read(cx).active().unwrap().id);
        let malformed = "@article";
        let reloaded = "@chapter";
        let bib = open_bib(&temp, &mut visual, &shell, malformed);
        let (editor, manager, stamp) = visual.update(|_, cx| {
            let tab = shell.read(cx).active().unwrap();
            let manager = tab.bib_entries().unwrap();
            (tab.view.clone(), manager.clone(), manager.read(cx).stamp())
        });
        assert!(visual.debug_bounds("bib-open-source").is_some());
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| s.activate(main, w, cx));
            manager.update(cx, |view, cx| view.open_diagnostic_source(stamp, w, cx));
            assert_eq!(shell.read(cx).active().unwrap().id, main);
            shell.update(cx, |s, cx| s.activate(bib, w, cx));
            assert_eq!(shell.read(cx).active().unwrap().bib_view, BibView::Entries);
            let path = shell.read(cx).active().unwrap().path.clone();
            editor.update(cx, |view, cx| {
                let replacement = EditorDocument::from_source(
                    &path,
                    stamp.1,
                    BuildId::default(),
                    typst_syntax::Source::detached(reloaded),
                );
                view.reload_document(replacement, cx);
            });
            manager.update(cx, |view, cx| {
                view.reloaded(cx);
                assert!(view.diagnostic_banner(cx).is_none());
                view.open_diagnostic_source(stamp, w, cx);
            });
            assert_eq!(shell.read(cx).active().unwrap().bib_view, BibView::Entries);
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            let current_stamp = manager.update(cx, |view, cx| {
                assert!(view.is_current(cx));
                assert_eq!(view.stamp().1, stamp.1);
                assert_ne!(view.stamp().0, stamp.0);
                view.open_diagnostic_source(stamp, w, cx);
                view.stamp()
            });
            assert_eq!(shell.read(cx).active().unwrap().bib_view, BibView::Entries);
            editor.update(cx, |view, cx| {
                assert!(view.insert_text(Some(0..reloaded.len()), "", w, cx));
            });
            manager.update(cx, |view, cx| {
                assert!(view.diagnostic_banner(cx).is_none());
                view.open_diagnostic_source(current_stamp, w, cx);
            });
            assert_eq!(shell.read(cx).active().unwrap().bib_view, BibView::Entries);
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-locate-source").is_none());
        assert!(visual.debug_bounds("bib-open-source").is_none());
        assert!(visual.debug_bounds("bib-card-viewport").is_none());

        visual.update(|w, cx| {
            editor.update(cx, |view, cx| {
                assert!(view.insert_text(Some(0..0), BIB, w, cx));
            });
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-card-viewport").is_some());
        let search = visual.debug_bounds("bib-search").unwrap();
        visual.simulate_click(search.center(), Default::default());
        visual.simulate_input("no matching entry");
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-card-viewport").is_none());
        assert!(visual.debug_bounds("bib-locate-source").is_none());
        assert!(visual.debug_bounds("bib-open-source").is_none());
        app.quit();
    }
}
