use super::*;
use crate::view::tests::mounted;

fn ranges(state: &State) -> Vec<Range<usize>> {
    state
        .result
        .touching(0..usize::MAX)
        .map(|(r, _)| r)
        .collect()
}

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
                let mut state = State::default();
                state.install(Some(query.clone()), &old, 0, 0, FindQuery::compile);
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
                    ranges(&state),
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
            assert_eq!(ranges(&v.find), [7..10, 11..14, 15..18]);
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
                    view.applied_diff_hunks()[0].current_utf8,
                    value + offset..value + offset + 5
                );
                assert!(
                    view.decorations
                        .spans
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
            v.set_applied_diff(
                vec![AppliedInlineHunk {
                    id: 1,
                    current_utf8: value..value + 5,
                    baseline_removed: "answer".into(),
                    removed_emphasis: vec![],
                    added_emphasis: vec![],
                }],
                w,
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
            v.history_step(false, w, cx);
            check(v, 2);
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
            assert_eq!(ranges(&v.find), std::slice::from_ref(&(4..7)));
        })
    });
}

#[test]
fn replacement_templates_match_workspace_search() {
    use typeditor_core::{ReplaceSpec, SearchQuery, replace_in_text};

    for (text, pattern, replacement, preserve_case, expected) in [
        ("foo", "(foo)", "$1suffix", false, "foosuffix"),
        (
            "foo",
            "(?P<name>foo)",
            r"$0/${1}/${name}/$$/$$1/$1suffix",
            false,
            "foo/foo/foo/$/$1/foosuffix",
        ),
        ("foo", "(foo)", r"x\ny\tz\\w\q", false, "x\ny\tz\\w\\q"),
        ("foo", "(foo)", r"$1\n\t\\", false, "foo\n\t\\"),
        (
            "AB ab Ab aB",
            "(ab)",
            "$1sUfFiX",
            true,
            "ABSUFFIX absuffix Absuffix aBsUfFiX",
        ),
        ("Ab", "(ab)", "-tIGER", true, "-Tiger"),
    ] {
        let query = SearchQuery {
            pattern: pattern.into(),
            use_regex: true,
            ..Default::default()
        };
        let spec = ReplaceSpec {
            replacement: replacement.into(),
            preserve_case,
        };
        let (workspace, n) = replace_in_text(text, &query, &spec).expect("valid pattern");
        assert_eq!(workspace, expected);
        let (_, mut visual, editor) = mounted(text);
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                v.set_find_query(
                    Some(FindQuery {
                        use_regex: true,
                        ..literal(pattern)
                    }),
                    cx,
                );
                let opts = ReplaceOptions {
                    replacement: replacement.into(),
                    preserve_case,
                };
                assert_eq!(v.replace_all(&opts, cx), n);
                assert_eq!(v.committed.to_string(), workspace);
            })
        });
    }
}

#[test]
fn regex_replacement_expands_unicode_hits_on_and_across_lines() {
    let gap = "·".repeat(1024);
    let source = format!("prefix\n前 文1 {gap} 文2\n起🙂\n承猫\n末");
    let (_, mut visual, editor) = mounted(&source);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_find_query(
                Some(FindQuery {
                    use_regex: true,
                    ..literal(r"(文)\d|(🙂\n承)猫")
                }),
                cx,
            );
            let opts = ReplaceOptions {
                replacement: "<$1$2/$0>".into(),
                preserve_case: false,
            };
            assert_eq!(v.replace_all(&opts, cx), 3);
            let expected = format!("prefix\n前 <文/文1> {gap} <文/文2>\n起<🙂\n承/🙂\n承猫>\n末");
            assert_eq!(v.committed.to_string(), expected);
            v.history_step(true, w, cx);
            assert_eq!(v.committed.to_string(), source);
            v.history_step(false, w, cx);
            assert_eq!(v.committed.to_string(), expected);
        })
    });
}

