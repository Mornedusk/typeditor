use super::{
    cache::{Cache, Charge, RenderStats},
    digest::{Digest, Digests},
    raster,
};
use crate::contracts::{
    BgraBuffer, PaperColorMode, RasterKey, ReadyRaster, RenderDemand, TileRect,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use lru::LruCache;
use rayon::{ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};
use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap, HashSet},
    panic::{self, AssertUnwindSafe},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use typeditor_core::contracts::{BuildId, PreviewSnapshot, ViewEpoch};

const HEAP_LIMIT: usize = 64;
const READY_LIMIT: usize = 8;
// Keep the full 256 MiB scratch envelope available even for dark paper.
const SCRATCH_LIMIT: usize = 256 << 20;
const MAX_WORKERS: usize = 6;
const QUIET: Duration = Duration::from_millis(100);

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
            Tier::Thumbnail => self.allow_thumbnails,
        }
    }
}

#[derive(Clone, Copy)]
enum Failure {
    Deterministic,
    Transient(ViewEpoch),
}
const FAILURE_LIMIT: usize = 512;

/// One resident whole page. Proximity hits are limited to the strip and cold jumps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheHit {
    pub key: RasterKey,
    pub is_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Visible,
    Neighbor,
    Thumbnail,
    Prewarm,
}

/// An incremental walk. Never enumerate a whole document or a whole
/// high-zoom page during one foreground frame.
#[derive(Default)]
struct WarmWalk {
    ordinal: usize,
    x: u32,
    y: u32,
}

impl WarmWalk {
    fn advance(&mut self) {
        self.ordinal += 1;
        self.x = 0;
        self.y = 0;
    }

    // Finish any partial visible/neighbor grids, then fan out from both
    // entry edges, keeping the directional three-page lead.
    fn page(&self, d: &RenderDemand, backward: bool, total: usize) -> Option<u32> {
        let first = d.visible.first()?.page_1based as usize;
        let last = d.visible.last()?.page_1based as usize;
        let span = last.checked_sub(first)? + 1;
        let i = self.ordinal;
        if i < span {
            return Some((first + i) as u32);
        }
        let j = i - span;
        let ahead = j < 3 || j >= 4 && j.is_multiple_of(2);
        let distance = match j {
            0..=2 => j + 1,
            _ if ahead => j / 2 + 2,
            _ => j / 2,
        };
        let page = if ahead == backward {
            first.checked_sub(distance)?
        } else {
            last.checked_add(distance)?
        };
        (1..=total).contains(&page).then_some(page as u32)
    }
}

#[derive(Debug, Clone, Copy)]
struct Job {
    build: BuildId,
    epoch: ViewEpoch,
    page: u32,
    paper: PaperColorMode,
    charge: Charge,
    native: Option<f32>,
    tier: Tier,
    rank: usize,
}

impl Job {
    fn priority(self) -> (Tier, usize) {
        (self.tier, self.rank)
    }
    fn key(self) -> RasterKey {
        self.charge.key
    }
}

impl PartialEq for Job {
    fn eq(&self, other: &Self) -> bool {
        self.priority() == other.priority()
    }
}
impl Eq for Job {}
impl PartialOrd for Job {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Job {
    fn cmp(&self, other: &Self) -> Ordering {
        other.priority().cmp(&self.priority())
    }
}

struct Output {
    // The submitted key identifies the reservation. Only a successful
    // worker reports the actual allocated raster key.
    job: Job,
    raster: Result<(RasterKey, BgraBuffer), Failure>,
    elapsed: Duration,
}

struct Ready {
    job: Job,
    buffer: BgraBuffer,
}

#[derive(Clone, Copy)]
struct NativeView {
    page: raster::NativePage,
    region: TileRect,
    density: f32,
    digest: Digest,
}

impl NativeView {
    fn planned(
        digests: &Digests,
        page: u32,
        d: &RenderDemand,
        density: f32,
        region: TileRect,
    ) -> Option<Self> {
        Some(Self {
            page: digests.native(page, d.paper, d.bucket, density)?,
            density,
            region,
            digest: digests.pixels(page, d.paper)?,
        })
    }

    fn refine_failed(&mut self, failed: &LruCache<RasterKey, Failure>, limit: usize) {
        while self
            .keys()
            .take(limit)
            .any(|k| matches!(failed.peek(&k), Some(Failure::Deterministic)))
        {
            if !self.page.refine() {
                break;
            }
        }
    }

