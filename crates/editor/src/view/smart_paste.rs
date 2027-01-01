//! Convert whole clipboard formulas into native Typst math.
mod table;
pub use table::convert_table;

use super::math::{Compiler, MAX_FORMULA};
use super::math_service::{MAX_LATEX_DEPTH, convert_latex_body, known_latex_command};
use std::borrow::Cow;
use typst::foundations::{Repr, Value};
use typst_syntax::{SyntaxKind, SyntaxNode, parse_math};

/// Convert a whole LaTeX display, control-delimited formula, or supported environment.
pub fn convert_latex_math_auto(raw: &str, in_math_mode: bool) -> Option<String> {
    convert_clipboard_math(raw, false, || in_math_mode)
}

/// Convert an explicitly requested LaTeX formula, including bare and single-dollar input.
pub fn convert_latex_math(raw: &str, in_math_mode: bool) -> Option<String> {
    convert_clipboard_math(raw, true, || in_math_mode)
}

pub(super) fn convert_clipboard_math(
    raw: &str,
    explicit: bool,
    in_math_mode: impl FnOnce() -> bool,
) -> Option<String> {
    if raw.len() > MAX_FORMULA {
        return None;
    }
    let raw = raw.trim();
    let wrapper = [
        ("$$", "$$", true),
        (r"\[", r"\]", true),
        (r"\(", r"\)", false),
        ("$", "$", false),
    ]
    .into_iter()
    .find_map(|(left, right, display)| raw.strip_prefix(left).map(|rest| (rest, right, display)));
    let (body, display, whole_env) = if let Some((rest, right, display)) = wrapper {
        if !explicit && right == "$" {
            return None;
        }
        (rest.strip_suffix(right)?.trim(), display, false)
    } else if let Some(name) = raw
        .strip_prefix(r"\begin")
        .and_then(|rest| rest.trim_start().strip_prefix('{'))
        .and_then(|rest| rest.split_once('}').map(|(name, _)| name))
    {
        if !matches!(
            name,
            "align"
                | "align*"
                | "aligned"
                | "equation"
                | "equation*"
                | "gather"
                | "gather*"
                | "multline"
                | "multline*"
                | "split"
                | "cases"
                | "pmatrix"
                | "bmatrix"
                | "Bmatrix"
                | "vmatrix"
                | "Vmatrix"
                | "smallmatrix"
        ) {
            return None;
        }
        (raw, true, true)
    } else if explicit {
        (raw, false, false)
    } else {
        return None;
    };
    let explicit_latex = whole_env || wrapper.is_some_and(|(_, right, _)| right.starts_with('\\'));
    if !clipboard_body(body, whole_env, explicit_latex, wrapper.is_some()) {
        return None;
    }
    let emitted = convert_latex_body(body)?;
    let emitted = quote_text(&emitted)?;
    let syntax = parse_math(&emitted);
    if syntax.diagnosis().errors {
        return None;
    }
    let mut native = String::with_capacity(emitted.len());
    rewrite(&syntax, &emitted, &mut native, true, 0)?;
    let native = native.trim();
    if native.is_empty() || native.len() > MAX_FORMULA || parse_math(native).diagnosis().errors {
        return None;
    }
    Some(if in_math_mode() {
        native.to_owned()
    } else if display {
        format!("$ {native} $")
    } else {
        format!("${native}$")
    })
}

