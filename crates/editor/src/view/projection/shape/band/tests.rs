use super::*;
use crate::view::{
    BuildId, EditorDocument, EditorView, FileRev, Source, projection::SourceProjection,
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
        let retained = Rc::as_ptr(&view.projection.frame[2]);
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
            assert_eq!(Rc::as_ptr(group), retained);
            assert_eq!(group.band, start..start + 5);
            assert_eq!(group.rows[0].lines, line..line + 1);
            assert_eq!(group.rows[0].source, start..start + 5);
            assert_eq!(group.rows[0].pieces[0].source, start..start + 5);
            draw(view, w, 500.);
            assert_eq!(Rc::as_ptr(&view.projection.frame[line]), retained);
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
