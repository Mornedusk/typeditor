use super::*;
use crate::view::tests::{hints_at, mounted};
use typeditor_core::contracts::{DiagnosticItem, Severity};

#[test]
fn unchanged_ranges_survive_rope_chunks_and_partial_utf8_matches() {
    let middle = "same 中🙂\r\n".repeat(1000);
    for (old, new, expected_old, expected_new) in [
        (
            format!("{middle}一{middle}"),
            format!("{middle}乀{middle}"),
            "一",
            "乀",
        ),
        (
            format!("{middle}甲{middle}"),
            format!("{middle}🙂{middle}"),
            "甲",
            "🙂",
        ),
        (middle.clone(), format!("{middle}🙂"), "", "🙂"),
        (format!("🙂{middle}"), middle.clone(), "🙂", ""),
        (middle.clone(), middle.clone(), "", ""),
    ] {
        let (a, b) = changed_ranges(&Rope::from(old.as_str()), &new);
        assert_eq!(&old[a.clone()], expected_old);
        assert_eq!(&new[b.clone()], expected_new);
        assert_eq!(&old[..a.start], &new[..b.start]);
        assert_eq!(&old[a.end..], &new[b.end..]);
    }
}

#[test]
fn identity_sync_only_updates_revision() {
    let (mut app, mut visual, editor) = mounted("#let n = 42\n🙂");
    let mut events = app.events::<EditorEvent, _>(&editor);
    let notifications = std::rc::Rc::new(std::cell::Cell::new(0));
    let _observe = app.update(|cx| {
        let notifications = notifications.clone();
        cx.observe(&editor, move |_, _| {
            notifications.set(notifications.get() + 1)
        })
    });
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let state = (
                v.cursor_serial,
                v.decorations.diagnostics_serial,
                v.projection.edit_counts(),
                v.projection.scroll_metrics(),
                v.history.undo.len(),
                v.history.redo.len(),
            );
            assert!(!v.apply_external_reload(FileRev(2), &[], w, cx));
            assert!(!v.apply_external_reload(FileRev(3), &[(9..11, "42".into())], w, cx));
            assert!(!v.reload_document_incremental(FileRev(4), "#let n = 42\n🙂", w, cx));
            assert_eq!(v.revision(), FileRev(4));
            assert_eq!(v.selection().rev, FileRev(4));
            assert!(!v.apply_external_reload(FileRev(2), &[], w, cx));
            assert_eq!(v.revision(), FileRev(2));
            assert_eq!(v.selection().rev, FileRev(2));
            assert_eq!(
                state,
                (
                    v.cursor_serial,
                    v.decorations.diagnostics_serial,
                    v.projection.edit_counts(),
                    v.projection.scroll_metrics(),
                    v.history.undo.len(),
                    v.history.redo.len(),
                )
            );
            assert!(!v.dirty.is_dirty());
        })
    });
    visual.run_until_parked();
    assert!(events.try_recv().is_err());
    assert_eq!(notifications.get(), 0);
}

#[test]
fn invalid_batches_and_ime_leave_document_and_history_intact() {
    let (mut app, mut visual, editor) = mounted("甲🙂乙");
    let mut events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            for edits in [
                vec![(0..3, "a".into()), (4..7, "b".into())],
                vec![(0..3, "a".into()), (1..3, "b".into())],
                vec![(3..7, "a".into()), (0..3, "b".into())],
                vec![(0..3, "a".into()), (Range { start: 7, end: 3 }, "b".into())],
                vec![(0..3, "a".into()), (7..11, "b".into())],
            ] {
                assert!(!v.apply_external_reload(FileRev(2), &edits, w, cx));
            }
            let initial = v.projection.edit_counts();
            assert!(v.history.undo.is_empty());
            assert_eq!(v.revision(), FileRev(1));
            assert_eq!(v.snapshot(), Rope::from("甲🙂乙"));
            v.ime_update(3..7, "中", None, w, cx);
            let projection = v.projection.edit_counts();
            assert_eq!(projection, (initial.0, initial.1 + 1));
            let marked = v.ime.marked.clone();
            let selection = v.selection();
            assert!(!v.apply_external_reload(FileRev(2), &[(0..3, "a".into())], w, cx));
            assert!(!v.reload_document_incremental(FileRev(2), "replacement", w, cx));
            assert_eq!(v.selection(), selection);
            assert_eq!(v.ime.marked, marked);
            assert!(v.ime.composing);
            assert_eq!(v.revision(), FileRev(1));
            assert_eq!(v.snapshot(), Rope::from("甲🙂乙"));
            assert_eq!(v.text(), &Rope::from("甲中乙"));
            assert_eq!(v.projection.edit_counts(), projection);
            assert!(v.history.undo.is_empty());
        })
    });
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, EditorEvent::Committed(_)));
    }
}

