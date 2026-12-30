//! Search operates on committed UTF-8 coordinates. Selection and rendering
//! consume the same ordered, non-overlapping ranges. No widget owns them.
use super::*;
use typst::foundations::Regex;

#[cfg(test)]
mod tests;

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
    pub total: usize,
    /// Zero when there is no active match.
    pub active_1based: usize,
    pub error: Option<String>,
    pub in_selection: bool,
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

    fn collect(&self, matcher: &Regex, text: &Rope) -> Vec<Range<usize>> {
        let scope = self.in_selection.clone().unwrap_or(0..text.len());
        if self.use_regex || self.in_selection.is_none() {
            // Keep document anchors, captures and empty-match progression
            // consistent even for mixed empty and consuming alternatives.
            let s = std::borrow::Cow::<str>::from(text.slice(..));
            return matcher
                .find_iter(&s)
                .map(|m| m.range())
                .take_while(|r| r.start <= scope.end)
                .filter(|r| r.start >= scope.start && r.end <= scope.end)
                .collect();
        }
        scan(matcher, text, scope)
    }

    /// Pure search for consumers that don't own a GPUI entity.
    pub fn search(&self, text: &Rope) -> FindMatches {
        State::new(self.clone(), text, 0, Self::compile).result
    }
}

#[derive(Default)]
pub(super) struct State {
    query: Option<FindQuery>,
    matcher: Option<Regex>,
    pub result: FindMatches,
}

impl State {
    fn new(
        query: FindQuery,
        text: &Rope,
        at: usize,
        compile: impl FnOnce(&FindQuery) -> Result<Regex, String>,
    ) -> Self {
        let mut state = Self::default();
        if query.in_selection.as_ref().is_some_and(|r| {
            r.start > r.end || !text::valid(text, r.start) || !text::valid(text, r.end)
        }) {
            state.result.error = Some("无效的查找范围".into());
        } else if !query.pattern.is_empty() {
            match compile(&query) {
                Ok(matcher) => {
                    state.result.matches = query.collect(&matcher, text);
                    state.matcher = Some(matcher);
                    state.result.activate(at);
                }
                Err(error) => state.result.error = Some(error),
            }
        }
        state.query = Some(query);
        state
    }

    pub fn edit(&mut self, edit: &buffer::EditShift, text: &Rope, head: usize) {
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
        let scope = query.in_selection.clone().unwrap_or(0..text.len());
        if query.use_regex {
            // Anchors and unbounded repetitions can change remote results.
            self.result.matches = query.collect(matcher, text);
        } else {
            // A Unicode case-insensitive literal consumes one scalar per
            // pattern scalar. Include an extra scalar for word boundaries.
            let radius = query.pattern.len().saturating_mul(4) + 4;
            let ranges = &mut self.result.matches;
            let left = edit.removed.start.saturating_sub(radius);
            let first = ranges.partition_point(|r| r.end <= left);
            let mut start = text.floor_char_boundary(left);
            if let Some(r) = ranges.get(first) {
                start = start.min(r.start);
            }
            let last = ranges.partition_point(|r| r.start < edit.removed.end + 4);
            for range in &mut ranges[last..] {
                edit.range(range);
            }
            let end =
                text.ceil_char_boundary((edit.removed.start + edit.inserted + 4).min(text.len()));
            let mut fresh = scan(
                matcher,
                text,
                start.max(scope.start)..(end + 2 * radius).min(scope.end),
            );
            let split = fresh.partition_point(|r| r.start < end);
            let following = ranges.get(last);
            let stable = fresh.get(split) == following
                || fresh.get(split).is_none() && following.is_some_and(|r| r.start >= end + radius);
            fresh.truncate(split);
            let mut stop = last;
            // Overlap can propagate arbitrarily far ("aa" in "aaaa…").
            // Only then continue the non-overlapping scan into the suffix.
            if !stable {
                let resume = fresh.last().map_or(end, |r| r.end.max(end));
                fresh.extend(scan(matcher, text, resume.max(scope.start)..scope.end));
                stop = ranges.len();
            }
            ranges.splice(first..stop, fresh);
        }
        self.result.activate(head);
    }
}

