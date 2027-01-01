use super::{digest::Digest, raster::TILE_EDGE};
use crate::contracts::{RasterKey, TileRect};
use lru::LruCache;
use smallvec::SmallVec;
#[cfg(any(feature = "canvas", test))]
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

/// The consumer owns the only persistent pixel allocation. Workers can
/// borrow it across a thumbnail job even after a view change.
pub(crate) trait Pixels: Send + Sync {
    fn bytes(&self) -> &dyn PixelSource;
}

impl<T: PixelSource + Send + Sync> Pixels for T {
    fn bytes(&self) -> &dyn PixelSource {
        self
    }
}

/// Sources may span several allocations. A row never straddles two bands.
pub(crate) trait PixelSource {
    fn byte_len(&self) -> usize;
    fn row(&self, y: usize, stride: usize) -> Option<&[u8]>;
}

impl PixelSource for [u8] {
    fn byte_len(&self) -> usize {
        self.len()
    }

    fn row(&self, y: usize, stride: usize) -> Option<&[u8]> {
        self.get(y.checked_mul(stride)?..)?.get(..stride)
    }
}

impl PixelSource for Vec<u8> {
    fn byte_len(&self) -> usize {
        self.len()
    }

    fn row(&self, y: usize, stride: usize) -> Option<&[u8]> {
        self.as_slice().row(y, stride)
    }
}

/// Byte counts are logical. GPU includes aligned rows for one window, not
/// platform atlas slack, driver memory, or renderer-internal global caches.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderStats {
    pub budget: usize,
    pub reserved: usize,
    pub ready: usize,
    /// Sum of per-image max(CPU, aligned GPU), including metadata.
    pub resident_effective: usize,
    pub resident_cpu: usize,
    pub gpu_logical: usize,
    pub retiring: usize,
    pub thumbnails: usize,
    pub active_workers: usize,
    pub total_workers: usize,
    pub queued: usize,
    pub ready_items: usize,
    pub raster_count: u64,
    pub raster_ms: Option<f64>,
    pub stale_drops: u64,
    pub evictions: u64,
}

