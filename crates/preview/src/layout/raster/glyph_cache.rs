use lru::LruCache;
use parking_lot::Mutex;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use skrifa::{
    FontRef, GlyphId as OutlineId, MetadataProvider,
    instance::{NormalizedCoord, Size},
    outline::{
        DrawSettings, Engine, GlyphStyles, Hinting, HintingInstance, HintingOptions,
        OutlineGlyphCollection, OutlinePen, SmoothMode, Target,
    },
};
use smallvec::SmallVec;
use std::{
    cell::OnceCell,
    hash::{BuildHasher, Hash, RandomState},
    num::NonZeroUsize,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};
use tiny_skia::{FillRule, Mask, Path, PathBuilder, Point, Transform};
use ttf_parser::GlyphId;
use typst_library::text::FontInstance;

const BUDGET: usize = 16 << 20;
const SHARDS: usize = 16;
const STYLE_BUDGET: usize = BUDGET / SHARDS;
const HINTER_BUDGET: usize = 2 * STYLE_BUDGET;
const PATH_BUDGET: usize = STYLE_BUDGET / 2;
const SHARD_LIMIT: usize = (BUDGET - STYLE_BUDGET - HINTER_BUDGET - PATH_BUDGET) / SHARDS;
const OUTLINE_LIMIT: usize = (BUDGET - STYLE_BUDGET) / SHARDS;
// Each map has at most 65,535 u16 styles, plus a u8 metrics index and
// bookkeeping. Skrifa's GlyphStyles Arc does not retain the font data.
const STYLE_MAP_CHARGE: usize = (u16::MAX as usize + 1) * size_of::<u16>() + 512;
const STYLE_MAPS: NonZeroUsize = NonZeroUsize::new(STYLE_BUDGET / STYLE_MAP_CHARGE).unwrap();
// Skrifa 0.42.1 stores at most 255 optional unscaled metrics slots. Each slot
// has two axes with up to 16 i32 widths and 8 blue records of up to 24 bytes,
// plus inline collection metadata and scalar fields. Charge the full vector.
const HINTER_METRICS_CHARGE: usize = u8::MAX as usize * 640;
const LCD_CHANNELS: i32 = 3;
const FIR_RADIUS: i32 = 2;
// Two dispatch chunks cover the 88 distinct outlines in the reading
// benchmark. Bound even a page made entirely of unique glyphs.
const PREFETCH_OUTLINES: usize = 2 * super::frame::CHUNK;
// Limit traversal as well as storage, even on pages of repeated glyphs
// or non-drawing tags. Each outline can contribute four phases per mode.
pub(super) const PREFETCH_VISITS: usize = PREFETCH_OUTLINES * 4 * 2;

static CACHE: LazyLock<GlyphCache> = LazyLock::new(GlyphCache::new);

pub(super) struct Bitmap {
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) coverage: Vec<u8>,
    pub(super) lcd: bool,
}

#[derive(Copy, Clone, Hash, PartialEq, Eq)]
struct OutlineKey {
    font: u64,
    glyph: u16,
    ppem: u16,
    hint: bool,
}

#[derive(Copy, Clone, Hash, PartialEq, Eq)]
struct Key {
    outline: OutlineKey,
    x: u8,
    lcd: bool,
}

struct ByteCache<K, V> {
    entries: LruCache<K, (V, usize)>,
    bytes: usize,
}

fn charge(bitmap: &Bitmap) -> usize {
    // Include Arc counters, key and LRU bookkeeping.
    bitmap.coverage.capacity() + size_of::<Bitmap>() + size_of::<Key>() + 96
}

impl<K: Hash + Eq, V> ByteCache<K, V> {
    fn new() -> Self {
        Self {
            entries: LruCache::unbounded(),
            bytes: 0,
        }
    }

    fn get(&mut self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|(value, _)| value)
    }

    fn insert(&mut self, key: K, value: V, cost: usize, limit: usize) {
        if cost > limit || self.entries.contains(&key) {
            return;
        }
        while self.bytes + cost > limit {
            let Some((_, (_, old_cost))) = self.entries.pop_lru() else {
                break;
            };
            self.bytes -= old_cost;
        }
        self.bytes += cost;
        self.entries.put(key, (value, cost));
    }
}

struct GlyphCache {
    cold: AtomicBool,
    shards: [Mutex<ByteCache<Key, Arc<Bitmap>>>; SHARDS],
    styles: Mutex<LruCache<u64, GlyphStyles>>,
    hinters: Mutex<ByteCache<(u64, u16), Arc<HintingInstance>>>,
    paths: Mutex<ByteCache<OutlineKey, Option<Arc<Path>>>>,
    hash: RandomState,
}

