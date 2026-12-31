//! Projection from a successful publication only. Typst's reference strings
//! often have detached glyph spans, but are bracketed by exact location tags.
#[cfg(test)]
mod tests;
use super::{AtomVisual, ConcealmentAtom, ConcealmentConfig, vector};
use gpui::{RenderImage, SharedString};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};
use std::{
    io::Cursor,
    ops::Range,
    sync::{Arc, OnceLock, Weak},
};
use typeditor_core::contracts::{BuildId, FileId, PagedDocument, PreviewSnapshot, WorldProvider};
use typeditor_theme::contracts::Translator;
use typst::{
    World, WorldExt,
    foundations::Label,
    introspection::{Location, Tag},
    layout::{Frame, FrameItem},
    model::{CiteElem, CiteGroup, Destination, FootnoteElem, RefElem},
};
use typst_syntax::{LinkedNode, RootedPath, Side, Source, Span, ast};

/// Last successful spellings are worker-owned, with no document lease.
/// Repeated, context-dependent labels (e.g. identical footnote bodies)
/// are ambiguous and only reusable through an existing shifted atom.
#[derive(Default)]
pub(super) struct SemanticLabelTable {
    version: Option<(BuildId, u64)>,
    labels: FxHashMap<String, ((BuildId, u64), Option<AtomVisual>)>,
}

impl SemanticLabelTable {
    pub fn update(&mut self, source: &str, snapshot: &PreviewSnapshot, atoms: &[ConcealmentAtom]) {
        let version = (snapshot.id, snapshot.sequence);
        if self.version.is_some_and(|v| v > version) {
            return;
        }
        self.version = Some(version);
        for atom in atoms {
            let Some(spelling) = source.get(atom.source.clone()).filter(|s| s.len() <= 4096) else {
                continue;
            };
            if self.labels.len() >= 4096 && !self.labels.contains_key(spelling) {
                self.labels.retain(|_, (v, _)| *v == version);
                if self.labels.len() >= 4096 {
                    continue;
                }
            }
            let entry = self
                .labels
                .entry(spelling.to_owned())
                .or_insert_with(|| (version, Some(atom.visual.clone())));
            if entry.0 < version {
                *entry = (version, Some(atom.visual.clone()));
            } else if let Some(old) = &entry.1 {
                let same = match (old, &atom.visual) {
                    (
                        AtomVisual::RefOrCitation { label: a, .. },
                        AtomVisual::RefOrCitation { label: b, .. },
                    )
                    | (
                        AtomVisual::Footnote { label: a, .. },
                        AtomVisual::Footnote { label: b, .. },
                    ) => a == b,
                    _ => false,
                };
                if !same {
                    entry.1 = None;
                }
            }
        }
    }

    pub fn restore(&self, source: &str, ranges: &[Range<usize>], atoms: &mut Vec<ConcealmentAtom>) {
        if self.labels.is_empty() {
            return;
        }
        let mut i = 0;
        while i < ranges.len() {
            let mut end = i + 1;
            while end < ranges.len()
                && ranges[end].end.saturating_sub(ranges[i].start) <= 4096
                && source
                    .get(ranges[end - 1].end..ranges[end].start)
                    .is_some_and(|s| s.bytes().all(|b| b.is_ascii_whitespace()))
            {
                end += 1;
            }
            let start = ranges[i].start;
            let hit = (i..end).rev().find_map(|j| {
                let range = start..ranges[j].end;
                let visual = self.labels.get(source.get(range.clone())?)?.1.as_ref()?;
                Some((j, ConcealmentAtom::new(source, range, visual.clone())?))
            });
            if let Some((j, atom)) = hit {
                if !atoms
                    .iter()
                    .any(|a| a.source.start < atom.source.end && atom.source.start < a.source.end)
                {
                    atoms.push(atom);
                }
                i = j;
            }
            i += 1;
        }
    }
}

/// Tabs on the same publication share one lazily built index. Only the
/// views and in-flight readers own it, never the process-wide lookup.
pub(super) struct Publication {
    pub snapshot: Arc<PreviewSnapshot>,
    index: OnceLock<Index>,
}

impl Publication {
    pub fn shared(snapshot: Arc<PreviewSnapshot>) -> Arc<Self> {
        static RECENT: Mutex<Weak<Publication>> = Mutex::new(Weak::new());
        let mut recent = RECENT.lock();
        if let Some(hit) = recent.upgrade()
            && Arc::ptr_eq(&hit.snapshot, &snapshot)
        {
            return hit;
        }
        let publication = Arc::new(Self {
            snapshot,
            index: OnceLock::new(),
        });
        *recent = Arc::downgrade(&publication);
        publication
    }
}

