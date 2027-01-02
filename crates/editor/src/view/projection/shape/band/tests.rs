use super::*;
use crate::view::{
    AppliedInlineHunk, BuildId, EditorDocument, EditorView, FileRev, Source,
    projection::{HintCursor, Ink, Row, RowKind, SourceProjection, band_items},
    tests::{hints_at, mounted},
};
use gpui::{AppContext, Bounds, Context, TestAppContext, Window, point, px, size};
use std::fmt::Write;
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

fn deleted_row_text(row: &Row) -> String {
    assert_eq!(row.kind, RowKind::Deleted(7));
    let text: String = row
        .pieces
        .iter()
        .map(|piece| match &piece.ink {
            Ink::Text(line, _) => line.text.as_str(),
            _ => panic!("expected text in deleted row"),
        })
        .collect();
    assert!(!text.is_empty(), "empty deleted row");
    text
}

fn with_wrapped_deletion(
    baseline_removed: String,
    check: impl FnOnce(
        &mut SourceProjection,
        Bounds<gpui::Pixels>,
        &dyn Fn(&mut SourceProjection, Bounds<gpui::Pixels>) -> usize,
    ),
) {
    let (_, mut visual, editor) = mounted("current\nnext");
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.set_soft_wrap(true, w, cx);
            view.set_applied_diff(
                vec![AppliedInlineHunk {
                    id: 7,
                    current_utf8: 0..7,
                    baseline_removed,
                    removed_emphasis: vec![],
                    added_emphasis: vec![],
                }],
                w,
                cx,
            );
            let mut p = std::mem::take(&mut view.projection);
            let font = p.font.clone().expect("mounted font");
            let bounds = view.ide.bounds.expect("mounted bounds");
            check(&mut p, bounds, &|p, bounds| {
                SHAPED_BYTES.set(0);
                p.layout(view, bounds, font.clone(), w);
                SHAPED_BYTES.get()
            });
            view.projection = p;
        });
    });
}

#[test]
fn deleted_geometry_uses_baseline_bytes_across_wraps_and_rebase() {
    let first = "\tX\t界abc אבג z";
    let continuation = "界".repeat(40);
    let baseline = format!("{first}\r\n{continuation}");
    with_wrapped_deletion(baseline.clone(), |p, mut bounds, layout| {
        bounds.size.width = px(275.);
        bounds.size.height = px(720.);
        layout(p, bounds);
        let rows = p.frame[0].review.deleted();
        assert!(rows.len() > 2, "expected wrapped continuation rows");
        let mut offset = 0;
        for row in rows {
            assert_eq!(row.kind, RowKind::Deleted(7));
            assert_eq!(row.source, 0..0);
            let mut x = 0.;
            for piece in &row.pieces {
                assert_eq!(piece.source.start, offset);
                let text = &baseline[piece.source.clone()];
                let expected = match &piece.ink {
                    Ink::Text(line, _) => line.text.as_str(),
                    Ink::Tab => "\t",
                    _ => panic!("unexpected baseline ink"),
                };
                assert_eq!(text, expected);
                assert!((piece.x - x).abs() < 0.01);
                offset = piece.source.end;
                x += piece.width;
            }
            assert!((x - row.width).abs() < 0.01);
            if offset == first.len() {
                offset += "\r\n".len();
            }
        }
        assert_eq!(offset, baseline.len());
        let tab = &rows[0].pieces[0];
        let second_tab = &rows[0].pieces[2];
        assert!(matches!(tab.ink, Ink::Tab) && matches!(second_tab.ink, Ink::Tab));
        let stop = (second_tab.x + second_tab.width) / tab.width;
        assert!(stop >= 2. && (stop - stop.round()).abs() < 0.01);
        let mixed = rows[0].pieces.last().expect("mixed text piece");
        let cell = |text: &str| {
            let start = first.find(text).expect("baseline substring");
            let mut spans = Vec::new();
            mixed.segments(&(start..start + text.len()), |x, width| {
                spans.push((x, width));
            });
            assert_eq!(spans.len(), 1);
            assert!(spans[0].1 > 0.);
            spans[0]
        };
        assert!(cell("界").0 < cell("a").0);
        let Ink::Text(line, _) = &mixed.ink else {
            panic!("expected mixed-direction text");
        };
        // The test platform shapes in logical order. Rendered segments must
        // follow the backend's physical glyph offsets, including on RTL backends.
        let mut hebrew = ["א", "ב", "ג"].map(|ch| {
            let offset = line.text.find(ch).expect("Hebrew glyph source");
            let glyph = line
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter())
                .find(|glyph| glyph.index == offset)
                .expect("shaped Hebrew glyph");
            let (x, width) = cell(ch);
            assert!((x - (mixed.x + f32::from(glyph.position.x))).abs() < 0.01);
            (x, width)
        });
        hebrew.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in hebrew.windows(2) {
            assert!(pair[0].0 + pair[0].1 <= pair[1].0 + 0.01);
        }

        let ranges: Vec<_> = rows
            .iter()
            .flat_map(|r| r.pieces.iter().map(|p| p.source.clone()))
            .collect();
        let group = &mut p.frame[0];
        group.review.rebase(19, 2);
        let rows = group.review.deleted();
        assert_eq!(
            rows.iter()
                .flat_map(|r| r.pieces.iter().map(|p| p.source.clone()))
                .collect::<Vec<_>>(),
            ranges,
        );
        for row in rows {
            assert_eq!(row.source, 19..19);
            assert_eq!(row.lines, 2..3);
            assert_eq!(row.hit(row.width * 0.5, row.baseline), 19);
        }
        let action = &group.review.actions()[0];
        assert_eq!(action.kind, RowKind::Actions(7));
        assert_eq!(action.height, 28.);
        assert_eq!(action.source, 26..26);
    });
}