#[test]
fn disjoint_utf8_edits_undo_and_redo_as_one_step_with_prior_history() {
    let (mut app, mut visual, editor) = mounted("甲🙂乙\nkeep\n末");
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.replace(0..0, "x", None, w, cx));
            v.select(13, 4, false, w, cx);
        })
    });
    let mut events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.apply_external_reload(
                FileRev(9),
                &[
                    (1..4, "ab".into()),
                    (13..14, "中".into()),
                    (17..20, "".into())
                ],
                w,
                cx
            ));
            assert_eq!(v.snapshot(), Rope::from("xab🙂乙\nk中ep\n"));
            assert_eq!(v.ends(), (12, 3));
            assert_eq!(v.history.undo.len(), 2);
            let Some(Entry::Sparse(change)) = v.history.top(true) else {
                panic!("missing sparse change");
            };
            assert_eq!(change.splices.len(), 3);
        })
    });
    assert!(matches!(
        events.try_recv(),
        Ok(EditorEvent::SelectionChanged(_))
    ));
    assert!(events.try_recv().is_err());

    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.history_step(true, w, cx);
            assert_eq!(v.snapshot(), Rope::from("x甲🙂乙\nkeep\n末"));
            assert_eq!(v.ends(), (13, 4));
            assert_eq!(v.revision(), FileRev(12));
        })
    });
    let mut previous = Rope::from("xab🙂乙\nk中ep\n");
    let mut revision = FileRev(9);
    for _ in 0..3 {
        let EditorEvent::Committed(tx) = events.try_recv().unwrap() else {
            panic!("expected a VFS splice");
        };
        assert_eq!(tx.base_rev, revision);
        assert_eq!(tx.new_rev, FileRev(revision.0 + 1));
        previous.try_remove(tx.range_utf8.clone()).unwrap();
        previous
            .try_insert(tx.range_utf8.start, &tx.inserted)
            .unwrap();
        assert_eq!(tx.rope_snapshot.as_ref(), Some(&previous));
        revision = tx.new_rev;
    }
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.history_step(true, w, cx);
            assert_eq!(v.snapshot(), Rope::from("甲🙂乙\nkeep\n末"));
            v.history_step(false, w, cx);
            assert_eq!(v.snapshot(), Rope::from("x甲🙂乙\nkeep\n末"));
            v.history_step(false, w, cx);
            assert_eq!(v.snapshot(), Rope::from("xab🙂乙\nk中ep\n"));
            assert_eq!(v.ends(), (12, 3));
        })
    });
}

#[test]
fn sparse_replay_orders_shared_boundaries_and_guards_revision_overflow() {
    let (mut app, mut visual, editor) = mounted("abcd");
    let mut events = app.events::<EditorEvent, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.apply_external_reload(
                FileRev(u64::MAX - 2),
                &[
                    (0..1, "".into()),
                    (1..2, "".into()),
                    (2..2, "X".into()),
                    (2..2, "Y".into())
                ],
                w,
                cx,
            ));
            assert_eq!(v.snapshot(), Rope::from("XYcd"));
            v.history_step(true, w, cx);
            assert_eq!(v.snapshot(), Rope::from("XYcd"));
            assert_eq!(v.revision(), FileRev(u64::MAX - 2));
            assert!(matches!(v.history.top(true), Some(Entry::Sparse(_))));
            assert!(v.history.top(false).is_none());
        })
    });
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, EditorEvent::Committed(_)));
    }
    let change = Change::prepare(
        &Rope::from("abcd"),
        (0, 0),
        [(0..1, ""), (1..2, ""), (2..2, "X"), (2..2, "Y")],
    )
    .unwrap();
    let after = change
        .apply(&Rope::from("abcd"), false)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(after, Rope::from("XYcd"));
    assert_eq!(
        change.apply(&after, true).unwrap().pop().unwrap(),
        Rope::from("abcd")
    );
}

