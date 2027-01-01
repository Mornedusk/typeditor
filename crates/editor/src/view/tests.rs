use super::*;
use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat, point, px};
use gpui_component::input::FoldRange;
use typeditor_core::contracts::{DiagnosticItem, Severity};

#[test]
fn typography_keeps_primary_and_applies_ordered_cjk_fallbacks() {
    let mut font = gpui::font("Cascadia Code");
    let inherited = FontFeatures(Arc::new(vec![("ss01".into(), 1), ("liga".into(), 0)]));
    let settings = Typography::new(
        ["  Noto Sans CJK SC ", "", "微软雅黑", "noto sans cjk sc"]
            .map(String::from)
            .into(),
        true,
        4,
        &inherited,
    );
    settings.apply(&mut font);
    assert_eq!(font.family.as_ref(), "Cascadia Code");
    assert_eq!(
        font.fallbacks.as_ref().unwrap().fallback_list(),
        ["Noto Sans CJK SC", "微软雅黑"]
    );
    assert_eq!(settings.tab_width, 4);
    let tags = font.features.tag_value_list();
    assert_eq!(tags.len(), 4);
    for tag in ["ss01", "liga", "clig", "calt"] {
        assert!(tags.contains(&(tag.to_owned(), 1)));
    }
    font.family = "JetBrains Mono".into();
    let reset = Typography::new(vec![], false, 2, &font.features);
    reset.apply(&mut font);
    assert_eq!(font.family.as_ref(), "JetBrains Mono");
    assert!(font.fallbacks.as_ref().unwrap().fallback_list().is_empty());
    for tag in ["liga", "clig", "calt"] {
        assert!(
            font.features
                .tag_value_list()
                .contains(&(tag.to_owned(), 0))
        );
    }
    assert!(font.features.tag_value_list().contains(&("ss01".into(), 1)));
}

#[test]
fn tab_width_is_bounded_before_indent_allocation() {
    for (input, expected) in [(0, 1), (1, 1), (8, 8), (16, 16), (usize::MAX, 16)] {
        let settings = Typography::new(vec![], false, input, &FontFeatures::default());
        assert_eq!(settings.tab_width, expected);
    }
}

fn inspect(src: &str, range: Range<usize>, cursor: usize) -> syntax::Analysis {
    let source = Source::detached(src);
    let id = source.id();
    syntax::Parser::seeded(Some(source))
        .analyze(
            id,
            Rope::from(src),
            syntax::Request {
                rev: FileRev(1),
                visible: vec![range],
                cursor,
            },
            Default::default(),
        )
        .0
}

#[test]
fn cross_viewport_math_and_nested_markup() {
    let src = format!(
        "{}$ {} integral_0^infinity + x = #text[中文] $\n{}",
        "序\n".repeat(200),
        "a +\n".repeat(200),
        "尾\n".repeat(200)
    );
    let x = src.find("x =").unwrap();
    let range = src.find("integral").unwrap()..x + 3;
    let a = inspect(&src, range.clone(), x + 1);
    assert_eq!(a.mode, SyntaxMode::Math);
    assert_eq!(a.spans.first().unwrap().range_utf8.start, range.start);
    assert_eq!(a.spans.last().unwrap().range_utf8.end, range.end);
    assert!(a.spans.iter().any(|s| s.role == SyntaxRole::MathSymbol));
    assert!(a.spans.iter().any(|s| s.role == SyntaxRole::MathOperator));
    assert!(a.spans.iter().any(|s| s.role == SyntaxRole::MathVariable));
    let cn = src.find('中').unwrap();
    let b = inspect(&src, cn..cn + 3, cn + 3);
    assert_eq!(b.mode, SyntaxMode::Markup);
    assert_eq!(
        b.spans,
        vec![SyntaxSpan {
            range_utf8: cn..cn + 3,
            role: SyntaxRole::Text
        }]
    );
    let f = src.find("text").unwrap();
    let c = inspect(&src, f..f + 4, f + 2);
    assert_eq!(c.mode, SyntaxMode::Code);
    assert_eq!(c.spans[0].role, SyntaxRole::Function);
}

#[test]
fn pairs_are_structural() {
    let src = "#{ text(fill: red)[中文] } $x$";
    for (open, close) in [('{', '}'), ('(', ')'), ('[', ']'), ('$', '$')] {
        let a = src.find(open).unwrap();
        let b = src.rfind(close).unwrap();
        // At ")[" the opening token at the caret has priority.
        for cursor in [a, b] {
            assert_eq!(
                inspect(src, 0..src.len(), cursor).pair,
                Some([a..a + 1, b..b + 1])
            );
        }
    }
    for src in ["#let x = \"($)\"", "\\$x\\$", "// ($)"] {
        assert_eq!(
            inspect(src, 0..src.len(), src.find('$').unwrap()).pair,
            None
        );
    }
    let math = "$ (x + y) $";
    assert_eq!(inspect(math, 0..math.len(), 2).pair, Some([2..3, 8..9]));
    assert_eq!(
        inspect(math, 0..math.len(), math.len()).pair,
        Some([0..1, 10..11])
    );
}

#[test]
fn long_line_highlights_only_the_requested_slice() {
    let src = format!("{}#text[中文]{}", "字".repeat(20_000), "文".repeat(20_000));
    let start = src.find("text").unwrap();
    let analysis = inspect(&src, start..start + 4, start + 1);
    assert_eq!(
        analysis.spans,
        vec![SyntaxSpan {
            range_utf8: start..start + 4,
            role: SyntaxRole::Function
        }]
    );
    assert_eq!(analysis.mode, SyntaxMode::Code);
}

#[test]
fn fold_hierarchy_and_incremental_reparse() {
    let mut src = "= A\n一\n== B\n二\n三\n= C\n#{\n  2\n}\n".to_owned();
    let id = Source::detached("").id();
    let mut parser = syntax::Parser::default();
    let request = |rev, len| syntax::Request {
        rev: FileRev(rev),
        visible: std::iter::once(0..len).collect(),
        cursor: 0,
    };
    let (_, folds) = parser.analyze(
        id,
        Rope::from(src.as_str()),
        request(1, src.len()),
        Default::default(),
    );
    let folds = folds.unwrap();
    assert!(folds.contains(&FoldRange::new(0, 5)));
    assert!(folds.contains(&FoldRange::new(2, 5)));
    assert!(folds.contains(&FoldRange::new(6, 8)));
    for (i, (from, to)) in [
        ("二", "$x$\n中文"),
        ("2", "33"),
        ("== B", "= B"),
        ("一", ""),
        ("= C", "#text[🙂]"),
        ("33", "("),
    ]
    .iter()
    .enumerate()
    {
        let start = src.find(from).unwrap();
        src.replace_range(start..start + from.len(), to);
        let text = Rope::from(src.as_str());
        let mut changes = text::Unchanged::default();
        changes.merge(start, text.len() - (start + to.len()));
        let q = request(i as u64 + 2, src.len());
        let (a, folds) = parser.analyze(id, text.clone(), q.clone(), changes);
        let (b, expected) = syntax::Parser::default().analyze(id, text, q, Default::default());
        assert_eq!(a.spans, b.spans);
        assert_eq!(folds, expected);
    }
}

