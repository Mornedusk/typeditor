//! Shared hit area and press-relative geometry for resizable pane edges.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Axis {
    X,
    Y,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dock {
    Sidebar,
    Drawer,
    Assistant,
}

impl Dock {
    fn track(self, motion: &mut motion::WorkbenchMotion) -> &mut motion::Track {
        match self {
            Self::Sidebar => &mut motion.sidebar_dock,
            Self::Drawer => &mut motion.drawer_dock,
            Self::Assistant => &mut motion.assistant_dock,
        }
    }
    fn extent(self, size: f32) -> f32 {
        if self == Self::Drawer {
            size + typeditor_theme::contracts::ISLAND_GAP
        } else {
            size
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Resize {
    edge: ResizableEdge,
    point: Point<Pixels>,
    initial: f32,
    dirty: bool,
    dragging: bool,
}

impl Workbench {
    pub(super) fn finish_resize(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(resize) = self.layout.resize.take() {
            cx.stop_active_drag(w);
            if resize.dirty && resize.edge.dock == Some(Dock::Assistant) {
                self.settings.persist(cx);
            }
        }
    }
    pub(super) fn check_resize(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(resize) = self.layout.resize else {
            return;
        };
        if !w.is_visible()
            || (resize.dragging && !cx.has_active_drag())
            || resize
                .edge
                .dock
                .is_some_and(|dock| !dock.track(&mut self.motion).effectively_open())
        {
            self.finish_resize(w, cx);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ResizableEdge {
    id: &'static str,
    axis: Axis,
    min: f32,
    max: f32,
    sign: f32,
    reset: Option<f32>,
    dock: Option<Dock>,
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
            dock: None,
        }
    }
    pub fn dock(mut self, dock: Dock) -> Self {
        self.dock = Some(dock);
        self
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
        apply: impl Fn(&mut Workbench, f32, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        if self.dock.is_some() && initial < self.min {
            // Before the legal drag range there is no grab point that can
            // stay under the pointer without snapping to a larger size.
            return div().id(self.id).absolute().invisible();
        }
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
        let apply = move |s: &mut Workbench, value: f32, cx: &mut Cx| {
            apply(s, value, cx);
            if let Some(dock) = self.dock {
                dock.track(&mut s.motion).snap(dock.extent(value));
            }
            if let Some(resize) = &mut s.layout.resize {
                resize.dirty = true;
            }
            cx.notify();
        };
        let apply = std::rc::Rc::new(apply);
        let press = apply.clone();
        handle
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    s.finish_resize(w, cx);
                    let start = if e.click_count == 2 {
                        self.reset.unwrap_or(initial)
                    } else {
                        initial
                    };
                    let start = start.clamp(self.min, self.max);
                    s.layout.resize = Some(Resize {
                        edge: self,
                        point: e.position,
                        initial: start,
                        dirty: false,
                        dragging: false,
                    });
                    if start != initial
                        || self
                            .dock
                            .is_some_and(|dock| dock.track(&mut s.motion).is_active())
                    {
                        press(s, start, cx);
                    }
                }),
            )
            .on_drag(self, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(move |s, e: &DragMoveEvent<Self>, w, cx| {
                if e.drag(cx).id != self.id {
                    return;
                }
                if e.event.pressed_button != Some(MouseButton::Left) {
                    s.finish_resize(w, cx);
                    return;
                }
                if let Some(resize) = &mut s.layout.resize
                    && resize.edge.id == self.id
                {
                    resize.dragging = true;
                    let resize = *resize;
                    apply(
                        s,
                        self.size(resize.initial, e.event.position - resize.point),
                        cx,
                    );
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
