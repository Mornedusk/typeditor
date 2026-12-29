use super::*;
use gpui::{FontStyle, FontWeight, HighlightStyle, UnderlineStyle, px, rgb};
use gpui_component::input::{
    FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, LineDecoration,
    LineDecorationProvider, SyntaxContext, TextDecoration,
};

pub(super) struct Cache {
    pub analysis: Option<syntax::Analysis>,
    pub prepared: Option<Prepared>,
    pub requested: Vec<Range<usize>>,
    pub long_visible: Vec<Range<usize>>,
    pub folds: Vec<FoldRange>,
    pub palette: Palette,
    pub diagnostics: Arc<diagnostics::Index>,
    pub hints: text::Unchanged,
    pub composing: bool,
    pub active_row: usize,
}

type Run = (Range<usize>, HighlightStyle);

/// A bounded, sorted viewport of fully resolved style runs. GPUI requires
/// ownership of a Vec on return, so the steady path makes one slice copy.
pub(super) struct Prepared(Vec<Run>);

impl Prepared {
    pub fn new(
        analysis: &syntax::Analysis,
        palette: Palette,
        diagnostics: &diagnostics::Index,
    ) -> Self {
        let mut runs = Vec::with_capacity(analysis.spans.len());
        let mut j = 0;
        let diagnostics = &diagnostics.runs;
        for span in &analysis.spans {
            let mut pos = span.range_utf8.start;
            let limit = span.range_utf8.end;
            // Binary seek also skips diagnostics inside folded chapters.
            if diagnostics.get(j).is_some_and(|(r, _)| r.end <= pos) {
                j += diagnostics[j..].partition_point(|(r, _)| r.end <= pos);
            }
            let base = style(palette.syntax, span.role);
            while pos < limit {
                let mut run = base;
                let mut end = limit;
                if let Some((range, severity)) = diagnostics.get(j) {
                    if range.start <= pos {
                        run.underline = Some(UnderlineStyle {
                            thickness: px(1.),
                            wavy: true,
                            color: Some(diagnostics::color(palette.ui, *severity)),
                        });
                        end = end.min(range.end);
                        if range.end <= end {
                            j += 1;
                        }
                    } else {
                        end = end.min(range.start);
                    }
                }
                runs.push((pos..end, run));
                pos = end;
            }
        }
        Self(runs)
    }
}

impl Cache {
    pub fn new(palette: Palette) -> Self {
        Self {
            analysis: None,
            prepared: None,
            requested: vec![],
            long_visible: vec![],
            folds: vec![],
            palette,
            diagnostics: Default::default(),
            hints: Default::default(),
            composing: false,
            active_row: 0,
        }
    }
    pub fn set_cursor(&mut self, text: &Rope, head: usize) {
        self.active_row = text.offset_to_point(head).row;
    }

    fn runs(&self, range: Range<usize>) -> Vec<Run> {
        if range.is_empty() {
            return Vec::new();
        }
        let runs = self.prepared.as_ref().map_or(&[][..], |p| p.0.as_slice());
        let first = runs.partition_point(|(r, _)| r.end <= range.start);
        let end = first + runs[first..].partition_point(|(r, _)| r.start < range.end);
        let slice = &runs[first..end];
        // A matching measured slice already has all of its runs in order.
        // During scrolling, fill the newly exposed gaps until analysis lands.
        if let Some((start, _)) = slice.first()
            && start.start == range.start
            && slice.last().is_some_and(|(r, _)| r.end == range.end)
            && let Some(a) = &self.analysis
            && let Ok(i) = a
                .request
                .visible
                .binary_search_by_key(&range.start, |r| r.start)
            && a.request.visible[i] == range
        {
            return slice.to_vec();
        }
        let plain = || style(self.palette.syntax, SyntaxRole::Text);
        let mut cursor = range.start;
        let mut result = Vec::with_capacity((end - first).max(1));
        for (r, style) in slice {
            if cursor < r.start {
                result.push((cursor..r.start, plain()));
            }
            let stop = r.end.min(range.end);
            result.push((r.start.max(cursor)..stop, *style));
            cursor = stop;
        }
        if cursor < range.end {
            result.push((cursor..range.end, plain()));
        }
        result
    }

    pub fn request(&mut self, rev: FileRev, cursor: usize) -> Option<syntax::Request> {
        self.requested.extend_from_slice(&self.long_visible);
        let previous = self
            .analysis
            .as_ref()
            .filter(|_| self.prepared.is_some())
            .map(|a| &a.request);
        next_request(&mut self.requested, previous, rev, cursor)
    }
}

fn next_request(
    visible: &mut Vec<Range<usize>>,
    previous: Option<&syntax::Request>,
    rev: FileRev,
    cursor: usize,
) -> Option<syntax::Request> {
    if visible.len() > 1 {
        // Multiple layout passes may request overlapping slices. Keep
        // folded gaps intact and never emit duplicate, unsorted spans.
        visible.sort_unstable_by_key(|r| r.start);
        visible.dedup_by(|next, prev| {
            if next.start >= prev.end {
                return false;
            }
            prev.end = prev.end.max(next.end);
            true
        });
    }
    let hit = previous.is_some_and(|p| p.rev == rev && p.cursor == cursor && p.visible == *visible);
    let request = (!hit).then(|| syntax::Request {
        rev,
        cursor,
        visible: visible.clone(),
    });
    visible.clear();
    request
}

