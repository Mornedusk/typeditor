use crate::contracts::{PreviewViewMode, TileRect, VisiblePage};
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
    /// intersecting row. Use visible_pages for exact 2D intersections.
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

    pub fn visible_pages(&self, v: Viewport, bucket: i16) -> Arc<[VisiblePage]> {
        let p = f64::from(density(bucket));
        let axis = |start: f64, length: f64, limit: f64| {
            if start >= limit || start + length <= 0. || length <= 0. {
                return None;
            }
            let scale = p / v.scale();
            let max = (length * scale).round().max(1.) as u32;
            let a = ((-start * scale).floor() as u32).min(max - 1);
            let b = (((limit - start) * scale).ceil() as u32).clamp(a + 1, max);
            Some((a, b - a))
        };
        // Build ordinary single/spread windows on the stack. The returned
        // contract Arc is the only allocation on this common path.
        let pages: smallvec::SmallVec<[VisiblePage; 8]> = self
            .visible(v)
            .filter_map(|i| {
                let r = self.rect(i, v)?;
                let (x, width) = axis(r.x, r.width, v.width)?;
                let (y, height) = axis(r.y, r.height, v.height)?;
                Some(VisiblePage {
                    page_1based: (i + 1) as u32,
                    region: TileRect {
                        x,
                        y,
                        width,
                        height,
                    },
                })
            })
            .collect();
        Arc::from(pages.as_slice())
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
