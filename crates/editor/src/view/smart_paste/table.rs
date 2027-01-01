use std::fmt::Write as _;
use typst_syntax::SyntaxKind;

use super::super::math::MAX_FORMULA;

/// Convert a rectangular clipboard table to Typst markup.
pub fn convert_table(raw: &str) -> Option<String> {
    let mut lines = raw.lines();
    let first = lines.next()?;
    let second = lines.next()?;
    if is_dollar_formula(raw.trim()) {
        return None;
    }
    let markdown_columns = if markdown_cells(first).is_some()
        && second.contains('-')
        && second
            .bytes()
            .all(|byte| matches!(byte, b'|' | b'-' | b':' | b' ' | b'\t'))
    {
        if let Some(cells) = markdown_cells(second) {
            let mut columns = 0;
            for cell in cells {
                let cell = cell.strip_prefix(':').unwrap_or(cell);
                let cell = cell.strip_suffix(':').unwrap_or(cell);
                if cell.len() < 3 || !cell.bytes().all(|byte| byte == b'-') {
                    return None;
                }
                columns += 1;
            }
            Some(columns)
        } else {
            None
        }
    } else {
        None
    };
    let columns = if let Some(columns) = markdown_columns {
        for row in std::iter::once(first).chain(lines) {
            if markdown_cells(row)?.count() != columns
                || has_control(row)
                || (!row.trim_start().starts_with('|') && looks_like_source_or_list(row))
            {
                return None;
            }
        }
        columns
    } else {
        let columns = first.split('\t').count();
        if columns < 2 {
            return None;
        }
        let mut nonempty = 0;
        for row in raw.lines() {
            if has_control(row)
                || looks_like_source_or_list(row)
                || row.split('\t').count() != columns
                || row.split('\t').any(|cell| {
                    // A leading quote without a closing quote may open a
                    // spreadsheet field containing tabs or physical newlines.
                    cell.strip_prefix('"').is_some_and(|rest| {
                        rest.strip_suffix('"')
                            .is_none_or(|inner| inner.contains('"'))
                    })
                })
            {
                return None;
            }
            nonempty += usize::from(!row.trim().is_empty());
        }
        if nonempty < 2 {
            return None;
        }
        columns
    };

    // Validate borrowed rows before allocating. Each cell adds a fixed amount
    // of markup and each character has bounded expansion, even for empty cells
    // and heavily escaped data.
    let mut output = String::with_capacity(raw.len());
    write!(output, "#table(\n  columns: {columns},\n  table.header(")
        .expect("writing to a String cannot fail");
    for (index, row) in raw.lines().enumerate() {
        if markdown_columns.is_some() && index == 1 {
            continue;
        }
        if index > 0 {
            output.push_str("  ");
        }
        if markdown_columns.is_some() {
            write_cells(&mut output, markdown_cells(row)?, true);
        } else {
            write_cells(&mut output, row.split('\t'), false);
        }
        if index == 0 {
            output.push_str("),");
        } else {
            output.push(',');
        }
        output.push('\n');
    }
    output.push(')');
    Some(output)
}

