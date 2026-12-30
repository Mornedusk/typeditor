use super::{SearchError, SearchMatch, SearchQuery};
use grep_matcher::{LineTerminator, Matcher};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{Searcher, SearcherBuilder, Sink, SinkMatch};
use memchr::{memchr, memchr_iter};
use std::{
    io::{self, Read},
    ops::Range,
};

const PREVIEW: usize = 512;

pub(super) struct Pattern {
    pub matcher: RegexMatcher,
    multiline: bool,
}

/// The matcher sees a single line for ordinary queries and the entire input
/// for explicit newline patterns. Keep the original haystack for captures.
pub(super) struct Hit<'a> {
    pub subject: &'a str,
    pub start: usize,
    pub range: Range<usize>,
    line: Range<usize>,
    number: usize,
}

impl Hit<'_> {
    pub fn preview(&self) -> SearchMatch {
        let line = &self.subject[self.line.clone()];
        let start = self.range.start - self.start - self.line.start;
        let end = (self.range.end - self.start - self.line.start).min(line.len());
        let margin = PREVIEW.saturating_sub(end - start) / 2;
        let left = line.ceil_char_boundary(
            start
                .saturating_sub(margin)
                .min(line.len().saturating_sub(PREVIEW)),
        );
        let right = line.floor_char_boundary((left + PREVIEW).min(line.len()));
        SearchMatch {
            line_number: self.number,
            byte_range: self.range.clone(),
            line_byte_offset: self.start + self.line.start,
            line_text: line[left..right].to_owned(),
            match_in_preview: start - left..end.min(right) - left,
        }
    }
}

impl Pattern {
    pub fn new(query: &SearchQuery) -> Result<Self, SearchError> {
        if query.pattern.is_empty() {
            return Err(SearchError::InvalidPattern("empty search pattern".into()));
        }
        let multiline =
            query.pattern.contains('\n') || query.use_regex && query.pattern.contains(r"\n");
        let mut builder = RegexMatcherBuilder::new();
        builder
            .case_insensitive(!query.case_sensitive)
            .word(query.whole_word)
            .multi_line(true)
            .crlf(true);
        if multiline {
            builder.line_terminator(None);
        }
        let matcher = if query.use_regex {
            builder.build(&query.pattern)
        } else {
            builder.build(&regex::escape(&query.pattern))
        }
        .map_err(|e| SearchError::InvalidPattern(e.to_string()))?;
        Ok(Self { matcher, multiline })
    }

    pub fn searcher() -> Searcher {
        SearcherBuilder::new()
            .line_terminator(LineTerminator::crlf())
            .line_number(true)
            // Do not transcode or strip a BOM: byte offsets refer to the file.
            .bom_sniffing(false)
            .build()
    }

    pub fn scan(
        &self,
        searcher: &mut Searcher,
        mut reader: impl Read,
        mut visit: impl FnMut(Hit<'_>) -> bool,
    ) -> io::Result<()> {
        if self.multiline {
            let mut text = String::new();
            reader.read_to_string(&mut text)?;
            let mut number = 1;
            let mut line = 0..0;
            let mut cursor = 0;
            self.matcher.find_iter(text.as_bytes(), |m| {
                if !text.is_char_boundary(m.start()) || !text.is_char_boundary(m.end()) {
                    return true;
                }
                for newline in memchr_iter(b'\n', &text.as_bytes()[cursor..m.start()]) {
                    number += 1;
                    line.start = cursor + newline + 1;
                }
                cursor = m.start();
                if line.end <= line.start {
                    let tail = &text.as_bytes()[line.start..];
                    line.end = line.start + memchr(b'\n', tail).unwrap_or(tail.len());
                }
                visit(Hit {
                    subject: &text,
                    start: 0,
                    range: m.start()..m.end(),
                    line: line.clone(),
                    number,
                })
            })?;
            Ok(())
        } else {
            searcher.search_reader(
                &self.matcher,
                reader,
                Lines {
                    matcher: &self.matcher,
                    visit,
                },
            )
        }
    }
}

struct Lines<'a, F> {
    matcher: &'a RegexMatcher,
    visit: F,
}

impl<F: FnMut(Hit<'_>) -> bool> Sink for Lines<'_, F> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch<'_>) -> io::Result<bool> {
        let bytes = found.bytes();
        let bytes = bytes
            .strip_suffix(b"\r\n")
            .or_else(|| bytes.strip_suffix(b"\n"))
            .unwrap_or(bytes);
        let subject = std::str::from_utf8(bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let start = found.absolute_byte_offset() as usize;
        let mut more = true;
        self.matcher.find_iter(bytes, |m| {
            // Byte-mode expressions and empty matches may split a scalar.
            if subject.is_char_boundary(m.start()) && subject.is_char_boundary(m.end()) {
                more = (self.visit)(Hit {
                    subject,
                    start,
                    range: start + m.start()..start + m.end(),
                    line: 0..subject.len(),
                    number: found.line_number().unwrap_or(1) as usize,
                });
            }
            more
        })?;
        Ok(more)
    }
}
