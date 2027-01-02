use super::*;
use crate::shell::tests::Temp;
use std::prelude::v1::test;
use typst_syntax::Source;

const SAVED: FileRev = FileRev(7);
const SOURCE: &str = "% 输入\n@article{first, title = {原稿}, custom = \"literal\" # suffix}\n% separator\n@book{second, title = {Second}}\n";

#[test]
fn diagnostic_banner_ink_meets_aa_on_the_amber_wash_in_both_modes() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let ui = theme.ui();
        let wash =
            rgb(ui.bg_editor).blend(rgb(ui.diagnostic_warning).opacity(DIAGNOSTIC_WASH_OPACITY));
        let background = u32::from(wash) >> 8;
        for ink in [ui.text_primary, ui.text_secondary, ui.diagnostic_warning] {
            let ratio = crate::shell::tests::contrast(ink, background);
            assert!(ratio >= 4.5, "{mode:?} #{ink:06x} contrast {ratio:.2}");
        }
    }
}

struct Panes {
    editor: Editor,
    manager: Entity<BibManagerView>,
}

impl Render for Panes {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .child(div().flex_1().min_w_0().h_full().child(self.editor.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.manager.clone()),
            )
    }
}

fn document(path: &Path, rev: FileRev, text: &str) -> EditorDocument {
    EditorDocument::from_source(path, rev, BuildId::default(), Source::detached(text))
}

fn mounted() -> (
    Temp,
    TestAppContext,
    VisualTestContext,
    Editor,
    Entity<BibManagerView>,
) {
    let temp = Temp::new();
    let path = temp.0.join("refs.bib");
    std::fs::write(&path, SOURCE).unwrap();
    let mut settings = Settings::load_from(temp.0.join("settings.json"));
    settings.reduce = true;
    let theme = settings.theme();
    let bundle = settings.bundle();
    let mut app = TestAppContext::single();
    app.update(|cx| {
        gpui_component::init(cx);
        typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
    });
    let mut panes = None;
    let window = app.open_window(size(px(1000.), px(600.)), |w, cx| {
        let editor = cx.new(|cx| EditorView::new(document(&path, SAVED, SOURCE), &theme, w, cx));
        let manager = cx.new(|cx| {
            BibManagerView::new(None, editor.clone(), temp.0.clone(), path, &settings, w, cx)
        });
        panes = Some((editor.clone(), manager.clone()));
        let body = cx.new(|_| Panes { editor, manager });
        Root::new(body, w, cx)
    });
    let (editor, manager) = panes.unwrap();
    let visual = VisualTestContext::from_window(*window, &app);
    visual.run_until_parked();
    (temp, app, visual, editor, manager)
}

#[test]
fn manager_form_and_card_edits_use_single_lossless_editor_transactions() {
    let (temp, app, mut visual, editor, manager) = mounted();
    visual.update(|w, cx| {
        assert_eq!(editor.read(cx).revision(), SAVED);
        manager.update(cx, |view, cx| {
            assert!(view.is_current(cx));
            view.begin_form(Some(0), w, cx);
            view.fill_form("first", "修订稿 📚", w, cx);
            view.save_form(w, cx);
        });
    });
    visual.run_until_parked();
    let updated = SOURCE.replace("原稿", "修订稿 📚");
    visual.update(|w, cx| {
        assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 1));
        assert_eq!(snapshot_text(&editor.read(cx).snapshot()), updated);
        manager.update(cx, |view, cx| {
            assert!(view.form.is_none());
            view.set_tags(0, &["中文".into(), "研究".into(), "中文".into()], w, cx);
        });
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 2));
        manager.update(cx, |view, cx| {
            assert_eq!(view.doc.entries[0].tags(), ["中文", "研究"]);
            assert_eq!(
                view.doc.entries[0].field("custom").unwrap().raw_value,
                "\"literal\" # suffix"
            );
            view.begin_form(None, w, cx);
            view.fill_form("third", "新文献", w, cx);
            view.save_form(w, cx);
        });
    });
    visual.run_until_parked();
    let before_reorder = visual.update(|w, cx| {
        assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 3));
        manager.update(cx, |view, cx| {
            assert_eq!(view.doc.entries[2].title(), "新文献");
            let before = Arc::clone(&view.source);
            view.reorder(2, 0, w, cx);
            before
        })
    });
    visual.run_until_parked();
    let before_delete = visual.update(|w, cx| {
        assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 4));
        manager.update(cx, |view, cx| {
            let keys = view
                .doc
                .entries
                .iter()
                .map(|entry| entry.key.as_str())
                .collect::<Vec<_>>();
            assert_eq!(keys, ["third", "first", "second"]);
            assert!(view.source.contains("% separator\n"));
            let before = Arc::clone(&view.source);
            view.delete(1, w, cx);
            assert_eq!(view.notice, Some(K::BibDeleted));
            before
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 5));
        assert_eq!(manager.read(cx).doc.entries.len(), 2);
        assert!(
            manager
                .read(cx)
                .doc
                .entries
                .iter()
                .all(|entry| entry.key != "first")
        );
    });
    for (n, expected) in [before_delete, before_reorder].into_iter().enumerate() {
        visual.update(|w, cx| {
            editor
                .focus_handle(cx)
                .dispatch_action(&gpui_component::input::Undo, w, cx);
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 6 + n as u64));
            assert_eq!(
                snapshot_text(&editor.read(cx).snapshot()),
                expected.as_ref()
            );
            assert_eq!(manager.read(cx).source, expected);
            assert_eq!(manager.read(cx).notice, None);
        });
    }
    assert_eq!(
        std::fs::read_to_string(temp.0.join("refs.bib")).unwrap(),
        SOURCE
    );
    app.quit();
}

