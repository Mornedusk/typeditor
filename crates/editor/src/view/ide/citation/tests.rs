use super::*;
use ast::{Arg, Expr};

fn entry(key: &str) -> CitationCatalogEntry {
    CitationCatalogEntry {
        key: key.into(),
        ..Default::default()
    }
}

#[test]
fn ranks_key_prefix_before_metadata_substrings_and_unicode_subsequences() {
    let tags = CitationCatalogEntry {
        tags: vec!["量子".into()],
        ..entry("tags")
    };
    let venue = CitationCatalogEntry {
        venue: "量之子學刊".into(),
        ..entry("venue")
    };
    let authors = CitationCatalogEntry {
        authors: "古量子學者".into(),
        ..entry("authors")
    };
    let title = CitationCatalogEntry {
        title: "量子研究".into(),
        ..entry("title")
    };
    let year = CitationCatalogEntry {
        year: "2026".into(),
        ..entry("date")
    };
    let entries = [
        venue,
        tags,
        authors,
        title,
        year,
        entry("a量子b"),
        entry("量子論"),
        entry("École"),
    ];
    let labels = |query| {
        completions(&entries, query, 1..1)
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels("量子"),
        ["量子論", "tags", "authors", "title", "a量子b", "venue"]
    );
    assert_eq!(labels("2026"), ["date"]);
    assert_eq!(labels("éCO"), ["École"]);
    assert_eq!(labels("ÉL"), ["École"]);
    assert!(labels("不存在").is_empty());
}

#[test]
fn ranked_window_includes_late_exact_prefix_and_keeps_later_entries_searchable() {
    let mut entries: Vec<_> = (0..RESULT_LIMIT)
        .map(|i| CitationCatalogEntry {
            title: "Exact".into(),
            ..entry(&format!("book{i}"))
        })
        .collect();
    entries.push(entry("exact-prefix"));
    let initial = completions(&entries, "", 1..1);
    assert_eq!(initial.len(), RESULT_LIMIT);
    assert_eq!(
        initial[RESULT_LIMIT - 1].label,
        format!("book{}", RESULT_LIMIT - 1)
    );
    let ranked = completions(&entries, "exact", 1..1);
    assert_eq!(ranked.len(), RESULT_LIMIT);
    assert_eq!(ranked[0].label, "exact-prefix");
    assert_eq!(ranked[1].label, "book0");
    assert_eq!(completions(&entries, "exact-prefix", 1..1).len(), 1);
}

#[test]
fn exact_key_outranks_a_full_window_of_earlier_prefix_matches() {
    let mut entries: Vec<_> = (0..RESULT_LIMIT)
        .map(|i| entry(&format!("work{i}")))
        .collect();
    entries.push(entry("work"));

    let items = completions(&entries, "WORK", 1..5);
    assert_eq!(items.len(), RESULT_LIMIT);
    assert_eq!(items[0].label, "work");
    assert_eq!(items[1].label, "work0");
    assert_eq!(
        items[RESULT_LIMIT - 1].label,
        format!("work{}", RESULT_LIMIT - 2)
    );
}

#[test]
fn accepts_only_valid_catalog_keys_and_source_ranges() {
    let key = format!("  {}  ", "长".repeat(ROW_CHARS + 1));
    let entries = [
        entry(""),
        entry("   "),
        entry("nul\0"),
        entry("line\nbreak"),
        entry(&key),
        entry(&key),
    ];
    let items = completions(&entries, "", 4..4);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, key);
    assert!(items[0].detail.is_none());
    assert!(completions(&entries, "", 0..0).is_empty());
    assert!(completions(&entries, "", Range { start: 4, end: 3 }).is_empty());
}

fn single_argument<'a>(call: ast::FuncCall<'a>, name: &str) -> Expr<'a> {
    let Expr::Ident(callee) = call.callee() else {
        panic!("expected a function name")
    };
    assert_eq!(callee.get().as_str(), name);
    let mut args = call.args().items();
    let Some(Arg::Pos(arg)) = args.next() else {
        panic!("expected one positional argument")
    };
    assert!(args.next().is_none());
    arg
}