#[test]
fn applied_review_hides_only_strictly_interior_hints_outside_ime() {
    let (_, mut visual, editor) = mounted("abcdefghijkl");
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            let ranges = [2..5, 5..8, 10..10];
            view.set_applied_diff(
                ranges
                    .into_iter()
                    .enumerate()
                    .map(|(i, current_utf8)| AppliedInlineHunk {
                        id: i as u64 + 1,
                        current_utf8,
                        baseline_removed: "old".into(),
                        removed_emphasis: vec![],
                        added_emphasis: vec![],
                    })
                    .collect(),
                w,
                cx,
            );
            let positions = [1, 2, 3, 5, 7, 8, 9, 10, 11];
            hints_at(view, &positions, &[], cx);
            let projected = |view: &EditorView| {
                band_items(view, &HintCursor::default(), &(0..12), &[])
                    .iter()
                    .map(|hint| hint.source.start)
                    .collect::<Vec<_>>()
            };
            assert_eq!(projected(view), [1, 2, 5, 8, 9, 10, 11]);
            view.ime.composing = true;
            assert_eq!(projected(view), positions);
            view.ime.composing = false;
        });
    });
}

#[test]
fn wrapped_deletion_shapes_eagerly_at_exact_byte_budget_only() {
    const BUDGET: usize = 16 * 1024;
    const PREFIX_LINES: usize = 64;
    let mut baseline = String::new();
    for index in 0..PREFIX_LINES {
        writeln!(baseline, "记录 {index:02}").expect("write numbered line");
    }
    for index in 0..512 {
        write!(
            baseline,
            "Sample {index:03} records the spectral response. "
        )
        .expect("write paragraph");
    }
    for len in [BUDGET, BUDGET + 1] {
        with_wrapped_deletion(baseline[..len].to_owned(), |p, bounds, layout| {
            let shaped = layout(p, bounds);
            if len == BUDGET {
                assert!(shaped >= BUDGET - PREFIX_LINES, "eager: {shaped} bytes");
            } else {
                assert!((1..BUDGET / 2).contains(&shaped), "window: {shaped} bytes");
            }
            let rows: Vec<_> = p.rows().map(|(row, _)| deleted_row_text(row)).collect();
            assert!((20..=30).contains(&rows.len()), "{} rows", rows.len());
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(row, &format!("记录 {index:02}"));
            }
        });
    }
}

