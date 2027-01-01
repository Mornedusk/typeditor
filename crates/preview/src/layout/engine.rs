use super::{
    cache::{Cache, Charge, RenderStats},
    digest::{Digest, Digests},
    raster::{self, RasterBackend, TypstCpuBackend},
    scheduler::{
        Admission, Failure, Job, MAX_WORKERS, QUEUE_LIMIT, Ready, Scheduler, Tier, VisibleStack,
        WarmWalk,
    },
};
use crate::contracts::{PaperColorMode, RasterKey, ReadyRaster, RenderDemand, TileRect};
use lru::LruCache;
use rayon::{ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};
use smallvec::SmallVec;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;
use typeditor_core::contracts::{PreviewSnapshot, ViewEpoch};

const QUIET: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewAdmissionPolicy {
    pub allow_prefetch: bool,
    pub allow_thumbnails: bool,
}
impl Default for PreviewAdmissionPolicy {
    fn default() -> Self {
        Self {
            allow_prefetch: true,
            allow_thumbnails: true,
        }
    }
}
impl PreviewAdmissionPolicy {
    fn allows(self, tier: Tier) -> bool {
        match tier {
            Tier::Visible => true,
            Tier::Neighbor | Tier::Prewarm => self.allow_prefetch,
            Tier::ThumbnailVisible | Tier::ThumbnailWarm => self.allow_thumbnails,
        }
    }
}

const FAILURE_LIMIT: usize = 512;

/// A resident whole page or a reduced image for the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheHit {
    pub key: RasterKey,
    pub is_fallback: bool,
}

#[derive(Default, PartialEq)]
pub(crate) struct ThumbnailDemand {
    pub visible: SmallVec<[u32; 12]>,
    pub warm: SmallVec<[u32; 128]>,
}

impl ThumbnailDemand {
    fn tier(&self, page: u32) -> Option<Tier> {
        if self.visible.contains(&page) {
            Some(Tier::ThumbnailVisible)
        } else {
            self.warm.contains(&page).then_some(Tier::ThumbnailWarm)
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Sampling {
    display: f32,
    // Even quarter-octaves are the √2 ladder. None requests exact device pixels.
    tier: Option<i16>,
}

impl Sampling {
    #[cfg(feature = "canvas")]
    fn viewport(self, display: f32) -> Self {
        let density = super::geometry::density;
        let tier = if let Some(mut k) = self.tier {
            // Issue the replacement before exhausting the current backing.
            // The old key stays pinned until the new texture actually paints.
            while display >= 0.88 * density(k) {
                k += 2;
            }
            while display < 0.55 * density(k) {
                k -= 2;
            }
            k
        } else {
            2 * (2. * (f64::from(display) * 1.25).log2()).ceil() as i16
        };
        Self {
            display,
            tier: Some(tier),
        }
    }
}

#[derive(Clone, Copy)]
struct NativeView {
    page: raster::NativePage,
    exact: Option<(raster::NativePage, f32)>,
    region: TileRect,
    density: f32,
    digest: Digest,
}

impl NativeView {
    fn planned(
        digests: &Digests,
        page: u32,
        d: &RenderDemand,
        sampling: Sampling,
        region: TileRect,
    ) -> Option<Self> {
        let exact = digests.native(page, d.paper, d.bucket, sampling.display)?;
        let mut view = Self {
            page: exact,
            exact: None,
            density: sampling.display,
            region,
            digest: digests.pixels(page, d.paper)?,
        };
        if let Some(mut k) = sampling.tier
            && !exact.tiled()
        {
            // Never induce tiling for supersampling, including image scratch.
            loop {
                let p = super::geometry::density(k);
                if p < sampling.display {
                    break;
                }
                if let Some(grid) = digests.native(page, d.paper, k, p).filter(|g| !g.tiled()) {
                    view.page = grid;
                    view.density = p;
                    view.exact = Some((exact, sampling.display));
                    break;
                }
                k -= 2;
            }
        }
        Some(view)
    }

    fn display_rect(self) -> TileRect {
        self.exact
            .map_or(self.page, |(grid, _)| grid)
            .full
            .tile_rect
    }

    // Clipped regions must always use the device grid.
    fn restore_exact(&mut self) -> bool {
        if let Some((grid, p)) = self.exact.take() {
            self.page = grid;
            self.density = p;
            return true;
        }
        false
    }

    fn refine_failed(&mut self, failed: &LruCache<RasterKey, Failure>, limit: usize) {
        while self
            .keys()
            .take(limit)
            .any(|k| matches!(failed.peek(&k), Some(Failure::Deterministic)))
        {
            if !self.restore_exact() && !self.page.refine() {
                break;
            }
        }
    }

    fn keys(self) -> impl Iterator<Item = RasterKey> {
        self.page.tiles(self.region)
    }

    fn contains(self, key: RasterKey) -> bool {
        // A pointer release can change the plan while the first exact
        // frame is already in flight. Keep it until the upgrade paints.
        self.exact.is_some_and(|(grid, _)| grid.full == key) || self.keys().any(|k| k == key)
    }
}

struct QueueBuilder<'a> {
    scheduler: &'a mut Scheduler,
    cache: &'a mut Cache,
    seen: &'a mut HashSet<RasterKey>,
    next_rank: usize,
    walk: &'a mut WarmWalk,
    d: &'a RenderDemand,
    visible: &'a VisibleStack,
    native: &'a HashMap<u32, NativeView>,
    neighbors: &'a [(u32, NativeView)],
    thumbs: &'a ThumbnailDemand,
    digests: &'a Digests,
    failed: &'a LruCache<RasterKey, Failure>,
    prefetched: &'a HashSet<RasterKey>,
    doc: Option<&'a PreviewSnapshot>,
    policy: PreviewAdmissionPolicy,
    sampling: Sampling,
    interactive: bool,
    backward: bool,
    index_complete_at_rebuild: bool,
}

impl QueueBuilder<'_> {
    fn enqueue(&mut self, page: u32, tier: Tier, key: RasterKey, native: Option<NativeView>) {
        // Every demanded key consumes a position, including jobs that
        // are still running when a later digest triggers this rebuild.
        let rank = self.next_rank;
        self.next_rank += 1;
        let resident = match tier {
            Tier::Visible | Tier::ThumbnailVisible => self.cache.pin(key),
            _ => self.cache.resident(key),
        };
        if resident {
            return;
        }
        if let Some(out) = self
            .scheduler
            .ready
            .iter_mut()
            .find(|out| out.job.key() == key)
        {
            // Identical pixels may appear on multiple pages or tiers.
            // The first occurrence owns the highest demand priority.
            if self.seen.insert(key) {
                out.job.tier = tier;
                out.job.rank = rank;
            }
            return;
        }
        if let Some(running) = self.scheduler.running.get_mut(&key) {
            if self.seen.insert(key) {
                running.tier = tier;
                running.rank = rank;
            }
            return;
        }
        if self.scheduler.stack.len() >= QUEUE_LIMIT
            || blocked(self.failed, key, self.d.view_epoch)
            || (!tier.foreground() && self.prefetched.contains(&key))
            || self.cache.retiring(key)
            || !self.seen.insert(key)
        {
            return;
        }
        let Some(mut charge) = Charge::new(key, tier.thumbnail()) else {
            return;
        };
        if let Some(v) = native {
            charge.digest = v.digest;
            charge.grid = v.page.tiled().then_some(v.page.full.tile_rect);
        }
        self.scheduler.stack.push(Job {
            native: native.map(|v| v.density),
            build: self.d.build_id,
            epoch: self.d.view_epoch,
            page,
            paper: self.d.paper,
            charge,
            tier,
            rank,
        });
    }

    fn enqueue_visible(&mut self) -> bool {
        let d = self.d;
        // Walk the entire visible set even during a fling or with a full stack.
        // The tail still needs pinning and retained buffers need their new rank.
        let mut waiting = false;
        let visible = self.visible;
        for page in visible.pages(d) {
            waiting |= self.digests.get(page).is_none();
            if let Some(view) = self.native.get(&page).copied() {
                if let Some(backing) =
                    self.cache
                        .best_main_fallback(view.digest, view.display_rect(), None)
                {
                    self.cache.pin(backing);
                    if self.interactive {
                        continue;
                    }
                }
                if let Some((grid, _)) = view.exact
                    && (self.scheduler.running.contains_key(&grid.full)
                        || self
                            .scheduler
                            .ready
                            .iter()
                            .any(|r| r.job.key() == grid.full))
                {
                    self.enqueue(page, Tier::Visible, grid.full, Some(view));
                    continue;
                }
                #[cfg(feature = "canvas")]
                if view.page.tiled() && view.keys().any(|key| !self.cache.resident(key)) {
                    pin_ancestor_tiles(self.cache, view);
                }
                for key in view.keys() {
                    self.enqueue(page, Tier::Visible, key, Some(view));
                }
            } else if d.target_page == Some(page) {
                // Before navigation lands, warm the target's first native cell.
                let origin = TileRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                };
                if let Some(mut view) =
                    NativeView::planned(self.digests, page, d, self.sampling, origin)
                {
                    view.refine_failed(self.failed, 1);
                    if let Some(key) = view.keys().next() {
                        self.enqueue(page, Tier::Visible, key, Some(view));
                    }
                }
            }
        }
        waiting
    }

