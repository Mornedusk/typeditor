use super::raster::OutputPlan;
use crate::contracts::{PaperColorMode, RasterKey, RenderDemand};
use crossbeam_channel::{Receiver, Sender, bounded};
use rayon::prelude::*;
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use typeditor_core::contracts::PreviewSnapshot;
use typst_layout::Page;
use typst_library::{
    layout::{Frame, FrameItem},
    visualize::{FixedStroke, ImageKind, Paint},
};

// Keep document scanning and old snapshot destruction off the raster
// executor, including when the renderer is configured for a single worker.
pub(super) const INDEX_THREADS: usize = 2;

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
type BlobKey = (usize, usize);
type BlobSlot = Arc<OnceLock<Option<Digest>>>;
type BlobIndex = Arc<Mutex<HashMap<BlobKey, BlobSlot>>>;

#[derive(Default)]
struct Resources {
    // Only first use per lane visits the index. Never hold the map lock
    // while hashing a font or PDF, or waiting for another lane to do so.
    shared: BlobIndex,
    blobs: HashMap<BlobKey, Digest>,
}

impl Resources {
    fn blob(&mut self, bytes: &[u8], h: &mut Commands, cancel: &AtomicBool) -> Option<()> {
        let key = (bytes.as_ptr() as usize, bytes.len());
        let digest = match self.blobs.entry(key) {
            std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => {
                let shared = self.shared.lock().ok()?.entry(key).or_default().clone();
                let digest = *shared.get_or_init(|| {
                    let mut hash = blake3::Hasher::new();
                    for part in bytes.chunks(65536) {
                        if cancel.load(Ordering::Relaxed) {
                            return None;
                        }
                        hash.update(part);
                    }
                    Some(hash.finalize().into())
                });
                slot.insert(digest?)
            }
        };
        h.write(digest);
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
    pub wake: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub gate: Option<super::tests::Gate>,
    #[cfg(test)]
    pub page_gate: Option<(u32, super::tests::Gate)>,
    progress: AtomicUsize,
    sender: Sender<(RenderDemand, Vec<u32>)>,
    priority: Receiver<(RenderDemand, Vec<u32>)>,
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
            wake: None,
            #[cfg(test)]
            gate: None,
            #[cfg(test)]
            page_gate: None,
            pages: OnceLock::new(),
            reverse: OnceLock::new(),
        }
    }
}

impl Digests {
    // One foreground producer. Reuse the channel slot when scrolling faster
    // than indexing, sharing the demand's existing visible-page allocation.
    pub fn prioritize(&self, demand: &RenderDemand, strip: &[u32]) {
        let _ = self.priority.try_recv();
        let _ = self.sender.try_send((demand.clone(), strip.to_vec()));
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

    pub fn thumbnail(&self, page: u32) -> Option<super::raster::ThumbnailPlan> {
        Some(self.identity(page)?.plan.thumbnail())
    }

    pub fn scratch(&self, page: u32, paper: PaperColorMode) -> usize {
        if paper == PaperColorMode::DarkPaper
            || self.identity(page).is_none_or(|i| i.plan.requires_scratch)
        {
            super::raster::SCRATCH_PER_WORKER
        } else {
            0
        }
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
        let shared = BlobIndex::default();
        let mut lanes: Vec<_> = (0..rayon::current_num_threads()
            .min(INDEX_THREADS)
            .min(n.max(1)))
            .map(|_| Resources {
                shared: shared.clone(),
                ..Default::default()
            })
            .collect();
        let verify = |resources: &mut Resources, i: usize| {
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
            if self.cancel.load(Ordering::Relaxed) {
                return None;
            }
            #[cfg(test)]
            if let Some((number, gate)) = &self.page_gate
                && i + 1 == *number as usize
            {
                gate.block();
            }
            if pages[i].set(digest).is_ok() {
                self.progress.fetch_add(1, Ordering::Release);
                if let Some(wake) = &self.wake {
                    wake();
                }
            }
            Some(())
        };
        // Bound the latency of new priority requests to a single small
        // batch. The caller runs inside the dedicated index pool.
        let batch = lanes.len() * 4;
        for base in (0..n).step_by(batch) {
            if let Ok((demand, strip)) = self.priority.try_recv() {
                let urgent = super::demand_order(&demand).chain(strip);
                for page in urgent.take(64).filter(|&p| p > 0 && p as usize <= n) {
                    if verify(&mut lanes[0], (page - 1) as usize).is_none() {
                        return;
                    }
                }
            }
            let end = (base + batch).min(n);
            let stride = lanes.len();
            if lanes
                .par_iter_mut()
                .enumerate()
                .try_for_each(|(lane, resources)| {
                    #[cfg(test)]
                    if base == batch
                        && let Some(gate) = &self.gate
                    {
                        gate.block();
                    }
                    (base + lane..end)
                        .step_by(stride)
                        .try_for_each(|i| verify(resources, i))
                })
                .is_none()
            {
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
        if !self.cancel.load(Ordering::Relaxed) {
            let _ = self.reverse.set(reverse);
            if let Some(wake) = &self.wake {
                wake();
            }
        }
    }
}