#[test]
fn diagnostics_clip_invalid_utf8_and_prioritize_folded_errors() {
    let path = PathBuf::from("a.typ");
    let text = Rope::from("abc\n中文\ndef");
    let item = |range, severity| DiagnosticItem {
        file_path: Some(path.clone()),
        severity,
        line: None,
        col: None,
        byte_range: Some(range),
        message: "m".into(),
        hints: vec![],
    };
    let index = diagnostics::Index::build(
        &path,
        &text,
        &[
            item(0..10, Severity::Warning),
            item(4..7, Severity::Error),
            item(5..14, Severity::Error),
        ],
    );
    assert_eq!(index.ticks.len(), 2);
    assert_eq!(index.ticks[0], (0., Severity::Warning));
    assert_eq!(index.ticks[1].1, Severity::Error);
    assert_eq!(index.first(0..1).unwrap().severity, Severity::Warning);
    assert_eq!(index.first(0..3).unwrap().severity, Severity::Error);
    assert_eq!(
        index.runs,
        vec![
            (0..4, Severity::Warning),
            (4..7, Severity::Error),
            (7..10, Severity::Warning)
        ]
    );
    assert!(index.first(2..3).is_none());
}

#[test]
fn seeded_source_tracks_edits_before_first_paint_and_at_document_edges() {
    let mut value = "= 题\n#let x = 1\n$ x $\n".to_owned();
    let seed = Source::detached(&value);
    let id = seed.id();
    let mut parser = syntax::Parser::seeded(Some(seed));
    let fragments = [
        "",
        "$",
        "\n",
        "a",
        "😃",
        "#text[中文]",
        "#{",
        "}",
        "(",
        ")",
        "= A\n",
        "/*",
        "*/",
        " ",
    ];
    let mut random = 17_u64;
    let mut next = |n| {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        (random >> 32) as usize % n
    };
    for i in 0..350 {
        let start = if i == 0 {
            0
        } else {
            value.floor_char_boundary(next(value.len() + 1))
        };
        let end = if i % 19 == 18 {
            value.len()
        } else {
            value.ceil_char_boundary((start + next(5)).min(value.len()))
        };
        let part = if i == 0 {
            "$x$"
        } else {
            fragments[next(fragments.len())]
        };
        let mut edges = text::Unchanged::default();
        edges.merge(start, value.len() - end);
        value.replace_range(start..end, part);
        let text = Rope::from(value.as_str());
        let req = syntax::Request {
            rev: FileRev(i + 1),
            visible: std::iter::once(0..value.len()).collect(),
            cursor: start,
        };
        let (got, folds) = parser.analyze(id, text.clone(), req.clone(), edges);
        let (reference, expected) =
            syntax::Parser::default().analyze(id, text, req, Default::default());
        assert_eq!(got.spans, reference.spans, "edit {i} {value:?}");
        assert_eq!(folds, expected, "edit {i} {value:?}");
    }
}

pub(super) fn mounted(
    text: &str,
) -> (
    gpui::TestAppContext,
    gpui::VisualTestContext,
    gpui::Entity<EditorView>,
) {
    use gpui::{TestAppContext, VisualTestContext, px, size};
    let mut app = TestAppContext::single();
    app.update(gpui_component::init);
    let mut view = None;
    let doc = EditorDocument::from_source(
        "test.typ",
        FileRev(1),
        BuildId::default(),
        Source::detached(text),
    );
    let window = app.open_window(size(px(840.), px(540.)), |window, cx| {
        let editor = cx
            .new(|cx| EditorView::new(doc, &typeditor_theme::tokens::Theme::default(), window, cx));
        view = Some(editor.clone());
        gpui_component::Root::new(editor, window, cx)
    });
    let visual = VisualTestContext::from_window(*window, &app);
    visual.run_until_parked();
    (app, visual, view.unwrap())
}
/// Fixed protocol fixtures isolate rendering from server availability.
pub(super) fn hints_at(
    v: &mut EditorView,
    types: &[usize],
    parameters: &[usize],
    cx: &mut Context<EditorView>,
) {
    use typeditor_core::lsp::LspInlayKind::*;
    v.analysis.hints = types
        .iter()
        .map(|&at| inlay::Hint {
            at,
            label: ": int".into(),
            kind: Type,
            origin: inlay::Origin::Inferred,
        })
        .chain(parameters.iter().map(|&at| inlay::Hint {
            at,
            label: "red:".into(),
            kind: Parameter,
            origin: inlay::Origin::Native,
        }))
        .collect();
    v.analysis.hints.sort_by_key(|h| h.at);
    v.projection.replacements_changed();
    cx.notify();
}

