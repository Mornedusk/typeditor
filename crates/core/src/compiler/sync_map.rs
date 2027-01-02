//! Source navigation when Typst has no exact answer. Only forward queries
//! cache an index. Reverse queries inspect the clicked frame at full precision.
use crate::contracts::{FileId, FrozenWorld, PagePosition, PagedDocument};
use rayon::prelude::*;
use std::{collections::HashMap, ops::Range};
use typst::{
    WorldExt,
    introspection::{CounterDisplayElem, Location, PagedPosition, Tag},
    layout::{Abs, Frame, FrameItem, Point, Rect, Transform},
    model::{CiteElem, FootnoteElem, RefElem},
    pdf::{ArtifactElem, ArtifactKind},
};
use typst_syntax::{Span, SyntaxKind, SyntaxNode};

// Source::find walks preceding siblings. Repeating it once per run would
// make indexing long, flat documents quadratic. Numbered source spans
// have the same ranges as WorldExt::range, available in one syntax walk.
type Spans = HashMap<Span, (Range<usize>, bool)>;

fn source_spans(node: &SyntaxNode, mut start: usize, spans: &mut Spans) {
    if !node.span().is_detached() {
        let literal = matches!(node.kind(), SyntaxKind::Text | SyntaxKind::MathText);
        spans.insert(node.span(), (start..start + node.len(), literal));
    }
    let mut hash = false;
    for child in node.children() {
        source_spans(child, start, spans);
        // Typst's call span excludes the markup introducer. It belongs to
        // the call for navigation, even immediately after a page break.
        if hash
            && child.kind() == SyntaxKind::FuncCall
            && let Some((range, _)) = spans.get_mut(&child.span())
        {
            range.start -= 1;
        }
        hash = child.kind() == SyntaxKind::Hash;
        start += child.len();
    }
}

struct SyncAnchor {
    file: FileId,
    bytes: Range<usize>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    generated: bool,
}

impl SyncAnchor {
    fn distance(&self, pos: PagePosition) -> f64 {
        distance(
            self.x,
            self.y,
            self.x + self.width,
            self.y + self.height,
            pos,
        )
    }
}

fn distance(x: f64, y: f64, right: f64, bottom: f64, pos: PagePosition) -> f64 {
    let dx = (x - pos.x_pt).max(pos.x_pt - right).max(0.);
    let dy = (y - pos.y_pt).max(pos.y_pt - bottom).max(0.);
    4. * dy + dx
}

struct Entry {
    bytes: Range<usize>,
    page: u32,
    x: f32,
    baseline: f32,
    // Monotone even for nested ranges (e.g. an enclosing figure and its caption).
    max_end: usize,
}

impl Entry {
    fn position(&self) -> PagePosition {
        PagePosition {
            page_1based: self.page,
            x_pt: self.x.into(),
            y_pt: self.baseline.into(),
        }
    }
}

pub(super) struct SyncMap {
    by_file: HashMap<FileId, Vec<Entry>>,
}

