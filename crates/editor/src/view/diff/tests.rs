use super::*;
use crate::view::{
    projection::{Ink, Piece, Row, RowKind},
    tests::{applied_hunk, mounted},
};
use gpui::{
    Bounds, Entity, Pixels, ScaledPixels, ScrollDelta, ScrollEvent, VisualTestContext, Window,
    point, px, rgb, size,
};
#[cfg(debug_assertions)]
use std::time::Duration;
use typeditor_theme::{
    contracts::{Locale, ThemeMode},
    tokens::Theme,
};

fn review_buttons(
    visual: &mut VisualTestContext,
    editor: &Entity<EditorView>,
    id: u64,
) -> [Bounds<Pixels>; 3] {
    let bounds = visual.update(|_, cx| {
        let view = editor.read(cx);
        let (row, top) = view
            .projection
            .rows()
            .find(|(row, _)| row.kind == RowKind::Actions(id))
            .expect("projected action spacer");
        let viewport = view.projection.viewport;
        assert_eq!(row.height, 36.);
        let left = (viewport.right() - px(80.)).max(viewport.left() + px(4.));
        let toolbar = Bounds::new(point(left, top + px(4.)), size(px(76.), px(28.)));
        let buttons = [4., 28., 52.].map(|offset| {
            Bounds::new(
                point(toolbar.left() + px(offset), toolbar.top() + px(4.)),
                size(px(20.), px(20.)),
            )
        });
        (toolbar, buttons)
    });
    #[cfg(debug_assertions)]
    {
        let (toolbar, projected) = bounds;
        let [bar, keep, revert, comment] = match id {
            1 => [
                "review-toolbar-1",
                "review-keep-1",
                "review-revert-1",
                "review-comment-1",
            ],
            2 => [
                "review-toolbar-2",
                "review-keep-2",
                "review-revert-2",
                "review-comment-2",
            ],
            3 => [
                "review-toolbar-3",
                "review-keep-3",
                "review-revert-3",
                "review-comment-3",
            ],
            _ => panic!("unexpected review hunk {id}"),
        };
        assert_eq!(visual.debug_bounds(bar), Some(toolbar));
        let actual = [keep, revert, comment].map(|selector| {
            visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing {selector}"))
        });
        assert_eq!(actual, projected);
        actual
    }
    #[cfg(not(debug_assertions))]
    {
        bounds.1
    }
}

