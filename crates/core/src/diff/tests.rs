use std::time::Instant;

use typst::foundations::Repr;
use typst_syntax::{SyntaxKind, parse};

use super::{DiffStats, Markers, redline, redline_excerpt_fallback, redline_until};

#[test]
fn words_graphemes_and_cjk_have_precise_counts() {
    for (old, new, deleted, added) in [
        ("One hot dog.", "One hot cat.", "dog", "cat"),
        ("这是旧版本。", "这是新版本。", "旧", "新"),
        (
            "Cafe\u{301} tastes good.",
            "Tea tastes good.",
            "Cafe\u{301}",
            "Tea",
        ),
        ("Vote 👩🏽‍💻 now.", "Vote 👨🏻‍💻 now.", "👩🏽‍💻", "👨🏻‍💻"),
    ] {
        let diff = redline(old, new);
        assert_eq!(
            diff.stats,
            DiffStats {
                added_units: 1,
                deleted_units: 1,
                changed_blocks: 1
            },
            "{diff:?}"
        );
        assert_eq!(diff.fallback_blocks, 0);
        assert!(
            diff.typst_source
                .contains(&format!("-del({});", deleted.repr())),
            "{diff:?}"
        );
        assert!(
            diff.typst_source
                .contains(&format!("-add({});", added.repr())),
            "{diff:?}"
        );
    }
}

#[test]
fn exact_and_line_ending_only_matches_keep_current_bytes() {
    let source =
        "#! typst\r\n#set text(size: 10pt)\r\n\r\n= Stable heading\r\n\r\n  Stable paragraph.\r\n";
    for baseline in [source.to_owned(), source.replace("\r\n", "\n")] {
        let diff = redline(&baseline, source);
        assert_eq!(diff.typst_source, source);
        assert_eq!(diff.stats, DiffStats::default());
        assert_eq!(diff.fallback_blocks, 0);
    }
    let diff = redline("= Past\n\nStill here.\n", "= Next\r\n\r\nStill here.\r\n");
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 1,
            deleted_units: 1,
            changed_blocks: 1
        }
    );
    assert!(diff.typst_source.ends_with("\r\n\r\nStill here.\r\n"));
}

#[test]
fn empty_sources_and_paragraph_deletion() {
    let empty = redline("", "");
    assert!(empty.typst_source.is_empty());
    assert_eq!(empty.stats, DiffStats::default());

    let added = redline("", "New paragraph.");
    let deleted = redline("Old paragraph.", "");
    assert_eq!(
        added.stats,
        DiffStats {
            added_units: 3,
            deleted_units: 0,
            changed_blocks: 1
        }
    );
    assert_eq!(
        deleted.stats,
        DiffStats {
            added_units: 0,
            deleted_units: 3,
            changed_blocks: 1
        }
    );
    assert!(added.typst_source.contains("-add(\"New paragraph.\");"));
    assert!(deleted.typst_source.contains("-del(\"Old paragraph.\");"));

    let interior = redline("First.\n\nMiddle paragraph.\n\nLast.", "First.\n\nLast.");
    assert_eq!(interior.fallback_blocks, 0);
    assert_eq!(interior.stats, deleted.stats);
    assert!(
        interior
            .typst_source
            .ends_with("-del(\"Middle paragraph.\");\n\nLast."),
        "{interior:?}"
    );
}

#[test]
fn deleted_paragraph_with_forced_break_marks_only_visible_words() {
    let diff = redline(r"Old\ title", "");
    assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 0,
            deleted_units: 2,
            changed_blocks: 1,
        },
    );
    let (_, deletion) = diff
        .typst_source
        .split_once("-del(\"")
        .expect("marked deletion");
    assert!(
        deletion.contains("Old") && deletion.contains("title"),
        "{diff:?}"
    );
    assert!(!deletion.contains('\\'), "{diff:?}");
}

#[test]
fn protected_inline_markup_and_list_scaffolding_are_retained() {
    let old = "= Draft\n\n- One *hot* dog $x$.\n- Reference @tag.";
    let new = "= Final\n\n- One *hot* cat $x$.\n- Reference @tag.";
    let diff = redline(old, new);
    assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 2,
            deleted_units: 2,
            changed_blocks: 2
        }
    );
    for text in ["\n= #", "\n- One *hot* #", " $x$.\n- Reference @tag."] {
        assert!(diff.typst_source.contains(text), "{diff:?}");
    }
    let root = parse(&diff.typst_source);
    assert!(!root.diagnosis().errors);
    assert_eq!(
        root.children()
            .filter(|child| child.kind() == SyntaxKind::ListItem)
            .count(),
        2
    );
}

