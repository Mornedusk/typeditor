use super::*;
use crate::view::{
    paint::action_box,
    projection::{Ink, RowKind},
    tests::mounted,
};

const SOURCE: &str =
    "123456789\n$\n integral_0^1 frac(z, x) dif x + sum_(i=1)^n i\n$!\n$E -> H$ 中文后文\nend\n";

#[derive(Clone, Copy, Debug)]
enum Leases {
    Proposed,
    Applied,
}

#[test]
fn overlap_excludes_endpoints_and_keeps_interior_anchors() {
    let ranges = [2..5, 8..8, 12..16];
    for leases in [Leases::Proposed, Leases::Applied] {
        let mut review = Review::default();
        for (id, range) in (1..).zip(ranges.clone()) {
            match leases {
                Leases::Proposed => review.proposed.push(InlineDiffHunk {
                    id,
                    replace_utf8: range,
                    inserted: "new".into(),
                }),
                Leases::Applied => review.applied.push(AppliedInlineHunk {
                    id,
                    current_utf8: range,
                    baseline_removed: "old".into(),
                }),
            }
        }
        for (source, expected) in [
            (0..2, false),
            (5..7, false),
            (5..8, false),
            (8..12, false),
            (9..11, false),
            (16..17, false),
            (7..9, true),
            (2..5, true),
            (3..4, true),
            (1..3, true),
            (4..6, true),
            (0..17, true),
        ] {
            assert_eq!(review.overlaps(&source), expected, "{leases:?} {source:?}");
        }
        for (at, id) in [(2, 1), (5, 1), (8, 2), (12, 3), (16, 3)] {
            assert!(!review.overlaps(&(at..at)));
            let action = match leases {
                Leases::Proposed => review.touching(at..at)[0].id,
                Leases::Applied => review.applied_touching(at..at)[0].id,
            };
            assert_eq!(action, id);
        }
    }
}

fn set_review(
    view: &mut EditorView,
    leases: Leases,
    hunks: &[(Range<usize>, &str)],
    window: &mut Window,
    cx: &mut Context<EditorView>,
) {
    match leases {
        Leases::Proposed => view.set_inline_diff(
            (1..)
                .zip(hunks)
                .map(|(id, (range, text))| InlineDiffHunk {
                    id,
                    replace_utf8: range.clone(),
                    inserted: (*text).into(),
                })
                .collect(),
            cx,
        ),
        Leases::Applied => view.set_applied_diff(
            (1..)
                .zip(hunks)
                .map(|(id, (range, text))| AppliedInlineHunk {
                    id,
                    current_utf8: range.clone(),
                    baseline_removed: (*text).into(),
                })
                .collect(),
            window,
            cx,
        ),
    }
    let count = match leases {
        Leases::Proposed => view.inline_diff_count(),
        Leases::Applied => view.applied_diff_hunks().len(),
    };
    assert_eq!(count, hunks.len(), "{leases:?}");
}

fn assert_formula(view: &EditorView, source: &Range<usize>, concealed: bool) {
    let pieces = || {
        view.projection
            .rows()
            .filter(|(row, _)| row.kind == RowKind::Source)
            .flat_map(|(row, _)| &row.pieces)
            .filter(|piece| piece.source.start < source.end && source.start < piece.source.end)
    };
    if concealed {
        let math: Vec<_> = pieces()
            .filter(|piece| matches!(piece.ink, Ink::Math(_)))
            .map(|piece| piece.source.clone())
            .collect();
        assert_eq!(math.as_slice(), std::slice::from_ref(source));
    } else {
        let raw: String = pieces()
            .filter(|piece| !piece.source.is_empty())
            .map(|piece| {
                let Ink::Text(line, _) = &piece.ink else {
                    panic!(
                        "expected raw source in {source:?}, got piece at {:?}",
                        piece.source
                    );
                };
                let start = source.start.max(piece.source.start) - piece.source.start;
                let end = source.end.min(piece.source.end) - piece.source.start;
                &line.text.as_str()[start..end]
            })
            .collect();
        let expected: String = view.committed.slice(source.clone()).chunks().collect();
        assert_eq!(raw, expected.replace('\n', ""), "raw formula {source:?}");
    }
}

fn formulas() -> (Range<usize>, Range<usize>) {
    let display_end = SOURCE.find("$!").expect("display terminator") + 1;
    let inline = "$E -> H$";
    let inline_start = SOURCE.find(inline).expect("inline equation");
    (10..display_end, inline_start..inline_start + inline.len())
}

fn mounted_math(
    math_mode: MathConcealMode,
    wrap: bool,
) -> (
    gpui::TestAppContext,
    gpui::VisualTestContext,
    gpui::Entity<EditorView>,
) {
    let (app, mut visual, editor) = mounted(SOURCE);
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.set_concealment_config(
                ConcealmentConfig {
                    math_mode,
                    ..Default::default()
                },
                cx,
            );
            view.set_soft_wrap(wrap, window, cx);
        });
    });
    visual.run_until_parked();
    (app, visual, editor)
}