#[test]
fn clicks_comment_revert_and_keep_on_real_review_rows() {
    let source = "甲new\nnext\nlast\n";
    let (mut app, mut visual, editor) = mounted(source);
    let mut actions = app.events::<ReviewHunkAction, _>(&editor);
    let mut editor_events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_translator(Arc::new(I18nBundle::builtin(Locale::ZhCn)), cx);
            v.select(0, 3, false, w, cx);
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 3, 11..15, ""),
                    applied_hunk(source, 1, 3..6, "旧\r\n前"),
                    applied_hunk(source, 2, 7..7, "缺失\n"),
                ],
                w,
                cx,
            );
        });
    });
    visual.run_until_parked();
    assert!(matches!(
        editor_events.try_recv().expect("initial selection event"),
        EditorEvent::SelectionChanged(selection) if selection.head_utf8 == 3
    ));
    app.read(|cx| {
        let v = editor.read(cx);
        let rows: Vec<_> = v.projection.rows().map(|(row, _)| row.kind).collect();
        assert!(rows.starts_with(&[
            RowKind::Deleted(1),
            RowKind::Deleted(1),
            RowKind::Source,
            RowKind::Actions(1)
        ]));
        assert_eq!(v.review.deleted_lines(1), &[0, 5]);
        assert_eq!(v.review.deleted_prefix(2), 2);
        assert_eq!(v.review.deleted_prefix(3), 3);
        assert_eq!(v.snapshot(), source);
        let mut rows = v.projection.rows();
        for expected in ["−", "−", "+"] {
            let (row, _) = rows.next().expect("painted review row");
            assert_eq!(
                row.sign.get().map(|line| line.text.as_str()),
                Some(expected)
            );
        }
    });

    let buttons = review_buttons(&mut visual, &editor, 1);
    app.read(|cx| {
        let v = editor.read(cx);
        let (row, top) = v
            .projection
            .rows()
            .find(|(row, _)| row.kind == RowKind::Actions(1))
            .expect("projected action spacer");
        let viewport = v.projection.viewport;
        assert_eq!(row.height, 36.);
        assert_eq!(row.labels.len(), 2);
        assert!(row.labels.iter().all(|label| label.get().is_none()));
        for button in buttons {
            let halo = px(4.5);
            assert!(button.left() - halo >= viewport.left());
            assert!(button.right() + halo <= viewport.right());
            assert!(button.top() - halo >= top);
            assert!(button.bottom() + halo <= top + px(row.height));
        }
    });
    let selection = app.read(|cx| editor.read(cx).selected_range());
    #[cfg(debug_assertions)]
    for (button, selector) in
        buttons
            .into_iter()
            .zip(["icon-hint-保留", "icon-hint-还原", "icon-hint-评论"])
    {
        assert!(visual.debug_bounds(selector).is_none());
        visual.simulate_mouse_move(button.center(), None, Default::default());
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(1));
        visual.run_until_parked();
        assert!(visual.debug_bounds(selector).is_some(), "{selector}");
    }
    let at = buttons[2].center();
    visual.simulate_click(at, Default::default());
    visual.run_until_parked();
    assert_eq!(
        actions.try_recv().expect("comment event"),
        ReviewHunkAction::Comment(1)
    );
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(v.applied_diff_hunks().len(), 3);
        assert_eq!(v.selected_range(), selection);
        assert_eq!(v.snapshot(), source);
    });
    assert!(editor_events.try_recv().is_err());

    let at = review_buttons(&mut visual, &editor, 1)[1].center();
    visual.simulate_click(at, Default::default());
    visual.run_until_parked();
    assert_eq!(
        actions.try_recv().expect("revert event"),
        ReviewHunkAction::Revert(1)
    );
    assert!(
        matches!(editor_events.try_recv().expect("commit"), EditorEvent::Committed(edit)
        if edit.range_utf8 == (3..6) && edit.inserted.as_ref() == "旧\r\n前")
    );
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(v.snapshot(), "甲旧\r\n前\nnext\nlast\n");
        assert_eq!(v.applied_diff_hunks()[0].current_utf8, 12..12);
        assert_eq!(v.applied_diff_hunks()[1].current_utf8, 16..20);
        assert_eq!(v.review.deleted_prefix(3), 1);
    });
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert_eq!(v.snapshot(), source);
            assert_eq!(v.applied_diff_hunks()[0].current_utf8, 7..7);
            assert_eq!(v.applied_diff_hunks()[1].current_utf8, 11..15);
            assert!(!v.review_hunk_action(ReviewHunkAction::Revert(1), w, cx));
        });
    });
    visual.run_until_parked();

    let at = review_buttons(&mut visual, &editor, 2)[1].center();
    visual.simulate_click(at, Default::default());
    visual.run_until_parked();
    assert_eq!(
        actions.try_recv().expect("deletion reverted"),
        ReviewHunkAction::Revert(2)
    );
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(v.snapshot(), "甲new\n缺失\nnext\nlast\n");
        assert_eq!(v.applied_diff_hunks()[0].current_utf8, 18..22);
    });

    let at = review_buttons(&mut visual, &editor, 3)[0].center();
    visual.simulate_click(at, Default::default());
    visual.run_until_parked();
    assert_eq!(
        actions.try_recv().expect("keep event"),
        ReviewHunkAction::Keep(3)
    );
    assert!(actions.try_recv().is_err());
    app.read(|cx| {
        let v = editor.read(cx);
        assert!(v.applied_diff_hunks().is_empty());
        assert_eq!(v.snapshot(), "甲new\n缺失\nnext\nlast\n");
        assert!(
            v.projection
                .rows()
                .all(|(row, _)| row.kind == RowKind::Source)
        );
    });
}