#[test]
fn edit_preserves_decorations_before_the_next_parser_result() {
    let source = "#let n = 42\nbody\n= Figures\n#image(\"a.png\")\n#rgb(1,2,3)\n";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            let at = source.find("body").unwrap() + 1;
            let anchor = source.find("rgb").unwrap();
            let item = |start| DiagnosticItem {
                file_path: Some(view.path.clone()),
                severity: Severity::Warning,
                line: None,
                col: None,
                byte_range: Some(start..start + 3),
                message: "warning".into(),
                hints: vec![],
            };
            view.decorations.diagnostics = Arc::new(diagnostics::Index::build(
                &view.path,
                &view.committed,
                &[item(at - 1), item(anchor)],
            ));
            let spans = view.decorations.spans.clone();
            hints_at(view, &[6], &[anchor + 4], cx);
            let hints = view.analysis.hints.clone();
            let images = view.analysis.images.clone();
            let folds = view.decorations.folds.clone();
            assert!(!spans.is_empty() && !folds.is_empty());
            assert!(!hints.is_empty() && !images.is_empty());
            // All assertions run within this update, before any async result.
            assert!(view.replace(at..at, "中", None, window, cx));
            view.set_build(BuildId::new(0, 1), cx);
            assert_eq!(view.decorations.folds, folds);
            for mut span in spans {
                if span.range_utf8.start >= at {
                    span.range_utf8.start += 3;
                    span.range_utf8.end += 3;
                } else if span.range_utf8.end > at {
                    continue;
                }
                assert!(view.decorations.spans.contains(&span));
            }
            for mut hint in hints {
                if hint.at >= at {
                    hint.at += 3;
                }
                assert!(view.analysis.hints.contains(&hint));
            }
            for (range, path) in images {
                assert!(
                    view.analysis
                        .images
                        .contains(&(range.start + 3..range.end + 3, path))
                );
            }
            assert!(view.decorations.diagnostics.first(1..2).is_none());
            assert_eq!(
                view.decorations.diagnostics.first(4..5).unwrap().byte_range,
                Some(anchor + 3..anchor + 6)
            );
            assert!(view.replace(0..0, "\n", None, window, cx));
            assert!(view.decorations.folds.contains(&FoldRange::new(
                folds[0].start_line + 1,
                folds[0].end_line + 1
            )));
            assert!(view.decorations.diagnostics.first(4..5).is_none());
            assert_eq!(
                view.decorations.diagnostics.first(5..6).unwrap().byte_range,
                Some(anchor + 4..anchor + 7)
            );
            view.history_step(true, window, cx);
            assert_eq!(view.decorations.folds, folds);
            assert_eq!(
                view.decorations.diagnostics.first(4..5).unwrap().byte_range,
                Some(anchor + 3..anchor + 6)
            );
        });
    });
}

#[test]
fn inlays_occupy_pixels_only_and_toggle_without_editing() {
    let text = "#let n = 42\n#rgb(1,2,3)";
    let (mut app, mut visual, editor) = mounted(text);
    editor.update(&mut app, |v, cx| hints_at(v, &[6], &[17, 19, 21], cx));
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            let projection = &view.projection;
            let positions: Vec<_> = projection
                .rows()
                .flat_map(|(row, y)| row.pieces.iter().map(move |piece| (piece, y)))
                .filter(|(p, _)| matches!(p.ink, projection::Ink::Hint(..)))
                .collect();
            assert_eq!(positions.len(), 4);
            for (p, y) in positions {
                assert!(p.source.is_empty() && p.width > 12.);
                let pt = gpui::point(
                    projection.origin_x() + gpui::px(p.x + p.width / 2.),
                    y + gpui::px(2.),
                );
                assert_eq!(projection.hit(pt), p.source.start);
            }
            view.select(0, text.len(), false, w, cx);
            view.copy(cx);
            view.set_inlay_hints(
                InlayHintsConfig {
                    enabled: false,
                    ..Default::default()
                },
                cx,
            );
            assert!(!view.hint_config.enabled);
            assert_eq!(view.revision(), FileRev(1));
            assert!(view.replace(0..0, "中", None, w, cx));
            view.history_step(true, w, cx);
            assert_eq!(view.snapshot(), text);
        })
    });
    visual.run_until_parked();
    assert_eq!(
        app.read_from_clipboard().unwrap().text().as_deref(),
        Some(text)
    );
    app.read(|cx| assert!(editor.read(cx).analysis.hints.is_empty()));
}
#[test]
fn ime_projects_hints_but_suspends_review_until_unmarked() {
    let text = "#rgb(1,2,3)\nbody";
    let (mut app, mut visual, editor) = mounted(text);
    editor.update(&mut app, |v, cx| {
        hints_at(v, &[], &[5, 7, 9], cx);
        v.set_inline_diff(vec![proposal(1, 12..16, "proposal")], cx)
    });
    visual.run_until_parked();
    let check = |expected| {
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(
                v.projection
                    .rows()
                    .any(|(r, _)| r.kind == projection::RowKind::Inserted),
                expected
            );
            let hints = v
                .projection
                .rows()
                .flat_map(|(r, _)| &r.pieces)
                .filter(|p| matches!(p.ink, projection::Ink::Hint(..)))
                .map(|p| p.source.start)
                .collect::<Vec<_>>();
            assert_eq!(hints, if expected { [5, 7, 9] } else { [8, 10, 12] });
            assert_eq!(v.snapshot(), text);
        })
    };
    check(true);
    visual.update(|w, cx| editor.update(cx, |v, cx| v.ime_update(5..5, "文", None, w, cx)));
    visual.run_until_parked();
    check(false);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(!v.accept_diff_hunk(1, w, cx));
            assert!(!v.reject_diff_hunk(1, cx));
            v.reject_all_diff_hunks(cx);
            v.cancel_preedit(w, cx)
        })
    });
    visual.run_until_parked();
    check(true);
}
#[test]
fn multiline_preedit_projects_gutter_diagnostics_and_bracket_anchors() {
    let src = "abc\n#rgb(1,2,3)\n= Section\nbody\n";
    let (app, mut visual, editor) = mounted(src);
    let open = src.find('(').unwrap();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.select(open, open, false, w, cx);
            let item = |range, message: &str| DiagnosticItem {
                file_path: Some(v.path.clone()),
                severity: Severity::Warning,
                line: None,
                col: None,
                byte_range: Some(range),
                message: message.into(),
                hints: vec![],
            };
            v.decorations.diagnostics = Arc::new(diagnostics::Index::build(
                &v.path,
                &v.committed,
                &[item(0..3, "touched"), item(5..8, "after")],
            ));
        })
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.decorations.pair.is_some());
            v.ime_update(1..2, "拼\n音", None, w, cx);
        })
    });
    visual.run_until_parked();
    app.read(|cx| {
        let v = editor.read(cx);
        let diagnostic = |row| {
            v.decorations
                .diagnostics
                .visible(row..row + 1, &v.committed, v.ime.preedit.as_ref())
        };
        assert!(diagnostic(0).is_none() && diagnostic(1).is_none());
        assert_eq!(diagnostic(2).unwrap().message.as_str(), "after");
        assert_eq!(v.fold_state(3), Some(false));
        let shift = v.display_shift();
        for r in v.decorations.pair.as_ref().unwrap() {
            assert_eq!(shift.projected_range(r), Some(r.start + 6..r.end + 6));
        }
    });
    visual.update(|w, cx| editor.update(cx, |v, cx| v.cancel_preedit(w, cx)));
    visual.run_until_parked();
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(
            v.decorations
                .diagnostics
                .first(0..1)
                .unwrap()
                .message
                .as_str(),
            "touched"
        );
        assert_eq!(v.fold_state(2), Some(false));
    });
}

