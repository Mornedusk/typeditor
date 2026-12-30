use super::raster::OutputPlan;
use crate::contracts::{PaperColorMode, RasterKey, RenderDemand};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use typeditor_core::contracts::PreviewSnapshot;
use typst_layout::Page;
use typst_library::{
    layout::{Frame, FrameItem},
    visualize::{FixedStroke, ImageKind, Paint},
};

pub(super) type Digest = [u8; 32];
const VERSION: &[u8] = b"typst-render/0.15.1;bleed=off;colors=2;commands=1";

/// Renderer-specific normalized drawing identity. Run on a background worker.
/// Page numbering, source spans, labels, and interactive links are excluded.
#[cfg(test)]
pub(super) fn visual_digest(page: &Page, paper: PaperColorMode) -> Digest {
    let cancel = AtomicBool::new(false);
    let mut resources = Resources::default();
    colored(
        resources.page(page, &cancel).expect("uncancelled digest"),
        paper,
    )
}

pub(super) fn colored(base: Digest, paper: PaperColorMode) -> Digest {
    let mut hash = blake3::Hasher::new();
    hash.update(VERSION);
    hash.update(&base);
    hash.update(&[match paper {
        PaperColorMode::Standard => 0,
        PaperColorMode::DarkPaper => 1,
    }]);
    hash.finalize().into()
}

// Feed typed, length-delimited writes to BLAKE3. Rust Hash is only used for
// the pinned renderer's leaf data, never a persisted or cross-platform key.
struct Commands(blake3::Hasher);

impl Hasher for Commands {
    fn finish(&self) -> u64 {
        let mut bytes = [0; 8];
        self.0.finalize_xof().fill(&mut bytes);
        u64::from_le_bytes(bytes)
    }
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(&(bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }
}

// Only used while the immutable document is leased. Slice addresses coalesce
// reads of the same living resource; the digest includes its actual contents.
#[derive(Default)]
struct Resources {
    blobs: HashMap<(usize, usize), Digest>,
}

impl Resources {
    fn blob(&mut self, bytes: &[u8], h: &mut Commands, cancel: &AtomicBool) -> Option<()> {
        let key = (bytes.as_ptr() as usize, bytes.len());
        if let std::collections::hash_map::Entry::Vacant(slot) = self.blobs.entry(key) {
            let mut hash = blake3::Hasher::new();
            for part in bytes.chunks(65536) {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                hash.update(part);
            }
            slot.insert(hash.finalize().into());
        }
        h.write(&self.blobs[&key]);
        Some(())
    }

    fn page(&mut self, page: &Page, cancel: &AtomicBool) -> Option<Digest> {
        let mut h = Commands(blake3::Hasher::new());
        h.write(VERSION);
        self.paint(page.fill_or_white().as_ref(), &mut h, cancel)?;
        self.frame(&page.frame, &mut h, cancel)?;
        Some(h.0.finalize().into())
    }

    fn stroke(
        &mut self,
        stroke: Option<&FixedStroke>,
        h: &mut Commands,
        cancel: &AtomicBool,
    ) -> Option<()> {
        let Some(s) = stroke else {
            h.write_u8(0);
            return Some(());
        };
        h.write_u8(1);
        (s.thickness, s.cap, s.join, &s.dash, s.miter_limit).hash(h);
        self.paint(Some(&s.paint), h, cancel)
    }

    fn paint(
        &mut self,
        paint: Option<&Paint>,
        h: &mut Commands,
        cancel: &AtomicBool,
    ) -> Option<()> {
        match paint {
            Some(Paint::Tiling(t)) => {
                h.write_u8(1);
                (t.size(), t.spacing(), t.offset(), t.relative()).hash(h);
                self.frame(t.frame(), h, cancel)?;
            }
            Some(Paint::Solid(_) | Paint::Gradient(_)) => {
                h.write_u8(2);
                paint.hash(h);
            }
            None => h.write_u8(0),
        }
        Some(())
    }

    fn frame(&mut self, frame: &Frame, h: &mut Commands, cancel: &AtomicBool) -> Option<()> {
        (frame.size(), frame.kind()).hash(h);
        for (i, (pos, item)) in frame.items().enumerate() {
            if i % 128 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            match item {
                FrameItem::Tag(_) | FrameItem::Link(..) => continue,
                FrameItem::Group(g) => {
                    h.write_u8(1);
                    (pos, g.transform, &g.clip).hash(h);
                    self.frame(&g.frame, h, cancel)?;
                }
                FrameItem::Text(t) => {
                    h.write_u8(2);
                    let font = t.font.font();
                    (pos, t.size, font.index(), t.font.variations()).hash(h);
                    self.blob(font.data().as_slice(), h, cancel)?;
                    self.paint(Some(&t.fill), h, cancel)?;
                    self.stroke(t.stroke.as_ref(), h, cancel)?;
                    t.glyphs.len().hash(h);
                    for (j, g) in t.glyphs.iter().enumerate() {
                        if j % 128 == 0 && cancel.load(Ordering::Relaxed) {
                            return None;
                        }
                        (g.id, g.x_advance, g.y_advance, g.x_offset, g.y_offset).hash(h);
                    }
                }
                FrameItem::Shape(s, _) => {
                    h.write_u8(3);
                    (pos, &s.geometry, s.fill_rule).hash(h);
                    self.paint(s.fill.as_ref(), h, cancel)?;
                    self.stroke(s.stroke.as_ref(), h, cancel)?;
                }
                FrameItem::Image(image, size, _) => {
                    h.write_u8(4);
                    (pos, size, image.scaling(), image.kind()).hash(h);
                    let bytes = match image.kind() {
                        ImageKind::Raster(r) => r.data().as_slice(),
                        ImageKind::Svg(s) => s.data().as_slice(),
                        ImageKind::Pdf(p) => p.document().pdf().data().as_ref(),
                    };
                    self.blob(bytes, h, cancel)?;
                }
            }
        }
        h.write_u8(0);
        Some(())
    }
}

// Compute both paper variants during indexing. Frame-time lookups only
// read immutable identities, including when the user switches paper mode.
#[derive(Clone, Copy)]
struct Identity {
    base: Digest,
    standard: Digest,
    dark: Digest,
    plan: OutputPlan,
}
impl Identity {
    fn new(base: Digest, page: &Page) -> Self {
        Self {
            base,
            plan: OutputPlan::new(page),
            standard: colored(base, PaperColorMode::Standard),
            dark: colored(base, PaperColorMode::DarkPaper),
        }
    }
}

pub(super) struct Digests {
    pub cancel: AtomicBool,
    progress: AtomicUsize,
    sender: Sender<RenderDemand>,
    priority: Receiver<RenderDemand>,
    pages: OnceLock<Vec<OnceLock<Identity>>>,
    reverse: OnceLock<HashMap<Digest, Vec<u32>>>,
}

impl Default for Digests {
    fn default() -> Self {
        let (sender, priority) = bounded(1);
        Self {
            sender,
            priority,
            progress: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
            pages: OnceLock::new(),
            reverse: OnceLock::new(),
        }
    }
}

impl Digests {
    // One foreground producer. Reuse the channel slot when scrolling faster
    // than indexing, sharing the demand's existing visible-page allocation.
    pub fn prioritize(&self, demand: &RenderDemand) {
        let _ = self.priority.try_recv();
        let _ = self.sender.try_send(demand.clone());
    }