#[test]
fn reload_preserves_fold_spans_inlays_math_diagnostics_and_review() {
    let source = "front\n$x$\n#let n = 42\n= Heading\nhidden\n= Next\ntrailer\n";
    let (_, mut visual, editor) = mounted(source);
    let trailer = source.find("trailer").unwrap();
    let fold_line = 3;
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.set_folded(fold_line, true, cx));
            v.set_applied_diff(
                vec![
                    AppliedInlineHunk {
                        id: 1,
                        current_utf8: 0..5,
                        baseline_removed: "old front".into(),
                        removed_emphasis: vec![],
                        added_emphasis: vec![],
                    },
                    AppliedInlineHunk {
                        id: 2,
                        current_utf8: 15..16,
                        baseline_removed: "m".into(),
                        removed_emphasis: vec![],
                        added_emphasis: vec![],
                    },
                ],
                w,
                cx,
            );
            hints_at(v, &[17], &[], cx);
            v.decorations.diagnostics = Arc::new(diagnostics::Index::build(
                &v.path,
                &v.committed,
                &[DiagnosticItem {
                    file_path: Some(v.path.clone()),
                    severity: Severity::Warning,
                    line: None,
                    col: None,
                    byte_range: Some(15..16),
                    message: "diagnostic".into(),
                    hints: vec![],
                }],
            ));
        })
    });
    visual.run_until_parked();
    let lead = "新\n";
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let old_folded = v.decorations.folded.clone();
            assert_eq!(old_folded.len(), 1);
            let ink: Vec<_> = v
                .decorations
                .spans
                .iter()
                .filter(|r| r.range_utf8.start >= 7 && r.range_utf8.end <= trailer)
                .cloned()
                .collect();
            assert!(!ink.is_empty());
            let list = |v: &EditorView| {
                v.analysis
                    .atoms
                    .iter()
                    .find_map(|a| match &a.visual {
                        AtomVisual::Math(list) => Some((a.source.clone(), list.clone())),
                        _ => None,
                    })
                    .expect("mounted math atom")
            };
            let (math, before) = list(v);
            assert!(v.apply_external_reload(
                FileRev(8),
                &[(0..5, lead.into()), (trailer..trailer + 7, "尾".into())],
                w,
                cx,
            ));
            let shift = |r: Range<usize>| r.start - 1..r.end - 1;
            let (after_source, after) = list(v);
            assert_eq!(after_source, shift(math));
            assert!(Arc::ptr_eq(&before, &after));
            assert_eq!(v.decorations.folded, [shift(old_folded[0].clone())]);
            assert!(
                v.decorations
                    .folds
                    .iter()
                    .any(|fold| fold.start_line == fold_line + 1)
            );
            assert_eq!(v.analysis.hints[0].at, 16);
            let front = v.review.applied_by_id(1).expect("edited front");
            assert_eq!(front.current_utf8, 0..lead.len());
            assert_eq!(front.baseline_removed, "old front");
            let gap = v.review.applied_by_id(2).expect("untouched gap");
            assert_eq!(gap.current_utf8, 14..15);
            assert_eq!(gap.baseline_removed, "m");
            assert_eq!(
                v.decorations.diagnostics.first(3..4).unwrap().byte_range,
                Some(14..15)
            );
            for mut span in ink {
                span.range_utf8 = shift(span.range_utf8);
                assert!(
                    v.decorations.spans.contains(&span),
                    "lost untouched ink {span:?}"
                );
            }
        })
    });
}

