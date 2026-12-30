use super::*;
use crate::contracts::{BgraBuffer, RasterKey};
use crate::layout::MAX_RASTER_BYTES;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rustc_hash::{FxHashMap, FxHashSet};
use std::time::Duration;

pub(super) const UPLOAD_LIMIT: usize = 2 * 1024 * 1024;
const UPLOAD_CUTOFF: Duration = Duration::from_micros(600);
pub(super) const RETIRE_BATCH: usize = 32;

// Whole pages are indivisible. Admit one at the raster ceiling, then
// admit only what still fits in the normal frame allowance.
fn remaining_bytes(used: usize) -> usize {
    if used == 0 {
        MAX_RASTER_BYTES
    } else {
        UPLOAD_LIMIT.saturating_sub(used)
    }
}

/// The image crate is a storage adapter. GPUI consumes *straight BGRA* from
/// its Frame verbatim. The renderer already unpremultiplied and swizzled it.
pub(super) fn into_image(buffer: BgraBuffer) -> Arc<RenderImage> {
    let raw = RgbaImage::from_raw(buffer.width(), buffer.height(), buffer.into_pixels())
        .expect("BgraBuffer validates the tightly packed allocation");
    Arc::new(RenderImage::new([Frame::new(raw)]))
}

#[derive(Clone, Copy)]
pub(super) struct Drawn {
    pub id: BuildId,
    pub sequence: u64,
    // A tile is never a scalable backing for the whole page.
    pub key: Option<RasterKey>,
    pub low: bool,
}

#[derive(Default)]
pub(super) struct Images {
    resident: FxHashMap<RasterKey, Arc<RenderImage>>,
    painted: FxHashSet<RasterKey>,
    previous: FxHashSet<RasterKey>,
    pub shown: FxHashMap<u32, Drawn>,
    pub retiring: Vec<RasterKey>,
    pub uploaded: usize,
    upload_time: Duration,
    pub deferred: bool,
    pub stale: bool,
    pub low: bool,
}

impl Images {
    pub fn clear_frame(&mut self) {
        self.painted.clear();
        self.previous.clear();
        self.shown.clear();
        self.low = false;
        self.stale = false;
        self.deferred = false;
    }

    pub fn matches(&self, page: u32, id: BuildId, sequence: Option<u64>) -> bool {
        self.shown
            .get(&page)
            .is_some_and(|drawn| drawn.id == id && Some(drawn.sequence) == sequence)
    }

    pub fn begin(&mut self) {
        std::mem::swap(&mut self.painted, &mut self.previous);
        self.painted.clear();
        self.uploaded = 0;
        self.upload_time = Duration::ZERO;
        self.deferred = false;
        self.stale = false;
        self.low = false;
    }

    /// This transfer involves no atlas work. Keep foreground promotion bounded
    /// separately so prefetched pages don't consume the actual paint allowance.
    pub fn promote(&mut self, engine: &mut RenderEngine, id: BuildId, epoch: ViewEpoch) {
        let mut promoted = 0;
        for _ in 0..8 {
            let Some(ready) = engine.take_ready(remaining_bytes(promoted)) else {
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
            promoted += ready.buffer.pixels().len();
            self.resident.insert(key, into_image(ready.buffer));
            if promoted >= UPLOAD_LIMIT {
                break;
            }
        }
    }

    pub fn retire(
        &mut self,
        engine: &mut RenderEngine,
        mut window: Option<&mut Window>,
        cx: &mut App,
        limit: usize,
    ) {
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

    /// Atlas eviction of inactive sprites is opaque in GPUI. Count every
    /// non-consecutive draw as a potential upload, including a CPU cache hit.
    pub fn charge(&mut self, key: RasterKey) -> bool {
        if self.previous.contains(&key) || self.painted.contains(&key) {
            return true;
        }
        let Some(bytes) = key.tile_rect.byte_len() else {
            return false;
        };
        if bytes > remaining_bytes(self.uploaded)
            || (self.uploaded != 0 && self.upload_time >= UPLOAD_CUTOFF)
        {
            self.deferred = true;
            return false;
        }
        self.uploaded += bytes;
        true
    }

    #[cfg(test)]
    pub(super) fn shown_pixel(&self, page: u32) -> Option<[u8; 4]> {
        let key = self.shown.get(&page)?.key?;
        self.resident
            .get(&key)?
            .as_bytes(0)?
            .get(..4)?
            .try_into()
            .ok()
    }

    pub fn warm(&self, key: RasterKey) -> bool {
        self.previous.contains(&key) && self.resident.contains_key(&key)
    }

    pub fn paint(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        backing: Option<gpui::Hsla>,
        engine: &mut RenderEngine,
        window: &mut Window,
    ) -> bool {
        let before = self.uploaded;
        if !self.charge(key) {
            return false;
        }
        let Some(image) = self.resident.get(&key) else {
            return false;
        };
        // Transparent native tiles replace their backing instead of
        // compositing the same glyphs twice at two different densities.
        if let Some(color) = backing {
            window.paint_quad(gpui::fill(paper, color));
        }
        // No clock reads for warm draws. paint_image is synchronous and
        // cannot be interrupted, so elapsed time gates the next admission.
        let start = (before != self.uploaded).then(Instant::now);
        let result = window.paint_image(paper, paper, Default::default(), image.clone(), 0, false);
        if let Some(start) = start {
            self.upload_time += start.elapsed();
        }
        if let Err(error) = result {
            tracing::warn!(?key, %error, "preview texture upload failed");
            engine.evict(key);
            return false;
        }
        self.painted.insert(key);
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::TileRect;

    #[test]
    fn cutoff_defers_cold_and_returning_draws_but_keeps_warm_images() {
        let mut images = Images::default();
        let page = RasterKey {
            page_digest: [1; 32],
            dpi_bucket: 0,
            tile_rect: TileRect {
                x: 0,
                y: 0,
                width: 512,
                height: 512,
            },
        };
        let thumbnail = RasterKey {
            page_digest: [2; 32],
            dpi_bucket: -8,
            tile_rect: TileRect {
                x: 0,
                y: 0,
                width: 80,
                height: 160,
            },
        };
        images.painted.insert(page);
        images.begin();
        images.upload_time = Duration::from_nanos(599_999);
        assert!(images.charge(thumbnail));
        images.painted.insert(thumbnail);
        images.upload_time += Duration::from_nanos(1);
        assert!(images.charge(page));
        assert!(images.charge(thumbnail));
        assert!(!images.charge(RasterKey {
            page_digest: [3; 32],
            ..page
        }));
        assert_eq!(images.uploaded, 80 * 160 * 4);
        // Page was absent from the most recent frame, so it can require
        // reupload even when the CPU cache still owns a handle.
        images.begin();
        assert!(images.charge(RasterKey {
            page_digest: [4; 32],
            ..thumbnail
        }));
        images.upload_time = UPLOAD_CUTOFF;
        assert!(!images.charge(page));
        assert!(images.charge(thumbnail));
        assert!(images.deferred);
        images.begin();
        assert!(images.charge(page));
        assert!(images.charge(thumbnail));
        assert_eq!(images.uploaded, 512 * 512 * 4 + 80 * 160 * 4);
    }
}
