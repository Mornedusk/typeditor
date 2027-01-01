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
    pub message: String,
}

/// An entry whose span includes the opening `@` and the closing delimiter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BibEntry {
    pub span: Range<usize>,
    pub entry_type: String,
    pub key: String,
    pub key_span: Range<usize>,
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
        self.display("title")
    }

    /// Returns the display author, or an empty string when absent.
    pub fn author(&self) -> &str {
        self.display("author")
    }

    /// Returns the display year, or an empty string when absent.
    pub fn year(&self) -> &str {
        self.display("year")
    }

    /// Returns the first nonempty display value of journal, booktitle, and publisher.
    pub fn venue(&self) -> &str {
        ["journal", "booktitle", "publisher"]
            .into_iter()
            .map(|name| self.display(name))
            .find(|value| !value.is_empty())
            .unwrap_or_default()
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

/// Parses BibTeX, retaining exact source spans and recovering at later directives.
/// Citation keys retain their case and duplicate entries remain in the document.
pub fn parse_bibtex(source: &str) -> BibDocument {
    let mut parser = Parser {
        source,
        pos: 0,
        quoted: None,
        closings: None,
    };
    let mut document = BibDocument {
        entries: Vec::new(),
        diagnostics: Vec::new(),
        definitions: Vec::new(),
        source_hash: blake3::hash(source.as_bytes()),
    };
    let mut keys = HashSet::new();
    let mut retried_until = 0;
    while let Some(offset) = next_directive(&source[parser.pos..]) {
        parser.pos += offset;
        parser.quoted = None;
        let start = parser.pos;
        match parser.directive() {
            Ok(Directive::Entry(entry)) => {
                if !keys.insert(&source[entry.key_span.clone()]) {
                    document.diagnostics.push(BibDiagnostic {
                        span: entry.key_span.clone(),
                        message: format!("duplicate citation key `{}`", entry.key),
                    });
                }
                document.entries.push(entry);
            }
            Ok(Directive::Definition(span)) => document.definitions.push(span),
            Ok(Directive::Comment) => {}
            Err(mut diagnostic) => {
                // A broken quote may end at the next entry's opening quote. Only
                // retry that ambiguous text, never a balanced braced value, and
                // never reconsider the same prefix during nested error recovery.
                if let Some(quoted) = &parser.quoted
                    && quoted.end > retried_until
                {
                    let from = quoted.start.max(retried_until);
                    retried_until = quoted.end;
                    if let Some(offset) = interrupted_directive(&source[from..quoted.end]) {
                        parser.pos = from + offset;
                        diagnostic.span = start..parser.pos;
                    }
                }
                document.diagnostics.push(diagnostic);
            }
        }
    }
    document
}

enum Directive {
    Entry(BibEntry),
    Definition(Range<usize>),
    Comment,
}

struct Parser<'a> {
    source: &'a str,
    pos: usize,
    quoted: Option<Range<usize>>,
    closings: Option<HashMap<usize, usize>>,
}

fn next_directive(source: &str) -> Option<usize> {
    let mut pos = 0;
    while let Some(offset) = source[pos..].find(['@', '%']) {
        pos += offset;
        if source.as_bytes()[pos] == b'@' {
            return Some(pos);
        }
        pos += source[pos..].find(['\r', '\n'])?;
    }
    None
}

// A quote inside {...} cannot terminate the enclosing quoted value. A quote
// inside an unfinished @type(...) can. Keep complete examples literal even
// when a later field in their containing entry has a syntax error.
fn interrupted_directive(quoted: &str) -> Option<usize> {
    let first = next_directive(quoted)?;
    let mut pos = first;
    let mut after_at = false;
    let mut open = false;
    while let Some(offset) = quoted[pos..].find(['@', '{', '(', ')', '%']) {
        pos += offset;
        match quoted.as_bytes()[pos] {
            b'@' => after_at = true,
            b'{' => {
                after_at = false;
                pos = scan_delimiter_end(quoted, pos)?;
                continue;
            }
            b'(' if after_at => {
                after_at = false;
                open = true;
            }
            b')' => open = false,
            b'%' => pos += quoted[pos..].find(['\r', '\n'])?,
            _ => {}
        }
        pos += 1;
    }
    open.then_some(first)
}