    fn enqueue_visible_thumbs(&mut self) {
        if !self.policy.allow_thumbnails {
            return;
        }
        let d = self.d;
        for &page in &self.thumbs.visible {
            // A digest can arrive between the native and strip walks.
            // Let its progress wake plan the main source first.
            if !self.index_complete_at_rebuild
                && !self.native.contains_key(&page)
                && d.visible.iter().any(|v| v.page_1based == page)
            {
                continue;
            }
            if let Some(key) = self.digests.key(page, d.paper, d.bucket, true) {
                self.enqueue(page, Tier::ThumbnailVisible, key, None);
            }
        }
    }

    fn enqueue_neighbors(&mut self) {
        let mut budget = self.cache.prewarm_remaining();
        'neighbors: for &(page, view) in self.neighbors {
            for key in view.keys().take(QUEUE_LIMIT) {
                if self.scheduler.stack.len() == QUEUE_LIMIT {
                    return;
                }
                if self.cache.resident(key) {
                    continue;
                }
                let Some(charge) = Charge::new(key, false) else {
                    continue;
                };
                let Some(left) = budget.checked_sub(charge.total()) else {
                    break 'neighbors;
                };
                budget = left;
                self.enqueue(page, Tier::Neighbor, key, Some(view));
            }
        }
    }

    // True when warm thumbnails may follow the prewarm walk.
    fn enqueue_prewarm(&mut self) -> bool {
        if !self.policy.allow_prefetch || self.scheduler.background_limit() == 0 {
            return true;
        }
        let d = self.d;
        let Some(first) = d.visible.first() else {
            return true;
        };
        if !indexed(self.doc, self.digests) {
            return false;
        }
        let total = self.doc.map_or(0, |doc| doc.doc.pages().len());
        while let Some(page) = self.walk.next(d, self.backward, total) {
            let Some(view) =
                NativeView::planned(self.digests, page, d, self.sampling, first.region)
            else {
                continue;
            };
            // Only entry bands above may speculate on a tiled page.
            if view.page.tiled() {
                continue;
            }
            let key = view.page.full;
            if self.cache.resident(key) || blocked(self.failed, key, d.view_epoch) {
                continue;
            }
            let Some(charge) = Charge::new(key, false) else {
                continue;
            };
            if charge.total() > self.cache.prewarm_remaining() {
                self.walk.stop();
                break;
            }
            self.enqueue(page, Tier::Prewarm, key, Some(view));
            if !self.scheduler.stack.is_empty() {
                return false;
            }
        }
        true
    }

    fn enqueue_warm_thumbs(&mut self) {
        if !self.policy.allow_thumbnails {
            return;
        }
        let d = self.d;
        for &page in &self.thumbs.warm {
            if self.scheduler.stack.len() == QUEUE_LIMIT {
                return;
            }
            if let Some(key) = self.digests.key(page, d.paper, d.bucket, true) {
                self.enqueue(page, Tier::ThumbnailWarm, key, None);
            }
        }
    }
}

fn blocked(failed: &LruCache<RasterKey, Failure>, key: RasterKey, epoch: ViewEpoch) -> bool {
    match failed.peek(&key) {
        Some(Failure::Deterministic) => true,
        Some(Failure::Transient(failed)) => epoch == *failed,
        None => false,
    }
}

fn indexed(doc: Option<&PreviewSnapshot>, digests: &Digests) -> bool {
    doc.is_none() || digests.done()
}

