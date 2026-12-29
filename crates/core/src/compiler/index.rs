use super::dag;
use crate::contracts::*;
use std::{
    cell::LazyCell,
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};
use typst::{
    WorldExt,
    diag::{self, SourceDiagnostic},
    foundations::{NativeElement, Selector, Smart, StyleChain},
    math::EquationElem,
    model::{FigureElem, FigureKind, HeadingElem, TableElem},
};
use typst_syntax::{
    DiagSpan, Lines, LinkedNode, Source, SyntaxKind,
    ast::{Arg, Expr, FuncCall, Heading},
};

fn hash(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

pub(super) fn pages(doc: &PagedDocument) -> Result<PageIndex, InvalidPage> {
    let meta: Vec<_> = doc
        .pages()
        .iter()
        .map(|page| PageMeta {
            width_pt: page.frame.width().to_pt(),
            height_pt: page.frame.height().to_pt(),
            structural_hash: hash(page),
        })
        .collect();
    PageIndex::new(meta)
}

pub(super) fn project_error(message: String) -> DiagnosticItem {
    DiagnosticItem {
        file_path: None,
        severity: Severity::Error,
        line: None,
        col: None,
        byte_range: None,
        message,
        hints: Vec::new(),
    }
}

pub(super) fn location(
    world: &dyn FrozenWorld,
    file_id: FileId,
    byte_offset: usize,
) -> Option<SourceLocation> {
    let path = world.path_for(file_id)?;
    let (line, col) = if let Ok(src) = world.source(file_id) {
        src.lines().byte_to_line_column(byte_offset)?
    } else {
        // External ranges (e.g. invalid bibliography data) need not be Typst.
        let bytes = world.file(file_id).ok()?;
        Lines::new(std::str::from_utf8(&bytes).ok()?).byte_to_line_column(byte_offset)?
    };
    Some(SourceLocation {
        file_id,
        path,
        byte_offset,
        line,
        col,
    })
}

pub(super) fn diagnostic(world: &dyn FrozenWorld, d: &SourceDiagnostic) -> DiagnosticItem {
    let resolve = |span: DiagSpan| location(world, span.id()?, world.range(span)?.start);
    let loc = resolve(d.span);
    DiagnosticItem {
        severity: match d.severity {
            diag::Severity::Error => Severity::Error,
            diag::Severity::Warning => Severity::Warning,
        },
        file_path: d.span.id().and_then(|id| world.path_for(id)),
        line: loc.as_ref().map(|l| l.line),
        col: loc.as_ref().map(|l| l.col),
        byte_range: world.range(d.span),
        message: d.message.to_string(),
        hints: d
            .hints
            .iter()
            .map(|h| DiagnosticHint {
                message: h.v.to_string(),
                location: resolve(h.span),
            })
            .collect(),
    }
}

#[derive(Clone)]
struct Interval {
    start: usize,
    end: usize,
    item: usize,
}
struct Node {
    center: usize,
    by_start: Vec<Interval>,
    by_end: Vec<Interval>,
    left: Option<Box<Node>>,
    right: Option<Box<Node>>,
}

impl Node {
    // Input sorted by start. Every interval crosses exactly one split point.
    fn build(items: Vec<Interval>) -> Option<Box<Self>> {
        let center = items.get(items.len() / 2)?.start;
        let (mut left, mut right, mut by_start) = (vec![], vec![], vec![]);
        for i in items {
            if i.end <= center {
                left.push(i)
            } else if i.start > center {
                right.push(i)
            } else {
                by_start.push(i)
            }
        }
        let mut by_end = by_start.clone();
        by_end.sort_unstable_by_key(|i| std::cmp::Reverse(i.end));
        Some(Box::new(Self {
            center,
            by_start,
            by_end,
            left: Self::build(left),
            right: Self::build(right),
        }))
    }
    fn visit(&self, range: &Range<usize>, hit: &mut impl FnMut(usize)) {
        if range.start <= self.center {
            for i in self.by_start.iter().take_while(|i| i.start < range.end) {
                hit(i.item)
            }
            if range.start < self.center
                && let Some(l) = &self.left
            {
                l.visit(range, hit)
            }
        } else {
            for i in self.by_end.iter().take_while(|i| i.end > range.start) {
                hit(i.item)
            }
        }
        if range.end > self.center
            && let Some(r) = &self.right
        {
            r.visit(range, hit)
        }
    }
}

/// Per-file centered interval trees, including zero-width insertion errors.
pub struct DiagnosticIndex {
    pub id: BuildId,
    items: Arc<[DiagnosticItem]>,
    files: HashMap<FileId, (FileRev, Box<Node>)>,
}
impl DiagnosticIndex {
    pub fn new(id: BuildId, sources: &SourceMap, items: Arc<[DiagnosticItem]>) -> Self {
        let mut groups: HashMap<_, Vec<_>> = HashMap::new();
        for (item, d) in items.iter().enumerate() {
            if let (Some(path), Some(range)) = (&d.file_path, &d.byte_range)
                && range.start < usize::MAX
                && range.start <= range.end
            {
                groups.entry(path).or_default().push(Interval {
                    start: range.start,
                    end: range.end.max(range.start + 1),
                    item,
                });
            }
        }
        let files = sources
            .iter()
            .filter_map(|(file, s)| {
                let mut intervals = groups.get(&s.path)?.clone();
                intervals.sort_unstable_by_key(|i| i.start);
                Some((*file, (s.rev, Node::build(intervals)?)))
            })
            .collect();
        Self { id, items, files }
    }
    /// Visits only intersecting diagnostics. A stale file revision yields no marks.
    pub fn visit<'a>(
        &'a self,
        file: FileId,
        rev: FileRev,
        visible: Range<usize>,
        mut hit: impl FnMut(&'a DiagnosticItem),
    ) {
        if !visible.is_empty()
            && let Some((r, tree)) = self.files.get(&file)
            && *r == rev
        {
            tree.visit(&visible, &mut |i| hit(&self.items[i]))
        }
    }
}

// Predict literal calls without evaluating code. The synthesized figure kind
// in the document supersedes this guess for aliases, set rules and functions.
fn syntax_figure_kind(call: FuncCall<'_>) -> OutlineKind {
    fn table_body(expr: Expr<'_>) -> bool {
        match expr {
            Expr::FuncCall(call) => {
                matches!(call.callee(), Expr::Ident(id) if id.as_str() == "table")
            }
            Expr::ContentBlock(block) => block.body().exprs().any(table_body),
            Expr::Parenthesized(group) => table_body(group.expr()),
            _ => false,
        }
    }
    let mut table = false;
    for arg in call.args().items() {
        match arg {
            Arg::Named(pair) if pair.name().as_str() == "kind" => match pair.expr() {
                Expr::Auto(_) => {}
                Expr::Ident(id) if id.as_str() == "table" => return OutlineKind::Table,
                _ => return OutlineKind::Figure,
            },
            Arg::Pos(body) => table |= table_body(body),
            _ => {}
        }
    }
    if table {
        OutlineKind::Table
    } else {
        OutlineKind::Figure
    }
}

/// Fast source-only outline. Run on the VFS syntax worker after Source::edit.
/// With no layout each item has a source identity and no physical page.
pub fn syntax_outline(source: &Source) -> Vec<OutlineEntry> {
    fn collect(
        node: LinkedNode<'_>,
        src: &Source,
        out: &mut Vec<OutlineEntry>,
        mut in_figure: bool,
    ) {
        let text = || src.text().get(node.range()).unwrap_or_default();
        let item = match node.kind() {
            SyntaxKind::Heading => {
                let level = node.cast::<Heading>().map_or(1, |h| h.depth().get() as u32);
                Some((
                    OutlineKind::Heading,
                    level,
                    text().trim_start_matches('=').trim(),
                ))
            }
            SyntaxKind::Label => Some((OutlineKind::Label, 0, text().trim_matches(['<', '>']))),
            SyntaxKind::Equation => {
                Some((OutlineKind::Equation, 0, text().trim_matches('$').trim()))
            }
            SyntaxKind::FuncCall => node
                .cast::<FuncCall>()
                .and_then(|call| match call.callee() {
                    Expr::Ident(id) if id.as_str() == "figure" => {
                        in_figure = true;
                        Some((syntax_figure_kind(call), 0, text()))
                    }
                    Expr::Ident(id) if id.as_str() == "table" && !in_figure => {
                        Some((OutlineKind::Table, 0, text()))
                    }
                    Expr::Ident(id) if id.as_str() == "heading" => {
                        Some((OutlineKind::Heading, 1, text()))
                    }
                    Expr::FieldAccess(field)
                        if field.field().as_str() == "equation"
                            && matches!(field.target(), Expr::Ident(id) if id.as_str() == "math") =>
                    {
                        Some((OutlineKind::Equation, 0, text()))
                    }
                    _ => None,
                }),
            _ => None,
        };
        if let Some((kind, level, title)) = item {
            out.push(OutlineEntry {
                id: hash((node.span(), kind, 0usize)),
                level,
                title: title.chars().take(512).collect(),
                page: None,
                file_id: src.id(),
                byte_offset: node.offset(),
                kind,
            });
        }
        for child in node.children() {
            collect(child, src, out, in_figure)
        }
    }
    let mut items = vec![];
    collect(LinkedNode::new(source.root()), source, &mut items, false);
    items
}

#[derive(Debug, Clone)]
pub enum SearchHit {
    File(FileId, PathBuf),
    Outline(usize),
    Bibliography { key: String, title: Option<String> },
}

/// Immutable, versioned index. Outline hits reference `outline` by row.
/// A page of results contains at most 100 items, in document order.
#[derive(Default)]
pub struct SearchIndex {
    pub outline: Arc<[OutlineEntry]>,
    rows: Vec<(String, SearchHit)>,
    by_source: HashMap<FileId, Vec<usize>>,
    by_page: Vec<(u32, f64, usize)>,
}
impl SearchIndex {
    pub fn search(&self, query: &str, skip: usize) -> Vec<&SearchHit> {
        let (prefix, q) = match query.chars().next() {
            Some(p @ ('/' | '#' | '@')) => (Some(p), &query[1..]),
            _ => (None, query),
        };
        let q = q.trim().to_lowercase();
        self.rows
            .iter()
            .filter_map(|(key, row)| {
                let kind = match row {
                    SearchHit::File(..) => '/',
                    SearchHit::Outline(i) if self.outline[*i].kind != OutlineKind::Label => '#',
                    _ => '@',
                };
                if prefix.is_some_and(|p| p != kind) {
                    return None;
                }
                let mut chars = key.chars();
                q.chars().all(|c| chars.any(|k| c == k)).then_some(row)
            })
            .skip(skip)
            .take(100)
            .collect()
    }
    pub fn heading_at_source(&self, file: FileId, offset: usize) -> Option<&OutlineEntry> {
        let rows = self.by_source.get(&file)?;
        let end = rows.partition_point(|&i| self.outline[i].byte_offset <= offset);
        self.outline.get(*rows[..end].last()?)
    }
    /// Last physical heading at or above a manual reading position.
    pub fn heading_at_page(&self, page: u32, y_pt: f64) -> Option<&OutlineEntry> {
        if page == 0 || !y_pt.is_finite() {
            return None;
        }
        let end = self
            .by_page
            .partition_point(|&(p, y, _)| p < page || (p == page && y <= y_pt));
        self.outline.get(self.by_page[..end].last()?.2)
    }
}

#[derive(Default)]
pub(super) struct SyntaxCache {
    epoch: Option<u64>,
    entries: HashMap<FileId, CachedSource>,
}
struct CachedSource {
    rev: FileRev,
    outline: Vec<OutlineEntry>,
    dependencies: Vec<dag::Literal>,
}
impl SyntaxCache {
    pub(super) fn dependencies(&self, id: FileId) -> &[dag::Literal] {
        self.entries
            .get(&id)
            .map_or(&[], |entry| &entry.dependencies)
    }

    pub(super) fn build(
        &mut self,
        world: &dyn FrozenWorld,
        sources: &SourceMap,
        doc: Option<&PagedDocument>,
    ) -> SearchIndex {
        let epoch = world.build_id().project_epoch;
        if self.epoch.replace(epoch) != Some(epoch) {
            self.entries.clear()
        }
        self.entries.retain(|id, _| sources.contains_key(id));
        let mut files: Vec<_> = sources.iter().collect();
        files.sort_by_key(|(id, v)| (**id != world.main(), &v.path));
        let mut rows = Vec::new();
        let mut labels = HashMap::new();
        let mut syntax = Vec::new();
        for &(&id, v) in &files {
            rows.push((
                v.path.to_string_lossy().to_lowercase(),
                SearchHit::File(id, v.path.clone()),
            ));
            // The read set also includes images, CSV and bibliography data.
            // Avoid parsing those as Typst solely to build a source outline.
            if id != world.main() && id.vpath().extension() != Some("typ") {
                continue;
            }
            if !self
                .entries
                .get(&id)
                .is_some_and(|entry| entry.rev == v.rev)
            {
                self.entries.remove(&id);
                let Ok(source) = world.source(id) else {
                    continue;
                };
                self.entries.insert(
                    id,
                    CachedSource {
                        rev: v.rev,
                        outline: syntax_outline(&source),
                        dependencies: dag::literals(&source),
                    },
                );
            }
        }
        for (&id, _) in files {
            if let Some(entry) = self.entries.get(&id) {
                for e in &entry.outline {
                    if e.kind == OutlineKind::Label {
                        labels.insert((id, e.title.as_str()), e.byte_offset);
                    }
                    syntax.push(e)
                }
            }
        }
        let mut outline = vec![];
        let mut by_page = Vec::new();
        let mut placed = HashSet::new();
        if let Some(doc) = doc {
            let intro = doc.introspector();
            // Both figures and tables are locatable. Suppress nested table
            // rows by layout location, not span: a reused body may also occur
            // on its own elsewhere. Still emit labels on nested tables.
            let wrapped_tables = LazyCell::new(|| {
                intro
                    .elements()
                    .query(&Selector::Within {
                        selector: Arc::new(Selector::Elem(TableElem::ELEM, None)),
                        ancestor: Arc::new(Selector::Elem(FigureElem::ELEM, None)),
                    })
                    .iter()
                    .filter_map(|e| e.location())
                    .collect::<HashSet<_>>()
            });
            let mut instances = HashMap::new();
            for elem in intro.elements().all() {
                let span = elem.span();
                let Some(file_id) = span.id() else { continue };
                let item = if let Some(h) = elem.to_packed::<HeadingElem>() {
                    Some((
                        OutlineKind::Heading,
                        h.resolve_level(StyleChain::default()).get() as u32,
                        h.body.plain_text(),
                    ))
                } else if let Some(f) = elem.to_packed::<FigureElem>() {
                    let kind = match f.kind.get_ref(StyleChain::default()) {
                        Smart::Custom(FigureKind::Elem(func)) if *func == TableElem::ELEM => {
                            OutlineKind::Table
                        }
                        _ => OutlineKind::Figure,
                    };
                    let body = f
                        .caption
                        .get_ref(StyleChain::default())
                        .as_ref()
                        .map_or(&f.body, |c| &c.body);
                    Some((kind, 0, body.plain_text()))
                } else if elem.is::<TableElem>() {
                    if elem
                        .location()
                        .is_some_and(|loc| wrapped_tables.contains(&loc))
                    {
                        if let Some(range) = world.range(span) {
                            placed.insert((file_id, OutlineKind::Table, range.start));
                        }
                        None
                    } else {
                        // Avoid flattening every cell of a large standalone
                        // table. Unlabelled ones use the bounded source excerpt.
                        Some((
                            OutlineKind::Table,
                            0,
                            elem.label()
                                .map(|l| l.resolve().as_str().into())
                                .unwrap_or_default(),
                        ))
                    }
                } else {
                    elem.to_packed::<EquationElem>()
                        .map(|e| (OutlineKind::Equation, 0, e.body.plain_text()))
                };
                if item.is_none() && elem.label().is_none() {
                    continue;
                }
                let Some(range) = world.range(span) else {
                    continue;
                };
                if elem.is::<FigureElem>() {
                    // A dynamic body or an explicit override can change the
                    // source-only classification at this same call site.
                    placed.insert((file_id, OutlineKind::Figure, range.start));
                    placed.insert((file_id, OutlineKind::Table, range.start));
                }
                let position = elem
                    .location()
                    .and_then(|loc| intro.position(loc))
                    .and_then(|p| PagePosition::try_from(p).ok());
                let page = position.map(|p| p.page_1based);
                let mut push = |kind, level, title: String, offset| {
                    let n = instances.entry((span, kind)).or_insert(0usize);
                    let id = hash((span, kind, *n));
                    *n += 1;
                    placed.insert((file_id, kind, offset));
                    if kind == OutlineKind::Heading
                        && let Some(pos) = position
                    {
                        by_page.push((pos.page_1based, pos.y_pt, outline.len()));
                    }
                    outline.push(OutlineEntry {
                        id,
                        kind,
                        level,
                        title,
                        page,
                        file_id,
                        byte_offset: offset,
                    });
                };
                if let Some((kind, level, title)) = item {
                    let title = if title.is_empty() {
                        world
                            .source(file_id)
                            .ok()
                            .and_then(|src| {
                                src.text()
                                    .get(range.clone())
                                    .map(|s| s.chars().take(512).collect())
                            })
                            .unwrap_or_default()
                    } else {
                        title.to_string()
                    };
                    push(kind, level, title, range.start)
                }
                if let Some(label) = elem.label() {
                    let title = label.resolve().to_string();
                    let offset = labels
                        .get(&(file_id, title.as_str()))
                        .copied()
                        .unwrap_or(range.start);
                    push(OutlineKind::Label, 0, title, offset);
                }
            }
        }
        outline.extend(
            syntax
                .into_iter()
                .filter(|e| !placed.contains(&(e.file_id, e.kind, e.byte_offset)))
                .cloned(),
        );
        rows.extend(
            outline
                .iter()
                .enumerate()
                .map(|(i, e)| (e.title.to_lowercase(), SearchHit::Outline(i))),
        );
        if let Some(doc) = doc {
            let (keys, split) = typst_ide::analyze_labels(doc);
            for (label, description) in keys.into_iter().skip(split) {
                let key = label.resolve().to_string();
                let title = description.map(|d| d.to_string());
                let text =
                    format!("{} {}", key, title.as_deref().unwrap_or_default()).to_lowercase();
                rows.push((text, SearchHit::Bibliography { key, title }));
            }
        }
        let mut by_source: HashMap<_, Vec<_>> = HashMap::new();
        for (row, item) in outline.iter().enumerate() {
            if item.kind == OutlineKind::Heading {
                by_source.entry(item.file_id).or_default().push(row)
            }
        }
        for rows in by_source.values_mut() {
            rows.sort_by_key(|&i| outline[i].byte_offset)
        }
        by_page.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        SearchIndex {
            outline: outline.into(),
            rows,
            by_source,
            by_page,
        }
    }
}
