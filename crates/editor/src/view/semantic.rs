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
    sync::{Arc, Weak},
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

pub(super) fn resolve(
    source: &Source,
    ranges: &[Range<usize>],
    snapshot: Option<&PreviewSnapshot>,
    provider: Option<&dyn WorldProvider>,
    build: BuildId,
    config: ConcealmentConfig,
    strings: &dyn Translator,
) -> Vec<ConcealmentAtom> {
    let (Some(snapshot), Some(provider)) = (snapshot, provider) else {
        return vec![];
    };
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
    let index = Index::get(doc);
    let mut pages = FxHashSet::default();
    let mut selected = FxHashMap::default();
    let mut order = Vec::new();
    for range in ranges {
        let Some(candidate) = index.candidate(doc, world.upcast(), &frozen, range.clone(), config)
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
        .filter_map(|loc| selected.remove(&loc)?.finish(strings))
        .collect()
}

// Only a weak document identity and compact data may survive the worker
// request. A second occurrence of a span (e.g. #include twice) is ambiguous.
struct Index {
    document: Weak<PagedDocument>,
    locations: FxHashMap<Span, Option<Location>>,
    titles: FxHashMap<Label, Option<SharedString>>,
}

impl Index {
    fn get(doc: &Arc<PagedDocument>) -> Arc<Self> {
        static LAST: Mutex<Option<Arc<Index>>> = Mutex::new(None);
        let document = Arc::downgrade(doc);
        if let Some(hit) = LAST
            .lock()
            .as_ref()
            .filter(|i| i.document.ptr_eq(&document))
        {
            return hit.clone();
        }
        let mut locations = FxHashMap::default();
        let mut refs = FxHashSet::default();
        for elem in doc.introspector().elements().all() {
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
            let (labels, _) = typst_ide::analyze_labels(doc.as_ref());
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
        let index = Arc::new(Self {
            document,
            locations,
            titles,
        });
        *LAST.lock() = Some(index.clone());
        index
    }

    fn candidate(
        &self,
        doc: &PagedDocument,
        world: &dyn World,
        source: &Source,
        range: Range<usize>,
        config: ConcealmentConfig,
    ) -> Option<Candidate> {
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
        let location = (*self.locations.get(&node.span())?)?;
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
                Err(_) => (Kind::Citation(key), title?),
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
            cite: None,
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
    Citation(Label),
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
    cite: Option<Label>,
}

impl Candidate {
    fn finish(self, strings: &dyn Translator) -> Option<ConcealmentAtom> {
        let label = self.text.trim();
        if self.invalid || !self.ended || label.is_empty() || label.contains(['\n', '\r']) {
            return None;
        }
        let link = self.link?;
        let hover = self.hover;
        let visual = match self.kind {
            Kind::Reference(target) if link == target => AtomVisual::RefOrCitation {
                label: label.to_owned().into(),
                hover,
            },
            Kind::Citation(key) if self.cite == Some(key) => AtomVisual::RefOrCitation {
                label: label.to_owned().into(),
                hover,
            },
            Kind::Footnote
                if link == self.location.variant(1)
                    && label.bytes().all(|b| b.is_ascii_digit()) =>
            {
                AtomVisual::Footnote {
                    label: strings.fmt_footnote(label).into(),
                    hover,
                }
            }
            _ => return None,
        };
        Some(ConcealmentAtom {
            source: self.range,
            visual,
        })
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
                    if let Some(group) = elem.to_packed::<CiteGroup>() {
                        let mut cites = group
                            .children
                            .iter()
                            .filter_map(|c| c.to_packed::<CiteElem>());
                        record.invalid |= record.cite.is_some();
                        record.cite = cites.next().map(|c| c.key);
                        record.invalid |= cites.next().is_some();
                    }
                    if elem.is::<RefElem>() || elem.is::<FootnoteElem>() {
                        record.invalid = true
                    }
                }
                FrameItem::Text(text) => {
                    if record.text.len() + text.text.len() > 256 {
                        record.invalid = true
                    } else {
                        record.text.push_str(&text.text)
                    }
                }
                FrameItem::Link(Destination::Location(dest), _) => {
                    if record.link.replace(*dest).is_some_and(|old| old != *dest) {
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
