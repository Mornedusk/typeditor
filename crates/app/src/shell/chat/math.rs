//! Parse visible Markdown turns independently. Compile only clipped-in formulas
//! after paint and retire the least recently used vector images on eviction.
use super::*;
use gpui_component::text::{InlineElement, InlineRenderContext};
use lru::LruCache;
#[cfg(test)]
use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{collections::HashSet, num::NonZeroUsize};
use std::{ops::Range, sync::Mutex};
use typeditor_editor::view::{
    MathDialect, MathSnippetCompiler, MathSnippetKey, RenderedMathSnippet,
};

pub(super) const STREAMING_LINK: &str = "#streaming-pending";

/// Timeline text can grow in place or be replaced as a unit. A replacement
/// gets a new identity even when its allocation or length matches the old one.
pub(super) struct AppendTail {
    text: String,
    identity: u64,
}

impl From<String> for AppendTail {
    fn from(text: String) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            text,
            identity: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl Default for AppendTail {
    fn default() -> Self {
        String::new().into()
    }
}

impl std::ops::Deref for AppendTail {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl AppendTail {
    pub(super) fn push_str(&mut self, chunk: &str) {
        self.text.push_str(chunk);
    }

    pub(super) fn into_string(self) -> String {
        self.text
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.text.capacity()
    }
}

#[derive(Clone)]
pub(super) struct MarkdownPart {
    pub(super) offset: usize,
    pub(super) source: SharedString,
    plain: bool,
    lineage: Option<u64>,
    stable: usize,
}

pub(super) struct MarkdownParts {
    prefix: Option<Arc<Vec<MarkdownPart>>>,
    tail: MarkdownPart,
}

impl MarkdownParts {
    pub(super) fn frozen(source: SharedString) -> Self {
        Self {
            prefix: None,
            tail: MarkdownPart::frozen(source),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &MarkdownPart> {
        self.prefix
            .as_deref()
            .into_iter()
            .flatten()
            .chain(std::iter::once(&self.tail))
    }
}

impl MarkdownPart {
    pub(super) fn frozen(source: SharedString) -> Self {
        Self {
            offset: 0,
            source,
            plain: false,
            lineage: None,
            stable: 0,
        }
    }
}

// gpui-base TextView switches to a background replacement parse above 4 KiB.
const CHUNK_BYTES: usize = 4 * 1024;

#[derive(Default)]
pub(super) struct StreamingMarkdown {
    lineage: u64,
    len: usize,
    offset: usize,
    stable: usize,
    seam: MarkdownSeam,
    inline: StreamingInline,
    last_scan_trigger: Option<usize>,
    last_dollars: [Option<usize>; 2],
    prefix: Option<Arc<Vec<MarkdownPart>>>,
    display: SharedString,
    #[cfg(test)]
    promoted_snapshot_time: Duration,
    #[cfg(test)]
    update_scan_time: Duration,
    #[cfg(test)]
    update_snapshot_time: Duration,
}

impl StreamingMarkdown {
    pub(super) fn update(&mut self, raw: &AppendTail) -> MarkdownParts {
        if self.lineage != raw.identity || self.len != raw.len() {
            #[cfg(test)]
            let started = Instant::now();
            let snapshot = self.advance(raw);
            #[cfg(test)]
            let scanned = Instant::now();
            let display = snapshot.into_shared();
            #[cfg(test)]
            {
                self.update_snapshot_time = scanned.elapsed() + self.promoted_snapshot_time;
                self.update_scan_time = scanned - started - self.promoted_snapshot_time;
            }
            self.display = display;
        }
        MarkdownParts {
            prefix: self.prefix.clone(),
            tail: MarkdownPart {
                offset: self.offset,
                source: self.display.clone(),
                plain: self.plain(),
                lineage: Some(raw.identity),
                stable: self.stable - self.offset,
            },
        }
    }

    fn advance<'a>(&mut self, raw: &'a AppendTail) -> DisplayText<'a, '_> {
        if self.lineage != raw.identity {
            *self = Self {
                lineage: raw.identity,
                ..Self::default()
            };
        }
        #[cfg(test)]
        {
            self.promoted_snapshot_time = Duration::ZERO;
        }
        if self.len != raw.len() {
            let mut tracked_to = self.len;
            self.seam.lone_cr |= raw.as_bytes()[self.len.saturating_sub(1)..]
                .windows(2)
                .any(|pair| pair[0] == b'\r' && pair[1] != b'\n');
            for (relative, _) in raw[self.len..].match_indices('\n') {
                let end = self.len + relative + 1;
                let start = self.seam.line_start;
                if self.seam.advance(raw, end, &mut self.inline) {
                    self.stable = start;
                    if start - self.offset >= CHUNK_BYTES {
                        if tracked_to < start {
                            self.track_scan_triggers(raw, tracked_to, start);
                            tracked_to = start;
                        }
                        let source = &raw[self.offset..start];
                        #[cfg(test)]
                        let snapshot_started = Instant::now();
                        let snapshot = source.into();
                        #[cfg(test)]
                        {
                            self.promoted_snapshot_time += snapshot_started.elapsed();
                        }
                        let plain = self.plain();
                        Arc::make_mut(self.prefix.get_or_insert_with(Arc::default)).push(
                            MarkdownPart {
                                offset: self.offset,
                                source: snapshot,
                                plain,
                                lineage: Some(raw.identity),
                                stable: start - self.offset,
                            },
                        );
                        self.offset = start;
                    }
                }
            }
            self.seam.scan_partial(raw, &mut self.inline);
            self.track_scan_triggers(raw, tracked_to, raw.len());
            self.len = raw.len();
        }
        if self.seam.partial_literal(raw) {
            DisplayText::Raw(&raw[self.offset..])
        } else {
            self.inline.stabilize(raw, self.offset)
        }
    }

    fn plain(&self) -> bool {
        let absent = |pos: Option<usize>| pos.is_none_or(|pos| pos < self.offset);
        let [last, previous] = self.last_dollars;
        absent(self.last_scan_trigger)
            && absent(self.seam.last_indent)
            && absent(self.seam.last_container)
            && (absent(last) || (last == self.inline.last_price && absent(previous)))
    }

    fn track_scan_triggers(&mut self, raw: &str, start: usize, end: usize) {
        let delta = &raw[start..end];
        if let Some(relative) = delta
            .bytes()
            .rposition(|byte| matches!(byte, b'`' | b'~' | b'\\'))
        {
            self.last_scan_trigger = Some(start + relative);
        }
        let mut dollars = delta.rmatch_indices('$').map(|(i, _)| start + i);
        if let Some(last) = dollars.next() {
            self.last_dollars = [Some(last), dollars.next().or(self.last_dollars[0])];
        }
    }
}

fn container_scan_trigger(head: &[u8]) -> bool {
    // Quotes can contain indented code at any depth. For a list, five or
    // more columns after its marker can start an indented code block.
    head.starts_with(b">") || {
        let list = list_marker(head);
        list != 0
            && (head[list..].starts_with(b"     ")
                || head[list..].iter().take(5).any(|&byte| byte == b'\t'))
    }
}

#[derive(Default)]
struct MarkdownSeam {
    line_start: usize,
    head: usize,
    blank: bool,
    closed: bool,
    display_at_line_start: bool,
    display_top_level: bool,
    fence: Option<(u8, usize, usize, usize, bool)>,
    html: Option<HtmlEnd>,
    html_line: HtmlLine,
    paragraph: bool,
    list: bool,
    prepared_list: Option<usize>,
    last_indent: Option<usize>,
    last_container: Option<usize>,
    lone_cr: bool,
}

#[derive(Clone, Copy)]
enum HtmlEnd {
    Blank,
    Marker(&'static [u8]),
}

#[derive(Default)]
struct HtmlLine {
    next: usize,
    closed: bool,
}

impl HtmlLine {
    fn scan(&mut self, end: HtmlEnd, line: &str, blank: bool) -> bool {
        let HtmlEnd::Marker(marker) = end else {
            return blank;
        };
        if !self.closed {
            // Check each complete window once, including markers split across deltas.
            self.closed = line.as_bytes()[self.next.min(line.len())..]
                .windows(marker.len())
                .any(|bytes| bytes.eq_ignore_ascii_case(marker));
            self.next = line.len().saturating_sub(marker.len() - 1);
        }
        self.closed
    }
}

impl MarkdownSeam {
    fn read_head(&mut self, source: &str, end: usize) {
        if self.head < end {
            self.head += source.as_bytes()[self.head..end]
                .iter()
                .take_while(|&&byte| matches!(byte, b' ' | b'\t'))
                .count();
        }
        if self.head - self.line_start >= 4 || source[self.line_start..self.head].contains('\t') {
            self.last_indent = Some(self.line_start);
        }
        if container_scan_trigger(&source.as_bytes()[self.head.min(end)..end]) {
            self.last_container = Some(self.line_start);
        }
    }

    fn partial_literal(&self, source: &str) -> bool {
        let body = &source.as_bytes()[self.head..];
        let indented = self.last_indent == Some(self.line_start);
        let fence =
            (!indented || self.list) && (body.starts_with(b"```") || body.starts_with(b"~~~"));
        self.fence.is_some()
            || self.html.is_some()
            || (!self.paragraph && indented)
            || fence
            || body.starts_with(b"<!--")
    }

    fn scan_partial(&mut self, source: &str, inline: &mut StreamingInline) {
        self.read_head(source, source.len());
        if let Some(html) = self.html {
            self.html_line.scan(html, &source[self.line_start..], false);
        } else if source[self.head..].starts_with("<!--") {
            self.html_line
                .scan(HtmlEnd::Marker(b"-->"), &source[self.head..], false);
        }
        if !self.partial_literal(source) || inline.display_open() {
            let body = &source.as_bytes()[self.head..];
            let list = list_marker(body);
            if !self.display_at_line_start && list > 0 && list < body.len() {
                self.prepare_list(inline, self.line_start, self.head + list);
            }
            inline.advance(source, source.len());
        }
    }

    fn prepare_list(&mut self, inline: &mut StreamingInline, line: usize, start: usize) {
        if self.prepared_list != Some(line) {
            self.prepared_list = Some(line);
            inline.clear(start);
        }
    }

    fn advance(&mut self, source: &str, end: usize, inline: &mut StreamingInline) -> bool {
        let seam = self.advance_line(source, end, inline);
        self.display_at_line_start = inline.display_open();
        seam
    }