#[test]
fn multi_thousand_line_reload_keeps_fractional_viewport_and_sparse_work() {
    let source: String = (0..6000).map(|i| format!("line {i:04}\n")).collect();
    let (_, mut visual, editor) = mounted(&source);
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            v.projection.seek_line(&v.committed, 3000);
            v.projection.scroll(0., 0.375);
            cx.notify();
        })
    });
    visual.run_until_parked();
    let (mut byte, screen_y, resets) = visual.update(|_, cx| {
        let v = editor.read(cx);
        assert!(v.projection.bounds(v.ends().1).is_none());
        let (byte, _) = v.projection.external_anchor().expect("visible row");
        (
            byte,
            f32::from(v.projection.bounds(byte).unwrap().origin.y),
            v.projection.edit_counts().0,
        )
    });
    let mut timings = Vec::new();
    for iteration in 0..12 {
        let insert = iteration % 2 == 0;
        let line = "added\n";
        let prefix = if insert {
            (0..0, line.into())
        } else {
            (0..line.len(), String::new())
        };
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                let prior = v.projection.edit_counts();
                let end = v.committed.len();
                let edits = [
                    prefix,
                    (end - 2..end - 1, if insert { "x" } else { "9" }.into()),
                ];
                let started = std::time::Instant::now();
                assert!(v.apply_external_reload(FileRev(2 + iteration), &edits, w, cx));
                timings.push(started.elapsed());
                assert_eq!(v.projection.edit_counts(), (prior.0, prior.1 + 2));
                let Some(Entry::Sparse(change)) = v.history.top(true) else {
                    panic!("missing sparse history");
                };
                assert_eq!(
                    change.weight(),
                    2 * std::mem::size_of::<Splice>() + line.len() + 2
                );
            })
        });
        byte = if insert {
            byte + line.len()
        } else {
            byte - line.len()
        };
        visual.run_until_parked();
        visual.update(|_, cx| {
            let v = editor.read(cx);
            assert!(v.projection.bounds(v.ends().1).is_none());
            assert_eq!(v.projection.edit_counts().0, resets);
            let next_y = f32::from(v.projection.bounds(byte).expect("anchored row").origin.y);
            assert!((next_y - screen_y).abs() < 0.5, "{screen_y} -> {next_y}");
        });
    }
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            for i in 0..128 {
                let (range, replacement) = if i % 2 == 0 {
                    (0..0, "added\n")
                } else {
                    (0..6, "")
                };
                let end = v.committed.len();
                let tail = if i % 2 == 0 { "X" } else { "9" };
                let edits = [(range, replacement.into()), (end - 2..end - 1, tail.into())];
                let started = std::time::Instant::now();
                assert!(v.apply_external_reload(FileRev(14 + i), &edits, w, cx));
                timings.push(started.elapsed());
            }
            assert_eq!(v.projection.edit_counts(), (resets, 2 * timings.len()));
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| assert_eq!(editor.read(cx).projection.edit_counts().0, resets));
    timings.sort_unstable();
    let p99 = timings[(timings.len() * 99).div_ceil(100) - 1];
    eprintln!(
        "6000-line sparse reload UI time over {} samples, median/p99/max: {:?} / {p99:?} / {:?}",
        timings.len(),
        timings[timings.len() / 2],
        timings.last().unwrap(),
    );
    if !cfg!(debug_assertions) {
        assert!(p99 <= Duration::from_micros(3500), "{p99:?}");
    }
}

#[test]
fn finished_find_scan_survives_revision_sync_and_rejects_cancelled_text() {
    let mut source = "paragraph\n".repeat(4000);
    source.push_str("needle");
    let (_, mut visual, editor) = mounted(&source);
    let query = FindQuery {
        pattern: "needle$".into(),
        use_regex: true,
        ..Default::default()
    };
    for (revision, replace) in [(FileRev(2), false), (FileRev(3), true)] {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_find_query(Some(query.clone()), cx);
                assert!(v.find_status().pending);
                let executor = cx.background_executor();
                let dispatcher = executor.dispatcher().as_test().unwrap();
                assert!(dispatcher.tick(true), "find scan was queued");
                while dispatcher.tick(true) {}
                assert!(v.find_status().pending, "completion is queued on the UI");
                if replace {
                    let edits = [(source.len() - 6..source.len(), "absent".into())];
                    assert!(v.apply_external_reload(revision, &edits, w, cx));
                } else {
                    assert!(!v.apply_external_reload(revision, &[], w, cx));
                }
            })
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let found = editor.read(cx).find_status();
            assert!(!found.pending);
            assert_eq!(found.total, usize::from(!replace));
        });
    }
}

