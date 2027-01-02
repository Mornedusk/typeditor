use super::*;
use crate::view::{
    AppliedInlineHunk, BuildId, EditorDocument, EditorView, FileRev, Source,
    projection::{RowKind, SourceProjection},
    tests::mounted,
};
use gpui::{AppContext, Bounds, Context, TestAppContext, Window, point, px, size};
use unicode_segmentation::UnicodeSegmentation;

fn with_editor(
    text: &str,
    check: impl FnOnce(&mut EditorView, &mut Window, &mut Context<EditorView>),
) {
    let mut app = TestAppContext::single();
    app.update(gpui_component::init);
    let doc = EditorDocument::from_source(
        "long.typ",
        FileRev(1),
        BuildId::default(),
        Source::detached(text),
    );
    app.open_window(size(px(500.), px(200.)), |w, cx| {
        let editor = cx.new(|cx| {
            let mut view = EditorView::new(doc, &typeditor_theme::tokens::Theme::default(), w, cx);
            check(&mut view, w, cx);
            view
        });
        gpui_component::Root::new(editor, w, cx)
    });
}

fn draw(view: &mut EditorView, window: &Window, width: f32) -> usize {
    let mut p = std::mem::take(&mut view.projection);
    let bounds = Bounds::new(point(px(10.), px(20.)), size(px(width), px(200.)));
    SHAPED_BYTES.set(0);
    p.layout(view, bounds, gpui::font("Consolas"), window);
    let shaped = SHAPED_BYTES.get();
    assert!(shaped < 8192, "shaped {shaped} bytes");
    assert!(p.frame.iter().all(|g| g.band.len() < 4096));
    let first = p.rows().next().expect("first visible row");
    assert!(first.1 <= p.viewport.top());
    let (last, y) = p.rows().last().expect("last visible row");
    if view.soft_wrap {
        assert!(last.end_of_line || y + px(last.height) >= p.viewport.bottom());
    } else {
        assert!(last.end_of_line || p.origin_x() + px(last.width) >= p.viewport.right());
    }
    view.projection = p;
    shaped
}

fn round_trip(p: &SourceProjection, byte: usize) {
    let b = p.bounds(byte).expect("caret inside window");
    assert!(
        b.top() < p.viewport.bottom() && b.bottom() > p.viewport.top(),
        "{byte} {b:?}"
    );
    assert!(
        b.left() >= p.viewport.left() - px(0.1) && b.left() < p.viewport.right(),
        "{byte} {b:?}"
    );
    assert_eq!(p.hit(point(b.left(), b.center().y)), byte);
}

#[test]
fn applied_deletion_seeks_bounded_windows_through_middle_and_end() {
    for soft_wrap in [false, true] {
        check_applied_deletion_seek(soft_wrap);
    }
}