fn clipboard_body(raw: &str, whole_env: bool, explicit_latex: bool, wrapped: bool) -> bool {
    let mut body = raw;
    let mut envs = 0usize;
    let mut known = explicit_latex || wrapped;
    while let Some(ch) = body.chars().next() {
        body = &body[ch.len_utf8()..];
        match ch {
            '$' => return false,
            // Native Typst literals and comments can contain TeX-looking text.
            '"' | '`' | '%' if !explicit_latex => return false,
            '/' if !explicit_latex && body.starts_with(['/', '*']) => return false,
            '^' | '_' if body.trim_start().starts_with('{') => known = true,
            '\\' => {
                let len = body.bytes().take_while(u8::is_ascii_alphabetic).count();
                if len == 0 {
                    let Some(symbol) = body.chars().next() else {
                        return false;
                    };
                    if matches!(symbol, '(' | ')' | '[' | ']')
                        || (!explicit_latex
                            && (matches!(symbol, '^' | '_')
                                || (symbol == '\\' && body.len() + 1 == raw.len())))
                    {
                        return false;
                    }
                    body = &body[symbol.len_utf8()..];
                    continue;
                }
                let (command, rest) = body.split_at(len);
                body = rest;
                match command {
                    "u" if !explicit_latex && body.starts_with('{') => return false,
                    "text" => {
                        // MiTeX emits math aliases for control symbols inside
                        // text, so only quote contents it preserves literally.
                        let Some((literal, tail)) = body
                            .trim_start()
                            .strip_prefix('{')
                            .and_then(|rest| rest.split_once('}'))
                        else {
                            return false;
                        };
                        if literal.contains(['\\', '{', '$', '#', '%']) {
                            return false;
                        }
                        known = true;
                        body = tail;
                    }
                    "begin" => {
                        envs += 1;
                        known |= body.trim_start().starts_with('{');
                    }
                    "end" => {
                        let Some(depth) = envs.checked_sub(1) else {
                            return false;
                        };
                        envs = depth;
                        if whole_env && depth == 0 {
                            return body
                                .trim_start()
                                .strip_prefix('{')
                                .and_then(|rest| rest.split_once('}'))
                                .is_some_and(|(_, tail)| tail.trim().is_empty());
                        }
                    }
                    "left" | "right" => known = true,
                    _ if !known => known = known_latex_command(command),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    !whole_env && envs == 0 && (known || plain_formula(raw))
}

// A run of letters can be prose. A following script makes it a plausible
// product of variables, as in mc^2.
fn plain_formula(body: &str) -> bool {
    let mut letters = 0;
    let mut has_operand = false;
    for (index, ch) in body.char_indices() {
        has_operand |= ch.is_alphanumeric();
        if ch.is_alphabetic() {
            letters += 1;
            continue;
        }
        if letters > 1
            && !body[index..]
                .trim_start()
                .strip_prefix(['^', '_'])
                .is_some_and(|script| script.trim_start().starts_with(char::is_alphanumeric))
        {
            return false;
        }
        letters = 0;
    }
    has_operand && letters <= 1
}

// Decode MiTeX's markup escapes before quoting plain text as a math literal.
fn quote_text(mut emitted: &str) -> Option<Cow<'_, str>> {
    if !emitted.contains('#') {
        return Some(Cow::Borrowed(emitted));
    }
    let mut output = String::with_capacity(emitted.len());
    while let Some((prefix, tail)) = emitted.split_once('#') {
        output.push_str(prefix);
        if prefix
            .bytes()
            .rev()
            .take_while(|&byte| byte == b'\\')
            .count()
            % 2
            != 0
        {
            output.push('#');
            emitted = tail;
            continue;
        }
        let tail = tail.strip_prefix("textmath[")?;
        let mut literal = String::new();
        let mut chars = tail.chars();
        loop {
            match chars.next()? {
                ']' => break,
                '[' | '#' | '$' => return None,
                '\\' => literal.push(chars.next()?),
                ch => literal.push(ch),
            }
        }
        emitted = chars.as_str().strip_prefix(';')?;
        output.push_str(&literal.repr());
    }
    output.push_str(emitted);
    Some(Cow::Owned(output))
}

fn children<'a>(
    node: &'a SyntaxNode,
    source: &'a str,
) -> impl Iterator<Item = (&'a SyntaxNode, &'a str)> + Clone {
    let mut rest = source;
    node.children().as_slice().iter().map(move |child| {
        let (text, tail) = rest.split_at(child.len());
        rest = tail;
        (child, text)
    })
}

fn rewrite(
    node: &SyntaxNode,
    source: &str,
    out: &mut String,
    outer: bool,
    depth: usize,
) -> Option<()> {
    // One TeX level can become several Typst nodes (a call, its arguments,
    // and a math group). Budget for those wrappers while bounding traversal.
    if depth > MAX_LATEX_DEPTH * 4 || node.diagnosis().errors {
        return None;
    }
    match node.kind() {
        SyntaxKind::MathCall => {
            let mut parts = children(node, source);
            let (_, name) = parts.next()?;
            let (args, text) = parts.next()?;
            rewrite_call(name, args, text, out, outer, depth)?;
        }
        SyntaxKind::MathIdent => {
            let name = if source == "diff" { "partial" } else { source };
            Compiler::native_math_value(name)?;
            out.push_str(name);
        }
        SyntaxKind::MathFieldAccess => {
            Compiler::native_math_value(source)?;
            out.push_str(source);
        }
        SyntaxKind::Space => {
            if !out.is_empty()
                && !out.ends_with(char::is_whitespace)
                && !out.ends_with(['(', '^', '_'])
            {
                out.push(' ');
            }
        }
        SyntaxKind::Hat | SyntaxKind::Underscore | SyntaxKind::RightParen => {
            trim_math_space(out);
            out.push_str(source);
        }
        SyntaxKind::Hash | SyntaxKind::Spread | SyntaxKind::Named => return None,
        SyntaxKind::MathAttach if source.ends_with("^()") || source.ends_with("_()") => {
            return None;
        }
        _ if node.children().as_slice().is_empty() => out.push_str(source),
        _ => {
            let sole = outer
                && node
                    .children()
                    .as_slice()
                    .iter()
                    .filter(|child| child.kind() != SyntaxKind::Space)
                    .count()
                    == 1;
            for (child, text) in children(node, source) {
                rewrite(child, text, out, sole, depth + 1)?;
            }
        }
    }
    Some(())
}

fn trim_math_space(out: &mut String) {
    let trimmed = out.trim_end();
    if trimmed
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'\\')
        .count()
        % 2
        == 0
    {
        out.truncate(trimmed.len());
    }
}

fn rewrite_call(
    name: &str,
    args: &SyntaxNode,
    source: &str,
    out: &mut String,
    outer: bool,
    depth: usize,
) -> Option<()> {
    let mut inside = children(args, source)
        .skip(1)
        .filter(|(child, _)| !matches!(child.kind(), SyntaxKind::RightParen | SyntaxKind::Space))
        .peekable();
    inside.peek()?;
    let (prefix, suffix) = match name {
        "aligned" if outer => ("", ""),
        "substack" => ("", ""),
        "aligned" | "mitexdisplay" => ("display(", ")"),
        "mitexinline" => ("inline(", ")"),
        "mitexscript" => ("script(", ")"),
        "mitexsscript" => ("sscript(", ")"),
        "mitexupright" => ("upright(", ")"),
        "mitexitalic" => ("italic(", ")"),
        "mitexsans" => ("sans(", ")"),
        "mitexfrak" => ("frak(", ")"),
        "mitexmono" => ("mono(", ")"),
        "mitexcal" => ("cal(", ")"),
        "mitexmathbf" | "mitexbold" => ("bold(upright(", "))"),
        "mitexoverbrace" => ("limits(overbrace(", "))"),
        "mitexunderbrace" => ("limits(underbrace(", "))"),
        "mitexoverbracket" => ("limits(overbracket(", "))"),
        "mitexunderbracket" => ("limits(underbracket(", "))"),
        "mitexnot" => ("cancel(", ")"),
        "operatorname" => ("op(upright(", "))"),
        "operatornamewithlimits" => ("limits(op(upright(", ")))"),
        "frac" | "dfrac" | "tfrac" | "cfrac" => {
            let mut args = inside.clone();
            let (Some((num, n)), Some((sep, _)), Some((den, d)), None) =
                (args.next(), args.next(), args.next(), args.next())
            else {
                return None;
            };
            if sep.kind() != SyntaxKind::Comma
                || matches!(num.kind(), SyntaxKind::Comma | SyntaxKind::Semicolon)
                || matches!(den.kind(), SyntaxKind::Comma | SyntaxKind::Semicolon)
                || n.trim().is_empty()
                || d.trim().is_empty()
            {
                return None;
            }
            match name {
                "dfrac" | "cfrac" => ("display(frac(", "))"),
                "tfrac" => ("inline(frac(", "))"),
                _ => ("frac(", ")"),
            }
        }
        "mitexsqrt" => {
            let first = inside.peek()?.1.trim();
            if let Some(degree) = first
                .strip_prefix(r"\[")
                .and_then(|text| text.strip_suffix(r"\]"))
            {
                let degree = degree.trim();
                if degree.is_empty() {
                    return None;
                }
                inside.next()?;
                if inside.next()?.0.kind() != SyntaxKind::Comma || inside.peek().is_none() {
                    return None;
                }
                out.push_str("root(");
                rewrite(&parse_math(degree), degree, out, false, depth + 1)?;
                out.push_str(", ");
                ("", ")")
            } else {
                if first.is_empty()
                    || inside
                        .clone()
                        .any(|(child, _)| child.kind() == SyntaxKind::Comma)
                {
                    return None;
                }
                ("sqrt(", ")")
            }
        }
        "matrix" => ("mat(delim: #none, ", ")"),
        "smallmatrix" => ("inline(mat(delim: #none, ", "))"),
        "pmatrix" => (r#"mat(delim: "(", "#, ")"),
        "bmatrix" => (r#"mat(delim: "[", "#, ")"),
        "Bmatrix" => (r#"mat(delim: "{", "#, ")"),
        "vmatrix" => (r#"mat(delim: "|", "#, ")"),
        "Vmatrix" => (r#"mat(delim: "‖", "#, ")"),
        _ => {
            if let Value::Func(function) = Compiler::native_math_value(name)? {
                let required = function
                    .params()
                    .filter(|param| param.positional() && param.required())
                    .count();
                let supplied = inside
                    .clone()
                    .filter(|(child, text)| {
                        !matches!(child.kind(), SyntaxKind::Comma | SyntaxKind::Semicolon)
                            && !text.trim().is_empty()
                    })
                    .count();
                if supplied < required {
                    return None;
                }
            }
            out.push_str(name);
            ("(", ")")
        }
    };
    let matrix = prefix.contains("mat(delim:");
    out.push_str(prefix);
    let mut cell_start = out.len();
    let mut trailing_separator = None;
    for (child, text) in inside {
        let separator = matches!(child.kind(), SyntaxKind::Comma | SyntaxKind::Semicolon);
        if separator {
            if matrix
                && let Some(body) = out[cell_start..].trim_end().strip_suffix("zws")
                && !body.trim().is_empty()
            {
                out.truncate(cell_start + body.len());
            }
            trim_math_space(out);
            trailing_separator = Some((child.kind(), out.len()));
            out.push_str(text);
            out.push(' ');
            cell_start = out.len();
        } else {
            rewrite(child, text, out, outer && prefix.is_empty(), depth + 1)?;
            trailing_separator = None;
        }
    }
    if matrix && let Some((kind, offset)) = trailing_separator {
        if kind == SyntaxKind::Semicolon {
            out.truncate(offset);
        } else {
            out.push_str("zws");
        }
    }
    trim_math_space(out);
    out.push_str(suffix);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::math::FormulaRequest;
    use typst_syntax::Source;

    #[test]
    fn terminal_matrix_break_does_not_add_a_row() {
        for (latex, expected) in [
            (
                r"\begin{bmatrix}a&b\\c&d\\\end{bmatrix}",
                r#"$ mat(delim: "[", a, b; c, d) $"#,
            ),
            (
                r"\begin{bmatrix}a&&b\\c&\\\end{bmatrix}",
                r#"$ mat(delim: "[", a, zws, b; c, zws) $"#,
            ),
        ] {
            assert_eq!(convert_latex_math(latex, false).as_deref(), Some(expected));
        }
    }

    #[test]
    fn whole_formulas_and_math_mode() {
        for (src, native, display, automatic) in [
            (r"$\frac{1}{2}$", "frac(1, 2)", false, false),
            (r"\frac{1}{2}", "frac(1, 2)", false, false),
            (r"x^{2}", "x^(2)", false, false),
            ("x+1", "x + 1", false, false),
            ("$x+1$", "x + 1", false, false),
            ("$ab$", "a b", false, false),
            (r"$$\sqrt{x}$$", "sqrt(x)", true, true),
            ("$$ab$$", "a b", true, true),
            (" \t$$ x_i + 2 $$\n", "x_(i) + 2", true, true),
            (r"\(x^2\)", "x^(2)", false, true),
            (r"\[\alpha\]", "alpha", true, true),
        ] {
            let wrapped = if display {
                format!("$ {native} $")
            } else {
                format!("${native}$")
            };
            for (in_math, expected) in [(true, native), (false, wrapped.as_str())] {
                assert_eq!(
                    convert_latex_math(src, in_math).as_deref(),
                    Some(expected),
                    "{src}"
                );
                assert_eq!(
                    convert_latex_math_auto(src, in_math).as_deref(),
                    automatic.then_some(expected),
                    "{src}"
                );
            }
        }
        for src in [
            r"\alpha",
            r"\frac12",
            r"\sum_{i=1}^n",
            r"\int_0^1",
            r"\sqrt{x}",
            r"\mathbb{R}",
            r"\text{hello}",
        ] {
            for in_math in [false, true] {
                assert!(convert_latex_math(src, in_math).is_some(), "{src}");
                assert_eq!(convert_latex_math_auto(src, in_math), None, "{src}");
            }
        }
    }

    #[test]
    fn native_aliases_and_literal_text() {
        for (src, expected) in [
            (r"\partial", "partial"),
            (r"\partial  t", "partial t"),
            (r"\mathbf{x}+\bf{y}", "bold(upright(x))+ bold(upright(y))"),
            (r"\sqrt[3]{x}", "root(3, x)"),
            (r"\sqrt[\frac{1}{2}]{x}", "root(frac(1, 2), x)"),
            (
                r"\dfrac{1}{2}+\tfrac{3}{4}",
                "display(frac(1, 2))+ inline(frac(3, 4))",
            ),
            (
                r#"\text{diff, mitexsqrt [x] "hi"}"#,
                r#""diff, mitexsqrt [x] \"hi\"""#,
            ),
        ] {
            assert_eq!(
                convert_latex_math(src, true).as_deref(),
                Some(expected),
                "{src}"
            );
        }
        for (src, function) in [
            (r"\displaystyle{x}", "display"),
            (r"\textstyle{x}", "inline"),
            (r"\scriptstyle{x}", "script"),
            (r"\scriptscriptstyle{x}", "sscript"),
            (r"\rm{x}", "upright"),
            (r"\it{x}", "italic"),
            (r"\sf{x}", "sans"),
            (r"\frak{x}", "frak"),
            (r"\tt{x}", "mono"),
            (r"\cal{x}", "cal"),
            (r"\overbrace{x}", "overbrace"),
            (r"\underbrace{x}", "underbrace"),
            (r"\not\in", "cancel"),
        ] {
            let result = convert_latex_math(src, true).unwrap_or_else(|| panic!("{src}"));
            assert!(result.contains(&format!("{function}(")), "{src}: {result}");
            assert!(!result.contains("mitex"));
        }
    }

    #[test]
    fn environments_are_native_and_compile_without_imports() {
        assert_eq!(
            convert_latex_math(r"\begin{align*}a&=b\\c&=d\end{align*}", false).as_deref(),
            Some(r"$ a &= b \ c &= d $"),
        );
        let mut compiler = Compiler::default();
        let mut assert_compiles = |latex: &str, output: String, display| {
            let source = Source::detached(output);
            assert!(
                compiler
                    .compile(FormulaRequest {
                        source: &source,
                        range: 0..source.text().len(),
                        display,
                        provider: None,
                        build: Default::default(),
                        size: 16.,
                        fg: 0,
                        scale: 1.,
                    })
                    .is_some(),
                "{latex}: {}",
                source.text()
            );
        };
        for (automatic, cases) in [
            (
                false,
                &[
                    (r"$\frac{1}{2}$", "$frac(1, 2)$", false),
                    (r"$\frac{1}{2} + \alpha$", "$frac(1, 2) + alpha$", false),
                    (r"\frac{1}{2}", "$frac(1, 2)$", false),
                    (r"\frac{a+b}{c+d}", "$frac(a + b, c + d)$", false),
                    (r"\frac{}{2}", "$frac(zws, 2)$", false),
                    (r"\frac{1}{}", "$frac(1, zws)$", false),
                    (r"\binom{n}{k}", "$binom(n, k)$", false),
                    (r"\vec{x}", "$arrow(x)$", false),
                    ("$x+1$", "$x + 1$", false),
                    ("E=mc^2", "$E = m c^(2)$", false),
                    (r"$x^{2}$", "$x^(2)$", false),
                    (r"$\left(x\right)$", r"$lr(\(x \))$", false),
                ][..],
            ),
            (
                true,
                &[
                    ("$$ab$$", "$ a b $", true),
                    (r"\(x^2\)", "$x^(2)$", false),
                    (r"\[ \sum_{k=1}^n k \]", "$ sum_(k = 1)^(n) k $", true),
                    (r"\begin{align*}a &= b\end{align*}", "$ a &= b $", true),
                    (r"$$x_{1}$$", "$ x_(1) $", true),
                    (r"$$a\\b$$", r"$ a \ b $", true),
                ][..],
            ),
        ] {
            for &(latex, expected, display) in cases {
                assert_eq!(
                    convert_latex_math_auto(latex, false).as_deref(),
                    automatic.then_some(expected),
                    "{latex}"
                );
                let output = convert_latex_math(latex, false).unwrap_or_else(|| panic!("{latex}"));
                assert_eq!(output, expected, "{latex}");
                assert_compiles(latex, output, display);
            }
        }
        let aligned = r"a & b \ c & d";
        let environments = [
            ("align", aligned),
            ("align*", aligned),
            ("aligned", aligned),
            ("equation", aligned),
            ("equation*", aligned),
            ("gather", aligned),
            ("gather*", aligned),
            ("multline", aligned),
            ("multline*", aligned),
            ("split", aligned),
            ("cases", "cases(a & b, c & d)"),
            ("pmatrix", r#"mat(delim: "(", a, b; c, d)"#),
            ("bmatrix", r#"mat(delim: "[", a, b; c, d)"#),
            ("Bmatrix", r#"mat(delim: "{", a, b; c, d)"#),
            ("vmatrix", r#"mat(delim: "|", a, b; c, d)"#),
            ("Vmatrix", r#"mat(delim: "‖", a, b; c, d)"#),
            ("smallmatrix", "inline(mat(delim: #none, a, b; c, d))"),
        ];
        for (name, expected) in environments {
            let latex = format!(r"\begin{{{name}}}a & b \\ c & d\end{{{name}}}");
            let output = format!("$ {expected} $");
            for convert in [convert_latex_math_auto, convert_latex_math] {
                assert_eq!(
                    convert(&latex, false).as_deref(),
                    Some(output.as_str()),
                    "{latex}"
                );
                assert_eq!(convert(&latex, true).as_deref(), Some(expected), "{latex}");
            }
            assert_compiles(&latex, output, true);
        }
        for (latex, expected) in [
            (
                r"$$\mathbf{x}+\sqrt[3]{y}+\dfrac{\partial f}{\partial y}$$",
                "root(3, y)",
            ),
            (
                r"$$\begin{equation}\begin{aligned}\alpha&=\text{one}\\\beta&=\text{two}\end{aligned}\end{equation}$$",
                "alpha &",
            ),
            (
                r"\begin{pmatrix}&b\\c&\end{pmatrix}",
                r#"mat(delim: "(", zws, b; c, zws)"#,
            ),
            (
                r"\begin{Vmatrix}\frac{a}{b}&\sqrt{x}\\1&\mathbf{E}\end{Vmatrix}",
                r#"mat(delim: "‖", frac(a, b), sqrt(x); 1, bold(upright(E)))"#,
            ),
        ] {
            let output = convert_latex_math_auto(latex, false).unwrap_or_else(|| panic!("{latex}"));
            assert!(
                output.starts_with("$ ") && output.ends_with(" $"),
                "{output}"
            );
            assert!(
                !output.contains("aligned(") && output.contains(expected),
                "{output}"
            );
            assert_eq!(
                convert_latex_math(latex, false).as_deref(),
                Some(output.as_str())
            );
            let inner = &output[2..output.len() - 2];
            assert_eq!(convert_latex_math_auto(latex, true).as_deref(), Some(inner));
            assert_eq!(convert_latex_math(latex, true).as_deref(), Some(inner));
            assert_compiles(latex, output, true);
        }
    }

    #[test]
    fn ambiguous_malformed_and_unsafe_input_falls_back() {
        for src in [
            "",
            "ordinary clipboard prose",
            "E=ordinary clipboard prose^2",
            "$10",
            "$5.00",
            "Pay $5",
            "$x$ $y$",
            "$$x$$ $$y$$",
            r"$\u{03B1}$",
            r#"$ "x^{2}" $"#,
            r"$ x /* \alpha */ $",
            r"$\\alpha$",
            r"$x\^{2}$",
            r"$x\_{1}$",
            r"\(x\) \(y\)",
            r"\[x\)",
            r"inline \(x\) prose",
            r"\[x\] after",
            r"\\[x\\]",
            r"\frac{1}",
            r"\binom{1}",
            r"\(\frac{1}\)",
            r"\[\binom{1}\]",
            r"$\frac{1}$",
            r"$\mathbf$",
            r"$\mathbb$",
            r"$\mathrm$",
            r"\begin{pmatrix}\end{pmatrix}",
            r"$x^$",
            r"$\sqrt[]{x}$",
            r"$\sqrt[2]$",
            r"$\frac{1}{2$",
            r"\begin{align}x\end{equation}",
            r"\begin{align}{x\end{align}}",
            r"\begin{align}x\end{align}\begin{align}y\end{align}",
            r"\begin{matrix}x\end{matrix}",
            r"\begin{align}x\end{align} trailing",
            r"$\newcommand{\a}{\a}\a$",
            r"$\edef\x{x}$",
            r"$\renewenvironment{eq}{}{}$",
            r"$\iftypst #read(x)\fi$",
            r"$\includegraphics{x.png}$",
            r"$\hspace{2em}$",
            r"$\text{a \& b}$",
        ] {
            for in_math in [false, true] {
                assert_eq!(convert_latex_math(src, in_math), None, "{src}");
                assert_eq!(convert_latex_math_auto(src, in_math), None, "{src}");
            }
        }
        for src in [
            "$alpha$",
            "$ x $",
            "$sum_(k=1)^n k$",
            "$a / b + c$",
            r"x_{1}",
        ] {
            for in_math in [false, true] {
                assert_eq!(convert_latex_math_auto(src, in_math), None, "{src}");
            }
        }
    }

    #[test]
    fn recursion_guards_preserve_flat_math() {
        let flat = "x_i + ".repeat(64);
        assert!(convert_latex_math(&format!(r"\( {flat} \)"), false).is_some());
        assert!(convert_latex_math(&format!("$ {flat} $"), false).is_some());
        assert_eq!(convert_latex_math_auto(&format!("$ {flat} $"), false), None);
        for raw in [
            "x".repeat(MAX_FORMULA + 1),
            format!("{}x{}", "{".repeat(49), "}".repeat(49)),
            format!("{}x", r"\frac1".repeat(300)),
            format!("{}x", r"\operatorname*".repeat(150)),
            format!("{}x", "\\sqrt% degree follows\n[2]".repeat(150)),
            format!("x{}1", "^".repeat(300)),
            format!("{}x{}", r"\left(".repeat(49), r"\right)".repeat(49)),
            format!("{}x{}", r"\(".repeat(50), r"\)".repeat(50)),
        ] {
            assert_eq!(convert_latex_math(&raw, true), None);
            assert_eq!(convert_latex_math(&format!("$ {raw} $"), true), None);
            assert_eq!(convert_latex_math(&format!(r"\( {raw} \)"), true), None);
            assert_eq!(
                convert_latex_math_auto(&format!(r"\( {raw} \)"), true),
                None
            );
            assert_eq!(convert_latex_body(&raw), None);
        }
    }
}