#[test]
fn long_mixed_wrapped_deletion_keeps_overlapping_rows_and_tail() {
    const SCROLL_ROWS: usize = 4;
    const TAIL: &str = "光谱校准完成 [END]";
    let mut baseline = String::new();
    for index in 0..4_000 {
        write!(baseline, "{index:04} 山川与湖泊，光谱变化 iil cafe\u{301} ")
            .expect("write mixed text");
    }
    baseline.push_str(TAIL);
    with_wrapped_deletion(baseline, |p, mut bounds, layout| {
        bounds.size.width = px(540.);
        let visible = |p: &SourceProjection| {
            p.rows()
                .map(|(row, _)| deleted_row_text(row))
                .collect::<Vec<_>>()
        };
        let bytes = layout(p, bounds);
        assert!((1..32 * 1024).contains(&bytes), "top: {bytes} bytes");
        assert_eq!(p.scroll_y, 0.);
        let before = visible(p);
        assert!((20..=30).contains(&before.len()), "{} rows", before.len());
        assert!(before[0].starts_with("0000 山川与湖泊"));

        let step = p.rows().next().expect("top row").0.height;
        p.scroll(0., SCROLL_ROWS as f32 * step);
        let bytes = layout(p, bounds);
        assert!(bytes < 32 * 1024, "scroll: {bytes} bytes");
        let after = visible(p);
        assert_eq!(after.len(), before.len());
        assert_eq!(before[SCROLL_ROWS..], after[..before.len() - SCROLL_ROWS]);

        p.scrub(1.);
        let bytes = layout(p, bounds);
        assert!(bytes < 32 * 1024, "bottom: {bytes} bytes");
        let tail: String = p
            .rows()
            .take_while(|(row, _)| row.kind == RowKind::Deleted(7))
            .map(|(row, _)| deleted_row_text(row))
            .collect();
        assert!(tail.ends_with(TAIL), "expected the full deletion suffix");
    });
}

#[test]
fn wrapped_deletion_walks_every_row_and_scrubs_to_exact_suffix() {
    use DeletionTraversal::{Bottom, Middle, Page, Rows};

    let mut baseline = "光谱测量数据与重复实验结果。".repeat(110);
    for i in 0..215 {
        write!(baseline, "第{i:04}次实验的光谱测量数据与重复实验结果。")
            .expect("write numbered record");
    }
    baseline.push_str("末尾终章。");
    assert_eq!(baseline.len(), 17_750);
    check_wrapped_deletion_walks(&baseline, &[Rows(1), Rows(4), Page, Middle, Bottom]);

    const MIXED_BYTES: usize = 65_536;
    const ASCII_PREFIX_BYTES: usize = 5 * 1024;
    const ASCII_SUFFIX_BYTES: usize = 2 * 1024;
    const MIXED_END: &str = "MIXED-END";
    let mut mixed = "W".repeat(ASCII_PREFIX_BYTES);
    mixed.push_str(&"光".repeat((MIXED_BYTES - ASCII_PREFIX_BYTES - ASCII_SUFFIX_BYTES) / 3));
    mixed.push_str(&"z".repeat(MIXED_BYTES - mixed.len() - MIXED_END.len()));
    mixed.push_str(MIXED_END);
    assert_eq!(mixed.len(), MIXED_BYTES);
    check_wrapped_deletion_walks(&mixed, &[Page, Middle, Bottom]);
    check_wrapped_deletion_walks(&"光".repeat(300_000), &[Page, Bottom]);
}

#[derive(Clone, Copy, Debug)]
enum DeletionTraversal {
    Rows(usize),
    Page,
    Middle,
    Bottom,
}