/// A single dollar-wrapped formula can contain tabs and physical newlines.
fn is_dollar_formula(raw: &str) -> bool {
    let delimiter = if raw.starts_with("$$") { "$$" } else { "$" };
    let Some(body) = raw
        .strip_prefix(delimiter)
        .and_then(|rest| rest.strip_suffix(delimiter))
    else {
        return false;
    };
    if raw.len() > MAX_FORMULA || !body.contains('$') {
        return true;
    }
    // Parse ambiguous inner dollars using Typst's own rules for escapes,
    // strings and comments. A doubled wrapper needs only one pair for this.
    let single = if delimiter == "$$" {
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    matches!(
        typst_syntax::parse(single).children().as_slice(),
        [node] if node.kind() == SyntaxKind::Equation
    )
}

fn has_control(row: &str) -> bool {
    row.chars().any(|ch| ch.is_control() && ch != '\t')
}

fn looks_like_source_or_list(row: &str) -> bool {
    let row = row.trim_start();
    if let Some(code) = row.strip_prefix('#') {
        let end = code
            .find(|ch: char| !typst_syntax::is_id_continue(ch))
            .unwrap_or(code.len());
        if matches!(
            &code[..end],
            "let"
                | "set"
                | "show"
                | "import"
                | "include"
                | "if"
                | "for"
                | "while"
                | "context"
                | "return"
                | "break"
                | "continue"
        ) || code[end..].starts_with(['(', '[', '{', '.'])
            || code.starts_with('!')
        {
            return true;
        }
    }
    let word = row.split_whitespace().next().unwrap_or_default();
    if (!word.is_empty() && word.bytes().all(|byte| byte == b'='))
        || matches!(
            word,
            "-" | "*"
                | "+"
                | "•"
                | ">"
                | "/"
                | "fn"
                | "let"
                | "const"
                | "var"
                | "def"
                | "class"
                | "use"
                | "import"
                | "return"
                | "function"
                | "pub"
                | "async"
        )
        || ["//", "/*", "*/", "```"]
            .into_iter()
            .any(|prefix| row.starts_with(prefix))
        || row.starts_with(['{', '}'])
    {
        return true;
    }
    word.strip_suffix(['.', ')', '、']).is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn markdown_cells(row: &str) -> Option<impl Iterator<Item = &str>> {
    let row = row.trim_matches([' ', '\t']);
    if row == "|" {
        return None;
    }
    let leading = row.starts_with('|');
    let row = row.strip_prefix('|').unwrap_or(row);
    let trailing = row.strip_suffix('|').filter(|prefix| {
        prefix
            .bytes()
            .rev()
            .take_while(|&byte| byte == b'\\')
            .count()
            .is_multiple_of(2)
    });
    let row = trailing.unwrap_or(row);
    if !leading && trailing.is_none() && split_pipes(row).nth(1).is_none() {
        return None;
    }
    Some(split_pipes(row))
}

fn split_pipes(row: &str) -> impl Iterator<Item = &str> {
    let mut escaped = false;
    row.split(move |ch| {
        let delimiter = ch == '|' && !escaped;
        escaped = ch == '\\' && !escaped;
        delimiter
    })
    .map(|cell| cell.trim_matches([' ', '\t']))
}

fn write_cells<'a>(output: &mut String, cells: impl Iterator<Item = &'a str>, markdown: bool) {
    for (index, cell) in cells.enumerate() {
        if index > 0 {
            output.push_str(", ");
        }
        output.push('[');
        write_cell(output, cell, markdown);
        output.push(']');
    }
}

fn write_cell(output: &mut String, cell: &str, markdown: bool) {
    let mut chars = cell.char_indices().peekable();
    let mut previous = None;
    let mut initial_digits = true;
    while let Some((index, ch)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        if ch == '\\' && next == Some('|') && markdown {
            // The pipe remained in the cell because its final backslash
            // escaped the delimiter. Preserve any preceding backslashes.
            continue;
        }
        let rest = &cell[index..];
        if (ch == ' ' && (index == 0 || previous == Some(' ') || matches!(next, None | Some(' '))))
            || ch == '\t'
            || typst_syntax::is_newline(ch)
        {
            // Typst coalesces ordinary whitespace and trims it at block edges.
            // Only escape spaces that would be lost.
            output.push_str("\\u{");
            if ch == ' ' {
                output.push_str("20");
            } else {
                write!(output, "{:x}", ch as u32).expect("writing to a String cannot fail");
            }
            output.push('}');
        } else {
            let escape = match ch {
                '\\' | '#' | '[' | ']' | '*' | '_' | '`' | '$' | '~' | '<' | '@' | '\'' | '"' => {
                    true
                }
                '/' => index == 0 || matches!(next, Some('/' | '*')),
                'h' => rest.starts_with("https://") || rest.starts_with("http://"),
                '=' | '+' => index == 0,
                '-' => {
                    index == 0 || next.is_some_and(|ch| matches!(ch, '-' | '?') || ch.is_numeric())
                }
                '.' => {
                    rest.starts_with("...")
                        || (initial_digits && next.is_some_and(char::is_whitespace))
                }
                _ => false,
            };
            if escape {
                output.push('\\');
            }
            output.push(ch);
        }
        previous = Some(ch);
        initial_digits &= ch.is_ascii_digit();
    }
}

#[cfg(test)]
mod tests {
    use super::convert_table;
    use typst_syntax::{
        SyntaxNode,
        ast::{AstNode, ContentBlock, Expr},
    };

    fn assert_literal_cells(raw: &str, expected: &[&str]) {
        fn collect_cells(node: &SyntaxNode, cells: &mut Vec<String>) {
            if let Some(block) = ContentBlock::from_untyped(node) {
                let mut text = String::new();
                for expr in block.body().exprs() {
                    match expr {
                        Expr::Text(value) => text.push_str(value.get()),
                        Expr::Escape(value) => text.push(value.get()),
                        Expr::Space(value) => text.push_str(value.to_untyped().leaf_text()),
                        other => panic!("unexpected markup in cell: {other:?}"),
                    }
                }
                cells.push(text);
            } else {
                for child in node.children() {
                    collect_cells(child, cells);
                }
            }
        }

        let result = convert_table(raw).expect("table conversion");
        let root = typst_syntax::parse(&result);
        assert!(!root.diagnosis().errors, "{result}\n{root:?}");
        let mut cells = Vec::new();
        collect_cells(&root, &mut cells);
        assert_eq!(cells, expected, "{result}");
    }

    #[test]
    fn tsv_preserves_crlf_unicode_and_empty_cells() {
        let raw = "\t科学\t\r\nα\t\t\r\n\t\t\r\n\t🙂\t\r\n";
        assert_eq!(
            convert_table(raw).as_deref(),
            Some(
                "#table(\n  columns: 3,\n  table.header([], [科学], []),\n  [α], [], [],\n  [], [], [],\n  [], [🙂], [],\n)"
            )
        );
        assert_literal_cells(
            raw,
            &["", "科学", "", "α", "", "", "", "", "", "", "🙂", ""],
        );
    }

    #[test]
    fn markdown_supports_alignment_optional_edges_and_escaped_pipes() {
        assert_literal_cells(
            "Name | Value | Note\r\n| :--- | :----: | ---: |\r\n| café \\| tea | 12.5 ||\r\n| β | 0 | end\\|",
            &[
                "Name",
                "Value",
                "Note",
                "café | tea",
                "12.5",
                "",
                "β",
                "0",
                "end|",
            ],
        );
        assert_literal_cells("| Name |\n| --- |", &["Name"]);
        assert_literal_cells(
            r"A\\|B
---|---
X\\\|Y|Z",
            &[r"A\\", "B", r"X\\|Y", "Z"],
        );
    }

    #[test]
    fn typst_parser_keeps_cell_contents_literal() {
        let special = r#"#let x = [foo] // comment /* block */ */ ``` $x$ *b* _i_ ~ -- --- -? ... <label> @ref "quotes" 'x' \\u{20}"#;
        let links = "https://example.test/[x] http://example.test http://example.test(a]";
        let spaces = "  keep  spaces  ";
        // Typst source at the start of a TSV row is intentionally ambiguous.
        let raw = format!(
            "A\tB\nletter {special}\t{links}\n{spaces}\t1. numbered\nlabel\t+ item\nminus\t-1"
        );
        assert_literal_cells(
            &raw,
            &[
                "A",
                "B",
                &format!("letter {special}"),
                links,
                spaces,
                "1. numbered",
                "label",
                "+ item",
                "minus",
                "-1",
            ],
        );
        assert_literal_cells(
            "| A |\n| --- |\n| = heading |\n| - item |\n| / term: description |\n| a\u{2028}b |",
            &[
                "A",
                "= heading",
                "- item",
                "/ term: description",
                "a\u{2028}b",
            ],
        );
    }

    #[test]
    fn tsv_allows_literal_hashtags_and_brackets() {
        assert_literal_cells(
            "Tag\tBrackets\n#topic\t[west]\n#node\t[east]\n===literal\t[value]",
            &[
                "Tag",
                "Brackets",
                "#topic",
                "[west]",
                "#node",
                "[east]",
                "===literal",
                "[value]",
            ],
        );
    }

    #[test]
    fn rejects_typst_headings_at_every_depth() {
        for marker in ["=", "==", "===", "======"] {
            let tsv = format!("{marker} title\tlabel\n  {marker} title\tlabel");
            let markdown = format!("{marker} title | label\n---|---\nC | D");
            assert_eq!(convert_table(&tsv), None, "{tsv:?}");
            assert_eq!(convert_table(&markdown), None, "{markdown:?}");
        }
    }

    #[test]
    fn rejects_prose_source_lists_and_malformed_tables() {
        for raw in [
            "",
            "A\tB",
            "A\tB\n\t",
            "A\tB\n\t\n",
            "A\tB\n\nC\tD",
            "A\tB\nC\tD\nprose follows",
            "A\tB\nC\tD\t",
            "A\tB\nC\0\tD",
            "A\tB\n\"embedded\ttab\"\tD",
            "A\tB\n\"embedded\nnewline\"\tD",
            "Some ordinary prose\nwith a second line.",
            "- First\titem\n- Second\titem",
            "\t1. First\n\t2. Second",
            "\t  - First\n\t  - Second",
            "*\tFirst\n*\tSecond",
            "#let\tx = 1\n#set\ttext(size: 12pt)",
            "heading\tvalue\n#show\ttext: none",
            "#foo[Column]\tx\n#bar[Column]\ty",
            "  #node(1)\tlabel\n  #node(2)\tlabel",
            "fn foo() {\tvalue\nreturn x;\tvalue",
            "A | B\nC | D",
            "- A | B\n---|---\n- C | D",
            "#let x = a | b\n---|---\nC | D",
            "| A | B |\n---|---\n#table( | D",
            "A | B\n-- | ---\nC | D",
            "| A\t| B |\n| --\t| --- |\n| C\t| D |",
            "A | B\n:--- : | ---\nC | D",
            "A | B\n--- | ---\nC",
            "A | B\n--- | ---\nC | D | E",
            "| A | B |\n| --- |\n| C | D |",
            "heading\n---\nparagraph",
            "| A | B |\n| --- | --- |\n| C \\| D |",
        ] {
            assert_eq!(convert_table(raw), None, "{raw:?}");
        }
    }
}