    fn advance_line(&mut self, source: &str, end: usize, inline: &mut StreamingInline) -> bool {
        let start = self.line_start;
        let content_end = end - 1;
        let content_end = content_end - usize::from(source[..content_end].ends_with('\r'));
        self.read_head(source, content_end);
        let blank = self.head == content_end;
        let head = self.head.min(content_end);
        self.head = end;
        self.line_start = end;
        let line = &source[start..content_end];
        let mut html_line = std::mem::take(&mut self.html_line);
        let was_blank = std::mem::replace(&mut self.blank, blank);
        if let Some(html) = self.html {
            if html_line.scan(html, line, blank) {
                self.html = None;
            }
            self.paragraph = false;
            inline.clear(end);
            return false;
        }

        let mut content = &source[head..content_end];
        let mut indent = head - start;
        let mut quotes = 0;
        while indent <= 3
            && let Some(quoted) = content.strip_prefix('>')
        {
            quotes += 1;
            content = quoted.strip_prefix(' ').unwrap_or(quoted);
            let trimmed = content.trim_start_matches(' ');
            indent = content.len() - trimmed.len();
            content = trimmed;
        }
        if let Some((marker, width, depth, min_indent, top_level)) = self.fence {
            if !blank && (quotes < depth || (quotes == depth && indent < min_indent)) {
                self.fence = None;
            } else {
                let run = content.bytes().take_while(|&byte| byte == marker).count();
                if quotes == depth
                    && indent <= min_indent + 3
                    && !source[start..head].contains('\t')
                    && run >= width
                    && content[run..]
                        .bytes()
                        .all(|byte| matches!(byte, b' ' | b'\t'))
                {
                    self.fence = None;
                    self.closed = top_level;
                }
                inline.clear(end);
                return false;
            }
        }

        let list = list_marker(content.as_bytes());
        let in_display = self.display_at_line_start;
        let nested_list = self.list && indent > 0;
        let top_level = quotes == 0 && list == 0 && !nested_list;
        if !blank && !in_display {
            self.list = list > 0 || (self.list && (indent > 0 || !was_blank));
        }
        let seam = !self.lone_cr
            && !blank
            && !in_display
            && (self.closed || (was_blank && start == head && list == 0));
        if !blank {
            self.closed = false;
        }
        if blank && !in_display {
            inline.clear(end);
            self.paragraph = false;
            return false;
        }
        if in_display {
            inline.advance(source, end);
            self.closed = self.display_top_level
                && top_level
                && indent <= 3
                && matches!(source.get(head..inline.block_end), Some("$$" | "\\]"))
                && !inline.display_open();
            if self.closed {
                inline.clear(end);
                self.paragraph = false;
            }
            return false;
        }

        let body = content[list..].trim_start_matches(' ');
        let indented = self.last_indent == Some(start);
        if let Some((marker, width)) = ((!indented && indent <= 3) || nested_list)
            .then(|| code_fence(body))
            .flatten()
        {
            let min_indent = if list == 0 {
                indent.saturating_sub(3)
            } else {
                indent + content.len() - body.len()
            };
            self.fence = Some((marker, width, quotes, min_indent, top_level));
            self.paragraph = false;
            inline.clear(end);
            return seam;
        }
        if indent <= 3
            && let Some(html) = html_end(content)
        {
            self.html = (!html_line.scan(html, content, blank)).then_some(html);
            self.paragraph = false;
            inline.clear(end);
            return seam;
        }
        if !self.paragraph && indented {
            inline.clear(end);
            return seam;
        }

        let heading = top_level && indent <= 3 && is_atx_heading(content);
        if list > 0 {
            self.prepare_list(inline, start, content_end - content.len() + list);
        }
        inline.advance(source, end);
        let display = &source[head.min(inline.block_end)..inline.block_end];
        let display_opener = display.starts_with("\\[")
            || (display.starts_with("$$") && !display.starts_with("$$$"));
        self.display_top_level = top_level && indent <= 3 && display_opener;
        self.closed = heading
            || (self.display_top_level
                && display.len() > 4
                && ((display.starts_with("$$")
                    && display.ends_with("$$")
                    && !display.starts_with("$$$")
                    && !display.ends_with("$$$"))
                    || (display.starts_with("\\[") && display.ends_with("\\]")))
                && !inline.display_open());
        self.paragraph = !self.closed;
        if self.closed {
            inline.clear(end);
        }
        seam
    }
}

fn is_atx_heading(content: &str) -> bool {
    let width = content
        .bytes()
        .take(7)
        .take_while(|&byte| byte == b'#')
        .count();
    (1..=6).contains(&width) && matches!(content.as_bytes().get(width), None | Some(b' ' | b'\t'))
}

fn list_marker(line: &[u8]) -> usize {
    let digits = line
        .iter()
        .take(10)
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    match line {
        [b'-' | b'+' | b'*', rest @ ..] if rest.first().is_none_or(u8::is_ascii_whitespace) => 1,
        _ if (1..=9).contains(&digits)
            && matches!(&line[digits..], [b'.' | b')', rest @ ..]
                if rest.first().is_none_or(u8::is_ascii_whitespace)) =>
        {
            digits + 1
        }
        _ => 0,
    }
}

fn html_end(line: &str) -> Option<HtmlEnd> {
    let tag = line.strip_prefix('<')?;
    if tag.starts_with("!--") {
        return Some(HtmlEnd::Marker(b"-->"));
    }
    // An autolink's scheme or email address is outside HTML tag grammar.
    if tag.split_once('>').is_some_and(|(target, _)| {
        target.contains([':', '@']) && !target.contains(char::is_whitespace)
    }) {
        return None;
    }
    let markers: [(&str, &[u8]); 3] = [("?", b"?>"), ("![CDATA[", b"]]>"), ("!", b">")];
    for (open, close) in markers {
        if tag.starts_with(open) {
            return Some(HtmlEnd::Marker(close));
        }
    }
    let name = tag.split(|ch: char| !ch.is_ascii_alphabetic()).next()?;
    let raw: [(&str, &[u8]); 4] = [
        ("script", b"</script>"),
        ("style", b"</style>"),
        ("pre", b"</pre>"),
        ("textarea", b"</textarea>"),
    ];
    raw.into_iter()
        .find(|(open, _)| name.eq_ignore_ascii_case(open))
        .map_or(Some(HtmlEnd::Blank), |(_, close)| {
            Some(HtmlEnd::Marker(close))
        })
}

fn code_fence(body: &str) -> Option<(u8, usize)> {
    let marker = *body.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let run = body.bytes().take_while(|&b| b == marker).count();
    (run >= 3 && (marker != b'`' || !body[run..].contains('`'))).then_some((marker, run))
}

fn dollar_can_open(after: &str, width: usize) -> bool {
    match after.chars().next() {
        Some('$') | None => false,
        Some('0'..='9') if width == 1 => numeric_dollar_can_open(after.as_bytes()),
        Some(next) => width == 2 || !next.is_whitespace(),
    }
}

fn numeric_dollar_can_open(mut after: &[u8]) -> bool {
    loop {
        let digits = after
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        after = &after[digits..];
        match after {
            [b'.' | b',', digit, ..] if digit.is_ascii_digit() => after = &after[1..],
            _ => break,
        }
    }
    let closers = after.iter().take_while(|&&byte| byte == b')').count();
    numeric_dollar_suffix(&after[closers..], closers != 0)
}

fn numeric_dollar_suffix(after: &[u8], close_paren: bool) -> bool {
    const OPERATORS: &[u8] = b"+-*/^=<>\\|";
    if close_paren {
        // A closing parenthesis in prose only counts as math before an
        // operator or a dollar that can end the expression.
        if let [b'$', following @ ..] = after {
            return following
                .first()
                .is_none_or(|next| !next.is_ascii_alphanumeric() && *next != b'$');
        }
        return after
            .strip_prefix(b" ")
            .unwrap_or(after)
            .first()
            .is_some_and(|next| OPERATORS.contains(next));
    }
    if let [b' ', next, ..] = after {
        return OPERATORS.contains(next);
    }
    after.first().is_some_and(|next| {
        next.is_ascii_alphabetic() || OPERATORS.contains(next) || b"_([]{}%$".contains(next)
    })
}

fn dollar_close(
    source: &str,
    body: usize,
    end: usize,
    width: usize,
    no_close_before: &mut [usize; 2],
) -> Option<usize> {
    let exhausted = &mut no_close_before[width - 1];
    if body < *exhausted {
        return None;
    }
    let bytes = source.as_bytes();
    let numeric = width == 1 && bytes.get(body).is_some_and(u8::is_ascii_digit);
    let mut i = body;
    while i < end {
        match bytes[i] {
            b'\r' | b'\n' if width == 1 => break,
            b'\\' if matches!(bytes.get(i + 1), Some(b'\\' | b'$' | b'`')) => i += 2,
            // Leave code spans to Markdown when this opener might be a price.
            b'`' if numeric => return None,
            b'$' => {
                let run = bytes[i..end]
                    .iter()
                    .take_while(|&&byte| byte == b'$')
                    .count();
                let after = &source[i + run..end];
                if run == width
                    && i > body
                    && (width == 2 || !source[..i].ends_with(char::is_whitespace))
                    && !after.as_bytes().first().is_some_and(u8::is_ascii_digit)
                {
                    return Some(i);
                }
                // A price must not consume the opening delimiter of later math.
                if numeric && run <= 2 && dollar_can_open(after, run) {
                    return None;
                }
                i += run;
            }
            _ => i += 1,
        }
    }
    // Subsequent openers on this line (or display scan range) cannot close here.
    *exhausted = i;
    None
}

#[derive(Clone, Copy)]
struct Label {
    start: usize,
    marks: usize,
    image: bool,
}

#[derive(Default)]
struct Destination {
    start: usize,
    depth: usize,
    quote: Option<u8>,
    newline: Option<usize>,
    continued: bool,
    has_text: bool,
    invalid: bool,
}

impl Destination {
    fn push(&mut self, bytes: &[u8], cursor: &mut usize, end: usize) -> bool {
        let i = *cursor;
        let byte = bytes[i];
        if byte == b'\\' && i + 1 == end {
            return false;
        }
        *cursor += 1;
        match byte {
            b'\\' => {
                self.has_text = true;
                *cursor += 1;
                return false;
            }
            b'\r' | b'\n' => {
                self.newline.get_or_insert(i);
                self.invalid |= self.depth > 0 || self.quote == Some(b'>');
                self.continued = self.quote.is_none();
                return false;
            }
            byte if self.continued && byte.is_ascii_whitespace() => return false,
            byte if self.continued => {
                self.continued = false;
                if self.has_text && !matches!(byte, b')' | b'(' | b'\'' | b'"') {
                    self.invalid = true;
                    return false;
                }
            }
            _ => {}
        }
        self.has_text |= !byte.is_ascii_whitespace();
        if let Some(close) = self.quote {
            if close == byte {
                self.quote = None;
            }
        } else {
            let after_space = i > self.start && bytes[i - 1].is_ascii_whitespace();
            match byte {
                b'<' if i == self.start || after_space => self.quote = Some(b'>'),
                b'\'' | b'"' if self.depth == 0 && after_space => self.quote = Some(byte),
                b'(' => self.depth += 1,
                b')' if self.depth == 0 => return true,
                b')' => self.depth -= 1,
                _ => {}
            }
        }
        false
    }
}

#[derive(Clone, Copy)]
enum MathDelimiter {
    Dollar {
        start: usize,
        width: usize,
        numeric: bool,
    },
    Slash {
        close: u8,
    },
}

impl MathDelimiter {
    fn is_display(self) -> bool {
        matches!(
            self,
            Self::Dollar { width: 2, .. } | Self::Slash { close: b']' }
        )
    }
}

#[derive(Clone, Copy)]
struct InlineRun {
    start: usize,
    byte: u8,
}

struct NumericDollar {
    start: usize,
    close_paren: bool,
}

impl NumericDollar {
    fn resolve(&mut self, source: &str, cursor: &mut usize, end: usize) -> Option<bool> {
        let bytes = source.as_bytes();
        while *cursor < end {
            let byte = bytes[*cursor];
            if !self.close_paren {
                if byte.is_ascii_digit() {
                    *cursor += 1;
                    continue;
                }
                if matches!(byte, b'.' | b',') {
                    if *cursor + 1 == end {
                        return None;
                    }
                    if bytes[*cursor + 1].is_ascii_digit() {
                        *cursor += 1;
                        continue;
                    }
                }
            }
            if byte == b')' {
                self.close_paren = true;
                *cursor += 1;
                continue;
            }
            if (byte == b' ' || (self.close_paren && byte == b'$')) && *cursor + 1 == end {
                return None;
            }
            return Some(numeric_dollar_suffix(
                &bytes[*cursor..end],
                self.close_paren,
            ));
        }
        None
    }
}

#[derive(Default)]
struct StreamingInline {
    cursor: usize,
    run: Option<InlineRun>,
    tick: Option<(usize, usize, usize)>,
    math: Option<MathDelimiter>,
    numeric: Option<NumericDollar>,
    last_price: Option<usize>,
    marks: Vec<u8>,
    labels: Vec<Label>,
    bang: Option<usize>,
    label_end: Option<(Label, usize)>,
    destination: Option<(Label, Destination)>,
    angle: Option<usize>,
    block_end: usize,
    trimmed: usize,
}

enum DisplayText<'a, 'm> {
    Raw(&'a str),
    Patched(DisplayPatch<'a, 'm>),
}

impl DisplayText<'_, '_> {
    fn into_shared(self) -> SharedString {
        match self {
            Self::Raw(text) => text.into(),
            Self::Patched(patch) => patch.materialize().into(),
        }
    }
}

#[derive(Default)]
struct DisplayPatch<'a, 'm> {
    prefix: &'a str,
    body: &'a str,
    closing: [&'a str; 3],
    marks: &'m [u8],
    trailing: &'a str,
}

impl DisplayPatch<'_, '_> {
    fn materialize(self) -> String {
        let capacity = self.prefix.len()
            + self.body.len()
            + self.closing.iter().map(|piece| piece.len()).sum::<usize>()
            + 2 * self.marks.len()
            + self.trailing.len();
        let mut display = String::with_capacity(capacity);
        display.push_str(self.prefix);
        display.push_str(self.body);
        for piece in self.closing {
            display.push_str(piece);
        }
        for &mark in self.marks.iter().rev() {
            display.push(char::from(mark));
            display.push(char::from(mark));
        }
        display.push_str(self.trailing);
        display
    }
}

impl StreamingInline {
    fn clear(&mut self, cursor: usize) {
        self.cursor = cursor;
        self.run = None;
        self.tick = None;
        self.math = None;
        self.numeric = None;
        self.marks.clear();
        self.labels.clear();
        self.bang = None;
        self.label_end = None;
        self.destination = None;
        self.angle = None;
        self.block_end = cursor;
        self.trimmed = cursor;
    }

    fn display_open(&self) -> bool {
        self.math.is_some_and(MathDelimiter::is_display)
    }

