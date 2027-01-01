use super::*;
use std::borrow::Cow;
use typst_syntax::{LinkedNode, Side, SyntaxKind, ast, is_id_continue};

// Match the editor's speculative delimiter lookback while syntax catches up.
// Spans cover literals and comments whose opener is outside this window.
const CONTEXT_BYTES: usize = 4096;

fn key_char(ch: char) -> bool {
    is_id_continue(ch) || matches!(ch, ':' | '.')
}

fn token_prefix(
    text: &Rope,
    mut at: usize,
    accept: impl Fn(char) -> bool,
) -> Option<(usize, char)> {
    let start = at.saturating_sub(CONTEXT_BYTES);
    for ch in text.chars_at(at).reversed() {
        at -= ch.len_utf8();
        if at < start {
            break;
        }
        if !accept(ch) {
            return Some((at, ch));
        }
    }
    None
}

pub(super) fn ref_end(text: &Rope, start: usize) -> Option<usize> {
    let mut at = start;
    let mut end = start;
    for ch in text.chars_at(start).take_while(|&ch| key_char(ch)) {
        at += ch.len_utf8();
        if at - start > CONTEXT_BYTES {
            return None;
        }
        if is_id_continue(ch) {
            end = at;
        }
    }
    Some(end)
}

impl EditorView {
    fn citation_enabled(&self, byte: usize) -> bool {
        !self.citations.is_empty()
            && !self.ime.composing
            && self.is_typst_buffer()
            && byte <= self.committed.len()
            && self.committed.floor_char_boundary(byte) == byte
    }

    fn citation_span(&self, at: usize) -> Option<&SyntaxSpan> {
        let spans = &self.decorations.spans;
        let index = spans.partition_point(|span| span.range_utf8.end <= at);
        spans
            .get(index)
            .filter(|span| span.range_utf8.contains(&at))
    }

    fn citation_literal(&self, at: usize) -> Option<&SyntaxSpan> {
        self.citation_span(at).filter(|span| {
            matches!(
                span.role,
                SyntaxRole::Comment | SyntaxRole::String | SyntaxRole::Raw | SyntaxRole::Link
            )
        })
    }

    fn citation_context_start(&self, marker: usize) -> usize {
        let start = self
            .committed
            .ceil_char_boundary(marker.saturating_sub(CONTEXT_BYTES));
        if start == 0 {
            return start;
        }
        self.citation_literal(start)
            .map_or(start, |span| span.range_utf8.end.min(marker))
    }

    fn is_ref_marker(&self, marker: usize) -> bool {
        // Reject email-like adjacency without rejecting unspaced CJK prose.
        if self.citation_literal(marker).is_some()
            || self
                .committed
                .chars_at(marker)
                .prev()
                .is_some_and(|ch| ch.is_ascii() && is_id_continue(ch))
        {
            return false;
        }
        if self.parser.is_some()
            && !self.dirty.is_dirty()
            && self
                .citation_span(marker)
                .is_some_and(|span| span.role == SyntaxRole::Reference)
        {
            return true;
        }
        let base = self.citation_context_start(marker);
        let mut prefix = self.committed.slice(base..marker).to_string();
        // The lexer treats a bare @ as text. Probe whether adding a key would
        // make it a Typst reference, including before asynchronous recoloring.
        prefix.push_str("@a");
        let root = typst_syntax::parse(&prefix);
        LinkedNode::new(&root)
            .leaf_at(marker - base, Side::After)
            .is_some_and(|node| {
                node.kind() == SyntaxKind::RefMarker && node.offset() == marker - base
            })
    }

    pub(super) fn citation_query(&self, head: usize) -> Option<Range<usize>> {
        if !self.citation_enabled(head) || !self.selected_range().is_empty() {
            return None;
        }
        let (marker, delimiter) = token_prefix(&self.committed, head, key_char)?;
        (delimiter == '@' && self.is_ref_marker(marker)).then_some(marker + 1..head)
    }