fn check_wrapped_deletion_walks(baseline: &str, traversals: &[DeletionTraversal]) {
    use DeletionTraversal::{Bottom, Middle, Page, Rows};

    let expected_tail = [
        (RowKind::Source, 0..1),
        (RowKind::Actions(7), 0..1),
        (RowKind::Source, 1..2),
    ];
    let visible = |p: &SourceProjection, step: f64| {
        let mut rows = p.rows().peekable();
        let mut bottom = rows.peek().expect("visible rows").1;
        assert!(bottom <= p.viewport.top() + px(0.01), "gap at viewport top");
        let mut deleted = Vec::new();
        let mut tail = 0;
        for (row, top) in rows {
            assert!((f32::from(top - bottom)).abs() < 0.01, "row gap or overlap");
            assert!(row.height > 0.);
            bottom = top + px(row.height);
            if row.kind == RowKind::Deleted(7) {
                assert_eq!(tail, 0, "deletion after source or actions");
                assert!(row.width > 0.);
                let index = (row.top / step).round() as usize;
                assert!(
                    (row.top - index as f64 * step).abs() < 0.01,
                    "misaligned deleted row at {}",
                    row.top
                );
                deleted.push((index, deleted_row_text(row)));
            } else {
                if row.kind == RowKind::Source {
                    assert!(row.width > 0., "blank source row");
                }
                assert_eq!(
                    expected_tail.get(tail),
                    Some(&(row.kind, row.lines.clone())),
                    "misordered tail row {tail}"
                );
                tail += 1;
            }
        }
        assert!(
            bottom >= p.viewport.bottom() - px(0.01),
            "gap at viewport bottom"
        );
        assert!(!deleted.is_empty(), "no visible deleted rows");
        assert!(
            deleted.windows(2).all(|rows| rows[0].0 + 1 == rows[1].0),
            "visible deleted row indices are not consecutive"
        );
        (deleted, tail)
    };

    let mut walked_rows = None;
    for &traversal in traversals {
        with_wrapped_deletion(baseline.to_owned(), |p, bounds, layout| {
            let initial_bytes = layout(p, bounds);
            assert_eq!(p.scroll_y, 0.);
            let row_height = p.rows().next().expect("top row").0.height;
            let step = f64::from(row_height);
            let mut peak_bytes = initial_bytes;
            let step_rows = match traversal {
                Rows(rows) => rows,
                Middle => {
                    p.scrub(0.7);
                    peak_bytes = peak_bytes.max(layout(p, bounds));
                    assert!(p.scroll_y >= f64::from(p.viewport.size.height));
                    assert!(p.scroll_y < p.max_scroll());
                    4
                }
                Bottom => {
                    p.scrub(1.);
                    peak_bytes = peak_bytes.max(layout(p, bounds));
                    assert_eq!(p.scroll_y, p.max_scroll());
                    1
                }
                Page => (f32::from(p.viewport.size.height) / row_height) as usize,
            };
            assert!(step_rows > 0);
            let mut frame = visible(p, step);
            let first = frame.0[0].0;
            let mut seen = Vec::<String>::new();
            let mut tail_row_count = None;
            // Each wrapped row consumes at least one character. Allow a final
            // clamped step to show the source and review controls.
            let max_steps = baseline.chars().count().div_ceil(step_rows) + 1;
            let mut advances = 0;
            loop {
                if matches!(traversal, Middle) && advances > 0 {
                    assert!(
                        frame.0[0].0 < first + seen.len(),
                        "middle walk lost overlap"
                    );
                }
                for (index, text) in &frame.0 {
                    let relative = index
                        .checked_sub(first)
                        .expect("walk moved before first row");
                    if let Some(previous) = seen.get(relative) {
                        assert!(previous == text, "{traversal:?}: row {index} changed");
                    } else {
                        assert_eq!(relative, seen.len(), "{traversal:?}: skipped row {index}");
                        seen.push(text.clone());
                    }
                }
                if frame.1 > 0 {
                    tail_row_count.get_or_insert(seen.len());
                }
                if p.scroll_y == p.max_scroll() {
                    break;
                }
                assert!(
                    advances < max_steps,
                    "stride {step_rows}: did not reach bottom"
                );
                let before = p.scroll_y;
                p.scroll(0., row_height * step_rows as f32);
                peak_bytes = peak_bytes.max(layout(p, bounds));
                assert!(
                    p.scroll_y > before,
                    "stride {step_rows}: stalled at {before}"
                );
                advances += 1;
                frame = visible(p, step);
            }
            let text = seen.concat();
            if matches!(traversal, Rows(_) | Page) {
                assert_eq!(first, 0);
                assert!(
                    text == baseline,
                    "{traversal:?}: incorrect complete deletion"
                );
                assert_eq!(*walked_rows.get_or_insert(seen.len()), seen.len());
            } else {
                assert!(
                    first > 0,
                    "{traversal:?}: expected to start within deletion"
                );
                assert!(
                    baseline.ends_with(&text),
                    "{traversal:?}: incorrect EOF suffix"
                );
            }
            assert_eq!(
                tail_row_count,
                Some(seen.len()),
                "{traversal:?}: premature tail"
            );
            assert_eq!(frame.1, expected_tail.len(), "incomplete bottom tail");
            let end = p.scroll_y;
            layout(p, bounds);
            assert_eq!(p.scroll_y, end);
            assert_eq!(p.scroll_y, p.max_scroll());
            assert!(visible(p, step) == frame, "bottom changed on repaint");
            eprintln!(
                "{}-byte deletion, {traversal:?}, stride {step_rows}: {} rows, initial {initial_bytes} shaped bytes, peak {peak_bytes}",
                baseline.len(),
                seen.len(),
            );
        });
    }
}

