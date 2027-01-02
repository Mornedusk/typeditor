use crate::contracts::{PreviewViewMode, TileRect, VisiblePage};
#[cfg(any(feature = "canvas", test))]
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};
use typeditor_core::contracts::{PageIndex, PagePosition};

const MARGIN: f64 = 24.;
const GAP: f64 = 16.;
const PX_PER_PT: f64 = 96. / 72.;

/// Logical pixels. Scroll offsets are positive towards later pages.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub mode: PreviewViewMode,
    pub zoom: f64,
    pub width: f64,
    pub height: f64,
    pub scroll_x: f64,
    pub scroll_y: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            mode: PreviewViewMode::default(),
            zoom: 1.,
            width: 0.,
            height: 0.,
            scroll_x: 0.,
            scroll_y: 0.,
        }
    }
}

impl Viewport {
    pub fn scale(self) -> f64 {
        self.zoom * PX_PER_PT
    }
    fn stride(self) -> usize {
        match self.mode {
            PreviewViewMode::SingleContinuous => 1,
            PreviewViewMode::TwoPageSpread => 2,
        }
    }
}

/// Viewport-relative. Convert to f32 only after computing this rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaperRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PaperRect {
    fn contains(self, x: f64, y: f64) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

/// Physical page and fractional position with its viewport-local reference.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub page_1based: u32,
    fraction: (f64, f64),
    screen: (f64, f64),
    viewport: (f64, f64),
}

/// Quarter-octaves of device pixels per point. DPI never affects geometry.
pub fn dpi_bucket(zoom: f64, window_scale: f64) -> i16 {
    (4. * (zoom * PX_PER_PT * window_scale).log2()).round() as i16
}

pub(super) fn density(bucket: i16) -> f32 {
    2f64.powf(f64::from(bucket) / 4.) as f32
}

#[derive(Clone, Debug)]
pub struct LayoutIndex {
    pages: Arc<PageIndex>,
    spread: Arc<[f64]>,
    max_pair_width: f64,
}

impl LayoutIndex {
    pub fn new(pages: Arc<PageIndex>) -> Self {
        let mut prefix = Vec::with_capacity(pages.len().div_ceil(2) + 1);
        let mut total = 0.;
        let mut max_pair_width = 0_f64;
        prefix.push(total);
        for (widths, heights) in pages.widths.chunks(2).zip(pages.heights.chunks(2)) {
            total += heights[0].max(heights.get(1).copied().unwrap_or_default());
            prefix.push(total);
            if widths.len() == 2 {
                max_pair_width = max_pair_width.max(widths[0] + widths[1]);
            }
        }
        Self {
            pages,
            spread: prefix.into(),
            max_pair_width,
        }
    }

    fn prefix(&self, v: Viewport) -> &[f64] {
        match v.mode {
            PreviewViewMode::SingleContinuous => &self.pages.heights_prefix,
            PreviewViewMode::TwoPageSpread => &self.spread,
        }
    }

    fn row_size(&self, row: usize, v: Viewport) -> (f64, f64, f64) {
        let i = row * v.stride();
        let (w, h) = (self.pages.widths[i], self.pages.heights[i]);
        if v.stride() == 2 && i + 1 < self.pages.len() {
            (
                w + self.pages.widths[i + 1],
                h.max(self.pages.heights[i + 1]),
                GAP,
            )
        } else {
            (w, h, 0.)
        }
    }

    fn top(&self, row: usize, v: Viewport) -> f64 {
        MARGIN + self.prefix(v)[row] * v.scale() + row as f64 * GAP
    }

    /// Width and height of the scrollable area, including margins.
    pub fn extent(&self, v: Viewport) -> (f64, f64) {
        if self.pages.is_empty() {
            return (0., 0.);
        }
        let rows = self.prefix(v).len() - 1;
        let mut width = self.pages.max_width_pt * v.scale();
        if v.stride() == 2 && self.pages.len() >= 2 {
            width = width.max(self.max_pair_width * v.scale() + GAP);
        }
        (width + 2. * MARGIN, self.top(rows, v) + MARGIN - GAP)
    }

