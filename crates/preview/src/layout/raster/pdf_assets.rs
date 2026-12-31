//! Only completed premultiplied surfaces cross the Hayro thread boundary.
use super::{MAX_EDGE, thumbnail::Span};
use crossbeam_channel::{Receiver, RecvTimeoutError, SendTimeoutError, Sender, bounded};
use hayro::{
    RenderCache, RenderSettings,
    hayro_interpret::{
        InterpreterSettings,
        font::{FontQuery, StandardFont},
    },
};
use lru::LruCache;
use parking_lot::Mutex;
use std::{
    sync::{
        Arc, LazyLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tiny_skia::{IntSize, Pixmap};
use typst_library::visualize::PdfImage;

const BUDGET: usize = 128 << 20;
const LANES: usize = 4;
const CANCEL_INTERVAL: Duration = Duration::from_micros(500);
pub(super) static ASSETS: LazyLock<PdfAssetCache> = LazyLock::new(PdfAssetCache::new);

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct PdfAssetStats {
    pub hits: u64,
    pub misses: u64,
    pub cold_pdf_renders: u64,
    pub bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    digest: [u8; 32],
    page: usize,
    edge: u32,
}

// A full-size technical drawing can have a grid line every point. Retain
// ~3 samples per PDF point there to preserve white space between hairlines.
// Small figures still get a 1024px floor regardless of their on-page size.
const TIERS: [u32; 7] = [1024, 1600, 2048, 2560, 3072, 3584, MAX_EDGE];

impl Key {
    fn new(pdf: &PdfImage, target: u32, digest: [u8; 32]) -> Self {
        let intrinsic = (pdf.width().max(pdf.height()) * 3.2).round() as u32;
        let minimum = target.max(intrinsic.min(2560));
        let edge = TIERS
            .into_iter()
            .find(|&n| n >= minimum)
            .unwrap_or(MAX_EDGE);
        Self {
            digest,
            page: pdf.page_index(),
            edge,
        }
    }

    fn usable(self) -> impl Iterator<Item = Self> {
        TIERS
            .into_iter()
            .filter(move |&edge| edge >= self.edge)
            .map(move |edge| Self { edge, ..self })
    }
}

struct Surfaces {
    lru: LruCache<Key, Arc<Pixmap>>,
    stats: PdfAssetStats,
}

impl Surfaces {
    fn find(&mut self, key: Key) -> Option<Arc<Pixmap>> {
        for candidate in key.usable() {
            if let Some(image) = self.lru.get(&candidate) {
                self.stats.hits += 1;
                return Some(image.clone());
            }
        }
        None
    }

    fn store(&mut self, key: Key, image: Arc<Pixmap>) {
        let bytes = image.data().len();
        if bytes > BUDGET {
            return;
        }
        // Replace obsolete lower tiers while outstanding readers retain their Arc.
        for edge in TIERS.into_iter().take_while(|&edge| edge <= key.edge) {
            if let Some(old) = self.lru.pop(&Key { edge, ..key }) {
                self.stats.bytes -= old.data().len();
            }
        }
        while self.stats.bytes + bytes > BUDGET {
            let Some((_, old)) = self.lru.pop_lru() else {
                break;
            };
            self.stats.bytes -= old.data().len();
        }
        self.stats.bytes += bytes;
        self.lru.put(key, image);
    }
}

struct Job {
    pdf: PdfImage,
    key: Key,
    reply: Sender<Option<Arc<Pixmap>>>,
    abandoned: Arc<AtomicBool>,
}

struct DocumentHash {
    document: Weak<hayro::hayro_syntax::Pdf>,
    digest: [u8; 32],
}

pub(super) struct PdfAssetCache {
    documents: Mutex<LruCache<usize, DocumentHash>>,
    surfaces: Arc<Mutex<Surfaces>>,
    lanes: [Mutex<Option<Sender<Job>>>; LANES],
}

impl PdfAssetCache {
    pub(super) fn new() -> Self {
        Self {
            documents: Mutex::new(LruCache::new(
                std::num::NonZeroUsize::new(64).expect("nonzero document cache"),
            )),
            surfaces: Arc::new(Mutex::new(Surfaces {
                lru: LruCache::unbounded(),
                stats: Default::default(),
            })),
            lanes: std::array::from_fn(|_| Mutex::new(None)),
        }
    }

    // Weak identity avoids rehashing a multi-megabyte immutable PDF for
    // every tile. Only content hashes identify the rendered surfaces.
    fn cached_key(&self, pdf: &PdfImage, edge: u32) -> Option<Key> {
        let document = pdf.document().pdf();
        let id = Arc::as_ptr(document) as usize;
        let mut cache = self.documents.lock();
        let hit = cache.get(&id)?;
        Weak::ptr_eq(&hit.document, &Arc::downgrade(document))
            .then(|| Key::new(pdf, edge, hit.digest))
    }

    fn key(&self, pdf: &PdfImage, edge: u32) -> Key {
        if let Some(key) = self.cached_key(pdf, edge) {
            return key;
        }
        let document = pdf.document().pdf();
        let digest = *blake3::hash(document.data().as_ref()).as_bytes();
        self.documents.lock().put(
            Arc::as_ptr(document) as usize,
            DocumentHash {
                document: Arc::downgrade(document),
                digest,
            },
        );
        Key::new(pdf, edge, digest)
    }

    pub(super) fn has_warm_pdf(&self, pdf: &PdfImage, target_edge: u32) -> bool {
        // Admission runs on the foreground thread. Leave unknown document
        // hashes to the raster worker, even if another PDF shares its bytes.
        let Some(key) = self.cached_key(pdf, target_edge) else {
            return false;
        };
        let state = self.surfaces.lock();
        key.usable().any(|candidate| state.lru.contains(&candidate))
    }

    pub(super) fn stats(&self) -> PdfAssetStats {
        self.surfaces.lock().stats
    }

    #[cfg(test)]
    pub(super) fn reset_for_tests(&self) {
        self.documents.lock().clear();
        let mut state = self.surfaces.lock();
        state.lru.clear();
        state.stats = Default::default();
        drop(state);
        for lane in &self.lanes {
            *lane.lock() = None;
        }
    }

    fn acquire(&self, pdf: &PdfImage, target: u32, cancel: &AtomicBool) -> Option<Arc<Pixmap>> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let key = self.key(pdf, target);
        if let Some(found) = self.surfaces.lock().find(key) {
            return Some(found);
        }

        // Coalesce simultaneous viewport and strip misses. Never wait for
        // another PDF with the global LRU locked.
        let lane = &self.lanes[usize::from(key.digest[0]) % LANES];
        let mut slot = loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(slot) = lane.try_lock_for(CANCEL_INTERVAL) {
                break slot;
            }
        };
        if let Some(found) = self.surfaces.lock().find(key) {
            return Some(found);
        }
        if slot.is_none() {
            let (tx, rx) = bounded(0);
            let surfaces = self.surfaces.clone();
            std::thread::Builder::new()
                .name("preview-pdf".into())
                .spawn(move || serve(rx, surfaces))
                .ok()?;
            *slot = Some(tx);
        }
        let (reply, result) = bounded(1);
        let abandoned = Arc::new(AtomicBool::new(false));
        let mut job = Job {
            pdf: pdf.clone(),
            key,
            reply,
            abandoned: abandoned.clone(),
        };
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            match slot.as_ref()?.send_timeout(job, CANCEL_INTERVAL) {
                Ok(()) => break,
                Err(SendTimeoutError::Timeout(pending)) => job = pending,
                Err(SendTimeoutError::Disconnected(_)) => {
                    *slot = None;
                    return None;
                }
            }
        }
        loop {
            if cancel.load(Ordering::Relaxed) {
                abandoned.store(true, Ordering::Relaxed);
                return None;
            }
            match result.recv_timeout(CANCEL_INTERVAL) {
                Ok(image) => return image,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    *slot = None;
                    return None;
                }
            }
        }
    }

    pub(super) fn texture(
        &self,
        pdf: &PdfImage,
        width: u32,
        height: u32,
        cancel: &AtomicBool,
    ) -> Option<Arc<Pixmap>> {
        let image = self.acquire(pdf, width.max(height), cancel)?;
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let w = image.width().min(width);
        let h = image.height().min(height);
        let result = if (w, h) == (image.width(), image.height()) {
            image
        } else {
            Arc::new(reduce(&image, w, h, cancel)?)
        };
        (!cancel.load(Ordering::Relaxed)).then_some(result)
    }
}

