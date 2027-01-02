use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Parsed entries and diagnostics in source order. Spans index the original UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BibDocument {
    pub entries: Vec<BibEntry>,
    pub diagnostics: Vec<BibDiagnostic>,
    pub(super) definitions: Vec<Range<usize>>,
    pub(super) source_hash: blake3::Hash,
}

/// A malformed construct or duplicate citation key and its location in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BibDiagnostic {
    pub span: Range<usize>,
    pub kind: BibDiagnosticKind,
    /// English detail for callers that report diagnostics outside the localized UI.
    pub message: String,
    /// One-based source line, counting CRLF as one line break.
    pub line: usize,
    /// One-based column of the span start in Unicode scalar values.
    pub column: usize,
}

/// The syntax error or duplicate-key warning reported by the parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BibDiagnosticKind {
    DuplicateKey,
    UnexpectedText,
    ExpectedType,
    ExpectedOpen,
    UnterminatedComment,
    ExpectedMacroName,
    ExpectedEquals,
    ExpectedClose,
    ExpectedKey,
    ExpectedCommaOrClose,
    ExpectedFieldName,
    ExpectedValue,
    UnterminatedBrace,
    UnterminatedQuote,
}

use BibDiagnosticKind::*;

/// An entry whose span includes the opening `@` and the closing delimiter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BibEntry {
    pub span: Range<usize>,
    pub entry_type: String,
    pub key: String,
    pub key_span: Range<usize>,
    /// True for every occurrence of a repeated citation key.
    pub duplicate_key: bool,
    pub fields: Vec<BibField>,
}

/// An assignment spanning the field name through the last byte of its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BibField {
    pub span: Range<usize>,
    pub name: String,
    pub value_span: Range<usize>,
    /// The exact source of the value, including atom delimiters and concatenation syntax.
    pub raw_value: String,
    /// Concatenated atom contents with collapsed whitespace and preserved inner markup.
    pub display_value: String,
    cleaned_display: Option<String>,
}

impl BibEntry {
    /// Returns the first matching field, ignoring ASCII case.
    pub fn field(&self, name: &str) -> Option<&BibField> {
        self.fields
            .iter()
            .find(|field| field.name.eq_ignore_ascii_case(name))
    }

    /// Returns the display title, or an empty string when absent.
    pub fn title(&self) -> &str {
        self.cleaned_display("title")
    }

    /// Returns the display author, or an empty string when absent.
    pub fn author(&self) -> &str {
        self.cleaned_display("author")
    }

    /// Returns the display year, or an empty string when absent.
    pub fn year(&self) -> &str {
        self.display("year")
    }

    /// Returns the first nonempty display value of journal, booktitle, and publisher.
    pub fn venue(&self) -> &str {
        self.venue_field().map_or("", |(_, value)| value)
    }

    /// Returns the original field's canonical name for the displayed venue.
    pub fn venue_field_name(&self) -> Option<&'static str> {
        self.venue_field().map(|(name, _)| name)
    }

    /// Returns the display DOI, or an empty string when absent.
    pub fn doi(&self) -> &str {
        self.display("doi")
    }

    /// Returns the display URL, or an empty string when absent.
    pub fn url(&self) -> &str {
        self.display("url")
    }

    /// Returns the display abstract, or an empty string when absent.
    pub fn abstract_text(&self) -> &str {
        self.display("abstract")
    }

    /// Returns distinct, trimmed keywords in their original order.
    pub fn tags(&self) -> Vec<String> {
        split_tags([self.display("keywords")])
    }

    fn venue_field(&self) -> Option<(&'static str, &str)> {
        ["journal", "booktitle", "publisher"]
            .into_iter()
            .find_map(|name| {
                let value = self.cleaned_display(name);
                (!value.is_empty()).then_some((name, value))
            })
    }

    fn cleaned_display(&self, name: &str) -> &str {
        self.field(name).map_or("", |field| {
            field
                .cleaned_display
                .as_deref()
                .unwrap_or(&field.display_value)
        })
    }

    fn display(&self, name: &str) -> &str {
        self.field(name)
            .map_or("", |field| field.display_value.as_str())
    }
}

pub(super) fn split_tags<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .flat_map(|value| value.split([',', ';']))
        .map(str::trim)
        .filter(|tag| !tag.is_empty() && seen.insert(*tag))
        .map(str::to_owned)
        .collect()
}