#[test]
fn escaped_source_is_inert_and_structural_changes_are_counted() {
    let old = "#include \"missing.typ\"\n\n$ x $\n\n`[old]`";
    let new = "#let answer = 42\n\n$ y $\n\n`[new]`";
    let diff = redline(old, new);
    assert_eq!(diff.fallback_blocks, 3);
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 3,
            deleted_units: 3,
            changed_blocks: 3
        }
    );
    assert!(diff.typst_source.contains(new), "{diff:?}");
    assert!(
        diff.typst_source
            .contains(&format!("-del({});", "#include \"missing.typ\"".repr())),
        "{diff:?}"
    );
    let root = parse(&diff.typst_source);
    assert!(!root.diagnosis().errors);
    assert!(
        !root
            .children()
            .any(|child| child.kind() == SyntaxKind::ModuleInclude)
    );
    assert_eq!(
        root.children()
            .filter(|child| child.kind() == SyntaxKind::Equation)
            .count(),
        1
    );
}

#[test]
fn malformed_baseline_cannot_break_valid_current_or_swallow_fallback() {
    let current = "#let answer = 42";
    let baseline = "#panic(\"unterminated [ ";
    let diff = redline(baseline, current);
    assert_eq!(diff.fallback_blocks, 1);
    assert!(
        diff.typst_source.contains(&format!("{current}\n\n#")),
        "{diff:?}"
    );
    assert!(
        diff.typst_source
            .contains(&format!("-del({});", baseline.repr())),
        "{diff:?}"
    );
    assert!(!parse(&diff.typst_source).diagnosis().errors);
}

#[test]
fn explicit_excerpts_keep_current_bodies_and_show_scopes_intact() {
    for (prefix, old, new, suffix) in [
        ("#show heading: it => it.body.text\n", "= old", "= new", ""),
        ("#show: it => it.text\n", "old", "new", ""),
        (
            "#show highlight: it => panic(\"reserved\")\n",
            "old",
            "new",
            "",
        ),
        (
            "#show regex(\"old\"): it => panic(\"deleted word\")\n",
            "old",
            "new",
            "",
        ),
        (
            "#set heading(numbering: \"1.\")\n",
            "= old",
            "= new",
            " <label>\n\n#context assert(query(<label>).first().body.func() == text)",
        ),
    ] {
        let current = format!("{prefix}{new}{suffix}");
        let diff = redline_excerpt_fallback(&format!("{prefix}{old}{suffix}"), &current);
        let comparison = diff
            .typst_source
            .strip_suffix(&current)
            .expect("current source is untouched after the comparison");
        assert!(
            comparison.contains(&format!("-del({});", old.repr())),
            "{diff:?}"
        );
        assert!(
            comparison.contains(&format!("-add({});", new.repr())),
            "{diff:?}"
        );
        assert_eq!(diff.fallback_blocks, 1);
        assert!(!parse(&diff.typst_source).diagnosis().errors);
    }
}

#[test]
fn a_heading_style_rule_allows_inline_redlines() {
    let style = "#show heading: set text(size: 18pt)\n";
    let diff = redline(&format!("{style}= old"), &format!("{style}= new"));
    assert_eq!(diff.fallback_blocks, 0);
    assert!(
        diff.typst_source.contains(&format!("{style}= #")),
        "{diff:?}"
    );
}

#[test]
fn protected_declarations_labels_and_equations_survive_inline_prose_edits() {
    let declarations =
        "#set text(size: 10pt)\n#let name = [Fixed binding]\n#import \"names.typ\": name\n";
    let baseline = format!("{declarations}\n= Draft <subject>\n\nOld prose $E -> H$ at @subject.");
    let current = format!("{declarations}\n= Final <subject>\n\nNew prose $E -> H$ at @subject.");
    let diff = redline(&baseline, &current);
    assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 2,
            deleted_units: 2,
            changed_blocks: 2,
        },
    );
    assert!(diff.typst_source.contains(declarations), "{diff:?}");
    assert!(diff.typst_source.contains(" <subject>\n\n#"), "{diff:?}");
    assert!(
        diff.typst_source.ends_with(" prose $E -> H$ at @subject."),
        "{diff:?}"
    );
    assert!(!parse(&diff.typst_source).diagnosis().errors);
}

#[test]
fn structural_edits_and_labels_that_could_move_are_excerpted() {
    for (baseline, current) in [
        (
            "#figure(rect(width: 10pt), caption: [Draft caption])",
            "#figure(rect(width: 20pt), caption: [Final caption])",
        ),
        (
            "#figure(rect(width: 10pt), caption: [Draft caption]) <fig:old>",
            "#figure(rect(width: 10pt), caption: [Final caption]) <fig:new>",
        ),
        ("Draft prose <subject>", "Final prose <subject>"),
    ] {
        let diff = redline(baseline, current);
        assert_eq!(diff.fallback_blocks, 1, "{diff:?}");
        assert_eq!(
            diff.stats,
            DiffStats {
                added_units: 1,
                deleted_units: 1,
                changed_blocks: 1,
            },
        );
        assert!(diff.typst_source.contains(current), "{diff:?}");
        assert!(
            diff.typst_source
                .contains(&format!("-del({});", baseline.repr())),
            "{diff:?}"
        );
        assert!(
            diff.typst_source
                .contains(&format!("-add({});", current.repr())),
            "{diff:?}"
        );
        assert!(!parse(&diff.typst_source).diagnosis().errors);
    }
}