impl GlyphCache {
    fn new() -> Self {
        Self {
            cold: AtomicBool::new(true),
            shards: std::array::from_fn(|_| Mutex::new(ByteCache::new())),
            styles: Mutex::new(LruCache::new(STYLE_MAPS)),
            hinters: Mutex::new(ByteCache::new()),
            paths: Mutex::new(ByteCache::new()),
            hash: RandomState::new(),
        }
    }

    fn hinter(&self, run: &Run<'_>, outlines: &Outlines<'_>) -> Option<Arc<HintingInstance>> {
        let key = (run.id, run.ppem);
        if let Some(found) = self.hinters.lock().get(&key) {
            return Some(found.clone());
        }
        let styles = self.styles(self.hash.hash_one(run.font.font()), &outlines.glyphs);
        let hinter = Arc::new(outlines.new_hinter(styles)?);
        // Charge the whole map again here. A hinter can retain it after the
        // style LRU evicts it, or share it with other sizes of the same font.
        let style_bytes = usize::from(run.font.ttf().number_of_glyphs()) * size_of::<u16>() + 512;
        let cost = HINTER_METRICS_CHARGE
            + style_bytes
            + size_of::<HintingInstance>()
            + size_of_val(outlines.coords.as_slice())
            + 512;
        let mut cache = self.hinters.lock();
        if let Some(found) = cache.get(&key) {
            return Some(found.clone());
        }
        cache.insert(key, hinter.clone(), cost, HINTER_BUDGET);
        Some(hinter)
    }

    fn styles(&self, font: u64, glyphs: &OutlineGlyphCollection<'_>) -> GlyphStyles {
        if let Some(found) = self.styles.lock().get(&font) {
            return found.clone();
        }
        let styles = GlyphStyles::new(glyphs);
        let mut cache = self.styles.lock();
        if let Some(found) = cache.get(&font) {
            return found.clone();
        }
        cache.put(font, styles.clone());
        styles
    }

    fn run<'a>(&'a self, font: &'a FontInstance, ppem: f32, lcd: bool) -> Run<'a> {
        Run {
            cache: self,
            font,
            id: self.hash.hash_one(font),
            ppem: (ppem * 4.).round().max(1.) as u16,
            lcd,
            hint: ppem < 48.,
            outlines: OnceCell::new(),
        }
    }
}

pub(super) struct Run<'a> {
    cache: &'a GlyphCache,
    font: &'a FontInstance,
    id: u64,
    ppem: u16,
    lcd: bool,
    hint: bool,
    outlines: OnceCell<Option<Box<Outlines<'a>>>>,
}

pub(super) fn run(font: &FontInstance, ppem: f32, lcd: bool) -> Run<'_> {
    CACHE.run(font, ppem, lcd)
}

pub(super) struct Prefetch<'a> {
    cache: &'a GlyphCache,
    jobs: FxHashMap<OutlineKey, (&'a FontInstance, u8)>,
}

// A thumbnail can initialize the grayscale cache first. Only one main
// raster lane should prepare the first batch of LCD masks.
pub(super) fn begin_prefetch<'a>() -> Option<Prefetch<'a>> {
    CACHE.begin_prefetch()
}

impl GlyphCache {
    fn begin_prefetch(&self) -> Option<Prefetch<'_>> {
        (self.cold.load(Ordering::Relaxed)
            && rayon::current_thread_index().is_some()
            && rayon::current_num_threads() > 1
            && self.cold.swap(false, Ordering::Relaxed))
        .then(|| Prefetch {
            cache: self,
            jobs: FxHashMap::default(),
        })
    }
}

impl<'a> Prefetch<'a> {
    pub(super) fn add(&mut self, run: &Run<'a>, glyph: GlyphId, x: f32) {
        if let Some((_, phase)) = quarter_origin(x) {
            let key = run.key(glyph, phase);
            if self.jobs.len() >= PREFETCH_OUTLINES && !self.jobs.contains_key(&key.outline) {
                return;
            }
            let (_, phases) = self.jobs.entry(key.outline).or_insert((run.font, 0));
            *phases |= 1 << (phase + if key.lcd { 4 } else { 0 });
        }
    }