fn strip_case_groups(display: &str) -> Option<String> {
    let mut chars = display.char_indices().peekable();
    let mut cleaned = None::<String>;
    let mut argument_depth = 0;
    let mut optional_depth = 0;
    let mut expects_argument = false;
    let mut after_argument = false;
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '\\' => {
                if let Some((_, command)) = chars.next() {
                    if command.is_ascii_alphabetic() {
                        while chars.next_if(|(_, ch)| ch.is_ascii_alphabetic()).is_some() {}
                    }
                    expects_argument = !matches!(command, '{' | '}' | '\\' | ' ');
                    after_argument = false;
                }
                if let Some(cleaned) = &mut cleaned {
                    let end = chars.peek().map_or(display.len(), |(offset, _)| *offset);
                    cleaned.push_str(&display[offset..end]);
                }
                continue;
            }
            '[' if (expects_argument || optional_depth > 0) && argument_depth == 0 => {
                optional_depth += 1;
            }
            ']' if optional_depth > 0 && argument_depth == 0 => {
                optional_depth -= 1;
                expects_argument = true;
                after_argument = false;
            }
            '{' if expects_argument || argument_depth > 0 || optional_depth > 0 => {
                argument_depth += 1;
                expects_argument = false;
            }
            '}' if argument_depth > 0 => {
                argument_depth -= 1;
                expects_argument = argument_depth == 0;
                after_argument = true;
            }
            '{' | '}' => {
                cleaned.get_or_insert_with(|| {
                    let mut text = String::with_capacity(display.len());
                    text.push_str(&display[..offset]);
                    text
                });
                expects_argument = false;
                continue;
            }
            '^' | '_' => {
                expects_argument = chars.peek().is_some_and(|(_, ch)| *ch == '{');
                after_argument = false;
            }
            ' ' if !after_argument => {}
            _ => expects_argument = false,
        }
        if let Some(cleaned) = &mut cleaned {
            cleaned.push(ch);
        }
    }
    cleaned.map(|mut text| {
        let mut after_space = true;
        text.retain(|ch| {
            let keep = ch != ' ' || !after_space;
            after_space = ch == ' ';
            keep
        });
        text.truncate(text.trim_end().len());
        text
    })
}

/// Parses BibTeX, retaining exact source spans and recovering at later directives.
/// Citation keys retain their case and duplicate entries remain in the document.
pub fn parse_bibtex(source: &str) -> BibDocument {
    let mut parser = Parser {
        source,
        pos: source.len() - source.strip_prefix('\u{feff}').unwrap_or(source).len(),
        quoted: Vec::new(),
        closings: None,
    };
    let mut document = BibDocument {
        entries: Vec::new(),
        diagnostics: Vec::new(),
        definitions: Vec::new(),
        source_hash: blake3::hash(source.as_bytes()),
    };
    let mut first_by_key: HashMap<&str, usize> = HashMap::new();
    let mut retried_until = 0;
    let mut position = DiagnosticPosition::default();
    loop {
        parser.skip_trivia();
        if parser.pos == source.len() {
            break;
        }
        if parser.byte() != Some(b'@') {
            position.push(&mut document, source, parser.error(UnexpectedText));
            parser.pos = next_directive(source, parser.pos);
            continue;
        }
        parser.quoted.clear();
        match parser.directive() {
            Ok(Directive::Entry(mut entry)) => {
                let key = &source[entry.key_span.clone()];
                match first_by_key.entry(key) {
                    std::collections::hash_map::Entry::Occupied(first) => {
                        document.entries[*first.get()].duplicate_key = true;
                        entry.duplicate_key = true;
                        position.push(
                            &mut document,
                            source,
                            (DuplicateKey, entry.key_span.clone()),
                        );
                    }
                    std::collections::hash_map::Entry::Vacant(first) => {
                        first.insert(document.entries.len());
                    }
                }
                document.entries.push(entry);
            }
            Ok(Directive::Definition(span)) => document.definitions.push(span),
            Ok(Directive::Comment) => {}
            Err(mut diagnostic) => {
                // A broken quote may end at the next entry's opening quote. Only
                // retry that ambiguous text, never a balanced braced value, and
                // never reconsider the same prefix during nested error recovery.
                for quoted in &parser.quoted {
                    if quoted.end <= retried_until {
                        continue;
                    }
                    let from = quoted.start.max(retried_until);
                    retried_until = quoted.end;
                    if let Some(at) = interrupted_directive(source, from..quoted.end) {
                        parser.pos = at;
                        parser
                            .closings
                            .get_or_insert_with(|| delimiter_closings(source));
                        diagnostic = (UnterminatedQuote, quoted.start - 1..quoted.start);
                        break;
                    }
                }
                position.push(&mut document, source, diagnostic);
                if parser.byte() != Some(b'@') {
                    parser.pos = next_directive(source, parser.pos);
                }
            }
        }
    }
    document
}

