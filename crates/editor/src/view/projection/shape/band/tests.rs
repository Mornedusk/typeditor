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
