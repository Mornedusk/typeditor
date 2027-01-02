use super::*;
use BibDiagnosticKind::*;
use std::collections::HashSet;
use std::path::Path;

const LIBRARY: &str = concat!(
    "% Shared library: café, 文献\r\n",
    "@string{lab = \"Genome Lab\"}\r\n",
    "@preamble{\"Conference bibliography\"}\r\n",
    "@comment{Internal note with {nested braces}}\r\n",
    "\r\n",
    "@ArTiClE{Li2025-数据,\r\n",
    "  TiTLe  =  {Mapping {{DNA}} in 北京}  ,\r\n",
    "  AuThOr = \"李, 明 and García, Ana\",\r\n",
    "  YEAR = 2025,\r\n",
    "  journal = {Genomics Letters},\r\n",
    "  doi = {10.1234/example.2025},\r\n",
    "  url = {https://example.org/data},\r\n",
    "  ABstract = {A study of paired samples.},\r\n",
    "  keywords = {DNA; 数据, DNA ;; mapping , 数据},\r\n",
    "  note = lab # \" says \\\"hello\\\"\" # 3,\r\n",
    "}\r\n",
    "\r\n",
    "% Proceedings\r\n",
    "@InProceedings(Next,\r\n",
    "  booktitle = \"Annual Genomics Meeting\"\r\n",
    ")\r\n",
    "@misc{KeyOnly}\r\n",
);

fn apply_and_check_undo(source: &str, patch: TextPatch) -> String {
    let original = &source[patch.range.clone()];
    let start = patch.range.start;
    let end = start + patch.replacement.len();
    let mut edited = source.to_owned();
    edited.replace_range(patch.range, &patch.replacement);

    let mut restored = edited.clone();
    restored.replace_range(start..end, original);
    assert_eq!(restored, source);
    edited
}

