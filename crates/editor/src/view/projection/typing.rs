use super::*;
use crate::view::{
    SyntaxRole,
    tests::{hints_at, mounted},
};
use std::time::Duration;

fn document() -> String {
    let paragraphs =
        format!("{}\n\n", "中文长段落，测试自动换行与滚动位置。".repeat(12)).repeat(30);
    format!(
        "{paragraphs}#let n = 42\n= Heading\n// comment\n#let s = \"甲文乙\"\n$alpha + beta$\n#rgb(12, 34, 56)\n= Fold\n隐藏的正文\n= Next\n{paragraphs}"
    )
}

fn ink(view: &EditorView, at: usize, role: SyntaxRole) {
    let actual = view
        .projection
        .frame
        .iter()
        .flat_map(|g| &g.spans)
        .find(|s| s.range_utf8.contains(&at))
        .map(|s| s.role);
    assert_eq!(actual, Some(role), "byte {at}");
}

fn hints(view: &EditorView) -> Vec<usize> {
    view.projection
        .rows()
        .flat_map(|(r, _)| &r.pieces)
        .filter(|p| matches!(p.ink, Ink::Hint(..)) && p.width > 0.)
        .map(|p| p.source.start)
        .collect()
}

fn stable(view: &EditorView, scroll: f64, resets: usize) {
    assert!(scroll > 0.);
    assert!(
        (view.projection.scroll_y - scroll).abs() < 0.5,
        "scroll {scroll} -> {}",
        view.projection.scroll_y
    );
    assert_eq!(view.projection.tree.resets, resets);
}

#[test]
fn idle_layout_reuses_metrics_and_replacements_and_scroll_only_slices_new_bands() {
    let (_, mut visual, editor) = mounted(&"abc\n".repeat(300));
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let anchors: Vec<_> = (0..300).map(|i| 4 * i + 1).collect();
            hints_at(v, &anchors, &[], cx);
            let mut p = std::mem::take(&mut v.projection);
            let font = p.font.clone().unwrap();
            let bounds = v.ide.bounds.unwrap();
            p.layout(v, bounds, font.clone(), w);
            let resolves = METRIC_RESOLVES.get();
            let builds = REPLACEMENT_BUILDS.get();
            let slices = HINT_SLICES.get();
            for _ in 0..20 {
                p.layout(v, bounds, font.clone(), w);
            }
            assert_eq!(HINT_SLICES.get(), slices);
            p.seek_line(&v.committed, 150);
            p.layout(v, bounds, font.clone(), w);
            assert!(HINT_SLICES.get() > slices);
            assert_eq!(METRIC_RESOLVES.get(), resolves);
            assert_eq!(REPLACEMENT_BUILDS.get(), builds);
            p.replacements_changed();
            p.layout(v, bounds, font.clone(), w);
            assert_eq!(REPLACEMENT_BUILDS.get(), builds + 1);
            v.palette.metrics.editor_font_size += 1.;
            p.layout(v, bounds, font, w);
            assert_eq!(METRIC_RESOLVES.get(), resolves + 1);
            assert!(
                !p.font_metrics
                    .as_ref()
                    .unwrap()
                    .matches(v.palette.metrics.editor_font_size, w.scale_factor() + 0.5)
            );
            v.projection = p;
        })
    });
}

#[test]
fn chinese_composition_projects_each_frame_and_restores_on_cancel() {
    let src = document();
    let at = src.find("文乙").unwrap();
    let (app, mut visual, editor) = mounted(&src);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let rgb = src.find("12,").unwrap();
            hints_at(
                v,
                &[src.find("n =").unwrap() + 1, src.find("s =").unwrap() + 1],
                &[rgb, rgb + 4, rgb + 8],
                cx,
            );
            v.set_soft_wrap(true, w, cx);
            v.select(at, at + 3, false, w, cx);
            v.projection.reveal(at, true);
            let line = v.committed.offset_to_point(src.find("Fold").unwrap()).row;
            assert!(v.set_folded(line, true, cx));
        })
    });
    visual.run_until_parked();
    let (scroll, resets, folded, original, spans) = app.read(|cx| {
        let v = editor.read(cx);
        (
            v.projection.scroll_y,
            v.projection.tree.resets,
            v.decorations.folded[0].clone(),
            hints(v),
            v.decorations.spans.clone(),
        )
    });
    assert_eq!(original.len(), 5);
    let check = |len: usize, composing: bool| {
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(v.ime.composing, composing);
            stable(v, scroll, resets);
            let shift = |b| if b > at { b - 3 + len } else { b };
            ink(v, src.find("Heading").unwrap(), SyntaxRole::Heading);
            ink(v, at, SyntaxRole::String);
            ink(v, shift(src.find("rgb").unwrap()), SyntaxRole::Function);
            assert_eq!(
                hints(v),
                original.iter().copied().map(shift).collect::<Vec<_>>()
            );
            let range = shift(folded.start)..shift(folded.end);
            assert!(
                v.projection
                    .frame
                    .iter()
                    .flat_map(|g| &g.items)
                    .any(
                        |item| matches!(item.visual, ReplacementKind::Fold) && item.source == range
                    )
            );
            assert_eq!(
                v.fold_state(v.text().offset_to_point(range.start).row),
                Some(true)
            );
            if composing {
                assert_eq!(v.snapshot(), src.as_str());
                assert_eq!(v.decorations.spans, spans);
            }
        })
    };
    for commit in [false, true] {
        for syllable in ["z", "zh", "zhong", "中"] {
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    let range = v.ime.marked.clone().unwrap_or(at..at + 3);
                    v.ime_update(range, syllable, None, w, cx);
                    assert!(!v.insert_text(None, "blocked", w, cx));
                    v.history_step(true, w, cx);
                })
            });
            visual.run_until_parked();
            check(syllable.len(), true);
        }
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                if commit {
                    v.ime_commit(v.ime.marked.clone().unwrap(), "中文", w, cx);
                } else {
                    v.cancel_preedit(w, cx);
                    assert_eq!(v.selected_range(), at..at + 3);
                    assert_eq!(v.decorations.spans, spans);
                }
            })
        });
        visual.run_until_parked();
        check(if commit { 6 } else { 3 }, false);
    }
    app.read(|cx| {
        assert_eq!(
            editor.read(cx).snapshot(),
            src.replacen("甲文乙", "甲中文乙", 1).as_str()
        )
    });
}

