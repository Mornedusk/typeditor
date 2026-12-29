use super::{
    Row, RowKind, SidebarModel,
    index::{self, Node},
};
use crate::contracts::{RowId, SidebarTab};
use std::{collections::HashMap, path::Path, sync::Arc};
use typeditor_core::contracts::{
    BuildId, FileId, OutlineEntry, OutlineKind, PagePosition, SourceLocation, SourceMap,
};
use typst_syntax::{
    LinkedNode, Source, SyntaxKind,
    ast::{Arg, AstNode, Expr, FuncCall, Heading},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Categories(u8);

impl Default for Categories {
    fn default() -> Self {
        Self(1 << OutlineKind::Heading as u8)
    }
}

impl Categories {
    pub(super) fn contains(self, kind: OutlineKind) -> bool {
        self.0 & (1 << kind as u8) != 0
    }

    pub(super) fn toggle(&mut self, kind: OutlineKind) {
        self.0 ^= 1 << kind as u8;
    }

    // Rebuild only enabled nodes. Without headings the remaining rows form
    // a flat list, independent of the folds retained for the next tree view.
    pub(super) fn nodes(self, rows: &[Row]) -> Vec<Node> {
        let mut parents = Vec::new();
        let mut nodes = Vec::new();
        for row in rows {
            let RowKind::Outline { kind, level, .. } = row.kind else {
                continue;
            };
            if !self.contains(kind) {
                continue;
            }
            let heading = kind == OutlineKind::Heading;
            if heading {
                while parents.last().is_some_and(|&(l, _)| l >= level) {
                    parents.pop();
                }
            }
            let node = Node::new(
                row.id,
                row.title.clone(),
                row.kind.clone(),
                parents.last().map(|&(_, i)| i),
                parents.len(),
            );
            if heading {
                parents.push((level, nodes.len()));
            }
            nodes.push(node);
        }
        nodes
    }
}

// The standalone sidebar has no compiler dependency. Match literal Typst
// figure kinds here until the compiler supplies resolved layout instances.
fn figure_kind(figure: FuncCall<'_>) -> OutlineKind {
    fn is_table(body: Expr<'_>) -> bool {
        match body {
            Expr::FuncCall(call) => {
                matches!(call.callee(), Expr::Ident(id) if id.as_str()=="table")
            }
            Expr::ContentBlock(block) => block.body().exprs().any(is_table),
            Expr::Parenthesized(group) => is_table(group.expr()),
            _ => false,
        }
    }
    let mut kind = OutlineKind::Figure;
    for arg in figure.args().items() {
        match arg {
            Arg::Named(named) if named.name().as_str() == "kind" => match named.expr() {
                Expr::Auto(_) => (),
                Expr::Ident(id) if id.as_str() == "table" => return OutlineKind::Table,
                _ => return OutlineKind::Figure,
            },
            Arg::Pos(body) if is_table(body) => kind = OutlineKind::Table,
            _ => (),
        }
    }
    kind
}

/// Walk an existing incremental syntax tree. No parsing or evaluation on paint.
pub fn source_outline(source: &Source) -> Vec<OutlineEntry> {
    let mut entries = Vec::new();
    let mut stack = vec![(LinkedNode::new(source.root()), false)];
    let mut level = 0;
    while let Some((node, in_figure)) = stack.pop() {
        let call = node.cast::<FuncCall>();
        let is_figure = call
            .is_some_and(|call| matches!(call.callee(), Expr::Ident(id) if id.as_str()=="figure"));
        // A figure owns the jump target. Walk its body for equations and
        // labels but never emit another table row for the wrapped body.
        stack.extend(
            node.children()
                .rev()
                .map(|child| (child, in_figure || is_figure)),
        );
        let kind = match node.kind() {
            SyntaxKind::Heading => OutlineKind::Heading,
            SyntaxKind::Label => OutlineKind::Label,
            SyntaxKind::Equation => OutlineKind::Equation,
            SyntaxKind::FuncCall => {
                let Some(call) = call else {
                    continue;
                };
                match call.callee() {
                    _ if is_figure => figure_kind(call),
                    Expr::Ident(id) if id.as_str() == "table" && !in_figure => OutlineKind::Table,
                    Expr::FieldAccess(field)
                        if field.field().as_str() == "equation"
                            && matches!(field.target(), Expr::Ident(id) if id.as_str()=="math") =>
                    {
                        OutlineKind::Equation
                    }
                    Expr::Ident(id) if id.as_str() == "heading" => {
                        level = 1;
                        OutlineKind::Heading
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        let title = if let Some(h) = node.cast::<Heading>() {
            level = h.depth().get() as u32;
            h.body().to_untyped().full_text().trim().to_owned()
        } else {
            source.text()[node.range()]
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect()
        };
        entries.push(OutlineEntry {
            // Match the compiler's first layout instance for this span.
            id: index::id((node.span(), kind, 0usize)).0,
            level,
            title,
            page: None,
            file_id: source.id(),
            byte_offset: node.offset(),
            kind,
        });
    }
    entries
}

#[derive(Clone, Copy)]
enum Follow {
    Source(FileId, usize),
    Page(PagePosition),
}

#[derive(Default)]
pub(super) struct Chapters {
    pub(super) rows: Arc<[Row]>,
    pub(super) applied: Categories,
    follow: Option<Follow>,
    pub(super) current: Option<RowId>,
    pub(super) pages: Arc<HashMap<RowId, u32>>,
    by_file: HashMap<FileId, Vec<(usize, RowId)>>,
    pub(super) by_page: Vec<(u32, f64, RowId)>,
    pub(super) build: Option<BuildId>,
    pub stale: bool,
    pub source_current: bool,
}

impl Chapters {
    pub(super) fn from_source(
        build: BuildId,
        source: &Source,
        path: &Path,
        pages: &HashMap<RowId, u32>,
    ) -> Self {
        let mut entries = source_outline(source);
        for entry in &mut entries {
            entry.page = pages.get(&RowId(entry.id)).copied();
        }
        Self::prepare(
            build,
            &entries,
            &SourceMap::new(),
            &HashMap::new(),
            Some((source, path)),
        )
    }

    pub(super) fn prepare(
        build: BuildId,
        entries: &[OutlineEntry],
        sources: &SourceMap,
        positions: &HashMap<u64, PagePosition>,
        local: Option<(&Source, &Path)>,
    ) -> Self {
        let mut chapters = Self {
            build: Some(build),
            stale: local.is_some(),
            source_current: true,
            ..Self::default()
        };
        let mut pages = HashMap::new();
        let mut rows = Vec::with_capacity(entries.len());
        for entry in entries {
            let heading = entry.kind == OutlineKind::Heading;
            let level = entry.level.max(1);
            let position = positions
                .get(&entry.id)
                .copied()
                .or_else(|| {
                    entry.page.map(|page_1based| PagePosition {
                        page_1based,
                        x_pt: 0.,
                        y_pt: 0.,
                    })
                })
                .filter(|p| p.page_1based > 0 && p.x_pt.is_finite() && p.y_pt.is_finite());
            let (line, col) = local
                .and_then(|(src, _)| src.lines().byte_to_line_column(entry.byte_offset))
                .unwrap_or_default();
            let path = local
                .map(|(_, p)| p.to_owned())
                .or_else(|| sources.get(&entry.file_id).map(|s| s.path.clone()));
            let location = path.map(|path| SourceLocation {
                path,
                line,
                col,
                file_id: entry.file_id,
                byte_offset: entry.byte_offset,
            });
            let id = RowId(entry.id);
            if let Some(pos) = position {
                pages.insert(id, pos.page_1based);
            }
            let kind = RowKind::Outline {
                kind: entry.kind,
                level,
                position,
                location,
            };
            rows.push(Row {
                id,
                title: entry.title.clone(),
                kind,
                depth: 0,
                has_children: false,
            });
            if heading {
                chapters
                    .by_file
                    .entry(entry.file_id)
                    .or_default()
                    .push((entry.byte_offset, id));
                if let Some(p) = position {
                    chapters.by_page.push((p.page_1based, p.y_pt, id));
                }
            }
        }
        for headings in chapters.by_file.values_mut() {
            headings.sort_by_key(|h| h.0);
        }
        chapters
            .by_page
            .sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));

        chapters.pages = Arc::new(pages);
        chapters.rows = rows.into();
        chapters
    }
}

impl SidebarModel {
    pub fn outline_kind_enabled(&self, kind: OutlineKind) -> bool {
        self.categories.contains(kind)
    }

    /// Synchronous model API. The GPUI controls use the coalescing queue.
    pub fn toggle_outline_kind(&mut self, kind: OutlineKind) {
        self.categories.toggle(kind);
        let nodes = self.categories.nodes(&self.chapters.rows);
        let list = self.list_mut(SidebarTab::Outline);
        list.remember_filter_anchors();
        list.replace(nodes);
        self.chapters.applied = self.categories;
    }

    pub fn has_headings(&self) -> bool {
        !self.chapters.by_file.is_empty()
    }

    /// Call on every target change. A retained layout can show old badges
    /// but cannot navigate stale positions. Epoch changes discard all rows.
    pub fn expect_build(&mut self, build: BuildId) {
        if self.chapters.build == Some(build) {
            return;
        }
        if self
            .chapters
            .build
            .is_some_and(|old| old.project_epoch != build.project_epoch)
        {
            let old = std::mem::take(&mut self.chapters);
            self.chapters.applied = self.categories;
            let list = self.list_mut(SidebarTab::Outline);
            let previous = std::mem::take(list);
            list.search(previous.state.query.clone());
            self.retire((previous, old));
        }
        self.chapters.stale = true;
        self.chapters.source_current = false;
        self.chapters.build = Some(build);
    }

    /// Source provided by the VFS already contains Typst's incremental tree.
    pub fn set_source(&mut self, build: BuildId, source: &Source, path: &Path) -> bool {
        if self
            .chapters
            .build
            .is_some_and(|id| id != build || !self.chapters.stale)
        {
            return false;
        }
        let chapters = Chapters::from_source(build, source, path, &self.chapters.pages);
        self.install_outline(chapters);
        true
    }

    /// Pass an empty positions map when only physical page numbers are known.
    /// Keys are layout instance IDs. Source navigation uses the UTF-8 offset.
    pub fn set_outline(
        &mut self,
        build: BuildId,
        entries: &[OutlineEntry],
        sources: &SourceMap,
        positions: &HashMap<u64, PagePosition>,
    ) -> bool {
        if self.chapters.build.is_some_and(|id| id != build) {
            return false;
        }
        let chapters = Chapters::prepare(build, entries, sources, positions, None);
        self.install_outline(chapters);
        true
    }

    fn install_outline(&mut self, mut chapters: Chapters) {
        let nodes = self.categories.nodes(&chapters.rows);
        chapters.applied = self.categories;
        self.list_mut(SidebarTab::Outline).replace(nodes);
        self.swap_chapters(&mut chapters);
        self.retire(chapters);
    }

    pub(super) fn swap_chapters(&mut self, chapters: &mut Chapters) {
        // highlighted() resolves the instance even if headings are hidden now.
        chapters.current = self.chapters.current;
        std::mem::swap(&mut self.chapters, chapters);
        // A cursor event may have arrived before this index existed.
        match chapters.follow {
            Some(Follow::Source(file, offset)) => self.follow_source(file, offset),
            Some(Follow::Page(position)) => self.follow_page(position),
            None => {}
        }
    }

    pub fn follow_source(&mut self, file: FileId, offset: usize) {
        self.chapters.follow = Some(Follow::Source(file, offset));
        self.chapters.current = self.chapters.by_file.get(&file).and_then(|headings| {
            let end = headings.partition_point(|h| h.0 <= offset);
            let last = headings.get(end.checked_sub(1)?)?;
            let first = headings.partition_point(|h| h.0 < last.0);
            Some(
                self.chapters
                    .current
                    .filter(|id| headings[first..end].iter().any(|h| h.1 == *id))
                    .unwrap_or(headings[first].1),
            )
        });
    }
    pub fn follow_page(&mut self, p: PagePosition) {
        self.chapters.follow = Some(Follow::Page(p));
        let end = self
            .chapters
            .by_page
            .partition_point(|h| (h.0, h.1) <= (p.page_1based, p.y_pt));
        self.chapters.current = end.checked_sub(1).map(|i| self.chapters.by_page[i].2);
    }
    /// Use an instance resolved by the compiler's page/offset index directly.
    pub fn follow_heading(&mut self, instance: Option<u64>) {
        self.chapters.follow = None;
        self.chapters.current = instance.map(RowId);
    }
    pub fn highlighted(&self) -> Option<RowId> {
        self.list(SidebarTab::Outline)
            .visible_ancestor(self.chapters.current?)
    }
}