#[test]
fn adjacent_leases_keep_column_zero_and_preceding_math_concealed() {
    let (display, inline) = formulas();
    for math_mode in [MathConcealMode::All, MathConcealMode::DisplayOnly] {
        let inline_enabled = math_mode == MathConcealMode::All;
        for wrap in [false, true] {
            let (app, mut visual, editor) = mounted_math(math_mode, wrap);
            app.read(|cx| {
                let view = editor.read(cx);
                assert_formula(view, &display, true);
                assert_formula(view, &inline, inline_enabled);
            });
            for leases in [Leases::Proposed, Leases::Applied] {
                for range in [
                    0..10,
                    10..10,
                    display.end..display.end + 1,
                    inline.start..inline.start,
                    inline.start + 1..inline.start + 1,
                    inline.end..inline.end,
                    inline.end..inline.end + 1,
                ] {
                    let replacement = if range.end == display.start {
                        "earlier\n"
                    } else {
                        "?"
                    };
                    let interior_anchor = range.start == inline.start + 1;
                    for cursor in [0, display.start + 1, inline.start + 1] {
                        visual.update(|window, cx| {
                            editor.update(cx, |view, cx| {
                                view.select(cursor, cursor, false, window, cx);
                                set_review(
                                    view,
                                    leases,
                                    &[(range.clone(), replacement)],
                                    window,
                                    cx,
                                );
                            });
                        });
                        visual.run_until_parked();
                        app.read(|cx| {
                            let view = editor.read(cx);
                            assert_formula(view, &display, cursor != display.start + 1);
                            assert_formula(
                                view,
                                &inline,
                                inline_enabled && !interior_anchor && cursor != inline.start + 1,
                            );
                            let (_, top) = view
                                .projection
                                .rows()
                                .find(|(row, _)| row.kind == RowKind::Actions(1))
                                .expect("projected review actions");
                            let (count, first) = match leases {
                                Leases::Proposed => (2, ReviewControl::Accept(1)),
                                Leases::Applied => {
                                    (3, ReviewControl::Applied(ReviewHunkAction::Keep(1)))
                                }
                            };
                            let button = action_box(view.projection.viewport, top, 0, count);
                            assert_eq!(view.review_action(button.center()), Some(first));
                        });
                    }
                }
            }
        }
    }
}

#[test]
fn reviewed_math_shows_raw_source_and_reconceals_after_resolution() {
    let (display, inline) = formulas();
    let numerator = SOURCE.find("z, x").expect("fraction numerator");
    let initial = inline.start + 1;
    for math_mode in [MathConcealMode::All, MathConcealMode::DisplayOnly] {
        let inline_enabled = math_mode == MathConcealMode::All;
        for wrap in [false, true] {
            let (app, mut visual, editor) = mounted_math(math_mode, wrap);
            for (leases, change, new_numerator, new_initial) in [
                (Leases::Applied, false, "w", "B"),
                (Leases::Proposed, false, "w", "B"),
                (Leases::Applied, true, "w", "B"),
                (Leases::Proposed, true, "z", "E"),
            ] {
                app.read(|cx| {
                    let view = editor.read(cx);
                    assert_formula(view, &display, true);
                    assert_formula(view, &inline, inline_enabled);
                });
                let hunks = [
                    (numerator..numerator + 1, new_numerator),
                    (initial..initial + 1, new_initial),
                ];
                visual.update(|window, cx| {
                    editor.update(cx, |view, cx| {
                        set_review(view, leases, &hunks, window, cx);
                    });
                });
                visual.run_until_parked();
                app.read(|cx| {
                    let view = editor.read(cx);
                    assert_eq!(view.selection().head_utf8, 0);
                    assert_formula(view, &display, false);
                    assert_formula(view, &inline, false);
                });
                visual.update(|window, cx| {
                    editor.update(cx, |view, cx| {
                        for id in 1..=2 {
                            let resolved = match (leases, change) {
                                (Leases::Applied, false) => {
                                    view.review_hunk_action(ReviewHunkAction::Keep(id), window, cx)
                                }
                                (Leases::Applied, true) => view.review_hunk_action(
                                    ReviewHunkAction::Revert(id),
                                    window,
                                    cx,
                                ),
                                (Leases::Proposed, false) => view.reject_diff_hunk(id, cx),
                                (Leases::Proposed, true) => view.accept_diff_hunk(id, window, cx),
                            };
                            assert!(resolved, "{leases:?} hunk {id}");
                        }
                        view.select(0, 0, false, window, cx);
                    });
                });
                visual.run_until_parked();
                app.read(|cx| {
                    let view = editor.read(cx);
                    assert!(view.review.is_empty());
                    if change {
                        for (range, expected) in &hunks {
                            assert_eq!(view.committed.slice(range.clone()), *expected);
                        }
                    }
                    assert_formula(view, &display, true);
                    assert_formula(view, &inline, inline_enabled);
                });
            }
        }
    }
}
