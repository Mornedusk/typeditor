//! Single-flight parsing and micro compilation are independent. Neither can
//! stall typing. The next draw requests the newest viewport after completion.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use typst_syntax::{LinkedNode, ast};

/// Only the mounted projection owns live image leases. Copying its small
/// immutable worker snapshot does not duplicate paths or image buffers.
#[derive(Default)]
pub(super) struct AtomStore(Vec<ConcealmentAtom>);

impl AtomStore {
    pub fn iter(&self) -> std::slice::Iter<'_, ConcealmentAtom> {
        self.0.iter()
    }

    fn edit(&mut self, edit: Range<usize>, inserted: usize, cx: &mut App) {
        let first = self.0.partition_point(|a| a.source.end <= edit.start);
        let end = first + self.0[first..].partition_point(|a| a.source.start < edit.end);
        if first < end {
            retire_images(
                &self.0[first..end],
                self.0[..first].iter().chain(&self.0[end..]),
                None,
                cx,
            );
            self.0.drain(first..end);
        }
        if inserted != edit.len() {
            for a in &mut self.0[first..] {
                a.source =
                    a.source.start - edit.len() + inserted..a.source.end - edit.len() + inserted;
            }
        }
    }
}

/// Merge only after verification, before publication. A broken parser
/// window can lose all later candidates to one unclosed delimiter.
fn merge_verified(
    atoms: &mut Vec<ConcealmentAtom>,
    previous: Vec<ConcealmentAtom>,
    source: &Source,
    window: Range<usize>,
    candidates: &Candidates,
) {
    atoms.sort_unstable_by_key(|a| a.source.start);
    let broken = source.root().diagnosis().errors;
    let mut retained = previous
        .into_iter()
        .filter(|a| {
            let r = &a.source;
            if r.end <= window.start || r.start >= window.end {
                return false;
            }
            let i = atoms.partition_point(|new| new.source.end <= r.start);
            if atoms.get(i).is_some_and(|new| new.source.start < r.end) {
                return false;
            }
            if !broken
                && !match a.visual {
                    AtomVisual::Math(_) => candidates.math.iter().any(|(range, _)| range == r),
                    _ => candidates.refs.iter().any(|range| range.start == r.start),
                }
            {
                return false;
            }
            source
                .text()
                .get(r.clone())
                .is_some_and(|text| ConcealmentAtom::hash(text) == a.content_hash)
        })
        .collect::<Vec<_>>();
    atoms.append(&mut retained);
}