#[test]
fn validates_leases_wraps_navigation_and_suspends_for_ime() {
    let source = "甲ab\r\ncd\nend";
    let (mut app, mut visual, editor) = mounted(source);
    let mut actions = app.events::<ReviewHunkAction, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 3, 10..10, "EOF anchor"),
                    applied_hunk(source, 1, 3..5, "outside"),
                    applied_hunk(source, 2, 7..9, ""),
                    applied_hunk(source, 4, 1..3, "invalid UTF-8"),
                    applied_hunk(source, 5, 4..7, "overlap"),
                    applied_hunk(source, 6, 100..100, "out of bounds"),
                    applied_hunk(source, 2, 11..11, "duplicate ID"),
                    applied_hunk(source, 7, 10..10, "duplicate anchor"),
                    applied_hunk(source, 8, 9..10, "\n"),
                    applied_hunk(source, 9, Range { start: 13, end: 11 }, "reversed"),
                ],
                w,
                cx,
            );
            assert_eq!(
                v.applied_diff_hunks()
                    .iter()
                    .map(|h| h.id)
                    .collect::<Vec<_>>(),
                [1, 2, 3]
            );
            v.select(0, 0, false, w, cx);
            assert!(v.jump_to_next_review_hunk(false, w, cx));
            assert_eq!(v.selected_range(), 10..10);
            assert!(v.jump_to_next_review_hunk(true, w, cx));
            assert_eq!(v.selected_range(), 3..5);
            assert!(v.jump_to_next_review_hunk(true, w, cx));
            assert_eq!(v.selected_range(), 7..9);
            v.ime_update(4..4, "文", None, w, cx);
            for action in [
                ReviewHunkAction::Keep(1),
                ReviewHunkAction::Comment(2),
                ReviewHunkAction::Revert(3),
            ] {
                assert!(!v.review_hunk_action(action, w, cx));
            }
            assert!(!v.jump_to_next_review_hunk(true, w, cx));
            assert_eq!(v.keep_all_applied_diff(w, cx), 0);
            assert_eq!(v.revert_all_applied_diff(w, cx), 0);
        });
    });
    visual.run_until_parked();
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(v.snapshot(), source);
        assert!(
            v.projection
                .rows()
                .all(|(row, _)| row.kind == RowKind::Source)
        );
    });
    assert!(actions.try_recv().is_err());
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.cancel_preedit(w, cx);
            assert_eq!(v.keep_all_applied_diff(w, cx), 3);
            assert_eq!(v.keep_all_applied_diff(w, cx), 0);
            assert!(!v.jump_to_next_review_hunk(false, w, cx));
        });
    });
    visual.run_until_parked();
    for id in [1, 2, 3] {
        assert_eq!(
            actions.try_recv().expect("bulk keep"),
            ReviewHunkAction::Keep(id)
        );
    }
    assert!(actions.try_recv().is_err());
}

#[test]
fn bulk_revert_emits_in_source_order_and_undo_keeps_the_gap() {
    let gap = "unmodified\n".repeat(3_000);
    let source = format!("A{gap}B");
    let (mut app, mut visual, editor) = mounted(&source);
    let mut actions = app.events::<ReviewHunkAction, _>(&editor);
    let mut events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![
                    applied_hunk(&source, 11, source.len() - 1..source.len(), "乙"),
                    applied_hunk(&source, 10, 0..1, "甲"),
                ],
                w,
                cx,
            );
            let rev = v.rev;
            v.rev = FileRev(u64::MAX - 1);
            assert_eq!(v.revert_all_applied_diff(w, cx), 0);
            assert_eq!(v.applied_diff_hunks().len(), 2);
            assert_eq!(v.snapshot(), source);
            v.rev = rev;
            assert_eq!(v.revert_all_applied_diff(w, cx), 2);
            assert_eq!(v.snapshot(), format!("甲{gap}乙"));
            assert!(v.review.is_empty());
            assert_eq!(v.revert_all_applied_diff(w, cx), 0);
        });
    });
    assert_eq!(
        actions.try_recv().expect("bulk revert start"),
        ReviewHunkAction::Revert(10)
    );
    assert_eq!(
        actions.try_recv().expect("bulk revert end"),
        ReviewHunkAction::Revert(11)
    );
    assert!(actions.try_recv().is_err());
    let mut commits = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let EditorEvent::Committed(edit) = event {
            commits.push((edit.range_utf8, edit.inserted));
        }
    }
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].0, source.len() - 1..source.len());
    assert_eq!(commits[1].0, 0..1);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.history_step(true, w, cx);
            assert_eq!(v.snapshot(), source);
            v.history_step(false, w, cx);
            assert_eq!(v.snapshot(), format!("甲{gap}乙"));
        });
    });
    assert!(actions.try_recv().is_err());
}