// Each lane has one owner for the non-Send cache, one borrowed document
// and no queued draws. On cancellation a worker can leave immediately.
// An already-running Hayro call can finish and publish for the next view.
fn serve(rx: Receiver<Job>, surfaces: Arc<Mutex<Surfaces>>) {
    let settings = interpreter();
    let mut pending = None;
    while let Some(first) = pending.take().or_else(|| rx.recv().ok()) {
        let document = first.pdf.document().pdf().clone();
        let digest = first.key.digest;
        let cache = RenderCache::new();
        let mut job = first;
        loop {
            let result = render_asset(&job, &document, &cache, &settings, &surfaces);
            let _ = job.reply.send(result);
            drop(job);
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(next) if next.key.digest == digest => job = next,
                Ok(other) => {
                    pending = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
    }
}

fn render_asset<'a>(
    job: &Job,
    document: &'a hayro::hayro_syntax::Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    surfaces: &Mutex<Surfaces>,
) -> Option<Arc<Pixmap>> {
    // A previously cancelled waiter may have left this lane rendering.
    if let Some(image) = surfaces.lock().find(job.key) {
        return Some(image);
    }
    let page = document.pages().get(job.key.page)?;
    let (w, h) = page.render_dimensions();
    if ![w, h].into_iter().all(|n| n.is_finite() && n > 0.) {
        return None;
    }
    let scale = job.key.edge as f32 / w.max(h);
    let width = (w * scale).round().max(1.) as u16;
    let height = (h * scale).round().max(1.) as u16;
    let options = RenderSettings {
        width: Some(width),
        height: Some(height),
        x_scale: f32::from(width) / w,
        y_scale: f32::from(height) / h,
        ..Default::default()
    };
    {
        let mut state = surfaces.lock();
        if job.abandoned.load(Ordering::Relaxed) {
            return None;
        }
        state.stats.misses += 1;
        state.stats.cold_pdf_renders += 1;
    }
    let pixels = hayro::render(page, cache, settings, &options);
    let image = Arc::new(Pixmap::from_vec(
        bytemuck::allocation::cast_vec(pixels.take()),
        IntSize::from_wh(u32::from(width), u32::from(height))?,
    )?);
    surfaces.lock().store(job.key, image.clone());
    Some(image)
}

// Integrate premultiplied color and coverage together. Compositing onto
// white here would erase underlying Typst artwork and dark paper.
fn reduce(src: &Pixmap, w: u32, h: u32, cancel: &AtomicBool) -> Option<Pixmap> {
    let mut dst = Pixmap::new(w, h)?;
    let (sw, sh) = (src.width(), src.height());
    let norm = u64::from(sw) * u64::from(sh);
    let ranges: Vec<_> = (0..w).map(|x| Span::new(x, sw, w)).collect();
    let pixels = src.data().as_chunks::<4>().0;
    let mut columns = vec![[0u32; 4]; sw as usize];
    for (y, row) in dst.data_mut().chunks_exact_mut(w as usize * 4).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        columns.fill([0; 4]);
        let v = Span::new(y as u32, sh, h);
        for sy in v.first..=v.last {
            let weight = v.weight(sy, h);
            for (sum, p) in columns.iter_mut().zip(&pixels[sy * sw as usize..]) {
                for i in 0..4 {
                    sum[i] += weight * u32::from(p[i]);
                }
            }
        }
        for (p, u) in row.as_chunks_mut::<4>().0.iter_mut().zip(&ranges) {
            let mut sum = [norm / 2; 4];
            for (i, col) in columns[u.first..=u.last].iter().enumerate() {
                let weight = u64::from(u.weight(u.first + i, w));
                for j in 0..4 {
                    sum[j] += weight * u64::from(col[j]);
                }
            }
            *p = sum.map(|n| (n / norm) as u8);
        }
    }
    Some(dst)
}

