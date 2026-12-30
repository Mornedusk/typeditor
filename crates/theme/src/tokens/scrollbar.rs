//! The right-hand scroll track uses viewport-local logical coordinates.
//! Keep the document ratio in f64 until the final on-screen projection.
use crate::contracts::{
    SCROLLBAR_HOVER_OPACITY, SCROLLBAR_IDLE_OPACITY, SCROLLBAR_MIN_HEIGHT, SCROLLBAR_THUMB_WIDTH,
    SCROLLBAR_TRACK_WIDTH,
};
use ::gpui::{Bounds, Hsla, Pixels, Window, fill, point, px, rgb, size};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollbarThumb {
    pub top: f32,
    pub height: f32,
    pub travel: f32,
}

impl ScrollbarThumb {
    pub fn layout(viewport_h: f32, scroll_y: f64, content_h: f64) -> Self {
        let view = f64::from(viewport_h);
        if !view.is_finite() || view <= 0. || !content_h.is_finite() || content_h <= view {
            return Self::default();
        }
        let height = ((view * view / content_h) as f32)
            .max(SCROLLBAR_MIN_HEIGHT)
            .min(viewport_h);
        let travel = viewport_h - height;
        let ratio = if scroll_y.is_nan() {
            0.
        } else {
            (scroll_y / (content_h - view)).clamp(0., 1.)
        };
        Self {
            top: travel * ratio as f32,
            height,
            travel,
        }
    }

    /// Pointer Y and the initial grab offset are both relative to the viewport.
    pub fn progress(self, y: f32, grab: f32) -> f64 {
        if self.travel <= 0. || !(y - grab).is_finite() {
            return 0.;
        }
        (f64::from(y - grab) / f64::from(self.travel)).clamp(0., 1.)
    }

    pub fn thumb_bounds(self, viewport: Bounds<Pixels>) -> Bounds<Pixels> {
        let left = viewport.right() - px((SCROLLBAR_TRACK_WIDTH + SCROLLBAR_THUMB_WIDTH) * 0.5);
        Bounds::new(
            point(left, viewport.top() + px(self.top)),
            size(px(SCROLLBAR_THUMB_WIDTH), px(self.height)),
        )
    }
}

pub fn paint_vertical_scrollbar(
    window: &mut Window,
    viewport: Bounds<Pixels>,
    thumb: ScrollbarThumb,
    color_rgb: u32,
    active: bool,
) {
    if thumb.height <= 0. || viewport.size.width < px(SCROLLBAR_TRACK_WIDTH) {
        return;
    }
    let opacity = if active {
        SCROLLBAR_HOVER_OPACITY
    } else {
        SCROLLBAR_IDLE_OPACITY
    };
    let color = Hsla::from(rgb(color_rgb)).opacity(opacity);
    let radius = px((SCROLLBAR_THUMB_WIDTH * 0.5).min(thumb.height * 0.5));
    window.paint_quad(fill(thumb.thumb_bounds(viewport), color).corner_radii(radius));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proportional_thumb_round_trips_relative_drag_and_respects_offset() {
        let t = ScrollbarThumb::layout(200., 300., 800.);
        assert_eq!((t.top, t.height, t.travel), (75., 50., 150.));
        assert_eq!(t.progress(82., 7.), 0.5);
        assert_eq!(t.progress(-2., 7.), 0.);
        assert_eq!(t.progress(180., 7.), 1.);
        let viewport = Bounds::new(point(px(40.), px(10.)), size(px(100.), px(200.)));
        assert_eq!(
            t.thumb_bounds(viewport),
            Bounds::new(point(px(132.), px(85.)), size(px(6.), px(50.)))
        );
    }
    #[test]
    fn tiny_and_giant_documents_have_finite_clipped_travel() {
        assert_eq!(
            ScrollbarThumb::layout(200., 0., 100.),
            ScrollbarThumb::default()
        );
        let tiny = ScrollbarThumb::layout(4., 100., 1000.);
        assert_eq!(
            (tiny.height, tiny.travel, tiny.progress(4., 0.)),
            (4., 0., 0.)
        );
        let large = ScrollbarThumb::layout(400., 1e20, 1e16);
        assert_eq!(large.height, SCROLLBAR_MIN_HEIGHT);
        assert_eq!(large.top + large.height, 400.);
    }
}
