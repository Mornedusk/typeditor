//! Only completed premultiplied surfaces cross the Hayro thread boundary.
use super::{MAX_EDGE, THUMB_EDGE, ThumbnailPlan, thumbnail::Span};
use crossbeam_channel::{
    Receiver, RecvTimeoutError, SendTimeoutError, Sender, TrySendError, after, bounded,
    select_biased,
};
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
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tiny_skia::{IntSize, Pixmap};
use typst_library::visualize::PdfImage;

const BUDGET: usize = 128 << 20;
const LANES: usize = 4;
const CANCEL_INTERVAL: Duration = Duration::from_micros(500);
const DOCUMENT_IDLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Default, Debug)]
pub(in crate::layout) struct PdfAssetStats {
    pub hits: u64,
    pub misses: u64,
    pub cold_pdf_renders: u64,
    pub bytes: usize,
    pub budget: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    digest: [u8; 32],
    page: usize,
    edge: u32,
}

// A dense technical drawing can have a grid line every point. Keep at
// least three samples per point where possible to separate hairlines.
// Two square surfaces at MAX_EDGE fit within the default byte budget.
const SAMPLES_PER_POINT: f32 = 3.2;
const TIERS: [u32; 7] = [1024, 1600, 2048, 2560, 3072, 3584, MAX_EDGE];
// Reserve room for one square source per lane plus a resident source.
// The quota only limits extra sampling. A larger device extent can still
// request a larger tier, subject to MAX_EDGE and the cache's byte limit.
const SOURCE_BYTES: usize = BUDGET / (LANES + 1);