fn interpreter() -> InterpreterSettings {
    use typst_assets::pdf::*;
    InterpreterSettings {
        font_resolver: Arc::new(|query| {
            let standard = match query {
                FontQuery::Standard(font) => *font,
                FontQuery::Fallback(spec) => spec.pick_standard_font(),
            };
            let data = match standard {
                StandardFont::Helvetica => SANS,
                StandardFont::HelveticaBold => SANS_BOLD,
                StandardFont::HelveticaOblique => SANS_ITALIC,
                StandardFont::HelveticaBoldOblique => SANS_BOLD_ITALIC,
                StandardFont::Courier => FIXED,
                StandardFont::CourierBold => FIXED_BOLD,
                StandardFont::CourierOblique => FIXED_ITALIC,
                StandardFont::CourierBoldOblique => FIXED_BOLD_ITALIC,
                StandardFont::TimesRoman => SERIF,
                StandardFont::TimesBold => SERIF_BOLD,
                StandardFont::TimesItalic => SERIF_ITALIC,
                StandardFont::TimesBoldItalic => SERIF_BOLD_ITALIC,
                StandardFont::ZapfDingBats => DING_BATS,
                StandardFont::Symbol => SYMBOL,
            };
            Some((Arc::new(data), 0))
        }),
        ..Default::default()
    }
}

#[test]
fn surface_budget_evicts_lru_and_higher_tiers_replace_smaller_ones() {
    let cache = PdfAssetCache::new();
    let mut state = cache.surfaces.lock();
    let base = Key {
        digest: [1; 32],
        page: 0,
        edge: 1024,
    };
    let image = Arc::new(Pixmap::new(1024, 1024).unwrap());
    let capacity = BUDGET / image.data().len();
    for page in 0..capacity {
        state.store(Key { page, ..base }, image.clone());
    }
    assert_eq!(state.stats.bytes, BUDGET);
    assert!(state.find(base).is_some());
    state.store(
        Key {
            page: capacity,
            ..base
        },
        image,
    );
    assert!(state.find(Key { page: 1, ..base }).is_none());
    let higher = Key { edge: 2048, ..base };
    let zoom = Arc::new(Pixmap::new(2048, 2048).unwrap());
    state.store(higher, zoom.clone());
    assert!(state.stats.bytes <= BUDGET);
    assert!(!state.lru.contains(&base));
    assert!(Arc::ptr_eq(&state.find(base).unwrap(), &zoom));
    assert!(state.find(Key { edge: 3072, ..base }).is_none());
}
