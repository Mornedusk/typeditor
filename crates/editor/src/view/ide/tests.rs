//! Editor language service regression tests.

mod citations;
mod live;
use super::*;
use crate::view::tests::{hints_at, mounted};
use gpui::VisualTestContext;
use lookup::Choices;
use typeditor_theme::{contracts::ThemeMode, tokens::Theme};

fn item(index: usize) -> LspCompletionItem {
    LspCompletionItem {
        kind: Some(3),
        label: format!("text{index}"),
        detail: Some("content".into()),
        documentation_markdown: Some(format!("**Details** for `text{index}`.")),
        filter_text: None,
        sort_text: None,
        insert_text: "text(${1:中文})$0".into(),
        is_snippet: true,
        text_edit: None,
        insert_range_utf8: None,
        additional_text_edits: Vec::new(),
        commit_characters: vec!["(".into(), ".".into()],
    }
}

fn signature() -> LspSignatureHelp {
    let s = LspSignatureInfo {
        label: "text(font: str, size: length)".into(),
        documentation_markdown: None,
        parameters: vec!["font: str".into(), "size: length".into()],
        active_parameter: None,
    };
    LspSignatureHelp {
        signatures: vec![s.clone(), s],
        active_signature: Some(1),
        active_parameter: Some(1),
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

#[test]
fn collision_example_and_fallbacks() {
    let safe = rect(8., 8., 1264., 784.);
    let caret = rect(944., 734., 1., 22.);
    let list = layout::place(safe, caret, size(px(320.), px(270.)), px(910.)).expect("lookup");
    assert_eq!(list, rect(910., 460., 320., 270.));
    let preview = layout::dock(safe, list).expect("left dock");
    assert_eq!(preview, rect(569., 460., 340., 270.));
    let strip = param_info::strip_bounds(
        safe,
        caret,
        Some(list.union(&preview)),
        px(944.),
        size(px(300.), px(26.)),
    )
    .expect("strip");
    assert_eq!(strip.bottom(), list.top() - px(4.));
    assert!(layout::dock(rect(8., 8., 400., 300.), rect(20., 40., 280., 230.)).is_none());
    assert!(
        param_info::strip_bounds(
            rect(8., 8., 270., 60.),
            rect(9., 10., 1., 24.),
            Some(rect(8., 38., 220., 28.)),
            px(9.),
            size(px(240.), px(26.))
        )
        .is_none()
    );
}

#[test]
fn tab_stops_edits_and_unicode_matching() {
    assert_eq!(
        edits::snippet("π($2,${1:文字},$0)"),
        ("π(,文字,)".into(), 4..10)
    );
    assert_eq!(edits::snippet("a$0b$1"), ("ab".into(), 2..2));
    assert_eq!(edits::snippet(r"\$1$0"), ("$1".into(), 2..2));
    assert_eq!(lookup::matches("Te文xt", "tw"), Vec::<Range<usize>>::new());
    assert_eq!(lookup::matches("Te文xt", "T文x"), [0..1, 2..5, 5..6]);
    assert_eq!(lookup::matches("e\u{301}日", "e\u{301}日"), [0..3, 3..6]);
    let help = signature();
    assert_eq!(param_info::active_range(&help.signatures[0], None), None);
    assert_eq!(
        param_info::active_range(&help.signatures[0], Some(1)),
        Some(16..28)
    );
    let mut candidate = item(0);
    let source = Rope::from("中#te");
    candidate.text_edit = Some(LspTextEdit {
        range_utf8: 4..6,
        new_text: "替换".into(),
    });
    candidate.is_snippet = false;
    candidate.additional_text_edits.push(LspTextEdit {
        range_utf8: 1..1,
        new_text: "invalid".into(),
    });
    assert!(edits::insertion(&source, &candidate, 0..0, edits::Acceptance::Insert).is_none());
    candidate.additional_text_edits[0].range_utf8 = 5..5;
    assert!(edits::insertion(&source, &candidate, 0..0, edits::Acceptance::Insert).is_none());
    candidate.additional_text_edits[0].range_utf8 = 0..0;
    assert_eq!(
        edits::insertion(&source, &candidate, 0..0, edits::Acceptance::Replace)
            .expect("valid")
            .text,
        "invalid中#替换"
    );
}

#[test]
fn completion_ranges_follow_acceptance_mode_only_for_paired_edits() {
    use edits::Acceptance::{Insert, Replace};
    let mut candidate = item(0);
    candidate.is_snippet = false;
    candidate.text_edit = Some(LspTextEdit {
        range_utf8: 0..4,
        new_text: "text".into(),
    });
    let apply = |candidate: &LspCompletionItem, mode| {
        let source = Rope::from("teXY");
        let edit = edits::insertion(&source, candidate, 0..2, mode).expect("edit");
        let mut text = source.to_string();
        text.replace_range(edit.range, &edit.text);
        text
    };
    assert_eq!(apply(&candidate, Insert), "text");
    assert_eq!(apply(&candidate, Replace), "text");
    candidate.insert_range_utf8 = Some(0..2);
    assert_eq!(apply(&candidate, Insert), "textXY");
    assert_eq!(apply(&candidate, Replace), "text");
}

#[test]
fn enter_inserts_tab_replaces_and_undo_restores_the_suffix_and_imports() {
    for (key, suffix) in [("enter", "XY"), ("tab", "")] {
        for snippet in [false, true] {
            let (app, mut visual, editor) = mounted("teXY");
            let mut candidate = item(0);
            candidate.is_snippet = snippet;
            candidate.insert_range_utf8 = Some(0..2);
            candidate.text_edit = Some(LspTextEdit {
                range_utf8: 0..4,
                new_text: if snippet {
                    candidate.insert_text.clone()
                } else {
                    "text".into()
                },
            });
            let import = "#import \"a.typ\": text\n";
            if snippet {
                candidate.additional_text_edits.push(LspTextEdit {
                    range_utf8: 0..0,
                    new_text: import.into(),
                });
            }
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    v.focus(w, cx);
                    v.select(2, 2, false, w, cx);
                    let menu =
                        Menu::new(Choices::Lookup(vec![candidate]), 0, "te".into(), w, v, cx);
                    v.ide.popup.show(Card::Completion(menu), cx);
                    cx.notify();
                })
            });
            visual.run_until_parked();
            visual.simulate_keystrokes(key);
            app.read(|cx| {
                let v = editor.read(cx);
                let expected = if snippet {
                    assert_eq!(v.snapshot().slice(v.selected_range()), "中文");
                    format!("{import}text(中文){suffix}")
                } else {
                    format!("text{suffix}")
                };
                assert_eq!(v.snapshot(), expected.as_str());
            });
            visual.update(|w, cx| editor.update(cx, |v, cx| v.history_step(true, w, cx)));
            app.read(|cx| assert_eq!(editor.read(cx).snapshot(), "teXY"));
        }
    }
}