impl Parser<'_> {
    fn directive(&mut self) -> Result<Directive, BibDiagnostic> {
        let start = self.pos;
        self.pos += 1;
        self.skip_trivia();
        let entry_type = self.token("expected a directive type after `@`")?;
        let entry_type = self.source[entry_type].to_ascii_lowercase();
        self.skip_trivia();
        let open = self.pos;
        let close = match self.byte() {
            Some(b'{') => b'}',
            Some(b'(') => b')',
            _ => return Err(self.error("expected `{` or `(` after directive type")),
        };
        self.pos += 1;
        match entry_type.as_str() {
            "comment" => {
                self.pos = self.delimiter_end(open, "unterminated comment block")?;
                Ok(Directive::Comment)
            }
            "string" | "preamble" => {
                if entry_type == "string" {
                    self.skip_trivia();
                    self.token("expected a string macro name")?;
                    self.skip_trivia();
                    self.expect(b'=', "expected `=` after string macro name")?;
                }
                self.value(|_| {})?;
                if self.eat(b',') {
                    self.skip_trivia();
                }
                self.expect(close, "expected the closing delimiter after the definition")?;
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
    ) -> Result<BibEntry, BibDiagnostic> {
        self.skip_trivia();
        let key_span = self.token("expected a citation key")?;
        self.skip_trivia();
        let mut fields = Vec::new();
        while !self.eat(close) {
            self.expect(b',', "expected a comma or the closing delimiter")?;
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
            fields,
        })
    }

    fn field(&mut self) -> Result<BibField, BibDiagnostic> {
        let name = self.token("expected a field name")?;
        let start = name.start;
        self.skip_trivia();
        self.expect(b'=', "expected `=` after field name")?;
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
        Ok(BibField {
            span: start..value_span.end,
            name: self.source[name].to_ascii_lowercase(),
            raw_value: self.source[value_span.clone()].to_owned(),
            value_span,
            display_value: display,
        })
    }

    fn value(&mut self, mut append: impl FnMut(&str)) -> Result<Range<usize>, BibDiagnostic> {
        self.skip_trivia();
        let start = self.pos;
        loop {
            let atom_start = self.pos;
            let content = match self.byte() {
                Some(delimiter @ (b'{' | b'"')) => {
                    self.pos += 1;
                    let message = if delimiter == b'{' {
                        "unterminated braced value"
                    } else {
                        "unterminated quoted value"
                    };
                    self.pos = self.delimiter_end(atom_start, message)?;
                    if delimiter == b'"' {
                        self.quoted = Some(atom_start + 1..self.pos - 1);
                    }
                    atom_start + 1..self.pos - 1
                }
                _ => self.token("expected a field value")?,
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

    fn delimiter_end(&mut self, open: usize, message: &str) -> Result<usize, BibDiagnostic> {
        let end = match &self.closings {
            Some(closings) => closings.get(&open).copied(),
            None => scan_delimiter_end(self.source, open),
        };
        if let Some(end) = end {
            return Ok(end);
        }
        self.closings
            .get_or_insert_with(|| delimiter_closings(self.source));
        Err(BibDiagnostic {
            span: open..open + 1,
            message: message.to_owned(),
        })
    }

    fn token(&mut self, message: &str) -> Result<Range<usize>, BibDiagnostic> {
        let start = self.pos;
        self.pos += self.source[start..]
            .find(|ch: char| ch.is_whitespace() || "@{}(),=\"#%".contains(ch))
            .unwrap_or(self.source.len() - start);
        if self.pos == start {
            return Err(self.error(message));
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

    fn expect(&mut self, byte: u8, message: &str) -> Result<(), BibDiagnostic> {
        if self.eat(byte) {
            return Ok(());
        }
        Err(self.error(message))
    }

    fn skip_trivia(&mut self) {
        loop {
            self.pos = self.source.len() - self.source[self.pos..].trim_start().len();
            if self.byte() != Some(b'%') {
                break;
            }
            self.skip_line();
        }
    }

    fn skip_line(&mut self) {
        self.pos += self.source[self.pos..]
            .find(['\r', '\n'])
            .unwrap_or(self.source.len() - self.pos);
    }

    fn error(&self, message: &str) -> BibDiagnostic {
        let width = self.source[self.pos..]
            .chars()
            .next()
            .filter(|&ch| ch != '@')
            .map_or(0, char::len_utf8);
        BibDiagnostic {
            span: self.pos..self.pos + width,
            message: message.to_owned(),
        }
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
