use super::*;
use crate::view::{
    projection::RowKind,
    tests::{applied_hunk, mounted},
};
use gpui::{Entity, VisualTestContext, rgb, solid_background};

fn painted_emphasis(visual: &mut VisualTestContext, editor: &Entity<EditorView>) -> [usize; 2] {
    let mut counts = [0; 2];
    visual.update(|window, cx| {
        let view = editor.read(cx);
        let colors = [
            view.palette.surfaces.diff_deleted_emphasis,
            view.palette.surfaces.diff_inserted_emphasis,
        ]
        .map(|color| solid_background(rgb(color)));
        for quad in window.painted_quads() {
            for (count, color) in counts.iter_mut().zip(colors) {
                *count += usize::from(quad.background == color);
            }
        }
    });
    counts
}

#[test]
fn edit_updates_both_emphasis_layers_in_the_next_frame_and_edit_back_clears_review() {
    let source = "a + / z\nnext\n";
    let baseline = "a - * z";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(vec![applied_hunk(source, 1, 0..7, baseline)], w, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(painted_emphasis(&mut visual, &editor), [2, 2]);

    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.replace(2..5, "- %", None, w, cx));
            let h = v.review.applied_by_id(1).expect("live review");
            assert_eq!(h.baseline_removed, baseline);
            assert_eq!(h.current_utf8, 0..7);
            let expected = 4..5;
            assert_eq!(
                h.removed_emphasis.as_slice(),
                std::slice::from_ref(&expected)
            );
            assert_eq!(h.added_emphasis.as_slice(), std::slice::from_ref(&expected));
        });
    });
    visual.run_until_parked();
    assert_eq!(painted_emphasis(&mut visual, &editor), [1, 1]);

    visual.update(|w, cx| {
        editor.update(cx, |v, cx| assert!(v.replace(4..5, "*", None, w, cx)));
    });
    visual.run_until_parked();
    assert_eq!(painted_emphasis(&mut visual, &editor), [0, 0]);
    visual.update(|_, cx| {
        assert!(
            editor
                .read(cx)
                .projection
                .rows()
                .all(|(row, _)| row.kind == RowKind::Source)
        );
    });
}

#[test]
fn deleting_all_current_text_keeps_pure_deletion_actions_and_survives_history() {
    let source = "green\nfollow\n";
    for (resolve, expected) in [
        (ReviewHunkAction::Keep(1), "follow\n"),
        (ReviewHunkAction::Revert(1), "old\nfollow\n"),
    ] {
        let (mut app, mut visual, editor) = mounted(source);
        let mut events = app.events::<ReviewHunkAction, _>(&editor);
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_applied_diff(vec![applied_hunk(source, 1, 0..6, "old\n")], w, cx);
                assert!(v.replace(0..6, "", None, w, cx));
                v.history_step(true, w, cx);
                assert_eq!(v.review.applied_by_id(1).unwrap().current_utf8, 0..6);
                v.history_step(false, w, cx);
                let h = v.review.applied_by_id(1).expect("pure deletion anchor");
                assert_eq!(h.current_utf8, 0..0);
                assert_eq!(h.baseline_removed, "old\n");
                assert!(h.added_emphasis.is_empty());
            });
        });
        visual.run_until_parked();

        app.read(|cx| {
            let v = editor.read(cx);
            assert!(
                v.projection
                    .rows()
                    .any(|(r, _)| r.kind == RowKind::Deleted(1))
            );
            assert!(
                v.projection
                    .rows()
                    .any(|(r, _)| r.kind == RowKind::Actions(1))
            );
        });
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.review_hunk_action(ReviewHunkAction::Comment(1), w, cx));
                assert_eq!(v.snapshot(), "follow\n");
                assert!(v.review.applied_by_id(1).is_some());
                assert!(v.review_hunk_action(resolve, w, cx));
            });
        });
        visual.run_until_parked();
        assert_eq!(
            events.try_recv().expect("comment"),
            ReviewHunkAction::Comment(1)
        );
        assert_eq!(events.try_recv().expect("resolution"), resolve);
        assert!(events.try_recv().is_err());
        app.read(|cx| {
            let v = editor.read(cx);
            assert!(v.review.is_empty());
            assert_eq!(v.snapshot(), expected);
        });
    }
}

