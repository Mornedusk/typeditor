//! Shared hit area and press-relative geometry for resizable pane edges.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Axis {
    X,
    Y,
}

#[derive(Clone, Copy)]
pub(super) struct ResizableEdge {
    id: &'static str,
    axis: Axis,
    min: f32,
    max: f32,
    sign: f32,
    reset: Option<f32>,
}

impl ResizableEdge {
    pub fn new(id: &'static str, axis: Axis, min: f32, max: f32) -> Self {
        Self {
            id,
            axis,
            min,
            max: max.max(min),
            sign: 1.,
            reset: None,
        }
    }
    pub fn reversed(mut self) -> Self {
        self.sign = -1.;
        self
    }
    pub fn reset(mut self, value: f32) -> Self {
        self.reset = Some(value);
        self
    }
    fn size(self, start: f32, delta: Point<Pixels>) -> f32 {
        let distance = match self.axis {
            Axis::X => delta.x,
            Axis::Y => delta.y,
        };
        (start + self.sign * f32::from(distance)).clamp(self.min, self.max)
    }
    pub fn handle(
        self,
        theme: Theme,
        initial: f32,
        cx: &mut Cx,
        apply: impl Fn(&mut Workbench, f32) + 'static,
    ) -> Stateful<Div> {
        let handle = div()
            .id(self.id)
            .debug_selector(|| self.id.into())
            .absolute()
            .rounded(px(ROW_RADIUS))
            .hover(move |s| s.bg(rgba(theme.mode().surfaces().resize_hover_rgba)));
        let handle = match self.axis {
            Axis::X => handle.w(px(8.)).h_full().cursor_col_resize(),
            Axis::Y => handle.h(px(8.)).w_full().cursor_row_resize(),
        };
        let apply = std::rc::Rc::new(apply);
        let reset = apply.clone();
        handle
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    s.layout.resize_origin = Some((e.position, initial));
                    if e.click_count == 2
                        && let Some(value) = self.reset
                    {
                        reset(s, value.clamp(self.min, self.max));
                        cx.notify();
                    }
                }),
            )
            .on_drag(self, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(move |s, e: &DragMoveEvent<Self>, _, cx| {
                // GPUI broadcasts drag moves to every listener of this payload type.
                if e.drag(cx).id == self.id
                    && let Some((point, start)) = s.layout.resize_origin
                {
                    apply(s, self.size(start, e.event.position - point));
                    cx.notify();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Axis, ResizableEdge, point, px};
    #[test]
    fn drag_respects_axis_direction_and_limits() {
        let delta = point(px(30.), px(-50.));
        let x = ResizableEdge::new("x", Axis::X, 260., 620.);
        assert_eq!(x.size(340., delta), 370.);
        assert_eq!(x.reversed().size(340., delta), 310.);
        assert_eq!(x.reversed().size(270., delta), 260.);
        assert_eq!(x.size(610., delta), 620.);
        assert_eq!(
            ResizableEdge::new("y", Axis::Y, 120., 400.)
                .reversed()
                .size(160., delta),
            210.
        );
    }
}
