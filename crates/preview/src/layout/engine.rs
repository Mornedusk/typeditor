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
// Keep the full 64 MiB scratch envelope available even for dark paper.
const SCRATCH_LIMIT: usize = 64 << 20;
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
            Tier::Neighbor => self.allow_prefetch,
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

/// One resident whole page. Only the strip allows proximity hits.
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
/// (or a configured 192–1024 MiB). No worker touches UI state. All handoff is
/// by move, and the foreground never joins, waits on a worker, or hashes pages.
///
/// Publish the snapshot, submit the latest demand on each view change, and
/// call begin_frame / pump / take_ready / lookup on subsequent frames while
/// pending. During a pinch, lookup at the continuous zoom and defer the new
/// native demand until stable for 80 ms. Keep one image map keyed by RasterKey.
/// Drain retirement notifications even if the project is closed.
pub struct RenderEngine {
    pool: ThreadPool,
    worker_limit: usize,
    doc: Option<Arc<PreviewSnapshot>>,
    digests: Arc<Digests>,
    indexed_count: usize,
    demand: Option<RenderDemand>,
    density: f32,
    native: HashMap<u32, NativeView>,
    neighbors: smallvec::SmallVec<[(u32, NativeView); 8]>,
    backward: bool,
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

    pub fn default_worker_count() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get().div_ceil(2).clamp(2, MAX_WORKERS))
            .unwrap_or(2)
    }

    pub fn new(budget_mib: usize) -> Result<Self, ThreadPoolBuildError> {
        let worker_limit = Self::default_worker_count();
        let pool = ThreadPoolBuilder::new()
            .num_threads(MAX_WORKERS)
            .thread_name(|n| format!("typeditor-preview-{n}"))
            .build()?;
        // One completion slot per physical slot, even during a live reduction.
        let (sender, receiver) = bounded(MAX_WORKERS);
        Ok(Self {
            pool,
            worker_limit,
            doc: None,
            digests: Arc::default(),
            indexed_count: 0,
            demand: None,
            density: 0.,
            native: HashMap::new(),
            neighbors: Default::default(),
            backward: false,
            thumbs: Vec::new(),
            cache: Cache::new(budget_mib),
            queue: BinaryHeap::with_capacity(HEAP_LIMIT),
            running: HashMap::new(),
            ready: Vec::with_capacity(READY_LIMIT),
            seen: HashSet::with_capacity(HEAP_LIMIT),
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
        self.thumbs.clear();
        self.resume = None;
        self.dirty = false;
        self.digests.cancel.store(true, Relaxed);
        let old = std::mem::take(&mut self.digests);
        let previous = self.doc.take().map(|snapshot| (snapshot, old));
        self.doc = next.clone();
        if let Some(doc) = next {
            let digests = self.digests.clone();
            self.pool.spawn(move || digests.index(&doc, previous));
        } else {
            self.cache.retire_all();
            self.pool.spawn(move || drop(previous));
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
        if density.is_finite() && density > 0. {
            self.submit(next, thumbnails, density);
        }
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

    pub fn is_tiled(&self, page: u32) -> bool {
        self.native.get(&page).is_some_and(|view| view.page.tiled())
    }

    // Use the entry edge of the next page on the same device grid. Whole
    // pages produce one exact key; extreme zoom only visits the leading band.
    fn index_neighbors(&mut self, d: &RenderDemand) {
        self.neighbors.clear();
        if !self.policy.allow_prefetch {
            return;
        }
        let (Some(first), Some(last)) = (d.visible.first(), d.visible.last()) else {
            return;
        };
        // Warm the next viewport on the current grid before moving on to
        // adjacent pages. During a fling only this leading band survives.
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
        if self.resume.is_some() {
            return;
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
        // grazing several 1536px cells may otherwise pin more than the budget.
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

    fn submit(&mut self, next: RenderDemand, thumbnails: &[u32], density: f32) {
        if self.doc.as_ref().is_none_or(|doc| doc.id != next.build_id)
            || self
                .demand
                .as_ref()
                .is_some_and(|d| d.view_epoch > next.view_epoch)
        {
            return;
        }
        if next.velocity.abs() > 3. {
            self.resume = Some(Instant::now() + QUIET)
        }
        let backward = if next.velocity == 0. {
            self.backward
        } else {
            next.velocity < 0.
        };
        let same = self.demand.as_ref().is_some_and(|d| {
            self.backward == backward
                && self.density == density
                && d.view_epoch == next.view_epoch
                && d.bucket == next.bucket
                && d.paper == next.paper
                && d.target_page == next.target_page
                && d.visible == next.visible
        });
        if !same {
            self.backward = backward;
            self.native.clear();
            self.density = density;
            self.index_native(&next);
            // Scrolling changes the epoch much faster than a cold render.
            // Reuse immutable tiles still intersecting the new viewport.
            self.cancel_obsolete();
        } else if self.thumbs != thumbnails || next.velocity.abs() > 3. {
            self.prefetched.clear();
            self.cancel_below(if next.velocity.abs() > 3. {
                Tier::Visible
            } else {
                Tier::Neighbor
            });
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
        self.queue.clear();
        // A failed preflight is deterministic within a publication. Keep
        // exact-key failures across scroll events, never across builds.
        self.prefetched.clear();
        // A neighbor crossing the viewport boundary is promoted in place.
        // Fast motion suppresses the entire speculative band, so distant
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
        let mut rank = 0;
        let mut enqueue =
            |this: &mut Self, page: u32, tier: Tier, key: RasterKey, native: Option<NativeView>| {
                if this.queue.len() >= HEAP_LIMIT {
                    return;
                }
                let thumb = tier == Tier::Thumbnail;
                if this.cache.resident(key) {
                    return;
                }
                if this.running.contains_key(&key)
                    || this.blocked(key, d.view_epoch)
                    || (tier != Tier::Visible && this.prefetched.contains(&key))
                    || this.cache.retiring(key)
                    || this.ready.iter().any(|out| out.job.key() == key)
                    || !this.seen.insert(key)
                {
                    return;
                }
                let Some(mut charge) = Charge::new(key, thumb) else {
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
                rank += 1;
            };
        // Pin the whole visible set independently of the dispatch window.
        // A warm tail must not be evicted while the first 64 cells render.
        for view in self.native.values() {
            for key in view.keys() {
                self.cache.pin(key);
            }
        }
        let mut waiting = false;
        for page in d
            .target_page
            .into_iter()
            .chain(super::center_out(&d.visible))
        {
            waiting |= self.digest(page).is_none();
            if let Some(view) = self.native.get(&page).copied() {
                for key in view.keys() {
                    enqueue(self, page, Tier::Visible, key, Some(view));
                    if self.queue.len() == HEAP_LIMIT {
                        return;
                    }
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
        if (waiting && !self.indexed()) || self.cache.shrinking() {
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
        self.pool.spawn(move || {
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
            let used = self
                .running
                .values()
                .map(|task| task.scratch)
                .sum::<usize>();
            if used + scratch > SCRATCH_LIMIT {
                break;
            }
            if job.tier != Tier::Visible
                && self.worker_limit > 1
                && (self.running.len() >= self.worker_limit - 1
                    || used + scratch > SCRATCH_LIMIT - raster::SCRATCH_PER_WORKER)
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
    /// for existing reservations. Indexing uses the same persistent pool.
    pub fn set_worker_count(&mut self, workers: usize) {
        let range = Self::worker_count_range();
        self.worker_limit = workers.clamp(*range.start(), *range.end());
    }

    /// Shrink in two phases. Admissions resume only after enough retirements.
    pub fn set_budget(&mut self, budget_mib: usize) {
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
        self.pool.spawn(move || drop((doc, digests)));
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