pub(super) fn resolve(
    source: &Source,
    ranges: &[Range<usize>],
    publication: Option<&Publication>,
    provider: Option<&dyn WorldProvider>,
    build: BuildId,
    config: ConcealmentConfig,
    strings: &dyn Translator,
) -> Vec<ConcealmentAtom> {
    let (Some(publication), Some(provider)) = (publication, provider) else {
        return vec![];
    };
    let snapshot = &publication.snapshot;
    if ranges.is_empty() || snapshot.id != build || !(config.refs_and_citations || config.footnotes)
    {
        return vec![];
    }
    let id = source.id();
    let Some(version) = snapshot.source_map.get(&id) else {
        return vec![];
    };
    let Ok(world) = provider.freeze(build) else {
        return vec![];
    };
    let Ok(frozen) = world.source(id) else {
        return vec![];
    };
    if world.build_id() != build
        || world.source_map().get(&id) != Some(version)
        || frozen.text() != source.text()
    {
        return vec![];
    }
    // Identical text can have different node numbering after incremental
    // reparses. Match the candidate bytes against the compiler's syntax tree.
    let doc = &snapshot.doc;
    let index = publication.index.get_or_init(|| Index::new(doc));
    let mut pages = FxHashSet::default();
    let mut selected = FxHashMap::default();
    let mut order = Vec::new();
    for i in 0..ranges.len() {
        let Some(candidate) = index.candidate(doc, world.upcast(), &frozen, &ranges[i..], config)
        else {
            continue;
        };
        let Some(pos) = doc.introspector().position(candidate.location) else {
            continue;
        };
        pages.insert(pos.page.get() - 1);
        order.push(candidate.location);
        selected.insert(candidate.location, candidate);
    }
    for page in pages {
        let Some(page) = doc.pages().get(page) else {
            return vec![];
        };
        let mut scan = Scan {
            selected: &mut selected,
            active: None,
            remaining: 200_000,
        };
        if scan.read(&page.frame, 0).is_none() {
            return vec![];
        }
    }
    if provider.freeze(build).is_err() {
        return vec![];
    }
    order
        .into_iter()
        .filter_map(|loc| selected.remove(&loc)?.finish(strings, source.text()))
        .collect()
}

// A second occurrence of a span (e.g. #include twice) is ambiguous.
struct Index {
    locations: FxHashMap<Span, Option<Location>>,
    groups: FxHashMap<Span, Option<Location>>,
    titles: FxHashMap<Label, Option<SharedString>>,
}

impl Index {
    fn new(doc: &PagedDocument) -> Self {
        let mut locations = FxHashMap::default();
        let mut groups = FxHashMap::default();
        let mut refs = FxHashSet::default();
        for elem in doc.introspector().elements().all() {
            if let Some(group) = elem.to_packed::<CiteGroup>() {
                if let Some(first) = group.children.iter().find(|c| c.is::<CiteElem>()) {
                    groups
                        .entry(first.span())
                        .and_modify(|l| *l = None)
                        .or_insert(elem.location());
                }
                continue;
            }
            if let Some(reference) = elem.to_packed::<RefElem>() {
                refs.insert(reference.target);
            } else if !elem.is::<FootnoteElem>() {
                continue;
            }
            locations
                .entry(elem.span())
                .and_modify(|loc| *loc = None)
                .or_insert(elem.location());
        }
        let mut titles = FxHashMap::default();
        if !refs.is_empty() {
            // Same bibliography parser and figure caption extraction as
            // Typst IDE. Duplicate keys cannot identify a unique hover card.
            let (labels, _) = typst_ide::analyze_labels(doc);
            for (label, title) in labels {
                if !refs.contains(&label) {
                    continue;
                }
                titles
                    .entry(label)
                    .and_modify(|s| *s = None)
                    .or_insert_with(|| title.and_then(|s| hover(&s)));
            }
        }
        Self {
            locations,
            groups,
            titles,
        }
    }