fn check_applied_deletion_seek(soft_wrap: bool) {
    let text = if soft_wrap {
        "current\nsecond\nthird\nfourth\nfifth\nsixth\nseventh"
    } else {
        "current\nsecond\nthird"
    };
    let (_, mut visual, editor) = mounted(text);
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.set_soft_wrap(soft_wrap, w, cx);
            let half = 20_000;
            let mut old = "old\n".repeat(half);
            old.push_str(&"界".repeat(300_000));
            old.push('\n');
            old.push_str(&"old\r\n".repeat(half));
            view.set_applied_diff(
                vec![AppliedInlineHunk {
                    id: 7,
                    current_utf8: 0..7,
                    baseline_removed: old,
                }],
                w,
                cx,
            );
            let mut p = std::mem::take(&mut view.projection);
            let font = p.font.clone().expect("mounted font");
            let bounds = view.ide.bounds.expect("mounted bounds");
            p.layout(view, bounds, font.clone(), w);
            assert_eq!(p.scroll_y, 0.);
            assert!(p.rows().all(|(r, _)| r.kind == RowKind::Deleted));
            let (first, top) = p.rows().next().expect("first deleted row");
            assert_eq!(top, p.viewport.top());
            let step = f64::from(first.height);
            let deleted_rows = p.frame[0].review.prefix_rows();
            assert!((p.frame[0].review.prefix_height() - deleted_rows as f64 * step).abs() < 0.01);
            let long_line_rows = deleted_rows - 2 * half;
            if soft_wrap {
                assert!(long_line_rows as f64 * step > f64::from(p.viewport.size.height));
            } else {
                assert_eq!(long_line_rows, 1);
            }
            let action_index = deleted_rows + 1;
            assert_eq!(p.minimap_prefix(view.text(), 1), action_index + 1);
            let resets = p.tree.resets;
            let source = Rc::as_ptr(&p.frame[0].source);

            let long_line_top = half as f64 * step;
            p.scroll(0., (long_line_top + 0.25) as f32);
            SHAPED_BYTES.set(0);
            p.layout(view, bounds, font.clone(), w);
            let shaped = SHAPED_BYTES.get();
            assert!(shaped > 50 && shaped < 8192, "{shaped} baseline bytes");
            assert_eq!(Rc::as_ptr(&p.frame[0].source), source);
            let (row, top) = p.rows().next().expect("mid-deletion row");
            assert!(row.kind == RowKind::Deleted);
            assert!(row.width > 100.);
            assert!((row.top - long_line_top).abs() < 0.01);
            assert!((f64::from(top - p.viewport.top()) + 0.25).abs() < 0.1);
            assert_eq!(p.hit(point(p.viewport.left(), top + px(2.))), 0);
            assert_eq!(p.minimap_first(view.text()), half);
            assert_eq!(p.minimap_row_start(view.text(), half), 0);
            let anchor = p.external_anchor().expect("logical anchor in virtual rows");
            assert_eq!(anchor.0, 0);
            let middle = p.scroll_y;
            p.reveal(15, true);
            p.restore_external_anchor(Some(anchor));
            p.layout(view, bounds, font.clone(), w);
            assert!((p.scroll_y - middle).abs() < 0.01);
            assert_eq!(SHAPED_BYTES.get(), shaped);
            assert_eq!(Rc::as_ptr(&p.frame[0].source), source);

            if soft_wrap {
                let continuation = half + long_line_rows / 2;
                let continuation_top = continuation as f64 * step;
                p.scroll(0., (continuation_top + 0.25 - p.scroll_y) as f32);
                SHAPED_BYTES.set(0);
                p.layout(view, bounds, font.clone(), w);
                let shaped = SHAPED_BYTES.get();
                assert!(shaped > 50 && shaped < 8192, "{shaped} continuation bytes");
                assert_eq!(Rc::as_ptr(&p.frame[0].source), source);
                let (row, top) = p.rows().next().expect("wrapped deletion continuation");
                assert_eq!(row.kind, RowKind::Deleted);
                assert!(row.width > 100.);
                assert!((row.top - continuation_top).abs() < 0.01);
                assert_eq!(p.hit(point(p.viewport.left(), top + px(2.))), 0);
                assert_eq!(p.minimap_first(view.text()), continuation);
                assert_eq!(p.minimap_row_start(view.text(), continuation), 0);
            }

            p.scrub(1.);
            p.layout(view, bounds, font.clone(), w);
            let source = p.bounds(3).expect("source after deletion");
            let action = p
                .rows()
                .find(|(r, _)| r.kind == RowKind::Actions(7))
                .expect("review actions");
            assert_eq!(action.0.height, 26.);
            assert_eq!(source.bottom(), action.1);
            assert_eq!(p.hit(point(source.left(), action.1 + px(2.))), 7);
            assert_eq!(
                p.vertical_hit(point(source.left(), action.1 + px(2.)), true),
                Some(11)
            );
            assert_eq!(
                p.vertical_hit(point(source.left(), action.1 + px(2.)), false),
                Some(3)
            );
            assert!(
                (action.0.top - deleted_rows as f64 * step - f64::from(source.size.height)).abs()
                    < 0.01
            );
            assert_eq!(p.minimap_row_start(view.text(), action_index - 1), 0);
            assert_eq!(p.minimap_row_start(view.text(), action_index), 7);
            assert_eq!(p.minimap_row_start(view.text(), action_index + 1), 8);
            let bounds = if soft_wrap {
                let short = Bounds::new(bounds.origin, size(bounds.size.width, px(step as f32)));
                p.layout(view, short, font.clone(), w);
                p.scrub(1.);
                p.layout(view, short, font.clone(), w);
                assert!(p.frame.iter().all(|group| group.first != 0));
                SHAPED_BYTES.set(0);
                short
            } else {
                bounds
            };
            p.scrub(0.);
            p.layout(view, bounds, font, w);
            if soft_wrap {
                let shaped = SHAPED_BYTES.get();
                assert!(shaped < MAX_RUN, "{shaped} bytes shaped on re-entry");
                assert!(p.rows().next().is_some());
            }
            assert_eq!(p.scroll_y, 0.);
            assert!(p.rows().all(|(r, _)| r.kind == RowKind::Deleted));
            assert_eq!(p.edit_counts(), (resets, 0));
            view.projection = p;
        });
    });
}