    pub fn progress(&self) -> usize {
        self.progress.load(Ordering::Acquire)
    }

    pub fn key(
        &self,
        page: u32,
        paper: PaperColorMode,
        bucket: i16,
        thumbnail: bool,
    ) -> Option<RasterKey> {
        let id = self.identity(page)?;
        id.plan.key(self.pixels(page, paper)?, bucket, thumbnail)
    }

    pub fn native(
        &self,
        page: u32,
        paper: PaperColorMode,
        bucket: i16,
        p: f32,
    ) -> Option<super::raster::NativePage> {
        self.identity(page)?
            .plan
            .native(self.pixels(page, paper)?, bucket, p)
    }

    pub fn get(&self, page: u32) -> Option<Digest> {
        Some(self.identity(page)?.base)
    }

    pub fn pixels(&self, page: u32, paper: PaperColorMode) -> Option<Digest> {
        let id = self.identity(page)?;
        Some(match paper {
            PaperColorMode::Standard => id.standard,
            PaperColorMode::DarkPaper => id.dark,
        })
    }

    fn identity(&self, page: u32) -> Option<&Identity> {
        self.pages.get()?.get(page.checked_sub(1)? as usize)?.get()
    }

    pub fn done(&self) -> bool {
        self.reverse.get().is_some()
    }

    pub fn nearest(&self, digest: Digest, page: u32) -> Option<u32> {
        let pages = self.reverse.get()?.get(&digest)?;
        let i = pages.partition_point(|&n| n < page);
        pages[i.saturating_sub(1)..(i + 1).min(pages.len())]
            .iter()
            .copied()
            .min_by_key(|p| p.abs_diff(page))
    }

    pub fn index(
        &self,
        doc: &PreviewSnapshot,
        previous: Option<(Arc<PreviewSnapshot>, Arc<Self>)>,
    ) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        let n = doc.doc.pages().len().min(doc.pages.len());
        let pages = self
            .pages
            .get_or_init(|| (0..n).map(|_| OnceLock::new()).collect());
        let mut resources = Resources::default();
        let mut verify = |i: usize| {
            if self.cancel.load(Ordering::Relaxed) {
                return None;
            }
            let page = doc.doc.pages().get(i)?;
            if pages[i].get().is_some() {
                return Some(());
            }
            // A structural hash only selects a candidate. Shared immutable
            // drawing commands plus verified container and fill allow a fast
            // path. Compare both leases while alive, never cache an address.
            let shared = previous.as_ref().and_then(|(old, index)| {
                let before = old.doc.pages().get(i)?;
                let f = &before.frame;
                let g = &page.frame;
                (old.pages.structural_hashes.get(i) == doc.pages.structural_hashes.get(i)
                    && f.size() == g.size()
                    && f.kind() == g.kind()
                    && std::ptr::eq(f.items().as_slice(), g.items().as_slice())
                    && before.fill_or_white() == page.fill_or_white())
                .then(|| index.identity(i as u32 + 1).copied())
                .flatten()
            });
            let digest = match shared {
                Some(value) => value,
                None => Identity::new(resources.page(page, &self.cancel)?, page),
            };
            let _ = pages[i].set(digest);
            self.progress.fetch_add(1, Ordering::Release);
            Some(())
        };
        for i in 0..n {
            if let Ok(demand) = self.priority.try_recv() {
                let urgent = demand
                    .target_page
                    .into_iter()
                    .chain(super::center_out(&demand.visible));
                for page in urgent.take(64).filter(|&p| p > 0 && p as usize <= n) {
                    if verify((page - 1) as usize).is_none() {
                        return;
                    }
                }
            }
            if verify(i).is_none() {
                return;
            }
        }
        let mut reverse = HashMap::<Digest, Vec<u32>>::new();
        for (i, digest) in pages.iter().enumerate() {
            if self.cancel.load(Ordering::Relaxed) {
                return;
            }
            let Some(identity) = digest.get() else {
                return;
            };
            reverse
                .entry(identity.base)
                .or_default()
                .push((i + 1) as u32);
        }
        let _ = self.reverse.set(reverse);
    }
}