#[cfg(feature = "canvas")]
fn pin_ancestor_tiles(cache: &mut Cache, view: NativeView) -> SmallVec<[(RasterKey, TileRect); 4]> {
    let tiles = cache.ancestor_tiles(
        view.digest,
        view.page.full.page_digest,
        view.display_rect(),
        view.region,
    );
    for &(key, _) in &tiles {
        cache.pin(key);
    }
    tiles
}

/// Single foreground owner for the active window. Construct once with 256 MiB
/// (or a configured 192–2048 MiB). No worker touches UI state. All handoff is
/// by move, and the foreground never joins, waits on a worker, or hashes pages.
///
/// Publish the snapshot, submit the latest demand on each view change, and
/// call begin_frame / pump / take_ready / lookup on subsequent frames while
/// pending. Keep one image map keyed by RasterKey.
/// Drain retirement notifications even if the project is closed.
pub struct RenderEngine {
    scheduler: Scheduler,
    index_pool: ThreadPool,
    #[cfg(test)]
    pub(super) prewarm_gate: Option<super::tests::Gate>,
    #[cfg(test)]
    pub(super) index_gate: Option<super::tests::Gate>,
    #[cfg(test)]
    pub(super) digest_gate: Option<(u32, super::tests::Gate)>,
    #[cfg(test)]
    pub(super) next_raster_gate: Option<super::tests::Gate>,
    doc: Option<Arc<PreviewSnapshot>>,
    digests: Arc<Digests>,
    index_progress: (usize, bool),
    demand: Option<RenderDemand>,
    sampling: Sampling,
    native: HashMap<u32, NativeView>,
    neighbors: smallvec::SmallVec<[(u32, NativeView); 8]>,
    backward: bool,
    visible: VisibleStack,
    walk: WarmWalk,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    interactive: bool,
    #[cfg(feature = "canvas")]
    evict_on_idle: bool,
    thumbs: ThumbnailDemand,
    cache: Cache,
    seen: HashSet<RasterKey>,
    failed: LruCache<RasterKey, Failure>,
    prefetched: HashSet<RasterKey>,
    resume: Option<Instant>,
    dirty: bool,
    policy: PreviewAdmissionPolicy,
    budget_mib: usize,
}

impl RenderEngine {
    /// Construct with the default 256 MiB logical budget.
    #[cfg(test)]
    pub(crate) fn try_default() -> Result<Self, ThreadPoolBuildError> {
        Self::new(256)
    }

    /// Keep the old page on screen deterministically during a test publication.
    #[cfg(all(test, feature = "canvas"))]
    pub(crate) fn park_rasters(&self) -> crossbeam_channel::Sender<()> {
        self.scheduler.park()
    }

    #[cfg(all(test, feature = "canvas"))]
    pub(crate) fn completion_waiting(&self) -> bool {
        !self.scheduler.receiver.is_empty()
    }