#[test]
fn applied_review_opens_crossing_fold_and_places_boundary_and_eof_controls() {
    let line = "alpha beta gamma delta ".repeat(8);
    let text = format!("= Heading\n{line}\nthird\n= Next\ntail\n");
    let start = text.find("alpha").expect("wrapped line");
    let next = text.find("third").expect("next source line");
    let end = text.len();
    let (_, mut visual, editor) = mounted(&text);
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            let mut p = std::mem::take(&mut view.projection);
            let font = p.font.clone().expect("mounted font");
            let bounds = Bounds::new(point(px(17.), px(31.)), size(px(275.), px(720.)));
            view.soft_wrap = true;
            view.decorations.folded.push(start - 1..next + 3);
            p.invalidate();
            p.layout(view, bounds, font.clone(), w);
            assert_eq!(p.joined.as_slice(), std::slice::from_ref(&(0..3)));
            view.projection = p;
            view.set_applied_diff(
                vec![
                    AppliedInlineHunk {
                        id: 1,
                        current_utf8: start..next,
                        baseline_removed: "first\r\n".into(),
                    },
                    AppliedInlineHunk {
                        id: 2,
                        current_utf8: next..next,
                        baseline_removed: "\n".into(),
                    },
                    AppliedInlineHunk {
                        id: 3,
                        current_utf8: end..end,
                        baseline_removed: "last".into(),
                    },
                ],
                w,
                cx,
            );
            let mut p = std::mem::take(&mut view.projection);
            p.layout(view, bounds, font, w);
            assert!(p.joined.is_empty());
            assert!(p.frame[1].source_rows().len() > 2);
            for (line, id) in [(1, 1), (2, 2), (5, 3)] {
                let g = &p.frame[line];
                assert_eq!(g.review.deleted().len(), 1);
                assert_eq!(g.review.actions().len(), 1);
                let deleted = &g.review.deleted()[0];
                let action = &g.review.actions()[0];
                let source = g.source_rows();
                let source_end = source.last().expect("source after deletion");
                assert_eq!(deleted.source.start, source[0].source.start);
                assert_eq!(action.source.start, source_end.source.end);
                assert_eq!(action.kind, RowKind::Actions(id));
            }
            assert_eq!(p.frame[1].review.deleted()[0].pieces.len(), 1);
            assert!(p.frame[2].review.deleted()[0].pieces.is_empty());
            round_trip(&p, start + 17);
            round_trip(&p, next + 2);
            round_trip(&p, end);
            view.projection = p;
        });
    });
}