#[test]
fn crossing_comment_ink_survives_sparse_edits_and_fallback_reparse() {
    let old = "/* alpha 中 edge ω end */\n= Heading\nkeep\n";
    let (_, mut visual, editor) = mounted(old);
    let comment = 0..old.find('\n').unwrap();
    let middle = old.find('中').unwrap();
    let tail = old.find('ω').unwrap();
    let changed = "/* alpha a edge 🙂 end */\n= Heading\nkeep\n";
    let next = "/* alpha a edge 一 end */\n= Heading\nkeep\n";
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let original = SyntaxSpan {
                range_utf8: comment.clone(),
                role: SyntaxRole::Comment,
            };
            assert!(v.decorations.spans.contains(&original));
            assert!(v.apply_external_reload(
                FileRev(2),
                &[
                    (middle..middle + '中'.len_utf8(), "a".into()),
                    (tail..tail + 'ω'.len_utf8(), "🙂".into())
                ],
                w,
                cx,
            ));
            assert_eq!(v.committed, Rope::from(changed));
            assert!(
                v.decorations.spans.contains(&original),
                "net byte delta is zero"
            );
            assert!(v.reload_document_incremental(FileRev(3), next, w, cx));
            assert_eq!(v.committed, Rope::from(next));
            assert!(v.decorations.spans.contains(&SyntaxSpan {
                range_utf8: 0..comment.end - 1,
                role: SyntaxRole::Comment,
            }));
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let v = editor.read(cx);
        assert_eq!(v.parser.as_ref().unwrap().source().unwrap().text(), next);
        assert!(v.decorations.spans.contains(&SyntaxSpan {
            range_utf8: 0..comment.end - 1,
            role: SyntaxRole::Comment,
        }));
    });
}

#[test]
fn applied_review_reverts_from_translated_reload_coordinates() {
    let (mut app, mut visual, editor) = mounted("base\n新\nsuffix\n");
    let mut commits = app.events::<EditorEvent, _>(&editor);
    let mut actions = app.events::<ReviewHunkAction, _>(&editor);
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_applied_diff(
                vec![AppliedInlineHunk {
                    id: 41,
                    current_utf8: 5..8,
                    baseline_removed: "原".into(),
                    removed_emphasis: vec![],
                    added_emphasis: vec![],
                }],
                w,
                cx,
            );
            assert!(v.apply_external_reload(
                FileRev(8),
                &[(0..0, "甲\n".into()), (9..15, "尾".into())],
                w,
                cx,
            ));
            assert_eq!(v.snapshot(), Rope::from("甲\nbase\n新\n尾\n"));
            assert_eq!(v.applied_diff_hunks()[0].current_utf8, 9..12);
        })
    });
    while let Ok(event) = commits.try_recv() {
        assert!(!matches!(event, EditorEvent::Committed(_)));
    }
    assert!(actions.try_recv().is_err());
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.review_hunk_action(ReviewHunkAction::Revert(41), w, cx));
            assert_eq!(v.snapshot(), Rope::from("甲\nbase\n原\n尾\n"));
            assert!(v.applied_diff_hunks().is_empty());
        })
    });
    assert_eq!(actions.try_recv().unwrap(), ReviewHunkAction::Revert(41));
    assert!(actions.try_recv().is_err());
    let edits: Vec<_> = std::iter::from_fn(|| commits.try_recv().ok())
        .filter_map(|e| match e {
            EditorEvent::Committed(edit) => Some(edit),
            _ => None,
        })
        .collect();
    let [edit] = edits.as_slice() else {
        panic!("expected exactly one edit from the revert");
    };
    assert_eq!(edit.base_rev, FileRev(8));
    assert_eq!(edit.new_rev, FileRev(9));
    assert_eq!(edit.range_utf8, 9..12);
    assert_eq!(edit.inserted.as_ref(), "原");
}
