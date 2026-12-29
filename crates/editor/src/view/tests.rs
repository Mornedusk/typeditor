use super::*;
use gpui_component::input::{FoldRange, InputEdit, Point};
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
        let p = Point::new(0, 0);
        changes.include(
            InputEdit {
                start_byte: start,
                old_end_byte: start + from.len(),
                new_end_byte: start + to.len(),
                start_position: p,
                old_end_position: p,
                new_end_position: p,
            },
            &text,
        );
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