type SyntaxError = (BibDiagnosticKind, Range<usize>);

#[derive(Default)]
struct DiagnosticPosition {
    offset: usize,
    line_breaks: usize,
    column_offset: usize,
    after_cr: bool,
}

impl DiagnosticPosition {
    fn push(&mut self, document: &mut BibDocument, source: &str, (kind, span): SyntaxError) {
        for ch in source[self.offset..span.start].chars() {
            match ch {
                '\r' => {
                    self.line_breaks += 1;
                    self.column_offset = 0;
                }
                '\n' => {
                    self.line_breaks += usize::from(!self.after_cr);
                    self.column_offset = 0;
                }
                _ => self.column_offset += 1,
            }
            self.after_cr = ch == '\r';
        }
        self.offset = span.start;
        let message = match kind {
            DuplicateKey => format!("duplicate citation key `{}`", &source[span.clone()]),
            UnexpectedText => "unexpected text outside a directive".into(),
            ExpectedType => "expected a directive type after `@`".into(),
            ExpectedOpen => "expected `{` or `(` after directive type".into(),
            UnterminatedComment => "unterminated comment block".into(),
            ExpectedMacroName => "expected a string macro name".into(),
            ExpectedEquals => "expected `=` after the name".into(),
            ExpectedClose => "expected the closing delimiter after the definition".into(),
            ExpectedKey => "expected a citation key".into(),
            ExpectedCommaOrClose => "expected a comma or the closing delimiter".into(),
            ExpectedFieldName => "expected a field name".into(),
            ExpectedValue => "expected a field value".into(),
            UnterminatedBrace => "unterminated braced value".into(),
            UnterminatedQuote => "unterminated quoted value".into(),
        };
        document.diagnostics.push(BibDiagnostic {
            kind,
            span,
            message,
            line: self.line_breaks + 1,
            column: self.column_offset + 1,
        });
    }
}

enum Directive {
    Entry(BibEntry),
    Definition(Range<usize>),
    Comment,
}

struct Parser<'a> {
    source: &'a str,
    pos: usize,
    quoted: Vec<Range<usize>>,
    closings: Option<HashMap<usize, usize>>,
}

// Recover at a new line's directive, or an inline directive with an opener.
fn next_directive(source: &str, mut pos: usize) -> usize {
    let mut line_start = pos == 0 || matches!(source.as_bytes()[pos - 1], b'\r' | b'\n');
    while let Some(offset) = source[pos..].find(['@', '%', '\r', '\n']) {
        let at = pos + offset;
        match source.as_bytes()[at] {
            b'@' => {
                if (line_start && source[pos..at].trim().is_empty())
                    || directive_open(source, at).is_some()
                {
                    return at;
                }
                line_start = false;
            }
            b'%' => {
                pos = line_end(source, at);
                continue;
            }
            _ => line_start = true,
        }
        pos = at + 1;
    }
    source.len()
}

fn directive_open(source: &str, at: usize) -> Option<usize> {
    let start = trivia_end(source, at + 1);
    let end = token_end(source, start);
    if start == end {
        return None;
    }
    let open = trivia_end(source, end);
    matches!(source.as_bytes().get(open), Some(b'{' | b'(')).then_some(open)
}