fn scan(matcher: &Regex, text: &Rope, range: Range<usize>) -> Vec<Range<usize>> {
    if range.start > range.end {
        return vec![];
    }
    // Keep real word boundaries even when a selection bisects a word.
    let start = text.floor_char_boundary(range.start.saturating_sub(1));
    let end = text.ceil_char_boundary((range.end + 1).min(text.len()));
    let s = std::borrow::Cow::<str>::from(text.slice(start..end));
    let mut matches = vec![];
    let mut at = range.start - start;
    while let Some(m) = matcher.find_at(&s, at) {
        if start + m.end() > range.end {
            break;
        }
        matches.push(start + m.start()..start + m.end());
        at = m.end();
        debug_assert!(!m.is_empty(), "non-empty literal");
    }
    matches
}

impl FindMatches {
    fn activate(&mut self, at: usize) {
        let i = self.matches.partition_point(|r| r.start < at);
        self.active =
            (!self.matches.is_empty()).then_some(if i == self.matches.len() { 0 } else { i });
    }

    pub(super) fn touching(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = (&Range<usize>, bool)> {
        let first = self.matches.partition_point(|r| r.end < range.start);
        self.matches[first..]
            .iter()
            .take_while(move |r| r.start <= range.end)
            .enumerate()
            .map(move |(i, r)| (r, self.active == Some(first + i)))
    }
}

fn preserve_case(source: &str, replacement: &str) -> String {
    let mut cased = source
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase());
    let Some(first) = cased.next() else {
        return replacement.into();
    };
    if first.is_uppercase() && cased.clone().all(char::is_uppercase) {
        replacement.to_uppercase()
    } else if cased.all(char::is_lowercase) {
        let mut lower = replacement.to_lowercase();
        if first.is_uppercase()
            && let Some((i, c)) = lower.char_indices().find(|(_, c)| c.is_lowercase())
        {
            lower.replace_range(i..i + c.len_utf8(), &c.to_uppercase().to_string());
        }
        lower
    } else {
        replacement.into()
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
        self.find = query
            .map(|q| State::new(q, &self.committed, self.selected_range().start, compile))
            .unwrap_or_default();
        if !self.select_match(cx) {
            cx.notify();
        }
    }

    pub fn find_status(&self) -> FindStatus {
        let result = &self.find.result;
        FindStatus {
            total: result.matches.len(),
            active_1based: result.active.map_or(0, |i| i + 1),
            error: result.error.clone(),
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
        if self.composing {
            return false;
        }
        let r = result.matches[i].clone();
        self.goal_x = None;
        self.pulse = None;
        self.select_source(r.end, r.start, false, None, cx);
        true
    }

    fn move_match(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        if self.composing {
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
        if self.composing {
            return false;
        }
        let ranges = &self.find.result.matches[indices];
        let range = ranges[0].start..ranges[ranges.len() - 1].end;
        let mut out = String::new();
        let mut gaps = Vec::new();
        let mut at = range.start;
        let captures =
            self.find.query.as_ref().is_some_and(|q| q.use_regex) && opts.replacement.contains('$');
        let haystack = captures.then(|| self.committed.to_string());
        for r in ranges {
            if at < r.start {
                gaps.push(buffer::Gap {
                    before: at,
                    after: range.start + out.len(),
                    len: r.start - at,
                });
                out.extend(self.committed.slice(at..r.start).chunks());
            }
            let mut expansion = String::new();
            let replacement = if let (Some(s), Some(re)) = (&haystack, &self.find.matcher) {
                let Some(caps) = re.captures_at(s, r.start) else {
                    return false;
                };
                caps.expand(&opts.replacement, &mut expansion);
                &expansion
            } else {
                &opts.replacement
            };
            if opts.preserve_case {
                out.push_str(&preserve_case(
                    &self.committed.slice(r.clone()).to_string(),
                    replacement,
                ));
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
            self.find.result.activate(end + skip);
            self.select_match(cx);
        }
        true
    }
}
