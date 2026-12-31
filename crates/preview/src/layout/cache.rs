use super::digest::Digest;
use crate::contracts::RasterKey;
use lru::LruCache;
use smallvec::SmallVec;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
};

/// The consumer owns the only persistent pixel allocation. Workers can
/// borrow it across a thumbnail job even after a view change.
pub(crate) trait Pixels: Send + Sync {
    fn bytes(&self) -> &[u8];
}

impl Pixels for Vec<u8> {
    fn bytes(&self) -> &[u8] {
        self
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
    pub tiled: bool,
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
            tiled: false,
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
    grids: HashMap<Digest, HashSet<RasterKey>>,
    thumb: Option<RasterKey>,
}

struct Entry {
    source: Option<Weak<dyn Pixels>>,
    charge: Charge,
    frame: u64,
}

pub(super) struct Cache {
    pub stats: RenderStats,
    target: usize,
    frame: u64,
    main: LruCache<RasterKey, Entry>,
    thumbs: LruCache<RasterKey, Entry>,
    variants: HashMap<Digest, Variants>,
    retiring: HashMap<RasterKey, Charge>,
    notifications: VecDeque<RasterKey>,
    retiring_thumbs: usize,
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

impl Cache {
    pub fn new(mib: usize) -> Self {
        let target = budget(mib);
        Self {
            stats: RenderStats {
                budget: target,
                ..Default::default()
            },
            target,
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
        target: u32,
        exclude: Option<RasterKey>,
    ) -> Option<RasterKey> {
        self.best_whole(digest, target, 0, exclude)
    }

    // Compare actual extents, including exact requests sharing a DPI bucket.
    // All variants of one visual digest have the same page aspect ratio.
    pub fn best_whole(
        &self,
        digest: Digest,
        target: u32,
        min_edge: u32,
        exclude: Option<RasterKey>,
    ) -> Option<RasterKey> {
        self.variants
            .get(&digest)?
            .whole
            .iter()
            .copied()
            .filter(|&k| Some(k) != exclude)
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
            && !entry.charge.tiled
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
        for (_, keys) in v.grids.iter().filter(|(d, _)| **d != active) {
            old.extend(keys.iter().copied());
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
            } else if c.tiled {
                if let Some(grid) = v.grids.get_mut(&key.page_digest) {
                    grid.remove(&key);
                    if grid.is_empty() {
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
        self.target = budget(mib);
        self.trim(0, 0);
        self.apply_target();
    }

    fn apply_target(&mut self) {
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
            } else if c.tiled {
                variants
                    .grids
                    .entry(c.key.page_digest)
                    .or_default()
                    .insert(c.key);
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