impl SyncMap {
    pub fn build(world: &dyn FrozenWorld, doc: &PagedDocument) -> Self {
        let mut spans = Spans::new();
        for &id in world.source_map().keys() {
            if (id == world.main() || id.vpath().extension() == Some("typ"))
                && let Ok(source) = world.source(id)
            {
                source_spans(source.root(), 0, &mut spans);
            }
        }
        let pages: Vec<_> = doc
            .pages()
            .par_iter()
            .enumerate()
            .map(|(i, page)| {
                let mut anchors = PageBuilder::collect(world, &page.frame, Query::Forward(&spans));
                anchors.sort_unstable_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
                anchors
                    .into_iter()
                    .map(|a| {
                        (
                            a.file,
                            Entry {
                                page: (i + 1) as u32,
                                x: a.x as f32,
                                baseline: (a.y + a.height) as f32,
                                bytes: a.bytes,
                                max_end: 0,
                            },
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        drop(spans);
        let mut by_file = HashMap::<_, Vec<Entry>>::new();
        for (file, entry) in pages.into_iter().flatten() {
            by_file.entry(file).or_default().push(entry);
        }
        for entries in by_file.values_mut() {
            // Preserve physical page and reading order among repeated instances.
            entries.sort_by_key(|e| (e.bytes.start, e.bytes.end));
            let mut end = 0;
            for e in &mut *entries {
                end = end.max(e.bytes.end);
                e.max_end = end;
            }
            entries.shrink_to_fit();
        }
        Self { by_file }
    }

    #[cfg(test)]
    pub fn storage(&self) -> (usize, usize) {
        let count = self.by_file.values().map(Vec::len).sum();
        let file_bytes: usize = self
            .by_file
            .values()
            .map(|v| v.capacity() * size_of::<Entry>())
            .sum();
        (count, file_bytes)
    }

    pub fn forward(&self, file: FileId, byte: usize) -> Vec<PagePosition> {
        let Some(entries) = self.by_file.get(&file) else {
            return Vec::new();
        };
        let right = entries.partition_point(|e| e.bytes.start <= byte);
        let left = entries[..right].partition_point(|e| e.max_end <= byte);
        let hits: Vec<_> = entries[left..right]
            .iter()
            .filter(|a| a.bytes.contains(&byte))
            .map(Entry::position)
            .collect();
        if !hits.is_empty() {
            return hits;
        }

        // In a gap, interpolate only within a physical page. Across a page
        // break (or outside the rendered range), use the closest endpoint.
        let before = entries[..right].last();
        let after = entries.get(right);
        match (before, after) {
            (Some(a), Some(b)) if a.page == b.page => {
                let t = (byte - a.bytes.end) as f64 / (b.bytes.start - a.bytes.end) as f64;
                let from = a.position();
                let to = b.position();
                vec![PagePosition {
                    page_1based: a.page,
                    x_pt: from.x_pt + (to.x_pt - from.x_pt) * t,
                    y_pt: from.y_pt + (to.y_pt - from.y_pt) * t,
                }]
            }
            (Some(a), Some(b)) if byte - a.bytes.end > b.bytes.start - byte => vec![b.position()],
            (Some(a), _) => vec![a.position()],
            (_, Some(b)) => vec![b.position()],
            _ => Vec::new(),
        }
    }
}

pub(super) fn reverse(
    world: &dyn FrozenWorld,
    doc: &PagedDocument,
    pos: PagePosition,
) -> Option<(FileId, usize)> {
    let position = PagedPosition::try_from(pos).ok()?;
    let page = doc.pages().get(position.page.get() - 1)?;
    let anchors = PageBuilder::collect(world, &page.frame, Query::Reverse(pos));
    let a = anchors.iter().min_by(|a, b| {
        a.distance(pos)
            .total_cmp(&b.distance(pos))
            .then(a.y.total_cmp(&b.y))
            .then(a.x.total_cmp(&b.x))
    })?;
    if a.generated {
        return Some((a.file, a.bytes.start));
    }
    // Recover the cluster within the nearest run, never following a nearby link.
    let projected = PagedPosition {
        page: position.page,
        point: Point::new(
            Abs::pt(pos.x_pt.clamp(a.x, a.x + a.width)),
            Abs::pt(a.y + a.height / 2.),
        ),
    };
    if let Some(typst_ide::Jump::File(file, byte)) =
        typst_ide::jump_from_click(world, doc, &projected)
        && file == a.file
        && (a.bytes.start..=a.bytes.end).contains(&byte)
    {
        return Some((file, byte));
    }
    Some((a.file, a.bytes.start))
}

enum Query<'a> {
    Forward(&'a Spans),
    Reverse(PagePosition),
}

struct PageBuilder<'a> {
    world: &'a dyn FrozenWorld,
    query: Query<'a>,
    anchors: Vec<SyncAnchor>,
    tags: Vec<ActiveTag>,
    page_artifacts: Vec<Location>,
}

struct ActiveTag {
    location: Location,
    span: Span,
    generates: bool,
}

impl<'a> PageBuilder<'a> {
    fn collect(world: &'a dyn FrozenWorld, frame: &Frame, query: Query<'a>) -> Vec<SyncAnchor> {
        let mut builder = Self {
            world,
            query,
            anchors: Vec::new(),
            tags: Vec::new(),
            page_artifacts: Vec::new(),
        };
        builder.visit(frame, Transform::identity());
        builder.anchors
    }

    fn visit(&mut self, frame: &Frame, ts: Transform) {
        for &(mut pos, ref item) in frame.items() {
            match item {
                FrameItem::Tag(tag @ Tag::Start(elem, ..)) => {
                    // Page decorations can enclose project-spanned glyphs even
                    // when the wrapper itself has no source span.
                    if matches!(self.query, Query::Forward(_))
                        && let Some(artifact) = elem.to_packed::<ArtifactElem>()
                        && matches!(
                            artifact.kind.as_option(),
                            Some(
                                ArtifactKind::Header
                                    | ArtifactKind::Footer
                                    | ArtifactKind::Background
                            )
                        )
                    {
                        self.page_artifacts.push(tag.location());
                        continue;
                    }
                    if let Some(file) = elem.span().id()
                        && matches!(file.root(), typst_syntax::VirtualRoot::Project)
                    {
                        self.tags.push(ActiveTag {
                            location: tag.location(),
                            span: elem.span(),
                            generates: elem.is::<RefElem>()
                                || elem.is::<CiteElem>()
                                || elem.is::<FootnoteElem>()
                                || elem.is::<CounterDisplayElem>(),
                        });
                    }
                }
                FrameItem::Tag(Tag::End(location, ..)) => {
                    if let Some(i) = self.page_artifacts.iter().rposition(|loc| loc == location) {
                        self.page_artifacts.remove(i);
                        continue;
                    }
                    // Unspanned tags and tags crossing page boundaries need
                    // not have a corresponding start on this page.
                    if let Some(i) = self.tags.iter().rposition(|t| t.location == *location) {
                        self.tags.remove(i);
                    }
                }
                // In Typst 0.15 groups are unspanned containers.
                FrameItem::Group(group) => self.visit(
                    &group.frame,
                    ts.pre_concat(Transform::translate(pos.x, pos.y))
                        .pre_concat(group.transform),
                ),
                _ if !self.page_artifacts.is_empty() => {}
                FrameItem::Text(text) => {
                    for run in text.glyphs.chunk_by(|a, b| a.span.0 == b.span.0) {
                        let start = pos;
                        let mut lo = usize::MAX;
                        let mut hi = 0;
                        for g in run {
                            pos.x += g.x_advance.at(text.size);
                            let offset = usize::from(g.span.1);
                            lo = lo.min(offset);
                            hi = hi.max(offset + g.range().len());
                        }
                        self.push(
                            run[0].span.0,
                            Some(lo..hi),
                            ts,
                            Rect::new(start - Point::with_y(text.size), pos),
                        );
                    }
                }
                FrameItem::Image(_, size, span) => {
                    self.push(*span, None, ts, Rect::from_pos_size(pos, *size));
                }
                FrameItem::Link(_, size) => {
                    self.push(Span::detached(), None, ts, Rect::from_pos_size(pos, *size));
                }
                FrameItem::Shape(shape, span) => {
                    let bounds = shape.bbox(true);
                    self.push(
                        *span,
                        None,
                        ts,
                        Rect::new(pos + bounds.min, pos + bounds.max),
                    );
                }
            }
        }
    }

    fn resolve(&self, span: Span) -> Option<(FileId, Range<usize>, bool)> {
        let file = span.id()?;
        match self.query {
            Query::Forward(spans) => {
                if let Some((range, literal)) = spans.get(&span) {
                    return Some((file, range.clone(), *literal));
                }
            }
            Query::Reverse(_) => {
                if let Ok(source) = self.world.source(file)
                    && let Some(node) = source.find(span)
                {
                    let mut range = node.range();
                    if node.kind() == SyntaxKind::FuncCall
                        && node
                            .prev_sibling_with_trivia()
                            .is_some_and(|n| n.kind() == SyntaxKind::Hash)
                    {
                        range.start -= 1;
                    }
                    let literal = matches!(node.kind(), SyntaxKind::Text | SyntaxKind::MathText);
                    return Some((file, range, literal));
                }
            }
        }
        Some((file, self.world.range(span)?, false))
    }

    fn push(&mut self, span: Span, cluster: Option<Range<usize>>, ts: Transform, rect: Rect) {
        let mut min = rect.min.transform(ts);
        let mut max = min;
        for p in [
            rect.max,
            Point::new(rect.min.x, rect.max.y),
            Point::new(rect.max.x, rect.min.y),
        ] {
            let point = p.transform(ts);
            min = min.min(point);
            max = max.max(point);
        }
        // Reject distant runs before looking up syntax. Resolving every span
        // on a late page would repeatedly walk all its preceding siblings.
        if let Query::Reverse(pos) = self.query
            && distance(
                min.x.to_pt(),
                min.y.to_pt(),
                max.x.to_pt(),
                max.y.to_pt(),
                pos,
            ) > 72.
        {
            return;
        }
        let direct = self.resolve(span);
        // Generated labels may carry the destination's span. Preserve
        // authored children (such as footnote bodies) inside the call.
        let tag = |t: &ActiveTag| self.resolve(t.span);
        let generator = self.tags.iter().rev().filter(|t| t.generates).find_map(tag);
        let owner = match &direct {
            None => generator.or_else(|| self.tags.iter().rev().find_map(tag)),
            Some((file, range, _)) => generator.filter(|(id, bytes, _)| {
                id != file || range.start < bytes.start || range.end > bytes.end
            }),
        };
        let generated = owner.is_some();
        let Some((file, range, literal)) = owner
            .map(|(file, range, _)| (file, range, false))
            .or(direct)
        else {
            return;
        };
        let bytes = match cluster {
            Some(run) if literal && run.start < range.len() => {
                range.start + run.start..range.start + run.end.min(range.len())
            }
            _ => range,
        };
        self.anchors.push(SyncAnchor {
            generated,
            file,
            bytes,
            x: min.x.to_pt(),
            y: min.y.to_pt(),
            width: (max.x - min.x).to_pt(),
            height: (max.y - min.y).to_pt(),
        });
    }
}