fn proposal(id: u64, replace_utf8: Range<usize>, inserted: &str) -> InlineDiffHunk {
    InlineDiffHunk {
        id,
        replace_utf8,
        inserted: inserted.to_owned(),
    }
}
#[test]
fn inline_diff_projection_click_rebase_and_undo() {
    let text = "甲ab\ncd\n";
    let (mut app, mut visual, editor) = mounted(text);
    editor.update(&mut app, |v, cx| {
        v.set_inline_diff(
            vec![proposal(2, 6..8, "B"), proposal(1, 0..3, "新的\n建议")],
            cx,
        )
    });
    visual.run_until_parked();
    let target = app.read(|cx| {
        let view = editor.read(cx);
        assert_eq!(view.snapshot(), text);
        let rows = view.projection.rows().collect::<Vec<_>>();
        assert_eq!(
            rows.iter()
                .filter(|(r, _)| r.kind == projection::RowKind::Inserted)
                .count(),
            3
        );
        let (_, top) = rows
            .iter()
            .find(|(r, _)| r.kind == projection::RowKind::Actions(1))
            .unwrap();
        let pt = gpui::point(
            view.projection.viewport.right() - gpui::px(120.),
            *top + gpui::px(14.),
        );
        assert_eq!(view.review_action(pt), Some(diff::ReviewControl::Accept(1)));
        pt
    });
    visual.simulate_click(target, Default::default());
    visual.run_until_parked();
    visual.update(|window, cx| {
        editor.update(cx, |v, cx| {
            assert_eq!(v.snapshot(), "新的\n建议ab\ncd\n");
            assert_eq!(v.inline_diff_count(), 1);
            assert_eq!(v.inline_diff_hunks()[0].replace_utf8, 16..18);
            v.history_step(true, window, cx);
            assert_eq!(v.snapshot(), text);
            assert_eq!(v.inline_diff_hunks()[0].replace_utf8, 6..8);
            assert!(v.reject_diff_hunk(2, cx));
            assert!(!v.reject_diff_hunk(2, cx));
            assert_eq!(v.snapshot(), text);
        })
    });
}
#[test]
fn inline_diff_batch_one_transaction_and_conflict_invalidation() {
    let text = "甲abcXYZ";
    let (_, mut visual, editor) = mounted(text);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let suggestions = || {
                vec![
                    proposal(1, 1..2, "invalid"),
                    proposal(2, 3..4, "δ"),
                    proposal(3, 6..9, ""),
                    proposal(4, 9..9, "!"),
                ]
            };
            v.set_inline_diff(suggestions(), cx);
            assert_eq!(v.inline_diff_count(), 3);
            v.reject_all_diff_hunks(cx);
            assert_eq!(v.inline_diff_count(), 0);
            assert_eq!(v.revision(), FileRev(1));
            v.set_inline_diff(suggestions(), cx);
            assert_eq!(v.accept_all_diff_hunks(w, cx), 3);
            assert_eq!(v.snapshot(), "甲δbc!");
            assert_eq!(v.inline_diff_count(), 0);
            v.history_step(true, w, cx);
            assert_eq!(v.snapshot(), text);
            v.set_inline_diff(suggestions(), cx);
            assert!(v.replace(7..8, "user", None, w, cx));
            assert!(!v.accept_diff_hunk(3, w, cx));
            assert_eq!(v.accept_all_diff_hunks(w, cx), 2);
            assert_eq!(v.snapshot(), "甲δbcXuserZ!");
        })
    });
}

#[test]
fn editor_chrome_uses_shared_color_tokens() {
    for source in [
        include_str!("paint.rs"),
        include_str!("chrome.rs"),
        include_str!("projection/shape.rs"),
    ] {
        assert!(!source.contains("0x"));
    }
}

#[test]
fn interrupted_format_save_and_ime_rejection_abort_close() {
    let (mut app, mut visual, editor) = mounted("#let x=1");
    let mut aborted = app.events::<SaveAborted, _>(&editor);
    let mut ready = app.events::<SaveReady, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.set_format_on_save(true, cx);
            assert!(view.request_save(w, cx));
            view.replace(0..0, "a", None, w, cx);
        })
    });
    visual.run_until_parked();
    assert!(aborted.try_recv().is_ok());
    assert!(ready.try_recv().is_err());
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.ime.composing = true;
            assert!(!view.request_save(w, cx));
        })
    });
    assert!(aborted.try_recv().is_ok());
    assert!(ready.try_recv().is_err());
}

#[test]
fn syntax_analysis_does_not_repeat_caret_movement() {
    let (mut app, mut visual, editor) = mounted("Markup\n#set text(font: \"Example\")");
    let mut events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| editor.update(cx, |view, cx| view.select(23, 23, false, w, cx)));
    visual.run_until_parked();
    assert!(matches!(
        events.try_recv(),
        Ok(EditorEvent::SelectionChanged(_))
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(EditorEvent::SyntaxModeChanged)
    ));
    assert!(events.try_recv().is_err());
    app.read(|cx| assert_eq!(editor.read(cx).selection().mode, SyntaxMode::Code));
}

#[test]
fn reload_moves_prepared_rope_and_clamps_selection_without_editing() {
    let (mut app, mut visual, editor) = mounted("abcdef");
    let mut events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.select(2, 6, false, w, cx);
            let rope = Rope::from("中a");
            let doc = EditorDocument::from_rope(
                "test.typ",
                FileRev(9),
                BuildId::new(1, 9),
                Source::detached("中a"),
                rope,
            );
            view.reload_document(doc, cx);
            assert_eq!(view.selection().anchor_utf8, 0);
            assert_eq!(view.selection().head_utf8, 4);
            assert_eq!(view.snapshot().to_string(), "中a");
            assert_eq!(view.revision(), FileRev(9));
        })
    });
    visual.run_until_parked();
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, EditorEvent::Committed(_)));
    }
}