    pub(super) fn citation_at(&self, at: usize) -> Option<(Range<usize>, &CitationCatalogEntry)> {
        if !self.citation_enabled(at) {
            return None;
        }
        let text = &self.committed;
        let prefix = match text.get_byte(at) {
            Some(b'@' | b'<' | b'"') => Some((at, text.char(at))),
            _ => token_prefix(text, at, |ch| key_char(ch) || ch == '/'),
        };
        if let Some((marker, '@')) = prefix {
            let start = marker + 1;
            let end = ref_end(text, start)?;
            if start < end && at < end && is_id_continue(text.char(start)) {
                let key: Cow<'_, str> = text.slice(start..end).into();
                if let Some(entry) = self
                    .citations
                    .iter()
                    .find(|entry| key.as_ref() == entry.key.as_str())
                    && self.is_ref_marker(marker)
                {
                    return Some((marker..end, entry));
                }
            }
        }
        let (arg, delimiter) = self
            .citation_span(at)
            .filter(|span| matches!(span.role, SyntaxRole::Label | SyntaxRole::String))
            .map(|span| {
                let start = span.range_utf8.start;
                (start, text.char(start))
            })
            .or(prefix)?;
        self.explicit_citation_at(at, arg, delimiter)
    }

    fn explicit_citation_at(
        &self,
        at: usize,
        arg: usize,
        delimiter: char,
    ) -> Option<(Range<usize>, &CitationCatalogEntry)> {
        let text = &self.committed;
        let prefix = match delimiter {
            '<' => "#cite(",
            '"' => "#cite(label(",
            _ => return None,
        };
        let (end, _) = token_prefix(text, arg, char::is_whitespace)?;
        let marker = (end + 1).checked_sub(prefix.len())?;
        if !text.bytes_at(marker).take(prefix.len()).eq(prefix.bytes())
            || self.citation_literal(marker).is_some()
        {
            return None;
        }
        let base = self.citation_context_start(marker);
        let line = text.offset_to_point(at).row;
        let line_end = text.line_end_offset(line);
        let end = text.floor_char_boundary(line_end.min(arg.saturating_add(CONTEXT_BYTES)));
        if at >= end {
            return None;
        }
        let excerpt = text.slice(base..end).to_string();
        let root = typst_syntax::parse(&excerpt);
        let leaf = LinkedNode::new(&root).leaf_at(at - base, Side::After)?;
        let range = leaf.range();
        if !range.contains(&(at - base)) {
            return None;
        }
        let (key, call) = match leaf.kind() {
            SyntaxKind::Label => {
                let label = leaf.get().cast::<ast::Label>()?;
                (Cow::Borrowed(label.get()), argument_call(&leaf)?)
            }
            SyntaxKind::Str => {
                let label = argument_call(&leaf)?;
                if !calls(label, "label") {
                    return None;
                }
                let value = leaf.get().cast::<ast::Str>()?.get();
                (Cow::Owned(value.to_string()), argument_call(label)?)
            }
            _ => return None,
        };
        if call.offset() != marker + 1 - base || !calls(call, "cite") {
            return None;
        }
        self.citations
            .iter()
            .find(|entry| entry.key.as_str() == key.as_ref())
            .map(|entry| (base + range.start..base + range.end, entry))
    }
}

fn argument_call<'a, 'tree>(node: &'a LinkedNode<'tree>) -> Option<&'a LinkedNode<'tree>> {
    let args = node
        .parent()
        .filter(|node| node.kind() == SyntaxKind::Args)?;
    args.parent()
}

