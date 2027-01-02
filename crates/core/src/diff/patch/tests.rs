use super::*;
use std::fmt::Write as _;

fn apply(old: &str, edits: &[TextPatchEdit]) -> String {
    let mut patched = old.to_owned();
    for edit in edits.iter().rev() {
        patched.replace_range(edit.range.clone(), &edit.replacement);
    }
    patched
}

fn revert(current: &str, hunks: &[AppliedDiffHunk]) -> String {
    let mut reverted = current.to_owned();
    for hunk in hunks.iter().rev() {
        reverted.replace_range(hunk.current_utf8.clone(), &hunk.baseline_removed);
    }
    reverted
}

#[test]
fn exact_round_trips_for_deterministic_corpus() {
    let fragments = ["", "a", "é", "ũ", "\u{feff}", "\n", "\r", "\r\n", "字\0"];
    let documents: Vec<_> = fragments
        .iter()
        .flat_map(|first| fragments.iter().map(move |last| format!("{first}{last}")))
        .collect();
    for old in &documents {
        for new in &documents {
            let edits = minimal_text_edits(old, new);
            assert_eq!(edits.is_empty(), old == new);
            assert!(edits.windows(2).all(|w| w[0].range.end <= w[1].range.start));
            for edit in &edits {
                assert_ne!(old[edit.range.clone()], edit.replacement);
            }
            assert_eq!(&apply(old, &edits), new, "old={old:?}, new={new:?}");

            let hunks = applied_hunks(old, new);
            assert_eq!(hunks.is_empty(), old == new);
            assert!(
                hunks
                    .windows(2)
                    .all(|w| w[0].current_utf8.end < w[1].current_utf8.start)
            );
            let mut boundary = 0;
            let mut boundaries = vec![0];
            for line in new.tokenize_lines() {
                boundary += line.len();
                boundaries.push(boundary);
            }
            for hunk in &hunks {
                assert!(boundaries.contains(&hunk.current_utf8.start));
                assert!(boundaries.contains(&hunk.current_utf8.end));
                assert_eq!(
                    hunk.added_lines,
                    new[hunk.current_utf8.clone()].tokenize_lines().len()
                );
                assert_eq!(
                    hunk.removed_lines,
                    hunk.baseline_removed.tokenize_lines().len()
                );
            }
            assert_eq!(&revert(new, &hunks), old, "old={old:?}, new={new:?}");
        }
    }
}

#[test]
fn trims_only_complete_scalars() {
    // é and ê share a lead byte. é and ũ share a continuation byte.
    for after in ["ê", "ũ"] {
        let old = "\u{feff}lefté right\r\n";
        let new = format!("\u{feff}left{after} right\r\n");
        assert_eq!(
            minimal_text_edits(old, &new),
            [TextPatchEdit {
                range: 7..9,
                replacement: after.to_owned(),
            }]
        );
    }
}

#[test]
fn groups_adjacent_changes_and_keeps_equal_lines_outside_hunks() {
    let old = "same\r\nA\rB\r\nkeep\nremove\rnext\nlast";
    let new = "same\r\nC\rkeep\nnext\nlast!";
    let hunks = applied_hunks(old, new);
    assert_eq!(
        hunks,
        [
            AppliedDiffHunk {
                current_utf8: 6..8,
                baseline_removed: "A\rB\r\n".to_owned(),
                added_lines: 1,
                removed_lines: 2,
                removed_emphasis: std::iter::once(0..1).collect(),
                added_emphasis: std::iter::once(0..1).collect(),
            },
            AppliedDiffHunk {
                current_utf8: 13..13,
                baseline_removed: "remove\r".to_owned(),
                added_lines: 0,
                removed_lines: 1,
                removed_emphasis: Vec::new(),
                added_emphasis: Vec::new(),
            },
            AppliedDiffHunk {
                current_utf8: 18..23,
                baseline_removed: "last".to_owned(),
                added_lines: 1,
                removed_lines: 1,
                removed_emphasis: Vec::new(),
                added_emphasis: std::iter::once(4..5).collect(),
            },
        ]
    );
    let single_reverts = [
        "same\r\nA\rB\r\nkeep\nnext\nlast!",
        "same\r\nC\rkeep\nremove\rnext\nlast!",
        "same\r\nC\rkeep\nnext\nlast",
    ];
    for (hunk, expected) in hunks.iter().zip(single_reverts) {
        assert_eq!(revert(new, std::slice::from_ref(hunk)), expected);
    }
    assert_eq!(revert(new, &hunks), old);

    let edits = minimal_text_edits(old, new);
    assert_eq!(
        edits,
        [
            TextPatchEdit {
                range: 6..11,
                replacement: "C\r".to_owned(),
            },
            TextPatchEdit {
                range: 16..23,
                replacement: String::new(),
            },
            TextPatchEdit {
                range: 32..32,
                replacement: "!".to_owned(),
            },
        ]
    );
    assert_eq!(apply(old, &edits), new);
}

#[test]
fn pure_insertion_preserves_the_unterminated_suffix() {
    let old = "front\r\nend";
    let new = "front\r\ninserted\rend";
    let hunks = applied_hunks(old, new);
    assert_eq!(
        hunks,
        [AppliedDiffHunk {
            current_utf8: 7..16,
            baseline_removed: String::new(),
            added_lines: 1,
            removed_lines: 0,
            removed_emphasis: Vec::new(),
            added_emphasis: Vec::new(),
        }]
    );
    assert_eq!(revert(new, &hunks), old);
}