    fn candidate(
        &self,
        doc: &PagedDocument,
        world: &dyn World,
        source: &Source,
        ranges: &[Range<usize>],
        config: ConcealmentConfig,
    ) -> Option<Candidate> {
        let mut range = ranges.first()?.clone();
        let text = source.text().get(range.clone())?;
        let start = range.start + usize::from(text.starts_with('#'));
        let leaf = LinkedNode::new(source.root()).leaf_at(start, Side::After)?;
        let mut node = &leaf;
        // @key's RefMarker leaf and its Ref parent cover the same bytes.
        while node.range() != (start..range.end) || !self.locations.contains_key(&node.span()) {
            node = node.parent()?;
        }
        if node.diagnosis().errors {
            return None;
        }
        let mut location = (*self.locations.get(&node.span())?)?;
        let elements = doc.introspector().elements();
        let elem = elements.get_by_loc(&location)?;
        let (kind, hover) = if let Some(note) = elem.to_packed::<FootnoteElem>() {
            let call = node.get().cast::<ast::FuncCall>()?;
            if !config.footnotes
                || !matches!(call.callee(),ast::Expr::Ident(i) if i.as_str()=="footnote")
            {
                return None;
            }
            (Kind::Footnote, hover(&note.body_content()?.plain_text())?)
        } else {
            if !config.refs_and_citations {
                return None;
            }
            let key = elem.to_packed::<RefElem>()?.target;
            let name = if let Some(reference) = node.get().cast::<ast::Ref>() {
                reference.target()
            } else {
                let call = node.get().cast::<ast::FuncCall>()?;
                if !matches!(call.callee(),ast::Expr::Ident(i) if i.as_str()=="ref") {
                    return None;
                }
                call.args().items().find_map(|arg| match arg {
                    ast::Arg::Pos(ast::Expr::Label(label)) => Some(label.get()),
                    _ => None,
                })?
            };
            if &*key.resolve() != name {
                return None;
            }
            let title = self.titles.get(&key).cloned().flatten();
            match elements.query_label(key) {
                Ok(target) => {
                    // An equation made entirely from drawing primitives or
                    // an uncaptioned figure may have no plain-text title.
                    let title = title.or_else(|| {
                        let span = target.span();
                        let source = world.source(span.id()?).ok()?;
                        hover(source.text().get(world.range(span)?)?)
                    })?;
                    (Kind::Reference(target.location()?), title)
                }
                Err(_) => {
                    // Typst leaves the original Ref tags in the frame, but
                    // places the formatted string inside one CiteGroup tag.
                    location = (*self.groups.get(&node.span())?)?;
                    let group = elements.get_by_loc(&location)?.to_packed::<CiteGroup>()?;
                    let mut titles = String::new();
                    let mut count = 0;
                    for child in group.children.iter().filter(|c| c.is::<CiteElem>()) {
                        let cite = child.to_packed::<CiteElem>()?;
                        let span = child.span();
                        if span.id() != Some(source.id()) {
                            return None;
                        }
                        let mut actual = world.range(span)?;
                        let expected = ranges.get(count)?;
                        if actual.start == expected.start + 1
                            && source.text().get(expected.start..actual.start) == Some("#")
                        {
                            actual.start -= 1;
                        }
                        // Reject partial viewport groups, generated references,
                        // repeated includes, or comments between citations.
                        if actual != *expected
                            || (count > 0
                                && !source
                                    .text()
                                    .get(range.end..actual.start)?
                                    .bytes()
                                    .all(|b| b.is_ascii_whitespace()))
                        {
                            return None;
                        }
                        let loc = (*self.locations.get(&span)?)?;
                        if elements.get_by_loc(&loc)?.to_packed::<RefElem>()?.target != cite.key {
                            return None;
                        }
                        range.end = actual.end;
                        if count > 0 {
                            titles.push('\n');
                        }
                        if let Some(Some(title)) = self.titles.get(&cite.key) {
                            titles.push_str(title);
                        } else {
                            titles.push_str(&cite.key.resolve());
                        }
                        count += 1;
                    }
                    if count == 0 {
                        return None;
                    }
                    (Kind::Citation, titles.into())
                }
            }
        };
        Some(Candidate {
            range,
            location,
            kind,
            hover,
            text: String::new(),
            started: false,
            ended: false,
            invalid: false,
            link: None,
        })
    }
}

fn hover(text: &str) -> Option<SharedString> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let end = text.floor_char_boundary(text.len().min(1024));
    Some(
        if end < text.len() {
            format!("{}…", &text[..end])
        } else {
            text.to_owned()
        }
        .into(),
    )
}

enum Kind {
    Reference(Location),
    Citation,
    Footnote,
}

