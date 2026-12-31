use super::*;
use crate::contracts::{BgraBuffer, RasterKey, TileRect};
pub(super) use crate::layout::UPLOAD_LIMIT;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::time::Duration;

const UPLOAD_CUTOFF: Duration = Duration::from_millis(2);
pub(super) const RETIRE_BATCH: usize = 4;

/// The image crate is a storage adapter. GPUI consumes *straight BGRA* from
/// its Frame verbatim. The renderer already unpremultiplied and swizzled it.
pub(super) fn into_image(buffer: BgraBuffer) -> Arc<RenderImage> {
    let raw = RgbaImage::from_raw(buffer.width(), buffer.height(), buffer.into_pixels())
        .expect("BgraBuffer validates the tightly packed allocation");
    Arc::new(RenderImage::new([Frame::new(raw)]))
}

impl crate::layout::PixelSource for RenderImage {
    fn bytes(&self) -> &[u8] {
        self.as_bytes(0).unwrap_or_default()
    }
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
    resident: FxHashMap<RasterKey, Arc<RenderImage>>,
    pub shown: FxHashMap<u32, Drawn>,
    // Keys only. The strip never extends the lifetime of a retired image.
    pub strip: FxHashMap<u32, RasterKey>,
    pub superseded: Vec<RasterKey>,
    pub retiring: Vec<RasterKey>,
    cold: FxHashSet<RasterKey>,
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
        self.uploaded = 0;
        self.upload_time = Duration::ZERO;
        self.deferred = false;
        self.low = false;
    }

    /// Budget new image admissions only. Resident pages always paint together,
    /// regardless of when they were last visible or how full this frame is.
    pub fn promote(&mut self, engine: &mut RenderEngine, id: BuildId, epoch: ViewEpoch) {
        while let Some(ready) = engine.promote(UPLOAD_LIMIT - self.uploaded, true) {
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
            let image = into_image(ready.buffer);
            engine.attach_image(key, image.clone());
            self.resident.insert(key, image);
            self.cold.insert(key);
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
        let mut buffers = Vec::new();
        self.drain(engine, limit, |img| {
            cx.drop_image(img.clone(), window.as_deref_mut());
            buffers.push(img);
        });
        if !buffers.is_empty() {
            cx.background_spawn(async move { drop(buffers) }).detach();
        }
    }

    pub fn drain(
        &mut self,
        engine: &mut RenderEngine,
        limit: usize,
        mut release: impl FnMut(Arc<RenderImage>),
    ) {
        for _ in 0..limit {
            let Some(key) = engine.take_retired() else {
                break;
            };
            self.cold.remove(&key);
            self.strip.retain(|_, old| *old != key);
            if let Some(img) = self.resident.remove(&key) {
                release(img);
            }
            self.retiring.push(key);
        }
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
            .as_bytes(0)?
            .get(..4)?
            .try_into()
            .ok()
    }

    pub fn resident(&self, key: RasterKey) -> bool {
        self.resident.contains_key(&key)
    }

    pub fn warm(&self, key: RasterKey) -> bool {
        self.resident(key) && !self.cold.contains(&key)
    }

    pub fn paint(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        engine: &mut RenderEngine,
        window: &mut Window,
    ) -> bool {
        let Some(image) = self.resident.get(&key) else {
            return false;
        };
        // The first paint creates the texture. A single platform call is
        // indivisible, so always admit one and stop between cold uploads.
        let start = if self.cold.contains(&key) {
            if self.upload_time >= UPLOAD_CUTOFF {
                self.deferred = true;
                return false;
            }
            Some(Instant::now())
        } else {
            None
        };
        let result = window.paint_image(paper, paper, Default::default(), image.clone(), 0, false);
        if let Some(start) = start {
            self.upload_time += start.elapsed();
            self.cold.remove(&key);
        }
        if let Err(error) = result {
            tracing::warn!(?key, %error, "preview texture upload failed");
            engine.evict(key);
            return false;
        }
        true
    }
}

impl PreviewCanvas {
    /// Atlas handles are GPUI-owned. Unregister one batch now, then yield
    /// between batches on the app executor even if the view is removed.
    /// CPU pixel storage is released off-thread. No worker polling or
    /// animation callbacks are needed once the pane is gone.
    pub(super) fn retire_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut buffers = Vec::with_capacity(self.images.resident.len());
        self.images.drain(&mut self.engine, usize::MAX, |img| {
            buffers.push(img);
        });
        if buffers.is_empty() {
            return;
        }
        for image in buffers.iter().take(RETIRE_BATCH) {
            cx.drop_image(image.clone(), Some(window));
        }
        if buffers.len() <= RETIRE_BATCH {
            cx.background_spawn(async move { drop(buffers) }).detach();
            return;
        }
        // If the entity is reused, these charges are acknowledged only after
        // the last batch and a real paint boundary, just like live evictions.
        let keys = std::mem::take(&mut self.images.retiring);
        cx.spawn(async move |view, cx| {
            for chunk in buffers.chunks(RETIRE_BATCH).skip(1) {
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