#[test]
fn wrapped_deletion_keeps_cjk_and_combining_rows_stable_at_bottom() {
    const FLAGS: &str = "🇨🇦🇯🇵";
    let marks = "\u{300}\u{301}\u{302}\u{308}";
    let combining: String = ['a', 'e', 'i', 'o', 'u']
        .into_iter()
        .flat_map(|base| std::iter::once(base).chain(marks.chars()))
        .collect();
    let cjk = ("山川湖泊记录光谱变化", "末尾终章".to_owned(), true);
    let dense = (combining.as_str(), format!("z{marks}"), false);
    let flags = (FLAGS, "🇬🇧".to_owned(), false);
    for (pattern, tail, check_budget) in [cjk, dense, flags] {
        let baseline = pattern.repeat(8_192) + &tail;
        with_wrapped_deletion(baseline.clone(), |p, bounds, layout| {
            layout(p, bounds);
            let step = f64::from(p.rows().next().expect("top row").0.height);
            let end = p.max_scroll();
            assert!(end > 4. * step);
            let visible_suffix = |p: &SourceProjection| {
                let mut visible = p.rows().peekable();
                let mut bottom = visible.peek().expect("visible rows").1;
                assert!(bottom <= p.viewport.top() + px(0.01), "top gap");
                let mut rows = Vec::new();
                for (row, top) in visible {
                    bottom = top + px(row.height);
                    if row.kind == RowKind::Deleted(7) {
                        let text = deleted_row_text(row);
                        if pattern == FLAGS {
                            assert!(
                                text.graphemes(true)
                                    .all(|flag| matches!(flag, "🇨🇦" | "🇯🇵" | "🇬🇧")),
                                "split flag in deleted row: {text:?}"
                            );
                        }
                        rows.push((row.top, text));
                    }
                }
                let (scroll, height) = p.scroll_metrics();
                let content_end = p.viewport.top() + px((height - scroll) as f32);
                assert!(
                    bottom + px(0.01) >= p.viewport.bottom().min(content_end),
                    "bottom gap"
                );
                let suffix: String = rows.iter().map(|(_, text)| text.as_str()).collect();
                assert!(suffix.ends_with(&tail) && baseline.ends_with(&suffix));
                rows
            };
            p.scrub(1. - 4. * step / end);
            let bytes_before = layout(p, bounds);
            let before = visible_suffix(p);
            p.scrub(1.);
            let bytes_after = layout(p, bounds);
            let after = visible_suffix(p);
            if check_budget {
                assert!(bytes_before.max(bytes_after) < 32 * 1024);
            }
            let mut shared = 0;
            for (top, text) in &after {
                if let Some((_, earlier)) = before.iter().find(|(y, _)| y == top) {
                    assert_eq!(earlier, text, "deleted row at {top}");
                    shared += 1;
                }
            }
            assert!(shared > 1, "expected overlapping deleted rows");
        });
    }
}