#[test]
fn hundred_kib_line_bounds_shaping_scroll_reveal_edit_and_reflow() {
    let len = 100 * 1024;
    with_editor(&"x".repeat(len), |view, w, cx| {
        for wrapped in [true, false] {
            view.set_soft_wrap(wrapped, w, cx);
            for byte in [0, len / 2, len, 0] {
                view.select(byte, byte, false, w, cx);
                view.projection.reveal(byte, true);
                assert!(draw(view, w, 500.) > 0);
                round_trip(&view.projection, byte);
                assert_eq!(draw(view, w, 500.), 0);
            }
            if wrapped {
                view.projection.scrub(0.55);
            } else {
                view.projection.scroll(view.projection.max_x() * 0.55, 0.);
            }
            draw(view, w, 500.);
            let p = &view.projection;
            let byte = p.hit(p.viewport.center());
            assert!((len / 3..len * 2 / 3).contains(&byte));
            round_trip(p, byte);
            if wrapped {
                assert!(p.minimap_first(view.text()) > 100);
                assert_eq!(
                    p.minimap_line(view.text(), p.minimap_first(view.text())),
                    (0, 0)
                );
                let b = p.bounds(byte).expect("middle of page");
                let below = p.hit(point(b.left(), b.bottom() + px(1.)));
                assert!(below > byte);
                round_trip(p, below);
            }
            assert!(view.replace(byte..byte + 1, "y", None, w, cx));
            draw(view, w, 500.);
            round_trip(&view.projection, byte + 1);
            assert!(view.projection.rows().flat_map(|(r,_)| &r.pieces).any(|piece| {
                matches!(&piece.ink, crate::view::projection::Ink::Text(line, _) if line.text.contains('y'))
            }));
            assert!(draw(view, w, 360.) > 0);
            round_trip(&view.projection, byte + 1);
        }
    });
}

#[test]
fn long_mixed_direction_windows_keep_extended_graphemes_whole() {
    let pattern = "a👩‍💻e\u{301}אבג中 ";
    let source = pattern.repeat((100_usize * 1024).div_ceil(pattern.len()));
    let stops = source
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([source.len()])
        .collect::<Vec<_>>();
    let text = Rope::from(source.as_str());
    for (i, _) in source.char_indices().step_by(43) {
        assert_eq!(
            boundary(&text, i).unwrap(),
            stops[stops.partition_point(|&b| b <= i) - 1]
        );
    }
    with_editor(&source, |view, w, cx| {
        for wrap in [true, false] {
            view.set_soft_wrap(wrap, w, cx);
            let byte = (source.len() / 2 / pattern.len()) * pattern.len();
            view.select(byte, byte, false, w, cx);
            view.projection.reveal(byte, true);
            draw(view, w, 300.);
            let p = &view.projection;
            let group = &p.frame[0];
            assert!(group.band.contains(&byte));
            for row in &group.rows {
                assert!(stops.binary_search(&row.source.start).is_ok());
                assert!(stops.binary_search(&row.source.end).is_ok());
                for x in (0..220).step_by(3) {
                    assert!(
                        stops
                            .binary_search(&row.hit(p.scroll_x + x as f32, 0.))
                            .is_ok()
                    );
                }
            }
        }
    });
}

#[test]
fn cluster_index_tracks_edits_and_normal_graphemes() {
    let ordinary = "中e\u{301}👩‍💻".repeat(90);
    let huge = format!("a{}", "\u{301}".repeat(49_152));
    let source = format!("{ordinary}\n{huge}\n{ordinary}");
    let mut index = ClusterIndex::scan(&source, 0);
    let start = ordinary.len() + 1;
    assert_eq!(
        index.ranges.as_slice(),
        std::slice::from_ref(&(start..start + huge.len()))
    );
    assert_eq!(index.edge(start, true), Some(start + huge.len()));
    assert_eq!(index.edge(start, false), None);
    assert_eq!(index.edge(start + huge.len(), false), Some(start));
    assert_eq!(index.edge(start + huge.len(), true), None);
    let changed = format!("abc{source}");
    let rope = Rope::from(changed.as_str());
    index.edit(0..0, 3, &rope);
    assert_eq!(index.ranges[0], start + 3..start + 3 + huge.len());
    let range = index.pending.clone().unwrap();
    index.install(ClusterIndex::scan(&changed[range.clone()], range.start));
    assert_eq!(index.ranges, ClusterIndex::scan(&changed, 0).ranges);
}