    pub fn clamp(&self, mut view: Viewport) -> Viewport {
        let (width, height) = self.extent(view);
        view.scroll_x = view.scroll_x.max(0.).min((width - view.width).max(0.));
        view.scroll_y = view.scroll_y.max(0.).min((height - view.height).max(0.));
        view
    }

    // Binary search a virtual array. A miss is the row count.
    fn partition(&self, v: Viewport, mut before: impl FnMut(usize) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.prefix(v).len() - 1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if before(mid) { lo = mid + 1 } else { hi = mid }
        }
        lo
    }

    fn first_row(&self, v: Viewport, y: f64) -> usize {
        self.partition(v, |r| {
            self.top(r, v) + self.row_size(r, v).1 * v.scale() <= y
        })
    }

    /// Half-open physical candidate range, including both slots of each
    /// intersecting row. Use visible_pages_at for exact 2D intersections.
    pub fn visible(&self, v: Viewport) -> Range<usize> {
        if v.height <= 0. || v.width <= 0. || !v.scale().is_finite() || v.zoom <= 0. {
            return 0..0;
        }
        let first = self.first_row(v, v.scroll_y);
        let end = self.partition(v, |r| self.top(r, v) < v.scroll_y + v.height);
        let page = |r: usize| (r * v.stride()).min(self.pages.len());
        page(first)..page(end.max(first))
    }

    pub fn rect(&self, index: usize, v: Viewport) -> Option<PaperRect> {
        let p = self.pages.page(index)?;
        let row = index / v.stride();
        let (width, _, gap) = self.row_size(row, v);
        let scale = v.scale();
        let left = (self.extent(v).0.max(v.width) - width * scale - gap) / 2.;
        let slot = if index.is_multiple_of(v.stride()) {
            0.
        } else {
            self.pages.widths[index - 1] * scale + GAP
        };
        Some(PaperRect {
            x: left + slot - v.scroll_x,
            y: self.top(row, v) - v.scroll_y,
            width: p.width_pt * scale,
            height: p.height_pt * scale,
        })
    }

    /// Measure on the renderer's grid. Both the visibility cut and the
    /// placed quad share these integer extents, including f32 half-pixel ties.
    pub(crate) fn device_page(
        &self,
        index: usize,
        v: Viewport,
        scale: f64,
        origin: (f64, f64),
    ) -> Option<DevicePage> {
        let meta = self.pages.page(index)?;
        let r = self.rect(index, v)?;
        let size = typst::layout::Size::new(
            typst::layout::Abs::pt(meta.width_pt),
            typst::layout::Abs::pt(meta.height_pt),
        );
        let full = super::raster::dimensions_at(size, (scale * v.scale()) as f32)?;
        let window = (
            ((r.x + origin.0) * scale).round(),
            ((r.y + origin.1) * scale).round(),
        );
        Some(DevicePage {
            x: window.0 - origin.0 * scale,
            y: window.1 - origin.1 * scale,
            #[cfg(feature = "canvas")]
            window,
            full,
        })
    }

    /// For RenderEngine::demand_native, use the same density as the raster.
    pub fn visible_pages_at(&self, v: Viewport, density: f32) -> Arc<[VisiblePage]> {
        self.visible_in_window(v, f64::from(density) / v.scale(), (0., 0.))
    }

    // A snapped origin plus an independently rounded extent can reach a
    // device pixel past the logical row. Include its neighbors before the
    // exact intersection, so a one-pixel sliver is still paintable.
    pub(crate) fn device_candidates(&self, v: Viewport) -> Range<usize> {
        let rows = self.visible(v);
        rows.start.saturating_sub(v.stride())..(rows.end + v.stride()).min(self.pages.len())
    }

    pub(crate) fn visible_in_window(
        &self,
        v: Viewport,
        scale: f64,
        origin: (f64, f64),
    ) -> Arc<[VisiblePage]> {
        let pages: smallvec::SmallVec<[VisiblePage; 8]> = self
            .device_candidates(v)
            .filter_map(|i| {
                let page = self.device_page(i, v, scale, origin)?;
                Some(VisiblePage {
                    page_1based: (i + 1) as u32,
                    region: page.intersection(v, scale)?,
                })
            })
            .collect();
        Arc::from(pages.as_slice())
    }

    #[cfg(any(feature = "canvas", test))]
    pub(crate) fn hit_device(
        &self,
        v: Viewport,
        scale: f64,
        origin: (f64, f64),
        x: f64,
        y: f64,
    ) -> Option<PagePosition> {
        if !(0.0..v.width).contains(&x) || !(0.0..v.height).contains(&y) {
            return None;
        }
        let row = self.first_row(v, y + v.scroll_y);
        (row.saturating_sub(1) * v.stride()..(row + 2) * v.stride()).find_map(|i| {
            let page = self.device_page(i, v, scale, origin)?;
            let meta = self.pages.page(i)?;
            let dx = x * scale - page.x;
            let dy = y * scale - page.y;
            ((0.0..f64::from(page.full.width)).contains(&dx)
                && (0.0..f64::from(page.full.height)).contains(&dy))
            .then(|| PagePosition {
                page_1based: (i + 1) as u32,
                x_pt: dx * meta.width_pt / f64::from(page.full.width),
                y_pt: dy * meta.height_pt / f64::from(page.full.height),
            })
        })
    }

    pub fn hit_test(&self, v: Viewport, x: f64, y: f64) -> Option<PagePosition> {
        if !(0.0..v.width).contains(&x) || !(0.0..v.height).contains(&y) {
            return None;
        }
        let start = self.first_row(v, y + v.scroll_y) * v.stride();
        (start..start + v.stride()).find_map(|i| {
            let r = self.rect(i, v)?;
            r.contains(x, y).then(|| PagePosition {
                page_1based: (i + 1) as u32,
                x_pt: (x - r.x) / v.scale(),
                y_pt: (y - r.y) / v.scale(),
            })
        })
    }

    pub fn current_page(&self, v: Viewport) -> Option<u32> {
        if self.pages.is_empty() {
            return None;
        }
        let (x, y) = (v.width / 2., v.height / 2.);
        if let Some(pos) = self.hit_test(v, x, y) {
            return Some(pos.page_1based);
        }
        let row = self
            .first_row(v, y + v.scroll_y)
            .min(self.prefix(v).len() - 2);
        Some((row * v.stride() + 1) as u32)
    }

    pub fn point(&self, v: Viewport, pos: PagePosition) -> Option<(f64, f64)> {
        let rect = self.rect(pos.page_1based.checked_sub(1)? as usize, v)?;
        Some((rect.x + pos.x_pt * v.scale(), rect.y + pos.y_pt * v.scale()))
    }

    /// Absolute anchor placement. Apply clamp separately for bounded scrolling.
    pub fn place(&self, mut view: Viewport, pos: PagePosition, x: f64, y: f64) -> Viewport {
        if let Some((px, py)) = self.point(view, pos) {
            view.scroll_x += px - x;
            view.scroll_y += py - y;
        }
        view
    }

    pub fn zoom_at(&self, v: Viewport, zoom: f64, x: f64, y: f64) -> Viewport {
        if !zoom.is_finite() || zoom <= 0. {
            return v;
        }
        let next = Viewport { zoom, ..v };
        if let Some(pos) = self.hit_test(v, x, y) {
            return self.place(next, pos, x, y);
        }
        let Some(anchor) = self.anchor(v, x, y) else {
            return next;
        };
        self.place(
            next,
            self.relative(anchor, anchor.page_1based),
            anchor.screen.0,
            anchor.screen.1,
        )
    }

    pub fn fit_zoom(&self, v: Viewport, page: u32, whole_page: bool) -> f64 {
        let i = page.saturating_sub(1) as usize;
        if i >= self.pages.len() {
            return v.zoom;
        }
        let (w, h, gap) = self.row_size(i / v.stride(), v);
        let mut fit = if w > 0. {
            (v.width - 2. * MARGIN - gap) / w
        } else {
            f64::INFINITY
        };
        if whole_page && h > 0. {
            fit = fit.min((v.height - 2. * MARGIN) / h)
        }
        if fit > 0. && fit.is_finite() {
            fit / PX_PER_PT
        } else {
            v.zoom
        }
    }

    pub fn anchor(&self, v: Viewport, x: f64, y: f64) -> Option<Anchor> {
        let page = self
            .hit_test(v, x, y)
            .map(|p| p.page_1based)
            .or_else(|| self.current_page(v))?;
        let r = self.rect((page - 1) as usize, v)?;
        let axis = |d: f64, len: f64| {
            if len > 0. {
                (d / len).clamp(0., 1.)
            } else {
                0.
            }
        };
        let fraction = (axis(x - r.x, r.width), axis(y - r.y, r.height));
        Some(Anchor {
            page_1based: page,
            fraction,
            screen: (r.x + fraction.0 * r.width, r.y + fraction.1 * r.height),
            viewport: (v.width, v.height),
        })
    }

    fn relative(&self, a: Anchor, page: u32) -> PagePosition {
        let i = (page - 1) as usize;
        PagePosition {
            page_1based: page,
            x_pt: self.pages.widths[i] * a.fraction.0,
            y_pt: self.pages.heights[i] * a.fraction.1,
        }
    }

    /// Source positions must be resolved against the new snapshot. Without
    /// one, prefer the nearest identical page, preserving relative coordinates.
    pub fn restore(
        &self,
        v: Viewport,
        anchor: Anchor,
        source: Option<PagePosition>,
        same_digest_page: Option<u32>,
    ) -> Viewport {
        let n = self.pages.len() as u32;
        if n == 0 {
            return self.clamp(v);
        }
        let valid = |p: &u32| (1..=n).contains(p);
        let pos = source
            .filter(|p| valid(&p.page_1based) && p.x_pt.is_finite() && p.y_pt.is_finite())
            .unwrap_or_else(|| {
                self.relative(
                    anchor,
                    same_digest_page
                        .filter(valid)
                        .unwrap_or(anchor.page_1based.clamp(1, n)),
                )
            });
        let scaled = |px: f64, before: f64, after: f64| {
            if before > 0. {
                px * (after / before)
            } else {
                px
            }
        };
        self.clamp(self.place(
            v,
            pos,
            scaled(anchor.screen.0, anchor.viewport.0, v.width),
            scaled(anchor.screen.1, anchor.viewport.1, v.height),
        ))
    }
}