#[test]
fn large_deleted_baseline_can_seek_to_the_actions() {
    let source = "first\ncurrent\nlast\n";
    let (mut app, mut visual, editor) = mounted(source);
    let mut actions = app.events::<ReviewHunkAction, _>(&editor);
    let baseline = format!("{}last deleted", "文\r\n".repeat(5_000));
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(vec![applied_hunk(source, 1, 6..13, &baseline)], w, cx)
        });
    });
    visual.run_until_parked();
    let check_visible = |v: &EditorView| {
        let mut rows = v
            .projection
            .rows()
            .filter(|(r, _)| r.kind == RowKind::Deleted(1));
        let (first, _) = rows.next().expect("visible deleted baseline");
        let visible = 1 + rows.count();
        let height = f32::from(v.projection.viewport.size.height);
        let bound = (height / first.height).ceil() as usize + 1;
        assert!(
            visible <= bound,
            "visible {visible}, viewport bound {bound}"
        );
    };
    app.read(|cx| {
        let v = editor.read(cx);
        let lines = v.review.deleted_lines(1);
        assert_eq!(lines.len(), 5_001);
        assert_eq!(lines[5_000], "文\r\n".len() * 5_000);
        check_visible(v);
        let (row, _) = v
            .projection
            .rows()
            .find(|(r, _)| r.kind == RowKind::Deleted(1))
            .expect("deleted baseline");
        assert!(v.projection.scroll_metrics().1 >= lines.len() as f64 * f64::from(row.height));
        assert_eq!(v.snapshot(), source);
    });
    #[cfg(debug_assertions)]
    assert!(visual.debug_bounds("review-comment-1").is_none());
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            v.projection.scrub(1.);
            cx.notify();
        })
    });
    visual.run_until_parked();
    app.read(|cx| {
        let v = editor.read(cx);
        assert!(
            v.projection
                .rows()
                .any(|(r, _)| r.kind == RowKind::Actions(1))
        );
        check_visible(v);
        assert!(v.projection.scroll_metrics().0 > 0.);
    });
    let [_, _, comment] = review_buttons(&mut visual, &editor, 1);
    let selection = app.read(|cx| editor.read(cx).selected_range());
    visual.simulate_click(comment.center(), Default::default());
    visual.run_until_parked();
    assert_eq!(
        actions.try_recv().expect("comment after scrolling"),
        ReviewHunkAction::Comment(1)
    );
    assert!(actions.try_recv().is_err());
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(v.selected_range(), selection);
        assert_eq!(v.snapshot(), source);
        assert_eq!(v.applied_diff_hunks().len(), 1);
    });
}

#[test]
fn lf_only_review_paints_every_wrap_of_the_crlf_line_in_both_themes() {
    let line = "a ".repeat(180);
    let source = format!("{line}\r\nnext");
    let (app, mut visual, editor) = mounted(&source);
    let lf = line.len() + 1;
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_theme(&Theme::new(mode), cx);
                v.set_applied_diff(vec![applied_hunk(&source, 1, lf..lf + 1, "")], w, cx);
            });
        });
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            let mut wraps = 0;
            for (row, _) in v
                .projection
                .rows()
                .filter(|(r, _)| r.kind == RowKind::Source)
            {
                let sign = row.sign.get().map(|line| line.text.as_str());
                if row.lines.start == 0 {
                    wraps += 1;
                    assert_eq!(sign, Some("+"));
                } else {
                    assert_eq!(sign, None);
                }
            }
            assert!(wraps > 1);
        });
    }
}

fn strike_bounds(
    view: &EditorView,
    (row, top): (&Row, Pixels),
    piece: &Piece,
    bytes: Range<usize>,
) -> Bounds<Pixels> {
    let Ink::Text(line, _) = &piece.ink else {
        panic!("expected projected text");
    };
    let left = line.x_for_index(bytes.start);
    let right = line.x_for_index(bytes.end);
    assert!(right > left, "empty strike for {bytes:?} in {}", line.text);
    let x = view.projection.origin_x() + px(piece.x) + left;
    let y = top + px(row.baseline) - px(view.palette.metrics.editor_font_size) * 0.33;
    Bounds::new(point(x, y), size(right - left, px(1.)))
}

