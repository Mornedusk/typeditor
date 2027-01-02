use super::*;
use crate::contracts::{BgraBuffer, RasterKey, TileRect};
use crate::layout::{PixelSource, UPLOAD_LIMIT, overlaps, scaled_rect, uncovered};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::{ops::Range, time::Duration};

pub(super) const UPLOAD_CUTOFF: Duration = Duration::from_micros(1200);
const PROMOTE_LIMIT: usize = 8 << 20;
const BAND_BYTES: usize = 2 << 20;
const BAND_ROWS: u32 = 512;
pub(super) const RETIRE_BATCH: usize = 4;

/// The image crate is a storage adapter. GPUI consumes *straight BGRA* from
/// its Frame verbatim. The renderer already unpremultiplied and swizzled it.
pub(super) fn into_image(buffer: BgraBuffer) -> Arc<RenderImage> {
    let raw = RgbaImage::from_raw(buffer.width(), buffer.height(), buffer.into_pixels())
        .expect("BgraBuffer validates the tightly packed allocation");
    Arc::new(RenderImage::new([Frame::new(raw)]))
}

/// The cache borrows the same immutable frames that GPUI uploads. Keep
/// paint timestamps separate so thumbnail workers never lock the canvas.
pub(super) struct Bands {
    rows: u32,
    images: SmallVec<[Arc<RenderImage>; 8]>,
}

impl PixelSource for Bands {
    fn byte_len(&self) -> usize {
        self.images
            .iter()
            .map(|image| image.as_bytes(0).expect("one BGRA frame").len())
            .sum()
    }

    fn row(&self, y: usize, stride: usize) -> Option<&[u8]> {
        let rows = self.rows as usize;
        self.images
            .get(y / rows)?
            .as_bytes(0)?
            .row(y % rows, stride)
    }
}

struct Resident {
    source: Arc<Bands>,
    last_paint: SmallVec<[Option<u64>; 8]>,
}

impl Resident {
    fn new(buffer: BgraBuffer) -> Self {
        let height = buffer.height();
        let (rows, images): (_, SmallVec<[_; 8]>) = if buffer.pixels().len() <= BAND_BYTES {
            (height, smallvec::smallvec![into_image(buffer)])
        } else {
            // Balance strips to avoid a subpixel final band in the thumbnail strip.
            let width = buffer.width();
            let stride = width as usize * 4;
            let max_rows = BAND_ROWS.min((BAND_BYTES / stride) as u32);
            let rows = height.div_ceil(height.div_ceil(max_rows));
            let images = buffer
                .pixels()
                .chunks(rows as usize * stride)
                .map(|bytes| {
                    let height = (bytes.len() / stride) as u32;
                    into_image(
                        BgraBuffer::new(width, height, bytes.to_vec())
                            .expect("each band contains complete BGRA rows"),
                    )
                })
                .collect();
            drop(buffer);
            (rows, images)
        };
        Self {
            last_paint: smallvec::smallvec![None; images.len()],
            source: Arc::new(Bands { rows, images }),
        }
    }

    fn warm(&self, i: usize, frame: u64) -> bool {
        // GPUI may evict inactive atlas entries without notifying us.
        self.last_paint[i].is_some_and(|last| frame.wrapping_sub(last) <= 1)
    }
}

#[derive(Default)]
pub(super) struct Retired {
    pub textures: Vec<Arc<RenderImage>>,
}

/// A successful draw in device pixels, after applying any missing-tile mask.
/// Native raster keys include density. The underlying visual digest does not.
pub(super) struct Coverage {
    pub rect: TileRect,
    pub raster: [u8; 32],
    pub visual: [u8; 32],
}

pub(super) struct Drawn {
    // Publication that requested the frame. Retained pixels may predate it.
    pub id: BuildId,
    pub sequence: u64,
    pub density: f32,

    pub paper: PaperColorMode,
    pub full: TileRect,
    // Ordered back to front. Preserve each inherited tile's original
    // coordinate space so repeated resize samples never accumulate rounding.
    pub scaled: SmallVec<[(RasterKey, TileRect); 2]>,
    pub keys: SmallVec<[RasterKey; 4]>,
    pub coverage: SmallVec<[Coverage; 4]>,
    pub inherited: bool,
}

impl Drawn {
    pub fn visual_at(&self, x: f64, y: f64) -> Option<[u8; 32]> {
        self.coverage.iter().rev().find_map(|layer| {
            let r = layer.rect;
            ((f64::from(r.x)..f64::from(r.x + r.width)).contains(&x)
                && (f64::from(r.y)..f64::from(r.y + r.height)).contains(&y))
            .then_some(layer.visual)
        })
    }