#[derive(Default)]
pub(super) struct State {
    provider: Option<Arc<dyn WorldProvider>>,
    snapshot: Option<Arc<semantic::Publication>>,
    config: ConcealmentConfig,
    // A decoration-only request during IME leaves cursor metadata pending.
    generation: u64,
    parsed: Option<(u64, Range<usize>, Option<usize>)>,
    desired: Option<Range<usize>>,
    viewport: Range<usize>,
    ready: Option<(Range<usize>, u32)>,
    active: Option<Arc<AtomicBool>>,
    compiler: Option<math::Compiler>,
    pub uploads: vector::Uploads,
    pub atoms: AtomStore,
    labels: Arc<parking_lot::Mutex<semantic::SemanticLabelTable>>,
    pub hints: Vec<inlay::Hint>,
    pub covered: Option<Range<usize>>,
    pub incomplete: Vec<Range<usize>>,
    pub images: Vec<(Range<usize>, String)>,
}
impl State {
    pub(super) fn snapshot_for(
        &self,
        build: BuildId,
        id: FileId,
        rev: FileRev,
    ) -> Option<&Arc<semantic::Publication>> {
        self.snapshot.as_ref().filter(|s| {
            s.snapshot.id == build
                && s.snapshot
                    .source_map
                    .get(&id)
                    .is_some_and(|info| info.rev == rev)
        })
    }
    pub fn cancel(&self) {
        if let Some(active) = &self.active {
            active.store(true, Ordering::Release);
        }
    }
    pub fn retire(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        // A compiler on loan to the worker cannot upload. Its visible leases
        // remain in the atom store until the next successful publication.
        let cached = self.compiler.iter().flat_map(math::Compiler::images);
        let mut seen = rustc_hash::FxHashSet::default();
        for image in math_images(&self.atoms.0).chain(cached) {
            if seen.insert(image.id) {
                cx.drop_image(image.clone(), window.as_deref_mut());
            }
        }
        self.atoms.0.clear();
        self.uploads.clear();
    }
    pub fn refresh(&mut self) {
        self.cancel();
        self.ready = None;
        self.parsed = None;
    }
    pub fn edit(&mut self, edit: &buffer::EditShift, cx: &mut App) {
        self.generation = self.generation.wrapping_add(1);
        self.refresh();
        self.incomplete.retain_mut(|r| edit.range(r));
        let first = self
            .hints
            .partition_point(|hint| hint.at < edit.removed.start);
        self.hints
            .extract_if(first.., |hint| !edit.hint(&mut hint.at))
            .for_each(drop);
        if let Some(covered) = &mut self.covered {
            if !edit.hint(&mut covered.start) {
                covered.start = edit.removed.start;
            }
            if !edit.hint(&mut covered.end) {
                covered.end = edit.removed.start + edit.inserted;
            }
        }
        self.images.retain_mut(|(source, _)| edit.range(source));
        if edit.gaps.is_empty() {
            self.atoms.edit(edit.removed.clone(), edit.inserted, cx);
        } else {
            let removed: Vec<_> = self
                .atoms
                .0
                .extract_if(.., |a| !edit.range(&mut a.source))
                .collect();
            retire_images(&removed, self.atoms.iter(), None, cx);
        }
    }
    pub fn reset(&mut self, cx: &mut Context<EditorView>) {
        self.refresh();
        let labels = std::mem::take(&mut self.labels);
        cx.background_spawn(async move { drop(labels) }).detach();
        self.images.clear();
        retire_images(&self.atoms.0, [], None, cx);
        self.uploads.clear();
        self.atoms.0.clear();
    }
}
fn math_images<'a>(
    atoms: impl IntoIterator<Item = &'a ConcealmentAtom>,
) -> impl Iterator<Item = &'a Arc<gpui::RenderImage>> {
    atoms
        .into_iter()
        .filter_map(|atom| match &atom.visual {
            AtomVisual::Math(list) => Some(list),
            _ => None,
        })
        .flat_map(|list| list.images())
}

/// Multiple formulas can reference one cached display list. Release a GPU
/// image exactly once, and only when the final visible lease disappears.
fn retire_images<'a>(
    removed: &[ConcealmentAtom],
    retained: impl IntoIterator<Item = &'a ConcealmentAtom>,
    mut window: Option<&mut Window>,
    cx: &mut App,
) {
    let mut images: rustc_hash::FxHashMap<_, _> = math_images(removed)
        .map(|image| (image.id, image))
        .collect();
    if images.is_empty() {
        return;
    }
    for image in math_images(retained) {
        images.remove(&image.id);
    }
    for image in images.into_values() {
        cx.drop_image(image.clone(), window.as_deref_mut());
    }
}

/// Split at every folded source interval. A single visible row can represent
/// thousands of folded lines which must never be queued for micro layout.
fn exposed(range: Range<usize>, folds: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut at = range.start;
    let mut visible = Vec::new();
    for r in folds {
        if r.start >= range.end {
            break;
        }
        if r.start > at {
            visible.push(at..r.start);
        }
        at = at.max(r.end);
    }
    if at < range.end {
        visible.push(at..range.end);
    }
    visible
}

/// Typst may absorb otherwise intact siblings into an unclosed call,
/// string or block. Use shifted ink only inside those damaged expressions.
/// Fresh siblings, newly exposed bytes and new error markers still publish.
fn preserve_incomplete(result: &mut syntax::Analysis, previous: &[SyntaxSpan]) {
    if result.incomplete.is_empty() {
        return;
    }
    let mut ink = Vec::with_capacity(result.spans.len());
    let mut old = previous;
    let mut parts = result.incomplete.as_slice();
    for mut span in result.spans.drain(..) {
        let r = &mut span.range_utf8;
        while let (Some(prior), Some(part)) = (old.first(), parts.first()) {
            let p = &prior.range_utf8;
            if p.end <= r.start || matches!(prior.role, SyntaxRole::Text | SyntaxRole::Error) {
                old = &old[1..];
            } else if part.end <= r.start {
                parts = &parts[1..];
            } else if p.start >= r.end || part.start >= r.end {
                break;
            } else if p.end <= part.start {
                old = &old[1..];
            } else if part.end <= p.start {
                parts = &parts[1..];
            } else {
                let start = r.start.max(p.start).max(part.start);
                let end = r.end.min(p.end).min(part.end);
                if r.start < start {
                    ink.push(SyntaxSpan {
                        range_utf8: r.start..start,
                        role: span.role,
                    });
                }
                ink.push(SyntaxSpan {
                    range_utf8: start..end,
                    role: prior.role,
                });
                r.start = end;
                if end == r.end {
                    break;
                }
            }
        }
        if r.start < r.end {
            ink.push(span);
        }
    }
    result.spans = ink;
}