#[test]
fn regex_replacement_preserves_document_anchors_and_crlf_context() {
    for (source, pattern, replacement, count, expected) in [
        (
            "foo\nfoo\nfoo",
            r"(\Afoo)|(foo)",
            "$1<$0>",
            3,
            "foo<foo>\n<foo>\n<foo>",
        ),
        (
            "bar\nbar\nbar",
            r"(bar\z)|(bar)",
            "$1<$0>",
            3,
            "<bar>\n<bar>\nbar<bar>",
        ),
        (
            "foo\nfoo\n\n!later",
            r"(?x)(foo\n*\z)|(foo) # trailing comment",
            "$1<$0>",
            2,
            "<foo>\n<foo>\n\n!later",
        ),
        (
            "prefix\r\n甲\r\n乙\r\nsuffix",
            r"(?mR)^(甲)\r\n|(乙)$",
            "<$1|$2|$0>",
            2,
            "prefix\r\n<甲||甲\r\n><|乙|乙>\r\nsuffix",
        ),
        (
            "prefix\r\n甲\r\n suffix",
            r"(\r\n\b)",
            "<$1/$0>",
            1,
            "prefix<\r\n/\r\n>甲\r\n suffix",
        ),
        ("甲\r\n乙", r"(?mR)^|$", "<$0>", 4, "<>甲<>\r\n<>乙<>"),
    ] {
        let (_, mut visual, editor) = mounted(source);
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                v.set_find_query(
                    Some(FindQuery {
                        use_regex: true,
                        ..literal(pattern)
                    }),
                    cx,
                );
                let opts = ReplaceOptions {
                    replacement: replacement.into(),
                    preserve_case: false,
                };
                assert_eq!(v.replace_all(&opts, cx), count, "{pattern}");
                assert_eq!(v.committed.to_string(), expected, "{pattern}");
            })
        });
    }
}

#[test]
fn regex_replacement_bounds_capture_retry_for_tiny_hit_in_large_document() {
    let tail = "unrelated text ".repeat(INLINE_BYTES / 10) + "!";
    let source = format!("foo甲\n{tail}");
    for pattern in [
        r"foo[^!]*\z|(f)(?P<tail>oo)",
        r"foo[^\x00!]*\z|(f)(?P<tail>oo)",
    ] {
        let (_, mut visual, editor) = mounted(&source);
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                v.set_find_query(
                    Some(FindQuery {
                        use_regex: true,
                        ..literal(pattern)
                    }),
                    cx,
                );
            })
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                assert_eq!(v.find_status().total, 1);
                let hit = v.find.result.matches.get(0).expect("published hit");
                assert_eq!(hit, 0.."foo".len());
                assert_eq!(capture_lines(&v.committed, &hit), 0.."foo甲\n".len());
                let revision = v.revision();
                let opts = ReplaceOptions {
                    replacement: "<$0/$1/${tail}/$$$0/${00}/$$0>".into(),
                    preserve_case: false,
                };
                assert_eq!(v.replace_all(&opts, cx), 1, "{pattern}");
                assert_eq!(v.revision().0, revision.0 + 1);
                let expected = format!("<foo/f/oo/$foo/foo/$0>甲\n{tail}");
                assert_eq!(v.committed.to_string(), expected);
            })
        });
    }
}

#[test]
fn regex_replace_advances_after_publication_and_respects_selection_scope() {
    let (_, mut visual, editor) = mounted("foo foo foo");
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            let query = FindQuery {
                use_regex: true,
                in_selection: Some(0..7),
                ..literal("(foo)")
            };
            v.set_find_query(Some(query), cx);
            let opts = ReplaceOptions {
                replacement: "$1suffix".into(),
                preserve_case: false,
            };
            assert!(v.replace_active(&opts, cx));
            assert_eq!(v.committed.to_string(), "foosuffix foo foo");
            assert!(v.find_status().pending);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let v = editor.read(cx);
        assert!(!v.find_status().pending);
        assert_eq!(ranges(&v.find), [0..3, 10..13]);
        assert_eq!(v.selected_range(), 10..13);
    });
}

