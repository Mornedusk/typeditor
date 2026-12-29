use super::{Compiler, index};
use crate::contracts::*;
use std::{ops::RangeInclusive, sync::Arc};
use typst::{
    Library, World,
    diag::{EcoString, FileResult},
    foundations::{Bytes, Datetime, Duration},
    introspection::PagedPosition,
    layout::{Frame, FrameItem, Transform},
    text::{Font, FontBook},
    utils::LazyHash,
};
use typst_ide::{IdeWorld, Jump, Tooltip};
use typst_syntax::{Lines, LinkedNode, Side, Source, Span, SyntaxKind, package::PackageSpec};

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

struct Context {
    _project: Arc<super::Project>,
    world: Arc<dyn IdeWorld>,
    source: Source,
    doc: Option<Arc<PagedDocument>>,
}

// Typst traces expressions starting at World::main. For an unrelated file
// use the query buffer as a temporary trace root without changing the VFS
// entry, the dependency index, or any published layout.
struct BufferWorld {
    frozen: Arc<dyn FrozenWorld>,
    file: FileId,
}
impl World for BufferWorld {
    fn main(&self) -> FileId {
        self.file
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        self.frozen.source(id)
    }
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.frozen.file(id)
    }
    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        self.frozen.today(offset)
    }
    fn library(&self) -> &LazyHash<Library> {
        self.frozen.library()
    }
    fn book(&self) -> &LazyHash<FontBook> {
        self.frozen.book()
    }
    fn font(&self, index: usize) -> Option<Font> {
        self.frozen.font(index)
    }
}
impl IdeWorld for BufferWorld {
    fn upcast(&self) -> &dyn World {
        self
    }
    fn files(&self) -> Vec<FileId> {
        self.frozen.files()
    }
    fn packages(&self) -> &[(PackageSpec, Option<EcoString>)] {
        self.frozen.packages()
    }
}

impl Compiler {
    fn require_current(&self, id: BuildId) -> Result<(), ServiceError> {
        let state = self.entry.state.lock();
        if state.stopped {
            return Err(ServiceError::Stopped);
        }
        if !state.current(id) {
            return Err(ServiceError::Stale);
        }
        Ok(())
    }
    fn context(&self, q: CursorQuery) -> Result<Context, ServiceError> {
        self.require_current(q.build_id)?;
        let project = self
            .entry
            .state
            .lock()
            .project
            .clone()
            .ok_or(ServiceError::Stopped)?;
        // During debounce and on malformed input, Typst can still complete
        // against the new source without an attached document.
        let (world, doc, detached) = if let Ok(p) = self.published(q.build_id)
            // Unrelated editor buffers can advance FileRev without advancing
            // this entry's BuildId. Never read them from a published freeze.
            && p.publication.source_map.contains_key(&q.file_id)
            && let Some(world) = p.world.clone()
        {
            let doc = p
                .lease
                .as_ref()
                .filter(|l| l.snapshot.id == q.build_id)
                .map(|l| l.snapshot.doc.clone());
            (world, doc, false)
        } else {
            let world = project.provider.freeze(q.build_id)?;
            // Even a failed revision check can be the last query using this
            // transient freeze. Pin before any early returns.
            project.runtime.send(super::Event::World(world.clone()));
            (world, None, true)
        };
        if world.build_id() != q.build_id {
            return Err(ServiceError::Stale);
        }
        let source = world
            .source(q.file_id)
            .map_err(|_| ServiceError::NotReady)?;
        if world.source_map().get(&q.file_id).map(|v| v.rev) != Some(q.rev)
            || !source.text().is_char_boundary(q.byte_offset)
        {
            return Err(ServiceError::Stale);
        }
        let world: Arc<dyn IdeWorld> = if detached && world.main() != q.file_id {
            Arc::new(BufferWorld {
                frozen: world,
                file: q.file_id,
            })
        } else {
            world
        };
        Ok(Context {
            _project: project,
            world,
            source,
            doc,
        })
    }
    fn check_lease(&self, lease: &IdeLease) -> Result<(), ServiceError> {
        let now = self.ide_lease(lease.snapshot.id)?;
        if !Arc::ptr_eq(&now.snapshot, &lease.snapshot) {
            return Err(ServiceError::Stale);
        }
        Ok(())
    }