#[test]
fn expired_search_uses_exact_fallbacks() {
    let old = "prefix\r\nlefté\rkeep\nendold\r\ntail";
    let new = "prefix\r\nleftũ\rkeep\nendnew\r\ntail";
    let deadline = Instant::now();
    let edits = minimal_text_edits_until(old, new, deadline);
    assert_eq!(
        edits,
        [TextPatchEdit {
            range: 12..26,
            replacement: "ũ\rkeep\nendnew".to_owned(),
        }]
    );
    assert_eq!(apply(old, &edits), new);

    let hunks = applied_hunks_until(old, new, deadline);
    assert_eq!(
        hunks,
        [AppliedDiffHunk {
            current_utf8: 8..28,
            baseline_removed: "lefté\rkeep\nendold\r\n".to_owned(),
            added_lines: 3,
            removed_lines: 3,
            removed_emphasis: Vec::new(),
            added_emphasis: Vec::new(),
        }]
    );
    assert_eq!(revert(new, &hunks), old);

    let eof_deletion = applied_hunks_until("same\r\ndeleted", "same\r\n", deadline);
    assert_eq!(
        eof_deletion,
        [AppliedDiffHunk {
            current_utf8: 6..6,
            baseline_removed: "deleted".to_owned(),
            added_lines: 0,
            removed_lines: 1,
            removed_emphasis: Vec::new(),
            added_emphasis: Vec::new(),
        }]
    );
}

#[test]
fn inline_emphasis_keeps_equal_cjk_words_and_typst_symbols_between_runs() {
    let old = "甲乙 café $x+y$\r\nkeep\r\nleft 中\r\n";
    let new = "甲丙 thé $x-y$\r\ninsert only\r\nkeep\r\nleft 文\r\n";
    let deadline = Instant::now() + SEARCH_BUDGET;
    let (removed, added) = inline_emphasis_until(old, new, deadline);
    assert_eq!(removed, [3..6, 7..12, 15..16, 31..34]);
    assert_eq!(added, [3..6, 7..11, 14..15, 43..46]);
    assert_eq!(
        removed
            .iter()
            .map(|range| &old[range.clone()])
            .collect::<Vec<_>>(),
        ["乙", "café", "+", "中"]
    );
    assert_eq!(
        added
            .iter()
            .map(|range| &new[range.clone()])
            .collect::<Vec<_>>(),
        ["丙", "thé", "-", "文"]
    );
}

#[test]
fn inline_emphasis_caps_combined_bytes_and_lines() {
    let prefix = "a".repeat(MAX_EMPHASIS_BYTES / 2 - 2);
    let mut old = format!("{prefix} +");
    let new = format!("{prefix} -");
    let deadline = Instant::now() + SEARCH_BUDGET;
    let end = old.len();
    assert_eq!(
        inline_emphasis_until(&old, &new, deadline),
        (
            std::iter::once(end - 1..end).collect(),
            std::iter::once(end - 1..end).collect(),
        )
    );
    old.push('!');
    assert_eq!(
        inline_emphasis_until(&old, &new, deadline),
        Emphasis::default()
    );

    let prefix = "keep\r\n".repeat(MAX_EMPHASIS_LINES / 2 - 1);
    let mut old = format!("{prefix}甲");
    let new = format!("{prefix}乙");
    let start = prefix.len();
    assert_eq!(
        inline_emphasis_until(&old, &new, deadline),
        (
            std::iter::once(start..start + 3).collect(),
            std::iter::once(start..start + 3).collect(),
        )
    );
    old.push_str("\r\n!");
    assert_eq!(
        inline_emphasis_until(&old, &new, deadline),
        Emphasis::default()
    );
}

#[test]
fn inline_emphasis_falls_back_for_one_sided_hunks_line_endings_and_expired_search() {
    for (old, new) in [("", "foo"), ("bar", ""), ("a\r\n", "a\n"), ("same", "same")] {
        assert_eq!(inline_emphasis(old, new), Emphasis::default());
    }
    assert_eq!(
        inline_emphasis_until("foo", "bar", Instant::now()),
        Emphasis::default()
    );
}

#[test]
fn sparse_changes_in_ten_thousand_lines() {
    let mut old = String::new();
    for i in 0..10_000 {
        writeln!(&mut old, "line {i:05}: original").expect("writing to a String cannot fail");
    }
    let new = old
        .replace("00500: original", "00500: replaced")
        .replace("09500: original", "09500: replaced");
    let start = Instant::now();
    let edits = minimal_text_edits(&old, &new);
    let edit_time = start.elapsed();
    let start = Instant::now();
    let hunks = applied_hunks(&old, &new);
    let hunk_time = start.elapsed();
    eprintln!("10,000 lines, two sparse changes: edits {edit_time:?}, hunks {hunk_time:?}");
    assert_eq!(edits.len(), 2);
    assert_eq!(hunks.len(), 2);
    assert_eq!(apply(&old, &edits), new);
    assert_eq!(revert(&new, &hunks), old);
}