#[test]
fn commit_character_respects_snippet_and_one_undo_including_import() {
    let (app, mut visual, editor) = mounted("#te");
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.focus(w, cx);
            v.select(3, 3, false, w, cx);
            let mut candidate = item(0);
            candidate.additional_text_edits.push(LspTextEdit {
                range_utf8: 0..0,
                new_text: "#import \"a.typ\": text\n".into(),
            });
            let menu = Menu::new(Choices::Lookup(vec![candidate]), 1, "te".into(), w, v, cx);
            v.ide.popup.show(Card::Completion(menu), cx);
            cx.notify();
        })
    });
    visual.run_until_parked();
    visual.simulate_input("(");
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(v.snapshot(), "#import \"a.typ\": text\n#text(中文)");
        assert_eq!(v.snapshot().slice(v.selected_range()), "中文");
    });
    visual.update(|w, cx| editor.update(cx, |v, cx| v.history_step(true, w, cx)));
    app.read(|cx| assert_eq!(editor.read(cx).snapshot(), "#te"));
}

#[test]
#[cfg(debug_assertions)]
fn long_parameter_and_multiline_signature_reserve_real_rows_and_counter() {
    let (_, mut visual, editor) = mounted("#text(");
    for active in [
        "variable_name".repeat(21),
        "width: length,\n  height: length".into(),
    ] {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.focus(w, cx);
                let s = LspSignatureInfo {
                    label: format!("text({active})"),
                    documentation_markdown: None,
                    parameters: vec![active.clone()],
                    active_parameter: Some(0),
                };
                v.ide.signature = Some(LspSignatureHelp {
                    signatures: vec![s.clone(), s],
                    active_signature: Some(0),
                    active_parameter: None,
                });
                cx.notify();
            })
        });
        visual.run_until_parked();
        let strip = visual.debug_bounds("lsp-signature").expect("strip");
        let text = visual.debug_bounds("lsp-signature-text").expect("label");
        let counter = visual
            .debug_bounds("lsp-signature-count")
            .expect("overload");
        assert!(text.size.height >= px(32.));
        assert_eq!(strip.size.height, text.size.height + px(10.));
        assert_eq!(counter.size.height, px(16.));
        assert_eq!(text.right() + px(8.), counter.left());
        assert!(strip.right() <= px(832.));
    }
}

