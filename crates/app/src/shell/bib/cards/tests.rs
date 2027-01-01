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
        let first = "@article{first,title={First}}";
        let second = "@book{second,title={Second}}";
        let source = format!("{first}\n% between slots\n{second}\n");
        std::fs::write(&path, &source).unwrap();
        let (editor, manager) = visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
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
        assert_eq!(search.size.height, px(CONTROL));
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
            assert_eq!(button.size, size(px(CONTROL), px(CONTROL)));
        }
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
        app.quit();
    }
}