    pub fn default_worker_count() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get().div_ceil(2).clamp(2, MAX_WORKERS))
            .unwrap_or(2)
    }

    pub fn new(budget_mib: usize) -> Result<Self, ThreadPoolBuildError> {
        Self::with_backend(budget_mib, Arc::new(TypstCpuBackend))
    }

    pub(super) fn with_backend(
        budget_mib: usize,
        backend: Arc<dyn RasterBackend>,
    ) -> Result<Self, ThreadPoolBuildError> {
        let worker_limit = Self::default_worker_count();
        let index_pool = ThreadPoolBuilder::new()
            .num_threads(super::digest::INDEX_THREADS)
            .thread_name(|n| format!("typeditor-index-{n}"))
            .build()?;
        let engine = Self {
            scheduler: Scheduler::new(worker_limit, backend)?,
            index_pool,
            #[cfg(test)]
            prewarm_gate: None,
            #[cfg(test)]
            index_gate: None,
            #[cfg(test)]
            digest_gate: None,
            #[cfg(test)]
            next_raster_gate: None,
            doc: None,
            digests: Arc::default(),
            index_progress: (0, false),
            demand: None,
            sampling: Sampling::default(),
            native: HashMap::new(),
            neighbors: Default::default(),
            backward: false,
            visible: VisibleStack::default(),
            walk: WarmWalk::default(),
            wake: None,
            interactive: false,
            #[cfg(feature = "canvas")]
            evict_on_idle: false,
            thumbs: ThumbnailDemand::default(),
            cache: Cache::new(budget_mib),
            seen: HashSet::with_capacity(QUEUE_LIMIT),
            failed: LruCache::new(
                std::num::NonZeroUsize::new(FAILURE_LIMIT).expect("positive failure bound"),
            ),
            prefetched: HashSet::new(),
            resume: None,
            dirty: false,
            policy: PreviewAdmissionPolicy::default(),
            budget_mib,
        };
        engine.update_pdf_asset_budget();
        Ok(engine)
    }

    /// Supersede all old work. Old residents remain reusable by visual
    /// identity within a project. None also initiates full retirement.
    pub fn publish(&mut self, next: Option<Arc<PreviewSnapshot>>) {
        let project_changed = if let (Some(old), Some(new)) = (&self.doc, &next) {
            if (new.id, new.sequence) <= (old.id, old.sequence) {
                return;
            }
            old.id.project_epoch != new.id.project_epoch
        } else {
            false
        };
        self.cancel_all();
        #[cfg(any(feature = "canvas", test))]
        if next.is_none() {
            self.scheduler.clear_worker_wait(&self.wake);
        }
        if project_changed || next.is_none() {
            self.sampling = Sampling::default();
            self.cache.retire_all();
            self.clear_pdf_assets();
        }
        self.failed.clear();
        self.index_progress = (0, false);
        self.demand = None;
        self.thumbs = ThumbnailDemand::default();
        self.backward = false;
        self.visible = VisibleStack::default();
        self.interactive = false;
        self.resume = None;
        self.dirty = false;
        self.digests.cancel.store(true, Relaxed);
        let old = std::mem::take(&mut self.digests);
        let previous = self.doc.take().map(|snapshot| (snapshot, old));
        self.doc = next.clone();
        if let Some(doc) = next {
            #[cfg(test)]
            {
                let index = Arc::get_mut(&mut self.digests).expect("fresh index");
                index.gate = self.index_gate.take();
                index.page_gate = self.digest_gate.take();
            }
            Arc::get_mut(&mut self.digests).expect("fresh index").wake = self.wake.clone();
            let digests = self.digests.clone();
            self.index_pool.spawn(move || digests.index(&doc, previous));
        } else {
            self.index_pool.spawn(move || drop(previous));
        }
    }

    pub fn digest(&self, page: u32) -> Option<Digest> {
        self.digests.get(page)
    }
    pub fn nearest(&self, digest: Digest, page: u32) -> Option<u32> {
        self.digests.nearest(digest, page)
    }
    pub fn indexed(&self) -> bool {
        indexed(self.doc.as_deref(), &self.digests)
    }

    /// Regions are physical pixel intersections from LayoutIndex::visible_pages_at.
    /// Request exact output extents for native consumers and explicit strip pages.
    pub fn demand_native(&mut self, next: RenderDemand, thumbnails: &[u32], density: f32) {
        self.submit(
            next,
            ThumbnailDemand {
                visible: SmallVec::from_slice(thumbnails),
                ..Default::default()
            },
            Sampling {
                display: density,
                tier: None,
            },
            false,
        );
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn submit_viewport(
        &mut self,
        next: RenderDemand,
        thumbnails: ThumbnailDemand,
        display: f32,
        scrubbing: bool,
    ) {
        if !display.is_finite() || display <= 0. {
            return;
        }
        let sampling = self.sampling.viewport(display);
        self.submit(next, thumbnails, sampling, scrubbing);
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn whole_extent(&self, page: u32) -> Option<TileRect> {
        let grid = self.native.get(&page)?.page;
        (!grid.tiled()).then_some(grid.full.tile_rect)
    }

    /// Exact requested outputs, including a single origin-zero key for a
    /// whole page. The iterator owns its geometry so painting can pin keys.
    pub fn visible_tiles(&self, page: u32) -> impl Iterator<Item = RasterKey> + use<> {
        self.native
            .get(&page)
            .copied()
            .into_iter()
            .flat_map(NativeView::keys)
    }

    /// A drained job queue can still have missing native coverage. This
    /// reports every such page, including missing plans and terminal failures.
    /// A lower-density backing never satisfies an exact tile.
    pub fn unresolved_native_pages(&self) -> impl Iterator<Item = u32> + '_ {
        self.demand
            .iter()
            .flat_map(|d| d.visible.iter())
            .filter_map(|visible| {
                let page = visible.page_1based;
                let mut keys = self.visible_tiles(page).peekable();
                (keys.peek().is_none() || keys.any(|key| !self.cache.resident(key))).then_some(page)
            })
    }

    /// A backing never satisfies exact demand. Keep it pinned through
    /// partial tile arrivals and through the last deferred GPU upload.
    pub fn page_backing(&mut self, page: u32) -> Option<RasterKey> {
        let view = self.native.get(&page)?;
        let key = self.cache.best_main_fallback(
            view.digest,
            view.display_rect(),
            Some(view.page.full),
        )?;
        self.pin(key).then_some(key)
    }

    /// Retain the previous density until the consumer has usable coverage.
    pub(crate) fn confirm_page(&mut self, page: u32) {
        if !self.interactive
            && let Some(view) = self.native.get(&page)
            && view.keys().all(|key| self.cache.resident(key))
        {
            self.cache.prune(view.digest, view.page.full.page_digest);
        }
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn ancestor_tiles(&mut self, page: u32) -> SmallVec<[(RasterKey, TileRect); 4]> {
        let Some(view) = self.native.get(&page).filter(|v| v.page.tiled()) else {
            return SmallVec::new();
        };
        pin_ancestor_tiles(&mut self.cache, *view)
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn attach_image(&mut self, key: RasterKey, pixels: Arc<dyn super::cache::Pixels>) {
        self.cache.attach(key, pixels);
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn on_output(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.wake = Some(Arc::new(wake));
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn needs_frame(&self) -> bool {
        self.dirty
            || !self.scheduler.receiver.is_empty()
            || self.cache.has_events()
            || (!self.scheduler.stack.is_empty() && self.cache.peer_budget_available())
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn cooldown(&self) -> Option<Duration> {
        self.resume
            .filter(|_| !self.interactive || !self.scheduler.stack.is_empty())
            .map(|t| t.saturating_duration_since(Instant::now()))
    }

    #[cfg(test)]
    pub(crate) fn is_tiled(&self, page: u32) -> bool {
        self.native.get(&page).is_some_and(|view| view.page.tiled())
    }

    // Use the entry edge of the next page on the same device grid. Whole
    // pages produce one exact key; extreme zoom only visits the leading band.
    fn index_neighbors(&mut self, d: &RenderDemand) {
        self.neighbors.clear();
        if self.interactive
            || self.scheduler.background_limit() == 0
            || !self.policy.allow_prefetch
            || self.resume.is_some()
        {
            return;
        }
        let (Some(first), Some(last)) = (d.visible.first(), d.visible.last()) else {
            return;
        };
        // Warm the next viewport on the current grid before moving on to
        // adjacent pages. Suppress the band entirely during a fling.
        if d.velocity != 0. {
            for visible in d.visible.iter().take(QUEUE_LIMIT) {
                let page = visible.page_1based;
                let Some(mut next) = self.native.get(&page).copied().filter(|v| v.page.tiled())
                else {
                    continue;
                };
                let full = next.page.full.tile_rect;
                let r = &mut next.region;
                if self.backward {
                    r.height = r.height.min(r.y);
                    r.y -= r.height;
                } else {
                    r.y = r.y.saturating_add(r.height);
                    r.height = r.height.min(full.height.saturating_sub(r.y));
                }
                if r.height > 0 {
                    self.neighbors.push((page, next));
                }
            }
        }
        for ahead in [true, false] {
            let above = self.backward == ahead;
            let edge = if above { first } else { last };
            let page = if above {
                edge.page_1based.saturating_sub(1)
            } else {
                edge.page_1based.saturating_add(1)
            };
            let Some(mut view) =
                NativeView::planned(&self.digests, page, d, self.sampling, edge.region)
            else {
                continue;
            };
            if !view.page.tiled() {
                continue;
            }
            let full = view.page.full.tile_rect;
            let region = &mut view.region;
            region.width = region.width.min(full.width);
            // Include the next predicted band when crossing a seam.
            let bands = if ahead && d.velocity != 0. { 2 } else { 1 };
            region.height = region.height.saturating_mul(bands).min(full.height);
            region.x = region.x.min(full.width - region.width);
            region.y = if above {
                full.height - region.height
            } else {
                0
            };
            view.refine_failed(&self.failed, QUEUE_LIMIT);
            self.neighbors.push((page, view));
        }
    }

    fn index_native(&mut self, d: &RenderDemand) {
        let sampling = self.sampling;
        for v in d.visible.iter() {
            let page = v.page_1based;
            if let std::collections::hash_map::Entry::Vacant(slot) = self.native.entry(page)
                && let Some(mut view) =
                    NativeView::planned(&self.digests, page, d, sampling, v.region)
            {
                if self.interactive && !self.cache.resident(view.page.full) {
                    view.restore_exact();
                }
                slot.insert(view);
            }
        }
        // Account for aligned GPU rows as well as CPU storage. A viewport
        // grazing several grid cells may otherwise pin more than the budget.
        let mut bytes = 0usize;
        for view in self.native.values_mut() {
            view.refine_failed(&self.failed, usize::MAX);
            for key in view.keys() {
                if let Some(charge) = Charge::new(key, false) {
                    bytes = bytes.saturating_add(charge.total());
                }
                if bytes > self.cache.target() {
                    break;
                }
            }
        }
        if bytes > self.cache.target().saturating_sub(4 << 20) {
            for view in self.native.values_mut() {
                view.restore_exact();
                if !view.page.clipped() {
                    view.page.refine();
                }
            }
        }
        self.index_neighbors(d);
    }

    fn submit(
        &mut self,
        next: RenderDemand,
        thumbnails: ThumbnailDemand,
        sampling: Sampling,
        interactive: bool,
    ) {
        if !sampling.display.is_finite()
            || sampling.display <= 0.
            || self.doc.as_ref().is_none_or(|doc| doc.id != next.build_id)
            || self
                .demand
                .as_ref()
                .is_some_and(|d| d.view_epoch > next.view_epoch)
        {
            return;
        }
        // A drag may jump across whole pages even without a velocity sample.
        // Repeated strip demands must not extend a stationary pointer's dwell.
        let moved = self
            .demand
            .as_ref()
            .is_none_or(|old| old.visible != next.visible || old.view_epoch != next.view_epoch);
        let released = self.interactive && !interactive;
        let moving = interactive || next.velocity.abs() > 3.;
        if released || !moving {
            self.resume = None;
        } else if moved
            || interactive != self.interactive
            || self
                .demand
                .as_ref()
                .is_some_and(|old| old.velocity != next.velocity)
        {
            self.resume = Some(Instant::now() + QUIET);
        }
        let backward = if next.velocity == 0. {
            self.backward
        } else {
            next.velocity < 0.
        };
        let same = self.demand.as_ref().is_some_and(|d| {
            self.interactive == interactive
                && self.backward == backward
                && self.sampling == sampling
                && d.view_epoch == next.view_epoch
                && d.bucket == next.bucket
                && d.paper == next.paper
                && d.target_page == next.target_page
                && d.visible == next.visible
        });
        if !same {
            self.visible
                .update(&next, |page| self.native.contains_key(&page));
            self.interactive = interactive;
            self.backward = backward;
            self.native.clear();
            #[cfg(feature = "canvas")]
            if self.sampling.display != sampling.display && self.sampling.display > 0. {
                self.evict_on_idle = true;
            }
            self.sampling = sampling;
            self.index_native(&next);
        }
        if !same || self.thumbs != thumbnails {
            self.thumbs = thumbnails;
            self.cancel_obsolete(same, Some(next.paper));
        }
        if !self.indexed() {
            self.digests.prioritize(&next, &self.thumbs.visible)
        }
        self.demand = Some(next);
        self.dirty = true;
    }

    fn cancel_all(&mut self) {
        self.native.clear();
        self.neighbors.clear();
        self.cancel_obsolete(false, None);
    }

    fn cancel_obsolete(&mut self, strip_only: bool, paper: Option<PaperColorMode>) {
        if !strip_only {
            self.walk = WarmWalk::default();
        }
        // A failed preflight is deterministic within a publication. Keep
        // exact-key failures across scroll events, never across builds.
        self.prefetched.clear();
        // A neighbor crossing the viewport boundary is promoted in place.
        // Fast motion suppresses the speculative band, so distant
        // workers see cancellation before any replacement is dispatched.
        let same_paper = self.demand.as_ref().is_some_and(|d| Some(d.paper) == paper);
        let tier = |page, key, old: Tier| {
            if old.thumbnail() {
                return if same_paper {
                    self.thumbs.tier(page).filter(|&tier| {
                        strip_only || tier == Tier::ThumbnailVisible || self.native.is_empty()
                    })
                } else {
                    None
                };
            }
            if strip_only {
                return Some(old);
            }
            if self.native.get(&page).is_some_and(|v| v.contains(key)) {
                Some(Tier::Visible)
            } else if self
                .neighbors
                .iter()
                .any(|(n, v)| *n == page && v.contains(key))
            {
                Some(Tier::Neighbor)
            } else {
                None
            }
        };
        self.scheduler
            .reclassify(&mut self.cache, &self.index_pool, tier);
    }

    fn retain_tiers(&mut self, keep: impl Fn(Tier) -> bool) {
        self.scheduler
            .reclassify(&mut self.cache, &self.index_pool, |_, _, tier| {
                keep(tier).then_some(tier)
            });
    }

    fn valid(&self, job: Job) -> bool {
        self.demand.as_ref().is_some_and(|d| {
            d.build_id == job.build
                && d.paper == job.paper
                && (d.view_epoch == job.epoch
                    || job.charge.thumbnail && self.thumbs.tier(job.page).is_some()
                    || self
                        .native
                        .get(&job.page)
                        .is_some_and(|v| v.contains(job.key()))
                    || self
                        .neighbors
                        .iter()
                        .any(|(n, v)| *n == job.page && v.contains(job.key())))
        })
    }

    fn rebuild(&mut self) {
        self.scheduler.stack.clear();
        self.dirty = false;
        if let Some(demand) = self.demand.take() {
            self.index_native(&demand);
            self.build_queue(&demand);
            // Each demand replaces the old stack. Push the current batch
            // back-to-front so the newest target is on top in both lanes.
            self.scheduler.stack.reverse();
            self.demand = Some(demand);
        }
    }

    fn build_queue(&mut self, d: &RenderDemand) {
        self.seen.clear();
        for running in self.scheduler.running.values_mut() {
            running.rank = usize::MAX;
        }
        // A refined grid or a shorter speculative window can leave a retained
        // buffer outside this walk. Never let it keep an old target's rank.
        for out in &mut self.scheduler.ready {
            if out.job.tier != Tier::Prewarm {
                out.job.rank = usize::MAX;
            }
        }
        let mut queue = QueueBuilder {
            scheduler: &mut self.scheduler,
            cache: &mut self.cache,
            seen: &mut self.seen,
            next_rank: 0,
            walk: &mut self.walk,
            d,
            visible: &self.visible,
            native: &self.native,
            neighbors: &self.neighbors,
            thumbs: &self.thumbs,
            digests: &self.digests,
            failed: &self.failed,
            prefetched: &self.prefetched,
            doc: self.doc.as_deref(),
            policy: self.policy,
            sampling: self.sampling,
            interactive: self.interactive,
            backward: self.backward,
            index_complete_at_rebuild: self.index_progress.1,
        };
        let waiting = queue.enqueue_visible();
        queue.enqueue_visible_thumbs();
        // Background work starts only after foreground promotion. Each
        // promotion rebuilds from the latest anchor before the next page.
        if self.interactive
            || self.resume.is_some()
            || (waiting && !indexed(queue.doc, queue.digests))
            || queue.cache.shrinking()
            || !queue.scheduler.idle()
        {
            return;
        }
        queue.enqueue_neighbors();
        if queue.scheduler.stack.is_empty() && queue.enqueue_prewarm() {
            queue.enqueue_warm_thumbs();
        }
    }

    /// Collect completions and fill idle slots without blocking. A slot
    /// reserves both its byte charge and a ready-queue position up front.
    pub fn pump(&mut self) {
        if self.resume.is_some_and(|until| Instant::now() >= until) {
            self.resume = None;
            self.dirty = true;
        }
        while let Ok(output) = self.scheduler.receiver.try_recv() {
            let job = output.job;
            let Some(task) = self.scheduler.running.remove(&job.key()) else {
                // Only the owner in running may settle a reservation once.
                self.cache.stats.stale_drops += 1;
                continue;
            };
            let job = Job {
                tier: task.tier,
                rank: task.rank,
                ..job
            };
            let current = !task.cancel.load(Relaxed) && self.valid(job);
            if !current {
                self.index_pool.spawn(move || drop(output));
                self.cache.finish(job.charge, None);
                self.cache.stats.stale_drops += 1;
            } else if let Ok((actual, buffer)) = output.raster {
                debug_assert_eq!(actual, job.key());
                self.cache.finish(job.charge, Some(job.charge));
                self.cache.stats.raster_ms = Some(output.elapsed.as_secs_f64() * 1000.);
                self.scheduler.ready.push(Ready { job, buffer });
            } else {
                self.cache.finish(job.charge, None);
                if let Err(reason) = output.raster {
                    self.failed.put(job.key(), reason);
                }
            }
            self.dirty = true;
        }
        #[cfg(any(feature = "canvas", test))]
        self.scheduler.settle_worker_stats();
        self.cache.maintain();
        // Sample before rebuilding. A publication racing the scan will
        // advance progress and guarantee another pass without polling
        // individual pages during frames with no new digest.
        // The reverse index is published after the last page digest. Its
        // separate wake starts the chain even if the page count didn't move.
        let progress = (self.digests.progress(), self.digests.done());
        if self.dirty || self.index_progress != progress {
            self.index_progress = progress;
            self.rebuild();
        }
        if let Some(doc) = &self.doc {
            self.scheduler.admit(
                &mut self.cache,
                Admission {
                    doc,
                    digests: &self.digests,
                    wake: &self.wake,
                    settling: self.resume.is_some(),
                    #[cfg(test)]
                    prewarm_gate: &self.prewarm_gate,
                    #[cfg(test)]
                    next_raster_gate: &mut self.next_raster_gate,
                },
            );
        }
    }

    // Check after the canvas drains uploads and retirements. The last
    // promotion may empty the queue without scheduling another frame.
    #[cfg(feature = "canvas")]
    pub(crate) fn evict_if_idle(&mut self, request: impl FnOnce(usize)) {
        if self.evict_on_idle && !self.interactive && !self.pending() {
            self.evict_on_idle = false;
            request(1);
        }
    }

    pub fn pending(&self) -> bool {
        self.dirty
            || !self.indexed()
            || self.index_progress != (self.digests.progress(), self.digests.done())
            || !self.scheduler.idle()
            || self.cache.has_events()
            || self.cache.shrinking()
            || (!self.interactive && self.resume.is_some())
    }

    #[cfg(any(feature = "canvas", test))]
    pub(crate) fn has_ready(&self) -> bool {
        !self.scheduler.ready.is_empty()
    }

    /// Promote at most one current image within the remaining frame byte
    /// limit. Move the allocation directly to the canvas image map. On
    /// upload failure call evict and follow the usual retirement protocol.
    pub fn take_ready(&mut self, max_bytes: usize) -> Option<ReadyRaster> {
        self.promote(max_bytes, false)
    }

    pub(crate) fn promote(
        &mut self,
        max_bytes: usize,
        wait_for_paint: bool,
    ) -> Option<ReadyRaster> {
        loop {
            let (i, out) = self
                .scheduler
                .ready
                .iter()
                .enumerate()
                .min_by_key(|(_, out)| out.job.priority())?;
            let job = out.job;
            if !self.valid(job) {
                let stale = self.scheduler.ready.swap_remove(i);
                self.index_pool.spawn(move || drop(stale));
                self.cache.dequeue(job.charge, false);
                self.cache.stats.stale_drops += 1;
                continue;
            }
            if job.key().tile_rect.byte_len()? > max_bytes {
                return None;
            }
            let buffer = self.scheduler.ready.swap_remove(i).buffer;
            self.cache.dequeue(job.charge, true);
            if job.native.is_some() {
                if job.charge.grid.is_none() {
                    self.cache.attach(job.key(), buffer.shared_pixels().clone());
                    if !self.interactive && (!wait_for_paint || job.tier != Tier::Visible) {
                        self.cache.prune(job.charge.digest, job.key().page_digest);
                    }
                } else if !wait_for_paint {
                    self.confirm_page(job.page);
                }
            }
            // Never spin servicing two prefetch requests that cannot fit
            // together. Visible demand always overrides this suppression.
            if !job.tier.foreground() {
                self.prefetched.insert(job.key());
            }
            self.dirty = true;
            return Some(ReadyRaster {
                build_id: job.build,
                view_epoch: self.demand.as_ref().map_or(job.epoch, |d| d.view_epoch),
                page_1based: job.page,
                key: job.key(),
                buffer,
            });
        }
    }

    pub fn begin_frame(&mut self) {
        self.cache.begin_frame()
    }
    pub fn pin(&mut self, key: RasterKey) -> bool {
        self.cache.pin(key)
    }

    /// Also usable when the reduced image is resident but its GPU upload
    /// was deferred. Apply the same PDF brightness gate on both paths.
    pub(crate) fn strip_backing(&mut self, page: u32) -> Option<RasterKey> {
        let paper = self.demand.as_ref()?.paper;
        let digest = self.digests.pixels(page, paper)?;
        let plan = self.digests.thumbnail(page)?;
        let key = self
            .cache
            .strip_source(digest, raster::THUMB_EDGE, plan.min_fallback())?;
        self.pin(key).then_some(key)
    }

    /// Main lookup requires the planned key. Strip images have a fixed edge.
    pub fn lookup(&mut self, page: u32, _bucket: i16, thumbnail: bool) -> Option<CacheHit> {
        let key = if thumbnail {
            let paper = self.demand.as_ref()?.paper;
            let digest = self.digests.pixels(page, paper)?;
            let Some(key) = self.cache.thumb(digest) else {
                return self.strip_backing(page).map(|key| CacheHit {
                    key,
                    is_fallback: true,
                });
            };
            key
        } else {
            let view = self.native.get(&page)?;
            if view.page.tiled() {
                return None;
            }
            view.keys().next()?
        };
        self.pin(key).then_some(CacheHit {
            key,
            is_fallback: false,
        })
    }

    pub fn evict(&mut self, key: RasterKey) -> bool {
        self.cache.evict(key)
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn is_thumbnail(&self, key: RasterKey) -> bool {
        self.cache.thumb(key.page_digest) == Some(key)
    }

    /// Publication handoff must not invalidate identical pixels that are
    /// still requested elsewhere in the new document.
    #[cfg(feature = "canvas")]
    pub(crate) fn retire_superseded(&mut self, key: RasterKey) {
        if self.is_thumbnail(key)
            && let Some(d) = self.demand.as_ref()
        {
            let mut requested = self.thumbs.visible.iter().chain(&self.thumbs.warm);
            if requested.any(|&page| self.digests.pixels(page, d.paper) == Some(key.page_digest))
                || d.visible
                    .iter()
                    .any(|v| self.digests.pixels(v.page_1based, d.paper) == Some(key.page_digest))
            {
                return;
            }
        }
        if !self.prefetched.contains(&key)
            && !self.native.values().any(|v| v.contains(key))
            && !self.neighbors.iter().any(|(_, v)| v.contains(key))
        {
            self.cache.evict(key);
        }
    }
    pub fn retire_all(&mut self) {
        self.cancel_all();
        self.failed.clear();
        self.cache.retire_all();
        self.dirty = self.demand.is_some()
    }
    pub fn take_retired(&mut self) -> Option<RasterKey> {
        self.cache.take_retired()
    }

    /// After removing the map entry, calling the platform drop_image, and
    /// releasing the last drawing lease, return its logical bytes exactly once.
    pub fn ack_retired(&mut self, key: RasterKey) {
        self.cache.ack(key);
        self.dirty = self.demand.is_some()
    }

    pub fn stats(&self) -> RenderStats {
        let (active_workers, total_workers) = self.scheduler.worker_stats();
        RenderStats {
            budget: self.cache.reported_budget(),
            active_workers,
            total_workers,
            queued: self.scheduler.stack.len(),
            ..self.cache.stats
        }
    }

    /// Supported concurrent whole-page raster jobs under the scratch budget.
    pub fn worker_count_range() -> std::ops::RangeInclusive<usize> {
        1..=MAX_WORKERS
    }

    /// Change admission on the next pump without rebuilding Rayon or waiting
    /// for existing reservations. Indexing has its own fixed executor.
    pub fn set_worker_count(&mut self, workers: usize) {
        let restored = self.scheduler.restore_standalone();
        self.apply_worker_limit(workers.clamp(1, MAX_WORKERS), restored);
    }

    #[cfg(any(feature = "canvas", test))]
    pub(crate) fn partition_workers(&mut self, before: &mut Self, workers: usize) {
        let host = workers.clamp(1, MAX_WORKERS);
        let changed = self.scheduler.partition(&mut before.scheduler, host);
        self.apply_worker_limit(host.div_ceil(2), changed);
        before.apply_worker_limit((host / 2).max(1), changed);
    }

    fn apply_worker_limit(&mut self, limit: usize, changed_mode: bool) {
        if limit != self.scheduler.limit || changed_mode {
            self.scheduler.limit = limit;
            if self.scheduler.background_limit() == 0 {
                self.retain_tiers(Tier::foreground);
            }
            self.walk = WarmWalk::default();
            self.dirty = true;
        }
    }

    fn retire_pdf_assets(&self, evicted: Vec<Arc<Pixmap>>) {
        if !evicted.is_empty() {
            self.index_pool.spawn(move || drop(evicted));
        }
    }

    fn clear_pdf_assets(&self) {
        self.retire_pdf_assets(self.scheduler.pdf_assets.clear());
    }

    fn update_pdf_asset_budget(&self) {
        let cap_mib = if !self.policy.allow_prefetch {
            0
        } else if !self.policy.allow_thumbnails {
            32
        } else {
            128
        };
        let bytes = self.budget_mib.min(cap_mib) << 20;
        self.retire_pdf_assets(self.scheduler.pdf_assets.set_budget(bytes));
    }

    /// Shrink the page cache in two phases. Admissions resume after retirement.
    pub fn set_budget(&mut self, budget_mib: usize) {
        self.cache.set_budget(budget_mib);
        self.apply_pdf_and_warm_budget(budget_mib);
    }

    #[cfg(any(feature = "canvas", test))]
    pub(crate) fn partition_budget(&mut self, before: &mut Self, host_mib: usize) {
        let (primary, before_mib) = self.cache.partition(&mut before.cache, host_mib);
        self.apply_pdf_and_warm_budget(primary);
        before.apply_pdf_and_warm_budget(before_mib);
    }

    fn apply_pdf_and_warm_budget(&mut self, budget_mib: usize) {
        self.walk = WarmWalk::default();
        self.budget_mib = budget_mib;
        self.update_pdf_asset_budget();
        self.dirty = true
    }

    /// Existing visible jobs survive policy changes. Each background tier
    /// is controlled independently, including its queued and ready slots.
    pub fn set_admission_policy(&mut self, policy: PreviewAdmissionPolicy) -> bool {
        if self.policy == policy {
            return false;
        }
        self.policy = policy;
        self.walk = WarmWalk::default();
        self.retain_tiers(|tier| policy.allows(tier));
        self.update_pdf_asset_budget();
        self.prefetched.clear();
        self.dirty = true;
        true
    }

    #[cfg(test)]
    pub(super) fn failure_count(&self) -> usize {
        self.failed.len()
    }
}

impl Drop for RenderEngine {
    fn drop(&mut self) {
        self.digests.cancel.store(true, Relaxed);
        for task in self.scheduler.running.values() {
            task.cancel.store(true, Relaxed);
        }
        #[cfg(any(feature = "canvas", test))]
        self.scheduler.clear_worker_wait(&self.wake);
        self.clear_pdf_assets();
        let doc = self.doc.take();
        let digests = std::mem::take(&mut self.digests);
        let ready = std::mem::take(&mut self.scheduler.ready);
        let outputs = self.scheduler.receiver.clone();
        self.index_pool.spawn(move || {
            drop((doc, digests, ready));
            for output in outputs.try_iter() {
                drop(output);
            }
        });
    }
}

#[cfg(test)]
mod pdf_tests;

#[cfg(test)]
mod queue_tests {
    use super::*;
    use crate::layout::tests::{demand, snapshot};
    use typst_layout::Page;
    use typst_library::{
        foundations::{Content, Smart},
        layout::{Abs, Frame, Size},
    };

    fn indexed_engine() -> RenderEngine {
        let doc = snapshot(
            1,
            (24..=27)
                .map(|width| Page {
                    frame: Frame::hard(Size::new(Abs::pt(f64::from(width)), Abs::pt(24.))),
                    fill: Smart::Auto,
                    bleed: Default::default(),
                    numbering: None,
                    supplement: Content::empty(),
                    number: 1,
                })
                .collect(),
        );
        let mut engine = RenderEngine::try_default().unwrap();
        engine
            .index_pool
            .install(|| engine.digests.index(&doc, None));
        engine.doc = Some(doc);
        engine.set_worker_count(2);
        engine.sampling.display = 1.;
        engine
    }

    #[test]
    fn late_visible_digest_defers_strip_but_allows_live_index_prewarm() {
        let mut engine = indexed_engine();
        let d = demand(engine.doc.as_deref().unwrap(), 1, [1]);
        engine.thumbs.visible.push(1);
        engine.thumbs.warm.push(4);
        let region = d.visible.first().unwrap().region;
        let blocked_page = NativeView::planned(&engine.digests, 2, &d, engine.sampling, region)
            .unwrap()
            .page
            .full;
        engine
            .failed
            .put(blocked_page, Failure::Transient(d.view_epoch));

        // The native plan and sampled progress still predate digest publication.
        engine.build_queue(&d);
        let [job] = engine.scheduler.stack.as_slice() else {
            panic!("prewarm must queue exactly one job before warm thumbnails");
        };
        assert_eq!((job.page, job.tier, job.rank), (3, Tier::Prewarm, 0));
    }

    #[test]
    fn blocked_neighbor_still_charges_the_neighbor_walk_budget() {
        let mut engine = indexed_engine();
        let doc = engine.doc.as_deref().unwrap();
        let d = demand(doc, 1, []);
        let region = demand(doc, 1, [1]).visible.first().unwrap().region;
        let first = NativeView::planned(&engine.digests, 1, &d, engine.sampling, region).unwrap();
        let second = NativeView::planned(&engine.digests, 2, &d, engine.sampling, region).unwrap();
        engine.neighbors.extend([(1, first), (2, second)]);

        let first_bytes = Charge::new(first.page.full, false).unwrap().total();
        let second_bytes = Charge::new(second.page.full, false).unwrap().total();
        // Leave enough room for either neighbor individually. A one-pixel
        // resident backing uses 256 bytes per row after alignment.
        let occupied = engine.cache.prewarm_remaining() - first_bytes.max(second_bytes);
        let filler = Charge::new(
            RasterKey {
                page_digest: [0; 32],
                dpi_bucket: 0,
                tile_rect: TileRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: u32::try_from(occupied / 256).unwrap(),
                },
            },
            false,
        )
        .unwrap();
        assert!(engine.cache.reserve(filler));
        engine.cache.finish(filler, Some(filler));
        engine.cache.dequeue(filler, true);
        let remaining = engine.cache.prewarm_remaining();
        assert!(remaining >= first_bytes.max(second_bytes));
        assert!(remaining < first_bytes + second_bytes);

        engine
            .failed
            .put(first.page.full, Failure::Transient(d.view_epoch));
        engine.build_queue(&d);
        assert!(engine.scheduler.stack.is_empty());

        engine.neighbors.remove(0);
        engine.build_queue(&d);
        let [job] = engine.scheduler.stack.as_slice() else {
            panic!("the second neighbor must fit on its own");
        };
        assert_eq!((job.page, job.tier, job.rank), (2, Tier::Neighbor, 0));
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    #[cfg(feature = "canvas")]
    #[test]
    fn entry_selects_the_smallest_half_octave_with_headroom() {
        for n in 1..=2000 {
            let display = n as f32 / 100.;
            let tier = Sampling::default().viewport(display).tier.unwrap();
            assert_eq!(tier % 2, 0);
            let ratio = crate::layout::geometry::density(tier) / display;
            assert!((1.25..1.77).contains(&ratio), "{display}: {ratio}");
        }
    }

    #[test]
    fn failure_history_is_bounded_and_transient_misses_expire() {
        let mut engine = RenderEngine::try_default().unwrap();
        let key = |x| RasterKey {
            page_digest: [0; 32],
            dpi_bucket: 0,
            tile_rect: TileRect {
                x,
                y: 0,
                width: 512,
                height: 512,
            },
        };
        for x in 0..=FAILURE_LIMIT as u32 {
            engine.failed.put(key(x), Failure::Deterministic);
        }
        assert_eq!(engine.failure_count(), FAILURE_LIMIT);
        assert!(!blocked(&engine.failed, key(0), ViewEpoch(1)));
        assert!(blocked(&engine.failed, key(1), ViewEpoch(2)));
        engine.failed.put(key(1), Failure::Transient(ViewEpoch(2)));
        assert!(blocked(&engine.failed, key(1), ViewEpoch(2)));
        assert!(!blocked(&engine.failed, key(1), ViewEpoch(3)));
    }
}
