//! Raster scheduling only. The foreground owns both admission and completion.
//! A pool receives no speculative backlog. Every running job already owns its
//! cache bytes, scratch and a completion slot.
use super::{
    cache::{Cache, Charge, Pixels},
    digest::{Digest, Digests},
    raster::{self, RasterBackend, RasterRequest, RasterTarget},
};
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey, RenderDemand};
use crossbeam_channel::{Receiver, Sender, bounded};
use rayon::{ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};
use smallvec::SmallVec;
#[cfg(any(feature = "canvas", test))]
use std::sync::atomic::{
    AtomicU8, AtomicUsize,
    Ordering::{AcqRel, Acquire, Release},
};
use std::{
    collections::HashMap,
    panic::{self, AssertUnwindSafe},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use typeditor_core::contracts::{BuildId, PreviewSnapshot, ViewEpoch};

pub(super) const QUEUE_LIMIT: usize = 64;
const READY_LIMIT: usize = 8;
const SCRATCH_LIMIT: usize = 256 << 20;
pub(super) const MAX_WORKERS: usize = 6;
// Even on dark paper a saturated PDF lane leaves a scratch slot for text.
const SLOW_WORKERS: usize = SCRATCH_LIMIT / raster::SCRATCH_PER_WORKER - 1;
const MAX_PREWARM_PAGES: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum Failure {
    Deterministic,
    Transient(ViewEpoch),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Tier {
    Visible,
    ThumbnailVisible,
    Neighbor,
    Prewarm,
    ThumbnailWarm,
}

impl Tier {
    pub(super) fn foreground(self) -> bool {
        self <= Self::ThumbnailVisible
    }
    pub(super) fn thumbnail(self) -> bool {
        matches!(self, Self::ThumbnailVisible | Self::ThumbnailWarm)
    }
}

/// Keep page arrival order across overlapping views, independently of
/// digest publication order. Within one sample the target wins, then center.
#[derive(Default)]
pub(super) struct VisibleStack {
    newest: SmallVec<[u32; 8]>,
}

impl VisibleStack {
    pub(super) fn update(&mut self, d: &RenderDemand, previously_visible: impl Fn(u32) -> bool) {
        let mut next: SmallVec<[u32; 8]> = super::demand_order(d)
            .filter(|&page| Some(page) == d.target_page || !previously_visible(page))
            .take(QUEUE_LIMIT)
            .collect();
        let space = QUEUE_LIMIT - next.len();
        next.extend(
            self.newest
                .iter()
                .copied()
                .filter(|&page| {
                    Some(page) != d.target_page
                        && previously_visible(page)
                        && d.visible.iter().any(|v| v.page_1based == page)
                })
                .take(space),
        );
        self.newest = next;
    }

    pub(super) fn pages<'a>(&'a self, d: &'a RenderDemand) -> impl Iterator<Item = u32> + 'a {
        // Even beyond capacity, pin resident tail pages and re-rank ready images.
        let tail = super::demand_order(d).filter(|p| !self.newest.contains(p));
        self.newest.iter().copied().chain(tail)
    }
}

/// Reset on a new viewport. Count real candidates, so a document edge
/// doesn't consume half the walk. Alternate in and against reading order.
#[derive(Default)]
pub(super) struct WarmWalk {
    step: usize,
    visited: usize,
}

impl WarmWalk {
    pub(super) fn stop(&mut self) {
        self.visited = MAX_PREWARM_PAGES;
    }

    pub(super) fn next(&mut self, d: &RenderDemand, backward: bool, total: usize) -> Option<u32> {
        let first = d.visible.first()?.page_1based as usize;
        let last = d.visible.last()?.page_1based as usize;
        while self.visited < MAX_PREWARM_PAGES && self.step < MAX_PREWARM_PAGES * 2 {
            let distance = self.step / 2 + 1;
            let above = self.step.is_multiple_of(2) == backward;
            self.step += 1;
            let page = if above {
                first.saturating_sub(distance)
            } else {
                last.saturating_add(distance)
            };
            if (1..=total).contains(&page) {
                self.visited += 1;
                return Some(page as u32);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Job {
    pub(super) build: BuildId,
    pub(super) epoch: ViewEpoch,
    pub(super) page: u32,
    pub(super) paper: PaperColorMode,
    pub(super) charge: Charge,
    pub(super) native: Option<f32>,
    pub(super) tier: Tier,
    pub(super) rank: usize,
}

impl Job {
    pub(super) fn priority(self) -> (Tier, usize) {
        (self.tier, self.rank)
    }
    pub(super) fn key(self) -> RasterKey {
        self.charge.key
    }
}

pub(super) struct Output {
    // The submitted key identifies the reservation. Only a successful
    // worker reports the actual allocated raster key.
    pub(super) job: Job,
    pub(super) raster: Result<(RasterKey, BgraBuffer), Failure>,
    pub(super) elapsed: Duration,
}

pub(super) struct Ready {
    pub(super) job: Job,
    pub(super) buffer: BgraBuffer,
}

pub(super) struct Running {
    pub(super) slow: bool,
    pub(super) whole: Option<Digest>,
    pub(super) scratch: usize,
    pub(super) page: u32,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) tier: Tier,
    pub(super) rank: usize,
}

type Source = (RasterKey, Arc<dyn Pixels>);

pub(super) struct Admission<'a> {
    pub(super) doc: &'a Arc<PreviewSnapshot>,
    pub(super) digests: &'a Digests,
    pub(super) wake: &'a Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) settling: bool,
    #[cfg(test)]
    pub(super) prewarm_gate: &'a Option<super::tests::Gate>,
    #[cfg(test)]
    pub(super) next_raster_gate: &'a mut Option<super::tests::Gate>,
}

#[cfg(any(feature = "canvas", test))]
struct SplitSlots {
    host: usize,
    waiter: AtomicU8,
    before_reported: AtomicBool,
}

#[cfg(any(feature = "canvas", test))]
struct WorkerPartition {
    split: Arc<SplitSlots>,
    before: bool,
}

#[cfg(any(feature = "canvas", test))]
impl WorkerPartition {
    fn side(&self) -> u8 {
        1 + u8::from(self.before)
    }
}

#[cfg(any(feature = "canvas", test))]
#[derive(Default)]
struct WorkerSlots {
    group: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    partition: Option<WorkerPartition>,
}

#[cfg(any(feature = "canvas", test))]
impl WorkerSlots {
    fn clear_waiter(&self) -> bool {
        self.partition.as_ref().is_some_and(|p| {
            p.split
                .waiter
                .compare_exchange(p.side(), 0, Relaxed, Relaxed)
                .is_ok()
        })
    }

    fn acquire(&self, limit: usize, preempt: bool) -> Option<WorkerSlot> {
        let host = self.partition.as_ref().map_or(limit, |p| p.split.host);
        let single = self.partition.as_ref().filter(|p| p.split.host == 1);
        if let Some(p) = single {
            let waiter = p.split.waiter.load(Relaxed);
            if waiter != 0 && waiter != p.side() {
                return None;
            }
        }
        let admitted = self.group.try_update(AcqRel, Acquire, |active| {
            // Standalone preemption may overlap its own canceled PDF, but
            // must wait for slots still draining from a detached comparison.
            (active < host || (preempt && active == self.active.load(Relaxed)))
                .then_some(active + 1)
        });
        if admitted.is_err() {
            if let Some(p) = single {
                // A waiting side gets the first chance at the next slot.
                // Admissions run on the foreground, where the waiter clears.
                p.split.waiter.store(p.side(), Relaxed);
            }
            return None;
        }
        self.active.fetch_add(1, Relaxed);
        Some(WorkerSlot {
            group: self.group.clone(),
            active: self.active.clone(),
        })
    }
}

#[cfg(any(feature = "canvas", test))]
struct WorkerSlot {
    group: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
}

#[cfg(any(feature = "canvas", test))]
impl Drop for WorkerSlot {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Relaxed);
        self.group.fetch_sub(1, Release);
    }
}

pub(super) struct Scheduler {
    backend: Arc<dyn RasterBackend>,
    pub(super) pdf_assets: Arc<raster::PdfAssetCache>,
    fast_pool: ThreadPool,
    slow_pool: ThreadPool,
    pub(super) limit: usize,
    #[cfg(any(feature = "canvas", test))]
    slots: WorkerSlots,
    // One bounded stack for both lanes. Pop the newest eligible job, skipping
    // a saturated lane without submitting work to Rayon's internal queues.
    pub(super) stack: Vec<Job>,
    pub(super) running: HashMap<RasterKey, Running>,
    pub(super) ready: Vec<Ready>,
    sender: Sender<Output>,
    pub(super) receiver: Receiver<Output>,
}

impl Scheduler {
    pub(super) fn new(
        limit: usize,
        backend: Arc<dyn RasterBackend>,
    ) -> Result<Self, ThreadPoolBuildError> {
        let pool = |name: &'static str, n| {
            ThreadPoolBuilder::new()
                .num_threads(n)
                .thread_name(move |i| format!("typeditor-preview-{name}-{i}"))
                .build()
        };
        let (sender, receiver) = bounded(MAX_WORKERS);
        Ok(Self {
            backend,
            pdf_assets: Arc::new(raster::PdfAssetCache::new()),
            // Fast-only documents can use the full configured parallelism.
            // The shared logical limit bounds both pools together.
            fast_pool: pool("fast", MAX_WORKERS)?,
            slow_pool: pool("slow", SLOW_WORKERS)?,
            limit,
            #[cfg(any(feature = "canvas", test))]
            slots: WorkerSlots::default(),
            stack: Vec::with_capacity(QUEUE_LIMIT),
            running: HashMap::with_capacity(MAX_WORKERS),
            ready: Vec::with_capacity(READY_LIMIT),
            sender,
            receiver,
        })
    }

    #[cfg(all(test, feature = "canvas"))]
    pub(super) fn park(&self) -> Sender<()> {
        let (release, parked) = bounded(0);
        let (started, arrivals) = bounded(MAX_WORKERS + SLOW_WORKERS);
        for pool in [&self.fast_pool, &self.slow_pool] {
            let started = started.clone();
            let parked = parked.clone();
            pool.spawn_broadcast(move |_| {
                if started.send(()).is_ok() {
                    let _ = parked.recv();
                }
            });
        }
        for _ in 0..MAX_WORKERS + SLOW_WORKERS {
            arrivals
                .recv_timeout(Duration::from_secs(5))
                .expect("raster lane");
        }
        release
    }

    pub(super) fn idle(&self) -> bool {
        self.stack.is_empty() && self.running.is_empty() && self.ready.is_empty()
    }

    #[cfg(any(feature = "canvas", test))]
    pub(super) fn partition(&mut self, before: &mut Self, host: usize) -> bool {
        if let (Some(primary), Some(peer)) = (&self.slots.partition, &before.slots.partition)
            && primary.split.host == host
            && Arc::ptr_eq(&primary.split, &peer.split)
        {
            return false;
        }
        if !Arc::ptr_eq(&self.slots.group, &before.slots.group) {
            // The new peer starts empty. Keep the primary's group so tickets
            // from unpublished jobs and replaced peers still count.
            debug_assert!(before.running.is_empty());
            before.slots.group = self.slots.group.clone();
        }
        let split = Arc::new(SplitSlots {
            host,
            waiter: AtomicU8::new(0),
            before_reported: AtomicBool::new(
                self.slots.active.load(Relaxed) == 0 && before.slots.active.load(Relaxed) > 0,
            ),
        });
        self.slots.partition = Some(WorkerPartition {
            split: split.clone(),
            before: false,
        });
        before.slots.partition = Some(WorkerPartition {
            split,
            before: true,
        });
        true
    }

    pub(super) fn restore_standalone(&mut self) -> bool {
        #[cfg(any(feature = "canvas", test))]
        let restored = {
            self.slots.clear_waiter();
            self.slots.partition.take().is_some()
        };
        #[cfg(not(any(feature = "canvas", test)))]
        let restored = false;
        restored
    }

    pub(super) fn worker_stats(&self) -> (usize, usize) {
        #[cfg(any(feature = "canvas", test))]
        if let Some(p) = &self.slots.partition {
            let share = match (p.split.host, p.before) {
                (1, side) => usize::from(side == p.split.before_reported.load(Relaxed)),
                (host, true) => host / 2,
                (host, false) => host.div_ceil(2),
            };
            return (self.slots.active.load(Relaxed), share);
        }
        // Include slots draining after a standalone reduction.
        let active = self.running.len();
        (active, self.limit.max(active))
    }

    #[cfg(any(feature = "canvas", test))]
    pub(super) fn clear_worker_wait(&self, wake: &Option<Arc<dyn Fn() + Send + Sync>>) {
        if self.slots.clear_waiter()
            && let Some(wake) = wake
        {
            wake();
        }
    }

    #[cfg(any(feature = "canvas", test))]
    pub(super) fn settle_worker_stats(&self) {
        if self.running.is_empty()
            && let Some(p) = &self.slots.partition
            && p.before
            && p.split.host == 1
        {
            p.split.before_reported.store(false, Relaxed);
        }
    }

    pub(super) fn reclassify(
        &mut self,
        cache: &mut Cache,
        reclaim: &ThreadPool,
        tier: impl Fn(u32, RasterKey, Tier) -> Option<Tier>,
    ) {
        // A viewport update supersedes the entire pending batch, including
        // queued tiles. Only still-useful in-flight work may cross the fence.
        self.stack.clear();
        for (&key, task) in &mut self.running {
            if let Some(next) = tier(task.page, key, task.tier) {
                task.tier = next;
            } else {
                task.cancel.store(true, Relaxed);
            }
        }
        for output in self.ready.extract_if(.., |output| {
            if let Some(next) = tier(output.job.page, output.job.key(), output.job.tier) {
                output.job.tier = next;
                return false;
            }
            true
        }) {
            cache.dequeue(output.job.charge, false);
            cache.stats.stale_drops += 1;
            reclaim.spawn(move || drop(output));
        }
    }

    pub(super) fn background_limit(&self) -> usize {
        match self.limit {
            0 | 1 => 0,
            2 => 1,
            n => n - 2,
        }
    }

    fn has_slot(&self, slow: bool, scratch: usize, tier: Tier) -> bool {
        if slow {
            let reserved_fast = self.limit.div_ceil(3);
            let cap = self
                .limit
                .saturating_sub(reserved_fast)
                .clamp(1, SLOW_WORKERS);
            if self.running.values().filter(|r| r.slow).count() >= cap {
                return false;
            }
        }
        let used: usize = self.running.values().map(|r| r.scratch).sum();
        let ceiling = if tier.foreground() && !slow {
            SCRATCH_LIMIT
        } else {
            SCRATCH_LIMIT - raster::SCRATCH_PER_WORKER
        };
        if used + scratch > ceiling {
            return false;
        }
        tier.foreground()
            || (self.limit == 1 && tier == Tier::ThumbnailWarm)
            || (self.running.len() < self.background_limit()
                && self.running.len() + self.ready.len() < READY_LIMIT - 2)
    }

    fn awaiting_source(&self, digest: Digest) -> bool {
        self.running.values().any(|r| r.whole == Some(digest))
            || self.ready.iter().any(|r| {
                !r.job.charge.thumbnail
                    && r.job.charge.grid.is_none()
                    && r.job.charge.digest == digest
            })
    }

    fn is_heavy_job(&self, ctx: &Admission<'_>, job: Job) -> bool {
        // Skip the frame walk for text and non-PDF images.
        let Some(plan) = ctx.digests.thumbnail(job.page).filter(|p| p.has_pdf) else {
            return false;
        };
        let page = &ctx.doc.doc.pages()[job.page as usize - 1];
        let density = job
            .native
            .unwrap_or_else(|| raster::ThumbnailPlan::density(page, plan.cold_edge()));
        self.backend.has_cold_pdf(page, density, &self.pdf_assets)
    }

    pub(super) fn admit(&mut self, cache: &mut Cache, ctx: Admission<'_>) {
        #[cfg(any(feature = "canvas", test))]
        cache.clear_budget_wait();
        let digests = ctx.digests;
        let mut index = self.stack.len();
        while index > 0 && self.running.len() + self.ready.len() < READY_LIMIT {
            index -= 1;
            let job = self.stack[index];
            // One cancelled PDF can still be inside hayro. Keep its slot,
            // scratch and reservation until pump receives the completion.
            let preempt = self.running.len() >= self.limit;
            if preempt {
                #[cfg(any(feature = "canvas", test))]
                if self.slots.partition.is_some() {
                    break;
                }
                if self.limit != 1 || self.running.len() != 1 || !job.tier.foreground() {
                    break;
                }
                let running = self.running.values().next().expect("one running job");
                if !running.slow {
                    break;
                }
                if !running.cancel.load(Relaxed) && job.priority() >= (running.tier, running.rank) {
                    break;
                }
            }
            if job.charge.thumbnail && self.awaiting_source(job.charge.digest) {
                // Rebuild after promotion so the reduction can borrow the pixels.
                self.stack.remove(index);
                continue;
            }
            let source = job
                .charge
                .thumbnail
                .then(|| {
                    let plan = digests.thumbnail(job.page)?;
                    cache.source(job.charge.digest, plan.min_source())
                })
                .flatten();
            let slow = source.is_none() && self.is_heavy_job(&ctx, job);
            if slow && (preempt || job.tier == Tier::Visible && ctx.settling) {
                continue;
            }
            let scratch = if source.is_some() {
                0
            } else if job.charge.thumbnail {
                raster::SCRATCH_PER_WORKER
            } else {
                let scratch = digests.scratch(job.page, job.paper);
                if job.charge.grid.is_some() {
                    scratch.max(raster::TILE_SCRATCH)
                } else {
                    scratch
                }
            };
            if !self.has_slot(slow, scratch, job.tier) {
                continue;
            }
            #[cfg(any(feature = "canvas", test))]
            let Some(slot) = self.slots.acquire(self.limit, preempt) else {
                // Keep this batch for the worker completion wake.
                return;
            };
            if !cache.reserve(job.charge) {
                #[cfg(any(feature = "canvas", test))]
                if cache.waiting_for_peer_budget() {
                    break;
                }
                if job.tier == Tier::Visible {
                    for r in self.running.values().filter(|r| !r.tier.foreground()) {
                        r.cancel.store(true, Relaxed);
                    }
                }
                // Retry on retirement ack, promotion, completion or new demand.
                self.stack.clear();
                break;
            }
            #[cfg(any(feature = "canvas", test))]
            if let Some(p) = &self.slots.partition
                && p.split.host == 1
            {
                self.slots.clear_waiter();
                // Foreground ownership stays stable across the two stats reads
                // even when a worker finishes between them.
                p.split.before_reported.store(p.before, Relaxed);
            }
            if preempt {
                for running in self.running.values() {
                    running.cancel.store(true, Relaxed);
                }
            }
            self.stack.remove(index);
            if source.is_none() {
                cache.stats.raster_count += 1;
            }
            #[cfg(test)]
            let gate = if job.tier == Tier::Prewarm {
                ctx.prewarm_gate.clone()
            } else {
                ctx.next_raster_gate.take()
            };
            let task = RasterTask {
                job,
                doc: ctx.doc.clone(),
                thumbnail: digests.thumbnail(job.page),
                source,
                wake: ctx.wake.clone(),
                #[cfg(any(feature = "canvas", test))]
                slot,
                #[cfg(test)]
                gate,
            };
            self.dispatch(task, slow, scratch);
        }
        #[cfg(any(feature = "canvas", test))]
        self.clear_worker_wait(ctx.wake);
    }

    fn dispatch(&mut self, task: RasterTask, slow: bool, scratch: usize) {
        let RasterTask {
            job,
            doc,
            thumbnail,
            source,
            wake,
            #[cfg(any(feature = "canvas", test))]
            slot,
            #[cfg(test)]
            gate,
        } = task;
        let sender = self.sender.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.running.insert(
            job.key(),
            Running {
                slow,
                whole: (job.charge.grid.is_none() && !job.charge.thumbnail)
                    .then_some(job.charge.digest),
                scratch,
                page: job.page,
                cancel: cancel.clone(),
                tier: job.tier,
                rank: job.rank,
            },
        );

        let backend = self.backend.clone();
        let assets = self.pdf_assets.clone();
        let pool = if slow {
            &self.slow_pool
        } else {
            &self.fast_pool
        };
        pool.spawn(move || {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate.block();
            }
            let start = Instant::now();
            let raster = panic::catch_unwind(AssertUnwindSafe(|| {
                let page = doc.doc.pages().get(job.page.checked_sub(1)? as usize)?;
                let target = match job.native {
                    Some(density) => RasterTarget::Main { density },
                    None => RasterTarget::Thumbnail {
                        plan: thumbnail?,
                        source: source.as_ref().map(|(key, pixels)| (*key, pixels.bytes())),
                    },
                };
                backend.render(RasterRequest {
                    page,
                    key: job.key(),
                    paper: job.paper,
                    target,
                    cancel: &cancel,
                    assets: &assets,
                })
            }))
            .map_err(|_| {
                tracing::warn!(page = job.page, "preview raster failed");
                Failure::Transient(job.epoch)
            })
            .and_then(|result| result.ok_or(Failure::Deterministic));
            #[cfg(any(feature = "canvas", test))]
            drop(slot);
            // At most one result per active slot. A receiver disconnect
            // means the whole engine was dropped.
            let _ = sender.try_send(Output {
                job,
                raster,
                elapsed: start.elapsed(),
            });
            if let Some(wake) = wake {
                wake();
            }
        });
    }
}

struct RasterTask {
    job: Job,
    doc: Arc<PreviewSnapshot>,
    thumbnail: Option<raster::ThumbnailPlan>,
    source: Option<Source>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(any(feature = "canvas", test))]
    slot: WorkerSlot,
    #[cfg(test)]
    gate: Option<super::tests::Gate>,
}