// A quote inside {...} cannot terminate the enclosing quoted value. A quote
// inside an unfinished @type(...) can. Keep complete examples literal even
// when a later field in their containing entry has a syntax error.
fn interrupted_directive(source: &str, span: Range<usize>) -> Option<usize> {
    let source = &source[..span.end];
    let mut pos = span.start;
    let mut line_start = false;
    let mut earlier = None;
    let mut candidate = None;
    let mut depth = 0;
    while let Some(offset) = source[pos..].find(['@', '{', '(', ')', '%', '\\', '\r', '\n']) {
        line_start &= source[pos..pos + offset].trim().is_empty();
        pos += offset;
        match source.as_bytes()[pos] {
            b'@' if depth == 0 => {
                if let Some(open) = directive_open(source, pos) {
                    if line_start {
                        earlier.get_or_insert(pos);
                    }
                    if source.as_bytes()[open] == b'(' {
                        candidate = Some(pos);
                        depth = 1;
                        pos = open;
                    }
                }
            }
            b'{' => {
                pos = scan_delimiter_end(source, pos)?;
                line_start = false;
                continue;
            }
            b'(' if depth > 0 => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b'%' => {
                pos = line_end(source, pos);
                continue;
            }
            b'\\' => {
                pos += 1;
                pos += source[pos..].chars().next().map_or(0, char::len_utf8);
                line_start = false;
                continue;
            }
            _ => {}
        }
        line_start = matches!(source.as_bytes()[pos], b'\r' | b'\n');
        pos += 1;
    }
    if depth == 0 {
        None
    } else {
        earlier.or(candidate)
    }
}

fn trivia_end(source: &str, mut pos: usize) -> usize {
    loop {
        pos = source.len() - source[pos..].trim_start().len();
        if source.as_bytes().get(pos) != Some(&b'%') {
            return pos;
        }
        pos = line_end(source, pos);
    }
}

fn line_end(source: &str, pos: usize) -> usize {
    source[pos..]
        .find(['\r', '\n'])
        .map_or(source.len(), |offset| pos + offset)
}

fn token_end(source: &str, start: usize) -> usize {
    source[start..]
        .find(|ch: char| ch.is_whitespace() || "@{}(),=\"#%".contains(ch))
        .map_or(source.len(), |offset| start + offset)
}

impl Parser<'_> {
    fn directive(&mut self) -> Result<Directive, SyntaxError> {
        let start = self.pos;
        self.pos += 1;
        self.skip_trivia();
        let entry_type = self.token(ExpectedType)?;
        let entry_type = self.source[entry_type].to_ascii_lowercase();
        self.skip_trivia();
        let open = self.pos;
        let close = match self.byte() {
            Some(b'{') => b'}',
            Some(b'(') => b')',
            _ => return Err(self.error(ExpectedOpen)),
        };
        self.pos += 1;
        match entry_type.as_str() {
            "comment" => {
                self.pos = self.delimiter_end(open, UnterminatedComment)?;
                Ok(Directive::Comment)
            }
            "string" | "preamble" => {
                if entry_type == "string" {
                    self.skip_trivia();
                    self.token(ExpectedMacroName)?;
                    self.skip_trivia();
                    self.expect(b'=', ExpectedEquals)?;
                }
                self.value(|_| {})?;
                if self.eat(b',') {
                    self.skip_trivia();
                }
                self.expect(close, ExpectedClose)?;
                Ok(Directive::Definition(start..self.pos))
            }
            _ => self.entry(start, entry_type, close).map(Directive::Entry),
        }
    }

    fn entry(
        &mut self,
        start: usize,
        entry_type: String,
        close: u8,
    ) -> Result<BibEntry, SyntaxError> {
        self.skip_trivia();
        let key_span = self.token(ExpectedKey)?;
        self.skip_trivia();
        let mut fields = Vec::new();
        while !self.eat(close) {
            self.expect(b',', ExpectedCommaOrClose)?;
            self.skip_trivia();
            if self.eat(close) {
                break;
            }
            fields.push(self.field()?);
        }
        Ok(BibEntry {
            span: start..self.pos,
            entry_type,
            key: self.source[key_span.clone()].to_owned(),
            key_span,
            duplicate_key: false,
            fields,
        })
    }

    fn field(&mut self) -> Result<BibField, SyntaxError> {
        let name = self.token(ExpectedFieldName)?;
        let start = name.start;
        self.skip_trivia();
        self.expect(b'=', ExpectedEquals)?;
        let mut display = String::new();
        let mut space_pending = false;
        let value_span = self.value(|content| {
            for ch in content.chars() {
                if ch.is_whitespace() {
                    space_pending = !display.is_empty();
                } else {
                    if space_pending {
                        display.push(' ');
                        space_pending = false;
                    }
                    display.push(ch);
                }
            }
        })?;
        let name = self.source[name].to_ascii_lowercase();
        let cleaned_display = match name.as_str() {
            "title" | "author" | "journal" | "booktitle" | "publisher" => {
                strip_case_groups(&display)
            }
            _ => None,
        };
        Ok(BibField {
            span: start..value_span.end,
            name,
            raw_value: self.source[value_span.clone()].to_owned(),
            value_span,
            display_value: display,
            cleaned_display,
        })
    }

    fn value(&mut self, mut append: impl FnMut(&str)) -> Result<Range<usize>, SyntaxError> {
        self.skip_trivia();
        let start = self.pos;
        loop {
            let atom_start = self.pos;
            let content = match self.byte() {
                Some(delimiter @ (b'{' | b'"')) => {
                    self.pos += 1;
                    let kind = if delimiter == b'{' {
                        UnterminatedBrace
                    } else {
                        UnterminatedQuote
                    };
                    self.pos = self.delimiter_end(atom_start, kind)?;
                    let content = atom_start + 1..self.pos - 1;
                    if delimiter == b'"' && self.source[content.clone()].contains('@') {
                        self.quoted.push(content.clone());
                    }
                    content
                }
                _ => self.token(ExpectedValue)?,
            };
            let end = self.pos;
            self.skip_trivia();
            append(&self.source[content]);
            if !self.eat(b'#') {
                return Ok(start..end);
            }
            self.skip_trivia();
        }
    }

    fn delimiter_end(
        &mut self,
        open: usize,
        kind: BibDiagnosticKind,
    ) -> Result<usize, SyntaxError> {
        let end = match &self.closings {
            Some(closings) => closings.get(&open).copied(),
            None => scan_delimiter_end(self.source, open),
        };
        if let Some(end) = end {
            return Ok(end);
        }
        self.closings
            .get_or_insert_with(|| delimiter_closings(self.source));
        Err((kind, open..open + 1))
    }

    fn token(&mut self, kind: BibDiagnosticKind) -> Result<Range<usize>, SyntaxError> {
        let start = self.pos;
        self.pos = token_end(self.source, start);
        if self.pos == start {
            return Err(self.error(kind));
        }
        Ok(start..self.pos)
    }

    fn byte(&self) -> Option<u8> {
        self.source.as_bytes().get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.byte() == Some(byte) {
            self.pos += 1;
            return true;
        }
        false
    }

    fn expect(&mut self, byte: u8, kind: BibDiagnosticKind) -> Result<(), SyntaxError> {
        if self.eat(byte) {
            return Ok(());
        }
        Err(self.error(kind))
    }

    fn skip_trivia(&mut self) {
        self.pos = trivia_end(self.source, self.pos);
    }

    fn error(&self, kind: BibDiagnosticKind) -> SyntaxError {
        let width = self.source[self.pos..]
            .chars()
            .next()
            .filter(|&ch| ch != '@')
            .map_or(0, char::len_utf8);
        (kind, self.pos..self.pos + width)
    }
}

