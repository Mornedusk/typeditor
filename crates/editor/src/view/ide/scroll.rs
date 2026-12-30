//! Shared scrollbar metrics, with one independent grab per scroll domain.
use super::*;
use gpui::{MouseDownEvent, MouseUpEvent, canvas};
use std::{cell::Cell, rc::Rc};
use typeditor_theme::{
    contracts::SCROLLBAR_TRACK_WIDTH,
    tokens::{ScrollbarThumb, paint_vertical_scrollbar},
};

#[derive(Default)]
pub(super) struct Rail(Rc<Cell<Option<f32>>>);

impl Rail {
    pub fn render(&self, scroll: ScrollHandle, color: u32) -> impl IntoElement + use<> {
        let grab = self.0.clone();
        canvas(
            |bounds, w, _| w.insert_hitbox(bounds, Default::default()),
            move |b, hit, w, _| {
                let h = f32::from(b.size.height);
                let max = scroll.max_offset().y;
                let thumb = ScrollbarThumb::layout(
                    h,
                    -f32::from(scroll.offset().y) as f64,
                    (h + f32::from(max)) as f64,
                );
                if thumb.travel <= 0. {
                    grab.set(None);
                    return;
                }
                paint_vertical_scrollbar(
                    w,
                    b,
                    thumb,
                    color,
                    hit.is_hovered(w) || grab.get().is_some(),
                );
                let offset = move |y: Pixels, grab: f32| {
                    let fraction = thumb.progress(f32::from(y - b.top()), grab);
                    scroll.set_offset(point(px(0.), -max * fraction as f32));
                };
                let start = grab.clone();
                let jump = offset.clone();
                w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase.bubble() && e.button == MouseButton::Left && hit.is_hovered(w) {
                        let y = f32::from(e.position.y - b.top()) - thumb.top;
                        let anchor = if (0.0..=thumb.height).contains(&y) {
                            y
                        } else {
                            thumb.height * 0.5
                        };
                        start.set(Some(anchor));
                        jump(e.position.y, anchor);
                        w.prevent_default();
                        cx.stop_propagation();
                        w.refresh();
                    }
                });
                let drag = grab.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase.capture()
                        && let Some(anchor) = drag.get()
                    {
                        if e.pressed_button == Some(MouseButton::Left) {
                            offset(e.position.y, anchor);
                            cx.stop_propagation();
                        } else {
                            drag.set(None);
                        }
                        w.refresh();
                    }
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase.capture() && e.button == MouseButton::Left && grab.take().is_some() {
                        cx.stop_propagation();
                        w.refresh();
                    }
                });
            },
        )
        .absolute()
        .right_0()
        .top_0()
        .h_full()
        .w(px(SCROLLBAR_TRACK_WIDTH))
    }
}