fn assert_review_strikes(
    window: &Window,
    view: &EditorView,
    expected: &[Bounds<Pixels>],
    case: &str,
) {
    let scale = window.scale_factor();
    let viewport = view.projection.viewport.scale(scale);
    let mask = Bounds::from_corners(
        point(
            ScaledPixels(viewport.left().0.floor()),
            ScaledPixels(viewport.top().0.floor()),
        ),
        point(
            ScaledPixels(viewport.right().0.ceil()),
            ScaledPixels(viewport.bottom().0.ceil()),
        ),
    );
    let red = gpui::solid_background(rgb(view.palette.ui.diagnostic_error));
    let actual: Vec<_> = window
        .painted_quads()
        .into_iter()
        .filter(|quad| quad.background == red && quad.bounds.right() > mask.left())
        .map(|quad| (quad.bounds, quad.content_mask.bounds))
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|bounds| {
            // GPUI snaps the two corners independently when painting quads.
            let bounds = Bounds::from_corners(
                window.pixel_snap_point(bounds.origin),
                window.pixel_snap_point(point(bounds.right(), bounds.bottom())),
            );
            assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
            (bounds.scale(scale), mask)
        })
        .collect();
    assert_eq!(actual, expected, "{case}");
}

#[test]
fn applied_review_strikes_trimmed_deleted_ink_and_clip_at_the_viewport() {
    let scroll = 48.;
    let source = format!("replacement\n{}\n", "x".repeat(256));
    let baseline =
        "\t  obsolete ASCII line  \r\n    title: [螺旋波等离子体模式转化],  \r\n \t  \r\n\r\n";
    let (_app, mut visual, editor) = mounted(&source);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_theme(&Theme::new(mode), cx);
                v.set_soft_wrap(false, w, cx);
                v.set_applied_diff(
                    vec![applied_hunk(&source, 1, 0.."replacement".len(), baseline)],
                    w,
                    cx,
                );
                v.projection.scroll(-scroll, 0.);
                cx.notify();
            });
        });
        for scrolled in [false, true] {
            if scrolled {
                let position = visual.update(|_, cx| editor.read(cx).projection.viewport.center());
                visual.simulate_event(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(-scroll), px(0.))),
                    ..Default::default()
                });
            }
            visual.run_until_parked();
            visual.update(|w, cx| {
                let v = editor.read(cx);
                let mut deleted = v
                    .projection
                    .rows()
                    .filter(|(r, _)| r.kind == RowKind::Deleted(1));
                let expected =
                    ["obsolete ASCII line", "title: [螺旋波等离子体模式转化],"].map(|ink| {
                        let row = deleted.next().expect("nonempty deleted row");
                        let start = baseline.find(ink).expect("deleted ink in baseline");
                        let end = start + ink.len();
                        let piece = row
                            .0
                            .pieces
                            .iter()
                            .find(|piece| piece.source.start <= start && end <= piece.source.end)
                            .expect("text piece containing the deleted ink");
                        let bytes = start - piece.source.start..end - piece.source.start;
                        strike_bounds(v, row, piece, bytes)
                    });
                assert_eq!(deleted.count(), 2, "whitespace-only and empty deleted rows");
                let clip_left = v.projection.viewport.left();
                assert_eq!(expected[1].left() < clip_left, scrolled);
                assert!(expected[1].right() > clip_left);
                assert_review_strikes(w, v, &expected, "applied review clipping");
            });
        }
    }
}