#[test]
fn stale_highlights_shift_but_cannot_replace_and_latest_revision_wins() {
    let (_, mut visual, editor) = mounted("foo bar foo");
    let query = FindQuery {
        use_regex: true,
        ..literal("foo|中")
    };
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_find_query(Some(query.clone()), cx);
            assert!(v.replace(0..0, "中", None, w, cx));
            let first = v.find.running.clone().expect("scan dispatched");
            assert!(v.find_status().pending);
            assert_eq!(ranges(&v.find), [3..6, 11..14]);
            assert!(v.replace(4..5, "文", None, w, cx));
            assert!(first.load(Relaxed));
            assert_eq!(ranges(&v.find), std::slice::from_ref(&(13..16)));
            let rev = v.revision();
            assert!(!v.replace_active(&Default::default(), cx));
            assert_eq!(v.replace_all(&Default::default(), cx), 0);
            assert!(!v.find_next(cx));
            assert_eq!(v.revision(), rev);
            assert!(v.replace(0..3, "foo中", None, w, cx));
            assert!(Arc::ptr_eq(
                &first,
                v.find.running.as_ref().expect("single flight")
            ));
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            assert!(!v.find_status().pending);
            assert_eq!(v.selected_range(), 6..6);
            assert_eq!(ranges(&v.find), query.search(&v.committed).matches);
            assert_eq!(v.replace_all(&Default::default(), cx), 3);
        })
    });
}

#[test]
fn changed_query_retriggers_on_same_revision_without_stealing_cursor() {
    let src = "中".repeat(INLINE_BYTES / 3 + 1) + "foo bar";
    let (_, mut visual, editor) = mounted(&src);
    let query = |pattern| FindQuery {
        use_regex: true,
        ..literal(pattern)
    };
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_find_query(Some(query("中")), cx);
            let token = v.find.running.clone().expect("large scan dispatched");
            v.set_find_query(Some(query("bar$")), cx);
            assert!(token.load(Relaxed));
            assert!(v.find_status().pending);
            v.select(3, 3, false, w, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            assert!(!v.find_status().pending);
            assert_eq!(v.selected_range(), 3..3);
            assert_eq!(
                ranges(&v.find),
                std::slice::from_ref(&(src.len() - 3..src.len()))
            );
            v.set_find_query(Some(query("中")), cx);
            v.set_find_query(None, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| assert_eq!(editor.read(cx).find_status(), FindStatus::default()));
}

#[test]
fn overlapping_literal_defers_unbounded_repair() {
    let src = "a".repeat(INLINE_BYTES * 2);
    let (_, mut visual, editor) = mounted(&src);
    let query = literal("aa");
    visual.update(|_, cx| editor.update(cx, |v, cx| v.set_find_query(Some(query.clone()), cx)));
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(!v.find_status().pending);
            assert!(v.replace(0..0, "a", None, w, cx));
            assert!(v.find_status().pending);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let v = editor.read(cx);
        assert!(!v.find_status().pending);
        assert_eq!(ranges(&v.find), query.search(&v.committed).matches);
    });
}

#[test]
fn distant_literal_edits_keep_index_order_and_utf8_boundaries() {
    let mut text = Rope::from("中aa文a 中 aa".repeat(128).as_str());
    let query = literal("aa");
    let mut state = State::default();
    state.install(Some(query.clone()), &text, 0, 0, FindQuery::compile);
    for i in 0..180 {
        let at = text.floor_char_boundary(i * 7919 % text.len());
        let end = text.ceil_char_boundary((at + (i % 5)).min(text.len()));
        let insert = ["aa", "中", "", "a文a"][i % 4];
        text.try_remove(at..end).expect("valid range");
        text.try_insert(at, insert).expect("valid boundary");
        state.edit(
            &buffer::EditShift {
                removed: at..end,
                inserted: insert.len(),
                ..Default::default()
            },
            &text,
            at,
        );
        assert_eq!(ranges(&state), query.search(&text).matches, "edit {i}");
    }
}