    pub fn compatible(&self, density: f32, paper: PaperColorMode, full: TileRect) -> bool {
        if self.paper != paper || density == self.density {
            return self.paper == paper && self.full == full;
        }
        let ratio = density / self.density;
        let matches =
            |a: u32, b: u32| (a as f32 * ratio - b as f32).abs() <= (ratio + 1.) * 0.5 + 0.01;
        matches(self.full.width, full.width) && matches(self.full.height, full.height)
    }

    pub fn source(&self, key: RasterKey) -> TileRect {
        self.scaled
            .iter()
            .find_map(|&(k, full)| (k == key).then_some(full))
            .unwrap_or(self.full)
    }
}

#[derive(Default)]
pub(super) struct Images {
    resident: FxHashMap<RasterKey, Resident>,
    shown: FxHashMap<u32, Drawn>,
    // Keys only. The strip never extends the lifetime of a retired image.
    strip: FxHashMap<u32, RasterKey>,
    superseded: Vec<RasterKey>,
    retiring: Vec<RasterKey>,
    frame: u64,
    upload_time: Duration,
    uploaded: usize,
    deferred: bool,
    low: bool,
}

impl Images {
    pub fn clear_frame(&mut self) {
        self.shown.clear();
        self.clear_thumbnails();
        self.low = false;
        self.deferred = false;
    }

    pub fn has_shown(&self) -> bool {
        !self.shown.is_empty()
    }

    pub fn page_draw(&self, page: u32) -> Option<&Drawn> {
        self.shown.get(&page)
    }

    pub fn take_page_draw(&mut self, page: u32) -> Option<Drawn> {
        self.shown.remove(&page)
    }

    pub fn record_page_draw(&mut self, page: u32, drawn: Drawn) {
        if !drawn.keys.is_empty() {
            self.shown.insert(page, drawn);
        }
    }

    /// Pin compatible backing intersecting the viewport before pump can admit
    /// work for the new publication.
    pub fn retain_shown(
        &mut self,
        engine: &mut RenderEngine,
        nav: &Navigation,
        visible: &Range<usize>,
        origin: (f64, f64),
        paper: PaperColorMode,
        interactive: bool,
    ) {
        let mut held = SmallVec::new();
        let resident = &self.resident;
        let frame = self.frame;
        let view = nav.view;
        let scale = nav.scale;
        let density = (view.scale() * scale) as f32;
        self.shown.retain(|&page, drawn| {
            let index = page as usize - 1;
            if !visible.contains(&index) {
                return false;
            }
            let Some(device) = nav.layout.device_page(index, view, scale, origin) else {
                return false;
            };
            if !drawn.compatible(density, paper, device.full) {
                return false;
            }
            let Some(region) = device.intersection(view, scale) else {
                return false;
            };
            let mut kept = SmallVec::new();
            let mut missing = SmallVec::new();
            if interactive {
                missing.push(region);
            }
            for &key in &drawn.keys {
                let rect = scaled_rect(key.tile_rect, drawn.source(key), device.full);
                if !overlaps(rect, region) || engine.is_thumbnail(key) || !engine.pin(key) {
                    continue;
                }
                kept.push(key);
                if resident
                    .get(&key)
                    .is_some_and(|image| (0..image.last_paint.len()).all(|i| image.warm(i, frame)))
                {
                    for i in (0..missing.len()).rev() {
                        let part = missing[i];
                        if let Some(clip) = viewport::tile_intersection(part, rect) {
                            missing.swap_remove(i);
                            uncovered(part, clip, &mut missing);
                        }
                    }
                }
            }
            if interactive && missing.is_empty() {
                held.push(page);
            }
            drawn.keys = kept;
            !drawn.keys.is_empty()
        });
        engine.hold_shown(held);
    }

    pub fn mark_superseded(&mut self, keys: impl IntoIterator<Item = RasterKey>) {
        self.superseded.extend(keys);
    }

    pub fn thumbnail(&self, page: u32) -> Option<RasterKey> {
        self.strip.get(&page).copied()
    }

    pub fn take_thumbnail(&mut self, page: u32) -> Option<RasterKey> {
        self.strip.remove(&page)
    }