impl Key {
    fn new(pdf: &PdfImage, target: u32, digest: [u8; 32]) -> Self {
        let intrinsic = (pdf.width().max(pdf.height()) * SAMPLES_PER_POINT).round() as u32;
        // Include the cold thumbnail's supersampling ratio in the reuse
        // window so a resident figure and the cold strip can share a tier.
        let cold_ratio = f64::from(ThumbnailPlan::new(true).cold_edge()) / f64::from(THUMB_EDGE);
        let limit = f64::from(target) * cold_ratio * f64::from(SAMPLES_PER_POINT);
        let supersample_edge = TIERS
            .into_iter()
            .rev()
            .find(|&n| f64::from(n) <= limit && n as usize * n as usize * 4 <= SOURCE_BYTES)
            .unwrap_or(TIERS[0]);
        let minimum = target.max(intrinsic.min(supersample_edge));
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

struct DocumentHash {
    document: Weak<hayro::hayro_syntax::Pdf>,
    digest: [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    generation: u64,
    retain: bool,
}

struct State {
    documents: LruCache<usize, DocumentHash>,
    lru: LruCache<Key, Arc<Pixmap>>,
    stats: PdfAssetStats,
    generation: u64,
    #[cfg(test)]
    hooks: Arc<TestHooks>,
}

impl State {
    fn stamp(&self) -> Stamp {
        Stamp {
            generation: self.generation,
            retain: self.stats.budget != 0,
        }
    }

    fn accepts(&self, stamp: Stamp) -> bool {
        stamp.retain && self.stamp() == stamp
    }

    fn digest(&mut self, id: usize, stamp: Stamp) -> Option<[u8; 32]> {
        if !self.accepts(stamp) {
            return None;
        }
        // A weak entry reserves the address even after its document dies.
        self.documents.get(&id).map(|entry| entry.digest)
    }

    fn remember(
        &mut self,
        id: usize,
        stamp: Stamp,
        hash: DocumentHash,
    ) -> Option<(usize, DocumentHash)> {
        if self.accepts(stamp) {
            self.documents.push(id, hash)
        } else {
            Some((id, hash))
        }
    }

    fn find(&mut self, key: Key, stamp: Stamp) -> Option<Arc<Pixmap>> {
        if !self.accepts(stamp) {
            return None;
        }
        for candidate in key.usable() {
            if let Some(image) = self.lru.get(&candidate) {
                self.stats.hits += 1;
                return Some(image.clone());
            }
        }
        None
    }

    fn store(&mut self, key: Key, stamp: Stamp, image: &Arc<Pixmap>) -> Vec<Arc<Pixmap>> {
        let bytes = image.data().len();
        if !self.accepts(stamp) || bytes > self.stats.budget {
            return Vec::new();
        }
        let mut evicted = Vec::new();
        // Replace obsolete lower tiers while outstanding readers retain their Arc.
        for edge in TIERS.into_iter().take_while(|&edge| edge <= key.edge) {
            if let Some(old) = self.lru.pop(&Key { edge, ..key }) {
                self.stats.bytes -= old.data().len();
                evicted.push(old);
            }
        }
        self.trim(self.stats.budget - bytes, &mut evicted);
        self.stats.bytes += bytes;
        self.lru.put(key, image.clone());
        evicted
    }

    fn trim(&mut self, bytes: usize, evicted: &mut Vec<Arc<Pixmap>>) {
        while self.stats.bytes > bytes {
            let Some((_, old)) = self.lru.pop_lru() else {
                break;
            };
            self.stats.bytes -= old.data().len();
            evicted.push(old);
        }
    }
}

struct Job {
    pdf: PdfImage,
    key: Key,
    stamp: Stamp,
    reply: Sender<Option<Arc<Pixmap>>>,
    abandoned: Arc<AtomicBool>,
}

type LaneSlot = Mutex<Option<Sender<Job>>>;

struct Lane {
    slot: Arc<LaneSlot>,
    invalidate: Sender<()>,
    wake: Receiver<()>,
}

impl Lane {
    fn new() -> Self {
        let (invalidate, wake) = bounded(1);
        Self {
            slot: Arc::default(),
            invalidate,
            wake,
        }
    }
}

pub(in crate::layout) struct PdfAssetCache {
    state: Arc<Mutex<State>>,
    lanes: [Lane; LANES],
}

impl PdfAssetCache {
    pub(in crate::layout) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                documents: LruCache::new(
                    std::num::NonZeroUsize::new(64).expect("nonzero document cache"),
                ),
                lru: LruCache::unbounded(),
                stats: PdfAssetStats {
                    budget: BUDGET,
                    ..Default::default()
                },
                generation: 0,
                #[cfg(test)]
                hooks: Arc::default(),
            })),
            lanes: std::array::from_fn(|_| Lane::new()),
        }
    }

    pub(super) fn has_warm_pdf(&self, pdf: &PdfImage, target_edge: u32) -> bool {
        // Admission runs on the foreground thread. Leave unknown document
        // hashes to the raster worker, even if another PDF shares its bytes.
        let id = Arc::as_ptr(pdf.document().pdf()) as usize;
        let mut state = self.state.lock();
        let stamp = state.stamp();
        let Some(digest) = state.digest(id, stamp) else {
            return false;
        };
        Key::new(pdf, target_edge, digest)
            .usable()
            .any(|candidate| state.lru.contains(&candidate))
    }

    pub(in crate::layout) fn stats(&self) -> PdfAssetStats {
        self.state.lock().stats
    }

    pub(in crate::layout) fn clear(&self) -> Vec<Arc<Pixmap>> {
        let mut state = self.state.lock();
        self.invalidate(&mut state);
        let mut evicted = Vec::new();
        state.trim(0, &mut evicted);
        evicted
    }

    pub(in crate::layout) fn set_budget(&self, bytes: usize) -> Vec<Arc<Pixmap>> {
        let bytes = bytes.min(BUDGET);
        let mut state = self.state.lock();
        let old = state.stats.budget;
        // A pressure change can reapply the same positive user cap.
        if bytes > 0 && bytes <= old {
            state
                .documents
                .retain(|_, entry| entry.document.strong_count() != 0);
        }
        if bytes == old {
            return Vec::new();
        }
        state.stats.budget = bytes;
        let mut evicted = Vec::new();
        if bytes == 0 {
            self.invalidate(&mut state);
        }
        state.trim(bytes, &mut evicted);
        evicted
    }

    fn invalidate(&self, state: &mut State) {
        state.generation = state.generation.wrapping_add(1);
        state.documents.clear();
        for lane in &self.lanes {
            match lane.invalidate.try_send(()) {
                Ok(()) | Err(TrySendError::Full(())) => {}
                Err(TrySendError::Disconnected(())) => unreachable!("lane owns its wake receiver"),
            }
        }
    }

    fn acquire(&self, pdf: &PdfImage, target: u32, cancel: &AtomicBool) -> Option<Arc<Pixmap>> {
        let stamp = self.state.lock().stamp();
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let document = pdf.document().pdf();
        let id = Arc::as_ptr(document) as usize;
        let cached = self.state.lock().digest(id, stamp);
        let digest = cached.unwrap_or_else(|| {
            let digest = *blake3::hash(document.data().as_ref()).as_bytes();
            let hash = DocumentHash {
                document: Arc::downgrade(document),
                digest,
            };
            let replaced = self.state.lock().remember(id, stamp, hash);
            drop(replaced);
            digest
        });
        let key = Key::new(pdf, target, digest);
        if let Some(found) = self.state.lock().find(key, stamp) {
            return Some(found);
        }

        // Coalesce simultaneous viewport and strip misses. The worker may
        // still be finishing a previous abandoned request on this lane.
        let lane = &self.lanes[usize::from(key.digest[0]) % LANES];
        let mut slot = loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(slot) = lane.slot.try_lock_for(CANCEL_INTERVAL) {
                break slot;
            }
        };
        if let Some(found) = self.state.lock().find(key, stamp) {
            return Some(found);
        }
        if slot.is_none() {
            let (tx, rx) = bounded(0);
            let state = self.state.clone();
            let wake = lane.wake.clone();
            let owner = Arc::downgrade(&lane.slot);
            if let Err(error) = std::thread::Builder::new()
                .name("preview-pdf".into())
                .spawn(move || {
                    #[cfg(test)]
                    let hooks = state.lock().hooks.clone();
                    serve(&rx, &wake, &state, &owner);
                    #[cfg(test)]
                    {
                        drop(state);
                        notify(&hooks.after_exit);
                    }
                })
            {
                tracing::warn!(%error, "Unable to start PDF raster lane");
                return None;
            }
            *slot = Some(tx);
        }

        let (reply, result) = bounded(1);
        let abandoned = Arc::new(AtomicBool::new(false));
        let mut job = Job {
            pdf: pdf.clone(),
            key,
            stamp,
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

    pub(super) fn target_edge(pdf: &PdfImage, width: u32, height: u32) -> u32 {
        let w = pdf.width();
        let h = pdf.height();
        let long = w.max(h);
        // A position-dependent edge round or a non-uniform transform can
        // give the texture a different aspect ratio than the source page.
        // Account for both axes when choosing an isotropic source tier.
        // Hayro uses rounded dimensions, so a short side can reach the
        // target even when its unrounded value is up to half a pixel less.
        let axis = |desired: u32, points: f32| {
            if desired <= 1 {
                return 1.;
            }
            (f64::from(desired) - 0.5) * f64::from(long) / f64::from(points)
        };
        let demand = axis(width, w).max(axis(height, h));
        (demand.ceil() as u32).max(width.max(height))
    }

    pub(super) fn texture(
        &self,
        pdf: &PdfImage,
        width: u32,
        height: u32,
        cancel: &AtomicBool,
    ) -> Option<Arc<Pixmap>> {
        let image = self.acquire(pdf, Self::target_edge(pdf, width, height), cancel)?;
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

#[cfg(test)]
#[derive(Default)]
struct TestHooks {
    before_render: Mutex<Option<Park>>,
    after_drop: Mutex<Option<Sender<()>>>,
    after_exit: Mutex<Option<Sender<()>>>,
}

#[cfg(test)]
struct Park {
    entered: Sender<()>,
    resume: Receiver<()>,
}

#[cfg(test)]
fn notify(slot: &Mutex<Option<Sender<()>>>) {
    let sender = slot.lock().take();
    if let Some(sender) = sender {
        match sender.try_send(()) {
            Ok(()) | Err(TrySendError::Disconnected(())) => {}
            Err(TrySendError::Full(())) => unreachable!("fresh lane notification"),
        }
    }
}

// The owner keeps the non-Send Hayro cache on this thread. The wake channel
// breaks an idle hold independently of caller traffic and coalesces clears.
fn serve(rx: &Receiver<Job>, wake: &Receiver<()>, state: &Mutex<State>, owner: &Weak<LaneSlot>) {
    let settings = interpreter();
    #[cfg(test)]
    let hooks = state.lock().hooks.clone();
    let mut pending: Option<Job> = None;
    loop {
        let mut job = match pending.take() {
            Some(job) => job,
            None => loop {
                select_biased! {
                    recv(wake) -> signal => {
                        if signal.is_err() || retire_idle(owner) {
                            return;
                        }
                    }
                    recv(rx) -> next => match next {
                        Ok(job) => break job,
                        Err(_) => return,
                    },
                }
            },
        };
        let reply_after_drop = {
            let document = job.pdf.document().pdf().clone();
            let digest = job.key.digest;
            let cache = RenderCache::new();
            loop {
                #[cfg(test)]
                {
                    let park = hooks.before_render.lock().take();
                    if let Some(Park { entered, resume }) = park
                        && entered.send(()).is_ok()
                    {
                        assert!(resume.recv_timeout(Duration::from_secs(5)).is_ok());
                    }
                }
                let stamp = job.stamp;
                let result = render_asset(&job, &document, &cache, &settings, state);
                let keep = !job.abandoned.load(Ordering::Relaxed) && state.lock().accepts(stamp);
                let Job {
                    reply: sender, pdf, ..
                } = job;
                drop(pdf);
                if !keep {
                    break Some((sender, result));
                }
                reply(sender, result);
                let idle = after(DOCUMENT_IDLE);
                let next = loop {
                    select_biased! {
                        recv(wake) -> signal => {
                            if signal.is_err() {
                                return;
                            }
                            if !state.lock().accepts(stamp) {
                                break None;
                            }
                        }
                        recv(idle) -> _ => break None,
                        recv(rx) -> next => match next {
                            Ok(job) => break Some(job),
                            Err(_) => return,
                        },
                    }
                };
                match next {
                    Some(next)
                        if next.key.digest == digest
                            && next.stamp == stamp
                            && state.lock().accepts(stamp) =>
                    {
                        job = next;
                    }
                    next => {
                        pending = next;
                        break None;
                    }
                }
            }
        };
        // The Hayro cache and its document have both been released here.
        #[cfg(test)]
        notify(&hooks.after_drop);
        if let Some((sender, result)) = reply_after_drop {
            reply(sender, result);
        }
        if pending.is_none() && retire_idle(owner) {
            return;
        }
    }
}

fn retire_idle(owner: &Weak<LaneSlot>) -> bool {
    let Some(owner) = owner.upgrade() else {
        return true;
    };
    let Some(mut slot) = owner.try_lock() else {
        return false;
    };
    let sender = slot.take();
    drop(slot);
    drop(sender);
    true
}

fn reply(sender: Sender<Option<Arc<Pixmap>>>, result: Option<Arc<Pixmap>>) {
    // A cancelled caller may already have dropped its receiver.
    drop(sender.send(result));
}

fn render_asset<'a>(
    job: &Job,
    document: &'a hayro::hayro_syntax::Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    state: &Mutex<State>,
) -> Option<Arc<Pixmap>> {
    // A previously cancelled waiter may have left this lane rendering.
    if let Some(image) = state.lock().find(job.key, job.stamp) {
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
        let mut state = state.lock();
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
    let evicted = state.lock().store(job.key, job.stamp, &image);
    drop(evicted);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::raster::regressions::{compile, grid_pdf};
    use std::{thread, time::Instant};
    use typst_library::{
        layout::{Frame, FrameItem},
        visualize::ImageKind,
    };

    const WARNING: usize = 32 << 20;
    const FAIL_SAFE: Duration = Duration::from_secs(5);

    fn sample_pdf(pitch: usize) -> PdfImage {
        fn find(frame: &Frame) -> Option<&PdfImage> {
            frame.items().find_map(|(_, item)| match item {
                FrameItem::Group(group) => find(&group.frame),
                FrameItem::Image(image, _, _) => match image.kind() {
                    ImageKind::Pdf(pdf) => Some(pdf),
                    _ => None,
                },
                _ => None,
            })
        }

        let page = compile(r#"#image("grid.pdf", width: 320pt)"#, grid_pdf(pitch, 1.0));
        find(&page.frame).expect("compiled grid PDF image").clone()
    }

    fn test_surface(edge: u32, value: u8) -> Arc<Pixmap> {
        let mut image = Pixmap::new(edge, edge).expect("test surface dimensions");
        image.data_mut().fill(value);
        Arc::new(image)
    }

    #[test]
    fn warning_trims_lru_and_critical_returns_remaining_surfaces() {
        let cache = PdfAssetCache::new();
        let base = Key {
            digest: [1; 32],
            page: 0,
            edge: 2048,
        };
        let key = |page| Key { page, ..base };
        let images = [
            test_surface(2048, 1),
            test_surface(2048, 2),
            test_surface(2048, 3),
        ];
        let stamp = cache.state.lock().stamp();
        {
            let mut state = cache.state.lock();
            for (page, image) in images.iter().enumerate() {
                assert!(state.store(key(page), stamp, image).is_empty());
            }
            assert!(state.find(base, stamp).is_some());
            state.documents.put(
                0,
                DocumentHash {
                    document: Weak::new(),
                    digest: base.digest,
                },
            );
        }
        assert_eq!(cache.stats().budget, BUDGET);
        assert_eq!(cache.stats().bytes, 48 << 20);
        let evicted = cache.set_budget(WARNING);
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&evicted[0], &images[1]));
        assert_eq!(cache.stats().budget, WARNING);
        assert_eq!(cache.stats().bytes, WARNING);
        assert!(cache.state.lock().documents.is_empty());
        assert!(cache.set_budget(WARNING).is_empty());
        assert!(cache.state.lock().accepts(stamp));

        let fresh = test_surface(2048, 4);
        let evicted = cache.state.lock().store(key(3), stamp, &fresh);
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&evicted[0], &images[2]));
        assert_eq!(cache.stats().bytes, WARNING);

        let evicted = cache.set_budget(0);
        assert_eq!(evicted.len(), 2);
        assert!(Arc::ptr_eq(&evicted[0], &images[0]));
        assert!(Arc::ptr_eq(&evicted[1], &fresh));
        assert_eq!(cache.stats().bytes, 0);
        assert_eq!(cache.stats().budget, 0);

        let pdf = sample_pdf(31);
        let cancel = AtomicBool::new(false);
        let pixels = cache
            .acquire(&pdf, 256, &cancel)
            .expect("Critical pass-through");
        assert!(
            pixels
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 0)
        );
        assert_eq!(cache.stats().bytes, 0);
        assert!(cache.state.lock().documents.is_empty());
        assert!(!cache.has_warm_pdf(&pdf, 256));

        assert!(cache.set_budget(usize::MAX).is_empty());
        assert_eq!(cache.stats().budget, BUDGET);
        let restored = cache
            .acquire(&pdf, 256, &cancel)
            .expect("render after recovery");
        assert_eq!(pixels.data(), restored.data());
        assert_eq!(cache.stats().bytes, restored.data().len());
        assert!(cache.has_warm_pdf(&pdf, 256));

        assert!(cache.set_budget(WARNING).is_empty());
        let stamp = {
            let mut state = cache.state.lock();
            state.documents.put(
                0,
                DocumentHash {
                    document: Weak::new(),
                    digest: base.digest,
                },
            );
            state.stamp()
        };
        assert!(cache.set_budget(WARNING).is_empty());
        {
            let state = cache.state.lock();
            assert!(
                !state.documents.contains(&0),
                "dead hash pruned at the same cap"
            );
            assert!(state.accepts(stamp), "same cap preserves generation");
        }
        assert!(
            cache.has_warm_pdf(&pdf, 256),
            "live hash and surface remain"
        );
        let warm = cache
            .acquire(&pdf, 256, &cancel)
            .expect("still-warm surface");
        assert!(Arc::ptr_eq(&restored, &warm));
        assert_eq!(cache.clear().len(), 1);
        assert_eq!(cache.stats().budget, WARNING);
        assert_eq!(cache.stats().bytes, 0);
    }

    #[test]
    fn normal_budget_holds_exact_capacity_then_evicts_oldest() {
        let cache = PdfAssetCache::new();
        let full = [test_surface(MAX_EDGE, 1), test_surface(MAX_EDGE, 2)];
        let fresh = test_surface(1024, 3);
        let base = Key {
            digest: [1; 32],
            page: 0,
            edge: MAX_EDGE,
        };
        let mut state = cache.state.lock();
        let stamp = state.stamp();
        for (page, image) in full.iter().enumerate() {
            assert!(state.store(Key { page, ..base }, stamp, image).is_empty());
        }
        assert_eq!(state.stats.bytes, BUDGET);
        assert!(state.find(base, stamp).is_some());
        let next = Key {
            page: 2,
            edge: 1024,
            ..base
        };
        let evicted = state.store(next, stamp, &fresh);
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&evicted[0], &full[1]));
        assert_eq!(state.stats.bytes, full[0].data().len() + fresh.data().len());
        assert!(!state.lru.contains(&Key { page: 1, ..base }));
        drop(state);
        drop(evicted);
    }

    #[test]
    fn higher_tier_returns_replaced_surface() {
        let cache = PdfAssetCache::new();
        let mut state = cache.state.lock();
        let stamp = state.stamp();
        let base = Key {
            digest: [1; 32],
            page: 0,
            edge: 1024,
        };
        let small = Arc::new(Pixmap::new(1024, 1024).expect("lower tier dimensions"));
        let large = test_surface(2048, 1);
        assert!(state.store(base, stamp, &small).is_empty());
        let evicted = state.store(Key { edge: 2048, ..base }, stamp, &large);
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&evicted[0], &small));
        assert!(Arc::ptr_eq(
            &state.find(base, stamp).expect("larger tier"),
            &large
        ));
        assert!(state.find(Key { edge: 3072, ..base }, stamp).is_none());
        assert_eq!(state.stats.bytes, large.data().len());
        drop(state);
        drop(evicted);
    }

    #[test]
    fn invalidation_does_not_wait_for_busy_lane_or_restore_stale_entries() {
        let cache = PdfAssetCache::new();
        let hooks = cache.state.lock().hooks.clone();
        let pdf = sample_pdf(32);
        let document = pdf.document().pdf();
        let baseline = Arc::strong_count(document);
        let digest = *blake3::hash(document.data().as_ref()).as_bytes();
        let lane = &cache.lanes[usize::from(digest[0]) % LANES];
        let cancel = AtomicBool::new(false);

        // The first job crosses clear, Critical and recovery. The second
        // starts under Critical and crosses recovery before rendering.
        for started_critical in [false, true] {
            if started_critical {
                assert!(cache.set_budget(0).is_empty());
            }
            let stamp = cache.state.lock().stamp();
            let probe = test_surface(1024, 5);
            let reject_old_writes = || {
                let mut state = cache.state.lock();
                let rejected = state.remember(
                    Arc::as_ptr(document) as usize,
                    stamp,
                    DocumentHash {
                        document: Arc::downgrade(document),
                        digest,
                    },
                );
                assert!(rejected.is_some(), "a late hash must not publish");
                let key = Key::new(&pdf, 256, digest);
                assert!(state.store(key, stamp, &probe).is_empty());
                assert_eq!(state.stats.bytes, 0, "a late surface must not publish");
                drop(state);
                drop(rejected);
            };
            let (entered, parked) = bounded(1);
            let (release, resume) = bounded(1);
            let (after_drop, dropped) = bounded(1);
            *hooks.before_render.lock() = Some(Park { entered, resume });
            *hooks.after_drop.lock() = Some(after_drop);
            thread::scope(|scope| {
                let render = scope.spawn(|| cache.acquire(&pdf, 256, &cancel));
                parked.recv_timeout(FAIL_SAFE).expect("lane reached Hayro");
                assert!(lane.slot.try_lock().is_none(), "caller holds its lane");
                assert_eq!(Arc::strong_count(document), baseline + 1);
                if !started_critical {
                    let mut previous_generation = stamp.generation;
                    for (operation, budget) in [("clear", None), ("Critical", Some(0))] {
                        let start = Instant::now();
                        let evicted = match budget {
                            Some(bytes) => cache.set_budget(bytes),
                            None => cache.clear(),
                        };
                        let elapsed = start.elapsed();
                        eprintln!("{operation} with active Hayro lane: {elapsed:?}");
                        assert!(elapsed < Duration::from_millis(5));
                        assert!(evicted.is_empty());
                        let generation = cache.state.lock().generation;
                        assert_ne!(generation, previous_generation);
                        previous_generation = generation;
                        reject_old_writes();
                    }
                }
                assert!(cache.set_budget(BUDGET).is_empty());
                reject_old_writes();

                release.send(()).expect("release occupied lane");
                let rendered = render
                    .join()
                    .expect("raster caller must return")
                    .expect("accepted render");
                assert!(
                    rendered
                        .data()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|pixel| pixel[3] != 0)
                );
                dropped.recv_timeout(FAIL_SAFE).expect("drop before reply");
            });
            assert_eq!(Arc::strong_count(document), baseline);
            assert_eq!(cache.stats().bytes, 0);
            assert!(cache.state.lock().documents.is_empty());
        }

        let warm = cache.acquire(&pdf, 256, &cancel).expect("recovered lane");
        assert_eq!(Arc::strong_count(document), baseline + 1);
        let (after_drop, dropped) = bounded(1);
        *hooks.after_drop.lock() = Some(after_drop);
        let evicted = cache.clear();
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&warm, &evicted[0]));
        dropped
            .recv_timeout(FAIL_SAFE)
            .expect("wake invalidates idle Hayro cache");
        assert_eq!(Arc::strong_count(document), baseline);
        assert_eq!(cache.stats().bytes, 0);
    }

    #[test]
    fn dropping_warm_cache_disconnects_idle_owner() {
        let cache = PdfAssetCache::new();
        let weak = Arc::downgrade(&cache.state);
        let pdf = sample_pdf(33);
        let document = pdf.document().pdf();
        let baseline = Arc::strong_count(document);
        let (after_exit, exited) = bounded(1);
        *cache.state.lock().hooks.after_exit.lock() = Some(after_exit);
        let cancel = AtomicBool::new(false);
        assert!(cache.acquire(&pdf, 256, &cancel).is_some());
        assert_eq!(Arc::strong_count(document), baseline + 1);
        drop(cache);
        exited
            .recv_timeout(FAIL_SAFE)
            .expect("idle owner exits on disconnect");
        assert!(weak.upgrade().is_none());
        assert_eq!(Arc::strong_count(document), baseline);
    }
}