#[derive(Default)]
struct Candidates {
    uncertain_from: Option<usize>,
    math: Vec<(Range<usize>, bool)>,
    refs: Vec<Range<usize>>,
    images: Vec<(Range<usize>, String)>,
}

// Typst marks an unmatched opening dollar as an error. It can also
// consume a later opener as a closer and report the error on the last
// dollar of that line instead. Only inspect actual equation siblings:
// escapes, raw text, strings and comments cannot introduce delimiters.
fn unclosed_math(node: &LinkedNode<'_>, text: &str, verified: &[usize]) -> Option<usize> {
    use typst_syntax::SyntaxKind as K;
    if !node.diagnosis().errors {
        return None;
    }
    if node.kind() == K::Equation
        && node
            .get()
            .children()
            .next()
            .is_some_and(|n| n.kind() == K::Error)
    {
        return Some(node.range().start);
    }
    let (broken, error) = node
        .children()
        .find_map(|child| unclosed_math(&child, text, verified).map(|at| (child, at)))?;
    let mut boundary = error;
    if broken.kind() != K::Equation {
        return Some(boundary);
    }
    let mut next = boundary;
    for eq in node
        .children()
        .rev()
        .filter(|child| child.kind() == K::Equation && child.range().end <= error)
    {
        let r = eq.range();
        if verified.binary_search(&r.start).is_ok() {
            // An intact opener still paired as an opener is a hard boundary.
            break;
        }
        let Some(body) = text[r.clone()]
            .strip_prefix('$')
            .and_then(|s| s.strip_suffix('$'))
        else {
            break;
        };
        let close = r.end - 1;
        // Shifted, intact atom delimiters disambiguate even a single line.
        if verified.binary_search(&close).is_ok() {
            boundary = r.start;
        }
        // On a cold document recover a dangling end-of-line opener when
        // the following line has its own balanced inline pairs. A display
        // with its closing delimiter on a line of its own stays intact.
        let between = &text[r.end..next];
        if between.contains(['\n', '\r']) {
            break;
        }
        if body
            .trim_start_matches([' ', '\t'])
            .starts_with(['\n', '\r'])
            && (body.trim().is_empty()
                || body
                    .rsplit(['\r', '\n'])
                    .next()
                    .is_some_and(|s| !s.trim().is_empty()))
            && !between.is_empty()
            && between.trim() == between
        {
            return Some(r.start);
        }
        next = r.start;
    }
    Some(boundary)
}

impl Candidates {
    fn new(source: &Source, verified: &[usize]) -> Self {
        let uncertain_from =
            unclosed_math(&LinkedNode::new(source.root()), source.text(), verified);
        Self {
            uncertain_from,
            ..Self::default()
        }
    }