    pub fn record_thumbnail(
        &mut self,
        page: u32,
        previous: Option<RasterKey>,
        key: RasterKey,
        engine: &RenderEngine,
    ) {
        self.strip.insert(page, key);
        if let Some(old) = previous
            && old != key
            && engine.is_thumbnail(old)
        {
            self.mark_superseded([old]);
        }
    }

    pub fn retain_thumbnails(&mut self, pages: usize) {
        self.strip.retain(|&page, _| page as usize <= pages);
    }

    pub fn clear_thumbnails(&mut self) {
        self.strip.clear();
    }

    pub fn uploaded(&self) -> usize {
        self.uploaded
    }

    pub fn deferred(&self) -> bool {
        self.deferred
    }

    pub fn low(&self) -> bool {
        self.low
    }

    pub fn mark_low(&mut self) {
        self.low = true;
    }

    #[cfg(test)]
    pub fn retiring(&self) -> &[RasterKey] {
        &self.retiring
    }

    #[cfg(test)]
    pub fn thumbnail_pages(&self) -> impl Iterator<Item = u32> + '_ {
        self.strip.keys().copied()
    }

    #[cfg(test)]
    pub fn matches(&self, page: u32, id: BuildId, sequence: Option<u64>) -> bool {
        self.shown.get(&page).is_some_and(|drawn| {
            !drawn.inherited && drawn.id == id && Some(drawn.sequence) == sequence
        })
    }

    pub fn begin(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.uploaded = 0;
        self.upload_time = Duration::ZERO;
        self.deferred = false;
        self.low = false;
    }

    /// Budget CPU admissions separately from timed atlas uploads. Each
    /// large raster is split once, before attaching the resident source.
    pub fn promote(&mut self, engine: &mut RenderEngine, id: BuildId, epoch: ViewEpoch) {
        while self.uploaded < PROMOTE_LIMIT {
            // A single valid raster can exceed the frame admission budget.
            let remaining = if self.uploaded == 0 {
                UPLOAD_LIMIT
            } else {
                PROMOTE_LIMIT - self.uploaded
            };
            let Some(ready) = engine.promote(remaining, true) else {
                break;
            };
            let key = ready.key;
            if ready.build_id != id
                || ready.view_epoch != epoch
                || ready.buffer.width() != key.tile_rect.width
                || ready.buffer.height() != key.tile_rect.height
            {
                engine.evict(key);
                continue;
            }
            self.uploaded += ready.buffer.pixels().len();
            let image = Resident::new(ready.buffer);
            engine.attach_image(key, image.source.clone());
            self.resident.insert(key, image);
        }
        self.deferred = engine.has_ready();
    }

    pub fn retire(
        &mut self,
        engine: &mut RenderEngine,
        mut window: Option<&mut Window>,
        cx: &mut App,
        limit: usize,
    ) {
        // The same raster can back multiple page numbers, including pages
        // still waiting for their own replacements. Resolve ownership only
        // after all pages have finished painting.
        for key in self.superseded.drain(..) {
            if !self.shown.values().any(|page| page.keys.contains(&key))
                && !self.strip.values().any(|&k| k == key)
            {
                engine.retire_superseded(key);
            }
        }
        let buffers = self.drain(engine, limit);
        for img in &buffers.textures {
            cx.drop_image(img.clone(), window.as_deref_mut());
        }
        if !buffers.textures.is_empty() {
            // Keep the buffers alive until active window updates process their atlas drops.
            cx.defer(move |cx| {
                cx.background_spawn(async move { drop(buffers) }).detach();
            });
        }
    }

    pub fn drain(&mut self, engine: &mut RenderEngine, limit: usize) -> Retired {
        let mut buffers = Retired::default();
        for _ in 0..limit {
            let Some(key) = engine.take_retired() else {
                break;
            };
            self.strip.retain(|_, old| *old != key);
            if let Some(img) = self.resident.remove(&key) {
                buffers.textures.extend(img.source.images.iter().cloned());
            }
            self.retiring.push(key);
        }
        buffers
    }

    #[cfg(test)]
    pub(super) fn source(&self, key: RasterKey) -> &Arc<Bands> {
        &self.resident[&key].source
    }

    #[cfg(test)]
    pub(super) fn textures(&self, key: RasterKey) -> Vec<Arc<RenderImage>> {
        let image = &self.resident[&key];
        image
            .source
            .images
            .iter()
            .zip(&image.last_paint)
            .filter_map(|(texture, painted)| painted.map(|_| texture.clone()))
            .collect()
    }

    #[cfg(test)]
    pub(super) fn shown_pixel(&self, page: u32) -> Option<[u8; 4]> {
        let key = *self.shown.get(&page)?.keys.first()?;
        self.pixel(key)
    }

    #[cfg(test)]
    pub(super) fn pixel(&self, key: RasterKey) -> Option<[u8; 4]> {
        self.resident
            .get(&key)?
            .source
            .row(0, key.tile_rect.width as usize * 4)?
            .get(..4)?
            .try_into()
            .ok()
    }

    pub fn resident(&self, key: RasterKey) -> bool {
        self.resident.contains_key(&key)
    }

    pub fn warm(&self, key: RasterKey) -> bool {
        self.resident
            .get(&key)
            .is_some_and(|image| (0..image.last_paint.len()).all(|i| image.warm(i, self.frame)))
    }

    pub fn paint(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        engine: &mut RenderEngine,
        window: &mut Window,
    ) -> bool {
        self.paint_bands(
            key,
            paper,
            window.scale_factor(),
            window.content_mask().bounds,
            Instant::now,
            |bounds, image| {
                if let Err(error) =
                    window.paint_image(bounds, bounds, Default::default(), image, 0, false)
                {
                    tracing::warn!(?key, %error, "preview texture upload failed");
                    engine.evict(key);
                    return false;
                }
                true
            },
        )
    }

    pub(super) fn paint_bands(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        scale: f32,
        clip: Bounds<Pixels>,
        mut now: impl FnMut() -> Instant,
        mut draw: impl FnMut(Bounds<Pixels>, Arc<RenderImage>) -> bool,
    ) -> bool {
        let Some(image) = self.resident.get_mut(&key) else {
            return false;
        };
        let height = key.tile_rect.height;
        let rows = image.source.rows;
        let count = image.source.images.len();
        let range = |i: usize| {
            let y = i as u32 * rows;
            y..(y + rows).min(height)
        };
        let bounds = |i| {
            if count == 1 {
                paper
            } else {
                viewport::band_bounds(paper, scale, height, range(i))
            }
        };
        // A jump to the foot of a cold page must not wait for its header.
        let first = (0..count)
            .find(|&i| bounds(i).bottom() > clip.top())
            .unwrap_or(0);
        let mut complete = true;
        for i in (first..count).chain(0..first) {
            let cold = !image.warm(i, self.frame);
            if cold && self.upload_time >= UPLOAD_CUTOFF {
                self.deferred = true;
                complete = false;
                // Other bands may already be warm and must still paint.
                continue;
            }
            let start = cold.then(&mut now);
            let success = draw(bounds(i), image.source.images[i].clone());
            if let Some(start) = start {
                self.upload_time += now() - start;
            }
            if !success {
                return false;
            }
            image.last_paint[i] = Some(self.frame);
        }
        complete
    }
}

