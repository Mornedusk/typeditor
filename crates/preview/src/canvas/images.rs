use super::*;
use crate::contracts::{BgraBuffer, RasterKey, TileRect};
use crate::layout::{PixelSource, UPLOAD_LIMIT, overlaps, scaled_rect};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::{collections::VecDeque, ops::Range, time::Duration};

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

impl Retired {
    fn unregister(self, mut window: Option<&mut Window>, cx: &mut App) {
        if self.textures.is_empty() {
            return;
        }
        for image in &self.textures {
            cx.drop_image(image.clone(), window.as_deref_mut());
        }
        cx.defer(move |cx| {
            cx.background_spawn(async move { drop(self) }).detach();
        });
    }
}

enum BandClip {
    Stage(Bounds<Pixels>),
    Visible(Bounds<Pixels>),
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
    detached_textures: VecDeque<Arc<RenderImage>>,
    frame: u64,
    upload_time: Duration,
    uploaded: usize,
    peer_uploaded: usize,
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
    ) {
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
            for &key in &drawn.keys {
                let rect = scaled_rect(key.tile_rect, drawn.source(key), device.full);
                if overlaps(rect, region) && !engine.is_thumbnail(key) && engine.pin(key) {
                    kept.push(key);
                }
            }
            drawn.keys = kept;
            !drawn.keys.is_empty()
        });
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
        self.deferred || !self.detached_textures.is_empty()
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
        self.peer_uploaded = 0;
        self.upload_time = Duration::ZERO;
        self.deferred = false;
        self.low = false;
    }

    /// Account for admissions already made by the peer in this frame.
    pub fn share_frame_budget(&mut self, previous: &Images) {
        self.peer_uploaded = previous.uploaded();
    }

    /// Hand off the cumulative cold-upload time before switching draw sides.
    pub fn share_upload_time(&mut self, previous: &Images) {
        self.upload_time = self.upload_time.max(previous.upload_time);
    }

    /// Budget CPU admissions separately from timed atlas uploads. Each
    /// large raster is split once, before attaching the resident source.
    pub fn promote(&mut self, engine: &mut RenderEngine, id: BuildId, epoch: ViewEpoch) {
        loop {
            let used = self.uploaded + self.peer_uploaded;
            if used >= PROMOTE_LIMIT {
                break;
            }
            // A single valid raster can exceed the frame admission budget.
            let remaining = if used == 0 {
                UPLOAD_LIMIT
            } else {
                PROMOTE_LIMIT - used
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

    /// Converge on the comparison's per-side target as pages leave the viewport.
    pub fn trim_visual(&mut self, engine: &mut RenderEngine, share_mib: usize) {
        let target = share_mib.saturating_mul(1 << 20);
        let mut resident = engine.stats().resident_effective;
        if resident <= target {
            return;
        }
        let mut retired = 0;
        for (&key, image) in &self.resident {
            if (0..image.last_paint.len()).any(|i| image.warm(i, self.frame)) {
                continue;
            }
            engine.retire_superseded(key);
            let remaining = engine.stats().resident_effective;
            retired += usize::from(remaining < resident);
            resident = remaining;
            if resident <= target || retired == RETIRE_BATCH {
                break;
            }
        }
    }

    pub fn retire(
        &mut self,
        engine: &mut RenderEngine,
        window: Option<&mut Window>,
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
        self.drain(engine, limit).unregister(window, cx);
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
        let detached = limit.min(self.detached_textures.len());
        buffers
            .textures
            .extend(self.detached_textures.drain(..detached));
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
        let clip = BandClip::Stage(window.content_mask().bounds);
        self.paint_with_clip(key, paper, engine, window, clip)
    }

    /// Draw only bands that contribute to the active content mask.
    pub fn paint_clipped(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        engine: &mut RenderEngine,
        window: &mut Window,
    ) -> bool {
        let clip = BandClip::Visible(window.content_mask().bounds);
        self.paint_with_clip(key, paper, engine, window, clip)
    }

    fn paint_with_clip(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        engine: &mut RenderEngine,
        window: &mut Window,
        clip: BandClip,
    ) -> bool {
        self.draw_bands(
            key,
            paper,
            window.scale_factor(),
            clip,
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

    #[cfg(test)]
    pub(super) fn paint_bands(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        scale: f32,
        clip: Bounds<Pixels>,
        now: impl FnMut() -> Instant,
        draw: impl FnMut(Bounds<Pixels>, Arc<RenderImage>) -> bool,
    ) -> bool {
        self.draw_bands(key, paper, scale, BandClip::Stage(clip), now, draw)
    }

    fn draw_bands(
        &mut self,
        key: RasterKey,
        paper: Bounds<Pixels>,
        scale: f32,
        clip: BandClip,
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
        let (clip, visible_only) = match clip {
            BandClip::Stage(clip) => (clip, false),
            BandClip::Visible(clip) => (clip, true),
        };
        if visible_only && paper.intersect(&clip).is_empty() {
            return true;
        }
        // A jump to the foot of a cold page must not wait for its header.
        let first = (0..count).find(|&i| bounds(i).bottom() > clip.top());
        let first = first.unwrap_or(if visible_only { count } else { 0 });
        let wrap = if visible_only { 0 } else { first };
        let mut complete = true;
        for i in (first..count).chain(0..wrap) {
            let bounds = bounds(i);
            if visible_only {
                if bounds.top() >= clip.bottom() {
                    break;
                }
                if bounds.intersect(&clip).is_empty() {
                    continue;
                }
            }
            let cold = !image.warm(i, self.frame);
            if cold && self.upload_time >= UPLOAD_CUTOFF {
                self.deferred = true;
                complete = false;
                // Other bands may already be warm and must still paint.
                continue;
            }
            let start = cold.then(&mut now);
            let success = draw(bounds, image.source.images[i].clone());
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
    /// Call after clearing both publications, before recycling the comparison.
    pub(super) fn retire_visual_images(
        &mut self,
        visual: &mut visual::VisualDiff,
        mut window: Option<&mut Window>,
        cx: Option<&mut App>,
    ) {
        let before = visual
            .before_images
            .drain(&mut visual.before_engine, usize::MAX);
        if let Some(cx) = cx {
            self.images
                .retire(&mut self.engine, window.as_deref_mut(), cx, usize::MAX);
            before.unregister(window, cx);
        } else {
            // The live retire path drains the primary engine's own keys. Only
            // the detached engine's texture handles need a new owner now.
            self.images.detached_textures.extend(before.textures);
        }
    }

    pub(super) fn after_visual_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(visual) = self.visual.as_mut() else {
            return;
        };
        if visual.before_images.retiring.is_empty() {
            return;
        }
        let serial = visual.serial;
        let retiring = std::mem::take(&mut visual.before_images.retiring);
        cx.on_next_frame(window, move |this, _, cx| {
            if let Some(visual) = this
                .visual
                .as_mut()
                .filter(|visual| visual.serial == serial)
            {
                for key in retiring {
                    visual.before_engine.ack_retired(key);
                }
                cx.notify();
            }
        });
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn banded_images() -> (Images, RasterKey) {
        let key = RasterKey {
            page_digest: [0; 32],
            dpi_bucket: 0,
            tile_rect: TileRect {
                x: 0,
                y: 0,
                width: 1,
                height: 6,
            },
        };
        let bands = (0..3)
            .map(|_| into_image(BgraBuffer::new(1, 2, vec![0; 8]).unwrap()))
            .collect();
        let mut images = Images::default();
        images.resident.insert(
            key,
            Resident {
                source: Arc::new(Bands {
                    rows: 2,
                    images: bands,
                }),
                last_paint: smallvec::smallvec![None; 3],
            },
        );
        images.begin();
        (images, key)
    }

    #[test]
    fn clipped_draw_skips_bands_on_both_sides_of_the_mask() {
        let (mut images, key) = banded_images();
        let paper = Bounds::new(point(px(0.), px(0.)), size(px(10.), px(60.)));
        let clip = Bounds::new(point(px(0.), px(20.)), size(px(10.), px(20.)));
        let start = Instant::now();
        let mut time = start;
        let mut drawn = Vec::new();
        assert!(images.draw_bands(
            key,
            paper,
            1.,
            BandClip::Visible(clip),
            || {
                time += UPLOAD_CUTOFF;
                time
            },
            |bounds, _| {
                drawn.push(bounds);
                true
            }
        ));
        assert_eq!(drawn, [clip]);
        assert_eq!(time - start, 2 * UPLOAD_CUTOFF);
        assert_eq!(
            &images.resident[&key].last_paint[..],
            &[None, Some(images.frame), None]
        );
        assert!(!images.deferred());

        let outside = Bounds::new(point(px(10.), px(0.)), size(px(10.), px(60.)));
        assert!(images.draw_bands(
            key,
            paper,
            1.,
            BandClip::Visible(outside),
            || { panic!("horizontal miss used upload time") },
            |_, _| panic!("horizontal miss reached the draw callback")
        ));
        assert!(!images.deferred());
    }

    #[test]
    fn comparison_budget_handoffs_preserve_local_admission_and_allow_warm_draws() {
        let (mut after, key) = banded_images();
        let (mut before, _) = banded_images();
        let paper = Bounds::new(point(px(0.), px(0.)), size(px(10.), px(60.)));
        let top = Bounds::new(point(px(0.), px(0.)), size(px(10.), px(20.)));
        let middle = Bounds::new(point(px(0.), px(20.)), size(px(10.), px(20.)));
        let now = Instant::now();
        after.uploaded = PROMOTE_LIMIT;
        before.share_frame_budget(&after);
        assert_eq!(before.peer_uploaded, PROMOTE_LIMIT);
        assert_eq!(before.uploaded(), 0);
        assert!(after.draw_bands(key, paper, 1., BandClip::Visible(top), || now, |_, _| true));
        let mut time = now;
        let half = UPLOAD_CUTOFF / 2;
        assert!(after.draw_bands(
            key,
            paper,
            1.,
            BandClip::Visible(middle),
            || {
                time += half;
                time
            },
            |_, _| true
        ));
        before.share_upload_time(&after);
        assert!(before.draw_bands(
            key,
            paper,
            1.,
            BandClip::Visible(top),
            || {
                time += half;
                time
            },
            |_, _| true
        ));
        after.share_upload_time(&before);
        let mut drawn = Vec::new();
        assert!(!after.draw_bands(
            key,
            paper,
            1.,
            BandClip::Visible(paper),
            || { panic!("draw exceeded the shared cold-upload cutoff") },
            |bounds, _| {
                drawn.push(bounds);
                true
            }
        ));
        assert_eq!(drawn, [top, middle]);
        assert!(after.deferred());

        before.begin();
        assert_eq!(before.peer_uploaded, 0);
        assert_eq!(before.upload_time, Duration::ZERO);
    }

    #[test]
    fn detached_texture_batches_do_not_enqueue_primary_acknowledgments() {
        let (mut images, key) = banded_images();
        let mut primary = RenderEngine::try_default().unwrap();
        images
            .detached_textures
            .extend(images.resident[&key].source.images.iter().cloned());
        assert!(images.deferred());
        assert!(images.drain(&mut primary, 0).textures.is_empty());
        assert_eq!(images.drain(&mut primary, 2).textures.len(), 2);
        assert!(images.deferred());
        assert_eq!(images.drain(&mut primary, usize::MAX).textures.len(), 1);
        assert!(!images.deferred());
        assert!(images.retiring().is_empty());
    }
}