#[test]
fn wrapped_deletion_scrubs_past_tabs_into_wide_text_without_gaps() {
    let mut baseline = "\t".repeat(5_000);
    baseline.push_str(&"山川湖泊，记录光谱变化。".repeat(29_999));
    baseline.push_str("山川湖泊记录光谱末尾");

    with_wrapped_deletion(baseline, |p, bounds, layout| {
        for progress in [0., 0.5, 1.] {
            if progress > 0. {
                p.scrub(progress);
            }
            let bytes = layout(p, bounds);
            assert!(bytes < 32 * 1024, "scrub {progress}: {bytes} bytes");
            if progress == 0. {
                assert_eq!(p.scroll_y, 0.);
            }

            let mut rows = p.rows().peekable();
            let mut bottom = rows.peek().expect("visible rows").1;
            assert!(bottom <= p.viewport.top(), "scrub {progress}: top gap");
            let mut last_deleted = None;
            for (row, top) in rows {
                assert!(
                    (f32::from(top - bottom)).abs() < 0.01,
                    "scrub {progress}: row gap"
                );
                bottom = top + px(row.height);
                if progress == 0. {
                    assert_eq!(row.kind, RowKind::Deleted(7));
                }
                if row.kind != RowKind::Deleted(7) {
                    continue;
                }
                assert!(
                    row.width > 0. && px(row.width) <= p.viewport.size.width,
                    "scrub {progress}: row width {}",
                    row.width
                );
                if progress == 0. {
                    let first_tab = row.pieces.first().expect("initial tab row has ink");
                    assert!(
                        row.pieces
                            .iter()
                            .all(|piece| { matches!(&piece.ink, Ink::Tab) && piece.width > 0. })
                    );
                    let max_tabs =
                        (f32::from(p.viewport.size.width) / first_tab.width).ceil() as usize;
                    assert!(
                        row.pieces.len() <= max_tabs,
                        "initial row has {} tabs, expected at most {max_tabs}",
                        row.pieces.len()
                    );
                } else {
                    assert!(
                        row.pieces.iter().any(|piece| {
                            matches!(&piece.ink, Ink::Text(line, _) if !line.text.is_empty())
                        }),
                        "scrub {progress}: row has no text ink"
                    );
                }
                last_deleted = Some(row);
            }
            assert!(
                bottom >= p.viewport.bottom() - px(0.01),
                "scrub {progress}: bottom gap"
            );
            let last = last_deleted.expect("visible deleted rows");
            if progress == 1. {
                let ink: String = last
                    .pieces
                    .iter()
                    .filter_map(|piece| match &piece.ink {
                        Ink::Text(line, _) => Some(line.text.as_str()),
                        _ => None,
                    })
                    .collect();
                assert!(ink.ends_with("末尾"), "last visible deleted row: {ink:?}");
            }
        }
    });
}