#[test]
fn reload_clears_ime_and_document_decorations() {
    let source = "#let n = (1)\n= Heading\nbody\n";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            assert!(!view.decorations.spans.is_empty());
            assert!(!view.decorations.folds.is_empty());
            assert!(view.set_folded(1, true, cx));
            let parens = source.find('(').unwrap();
            view.decorations.pair = Some([parens..parens + 1, parens + 2..parens + 3]);
            view.decorations.diagnostics = Arc::new(diagnostics::Index::build(
                &view.path,
                &view.committed,
                &[reload_diagnostic(&view.path)],
            ));
            assert!(view.decorations.diagnostics.first(0..1).is_some());
            view.decorations.diagnostics_serial = 7;
            view.ime_update(0..0, "中", None, w, cx);
            assert!(view.ime.preedit.is_some() && view.ime.marked.is_some() && view.ime.composing);
            view.ime.pending_input = true;
            view.ime.pending_selection = true;

            let doc = EditorDocument::from_source(
                &view.path,
                view.rev,
                view.build,
                Source::detached("replacement"),
            );
            view.reload_document(doc, cx);

            assert!(view.ime.preedit.is_none() && view.ime.marked.is_none() && !view.ime.composing);
            assert!(!view.ime.pending_input && !view.ime.pending_selection);
            assert!(view.decorations.spans.is_empty());
            assert!(view.decorations.pair.is_none());
            assert!(view.decorations.folds.is_empty());
            assert!(view.decorations.folded.is_empty());
            assert!(view.decorations.diagnostics.first(0..1).is_none());
            assert_eq!(view.decorations.diagnostics_serial, 0);
        })
    });
}

fn reload_diagnostic(path: &std::path::Path) -> DiagnosticItem {
    DiagnosticItem {
        file_path: Some(path.to_owned()),
        severity: Severity::Warning,
        line: None,
        col: None,
        byte_range: Some(0..1),
        message: "warning".into(),
        hints: vec![],
    }
}

#[test]
fn reload_rejects_pending_diagnostics_even_when_revision_and_serial_match() {
    use typeditor_core::contracts::{BuildPublication, CompileOutcome, SourceVersion};

    let (app, mut visual, editor) = mounted("original");
    let publication = visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            let publication = BuildPublication {
                sequence: 1,
                request_ticket: 1,
                id: view.build,
                outcome: CompileOutcome::Failure,
                last_success: None,
                source_map: Arc::new(
                    [(
                        view.id,
                        SourceVersion {
                            path: view.path.clone(),
                            rev: view.rev,
                        },
                    )]
                    .into(),
                ),
                diagnostics: Arc::from([reload_diagnostic(&view.path)]),
                compile_ms: 0.,
            };
            assert!(view.publish(&publication, w, cx));
            let pending = view.decorations.diagnostics_serial;
            let doc = EditorDocument::from_source(
                &view.path,
                view.rev,
                view.build,
                Source::detached("replacement"),
            );
            view.reload_document(doc, cx);
            // Force serial reuse before driving the old publication's callback.
            view.decorations.diagnostics_serial = pending;
            publication
        })
    });
    visual.run_until_parked();
    let pending = visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            assert!(view.decorations.diagnostics.first(0..1).is_none());
            assert!(view.publish(&publication, w, cx));
            view.decorations.diagnostics_serial
        })
    });
    visual.run_until_parked();
    app.read(|cx| {
        let view = editor.read(cx);
        assert!(view.decorations.diagnostics.first(0..1).is_some());
        assert_eq!(view.decorations.diagnostics_serial, pending + 1);
    });
}

#[test]
fn context_request_carries_window_position_and_shell_action_state() {
    let (mut app, mut visual, editor) = mounted("selected text");
    let mut requests = app.events::<EditorContextMenuRequested, _>(&editor);
    let position = visual.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.select_all(window, cx);
            v.copy(cx);
            let y = v.projection.rows().next().unwrap().1;
            gpui::point(v.projection.origin_x() + gpui::px(3.), y + gpui::px(4.))
        })
    });
    visual.simulate_mouse_down(position, gpui::MouseButton::Right, Default::default());
    visual.run_until_parked();
    let event = requests.try_recv().unwrap();
    assert_eq!(event.position, position);
    assert!(event.has_selection && event.can_paste && event.inline_math && event.minimap);
    assert!(!event.has_cursor_jump);
    assert!(requests.try_recv().is_err());

    for (entry, can_paste) in [
        (clipboard_paths(&["notes.typ"]), false),
        (clipboard_paths(&["image.PNG"]), true),
        (
            ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1])),
            true,
        ),
    ] {
        visual.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![entry],
            })
        });
        visual.simulate_mouse_down(position, gpui::MouseButton::Right, Default::default());
        visual.run_until_parked();
        assert_eq!(requests.try_recv().unwrap().can_paste, can_paste);
    }
}

#[test]
fn figure_snippet_preserves_utf8_selection_across_one_undo_and_redo() {
    let (app, mut visual, editor) = mounted("甲猫尾");
    let snippet = r#"#figure(image("图🙂.png"), caption: [])"#;
    let local_caret = snippet.find("[]").unwrap() + 1;
    let caret = "甲".len() + local_caret;
    let expected = format!("甲{snippet}尾");
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.select(6, 3, false, window, cx);
            assert!(view.insert_figure_snippet(3..6, snippet, local_caret, window, cx));
            assert_eq!(view.snapshot(), expected.as_str());
            assert_eq!(view.selected_range(), caret..caret);
            assert_eq!(view.revision(), FileRev(2));
            view.history_step(true, window, cx);
            assert_eq!(view.snapshot(), "甲猫尾");
            assert_eq!(view.selection.anchor_utf8, 6);
            assert_eq!(view.selection.head_utf8, 3);
            view.history_step(false, window, cx);
            assert_eq!(view.snapshot(), expected.as_str());
            assert_eq!(view.selected_range(), caret..caret);
        });
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert!(editor.read(cx).focus.is_focused(window));
    });
    app.read(|cx| assert_eq!(editor.read(cx).revision(), FileRev(4)));
}

#[test]
fn figure_snippet_rejects_invalid_document_and_snippet_offsets() {
    let (_, mut visual, editor) = mounted("甲🙂");
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.select(0, 3, false, window, cx);
            for (range, caret) in [
                (1..3, 0),
                (3..4, 0),
                (Range { start: 3, end: 0 }, 0),
                (3..8, 0),
                (usize::MAX..usize::MAX, 3),
                (0..3, 1),
                (0..3, 4),
                (0..3, usize::MAX),
            ] {
                assert!(!view.insert_figure_snippet(range, "图", caret, window, cx));
                assert_eq!(view.snapshot(), "甲🙂");
                assert_eq!(view.selected_range(), 0..3);
                assert_eq!(view.revision(), FileRev(1));
            }
        });
    });
}