#[test]
#[cfg(debug_assertions)]
fn quickdoc_allows_copying_wrapped_plain_identifiers() {
    let (app, mut visual, editor) = mounted("foo");
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.focus(w, cx);
            v.set_reduce_motion(true);
            v.ide.popup.show(
                Card::Documentation(0, Document::plain("identifier".repeat(36))),
                cx,
            );
            cx.notify();
        })
    });
    visual.run_until_parked();
    let body = visual.debug_bounds("lsp-doc-plain").expect("plain text");
    assert!(body.size.height > px(54.));
    let start = body.origin + point(px(11.), px(16.));
    let end = start + point(px(110.), px(18.));
    visual.simulate_mouse_down(start, MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(end, MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_up(end, MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.update(|w, cx| {
        let v = editor.read(cx);
        assert!(v.focus.is_focused(w));
        assert!(v.selected_range().is_empty());
        assert!(v.ide.popup.open);
    });
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = app
        .read_from_clipboard()
        .and_then(|v| v.text())
        .expect("selection");
    assert!(copied.contains("identifier") && copied.len() < 360);
}

#[test]
fn dark_light_popup_geometry_navigation_hover_rename_and_quick_fixes() {
    use typeditor_theme::contracts::{I18nBundle, Locale};
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let title = "Wrap content block in figure with a caption";
        let (locale, expected) = match mode {
            ThemeMode::Dark => (Locale::ZhCn, "将内容块放入带题注的图表中"),
            ThemeMode::Light => (Locale::EnUs, title),
        };
        let src = "\n\n\n#te";
        let (mut app, mut visual, editor) = mounted(src);
        let mut events = app.events::<LspEditorEvent, _>(&editor);
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_theme(&Theme::new(mode), cx);
                v.set_translator(Arc::new(I18nBundle::from_json(locale, "{}").unwrap()), cx);
                v.set_reduce_motion(true);
                v.focus(w, cx);
                v.select(src.len(), src.len(), false, w, cx);
                hints_at(v, &[3], &[4], cx);
            })
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                let menu = Menu::new(
                    Choices::Lookup((0..12).map(item).collect()),
                    4,
                    "te".into(),
                    w,
                    v,
                    cx,
                );
                v.ide.popup.show(Card::Completion(menu), cx);
                v.ide.signature = Some(signature());
                cx.notify();
            })
        });
        visual.run_until_parked();
        visual.simulate_keystrokes("ctrl-q pagedown down");
        app.read(|cx| {
            let v = editor.read(cx);
            let Some(Card::Completion(m)) = v.ide.current() else {
                panic!("no lookup")
            };
            assert_eq!(m.selected, 11);
            assert!(m.documentation == lookup::Documentation::Docked);
            assert_eq!(m.rows, 10);
            assert_eq!(v.analysis.hints.len(), 2);
        });
        #[cfg(debug_assertions)]
        {
            let lookup = visual.debug_bounds("editor-ide-popup").expect("lookup");
            let preview = visual.debug_bounds("lsp-quickdoc").expect("preview");
            let list = visual.debug_bounds("lsp-list").expect("list");
            let strip = visual
                .debug_bounds("lsp-signature")
                .expect("parameter info");
            assert_eq!(lookup.size.height, px(270.));
            assert!(preview.left() >= list.right());
            assert!(!strip.intersects(&lookup));
            assert_eq!(strip.size.height, px(26.));
        }
        visual.simulate_keystrokes("escape up pageup enter");
        app.read(|cx| assert_eq!(editor.read(cx).snapshot(), "\n\n\n#text(中文)"));
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.history_step(true, w, cx);
                v.ide.popup.show(
                    Card::Documentation(
                        4,
                        Document::markdown(
                            Some("let text(size: 12pt)".into()),
                            "**Hello**\n\n".repeat(40),
                        ),
                    ),
                    cx,
                );
                v.ide.hover = Some(4);
                v.leave_hover(cx);
                cx.notify();
            })
        });
        visual.run_until_parked();
        #[cfg(debug_assertions)]
        {
            let hover = visual.debug_bounds("editor-ide-popup").expect("hover");
            assert!(hover.size.width <= px(480.) && hover.size.height <= px(340.));
            visual.simulate_mouse_move(hover.center(), None, Default::default());
            visual.executor().advance_clock(Duration::from_millis(170));
            visual.run_until_parked();
            app.read(|cx| assert!(editor.read(cx).ide.popup.open));
        }
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.ide.dismiss(cx);
                v.open_rename(4..6, w, cx);
            })
        });
        visual.run_until_parked();
        #[cfg(debug_assertions)]
        assert_eq!(
            visual
                .debug_bounds("lsp-rename")
                .expect("rename")
                .size
                .height,
            px(28.)
        );
        visual.simulate_input("renamed");
        visual.simulate_keystrokes("escape");
        app.read(|cx| {
            let v = editor.read(cx);
            assert!(!v.ide.renaming());
            assert_eq!(v.snapshot(), src);
        });
        let edit = LspWorkspaceEdit {
            changes: vec![LspFileTextEdit {
                path: "test.typ".into(),
                version: Some(1),
                base_digest: None,
                edits: vec![LspTextEdit {
                    range_utf8: 4..6,
                    new_text: "text".into(),
                }],
            }],
        };
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                let action = LspCodeAction {
                    title: title.into(),
                    kind: Some("quickfix".into()),
                    is_preferred: true,
                    edit: Some(edit.clone()),
                };
                let make = |title: &str, kind: &str, is_preferred| LspCodeAction {
                    title: title.into(),
                    kind: Some(kind.into()),
                    is_preferred,
                    edit: Some(edit.clone()),
                };
                v.show_actions(
                    vec![
                        make("Extract", "refactor.extract", false),
                        make("Convert to future format", "quickfix", false),
                        make("Inline", "refactor.inline", true),
                        action,
                    ],
                    w,
                    cx,
                );
                let Some(Card::Completion(menu)) = v.ide.current() else {
                    panic!("actions")
                };
                let Choices::Actions(items) = &*menu.choices else {
                    panic!("actions")
                };
                assert_eq!(
                    (0..items.len())
                        .map(|i| menu.choices.row(i, v.strings.as_ref()).0)
                        .collect::<Vec<_>>(),
                    [expected, "Convert to future format", "Inline", "Extract"]
                );
                assert_eq!(items[0].title, title);
                assert_ne!(
                    refactor::action_group(&items[0]).icon(),
                    refactor::action_group(&items[2]).icon()
                );
            })
        });
        visual.run_until_parked();
        #[cfg(debug_assertions)]
        {
            assert_eq!(
                visual
                    .debug_bounds("editor-ide-popup")
                    .expect("actions")
                    .size
                    .height,
                px(112.)
            );
            assert!(visual.debug_bounds("lsp-lightbulb").is_some());
        }
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                let Some(Card::Completion(menu)) = v.ide.current() else {
                    panic!("actions")
                };
                let choices = menu.choices.clone();
                let original = v.strings.clone();
                let override_strings = I18nBundle::from_json(
                    Locale::EnUs,
                    r#"{"CodeActionWrapInFigureWithACaption":"Add a caption to {kind}"}"#,
                )
                .unwrap();
                v.set_translator(Arc::new(override_strings), cx);
                let Some(Card::Completion(menu)) = v.ide.current() else {
                    panic!("actions after translator swap")
                };
                assert!(std::rc::Rc::ptr_eq(&choices, &menu.choices));
                assert_eq!(
                    menu.choices.row(0, v.strings.as_ref()).0,
                    "Add a caption to content block"
                );
                let Choices::Actions(items) = &*menu.choices else {
                    panic!("actions after translator swap")
                };
                assert_eq!(items[0].title, title);
                v.set_translator(original, cx);
            })
        });
        visual.simulate_keystrokes("enter");
        assert_eq!(
            events.try_recv().expect("ApplyWorkspaceEdit"),
            LspEditorEvent::ApplyWorkspaceEdit {
                title: expected.into(),
                edit
            }
        );
        app.read(|cx| assert_eq!(editor.read(cx).snapshot(), src));
    }
}

