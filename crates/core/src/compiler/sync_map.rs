//! Immutable page-space anchors shared by forward and reverse navigation.
//! One record per rendered span and line. The source index references the
//! page records rather than duplicating their geometry.
use crate::contracts::{FileId, FrozenWorld, PagePosition, PagedDocument};
use rayon::prelude::*;
use std::{collections::HashMap, ops::Range};
use typst::{
    WorldExt,
    introspection::PagedPosition,
    layout::{Abs, Frame, FrameItem, Point, Rect, Transform},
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
    for child in node.children() {
        source_spans(child, start, spans);
        start += child.len();
    }
}

struct SyncAnchor {
    file: FileId,
    bytes: Range<usize>,
    page: u32,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl SyncAnchor {
    fn position(&self) -> PagePosition {
        PagePosition {
            page_1based: self.page,
            x_pt: self.x,
            y_pt: self.y + self.height,
        }
    }

    fn distance(&self, pos: PagePosition) -> f64 {
        let dx = (self.x - pos.x_pt)
            .max(pos.x_pt - self.x - self.width)
            .max(0.);
        let dy = (self.y - pos.y_pt)
            .max(pos.y_pt - self.y - self.height)
            .max(0.);
        4. * dy + dx
    }
}

struct Entry {
    page: u32,
    slot: u32,
    // Monotone even for nested ranges (e.g. an enclosing figure and its caption).
    max_end: usize,
}

pub(super) struct SyncMap {
    by_page: Vec<Vec<SyncAnchor>>,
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
        let by_page: Vec<_> = doc
            .pages()
            .par_iter()
            .enumerate()
            .map(|(i, page)| {
                let mut builder = PageBuilder {
                    world,
                    page: (i + 1) as u32,
                    anchors: Vec::new(),
                    spans: &spans,
                };
                builder.visit(&page.frame, Transform::identity());
                builder
                    .anchors
                    .sort_unstable_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
                builder.anchors.shrink_to_fit();
                builder.anchors
            })
            .collect();
        let mut by_file = HashMap::<_, Vec<Entry>>::new();
        for page in &by_page {
            for (slot, anchor) in page.iter().enumerate() {
                by_file.entry(anchor.file).or_default().push(Entry {
                    page: anchor.page,
                    slot: slot as u32,
                    max_end: anchor.bytes.end,
                });
            }
        }
        for entries in by_file.values_mut() {
            entries.sort_unstable_by_key(|e| {
                let a = &by_page[e.page as usize - 1][e.slot as usize];
                (a.bytes.start, a.bytes.end, e.page, e.slot)
            });
            let mut end = 0;
            for e in &mut *entries {
                end = end.max(e.max_end);
                e.max_end = end;
            }
            entries.shrink_to_fit();
        }
        Self { by_page, by_file }
    }

    #[cfg(test)]
    pub fn storage(&self) -> (usize, usize) {
        let count: usize = self.by_page.iter().map(Vec::len).sum();
        let page_bytes: usize = self
            .by_page
            .iter()
            .map(|v| v.capacity() * size_of::<SyncAnchor>())
            .sum();
        let file_bytes: usize = self
            .by_file
            .values()
            .map(|v| v.capacity() * size_of::<Entry>())
            .sum();
        (count, page_bytes + file_bytes)
    }

    pub fn forward(&self, file: FileId, byte: usize) -> Vec<PagePosition> {
        let Some(entries) = self.by_file.get(&file) else {
            return Vec::new();
        };
        let anchor = |e: &Entry| &self.by_page[e.page as usize - 1][e.slot as usize];
        let right = entries.partition_point(|e| anchor(e).bytes.start <= byte);
        let left = entries[..right].partition_point(|e| e.max_end <= byte);
        let hits: Vec<_> = entries[left..right]
            .iter()
            .map(anchor)
            .filter(|a| a.bytes.contains(&byte))
            .map(SyncAnchor::position)
            .collect();
        if !hits.is_empty() {
            return hits;
        }

        // In a gap, interpolate only within a physical page. Across a page
        // break (or outside the rendered range), use the closest endpoint.
        let before = entries[..right].last().map(anchor);
        let after = entries.get(right).map(anchor);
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

    pub fn reverse(
        &self,
        world: &dyn FrozenWorld,
        doc: &PagedDocument,
        pos: PagePosition,
    ) -> Option<(FileId, usize)> {
        const LIMIT: f64 = 72.;
        let page = self.by_page.get(pos.page_1based.checked_sub(1)? as usize)?;
        let end = page.partition_point(|a| a.y <= pos.y_pt + LIMIT / 4.);
        let (a, _) = page[..end]
            .iter()
            .map(|a| (a, a.distance(pos)))
            .filter(|(_, d)| *d <= LIMIT)
            .min_by(|(_, d), (_, other)| d.total_cmp(other))?;
        // The compact index keeps runs rather than individual glyphs. Recover
        // the cluster at the projected point, never following a nearby link.
        let projected = PagedPosition {
            page: usize::try_from(pos.page_1based).ok()?.try_into().ok()?,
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
}

struct PageBuilder<'a> {
    world: &'a dyn FrozenWorld,
    page: u32,
    anchors: Vec<SyncAnchor>,
    spans: &'a Spans,
}

impl PageBuilder<'_> {
    fn visit(&mut self, frame: &Frame, ts: Transform) {
        for &(mut pos, ref item) in frame.items() {
            match item {
                // In Typst 0.15 groups are unspanned containers.
                FrameItem::Group(group) => self.visit(
                    &group.frame,
                    ts.pre_concat(Transform::translate(pos.x, pos.y))
                        .pre_concat(group.transform),
                ),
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
                FrameItem::Shape(shape, span) => {
                    let bounds = shape.bbox(true);
                    self.push(
                        *span,
                        None,
                        ts,
                        Rect::new(pos + bounds.min, pos + bounds.max),
                    );
                }
                _ => {}
            }
        }
    }

    fn push(&mut self, span: Span, cluster: Option<Range<usize>>, ts: Transform, rect: Rect) {
        let Some(file) = span.id() else { return };
        let (range, literal) = match self.spans.get(&span) {
            Some((range, literal)) => (range.clone(), *literal),
            None => {
                // Raw ranges and non-Typst source files are not in the tree.
                let Some(range) = self.world.range(span) else {
                    return;
                };
                (range, false)
            }
        };
        let bytes = match cluster {
            Some(run) if literal && run.start < range.len() => {
                range.start + run.start..range.start + run.end.min(range.len())
            }
            _ => range,
        };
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
        self.anchors.push(SyncAnchor {
            file,
            bytes,
            page: self.page,
            x: min.x.to_pt(),
            y: min.y.to_pt(),
            width: (max.x - min.x).to_pt(),
            height: (max.y - min.y).to_pt(),
        });
    }
}
