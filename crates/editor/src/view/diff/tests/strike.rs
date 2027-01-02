use super::*;
use crate::view::{ConcealmentConfig, MathConcealMode};

const BEFORE: &str = "Unchanged before.\n";
const AFTER: &str = "Unchanged after.\n";
const REPLACEMENT: &str = "#let updated = 1\nUpdated source.\n";

#[derive(Clone, Copy, Debug)]
enum ReviewKind {
    Applied,
    Proposed,
}

struct Fixture<'a> {
    name: &'a str,
    deleted: &'a str,
    long_lines: &'a [usize],
    replacement: &'a str,
}

fn check_painted_rows(
    w: &Window,
    v: &EditorView,
    fixture: &Fixture<'_>,
    kind: ReviewKind,
    wrap: bool,
    case: &str,
) {
    let expected_lines: Vec<_> = fixture.deleted.lines().collect();
    let mut counts = vec![0; expected_lines.len()];
    let mut strikes = Vec::new();
    let mut line_index = 0;
    let mut offset = 0;
    let mut interior_tabs = 0;
    let mut blank_rows = 0;
    let mut rtl_strikes = 0;
    let viewport = v.projection.viewport;
    let origin = v.projection.origin_x();

    for (row, top) in v.projection.rows() {
        match kind {
            ReviewKind::Applied if row.kind == RowKind::Deleted => {}
            ReviewKind::Proposed
                if row.kind == RowKind::Source
                    && (1..=expected_lines.len()).contains(&row.lines.start) =>
            {
                assert_eq!(row.lines, line_index + 1..line_index + 2, "{case}");
            }
            _ => continue,
        }

        assert!(top >= viewport.top() && top + px(row.height) <= viewport.bottom());
        let expected = expected_lines
            .get(line_index)
            .expect("extra deleted visual row");
        let mut fragment = String::new();
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut tabs = Vec::new();
        for piece in &row.pieces {
            let text = match &piece.ink {
                Ink::Text(line, _) => {
                    if wrap || matches!(kind, ReviewKind::Proposed) {
                        assert!(!line.text.contains('\t'), "expected separate tab ink");
                    }
                    line.text.as_str()
                }
                Ink::Tab => {
                    assert!(piece.width > 0.);
                    tabs.push(piece.x..piece.x + piece.width);
                    "\t"
                }
                _ => panic!("{case}: deleted visual row should contain only raw text and tabs"),
            };
            if matches!(kind, ReviewKind::Proposed) {
                assert_eq!(v.committed.slice(piece.source.clone()).to_string(), text);
            }
            fragment.push_str(text);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ink::Text(line, _) = &piece.ink else {
                unreachable!("nonblank piece has shaped text");
            };
            // A whole shaped run spans its full width even when its logical
            // byte endpoints are reversed or split by a directional boundary.
            let (a, b) = if trimmed == text {
                (0., f32::from(line.width))
            } else {
                let start = text.len() - text.trim_start().len();
                let end = text.trim_end().len();
                (
                    f32::from(line.x_for_index(start)),
                    f32::from(line.x_for_index(end)),
                )
            };
            assert!(b > a && a >= 0. && px(b) <= line.width);
            left = left.min(piece.x + a);
            right = right.max(piece.x + b);
        }

        assert!(
            expected[offset..].starts_with(&fragment),
            "{case}: line {line_index} at byte {offset}: {fragment:?} in {expected:?}"
        );
        assert!(!fragment.is_empty() || expected.is_empty());
        counts[line_index] += 1;
        offset += fragment.len();
        if offset == expected.len() {
            line_index += 1;
            offset = 0;
        }

        if fragment.trim().is_empty() {
            blank_rows += 1;
            continue;
        }
        assert!(0. <= left && left < right && right <= row.width + 0.01);
        interior_tabs += tabs
            .iter()
            .filter(|tab| left < tab.start && tab.end < right)
            .count();
        let y = top + px(row.baseline) - px(v.palette.metrics.editor_font_size) * 0.33;
        let strike = Bounds::new(point(origin + px(left), y), size(px(right - left), px(1.)));
        assert!(strike.top() >= top && strike.bottom() <= top + px(row.height));
        assert!(strike.left() < viewport.right() && strike.right() > viewport.left());
        if fragment == "שלוםעולם" {
            assert!(strike.left() >= viewport.left() && strike.right() <= viewport.right());
            rtl_strikes += 1;
        }
        strikes.push(strike);
    }

    assert_eq!(
        line_index,
        expected_lines.len(),
        "{case}: all deleted source lines represented"
    );
    assert!(!strikes.is_empty());
    assert!(
        strikes
            .windows(2)
            .all(|pair| pair[0].bottom() <= pair[1].top())
    );
    for &line in fixture.long_lines {
        assert_eq!(
            counts[line] > 1,
            wrap,
            "{case}: expected wrap at line {line}"
        );
    }
    if !wrap {
        assert!(counts.into_iter().all(|rows| rows == 1));
    }
    if (wrap || matches!(kind, ReviewKind::Proposed))
        && expected_lines.iter().any(|line| line.trim().contains('\t'))
    {
        assert!(
            interior_tabs > 0,
            "a strike must cover an entire interior tab"
        );
    }
    if fixture.deleted.contains("\n\n") {
        assert_eq!(blank_rows, 2, "empty line and tab-only line");
        assert_eq!(rtl_strikes, 1, "visible pure RTL strike");
    }
    assert_review_strikes(w, v, &strikes, case);
}