pub(crate) struct DevicePage {
    pub x: f64,
    pub y: f64,
    #[cfg(feature = "canvas")]
    window: (f64, f64),
    pub full: TileRect,
}

impl DevicePage {
    #[cfg(feature = "canvas")]
    pub fn window_origin(&self) -> (f64, f64) {
        self.window
    }

    pub fn intersection(&self, v: Viewport, scale: f64) -> Option<TileRect> {
        let axis = |start: f64, max: u32, limit: f64| {
            let first = (-start).floor() as u32;
            let end = (((limit * scale) - start).ceil() as u32).min(max);
            (first < end).then(|| (first, end - first))
        };
        let (x, width) = axis(self.x, self.full.width, v.width)?;
        let (y, height) = axis(self.y, self.full.height, v.height)?;
        Some(TileRect {
            x,
            y,
            width,
            height,
        })
    }
}

#[cfg(any(feature = "canvas", test))]
pub(crate) fn overlaps(a: TileRect, b: TileRect) -> bool {
    a.x.max(b.x) < (a.x + a.width).min(b.x + b.width)
        && a.y.max(b.y) < (a.y + a.height).min(b.y + b.height)
}

/// Append the nonempty pieces of `rect` outside `clip`, which lies inside `rect`.
#[cfg(any(feature = "canvas", test))]
pub(crate) fn uncovered(rect: TileRect, clip: TileRect, out: &mut SmallVec<[TileRect; 4]>) {
    let right = clip.x + clip.width;
    let bottom = clip.y + clip.height;
    for piece in [
        TileRect {
            height: clip.y - rect.y,
            ..rect
        },
        TileRect {
            y: bottom,
            height: rect.y + rect.height - bottom,
            ..rect
        },
        TileRect {
            x: rect.x,
            width: clip.x - rect.x,
            ..clip
        },
        TileRect {
            x: right,
            width: rect.x + rect.width - right,
            ..clip
        },
    ] {
        if piece.width > 0 && piece.height > 0 {
            out.push(piece);
        }
    }
}