#[test]
fn parses_crlf_library_and_preserves_source_spans() {
    let doc = parse_bibtex(LIBRARY);
    assert!(doc.diagnostics.is_empty());
    let [article, proceedings, key_only] = doc.entries.as_slice() else {
        panic!("expected three bibliography entries");
    };

    assert_eq!(article.entry_type, "article");
    assert_eq!(article.key, "Li2025-数据");
    assert_eq!(&LIBRARY[article.key_span.clone()], article.key);
    let article_start = LIBRARY.find("@ArTiClE").expect("article starts in fixture");
    let article_end = LIBRARY
        .find("}\r\n\r\n% Proceedings")
        .expect("article ends in fixture");
    assert_eq!(article.span, article_start..article_end + 1);

    let title = article
        .field("tItLe")
        .expect("case-insensitive title lookup");
    assert_eq!(title.name, "title");
    assert_eq!(
        &LIBRARY[title.span.clone()],
        "TiTLe  =  {Mapping {{DNA}} in 北京}"
    );
    assert_eq!(
        &LIBRARY[title.value_span.clone()],
        "{Mapping {{DNA}} in 北京}"
    );
    assert_eq!(title.raw_value, "{Mapping {{DNA}} in 北京}");
    assert_eq!(title.display_value, "Mapping {{DNA}} in 北京");
    assert_eq!(article.title(), "Mapping DNA in 北京");
    assert_eq!(article.author(), "李, 明 and García, Ana");
    let author = article.field("author").expect("author field");
    assert_eq!(article.author().as_ptr(), author.display_value.as_ptr());
    assert_eq!(article.year(), "2025");
    assert_eq!(article.venue(), "Genomics Letters");
    assert_eq!(article.doi(), "10.1234/example.2025");
    assert_eq!(article.url(), "https://example.org/data");
    assert_eq!(article.abstract_text(), "A study of paired samples.");
    assert_eq!(article.tags(), ["DNA", "数据", "mapping"]);

    let note = article.field("note").expect("concatenated note");
    let raw_note = r#"lab # " says \"hello\"" # 3"#;
    assert_eq!(&LIBRARY[note.value_span.clone()], raw_note);
    assert_eq!(note.raw_value, raw_note);
    assert_eq!(note.display_value, r#"lab says \"hello\"3"#);
    assert_eq!(proceedings.entry_type, "inproceedings");
    assert_eq!(proceedings.venue(), "Annual Genomics Meeting");
    assert_eq!(
        &LIBRARY[proceedings.span.clone()],
        "@InProceedings(Next,\r\n  booktitle = \"Annual Genomics Meeting\"\r\n)"
    );
    assert_eq!(key_only.key, "KeyOnly");
    assert!(key_only.fields.is_empty());
    assert!(key_only.field("title").is_none());
    assert!(key_only.tags().is_empty());
    for display in [
        key_only.title(),
        key_only.author(),
        key_only.year(),
        key_only.venue(),
        key_only.doi(),
        key_only.url(),
        key_only.abstract_text(),
    ] {
        assert_eq!(display, "");
    }
}

#[test]
fn diagnoses_duplicates_and_recovers_after_malformed_entries() {
    let duplicated = "@misc{dup}\r\n@book{dup}\r@misc{Dup}\n@misc{dup}\n@misc{last}";
    let document = parse_bibtex(duplicated);
    let [first, second, different_case, third, last] = document.entries.as_slice() else {
        panic!("expected all duplicate occurrences and distinct keys");
    };
    assert!(first.duplicate_key && second.duplicate_key && third.duplicate_key);
    assert!(!different_case.duplicate_key && !last.duplicate_key);
    assert_eq!(last.key, "last");
    assert_eq!(
        document.diagnostics,
        [
            BibDiagnostic {
                kind: DuplicateKey,
                span: second.key_span.clone(),
                message: "duplicate citation key `dup`".into(),
                line: 2,
                column: 7
            },
            BibDiagnostic {
                kind: DuplicateKey,
                span: third.key_span.clone(),
                message: "duplicate citation key `dup`".into(),
                line: 4,
                column: 7
            },
        ]
    );

    const RECOVERED: &str = "@book(good,title=\"Valid\")";
    for (malformed, kind, line, column) in [
        ("@misc{bad, title = {never closes", UnterminatedBrace, 2, 20),
        (
            "@misc{bad, title = \"never closes",
            UnterminatedQuote,
            2,
            20,
        ),
        (
            "@misc{bad, title = {Closed field only}",
            ExpectedCommaOrClose,
            3,
            1,
        ),
        ("@misc{bad, title {Missing equals}}", ExpectedEquals, 2, 18),
        (
            "@misc{bad, title = {One} year = 2025}",
            ExpectedCommaOrClose,
            2,
            26,
        ),
        ("@misc{bad title = {One}}", ExpectedCommaOrClose, 2, 11),
        ("@article", ExpectedOpen, 3, 1),
    ] {
        let source = format!("@misc{{before}}\r\n{malformed}\r\n{RECOVERED}\r\n");
        let doc = parse_bibtex(&source);
        let [diagnostic] = doc.diagnostics.as_slice() else {
            panic!(
                "expected one diagnostic for {malformed}: {:?}",
                doc.diagnostics
            );
        };
        assert_eq!(
            (diagnostic.kind, diagnostic.line, diagnostic.column),
            (kind, line, column),
            "{malformed}"
        );
        assert!(source.get(diagnostic.span.clone()).is_some(), "{malformed}");
        let [before, entry] = doc.entries.as_slice() else {
            panic!("failed to recover siblings of {malformed}");
        };
        assert_eq!(before.key, "before");
        assert_eq!(entry.key, "good");
        assert_eq!(&source[entry.span.clone()], RECOVERED);
        assert_eq!(entry.title(), "Valid");
    }

    let commented_quote =
        parse_bibtex("@misc{bad,title={oops\n% \"\n@book(good,title=\"Valid\")\n@misc{last}");
    assert_eq!(commented_quote.diagnostics[0].kind, UnterminatedBrace);
    let [good, last] = commented_quote.entries.as_slice() else {
        panic!("expected both entries after the malformed entry and comment");
    };
    assert_eq!(good.key, "good");
    assert_eq!(good.title(), "Valid");
    assert_eq!(last.key, "last");

    for (source, kind) in [
        (
            "@misc{broken,title={Example: @book{fake}} !}\n@misc{last}",
            ExpectedCommaOrClose,
        ),
        (
            "@misc{bad,title=\"Example @book{fake}\", year !}\n@misc{last}",
            ExpectedEquals,
        ),
        (
            "@misc{bad,title=\"Example @book(fake)\", year !}\n@misc{last}",
            ExpectedEquals,
        ),
        (
            "@misc{bad,title=\"Example @book(fake,title={A (})\", year !}\n@misc{last}",
            ExpectedEquals,
        ),
    ] {
        let nested = parse_bibtex(source);
        assert_eq!(nested.diagnostics.len(), 1, "{source}");
        assert_eq!(nested.diagnostics[0].kind, kind, "{source}");
        let [last] = nested.entries.as_slice() else {
            panic!("recovery must skip directives inside a complete value: {source}");
        };
        assert_eq!(last.key, "last", "{source}");
    }
}

#[test]
fn recovers_quoted_citation_after_unterminated_value() {
    for (source, kind) in [
        (
            "@misc{bad,title=\"oops\n@book(good,title=\",Valid\")\n@misc{last}",
            UnterminatedQuote,
        ),
        (
            concat!(
                "@misc{bad,title=\"oops\n",
                "% @book{comment-decoy, title = \"Ignored\"}\n",
                "Contact lab@example.org for details.\n",
                "@book(good,title=\",Valid\")\n",
                "@misc{last}",
            ),
            UnterminatedQuote,
        ),
    ] {
        let doc = parse_bibtex(source);
        assert_eq!(doc.diagnostics.len(), 1, "{source}");
        assert_eq!(doc.diagnostics[0].kind, kind, "{source}");
        let [good, last] = doc.entries.as_slice() else {
            panic!("expected both valid entries after the unterminated value: {source}");
        };
        assert_eq!(good.key, "good");
        assert_eq!(good.title(), ",Valid");
        assert_eq!(last.key, "last");
    }
}

#[test]
fn retries_earlier_complete_siblings_when_a_quote_consumes_their_source() {
    let doc = parse_bibtex(concat!(
        "@bad{x,title=\"oops\n",
        "% @book{comment-decoy}\n",
        "Contact lab@example.org for details.\n",
        "@book{recovered,title={Valid}}\r\n",
        "@book(good,title=\"Okay\")\n",
        "@misc{last}",
    ));
    let [error] = doc.diagnostics.as_slice() else {
        panic!("expected one diagnostic: {:?}", doc.diagnostics);
    };
    assert_eq!(
        (error.kind, error.line, error.column),
        (UnterminatedQuote, 1, 14)
    );
    let [recovered, good, last] = doc.entries.as_slice() else {
        panic!("expected all valid siblings: {:?}", doc.entries);
    };
    assert_eq!(
        (recovered.key.as_str(), recovered.title()),
        ("recovered", "Valid")
    );
    assert_eq!((good.key.as_str(), good.title()), ("good", "Okay"));
    assert_eq!(last.key, "last");
}

#[test]
fn retries_the_first_interrupted_quote_when_later_atoms_also_consume_entries() {
    let doc = parse_bibtex(concat!(
        "@bad{x,title=\"oops\n",
        "@book(good,title=\",note=\")\n",
        "@book(last,title=\"Okay\")\n",
    ));
    assert_eq!(doc.diagnostics.len(), 1);
    assert_eq!(doc.diagnostics[0].kind, UnterminatedQuote);
    let [good, last] = doc.entries.as_slice() else {
        panic!("expected both valid siblings: {:?}", doc.entries);
    };
    assert_eq!((good.key.as_str(), good.title()), ("good", ",note="));
    assert_eq!((last.key.as_str(), last.title()), ("last", "Okay"));
}

#[test]
fn reports_first_unexpected_scalar_and_skips_comment_only_trivia() {
    let source =
        "% @misc{ignored}\r\n  猫 stray text\r\n@misc{猫, title {oops}}\r@book{good}\n\tend";
    let doc = parse_bibtex(source);
    let [first, second, third] = doc.diagnostics.as_slice() else {
        panic!("expected three diagnostics: {:?}", doc.diagnostics);
    };
    assert_eq!(
        (first.kind, first.line, first.column),
        (UnexpectedText, 2, 3)
    );
    assert_eq!(&source[first.span.clone()], "猫");
    assert_eq!(
        (second.kind, second.line, second.column),
        (ExpectedEquals, 3, 16)
    );
    assert_eq!(&source[second.span.clone()], "{");
    assert_eq!(
        (third.kind, third.line, third.column),
        (UnexpectedText, 5, 2)
    );
    assert_eq!(&source[third.span.clone()], "e");
    assert_eq!(doc.entries[0].key, "good");

    let garbage = parse_bibtex("garbage\r\n and more garbage");
    assert!(garbage.entries.is_empty());
    assert_eq!(garbage.diagnostics.len(), 1);
    assert_eq!(garbage.diagnostics[0].kind, UnexpectedText);

    let trivia = parse_bibtex("\u{feff}\t \r\n% comment @misc{ignored}\r\n");
    assert!(trivia.entries.is_empty());
    assert!(trivia.diagnostics.is_empty());
    let with_bom = parse_bibtex("\u{feff}@misc{x}");
    assert!(with_bom.diagnostics.is_empty());
    assert_eq!(with_bom.entries[0].span.start, 3);
}

#[test]
fn diagnoses_truncated_and_invalid_directives_without_cascades() {
    for (source, kind, offset) in [
        ("@", ExpectedType, 1),
        ("@article", ExpectedOpen, 8),
        ("@misc{", ExpectedKey, 6),
        ("@misc{bad,", ExpectedFieldName, 10),
        ("@misc{bad, year=", ExpectedValue, 16),
        ("@misc{bad, year=2025", ExpectedCommaOrClose, 20),
        ("@comment{unfinished", UnterminatedComment, 8),
        ("@string{=x}", ExpectedMacroName, 8),
        ("@string{x}", ExpectedEquals, 9),
        ("@preamble{\"x\"", ExpectedClose, 13),
        ("@misc{a,title={", UnterminatedBrace, 14),
        ("@misc{a,title=\"", UnterminatedQuote, 14),
    ] {
        let doc = parse_bibtex(source);
        assert!(doc.entries.is_empty(), "{source}");
        let [error] = doc.diagnostics.as_slice() else {
            panic!(
                "expected one diagnostic for {source}: {:?}",
                doc.diagnostics
            );
        };
        assert_eq!(
            (error.kind, error.span.start, error.line, error.column),
            (kind, offset, 1, offset + 1),
            "{source}"
        );
        assert!(source.get(error.span.clone()).is_some());
        assert!(!error.message.trim().is_empty());
    }
}

#[test]
fn recovers_with_one_diagnostic_per_broken_directive_across_long_runs() {
    const COUNT: usize = 4_096;
    let mut source = String::from("@misc{first}\r\n");
    source.push_str(&"@misc{bad,title={never closes\r\n".repeat(COUNT));
    source.push_str(&"@misc(bad,title=\"never closes\r\n".repeat(COUNT));
    source.push_str("@misc{last}");
    let doc = parse_bibtex(&source);
    assert_eq!(doc.diagnostics.len(), 2 * COUNT);
    assert_eq!(
        doc.entries
            .iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>(),
        ["first", "last"]
    );
    for (index, diagnostic) in doc.diagnostics.iter().enumerate() {
        let (kind, opening) = if index < COUNT {
            (UnterminatedBrace, "{")
        } else {
            (UnterminatedQuote, "\"")
        };
        assert_eq!(
            (diagnostic.kind, diagnostic.line, diagnostic.column),
            (kind, index + 2, 17)
        );
        assert_eq!(&source[diagnostic.span.clone()], opening);
    }
}

#[test]
fn keeps_directive_like_text_inside_multiline_values_and_comments() {
    let source = concat!(
        "@comment{Example citation:\n",
        "@book{comment-example, title = {Illustration}}\n",
        "}\n",
        "@misc{real, note = {Example citation:\n",
        "@book{field-example, title = {Illustration}}\n",
        "end of example}}\n",
        "@misc{next}\n",
    );
    let doc = parse_bibtex(source);
    assert!(doc.diagnostics.is_empty());
    let [real, next] = doc.entries.as_slice() else {
        panic!("expected the two actual entries");
    };
    assert_eq!(real.key, "real");
    assert_eq!(next.key, "next");
    assert_eq!(
        real.field("note").expect("multiline example").display_value,
        "Example citation: @book{field-example, title = {Illustration}} end of example"
    );
}

#[test]
fn creates_an_entry_without_rewriting_existing_bytes() {
    let patch = patch_create_entry(
        LIBRARY,
        &NewBibEntry {
            entry_type: "book".into(),
            key: "New-2026".into(),
            fields: vec![
                ("title".into(), "A {{DNA}} atlas".into()),
                ("author".into(), "王, 華".into()),
                ("year".into(), "2026".into()),
            ],
        },
    )
    .expect("create new book");
    assert!(patch.range.is_empty());
    let edited = apply_and_check_undo(LIBRARY, patch);
    let doc = parse_bibtex(&edited);
    assert!(doc.diagnostics.is_empty());
    assert_eq!(doc.entries.len(), 4);
    let book = doc
        .entries
        .iter()
        .find(|entry| entry.key == "New-2026")
        .expect("new book");
    assert_eq!(book.entry_type, "book");
    assert_eq!(book.title(), "A DNA atlas");
    assert_eq!(
        book.field("title").expect("title field").display_value,
        "A {{DNA}} atlas"
    );
    assert_eq!(book.author(), "王, 華");
    assert_eq!(book.year(), "2026");
    assert_eq!(book.field("year").expect("year field").raw_value, "{2026}");
}

#[test]
fn creates_a_zero_field_entry_with_a_key_comma() {
    let patch = patch_create_entry(
        "",
        &NewBibEntry {
            entry_type: "misc".into(),
            key: "empty".into(),
            fields: Vec::new(),
        },
    )
    .expect("create fieldless entry");
    assert_eq!(apply_and_check_undo("", patch), "@misc{empty,}\n");
}

#[test]
fn edits_and_exports_cr_only_bibliography() {
    const SOURCE: &str = "% library\r@string{j = \"Journal\"}\r@misc{x,\r  title = {Existing}\r}\r";
    let created = apply_and_check_undo(
        SOURCE,
        patch_create_entry(
            SOURCE,
            &NewBibEntry {
                entry_type: "book".into(),
                key: "y".into(),
                fields: vec![("title".into(), "Appended".into())],
            },
        )
        .expect("append to CR-only file"),
    );
    assert!(created.starts_with(SOURCE));
    assert!(!created.contains('\n'));
    let doc = parse_bibtex(&created);
    assert!(doc.diagnostics.is_empty());
    assert_eq!(doc.entries[1].title(), "Appended");

    let updated = apply_and_check_undo(
        &created,
        patch_update_entry(
            &created,
            &doc,
            0,
            &BibEntryUpdate {
                fields: vec![("year".into(), Some("2026".into()))],
                ..BibEntryUpdate::default()
            },
        )
        .expect("add field to CR-only entry"),
    );
    assert!(!updated.contains('\n'));
    let doc = parse_bibtex(&updated);
    assert!(doc.diagnostics.is_empty());
    assert_eq!(doc.entries[0].year(), "2026");
    assert!(updated.contains("\r  year = {2026}"));

    let deleted = apply_and_check_undo(
        &updated,
        patch_delete_entry(&updated, &doc, 1).expect("delete appended entry"),
    );
    assert!(!deleted.contains('\n'));
    assert!(!deleted.contains("Appended"));
    assert!(deleted.starts_with("% library\r@string{j = \"Journal\"}\r"));
    let doc = parse_bibtex(&deleted);
    assert!(doc.diagnostics.is_empty());
    assert_eq!(doc.entries.len(), 1);

    let exported = export_slim_bibtex(&deleted, &doc, &HashSet::from(["x".into()]), false);
    assert!(exported.starts_with("@string{j = \"Journal\"}\r"));
    assert!(exported.ends_with("}\r"));
    assert!(!exported.contains('\n'));
    let doc = parse_bibtex(&exported);
    assert!(doc.diagnostics.is_empty());
    assert_eq!(doc.entries[0].title(), "Existing");
    assert_eq!(doc.entries[0].year(), "2026");
}

#[test]
fn updates_entry_identity_and_fields_without_reformatting_neighbors() {
    const SOURCE: &str = concat!(
        "% catalogue\r\n",
        "@BoOk(Old,\r\n",
        "  TITLE = \"Old title\",\r\n",
        "  YEAR  =  2024,\r\n",
        "  note = {internal},\r\n",
        ")\r\n",
        "% retain between entries\r\n",
        "@misc{Other, title = {  Untouched  }}\r\n",
    );
    let original = parse_bibtex(SOURCE);
    let updated = apply_and_check_undo(
        SOURCE,
        patch_update_entry(
            SOURCE,
            &original,
            0,
            &BibEntryUpdate {
                entry_type: Some("inproceedings".into()),
                key: Some("New-目录".into()),
                fields: vec![
                    ("title".into(), Some("New title".into())),
                    ("note".into(), None),
                    ("booktitle".into(), Some("Annual Meeting".into())),
                ],
            },
        )
        .expect("update parenthesized entry"),
    );
    let doc = parse_bibtex(&updated);
    assert!(doc.diagnostics.is_empty());
    let [entry, neighbor] = doc.entries.as_slice() else {
        panic!("expected the edited entry and its neighbor");
    };
    assert_eq!(entry.entry_type, "inproceedings");
    assert_eq!(entry.key, "New-目录");
    assert_eq!(entry.title(), "New title");
    assert_eq!(
        entry.field("title").expect("updated title").raw_value,
        "{New title}"
    );
    assert_eq!(entry.venue(), "Annual Meeting");
    assert!(entry.field("note").is_none());
    let untouched_year = entry.field("year").expect("untouched year");
    assert_eq!(&updated[untouched_year.span.clone()], "YEAR  =  2024");
    assert_eq!(
        &updated[entry.span.end..neighbor.span.start],
        "\r\n% retain between entries\r\n"
    );
    assert_eq!(
        &updated[neighbor.span.start..],
        "@misc{Other, title = {  Untouched  }}\r\n"
    );
    assert_eq!(&updated[..entry.span.start], "% catalogue\r\n");
}

#[test]
fn replaces_final_field_in_inline_and_multiline_entries() {
    let update = BibEntryUpdate {
        fields: vec![
            ("note".into(), None),
            ("title".into(), Some(r"Literal \{ brace".into())),
        ],
        ..BibEntryUpdate::default()
    };
    for (source, retained_year) in [
        ("@misc{x, note={old},}", ""),
        ("@misc{x, YEAR=2025, note={old}}", "2025"),
        ("@misc{x, YEAR=2025, note={old},}", "2025"),
        ("@misc{x,\n  YEAR=2025,\n  note={old}\n}", "2025"),
        ("@misc{x,\n  YEAR=2025,\n  note={old},\n}", "2025"),
    ] {
        let doc = parse_bibtex(source);
        assert!(doc.diagnostics.is_empty(), "{source}");
        let edited = apply_and_check_undo(
            source,
            patch_update_entry(source, &doc, 0, &update).expect("replace final field"),
        );
        let reparsed = parse_bibtex(&edited);
        assert!(reparsed.diagnostics.is_empty(), "{edited}");
        let [entry] = reparsed.entries.as_slice() else {
            panic!("expected one edited entry: {edited}");
        };
        assert_eq!(entry.key, "x");
        assert_eq!(entry.year(), retained_year);
        if !retained_year.is_empty() {
            assert!(edited.contains("YEAR=2025"));
        }
        assert_eq!(entry.title(), r"Literal \{ brace");
        assert!(entry.field("note").is_none());
    }
}

#[test]
fn replaces_all_fields_without_duplicating_the_key_comma() {
    let update = BibEntryUpdate {
        fields: vec![
            ("file".into(), None),
            ("owner".into(), None),
            ("title".into(), Some("New title".into())),
        ],
        ..BibEntryUpdate::default()
    };
    for (source, expected) in [
        (
            "@misc{x, file={local.pdf}}",
            "@misc{x, title = {New title}}",
        ),
        (
            "@misc(x, file={local.pdf}, owner={ana},)",
            "@misc(x, title = {New title},)",
        ),
        (
            "@misc(x, % key separator\n  file={local.pdf},\n  owner={ana}\n)",
            "@misc(x, % key separator\n  \n  title = {New title}\n)",
        ),
    ] {
        let doc = parse_bibtex(source);
        assert!(doc.diagnostics.is_empty(), "{source}");
        let edited = apply_and_check_undo(
            source,
            patch_update_entry(source, &doc, 0, &update).expect("replace all fields"),
        );
        assert_eq!(edited, expected);
        let reparsed = parse_bibtex(&edited);
        assert!(reparsed.diagnostics.is_empty(), "{edited}");
        let [entry] = reparsed.entries.as_slice() else {
            panic!("expected one edited entry: {edited}");
        };
        assert_eq!(entry.key, "x");
        assert_eq!(entry.fields.len(), 1);
        assert_eq!(entry.title(), "New title");
    }
}

#[test]
fn rejects_duplicates_injection_stale_documents_and_invalid_indices() {
    let doc = parse_bibtex(LIBRARY);
    for (entry_type, key, fields) in [
        ("book", "Next", vec![]),
        ("book", "", vec![]),
        ("book", " \t", vec![]),
        ("book", "name@host", vec![]),
        ("book", "new, title = {Injected}", vec![]),
        ("book{evil}\n@misc", "new", vec![]),
        ("book", "new", vec![("title = {Injected}", "content")]),
        ("book", "new", vec![("title", "dangling\\")]),
    ] {
        let spec = NewBibEntry {
            entry_type: entry_type.into(),
            key: key.into(),
            fields: fields
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        };
        assert!(
            patch_create_entry(LIBRARY, &spec).is_err(),
            "{entry_type} {key}"
        );
    }
    for key in ["Next", "", " \t", "name@host", "new}\n@misc{evil"] {
        let update = BibEntryUpdate {
            key: Some(key.into()),
            ..BibEntryUpdate::default()
        };
        assert!(
            patch_update_entry(LIBRARY, &doc, 0, &update).is_err(),
            "{key}"
        );
    }

    for invalid in ["text}}\n@misc{evil, note={payload", "dangling\\"] {
        let update = BibEntryUpdate {
            fields: vec![("title".into(), Some(invalid.into()))],
            ..BibEntryUpdate::default()
        };
        assert!(patch_update_entry(LIBRARY, &doc, 0, &update).is_err());
    }

    let changed = LIBRARY.replace("Mapping", "Marking");
    assert_ne!(changed, LIBRARY);
    assert_eq!(changed.len(), LIBRARY.len());
    let update = BibEntryUpdate {
        key: Some("Fresh".into()),
        ..BibEntryUpdate::default()
    };
    assert!(patch_update_entry(&changed, &doc, 0, &update).is_err());
    assert!(patch_delete_entry(&changed, &doc, 0).is_err());
    assert!(patch_reorder_entries(&changed, &doc, 0, 1).is_err());
    assert!(patch_set_tags(&changed, &doc, 0, &["fresh".into()]).is_err());

    let past_end = doc.entries.len();
    assert!(patch_update_entry(LIBRARY, &doc, past_end, &update).is_err());
    assert!(patch_delete_entry(LIBRARY, &doc, usize::MAX).is_err());
    assert!(patch_reorder_entries(LIBRARY, &doc, past_end, 0).is_err());
    assert!(patch_reorder_entries(LIBRARY, &doc, 0, past_end).is_err());
    assert!(patch_set_tags(LIBRARY, &doc, past_end, &[]).is_err());
}

#[test]
fn deletes_entry_and_one_adjacent_blank_line() {
    const SOURCE: &str =
        "% head\r\n@misc{Prev}\r\n\r\n@misc{Gone}\r\n\r\n% keep\r\n@misc{Next}\r\n";
    let doc = parse_bibtex(SOURCE);
    let edited = apply_and_check_undo(
        SOURCE,
        patch_delete_entry(SOURCE, &doc, 1).expect("delete middle entry"),
    );
    assert_eq!(
        edited,
        "% head\r\n@misc{Prev}\r\n\r\n% keep\r\n@misc{Next}\r\n"
    );
    let reparsed = parse_bibtex(&edited);
    assert!(reparsed.diagnostics.is_empty());
    assert_eq!(reparsed.entries.len(), 2);
    assert_eq!(reparsed.entries[1].key, "Next");
}

#[test]
fn reorders_by_rotating_entry_slots_without_moving_comments() {
    const FIRST: &str = "@book{a, title = {北京}}";
    const SECOND: &str = "@MISC(b, note = \"Second\")";
    const THIRD: &str = "@article{c}";
    let slots = |first, second, third| {
        format!(
            "% start\r\n{first}\r\n% gap one\r\n\r\n{second}\r\n@comment{{gap two}}\r\n{third}\r\n% end\r\n"
        )
    };
    let source = slots(FIRST, SECOND, THIRD);
    let doc = parse_bibtex(&source);
    for (from, to, expected, keys) in [
        (0, 2, slots(SECOND, THIRD, FIRST), ["b", "c", "a"]),
        (2, 0, slots(THIRD, FIRST, SECOND), ["c", "a", "b"]),
        (1, 1, source.clone(), ["a", "b", "c"]),
    ] {
        let edited = apply_and_check_undo(
            &source,
            patch_reorder_entries(&source, &doc, from, to).expect("move within entry slots"),
        );
        assert_eq!(edited, expected);
        let reparsed = parse_bibtex(&edited);
        assert!(reparsed.diagnostics.is_empty());
        assert_eq!(
            reparsed
                .entries
                .iter()
                .map(|entry| entry.key.as_str())
                .collect::<Vec<_>>(),
            keys,
        );
    }
}

#[test]
fn sets_and_clears_stable_tags_without_rewriting_other_fields() {
    const SOURCE: &str = concat!(
        "% library\n@misc{tagged,\n",
        "  TITLE = \"A study\", % keep, even when removing tags\n",
        "  keywords = {old},\n",
        "  YEAR  =  2025\n",
        "}\n@misc{bare}\n",
    );
    const RETAINED: &str = "TITLE = \"A study\", % keep, even when removing tags\n";
    let doc = parse_bibtex(SOURCE);
    let tags = [" 数据 ", "DNA", "", "数据", "dna", " DNA ", "mapping"].map(String::from);
    let edited = apply_and_check_undo(
        SOURCE,
        patch_set_tags(SOURCE, &doc, 0, &tags).expect("replace existing tags"),
    );
    let edited_doc = parse_bibtex(&edited);
    assert!(edited_doc.diagnostics.is_empty());
    assert_eq!(
        edited_doc.entries[0].tags(),
        ["数据", "DNA", "dna", "mapping"]
    );
    assert!(edited.contains(RETAINED));
    assert!(edited.starts_with("% library\n"));
    assert!(edited.ends_with("@misc{bare}\n"));

    let cleared = apply_and_check_undo(
        &edited,
        patch_set_tags(&edited, &edited_doc, 0, &[]).expect("clear tag list"),
    );
    let cleared_doc = parse_bibtex(&cleared);
    assert!(cleared_doc.diagnostics.is_empty());
    assert!(cleared_doc.entries[0].tags().is_empty());
    assert!(cleared_doc.entries[0].field("keywords").is_none());
    assert_eq!(cleared_doc.entries[0].title(), "A study");
    assert!(cleared.contains(RETAINED));
    assert!(cleared.contains("YEAR  =  2025"));

    let added = apply_and_check_undo(
        &cleared,
        patch_set_tags(&cleared, &cleared_doc, 1, &["new".into()]).expect("tag a key-only entry"),
    );
    let added_doc = parse_bibtex(&added);
    assert!(added_doc.diagnostics.is_empty());
    assert_eq!(added_doc.entries[1].tags(), ["new"]);
}

#[test]
fn slim_export_preserves_definition_order_and_only_requested_entries() {
    const STRING: &str = "@string{j = \"Café Journal\"}";
    const PREAMBLE: &str = "@preamble{\"Bibliography\"}";
    const SECOND_STRING: &str = "@STRING{suffix = \" Supplement\"}";
    const FIRST: &str = "@book{a, title  =  \"One\", journal = j}";
    const LAST: &str = "@article{c, title = j # suffix, year = 2025}";
    let source = format!(
        "% library\r\n{STRING}\r\n{FIRST}\r\n{PREAMBLE}\r\n@comment{{private comment}}\r\n@misc{{skip}}\r\n{SECOND_STRING}\r\n{LAST}\r\n"
    );
    let doc = parse_bibtex(&source);
    assert!(doc.diagnostics.is_empty());
    for (cited, expected_items) in [
        (
            HashSet::from(["c".into(), "a".into(), "missing".into()]),
            vec![STRING, FIRST, PREAMBLE, SECOND_STRING, LAST],
        ),
        (HashSet::new(), vec![STRING, PREAMBLE, SECOND_STRING]),
    ] {
        let exported = export_slim_bibtex(&source, &doc, &cited, false);
        let mut after_previous = exported.as_str();
        for item in expected_items {
            let position = after_previous
                .find(item)
                .unwrap_or_else(|| panic!("missing or out of order: {item}"));
            after_previous = &after_previous[position + item.len()..];
        }
        assert!(!exported.contains("@comment"));
        let reparsed = parse_bibtex(&exported);
        assert!(reparsed.diagnostics.is_empty());
        let keys = reparsed
            .entries
            .iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>();
        if cited.is_empty() {
            assert!(keys.is_empty());
        } else {
            assert_eq!(keys, ["a", "c"]);
        }
    }
}

#[test]
fn slim_export_strips_all_private_fields_and_keeps_standard_fields_verbatim() {
    const SOURCE: &str = concat!(
        "@article{mixed,\r\n",
        " FiLe = {/home/me/paper.pdf},\r\n",
        " TITLE  =  \"Paper\",\r\n",
        " abstract = {Private summary},\r\n",
        " author = {García, Ana},\r\n",
        " keywords = {DNA},\r\n",
        " groups = {Lab},\r\n",
        " journal = {Café Journal},\r\n",
        " bdsk-url-1 = {https://example.org/private},\r\n",
        " mendeley-tags = {reviewed},\r\n",
        " year = 2025,\r\n",
        " timestamp = {2025-01-20},\r\n",
        " doi = {10.1234/public},\r\n",
        " url = {https://example.org/public},\r\n",
        " note = {Public supplementary data},\r\n",
        " owner = {ana}\r\n",
        "}\r\n",
        "@misc(only-private, file = {local.pdf}, owner = {ana})\r\n",
    );
    let doc = parse_bibtex(SOURCE);
    assert!(doc.diagnostics.is_empty());
    let cited = HashSet::from(["mixed".into(), "only-private".into()]);

    let unstripped = export_slim_bibtex(SOURCE, &doc, &cited, false);
    for entry in &doc.entries {
        assert!(unstripped.contains(&SOURCE[entry.span.clone()]));
    }

    let stripped = export_slim_bibtex(SOURCE, &doc, &cited, true);
    let reparsed = parse_bibtex(&stripped);
    assert!(reparsed.diagnostics.is_empty(), "{stripped}");
    let [mixed, only_private] = reparsed.entries.as_slice() else {
        panic!("expected both cited entries");
    };
    assert_eq!(mixed.key, "mixed");
    assert_eq!(only_private.key, "only-private");
    assert!(only_private.fields.is_empty());

    let standard = ["title", "author", "journal", "year", "doi", "url", "note"];
    assert_eq!(
        mixed
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        standard,
    );
    for name in standard {
        let before = doc.entries[0]
            .field(name)
            .expect("standard field in fixture");
        let after = mixed.field(name).expect("standard field retained");
        assert_eq!(&stripped[after.span.clone()], &SOURCE[before.span.clone()]);
    }
    for name in [
        "file",
        "abstract",
        "keywords",
        "groups",
        "bdsk-url-1",
        "mendeley-tags",
        "timestamp",
        "owner",
    ] {
        assert!(mixed.field(name).is_none(), "{name}");
    }
}

#[test]
fn slim_export_retains_key_comma_when_all_fields_are_private() {
    let cited = HashSet::from(["x".into()]);
    for (source, expected) in [
        ("@misc{x, file={local.pdf}}", "@misc{x,}\n"),
        ("@misc{x}", "@misc{x,}\n"),
        ("@misc(x)", "@misc{x,}\n"),
        ("@misc(x,)", "@misc{x,}\n"),
        ("@misc(x, file={local.pdf})", "@misc{x,}\n"),
        ("@misc(x, file={local.pdf}, owner={ana})", "@misc{x,}\n"),
        ("@misc(x, file={local.pdf}, owner={ana},)", "@misc{x,}\n"),
        (
            "@misc(x , % key separator\r\n\tfile % field comment\r\n\t= {local.pdf}, % after file\r\n\towner = {ana},\r\n  )",
            "@misc{x , % key separator\r\n\t% field comment\r\n % after file\r\n\t\r\n  }\r\n",
        ),
    ] {
        let doc = parse_bibtex(source);
        assert!(doc.diagnostics.is_empty(), "{source}");
        let eol = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        assert_eq!(
            export_slim_bibtex(source, &doc, &cited, false),
            format!("{source}{eol}")
        );
        let exported = export_slim_bibtex(source, &doc, &cited, true);
        assert_eq!(exported, expected);
        let reparsed = parse_bibtex(&exported);
        assert!(reparsed.diagnostics.is_empty(), "{exported}");
        let [entry] = reparsed.entries.as_slice() else {
            panic!("expected one cited entry: {exported}");
        };
        assert_eq!(entry.key, "x");
        assert!(entry.fields.is_empty());
    }
}

#[cfg(feature = "vfs")]
#[test]
fn typst_compiles_citations_to_created_and_stripped_entries() {
    use crate::contracts::{PagedDocument, ProjectConfig, WorldProvider};
    use crate::vfs::Vfs;
    use std::fs;

    let source = "@misc(x, file={local.pdf})\n@misc(y, title={Keep (me)}, file={local.pdf})";
    let exported = export_slim_bibtex(
        source,
        &parse_bibtex(source),
        &HashSet::from(["x".into(), "y".into()]),
        true,
    );
    assert_eq!(exported, "@misc{x,}\n\n@misc{y, title={Keep (me)}}\n");
    let patch = patch_create_entry(
        &exported,
        &NewBibEntry {
            entry_type: "misc".into(),
            key: "empty".into(),
            fields: Vec::new(),
        },
    )
    .expect("append fieldless entry");
    let bibliography = apply_and_check_undo(&exported, patch);

    let dir = tempfile::tempdir().expect("create Typst project directory");
    fs::write(
        dir.path().join("main.typ"),
        "@x, @y and @empty\n\n#bibliography(\"refs.bib\")",
    )
    .expect("write Typst source");
    fs::write(dir.path().join("refs.bib"), bibliography).expect("write produced bibliography");
    let vfs = Vfs::with_system_fonts(ProjectConfig::new(dir.path(), "main.typ"), false)
        .expect("open project");
    let world = vfs.freeze(vfs.build_id()).expect("freeze project");
    typst::compile::<PagedDocument>(world.upcast())
        .output
        .expect("Typst should resolve all three citations");
}

#[test]
fn slim_export_strips_private_quoted_value_with_escaped_quote_and_percent() {
    let source = "@article % header\n{x, file=\"path\\\"%sensitive\", title={safe}}";
    let doc = parse_bibtex(source);
    assert!(doc.diagnostics.is_empty());
    let exported = export_slim_bibtex(source, &doc, &HashSet::from(["x".into()]), true);
    assert!(!exported.contains("path"));
    assert!(!exported.contains("sensitive"));
    let reparsed = parse_bibtex(&exported);
    assert!(reparsed.diagnostics.is_empty(), "{exported}");
    let [entry] = reparsed.entries.as_slice() else {
        panic!("expected retained citation: {exported}");
    };
    assert_eq!(entry.key, "x");
    assert_eq!(entry.title(), "safe");
    assert!(entry.field("file").is_none());
}

#[test]
fn slim_export_uses_source_when_public_metadata_was_modified() {
    const SOURCE: &str = "@misc{x,file={secret.pdf}}";
    let cited = HashSet::from(["x".into()]);
    let mut doc = parse_bibtex(SOURCE);
    doc.entries[0].fields[0].name = "note".into();
    let stripped = export_slim_bibtex(SOURCE, &doc, &cited, true);
    assert!(!stripped.contains("secret.pdf"));
    let reparsed = parse_bibtex(&stripped);
    assert!(reparsed.diagnostics.is_empty());
    let [entry] = reparsed.entries.as_slice() else {
        panic!("expected cited entry after removing its private field");
    };
    assert_eq!(entry.key, "x");
    assert!(entry.fields.is_empty());

    doc.entries[0].span = 0..SOURCE.len() + 1;
    let unstripped = export_slim_bibtex(SOURCE, &doc, &cited, false);
    assert_eq!(unstripped.trim_end(), SOURCE);
}

#[test]
fn matches_unicode_query_tokens_across_indexed_fields() {
    let doc = parse_bibtex(LIBRARY);
    let entry = &doc.entries[0];
    for query in [
        "",
        "  \t\n",
        "LI2025-数据",
        "MAPPING",
        "GARCÍA",
        "2025",
        "LETTERS",
        "数据",
        "ARTICLE",
        "  ARTICLE\tGARCÍA\u{2003}2025\nLETTERS MAPPING 数据 LI2025-数据 ",
    ] {
        assert!(matches_query(entry, query), "{query:?}");
    }
    for query in [
        "GARCÍA missing",
        "mapping 2026",
        "book",
        "samples",
        "10.1234/example.2025",
    ] {
        assert!(!matches_query(entry, query), "{query:?}");
    }

    let proceedings = &doc.entries[1];
    assert!(matches_query(proceedings, "INPROCEEDINGS MEETING"));
    assert!(!matches_query(proceedings, "MEETING MAPPING"));

    let greek = parse_bibtex("@misc{greek, title={ΟΣ}}");
    assert!(matches_query(&greek.entries[0], "οσ"));
}

#[test]
fn venue_display_and_field_name_use_the_same_nonempty_field() {
    let doc = parse_bibtex(concat!(
        "@misc{publisher, journal={{ }}, booktitle={{{ }}}, publisher={{Press}}}\n",
        "@misc{journal, booktitle={Proceedings}, JOURNAL={{Journal}}, publisher={Press}}\n",
        "@misc{booktitle, journal={{}}, booktitle={Proceedings}, publisher={Press}}\n",
        "@misc{all-empty, journal={{}}, booktitle={{{ }}}, publisher=\"\"}\n",
        "@misc{absent, title={Title}}\n",
    ));
    assert!(doc.diagnostics.is_empty());
    assert_eq!(
        doc.entries
            .iter()
            .map(|entry| (entry.venue(), entry.venue_field_name()))
            .collect::<Vec<_>>(),
        [
            ("Press", Some("publisher")),
            ("Journal", Some("journal")),
            ("Proceedings", Some("booktitle")),
            ("", None),
            ("", None),
        ]
    );
}

#[test]
fn searches_clean_metadata_and_preserves_markup_in_patches_and_export() {
    const SOURCE: &str = concat!(
        "@article{damping,\n",
        "  title = {Upper limit to {Landau} damping},\n",
        "  journal = {The{or}y},\n",
        "  author = {L.{D.} Landau},\n",
        "  note = {private?}\n",
        "}\n",
    );
    let doc = parse_bibtex(SOURCE);
    assert!(doc.diagnostics.is_empty());
    let entry = &doc.entries[0];
    assert_eq!(entry.title(), "Upper limit to Landau damping");
    assert_eq!(entry.venue(), "Theory");
    assert_eq!(entry.author(), "L.D. Landau");
    for query in ["Landau theory", "l.d. damping"] {
        assert!(matches_query(entry, query), "{query}");
    }
    for query in ["Landau mechanics", "Theory thermodynamics", "{Landau}"] {
        assert!(!matches_query(entry, query), "{query}");
    }

    let title = entry.field("title").expect("title field");
    assert_eq!(title.raw_value, "{Upper limit to {Landau} damping}");
    assert_eq!(title.display_value, "Upper limit to {Landau} damping");
    let edited = apply_and_check_undo(
        SOURCE,
        patch_update_entry(
            SOURCE,
            &doc,
            0,
            &BibEntryUpdate {
                fields: vec![("note".into(), Some("changed".into()))],
                ..BibEntryUpdate::default()
            },
        )
        .expect("patch note"),
    );
    assert_eq!(edited, SOURCE.replace("{private?}", "{changed}"));
    assert_eq!(
        export_slim_bibtex(
            &edited,
            &parse_bibtex(&edited),
            &HashSet::from(["damping".into()]),
            false
        ),
        edited,
    );
}

#[test]
fn keeps_latex_argument_and_script_groups_when_cleaning_display() {
    let source = r#"@misc{x,
        title={\emph{Vision} {Landau} {{DNA}} and \frac{A}{B}},
        author={\'{E}va and \{literal\}},
        journal={{E} = $x^{2}+a_{ij}$, \textcolor [RGB]{0,0,0}{text}}
    }"#;
    let doc = parse_bibtex(source);
    assert!(doc.diagnostics.is_empty());
    let entry = &doc.entries[0];
    assert_eq!(entry.title(), r"\emph{Vision} Landau DNA and \frac{A}{B}");
    assert_eq!(entry.author(), r"\'{E}va and \{literal\}");
    assert_eq!(
        entry.venue(),
        r"E = $x^{2}+a_{ij}$, \textcolor [RGB]{0,0,0}{text}"
    );
}

#[test]
fn sidecar_roundtrips_relative_file_metadata_and_rejects_escaping_paths() {
    let first = Path::new("refs").join("papers.bib");
    let second = Path::new("附录").join("papers.bib");
    let traversal = Path::new("refs").join("..").join("papers.bib");
    let leading_parent = Path::new("..").join("papers.bib");
    let absolute = std::env::current_dir()
        .expect("test working directory")
        .join(&first);
    let mut sidecar = BibSidecar::default();
    assert!(sidecar.get(&first).is_none());
    assert!(sidecar.set(
        &first,
        BibSidecarMeta {
            pinned_keys: vec!["Li2025-数据".into(), "Next".into()]
        }
    ));
    assert!(sidecar.set(
        &second,
        BibSidecarMeta {
            pinned_keys: vec!["KeyOnly".into()]
        }
    ));

    for invalid in [&traversal, &leading_parent, &absolute] {
        assert!(!sidecar.set(
            invalid,
            BibSidecarMeta {
                pinned_keys: vec!["Invalid".into()]
            }
        ));
        assert!(sidecar.get(invalid).is_none());
    }

    let json = sidecar.to_json().expect("serialize sidecar");
    let restored = BibSidecar::from_json(&json);
    assert_eq!(
        restored.get(&first).expect("first file").pinned_keys,
        ["Li2025-数据", "Next"]
    );
    assert_eq!(
        restored.get(&second).expect("second file").pinned_keys,
        ["KeyOnly"]
    );
    assert!(restored.get(Path::new("papers.bib")).is_none());
    for corrupt in [
        "{",
        "not JSON",
        &json[..json.rfind('}').expect("JSON object ends with a brace")],
    ] {
        let empty = BibSidecar::from_json(corrupt);
        assert!(empty.get(&first).is_none());
        assert!(empty.get(&second).is_none());
    }
}