#[test]
fn explicit_edits_preserve_utf8_and_round_trip_through_the_locked_typst_parser() {
    let source = "前 @研 後";
    let start = "前 @".len();
    let end = "前 @研".len();
    for (key, form) in [
        ("研究:2026", "bare"),
        ("foo.:bar.", "literal"),
        ("foo:", "literal"),
        (".foo", "string"),
        (":", "string"),
        (
            r#"DBLP:books/lib/\"name") #panic("injected") 論文"#,
            "string",
        ),
    ] {
        let mut items = completions(&[entry(key)], "", start..end);
        let item = items.pop().expect("citation item");
        assert!(!item.is_snippet);
        let rope = Rope::from(source);
        for mode in [edits::Acceptance::Insert, edits::Acceptance::Replace] {
            let insertion = edits::insertion(&rope, &item, 0..0, mode).expect("valid edit");
            let range_start = if form == "bare" { start } else { start - 1 };
            assert_eq!(insertion.range, range_start..end);
            assert_eq!(
                insertion.focus,
                (
                    range_start + insertion.text.len(),
                    range_start + insertion.text.len()
                )
            );
            let mut updated = source.to_owned();
            updated.replace_range(insertion.range, &insertion.text);
            let markup = updated
                .strip_prefix("前 ")
                .and_then(|s| s.strip_suffix(" 後"))
                .expect("unchanged surrounding text");
            let root = typst_syntax::parse(markup);
            assert!(!root.diagnosis().errors, "{markup}");
            let mut expressions = root.children().filter_map(|node| node.cast::<Expr>());
            match (form, expressions.next()) {
                ("bare", Some(Expr::Ref(reference))) => assert_eq!(reference.target(), key),
                ("literal", Some(Expr::FuncCall(cite))) => {
                    let Expr::Label(label) = single_argument(cite, "cite") else {
                        panic!("{markup}")
                    };
                    assert_eq!(label.get(), key);
                }
                ("string", Some(Expr::FuncCall(cite))) => {
                    let Expr::FuncCall(label) = single_argument(cite, "cite") else {
                        panic!("{markup}")
                    };
                    let Expr::Str(value) = single_argument(label, "label") else {
                        panic!("{markup}")
                    };
                    assert_eq!(value.get().as_str(), key);
                }
                _ => panic!("wrong citation form for {markup}"),
            }
            assert!(expressions.next().is_none(), "{markup}");
        }
    }
}

fn remote(label: &str, insert: &str, edit: Option<&str>) -> LspCompletionItem {
    LspCompletionItem {
        label: label.into(),
        kind: Some(18),
        detail: None,
        documentation_markdown: None,
        filter_text: None,
        sort_text: None,
        insert_text: insert.into(),
        is_snippet: false,
        text_edit: edit.map(|value| LspTextEdit {
            range_utf8: 1..3,
            new_text: value.into(),
        }),
        insert_range_utf8: Some(1..2),
        additional_text_edits: vec![LspTextEdit {
            range_utf8: 4..5,
            new_text: "additional".into(),
        }],
        commit_characters: vec![";".into()],
    }
}

#[test]
fn merges_by_actual_replacement_and_preserves_unrelated_edits_in_order() {
    let mut local = completions(&[entry("paper"), entry(r#"books/a\"b"#)], "", 1..1);
    let expected_local = local.clone();
    local.push(local[0].clone());
    let sec = remote("paper", "paper", Some("sec:methods"));
    let fig = remote("Figure", "@fig:plot", None);
    let call = remote("indirect citation", "#cite(paper)", None);
    merge(
        &mut local,
        vec![
            remote("plain", "paper", None),
            sec.clone(),
            remote("title alias", "ignored", Some("@paper")),
            remote("literal", "<paper>", None),
            remote(
                "string label alias",
                "ignored",
                Some(r#"label("books/a\\\"b")"#),
            ),
            fig.clone(),
            call.clone(),
        ],
    );
    assert_eq!(local, [expected_local, vec![sec, fig, call]].concat());
}

#[test]
fn displays_bounded_metadata_and_escapes_untrusted_markdown() {
    let rich = CitationCatalogEntry {
        title: "  An *Example*\nPaper ".into(),
        authors: " Ada  Lovelace ".into(),
        year: "1843".into(),
        venue: "Journal".into(),
        tags: vec!["notation".into(), "![image](https://example.com/x)".into()],
        doi: "10.1234/abc.1".into(),
        url: "https://example.com/paper".into(),
        abstract_snippet: format!("12. <img src=x>\n{}", "语".repeat(ABSTRACT_CHARS + 1)),
        ..entry("example")
    };
    assert_eq!(
        detail(&rich).as_deref(),
        Some("Ada Lovelace (1843) · An *Example* Paper")
    );
    let doc = markdown(&rich);
    assert!(doc.starts_with(r"**An \*Example\* Paper**"));
    assert!(doc.contains("Ada Lovelace · 1843 · Journal"));
    assert!(doc.contains(r"notation · \!\[image\](https://example.com/x) · 0×"));
    assert!(doc.contains("DOI 10.1234/abc.1"));
    assert!(doc.contains("URL https://example.com/paper"));
    assert!(doc.contains(r"12\. \<img src=x\>"));
    assert!(doc.ends_with('…'));
    assert!(doc.rsplit("\n\n").next().expect("abstract").chars().count() <= ABSTRACT_CHARS + 4);
    assert_eq!(markdown(&entry("example")), "**@example**\n\n0×");
    let title_only = CitationCatalogEntry {
        title: "Paper".into(),
        year: "1843".into(),
        ..entry("title")
    };
    assert_eq!(detail(&title_only).as_deref(), Some("Paper · 1843"));
}