    fn keys(self) -> impl Iterator<Item = RasterKey> {
        self.page.tiles(self.region)
    }

    fn contains(self, key: RasterKey) -> bool {
        self.keys().any(|k| k == key)
    }
}

struct Running {
    scratch: usize,
    page: u32,
    cancel: Arc<AtomicBool>,
    tier: Tier,
}

/// Single foreground owner for the active window. Construct once with 256 MiB
/// (or a configured 192–2048 MiB). No worker touches UI state. All handoff is
/// by move, and the foreground never joins, waits on a worker, or hashes pages.
///
/// Publish the snapshot, submit the latest demand on each view change, and
/// call begin_frame / pump / take_ready / lookup on subsequent frames while
/// pending. Scrubbing and pinching maintain live native demand while
/// suspending speculation. Keep one image map keyed by RasterKey.
/// Drain retirement notifications even if the project is closed.
pub struct RenderEngine {
    raster_pool: ThreadPool,
    index_pool: ThreadPool,
    #[cfg(test)]
    pub(super) prewarm_gate: Option<super::tests::Gate>,
    #[cfg(test)]
    pub(super) index_gate: Option<super::tests::Gate>,
    #[cfg(test)]
    pub(super) digest_gate: Option<(u32, super::tests::Gate)>,
    #[cfg(test)]
    pub(super) next_raster_gate: Option<super::tests::Gate>,
    worker_limit: usize,
    doc: Option<Arc<PreviewSnapshot>>,
    digests: Arc<Digests>,
    indexed_count: usize,
    demand: Option<RenderDemand>,
    density: f32,
    native: HashMap<u32, NativeView>,
    neighbors: smallvec::SmallVec<[(u32, NativeView); 8]>,
    backward: bool,
    walk: WarmWalk,
    bridges: HashSet<u32>,
    interactive: bool,
    thumbs: Vec<u32>,
    cache: Cache,
    queue: BinaryHeap<Job>,
    running: HashMap<RasterKey, Running>,
    ready: Vec<Ready>,
    seen: HashSet<RasterKey>,
    failed: LruCache<RasterKey, Failure>,
    prefetched: HashSet<RasterKey>,
    sender: Sender<Output>,
    receiver: Receiver<Output>,
    resume: Option<Instant>,
    dirty: bool,
    policy: PreviewAdmissionPolicy,
}

impl RenderEngine {
    /// Construct with the default 256 MiB logical budget.
    #[cfg(test)]
    pub(crate) fn try_default() -> Result<Self, ThreadPoolBuildError> {
        Self::new(256)
    }

    /// Keep the old page on screen deterministically during a test publication.
    #[cfg(all(test, feature = "canvas"))]
    pub(crate) fn park_rasters(&self) -> Sender<()> {
        let (release, parked) = bounded(0);
        let (started, arrivals) = bounded(MAX_WORKERS);
        self.raster_pool.spawn_broadcast(move |_| {
            if started.send(()).is_ok() {
                let _ = parked.recv();
            }
        });
        for _ in 0..MAX_WORKERS {
            arrivals
                .recv_timeout(Duration::from_secs(5))
                .expect("raster lane");
        }
        release
    }

    #[cfg(all(test, feature = "canvas"))]
    pub(crate) fn completion_waiting(&self) -> bool {
        !self.receiver.is_empty()
    }