    fn walk(
        &mut self,
        node: &LinkedNode<'_>,
        base: usize,
        visible: &Range<usize>,
        src: &str,
        config: ConcealmentConfig,
    ) {
        let mut range = base + node.range().start..base + node.range().end;
        if range.end <= visible.start
            || visible.end <= range.start
            || self.math.len() + self.refs.len() + self.images.len() >= 256
        {
            return;
        }
        if let Some(eq) = node.get().cast::<ast::Equation>() {
            if !node.diagnosis().errors
                && self.uncertain_from.is_none_or(|at| range.start < at)
                && range.len() <= 8192
                && match config.math_mode {
                    MathConcealMode::Off => false,
                    MathConcealMode::DisplayOnly => eq.block(),
                    MathConcealMode::All => true,
                }
            {
                self.math.push((range, eq.block()));
            }
            return;
        }
        if !node.diagnosis().errors {
            if config.refs_and_citations && node.get().cast::<ast::Ref>().is_some() {
                self.refs.push(range);
                return;
            }
            if let Some(call) = node.get().cast::<ast::FuncCall>()
                && let ast::Expr::Ident(name) = call.callee()
                && range.start > 0
                && src.as_bytes().get(range.start - 1) == Some(&b'#')
            {
                range.start -= 1;
                match name.get().as_str() {
                    "ref" if config.refs_and_citations => {
                        self.refs.push(range);
                        return;
                    }
                    "footnote" if config.footnotes => {
                        self.refs.push(range);
                        return;
                    }
                    "image" if config.image_hover => {
                        if let Some(ast::Arg::Pos(ast::Expr::Str(path))) = call
                            .args()
                            .items()
                            .find(|it| matches!(it, ast::Arg::Pos(_)))
                        {
                            use typst_syntax::ast::AstNode;
                            if let Some(n) = node.find(path.span()) {
                                self.images.push((
                                    base + n.range().start..base + n.range().end,
                                    path.get().to_string(),
                                ));
                            }
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }
        for child in node.children() {
            if child.offset() + base >= visible.end {
                break;
            }
            self.walk(&child, base, visible, src, config);
        }
    }
}

/// Ten context lines are cheap only on short paragraphs. Bound the source
/// parsed for styles and math together, so edits never have to shift
/// an entire chapter of offscreen spans. Align overscan to stable blocks to
/// avoid cancelling the worker on every sub-row scroll.
pub(super) fn analysis_range(
    src: &Rope,
    visible: &Range<usize>,
    lines: Range<usize>,
) -> Range<usize> {
    const BLOCK: usize = 4096;
    let left = (visible.start / BLOCK).saturating_sub(1) * BLOCK;
    let right = (visible.end.div_ceil(BLOCK) + 1) * BLOCK;
    let start = src.line_start_offset(lines.start.saturating_sub(10));
    let end = src.line_start_offset(lines.end + 10);
    src.floor_char_boundary(left.max(start))..src.ceil_char_boundary(right.min(end))
}

impl EditorView {
    pub fn set_world_provider(
        &mut self,
        provider: Option<Arc<dyn WorldProvider>>,
        cx: &mut Context<Self>,
    ) {
        if same(&self.analysis.provider, &provider) {
            return;
        }
        if provider.is_none() {
            self.set_preview_snapshot(None, cx);
        }
        let old = std::mem::replace(&mut self.analysis.provider, provider);
        self.analysis.reset(cx);
        self.projection.replacements_changed();
        self.ide.dismiss(cx);
        let cache = self.analysis.compiler.take();
        cx.background_spawn(async move { drop((old, cache)) })
            .detach();
        cx.notify();
    }
    pub fn set_preview_snapshot(
        &mut self,
        snapshot: Option<Arc<PreviewSnapshot>>,
        cx: &mut Context<Self>,
    ) {
        let snapshot = snapshot.map(semantic::Publication::shared);
        if same(&self.analysis.snapshot, &snapshot) {
            return;
        }
        if let (Some(old), Some(new)) = (&self.analysis.snapshot, &snapshot)
            && (new.snapshot.id, new.snapshot.sequence) <= (old.snapshot.id, old.snapshot.sequence)
        {
            return;
        }
        let old = std::mem::replace(&mut self.analysis.snapshot, snapshot);
        cx.background_spawn(async move { drop(old) }).detach();
        self.analysis.refresh();
        self.ide.leave(cx);
        cx.notify();
    }
    pub fn set_concealment_config(&mut self, config: ConcealmentConfig, cx: &mut Context<Self>) {
        if config == self.analysis.config {
            return;
        }
        self.analysis.config = config;
        self.analysis.reset(cx);
        self.projection.replacements_changed();
        self.ide.leave(cx);
        cx.notify();
    }
    pub fn concealment_config(&self) -> ConcealmentConfig {
        self.analysis.config
    }
    pub(super) fn image_request(&self, byte: usize) -> Option<(String, Arc<dyn WorldProvider>)> {
        let (_, path) = self
            .analysis
            .images
            .iter()
            .find(|(r, _)| r.contains(&byte))?;
        Some((path.clone(), self.analysis.provider.clone()?))
    }
    pub(super) fn analyze(&mut self, visible: Range<usize>, cx: &mut Context<Self>) {
        let src = &self.committed;
        // An edit immediately followed by preedit may still need its first
        // parse. Never send temporary bytes or projected offsets to Typst.
        let visible = match &self.ime.preedit {
            Some(p) => p.source_window(src.len(), visible),
            None => visible,
        };
        let first = src.offset_to_point(visible.start.min(src.len())).row;
        let last = src.offset_to_point(visible.end.min(src.len())).row;
        self.request_hints(first..last + 1, cx);
        let src = &self.committed;
        let range = analysis_range(src, &visible, first..last + 1);
        let cursor = self.selection().head_utf8;
        let request = (
            self.analysis.generation,
            range.clone(),
            (!self.ime.composing).then_some(cursor),
        );
        let mini = if self.ime.composing {
            None
        } else {
            self.chrome.set_projection(&self.projection, src);
            self.chrome.request(
                first..last + 1,
                src.lines_len(),
                self.scale,
                self.palette.syntax,
                self.typography.as_ref().map_or(2, |t| t.tab_width),
                cx,
            )
        };
        let state = &mut self.analysis;
        state.viewport = visible;
        if state.desired.as_ref() != Some(&range) {
            state.cancel();
            state.desired = Some(range.clone());
        }
        let need_visual = !self.ime.composing
            && state.ready.as_ref() != Some(&(range.clone(), self.scale.to_bits()))
            && state.active.is_none();
        if state
            .parsed
            .as_ref()
            .is_some_and(|(generation, window, head)| {
                *generation == state.generation
                    && *window == range
                    && (self.ime.composing || *head == Some(cursor))
            })
            && !need_visual
            && mini.is_none()
        {
            return;
        }
        let Some(mut parser) = self.parser.take() else {
            return;
        };
        state.parsed = Some(request);
        let q = syntax::Request {
            rev: self.rev,
            cursor,
            visible: exposed(range.clone(), &self.decorations.folded),
        };
        let epoch = self.document_epoch;
        let generation = state.generation;
        let id = self.id;
        let text = self.snapshot();
        let dirty = std::mem::take(&mut self.dirty);
        let changed = self.clusters.pending.clone();
        let config = self.analysis.config;
        let mut verified = Vec::new();
        if need_visual {
            verified.extend(self.analysis.atoms.iter().filter_map(|atom| {
                matches!(atom.visual, AtomVisual::Math(_)).then_some(atom.source.start)
            }));
        }
        let work = cx.background_spawn(async move {
            let (a, f) = parser.analyze(id, text.clone(), q, dirty);
            let clusters = changed.and_then(|range| {
                let source = parser.source()?;
                Some(projection::ClusterIndex::scan(
                    source.text().get(range.clone())?,
                    range.start,
                ))
            });
            let mini = mini.map(|mut request| {
                if let Some(lines) = &a.reparsed {
                    request.invalidate(lines);
                }
                request.render(&text, &parser)
            });
            let visual = need_visual.then(|| {
                let Some(source) = parser.source() else {
                    return Candidates::default();
                };
                let mut jobs = Candidates::new(&source, &verified);
                for r in &a.request.visible {
                    let (root, base) = parser.window(r.clone());
                    jobs.walk(&LinkedNode::new(&root), base, r, source.text(), config);
                }
                jobs
            });
            (parser, a, f, visual, mini, clusters)
        });
        cx.spawn(async move |view, cx| {
            let (parser, mut result, folds, visual, mini, clusters) = work.await;
            let _ = view.update(cx, move |this, cx| {
                if this.document_epoch != epoch {
                    cx.background_spawn(async move { drop((parser, mini)) })
                        .detach();
                    return;
                }
                this.parser = Some(parser);
                if let Some(lines) = &result.reparsed {
                    this.chrome.map.invalidate(lines);
                }
                if this.analysis.generation != generation {
                    if mini.is_some() {
                        cx.background_spawn(async move { drop(mini) }).detach();
                    }
                } else {
                    if let Some(clusters) = clusters {
                        this.clusters.install(clusters);
                        this.projection.replacements_changed();
                    }
                    if let Some(mini) = mini {
                        this.chrome.map.install(mini, cx);
                    }
                    if let Some(folds) = folds {
                        this.decorations.folds = folds
                    }
                    if this.analysis.desired.as_ref() == Some(&range) {
                        preserve_incomplete(&mut result, &this.decorations.spans);
                        this.analysis.incomplete = result.incomplete;
                        this.decorations.spans = result.spans;
                        if let Some(pre) = &mut this.ime.preedit {
                            pre.project_spans(this.committed.len(), &this.decorations.spans);
                            if let Some((_, _, head)) = &mut this.analysis.parsed {
                                *head = None;
                            }
                        } else if this.selection.head_utf8 == result.request.cursor {
                            this.decorations.pair = result.pair;
                            if this.selection.mode != result.mode {
                                this.selection.mode = result.mode;
                                cx.emit(EditorEvent::SyntaxModeChanged);
                            }
                        }
                        if let Some(jobs) = visual
                            && !this.ime.composing
                            && this.analysis.config == config
                            && this.analysis.parsed.is_some()
                        {
                            this.start_visuals(range, jobs, cx);
                        }
                    } else {
                        // The parser advanced, but this frame never published.
                        // Request it again after a scroll back.
                        this.analysis.parsed = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn start_visuals(&mut self, range: Range<usize>, mut jobs: Candidates, cx: &mut Context<Self>) {
        let state = &mut self.analysis;
        let key = (range.clone(), self.scale.to_bits());
        if state.active.is_some() || state.ready.as_ref() == Some(&key) {
            return;
        }
        if jobs.refs.is_empty() && jobs.math.is_empty() && state.atoms.0.is_empty() {
            state.ready = Some(key);
            state.images = jobs.images;
            return;
        }
        let Some(parser) = self.parser.as_ref() else {
            return;
        };
        let Some(source) = parser.source() else {
            return;
        };
        let previous = state.atoms.0.clone();
        let labels = state.labels.clone();
        let viewport = state.viewport.clone();
        let config = state.config;
        let strings = self.strings.clone();
        let stop = Arc::new(AtomicBool::new(false));
        state.active = Some(stop.clone());
        let mut compiler = state.compiler.take();
        let build = self.build;
        let generation = state.generation;
        let snapshot = state.snapshot_for(build, self.id, self.rev).cloned();
        let provider = state.provider.clone();
        let current_provider = provider.clone();
        let scale = self.scale;
        let size = self.palette.metrics.editor_font_size;
        let fg = self.palette.syntax.text;
        let work = cx.background_spawn(async move {
            let mut atoms = vec![];
            if !jobs.refs.is_empty() && !stop.load(Ordering::Acquire) {
                atoms = semantic::resolve(
                    &source,
                    &jobs.refs,
                    snapshot.as_deref(),
                    provider.as_deref(),
                    build,
                    config,
                    strings.as_ref(),
                );
            }
            if let Some(snap) = snapshot.as_deref()
                && !atoms.is_empty()
            {
                labels.lock().update(source.text(), &snap.snapshot, &atoms);
            }
            jobs.math.sort_by_key(|(r, _)| {
                r.start.saturating_sub(viewport.end) + viewport.start.saturating_sub(r.end)
            });
            // Feed at most 32 candidates per batch, checking cancellation
            // before every call into non-preemptible Typst layout.
            for (r, display) in jobs.math.chunks(32).flatten().cloned() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if let Some(list) = compiler.get_or_insert_with(Default::default).compile(
                    crate::view::math::FormulaRequest {
                        source: &source,
                        range: r.clone(),
                        display,
                        provider: provider.as_deref(),
                        build,
                        size,
                        fg,
                        scale,
                    },
                ) && let Some(atom) =
                    ConcealmentAtom::new(source.text(), r, AtomVisual::Math(list))
                {
                    atoms.push(atom);
                }
            }
            merge_verified(&mut atoms, previous, &source, range, &jobs);
            if snapshot.is_none() && !jobs.refs.is_empty() {
                labels.lock().restore(source.text(), &jobs.refs, &mut atoms);
            }
            atoms.sort_unstable_by_key(|a| a.source.start);
            (compiler, atoms, jobs.images, stop)
        });
        cx.spawn(async move |view, cx| {
            let (compiler, atoms, images, stop) = work.await;
            let _ = view.update(cx, move |this, cx| {
                let state = &mut this.analysis;
                state.active = None;
                if same(&state.provider, &current_provider) {
                    state.compiler = compiler;
                    if !stop.load(Ordering::Acquire)
                        && !this.ime.composing
                        && state.generation == generation
                        && this.build == build
                        && state.desired.as_ref() == Some(&key.0)
                        && this.scale.to_bits() == key.1
                    {
                        state.ready = Some(key);
                        retire_images(&state.atoms.0, &atoms, None, cx);
                        state.atoms = AtomStore(atoms);
                        this.projection.replacements_changed();
                        state.images = images;
                    }
                } else {
                    cx.background_spawn(async move { drop((compiler, atoms)) })
                        .detach();
                }
                cx.notify();
            });
        })
        .detach();
    }
}
fn same<T: ?Sized>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_inside_window_update_retires_cached_and_mounted_math_images() {
        let (_app, mut visual, editor) =
            crate::view::tests::mounted("Text $x$ and $frac(a,b)$ and $x$.");
        let weak = editor.downgrade();
        let images = visual.update(|window, cx| {
            let state = &editor.read(cx).analysis;
            // Keep CPU leases alive so weak image cleanup cannot mask a missed GPU drop.
            let images = state
                .compiler
                .as_ref()
                .unwrap()
                .images()
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(images.len(), 2);
            assert_eq!(math_images(&state.atoms.0).count(), 3);
            assert!(
                images
                    .iter()
                    .all(|image| window.has_image_atlas_entry(image))
            );
            // Leave the fraction only in the compiler cache. The other two
            // mounted atoms share an image and must be retired together.
            editor.update(cx, |view, _| {
                view.analysis.atoms.0.remove(1);
            });
            window.replace_root(cx, |_, _| gpui::Empty);
            drop(editor);
            images
        });
        visual.run_until_parked();
        visual.update(|window, _| {
            assert!(weak.upgrade().is_none());
            assert!(
                images
                    .iter()
                    .all(|image| !window.has_image_atlas_entry(image))
            );
        });
    }

    #[test]
    fn long_paragraph_analysis_has_stable_utf8_bounded_overscan() {
        let text = Rope::from("前言\n");
        assert_eq!(analysis_range(&text, &(0..0), 0..1), 0..text.len());
        let text = Rope::from("中".repeat(350_000).as_str());
        let viewport = 500_001..503_001;
        let band = analysis_range(&text, &viewport, 0..1);
        assert!(band.start + 4096 <= viewport.start && band.end >= viewport.end + 4096);
        assert!(band.len() <= viewport.len() + 4 * 4096 + 6);
        assert!(text.is_char_boundary(band.start) && text.is_char_boundary(band.end));
        assert_eq!(band, analysis_range(&text, &(500_031..503_031), 0..1));
    }
    fn extract(s: &str, r: Range<usize>, config: ConcealmentConfig) -> Candidates {
        let source = Source::detached(s);
        let mut c = Candidates::new(&source, &[]);
        c.walk(
            &LinkedNode::new(source.root()),
            0,
            &r,
            source.text(),
            config,
        );
        c
    }
    #[test]
    fn inserted_dollar_cannot_replace_verified_equations_with_inverted_pairs() {
        let text = "前面 \n分析 $W_2$ 和 $W_3$ 模式";
        let at = "前面 ".len();
        let (app, mut visual, editor) = crate::view::tests::mounted(text);
        let formulas = |v: &EditorView| {
            let source = v.snapshot().to_string();
            v.analysis
                .atoms
                .iter()
                .filter_map(|atom| {
                    let AtomVisual::Math(list) = &atom.visual else {
                        return None;
                    };
                    Some((source[atom.source.clone()].to_string(), Arc::as_ptr(list)))
                })
                .collect::<Vec<_>>()
        };
        let before = app.read(|cx| formulas(editor.read(cx)));
        assert_eq!(
            before.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
            ["$W_2$", "$W_3$"]
        );
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(at..at), "$", w, cx));
            })
        });
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(
                Candidates::new(&v.parser.as_ref().unwrap().source().unwrap(), &[]).uncertain_from,
                Some(at)
            );
            assert_eq!(formulas(v), before);
        });
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(at + 1..at + 1), "x$", w, cx));
            })
        });
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(
                Candidates::new(&v.parser.as_ref().unwrap().source().unwrap(), &[]).uncertain_from,
                None
            );
            assert_eq!(
                formulas(v)
                    .iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<Vec<_>>(),
                ["$x$", "$W_2$", "$W_3$"]
            );
        });
    }
    #[test]
    fn unclosed_dollar_later_allows_replacing_earlier_formula() {
        let text = "$x$\nlater ";
        let (app, mut visual, editor) = crate::view::tests::mounted(text);
        for (range, value, expected) in [(text.len()..text.len(), "$", "$x$"), (0..3, "$z$", "$z$")]
        {
            visual.update(|w, cx| {
                editor.update(cx, |v, cx| {
                    assert!(v.insert_text(Some(range), value, w, cx));
                    let end = v.committed.len();
                    v.select_range(end..end, w, cx);
                })
            });
            visual.run_until_parked();
            app.read(|cx| {
                let view = editor.read(cx);
                let [atom] = view.analysis.atoms.0.as_slice() else {
                    panic!("expected one rendered formula")
                };
                assert!(matches!(atom.visual, AtomVisual::Math(_)));
                assert_eq!(&view.snapshot().to_string()[atom.source.clone()], expected);
            });
        }
    }

    #[test]
    fn unclosed_dollar_later_allows_inserting_balanced_formula_before_break() {
        let text = "前面 $\n分析 $W_2$ 和 $W_3$ 模式";
        let (app, mut visual, editor) = crate::view::tests::mounted(text);
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(0..0), "$y$ ", w, cx));
                let end = v.committed.len();
                v.select_range(end..end, w, cx);
            })
        });
        visual.run_until_parked();
        app.read(|cx| {
            let view = editor.read(cx);
            let source = view.snapshot().to_string();
            let rendered = view
                .analysis
                .atoms
                .iter()
                .map(|a| &source[a.source.clone()])
                .collect::<Vec<_>>();
            assert_eq!(rendered, ["$y$"]);
        });
    }

    #[test]
    fn delimiter_recovery_ignores_non_math_dollars_and_preserves_balanced_displays() {
        let s = "\\$ `$` // $\n```\n$\n```\n/* $ */\n$x$\n$\n x + y\n$\nend $";
        let c = extract(s, 0..s.len(), Default::default());
        assert_eq!(c.uncertain_from, s.rfind('$'));
        assert_eq!(c.math.len(), 2);
        let s = "$\n a + b $ then $";
        let c = extract(s, 0..s.len(), Default::default());
        assert_eq!(c.uncertain_from, s.rfind('$'));
        assert_eq!(c.math.len(), 1);
        let s = "$y$\n$\n$W_2$ 和 $W_3$";
        let c = extract(s, 0..s.len(), Default::default());
        assert_eq!(c.uncertain_from, Some(4));
        assert_eq!(c.math.len(), 1);
    }

    #[test]
    fn viewport_inspects_real_ast_including_outer_delimiters() {
        let s = "中文 $E -> H -> W_1$\n$\n a/b\n$\n@bib #ref(<fig>) #footnote[注] #image(\"a b.png\", width: 5cm)\n`$code$` // $comment$\n";
        let c = extract(s, 0..s.len(), Default::default());
        assert_eq!(c.math.len(), 2);
        assert_eq!(&s[c.math[0].0.clone()], "$E -> H -> W_1$");
        assert_eq!(
            c.refs.iter().map(|r| &s[r.clone()]).collect::<Vec<_>>(),
            ["@bib", "#ref(<fig>)", "#footnote[注]"]
        );
        assert_eq!(c.images.len(), 1);
        assert_eq!(&s[c.images[0].0.clone()], "\"a b.png\"");
        let p = s.find("a/b").unwrap();
        let c = extract(
            s,
            p..p + 1,
            ConcealmentConfig {
                math_mode: MathConcealMode::DisplayOnly,
                ..Default::default()
            },
        );
        assert_eq!(c.math.len(), 1);
        assert!(c.math[0].1);
        assert!(c.refs.is_empty());
    }
    #[test]
    fn config_disables_all_atom_kinds_and_thumbnail_requests() {
        let s = "$x$ @a #footnote[ok] #image(\"z.png\")";
        let c = extract(
            s,
            0..s.len(),
            ConcealmentConfig {
                math_mode: MathConcealMode::Off,
                refs_and_citations: false,
                footnotes: false,
                image_hover: false,
            },
        );
        assert!(c.math.is_empty() && c.refs.is_empty() && c.images.is_empty());
    }
    #[test]
    fn nested_folded_regions_never_queue_their_hidden_source() {
        assert_eq!(
            exposed(4..150000, &[0..10, 15..149990, 18..100, 149992..150100]),
            [10..15, 149990..149992]
        );
        assert!(exposed(9..11, &[0..100, 1..22]).is_empty());
    }
    #[test]
    fn five_thousand_equations_only_extract_the_requested_window() {
        let s = "$x$\n".repeat(5000);
        let src = Source::detached(&s);
        let mut parser = syntax::Parser::seeded(Some(src.clone()));
        let viewport = 4 * 2400..4 * 2421;
        let request = syntax::Request {
            rev: FileRev(5),
            visible: vec![viewport.clone()],
            cursor: viewport.start,
        };
        parser.analyze(
            src.id(),
            Rope::from(s.as_str()),
            request,
            Default::default(),
        );
        let (node, base) = parser.window(viewport.clone());
        let mut c = Candidates::default();
        c.walk(
            &LinkedNode::new(&node),
            base,
            &viewport,
            &s,
            Default::default(),
        );
        assert_eq!(c.math.len(), 21);
        assert!(c.math.iter().all(|(r, _)| viewport.contains(&r.start)));
    }
}
