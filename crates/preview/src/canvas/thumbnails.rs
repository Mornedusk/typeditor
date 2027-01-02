//! The rail shares the canvas node, atlas map and upload budget. Only a
//! small range of page numbers (no views or document leases) reaches P2.
use super::*;
use crate::{contracts::RasterKey, layout::ThumbnailDemand};
use gpui::{ContentMask, Hsla, SharedString, TextAlign, fill, point, px, quad, rgb, size};
use rustc_hash::FxHashMap;
use std::ops::Range;
use typeditor_theme::{
    contracts::{MotionTransition, SCROLLBAR_TRACK_WIDTH},
    tokens::scrollbar::{ScrollbarThumb, paint_vertical_scrollbar},
};

pub(super) const WIDTH: f64 = 120.;
const ROW: f64 = 146.;
const FIT_BOX: (f64, f64) = (88., 114.);

pub(super) fn device_fit_box(scale: f64) -> (u32, u32) {
    (
        (FIT_BOX.0 * scale).round() as u32,
        (FIT_BOX.1 * scale).round() as u32,
    )
}

fn thumbnail_bounds(center: (f64, f64), (width, height): (u32, u32), scale: f64) -> Bounds<Pixels> {
    let width = f64::from(width);
    let height = f64::from(height);
    let left = (center.0 * scale - width / 2.).round();
    let top = (center.1 * scale - height / 2.).round();
    let logical = |device| px((device / scale) as f32);
    Bounds::from_corners(
        point(logical(left), logical(top)),
        point(logical(left + width), logical(top + height)),
    )
}

