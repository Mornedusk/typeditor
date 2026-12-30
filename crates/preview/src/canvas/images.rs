use super::*;
use crate::contracts::{BgraBuffer, RasterKey, TileRect};
pub(super) use crate::layout::UPLOAD_LIMIT;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::time::Duration;

const UPLOAD_CUTOFF: Duration = Duration::from_micros(2500);
pub(super) const RETIRE_BATCH: usize = 32;

/// The image crate is a storage adapter. GPUI consumes *straight BGRA* from
/// its Frame verbatim. The renderer already unpremultiplied and swizzled it.
pub(super) fn into_image(buffer: BgraBuffer) -> Arc<RenderImage> {
    let raw = RgbaImage::from_raw(buffer.width(), buffer.height(), buffer.into_pixels())
        .expect("BgraBuffer validates the tightly packed allocation");
    Arc::new(RenderImage::new([Frame::new(raw)]))
}

pub(super) struct Drawn {
    pub id: BuildId,
    pub sequence: u64,
    pub density: f32,
    pub paper: PaperColorMode,
    pub full: TileRect,
    // Ordered back to front. A lower-resolution placeholder is never a
    // native backing, so it has no keys here.
    pub keys: SmallVec<[RasterKey; 4]>,
    pub inherited: bool,
}

impl Drawn {
    pub fn compatible(&self, density: f32, paper: PaperColorMode, full: TileRect) -> bool {
        self.density == density && self.paper == paper && self.full == full
    }

    pub fn current(&self, id: BuildId, sequence: u64) -> bool {
        !self.inherited && self.id == id && self.sequence == sequence
    }
}

#[derive(Default)]
pub(super) struct Images {
    resident: FxHashMap<RasterKey, Arc<RenderImage>>,
    pub shown: FxHashMap<u32, Drawn>,
    pub superseded: Vec<RasterKey>,
    pub retiring: Vec<RasterKey>,
    pub uploaded: usize,
    pub deferred: bool,
    pub stale: bool,
    pub low: bool,
}

impl Images {
    pub fn clear_frame(&mut self) {
        self.shown.clear();
        self.low = false;
        self.stale = false;
        self.deferred = false;
    }

    pub fn matches(&self, page: u32, id: BuildId, sequence: Option<u64>) -> bool {
        self.shown
            .get(&page)
            .is_some_and(|drawn| sequence.is_some_and(|sequence| drawn.current(id, sequence)))
    }

    pub fn begin(&mut self) {
        self.uploaded = 0;
        self.deferred = false;
        self.stale = false;
        self.low = false;
    }

    /// Budget new image admissions only. Resident pages always paint together,
    /// regardless of when they were last visible or how full this frame is.
    pub fn promote(&mut self, engine: &mut RenderEngine, id: BuildId, epoch: ViewEpoch) {
        let start = Instant::now();
        while self.uploaded == 0 || start.elapsed() < UPLOAD_CUTOFF {
            let Some(ready) = engine.take_ready(UPLOAD_LIMIT - self.uploaded) else {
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
            self.resident.insert(key, into_image(ready.buffer));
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
            if !self.shown.values().any(|page| page.keys.contains(&key)) {
                engine.retire_superseded(key);
            }
        }
        self.drain(engine, limit, |img| {
            cx.drop_image(img, window.as_deref_mut())
        });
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
        let result = window.paint_image(paper, paper, Default::default(), image.clone(), 0, false);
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