#[test]
fn unchanged_viewport_reuses_storage_and_skips_reanalysis() {
    let mut visible = vec![120..180, 5..35, 5..35, 20..40];
    let storage = visible.as_ptr();
    let request = next_request(&mut visible, None, FileRev(7), 12).unwrap();
    assert_eq!(request.visible, [5..40, 120..180]);
    for _ in 0..240 {
        visible.extend([120..180, 5..35, 20..40]);
        assert!(next_request(&mut visible, Some(&request), FileRev(7), 12).is_none());
        assert!(visible.is_empty());
        assert_eq!(visible.as_ptr(), storage);
    }
    for (rev, cursor) in [(7, 15), (8, 12)] {
        visible.extend_from_slice(&request.visible);
        assert!(next_request(&mut visible, Some(&request), FileRev(rev), cursor).is_some());
    }
}

pub(super) struct Adapter(pub Rc<RefCell<Cache>>);

impl LineDecorationProvider for Adapter {
    fn line_decorations(&self, rows: Range<usize>, _: &App) -> Vec<LineDecoration> {
        let cache = self.0.borrow();
        if rows.contains(&cache.active_row) {
            vec![
                LineDecoration::new(cache.active_row)
                    .with_background(rgb(cache.palette.syntax.current_line).into()),
            ]
        } else {
            Vec::new()
        }
    }
}

impl InputHighlighter for Adapter {
    fn language(&self) -> SharedString {
        "typst".into()
    }
    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        let mut cache = self.0.borrow_mut();
        if let Some(edit) = edit {
            if edit.start_byte == edit.old_end_byte && edit.start_byte == edit.new_end_byte {
                return;
            }
            cache.hints.include(edit, text);
        }
        cache.analysis = None;
        cache.prepared = None;
        cache.requested.clear();
        cache.long_visible.clear();
        cache.folds.clear();
    }
    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut cache = self.0.borrow_mut();
        if !range.is_empty() {
            cache.requested.push(range.clone());
        }
        cache.runs(range.clone())
    }
    // Fold candidates are installed by apply_highlighter_fold_candidates
    // after the revision gate, never parsed from inside an edit callback.
    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.0.borrow().folds.clone()
    }

    fn syntax_contexts(&self, range: &Range<usize>) -> Option<Vec<(Range<usize>, SyntaxContext)>> {
        let cache = self.0.borrow();
        let spans = &cache.analysis.as_ref()?.spans;
        let start = spans.partition_point(|s| s.range_utf8.end <= range.start);
        Some(
            spans[start..]
                .iter()
                .take_while(|s| s.range_utf8.start < range.end)
                .filter_map(|s| {
                    let kind = match s.role {
                        SyntaxRole::String | SyntaxRole::Raw => SyntaxContext::String,
                        SyntaxRole::Comment => SyntaxContext::Comment,
                        _ => return None,
                    };
                    Some((
                        s.range_utf8.start.max(range.start)..s.range_utf8.end.min(range.end),
                        kind,
                    ))
                })
                .collect(),
        )
    }
}

impl EditorView {
    // gpui-base 1.2.0 skips InputHighlighter::styles above 10,000 bytes.
    // Its independently tracked decorations still compose with selection
    // and IME painting. Supply only the slice measured in the viewport.
    pub(super) fn refresh_long_lines(&self, cx: &mut Context<Self>) {
        let cache = self.cache.borrow();
        let mut decorations = Vec::new();
        if !cache.composing && cache.analysis.is_some() {
            for range in &cache.long_visible {
                decorations.extend(
                    cache
                        .runs(range.clone())
                        .into_iter()
                        .map(|(range, style)| TextDecoration::new(range, style)),
                );
            }
        }
        drop(cache);
        self.long_lines.set(decorations, cx);
    }
}

fn style(colors: SyntaxColorTokens, role: SyntaxRole) -> HighlightStyle {
    use SyntaxRole as R;
    let value = match role {
        R::Text => colors.text,
        R::Heading => colors.heading,
        R::Strong => colors.strong,
        R::Emphasis => colors.emphasis,
        R::Reference => colors.reference,
        R::Label => colors.label,
        R::MathDelimiter => colors.math_delimiter,
        R::MathOperator => colors.math_operator,
        R::MathSymbol => colors.math_symbol,
        R::MathVariable => colors.math_variable,
        R::Number => colors.number,
        R::Keyword => colors.keyword,
        R::Function => colors.function,
        R::String => colors.string,
        R::Comment => colors.comment,
        R::Raw => colors.raw,
        R::Link => colors.link,
        R::Punctuation => colors.punctuation,
        R::Error => colors.error,
    };
    HighlightStyle {
        color: Some(rgb(value).into()),
        font_weight: match role {
            R::Heading => Some(FontWeight::SEMIBOLD),
            R::Strong => Some(FontWeight::BOLD),
            _ => None,
        },
        font_style: (role == R::Emphasis).then_some(FontStyle::Italic),
        ..Default::default()
    }
}