    /// Use the displayed successful build ID and the *current* editor revision.
    /// Supply all committed transactions for that file from the lease to now.
    /// A missing revision, changed text at the target, or invalid UTF-8 boundary
    /// returns Stale. No best-effort jumps into changed text.
    pub fn jump_from_cursor_remapped(
        &self,
        mut q: CursorQuery,
        edits: &[EditTxn],
    ) -> Result<Vec<PagePosition>, ServiceError> {
        let lease = self.ide_lease(q.build_id)?;
        let (source, old) = source_version(&lease, q.file_id)?;
        let text = replay(&source, old, q.rev, edits)?;
        if !text.is_char_boundary(q.byte_offset) {
            return Err(ServiceError::Stale);
        }
        for e in edits.iter().rev() {
            q.byte_offset = translate(
                q.byte_offset,
                e.range_utf8.start,
                e.inserted.len(),
                e.range_utf8.len(),
            )?;
        }
        let result = cursor_matches(&lease, &source, q.byte_offset)?;
        self.check_lease(&lease)?;
        Ok(result)
    }

    /// Rebase a file click and recompute its scalar row and column. Other
    /// destinations are unchanged. Supply a contiguous history for the hit file.
    pub fn jump_from_click_remapped(
        &self,
        q: ClickQuery,
        rev: FileRev,
        edits: &[EditTxn],
    ) -> Result<JumpTarget, ServiceError> {
        let lease = self.ide_lease(q.build_id)?;
        let target = click(&lease, q.position)?;
        let target = if let JumpTarget::File {
            file_id,
            path,
            mut byte_offset,
            ..
        } = target
        {
            let (source, old) = source_version(&lease, file_id)?;
            let text = replay(&source, old, rev, edits)?;
            for e in edits {
                byte_offset = translate(
                    byte_offset,
                    e.range_utf8.start,
                    e.range_utf8.len(),
                    e.inserted.len(),
                )?;
            }
            let (line, col) = Lines::new(text)
                .byte_to_line_column(byte_offset)
                .ok_or(ServiceError::Stale)?;
            JumpTarget::File {
                file_id,
                path,
                byte_offset,
                line,
                col,
            }
        } else {
            target
        };
        self.check_lease(&lease)?;
        Ok(target)
    }
}

fn translate(
    offset: usize,
    start: usize,
    removed: usize,
    inserted: usize,
) -> Result<usize, ServiceError> {
    if offset < start {
        return Ok(offset);
    }
    let end = start.checked_add(removed).ok_or(ServiceError::Stale)?;
    if offset < end {
        return Err(ServiceError::Stale);
    }
    offset
        .checked_sub(removed)
        .and_then(|v| v.checked_add(inserted))
        .ok_or(ServiceError::Stale)
}