#[test]
fn bridge_preserves_both_baselines_the_gap_and_partial_edges() {
    let source = "pABC gap DEFq tail";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 1, 1..4, "old"),
                    applied_hunk(source, 2, 9..12, "older"),
                    applied_hunk(source, 3, 14..18, "?"),
                ],
                w,
                cx,
            );
            assert!(v.replace(2..11, "!", None, w, cx));
            let merged = v.review.applied_by_id(1).expect("bridged review");
            assert_eq!(merged.baseline_removed, "old gap older");
            assert_eq!(merged.current_utf8, 1..4);
            assert!(v.review.applied_by_id(2).is_none());
            assert_eq!(v.review.applied_by_id(3).unwrap().current_utf8, 6..10);
            assert!(v.review_hunk_action(ReviewHunkAction::Revert(1), w, cx));
            assert_eq!(v.snapshot(), "pold gap olderq tail");
        });
    });
}

#[test]
fn prefix_replacement_and_insertions_respect_adjacent_reviews() {
    let source = "preABCDEF suffix";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 1, 3..6, "old"),
                    applied_hunk(source, 2, 6..9, "older"),
                    applied_hunk(source, 3, 10..16, "?"),
                ],
                w,
                cx,
            );
            assert!(v.replace(2..4, "!", None, w, cx));
            assert_eq!(v.review.applied_by_id(1).unwrap().baseline_removed, "eold");
            assert!(v.review.contains_interior(3));
            assert!(!v.review.contains_interior(2));
            assert!(!v.review.contains_interior(5));
            assert!(v.replace(5..5, "*", None, w, cx));
            assert_eq!(v.review.applied_by_id(1).unwrap().current_utf8, 2..5);
            assert_eq!(v.review.applied_by_id(2).unwrap().current_utf8, 6..9);
            assert_eq!(v.review.applied_by_id(3).unwrap().current_utf8, 10..16);
            assert!(v.replace(7..7, "+", None, w, cx));
            assert_eq!(v.review.applied_by_id(2).unwrap().current_utf8, 6..10);
            assert_eq!(v.review.applied_by_id(3).unwrap().current_utf8, 11..17);
            assert!(v.review_hunk_action(ReviewHunkAction::Revert(1), w, cx));
            assert_eq!(v.snapshot(), "preold*D+EF suffix");
        });
    });
}

#[test]
fn deleting_a_gap_coalesces_deletion_anchors_in_source_order() {
    let source = "a---b";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 1, 1..1, "left"),
                    applied_hunk(source, 2, 4..4, "right"),
                ],
                w,
                cx,
            );
            assert!(v.replace(1..4, "", None, w, cx));
            assert_eq!(v.applied_diff_hunks().len(), 1);
            let h = v.review.applied_by_id(1).expect("first anchor");
            assert_eq!(h.current_utf8, 1..1);
            assert_eq!(h.baseline_removed, "leftright");
            assert!(v.review_hunk_action(ReviewHunkAction::Revert(1), w, cx));
            assert_eq!(v.snapshot(), "aleftrightb");
        });
    });
}

#[test]
fn malformed_emphasis_is_filtered_before_projection() {
    let source = "\u{7532}++";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let mut h = applied_hunk(source, 1, 0..5, "\u{4e59}--");
            h.added_emphasis = vec![1..3, 3..4, 0..3, 4..usize::MAX, 4..5];
            h.removed_emphasis = h.added_emphasis.clone();
            v.set_applied_diff(vec![h], w, cx);
            let h = v.review.applied_by_id(1).expect("valid review geometry");
            assert_eq!(h.removed_emphasis, [3..4, 4..5]);
            assert_eq!(h.added_emphasis, [3..4, 4..5]);
        });
    });
    visual.run_until_parked();
}

#[test]
fn deleting_adjacent_green_ranges_keeps_one_ordered_baseline() {
    let source = "ABs";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 1, 0..1, "first"),
                    applied_hunk(source, 2, 1..2, "second"),
                ],
                w,
                cx,
            );
            assert!(v.replace(0..1, "", None, w, cx));
            assert_eq!(v.review.applied_by_id(1).unwrap().current_utf8, 0..0);
            assert_eq!(v.review.applied_by_id(2).unwrap().current_utf8, 0..1);
            assert!(v.replace(0..1, "", None, w, cx));
            assert!(v.review.applied_by_id(2).is_none());
            let h = v.review.applied_by_id(1).expect("merged baseline");
            assert_eq!(h.current_utf8, 0..0);
            assert_eq!(h.baseline_removed, "firstsecond");
            assert_eq!(v.revert_all_applied_diff(w, cx), 1);
            assert_eq!(v.snapshot(), "firstseconds");
        });
    });
}