#[cfg(any(feature = "canvas", test))]
pub(crate) fn scaled_edge(v: u32, to: u32, from: u32) -> u32 {
    ((u64::from(v) * u64::from(to) + u64::from(from) / 2) / u64::from(from)) as u32
}

#[cfg(any(feature = "canvas", test))]
pub(crate) fn scaled_rect(rect: TileRect, source: TileRect, full: TileRect) -> TileRect {
    if source == full {
        return rect;
    }
    // Round common edges once, including at fractional device scales.
    let x = scaled_edge(rect.x, full.width, source.width);
    let y = scaled_edge(rect.y, full.height, source.height);
    TileRect {
        x,
        y,
        width: scaled_edge(rect.x + rect.width, full.width, source.width) - x,
        height: scaled_edge(rect.y + rect.height, full.height, source.height) - y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(x: u32, y: u32, width: u32, height: u32) -> TileRect {
        TileRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn occlusion_partitions_the_unpainted_area_without_overlap() {
        let rect = tile(8, 11, 5, 4);
        let area = |r: TileRect| r.width * r.height;
        for x in rect.x..rect.x + rect.width {
            for y in rect.y..rect.y + rect.height {
                for right in x + 1..=rect.x + rect.width {
                    for bottom in y + 1..=rect.y + rect.height {
                        let clip = tile(x, y, right - x, bottom - y);
                        let mut pieces = SmallVec::new();
                        uncovered(rect, clip, &mut pieces);
                        assert_eq!(
                            pieces.iter().copied().map(area).sum::<u32>() + area(clip),
                            area(rect),
                            "{clip:?}",
                        );
                        for (index, &piece) in pieces.iter().enumerate() {
                            assert!(piece.width > 0 && piece.height > 0);
                            assert!(
                                rect.x <= piece.x && piece.x + piece.width <= rect.x + rect.width
                            );
                            assert!(
                                rect.y <= piece.y && piece.y + piece.height <= rect.y + rect.height
                            );
                            assert!(!overlaps(piece, clip));
                            assert!(pieces[..index].iter().all(|&other| !overlaps(piece, other)));
                        }
                    }
                }
            }
        }
        assert!(overlaps(rect, tile(12, 14, 2, 2)));
        assert!(!overlaps(rect, tile(13, 14, 2, 2)));
        assert!(!overlaps(rect, tile(12, 15, 2, 2)));
    }

    #[test]
    fn adjacent_tiles_share_rounded_edges_at_half_pixel_ties() {
        let source = tile(0, 0, 4, 2);
        let full = tile(0, 0, 7, 5);
        let upper_left = scaled_rect(tile(0, 0, 2, 1), source, full);
        let upper_right = scaled_rect(tile(2, 0, 2, 1), source, full);
        let lower_left = scaled_rect(tile(0, 1, 2, 1), source, full);
        let lower_right = scaled_rect(tile(2, 1, 2, 1), source, full);
        assert_eq!(upper_left, tile(0, 0, 4, 3));
        assert_eq!(upper_right, tile(4, 0, 3, 3));
        assert_eq!(lower_left, tile(0, 3, 4, 2));
        assert_eq!(lower_right, tile(4, 3, 3, 2));
        assert_eq!(scaled_rect(lower_right, full, full), lower_right);
    }

    #[test]
    fn tiles_that_collapse_when_scaled_do_not_overlap() {
        let source = tile(0, 0, 51_200, 51_200);
        let full = tile(0, 0, 8, 8);
        for (x, y, width, height) in [
            (4096, 9216, 0, 1),
            (9216, 4096, 1, 0),
            (4096, 4096, 0, 0),
            (9216, 9216, 1, 1),
        ] {
            let scaled = scaled_rect(tile(x, y, 1024, 1024), source, full);
            assert_eq!(scaled, tile(1, 1, width, height));
            let has_area = width > 0 && height > 0;
            assert_eq!(overlaps(scaled, full), has_area);
            assert_eq!(overlaps(full, scaled), has_area);
        }
    }

    #[test]
    fn scaling_keeps_last_pixel_and_extent_at_u32_limits() {
        let max = u32::MAX;
        let source = tile(0, 0, max - 1, max);
        let full = tile(0, 0, max, max - 1);
        let last = tile(max - 2, max - 1, 1, 1);
        assert_eq!(scaled_rect(source, source, full), full);
        assert_eq!(
            scaled_rect(last, source, full),
            tile(max - 1, max - 2, 1, 1)
        );
        assert_eq!(scaled_edge(max, max, max), max);
    }
}