fn replay(
    source: &Source,
    mut rev: FileRev,
    target: FileRev,
    edits: &[EditTxn],
) -> Result<String, ServiceError> {
    let mut text = source.text().to_owned();
    // A batch has one baseline and one final snapshot. Its disjoint edits
    // arrive in descending byte order, as applied by the VFS.
    for batch in edits.chunk_by(|a, b| a.base_rev == b.base_rev && a.new_rev == b.new_rev) {
        let mut limit = text.len();
        for e in batch {
            if e.id != source.id() || e.range_utf8.end > limit {
                return Err(ServiceError::Stale);
            }
            e.validate(rev, &text).map_err(|_| ServiceError::Stale)?;
            text.replace_range(e.range_utf8.clone(), &e.inserted);
            limit = e.range_utf8.start;
        }
        if batch
            .iter()
            .filter_map(|e| e.rope_snapshot.as_ref())
            .any(|s| s != text.as_str())
        {
            return Err(ServiceError::Stale);
        }
        rev = batch[0].new_rev;
    }
    if rev != target {
        return Err(ServiceError::Stale);
    }
    Ok(text)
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
    fn complete(
        &self,
        q: CursorQuery,
        explicit: bool,
    ) -> Result<Vec<CompletionItem>, ServiceError> {
        let ctx = self.context(q)?;
        let result = typst_ide::autocomplete(
            &*ctx.world,
            ctx.doc.as_deref(),
            &ctx.source,
            q.byte_offset,
            explicit,
        );
        self.require_current(q.build_id)?;
        let Some((from, items)) = result else {
            return Ok(vec![]);
        };
        if ctx.source.text().get(from..q.byte_offset).is_none() {
            return Err(ServiceError::Stale);
        }
        Ok(items
            .into_iter()
            .map(|item| CompletionItem {
                kind: item.kind,
                insert_text: item.apply.as_ref().unwrap_or(&item.label).to_string(),
                label: item.label.to_string(),
                detail: item.detail.map(|d| d.to_string()),
                replace_utf8: from..q.byte_offset,
            })
            .collect())
    }

    fn hover(&self, q: CursorQuery) -> Result<Option<HoverInfo>, ServiceError> {
        let ctx = self.context(q)?;
        let root = LinkedNode::new(ctx.source.root());
        let result = [Side::After, Side::Before].into_iter().find_map(|side| {
            let leaf = root.leaf_at(q.byte_offset, side.clone())?;
            let tip = typst_ide::tooltip(
                &*ctx.world,
                ctx.doc.as_deref(),
                &ctx.source,
                q.byte_offset,
                side,
            )?;
            let (text, is_code) = match tip {
                Tooltip::Code(t) => (t, true),
                Tooltip::Text(t) => (t, false),
            };
            Some(HoverInfo {
                range_utf8: leaf.range(),
                text: text.to_string(),
                is_code,
            })
        });
        self.require_current(q.build_id)?;
        Ok(result)
    }

    fn jump_from_click(&self, q: ClickQuery) -> Result<JumpTarget, ServiceError> {
        let lease = self.ide_lease(q.build_id)?;
        let target = click(&lease, q.position)?;
        self.check_lease(&lease)?;
        Ok(target)
    }
    fn jump_from_cursor(&self, q: CursorQuery) -> Result<Vec<PagePosition>, ServiceError> {
        let lease = self.ide_lease(q.build_id)?;
        let (source, rev) = source_version(&lease, q.file_id)?;
        if rev != q.rev {
            return Err(ServiceError::Stale);
        }
        let positions = cursor_matches(&lease, &source, q.byte_offset)?;
        self.check_lease(&lease)?;
        Ok(positions)
    }
}

fn click(lease: &IdeLease, pos: PagePosition) -> Result<JumpTarget, ServiceError> {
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
            None => JumpTarget::None,
        },
    )
}

fn cursor_matches(
    lease: &IdeLease,
    src: &Source,
    byte: usize,
) -> Result<Vec<PagePosition>, ServiceError> {
    if !src.text().is_char_boundary(byte) {
        return Err(ServiceError::Stale);
    }
    let doc = &*lease.snapshot.doc;
    let root = LinkedNode::new(src.root());
    let native = typst_ide::jump_from_cursor(doc, src, byte);
    let mut found = vec![];
    if !native.is_empty() {
        let node = [Side::Before, Side::After]
            .into_iter()
            .filter_map(|s| root.leaf_at(byte, s))
            .find(|n| matches!(n.kind(), SyntaxKind::Text | SyntaxKind::MathText))
            .ok_or(ServiceError::Stale)?;
        let offset = byte
            .saturating_sub(node.offset())
            .min(node.len().saturating_sub(1));
        // Typst 0.15 returns one hit per page, at the start of the span.
        // Refine those pages to the requested cluster and all their instances.
        for &hit in &native {
            let p = PagePosition::try_from(hit).map_err(|_| ServiceError::Stale)?;
            glyphs(
                &doc.pages()[hit.page.get() - 1].frame,
                Transform::identity(),
                p.page_1based,
                node.span(),
                offset,
                &mut found,
            );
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
    } else if let Some(leaf) = root
        .leaf_at(byte, Side::After)
        .or_else(|| root.leaf_at(byte, Side::Before))
    {
        // Evaluated values (for example #round(area(1), digits: 4)) carry
        // the enclosing expression's span, not a Text or MathText leaf.
        let mut node = Some(&leaf);
        while let Some(n) = node {
            if matches!(
                n.kind(),
                SyntaxKind::FuncCall
                    | SyntaxKind::Ident
                    | SyntaxKind::FieldAccess
                    | SyntaxKind::MathIdent
            ) {
                for (i, page) in doc.pages().iter().enumerate() {
                    glyphs(
                        &page.frame,
                        Transform::identity(),
                        (i + 1) as u32,
                        n.span(),
                        0,
                        &mut found,
                    );
                }
                if !found.is_empty() {
                    break;
                }
            }
            node = n.parent();
        }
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