impl RenderStats {
    pub fn used(&self) -> usize {
        self.reserved + self.ready + self.resident_effective + self.retiring
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Charge {
    pub key: RasterKey,
    pub thumbnail: bool,
    pub digest: Digest,
    pub grid: Option<TileRect>,
    cpu: usize,
    gpu: usize,
}

impl Charge {
    pub fn new(key: RasterKey, thumbnail: bool) -> Option<Self> {
        let rect = key.tile_rect;
        // Conservative fixed allowance for routing, digest, image handle,
        // LRU links, and the resident/retirement indices, even for 1px pages.
        let cpu = rect.byte_len()?.checked_add(1024)?;
        let stride = (rect.width as usize)
            .checked_mul(4)?
            .checked_next_multiple_of(256)?;
        let gpu = stride.checked_mul(rect.height as usize)?;
        Some(Self {
            key,
            thumbnail,
            digest: key.page_digest,
            grid: None,
            cpu,
            gpu,
        })
    }

    pub(super) fn total(self) -> usize {
        self.cpu.max(self.gpu)
    }
}

#[derive(Default)]
struct Variants {
    whole: SmallVec<[RasterKey; 2]>,
    grids: HashMap<Digest, Grid>,
    thumb: Option<RasterKey>,
}

// Clipped subdivisions never cross a native cell. Index them with their
// parent so a zoom only visits cells intersecting the viewport.
struct Grid {
    full: TileRect,
    cells: HashMap<(u32, u32), SmallVec<[RasterKey; 1]>>,
}

fn cell(rect: TileRect) -> (u32, u32) {
    (rect.x / TILE_EDGE, rect.y / TILE_EDGE)
}

#[cfg(feature = "canvas")]
impl Grid {
    fn intersecting(
        &self,
        region: TileRect,
        display: TileRect,
    ) -> impl Iterator<Item = RasterKey> + '_ {
        // Invert the target region conservatively. Actual shared edges are
        // rounded once by the canvas, then clipped to each missing tile.
        let cells = |start: u32, len: u32, from: u32, to: u32| {
            let project = |v: u32| u64::from(v) * u64::from(to);
            let first = project(start) / u64::from(from);
            let last = project(start.saturating_add(len).min(from)).div_ceil(u64::from(from));
            first as u32 / TILE_EDGE..(last as u32).div_ceil(TILE_EDGE)
        };
        let xs = cells(region.x, region.width, display.width, self.full.width);
        let ys = cells(region.y, region.height, display.height, self.full.height);
        ys.flat_map(move |y| xs.clone().filter_map(move |x| self.cells.get(&(x, y))))
            .flatten()
            .copied()
    }
}

struct Entry {
    source: Option<Weak<dyn Pixels>>,
    charge: Charge,
    frame: u64,
}

pub(super) struct Cache {
    pub stats: RenderStats,
    target: usize,
    #[cfg(any(feature = "canvas", test))]
    partition: Option<BudgetPartition>,
    frame: u64,
    main: LruCache<RasterKey, Entry>,
    thumbs: LruCache<RasterKey, Entry>,
    variants: HashMap<Digest, Variants>,
    retiring: HashMap<RasterKey, Charge>,
    notifications: VecDeque<RasterKey>,
    retiring_thumbs: usize,
}

#[cfg(any(feature = "canvas", test))]
struct BudgetPartition {
    used: Arc<[AtomicUsize; 2]>,
    side: usize,
    peer_target: usize,
    waiting: Option<usize>,
}

pub const MAX_CACHE_MIB: u32 = 2048;

fn budget(mib: usize) -> usize {
    mib.clamp(192, MAX_CACHE_MIB as usize) << 20
}

pub(super) fn thumbnail_budget(bytes: usize) -> usize {
    ((bytes as u64 * 15 / 100) as usize)
        .max(64 << 20)
        .min(bytes / 3)
        .min(256 << 20)
}

/// Measure the weaker axis on a logarithmic scale.
/// Magnification costs twice as much. Even a distant main raster can
/// bridge a large zoom jump while its replacement is in flight.
pub(crate) fn stand_in_cost(bitmap: TileRect, target: TileRect) -> Option<f64> {
    if target.width == 0 || target.height == 0 {
        return None;
    }
    let scale = (f64::from(bitmap.width) / f64::from(target.width))
        .min(f64::from(bitmap.height) / f64::from(target.height));
    if scale <= 0. {
        return None;
    }
    let c = scale.ln();
    Some(if c >= 0. { c } else { -2. * c })
}

impl Cache {
    pub fn new(mib: usize) -> Self {
        let target = budget(mib);
        Self {
            stats: RenderStats {
                budget: target,
                ..Default::default()
            },
            target,
            #[cfg(any(feature = "canvas", test))]
            partition: None,
            frame: 1,
            main: LruCache::unbounded(),
            thumbs: LruCache::unbounded(),
            variants: HashMap::new(),
            retiring: HashMap::new(),
            notifications: VecDeque::new(),
            retiring_thumbs: 0,
        }
    }

    pub fn target(&self) -> usize {
        self.target
    }