#[test]
fn ime_commit_updates_the_live_review_and_undo_restores_its_range() {
    let source = "a+x\n";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(vec![applied_hunk(source, 1, 0..3, "a-x")], w, cx);
            let initial = v.review.applied_by_id(1).unwrap().clone();
            v.ime_update(1..2, "\u{7532}", None, w, cx);
            assert_eq!(v.review.applied_by_id(1), Some(&initial));
            assert!(!v.review_hunk_action(ReviewHunkAction::Revert(1), w, cx));
            v.ime_commit(1..4, "\u{4e59}", w, cx);
            let h = v.review.applied_by_id(1).expect("IME-updated review");
            assert_eq!(h.current_utf8, 0..5);
            assert_eq!(h.baseline_removed, "a-x");
            assert_eq!(v.snapshot(), "a\u{4e59}x\n");
            v.history_step(true, w, cx);
            assert_eq!(v.review.applied_by_id(1), Some(&initial));
            assert_eq!(v.snapshot(), source);
        });
    });
}

#[test]
fn incoming_review_admits_one_deletion_anchor_beside_green_text() {
    let source = "fresh";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 1, 0..0, "deleted"),
                    applied_hunk(source, 2, 0..0, "duplicate anchor"),
                    applied_hunk(source, 3, 0..5, "previous"),
                    applied_hunk(source, 4, 1..4, "overlapping"),
                ],
                w,
                cx,
            );
            assert_eq!(
                v.applied_diff_hunks()
                    .iter()
                    .map(|h| h.id)
                    .collect::<Vec<_>>(),
                [1, 3]
            );
            assert!(!v.review.contains_interior(0));
            assert!(v.review.contains_interior(1));
            assert!(v.review_hunk_action(ReviewHunkAction::Revert(1), w, cx));
            assert_eq!(v.snapshot(), "deletedfresh");
            assert_eq!(v.review.applied_by_id(3).unwrap().current_utf8, 7..12);
        });
    });
}

#[test]
fn scrolled_interior_typing_retains_review_rows_until_the_baseline_is_restored() {
    let prefix = "outside the review\n".repeat(40);
    let baseline = "review start\nfirst line\nmiddle - value\nlast line\nreview end\n";
    let reviewed = baseline.replace('-', "+");
    let source = format!("{prefix}{reviewed}{prefix}");
    let start = prefix.len();
    let at = start + reviewed.find('+').unwrap();
    let (_, mut visual, editor) = mounted(&source);
    let check_rows = |v: &EditorView, present| {
        for kind in [RowKind::Deleted(1), RowKind::Actions(1)] {
            assert_eq!(
                v.projection.rows().any(|(row, _)| row.kind == kind),
                present,
                "{kind:?}"
            );
        }
    };
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![applied_hunk(
                    &source,
                    1,
                    start..start + reviewed.len(),
                    baseline,
                )],
                w,
                cx,
            );
            v.select(at, at, false, w, cx);
            v.projection.reveal(at, true);
        });
    });
    visual.run_until_parked();
    let (scroll, caret_y) = visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            check_rows(v, true);
            let scroll = v.projection.scroll_metrics().0;
            assert!(scroll > 0.);
            let caret = v.projection.bounds(at).expect("visible caret");
            let viewport = v.projection.viewport;
            assert!(caret.top() > viewport.top() + caret.size.height);
            assert!(caret.bottom() < viewport.bottom() - caret.size.height);
            assert!(v.replace(at..at + 1, "*", None, w, cx));
            // The committed splice invalidates the caret row before the
            // next frame. The two review endpoints must stay cached.
            check_rows(v, true);
            (scroll, caret.top())
        })
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            check_rows(v, true);
            let delta = v.projection.scroll_metrics().0 - scroll;
            assert!(delta.abs() < 0.5, "scroll moved {delta}px");
            let caret = v
                .projection
                .bounds(at + 1)
                .expect("visible caret after typing");
            let delta = f32::from(caret.top() - caret_y);
            assert!(delta.abs() < 0.5, "caret row moved {delta}px");
            assert!(v.replace(at..at + 1, "-", None, w, cx));
            assert!(v.review.is_empty());
            check_rows(v, false);
        });
    });
    visual.run_until_parked();
    visual.update(|_, cx| check_rows(editor.read(cx), false));
}