#[test]
fn applied_review_wraps_the_entire_deleted_paragraph_and_reflows_on_resize() {
    let replacement = "replacement";
    let source = "replacement\r\nunchanged";
    let first = format!(
        "开头{}末尾",
        "螺旋波等离子体模式转化与光谱测量数据分析 review ".repeat(14)
    );
    let second = "第二段记录另一组光谱测量数据与重复实验。".repeat(5);
    let baseline = format!("{first}\r\n{second}");
    let (_app, mut visual, editor) = mounted(source);
    let original = visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_soft_wrap(true, w, cx);
            v.set_applied_diff(
                vec![applied_hunk(source, 1, 0..replacement.len(), &baseline)],
                w,
                cx,
            );
        });
        w.viewport_size()
    });
    let check_wrapped = |w: &mut Window, v: &EditorView| {
        let viewport = v.projection.viewport;
        let width = f32::from(viewport.size.width);
        let mut rows = v.projection.rows().peekable();
        let mut fragments = Vec::new();
        let mut strikes = Vec::new();
        let mut expected_top = viewport.top();
        let assert_top = |actual: Pixels, expected: Pixels| {
            assert!(
                f32::from(actual - expected).abs() < 0.01,
                "row top {actual:?}, expected {expected:?}"
            );
        };

        while rows
            .peek()
            .is_some_and(|(r, _)| r.kind == RowKind::Deleted(1))
        {
            let (row, top) = rows.next().expect("wrapped deletion");
            assert_top(top, expected_top);
            expected_top += px(row.height);
            assert_eq!(row.sign.get().map(|line| line.text.as_str()), Some("−"));
            assert!(row.width > 0. && row.width <= width);
            let mut fragment = String::new();
            let strike_count = strikes.len();
            for piece in &row.pieces {
                assert!(piece.x >= 0. && piece.width > 0. && piece.x + piece.width <= width);
                let Ink::Text(line, _) = &piece.ink else {
                    panic!("expected shaped baseline text");
                };
                let text = line.text.as_str();
                fragment.push_str(text);
                let start = text.len() - text.trim_start().len();
                let end = text.trim_end().len();
                if start < end {
                    let strike = strike_bounds(v, (row, top), piece, start..end);
                    assert!(strike.left() >= viewport.left() && strike.right() <= viewport.right());
                    assert!(strike.top() >= top && strike.bottom() <= top + px(row.height));
                    strikes.push(strike);
                }
            }
            assert!(!fragment.trim().is_empty());
            assert!(strikes.len() > strike_count);
            fragments.push(fragment);
        }
        assert!(fragments.len() >= 2);
        let mut first_bytes = 0;
        let first_rows = fragments
            .iter()
            .take_while(|fragment| {
                first_bytes += fragment.len();
                first_bytes <= first.len()
            })
            .count();
        assert!(first_rows > 1 && fragments.len() - first_rows > 1);
        assert_eq!(fragments[..first_rows].concat(), first);
        assert_eq!(fragments[first_rows..].concat(), second);
        assert_review_strikes(w, v, &strikes, "applied review wrapping");

        let (row, top) = rows.next().expect("replacement after the deleted rows");
        assert_eq!(row.kind, RowKind::Source);
        assert_eq!(row.lines, 0..1);
        assert_eq!(row.sign.get().map(|line| line.text.as_str()), Some("+"));
        assert_top(top, expected_top);
        let caret = v.projection.bounds(0).expect("replacement caret bounds");
        assert_top(caret.top(), expected_top);
        let (actions, top) = rows.next().expect("actions after the replacement");
        assert_eq!(actions.kind, RowKind::Actions(1));
        assert_eq!(actions.height, 36.);
        assert_top(top, expected_top + px(row.height));
        let (next, next_top) = rows.next().expect("source below the actions");
        assert_eq!(next.kind, RowKind::Source);
        assert_eq!(next.lines, 1..2);
        assert!(next.sign.get().is_none());
        assert_top(next_top, top + px(actions.height));
        (viewport.size.width, fragments)
    };

    visual.run_until_parked();
    let initial = visual.update(|w, cx| check_wrapped(w, editor.read(cx)));

    visual.simulate_resize(size(original.width * 0.5, original.height));
    visual.run_until_parked();
    let narrow = visual.update(|w, cx| check_wrapped(w, editor.read(cx)));
    assert!(narrow.0 < initial.0);
    assert!(narrow.1.len() > initial.1.len());

    visual.simulate_resize(original);
    visual.run_until_parked();
    assert_eq!(
        visual.update(|w, cx| check_wrapped(w, editor.read(cx))),
        initial
    );

    visual.update(|w, cx| editor.update(cx, |v, cx| v.set_soft_wrap(false, w, cx)));
    visual.run_until_parked();
    visual.update(|_, cx| {
        let v = editor.read(cx);
        let mut rows = v.projection.rows();
        let (deleted, top) = rows.next().expect("first unwrapped deletion");
        assert_eq!(deleted.kind, RowKind::Deleted(1));
        assert!(px(deleted.width) > v.projection.viewport.size.width);
        let (second_deleted, second_top) = rows.next().expect("second unwrapped deletion");
        assert_eq!(second_deleted.kind, RowKind::Deleted(1));
        assert!((f32::from(second_top - top) - deleted.height).abs() < 0.01);
        let (replacement, replacement_top) = rows.next().expect("replacement after deletion");
        assert_eq!(replacement.kind, RowKind::Source);
        assert!((f32::from(replacement_top - second_top) - second_deleted.height).abs() < 0.01);
        assert!(rows.all(|(r, _)| !matches!(r.kind, RowKind::Deleted(_))));
    });
}

