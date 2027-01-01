use super::*;
use crate::CitationCatalogEntry;
use gpui::Entity;

pub(super) fn entry(key: &str) -> CitationCatalogEntry {
    CitationCatalogEntry {
        key: key.into(),
        entry_type: "article".into(),
        title: "Language and Typesetting".into(),
        authors: "Ada Lovelace".into(),
        year: "1843".into(),
        abstract_snippet: "Notes on translating notation.".into(),
        ..Default::default()
    }
}

fn prepare(
    visual: &mut VisualTestContext,
    editor: &Entity<EditorView>,
    offset: usize,
    catalog: Arc<[CitationCatalogEntry]>,
) {
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            assert!(view.ide.binding.is_none());
            view.set_reduce_motion(true);
            view.set_citations(catalog);
            view.focus(window, cx);
            view.select(offset, offset, false, window, cx);
        });
    });
    visual.run_until_parked();
}

pub(super) fn choices(view: &EditorView) -> (&Menu, &[LspCompletionItem]) {
    let Some(Card::Completion(menu)) = view.ide.current() else {
        panic!("expected a completion menu");
    };
    let Choices::Lookup(items) = &*menu.choices else {
        panic!("expected completion choices");
    };
    (menu, items)
}

pub(super) fn completion_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-space"
    } else {
        "ctrl-space"
    }
}

#[test]
fn typing_at_opens_citation_choices_with_details_and_accepts_only_the_key() {
    for accept in ["enter", "tab"] {
        let (app, mut visual, editor) = mounted("See ");
        prepare(
            &mut visual,
            &editor,
            "See ".len(),
            Arc::from([entry("analytic"), entry("notes")]),
        );
        visual.simulate_input("@");
        let first = app.read(|cx| {
            let view = editor.read(cx);
            let (menu, items) = choices(view);
            assert_eq!(items.len(), 2);
            for (index, item) in items.iter().enumerate() {
                let (label, detail, _) = menu.choices.row(index, view.strings.as_ref());
                assert!(matches!(label.as_ref(), "analytic" | "notes"), "{label}");
                let detail = detail.expect("citation row detail");
                for field in ["Ada Lovelace", "1843", "Language and Typesetting"] {
                    assert!(detail.contains(field), "{detail}");
                }
                assert!(
                    item.documentation_markdown
                        .as_deref()
                        .is_some_and(|doc| doc.contains("Notes on translating notation."))
                );
            }
            menu.selected
        });
        visual.simulate_keystrokes("down");
        let selected = app.read(|cx| {
            let (menu, items) = choices(editor.read(cx));
            assert_ne!(menu.selected, first);
            assert!(menu.preview.is_some());
            assert!(menu.documentation.visible());
            items[menu.selected].label.clone()
        });
        #[cfg(debug_assertions)]
        {
            assert!(visual.debug_bounds("lsp-quickdoc").is_some());
            assert!(visual.debug_bounds("lsp-doc-plain").is_none());
        }
        visual.simulate_keystrokes("escape");
        app.read(|cx| assert!(!choices(editor.read(cx)).0.documentation.visible()));
        visual.simulate_keystrokes(accept);
        app.read(|cx| {
            let view = editor.read(cx);
            assert_eq!(view.snapshot(), format!("See @{selected}").as_str());
            assert!(view.ide.current().is_none());
        });
        visual
            .update(|window, cx| editor.update(cx, |view, cx| view.history_step(true, window, cx)));
        visual.run_until_parked();
        app.read(|cx| {
            let view = editor.read(cx);
            assert_eq!(view.snapshot(), "See @");
            assert!(view.ide.current().is_none());
        });
    }
}

#[test]
fn citation_enter_inserts_and_tab_replaces_the_remaining_key() {
    let prefix = "参阅 @文献:";
    for trailing in [". 下一条。", "[另见]、下一条。"] {
        let source = format!("{prefix}XY{trailing}");
        for (accept, suffix) in [("enter", "XY"), ("tab", "")] {
            let (app, mut visual, editor) = mounted(&source);
            prepare(
                &mut visual,
                &editor,
                prefix.len(),
                Arc::from([
                    entry("文献:入门"),
                    entry("非前缀-文献:入"),
                    entry("资料:进阶"),
                ]),
            );
            visual.simulate_keystrokes(completion_shortcut());
            app.read(|cx| {
                let (menu, items) = choices(editor.read(cx));
                assert_eq!(items[menu.selected].label, "文献:入门");
            });
            visual.simulate_keystrokes(accept);
            app.read(|cx| {
                let expected = format!("{prefix}入门{suffix}{trailing}");
                assert_eq!(editor.read(cx).snapshot(), expected.as_str());
            });
            visual.update(|window, cx| {
                editor.update(cx, |view, cx| view.history_step(true, window, cx))
            });
            app.read(|cx| assert_eq!(editor.read(cx).snapshot(), source.as_str()));
        }
    }
}

#[test]
fn explicit_cite_uses_the_typst_label_form_required_by_each_key() {
    let source = "See @work, then text.";
    for (key, expected) in [
        ("work.", "See #cite(<work.>), then text."),
        (
            "work/archive",
            "See #cite(label(\"work/archive\")), then text.",
        ),
    ] {
        let (app, mut visual, editor) = mounted(source);
        prepare(
            &mut visual,
            &editor,
            "See @work".len(),
            Arc::from([entry(key)]),
        );
        visual.simulate_keystrokes(completion_shortcut());
        app.read(|cx| {
            let (menu, items) = choices(editor.read(cx));
            assert_eq!(items[menu.selected].label, key);
        });
        visual.simulate_keystrokes("enter");
        app.read(|cx| assert_eq!(editor.read(cx).snapshot(), expected));
    }
}