    pub fn prewarm_remaining(&self) -> usize {
        let ceiling = (self.target as u64 * 70 / 100) as usize;
        ceiling.saturating_sub(self.stats.used())
    }
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1)
    }

    pub fn pin(&mut self, key: RasterKey) -> bool {
        if let Some(entry) = self
            .main
            .get_mut(&key)
            .or_else(|| self.thumbs.get_mut(&key))
        {
            entry.frame = self.frame;
            true
        } else {
            false
        }
    }

    pub fn best_main_fallback(
        &self,
        digest: Digest,
        target: TileRect,
        exclude: Option<RasterKey>,
    ) -> Option<RasterKey> {
        self.variants
            .get(&digest)?
            .whole
            .iter()
            .copied()
            .filter(|&k| Some(k) != exclude)
            .filter_map(|k| Some((k, stand_in_cost(k.tile_rect, target)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k)
    }

    #[cfg(feature = "canvas")]
    pub fn ancestor_tiles(
        &self,
        digest: Digest,
        active: Digest,
        display: TileRect,
        region: TileRect,
    ) -> SmallVec<[(RasterKey, TileRect); 4]> {
        let mut candidates = SmallVec::new();
        if let Some(variants) = self.variants.get(&digest) {
            for (&id, grid) in &variants.grids {
                if id != active
                    && grid.full.width <= display.width
                    && grid.full.height <= display.height
                {
                    candidates.extend(
                        grid.intersecting(region, display)
                            .map(|key| (key, grid.full)),
                    );
                }
            }
        }
        candidates
    }

    // Compare actual extents, including exact requests sharing a DPI bucket.
    // All variants of one visual digest have the same page aspect ratio.
    pub fn strip_source(&self, digest: Digest, target: u32, min_edge: u32) -> Option<RasterKey> {
        self.variants
            .get(&digest)?
            .whole
            .iter()
            .copied()
            .filter_map(|k| {
                let edge = k.tile_rect.width.max(k.tile_rect.height);
                (edge >= min_edge).then_some((k, edge))
            })
            .min_by_key(|&(_, edge)| (edge < target, edge.abs_diff(target)))
            .map(|(k, _)| k)
    }

    pub fn thumb(&self, digest: Digest) -> Option<RasterKey> {
        self.variants.get(&digest)?.thumb
    }

    pub fn attach(&mut self, key: RasterKey, pixels: Arc<dyn Pixels>) {
        if let Some(entry) = self.main.peek_mut(&key)
            && entry.charge.grid.is_none()
        {
            entry.source = Some(Arc::downgrade(&pixels));
        }
    }

    pub fn source(&self, digest: Digest, min_edge: u32) -> Option<(RasterKey, Arc<dyn Pixels>)> {
        self.variants
            .get(&digest)?
            .whole
            .iter()
            .rev()
            .find_map(|&key| {
                let r = key.tile_rect;
                if r.width.max(r.height) < min_edge {
                    return None;
                }
                Some((key, self.main.peek(&key)?.source.as_ref()?.upgrade()?))
            })
    }

    // Only run after replacement coverage has been confirmed. A thumbnail
    // never supersedes a main grid, and partial grids never evict their base.
    pub fn prune(&mut self, digest: Digest, active: Digest) {
        let Some(v) = self.variants.get(&digest) else {
            return;
        };
        let mut old = SmallVec::<[RasterKey; 4]>::new();
        old.extend(v.whole.iter().filter(|k| k.page_digest != active).copied());
        for (_, grid) in v.grids.iter().filter(|(d, _)| **d != active) {
            old.extend(grid.cells.values().flatten().copied());
        }
        for key in old {
            self.evict(key);
        }
    }

    pub fn resident(&self, key: RasterKey) -> bool {
        self.main.contains(&key) || self.thumbs.contains(&key)
    }
    pub fn retiring(&self, key: RasterKey) -> bool {
        self.retiring.contains_key(&key)
    }
    pub fn has_events(&self) -> bool {
        !self.notifications.is_empty()
    }
    pub fn take_retired(&mut self) -> Option<RasterKey> {
        self.notifications.pop_front()
    }

    pub fn evict(&mut self, key: RasterKey) -> bool {
        let Some(entry) = self.main.pop(&key).or_else(|| self.thumbs.pop(&key)) else {
            return false;
        };
        let c = entry.charge;
        self.stats.resident_effective -= c.total();
        self.stats.resident_cpu -= c.cpu;
        self.stats.gpu_logical -= c.gpu;
        self.stats.retiring += c.total();
        self.stats.evictions += 1;
        if c.thumbnail {
            self.retiring_thumbs += c.total()
        }
        self.retiring.insert(key, c);
        self.notifications.push_back(key);
        if let Some(v) = self.variants.get_mut(&c.digest) {
            if c.thumbnail {
                v.thumb = None;
            } else if c.grid.is_some() {
                if let Some(grid) = v.grids.get_mut(&key.page_digest) {
                    let coord = cell(key.tile_rect);
                    if let Some(keys) = grid.cells.get_mut(&coord) {
                        keys.retain(|k| *k != key);
                        if keys.is_empty() {
                            grid.cells.remove(&coord);
                        }
                    }
                    if grid.cells.is_empty() {
                        v.grids.remove(&key.page_digest);
                    }
                }
            } else {
                v.whole.retain(|k| *k != key);
            }
            if v.whole.is_empty() && v.grids.is_empty() && v.thumb.is_none() {
                self.variants.remove(&c.digest);
            }
        }
        true
    }

    pub fn retire_all(&mut self) {
        while let Some((&key, _)) = self.thumbs.peek_lru().or_else(|| self.main.peek_lru()) {
            self.evict(key);
        }
    }

    pub fn ack(&mut self, key: RasterKey) {
        if let Some(c) = self.retiring.remove(&key) {
            self.stats.retiring -= c.total();
            if c.thumbnail {
                self.retiring_thumbs -= c.total();
                self.stats.thumbnails -= c.total();
            }
            self.apply_target();
        }
    }

    pub fn set_budget(&mut self, mib: usize) {
        #[cfg(any(feature = "canvas", test))]
        {
            self.partition = None;
        }
        self.set_target(budget(mib));
    }

    #[cfg(any(feature = "canvas", test))]
    pub(super) fn partition(&mut self, before: &mut Self, host_mib: usize) -> (usize, usize) {
        let host = budget(host_mib) >> 20;
        let shares = [host.div_ceil(2), host / 2];
        let used = Arc::new([self.stats.used(), before.stats.used()].map(AtomicUsize::new));
        for (side, cache) in [self, before].into_iter().enumerate() {
            cache.partition = Some(BudgetPartition {
                used: used.clone(),
                side,
                peer_target: shares[1 - side] << 20,
                waiting: None,
            });
            cache.set_target(shares[side] << 20);
        }
        (shares[0], shares[1])
    }

    pub(super) fn reported_budget(&self) -> usize {
        #[cfg(any(feature = "canvas", test))]
        if self.partition.is_some() {
            return self.target;
        }
        self.stats.budget
    }

    #[cfg(any(feature = "canvas", test))]
    fn peer_overage(partition: &BudgetPartition) -> usize {
        partition.used[1 - partition.side]
            .load(Relaxed)
            .saturating_sub(partition.peer_target)
    }

    #[cfg(any(feature = "canvas", test))]
    pub(super) fn clear_budget_wait(&mut self) {
        if let Some(partition) = &mut self.partition {
            partition.waiting = None;
        }
    }

    #[cfg(any(feature = "canvas", test))]
    pub(super) fn waiting_for_peer_budget(&self) -> bool {
        self.partition.as_ref().is_some_and(|p| p.waiting.is_some())
    }

    #[cfg(feature = "canvas")]
    pub(super) fn peer_budget_available(&self) -> bool {
        self.partition.as_ref().is_some_and(|partition| {
            partition.waiting.is_some_and(|extra| {
                self.stats.used() + extra
                    <= self.target.saturating_sub(Self::peer_overage(partition))
            })
        })
    }

    fn set_target(&mut self, bytes: usize) {
        self.target = bytes;
        self.trim(0, 0);
        self.apply_target();
    }

    fn apply_target(&mut self) {
        #[cfg(any(feature = "canvas", test))]
        if let Some(partition) = &self.partition {
            partition.used[partition.side].store(self.stats.used(), Relaxed);
        }
        if self.stats.used() <= self.target
            && self.stats.thumbnails <= thumbnail_budget(self.target)
        {
            self.stats.budget = self.target;
        }
        debug_assert!(self.stats.used() <= self.stats.budget);
        debug_assert!(self.stats.thumbnails <= thumbnail_budget(self.stats.budget));
    }

    pub fn shrinking(&self) -> bool {
        self.target < self.stats.budget
    }
    pub fn maintain(&mut self) {
        if self.shrinking() {
            self.trim(0, 0);
            self.apply_target();
        }
    }

    // Limit retirement work per pump. Already-retiring bytes count against
    // admission, but should not cause an eviction cascade before the ack.
    fn trim(&mut self, extra: usize, extra_thumb: usize) {
        for _ in 0..8 {
            let over_thumb = self.stats.thumbnails - self.retiring_thumbs + extra_thumb
                > thumbnail_budget(self.target);
            let over = self.stats.used() - self.stats.retiring + extra > self.target;
            if !over_thumb && !over {
                break;
            }
            // Every pin promotes to MRU. If LRU is pinned, the entire
            // corresponding list was used this frame.
            let victim = |lru: &LruCache<_, Entry>| {
                lru.peek_lru()
                    .filter(|(_, e)| e.frame != self.frame)
                    .map(|(&k, _)| k)
            };
            let key = if over_thumb {
                victim(&self.thumbs)
            } else {
                victim(&self.main).or_else(|| victim(&self.thumbs))
            };
            let Some(key) = key else { break };
            self.evict(key);
        }
    }

    pub fn reserve(&mut self, c: Charge) -> bool {
        if self.shrinking() || self.resident(c.key) || self.retiring(c.key) {
            return false;
        }
        let extra = c.total();
        let thumb = if c.thumbnail { extra } else { 0 };
        if extra > self.target || thumb > thumbnail_budget(self.target) {
            return false;
        }
        if self.stats.used() + extra > self.target
            || self.stats.thumbnails + thumb > thumbnail_budget(self.target)
        {
            self.trim(extra, thumb);
            return false;
        }
        // A share never grows above its target through admission, so only
        // charges carried into a partition can consume the peer's headroom.
        #[cfg(any(feature = "canvas", test))]
        if let Some(partition) = &mut self.partition {
            let used = self.stats.used() + extra;
            if used > self.target.saturating_sub(Self::peer_overage(partition)) {
                partition.waiting = Some(extra);
                return false;
            }
            partition.used[partition.side].store(used, Relaxed);
        }
        self.stats.reserved += extra;
        self.stats.thumbnails += thumb;
        true
    }

    // Atomically exchange the admitted upper bound for the true output
    // charge. In particular, aligned GPU rows may shrink by a different
    // factor from the tightly packed CPU buffer.
    pub fn finish(&mut self, reserved: Charge, accepted: Option<Charge>) {
        self.stats.reserved -= reserved.total();
        if reserved.thumbnail {
            self.stats.thumbnails -= reserved.total()
        }
        if let Some(actual) = accepted {
            debug_assert_eq!(actual.thumbnail, reserved.thumbnail);
            debug_assert!(actual.total() <= reserved.total());
            self.stats.ready += actual.total();
            self.stats.ready_items += 1;
            if actual.thumbnail {
                self.stats.thumbnails += actual.total()
            }
        }
        self.apply_target();
    }

    pub fn dequeue(&mut self, c: Charge, accepted: bool) {
        self.stats.ready -= c.total();
        self.stats.ready_items -= 1;
        if accepted {
            self.stats.resident_effective += c.total();
            self.stats.resident_cpu += c.cpu;
            self.stats.gpu_logical += c.gpu;
            let lru = if c.thumbnail {
                &mut self.thumbs
            } else {
                &mut self.main
            };
            lru.put(
                c.key,
                Entry {
                    source: None,
                    charge: c,
                    frame: self.frame,
                },
            );
            let variants = self.variants.entry(c.digest).or_default();
            if c.thumbnail {
                variants.thumb = Some(c.key);
            } else if let Some(full) = c.grid {
                let grid = variants
                    .grids
                    .entry(c.key.page_digest)
                    .or_insert_with(|| Grid {
                        full,
                        cells: HashMap::new(),
                    });
                debug_assert_eq!(grid.full, full);
                grid.cells
                    .entry(cell(c.key.tile_rect))
                    .or_default()
                    .push(c.key);
            } else {
                variants.whole.push(c.key);
            }
        } else {
            if c.thumbnail {
                self.stats.thumbnails -= c.total()
            }
        }
        self.apply_target();
    }
}
