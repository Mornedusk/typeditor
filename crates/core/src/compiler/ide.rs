use super::{Compiler, NavigationLease, index, sync_map::SyncMap};
use crate::contracts::*;
use std::{ops::RangeInclusive, sync::Arc};
use typst::{
    introspection::PagedPosition,
    layout::{Frame, FrameItem, Transform},
};
use typst_ide::Jump;
use typst_syntax::{LinkedNode, Side, Source, Span, SyntaxKind};

/// Prefer matches in the visible range. Break ties by distance to the focused
/// physical page, then by document order. All page numbers are one-based.
pub fn nearest_visible(
    matches: &[PagePosition],
    visible: RangeInclusive<u32>,
    focus: u32,
) -> Option<PagePosition> {
    if visible.is_empty() || *visible.start() == 0 {
        return None;
    }
    matches
        .iter()
        .filter(|p| p.page_1based > 0)
        .min_by_key(|p| {
            let page = p.page_1based;
            (
                page.abs_diff(page.clamp(*visible.start(), *visible.end())),
                page.abs_diff(focus),
            )
        })
        .copied()
}

impl Compiler {
    fn click_lease(&self, q: &ClickQuery) -> Result<Arc<NavigationLease>, ServiceError> {
        let navigation = self.displayed_lease(q.build_id)?;
        if navigation.ide.snapshot.sequence != q.sequence {
            return Err(ServiceError::Stale);
        }
        Ok(navigation)
    }

    /// Resolve a source-only reverse query, even over a generated hyperlink.
    /// Ordinary preview clicks use `jump_from_click` to activate links first.
    pub fn resolve_position(&self, q: ClickQuery) -> Result<Option<SourceLocation>, ServiceError> {
        let navigation = self.click_lease(&q)?;
        let target = navigation.source_at(q.position);
        self.check_lease(&navigation.ide)?;
        Ok(target)
    }

    fn check_lease(&self, lease: &IdeLease) -> Result<(), ServiceError> {
        self.ide_lease(lease.snapshot.id, lease.snapshot.sequence)
            .map(|_| ())
    }
}

fn source_version(lease: &IdeLease, id: FileId) -> Result<(Source, FileRev), ServiceError> {
    let rev = lease
        .snapshot
        .source_map
        .get(&id)
        .ok_or(ServiceError::Stale)?
        .rev;
    let source = lease.world.source(id).map_err(|_| ServiceError::NotReady)?;
    Ok((source, rev))
}

impl IdeService for Compiler {
    fn jump_from_click(&self, q: ClickQuery) -> Result<JumpTarget, ServiceError> {
        let navigation = self.click_lease(&q)?;
        let target = navigation.click(q.position)?;
        self.check_lease(&navigation.ide)?;
        Ok(target)
    }
    fn jump_from_cursor(&self, q: CursorQuery) -> Result<Vec<PagePosition>, ServiceError> {
        let navigation = self.displayed_lease(q.build_id)?;
        let (source, rev) = source_version(&navigation.ide, q.file_id)?;
        if rev != q.rev {
            return Err(ServiceError::Stale);
        }
        let positions = cursor_matches(
            &navigation,
            &source,
            q.byte_offset,
            &self.entry.runtime.pool,
        )?;
        self.check_lease(&navigation.ide)?;
        Ok(positions)
    }
}

impl NavigationLease {
    fn source_at(&self, pos: PagePosition) -> Option<SourceLocation> {
        let world = &*self.ide.world;
        let p = PagedPosition::try_from(pos).ok()?;
        if let Some(Jump::File(id, byte)) =
            typst_ide::jump_from_click(world, &*self.ide.snapshot.doc, &p)
        {
            return index::location(world, id, byte);
        }
        self.nearby_source(pos)
    }

    fn nearby_source(&self, pos: PagePosition) -> Option<SourceLocation> {
        let world = &*self.ide.world;
        let (id, byte) = super::sync_map::reverse(world, &self.ide.snapshot.doc, pos)?;
        index::location(world, id, byte)
    }

    fn click(&self, pos: PagePosition) -> Result<JumpTarget, ServiceError> {
        let lease = &self.ide;
        let Ok(p) = PagedPosition::try_from(pos) else {
            return Ok(JumpTarget::None);
        };
        Ok(
            match typst_ide::jump_from_click(&*lease.world, &*lease.snapshot.doc, &p) {
                Some(Jump::File(id, byte)) => index::location(&*lease.world, id, byte)
                    .ok_or(ServiceError::Stale)?
                    .into(),
                Some(Jump::Position(p)) => PagePosition::try_from(p)
                    .map_err(|_| ServiceError::Stale)?
                    .into(),
                Some(Jump::Url(url)) => JumpTarget::Url(url.into_inner().to_string()),
                None => self.nearby_source(pos).map_or(JumpTarget::None, Into::into),
            },
        )
    }
}

fn cursor_matches(
    navigation: &NavigationLease,
    src: &Source,
    byte: usize,
    pool: &rayon::ThreadPool,
) -> Result<Vec<PagePosition>, ServiceError> {
    if !src.text().is_char_boundary(byte) {
        return Err(ServiceError::Stale);
    }
    let doc = &*navigation.ide.snapshot.doc;
    let native = typst_ide::jump_from_cursor(doc, src, byte);
    let mut found = vec![];
    if !native.is_empty() {
        let root = LinkedNode::new(src.root());
        if let Some(node) = [Side::Before, Side::After]
            .into_iter()
            .filter_map(|s| root.leaf_at(byte, s))
            .find(|n| matches!(n.kind(), SyntaxKind::Text | SyntaxKind::MathText))
        {
            let offset = byte
                .saturating_sub(node.offset())
                .min(node.len().saturating_sub(1));
            // Typst 0.15 returns one hit per page, at the start of the span.
            // Refine those pages to the requested cluster and all their instances.
            for &hit in &native {
                let Ok(p) = PagePosition::try_from(hit) else {
                    continue;
                };
                glyphs(
                    &doc.pages()[hit.page.get() - 1].frame,
                    Transform::identity(),
                    p.page_1based,
                    node.span(),
                    offset,
                    &mut found,
                );
            }
        }
        // One span can wrap across many pages. Only fall back to the span
        // when the exact cluster is absent from the entire document.
        if found.is_empty() {
            found.extend(
                native
                    .into_iter()
                    .filter_map(|hit| PagePosition::try_from(hit).ok()),
            );
        }
    } else {
        let map = navigation
            .map
            .get_or_init(|| pool.install(|| SyncMap::build(&*navigation.ide.world, doc)));
        return Ok(map.forward(src.id(), byte));
    }
    Ok(found)
}

fn glyphs(
    frame: &Frame,
    ts: Transform,
    page: u32,
    span: Span,
    offset: usize,
    out: &mut Vec<PagePosition>,
) {
    for &(mut pos, ref item) in frame.items() {
        match item {
            FrameItem::Group(group) => {
                let ts = ts
                    .pre_concat(Transform::translate(pos.x, pos.y))
                    .pre_concat(group.transform);
                glyphs(&group.frame, ts, page, span, offset, out);
            }
            FrameItem::Text(text) => {
                for g in &text.glyphs {
                    let start = usize::from(g.span.1);
                    if g.span.0 == span && (start..start + g.range().len()).contains(&offset) {
                        let point = pos.transform(ts);
                        out.push(PagePosition {
                            page_1based: page,
                            x_pt: point.x.to_pt(),
                            y_pt: point.y.to_pt(),
                        });
                    }
                    pos.x += g.x_advance.at(text.size);
                }
            }
            _ => {}
        }
    }
}