#[test]
fn paste_shortcuts_choose_conversion_or_verbatim_text_and_undo() {
    let (app, mut visual, editor) = mounted("旧");
    let (ordinary, explicit, raw, undo) = if cfg!(target_os = "macos") {
        ("cmd-v", "cmd-alt-v", "cmd-shift-v", "cmd-z")
    } else {
        ("ctrl-v", "ctrl-alt-v", "ctrl-shift-v", "ctrl-z")
    };
    let display = r"$$\frac{1}{2}$$";
    let inline = r" $\frac{1}{2}$ ";
    let bare = r" \frac{1}{2} ";
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.focus(window, cx);
            view.select_all(window, cx);
        });
    });
    for (keys, clipboard, expected) in [
        (ordinary, display, "$ frac(1, 2) $"),
        (ordinary, inline, inline),
        (ordinary, bare, bare),
        (explicit, inline, "$frac(1, 2)$"),
        (explicit, bare, "$frac(1, 2)$"),
        (raw, display, display),
    ] {
        app.write_to_clipboard(ClipboardItem::new_string(clipboard.into()));
        let previous_revision = app.read(|cx| editor.read(cx).revision());
        visual.simulate_keystrokes(keys);
        app.read(|cx| {
            let view = editor.read(cx);
            assert_eq!(view.snapshot(), expected, "{keys} with {clipboard:?}");
            assert_eq!(view.revision(), FileRev(previous_revision.0 + 1));
        });
        visual.simulate_keystrokes(undo);
        app.read(|cx| {
            let view = editor.read(cx);
            assert_eq!(view.snapshot(), "旧");
            assert_eq!(view.selected_range(), 0.."旧".len());
        });
    }
}

#[test]
fn ordinary_paste_converts_whole_latex_and_preserves_ambiguous_formulas() {
    let source = "$xy$ 旧";
    let (_, mut visual, editor) = mounted(source);
    let inline = " \t$\\frac{1}{2}$ \n";
    let bare = " \t\\frac{1}{2} \n";
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            assert_eq!(view.selection().mode, SyntaxMode::Markup);
            // Keep edits and undo in one update so paste must handle pending analysis.
            for (raw, markup, math) in [
                (r"$$\frac{1}{2}$$", "$ frac(1, 2) $", "frac(1, 2)"),
                (r"\[\frac{1}{2}\]", "$ frac(1, 2) $", "frac(1, 2)"),
                (r"\(\frac{1}{2}\)", "$frac(1, 2)$", "frac(1, 2)"),
                (
                    r"\begin{align}a&=b\\c&=d\end{align}",
                    r"$ a &= b \ c &= d $",
                    r"a &= b \ c &= d",
                ),
                (inline, inline, inline),
                (bare, bare, bare),
            ] {
                for (anchor, head, expected) in [
                    (source.len(), 5, format!("$xy$ {markup}")),
                    (3, 1, format!("${math}$ 旧")),
                ] {
                    view.select(anchor, head, false, window, cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(raw.into()));
                    view.paste(window, cx);
                    assert_eq!(view.snapshot(), expected, "{raw:?} at {head}..{anchor}");
                    view.history_step(true, window, cx);
                    assert_eq!(view.snapshot(), source);
                    assert_eq!(view.selected_range(), head..anchor);
                }
            }
        });
    });
}

#[test]
fn ordinary_paste_falls_back_to_table_then_text() {
    let source = "$xy$ 旧";
    let (_, mut visual, editor) = mounted(source);
    let table = "Name\tValue\nalpha\t10";
    let table_content =
        "#table(\n  columns: 2,\n  table.header([Name], [Value]),\n  [alpha], [10],\n)";
    let dollar_cells = "$x$\tA\nB\t$y$";
    let dollar_table =
        "#table(\n  columns: 2,\n  table.header([\\$x\\$], [A]),\n  [B], [\\$y\\$],\n)";
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            for (raw, expected, anchor, head) in [
                (table, format!("$xy$ {table_content}"), source.len(), 5),
                (table, format!("${table_content}$ 旧"), 3, 1),
                (
                    dollar_cells,
                    format!("$xy$ {dollar_table}"),
                    source.len(),
                    5,
                ),
                ("普通文本", "$xy$ 普通文本".into(), source.len(), 5),
            ] {
                view.select(anchor, head, false, window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(raw.into()));
                view.paste(window, cx);
                assert_eq!(view.snapshot(), expected);
                view.history_step(true, window, cx);
                assert_eq!(view.snapshot(), source);
            }
        });
    });
}

#[test]
fn paste_between_documents_preserves_native_math_and_converts_latex_display() {
    use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};

    let document = |path, text: &str| {
        let id = RootedPath::new(VirtualRoot::Project, VirtualPath::new(path).unwrap()).intern();
        EditorDocument::from_source(
            path,
            FileRev(1),
            BuildId::default(),
            Source::new(id, text.into()),
        )
    };
    let (_, mut visual, editor) = mounted("old");
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            for raw in [
                "$alpha$",
                "$ x $",
                "$sum_(k=1)^n k$",
                "$a / b + c$",
                " \t$$ x_i + 2 $$\n",
                "$ a\t&= b\nc\t&= d $",
                "$ a\t&= \"US$\"\nc\t&= d $",
                "$ a\t&= \\$\nc\t&= d $",
                "$ a\t&= b /* $ */\nc\t&= d $",
                "$ a\t&= b // $\nc\t&= d $",
                r"$\u{03B1}$",
                r#"$ "x^{2}" $"#,
                r"$ x /* \alpha */ $",
            ] {
                view.reload_document(document("source.typ", raw), cx);
                view.select_all(window, cx);
                view.copy(cx);
                view.reload_document(document("destination.typ", "old"), cx);
                view.select_all(window, cx);
                view.paste(window, cx);
                let expected = if raw.trim().starts_with("$$") {
                    "$ x_(i) + 2 $"
                } else {
                    raw
                };
                assert_eq!(view.snapshot(), expected, "{raw:?}");
                view.history_step(true, window, cx);
                assert_eq!(view.snapshot(), "old");
            }
        });
    });
}