#[test]
fn motion_dismissal_drops_input_immediately_and_stops_scheduling() {
    let (mut app, mut visual, editor) = mounted("example");
    let frame = |visual: &mut VisualTestContext, ms| {
        visual.executor().advance_clock(Duration::from_millis(ms));
        let n = visual.update(|w, cx| w.simulate_next_frame(cx));
        visual.run_until_parked();
        n
    };
    for open in [true, false] {
        editor.update(&mut app, |v, cx| {
            if open {
                v.ide
                    .popup
                    .show(Card::Documentation(0, Document::plain("text".into())), cx);
            } else {
                v.ide.dismiss(cx);
            }
            assert_eq!(v.ide.current().is_some(), open);
            cx.notify();
        });
        visual.run_until_parked();
        assert!(frame(&mut visual, 16) > 0);
        app.read(|cx| {
            let p = &editor.read(cx).ide.popup;
            assert!(p.card.is_some() && p.anchor.is_some());
            assert!(p.track.value() > 0. && p.track.value() < 1.);
        });
        for _ in 0..if open { 4 } else { 3 } {
            assert!(frame(&mut visual, 25) > 0);
        }
        app.read(|cx| assert_eq!(editor.read(cx).ide.popup.card.is_some(), open));
        assert_eq!(frame(&mut visual, 0), 0);
    }
}

#[test]
fn closing_a_thumbnail_retires_the_atlas_entry_without_an_exit_animation() {
    let (_app, mut visual, editor) = mounted("example");
    let image = vector::render_image(image::RgbaImage::new(32, 32));
    visual.update(|_, cx| {
        editor.update(cx, |view, cx| {
            view.reduced = true;
            view.ide.popup.show(Card::Thumbnail(0, image.clone()), cx);
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert!(window.has_image_atlas_entry(&image));
        editor.update(cx, |view, cx| {
            view.reduced = false;
            view.ide.dismiss(cx);
            assert!(view.ide.popup.card.is_none());
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.update(|window, _| assert!(!window.has_image_atlas_entry(&image)));
}
