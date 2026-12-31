use lru::LruCache;
use parking_lot::Mutex;
use pixglyph::Bitmap;
use std::{
    hash::{BuildHasher, RandomState},
    sync::{Arc, LazyLock},
};
use ttf_parser::GlyphId;
use typst_library::text::FontInstance;

const BUDGET: usize = 16 << 20;
const SHARDS: usize = 16;
static CACHE: LazyLock<GlyphCache> = LazyLock::new(GlyphCache::new);

#[derive(Copy, Clone, Hash, PartialEq, Eq)]
struct Key {
    font: u64,
    glyph: u16,
    x: u8,
    y: u8,
    ppem: u16,
}

struct Shard {
    entries: LruCache<Key, Arc<Bitmap>>,
    bytes: usize,
}

fn charge(bitmap: &Bitmap) -> usize {
    // Include empty glyphs, Arc counters, key and LRU bookkeeping.
    bitmap.coverage.capacity() + size_of::<Bitmap>() + size_of::<Key>() + 96
}

impl Shard {
    fn insert(&mut self, key: Key, value: Arc<Bitmap>, limit: usize) {
        let cost = charge(&value);
        if cost > limit || self.entries.contains(&key) {
            return;
        }
        while self.bytes + cost > limit {
            let Some((_, old)) = self.entries.pop_lru() else {
                break;
            };
            self.bytes -= charge(&old);
        }
        self.bytes += cost;
        self.entries.put(key, value);
    }
}

struct GlyphCache {
    shards: [Mutex<Shard>; SHARDS],
    hash: RandomState,
}

impl GlyphCache {
    fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| {
                Mutex::new(Shard {
                    entries: LruCache::unbounded(),
                    bytes: 0,
                })
            }),
            hash: RandomState::new(),
        }
    }

    fn run<'a>(&'a self, font: &'a FontInstance, ppem: f32) -> Run<'a> {
        Run {
            cache: self,
            font,
            id: self.hash.hash_one(font),
            ppem: (ppem * 4.).round().max(1.) as u16,
        }
    }
}

pub(super) struct Run<'a> {
    cache: &'a GlyphCache,
    font: &'a FontInstance,
    id: u64,
    ppem: u16,
}

pub(super) fn run(font: &FontInstance, ppem: f32) -> Run<'_> {
    CACHE.run(font, ppem)
}

impl Run<'_> {
    /// The bitmap origin is relative to floor(x), floor(y), even left of a tile.
    pub(super) fn bitmap(&self, glyph: GlyphId, x: f32, y: f32) -> Option<Arc<Bitmap>> {
        let bin = |v: f32| ((v.rem_euclid(1.) * 4.) as u8).min(3);
        let key = Key {
            font: self.id,
            glyph: glyph.0,
            x: bin(x),
            y: bin(y),
            ppem: self.ppem,
        };
        let shard = &self.cache.shards[self.cache.hash.hash_one(key) as usize % SHARDS];
        if let Some(found) = shard.lock().entries.get(&key) {
            return Some(found.clone());
        }
        // Never hold a shared lock over font traversal or scan conversion.
        let outline = pixglyph::Glyph::load(self.font.ttf(), glyph)?;
        let bitmap = Arc::new(outline.rasterize(
            f32::from(key.x) * 0.25,
            f32::from(key.y) * 0.25,
            f32::from(key.ppem) * 0.25,
        ));
        shard.lock().insert(key, bitmap.clone(), BUDGET / SHARDS);
        Some(bitmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typst_library::{foundations::Bytes, layout::Abs, text::Font};

    #[test]
    fn positions_only_consume_sixteen_phases_and_eviction_is_byte_based() {
        let font = Font::new(Bytes::new(typst_assets::fonts().next().unwrap()), 0)
            .unwrap()
            .instantiate(Default::default(), Abs::pt(12.), &Default::default());
        let id = font.ttf().glyph_index('W').unwrap();
        let cache = GlyphCache::new();
        let run = cache.run(&font, 18.01);
        for i in -5000i32..5000 {
            let x = i as f32 + (i & 3) as f32 * 0.25;
            let y = -i as f32 + ((i >> 2) & 3) as f32 * 0.25;
            let a = run.bitmap(id, x, y).unwrap();
            let b = run.bitmap(id, x + 1., y - 7.).unwrap();
            assert!(Arc::ptr_eq(&a, &b));
            assert!(a.coverage.iter().any(|&v| v > 0));
        }
        assert_eq!(
            cache
                .shards
                .iter()
                .map(|s| s.lock().entries.len())
                .sum::<usize>(),
            16
        );
        let mut small = Shard {
            entries: LruCache::unbounded(),
            bytes: 0,
        };
        let value = run.bitmap(id, 0., 0.).unwrap();
        let limit = 2 * charge(&value);
        for glyph in 0..1000 {
            small.insert(
                Key {
                    font: 0,
                    glyph,
                    x: 0,
                    y: 0,
                    ppem: 72,
                },
                value.clone(),
                limit,
            );
            assert!(small.bytes <= limit);
        }
        assert_eq!(small.entries.len(), 2);
        assert_eq!(small.entries.peek_lru().unwrap().0.glyph, 998);
    }
}
