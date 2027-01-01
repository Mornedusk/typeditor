//! Search operates on committed UTF-8 coordinates. Selection and rendering
//! consume the same ordered, non-overlapping ranges. No widget owns them.
use super::*;
use std::{
    borrow::Cow,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use typeditor_core::search::{apply_preserve_case, parse_replacement_template};
use typst::foundations::Regex;

mod index;

// Bound immediate query installation and local literal repairs. Regex edits
// always go to the worker, even when the document is small.
const INLINE_BYTES: usize = 32 * 1024;

#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn invalid_find_range_uses_the_current_translation() {
    use crate::view::tests::mounted;
    use typeditor_theme::contracts::Locale;

    let (_, mut visual, editor) = mounted("中");
    let query = FindQuery {
        pattern: "中".into(),
        in_selection: Some(1..3),
        ..Default::default()
    };
    let zh = TextKey::InvalidFindRange.zh_cn();
    assert_eq!(query.search(&Rope::from("中")).error.as_deref(), Some(zh));

    visual.update(|_, cx| {
        editor.update(cx, |view, cx| {
            view.set_find_query(Some(query), cx);
            assert_eq!(view.find_status().error.as_deref(), Some(zh));
            let tr = I18nBundle::with_overrides(
                Locale::EnUs,
                r#"{"InvalidFindRange":"Select a valid search range"}"#,
            )
            .unwrap();
            view.set_translator(Arc::new(tr), cx);
            assert_eq!(
                view.find_status().error.as_deref(),
                Some("Select a valid search range")
            );
        });
    });
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindQuery {
    pub pattern: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub in_selection: Option<Range<usize>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplaceOptions {
    pub replacement: String,
    pub preserve_case: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindMatches {
    pub matches: Vec<Range<usize>>,
    pub active: Option<usize>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindStatus {
    /// Highlights are for display only while a newer scan is pending.
    pub pending: bool,
    pub total: usize,
    /// Zero when there is no active match.
    pub active_1based: usize,
    pub error: Option<String>,
    pub in_selection: bool,
}

enum FindError {
    InvalidRange,
    Pattern(String),
}

impl FindQuery {
    fn compile(&self) -> Result<Regex, String> {
        let mut expr = String::new();
        if !self.case_sensitive {
            expr.push_str("(?i)");
        }
        if self.whole_word {
            expr.push_str(r"\b{start-half}(?:");
        }
        if self.use_regex {
            expr.push_str(&self.pattern);
        } else {
            for c in self.pattern.chars() {
                if r"\.^$|?*+()[]{}".contains(c) {
                    expr.push('\\');
                }
                expr.push(c);
            }
        }
        if self.whole_word {
            expr.push_str(r")\b{end-half}");
        }
        Regex::new(&expr).map_err(|error| error.to_string())
    }

    fn matcher(
        &self,
        text: &Rope,
        compile: impl FnOnce(&FindQuery) -> Result<Regex, String>,
    ) -> Result<Option<Regex>, FindError> {
        if self.in_selection.as_ref().is_some_and(|r| {
            r.start > r.end || !text::valid(text, r.start) || !text::valid(text, r.end)
        }) {
            return Err(FindError::InvalidRange);
        }
        (!self.pattern.is_empty())
            .then(|| compile(self))
            .transpose()
            .map_err(FindError::Pattern)
    }

    /// Pure search for consumers that don't own a GPUI entity.
    pub fn search(&self, text: &Rope) -> FindMatches {
        let mut result = FindMatches::default();
        match self.matcher(text, Self::compile) {
            Ok(Some(matcher)) => {
                result.matches = collect(
                    &matcher,
                    text,
                    self.in_selection.clone(),
                    self.use_regex,
                    &AtomicBool::new(false),
                );
                result.active = (!result.matches.is_empty()).then_some(0);
            }
            Err(FindError::InvalidRange) => {
                result.error = Some(TextKey::InvalidFindRange.zh_cn().to_owned());
            }
            Err(FindError::Pattern(error)) => result.error = Some(error),
            Ok(None) => {}
        }
        result
    }
}

// Keep document anchors and empty-match progression intact for regexes.
// A cancelled partial vector is discarded on the worker.
fn collect(
    matcher: &Regex,
    text: &Rope,
    selection: Option<Range<usize>>,
    regex: bool,
    cancel: &AtomicBool,
) -> Vec<Range<usize>> {
    if cancel.load(Relaxed) {
        return Vec::new();
    }
    if !regex && let Some(scope) = selection {
        return scan(matcher, text, scope, cancel);
    }
    let scope = selection.unwrap_or(0..text.len());
    let s = Cow::<str>::from(text.slice(..));
    matcher
        .find_iter(&s)
        .map(|m| m.range())
        .take_while(|r| !cancel.load(Relaxed) && r.start <= scope.end)
        .filter(|r| r.start >= scope.start && r.end <= scope.end)
        .collect()
}

fn capture_lines(text: &Rope, hit: &Range<usize>) -> Range<usize> {
    let first = text.offset_to_point(hit.start).row;
    let last = text
        .offset_to_point(hit.end.saturating_sub(1).max(hit.start))
        .row;
    let mut start = text.line_start_offset(first);
    let mut end = text.line_start_offset(last + 1);
    // Keep the preceding line break and the scalar after a hit that consumes
    // its trailing LF. Assertions at either edge see the original neighbors.
    if start > 0 {
        start -= 1;
        if start > 0 && text.byte(start - 1) == b'\r' {
            start -= 1;
        }
    }
    if end == hit.end && end < text.len() {
        end = text.ceil_char_boundary(end + 1);
    }
    start..end
}

fn expand_exact(
    matcher: &Regex,
    haystack: &str,
    hit: &Range<usize>,
    match_end: usize,
    template: &str,
    expansion: &mut String,
) -> bool {
    let Some(captures) = matcher.captures_at(haystack, hit.start) else {
        return false;
    };
    if captures
        .get(0)
        .is_none_or(|m| m.range() != (hit.start..match_end))
    {
        return false;
    }
    expansion.clear();
    if match_end == hit.end {
        captures.expand(template, expansion);
    } else {
        expand_without_suffix(template, &haystack[hit.clone()], expansion, |part, out| {
            captures.expand(part, out);
        });
    }
    true
}

fn expand_without_suffix(
    mut template: &str,
    matched: &str,
    out: &mut String,
    mut expand: impl FnMut(&str, &mut String),
) {
    // Numeric references are braced by parse_replacement_template. Delegate
    // everything except group zero to the regex expander, including $$.
    let mut offset = 0;
    while let Some(dollar) = template[offset..].find('$') {
        let start = offset + dollar;
        let tail = &template[start + 1..];
        offset = start + 1;
        if tail.starts_with('$') {
            offset += 1;
        } else if let Some(braced) = tail.strip_prefix('{')
            && let Some(end) = braced.find('}')
        {
            offset += end + 2;
            if braced[..end].parse::<usize>() == Ok(0) {
                expand(&template[..start], out);
                out.push_str(matched);
                template = &template[offset..];
                offset = 0;
            }
        }
    }
    expand(template, out);
}

#[derive(Default)]
pub(super) struct State {
    query: Option<FindQuery>,
    matcher: Option<Regex>,
    pub result: Highlights,
    generation: u64,
    running: Option<Arc<AtomicBool>>,
    pending: Option<Activation>,
}

struct Activation {
    at: usize,
    // A completed search must not steal the cursor after a manual move.
    select_serial: Option<u64>,
}

#[derive(Default)]
pub(super) struct Highlights {
    pub matches: index::Index,
    pub active: Option<usize>,
    error: Option<FindError>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl State {
    fn cancel(&self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Relaxed);
        }
    }

    fn install(
        &mut self,
        query: Option<FindQuery>,
        text: &Rope,
        at: usize,
        serial: u64,
        compile: impl FnOnce(&FindQuery) -> Result<Regex, String>,
    ) {
        self.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        self.matcher = None;
        self.result = Highlights::default();
        self.query = query;
        let Some(query) = &self.query else { return };
        match query.matcher(text, compile) {
            Ok(Some(matcher)) => {
                if text.len() >= INLINE_BYTES {
                    self.pending = Some(Activation {
                        at,
                        select_serial: Some(serial),
                    });
                } else {
                    self.result.matches = collect(
                        &matcher,
                        text,
                        query.in_selection.clone(),
                        query.use_regex,
                        &AtomicBool::new(false),
                    )
                    .into();
                    self.result.activate(at);
                }
                self.matcher = Some(matcher);
            }
            Err(error) => self.result.error = Some(error),
            Ok(None) => {}
        }
    }

    pub fn edit(&mut self, edit: &buffer::EditShift, text: &Rope, head: usize) {
        self.cancel();
        let Some(query) = &mut self.query else { return };
        let Some(matcher) = &self.matcher else { return };
        if let Some(scope) = &mut query.in_selection {
            // Keep insertions at either edge inside the search, including
            // undo of a deletion that temporarily collapsed the range.
            let map = |at: usize, right: bool| {
                if at < edit.removed.start
                    || right && at == edit.removed.start && !edit.removed.is_empty()
                {
                    at
                } else if at > edit.removed.end
                    || at == edit.removed.end && !edit.removed.is_empty()
                {
                    at - edit.removed.len() + edit.inserted
                } else {
                    edit.removed.start + if right { edit.inserted } else { 0 }
                }
            };
            scope.start = map(scope.start, false);
            scope.end = map(scope.end, true);
        }

        let delta = edit.inserted as isize - edit.removed.len() as isize;
        if !query.use_regex
            && self.pending.is_none()
            && self
                .result
                .repair_literal(query, matcher, edit, text, delta)
        {
            self.result.activate(head);
            return;
        }

        // Drop hits crossing the edit, keep both untouched sides visible.
        // Zero-width anchors attach to the character on their right.
        let ranges = &mut self.result.matches;
        let first =
            ranges.partition_point(|r| r.end <= edit.removed.start && r.start < edit.removed.start);
        let last = ranges.partition_point(|r| r.start < edit.removed.end);
        ranges.splice(first..last, Vec::new(), delta);
        self.result.activate(head);
        self.pending = Some(Activation {
            at: head,
            select_serial: None,
        });
    }
}

impl Highlights {
    /// Only repair a bounded neighborhood on the foreground. If overlapping
    /// literals change phase ("aa" in "aaaa…"), defer the unbounded suffix.
    fn repair_literal(
        &mut self,
        query: &FindQuery,
        matcher: &Regex,
        edit: &buffer::EditShift,
        text: &Rope,
        delta: isize,
    ) -> bool {
        let scope = query.in_selection.clone().unwrap_or(0..text.len());
        let radius = query.pattern.len().saturating_mul(4) + 4;
        if edit.inserted + 3 * radius > INLINE_BYTES {
            return false;
        }
        let ranges = &mut self.matches;
        let left = edit.removed.start.saturating_sub(radius);
        let first = ranges.partition_point(|r| r.end <= left);
        let mut start = text.floor_char_boundary(left);
        if let Some(r) = ranges.get(first) {
            start = start.min(r.start);
        }
        let last = ranges.partition_point(|r| r.start < edit.removed.end + 4);

        let mut following = ranges.get(last);
        if let Some(r) = &mut following {
            edit.range(r);
        }
        let end = text.ceil_char_boundary((edit.removed.start + edit.inserted + 4).min(text.len()));
        let mut fresh = scan(
            matcher,
            text,
            start.max(scope.start)..(end + 2 * radius).min(scope.end),
            &AtomicBool::new(false),
        );
        let split = fresh.partition_point(|r| r.start < end);
        let stable = fresh.get(split) == following.as_ref()
            || fresh.get(split).is_none() && following.is_some_and(|r| r.start >= end + radius);
        fresh.truncate(split);
        let stop = if stable {
            last
        } else if scope.end.saturating_sub(end) <= INLINE_BYTES {
            let resume = fresh.last().map_or(end, |r| r.end.max(end));
            fresh.extend(scan(
                matcher,
                text,
                resume.max(scope.start)..scope.end,
                &AtomicBool::new(false),
            ));
            ranges.len()
        } else {
            return false;
        };
        ranges.splice(first..stop, fresh, delta);
        true
    }
}

fn scan(
    matcher: &Regex,
    text: &Rope,
    range: Range<usize>,
    cancel: &AtomicBool,
) -> Vec<Range<usize>> {
    if range.start > range.end {
        return vec![];
    }
    // Keep real word boundaries even when a selection bisects a word.
    let start = text.floor_char_boundary(range.start.saturating_sub(1));
    let end = text.ceil_char_boundary((range.end + 1).min(text.len()));
    let s = Cow::<str>::from(text.slice(start..end));
    let mut matches = vec![];
    let mut at = range.start - start;
    while let Some(m) = matcher.find_at(&s, at) {
        if cancel.load(Relaxed) || start + m.end() > range.end {
            break;
        }
        matches.push(start + m.start()..start + m.end());
        at = m.end();
        debug_assert!(!m.is_empty(), "non-empty literal");
    }
    matches
}

impl Highlights {
    fn activate(&mut self, at: usize) {
        let i = self.matches.partition_point(|r| r.start < at);
        self.active =
            (self.matches.len() != 0).then_some(if i == self.matches.len() { 0 } else { i });
    }

    pub(super) fn touching(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, bool)> {
        let first = self.matches.partition_point(|r| r.end < range.start);
        (first..self.matches.len()).map_while(move |i| {
            let r = self.matches.get(i)?;
            (r.start <= range.end).then_some((r, self.active == Some(i)))
        })
    }
}

impl EditorView {
    /// Select the first hit at or after the current selection without taking
    /// focus from the find field. Passing None removes all search overlays.
    pub fn set_find_query(&mut self, query: Option<FindQuery>, cx: &mut Context<Self>) {
        self.install_find(query, FindQuery::compile, cx);
    }

    /// Supply a compiled Typst regex or a custom pattern dialect. The hook
    /// owns case and boundary flags. Selection scoping, captures and live
    /// updates remain the editor's responsibility.
    pub fn set_find_query_with_matcher(
        &mut self,
        mut query: FindQuery,
        compile: impl FnOnce(&FindQuery) -> Result<Regex, String>,
        cx: &mut Context<Self>,
    ) {
        query.use_regex = true;
        self.install_find(Some(query), compile, cx);
    }

    fn install_find(
        &mut self,
        query: Option<FindQuery>,
        compile: impl FnOnce(&FindQuery) -> Result<Regex, String>,
        cx: &mut Context<Self>,
    ) {
        self.find.install(
            query,
            &self.committed,
            self.selected_range().start,
            self.cursor_serial,
            compile,
        );
        self.schedule_find(cx);
        if !self.select_match(cx) {
            cx.notify();
        }
    }

    /// At most one scan runs per view. Edits replace the pending activation
    /// and cancel the current scan. Its completion always drains the latest
    /// request, including when cancellation races a completed result.
    pub(super) fn schedule_find(&mut self, cx: &mut Context<Self>) {
        if self.find.pending.is_none() || self.find.running.is_some() {
            return;
        }
        let (Some(query), Some(matcher)) = (&self.find.query, self.find.matcher.clone()) else {
            return;
        };
        let selection = query.in_selection.clone();
        let regex = query.use_regex;
        let revision = self.rev;
        let generation = self.find.generation;
        let text = self.committed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.find.running = Some(cancel.clone());
        let token = cancel.clone();
        let work = cx.background_spawn(async move {
            let hits = collect(&matcher, &text, selection, regex, &token);
            (!token.load(Relaxed)).then_some(hits)
        });
        cx.spawn(async move |view, cx| {
            let hits = work.await;
            let _ = view.update(cx, move |this, cx| {
                let state = &mut this.find;
                // A reload may reuse both the revision and the generation.
                if !state
                    .running
                    .as_ref()
                    .is_some_and(|t| Arc::ptr_eq(t, &cancel))
                {
                    return;
                }
                state.running = None;
                if this.rev == revision
                    && state.generation == generation
                    && let Some(hits) = hits
                    && let Some(pending) = state.pending.take()
                {
                    state.result.matches = hits.into();
                    state.result.activate(pending.at);
                    if pending.select_serial != Some(this.cursor_serial) || !this.select_match(cx) {
                        cx.notify();
                    }
                }
                this.schedule_find(cx);
            });
        })
        .detach();
    }

    pub fn find_status(&self) -> FindStatus {
        let result = &self.find.result;
        FindStatus {
            pending: self.find.pending.is_some(),
            total: result.matches.len(),
            active_1based: result.active.map_or(0, |i| i + 1),
            error: result.error.as_ref().map(|error| match error {
                FindError::InvalidRange => self.strings.text(TextKey::InvalidFindRange).to_owned(),
                FindError::Pattern(message) => message.clone(),
            }),
            in_selection: self
                .find
                .query
                .as_ref()
                .is_some_and(|q| q.in_selection.is_some()),
        }
    }

    fn select_match(&mut self, cx: &mut Context<Self>) -> bool {
        let result = &self.find.result;
        let Some(i) = result.active else { return false };
        if self.ime.composing || self.find.pending.is_some() {
            return false;
        }
        let Some(r) = result.matches.get(i) else {
            return false;
        };
        self.goal_x = None;
        self.pulse = None;
        self.select_source(r.end, r.start, false, None, cx);
        true
    }

    fn move_match(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        if self.ime.composing || self.find.pending.is_some() {
            return false;
        }
        let result = &mut self.find.result;
        let Some(i) = result.active else { return false };
        let n = result.matches.len();
        result.active = Some(if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        });
        self.select_match(cx)
    }

    pub fn find_next(&mut self, cx: &mut Context<Self>) -> bool {
        self.move_match(true, cx)
    }
    pub fn find_prev(&mut self, cx: &mut Context<Self>) -> bool {
        self.move_match(false, cx)
    }

    pub fn replace_active(&mut self, opts: &ReplaceOptions, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.find.result.active else {
            return false;
        };
        self.replace_matches(i..i + 1, opts, true, cx)
    }

    pub fn replace_all(&mut self, opts: &ReplaceOptions, cx: &mut Context<Self>) -> usize {
        let n = self.find.result.matches.len();
        if n > 0 && self.replace_matches(0..n, opts, false, cx) {
            n
        } else {
            0
        }
    }

    fn replace_matches(
        &mut self,
        indices: Range<usize>,
        opts: &ReplaceOptions,
        advance: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ime.composing || self.find.pending.is_some() {
            return false;
        }
        let ranges = &self.find.result.matches;
        let (Some(first), Some(last)) = (ranges.get(indices.start), ranges.get(indices.end - 1))
        else {
            return false;
        };
        let range = first.start..last.end;
        let mut out = String::new();
        let mut gaps = Vec::new();
        let mut at = range.start;
        let template = self
            .find
            .query
            .as_ref()
            .filter(|q| q.use_regex)
            .map(|_| parse_replacement_template(&opts.replacement));
        let replacement = template.as_deref().unwrap_or(&opts.replacement);
        let capture_matcher = self
            .find
            .matcher
            .as_ref()
            .filter(|_| template.is_some() && replacement.contains('$'));
        let mut slice_range = 0..0;
        let mut haystack = Cow::Borrowed("");
        let mut constrained = None;
        let mut expansion = String::new();
        for i in indices {
            let Some(r) = ranges.get(i) else { return false };
            if at < r.start {
                gaps.push(buffer::Gap {
                    before: at,
                    after: range.start + out.len(),
                    len: r.start - at,
                });
                out.extend(self.committed.slice(at..r.start).chunks());
            }
            let replacement = if let Some(re) = capture_matcher {
                let text = &self.committed;
                if r.end >= slice_range.end && slice_range.end < text.len() {
                    slice_range = capture_lines(text, &r);
                    haystack = Cow::from(text.slice(slice_range.clone()));
                }
                let hit = r.start - slice_range.start..r.end - slice_range.start;
                if !expand_exact(re, &haystack, &hit, hit.end, replacement, &mut expansion) {
                    if r.end == text.len() {
                        return false;
                    }
                    // Reserve one real scalar for the suffix so a competing
                    // branch cannot win by binding at the artificial EOF.
                    let matcher = match constrained {
                        Some(ref matcher) => matcher,
                        None => {
                            let pattern = re.as_str();
                            // A trailing extended-mode comment needs a newline
                            // before the closing group delimiter.
                            let Ok(matcher) = Regex::new(&format!(r"(?:{pattern})(?s:.)\z"))
                                .or_else(|_| Regex::new(&format!("(?:{pattern}\n)(?s:.)\\z")))
                            else {
                                return false;
                            };
                            constrained.insert(matcher)
                        }
                    };
                    let end = text.ceil_char_boundary(r.end + 1) - slice_range.start;
                    if !expand_exact(
                        matcher,
                        &haystack[..end],
                        &hit,
                        end,
                        replacement,
                        &mut expansion,
                    ) {
                        return false;
                    }
                }
                expansion.as_str()
            } else {
                replacement
            };
            if opts.preserve_case {
                let matched = Cow::<str>::from(self.committed.slice(r.clone()));
                out.push_str(&apply_preserve_case(&matched, replacement));
            } else {
                out.push_str(replacement);
            }
            at = r.end;
        }
        let end = range.start + out.len();
        let skip = usize::from(range.is_empty());
        if !self.apply_replacement(range, &out, None, None, gaps, cx) {
            return false;
        }
        if advance {
            if let Some(pending) = &mut self.find.pending {
                pending.at = end + skip;
                pending.select_serial = Some(self.cursor_serial);
            } else {
                self.find.result.activate(end + skip);
                self.select_match(cx);
            }
        }
        true
    }
}