#[test]
fn rapid_typing_keeps_ink_and_hints_before_and_after_superseded_parses() {
    use SyntaxRole::*;
    let src = document();
    let (app, mut visual, editor) = mounted(&src);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let rgb = src.find("12,").unwrap();
            hints_at(
                v,
                &[src.find("n =").unwrap() + 1, src.find("s =").unwrap() + 1],
                &[rgb, rgb + 4, rgb + 8],
                cx,
            );
            v.set_soft_wrap(true, w, cx);
            let at = src.find("甲文乙").unwrap();
            v.select(at, at, false, w, cx);
            v.projection.reveal(at, true);
        })
    });
    visual.run_until_parked();
    let (scroll, resets) = app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(hints(v).len(), 5);
        (v.projection.scroll_y, v.projection.tree.resets)
    });
    for (needle, offset, key, role) in [
        ("Heading", 3, "中", Heading),
        ("comment", 3, "文", Comment),
        ("甲文乙", 3, "字", String),
        ("alpha", 2, "a", MathSymbol),
        ("12,", 1, "3", Number),
    ] {
        let at =
            app.read(|cx| editor.read(cx).snapshot().to_string().find(needle).unwrap() + offset);
        for batch in 0..3 {
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    // Force the first request to finish behind two newer edits.
                    for i in 0..3 {
                        let pos = at + (batch * 3 + i) * key.len();
                        assert!(v.replace(pos..pos, key, None, w, cx));
                        let mut p = std::mem::take(&mut v.projection);
                        let visible =
                            p.layout(v, v.ide.bounds.unwrap(), p.font.clone().unwrap(), w);
                        v.projection = p;
                        v.analyze(visible, cx);
                        ink(v, pos, role);
                        assert_eq!(hints(v).len(), 5);
                        stable(v, scroll, resets);
                    }
                })
            });
            visual.executor().advance_clock(Duration::from_millis(40));
            visual.run_until_parked();
            app.read(|cx| {
                let v = editor.read(cx);
                ink(v, at, role);
                assert_eq!(hints(v).len(), 5);
                stable(v, scroll, resets);
            });
        }
    }
}

#[test]
fn committed_analysis_can_finish_or_start_during_composition() {
    let source = "#let n = 1\n";
    for in_flight in [false, true] {
        let (app, mut visual, editor) = mounted(source);
        let at = source.len();
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.replace(at..at, "#rgb(1,2,3)", None, w, cx));
                hints_at(v, &[6], &[at + 5, at + 7, at + 9], cx);
                if in_flight {
                    v.analyze(0..v.committed.len(), cx);
                }
                v.ime_update(at..at, "zhong", None, w, cx);
            })
        });
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            assert!(v.ime.composing);
            assert_eq!(hints(v), [6, at + 10, at + 12, at + 14]);
            ink(v, at + 6, SyntaxRole::Function);
            assert_eq!(v.snapshot(), "#let n = 1\n#rgb(1,2,3)");
        });
        visual.update(|w, cx| editor.update(cx, |v, cx| v.cancel_preedit(w, cx)));
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(hints(v), [6, at + 5, at + 7, at + 9]);
            ink(v, at + 1, SyntaxRole::Function);
        });
    }
}

#[test]
fn malformed_expressions_keep_shifted_hints_until_repaired() {
    for (source, delimiter) in [
        ("#let color = rgb(1, 2, 3)\n#let n = 1\n#image(\"ok\")", ")"),
        ("#let s = \"words\"\n#let n = 1\n#rgb(1,2,3)", "\"\n"),
        ("#{rgb(1, 2, 3)}\n#let n = 1\n#rgb(1,2,3)", "}"),
    ] {
        let at = source.find(delimiter).unwrap();
        let (mut app, mut visual, editor) = mounted(source);
        let n = source.find("n =").unwrap() + 1;
        let args = source.find("rgb(").unwrap() + 4;
        let step = if source.contains("1, 2") { 3 } else { 2 };
        editor.update(&mut app, |v, cx| {
            hints_at(
                v,
                &[n, source.find(" =").unwrap()],
                &[args, args + step, args + step * 2],
                cx,
            )
        });
        visual.run_until_parked();
        let before = app.read(|cx| hints(editor.read(cx)));
        assert!(before.len() >= 5);
        for repair in [false, true] {
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    if repair {
                        v.history_step(true, w, cx);
                    } else {
                        assert!(v.replace(at..at + 1, "", None, w, cx));
                    }
                })
            });
            visual.run_until_parked();
            app.read(|cx| {
                let v = editor.read(cx);
                let expected = before
                    .iter()
                    .map(|&b| b - usize::from(!repair && b > at))
                    .collect::<Vec<_>>();
                assert_eq!(hints(v), expected, "{delimiter:?} repair {repair}");
                let call = source.rfind('#').unwrap() + 1 - usize::from(!repair);
                ink(v, call, SyntaxRole::Function);
            });
        }
    }
}