fn calls(node: &LinkedNode<'_>, name: &str) -> bool {
    node.get()
        .cast::<ast::FuncCall>()
        .is_some_and(|call| matches!(call.callee(), ast::Expr::Ident(id) if id.get() == name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::tests::mounted;

    #[test]
    fn citation_ranges_follow_typst_syntax_and_utf8_boundaries() {
        let known = "文献:甲.乙";
        let source = concat!(
            "参见@文献:甲.乙.:\n",
            "@:\n",
            "作者著作<文献:甲.乙>\n",
            "作者著作\"文献:甲.乙\"\n",
            "#cite(<文献:甲.乙>)\n",
            "#cite(label(\"work/archive\"))\n",
            "@",
        );
        let (_, mut visual, editor) = mounted(source);
        visual.update(|_, cx| {
            editor.update(cx, |view, _| {
                let start = source.find('@').expect("reference");
                let key_end = start + 1 + known.len();
                assert_eq!(view.citation_query(key_end), None);
                view.set_citations(Arc::from([known, "work/archive", ":"].map(|key| {
                    CitationCatalogEntry {
                        key: key.into(),
                        ..Default::default()
                    }
                })));
                for path in ["test.TyP", ""] {
                    view.path = path.into();
                    for end in [start + 1, key_end, key_end + 2] {
                        assert_eq!(view.citation_query(end), Some(start + 1..end));
                    }
                    assert_eq!(
                        view.citation_at(start + 1).map(|(r, _)| r),
                        Some(start..key_end)
                    );
                    assert!(view.citation_at(key_end).is_none());
                    assert!(view.citation_at(start + 2).is_none(), "inside UTF-8");
                    assert!(view.citation_at(0).is_none());
                    assert!(
                        view.citation_at(source.find("@:").expect("punctuation"))
                            .is_none()
                    );
                    assert!(
                        view.citation_at(source.len() - 1).is_none(),
                        "bare @ at EOF"
                    );
                    assert_eq!(
                        view.citation_query(source.len()),
                        Some(source.len()..source.len())
                    );
                    for prefix in ["作者著作<", "作者著作\""] {
                        let arg = source.find(prefix).expect("plain text or label") + prefix.len();
                        assert!(view.citation_at(arg).is_none(), "{prefix}");
                    }
                    for (prefix, key) in [("#cite(<", known), ("#cite(label(\"", "work/archive")] {
                        let arg = source.find(prefix).expect("citation call") + prefix.len();
                        let (range, entry) = view.citation_at(arg).expect("explicit citation");
                        assert_eq!(range, arg - 1..arg + key.len() + 1);
                        assert_eq!(entry.key, key);
                    }
                }
                view.path = "test.typ.bak".into();
                assert_eq!(view.citation_query(key_end), None);
                assert!(view.citation_at(start).is_none());
                view.path = "test.typ".into();
                view.selection.anchor_utf8 = start;
                view.selection.head_utf8 = key_end;
                assert_eq!(view.citation_query(key_end), None);
                assert!(view.citation_at(start).is_some());
                view.ime.composing = true;
                assert!(view.citation_at(start).is_none());
            });
        });
    }

    #[test]
    fn citation_context_ignores_literals_and_new_comment_delimiters() {
        let source = concat!(
            "\\@known\n",
            "a@known\n",
            "#let s = \"@known\"\n",
            "`@known`\n",
            "/* nested /* end */ @known */\n",
            "// @known\n",
            "```typ\n@known\n```\n",
            "@known\n",
        );
        let (_, mut visual, editor) = mounted(source);
        visual.update(|window, cx| {
            editor.update(cx, |view, cx| {
                view.set_citations(Arc::from([CitationCatalogEntry {
                    key: "known".into(),
                    ..Default::default()
                }]));
                let valid = source.rfind('@').expect("reference after comments");
                for (at, matched) in source.match_indices("@known") {
                    let head = at + matched.len();
                    assert_eq!(
                        view.citation_query(head).is_some(),
                        at == valid,
                        "byte {at}"
                    );
                    assert_eq!(view.citation_at(at).is_some(), at == valid, "byte {at}");
                }
                // All assertions after the edit run before the next parser publication.
                assert!(view.replace(valid..valid, "/*\n", None, window, cx));
                let shifted = valid + "/*\n".len();
                assert!(view.citation_query(shifted + "@known".len()).is_none());
                assert!(view.citation_at(shifted).is_none());
            });
        });
    }
}