#[test]
fn raw_review_strikes_cover_wrapped_math_tabs_typst_and_bidi() {
    let equation = "a + b + c + d + e + f + g + h + i + j + k + l + m + n + o + p + q + r";
    let aligned = format!(
        "$\n  x\t&= {equation} \\\n  x\t&= {equation} \\\n  y\t&= integral_0^1 x dif x + sum_(i=1)^n i/2\n$\n"
    );
    let cjk = "螺旋波等离子体模式转化与光谱测量数据分析".repeat(3);
    let prose = format!("  {cjk} $E -> H$  \n\n\t\nשלוםעולם\nשלום CJK 甲乙 Latin\n");
    let fixtures = [
        Fixture {
            name: "cases and matrix",
            deleted: "$\n  cases(\n    x\t& \"when positive\",  \n    -x\t& \"otherwise\",\n  ) = mat(\n    1,\t2;\n    3,\t4,\n  )\n$\n",
            long_lines: &[],
            replacement: "$ cases(x, -x) = mat(1, 0; 0, 1) $\n",
        },
        Fixture {
            name: "repeated aligned rows, integral, sum and fraction",
            deleted: &aligned,
            long_lines: &[1, 2],
            replacement: REPLACEMENT,
        },
        Fixture {
            name: "CJK, inline math, blank lines and bidirectional text",
            deleted: &prose,
            long_lines: &[0],
            replacement: REPLACEMENT,
        },
        Fixture {
            name: "bindings, show rules, macros, figures and tables",
            deleted: "#let cell(x) = [#strong(x)]\n#show heading: it => emph(it.body)\n#table(columns: 2,\tcell[甲], cell[Beta])\n#figure(\n  table(columns: 2,\tcell[甲], cell[Beta]),\n  caption: [Results],\n)\n",
            long_lines: &[],
            replacement: REPLACEMENT,
        },
    ];

    for fixture in &fixtures {
        for kind in [ReviewKind::Applied, ReviewKind::Proposed] {
            let original = format!("{BEFORE}{}{AFTER}", fixture.deleted);
            assert!(
                typst_syntax::parse(&original)
                    .errors_and_warnings()
                    .0
                    .is_empty(),
                "{original}"
            );
            // Cover replacement and pure deletion for each review kind.
            for replacement in [fixture.replacement, ""] {
                let modified = format!("{BEFORE}{replacement}{AFTER}");
                assert!(
                    typst_syntax::parse(&modified)
                        .errors_and_warnings()
                        .0
                        .is_empty(),
                    "{modified}"
                );
                let source = match kind {
                    ReviewKind::Applied => &modified,
                    ReviewKind::Proposed => &original,
                };
                let (_app, mut visual, editor) = mounted(source);

                for (theme, math_mode, wrap, on_change) in [
                    (ThemeMode::Dark, MathConcealMode::All, true, false),
                    (ThemeMode::Light, MathConcealMode::All, true, true),
                    (ThemeMode::Light, MathConcealMode::DisplayOnly, true, false),
                    (ThemeMode::Dark, MathConcealMode::DisplayOnly, true, true),
                    (ThemeMode::Dark, MathConcealMode::All, false, false),
                    (ThemeMode::Light, MathConcealMode::All, false, true),
                    (ThemeMode::Light, MathConcealMode::DisplayOnly, false, false),
                    (ThemeMode::Dark, MathConcealMode::DisplayOnly, false, true),
                ] {
                    // Keep the long source band fully visible with wrapping off.
                    let viewport = size(px(if wrap { 450. } else { 1200. }), px(650.));
                    if visual.update(|w, _| w.viewport_size()) != viewport {
                        visual.simulate_resize(viewport);
                        visual.run_until_parked();
                    }
                    let start = BEFORE.len();
                    let case = format!(
                        "{}: {kind:?}, {theme:?}, {math_mode:?}, wrap={wrap}, on_change={on_change}, replacement={}",
                        fixture.name,
                        !replacement.is_empty()
                    );
                    let cursor = if on_change {
                        start
                            + usize::from(
                                matches!(kind, ReviewKind::Proposed) || !replacement.is_empty(),
                            )
                    } else {
                        0
                    };
                    visual.update(|w, cx| {
                        editor.update(cx, |v, cx| {
                            v.set_theme(&Theme::new(theme), cx);
                            v.set_concealment_config(
                                ConcealmentConfig {
                                    math_mode,
                                    ..v.concealment_config()
                                },
                                cx,
                            );
                            v.set_soft_wrap(wrap, w, cx);
                            match kind {
                                ReviewKind::Applied => v.set_applied_diff(
                                    vec![hunk(
                                        1,
                                        start..start + replacement.len(),
                                        fixture.deleted,
                                    )],
                                    w,
                                    cx,
                                ),
                                ReviewKind::Proposed => v.set_inline_diff(
                                    vec![InlineDiffHunk {
                                        id: 1,
                                        replace_utf8: start..start + fixture.deleted.len(),
                                        inserted: replacement.into(),
                                    }],
                                    cx,
                                ),
                            }
                            v.select(cursor, cursor, false, w, cx);
                        });
                    });
                    visual.run_until_parked();
                    visual.update(|w, cx| {
                        let v = editor.read(cx);
                        assert_eq!(v.snapshot(), *source);
                        assert_eq!(v.selected_range(), cursor..cursor);
                        check_painted_rows(w, v, fixture, kind, wrap, &case);
                        if replacement.starts_with('$') {
                            let formula: String = v
                                .projection
                                .rows()
                                .filter(|(row, _)| match kind {
                                    ReviewKind::Applied => {
                                        row.kind == RowKind::Source && row.lines.start == 1
                                    }
                                    ReviewKind::Proposed => row.kind == RowKind::Inserted,
                                })
                                .flat_map(|(row, _)| &row.pieces)
                                .map(|piece| match &piece.ink {
                                    Ink::Text(line, _) => line.text.as_str(),
                                    _ => panic!("{case}: expected raw replacement formula"),
                                })
                                .collect();
                            assert_eq!(formula, replacement.trim_end_matches('\n'), "{case}");
                        }
                    });
                }
            }
        }
    }
}
