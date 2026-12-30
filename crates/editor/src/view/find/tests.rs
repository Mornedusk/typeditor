use super::*;
use crate::view::tests::mounted;

fn literal(s: &str) -> FindQuery {
    FindQuery {
        pattern: s.into(),
        ..Default::default()
    }
}

#[test]
fn literal_unicode_case_whole_word_and_scope() {
    let text = Rope::from("你好 K K k k_ sky K+ $x. $X.");
    let mut query = literal("k");
    query.whole_word = true;
    assert_eq!(query.search(&text).matches, [7..8, 9..12, 13..14, 22..23]);
    query.case_sensitive = true;
    assert_eq!(query.search(&text).matches, std::slice::from_ref(&(13..14)));
    query.in_selection = Some(15..16);
    assert!(query.search(&text).matches.is_empty());
    query.in_selection = Some(2..6);
    assert!(query.search(&text).error.is_some());
    assert_eq!(literal("$x.").search(&text).matches.len(), 2);
    assert_eq!(literal("").search(&text), FindMatches::default());
}

#[test]
fn incremental_search_agrees_with_fresh_scan_at_every_boundary() {
    let s = "ab aa aaa aaaaaaaa aaaaaaaa 你好 Ka k 你好 aa abc aa 中文";
    let old = Rope::from(s);
    for mut query in [literal("aa"), literal("你好"), literal("k"), literal("a")] {
        query.whole_word = query.pattern == "a";
        for (at, ch) in s.char_indices() {
            for inserted in ["", "aa", " 中 ", "k"] {
                let range = at..at + ch.len_utf8();
                let mut text = old.clone();
                text.try_remove(range.clone()).unwrap();
                text.try_insert(at, inserted).unwrap();
                let mut state = State::new(query.clone(), &old, 0, FindQuery::compile);
                state.edit(
                    &buffer::EditShift {
                        removed: range,
                        inserted: inserted.len(),
                        ..Default::default()
                    },
                    &text,
                    at,
                );
                assert_eq!(
                    state.result.matches,
                    query.search(&text).matches,
                    "{query:?} {at} {inserted}"
                );
            }
        }
    }
}

#[test]
fn navigation_wraps_and_reveals_without_stealing_focus_or_moving_visible_rows() {
    let (_, mut visual, editor) = mounted("alpha\nALPHA\nalpha");
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let focused = v.focus.is_focused(w);
            let top = v.projection.scroll_metrics().0;
            v.set_find_query(Some(literal("alpha")), cx);
            assert_eq!(v.find_status().active_1based, 1);
            assert_eq!(v.selected_range(), 0..5);
            assert!(v.find_prev(cx));
            assert_eq!(v.selected_range(), 12..17);
            assert!(v.find_next(cx));
            assert_eq!(v.selected_range(), 0..5);
            assert!(v.find_next(cx));
            assert_eq!(v.find_status().active_1based, 2);
            assert_eq!(v.selected_range(), 6..11);
            assert_eq!(v.focus.is_focused(w), focused);
            assert_eq!(v.projection.scroll_metrics().0, top);
            v.set_find_query(None, cx);
            assert_eq!(v.find_status(), FindStatus::default());
            assert!(!v.find_next(cx));
        })
    });
}

#[test]
fn scoped_replace_all_one_commit_undo_redo_and_live_edit() {
    let src = "cat CAT Cat cat cat";
    let (_, mut visual, editor) = mounted(src);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let mut query = literal("cat");
            query.in_selection = Some(4..15);
            v.set_find_query(Some(query), cx);
            assert!(v.find_status().in_selection);
            let opts = ReplaceOptions {
                replacement: "tIGer".into(),
                preserve_case: true,
            };
            let rev = v.revision();
            assert_eq!(v.replace_all(&opts, cx), 3);
            assert_eq!(v.revision().0, rev.0 + 1);
            assert_eq!(v.committed.to_string(), "cat TIGER Tiger tiger cat");
            assert_eq!(v.find_status().total, 0);
            v.history_step(true, w, cx);
            assert_eq!(v.committed.to_string(), src);
            assert_eq!(v.find_status().total, 3);
            v.history_step(false, w, cx);
            assert_eq!(v.committed.to_string(), "cat TIGER Tiger tiger cat");
            v.history_step(true, w, cx);
            assert!(v.replace(0..0, "猫", None, w, cx));
            assert_eq!(v.find.result.matches, [7..10, 11..14, 15..18]);
            assert!(v.replace_active(&opts, cx));
            assert_eq!(v.selected_range(), 13..16);
            assert_eq!(v.find_status().total, 2);
            assert!(v.replace(13..16, "dog", None, w, cx));
            assert_eq!(v.find_status().total, 1);
            v.history_step(true, w, cx);
            assert_eq!(v.find_status().total, 2);
        })
    });
}

