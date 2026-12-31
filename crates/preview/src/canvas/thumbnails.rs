//! The rail shares the canvas node, atlas map and upload budget. Only a
//! small range of page numbers (no views or document leases) reaches P2.
use super::*;
use gpui::{ContentMask, Hsla, SharedString, TextAlign, fill, point, px, quad, rgb, size};
use rustc_hash::FxHashMap;
use std::ops::Range;

pub(super) const WIDTH: f64 = 112.;
const ROW: f64 = 146.;

#[derive(Default)]
pub(super) struct Strip {
    pub open: bool,
    pub transition: motion::Transition,
    offset: f64,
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

    pub fn scroll(&mut self, delta: f64, total: u32, height: f64) {
        self.offset = (self.offset + delta).clamp(0., (ROW * f64::from(total) - height).max(0.));
    }

    pub fn track(&mut self, page: Option<u32>, total: u32, height: f64) {
        if !self.open {
            return;
        }
        if let Some(page) = page
            && self.focused != Some(page)
        {
            self.focused = Some(page);
            let y = f64::from(page - 1) * ROW;
            if y < self.offset || y + ROW > self.offset + height {
                self.offset = y + (ROW - height) / 2.;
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
            if open {
                self.strip.focused = None;
            }
            self.nav.invalidate();
        }
    }

    pub fn thumbnails(&self) -> bool {
        self.strip.open
    }

    pub(super) fn paint_strip(&mut self, bucket: i16, window: &mut Window, cx: &mut Context<Self>) {
        if self.strip.width() == 0. || self.area.strip.is_empty() {
            return;
        }
        let bounds = self.area.strip;
        let origin = bounds.origin;
        let page = self.strip.focused;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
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
                if meta.width_pt <= 0. || meta.height_pt <= 0. {
                    continue;
                }
                let scale = (88. / meta.width_pt).min(114. / meta.height_pt);
                let (width, height) = (meta.width_pt * scale, meta.height_pt * scale);
                let y = f64::from(i) * ROW - self.strip.offset;
                let rect = Bounds::new(
                    origin
                        + point(
                            px(((WIDTH - width) / 2.) as f32),
                            px((y + 64. - height / 2.) as f32),
                        ),
                    size(px(width as f32), px(height as f32)),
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
                if let Some(hit) = self.engine.lookup(i + 1, bucket, true) {
                    self.images.paint(hit.key, rect, &mut self.engine, window);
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
                    Some(px(WIDTH as f32)),
                    window,
                    cx,
                );
            }
        });
    }
}