#[test]
fn paste_uses_the_reloaded_path_and_preserves_mixed_clipboard_text_in_other_files() {
    let (mut app, mut visual, editor) = mounted("old");
    let mut drops = app.events::<EditorAssetDrop, _>(&editor);
    let tsv = "Name\tValue\r\n猫\t10\r\n";
    let markdown = "| Name | Value |\n| --- | --- |\n| 猫 | 10 |\n";
    let latex = r" \(\frac{1}{2}\) ";
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            for path in ["data.tsv", "refs.bib", "scratch", "notes.TYP", ""] {
                view.reload_document(
                    EditorDocument::from_source(
                        path,
                        FileRev(1),
                        BuildId::default(),
                        Source::detached("old"),
                    ),
                    cx,
                );
                if matches!(path, "notes.TYP" | "") {
                    view.select_all(window, cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(latex.into()));
                    view.paste(window, cx);
                    assert_eq!(view.snapshot(), "$frac(1, 2)$", "{path:?}");
                    assert_eq!(view.revision(), FileRev(2));
                    continue;
                }
                view.select_all(window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(latex.into()));
                assert!(!view.paste_as_typst_math(window, cx), "{path:?}");
                assert_eq!(view.snapshot(), "old");
                assert_eq!(view.revision(), FileRev(1));
                assert_eq!(view.selected_range(), 0..3);
                for raw in [tsv, markdown, latex] {
                    view.select_all(window, cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(raw.into()));
                    view.paste(window, cx);
                    assert_eq!(view.snapshot(), raw, "{path:?}");
                    view.history_step(true, window, cx);
                    assert_eq!(view.snapshot(), "old");
                }
                cx.write_to_clipboard(ClipboardItem {
                    entries: vec![
                        clipboard_paths(&["figure.png"]),
                        latex.to_owned().into(),
                        ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1])),
                    ],
                });
                view.paste(window, cx);
                assert_eq!(view.snapshot(), latex, "{path:?}");
            }
        });
    });
    assert!(drops.try_recv().is_err());
}

#[test]
fn explicit_math_paste_requires_convertible_text_and_does_not_wrap_existing_math() {
    let (app, mut visual, editor) = mounted("$x$");
    assert!(app.read_from_clipboard().is_none());
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            assert_eq!(view.selection().mode, SyntaxMode::Markup);
            view.select(2, 1, false, window, cx);
            assert!(!view.paste_as_typst_math(window, cx));
            cx.write_to_clipboard(ClipboardItem::new_string("plain prose".into()));
            assert!(!view.paste_as_typst_math(window, cx));
            assert_eq!(view.snapshot(), "$x$");
            assert_eq!(view.revision(), FileRev(1));
            assert_eq!(view.selected_range(), 1..2);
            cx.write_to_clipboard(ClipboardItem::new_string(r"$\frac{1}{2}$".into()));
            assert!(view.paste_as_typst_math(window, cx));
            assert_eq!(view.snapshot(), "$frac(1, 2)$");
            assert_eq!(view.revision(), FileRev(2));
            view.history_step(true, window, cx);
            assert_eq!(view.snapshot(), "$x$");
            assert_eq!(view.selected_range(), 1..2);
        });
    });
}

#[test]
fn explicit_math_paste_wraps_once_after_leaving_or_replacing_an_equation() {
    let source = "$xy$ ";
    for (anchor, head, expected) in [(5, 5, "$xy$ $frac(1, 2)$"), (0, 4, "$frac(1, 2)$ ")] {
        let (_, mut visual, editor) = mounted(source);
        visual.update(|window, cx| {
            editor.update(cx, |view, cx| {
                view.select(2, 2, false, window, cx);
                view.analyze(0..source.len(), cx);
            });
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            editor.update(cx, |view, cx| {
                assert_eq!(view.selection().mode, SyntaxMode::Math);
                view.select(anchor, head, false, window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(r"\frac{1}{2}".into()));
                assert!(view.paste_as_typst_math(window, cx));
                assert_eq!(view.snapshot(), expected);
                view.history_step(true, window, cx);
                assert_eq!(view.snapshot(), source);
                assert_eq!(view.selected_range(), anchor..head);
            });
        });
    }
}

#[test]
fn ordinary_math_paste_inserts_into_a_fresh_dollar_pair() {
    let beyond_budget = format!("{}a ", "a\n".repeat(math::MAX_FORMULA / 2));
    assert!(beyond_budget.len() > math::MAX_FORMULA);
    for source in ["", beyond_budget.as_str()] {
        let (_, mut visual, editor) = mounted(source);
        let at = source.len();
        let paired = format!("{source}$$");
        let pasted = format!("{source}$frac(1, 2)$");
        visual.update(|window, cx| {
            editor.update(cx, |view, cx| {
                view.select(at, at, false, window, cx);
                assert_eq!(view.selection().mode, SyntaxMode::Markup);
                gpui::EntityInputHandler::replace_text_in_range(view, None, "$", window, cx);
                assert!(view.snapshot() == paired, "auto-pair at byte {at}");
                assert_eq!(view.selected_range(), at + 1..at + 1);
                cx.write_to_clipboard(ClipboardItem::new_string(r"\(\frac{1}{2}\)".into()));
                view.paste(window, cx);
                assert!(view.snapshot() == pasted, "formula paste at byte {at}");
                view.history_step(true, window, cx);
                assert!(view.snapshot() == paired, "undo at byte {at}");
                assert_eq!(view.selected_range(), at + 1..at + 1);
            });
        });
    }
}

#[test]
fn paste_prefers_all_supported_paths_then_the_first_image() {
    let (mut app, mut visual, editor) = mounted("旧文");
    let mut drops = app.events::<EditorAssetDrop, _>(&editor);
    let image = ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1, 2]));
    let other_image = ClipboardEntry::Image(Image::from_bytes(ImageFormat::Jpeg, vec![3]));
    let non_image = clipboard_paths(&["notes.typ"]);
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.select(3, 0, false, window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![
                    "clipboard text".to_owned().into(),
                    image.clone(),
                    clipboard_paths(&["figure.PNG", "notes.typ"]),
                    clipboard_paths(&["next.sVg"]),
                ],
            });
            view.paste(window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec!["caption".to_owned().into(), non_image, image, other_image],
            });
            view.paste(window, cx);
            assert_eq!(view.snapshot(), "旧文");
            assert_eq!(view.revision(), FileRev(1));
            assert_eq!(view.selected_range(), 0..3);
            view.paste_raw(window, cx);
            assert_eq!(view.snapshot(), "caption文");
        });
    });
    let event = drops.try_recv().unwrap();
    assert_eq!(event.range, 0..3);
    assert!(matches!(
        event.source,
        AssetDropSource::Paths(paths) if paths == [PathBuf::from("figure.PNG"), PathBuf::from("next.sVg")]
    ));
    let event = drops.try_recv().unwrap();
    assert_eq!(event.range, 0..3);
    assert!(matches!(
        event.source,
        AssetDropSource::Image { format: ImageFormat::Png, bytes } if bytes == [1, 2]
    ));
    assert!(drops.try_recv().is_err());
}

