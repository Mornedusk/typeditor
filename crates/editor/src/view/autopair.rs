//! Delimiter decisions in committed UTF-8 coordinates. No input, history or
//! projection state is mutated here.
use super::{Range, Rope, SyntaxMode, SyntaxRole, SyntaxSpan};

const PAIRS: [&str; 5] = ["()", "[]", "{}", "\"\"", "$$"];
// Bound speculative work while background syntax catches up with typing.
const LOOKBACK: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Skip,
    Pair(&'static str),
}

fn escaped(text: &Rope, at: usize) -> bool {
    let slashes = text.bytes_at(at).reversed().take_while(|&b| b == b'\\');
    slashes.count() % 2 == 1
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || (c != '-' && typst_syntax::is_id_continue(c))
}

pub(super) fn empty_pair(text: &Rope, at: usize) -> Option<u8> {
    let before = at.checked_sub(1)?;
    let open = text.byte(before);
    let close = text.get_byte(at)?;
    (PAIRS.iter().any(|p| p.as_bytes() == [open, close]) && !escaped(text, before)).then_some(open)
}

fn role_at(spans: &[SyntaxSpan], at: usize) -> Option<SyntaxRole> {
    let i = spans.partition_point(|s| s.range_utf8.end <= at);
    spans
        .get(i)
        .filter(|s| s.range_utf8.contains(&at))
        .map(|s| s.role)
}

// Markup parentheses may just be text. In that case (and between parses)
// check for an unmatched opener instead of consuming an unrelated closer.
fn has_opener(text: &Rope, at: usize, open: u8, close: u8, spans: &[SyntaxSpan]) -> bool {
    let mut depth = 0;
    let scope = role_at(spans, at);
    for (offset, b) in text.bytes_at(at).reversed().take(LOOKBACK).enumerate() {
        if b != open && b != close {
            continue;
        }
        let pos = at - offset - 1;
        let role = role_at(spans, pos);
        if escaped(text, pos)
            || (role != scope
                && matches!(
                    role,
                    Some(SyntaxRole::String | SyntaxRole::Comment | SyntaxRole::Raw)
                ))
        {
            continue;
        }
        if b == close {
            depth += 1;
        } else if depth == 0 {
            return true;
        } else {
            depth -= 1;
        }
    }
    false
}

fn can_open_symmetric(
    text: &Rope,
    at: usize,
    key: u8,
    spans: &[SyntaxSpan],
    mode: SyntaxMode,
) -> bool {
    if key == b'"' && text.chars_at(at).prev().is_some_and(word) {
        return false;
    }
    // A line comment includes its EOL insertion point. Do not extend a
    // block comment or a closed string past its final delimiter.
    if let Some(left) = at.checked_sub(1) {
        match role_at(spans, left) {
            Some(SyntaxRole::Comment)
                if left == 0 || text.byte(left - 1) != b'*' || text.byte(left) != b'/' =>
            {
                return false;
            }
            Some(SyntaxRole::String) if role_at(spans, at) == Some(SyntaxRole::String) => {
                return false;
            }
            _ => {}
        }
    }

    // Cursor mode is asynchronous. Recover freshly typed delimiters that
    // don't have spans yet, including an unfinished equation at EOF.
    let mut math = None;
    let mut quoted = false;
    let mut line_comment = false;
    let mut block_depth = 0;
    let start = text.floor_char_boundary(at.saturating_sub(LOOKBACK));
    let mut bytes = text.bytes_at(start).take(at - start).enumerate().peekable();
    while let Some((offset, b)) = bytes.next() {
        if b == b'\n' {
            quoted = false;
            line_comment = false;
            continue;
        }
        if line_comment || !matches!(b, b'"' | b'$' | b'/' | b'*' | b'\\') {
            continue;
        }
        let pos = start + offset;
        if matches!(
            role_at(spans, pos),
            Some(SyntaxRole::Comment | SyntaxRole::String | SyntaxRole::Raw | SyntaxRole::Link)
        ) {
            continue;
        }
        match (b, bytes.peek().map(|&(_, next)| next)) {
            (b'/', Some(b'*')) if !quoted => {
                block_depth += 1;
                bytes.next();
            }
            (b'*', Some(b'/')) if block_depth > 0 => {
                block_depth -= 1;
                bytes.next();
            }
            _ if block_depth > 0 => {}
            (b'\\', _) => {
                bytes.next();
            }
            (b'"', _) => quoted = !quoted,
            (b'$', _) if !quoted => math = Some(!math.unwrap_or(false)),
            (b'/', Some(b'/')) if !quoted => line_comment = true,
            _ => {}
        }
    }
    !line_comment
        && block_depth == 0
        && !quoted
        && (key != b'$' || !math.unwrap_or(mode == SyntaxMode::Math))
}