#[test]
fn wrapped_deletion_tail_is_complete_on_reveal_and_cold_scrub() {
    let paragraph = format!("开头{}末尾", "山川湖泊记录光谱变化".repeat(28));
    let mut baseline = String::new();
    for index in 0..4_000 {
        writeln!(baseline, "baseline{index:04}").expect("write numbered line");
    }
    baseline.push_str(&paragraph);

    for seek in ["reveal", "scrub"] {
        with_wrapped_deletion(baseline.clone(), |p, bounds, layout| {
            let bytes = layout(p, bounds);
            assert!(bytes < 32 * 1024, "initial: {bytes} bytes");
            assert_eq!(p.scroll_y, 0.);
            if seek == "reveal" {
                p.reveal(0, false);
            } else {
                p.scrub(1.);
            }
            let bytes = layout(p, bounds);
            assert!(bytes < 32 * 1024, "{seek}: {bytes} bytes");

            let mut text = String::new();
            let mut wrapped_rows = 0;
            let mut rows = p.rows().peekable();
            let mut bottom = rows.peek().expect("visible tail rows").1;
            assert!(bottom <= p.viewport.top(), "{seek}: blank above tail");
            for (row, top) in rows {
                assert!((f32::from(top - bottom)).abs() < 0.01, "{seek}: row gap");
                bottom = top + px(row.height);
                if row.kind == RowKind::Source {
                    assert_eq!(row.lines, 0..1, "{seek}: source after deletion");
                    assert_eq!(text, paragraph, "{seek}: wrapped tail");
                    assert!(wrapped_rows > 1, "{seek}: paragraph must wrap");
                    return;
                }
                let fragment = deleted_row_text(row);
                if fragment.is_ascii() {
                    assert!(text.is_empty(), "{seek}: numbered line inside tail");
                } else {
                    assert!(top >= p.viewport.top(), "{seek}: clipped paragraph");
                    text.push_str(&fragment);
                    wrapped_rows += 1;
                }
            }
            panic!("{seek}: missing source after deletion");
        });
    }
}