fn clipboard_paths(paths: &[&str]) -> ClipboardEntry {
    ClipboardEntry::ExternalPaths(ExternalPaths(paths.iter().map(PathBuf::from).collect()))
}

#[test]
fn paste_ignores_empty_text_unsupported_paths_and_active_ime() {
    let (mut app, mut visual, editor) = mounted("旧");
    let mut drops = app.events::<EditorAssetDrop, _>(&editor);
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.select_all(window, cx);
            for entries in [
                vec!["".to_owned().into()],
                vec![clipboard_paths(&["notes.typ"])],
            ] {
                let item = ClipboardItem { entries };
                assert!(!input::has_paste_content(&item));
                cx.write_to_clipboard(item);
                view.paste(window, cx);
                view.paste_raw(window, cx);
                assert!(!view.paste_as_typst_math(window, cx));
                assert_eq!(view.snapshot(), "旧");
                assert_eq!(view.selected_range(), 0..3);
            }
            view.ime_update(0..3, "新", None, window, cx);
            let mark = view.ime.marked.clone();
            let item = ClipboardItem {
                entries: vec![
                    clipboard_paths(&["figure.png"]),
                    r"\frac{1}{2}".to_owned().into(),
                ],
            };
            assert!(input::has_paste_content(&item));
            assert!(input::has_paste_content(&ClipboardItem::new_image(
                &Image::from_bytes(ImageFormat::Png, vec![1])
            )));
            cx.write_to_clipboard(item);
            view.paste(window, cx);
            view.paste_raw(window, cx);
            assert!(!view.paste_as_typst_math(window, cx));
            assert!(!view.insert_figure_snippet(0..3, "图", 0, window, cx));
            assert!(view.ime.composing);
            assert_eq!(view.ime.marked, mark);
            assert_eq!(view.snapshot(), "旧");
            assert_eq!(view.revision(), FileRev(1));
        });
    });
    assert!(drops.try_recv().is_err());
}

#[test]
fn image_path_classification_matches_only_supported_final_extensions() {
    for name in [
        "A.PNG", "a.jPg", "a.JPEG", "a.WEBP", "a.Gif", "a.svg", "a.bMp", "a.tIF", "a.TIFF",
    ] {
        assert!(
            is_supported_image_path(std::path::Path::new(name)),
            "{name}"
        );
    }
    for name in [
        "",
        ".png",
        "gif",
        "image.png.txt",
        "image.pngx",
        "image.avif",
        "image.png.",
    ] {
        assert!(
            !is_supported_image_path(std::path::Path::new(name)),
            "{name}"
        );
    }
}

#[test]
fn drop_preview_uses_the_mounted_projection_with_reduced_motion() {
    let (_, mut visual, editor) = mounted("甲\nsecond");
    let position = visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.set_reduce_motion(true);
            let (_, row_top) = view.projection.rows().nth(1).unwrap();
            let position = point(view.projection.origin_x() + px(1.), row_top + px(2.));
            assert_eq!(view.projection.hit(position), "甲\n".len());
            assert_eq!(view.drop_offset_for_point(position), "甲\n".len());
            view.update_drop_preview(position, "figure.png".into(), window, cx);
            position
        })
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            assert!(view.has_drop_preview());
            assert_eq!(view.drop_offset_for_point(position), "甲\n".len());
            let outside = view.drop_offset_for_point(point(px(-1.), px(-1.)));
            assert!(text::valid(&view.committed, outside));
            view.clear_drop_preview(window, cx);
            assert!(!view.has_drop_preview());
            assert_eq!(view.snapshot(), "甲\nsecond");
            assert_eq!(view.revision(), FileRev(1));
        });
    });
}

#[test]
fn selection_pill_tracks_active_visible_row_and_preserves_utf8_lines() {
    let prefix = "\u{7532}\u{1f642}\nsecond\n";
    let (app, mut visual, editor) = mounted(&format!("{prefix}{}", "more\n".repeat(300)));
    visual.update(|window, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.selection_pill_anchor().is_none() && v.selected_text().is_none());
            v.select(0, prefix.len(), false, window, cx);
            assert_eq!(v.selected_text(), Some((prefix.to_string(), (1, 2))));
            let anchor = v.selection_pill_anchor().unwrap();
            assert_eq!(anchor.file_id, v.id);
            assert_eq!(anchor.rev, v.rev);
            assert_eq!(anchor.range_utf8, 0..prefix.len());
            assert_eq!(anchor.text_bounds, v.projection.viewport);
            let pane = v.ide.bounds.unwrap();
            assert!(anchor.text_bounds.left() > pane.left());
            assert_eq!(anchor.text_bounds.right(), v.text_room(pane).right());
            assert!(anchor.first_row.top() < anchor.last_row.top());
            for edge in [anchor.first_row, anchor.last_row] {
                assert_eq!(edge.intersect(&anchor.text_bounds), edge);
                assert!(edge.size.width > gpui::px(0.));
            }
            v.select(prefix.len(), 0, false, window, cx);
            assert_eq!(v.selection_pill_anchor(), Some(anchor));
            v.dragging = true;
            assert!(v.selection_pill_anchor().is_none());
            v.dragging = false;
            v.ime.composing = true;
            assert!(v.selection_pill_anchor().is_none() && v.selected_text().is_none());
            v.ime.composing = false;
            v.projection.scrub(1.);
            cx.notify();
        })
    });
    visual.run_until_parked();
    app.read(|cx| assert!(editor.read(cx).selection_pill_anchor().is_none()));
}

#[test]
fn source_link_selects_utf8_range_and_reveals_the_first_line() {
    let prefix = "line\n".repeat(100);
    let tail = format!("\u{7532}\u{4e59}\n{}", "end\n".repeat(200));
    let start = prefix.len();
    let (app, mut visual, editor) = mounted(&format!("{prefix}{tail}"));
    visual.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.select_range(start + 1..start + 4, window, cx);
            assert_eq!(v.selected_range(), start..start + 3);
            v.select_range(start..usize::MAX, window, cx);
            assert_eq!(v.selected_range(), start..start + tail.len());
            assert_eq!(v.selection().head_utf8, start);
            assert_eq!(v.pulse.map(|p| p.0), Some(start));
            assert!(v.follow.is_none());
        })
    });
    visual.run_until_parked();
    app.read(|cx| {
        let view = editor.read(cx);
        let first = view.projection.bounds(start).expect("first line revealed");
        assert!(view.projection.viewport.contains(&first.origin));
    });
}