pub(super) fn typed(
    text: &Rope,
    range: Range<usize>,
    value: &str,
    spans: &[SyntaxSpan],
    mode: SyntaxMode,
    pair: Option<&[Range<usize>; 2]>,
) -> Option<Action> {
    let &[key] = value.as_bytes() else {
        return None;
    };
    let delimiters = PAIRS.into_iter().find(|p| p.as_bytes().contains(&key))?;
    let open = delimiters.as_bytes()[0];
    let close = delimiters.as_bytes()[1];
    if !range.is_empty() {
        return (key == open).then_some(Action::Pair(delimiters));
    }
    let at = range.start;
    if escaped(text, at) {
        return None;
    }
    if key == close && text.get_byte(at) == Some(close) {
        return (open == close
            || pair.is_some_and(|p| p[1].start == at)
            || has_opener(text, at, open, close, spans))
        .then_some(Action::Skip);
    }
    if key != open || text.get_char(at).is_ok_and(word) {
        return None;
    }
    if open == close && !can_open_symmetric(text, at, key, spans, mode) {
        return None;
    }
    Some(Action::Pair(delimiters))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{EditorView, FileRev, tests::mounted};
    use gpui::{Context, EntityInputHandler, KeyDownEvent, Keystroke, Window};

    fn decide(src: &str, key: &str) -> Option<Action> {
        let at = src.find('|').expect("caret");
        let text = Rope::from(src.replacen('|', "", 1));
        typed(&text, at..at, key, &[], SyntaxMode::Markup, None)
    }

    #[test]
    fn respects_escapes_unicode_words_and_unmatched_closers() {
        for key in ["(", "[", "{", "\"", "$"] {
            assert_eq!(decide(r"\|", key), None);
            assert_eq!(decide(r"\\\|", key), None);
            assert!(matches!(decide(r"\\|", key), Some(Action::Pair(_))));
            for text in ["|foo", "|_a", "|12", "|中文", "|e\u{301}"] {
                assert_eq!(decide(text, key), None);
            }
            for text in ["| ", "|)", "|。", "|,"] {
                assert!(matches!(decide(text, key), Some(Action::Pair(_))));
            }
        }
        for text in ["abc|", "中|", "1|", "_|", "e\u{301}|"] {
            assert_eq!(decide(text, "\""), None);
        }
        for text in ["|)", "foo()|)", r"\(x|)"] {
            assert_eq!(decide(text, ")"), None);
        }
        assert_eq!(decide("(foo()|)", ")"), Some(Action::Skip));
        assert_eq!(decide(r"(\|)", ")"), None);
        assert_eq!(empty_pair(&Rope::from(r"\$$"), 2), None);
        assert_eq!(empty_pair(&Rope::from(r"\\$$"), 3), Some(b'$'));
    }

    #[test]
    fn math_and_literals_while_waiting_for_syntax() {
        for text in [
            "$a |",
            "$ a\n + b |",
            "$a$ and $b|",
            r#"#let s = "a |""#,
            "// |",
            "/* /* nested */ | */",
        ] {
            assert_eq!(decide(text, "$"), None, "{text}");
        }
        for text in [
            "$x$ |",
            r"\$5 |",
            "// $x\n|",
            r#"#let s = "$" |"#,
            "/* $ */|",
        ] {
            assert_eq!(decide(text, "$"), Some(Action::Pair("$$")), "{text}");
        }
        assert_eq!(decide("$x + 1|$", "$"), Some(Action::Skip));
        assert_eq!(decide("// |", "\""), None);
        assert_eq!(decide("|$$", "$$"), None);
        let text = Rope::from("中".repeat(2000));
        let at = text.len();
        assert_eq!(typed(&text, at..at, "$", &[], SyntaxMode::Math, None), None);
    }

    fn edit(text: &str, run: impl FnOnce(&mut EditorView, &mut Window, &mut Context<EditorView>)) {
        let (_app, mut visual, editor) = mounted(text);
        visual.update(|w, cx| editor.update(cx, |v, cx| run(v, w, cx)));
    }

    fn press(v: &mut EditorView, key: &'static str, w: &mut Window, cx: &mut Context<EditorView>) {
        v.key_down(
            &KeyDownEvent {
                keystroke: Keystroke::parse(key).expect("test key"),
                is_held: false,
                prefer_character_input: false,
            },
            w,
            cx,
        );
    }

    #[test]
    fn native_typing_skip_and_backspace_share_one_step_per_edit() {
        edit("中文", |v, w, cx| {
            assert!(v.auto_pair());
            let at = "中文".len();
            v.select(at, at, false, w, cx);
            for pair in PAIRS {
                let (open, close) = pair.split_at(1);
                // Quotes after a word are literal. Start every pair after a space.
                v.replace_text_in_range(None, " ", w, cx);
                let mid = at + 2;
                let rev = v.revision().0;
                v.replace_text_in_range(None, open, w, cx);
                assert_eq!(v.snapshot(), format!("中文 {pair}").as_str());
                assert_eq!(v.selected_range(), mid..mid);
                assert_eq!(v.revision(), FileRev(rev + 1));
                v.history_step(true, w, cx);
                assert_eq!(v.snapshot(), "中文 ");
                assert_eq!(v.selected_range(), mid - 1..mid - 1);
                v.history_step(false, w, cx);
                press(v, "backspace", w, cx);
                assert_eq!(v.snapshot(), "中文 ");
                v.history_step(true, w, cx);
                assert_eq!(v.snapshot(), format!("中文 {pair}").as_str());
                assert_eq!(v.selected_range(), mid..mid);
                v.replace_text_in_range(None, "x", w, cx);
                let rev = v.revision();
                v.replace_text_in_range(None, close, w, cx);
                assert_eq!(v.snapshot(), format!("中文 {open}x{close}").as_str());
                assert_eq!(v.selected_range(), mid + 2..mid + 2);
                assert_eq!(v.revision(), rev);
                v.history_step(true, w, cx);
                assert_eq!(v.selected_range(), mid..mid);
                v.history_step(true, w, cx);
                v.history_step(true, w, cx);
                assert_eq!(v.snapshot(), "中文");
            }
        });
    }

    #[test]
    fn wraps_and_restores_direction_and_inner_decoration() {
        let src = "中 a + b 尾";
        let start = "中 ".len();
        let end = start + "a + b".len();
        edit(src, |v, w, cx| {
            for pair in PAIRS {
                let (open, close) = pair.split_at(1);
                v.select(end, start, false, w, cx);
                v.replace_text_in_range(None, open, w, cx);
                assert_eq!(v.snapshot(), format!("中 {open}a + b{close} 尾").as_str());
                assert_eq!(v.selection.anchor_utf8, end + 1);
                assert_eq!(v.selection.head_utf8, start + 1);
                v.history_step(true, w, cx);
                assert_eq!(v.snapshot(), src);
                assert_eq!(v.selection.anchor_utf8, end);
                assert_eq!(v.selection.head_utf8, start);
            }
        });
        edit("#let n = 42", |v, w, cx| {
            v.select(9, 11, false, w, cx);
            v.replace_text_in_range(None, "(", w, cx);
            assert_eq!(v.selected_range(), 10..12);
            assert_eq!(role_at(&v.decorations.spans, 10), Some(SyntaxRole::Number));
            v.history_step(true, w, cx);
            assert_eq!(role_at(&v.decorations.spans, 9), Some(SyntaxRole::Number));
        });
    }

    #[test]
    fn uses_parser_roles_inside_comments_and_strings() {
        for (src, key) in [
            ("/* 中文 */", "$"),
            ("/* 中文 */", "\""),
            ("// 中文", "$"),
            ("#let s = \"a b\"", "$"),
        ] {
            edit(src, |v, w, cx| {
                let at = src
                    .find(" */")
                    .or_else(|| src.find(" b"))
                    .unwrap_or(src.len());
                v.select(at, at, false, w, cx);
                v.replace_text_in_range(None, key, w, cx);
                assert_eq!(
                    v.snapshot(),
                    format!("{}{key}{}", &src[..at], &src[at..]).as_str()
                );
            });
        }
    }

    #[test]
    fn enter_preserves_newlines_and_base_indent_and_undo() {
        for (src, expected, at, mid, width) in [
            ("  {}", "  {\n      \n  }", 3, 10, 4),
            ("\t[]\r\n", "\t[\r\n\t   \r\n\t]\r\n", 2, 8, 3),
            ("()", "(\n  \n)", 1, 4, 2),
            ("$$", "$\n$", 1, 2, 2),
        ] {
            edit(src, |v, w, cx| {
                v.set_typography(vec![], true, width, w, cx);
                v.select(at, at, false, w, cx);
                press(v, "enter", w, cx);
                assert_eq!(v.snapshot(), expected);
                assert_eq!(v.selected_range(), mid..mid);
                v.history_step(true, w, cx);
                assert_eq!(v.snapshot(), src);
                assert_eq!(v.selected_range(), at..at);
            });
        }
    }

    #[test]
    fn disabled_leaves_every_input_literal() {
        edit("{}", |v, w, cx| {
            v.set_auto_pair(false, cx);
            assert!(!v.auto_pair());
            v.select(1, 1, false, w, cx);
            for (key, expected) in [("backspace", "}"), ("enter", "{\n}")] {
                press(v, key, w, cx);
                assert_eq!(v.snapshot(), expected);
                v.history_step(true, w, cx);
            }
            for (key, expected) in [("}", "{}}"), ("$", "{$}")] {
                v.replace_text_in_range(None, key, w, cx);
                assert_eq!(v.snapshot(), expected);
                v.history_step(true, w, cx);
            }
            v.select_all(w, cx);
            v.replace_text_in_range(None, "(", w, cx);
            assert_eq!(v.snapshot(), "(");
            v.set_auto_pair(true, cx);
            v.replace_text_in_range(None, "(", w, cx);
            assert_eq!(v.snapshot(), "(()");
        });
    }

    #[test]
    fn preedit_paste_and_explicit_replacements_stay_literal() {
        edit("文", |v, w, cx| {
            v.select_all(w, cx);
            v.replace_and_mark_text_in_range(None, "拼", None, w, cx);
            assert!(v.ime.composing);
            press(v, "backspace", w, cx);
            press(v, "enter", w, cx);
            assert_eq!(v.snapshot(), "文");
            v.replace_text_in_range(None, "$", w, cx);
            assert_eq!(v.snapshot(), "$");
            assert!(!v.ime.composing);
            v.history_step(true, w, cx);
            assert_eq!(v.snapshot(), "文");
            v.replace_text_in_range(None, "((", w, cx);
            assert_eq!(v.snapshot(), "((");
            v.replace_text_in_range(Some(0..1), "[", w, cx);
            assert_eq!(v.snapshot(), "[(");
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("$".into()));
            v.paste(w, cx);
            assert_eq!(v.snapshot(), "[$(");
        });
    }

    #[test]
    fn paired_typing_keeps_wrapped_cjk_viewport_stable() {
        let paragraphs = format!("{}\n\n", "中文段落，测试换行和定位。".repeat(20)).repeat(24);
        let src = format!("{paragraphs}正文 \n{paragraphs}");
        let at = paragraphs.len() + "正文 ".len();
        let (app, mut visual, editor) = mounted(&src);
        visual.update(|w, cx| editor.update(cx, |v, cx| v.select_range(at..at, w, cx)));
        visual.run_until_parked();
        let scroll = app.read(|cx| editor.read(cx).projection.scroll_metrics().0);
        assert!(scroll > 0.);
        for key in ["$", "x", "$", "{", "backspace"] {
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    if key == "backspace" {
                        press(v, key, w, cx);
                    } else {
                        v.replace_text_in_range(None, key, w, cx);
                    }
                })
            });
            visual.run_until_parked();
            app.read(|cx| {
                let v = editor.read(cx);
                assert!((v.projection.scroll_metrics().0 - scroll).abs() < 0.5);
                assert!(v.projection.bounds(v.selection.head_utf8).is_some());
            });
        }
        app.read(|cx| assert_eq!(editor.read(cx).snapshot().slice(at..at + 3), "$x$"));
    }
}