#[test]
fn replace_all_preserves_syntax_math_and_review_between_hits() {
    let source = "cat $x$ #let value = 1\ncat";
    let (_, mut visual, editor) = mounted(source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let value = source.find("value").unwrap();
            let check = |view: &EditorView, offset: usize| {
                assert_eq!(
                    view.inline_diff_hunks()[0].replace_utf8,
                    value + offset..value + offset + 5
                );
                assert!(
                    view.spans
                        .iter()
                        .any(|s| s.range_utf8.contains(&(value + offset)))
                );
                assert!(
                    view.analysis
                        .atoms
                        .iter()
                        .any(|a| a.source == (4 + offset..7 + offset))
                );
            };
            v.set_inline_diff(
                vec![InlineDiffHunk {
                    id: 1,
                    replace_utf8: value..value + 5,
                    inserted: "answer".into(),
                }],
                cx,
            );
            check(v, 0);
            v.set_find_query(Some(literal("cat")), cx);
            assert_eq!(
                v.replace_all(
                    &ReplaceOptions {
                        replacement: "tiger".into(),
                        preserve_case: false
                    },
                    cx
                ),
                2
            );
            check(v, 2);
            v.history_step(true, w, cx);
            check(v, 0);
        })
    });
}

#[test]
fn regex_errors_captures_and_zero_width_advance() {
    let (_, mut visual, editor) = mounted("x1 x2");
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            let mut q = literal("[");
            q.use_regex = true;
            v.set_find_query(Some(q.clone()), cx);
            assert!(v.find_status().error.is_some());
            assert!(!v.replace_active(&ReplaceOptions::default(), cx));
            q.pattern = r"x(\d)".into();
            v.set_find_query(Some(q.clone()), cx);
            let opts = ReplaceOptions {
                replacement: "$$$1".into(),
                preserve_case: false,
            };
            assert_eq!(v.replace_all(&opts, cx), 2);
            assert_eq!(v.committed.to_string(), "$1 $2");
            q.pattern = r"\b".into();
            v.set_find_query(Some(q), cx);
            assert_eq!(v.find_status().total, 4);
            let before = v.selected_range();
            assert!(v.replace_active(&Default::default(), cx));
            assert_ne!(v.selected_range(), before);
        })
    });
}

#[test]
fn custom_matcher_reveals_a_distant_hit_then_keeps_its_position() {
    let source = format!("{}needle 7\n", "body\n".repeat(150));
    let (app, mut visual, editor) = mounted(&source);
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            v.set_find_query_with_matcher(
                literal("number"),
                |_| Regex::new("[0-9]+").map_err(|e| e.to_string()),
                cx,
            );
        })
    });
    visual.run_until_parked();
    let scroll = || {
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(v.selected_text().unwrap().0, "7");
            let b = v
                .projection
                .bounds(v.selection.head_utf8)
                .expect("revealed row");
            assert!(v.projection.viewport.contains(&b.center()));
            v.projection.scroll_metrics().0
        })
    };
    let before = scroll();
    assert!(before > 0.);
    visual.update(|_, cx| editor.update(cx, |v, cx| assert!(v.find_next(cx))));
    visual.run_until_parked();
    assert_eq!(scroll(), before);
}

#[test]
fn preedit_does_not_mutate_find_or_accept_replacement() {
    let (_, mut visual, editor) = mounted("cat cat");
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_find_query(Some(literal("cat")), cx);
            v.ime_update(0..3, "中文", None, w, cx);
            assert_eq!(v.find_status().total, 2);
            assert_eq!(v.replace_all(&Default::default(), cx), 0);
            assert!(!v.find_next(cx));
            v.ime_commit(0..6, "文", w, cx);
            assert_eq!(v.find.result.matches, std::slice::from_ref(&(4..7)));
        })
    });
}
