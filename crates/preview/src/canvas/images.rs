use super::*;
use crate::contracts::{BgraBuffer, RasterKey, TileRect};
use crate::layout::{PixelSource, UPLOAD_LIMIT};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::time::Duration;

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

impl PixelSource for RenderImage {
    fn bytes(&self) -> &[u8] {
        self.as_bytes(0).unwrap_or_default()
    }
}

struct Band {
    image: Option<Arc<RenderImage>>,
    last_paint: Option<u64>,
}

struct Resident {
    // The thumbnail worker borrows this allocation via the cache's weak
    // reference. A small raster shares it with its only GPUI image.
    source: Arc<dyn PixelSource>,
    rows: u32,
    bands: SmallVec<[Band; 8]>,
}

impl Resident {
    fn new(buffer: BgraBuffer) -> Self {
        let height = buffer.height();
        if buffer.pixels().len() <= BAND_BYTES {
            let image = into_image(buffer);
            return Self {
                source: image.clone(),
                rows: height,
                bands: smallvec::smallvec![Band {
                    image: Some(image),
                    last_paint: None
                }],
            };
        }
        // A row is at most 4096 BGRA pixels. Bound the copy and the
        // indivisible texture upload even for wide landscape pages.
        let max_rows = BAND_ROWS.min((BAND_BYTES / (buffer.width() as usize * 4)) as u32);
        // Balance the strips so a tiny trailing fragment cannot round to
        // zero rows when the same image backs the thumbnail strip.
        let count = height.div_ceil(max_rows);
        Self {
            source: buffer.shared_pixels().clone(),
            rows: height.div_ceil(count),
            bands: (0..count)
                .map(|_| Band {
                    image: None,
                    last_paint: None,
                })
                .collect(),
        }
    }
}

impl Band {
    fn warm(&self, frame: u64) -> bool {
        // GPUI may evict inactive atlas entries without notifying us.
        self.last_paint
            .is_some_and(|last| frame.wrapping_sub(last) <= 1)
    }
}

#[derive(Default)]
pub(super) struct Retired {
    pub textures: Vec<Arc<RenderImage>>,
    sources: Vec<Arc<dyn PixelSource>>,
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
    pub shown: FxHashMap<u32, Drawn>,
    // Keys only. The strip never extends the lifetime of a retired image.
    pub strip: FxHashMap<u32, RasterKey>,
    pub superseded: Vec<RasterKey>,
    pub retiring: Vec<RasterKey>,
    frame: u64,
    upload_time: Duration,
    pub uploaded: usize,
    pub deferred: bool,
    pub low: bool,
}

impl Images {
    pub fn clear_frame(&mut self) {
        self.shown.clear();
        self.strip.clear();
        self.low = false;
        self.deferred = false;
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

    /// Budget CPU admissions separately from timed atlas uploads. Promotion
    /// retains a large contiguous allocation without copying its pixels.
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
        if !buffers.sources.is_empty() {
            cx.background_spawn(async move { drop(buffers) }).detach();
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
                buffers.sources.push(img.source);
                buffers
                    .textures
                    .extend(img.bands.into_iter().filter_map(|band| band.image));
            }
            self.retiring.push(key);
        }
        buffers
    }

    #[cfg(test)]
    pub(super) fn source(&self, key: RasterKey) -> &Arc<dyn PixelSource> {
        &self.resident[&key].source
    }

    #[cfg(test)]
    pub(super) fn textures(&self, key: RasterKey) -> Vec<Arc<RenderImage>> {
        self.resident[&key]
            .bands
            .iter()
            .filter_map(|b| b.image.clone())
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
            .bytes()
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
            .is_some_and(|image| image.bands.iter().all(|b| b.warm(self.frame)))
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
        let TileRect { width, height, .. } = key.tile_rect;
        let rows = image.rows;
        let count = image.bands.len();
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
            let band = &mut image.bands[i];
            let cold = !band.warm(self.frame);
            if cold && self.upload_time >= UPLOAD_CUTOFF {
                self.deferred = true;
                complete = false;
                // Other bands may already be warm and must still paint.
                continue;
            }
            let start = cold.then(&mut now);
            let texture = band.image.get_or_insert_with(|| {
                let span = range(i);
                let stride = width as usize * 4;
                let bytes =
                    &image.source.bytes()[span.start as usize * stride..span.end as usize * stride];
                into_image(
                    BgraBuffer::new(width, span.end - span.start, bytes.to_vec())
                        .expect("a band contains exactly its packed BGRA rows"),
                )
            });
            let success = draw(bounds(i), texture.clone());
            if let Some(start) = start {
                self.upload_time += now() - start;
            }
            if !success {
                return false;
            }
            band.last_paint = Some(self.frame);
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
        if buffers.sources.is_empty() {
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