struct Candidate {
    range: Range<usize>,
    location: Location,
    kind: Kind,
    hover: SharedString,
    text: String,
    started: bool,
    ended: bool,
    invalid: bool,
    link: Option<Location>,
}

impl Candidate {
    fn finish(self, strings: &dyn Translator, source: &str) -> Option<ConcealmentAtom> {
        let label = self.text.trim();
        if self.invalid || !self.ended || label.is_empty() || label.contains(['\n', '\r']) {
            return None;
        }
        let link = self.link;
        let hover = self.hover;
        let visual = match self.kind {
            Kind::Reference(target) if link == Some(target) => AtomVisual::RefOrCitation {
                label: label.to_owned().into(),
                hover,
            },
            Kind::Citation => AtomVisual::RefOrCitation {
                label: label.to_owned().into(),
                hover,
            },
            Kind::Footnote
                if link == Some(self.location.variant(1))
                    && label.bytes().all(|b| b.is_ascii_digit()) =>
            {
                AtomVisual::Footnote {
                    label: strings.fmt_footnote(label).into(),
                    hover,
                }
            }
            _ => return None,
        };
        ConcealmentAtom::new(source, self.range, visual)
    }
}

// A location's tags and text may be in different nested groups. Walk the
// requested pages once in paint order. Unpaired, overlapping or composite
// markers are intentionally left in source form.
struct Scan<'a> {
    selected: &'a mut FxHashMap<Location, Candidate>,
    active: Option<Location>,
    remaining: usize,
}
impl Scan<'_> {
    fn read(&mut self, frame: &Frame, depth: usize) -> Option<()> {
        if depth > 64 {
            return None;
        }
        for (_, item) in frame.items() {
            self.remaining = self.remaining.checked_sub(1)?;
            if let FrameItem::Group(group) = item {
                self.read(&group.frame, depth + 1)?;
                continue;
            }
            if let FrameItem::Tag(Tag::Start(elem, _)) = item
                && let Some(loc) = elem.location()
                && self.selected.contains_key(&loc)
            {
                if let Some(prev) = self.active {
                    self.selected.get_mut(&prev)?.invalid = true
                }
                let record = self.selected.get_mut(&loc)?;
                record.invalid |= self.active.is_some() || record.started;
                record.started = true;
                self.active = Some(loc);
                continue;
            }
            let Some(loc) = self.active else { continue };
            let record = self.selected.get_mut(&loc)?;
            match item {
                FrameItem::Tag(Tag::End(end, ..)) if *end == loc => {
                    record.ended = true;
                    self.active = None;
                }
                FrameItem::Tag(Tag::Start(elem, _)) => {
                    if elem.is::<CiteGroup>()
                        || elem.is::<FootnoteElem>()
                        || (elem.is::<RefElem>() && !matches!(record.kind, Kind::Citation))
                    {
                        record.invalid = true
                    }
                }
                FrameItem::Text(text) => {
                    if record.text.len() + text.text.len() > 4096 {
                        record.invalid = true
                    } else {
                        record.text.push_str(&text.text)
                    }
                }
                FrameItem::Link(Destination::Location(dest), _) => {
                    if !matches!(record.kind, Kind::Citation)
                        && record.link.replace(*dest).is_some_and(|old| old != *dest)
                    {
                        record.invalid = true
                    }
                }
                FrameItem::Image(..) | FrameItem::Link(..) | FrameItem::Shape(..) => {
                    record.invalid = true
                }
                _ => {}
            }
        }
        Some(())
    }
}

pub(super) fn thumbnail(
    path: &str,
    id: FileId,
    provider: &dyn WorldProvider,
    build: BuildId,
) -> Option<Arc<RenderImage>> {
    let rel = id.vpath().parent()?.join(path).ok()?;
    let file = RootedPath::new(id.root().clone(), rel).intern();
    let world = provider.freeze(build).ok()?;
    if world.build_id() != build {
        return None;
    }
    let bytes = world.file(file).ok()?;
    if bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes.as_slice()))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > 16_777_216
        || decoder.total_bytes() > 64 * 1024 * 1024
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let img = DynamicImage::from_decoder(decoder).ok()?;
    let mut img = if w.max(h) > 256 {
        img.thumbnail(256, 256)
    } else {
        img
    };
    img.apply_orientation(orientation);
    if provider.freeze(build).ok()?.file(file).ok()? != bytes {
        return None;
    }
    Some(vector::render_image(img.into_rgba8()))
}
