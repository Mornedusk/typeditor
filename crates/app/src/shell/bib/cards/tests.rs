use super::{Theme, ThemeMode};
use crate::shell::tests::contrast;
use std::prelude::v1::test;
use typeditor_theme::{contracts::ThemeProvider, ui::BadgeTone};

#[test]
fn card_badges_and_doi_meet_wcag_aa_in_both_card_states() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let check = |label: &str, ink: u32, fill: u32| {
            let ratio = contrast(ink, fill);
            println!("{mode:?} | {label} | #{ink:06X} / #{fill:06X} | {ratio:.2}:1");
            assert!(ratio >= 4.5, "{mode:?} {label} contrast: {ratio:.2}:1");
        };
        for (label, badge) in [
            ("Key", BadgeTone::Accent),
            ("Article", BadgeTone::Teal),
            ("Conference", BadgeTone::Violet),
            ("Book", BadgeTone::Warning),
            ("Misc / online", BadgeTone::Slate),
            ("Cited", BadgeTone::Success),
            ("Uncited / tag", BadgeTone::Neutral),
            ("Duplicate key", BadgeTone::Amber),
        ] {
            // The badge fill is opaque and stays the same on the lifted card.
            let (ink, fill) = badge.colors(mode, theme.ui().bg_sidebar);
            check(label, ink, fill);
        }
        check("DOI", theme.link(), theme.ui().bg_sidebar);
        check("DOI (lifted)", theme.link(), theme.selected_bg());
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
mod desktop {
    use super::super::*;
    use crate::shell::tests::{WORKFLOW, project_window};
    use std::prelude::v1::test;