    pub fn default_worker_count() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get().div_ceil(2).clamp(2, MAX_WORKERS))
            .unwrap_or(2)
    }

    pub fn new(budget_mib: usize) -> Result<Self, ThreadPoolBuildError> {
        let worker_limit = Self::default_worker_count();
        let index_pool = ThreadPoolBuilder::new()
            .num_threads(super::digest::INDEX_THREADS)
            .thread_name(|n| format!("typeditor-index-{n}"))
            .build()?;
        let raster_pool = ThreadPoolBuilder::new()
            .num_threads(MAX_WORKERS)
            .thread_name(|n| format!("typeditor-preview-{n}"))
            .build()?;
        // One completion slot per physical slot, even during a live reduction.
        let (sender, receiver) = bounded(MAX_WORKERS);
        Ok(Self {
            raster_pool,
            index_pool,
            #[cfg(test)]
            prewarm_gate: None,
            #[cfg(test)]
            index_gate: None,
            #[cfg(test)]
            digest_gate: None,
            #[cfg(test)]
            next_raster_gate: None,
            worker_limit,
            doc: None,
            digests: Arc::default(),
            indexed_count: 0,
            demand: None,
            density: 0.,
            native: HashMap::new(),
            neighbors: Default::default(),
            backward: false,
            walk: WarmWalk::default(),
            bridges: HashSet::new(),
            interactive: false,
            thumbs: Vec::new(),
            cache: Cache::new(budget_mib),
            queue: BinaryHeap::with_capacity(HEAP_LIMIT),
            running: HashMap::new(),
            ready: Vec::with_capacity(READY_LIMIT),
            seen: HashSet::with_capacity(HEAP_LIMIT + READY_LIMIT),
            failed: LruCache::new(
                std::num::NonZeroUsize::new(FAILURE_LIMIT).expect("positive failure bound"),
            ),
            prefetched: HashSet::new(),
            sender,
            receiver,
            resume: None,
            dirty: false,
            policy: PreviewAdmissionPolicy::default(),
        })
    }

    /// Supersede all old work. Old residents remain reusable by visual
    /// identity within a project. None also initiates full retirement.
    pub fn publish(&mut self, next: Option<Arc<PreviewSnapshot>>) {
        if let (Some(old), Some(new)) = (&self.doc, &next) {
            if (new.id, new.sequence) <= (old.id, old.sequence) {
                return;
            }
            if old.id.project_epoch != new.id.project_epoch {
                self.cache.retire_all()
            }
        }
        self.cancel_all();
        self.failed.clear();
        self.indexed_count = 0;
        self.demand = None;
        self.native.clear();
        self.density = 0.;
        self.backward = false;
        self.bridges.clear();
        self.interactive = false;
        self.thumbs.clear();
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
            let digests = self.digests.clone();
            self.index_pool.spawn(move || digests.index(&doc, previous));
        } else {
            self.cache.retire_all();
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
        self.doc.is_none() || self.digests.done()
    }

    /// Regions are physical pixel intersections from LayoutIndex::visible_pages_at.
    /// Buckets remain the proximity and thumbnail policy, not the paint scale.
    pub fn demand_native(&mut self, next: RenderDemand, thumbnails: &[u32], density: f32) {
        self.submit(next, thumbnails, density, false);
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

    /// A previously resident complete image can bridge a cold jump.
    /// Never enqueue a backing or mix its pixels under a partial native grid.
    #[cfg(feature = "canvas")]
    pub(crate) fn cold_placeholder(&mut self, page: u32) -> Option<RasterKey> {
        if !self.bridges.contains(&page) {
            return None;
        }
        let view = self.native.get(&page)?;
        if view.keys().any(|key| self.cache.resident(key)) {
            self.bridges.remove(&page);
            return None;
        }
        let key = self.cache.closest(view.digest, view.page.full.dpi_bucket)?;
        self.pin(key).then_some(key)
    }

    #[cfg(test)]
    pub(crate) fn is_tiled(&self, page: u32) -> bool {
        self.native.get(&page).is_some_and(|view| view.page.tiled())
    }

    // Use the entry edge of the next page on the same device grid. Whole
    // pages produce one exact key; extreme zoom only visits the leading band.
    fn index_neighbors(&mut self, d: &RenderDemand) {
        self.neighbors.clear();
        if self.background_limit() == 0 || !self.policy.allow_prefetch || self.resume.is_some() {
            return;
        }
        let (Some(first), Some(last)) = (d.visible.first(), d.visible.last()) else {
            return;
        };
        // Warm the next viewport on the current grid before moving on to
        // adjacent pages. Suppress the band entirely during a fling.
        if d.velocity != 0. {
            for visible in d.visible.iter().take(HEAP_LIMIT) {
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
        for (ahead, distance) in [(true, 1), (true, 2), (true, 3), (false, 1)] {
            let above = self.backward == ahead;
            let edge = if above { first } else { last };
            let page = if above {
                edge.page_1based.saturating_sub(distance)
            } else {
                edge.page_1based.saturating_add(distance)
            };
            let Some(mut view) =
                NativeView::planned(&self.digests, page, d, self.density, edge.region)
            else {
                continue;
            };
            let full = view.page.full.tile_rect;
            let region = &mut view.region;
            region.width = region.width.min(full.width);
            // Include the next predicted band when crossing a seam.
            let bands = if ahead && distance == 1 && d.velocity != 0. {
                2
            } else {
                1
            };
            region.height = region.height.saturating_mul(bands).min(full.height);
            region.x = region.x.min(full.width - region.width);
            region.y = if above {
                full.height - region.height
            } else {
                0
            };
            view.refine_failed(&self.failed, HEAP_LIMIT);
            self.neighbors.push((page, view));
        }
    }

    fn index_native(&mut self, d: &RenderDemand) {
        let density = self.density;
        for v in d.visible.iter() {
            let page = v.page_1based;
            if let std::collections::hash_map::Entry::Vacant(slot) = self.native.entry(page)
                && let Some(view) = NativeView::planned(&self.digests, page, d, density, v.region)
            {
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
                if !view.page.clipped() {
                    view.page.refine();
                }
            }
        }
        self.index_neighbors(d);
    }

    pub(crate) fn submit(
        &mut self,
        next: RenderDemand,
        thumbnails: &[u32],
        density: f32,
        interactive: bool,
    ) {
        if !density.is_finite()
            || density <= 0.
            || self.doc.as_ref().is_none_or(|doc| doc.id != next.build_id)
            || self
                .demand
                .as_ref()
                .is_some_and(|d| d.view_epoch > next.view_epoch)
        {
            return;
        }
        // A fresh low-velocity demand is an explicit landing. Only streams
        // that stop without a final sample need the quiet-time wake.
        let fling = !interactive && next.velocity.abs() > 3.;
        self.resume = fling.then(|| Instant::now() + QUIET);
        // Keep same-content whole images eligible through the last zoom
        // sample, even when the timer fires before the native raster.
        self.bridges
            .retain(|p| next.velocity == 0. && next.visible.iter().any(|v| v.page_1based == *p));
        if interactive {
            self.bridges
                .extend(next.visible.iter().map(|v| v.page_1based));
        }
        self.bridges.extend(next.target_page);
        let backward = if next.velocity == 0. {
            self.backward
        } else {
            next.velocity < 0.
        };
        let same = self.demand.as_ref().is_some_and(|d| {
            self.interactive == interactive
                && self.backward == backward
                && self.density == density
                && d.view_epoch == next.view_epoch
                && d.bucket == next.bucket
                && d.paper == next.paper
                && d.target_page == next.target_page
                && d.visible == next.visible
        });
        if !same {
            self.interactive = interactive;
            self.backward = backward;
            self.native.clear();
            self.density = density;
            self.index_native(&next);
            // Scrolling changes the epoch much faster than a cold render.
            // Reuse immutable tiles still intersecting the new viewport.
            self.cancel_obsolete();
        } else if self.thumbs != thumbnails || fling {
            self.prefetched.clear();
            self.cancel_below(if fling { Tier::Visible } else { Tier::Neighbor });
        }
        self.thumbs.clear();
        self.thumbs.extend_from_slice(thumbnails);
        if !self.indexed() {
            self.digests.prioritize(&next)
        }
        self.demand = Some(next);
        self.dirty = true;
    }

    fn cancel_all(&mut self) {
        self.native.clear();
        self.neighbors.clear();
        self.cancel_obsolete();
    }

    fn cancel_obsolete(&mut self) {
        self.walk = WarmWalk::default();
        self.queue.clear();
        // A failed preflight is deterministic within a publication. Keep
        // exact-key failures across scroll events, never across builds.
        self.prefetched.clear();
        // A neighbor crossing the viewport boundary is promoted in place.
        // Fast motion suppresses the speculative band, so distant
        // workers see cancellation before any replacement is dispatched.
        let tier = |page, key| {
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
        for (&key, task) in &mut self.running {
            if let Some(next) = tier(task.page, key) {
                task.tier = next;
            } else {
                task.cancel.store(true, Relaxed);
            }
        }
        self.ready.retain_mut(|output| {
            if let Some(next) = tier(output.job.page, output.job.key()) {
                output.job.tier = next;
                return true;
            }
            self.cache.dequeue(output.job.charge, false);
            self.cache.stats.stale_drops += 1;
            false
        });
    }

    fn cancel_below(&mut self, priority: Tier) {
        self.retain_tiers(|tier| tier <= priority);
    }

    fn retain_tiers(&mut self, keep: impl Fn(Tier) -> bool) {
        self.queue.retain(|job| keep(job.tier));
        for task in self.running.values().filter(|t| !keep(t.tier)) {
            task.cancel.store(true, Relaxed)
        }
        self.ready.retain(|output| {
            if keep(output.job.tier) {
                return true;
            }
            self.cache.dequeue(output.job.charge, false);
            self.cache.stats.stale_drops += 1;
            false
        });
    }

    fn valid(&self, job: Job) -> bool {
        self.demand.as_ref().is_some_and(|d| {
            d.build_id == job.build
                && d.paper == job.paper
                && (d.view_epoch == job.epoch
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
        self.queue.clear();
        self.dirty = false;
        if let Some(demand) = self.demand.take() {
            self.index_native(&demand);
            self.build_queue(&demand);
            self.demand = Some(demand);
        }
    }

    fn blocked(&self, key: RasterKey, epoch: ViewEpoch) -> bool {
        match self.failed.peek(&key) {
            Some(Failure::Deterministic) => true,
            Some(Failure::Transient(failed)) => epoch == *failed,
            None => false,
        }
    }

    fn build_queue(&mut self, d: &RenderDemand) {
        self.seen.clear();
        // A refined grid or a shorter speculative window can leave a retained
        // buffer outside this walk. Never let it keep an old target's rank.
        for out in &mut self.ready {
            if out.job.tier != Tier::Prewarm {
                out.job.rank = usize::MAX;
            }
        }
        let mut next_rank = 0;
        let mut enqueue =
            |this: &mut Self, page: u32, tier: Tier, key: RasterKey, native: Option<NativeView>| {
                // Every demanded key consumes a position, including jobs that
                // are still running when a later digest triggers this rebuild.
                let rank = next_rank;
                next_rank += 1;
                let resident = match tier {
                    Tier::Visible => this.cache.pin(key),
                    _ => this.cache.resident(key),
                };
                if resident {
                    return;
                }
                if let Some(out) = this.ready.iter_mut().find(|out| out.job.key() == key) {
                    // Identical pixels may appear on multiple pages or tiers.
                    // The first occurrence owns the highest demand priority.
                    if this.seen.insert(key) {
                        out.job.tier = tier;
                        out.job.rank = rank;
                    }
                    return;
                }
                if this.queue.len() >= HEAP_LIMIT
                    || (this.resume.is_some() && d.target_page != Some(page))
                    || this.running.contains_key(&key)
                    || this.blocked(key, d.view_epoch)
                    || (tier != Tier::Visible && this.prefetched.contains(&key))
                    || this.cache.retiring(key)
                    || !this.seen.insert(key)
                {
                    return;
                }
                let Some(mut charge) = Charge::new(key, tier == Tier::Thumbnail) else {
                    return;
                };
                if let Some(v) = native {
                    charge.whole_page = (!v.page.tiled()).then_some(v.digest);
                }
                this.queue.push(Job {
                    native: native.map(|v| v.density),
                    build: d.build_id,
                    epoch: d.view_epoch,
                    page,
                    paper: d.paper,
                    charge,
                    tier,
                    rank,
                });
            };
        // Walk the entire visible set even during a fling or with a full heap.
        // The tail still needs pinning and retained buffers need their new rank.
        let mut waiting = false;
        for page in super::demand_order(d) {
            waiting |= self.digest(page).is_none();
            if let Some(view) = self.native.get(&page).copied() {
                for key in view.keys() {
                    enqueue(self, page, Tier::Visible, key, Some(view));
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
                    NativeView::planned(&self.digests, page, d, self.density, origin)
                {
                    view.refine_failed(&self.failed, 1);
                    if let Some(key) = view.keys().next() {
                        enqueue(self, page, Tier::Visible, key, Some(view));
                    }
                }
            }
        }
        if self.background_limit() == 0 || (waiting && !self.indexed()) || self.cache.shrinking() {
            return;
        }
        // Cap speculative work by the byte ledger as well as job slots.
        // Never churn the cache fetching a grid larger than the window.
        let mut budget = self.cache.target() / 2;
        'neighbors: for i in 0..self.neighbors.len() {
            let (page, view) = self.neighbors[i];
            for key in view.keys().take(HEAP_LIMIT) {
                if self.queue.len() == HEAP_LIMIT {
                    return;
                }
                let Some(charge) = Charge::new(key, false) else {
                    continue;
                };
                let Some(left) = budget.checked_sub(charge.total()) else {
                    break 'neighbors;
                };
                budget = left;
                enqueue(self, page, Tier::Neighbor, key, Some(view));
            }
        }
        if self.resume.is_some() || !self.policy.allow_thumbnails {
            return;
        }
        for i in 0..self.thumbs.len() {
            if self.queue.len() == HEAP_LIMIT {
                return;
            }
            let page = self.thumbs[i];
            if let Some(key) = self.digests.key(page, d.paper, d.bucket, true) {
                enqueue(self, page, Tier::Thumbnail, self.cache.limit(key), None);
            }
        }
    }

    fn background_limit(&self) -> usize {
        if self.interactive {
            return 0;
        }
        match self.worker_limit {
            0 | 1 => 0,
            2 => 1,
            n => n - 2,
        }
    }

    fn background_slot(&self) -> bool {
        // Visible jobs sort before every speculative tier. At two workers
        // defer even a neighbor until the last foreground result is drained.
        if self.queue.peek().is_some_and(|j| j.tier == Tier::Visible)
            || self.worker_limit == 2
                && (self.running.values().any(|r| r.tier == Tier::Visible)
                    || self.ready.iter().any(|r| r.job.tier == Tier::Visible))
        {
            return false;
        }
        self.running
            .values()
            .filter(|r| r.tier != Tier::Visible)
            .count()
            < self.background_limit()
            && self.running.len() < self.worker_limit
            && self.running.len() + self.ready.len() < READY_LIMIT.saturating_sub(2)
    }

    fn scratch_available(&self, scratch: usize, tier: Tier) -> bool {
        let used: usize = self.running.values().map(|r| r.scratch).sum();
        let ceiling = if tier == Tier::Visible {
            SCRATCH_LIMIT
        } else {
            SCRATCH_LIMIT - raster::SCRATCH_PER_WORKER
        };
        used + scratch <= ceiling
    }

    /// Idle jobs bypass the visible heap. Advance the cursor only after
    /// reservation, so a foreground rebuild cannot lose a queued cell.
    fn prewarm(&mut self) {
        if !self.policy.allow_prefetch
            || self.resume.is_some()
            || !self.indexed()
            || !self.queue.is_empty()
            || self.cache.shrinking()
            || self.running.values().any(|t| t.tier != Tier::Prewarm)
            || self.ready.iter().any(|r| r.job.tier != Tier::Prewarm)
        {
            return;
        }
        let Some(total) = self.doc.as_ref().map(|doc| doc.doc.pages().len()) else {
            return;
        };
        for _ in 0..HEAP_LIMIT {
            let Some(d) = self.demand.as_ref() else {
                return;
            };
            if d.visible.is_empty() || self.walk.ordinal >= 2 * total + 4 || !self.background_slot()
            {
                return;
            }
            let Some(page) = self.walk.page(d, self.backward, total) else {
                self.walk.advance();
                continue;
            };
            let Some(grid) = self.digests.native(page, d.paper, d.bucket, self.density) else {
                self.walk.advance();
                continue;
            };
            let full = grid.full.tile_rect;
            let Some(key) = grid
                .tiles(TileRect {
                    x: self.walk.x,
                    y: self.walk.y,
                    width: 1,
                    height: 1,
                })
                .next()
            else {
                self.walk.advance();
                continue;
            };
            let Some(mut charge) = Charge::new(key, false) else {
                return;
            };
            let needed = !self.cache.resident(key)
                && !self.cache.retiring(key)
                && !self.running.contains_key(&key)
                && !self.ready.iter().any(|r| r.job.key() == key)
                && !self.blocked(key, d.view_epoch);
            let scratch = self.digests.scratch(page, d.paper);
            if needed {
                if !self.scratch_available(scratch, Tier::Prewarm)
                    || self.cache.stats.used() + charge.total()
                        > self.cache.target() - self.cache.target() / 10
                {
                    return;
                }
                charge.whole_page = if grid.tiled() {
                    None
                } else {
                    self.digests.pixels(page, d.paper)
                };
                if !self.cache.reserve(charge) {
                    return;
                }
                let job = Job {
                    build: d.build_id,
                    epoch: d.view_epoch,
                    page,
                    paper: d.paper,
                    charge,
                    native: Some(self.density),
                    tier: Tier::Prewarm,
                    rank: self.walk.ordinal,
                };
                self.dispatch(job, scratch);
            }
            self.walk.x += key.tile_rect.width;
            if self.walk.x >= full.width {
                self.walk.x = 0;
                self.walk.y += key.tile_rect.height;
                if self.walk.y >= full.height {
                    self.walk.advance();
                }
            }
        }
        // Yield after a bounded run of already-resident keys or empty sides.
        self.dirty = true;
    }

    fn dispatch(&mut self, job: Job, scratch: usize) {
        let doc = self
            .doc
            .clone()
            .expect("jobs belong to an active publication");
        let sender = self.sender.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.insert(
            job.key(),
            Running {
                scratch,
                page: job.page,
                cancel: cancel.clone(),
                tier: job.tier,
            },
        );
        self.cache.stats.raster_count += 1;
        #[cfg(test)]
        let gate = if job.tier == Tier::Prewarm {
            self.prewarm_gate.clone()
        } else {
            self.next_raster_gate.take()
        };
        self.raster_pool.spawn(move || {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate.block();
            }
            let start = Instant::now();
            let raster = panic::catch_unwind(AssertUnwindSafe(|| {
                let page = doc.doc.pages().get(job.page.checked_sub(1)? as usize)?;
                match job.native {
                    Some(p) => raster::render_native(page, job.key(), job.paper, p, &cancel),
                    None => raster::render(page, job.key(), job.paper, &cancel),
                }
            }))
            .map_err(|_| {
                tracing::warn!(page = job.page, "preview raster failed");
                Failure::Transient(job.epoch)
            })
            .and_then(|result| result.ok_or(Failure::Deterministic));
            // At most one result per active slot. A receiver disconnect
            // means the whole engine was dropped.
            let _ = sender.try_send(Output {
                job,
                raster,
                elapsed: start.elapsed(),
            });
        });
    }

    /// Collect completions and fill idle slots without blocking. A slot
    /// reserves both its byte charge and a ready-queue position up front.
    pub fn pump(&mut self) {
        if self.resume.is_some_and(|until| Instant::now() >= until) {
            self.resume = None;
            self.dirty = true;
        }
        while let Ok(output) = self.receiver.try_recv() {
            let job = output.job;
            let Some(task) = self.running.remove(&job.key()) else {
                // Only the owner in running may settle a reservation once.
                self.cache.stats.stale_drops += 1;
                continue;
            };
            let job = Job {
                tier: task.tier,
                ..job
            };
            let current = !task.cancel.load(Relaxed) && self.valid(job);
            if !current {
                self.cache.finish(job.charge, None);
                self.cache.stats.stale_drops += 1;
            } else if let Ok((actual, buffer)) = output.raster {
                // A reduced page may coincide with an earlier thumbnail.
                // Keep the existing owner and never replace a retiring key.
                if actual != job.key() {
                    self.cache.note_limit(actual)
                }
                let duplicate = self.cache.resident(actual)
                    || self.cache.retiring(actual)
                    || self.ready.iter().any(|entry| entry.job.key() == actual);
                if duplicate {
                    self.cache.finish(job.charge, None);
                } else {
                    let charge = if actual == job.key() {
                        Some(job.charge)
                    } else {
                        Charge::new(actual, job.charge.thumbnail)
                    };
                    let Some(charge) = charge else {
                        self.cache.finish(job.charge, None);
                        self.failed.put(job.key(), Failure::Deterministic);
                        self.dirty = true;
                        continue;
                    };
                    self.cache.finish(job.charge, Some(charge));
                    self.cache.stats.raster_ms = Some(output.elapsed.as_secs_f64() * 1000.);
                    self.ready.push(Ready {
                        job: Job { charge, ..job },
                        buffer,
                    });
                }
            } else {
                self.cache.finish(job.charge, None);
                if let Err(reason) = output.raster {
                    self.failed.put(job.key(), reason);
                }
            }
            self.dirty = true;
        }
        self.cache.maintain();
        // Sample before rebuilding. A publication racing the scan will
        // advance progress and guarantee another pass without polling
        // individual pages during frames with no new digest.
        let count = self.digests.progress();
        if self.dirty || self.indexed_count != count {
            self.indexed_count = count;
            self.rebuild();
        }
        while self.running.len() < self.worker_limit
            && self.running.len() + self.ready.len() < READY_LIMIT
        {
            let Some(&job) = self.queue.peek() else { break };
            if job.tier == Tier::Thumbnail
                && (self
                    .running
                    .keys()
                    .any(|k| k.page_digest == job.key().page_digest)
                    || self.running.values().any(|t| t.tier == Tier::Visible)
                    || self.ready.iter().any(|r| r.job.tier == Tier::Visible))
            {
                break;
            }
            let scratch = self.digests.scratch(job.page, job.paper);
            if !self.scratch_available(scratch, job.tier)
                || (job.tier != Tier::Visible && !self.background_slot())
            {
                break;
            }
            if !self.cache.reserve(job.charge) {
                if job.tier == Tier::Visible {
                    self.cancel_below(Tier::Visible)
                }
                // If all entries are pinned, retry on actual state changes
                // (demand, completion, retirement ack, pressure or budget).
                // Don't keep an otherwise idle window animating forever.
                self.queue.clear();
                break;
            }
            self.queue.pop();
            self.dispatch(job, scratch);
        }
        self.prewarm();
    }

    pub fn pending(&self) -> bool {
        self.dirty
            || !self.indexed()
            || self.indexed_count != self.digests.progress()
            || !self.queue.is_empty()
            || !self.running.is_empty()
            || !self.ready.is_empty()
            || self.cache.has_events()
            || self.cache.shrinking()
            || self.resume.is_some()
    }

    /// A closed viewport only needs to drain outstanding atlas releases.
    /// Cancelled workers return through the channel on reuse or engine drop.
    #[cfg(feature = "canvas")]
    pub(crate) fn has_retirements(&self) -> bool {
        self.cache.has_events()
    }

    #[cfg(feature = "canvas")]
    pub(crate) fn has_ready(&self) -> bool {
        !self.ready.is_empty()
    }

    /// Promote at most one current image within the remaining frame byte
    /// limit. Move the allocation directly to the canvas image map. On
    /// upload failure call evict and follow the usual retirement protocol.
    pub fn take_ready(&mut self, max_bytes: usize) -> Option<ReadyRaster> {
        loop {
            let (i, out) = self
                .ready
                .iter()
                .enumerate()
                .min_by_key(|(_, out)| out.job.priority())?;
            let job = out.job;
            if !self.valid(job) {
                self.ready.swap_remove(i);
                self.cache.dequeue(job.charge, false);
                self.cache.stats.stale_drops += 1;
                continue;
            }
            if job.key().tile_rect.byte_len()? > max_bytes {
                return None;
            }
            let buffer = self.ready.swap_remove(i).buffer;
            self.cache.dequeue(job.charge, true);
            // Never spin servicing two prefetch requests that cannot fit
            // together. Visible demand always overrides this suppression.
            if job.tier != Tier::Visible {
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

    /// Paper lookup is exact. Only the thumbnail strip may resample a
    /// whole-page resident or ask for a neighboring density.
    pub fn lookup(&mut self, page: u32, bucket: i16, thumbnail: bool) -> Option<CacheHit> {
        let hit = if thumbnail {
            let paper = self.demand.as_ref()?.paper;
            let digest = self.digests.pixels(page, paper)?;
            let wanted = self.digests.key(page, paper, bucket, true)?.dpi_bucket;
            let key = self.cache.closest(digest, wanted)?;
            CacheHit {
                key,
                is_fallback: key.dpi_bucket != wanted,
            }
        } else {
            let view = self.native.get(&page)?;
            if view.page.tiled() {
                return None;
            }
            CacheHit {
                key: view.keys().next()?,
                is_fallback: false,
            }
        };
        self.pin(hit.key).then_some(hit)
    }

    pub fn evict(&mut self, key: RasterKey) -> bool {
        self.cache.evict(key)
    }

    /// Publication handoff must not invalidate identical pixels that are
    /// still requested elsewhere in the new document.
    #[cfg(feature = "canvas")]
    pub(crate) fn retire_superseded(&mut self, key: RasterKey) {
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
        RenderStats {
            active_workers: self.running.len(),
            // Include slots draining after a reduction until pump collects them.
            total_workers: self.worker_limit.max(self.running.len()),
            queued: self.queue.len(),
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
        let range = Self::worker_count_range();
        let next = workers.clamp(*range.start(), *range.end());
        if next != self.worker_limit {
            self.worker_limit = next;
            if self.background_limit() == 0 {
                self.cancel_below(Tier::Visible);
            }
            self.walk = WarmWalk::default();
            self.dirty = true;
        }
    }

    /// Shrink in two phases. Admissions resume only after enough retirements.
    pub fn set_budget(&mut self, budget_mib: usize) {
        self.walk = WarmWalk::default();
        self.cache.set_budget(budget_mib);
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
        for task in self.running.values() {
            task.cancel.store(true, Relaxed)
        }
        let doc = self.doc.take();
        let digests = std::mem::take(&mut self.digests);
        self.index_pool.spawn(move || drop((doc, digests)));
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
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
        assert!(!engine.blocked(key(0), ViewEpoch(1)));
        assert!(engine.blocked(key(1), ViewEpoch(2)));
        engine.failed.put(key(1), Failure::Transient(ViewEpoch(2)));
        assert!(engine.blocked(key(1), ViewEpoch(2)));
        assert!(!engine.blocked(key(1), ViewEpoch(3)));
    }
}