#[test]
fn editor_changes_and_equal_revision_reload_fence_stale_manager_actions() {
    let (temp, app, mut visual, editor, manager) = mounted();
    let latest = "% new source\n@misc{replacement, title = {最新}}\n";
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(Some(0..0), "拼", None, w, cx);
        });
        manager.update(cx, |view, cx| {
            assert!(view.is_current(cx));
            view.delete(0, w, cx);
            assert_eq!(view.notice, Some(K::SaveFailed));
        });
        editor.update(cx, |view, cx| {
            assert!(view.is_composing(cx));
            assert_eq!(view.revision(), SAVED);
            assert_eq!(snapshot_text(&view.snapshot()), SOURCE);
            view.replace_text_in_range(None, "", w, cx);
            assert!(!view.is_composing(cx));
        });

        manager.update(cx, |view, cx| view.begin_form(Some(0), w, cx));
        editor.update(cx, |view, cx| {
            assert!(view.insert_text(Some(0..0), "% changed\n", w, cx));
        });
        // The editor notification has yet to run. Check the live revision at the write boundary.
        manager.update(cx, |view, cx| {
            view.delete(0, w, cx);
            assert_eq!(view.notice, Some(K::BibStale));
        });
        assert_eq!(editor.read(cx).revision(), FileRev(SAVED.0 + 1));
    });
    visual.update(|w, cx| {
        let rev = editor.read(cx).revision();
        let path = temp.0.join("refs.bib");
        editor.update(cx, |view, cx| {
            view.reload_document(document(&path, rev, latest), cx)
        });
        manager.update(cx, |view, cx| {
            let old_stamp = view.stamp();
            view.reloaded(cx);
            assert!(!view.is_current(cx));
            assert!(view.form.is_none());
            // The same-revision old form/index cannot mutate its replacement document.
            view.reorder(0, 1, w, cx);
            assert_eq!(view.notice, Some(K::BibStale));
            assert_eq!(view.stamp(), old_stamp);
        });
        assert_eq!(snapshot_text(&editor.read(cx).snapshot()), latest);
        assert_eq!(editor.read(cx).revision(), rev);
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        manager.update(cx, |view, cx| {
            assert!(view.is_current(cx));
            assert_eq!(&*view.source, latest);
            assert_eq!(view.doc.entries[0].key, "replacement");
            view.begin_form(Some(0), w, cx);
        });
        editor.update(cx, |view, cx| {
            assert!(view.insert_text(Some(latest.len()..latest.len()), "% pending\n", w, cx));
        });
    });
    visual.update(|w, cx| {
        editor
            .focus_handle(cx)
            .dispatch_action(&gpui_component::input::Undo, w, cx);
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let view = manager.read(cx);
        assert!(view.is_current(cx));
        assert_eq!(view.rev, FileRev(SAVED.0 + 3));
        assert_eq!(&*view.source, latest);
        assert!(view.form.is_none());
        assert_eq!(view.notice, Some(K::BibStale));
    });
    app.quit();
}