    #[test]
    fn bibliography_card_grip_reorders_source_and_editor_undo_restores_it() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut visual, shell) = project_window("Hello");
        let path = temp.0.join("refs.bib");
        let first = "@article{first,title={First},author={Ada},journal={Journal},year={2026},keywords={draft},doi={10.1234/first},url={https://example.test},abstract={Last metadata line}}";
        let second = "@book{second,title={Second}}";
        let source = format!("{first}\n% between slots\n{second}\n");
        std::fs::write(&path, &source).unwrap();
        let (editor, manager) = visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.bib_fields.show_abstract = true;
                let project = s.session.project.as_ref().unwrap();
                let project::TabContent::Document(doc) =
                    Opened::inspect(&project.vfs, &path).unwrap()
                else {
                    panic!("bibliography must open in an editor tab");
                };
                let id = doc.id;
                s.add_tab(*doc, w, cx);
                s.activate(id, w, cx);
                let tab = s.active().unwrap();
                (tab.view.clone(), tab.bib_entries().unwrap().clone())
            })
        });
        visual.run_until_parked();
        let viewport = visual.debug_bounds("bib-card-viewport").unwrap();
        let search = visual.debug_bounds("bib-search").unwrap();
        assert_eq!(search.size.height, px(TOOLBAR_CONTROL));
        assert!(search.size.width > px(0.));
        assert!(viewport.top() >= search.bottom());
        for selector in [
            "bib-filter",
            "bib-sort",
            "bib-display",
            "bib-add",
            "bib-export",
        ] {
            let button = visual.debug_bounds(selector).expect(selector);
            assert_eq!(button.size, size(px(TOOLBAR_CONTROL), px(TOOLBAR_CONTROL)));
        }
        for selector in [
            "bib-reorder-0",
            "bib-pin",
            "bib-copy",
            "bib-edit",
            "bib-delete",
        ] {
            let button = visual.debug_bounds(selector).expect(selector);
            assert_eq!(button.size, size(px(CARD_CONTROL), px(CARD_CONTROL)));
        }
        let card = visual.debug_bounds("bib-card-0").unwrap();
        let next = visual.debug_bounds("bib-card-1").unwrap();
        let title = visual.debug_bounds("bib-card-title-0").unwrap();
        let grip = visual.debug_bounds("bib-reorder-0").unwrap();
        let abstract_line = visual.debug_bounds("bib-card-abstract-0").unwrap();
        assert_eq!(title.size.height, px(TITLE_LINE));
        assert_eq!(grip.left() - card.left(), px(CARD_PAD_X + CARD_BORDER));
        assert_eq!(grip.top() - card.top(), px(CARD_PAD_Y + CARD_BORDER));
        assert_eq!(abstract_line.size.height, px(METADATA_LINE));
        assert_eq!(
            card.bottom() - abstract_line.bottom(),
            px(CARD_PAD_Y + CARD_BORDER)
        );
        assert_eq!(card.size.height, next.size.height);
        assert_eq!(next.top() - card.bottom(), px(CARD_GAP));
        let from = visual.debug_bounds("bib-reorder-0").unwrap().center();
        let to = visual.debug_bounds("bib-reorder-1").unwrap().center();
        assert!(viewport.contains(&from) && viewport.contains(&to));
        let move_drag = |v: &mut VisualTestContext, target, refresh_citations| {
            v.simulate_mouse_down(from, MouseButton::Left, Default::default());
            v.simulate_mouse_move(
                from + point(px(0.), px(8.)),
                MouseButton::Left,
                Default::default(),
            );
            v.update(|_, cx| {
                assert!(cx.has_active_drag());
                if refresh_citations {
                    manager.update(cx, |s, cx| {
                        s.set_counts(Arc::new(HashMap::from([("first".to_owned(), 1)])), cx);
                    });
                }
            });
            v.simulate_mouse_move(target, MouseButton::Left, Default::default());
            v.simulate_mouse_up(target, MouseButton::Left, Default::default());
            v.run_until_parked();
        };
        let start = visual.update(|_, cx| editor.read(cx).revision());
        move_drag(&mut visual, point(to.x, search.center().y), false);
        visual.update(|_, cx| assert_eq!(editor.read(cx).revision(), start));
        move_drag(&mut visual, to, true);
        visual.update(|w, cx| {
            let state = editor.read(cx);
            assert_eq!(state.revision(), FileRev(start.0 + 1));
            assert_eq!(
                state.snapshot().to_string(),
                format!("{second}\n% between slots\n{first}\n")
            );
            editor
                .focus_handle(cx)
                .dispatch_action(&gpui_component::input::Undo, w, cx);
        });
        visual.run_until_parked();
        visual.update(|_, cx| assert_eq!(editor.read(cx).snapshot().to_string(), source));

        let key = "long-key-".repeat(20);
        let duplicates = format!(
            "@inproceedings{{{key},title={{One}}}}\n@inproceedings{{{key},title={{Two}}}}\n@misc{{unique,title={{Independent}}}}\n"
        );
        visual.update(|w, cx| {
            editor.update(cx, |editor, cx| {
                assert!(editor.insert_text(Some(0..source.len()), &duplicates, w, cx));
            });
        });
        visual.run_until_parked();
        for (card, warning) in [
            ("bib-card-0", "bib-duplicate-0"),
            ("bib-card-1", "bib-duplicate-1"),
        ] {
            let card = visual.debug_bounds(card).unwrap();
            let warning = visual.debug_bounds(warning).unwrap();
            assert!(warning.size.width > px(0.));
            assert!(card.contains(&warning.origin));
            assert!(warning.right() <= card.right() - px(CARD_PAD_X + CARD_BORDER));
        }
        assert!(visual.debug_bounds("bib-duplicate-2").is_none());
        let search = visual.debug_bounds("bib-search").unwrap();
        visual.simulate_click(search.center(), Default::default());
        visual.simulate_input("Independent");
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-card-0").is_none());
        assert!(visual.debug_bounds("bib-card-1").is_none());
        assert!(visual.debug_bounds("bib-reorder-2").is_none());
        assert!(visual.debug_bounds("bib-card-2").is_some());
        visual.simulate_input(" missing");
        visual.run_until_parked();
        assert!(visual.debug_bounds("bib-no-entries").is_some());
        assert!(visual.debug_bounds("bib-open-source").is_none());
        app.quit();
    }
}
