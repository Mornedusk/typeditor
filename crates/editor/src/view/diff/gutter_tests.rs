use super::*;
use crate::view::{projection::RowKind, tests::mounted};
use gpui::{Entity, VisualTestContext, point, px, rgb, solid_background};
use typeditor_theme::{contracts::ThemeMode, tokens::Theme};

fn assert_gutter(
    visual: &mut VisualTestContext,
    editor: &Entity<EditorView>,
    applied: bool,
    interior_slots: Option<[bool; 2]>,
) {
    visual.run_until_parked();
    visual.update(|window, cx| {
        let v = editor.read(cx);
        let quads = window.painted_quads();
        let review_bg = solid_background(rgb(v.palette.surfaces.diff_inserted));
        let scale = window.scale_factor();
        let mut rows = v
            .projection
            .rows()
            .filter(|(row, _)| row.kind == RowKind::Source && row.lines.start > 0);
        for line in 1..=6 {
            let (row, top) = rows.next().expect("visible source row");
            assert_eq!(row.lines, line..line + 1);
            let reviewed = applied && line < 6;
            let number = row.labels[usize::from(reviewed)]
                .get()
                .expect("painted line number");
            assert_eq!(number.text.as_str(), (line + 1).to_string());
            if (2..5).contains(&line)
                && let Some(slots) = interior_slots
            {
                assert_eq!(
                    [row.labels[0].get().is_some(), row.labels[1].get().is_some()],
                    slots
                );
            }
            if line == 6 {
                assert!(row.labels[1].get().is_none());
                assert!(row.sign.get().is_none());
            }
            if reviewed {
                assert_eq!(
                    row.sign.get().expect("painted plus sign").text.as_str(),
                    "+"
                );
            }
            // Check the most recent frame at the sign position. A cached sign
            // can survive clear, but its paint branch is no longer drawn.
            let at = point(
                v.projection.viewport.left() - px(10.),
                top + px(row.height * 0.5),
            )
            .scale(scale);
            assert_eq!(
                quads.iter().any(|quad| quad.background == review_bg
                    && quad.bounds.contains(&at)
                    && quad.content_mask.bounds.contains(&at)),
                reviewed,
                "painted review gutter on source line {}",
                line + 1,
            );
        }
        for (id, visible) in [(1, applied), (2, true)] {
            let action = v
                .projection
                .rows()
                .find(|(row, _)| row.kind == RowKind::Actions(id));
            assert_eq!(action.is_some(), visible);
            if let Some((row, _)) = action {
                for (label, key) in
                    row.labels
                        .iter()
                        .zip([TextKey::AiKeep, TextKey::AiRevert, TextKey::AiComment])
                {
                    assert_eq!(
                        label.get().expect("painted action label").text.as_str(),
                        v.strings.text(key),
                    );
                }
            }
        }
    });
}

#[test]
fn applied_gutter_reuses_the_right_number_style_in_both_themes() {
    let source = "caret\none\ntwo\nthree\nfour\nfive\nfollowing\nsentinel\n";
    let lease = AppliedInlineHunk {
        id: 1,
        current_utf8: "caret\n".len()..source.find("following").expect("following line"),
        baseline_removed: "old\nolder\nthird\nfourth\nfifth\n".into(),
    };
    let sentinel = AppliedInlineHunk {
        id: 2,
        current_utf8: source.find("sentinel").expect("sentinel line")..source.len(),
        baseline_removed: String::new(),
    };
    enum Transition {
        Apply,
        Clear,
        Keep,
        Conflict,
        Revert,
    }
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        for transition in [
            Transition::Apply,
            Transition::Clear,
            Transition::Keep,
            Transition::Conflict,
            Transition::Revert,
        ] {
            let entering = matches!(transition, Transition::Apply);
            let (_, mut visual, editor) = mounted(source);
            // The sentinel keeps the review gutter width stable. Start each
            // transition with just the currently painted style cached, so the
            // appearance of the other style proves it was selected to paint.
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    v.set_theme(&Theme::new(mode), cx);
                    let hunks = if entering {
                        vec![sentinel.clone()]
                    } else {
                        vec![lease.clone(), sentinel.clone()]
                    };
                    v.set_applied_diff(hunks, w, cx);
                });
            });
            assert_gutter(&mut visual, &editor, !entering, Some([entering, !entering]));

            visual.update(|w, cx| {
                editor.update(cx, |v, cx| match transition {
                    Transition::Apply => {
                        v.set_applied_diff(vec![lease.clone(), sentinel.clone()], w, cx);
                    }
                    Transition::Clear => v.set_applied_diff(vec![sentinel.clone()], w, cx),
                    Transition::Keep => {
                        assert!(v.review_hunk_action(ReviewHunkAction::Keep(lease.id), w, cx));
                    }
                    Transition::Conflict => {
                        let start = lease.current_utf8.start;
                        assert!(v.replace(start..start + 1, "O", Some((0, 0)), w, cx));
                    }
                    Transition::Revert => {
                        assert!(v.review_hunk_action(ReviewHunkAction::Revert(lease.id), w, cx));
                        v.select(0, 0, false, w, cx);
                    }
                });
            });
            let retains_interior = matches!(
                transition,
                Transition::Apply | Transition::Clear | Transition::Keep
            );
            assert_gutter(
                &mut visual,
                &editor,
                entering,
                retains_interior.then_some([true, true]),
            );
        }
    }
}