impl PreviewCanvas {
    /// Atlas handles are GPUI-owned. Unregister one batch now, then yield
    /// between batches on the app executor even if the view is removed.
    /// CPU pixel storage is released off-thread. No worker polling or
    /// animation callbacks are needed once the pane is gone.
    pub(super) fn retire_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let buffers = self.images.drain(&mut self.engine, usize::MAX);
        if buffers.textures.is_empty() {
            return;
        }
        for image in buffers.textures.iter().take(RETIRE_BATCH) {
            cx.drop_image(image.clone(), Some(window));
        }
        if buffers.textures.len() <= RETIRE_BATCH {
            cx.background_spawn(async move { drop(buffers) }).detach();
            return;
        }
        // If the entity is reused, these charges are acknowledged only after
        // the last batch and a real paint boundary, just like live evictions.
        let keys = std::mem::take(&mut self.images.retiring);
        cx.spawn(async move |view, cx| {
            for chunk in buffers.textures.chunks(RETIRE_BATCH).skip(1) {
                cx.background_executor()
                    .timer(Duration::from_millis(1))
                    .await;
                cx.update(|cx| {
                    for image in chunk {
                        cx.drop_image(image.clone(), None);
                    }
                });
            }
            cx.background_spawn(async move { drop(buffers) }).detach();
            let _ = view.update(cx, |this, cx| {
                this.images.retiring.extend(keys);
                if this.book.is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn after_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.images.retiring.is_empty() {
            return;
        }
        let retiring = std::mem::take(&mut self.images.retiring);
        cx.on_next_frame(window, move |this, _, cx| {
            for key in retiring {
                this.engine.ack_retired(key);
            }
            if this.book.is_some() {
                cx.notify();
            }
        });
    }
}