#[test]
fn oversized_grapheme_maps_to_one_bounded_piece_and_two_caret_edges() {
    let huge = format!("a{}", "\u{301}".repeat(49_152));
    assert_eq!(huge.len(), 98_305);
    let ordinary = "中e\u{301}👩‍💻";
    for (prefix, suffix) in [("", ""), (ordinary, ordinary)] {
        let source = format!("{prefix}{huge}{suffix}");
        let start = prefix.len();
        let end = start + huge.len();
        with_editor(&source, |view, w, cx| {
            for wrapped in [true, false] {
                view.set_soft_wrap(wrapped, w, cx);
                let bounds = Bounds::new(point(px(10.), px(20.)), size(px(500.), px(200.)));
                let mut p = std::mem::take(&mut view.projection);
                SHAPED_BYTES.set(0);
                p.layout(view, bounds, gpui::font("Consolas"), w);
                assert!(SHAPED_BYTES.get() <= 4096, "{}", SHAPED_BYTES.get());
                let pieces = || p.rows().flat_map(|(row, _)| &row.pieces);
                let piece = pieces().find(|part| part.source == (start..end)).unwrap();
                let mut intact = String::new();
                for part in pieces() {
                    let super::super::Ink::Text(line, _) = &part.ink else {
                        panic!("expected text")
                    };
                    if part.source == (start..end) {
                        assert!(line.text.len() <= MAX_CLUSTER);
                        assert!(line.text.starts_with('a'));
                    } else {
                        intact.push_str(&line.text);
                    }
                }
                assert_eq!(intact, format!("{prefix}{suffix}"));
                assert_eq!(view.horizontal(start, true, false), end);
                assert_eq!(view.horizontal(end, false, false), start);
                assert_eq!(piece.hit(piece.x + piece.width * 0.25, 0.), start);
                assert_eq!(piece.hit(piece.x + piece.width * 0.75, 0.), end);
                assert_eq!(piece.caret(end), piece.x + piece.width);
                assert_eq!(view.text().slice(start..end), huge.as_str());
                view.projection = p;
            }
        });
    }
}

#[test]
fn newly_pasted_unindexed_grapheme_never_expands_the_foreground_window() {
    let huge = format!("a{}", "\u{301}".repeat(49_152));
    for wrapped in [true, false] {
        with_editor("", |view, w, cx| {
            view.set_soft_wrap(wrapped, w, cx);
            assert!(view.insert_text(Some(0..0), &huge, w, cx));
            assert!(view.clusters.pending.is_some());
            let mut p = std::mem::take(&mut view.projection);
            let bounds = Bounds::new(point(px(10.), px(20.)), size(px(500.), px(200.)));
            SHAPED_BYTES.set(0);
            p.layout(view, bounds, gpui::font("Consolas"), w);
            assert!(SHAPED_BYTES.get() <= 4096, "{}", SHAPED_BYTES.get());
            let row = p.rows().next().unwrap().0;
            assert_eq!(p.minimap_rows(), 1);
            assert_eq!(row.pieces[0].x, 0.);
            assert_eq!(row.pieces.len(), 1);
            assert_eq!(row.pieces[0].source, 0..huge.len());
        });
    }
}

#[test]
fn paste_and_undo_publish_only_current_cluster_boundaries() {
    let huge = format!("a{}", "\u{301}".repeat(49_152));
    let (app, mut visual, editor) = crate::view::tests::mounted("text\nend");
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            assert!(view.insert_text(Some(5..5), &huge, window, cx));
            assert!(view.insert_text(Some(0..0), "中", window, cx));
        });
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            assert!(view.clusters.pending.is_none());
            let start = "中text\n".len();
            let end = start + huge.len();
            assert_eq!(view.horizontal(start, true, false), end);
            assert_eq!(view.horizontal(end, false, false), start);
            view.history_step(true, window, cx);
            view.history_step(true, window, cx);
        });
    });
    visual.run_until_parked();
    app.read(|cx| {
        let view = editor.read(cx);
        assert!(view.clusters.ranges.is_empty());
        assert_eq!(view.text().to_string(), "text\nend");
    });
}