fn scan_delimiter_end(source: &str, open: usize) -> Option<usize> {
    let delimiter = source.as_bytes()[open];
    let quoted = delimiter == b'"';
    let (nest, close) = if delimiter == b'(' {
        (b'(', b')')
    } else {
        (b'{', b'}')
    };
    let mut depth = usize::from(!quoted);
    let mut bytes = source[open + 1..].bytes().enumerate();
    while let Some((offset, byte)) = bytes.next() {
        if byte == b'\\' {
            bytes.next()?;
        } else if byte == nest {
            depth += 1;
        } else if byte == close {
            depth = depth.checked_sub(1)?;
            if !quoted && depth == 0 {
                return Some(open + offset + 2);
            }
        } else if quoted && depth == 0 && byte == b'"' {
            return Some(open + offset + 2);
        }
    }
    None
}

// Build the index only when recovery can revisit an atom's contents.
// Lookups then keep later malformed directives from repeatedly scanning the same suffix.
fn delimiter_closings(source: &str) -> HashMap<usize, usize> {
    let mut closings = HashMap::new();
    let mut braces = Vec::new();
    let mut parentheses = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for (pos, byte) in source.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'{' => braces.push((pos, quote.take())),
            b'}' => {
                quote = match braces.pop() {
                    Some((open, parent_quote)) => {
                        closings.insert(open, pos + 1);
                        parent_quote
                    }
                    None => None,
                };
            }
            b'(' => parentheses.push(pos),
            b')' => {
                if let Some(open) = parentheses.pop() {
                    closings.insert(open, pos + 1);
                }
            }
            b'"' => {
                // A quote enclosed by braces cannot close a quote at an outer level.
                if let Some(open) = quote.replace(pos) {
                    closings.insert(open, pos + 1);
                }
            }
            _ => {}
        }
    }
    closings
}
