//! Combine completion edits in source coordinates so imports and the insertion
//! form one undo record. Unchanged gaps preserve existing decorations.
use super::*;

pub(super) fn snippet(value: &str) -> (String, Range<usize>) {
    let mut out = String::new();
    let mut rest = value;
    let mut focus = None;
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        if ch == '\\' && rest.starts_with(['$', '}', '\\']) {
            out.push(char::from(rest.as_bytes()[0]));
            rest = &rest[1..];
            continue;
        }
        if ch != '$' {
            out.push(ch);
            continue;
        }
        let braced = rest.starts_with('{');
        let tail = if braced { &rest[1..] } else { rest };
        let count = tail.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(index) = tail[..count].parse::<u32>() else {
            out.push('$');
            continue;
        };
        let mut suffix = &tail[count..];
        let start = out.len();
        if braced {
            if let Some(body) = suffix.strip_prefix(':').and_then(|s| s.split_once('}')) {
                out.push_str(body.0);
                suffix = body.1;
            } else if let Some(next) = suffix.strip_prefix('}') {
                suffix = next;
            } else {
                out.push('$');
                continue;
            }
        }
        rest = suffix;
        let priority = (index == 0, index);
        if focus.as_ref().is_none_or(|(p, _)| priority < *p) {
            focus = Some((priority, start..out.len()));
        }
    }
    let range = focus.map_or(out.len()..out.len(), |(_, r)| r);
    (out, range)
}

pub(super) struct Insertion {
    pub range: Range<usize>,
    pub text: String,
    pub focus: (usize, usize),
    pub gaps: Vec<buffer::Gap>,
}

#[derive(Clone, Copy)]
pub(super) enum Acceptance<'a> {
    Insert,
    Replace,
    Commit(&'a str),
}

pub(super) fn insertion(
    source: &Rope,
    item: &LspCompletionItem,
    fallback: Range<usize>,
    mode: Acceptance<'_>,
) -> Option<Insertion> {
    let (range, value) = match &item.text_edit {
        Some(edit) => {
            let range = match (&item.insert_range_utf8, mode) {
                (Some(insert), Acceptance::Insert | Acceptance::Commit(_)) => insert,
                _ => &edit.range_utf8,
            };
            (range.clone(), edit.new_text.as_str())
        }
        None => (fallback, item.insert_text.as_str()),
    };
    let (mut value, mut focus) = if item.is_snippet {
        snippet(value)
    } else {
        (value.to_owned(), value.len()..value.len())
    };
    if let Acceptance::Commit(ch) = mode
        && !value.ends_with(ch)
        && !(ch == "(" && value.contains('('))
    {
        value.push_str(ch);
        if focus.is_empty() && focus.end + ch.len() == value.len() {
            focus = value.len()..value.len();
        }
    }
    let mut edits = item
        .additional_text_edits
        .iter()
        .map(|e| (e.range_utf8.clone(), e.new_text.as_str(), false))
        .collect::<Vec<_>>();
    edits.push((range, &value, true));
    edits.sort_by_key(|(r, _, _)| (r.start, r.end));
    let start = edits.first()?.0.start;
    let mut end = start;
    let mut text = String::new();
    let mut gaps = Vec::new();
    for (r, insert, main) in edits {
        if r.start < end
            || r.end < r.start
            || !text::valid(source, r.start)
            || !text::valid(source, r.end)
        {
            return None;
        }
        if r.start > end {
            gaps.push(buffer::Gap {
                before: end,
                after: start + text.len(),
                len: r.start - end,
            });
            text.push_str(&source.slice(end..r.start).to_string());
        }
        if main {
            let at = start + text.len();
            focus = at + focus.start..at + focus.end;
        }
        text.push_str(insert);
        end = r.end;
    }
    Some(Insertion {
        range: start..end,
        text,
        focus: (focus.start, focus.end),
        gaps,
    })
}