    pub(super) fn rasterize(self, cancel: &AtomicBool) {
        let cache = self.cache;
        if self.jobs.is_empty() || cancel.load(Ordering::Relaxed) {
            cache.cold.store(true, Ordering::Relaxed);
            return;
        }
        self.jobs
            .into_par_iter()
            .for_each(|(key, (font, mut phases))| {
                let glyph = GlyphId(key.glyph);
                let mut run = Run {
                    cache,
                    font,
                    id: key.font,
                    ppem: key.ppem,
                    hint: key.hint,
                    lcd: false,
                    outlines: OnceCell::new(),
                };
                while phases != 0 && !cancel.load(Ordering::Relaxed) {
                    let bit = phases.trailing_zeros() as u8;
                    phases &= phases - 1;
                    run.lcd = bit >= 4;
                    // A larger mask would never be admitted to the bitmap LRU.
                    // Leave it for the ordinary draw, which also handles fallback.
                    drop(run.bitmap_bounded(glyph, f32::from(bit % 4) * 0.25, Some(cancel)));
                }
            });
        if cancel.load(Ordering::Relaxed) {
            cache.cold.store(true, Ordering::Relaxed);
        }
    }
}

impl Run<'_> {
    /// The returned integer is the X origin. Bitmap offsets are relative to
    /// this origin and the caller's independently rounded Y origin.
    pub(super) fn bitmap(&self, glyph: GlyphId, x: f32) -> Option<(i32, Arc<Bitmap>)> {
        self.bitmap_bounded(glyph, x, None)
    }

    fn key(&self, glyph: GlyphId, phase: u8) -> Key {
        Key {
            outline: OutlineKey {
                font: self.id,
                glyph: glyph.0,
                ppem: self.ppem,
                hint: self.hint,
            },
            x: phase,
            lcd: self.lcd,
        }
    }

    fn bitmap_bounded(
        &self,
        glyph: GlyphId,
        x: f32,
        prefetch: Option<&AtomicBool>,
    ) -> Option<(i32, Arc<Bitmap>)> {
        let (origin, phase) = quarter_origin(x)?;
        let key = self.key(glyph, phase);
        let shard = &self.cache.shards[self.cache.hash.hash_one(key) as usize % SHARDS];
        if let Some(found) = shard.lock().get(&key) {
            return Some((origin, found.clone()));
        }
        let path = self.path(key.outline, glyph)?;
        let bitmap = if let Some(path) = path {
            let max_bytes = if let Some(cancel) = prefetch {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                SHARD_LIMIT
            } else {
                BUDGET
            };
            rasterize(&path, key.x, key.lcd, max_bytes)?
        } else {
            Bitmap {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                coverage: Vec::new(),
                lcd: key.lcd,
            }
        };
        let bitmap = Arc::new(bitmap);
        shard
            .lock()
            .insert(key, bitmap.clone(), charge(&bitmap), SHARD_LIMIT);
        Some((origin, bitmap))
    }

    fn path(&self, key: OutlineKey, glyph: GlyphId) -> Option<Option<Arc<Path>>> {
        if let Some(found) = self.cache.paths.lock().get(&key) {
            return Some(found.clone());
        }
        // Parse and hint outside the cache lock. Arc only clones on lookup;
        // scan conversion transforms a separate copy of the path.
        let outlines = self
            .outlines
            .get_or_init(|| Outlines::new(self.font, f32::from(self.ppem) * 0.25).map(Box::new))
            .as_ref()?;
        let outline = outlines.commands(glyph, self.hint, || self.cache.hinter(self, outlines))?;
        let path = if outline.points.is_empty() {
            None
        } else {
            Some(Arc::new(outline.path()?))
        };
        // PathBuilder reserves from the input lengths, even if it coalesces verbs.
        let verb_size = path
            .as_ref()
            .and_then(|path| path.verbs().first())
            .map_or(0, size_of_val);
        let cost = size_of::<Path>()
            + size_of::<OutlineKey>()
            + 96
            + 2 * (outline.verbs.len() * verb_size + outline.points.len() * size_of::<Point>());
        let mut paths = self.cache.paths.lock();
        if let Some(found) = paths.get(&key) {
            return Some(found.clone());
        }
        paths.insert(key, path.clone(), cost, PATH_BUDGET);
        Some(path)
    }
}

fn quarter_origin(x: f32) -> Option<(i32, u8)> {
    // Use the wider type so quarter units cover the full i32 pixel range.
    let q = (f64::from(x) * 4.).round() as i64;
    let origin = i32::try_from(q.div_euclid(4)).ok()?;
    x.is_finite().then_some((origin, q.rem_euclid(4) as u8))
}

