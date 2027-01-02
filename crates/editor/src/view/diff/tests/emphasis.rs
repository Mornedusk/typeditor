use super::*;

#[test]
fn paints_inline_changes_across_wrapped_cjk_tabs_math_and_bidi_in_both_themes() {
    let shared = "等离子体光谱测量数据".repeat(7);
    let removed = format!("起始：甲\t乙 {shared} 尾端：旧\n公式 $x + 1$\nLatin אבגד Latin\n");
    let added = format!("起始：丙·丁 {shared} 尾端：新\n公式 $x + 2$\nLatin אבזד Latin\n");
    let before = "Unchanged before.\n";
    let source = format!("{before}{added}Unchanged after.\n");
    let anchor = before.len();
    let range = anchor..anchor + added.len();

    let expected_changes = |text: &str, changes: [&str; 4]| {
        changes.map(|change| {
            let start = text.find(change).expect("changed text");
            start..start + change.len()
        })
    };
    let expected_removed = expected_changes(&removed, ["甲\t乙", "旧", "1", "ג"]);
    let expected_added = expected_changes(&added, ["丙·丁", "新", "2", "ז"]);
    // Supply exact ranges so this paint test is independent of the core diff deadline.
    let hunk = AppliedInlineHunk {
        id: 1,
        current_utf8: range.clone(),
        baseline_removed: removed.clone(),
        removed_emphasis: expected_removed.to_vec(),
        added_emphasis: expected_added.to_vec(),
    };

    let (_, mut visual, editor) = mounted(&source);
    visual.simulate_resize(size(px(330.), px(720.)));
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_theme(&Theme::new(mode), cx);
                v.set_soft_wrap(true, w, cx);
                v.set_applied_diff(vec![hunk.clone()], w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            let v = editor.read(cx);
            let colors = [
                v.palette.surfaces.diff_deleted_emphasis,
                v.palette.surfaces.diff_inserted_emphasis,
            ]
            .map(|color| gpui::solid_background(rgb(color)));
            assert_ne!(colors[0], colors[1]);

            let quads = w.painted_quads();
            let scale = w.scale_factor();
            let viewport = v.projection.viewport;
            let rows: Vec<_> = v.projection.rows().collect();
            for (side, (text, expected)) in [
                (&removed, expected_removed.clone()),
                (&added, expected_added.clone()),
            ]
            .into_iter()
            .enumerate()
            {
                let raw = if side == 0 { 0 } else { anchor };
                let marked: Vec<_> = quads
                    .iter()
                    .filter(|quad| quad.background == colors[side])
                    .collect();
                let mut changed_rows = Vec::new();
                let mut touched = [false; 4];
                let mut unchanged = 0;
                let mut changed_tabs = 0;
                for &(row, top) in &rows {
                    match row.kind {
                        RowKind::Deleted(1) if side == 0 => assert_eq!(row.source, anchor..anchor),
                        RowKind::Source
                            if side == 1
                                && row.source.start < range.end
                                && row.source.end > range.start => {}
                        _ => continue,
                    }
                    let mut row_changed = false;
                    for piece in &row.pieces {
                        let local = piece.source.start - raw;
                        let base_x = v.projection.origin_x() + px(piece.x);
                        let mut sample = |byte, x| {
                            let at = point(base_x + x, top + px(row.height * 0.5)).scale(scale);
                            assert!(
                                viewport.scale(scale).contains(&at),
                                "{mode:?}: offscreen sample"
                            );
                            let quad = marked.iter().find(|quad| {
                                quad.bounds.contains(&at) && quad.content_mask.bounds.contains(&at)
                            });
                            if let Some(index) =
                                expected.iter().position(|range| range.contains(&byte))
                            {
                                assert!(
                                    quad.is_some(),
                                    "{mode:?}: missing emphasis at byte {byte}, side {side}"
                                );
                                touched[index] = true;
                                row_changed = true;
                                true
                            } else {
                                assert!(
                                    quad.is_none(),
                                    "{mode:?}: emphasis on equal byte {byte}, side {side}"
                                );
                                unchanged += 1;
                                false
                            }
                        };
                        match &piece.ink {
                            Ink::Text(line, _) => {
                                assert_eq!(
                                    &text[local..piece.source.end - raw],
                                    line.text.as_str()
                                );
                                // Walk glyphs in screen order so the Hebrew sample can catch
                                // highlights drawn between logical endpoints in the wrong run.
                                let mut glyphs =
                                    line.runs.iter().flat_map(|run| &run.glyphs).peekable();
                                while let Some(glyph) = glyphs.next() {
                                    let x = glyph.position.x;
                                    let end =
                                        glyphs.peek().map_or(line.width, |next| next.position.x);
                                    if end > x {
                                        sample(local + glyph.index, x + (end - x) * 0.5);
                                    }
                                }
                            }
                            Ink::Tab => {
                                if sample(local, px(piece.width * 0.5)) {
                                    changed_tabs += 1;
                                }
                            }
                            _ => panic!("reviewed formulas and prose should use raw ink"),
                        }
                    }
                    if row_changed {
                        changed_rows.push((top, top + px(row.height)));
                    }
                }
                assert_eq!(touched, [true; 4]);
                assert!(unchanged > shared.chars().count());
                assert_eq!(
                    changed_rows.len(),
                    4,
                    "changed CJK endpoints wrap onto separate rows"
                );
                assert_eq!(changed_tabs, usize::from(side == 0));
                for quad in marked {
                    assert!(
                        changed_rows.iter().any(|&(top, bottom)| {
                            quad.bounds.top()
                                == w.pixel_snap_point(point(px(0.), top)).scale(scale).y
                                && quad.bounds.bottom()
                                    == w.pixel_snap_point(point(px(0.), bottom)).scale(scale).y
                        }),
                        "{mode:?}: emphasis outside a changed row, side {side}"
                    );
                }
            }
        });
    }
}