    fn advance(&mut self, source: &str, end: usize) {
        let bytes = source.as_bytes();
        let newest = self.trimmed.max(self.cursor.min(end));
        // Block markers allow only Markdown spaces and tabs before the line
        // ending. Track that boundary separately from Unicode inline padding.
        let content = source[newest..end].trim_end_matches([' ', '\t', '\r', '\n']);
        if !content.is_empty() {
            self.block_end = newest + content.len();
        }
        let visible = content.trim_end();
        if !visible.is_empty() {
            self.trimmed = newest + visible.len();
        }
        while self.cursor < end {
            if let Some(numeric) = &mut self.numeric {
                let Some(is_math) = numeric.resolve(source, &mut self.cursor, end) else {
                    break;
                };
                if is_math {
                    self.math = Some(MathDelimiter::Dollar {
                        start: numeric.start,
                        width: 1,
                        numeric: true,
                    });
                } else {
                    self.last_price = Some(numeric.start);
                }
                self.numeric = None;
            }
            if let Some(run) = self.run {
                self.cursor += bytes[self.cursor..end]
                    .iter()
                    .take_while(|&&byte| byte == run.byte)
                    .count();
                if self.cursor == end {
                    break;
                }
                self.run = None;
                self.delimiter(source, run, self.cursor, end);
                if self.numeric.is_some() {
                    continue;
                }
            }
            let i = self.cursor;
            let byte = bytes[i];
            if let Some((label, destination)) = &mut self.destination {
                if destination.invalid {
                    self.cursor = end;
                } else if destination.push(bytes, &mut self.cursor, end) {
                    self.marks.truncate(label.marks);
                    self.tick = None;
                    self.destination = None;
                } else if self.cursor == i {
                    break;
                }
                continue;
            }
            if let Some((label, close)) = self.label_end.take()
                && byte == b'('
                && label.start + 1 < close
            {
                self.destination = Some((
                    label,
                    Destination {
                        start: i + 1,
                        ..Destination::default()
                    },
                ));
                self.cursor += 1;
                continue;
            }
            if let Some(start) = self.angle {
                let target = &bytes[start + 1..end];
                let schemes: [&[u8]; 4] = [b"https://", b"http://", b"file://", b"mailto:"];
                if schemes.iter().any(|scheme| scheme.starts_with(target)) {
                    break;
                }
                if schemes.iter().any(|scheme| target.starts_with(scheme)) {
                    match byte {
                        b'>' => {
                            self.angle = None;
                            self.cursor += 1;
                            continue;
                        }
                        byte if !byte.is_ascii_whitespace() && byte != b'<' => {
                            self.cursor += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                self.angle = None;
            }
            self.cursor += 1;
            if matches!(byte, b'\n' | b'\r') {
                if self.math.is_some_and(|math| !math.is_display()) {
                    self.math = None;
                }
                continue;
            }
            if self.tick.is_some() {
                if byte == b'`' {
                    self.run = Some(InlineRun { start: i, byte });
                } else if byte == b']' {
                    self.label_end = self.labels.pop().map(|label| (label, i));
                }
                continue;
            }
            if byte == b'\\' {
                if self.cursor == end {
                    self.cursor = i;
                    break;
                }
                let next = bytes[self.cursor];
                match self.math {
                    Some(MathDelimiter::Slash { close }) if close == next => self.math = None,
                    None if matches!(next, b'(' | b'[') => {
                        self.math = Some(MathDelimiter::Slash {
                            close: if next == b'(' { b')' } else { b']' },
                        });
                    }
                    _ => {}
                }
                if next.is_ascii() {
                    self.cursor += 1;
                }
                continue;
            }
            if matches!(self.math, Some(MathDelimiter::Slash { .. })) {
                continue;
            }
            if matches!(self.math, Some(MathDelimiter::Dollar { numeric: true, .. }))
                && byte == b'`'
            {
                self.math = None;
            }
            if self.math.is_some() && byte != b'$' {
                continue;
            }
            match byte {
                b'`' | b'*' | b'~' | b'$' => self.run = Some(InlineRun { start: i, byte }),
                b'<' => self.angle = Some(i),
                b'!' => self.bang = Some(i),
                b'[' => self.labels.push(Label {
                    start: i,
                    marks: self.marks.len(),
                    image: self.bang.is_some_and(|bang| bang + 1 == i),
                }),
                b']' => self.label_end = self.labels.pop().map(|label| (label, i)),
                _ => {}
            }
        }
    }

    fn delimiter(&mut self, source: &str, run: InlineRun, cursor: usize, end: usize) {
        let width = cursor - run.start;
        let after = &source[cursor..end];
        match run.byte {
            b'`' => match self.tick {
                Some((_, open, _)) if open == width => self.tick = None,
                None => self.tick = Some((run.start, width, self.marks.len())),
                _ => {}
            },
            b'$' if self.labels.is_empty() => {
                if let Some(MathDelimiter::Dollar {
                    start,
                    width: open,
                    numeric,
                }) = self.math
                {
                    if width == open
                        && run.start > start + open
                        && (open == 2 || !source[..run.start].ends_with(char::is_whitespace))
                        && !after.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    {
                        self.math = None;
                        return;
                    }
                    if !numeric || width > 2 {
                        return;
                    }
                    if !after.as_bytes().first().is_some_and(u8::is_ascii_digit)
                        && !dollar_can_open(after, width)
                    {
                        return;
                    }
                    self.math = None;
                }
                if width == 1 && after.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    self.numeric = Some(NumericDollar {
                        start: run.start,
                        close_paren: false,
                    });
                } else if width <= 2 && (width == 2 || dollar_can_open(after, width)) {
                    self.math = Some(MathDelimiter::Dollar {
                        start: run.start,
                        width,
                        numeric: false,
                    });
                }
            }
            byte if width == 2 => {
                let (can_open, can_close) = Self::flanking(source, run.start, after);
                if can_close && self.can_close_mark(byte) {
                    self.marks.pop();
                } else if can_open {
                    self.marks.push(byte);
                }
            }
            _ => {}
        }
    }

    fn flanking(source: &str, start: usize, after: &str) -> (bool, bool) {
        let before = source[..start].chars().next_back();
        let after = after.chars().next();
        let space_before = before.is_none_or(char::is_whitespace);
        let space_after = after.is_none_or(char::is_whitespace);
        let punct_before = before.is_some_and(|c| c.is_ascii_punctuation());
        let punct_after = after.is_some_and(|c| c.is_ascii_punctuation());
        (
            !space_after && (!punct_after || space_before || punct_before),
            !space_before && (!punct_before || space_after || punct_after),
        )
    }

    fn can_close_mark(&self, byte: u8) -> bool {
        self.marks.len() > self.labels.last().map_or(0, |label| label.marks)
            && self.marks.last() == Some(&byte)
    }

    fn stabilize<'a>(&self, source: &'a str, offset: usize) -> DisplayText<'a, '_> {
        let end = self.trimmed;
        let terminal = self.run.filter(|run| self.cursor == end && run.start < end);
        let mut mark_depth = self.marks.len();
        let mut tick = self.tick;
        let mut math = self.math;
        if let Some(run) = terminal {
            let width = end - run.start;
            match run.byte {
                b'`' if tick.is_some_and(|(_, open, _)| width == open) => tick = None,
                b'$' if matches!(math, Some(MathDelimiter::Dollar { start, width: open, .. })
                    if open == width && run.start > start + open
                        && (open == 2 || !source[..run.start].ends_with(char::is_whitespace))) =>
                {
                    math = None;
                }
                byte if width == 2
                    && Self::flanking(source, run.start, "").1
                    && self.can_close_mark(byte) =>
                {
                    mark_depth -= 1;
                }
                _ => {}
            }
        }
        if let Some((label, destination)) = &self.destination {
            if !label.image && tick.is_none_or(|(start, _, _)| start >= label.start) {
                let suffix = destination
                    .newline
                    .filter(|&i| i < end)
                    .unwrap_or(source.len());
                return DisplayText::Patched(DisplayPatch {
                    prefix: &source[offset..destination.start - 1],
                    closing: ["(", STREAMING_LINK, ")"],
                    trailing: &source[suffix..],
                    ..DisplayPatch::default()
                });
            }
            if tick.is_none() {
                return DisplayText::Raw(&source[offset..]);
            }
        }
        let trailing = &source[end..];
        let mut patch = if let Some((start, width, depth)) = tick
            && start + width < end
        {
            mark_depth = depth;
            let body = &source[offset..end];
            let pad = if body.ends_with('`') { " " } else { "" };
            DisplayPatch {
                body,
                closing: [pad, &source[start..start + width], ""],
                ..DisplayPatch::default()
            }
        } else if let Some(MathDelimiter::Dollar {
            start,
            width,
            numeric: false,
        }) = math
            && start + width < end
        {
            DisplayPatch {
                prefix: &source[offset..start],
                body: &source[start + width..end],
                ..DisplayPatch::default()
            }
        } else if self
            .labels
            .last()
            .is_some_and(|label| !label.image && label.start + 1 < end)
        {
            return DisplayText::Patched(DisplayPatch {
                body: &source[offset..end],
                closing: ["](", STREAMING_LINK, ")"],
                trailing,
                ..DisplayPatch::default()
            });
        } else if mark_depth != 0 {
            DisplayPatch {
                body: &source[offset..end],
                ..DisplayPatch::default()
            }
        } else {
            return DisplayText::Raw(&source[offset..]);
        };
        patch.marks = &self.marks[..mark_depth];
        patch.trailing = trailing;
        DisplayText::Patched(patch)
    }
}

#[cfg(test)]
fn stabilize_streaming_markdown(src: &str) -> Cow<'_, str> {
    let mut seam = MarkdownSeam::default();
    let mut inline = StreamingInline::default();
    for (newline, _) in src.match_indices('\n') {
        seam.advance(src, newline + 1, &mut inline);
    }
    seam.scan_partial(src, &mut inline);
    if seam.partial_literal(src) {
        Cow::Borrowed(src)
    } else {
        match inline.stabilize(src, 0) {
            DisplayText::Raw(text) => Cow::Borrowed(text),
            DisplayText::Patched(patch) => Cow::Owned(patch.materialize()),
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_repair_borrows_long_prefix_and_resolves_a_price() {
    let text = "x".repeat(CHUNK_BYTES);
    let mut raw = AppendTail::from(text.clone());
    let mut stream = StreamingMarkdown::default();
    assert!(matches!(stream.advance(&raw), DisplayText::Raw(value)
        if value.as_ptr() == raw.as_ptr()));
    raw.push_str(" $x + 1 ");
    let DisplayText::Patched(patch) = stream.advance(&raw) else {
        panic!("expected an unfinished math repair");
    };
    assert_eq!(patch.prefix.as_ptr(), raw.as_ptr());
    assert_eq!(patch.body, "x + 1");
    assert_eq!(patch.trailing, " ");
    assert_eq!(patch.materialize(), format!("{text} x + 1 "));

    let mut raw = AppendTail::from(text);
    let mut stream = StreamingMarkdown::default();
    raw.push_str(" $20");
    assert!(!stream.update(&raw).tail.plain);
    raw.push_str(".");
    assert!(!stream.update(&raw).tail.plain);
    raw.push_str(" This is prose.");
    assert!(stream.update(&raw).tail.plain);
    raw.push_str(" $2+2$");
    assert!(!stream.update(&raw).tail.plain);
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_stabilizes_only_incomplete_inline_content() {
    for (raw, display) in [
        ("See [章节", "See [章节](#streaming-pending)"),
        (
            "See [章节](file:///D:/项目.typ#L",
            "See [章节](#streaming-pending)",
        ),
        ("[章节](file:///D:/a(b).typ", "[章节](#streaming-pending)"),
        (
            "[章节](<file:///D:/foo bar.typ",
            "[章节](#streaming-pending)",
        ),
        (
            r#"[章节](file:///D:/foo.typ "partial) title"#,
            "[章节](#streaming-pending)",
        ),
        ("A **bold  ", "A **bold**  "),
        ("A ~~strike", "A ~~strike~~"),
        ("A `[code](file://", "A `[code](file://`"),
        ("A ``literal `code", "A ``literal `code``"),
        ("$x + 1$ then $变量", "$x + 1$ then 变量"),
        ("Price $20 and $x + ", "Price $20 and x + "),
        ("$x + ", "x + "),
        (
            "Price $50. [label](file:///D:/doc.typ",
            "Price $50. [label](#streaming-pending)",
        ),
        (
            "[x](file:///C:/dir\nThis is a new sentence",
            "[x](#streaming-pending)\nThis is a new sentence",
        ),
    ] {
        assert_eq!(stabilize_streaming_markdown(raw), display, "{raw:?}");
    }
    for raw in [
        "[章节](file:///D:/a(b).typ#L2)",
        "[章节](\n  file:///D:/main.typ#L2\n  \"Title\")",
        "Before [label]",
        r"[章节](file:///D:/a\).typ#L2)",
        "[literal `tick and **stars](https://example.org)",
        "<https://example.org/[literal>",
        "**bold** and ~~strike~~",
        r"Escaped \[label \*\*bold \$变量",
        "A `[label](file:///D:/open $x **bold`",
        "```text\n[label](file:///D:/open $x",
        "~~~text\n[label](file:///D:/open $x",
        "> ~~~text\n> [label](file:///D:/open $x",
        "- ```text\n  [label](file:///D:/open $x",
        "    [label](file:///D:/open $x",
        "~~~text\n[label](file:///D:/open $x\n~~~",
        "[label](file:///D:/open\n\nNew paragraph.",
        "![image](file:///D:/open",
        "$x + 1$ and $y + 2$",
        "$",
        "Price $20 and $x+1$ end",
        "Price $20 and `$code$`",
        "Price $20 and `$code$` then $2+3$",
        "$100–$200",
        "$a + b$ and $$E = mc^2$$",
        "$$\nE = mc^2\n$$",
        r"\$20 and $2 + \$3$",
        "$2+3$ and $20$",
        "$ a + b$",
    ] {
        assert!(
            matches!(stabilize_streaming_markdown(raw), Cow::Borrowed(original) if raw == original),
            "{raw:?}"
        );
    }
    let mut deep = format!(
        "[label](file:///D:/{}x{}",
        "(".repeat(8192),
        ")".repeat(8192)
    );
    assert_eq!(
        stabilize_streaming_markdown(&deep),
        "[label](#streaming-pending)"
    );
    deep.push(')');
    assert!(matches!(
        stabilize_streaming_markdown(&deep),
        Cow::Borrowed(_)
    ));
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_and_clean_scans_handle_numeric_dollars() {
    let theme = Theme::new(ThemeMode::Dark);
    let style = (theme.ui().text_primary, 1f32.to_bits());
    for (raw, expected_markup, formula) in [
        (
            "费用$20！公式$x+1$。",
            "费用$20！公式[@](snippet:0)。",
            "x+1",
        ),
        (
            "费用$20？公式$x+1$。",
            "费用$20？公式[@](snippet:0)。",
            "x+1",
        ),
        (
            "费用$20，公式$x+1$。",
            "费用$20，公式[@](snippet:0)。",
            "x+1",
        ),
        (
            "价格$100、$200与$a+b$",
            "价格$100、$200与[@](snippet:0)",
            "a+b",
        ),
        ("价格$20元和$x+1$", "价格$20元和[@](snippet:0)", "x+1"),
        (
            "Price $20 and $x+1$ end",
            "Price $20 and [@](snippet:0) end",
            "x+1",
        ),
        ("($20) or $x$", "($20) or [@](snippet:0)", "x"),
        ("($20)$x$", "($20)[@](snippet:0)", "x"),
        ("$20) and $x$", "$20) and [@](snippet:0)", "x"),
        ("$20 + x$", "[@](snippet:0)", "20 + x"),
        ("$1/2$", "[@](snippet:0)", "1/2"),
        ("$2^n$", "[@](snippet:0)", "2^n"),
        ("$2^n$。", "[@](snippet:0)。", "2^n"),
        ("$3.14r^2$", "[@](snippet:0)", "3.14r^2"),
        ("$1,000.25+x$", "[@](snippet:0)", "1,000.25+x"),
        ("$0$", "[@](snippet:0)", "0"),
        ("$20)+x$", "[@](snippet:0)", "20)+x"),
    ] {
        let mut tail = AppendTail::default();
        let mut streaming = StreamingMarkdown::default();
        let mut old = None;
        for (start, ch) in raw.char_indices() {
            tail.push_str(&raw[start..start + ch.len_utf8()]);
            let part = streaming.update(&tail).tail;
            let mut plan = scan_part(&part, style, theme, old.as_ref());
            plan.lineage = part.lineage;
            old = Some(plan);
        }
        let streamed = old.expect("nonempty fixture");
        let clean = scan(raw.into(), style, theme, Default::default());
        for plan in [streamed, clean] {
            assert_eq!(plan.markup, expected_markup, "{raw:?}");
            assert_eq!(plan.formulas.len(), 1, "{raw:?}");
            assert_eq!(plan.formulas[0].0.source, formula, "{raw:?}");
            assert!(!plan.formulas[0].0.display, "{raw:?}");
        }
    }
    let raw = "费用$20！公式$x+1";
    let mut streaming = StreamingMarkdown::default();
    let part = streaming.update(&raw.to_owned().into()).tail;
    assert_eq!(part.source, "费用$20！公式x+1");
    assert!(scan_part(&part, style, theme, None).formulas.is_empty());
    assert!(
        scan(raw.into(), style, theme, Default::default())
            .formulas
            .is_empty()
    );
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn currency_survives_english_and_cjk_punctuation() {
    let theme = Theme::new(ThemeMode::Dark);
    let style = (theme.ui().text_primary, 1f32.to_bits());
    for suffix in [
        "", ".", ",", ":", ";", "!", "?", ")", "—", "。", "，", "、", "：", "；", "！", "？", "元",
        "  + x", " and",
    ] {
        let price = format!("$20{suffix}");
        assert!(!dollar_can_open(&price[1..], 1), "{price:?}");
        for (raw, expected_markup) in [
            (price.clone(), String::new()),
            (format!("{price} $x+1$"), format!("{price} [@](snippet:0)")),
        ] {
            let mut tail = AppendTail::default();
            let mut streaming = StreamingMarkdown::default();
            for (start, ch) in raw.char_indices() {
                tail.push_str(&raw[start..start + ch.len_utf8()]);
                streaming.update(&tail);
            }
            let part = streaming.update(&tail).tail;
            assert_eq!(part.source.as_str(), raw.as_str());
            let streamed = scan_part(&part, style, theme, None);
            let clean = scan(raw.clone().into(), style, theme, Default::default());
            for plan in [streamed, clean] {
                assert_eq!(plan.markup.as_str(), expected_markup.as_str(), "{raw:?}");
                assert_eq!(
                    plan.formulas.len(),
                    usize::from(!expected_markup.is_empty()),
                    "{raw:?}"
                );
            }
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn scan_distinguishes_prices_from_dollar_math() {
    let theme = Theme::new(ThemeMode::Dark);
    for (raw, markup, formulas) in [
        (
            "Price $20 and $x+1$ end",
            "Price $20 and [@](snippet:0) end",
            &[("x+1", false)][..],
        ),
        (
            "Price $20 and `$code$` then $2+3$",
            "Price $20 and `$code$` then [@](snippet:0)",
            &[("2+3", false)],
        ),
        ("$", "", &[]),
        ("$100–$200", "", &[]),
        ("$x + ", "", &[]),
        ("$ a + b$", "", &[]),
        ("$a + b $", "", &[]),
        ("$x$2", "", &[]),
        (
            "$a + b$ and $$E = mc^2$$",
            "[@](snippet:0) and \n\n[@](snippet:1)\n\n",
            &[("a + b", false), ("E = mc^2", true)],
        ),
        (
            r"\$20 and $2 + \$3$ then $20$",
            r"\$20 and [@](snippet:0) then [@](snippet:1)",
            &[(r"2 + \$3", false), ("20", false)],
        ),
    ] {
        let plan = scan(raw.into(), (0, 0), theme, Default::default());
        assert_eq!(plan.markup.as_str(), markup, "{raw:?}");
        assert_eq!(
            plan.formulas
                .iter()
                .map(|(key, _)| (key.source.as_str(), key.display))
                .collect::<Vec<_>>(),
            formulas,
            "{raw:?}"
        );
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_stores_exact_raw_text_for_copy_and_finalization() {
    let mut message = Message::<Vec<cards::Request>>::default();
    let now = Instant::now();
    let source = "Before $x$ [章节](file:///D:/未完成";
    message.observe(SessionEvent::TextDelta(source.into()), now);
    let TurnSegment::Prose(block) = &message.segments[0] else {
        panic!("expected a prose block");
    };
    let display = block.markdown_parts().tail.source;
    assert_eq!(display, "Before $x$ [章节](#streaming-pending)");
    assert_eq!(
        block.markdown_parts().tail.source.as_ptr(),
        display.as_ptr()
    );
    assert_eq!(&*block.tail, source);
    assert_eq!(message.text.display(), source);
    message.settle(now);
    let TurnSegment::Prose(block) = &message.segments[0] else {
        panic!("expected a prose block");
    };
    assert_eq!(block.markdown_parts().tail.source, source);
    assert_eq!(message.text.display(), source);
}

#[cfg(test)]
const MIXED_MARKDOWN: &str = concat!(
    "Paragraph with **bold**, `inline code`, [a link](https://example.org), and 世界.\n\n",
    "Formula $x + 1$.\n\n",
    "$$\nx^2 + y^2\n\n= 1\n$$\n\n",
    "- first\n\n  still in the first item\n\n- second\n\n",
    "| One | Two |\n| --- | --- |\n| a | b |\n\n",
    "~~~python\ndef greet():\n    return '世界'\n\nStill fenced.\n~~~\n\n",
);

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_ignores_indented_fence_after_prose() {
    let through_fence = format!(
        "prose\n    ~~~\n{}\n~~~\ninside\n~~~\n",
        "x".repeat(CHUNK_BYTES)
    );
    let mut raw = AppendTail::default();
    let mut stream = StreamingMarkdown::default();
    for line in through_fence.split_inclusive('\n') {
        raw.push_str(line);
        assert_eq!(stream.update(&raw).iter().count(), 1);
    }
    raw.push_str("after\n");
    let parts = stream.update(&raw);
    assert_eq!(parts.iter().count(), 2);
    assert_eq!(parts.tail.offset, through_fence.len());
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_tracks_worker_triggers_across_promotion() {
    for (lead, plain) in [
        ("  —", true),
        ("$20！ ", true),
        ("$x$ ", false),
        ("    ", false),
    ] {
        let bytes = 4 * 1024 * 1024;
        let text = format!("{lead}{}", "x".repeat(bytes - lead.len()));
        let mut raw = AppendTail::from(text);
        let mut stream = StreamingMarkdown::default();
        assert_eq!(stream.update(&raw).iter().count(), 1);
        raw.push_str("\n\nnext\n");
        let parts = stream.update(&raw);
        let archived = parts.iter().next().expect("promoted paragraph");
        assert_eq!(archived.source.as_str(), &raw[..bytes + 2]);
        assert_eq!(archived.plain, plain, "{lead:?}");
        assert_eq!(parts.tail.source.as_str(), "next\n");
        assert!(parts.tail.plain);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_keeps_line_end_across_appended_padding() {
    let mut stream = StreamingMarkdown::default();
    let mut raw = AppendTail::from("prose".to_owned());
    let padding = " ".repeat(4 * 1024 * 1024);
    for delta in [padding.as_str(), "\t", "\r", "\n"] {
        raw.push_str(delta);
        assert!(
            matches!(stream.advance(&raw), DisplayText::Raw(text) if text.as_ptr() == raw.as_ptr())
        );
        assert_eq!(stream.inline.block_end, "prose".len());
        assert_eq!(stream.inline.cursor, raw.len());
    }
    for (ending, expected) in [(" \t\r\n", 2), ("\u{a0}\n", 1)] {
        let mut raw = AppendTail::from(format!("$$\n{}\n$$", "x".repeat(CHUNK_BYTES)));
        let mut stream = StreamingMarkdown::default();
        stream.advance(&raw);
        raw.push_str(ending);
        raw.push_str("next\n");
        let count = stream.update(&raw).iter().count();
        assert_eq!(count, expected);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_advances_html_marker_windows_across_deltas() {
    let text = "x".repeat(4 * 1024 * 1024);
    for start in ["<!--", "<!--\n"] {
        let mut raw = AppendTail::from(start.to_owned());
        let mut stream = StreamingMarkdown::default();
        stream.advance(&raw);
        raw.push_str(&text);
        stream.advance(&raw);
        assert_eq!(
            stream.seam.html_line.next + 2,
            raw.len() - stream.seam.line_start
        );
        for delta in ["\n", "\n", "still inside\n-", "-", ">", "\r", "\n"] {
            raw.push_str(delta);
            stream.advance(&raw);
            assert_eq!(stream.offset, 0);
        }
        assert!(stream.seam.html.is_none());
        raw.push_str("\nafter\n");
        assert_eq!(stream.update(&raw).tail.source.as_str(), "after\n");
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_keeps_nested_and_nonclosing_lines_inside_their_blocks() {
    let padding = "x".repeat(CHUNK_BYTES);
    for source in [
        format!("- {padding}\n  ## Heading\n  continuation\n"),
        format!("{padding}\n##\x0cstill prose\ncontinuation\n"),
        format!("$$${padding}$$$\ncontinuation\n"),
        format!("~~~text\n{padding}\n~~~\u{a0}\ncontinuation\n"),
    ] {
        let raw = AppendTail::from(source);
        let parts = StreamingMarkdown::default().update(&raw);
        assert_eq!(parts.iter().count(), 1);
        assert_eq!(parts.tail.source.as_str(), &*raw);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_retains_split_display_closers_and_list_boundaries() {
    let source = format!("\\[\n{}\n\\]", "x".repeat(CHUNK_BYTES));
    let mut raw = AppendTail::default();
    let mut stream = StreamingMarkdown::default();
    for delta in [&source[..source.len() - 1], "]", "\n", "next\n"] {
        raw.push_str(delta);
        stream.update(&raw);
    }
    assert_eq!(stream.offset, source.len() + 1);

    for source in ["* *", "* **bold", "$2[x$", "$2<y$"] {
        let mut raw = AppendTail::default();
        let mut stream = StreamingMarkdown::default();
        for ch in source.chars() {
            raw.push_str(ch.encode_utf8(&mut [0; 4]));
            stream.update(&raw);
        }
        assert_eq!(
            stream.update(&raw).tail.source.as_str(),
            stabilize_streaming_markdown(source)
        );
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_seams_keep_closed_blocks_and_advance_past_literals() {
    let samples = [
        "~~~text\n\nNever cut inside code.\n\n~~~\n\n",
        "~~~text\n> ~~~\n\nNever cut after a quoted-looking closer.\n\n~~~\n\n",
        "$$\n\nNever cut inside display math.\n\n$$\n\n",
        "\\[\n\nNever cut inside display math.\n\n\\]\n\n",
        "- first\n\n  Never cut inside a list.\n\n- second\n\n",
        "| heading |\n| --- |\n| Never cut inside a table. |\n\n",
        "<!--\n\nNever cut inside an HTML comment.\n\n-->\n\n",
        "[label](https://x) $$\n\nNever cut inside display math.\n\n$$\n\n",
        "> ~~~text\n>\n> Never cut inside quoted code.\n>\n> ~~~\n\n",
        "- ~~~text\n\n  Never cut inside list code.\n\n  ~~~\n\n",
    ];
    for construct in samples {
        let padding = format!("{}\n\n", "a".repeat(CHUNK_BYTES - 30));
        let content = format!("{padding}{construct}Next paragraph.\n");
        let mut raw = AppendTail::default();
        let mut streaming = StreamingMarkdown::default();
        for line in content.split_inclusive('\n') {
            raw.push_str(line);
            let parts = streaming.update(&raw);
            for part in parts.iter().skip(1) {
                assert!(
                    part.offset >= padding.len() + construct.len(),
                    "{construct:?}"
                );
            }
        }
        assert_eq!(streaming.offset, padding.len() + construct.len());
    }

    for section in [
        "# Heading\n\n",
        "| one |\n| --- |\n| a |\n\n",
        "~~~text\n\nRepeated code block.\n~~~\n\n",
        "$$E=mc^2$$\n\n",
        "$$\nE = mc^2\n\n+ 1\n$$\n\n",
        "\\[\nE = mc^2\n\\]\n\n",
        "$x$\n\n",
        "**text**\n\n",
    ] {
        let raw = AppendTail::from(format!(
            concat!(
                "<https://example.org>\n\nInline `$$ and \\[` literal.\n\n",
                "[label](https://x) $$x$$\n\n[$$](https://x)\n\n{}",
            ),
            section.repeat(CHUNK_BYTES / section.len() + 8),
        ));
        let parts = StreamingMarkdown::default().update(&raw);
        assert!(parts.prefix.is_some(), "{section:?}");
        assert_eq!(
            parts.iter().map(|p| p.source.as_str()).collect::<String>(),
            &*raw,
        );
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_reuses_prefix_and_rejects_replaced_sources() {
    let mut block = Block {
        tail: MIXED_MARKDOWN.repeat(64).into(),
        ..Block::default()
    };
    let first = block.markdown_parts();
    let theme = Theme::new(ThemeMode::Dark);
    let style = (theme.ui().text_primary, 1f32.to_bits());
    let mut cache = MathCache {
        style: Some(style),
        ..MathCache::default()
    };
    cache.remember(
        0,
        TurnPlan::scan(vec![(0, false, first)], style, theme, None),
    );
    let previous = cache.plans.peek(&0).unwrap().clone();
    let first = block.markdown_parts();
    let prefix = first.prefix.as_ref().unwrap();

    block.tail.push_str("Partial [link](file:///C:/a");
    let second = block.markdown_parts();
    assert!(Arc::ptr_eq(prefix, second.prefix.as_ref().unwrap()));
    assert!(second.tail.source.ends_with("(#streaming-pending)"));
    let updated = TurnPlan::scan(
        vec![(0, false, second)],
        style,
        theme,
        Some(previous.clone()),
    );
    for part in prefix.iter() {
        let key = (0, part.offset);
        assert!(Arc::ptr_eq(
            &previous.segments[&key],
            &updated.segments[&key]
        ));
    }
    assert!(!updated.matches(
        &[(0, false, block.markdown_parts())],
        (style.0, 2f32.to_bits())
    ));
    cache.remember(0, updated);

    // Same length, different prefix, then a shorter replacement and finish.
    let len = block.tail.len();
    block.tail = "z".repeat(len).into();
    let replaced = block.markdown_parts();
    assert!(replaced.prefix.is_none());
    assert!(cache.part_plan(0, 0, &replaced.tail).is_none());
    block.tail = "ok".to_owned().into();
    let short = block.markdown_parts();
    let plan = TurnPlan::scan(vec![(0, false, short)], style, theme, None);
    assert!(plan.matches(&[(0, false, block.markdown_parts())], style));
    block.finish();
    let frozen = block.markdown_parts();
    assert!(frozen.prefix.is_none());
    assert_eq!(frozen.tail.source, "ok");
    assert!(!plan.matches(&[(0, false, frozen)], style));
    block.adopt_frozen(SharedString::default());
    assert!(block.markdown_parts().tail.source.is_empty());
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_worker_prefix_matches_clean_scan() {
    let theme = Theme::new(ThemeMode::Dark);
    let style = (theme.ui().text_primary, 1f32.to_bits());
    let mut block = Block::default();
    let mut old = None;
    let mixed = MIXED_MARKDOWN.repeat(3);
    let code = gpui_base::text::CodeBlock::from_code(
        "def greet():\n    return '世界'\n\nStill fenced.",
        Some("python"),
    );
    for delta in mixed.split_inclusive('\n').chain([
        "\nReference [$a$][id].\n\n",
        "A separate paragraph.\n\n",
        "[id]: https://example.org\n",
        "\nLater [$b$][id].\n",
    ]) {
        block.tail.push_str(delta);
        let part = block.markdown_parts().tail;
        let mut fresh = scan_part(&part, style, theme, old.as_ref());
        fresh.lineage = part.lineage;
        let clean = scan(part.source.clone(), style, theme, Default::default());
        assert_eq!(fresh.markup, clean.markup, "{delta:?}");
        assert_eq!(*fresh.formulas, *clean.formulas, "{delta:?}");
        assert_eq!(
            fresh.highlighter.as_ref().map(|highlight| highlight(&code)),
            clean.highlighter.as_ref().map(|highlight| highlight(&code)),
            "{delta:?}"
        );
        if delta.starts_with("[id]") {
            assert!(fresh.parsed_prefix.is_none());
        }
        if delta == "A separate paragraph.\n\n" {
            assert!(fresh.parsed_prefix.is_some());
        }
        old = Some(fresh);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
#[ignore = "run optimized with --ignored --nocapture"]
fn streaming_markdown_mixed_append_benchmark() {
    let theme = Theme::new(ThemeMode::Dark);
    let style = (theme.ui().text_primary, 1f32.to_bits());
    let plain = "More ordinary words flow through the same paragraph as text arrives. ";
    for (label, leading, unit) in [
        ("mixed Markdown", "", MIXED_MARKDOWN),
        (
            "consecutive fences",
            "",
            "~~~python\nprint('Streaming')\n~~~\n",
        ),
        (
            "consecutive ATX headings",
            "",
            "## Heading with ordinary text\n",
        ),
        ("plain paragraph", "", plain),
        ("plain paragraph with leading spaces", "  ", plain),
        ("plain paragraph with leading em dash", "—", plain),
    ] {
        let deltas: Vec<_> = unit.split_inclusive('\n').collect();
        let repetitions = (3 * CHUNK_BYTES).div_ceil(unit.len());
        let iterations = repetitions * deltas.len();
        let incoming = repetitions * unit.len();
        for mib in [2, 4] {
            // Build the initial plans and reserve raw append space before timing.
            let bytes = mib * 1024 * 1024 - leading.len();
            let mut seed = String::with_capacity(bytes + leading.len() + incoming);
            seed.push_str(leading);
            for _ in 0..bytes / unit.len() {
                seed.push_str(unit);
            }
            let remainder = bytes % unit.len();
            if let Some(newline) = unit.find('\n') {
                // Pad the first line so the seed ends at a complete block.
                seed.insert_str(newline, &" ".repeat(remainder));
            } else {
                seed.push_str(&unit[..remainder]);
            }
            let mut block = Block {
                tail: seed.into(),
                ..Block::default()
            };
            let initial = block.markdown_parts();
            let archived = initial.iter().count() - 1;
            let mut previous = Arc::new(TurnPlan::scan(
                vec![(0, false, initial)],
                style,
                theme,
                None,
            ));
            let mut ui = Vec::with_capacity(iterations);
            let mut scan = Vec::with_capacity(iterations);
            let mut snapshot = Vec::with_capacity(iterations);
            let mut worker = Vec::with_capacity(iterations);
            let mut total = Vec::with_capacity(iterations);
            for delta in deltas.iter().cycle().take(iterations) {
                let start = Instant::now();
                block.tail.push_str(delta);
                let sources = vec![(0, false, block.markdown_parts())];
                let unchanged = previous.matches(&sources, style);
                let prepared = Instant::now();
                if !unchanged {
                    previous = Arc::new(TurnPlan::scan(sources, style, theme, Some(previous)));
                }
                let finished = Instant::now();
                std::hint::black_box(&previous);
                let markdown = block.markdown.borrow();
                scan.push(markdown.update_scan_time);
                snapshot.push(markdown.update_snapshot_time);
                ui.push(prepared - start);
                if !unchanged {
                    worker.push(finished - prepared);
                }
                total.push(finished - start);
            }
            let final_archived = block.markdown_parts().iter().count() - 1;
            if unit.contains('\n') {
                assert!(final_archived >= archived + 2, "{label}");
            } else {
                assert_eq!(final_archived, 0, "{label}");
            }
            eprintln!(
                "{label}, {mib} MiB, {archived} → {final_archived} archived parts + 1 active, \
                 {iterations} deltas ({incoming} bytes)"
            );
            for (stage, samples) in [
                ("scanner/stabilization", &mut scan),
                ("SharedString snapshots", &mut snapshot),
                ("UI preparation", &mut ui),
                ("worker", &mut worker),
                ("including worker", &mut total),
            ] {
                samples.sort_unstable();
                let count = samples.len();
                let micros = |time: Duration| time.as_secs_f64() * 1_000_000.0;
                let mean = micros(samples.iter().sum()) / count as f64;
                let median = (micros(samples[(count - 1) / 2]) + micros(samples[count / 2])) / 2.0;
                let p95 = micros(samples[(count * 95).div_ceil(100) - 1]);
                let max = micros(samples[count - 1]);
                eprintln!(
                    "{stage} ({count}): mean {mean:.2}, median {median:.2}, \
                     p95 {p95:.2}, max {max:.2} µs"
                );
            }
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_keeps_long_plain_paragraph_as_one_part() {
    for leading in ["", "  ", "—"] {
        let source = format!("{leading}{}", "a".repeat(4103 - leading.len()));
        let mut block = Block::default();
        for delta in source.as_bytes().chunks(1024) {
            block.tail.push_str(std::str::from_utf8(delta).unwrap());
            let parts = block.markdown_parts();
            assert_eq!(parts.iter().count(), 1, "{leading:?}");
            assert_eq!(parts.tail.source.as_str(), &*block.tail);
        }
        block.finish();
        let parts = block.markdown_parts();
        assert_eq!(parts.iter().count(), 1, "{leading:?}");
        assert_eq!(parts.tail.source.as_str(), source);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_promotes_adjacent_closed_blocks() {
    let padding = "x".repeat(CHUNK_BYTES);
    let fence = format!("~~~text\n{padding}\n\nStill code.\n~~~\n");
    let display = format!("$$\n{padding}\n\n+ 1\n$$\n");
    for section in ["## Heading\n", &fence, &display] {
        let content = section.repeat((2 * CHUNK_BYTES).div_ceil(section.len()) + 2);
        let mut block = Block::default();
        for delta in content.split_inclusive('\n') {
            block.tail.push_str(delta);
            let parts = block.markdown_parts();
            for part in parts.prefix.iter().flat_map(|prefix| prefix.iter()) {
                let end = part.offset + part.source.len();
                assert_eq!(part.offset % section.len(), 0);
                assert_eq!(end % section.len(), 0);
                assert_eq!(part.source.as_str(), &block.tail[part.offset..end]);
            }
            assert_eq!(parts.tail.offset % section.len(), 0);
        }
        assert!(block.markdown_parts().iter().count() >= 3);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn streaming_markdown_repairs_split_inline_delimiters_in_long_paragraph() {
    for (open, close, repaired) in [
        ("$x + 1", "$", "x + 1"),
        (
            "[label](https://example.org",
            ")",
            "[label](#streaming-pending)",
        ),
        ("**bold", "**", "**bold**"),
        ("``literal `code", "``", "``literal `code``"),
    ] {
        let base = format!("  —{} ", "a".repeat(CHUNK_BYTES));
        let mut block = Block::default();
        block.tail.push_str(&base);
        for part in [open, close] {
            for byte in part.as_bytes() {
                block
                    .tail
                    .push_str(std::str::from_utf8(std::slice::from_ref(byte)).unwrap());
                assert_eq!(block.markdown_parts().iter().count(), 1, "{part:?}");
            }
            let expected = if part == open {
                format!("{base}{repaired}")
            } else {
                format!("{base}{open}{close}")
            };
            assert_eq!(block.markdown_parts().tail.source.as_str(), expected);
        }
    }
}

const LIMIT: usize = 192;
// Plans are requested by the virtual list, so visiting a turn promotes
// its markup and all of its fences together.
const MAX_PLANS: usize = 64;
const MAX_TURN_HIGHLIGHT_BYTES: usize = highlight::MAX_HIGHLIGHT_CACHE_BYTES / 8;
pub(in crate::shell) struct MathCache {
    pub(super) compiler: Arc<Mutex<MathSnippetCompiler>>,
    rendered: LruCache<Arc<MathSnippetKey>, RenderedMathSnippet>,
    plans: LruCache<usize, Arc<TurnPlan>>,
    style: Option<(u32, u32)>,
    highlight_bytes: usize,
    scanning: HashSet<usize>,
    epoch: u64,
    visible: HashSet<Arc<MathSnippetKey>>,
    compiling: bool,
    last_scroll: ListOffset,
    // Suppress retries only for one uninterrupted appearance on screen.
    unsupported: HashSet<Arc<MathSnippetKey>>,
}
impl Default for MathCache {
    fn default() -> Self {
        Self {
            last_scroll: Default::default(),
            compiler: Default::default(),
            rendered: LruCache::new(NonZeroUsize::new(LIMIT).expect("non-zero cache capacity")),
            plans: LruCache::new(NonZeroUsize::new(MAX_PLANS).expect("non-zero plan capacity")),
            style: None,
            highlight_bytes: 0,
            scanning: Default::default(),
            epoch: 0,
            visible: Default::default(),
            compiling: false,
            unsupported: Default::default(),
        }
    }
}
struct Plan {
    fences: highlight::Fences,
    highlighter: Option<highlight::Highlighter>,
    source: SharedString,
    lineage: Option<u64>,
    markup: SharedString,
    stable_prefix: Option<(usize, usize)>,
    parsed_prefix: Option<ParsedPrefix>,
    formulas: Arc<Vec<(Arc<MathSnippetKey>, String)>>,
}

#[derive(Clone, Default)]
struct ParsedPrefix {
    end: usize,
    ranges: Arc<Vec<Range<usize>>>,
    fences: highlight::Fences,
}
struct TurnPlan {
    style: (u32, u32),
    highlight_bytes: usize,
    segments: HashMap<(usize, usize), Arc<Plan>>,
}
fn code_ranges(
    node: &Node,
    out: &mut Vec<Range<usize>>,
    fences: &mut highlight::Fences,
    previous: &highlight::Fences,
    theme: Theme,
) -> bool {
    if let Node::Code(code) = node
        && let Some(lang) = code.lang.as_deref()
    {
        fences.add(previous, lang, &code.value, *theme.syntax());
    }
    if matches!(
        node,
        Node::Code(_)
            | Node::InlineCode(_)
            | Node::Link(_)
            | Node::LinkReference(_)
            | Node::Image(_)
            | Node::ImageReference(_)
            | Node::Definition(_)
    ) {
        if let Some(pos) = node.position() {
            out.push(pos.start.offset..pos.end.offset)
        }
        matches!(node, Node::Definition(_))
    } else if let Some(children) = node.children() {
        // Visit every child even when an earlier one contained a definition.
        children.iter().fold(false, |definition, child| {
            definition | code_ranges(child, out, fences, previous, theme)
        })
    } else {
        false
    }
}

fn parse_code(
    source: &str,
    offset: usize,
    ranges: &mut Vec<Range<usize>>,
    fences: &mut highlight::Fences,
    previous: &highlight::Fences,
    theme: Theme,
) -> bool {
    let Ok(tree) = markdown::to_mdast(source, &markdown::ParseOptions::gfm()) else {
        return true;
    };
    let first = ranges.len();
    let definition = code_ranges(&tree, ranges, fences, previous, theme);
    for range in &mut ranges[first..] {
        range.start += offset;
        range.end += offset;
    }
    definition
}

fn scan(
    source: SharedString,
    style: (u32, u32),
    theme: Theme,
    previous: highlight::Fences,
) -> Plan {
    let mut fences = highlight::Fences::default();
    let mut ranges = Vec::new();
    parse_code(&source, 0, &mut ranges, &mut fences, &previous, theme);
    scan_math(source, style, ranges, fences)
}

fn scan_part(part: &MarkdownPart, style: (u32, u32), theme: Theme, old: Option<&Plan>) -> Plan {
    if part.plain {
        return Plan {
            fences: Default::default(),
            highlighter: None,
            source: part.source.clone(),
            lineage: part.lineage,
            markup: SharedString::default(),
            stable_prefix: None,
            parsed_prefix: None,
            formulas: Arc::default(),
        };
    }
    let previous = old.map(|plan| plan.fences.clone()).unwrap_or_default();
    let old_prefix = old
        .filter(|plan| plan.lineage == part.lineage)
        .and_then(|plan| plan.parsed_prefix.as_ref())
        .filter(|prefix| prefix.end <= part.stable);
    if part.stable == 0 || (part.stable == part.source.len() && old_prefix.is_none()) {
        return scan(part.source.clone(), style, theme, previous);
    }
    let mut prefix = old_prefix.cloned().unwrap_or_default();
    if prefix.end < part.stable {
        let has_definition = parse_code(
            &part.source[prefix.end..part.stable],
            prefix.end,
            Arc::make_mut(&mut prefix.ranges),
            &mut prefix.fences,
            &previous,
            theme,
        );
        if has_definition {
            return scan(part.source.clone(), style, theme, previous);
        }
        prefix.end = part.stable;
    }
    let mut ranges = prefix.ranges.as_ref().clone();
    let mut fences = prefix.fences.clone();
    if prefix.end < part.source.len()
        && parse_code(
            &part.source[prefix.end..],
            prefix.end,
            &mut ranges,
            &mut fences,
            &previous,
            theme,
        )
    {
        // Definitions can change reference parsing on both sides of a seam.
        return scan(part.source.clone(), style, theme, previous);
    }
    let mut plan = scan_math(part.source.clone(), style, ranges, fences);
    if prefix.end < part.source.len() {
        plan.parsed_prefix = Some(prefix);
    }
    plan
}

fn scan_math(
    source: SharedString,
    style: (u32, u32),
    ranges: Vec<Range<usize>>,
    fences: highlight::Fences,
) -> Plan {
    use std::fmt::Write;
    let mut spans = ranges.into_iter().peekable();
    let mut formulas = vec![];
    let mut markup = String::new();
    let mut i = 0;
    let mut start = 0;
    let mut no_dollar_close_before = [0; 2];
    while i < source.len() {
        if let Some(range) = spans.peek()
            && range.start <= i
        {
            i = i.max(range.end);
            spans.next();
            continue;
        }
        let range_end = spans.peek().map_or(source.len(), |r| r.start);
        let rest = &source[i..range_end];
        let Some((open, close)) = [("$$", "$$"), (r"\[", r"\]"), (r"\(", r"\)"), ("$", "$")]
            .into_iter()
            .find(|(open, _)| rest.starts_with(open))
        else {
            i += if rest.starts_with('\\') {
                rest.chars().take(2).map(char::len_utf8).sum()
            } else {
                rest.chars().next().map_or(1, char::len_utf8)
            };
            continue;
        };
        let body = &rest[open.len()..];
        let close_at = if open.starts_with('$') {
            if !dollar_can_open(body, open.len()) {
                i += open.len() + body.bytes().take_while(|&byte| byte == b'$').count();
                continue;
            }
            let body_start = i + open.len();
            dollar_close(
                &source,
                body_start,
                range_end,
                open.len(),
                &mut no_dollar_close_before,
            )
            .map(|offset| offset - body_start)
        } else {
            body.match_indices(close)
                .find(|(j, _)| {
                    body.as_bytes()[..*j]
                        .iter()
                        .rev()
                        .take_while(|b| **b == b'\\')
                        .count()
                        % 2
                        == 0
                })
                .map(|(offset, _)| offset)
        };
        let Some(end) = close_at else {
            i += open.len();
            continue;
        };
        let expr = body[..end].trim();
        let display = matches!(open, "$$" | r"\[");
        if expr.is_empty() || (!display && expr.contains('\n')) {
            i += open.len();
            continue;
        }
        let dialect = if open.starts_with('$')
            && (expr.starts_with("typst:")
                || ["frac(", "sqrt(", "mat(", "vec(", "root(", "cases("]
                    .iter()
                    .any(|s| expr.contains(s)))
        {
            MathDialect::Typst
        } else {
            MathDialect::Latex
        };
        let key = MathSnippetKey {
            dialect,
            source: expr
                .strip_prefix("typst:")
                .unwrap_or(expr)
                .trim()
                .to_owned(),
            display,
            font_size_q: 13 * 64,
            fg_rgb: style.0,
            scale_bits: style.1,
        };
        markup.push_str(&source[start..i]);
        let pad = if display { "\n\n" } else { "" };
        let _ = write!(markup, "{pad}[@](snippet:{}){pad}", formulas.len());
        start = i + open.len() + end + close.len();
        formulas.push((Arc::new(key), source[i..start].to_string()));
        i = start;
    }
    // A complete paragraph after the last replacement lets us retain its
    // formulas even when the active paragraph's synthetic suffix changes.
    let stable_prefix = if formulas.is_empty() {
        None
    } else {
        source[start..]
            .find("\n\n")
            .map(|offset| (start + offset + 2, markup.len() + offset + 2))
    };
    if !formulas.is_empty() {
        markup.push_str(&source[start..]);
    }
    Plan {
        highlighter: fences.callback(),
        fences,
        source,
        lineage: None,
        markup: markup.into(),
        stable_prefix,
        parsed_prefix: None,
        formulas: Arc::new(formulas),
    }
}
impl TurnPlan {
    fn matches(&self, sources: &[(usize, bool, MarkdownParts)], style: (u32, u32)) -> bool {
        if self.style != style {
            return false;
        }
        let mut count = 0;
        for (segment, _, parts) in sources {
            let tail = &parts.tail;
            count += 1 + parts.prefix.as_ref().map_or(0, |prefix| prefix.len());
            // The tail's lineage and offset identify the immutable prefix.
            if !self
                .segments
                .get(&(*segment, tail.offset))
                .is_some_and(|plan| plan.matches(tail))
            {
                return false;
            }
        }
        count == self.segments.len()
    }

    fn scan(
        sources: Vec<(usize, bool, MarkdownParts)>,
        style: (u32, u32),
        theme: Theme,
        previous: Option<Arc<Self>>,
    ) -> Self {
        let mut highlight_bytes = 0;
        let mut segments = HashMap::new();
        // Give the mutable, most recent part budget before archived fences
        // consume it. This also bounds the active prefix's retained syntax.
        for (index, reasoning, parts) in sources.into_iter().rev() {
            let part_style = (
                if reasoning {
                    theme.ui().text_secondary
                } else {
                    style.0
                },
                style.1,
            );
            for part in
                std::iter::once(&parts.tail).chain(parts.prefix.iter().flat_map(|p| p.iter()))
            {
                let key = (index, part.offset);
                let prior = previous
                    .as_ref()
                    .filter(|plan| plan.style.0 == style.0)
                    .and_then(|plan| plan.segments.get(&key));
                let remaining = MAX_TURN_HIGHLIGHT_BYTES - highlight_bytes;
                let plan = if let Some(old) = prior
                    && previous.as_ref().is_some_and(|plan| plan.style == style)
                    && old.matches(part)
                    && (part.stable < part.source.len() || old.parsed_prefix.is_none())
                    && old.retained_bytes() <= remaining
                {
                    old.clone()
                } else {
                    let mut plan = scan_part(part, part_style, theme, prior.map(AsRef::as_ref));
                    plan.lineage = part.lineage;
                    if plan.retained_bytes() > remaining {
                        plan.parsed_prefix = None;
                    }
                    if plan.fences.bytes > remaining {
                        plan.fences = Default::default();
                        plan.highlighter = None;
                    }
                    Arc::new(plan)
                };
                highlight_bytes += plan.retained_bytes();
                segments.insert(key, plan);
            }
        }
        Self {
            style,
            highlight_bytes,
            segments,
        }
    }
}
impl Plan {
    fn retained_bytes(&self) -> usize {
        self.fences.bytes
            + self.parsed_prefix.as_ref().map_or(0, |prefix| {
                // The combined map can share its spans with the prefix map.
                // Charge both to stay within budget even after copy-on-write.
                prefix.fences.bytes + prefix.ranges.capacity() * size_of::<Range<usize>>()
            })
    }

    fn matches(&self, part: &MarkdownPart) -> bool {
        self.lineage == part.lineage && self.source == part.source
    }
}

impl MathCache {
    fn remember(&mut self, i: usize, plan: TurnPlan) {
        self.highlight_bytes += plan.highlight_bytes;
        if let Some((_, old)) = self.plans.push(i, Arc::new(plan)) {
            self.highlight_bytes -= old.highlight_bytes;
        }
        while self.highlight_bytes > highlight::MAX_HIGHLIGHT_CACHE_BYTES {
            let Some((_, old)) = self.plans.pop_lru() else {
                break;
            };
            self.highlight_bytes -= old.highlight_bytes;
        }
    }
    pub(super) fn clear(&mut self, w: &mut Window, cx: &mut App) {
        self.retire(Some(w), cx)
    }
    pub(in crate::shell) fn retire(&mut self, mut w: Option<&mut Window>, cx: &mut App) {
        while let Some((_, snippet)) = self.rendered.pop_lru() {
            snippet.retire(w.as_deref_mut(), cx)
        }
        self.plans.clear();
        self.style = None;
        self.highlight_bytes = 0;
        self.cancel_pending();
    }
    pub(super) fn cancel_pending(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.scanning.clear();
        self.visible.clear();
        self.unsupported.clear();
        self.compiling = false;
    }
    #[cfg(test)]
    fn plan(&self, i: usize, segment: usize) -> Option<&Plan> {
        Some(self.plans.peek(&i)?.segments.get(&(segment, 0))?.as_ref())
    }
    #[cfg(test)]
    fn highlighter(&self, i: usize, segment: usize) -> Option<highlight::Highlighter> {
        self.plan(i, segment)?.highlighter.clone()
    }
    fn part_plan(&self, i: usize, segment: usize, part: &MarkdownPart) -> Option<&Plan> {
        if part.plain {
            return None;
        }
        let turn = self.plans.peek(&i)?;
        if self.style != Some(turn.style) {
            return None;
        }
        let plan = turn.segments.get(&(segment, part.offset))?;
        (plan.matches(part) || (part.lineage.is_some() && plan.lineage == part.lineage))
            .then_some(plan)
    }

    pub(super) fn part_highlighter(
        &self,
        i: usize,
        segment: usize,
        part: &MarkdownPart,
    ) -> Option<highlight::Highlighter> {
        self.part_plan(i, segment, part)?.highlighter.clone()
    }

    pub(super) fn extensions(
        &self,
        i: usize,
        segment: usize,
        part: &MarkdownPart,
        weak: WeakEntity<Workbench>,
        ext: MarkdownExtensions,
    ) -> (SharedString, MarkdownExtensions) {
        let source = &part.source;
        let Some(plan) = self.part_plan(i, segment, part) else {
            return (source.clone(), ext);
        };
        if plan.formulas.is_empty() {
            return (source.clone(), ext);
        }
        // Validate the actual display prefix before applying positions from
        // the worker. A repaired suffix can disappear or shrink at any delta.
        let markup = if plan.matches(part) {
            plan.markup.clone()
        } else if let Some(suffix) = source.strip_prefix(plan.source.as_str())
            // Completing a link can hide a previously visible formula in its label.
            && !(plan.source.ends_with(']') && suffix.starts_with(['(', '[']))
        {
            format!("{}{suffix}", plan.markup).into()
        } else if let Some((raw_end, markup_end)) = plan.stable_prefix
            && let Some(suffix) = source.strip_prefix(&plan.source[..raw_end])
        {
            format!("{}{suffix}", &plan.markup[..markup_end]).into()
        } else {
            return (source.clone(), ext);
        };
        let plugin = |block| MathRun {
            block,
            weak: weak.clone(),
            formulas: plan.formulas.clone(),
        };
        (markup, ext.plugin(plugin(false)).plugin(plugin(true)))
    }
}
impl Workbench {
    // The variable-height list asks only for visible turns plus its overdraw.
    // Coalesce delta bursts independently per turn, never walk the transcript.
    pub(super) fn prepare_math(&mut self, i: usize, w: &Window, cx: &mut Cx) {
        let style = (self.ui().text_primary, w.scale_factor().to_bits());
        let chat = &mut self.assistant.chat;
        let Some(m) = chat.messages.get(i) else {
            return;
        };
        let c = &mut chat.math;
        c.style = Some(style);
        if c.scanning.contains(&i) {
            return;
        }
        let sources: Vec<_> = m
            .segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| match segment {
                TurnSegment::Prose(block) => Some((index, false, block.markdown_parts())),
                TurnSegment::Reasoning {
                    text,
                    expanded: true,
                    ..
                } => Some((index, true, text.markdown_parts())),
                _ => None,
            })
            .collect();
        let previous = c.plans.get(&i).cloned();
        if sources.is_empty()
            || previous
                .as_ref()
                .is_some_and(|plan| plan.matches(&sources, style))
        {
            return;
        }
        c.scanning.insert(i);
        let epoch = c.epoch;
        let theme = self.theme;
        let generation = self.live.generation;
        work(
            w,
            cx,
            move || TurnPlan::scan(sources, style, theme, previous),
            move |s, plan, w, cx| {
                if s.live.generation == generation && s.assistant.chat.math.epoch == epoch {
                    let c = &mut s.assistant.chat.math;
                    c.scanning.remove(&i);
                    c.remember(i, plan);
                    // Compare the finished scan with the latest tail and style.
                    // prepare_math is idempotent when no delta arrived.
                    s.prepare_math(i, w, cx);
                    s.notify_assistant(cx);
                }
            },
        );
    }
    // Batch only painted, clipped-in formulas. An evicted key is demanded again
    // on scroll-back; malformed input cannot spin a perpetual redraw loop.
    fn compile_visible(&mut self, w: &Window, cx: &mut Cx) {
        let offset = self.assistant.chat.scroll.logical_scroll_top();
        let c = &mut self.assistant.chat.math;
        if offset != c.last_scroll {
            c.unsupported.clear();
            c.last_scroll = offset;
        }
        if c.compiling {
            return;
        }
        c.unsupported.retain(|key| c.visible.contains(key));
        let missing: Vec<_> = c
            .visible
            .drain()
            .filter(|key| !c.rendered.promote(key) && !c.unsupported.contains(key))
            .collect();
        if missing.is_empty() {
            return;
        }
        let generation = self.live.generation;
        let epoch = c.epoch;
        c.compiling = true;
        let compiler = c.compiler.clone();
        work(
            w,
            cx,
            move || {
                let mut compiler = compiler.lock().unwrap_or_else(|e| e.into_inner());
                missing
                    .into_iter()
                    .map(|key| {
                        let result = compiler.compile_snippet(&key);
                        (key, result)
                    })
                    .collect::<Vec<_>>()
            },
            move |s, batch, w, cx| {
                if generation != s.live.generation || epoch != s.assistant.chat.math.epoch {
                    for snippet in batch.into_iter().filter_map(|(_, v)| v) {
                        snippet.retire(Some(w), cx)
                    }
                    return;
                }
                let c = &mut s.assistant.chat.math;
                c.compiling = false;
                for (key, result) in batch {
                    if let Some(v) = result {
                        if let Some((_, evicted)) = c.rendered.push(key, v) {
                            evicted.retire(Some(w), cx)
                        }
                    } else {
                        c.unsupported.insert(key);
                    }
                }
                if !c.visible.is_empty() {
                    s.compile_visible(w, cx);
                }
                s.notify_assistant(cx);
            },
        );
    }
}
struct MathRun {
    block: bool,
    weak: WeakEntity<Workbench>,
    formulas: Arc<Vec<(Arc<MathSnippetKey>, String)>>,
}
impl MarkdownPlugin for MathRun {
    fn is_block(&self) -> bool {
        self.block
    }
    fn name(&self) -> &str {
        if self.block {
            "display-math"
        } else {
            "inline-math"
        }
    }
    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let link = match node {
            Node::Paragraph(p) if self.block && p.children.len() == 1 => p.children.first()?,
            _ if !self.block => node,
            _ => return None,
        };
        let Node::Link(link) = link else { return None };
        let i = link.url.strip_prefix("snippet:")?.parse::<usize>().ok()?;
        let (key, raw) = self.formulas.get(i)?;
        (key.display == self.block).then(|| {
            MarkdownNode::new(self.name().to_owned(), i)
                .text(raw.clone())
                .markdown(raw.clone())
        })
    }
    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(shell) = self.weak.upgrade() else {
            return div().into_any_element();
        };
        let s = shell.read(cx);
        let cache = &s.assistant.chat.math;
        let i = node.data::<usize>().copied().unwrap_or_default();
        let body = if let Some(snippet) = self
            .formulas
            .get(i)
            .and_then(|(key, _)| cache.rendered.peek(key))
        {
            div().child(
                div()
                    .debug_selector(move || format!("vector-formula-{i}"))
                    .child(snippet),
            )
        } else {
            div()
                .font_family("monospace")
                .child(node.as_text().to_owned())
        };
        let formulas = self.formulas.clone();
        let generation = s.live.generation;
        let weak = self.weak.clone();
        let body = body.relative().child(
            canvas(
                |_, _, _| (),
                move |b, _, w, cx| {
                    if !b.intersects(&w.content_mask().bounds) {
                        return;
                    }
                    let Some((key, _)) = formulas.get(i) else {
                        return;
                    };
                    let first = weak
                        .update(cx, |s, _| {
                            let c = &mut s.assistant.chat.math;
                            if s.live.generation != generation || c.visible.len() >= LIMIT {
                                return false;
                            }
                            let first = c.visible.is_empty();
                            c.visible.insert(key.clone());
                            first
                        })
                        .unwrap_or(false);
                    if first {
                        let weak = weak.clone();
                        w.defer(cx, move |w, cx| {
                            let _ = weak.update(cx, |s, cx| {
                                if s.live.generation == generation {
                                    s.compile_visible(w, cx)
                                }
                            });
                        });
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
        if !self.block {
            return body.px(px(prompt::INLINE_GAP)).into_any_element();
        }
        row()
            .w_full()
            .group("math")
            .my(px(8.))
            .p(px(6.))
            .relative()
            .child(
                row()
                    .id(("math-scroll", i))
                    .debug_selector(move || format!("math-viewport-{i}"))
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(
                        row().min_w_full().flex_shrink_0().child(
                            body.flex_shrink_0()
                                .whitespace_nowrap()
                                .mx_auto()
                                .debug_selector(move || format!("math-content-{i}")),
                        ),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .invisible()
                    .group_hover("math", |d| d.visible())
                    .child(CopyText {
                        label: s.t(K::CopySource),
                        ..s.chat_copy(format!("copy-math-{i}"), node.as_text().to_owned().into())
                    }),
            )
            .into_any_element()
    }
    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let (key, _) = self.formulas.get(*node.data::<usize>()?)?;
        let baseline = self
            .weak
            .upgrade()?
            .read(cx)
            .assistant
            .chat
            .math
            .rendered
            .peek(key)
            .map(RenderedMathSnippet::baseline);
        let el = InlineElement::new(self.render(node, w, cx));
        Some(if let Some(b) = baseline {
            // GPUI snaps the box height to device pixels. A fractional baseline
            // below that snapped edge makes TextView discard the entire element.
            el.with_baseline(w.pixel_snap(px(b)))
        } else {
            el
        })
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
impl MathCache {
    pub(super) fn assert_rendered(&self) {
        assert_eq!(self.rendered.len(), 3);
        assert!(self.unsupported.is_empty());
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
fn math_message(body: String) -> Message {
    let now = Instant::now();
    let mut message = Message::default();
    message.observe(SessionEvent::TextDelta(body), now);
    message.settle(now);
    message.completed = Some((Duration::ZERO, "10:00".into()));
    message
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn streaming_markdown_keeps_the_link_row_and_rejects_stale_math_markup() {
    use super::super::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("First\nSecond");
    let url = url::Url::from_file_path(dir.0.join("main.typ")).unwrap();
    let body = format!("$x + 1$\n\n[Open source]({url}");
    let now = Instant::now();
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(340.);
            s.settings.reduce = true;
            let mut message = Message::default();
            message.observe(SessionEvent::TextDelta(body.clone()), now);
            s.assistant.chat.messages.push(message);
            cx.notify();
        });
    });
    v.run_until_parked();
    let pending_bounds = v.debug_bounds("assistant-prose-0").unwrap();
    let formula_bounds = v.debug_bounds("vector-formula-0").unwrap();
    let link = point(
        pending_bounds.left() + px(12.),
        pending_bounds.bottom() - px(10.),
    );
    v.simulate_click(link, Default::default());
    v.run_until_parked();
    v.update(|_, cx| {
        assert!(
            shell
                .read(cx)
                .editor()
                .unwrap()
                .read(cx)
                .selected_text()
                .is_none_or(|(text, _)| text.is_empty())
        );
    });
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let chat = &mut s.assistant.chat;
            let plan = chat.math.plan(0, 0).unwrap();
            assert_eq!(plan.source, "$x + 1$\n\n[Open source](#streaming-pending)");
            assert_eq!(plan.formulas[0].1, "$x + 1$");
            let lineage = plan.lineage;
            let same_length =
                "界".repeat(plan.source.len() / 3) + &"x".repeat(plan.source.len() % 3);
            let split_utf8 = format!("{}界", "x".repeat(plan.source.len() - 1));
            assert!(!split_utf8.is_char_boundary(plan.source.len()));
            for source in [same_length, split_utf8] {
                let exact = SharedString::from(source);
                let (markup, _) = chat.math.extensions(
                    0,
                    0,
                    &MarkdownPart::frozen(exact.clone()),
                    cx.weak_entity(),
                    MarkdownExtensions::default(),
                );
                assert_eq!(markup, exact);
            }
            for source in [body.clone(), format!("{body}#L2)")] {
                let (markup, _) = chat.math.extensions(
                    0,
                    0,
                    &MarkdownPart {
                        offset: 0,
                        source: source.clone().into(),
                        lineage,
                        stable: 0,
                        plain: false,
                    },
                    cx.weak_entity(),
                    MarkdownExtensions::default(),
                );
                assert_eq!(markup, source.replacen("$x + 1$", "[@](snippet:0)", 1));
                assert!(!markup.contains(STREAMING_LINK));
            }
            chat.messages[0].observe(SessionEvent::TextDelta("#L2)".into()), now);
            cx.notify();
        });
    });
    v.run_until_parked();
    assert_eq!(v.debug_bounds("assistant-prose-0"), Some(pending_bounds));
    assert_eq!(v.debug_bounds("vector-formula-0"), Some(formula_bounds));
    v.simulate_click(link, Default::default());
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(
            s.editor().unwrap().read(cx).selected_text().unwrap().0,
            "Second"
        );
        let chat = &s.assistant.chat;
        let source = format!("{body}#L2)");
        assert_eq!(chat.messages[0].text.display(), source);
        let plan = chat.math.plan(0, 0).unwrap();
        assert_eq!(plan.source, source);
        assert!(!plan.markup.contains(STREAMING_LINK));
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn interleaved_prose_renders_independent_formula_and_fence_plans() {
    use super::super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            let mut message = Message::default();
            let now = Instant::now();
            for event in [
                SessionEvent::TextDelta("First $x + 1$\n\n~~~rust\nlet first = 1;\n~~~".into()),
                SessionEvent::ThinkingDelta("Check the second expression".into()),
                SessionEvent::TextDelta("Then $y + 2$\n\n~~~rust\nlet second = 2;\n~~~".into()),
            ] {
                message.observe(event, now);
            }
            message.settle(now);
            message.completed = Some((Duration::ZERO, "10:00".into()));
            s.assistant.chat.messages.push(message);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("assistant-prose-0").is_some());
    assert!(v.debug_bounds("worked-0-1").is_some());
    assert!(v.debug_bounds("assistant-prose-0-2").is_some());
    v.update(|_, cx| {
        let cache = &shell.read(cx).assistant.chat.math;
        assert_eq!(cache.plans.len(), 1);
        assert!(cache.plan(0, 1).is_none());
        for (index, expression, code) in [
            (0, "x + 1", "let first = 1;"),
            (2, "y + 2", "let second = 2;"),
        ] {
            let plan = cache.plan(0, index).unwrap();
            assert_eq!(plan.formulas.len(), 1);
            let key = &plan.formulas[0].0;
            assert_eq!(key.source, expression);
            assert!(cache.rendered.contains(key));
            let block = gpui_base::text::CodeBlock::from_code(code, Some("rust"));
            assert!(!cache.highlighter(0, index).unwrap()(&block).is_empty());
            assert!(cache.highlighter(0, 2 - index).unwrap()(&block).is_empty());
        }
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn narrow_maxwell_message_renders_every_inline_field() {
    use super::super::tests::{WORKFLOW, project_window};
    const MESSAGE: &str = r"以下是麦克斯韦方程组微分形式与行内公式检查：

$$
\nabla \cdot \mathbf{E} = \frac{\rho}{\varepsilon_0}, \qquad \nabla \times \mathbf{B} = \mu_0 \mathbf{J} + \mu_0 \varepsilon_0 \frac{\partial \mathbf{E}}{\partial t}
$$

真空光速满足 $c = (\mu_0 \varepsilon_0)^{-1/2}$，其中 $\mathbf{E}$ 为电场强度，$\mathbf{B}$ 为磁感应强度。";
    let _lane = WORKFLOW.lock();
    for scale in [1.25, 1.] {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let (_dir, app, mut v, shell) = project_window("Math");
            v.simulate_scale_factor_change(scale);
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.theme = Theme::new(mode);
                    typeditor_theme::sync_gpui_theme!(cx, &s.theme);
                    s.assistant.open = true;
                    s.settings.assistant_width = Some(340.);
                    s.assistant.chat.messages.push(math_message(MESSAGE.into()));
                    cx.notify();
                })
            });
            v.run_until_parked();
            let panel = v.debug_bounds("assistant-panel").unwrap();
            assert!((panel.size.width - px(340.)).abs() <= px(0.5));
            let painted = [
                "vector-formula-0",
                "vector-formula-1",
                "vector-formula-2",
                "vector-formula-3",
            ]
            .map(|id| v.debug_bounds(id).filter(|b| !b.is_empty()));
            v.update(|w, cx| {
                let s = shell.read(cx);
                let c = &s.assistant.chat.math;
                let plan = c.plan(0, 0).unwrap();
                assert_eq!(
                    c.plans.peek(&0).unwrap().style,
                    (s.ui().text_primary, scale.to_bits())
                );
                assert_eq!(plan.formulas.len(), painted.len());
                assert!(c.unsupported.is_empty(), "{:?}", c.unsupported);
                for ((key, raw), bounds) in plan.formulas.iter().zip(painted) {
                    let snippet = c.rendered.peek(key).expect("compiled");
                    assert_eq!(
                        bounds.map(|b| b.size.height),
                        Some(w.pixel_snap(px(snippet.height()))),
                        "{mode:?} {scale}x {raw}"
                    );
                }
            });
            app.quit();
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn streaming_scans_and_inflight_batches_converge_on_every_formula() {
    use super::super::tests::WORKFLOW;
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = assistant::test_window();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(600.);
            s.assistant.chat.messages.push(Message::default());
            let chunks = [
                r"$$\nabla \cdot \mathbf{E} = \rho / \varepsilon_0$$",
                "\n\n",
                r"$$\nabla \cdot \mathbf{B} = 0$$",
                "\n\n",
                r"$c = (\mu_0\varepsilon_0)^{-1/2}$",
                r" and $\mathbf{E}$",
                r" and $\mathbf{B}$",
            ];
            for chunk in chunks {
                s.assistant.chat.messages[0]
                    .observe(SessionEvent::TextDelta(chunk.into()), Instant::now());
                s.prepare_math(0, w, cx);
            }
            assert!(s.assistant.chat.math.scanning.contains(&0));
            cx.notify();
        })
    });
    v.run_until_parked();
    let parent = std::rc::Rc::new(std::cell::Cell::new(0));
    let child = std::rc::Rc::new(std::cell::Cell::new(0));
    let _subscriptions = v.update(|_, cx| {
        let view = shell.read(cx).assistant_view.clone();
        let parent = parent.clone();
        let child = child.clone();
        (
            cx.observe(&shell, move |_, _| parent.set(parent.get() + 1)),
            cx.observe(&view, move |_, _| child.set(child.get() + 1)),
        )
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let c = &mut s.assistant.chat.math;
            let formulas = c.plan(0, 0).unwrap().formulas.clone();
            assert_eq!(formulas.len(), 5);
            assert_eq!(
                c.plan(0, 0).unwrap().source.len(),
                s.assistant.chat.messages[0].text.display().len()
            );
            for (k, _) in formulas.iter() {
                let c = &mut s.assistant.chat.math;
                c.rendered
                    .pop(k)
                    .expect("compiled on first paint")
                    .retire(Some(w), cx);
                c.visible.insert(k.clone());
                s.compile_visible(w, cx);
            }
            assert!(s.assistant.chat.math.compiling);
            assert_eq!(s.assistant.chat.math.visible.len(), 4);
        })
    });
    v.run_until_parked();
    assert_eq!(parent.get(), 0);
    assert!(child.get() > 0);
    for id in [
        "vector-formula-0",
        "vector-formula-1",
        "vector-formula-2",
        "vector-formula-3",
        "vector-formula-4",
    ] {
        assert!(v.debug_bounds(id).is_some(), "{id}");
    }
    v.update(|_, cx| {
        let c = &shell.read(cx).assistant.chat.math;
        assert_eq!(c.rendered.len(), 5);
        assert!(c.visible.is_empty() && !c.compiling && c.scanning.is_empty());
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn visible_math_rehydrates_when_scrolling_across_capacity_dpi_and_theme() {
    use super::super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            for i in 0..30 {
                let source = (i * 10..i * 10 + 10)
                    .map(|j| format!("$x + {j}$"))
                    .collect::<Vec<_>>()
                    .join(" and ");
                s.assistant.chat.messages.push(math_message(source));
            }
            cx.notify();
        })
    });
    v.run_until_parked();
    for i in (0..30).chain([0, 29, 0]) {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.chat.scroll.scroll_to(ListOffset {
                    item_ix: i,
                    offset_in_item: px(0.),
                });
                cx.notify()
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let c = &shell.read(cx).assistant.chat.math;
            assert!(c.rendered.len() <= LIMIT);
            assert_eq!(c.plan(i, 0).unwrap().formulas.len(), 10);
            for (k, _) in c.plan(i, 0).unwrap().formulas.iter() {
                assert!(c.rendered.contains(k), "scroll to {i}, missing {k:?}");
            }
        });
    }
    for (scale, mode) in [
        (1.25, ThemeMode::Dark),
        (1.25, ThemeMode::Light),
        (2., ThemeMode::Light),
    ] {
        v.simulate_scale_factor_change(scale);
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.theme = Theme::new(mode);
                cx.notify()
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            let c = &s.assistant.chat.math;
            assert_eq!(
                c.plans.peek(&0).unwrap().style,
                (s.ui().text_primary, scale.to_bits())
            );
            assert!(
                c.plan(0, 0)
                    .unwrap()
                    .formulas
                    .iter()
                    .all(|(k, _)| c.rendered.contains(k))
            );
            assert!(c.rendered.len() <= LIMIT);
        });
    }
    app.quit();
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn python_fence_keeps_distinct_themed_spans() {
    let code = "def greet():\n    # note\n    return '世界', 42";
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let plan = scan(
            format!("~~~python\n{code}\n~~~").into(),
            (theme.ui().text_primary, 1f32.to_bits()),
            theme,
            Default::default(),
        );
        let block = gpui_base::text::CodeBlock::from_code(code, Some("python"));
        let spans = plan.highlighter.unwrap()(&block);
        let c = theme.syntax();
        for (token, color) in [
            ("def", c.keyword),
            ("greet", c.function),
            ("note", c.comment),
            ("世界", c.string),
            ("42", c.number),
        ] {
            let offset = code.find(token).unwrap();
            let style = spans
                .iter()
                .find(|(range, _)| range.contains(&offset))
                .unwrap()
                .1;
            assert_eq!(style.color, Some(rgb(color).into()), "{token}: {spans:?}");
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn plan_lru_accounts_replacement_and_evicts_by_fence_bytes() {
    let theme = Theme::new(ThemeMode::Dark);
    let mut cache = MathCache::default();
    let style = (theme.ui().text_primary, 1f32.to_bits());
    let code = "let x = 42;\n".repeat(96);
    let block =
        gpui_base::text::CodeBlock::from_code(format!("// 0\n{}", code.trim_end()), Some("rust"));
    let mut stale = None;
    for i in 0..32 {
        let source = format!("~~~rust\n// {i}\n{code}~~~");
        let plan = TurnPlan::scan(
            vec![(0, false, MarkdownParts::frozen(source.into()))],
            style,
            theme,
            None,
        );
        assert!(plan.highlight_bytes > 0 && plan.segments[&(0, 0)].markup.is_empty());
        cache.remember(i, plan);
        if i == 0 {
            stale = cache.highlighter(0, 0);
            assert!(!stale.as_ref().unwrap()(&block).is_empty());
        }
        assert!(cache.highlight_bytes <= highlight::MAX_HIGHLIGHT_CACHE_BYTES);
    }
    assert!(!cache.plans.contains(&0));
    assert!(stale.unwrap()(&block).is_empty());
    let previous = cache.highlight_bytes;
    let cost = cache.plans.peek(&31).unwrap().highlight_bytes;
    cache.remember(
        31,
        TurnPlan::scan(
            vec![(0, false, MarkdownParts::frozen("plain".into()))],
            style,
            theme,
            None,
        ),
    );
    assert_eq!(cache.highlight_bytes, previous - cost);
    assert!(cache.highlighter(31, 0).is_none());
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn revisiting_evicted_turn_regenerates_both_math_and_code() {
    use super::super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            for i in 0..MAX_PLANS + 8 {
                s.assistant.chat.messages.push(math_message(format!(
                    "$x + {i}$\n\n~~~python\nvalue = {i}\n~~~"
                )));
            }
            cx.notify();
        })
    });
    v.run_until_parked();
    for i in (0..MAX_PLANS + 8).chain([0]) {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.chat.scroll.scroll_to(ListOffset {
                    item_ix: i,
                    offset_in_item: px(0.),
                });
                cx.notify();
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let c = &shell.read(cx).assistant.chat.math;
            assert!(c.plans.len() <= MAX_PLANS);
            if i == MAX_PLANS + 7 {
                assert!(!c.plans.contains(&0));
            }
            let plan = c.plan(i, 0).unwrap();
            assert_eq!(plan.formulas.len(), 1);
            assert!(c.rendered.contains(&plan.formulas[0].0));
            let block =
                gpui_base::text::CodeBlock::from_code(format!("value = {i}"), Some("python"));
            assert!(!c.highlighter(i, 0).unwrap()(&block).is_empty());
        });
    }
    app.quit();
}