struct Outlines<'a> {
    glyphs: OutlineGlyphCollection<'a>,
    size: Size,
    coords: SmallVec<[NormalizedCoord; 8]>,
    hinter: OnceCell<Option<Arc<HintingInstance>>>,
}

impl<'a> Outlines<'a> {
    fn new(font: &'a FontInstance, ppem: f32) -> Option<Self> {
        let base = font.font();
        let face = FontRef::from_index(base.data().as_slice(), base.index()).ok()?;
        let glyphs = face.outline_glyphs();
        let size = Size::new(ppem);
        // Use the same normalized variation location as Typst's shaping face.
        let coords: SmallVec<_> = font
            .ttf()
            .variation_coordinates()
            .iter()
            .map(|coord| NormalizedCoord::from_bits(coord.get()))
            .collect();
        Some(Self {
            glyphs,
            size,
            coords,
            hinter: OnceCell::new(),
        })
    }

    fn new_hinter(&self, styles: GlyphStyles) -> Option<HintingInstance> {
        HintingInstance::new(
            &self.glyphs,
            self.size,
            self.coords.as_slice(),
            HintingOptions {
                engine: Engine::Auto(Some(styles)),
                target: Target::Smooth {
                    mode: SmoothMode::Light,
                    symmetric_rendering: true,
                    preserve_linear_metrics: true,
                },
            },
        )
        .ok()
        .filter(HintingInstance::is_enabled)
    }