#[test]
fn half_megabyte_deleted_baseline_shapes_bounded_views_at_both_widths() {
    const HALF: usize = 20_000;
    let paragraph = format!("开头{}末尾OK", "光谱数据 Typst 15 ".repeat(34));
    let mut baseline = String::with_capacity(560_763);
    for index in 0..2 * HALF {
        if index == HALF {
            writeln!(baseline, "{paragraph}").expect("write paragraph");
        }
        writeln!(baseline, "baseline{index:05}").expect("write numbered line");
    }
    assert_eq!(baseline.len(), 560_763);
    assert_eq!(baseline.lines().count(), 40_001);

    with_wrapped_deletion(baseline, |p, bounds, layout| {
        let check_budget = |bytes, phase| {
            eprintln!("560,763-byte deletion, {phase}: shaped {bytes} bytes");
            assert!((1..=2 * 1024).contains(&bytes), "{phase}: {bytes} bytes");
        };
        let check_top = |p: &SourceProjection| {
            assert_eq!(p.scroll_y, 0.);
            let mut bottom = p.viewport.top();
            let mut count = 0;
            for (index, (row, top)) in p.rows().enumerate() {
                assert_eq!(row.kind, RowKind::Deleted(7));
                assert!((f32::from(top - bottom)).abs() < 0.01);
                assert_eq!(deleted_row_text(row), format!("baseline{index:05}"));
                bottom = top + px(row.height);
                count += 1;
            }
            assert!((20..=30).contains(&count), "{count} visible rows");
            assert!(bottom >= p.viewport.bottom());
        };

        check_budget(layout(p, bounds), "initial");
        check_top(p);
        let width = p.viewport.size.width;
        let narrower = Bounds::new(
            bounds.origin,
            size(bounds.size.width * 0.65, bounds.size.height),
        );
        check_budget(layout(p, narrower), "resize");
        assert!(p.viewport.size.width < width);
        check_top(p);

        let step = p.rows().next().expect("top row").0.height;
        p.scroll(0., (HALF - 1) as f32 * step);
        layout(p, narrower);
        let mut text = String::new();
        let mut wrapped_rows = 0;
        let mut bottom = p.viewport.top();
        let mut rows = p.rows();
        let (before, top) = rows.next().expect("row just before the paragraph");
        assert_eq!(deleted_row_text(before), "baseline19999");
        assert!((f32::from(top - bottom)).abs() < 0.01);
        bottom = top + px(before.height);
        loop {
            let (row, top) = rows.next().expect("paragraph and the following line");
            assert_eq!(row.kind, RowKind::Deleted(7));
            assert!((f32::from(top - bottom)).abs() < 0.01);
            assert!(row.width > 0. && px(row.width) <= p.viewport.size.width);
            bottom = top + px(row.height);
            let fragment = deleted_row_text(row);
            if fragment == "baseline20000" {
                assert!(bottom <= p.viewport.bottom());
                break;
            }
            assert!(!fragment.is_empty());
            text.push_str(&fragment);
            wrapped_rows += 1;
        }
        assert_eq!(text, paragraph);
        assert!(wrapped_rows > 1);
        drop(rows);

        p.scrub(1.);
        layout(p, narrower);
        let mut rows = p.rows().peekable();
        let mut last = rows.next().expect("visible deleted rows at the bottom");
        while rows
            .peek()
            .is_some_and(|(row, _)| row.kind == RowKind::Deleted(7))
        {
            last = rows.next().expect("next deleted row");
        }
        assert_eq!(last.0.kind, RowKind::Deleted(7));
        assert_eq!(deleted_row_text(last.0), "baseline39999");
        let (current, top) = rows.next().expect("source before actions");
        assert_eq!(
            (current.kind, current.lines.clone()),
            (RowKind::Source, 0..1)
        );
        assert_eq!(top, last.1 + px(last.0.height));
        let (action, top) = rows.next().expect("review actions");
        assert_eq!(action.kind, RowKind::Actions(7));
        let (next, next_top) = rows.next().expect("source after actions");
        assert_eq!((next.kind, next.lines.clone()), (RowKind::Source, 1..2));
        assert_eq!(next_top, top + px(action.height));
        assert_eq!(rows.count(), 0);
    });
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
                    removed_emphasis: vec![],
                    added_emphasis: vec![],
                }],
                w,
                cx,
            );
            let mut p = std::mem::take(&mut view.projection);
            let font = p.font.clone().expect("mounted font");
            let bounds = view.ide.bounds.expect("mounted bounds");
            SHAPED_BYTES.set(0);
            p.layout(view, bounds, font.clone(), w);
            let bytes = SHAPED_BYTES.get();
            eprintln!(
                "300,000-CJK deletion, initial (soft_wrap={soft_wrap}): shaped {bytes} bytes"
            );
            assert!(bytes > 0 && bytes < 32 * 1024, "initial: {bytes} bytes");
            assert_eq!(p.scroll_y, 0.);
            assert!(p.rows().all(|(r, _)| r.kind == RowKind::Deleted(7)));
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
            assert!(row.kind == RowKind::Deleted(7));
            assert!(row.width > 100.);
            let first_piece = &row.pieces[0];
            assert_eq!(first_piece.source.start, "old\n".len() * half);
            assert_eq!(first_piece.source.len() % "界".len(), 0);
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
                assert_eq!(row.kind, RowKind::Deleted(7));
                assert!(row.width > 100.);
                let first_piece = &row.pieces[0];
                let start = first_piece.source.start - "old\n".len() * half;
                assert!(start > 0 && start < "界".len() * 300_000);
                assert_eq!(start % "界".len(), 0);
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
            assert_eq!(action.0.height, 28.);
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
            assert!(p.rows().all(|(r, _)| r.kind == RowKind::Deleted(7)));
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
                        removed_emphasis: vec![],
                        added_emphasis: vec![],
                    },
                    AppliedInlineHunk {
                        id: 2,
                        current_utf8: next..next,
                        baseline_removed: "\n".into(),
                        removed_emphasis: vec![],
                        added_emphasis: vec![],
                    },
                    AppliedInlineHunk {
                        id: 3,
                        current_utf8: end..end,
                        baseline_removed: "last".into(),
                        removed_emphasis: vec![],
                        added_emphasis: vec![],
                    },
                ],
                w,
                cx,
            );
            let mut p = std::mem::take(&mut view.projection);
            p.layout(view, bounds, font, w);
            assert!(p.joined.is_empty());
            assert!(p.frame[1].rows.len() > 2);
            for (line, id) in [(1, 1), (2, 2), (5, 3)] {
                let g = &p.frame[line];
                assert_eq!(g.review.deleted().len(), 1);
                assert_eq!(g.review.actions().len(), 1);
                let deleted = &g.review.deleted()[0];
                let action = &g.review.actions()[0];
                let source = &g.rows;
                let source_end = source.last().expect("source after deletion");
                assert_eq!(deleted.kind, RowKind::Deleted(id));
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