#[test]
fn applied_review_keeps_blank_crlf_and_same_line_hunks_in_order_after_wrapping() {
    let source = "first second\nnext";
    let paragraph = "保留完整的光谱测量数据与说明".repeat(13);
    let baseline = format!("{paragraph}\r\n\r\n尾行");
    let (app, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_soft_wrap(true, w, cx);
            v.set_applied_diff(
                vec![
                    applied_hunk(source, 1, 0..5, &baseline),
                    applied_hunk(source, 2, 6..12, "另一个"),
                ],
                w,
                cx,
            );
        });
    });
    visual.run_until_parked();
    app.read(|cx| {
        let v = editor.read(cx);
        let rows: Vec<_> = v.projection.rows().collect();
        let deleted = rows
            .iter()
            .take_while(|(row, _)| matches!(row.kind, RowKind::Deleted(_)))
            .count();
        assert!(
            deleted >= 5,
            "wrapped paragraph, blank, tail and second hunk"
        );
        let text = |row: &Row| {
            row.pieces
                .iter()
                .map(|piece| {
                    let Ink::Text(line, _) = &piece.ink else {
                        panic!("expected shaped baseline text");
                    };
                    line.text.as_str()
                })
                .collect::<String>()
        };
        let paragraph_rows = &rows[..deleted - 3];
        let reconstructed: String = paragraph_rows.iter().map(|(row, _)| text(row)).collect();
        assert_eq!(reconstructed, paragraph);
        assert!(rows[deleted - 3].0.pieces.is_empty());
        assert_eq!(text(rows[deleted - 2].0), "尾行");
        assert_eq!(text(rows[deleted - 1].0), "另一个");
        assert_eq!(rows[deleted - 1].0.kind, RowKind::Deleted(2));
        assert_eq!(rows[deleted - 1].0.source, 0..0);
        assert_eq!(
            rows[deleted..]
                .iter()
                .map(|(row, _)| row.kind)
                .collect::<Vec<_>>(),
            [
                RowKind::Source,
                RowKind::Actions(1),
                RowKind::Actions(2),
                RowKind::Source
            ]
        );
        for pair in rows.windows(2) {
            let (row, top) = pair[0];
            let gap = f32::from(pair[1].1 - top) - row.height;
            assert!(
                gap.abs() < 0.01,
                "{:?} has a {gap}px gap to the next row",
                row.kind
            );
        }
    });
}

#[test]
fn pure_deletion_strikes_ink_without_padding_in_both_themes() {
    let leading = "  \t\u{2003}";
    let ink = "obsolete";
    let trailing = "\u{00a0}\t ";
    let padded = format!("{leading}{ink}{trailing}");
    let source = "previous\nprefix suffix\nnext\n";
    let line_start = "previous\n".len();
    let anchor = line_start + "prefix ".len();
    for baseline in [ink, "  ", "\t", &padded] {
        let (_app, mut visual, editor) = mounted(source);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    v.set_theme(&Theme::new(mode), cx);
                    v.set_soft_wrap(false, w, cx);
                    v.set_applied_diff(
                        vec![applied_hunk(source, 1, anchor..anchor, baseline)],
                        w,
                        cx,
                    );
                });
            });
            visual.run_until_parked();
            visual.update(|w, cx| {
                let v = editor.read(cx);
                let row = v
                    .projection
                    .rows()
                    .find(|(row, _)| row.kind == RowKind::Deleted(1))
                    .expect("pure deletion row");
                assert_eq!(row.0.source, line_start..line_start);
                let Some(start) = baseline.find(ink) else {
                    assert_review_strikes(w, v, &[], "whitespace-only deletion");
                    return;
                };
                let end = start + ink.len();
                let piece = row
                    .0
                    .pieces
                    .iter()
                    .find(|piece| piece.source.start <= start && end <= piece.source.end)
                    .expect("baseline piece containing deleted ink");
                let bytes = start - piece.source.start..end - piece.source.start;
                assert_review_strikes(
                    w,
                    v,
                    &[strike_bounds(v, row, piece, bytes)],
                    "pure deletion",
                );
            });
        }
    }
}

mod emphasis;
mod review_bench;
mod strike;