    fn commands(
        &self,
        glyph: GlyphId,
        hint: bool,
        hinter: impl FnOnce() -> Option<Arc<HintingInstance>>,
    ) -> Option<Commands> {
        let outline = self.glyphs.get(OutlineId::from(u32::from(glyph.0)))?;
        if outline.draw_memory_size(Hinting::None) > OUTLINE_LIMIT {
            return None;
        }
        let mut linear = Commands::default();
        outline
            .draw(
                DrawSettings::unhinted(self.size, self.coords.as_slice()),
                &mut linear,
            )
            .ok()?;
        if linear.overflow {
            return None;
        }
        if !linear.points.is_empty()
            && hint
            && let Some(hinter) = self.hinter.get_or_init(hinter)
        {
            let mut hinted = Commands::default();
            if outline
                .draw(DrawSettings::hinted(hinter, true), &mut hinted)
                .is_ok()
            {
                linear.apply_y(&hinted);
            }
        }
        Some(linear)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

#[derive(Default)]
struct Commands {
    verbs: Vec<Verb>,
    points: Vec<Point>,
    overflow: bool,
}

impl Commands {
    fn push(&mut self, verb: Verb, points: &[Point]) {
        // Cap both buffers, including degenerate outlines made of empty contours.
        if self.verbs.len() >= OUTLINE_LIMIT / size_of::<Point>()
            || self.points.len() + points.len() > OUTLINE_LIMIT / size_of::<Point>()
        {
            self.overflow = true;
        }
        if !self.overflow {
            self.verbs.push(verb);
            self.points.extend_from_slice(points);
        }
    }

    fn apply_y(&mut self, hinted: &Self) {
        if hinted.overflow || self.verbs != hinted.verbs || self.points.len() != hinted.points.len()
        {
            return;
        }
        // The light autohinter may still quantize X or adjust a bearing.
        // Copy only Y, with a complete unhinted fallback on topology changes.
        for (linear, hinted) in self.points.iter_mut().zip(&hinted.points) {
            linear.y = hinted.y;
        }
    }

    fn path(&self) -> Option<Path> {
        if self.overflow {
            return None;
        }
        let mut builder = PathBuilder::with_capacity(self.verbs.len(), self.points.len());
        let mut points = self.points.as_slice();
        for verb in &self.verbs {
            // Font coordinates are Y-up. Canvas offsets are Y-down.
            match verb {
                Verb::Move => {
                    let [p] = take_points(&mut points);
                    builder.move_to(p.x, -p.y);
                }
                Verb::Line => {
                    let [p] = take_points(&mut points);
                    builder.line_to(p.x, -p.y);
                }
                Verb::Quad => {
                    let [a, p] = take_points(&mut points);
                    builder.quad_to(a.x, -a.y, p.x, -p.y);
                }
                Verb::Cubic => {
                    let [a, b, p] = take_points(&mut points);
                    builder.cubic_to(a.x, -a.y, b.x, -b.y, p.x, -p.y);
                }
                Verb::Close => builder.close(),
            }
        }
        builder.finish()
    }
}

fn take_points<const N: usize>(points: &mut &[Point]) -> [Point; N] {
    // Only Commands::push populates these buffers and supplies each verb's arity.
    let (segment, rest) = points.split_at(N);
    *points = rest;
    std::array::from_fn(|i| segment[i])
}

impl OutlinePen for Commands {
    fn move_to(&mut self, x: f32, y: f32) {
        self.push(Verb::Move, &[Point::from_xy(x, y)]);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push(Verb::Line, &[Point::from_xy(x, y)]);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.push(Verb::Quad, &[Point::from_xy(cx, cy), Point::from_xy(x, y)]);
    }

    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.push(
            Verb::Cubic,
            &[
                Point::from_xy(a, b),
                Point::from_xy(c, d),
                Point::from_xy(x, y),
            ],
        );
    }

    fn close(&mut self) {
        self.push(Verb::Close, &[]);
    }
}

fn rasterize(path: &Path, phase: u8, lcd: bool, max_bytes: usize) -> Option<Bitmap> {
    let samples = if lcd { LCD_CHANNELS } else { 1 };
    let halo = if lcd { FIR_RADIUS } else { 0 };
    let shift = f32::from(phase) * 0.25;
    let bounds = path.bounds();
    let x_min = ((bounds.left() + shift) * samples as f32).floor() as i32;
    let x_max = ((bounds.right() + shift) * samples as f32).ceil() as i32;
    let left = x_min.checked_sub(halo)?.div_euclid(samples);
    let right = x_max.checked_add(halo + samples - 1)?.div_euclid(samples);
    let top = bounds.top().floor() as i32;
    let bottom = bounds.bottom().ceil() as i32;
    let width = u32::try_from(right.checked_sub(left)?).ok()?;
    let height = u32::try_from(bottom.checked_sub(top)?).ok()?;
    let stride = width.checked_mul(samples as u32)?;
    // The mask itself also serves as FIR scratch. Larger masks can use the
    // caller's vector path rather than allocating an unbounded glyph buffer.
    if u64::from(stride) * u64::from(height) > max_bytes as u64 {
        return None;
    }
    let transform = Transform::from_row(
        samples as f32,
        0.,
        0.,
        1.,
        (shift - left as f32) * samples as f32,
        -(top as f32),
    );
    let path = path.clone().transform(transform)?;
    let mut mask = Mask::new(stride, height)?;
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    let mut coverage = mask.take();
    if lcd {
        for row in coverage.chunks_exact_mut(stride as usize) {
            filter_row(row);
        }
    }
    Some(Bitmap {
        left,
        top,
        width,
        height,
        coverage,
        lcd,
    })
}

fn filter_row(row: &mut [u8]) {
    let (mut left_two, mut left_one) = (0, 0);
    for i in 0..row.len() {
        let center = u16::from(row[i]);
        let right_one = u16::from(row.get(i + 1).copied().unwrap_or(0));
        let right_two = u16::from(row.get(i + 2).copied().unwrap_or(0));
        // Unit DC gain and equal sum for each of the three color phases.
        let weighted = left_two + 9 * left_one + 10 * center + 9 * right_one + right_two;
        row[i] = ((weighted + 15) / 30) as u8;
        (left_two, left_one) = (left_one, center);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typst_library::{foundations::Bytes, layout::Abs, text::Font};

    fn dejavu() -> FontInstance {
        typst_assets::fonts()
            .filter_map(|bytes| Font::new(Bytes::new(bytes), 0))
            .find(|font| font.post_script_name().as_deref() == Some("DejaVuSansMono"))
            .unwrap()
            .instantiate(Default::default(), Abs::pt(12.), &Default::default())
    }

    #[test]
    fn prefetch_coalesces_phases_within_a_bounded_outline_sample() {
        let cache = GlyphCache::new();
        let serial = GlyphCache::new();
        let font = dejavu();
        let glyph = font.ttf().glyph_index('W').unwrap();
        let gray = cache.run(&font, 13., false);
        let rgb = cache.run(&font, 13., true);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        assert!(cache.begin_prefetch().is_none());
        let mut batch = pool.install(|| cache.begin_prefetch()).unwrap();
        assert!(pool.install(|| cache.begin_prefetch()).is_none());
        for run in [&gray, &rgb] {
            for phase in 0u8..4 {
                let x = f32::from(phase) * 0.25;
                batch.add(run, glyph, x);
                batch.add(run, glyph, x - 1.);
            }
        }
        let key = gray.key(glyph, 0).outline;
        assert_eq!(batch.jobs.len(), 1);
        assert_eq!(batch.jobs[&key].1, u8::MAX);
        for id in 0..=PREFETCH_OUTLINES as u16 {
            batch.add(&gray, GlyphId(id), 0.25);
        }
        assert_eq!(batch.jobs.len(), PREFETCH_OUTLINES);
        pool.install(|| batch.rasterize(&AtomicBool::new(true)));
        assert!(cache.paths.lock().entries.is_empty());
        assert!(cache.hinters.lock().entries.is_empty());
        assert!(cache.shards.iter().all(|s| s.lock().entries.is_empty()));

        let mut batch = pool.install(|| cache.begin_prefetch()).unwrap();
        for run in [&gray, &rgb] {
            for phase in 0u8..4 {
                batch.add(run, glyph, f32::from(phase) * 0.25);
            }
        }
        let second = font.ttf().glyph_index('i').unwrap();
        batch.add(&rgb, second, 0.);
        pool.install(|| batch.rasterize(&AtomicBool::new(false)));
        assert!(pool.install(|| cache.begin_prefetch()).is_none());
        assert_eq!(
            cache
                .shards
                .iter()
                .map(|s| s.lock().entries.len())
                .sum::<usize>(),
            9
        );
        for run in [&gray, &rgb] {
            let reference = serial.run(&font, 13., run.lcd);
            for phase in 0u8..4 {
                let x = f32::from(phase) * 0.25;
                let (origin, actual) = run.bitmap(glyph, x).unwrap();
                let (expected_origin, expected) = reference.bitmap(glyph, x).unwrap();
                assert_eq!(origin, expected_origin);
                assert_eq!((actual.left, actual.top), (expected.left, expected.top));
                assert_eq!(
                    (actual.width, actual.height),
                    (expected.width, expected.height)
                );
                assert_eq!(actual.coverage, expected.coverage);
            }
        }
    }

    #[test]
    fn light_hint_changes_y_only_and_stops_at_48_ppem() {
        let font = dejavu();
        let glyph = font.ttf().glyph_index('H').unwrap();
        let outlines = Outlines::new(&font, 13.).unwrap();
        let hinted = outlines
            .commands(glyph, true, || {
                outlines
                    .new_hinter(GlyphStyles::new(&outlines.glyphs))
                    .map(Arc::new)
            })
            .unwrap();
        assert!(outlines.hinter.get().unwrap().is_some());
        let linear = outlines.commands(glyph, false, || unreachable!()).unwrap();
        assert_eq!(hinted.points.len(), linear.points.len());
        assert!(!linear.points.is_empty());
        assert!(
            hinted
                .points
                .iter()
                .zip(&linear.points)
                .all(|(a, b)| a.x == b.x)
        );
        assert!(
            hinted
                .points
                .iter()
                .zip(&linear.points)
                .any(|(a, b)| a.y != b.y)
        );
        let cache = GlyphCache::new();
        let below = cache.run(&font, 47.99, false);
        let cutoff = cache.run(&font, 48., false);
        assert_eq!(below.ppem, cutoff.ppem);
        let (_, hinted) = below.bitmap(glyph, 0.).unwrap();
        let (_, linear) = cutoff.bitmap(glyph, 0.).unwrap();
        assert!(!Arc::ptr_eq(&hinted, &linear));
        assert!(
            below
                .outlines
                .get()
                .unwrap()
                .as_ref()
                .unwrap()
                .hinter
                .get()
                .unwrap()
                .is_some()
        );
        assert!(
            cutoff
                .outlines
                .get()
                .unwrap()
                .as_ref()
                .unwrap()
                .hinter
                .get()
                .is_none()
        );
    }

    #[test]
    fn hinter_reused_across_mask_misses_and_evicted_within_budget() {
        use typst_library::text::{AxisValue, FontVariations, Tag};

        let font = dejavu();
        let alternate = font.font().clone().instantiate(
            Default::default(),
            Abs::pt(12.),
            &FontVariations(
                [(Tag::from_bytes_lossy(b"wght"), AxisValue(725.))]
                    .into_iter()
                    .collect(),
            ),
        );
        let glyph = font.ttf().glyph_index('H').unwrap();
        let cache = GlyphCache::new();
        let run = cache.run(&font, 13., false);
        run.bitmap(glyph, 0.).unwrap();
        let reused = cache.run(&font, 13.01, true);
        reused
            .bitmap(font.ttf().glyph_index('I').unwrap(), 0.25)
            .unwrap();
        let first_key = (run.id, run.ppem);
        let mut hinters = cache.hinters.lock();
        assert_eq!(hinters.entries.len(), 1);
        let first = hinters.get(&first_key).unwrap().clone();
        assert!(Arc::ptr_eq(
            &first,
            reused
                .outlines
                .get()
                .unwrap()
                .as_ref()
                .unwrap()
                .hinter
                .get()
                .unwrap()
                .as_ref()
                .unwrap(),
        ));
        drop(hinters);

        let alternate = cache.run(&alternate, 13., false);
        alternate.bitmap(glyph, 0.).unwrap();
        assert_ne!(run.id, alternate.id);
        assert_eq!(cache.hinters.lock().entries.len(), 2);

        for ppem in 56..88 {
            let different = cache.run(&font, ppem as f32 * 0.25, false);
            different.bitmap(glyph, 0.).unwrap();
            let mut hinters = cache.hinters.lock();
            assert!(hinters.bytes <= HINTER_BUDGET);
            assert!(!Arc::ptr_eq(
                &first,
                hinters.get(&(different.id, different.ppem)).unwrap(),
            ));
        }
        assert!(!cache.hinters.lock().entries.contains(&first_key));
        assert_eq!(cache.styles.lock().len(), 1);
        assert_eq!(
            SHARDS * SHARD_LIMIT + STYLE_BUDGET + HINTER_BUDGET + PATH_BUDGET,
            BUDGET
        );
    }

    #[test]
    fn path_reused_for_all_four_mask_misses_and_evicted_by_bytes() {
        let font = dejavu();
        let glyph = font.ttf().glyph_index('W').unwrap();
        let cache = GlyphCache::new();
        let first = cache.run(&font, 13., true);
        first.bitmap(glyph, 0.).unwrap();
        let key = OutlineKey {
            font: first.id,
            glyph: glyph.0,
            ppem: first.ppem,
            hint: true,
        };
        for phase in 1..4 {
            let run = cache.run(&font, 13., true);
            assert!(run.bitmap(glyph, phase as f32 * 0.25).is_some());
            assert!(run.outlines.get().is_none());
        }
        assert_eq!(
            cache
                .shards
                .iter()
                .map(|s| s.lock().entries.len())
                .sum::<usize>(),
            4
        );

        let mut paths = cache.paths.lock();
        assert_eq!(paths.entries.len(), 1);
        let cost = paths.bytes;
        let path = paths.get(&key).unwrap().clone();
        for id in 1..=PATH_BUDGET / cost {
            paths.insert(
                OutlineKey {
                    font: key.font.wrapping_add(id as u64),
                    ..key
                },
                path.clone(),
                cost,
                PATH_BUDGET,
            );
            assert!(paths.bytes <= PATH_BUDGET);
        }
        assert!(!paths.entries.contains(&key));
        assert_eq!(paths.entries.len(), PATH_BUDGET / cost);
    }

    #[test]
    fn empty_glyph_is_cached_without_initializing_hint_state() {
        let font = dejavu();
        let glyph = font.ttf().glyph_index(' ').unwrap();
        let cache = GlyphCache::new();
        let run = cache.run(&font, 13., true);
        let (_, bitmap) = run.bitmap(glyph, 0.).unwrap();
        assert_eq!((bitmap.width, bitmap.height), (0, 0));
        assert!(bitmap.coverage.is_empty());
        assert!(
            run.outlines
                .get()
                .unwrap()
                .as_ref()
                .unwrap()
                .hinter
                .get()
                .is_none()
        );
        assert!(cache.styles.lock().is_empty());
        let next = cache.run(&font, 13., true);
        assert!(Arc::ptr_eq(&bitmap, &next.bitmap(glyph, 1.).unwrap().1));
        assert!(next.outlines.get().is_none());
    }

    #[test]
    fn quarter_origins_include_negative_positions_ties_and_carry() {
        for (x, expected) in [
            (-2.13, (-3, 3)),
            (-2.125, (-3, 3)),
            (-2.12, (-2, 0)),
            (-0.75, (-1, 1)),
            (-0.125, (-1, 3)),
            (-0.12, (0, 0)),
            (0.125, (0, 1)),
            (0.874, (0, 3)),
            (0.875, (1, 0)),
            (13.99, (14, 0)),
        ] {
            assert_eq!(quarter_origin(x), Some(expected));
        }
        assert_eq!(quarter_origin(f32::NAN), None);
        assert_eq!(quarter_origin(f32::INFINITY), None);
        assert_eq!(quarter_origin(f32::MAX), None);
    }

    #[test]
    fn fir_has_symmetric_impulse_balance_unit_gain_and_zero_padding() {
        let mut impulse = [0, 0, 0, 240, 0, 0, 0];
        filter_row(&mut impulse);
        assert_eq!(impulse, [0, 8, 72, 80, 72, 8, 0]);
        assert_eq!(impulse.iter().map(|&v| u32::from(v)).sum::<u32>(), 240);
        for phase in 0..3 {
            assert_eq!(impulse[phase..].iter().step_by(3).copied().sum::<u8>(), 80);
        }

        let mut solid = [255; 7];
        filter_row(&mut solid);
        assert_eq!(solid, [170, 247, 255, 255, 255, 247, 170]);

        let mut edge = [240, 0, 0, 0, 0, 0];
        filter_row(&mut edge);
        assert_eq!(edge, [80, 72, 8, 0, 0, 0]);
    }

    #[test]
    fn lcd_raster_uses_actual_thirds_and_keeps_the_full_halo() {
        let mut path = PathBuilder::new();
        path.move_to(-1. / 3., -1.);
        path.line_to(0., -1.);
        path.line_to(0., 0.);
        path.line_to(-1. / 3., 0.);
        path.close();
        let bitmap = rasterize(&path.finish().unwrap(), 0, true, BUDGET).unwrap();
        assert_eq!(
            (bitmap.left, bitmap.top, bitmap.width, bitmap.height),
            (-1, -1, 2, 1)
        );
        assert_eq!(bitmap.coverage, [9, 77, 85, 77, 9, 0]);
    }

    #[test]
    fn cache_reuses_four_phases_per_mode_and_charges_rgb_bytes() {
        let font = dejavu();
        let glyph = font.ttf().glyph_index('W').unwrap();
        let cache = GlyphCache::new();
        for lcd in [false, true] {
            let run = cache.run(&font, 18.01, lcd);
            for i in -500..500 {
                let x = i as f32 * 0.25;
                let (origin, bitmap) = run.bitmap(glyph, x).unwrap();
                let (next, again) = run.bitmap(glyph, x + 1.).unwrap();
                assert_eq!(origin + 1, next);
                assert!(Arc::ptr_eq(&bitmap, &again));
                assert!(bitmap.coverage.iter().any(|&v| v > 0));
                assert_eq!(bitmap.lcd, lcd);
                let channels = if lcd { 3 } else { 1 };
                assert_eq!(
                    bitmap.coverage.len(),
                    (bitmap.width * bitmap.height * channels) as usize
                );
            }
        }
        assert_eq!(
            cache
                .shards
                .iter()
                .map(|s| s.lock().entries.len())
                .sum::<usize>(),
            8
        );

        let gray = cache.run(&font, 18., false).bitmap(glyph, 0.).unwrap().1;
        let rgb = cache.run(&font, 18., true).bitmap(glyph, 0.).unwrap().1;
        assert!(charge(&rgb) > charge(&gray));
        let mut shard = ByteCache::new();
        let key = Key {
            outline: OutlineKey {
                font: 0,
                glyph: 0,
                ppem: 72,
                hint: true,
            },
            x: 0,
            lcd: false,
        };
        let limit = charge(&gray) + charge(&rgb);
        let rgb_key = Key { lcd: true, ..key };
        shard.insert(key, gray.clone(), charge(&gray), limit);
        shard.insert(rgb_key, rgb.clone(), charge(&rgb), limit);
        assert_eq!(shard.bytes, limit);
        assert!(shard.entries.get(&key).is_some());
        let next_key = Key { x: 1, ..rgb_key };
        shard.insert(next_key, rgb.clone(), charge(&rgb), limit);
        assert!(!shard.entries.contains(&rgb_key));
        assert!(shard.entries.contains(&key));
        assert!(shard.entries.contains(&next_key));
        let oversized = Arc::new(Bitmap {
            coverage: vec![0; limit - charge(&rgb) + rgb.coverage.capacity() + 1],
            left: 0,
            top: 0,
            width: 1,
            height: 1,
            lcd: true,
        });
        let oversized_key = Key { x: 2, ..rgb_key };
        let oversized_cost = charge(&oversized);
        shard.insert(oversized_key, oversized, oversized_cost, limit);
        assert_eq!(shard.bytes, limit);
        assert!(!shard.entries.contains(&oversized_key));
        assert!(shard.entries.contains(&key));
        assert!(shard.entries.contains(&next_key));
    }
}