#[test]
fn typing_at_and_explicit_completion_in_non_typst_files_do_not_show_citations() {
    for path in [
        "refs.bib",
        "notes.txt",
        "notes.md",
        "refs.yaml",
        "main.typ.bak",
    ] {
        let (app, mut visual, editor) = mounted("");
        visual.update(|_, cx| {
            editor.update(cx, |view, cx| {
                let doc = EditorDocument::from_source(
                    path,
                    FileRev(1),
                    BuildId::default(),
                    Source::detached(""),
                );
                view.reload_document(doc, cx);
            });
        });
        prepare(&mut visual, &editor, 0, Arc::from([entry("analytic")]));
        visual.simulate_input("@");
        app.read(|cx| assert!(editor.read(cx).ide.current().is_none(), "{path}"));
        visual.simulate_input("ana");
        visual.simulate_keystrokes(completion_shortcut());
        app.read(|cx| {
            let view = editor.read(cx);
            assert!(view.ide.current().is_none(), "{path}");
            assert_eq!(view.snapshot(), "@ana");
        });
    }
}

#[test]
fn replacing_a_catalog_retires_its_menu_and_invalidates_queued_work() {
    let old: Arc<[CitationCatalogEntry]> = Arc::from([entry("analytic-old")]);
    let new: Arc<[CitationCatalogEntry]> = Arc::from([entry("analytic-new")]);
    let weak_old = Arc::downgrade(&old);
    let weak_new = Arc::downgrade(&new);
    let (app, mut visual, editor) = mounted("@ana");
    prepare(&mut visual, &editor, "@ana".len(), old.clone());
    visual.simulate_keystrokes(completion_shortcut());
    let original = app.read(|cx| choices(editor.read(cx)).0.choices.clone());
    visual.update(|_, cx| editor.update(cx, |view, _| view.set_citations(old.clone())));
    visual.run_until_parked();
    app.read(|cx| {
        assert!(std::rc::Rc::ptr_eq(
            &original,
            &choices(editor.read(cx)).0.choices
        ))
    });

    visual.update(|_, cx| {
        editor.update(cx, |view, cx| {
            view.set_citations(new.clone());
            cx.notify();
        });
    });
    visual.run_until_parked();
    drop(old);
    assert!(weak_old.upgrade().is_none());
    app.read(|cx| assert!(editor.read(cx).ide.current().is_none()));
    visual.simulate_keystrokes("enter");
    app.read(|cx| assert_eq!(editor.read(cx).snapshot(), "@ana\n"));

    for replacement in [Arc::from([entry("analytic-third")]), Arc::from([])] {
        visual.update(|window, cx| {
            editor.update(cx, |view, cx| {
                view.set_citations(new.clone());
                view.select("@ana".len(), "@ana".len(), false, window, cx);
                view.trigger_completion(window, cx);
                assert!(view.ide.task.is_some());
                // This update runs before the queued background result can be applied.
                view.set_citations(replacement);
            });
        });
        visual.run_until_parked();
        app.read(|cx| assert!(editor.read(cx).ide.current().is_none()));
    }
    drop(new);
    assert!(weak_new.upgrade().is_none());
    visual.simulate_keystrokes(completion_shortcut());
    app.read(|cx| {
        let view = editor.read(cx);
        assert!(view.ide.current().is_none());
        assert_eq!(view.snapshot(), "@ana\n");
    });
    visual.simulate_keystrokes("enter");
    app.read(|cx| assert_eq!(editor.read(cx).snapshot(), "@ana\n\n"));
}

#[test]
fn rapid_citation_typing_publishes_the_latest_query_and_stays_closed_after_acceptance() {
    let (app, mut visual, editor) = mounted("");
    prepare(
        &mut visual,
        &editor,
        0,
        Arc::from([entry("analytic"), entry("atlas"), entry("beta")]),
    );
    visual.simulate_input("@");
    app.read(|cx| assert_eq!(choices(editor.read(cx)).1.len(), 3));
    // GPUI dispatches the character events before draining its executor.
    visual.simulate_input("anal");
    app.read(|cx| {
        let (menu, items) = choices(editor.read(cx));
        assert_eq!(menu.prefix.as_ref(), "anal");
        assert_eq!(items[menu.selected].label, "analytic");
    });
    visual.simulate_keystrokes("tab");
    app.read(|cx| {
        let view = editor.read(cx);
        assert_eq!(view.snapshot(), "@analytic");
        assert!(view.ide.current().is_none());
    });
    visual.simulate_input(", prose");
    app.read(|cx| {
        let view = editor.read(cx);
        assert_eq!(view.snapshot(), "@analytic, prose");
        assert!(view.ide.current().is_none());
    });
}

#[test]
fn closing_the_mounted_editor_releases_a_pending_citation_request_and_its_catalog() {
    let catalog: Arc<[CitationCatalogEntry]> = Arc::from([entry("analytic")]);
    let weak_catalog = Arc::downgrade(&catalog);
    let (app, mut visual, editor) = mounted("@ana");
    let weak_editor = editor.downgrade();
    prepare(&mut visual, &editor, "@ana".len(), catalog);
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.trigger_completion(window, cx);
            assert!(view.ide.task.is_some());
        });
        window.remove_window();
    });
    app.update(|_| drop(editor));
    visual.run_until_parked();
    assert!(weak_editor.upgrade().is_none());
    assert!(weak_catalog.upgrade().is_none());
}