#[test]
fn wrapped_paragraph_typing_preserves_scroll_and_measured_prefixes() {
    let text = format!("{}\n", "wrapped words ".repeat(26)).repeat(55);
    with_editor(&text, |view, w, cx| {
        view.set_soft_wrap(true, w, cx);
        for line in 0..=40 {
            let byte = view.text().line_start_offset(line) + 4;
            view.select(byte, byte, false, w, cx);
            view.projection.reveal(byte, true);
            draw(view, w, 500.);
        }
        let at = view.text().line_start_offset(40) + 4;
        let scroll = view.projection.scroll_y;
        let prefixes = |v: &EditorView| {
            (0..=40)
                .map(|i| v.projection.tree.line(v.text(), i))
                .collect::<Vec<_>>()
        };
        let measured = prefixes(view);
        assert!(
            measured
                .windows(2)
                .all(|rows| rows[1].rows >= rows[0].rows + 4)
        );
        for i in 0..10 {
            let (end, insert) = if i % 2 == 0 { (at, "x") } else { (at + 1, "") };
            assert!(view.insert_text(Some(at..end), insert, w, cx));
            assert_eq!(prefixes(view), measured);
            draw(view, w, 500.);
            assert_eq!(prefixes(view), measured);
            assert!((view.projection.scroll_y - scroll).abs() < 0.5);
            round_trip(&view.projection, at + insert.len());
        }
    });
}

#[test]
fn whole_line_splice_reuses_rebased_suffix_glyphs_and_hit_stops() {
    with_editor("one\ntwo\nthree\nfour\nfive\n", |view, w, cx| {
        view.set_soft_wrap(true, w, cx);
        draw(view, w, 500.);
        let at = view.text().line_start_offset(2);
        let retained = Rc::as_ptr(&view.projection.frame[2].source);
        let paste = "新增\n";
        for (end, insert, line) in [(at, paste, 3), (at + paste.len(), "", 2)] {
            assert!(view.insert_text(Some(at..end), insert, w, cx));
            let start = at + insert.len();
            let group = view
                .projection
                .frame
                .iter()
                .find(|g| g.first == line)
                .unwrap();
            assert_eq!(Rc::as_ptr(&group.source), retained);
            assert_eq!(group.band, start..start + 5);
            assert_eq!(group.rows[0].lines, line..line + 1);
            assert_eq!(group.rows[0].source, start..start + 5);
            assert_eq!(group.rows[0].pieces[0].source, start..start + 5);
            draw(view, w, 500.);
            assert_eq!(Rc::as_ptr(&view.projection.frame[line].source), retained);
            round_trip(&view.projection, start + 2);
        }
    });
}

#[test]
fn typing_across_a_visible_wrap_moves_only_the_caret() {
    let text = format!("{}\n", "x".repeat(320)).repeat(8);
    with_editor(&text, |view, w, cx| {
        view.set_soft_wrap(true, w, cx);
        let start = view.text().line_start_offset(3);
        view.select(start, start, false, w, cx);
        view.projection.reveal(start, true);
        draw(view, w, 500.);
        let at = view
            .projection
            .frame
            .iter()
            .find(|g| g.first == 3)
            .unwrap()
            .rows[0]
            .source
            .end
            - 1;
        view.select(at, at, false, w, cx);
        draw(view, w, 500.);
        let scroll = view.projection.scroll_y;
        let before = view.projection.bounds(at).unwrap();
        assert!(view.insert_text(None, "xx", w, cx));
        draw(view, w, 500.);
        assert!((view.projection.scroll_y - scroll).abs() < 0.5);
        let after = view.projection.bounds(at + 2).unwrap();
        assert!(after.top() > before.top());
        round_trip(&view.projection, at + 2);
    });
}

fn measure_to(
    view: &mut EditorView,
    w: &mut Window,
    cx: &mut Context<EditorView>,
    line: usize,
) -> usize {
    view.set_soft_wrap(true, w, cx);
    for i in 0..=line {
        let byte = view.text().line_start_offset(i);
        view.select(byte, byte, false, w, cx);
        view.projection.reveal(byte, true);
        draw(view, w, 500.);
    }
    assert!(view.projection.tree.line(view.text(), line).rows >= 4 * line);
    view.text().line_start_offset(line)
}