#[test]
fn empty_content_can_gain_or_lose_prose_with_a_forced_line_break() {
    let empty = "#align(center, [])";
    let filled = r"#align(center, [First line\ Second line])";
    for (baseline, current, action, other_action) in [
        (empty, filled, "-add(", "-del("),
        (filled, empty, "-del(", "-add("),
    ] {
        let diff = redline(baseline, current);
        assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
        assert_eq!(
            diff.stats,
            DiffStats {
                added_units: if baseline == empty { 4 } else { 0 },
                deleted_units: if current == empty { 4 } else { 0 },
                changed_blocks: 1,
            },
        );
        let (_, content) = diff
            .typst_source
            .split_once("#align(center, [")
            .expect("preserved call");
        let content = content
            .strip_suffix("])")
            .expect("preserved content delimiters");
        assert!(content.contains(action), "{diff:?}");
        assert!(!content.contains(other_action), "{diff:?}");
        assert!(
            content.contains("First line") && content.contains("Second line"),
            "{diff:?}"
        );
        assert_eq!(content.contains(r"\ "), current == filled, "{diff:?}");
        assert!(!parse(&diff.typst_source).diagnosis().errors);
    }
}

#[test]
fn malformed_current_source_is_left_available_for_diagnostics() {
    let current = "#figure([Missing closing arguments";
    for compare in [redline, redline_excerpt_fallback] {
        let diff = compare("#figure([Valid art])", current);
        assert_eq!(diff.typst_source, current);
        assert!(diff.fallback_blocks > 0, "{diff:?}");
        assert!(parse(&diff.typst_source).diagnosis().errors);
    }
}

#[test]
fn helper_collision_is_resolved_and_shebang_remains_first() {
    let baseline = "#! typst\n\nOld prose.";
    let name = Markers::new(baseline, "").stem;
    let current = format!("#! typst\n#let {name}-add = [User binding]\n\nNew prose.");
    let diff = redline(baseline, &current);
    assert!(diff.typst_source.starts_with("#! typst\n#let "));
    assert!(
        diff.typst_source
            .contains(&format!("#let {name}-add = [User binding]"))
    );
    assert!(
        diff.typst_source
            .contains(&format!("#let {name}-x-add(body)"))
    );
    for style in [
        "#fde8e8",
        "#9f2d2d",
        "#c53b3b",
        "#dff5e6",
        "#185c34",
        "stroke: 0.7pt",
        "radius: 2pt",
    ] {
        assert!(diff.typst_source.contains(style));
    }
}

#[test]
fn paired_brackets_and_punctuation_remain_safe() {
    let old = "Compare [draft], then review.";
    let new = "Compare [final], then review.";
    let diff = redline(old, new);
    assert_eq!(diff.fallback_blocks, 0);
    assert_eq!(diff.stats.added_units, 1);
    assert_eq!(diff.stats.deleted_units, 1);
    assert!(diff.typst_source.ends_with(");], then review."), "{diff:?}");
    assert!(!parse(&diff.typst_source).diagnosis().errors);
}

#[test]
fn a_list_tightness_change_is_a_visible_structural_edit() {
    let current = "- First\n- Second";
    let diff = redline("- First\n\n- Second", current);
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 0,
            deleted_units: 1,
            changed_blocks: 1
        },
        "{diff:?}"
    );
    assert_eq!(diff.fallback_blocks, 1);
    assert!(diff.typst_source.contains(current));
    assert!(
        diff.typst_source
            .contains(&format!("-del({});", r"\n\n".repr()))
    );
}

#[test]
fn an_expired_deadline_keeps_coarse_changes_visible() {
    let diff = redline_until("甲乙丙\n\n旧结果", "丁戊己\n\n新版本", Instant::now(), true);
    assert_eq!(
        diff.stats,
        DiffStats {
            added_units: 6,
            deleted_units: 6,
            changed_blocks: 2
        },
        "{diff:?}"
    );
    for (action, text) in [
        ("del", "甲乙丙"),
        ("add", "丁戊己"),
        ("del", "旧结果"),
        ("add", "新版本"),
    ] {
        assert!(
            diff.typst_source
                .contains(&format!("-{action}({});", text.repr())),
            "{diff:?}"
        );
    }
    assert!(!parse(&diff.typst_source).diagnosis().errors);
}
