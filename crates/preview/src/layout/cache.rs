use super::digest::Digest;
use crate::contracts::RasterKey;
use lru::LruCache;
use smallvec::SmallVec;
use std::collections::{HashMap, VecDeque};

/// Byte counts are logical. GPU includes aligned rows for one window, not
/// platform atlas slack, driver memory, or renderer-internal global caches.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderStats {
    pub budget: usize,
    pub reserved: usize,
    pub ready: usize,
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
        self.reserved + self.ready + self.resident_cpu + self.gpu_logical + self.retiring
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Charge {
    pub key: RasterKey,
    pub thumbnail: bool,
    // The thumbnail strip can reuse complete pages at nearby densities.
    pub whole_page: Option<Digest>,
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
        cpu.checked_add(gpu)?;
        Some(Self {
            key,
            thumbnail,
            whole_page: Some(key.page_digest),
            cpu,
            gpu,
        })
    }

    pub(super) fn total(self) -> usize {
        self.cpu + self.gpu
    }
}

struct Entry {
    charge: Charge,
    frame: u64,
}

pub(super) struct Cache {
    pub stats: RenderStats,
    target: usize,
    frame: u64,
    main: LruCache<RasterKey, Entry>,
    thumbs: LruCache<RasterKey, Entry>,
    variants: HashMap<Digest, SmallVec<[RasterKey; 2]>>,
    // At most one entry per digest with a ready, resident, or retiring
    // reduced raster. This is metadata, never an alias for a larger key.
    scratch_limits: HashMap<Digest, RasterKey>,
    retiring: HashMap<RasterKey, Charge>,
    notifications: VecDeque<RasterKey>,
    retiring_thumbs: usize,
}

pub const MAX_CACHE_MIB: u32 = 2048;

fn budget(mib: usize) -> usize {
    mib.clamp(192, MAX_CACHE_MIB as usize) << 20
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
            scratch_limits: HashMap::new(),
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

    pub fn limit(&self, key: RasterKey) -> RasterKey {
        self.scratch_limits
            .get(&key.page_digest)
            .copied()
            .filter(|limit| limit.dpi_bucket < key.dpi_bucket)
            .unwrap_or(key)
    }

    pub fn note_limit(&mut self, key: RasterKey) {
        self.scratch_limits.insert(key.page_digest, key);
    }

    fn forget_limit(&mut self, key: RasterKey) {
        if self.scratch_limits.get(&key.page_digest) == Some(&key) {
            self.scratch_limits.remove(&key.page_digest);
        }
    }

    pub fn closest(&self, digest: Digest, bucket: i16) -> Option<RasterKey> {
        self.variants
            .get(&digest)?
            .iter()
            .min_by_key(|k| k.dpi_bucket.abs_diff(bucket))
            .copied()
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
        self.stats.resident_cpu -= c.cpu;
        self.stats.gpu_logical -= c.gpu;
        self.stats.retiring += c.total();
        self.stats.evictions += 1;
        if c.thumbnail {
            self.retiring_thumbs += c.total()
        }
        self.retiring.insert(key, c);
        self.notifications.push_back(key);
        if let Some(digest) = c.whole_page
            && let Some(variants) = self.variants.get_mut(&digest)
        {
            variants.retain(|k| *k != key);
            if variants.is_empty() {
                self.variants.remove(&digest);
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
            self.forget_limit(key);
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
        self.trim(0, 0, true);
        self.apply_target();
    }

    fn apply_target(&mut self) {
        if self.stats.used() <= self.target && self.stats.thumbnails <= self.target / 10 {
            self.stats.budget = self.target;
        }
        debug_assert!(self.stats.used() <= self.stats.budget);
        debug_assert!(self.stats.thumbnails <= self.stats.budget / 10);
    }

    pub fn shrinking(&self) -> bool {
        self.target < self.stats.budget
    }
    pub fn maintain(&mut self) {
        if self.shrinking() {
            self.trim(0, 0, true);
            self.apply_target();
        }
    }

    // Limit retirement work per pump. Already-retiring bytes count against
    // admission, but should not cause an eviction cascade before the ack.
    fn trim(&mut self, extra: usize, extra_thumb: usize, allow_main: bool) {
        for _ in 0..8 {
            let over_thumb =
                self.stats.thumbnails - self.retiring_thumbs + extra_thumb > self.target / 10;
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
            let key = victim(&self.thumbs).or_else(|| {
                if allow_main && !over_thumb {
                    victim(&self.main)
                } else {
                    None
                }
            });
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
        if extra > self.target || thumb > self.target / 10 {
            return false;
        }
        if self.stats.used() + extra > self.target
            || self.stats.thumbnails + thumb > self.target / 10
        {
            self.trim(extra, thumb, !c.thumbnail);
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
                    charge: c,
                    frame: self.frame,
                },
            );
            if let Some(digest) = c.whole_page {
                self.variants.entry(digest).or_default().push(c.key);
            }
        } else {
            self.forget_limit(c.key);
            if c.thumbnail {
                self.stats.thumbnails -= c.total()
            }
        }
        self.apply_target();
    }
}