fn assert_stable_edit(view: &mut EditorView, w: &Window, scroll: f64, resets: usize) {
    draw(view, w, 500.);
    let p = &view.projection;
    assert_eq!(p.tree.resets, resets);
    let caret = p.bounds(view.selection.head_utf8).unwrap();
    assert!(caret.top() >= p.viewport.top() && caret.bottom() <= p.viewport.bottom());
    assert!(
        (p.scroll_y - scroll).abs() < 0.5,
        "scroll {scroll} -> {}",
        p.scroll_y
    );
}

#[test]
fn whole_line_edits_and_history_keep_visible_caret_scroll() {
    let source = format!(
        "{}alpha\n{}",
        format!("{}\n", "x".repeat(300)).repeat(20),
        "tail\n".repeat(20)
    );
    for (removed, inserted) in [(0, "a\nb\n"), ("alpha\n".len(), "")] {
        with_editor(&source, |view, w, cx| {
            let at = measure_to(view, w, cx, 20);
            let scroll = view.projection.scroll_y;
            let resets = view.projection.tree.resets;
            assert!(view.insert_text(Some(at..at + removed), inserted, w, cx));
            assert_stable_edit(view, w, scroll, resets);
            for undo in [true, false] {
                view.history_step(undo, w, cx);
                assert_stable_edit(view, w, scroll, resets);
            }
        });
    }
}

#[test]
fn gutter_digit_transitions_remeasure_only_the_visible_window() {
    for count in [999, 9999] {
        let source = format!(
            "{}{}",
            format!("{}\n", "x".repeat(320)).repeat(41),
            "tail\n".repeat(count - 42)
        );
        with_editor(&source, |view, w, cx| {
            assert_eq!(view.text().lines_len(), count);
            let at = measure_to(view, w, cx, 40);
            let scroll = view.projection.scroll_y;
            let resets = view.projection.tree.resets;
            let before = view.projection.tree.line(view.text(), 11);
            let gutter = view.projection.gutter;
            for step in 0..3 {
                if step == 0 {
                    assert!(view.insert_text(Some(at..at), "\n", w, cx));
                } else {
                    view.history_step(step == 1, w, cx);
                }
                assert_stable_edit(view, w, scroll, resets);
                assert_eq!(view.text().lines_len(), count + usize::from(step != 1));
                assert_eq!(view.projection.tree.line(view.text(), 11), before);
                assert_eq!(view.projection.gutter > gutter, count == 9999 && step != 1);
            }
        });
    }
}

#[test]
fn resize_pins_first_visible_source_row_without_losing_distant_measurements() {
    let source = format!("{}\n", "x".repeat(320)).repeat(60);
    with_editor(&source, |view, w, cx| {
        measure_to(view, w, cx, 40);
        let resets = view.projection.tree.resets;
        let measured = view.projection.tree.line(view.text(), 11);
        let (row, y) = view.projection.rows().next().unwrap();
        let at = row.source.start;
        draw(view, w, 360.);
        assert_eq!(view.projection.tree.resets, resets);
        assert_eq!(view.projection.tree.line(view.text(), 11), measured);
        let anchored = view.projection.bounds(at).unwrap();
        assert!((f32::from(anchored.top() - y)).abs() < 0.5);
    });
}

#[test]
fn paste_scrolls_only_until_the_overflowing_caret_is_fully_visible() {
    let source = format!(
        "{}alpha\n{}",
        format!("{}\n", "x".repeat(300)).repeat(20),
        "tail\n".repeat(20)
    );
    with_editor(&source, |view, w, cx| {
        let at = measure_to(view, w, cx, 20);
        let scroll = view.projection.scroll_y;
        let resets = view.projection.tree.resets;
        assert!(view.insert_text(Some(at..at), &"line\n".repeat(7), w, cx));
        draw(view, w, 500.);
        let p = &view.projection;
        assert!(p.scroll_y > scroll);
        let caret = p.bounds(view.selection.head_utf8).unwrap();
        assert!(f32::from(caret.bottom() - p.viewport.bottom()).abs() < 0.5);
        let revealed = p.scroll_y;
        view.history_step(true, w, cx);
        assert_stable_edit(view, w, revealed, resets);
    });
}