#[cfg(test)]
#[test]
fn thumbnail_bounds_match_device_texels_at_fractional_dpi() {
    for (scale, box_width, box_height) in [
        (1., 88u32, 114u32),
        (1.25, 110, 143),
        (1.5, 132, 171),
        (1.75, 154, 200),
        (2., 176, 228),
    ] {
        let target = device_fit_box(scale);
        assert_eq!(target, (box_width, box_height));
        for (width, height, expected) in [
            (400., 800., (box_height.div_ceil(2), box_height)),
            (800., 400., (box_width, box_width / 2)),
            (400., 400., (box_width, box_width)),
        ] {
            let fitted = ThumbnailDemand::fit(target, width, height).unwrap();
            assert_eq!(fitted, expected);
            for center in [(56.84, 96.64), (80.21, -16.39)] {
                let rect = thumbnail_bounds(center, fitted, scale);
                let device = |value: Pixels| {
                    let value = f64::from(value) * scale;
                    assert!((value - value.round()).abs() < 0.0001);
                    value.round() as i32
                };
                assert_eq!(
                    (device(rect.right()) - device(rect.left())) as u32,
                    fitted.0
                );
                assert_eq!(
                    (device(rect.bottom()) - device(rect.top())) as u32,
                    fitted.1
                );
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Strip {
    pub open: bool,
    pub transition: MotionTransition,
    offset: f64,
    backward: bool,
    scrub: Option<navigation::Scrub>,
    focused: Option<u32>,
    labels: FxHashMap<(u32, bool), gpui::ShapedLine>,
    style: Option<(u32, u32, u32, gpui::Font)>,
}

impl Strip {
    pub fn width(&self) -> f32 {
        let progress = self.transition.value();
        if progress > 0.001 {
            WIDTH as f32 * progress
        } else {
            0.
        }
    }

    pub fn thumb(&self, total: u32, height: f64) -> Option<ScrollbarThumb> {
        let thumb = ScrollbarThumb::layout(height as f32, self.offset, ROW * f64::from(total));
        (self.open && thumb.height > 0.).then_some(thumb)
    }

    #[cfg(test)]
    pub(super) fn scroll_offset(&self) -> f64 {
        self.offset
    }

    pub fn scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    pub fn begin_scrub(&mut self, thumb: ScrollbarThumb, y: f32, total: u32, height: f64) {
        if thumb.travel > 0. {
            self.scrub = Some(navigation::Scrub::new(thumb, y));
            self.update_scrub(total, height);
        }
    }

    pub fn drag(&mut self, y: f32, total: u32, height: f64, release: bool) {
        if let Some(scrub) = &mut self.scrub {
            scrub.y = y;
            self.update_scrub(total, height);
            if release {
                self.scrub = None;
            }
        }
    }

    fn update_scrub(&mut self, total: u32, height: f64) {
        if let Some(scrub) = &self.scrub {
            let offset = scrub.offset(height, self.offset, ROW * f64::from(total));
            self.set_offset(offset.unwrap_or(0.));
            if offset.is_none() {
                self.scrub = None;
            }
        }
    }

    pub fn scroll(&mut self, delta: f64, total: u32, height: f64) {
        self.set_offset((self.offset + delta).clamp(0., (ROW * f64::from(total) - height).max(0.)));
    }

    fn set_offset(&mut self, next: f64) {
        if next != self.offset {
            self.backward = next < self.offset;
            self.offset = next;
        }
    }

    pub fn track(&mut self, page: Option<u32>, total: u32, height: f64) {
        if !self.open {
            return;
        }
        if self.scrubbing() {
            self.focused = page;
            self.update_scrub(total, height);
            return;
        }
        if let Some(page) = page
            && self.focused != Some(page)
        {
            self.focused = Some(page);
            let y = f64::from(page - 1) * ROW;
            if y < self.offset || y + ROW > self.offset + height {
                self.set_offset(
                    (y + (ROW - height) / 2.).clamp(0., (ROW * f64::from(total) - height).max(0.)),
                );
            }
        }
        self.scroll(0., total, height);
    }

    pub fn rows(&self, total: u32, height: f64, buffered: bool) -> Range<u32> {
        if (!self.open && self.width() == 0.) || height <= 0. {
            return 0..0;
        }
        let margin = if buffered { height } else { 0. };
        let start = ((self.offset - margin) / ROW).floor() as u32;
        let end = ((self.offset + height + margin) / ROW).ceil() as u32;
        start.min(total)..end.min(total)
    }

    pub fn demand(
        &self,
        total: u32,
        height: f64,
        current: Option<u32>,
        scrubbing: bool,
    ) -> ThumbnailDemand {
        let mut demand = ThumbnailDemand::default();
        let rows = self.rows(total, height, false);
        let center = (self.offset + height / 2.) / ROW;
        demand.visible.extend(rows.clone().map(|i| i + 1));
        demand.visible.sort_unstable_by(|a, b| {
            let distance = |p: u32| (f64::from(p) - 0.5 - center).abs();
            distance(*a).total_cmp(&distance(*b))
        });
        if scrubbing {
            return demand;
        }
        if total <= 128 {
            let focus = current.unwrap_or(1);
            demand
                .warm
                .extend((0..total).filter(|i| !rows.contains(i)).map(|i| i + 1));
            demand.warm.sort_unstable_by_key(|p| p.abs_diff(focus));
        } else if self.open && !rows.is_empty() {
            let (before, after) = if self.backward { (24, 8) } else { (8, 24) };
            let above = (rows.start.saturating_sub(before)..rows.start).rev();
            let below = rows.end..rows.end.saturating_add(after).min(total);
            if self.backward {
                demand.warm.extend(above.chain(below).map(|i| i + 1));
            } else {
                demand.warm.extend(below.chain(above).map(|i| i + 1));
            }
        }
        demand
    }

    pub fn hit(&self, y: f64, total: u32) -> Option<u32> {
        let row = ((self.offset + y) / ROW).floor() as u32;
        (self.open && y >= 0. && row < total).then(|| row + 1)
    }
}

impl PreviewCanvas {
    pub fn set_thumbnails(&mut self, open: bool) {
        if self.strip.open != open {
            // Keep the scroll offset and visible images through exit/reversal.
            self.strip.open = open;
            self.strip.scrub = None;
            if open {
                self.strip.focused = None;
            }
            self.nav.invalidate();
        }
    }

    pub fn thumbnails(&self) -> bool {
        self.strip.open
    }

    fn paint_current_thumbnail(
        &mut self,
        page: u32,
        bucket: i16,
        rect: Bounds<Pixels>,
        window: &mut Window,
    ) -> Option<RasterKey> {
        let hit = self.engine.lookup(page, bucket, true)?;
        if self.images.paint(hit.key, rect, &mut self.engine, window) {
            return Some(hit.key);
        }
        if hit.is_fallback {
            return None;
        }
        // A cold thumbnail can miss the upload cutoff while the page is warm.
        let key = self.engine.strip_backing(page)?;
        self.images
            .paint(key, rect, &mut self.engine, window)
            .then_some(key)
    }

    pub(super) fn paint_strip(
        &mut self,
        bucket: i16,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.strip.width() == 0. || self.area.strip.is_empty() {
            return;
        }
        let bounds = self.area.strip;
        let thumb = self
            .strip
            .thumb(self.total_pages(), self.area.strip_height());
        let lane = bounds.size.width
            - px(if thumb.is_some() {
                SCROLLBAR_TRACK_WIDTH
            } else {
                0.
            });
        let origin = bounds.origin;
        let scale = self.nav.scale;
        let target = device_fit_box(scale);
        let page = self.strip.focused;
        let content = Bounds::new(origin, size(lane.max(px(0.)), bounds.size.height));
        window.with_content_mask(Some(ContentMask { bounds: content }), |window| {
            let mut run = window.text_style().to_run(0);
            let style = (
                window.scale_factor().to_bits(),
                self.ui.accent_brand,
                self.ui.text_secondary,
                run.font.clone(),
            );
            if self.strip.style.as_ref() != Some(&style) {
                self.strip.labels.clear();
                self.strip.style = Some(style);
            }
            let buffered = self
                .strip
                .rows(self.total_pages(), self.area.strip_height(), true);
            self.strip.labels.retain(|(i, _), _| buffered.contains(i));
            for i in self
                .strip
                .rows(self.total_pages(), self.area.strip_height(), false)
            {
                let Some(meta) = self
                    .book
                    .as_ref()
                    .and_then(|b| b.snapshot.pages.page(i as usize))
                else {
                    continue;
                };
                let Some(extent) = ThumbnailDemand::fit(target, meta.width_pt, meta.height_pt)
                else {
                    continue;
                };
                let y = f64::from(i) * ROW - self.strip.offset;
                let rect = thumbnail_bounds(
                    (
                        f64::from(origin.x) + f64::from(lane) / 2.,
                        f64::from(origin.y) + y + 64.,
                    ),
                    extent,
                    scale,
                );
                let active = page == Some(i + 1);
                let color: Hsla = rgb(if active {
                    self.ui.accent_brand
                } else {
                    self.ui.text_secondary
                })
                .into();
                let bg = if self.paper == PaperColorMode::DarkPaper {
                    self.surfaces.dark_paper_bg
                } else {
                    self.ui.bg_paper
                };
                window.paint_quad(fill(rect, rgb(bg)));
                let number = i + 1;
                let previous = self.images.take_thumbnail(number);
                let painted = self
                    .paint_current_thumbnail(number, bucket, rect, window)
                    .or_else(|| {
                        previous.filter(|&key| {
                            self.engine.pin(key)
                                && self.images.paint(key, rect, &mut self.engine, window)
                        })
                    });
                if let Some(key) = painted {
                    self.images
                        .record_thumbnail(number, previous, key, &self.engine);
                }
                if active {
                    window.paint_quad(quad(
                        rect.dilate(px(2.)),
                        px(1.),
                        gpui::transparent_black(),
                        px(2.),
                        color,
                        Default::default(),
                    ));
                }
                let line = self.strip.labels.entry((i, active)).or_insert_with(|| {
                    let digits = SharedString::from((i + 1).to_string());
                    run.len = digits.len();
                    run.color = color;
                    window.text_system().shape_line(
                        digits,
                        px(12.),
                        std::slice::from_ref(&run),
                        None,
                    )
                });
                let _ = line.paint(
                    origin + point(px(0.), px((y + 123.) as f32)),
                    px(17.),
                    TextAlign::Center,
                    Some(lane),
                    window,
                    cx,
                );
            }
        });
        if let Some(thumb) = thumb {
            paint_vertical_scrollbar(
                window,
                bounds,
                thumb,
                self.ui.text_muted,
                hovered || self.strip.scrubbing(),
            );
        }
    }
}
