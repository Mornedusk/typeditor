//! Shared hit area and press-relative geometry for resizable pane edges.
use super::*;

use pane_grid::Axis;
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
}
impl Resize {
    pub(super) fn dock(self) -> Option<Dock> {
        self.edge.dock
    }
}

#[derive(Clone, Copy)]
pub(super) struct Resize {
    edge: ChannelGrip,
    point: Point<Pixels>,
    initial: f32,
    dragging: bool,
}

impl Workbench {
    pub(super) fn handles(&self, cx: &mut Cx) -> Vec<Stateful<Div>> {
        self.layout
            .grid
            .channels(&self.motion)
            .into_iter()
            .map(|ch| {
                let id = match ch.dock {
                    None => "split-resize",
                    Some(Dock::Sidebar) => "sidebar-width",
                    Some(Dock::Assistant) => "assistant-resize",
                    Some(Dock::Drawer) => "drawer-resize",
                };
                let axis = ch.axis;
                let edge = ChannelGrip::for_grip(id, axis, ch.grip, ch.dock);
                let dragging = self.layout.resize.is_some_and(|r| r.edge.id == id);
                let handle = edge.handle(self.theme, ch, dragging, cx);
                let hit = px(ch.hit);
                match axis {
                    Axis::Vertical => handle.left(hit).top(px(ch.span_start)).h(px(ch.span_len)),
                    Axis::Horizontal => handle.top(hit).left(px(ch.span_start)).w(px(ch.span_len)),
                }
            })
            .collect()
    }
    pub(super) fn finish_resize(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(resize) = self.layout.resize.take() {
            cx.stop_active_drag(w);
            if resize.dragging && resize.edge.dock.is_some() {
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
struct ChannelGrip {
    id: &'static str,
    axis: Axis,
    min: f32,
    max: f32,
    sign: f32,
    dock: Option<Dock>,
}

impl ChannelGrip {
    pub fn new(id: &'static str, axis: Axis, min: f32, max: f32) -> Self {
        Self {
            id,
            axis,
            min,
            max: max.max(min),
            sign: 1.,
            dock: None,
        }
    }
    fn for_grip(id: &'static str, axis: Axis, grip: pane_grid::Grip, dock: Option<Dock>) -> Self {
        let mut edge = Self::new(id, axis, grip.min, grip.max);
        edge.dock = dock;
        if matches!(dock, Some(Dock::Assistant | Dock::Drawer)) {
            edge = edge.reversed();
        }
        edge
    }
    fn reversed(mut self) -> Self {
        self.sign = -1.;
        self
    }
    fn size(self, start: f32, delta: Point<Pixels>) -> f32 {
        let distance = match self.axis {
            Axis::Vertical => delta.x,
            Axis::Horizontal => delta.y,
        };
        (start + self.sign * f32::from(distance)).clamp(self.min, self.max)
    }
    pub fn handle(
        self,
        theme: Theme,
        channel: pane_grid::Channel,
        dragging: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let initial = channel.grip.initial;
        let ink = rgb(theme.ui().accent_brand);
        let line = div()
            .debug_selector(move || format!("{}-ink", self.id))
            .rounded(px(1.))
            .when(dragging, |d| d.bg(ink))
            .when(!dragging, |d| {
                d.group_hover(self.id, move |d| d.bg(rgb(theme.grip_hover())))
            });
        let handle = div()
            .id(self.id)
            .debug_selector(|| self.id.into())
            .absolute()
            .group(self.id);
        let handle = match self.axis {
            Axis::Vertical => handle.w(px(pane_grid::GRIP)).cursor_col_resize().child(
                line.absolute()
                    .top_0()
                    .left(px(channel.ink_offset))
                    .w(px(channel.thickness))
                    .h_full(),
            ),
            Axis::Horizontal => handle.h(px(pane_grid::GRIP)).cursor_row_resize().child(
                line.absolute()
                    .left_0()
                    .top(px(channel.ink_offset))
                    .h(px(channel.thickness))
                    .w_full(),
            ),
        };
        handle
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    s.finish_resize(w, cx);
                    if e.click_count == 2 {
                        if let Some(dock) = self.dock {
                            dock.set_size(&mut s.settings, None);
                            s.settings.persist(cx);
                        } else {
                            s.layout.fraction = METRICS.editor_fraction;
                        }
                        cx.notify();
                        return;
                    }
                    let start = initial.clamp(self.min, self.max);
                    s.layout.resize = Some(Resize {
                        edge: self,
                        point: e.position,
                        initial: start,
                        dragging: false,
                    });
                    if let Some(dock) = self.dock {
                        dock.track(&mut s.motion)
                            .snap(start + typeditor_theme::contracts::ISLAND_GAP);
                    }
                    cx.notify();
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
                    let value = self.size(resize.initial, e.event.position - resize.point);
                    if let Some(dock) = self.dock {
                        dock.set_size(&mut s.settings, Some(value));
                        dock.track(&mut s.motion)
                            .snap(value + typeditor_theme::contracts::ISLAND_GAP);
                    } else if let pane_grid::Center::Pair(split) = s.layout.grid.panes {
                        s.layout.fraction = value / split.usable;
                    }
                    cx.notify();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Axis, ChannelGrip, point, px};
    #[test]
    fn drag_respects_axis_direction_and_limits() {
        let delta = point(px(30.), px(-50.));
        let x = ChannelGrip::new("x", Axis::Vertical, 260., 620.);
        assert_eq!(x.size(340., delta), 370.);
        assert_eq!(x.reversed().size(340., delta), 310.);
        assert_eq!(x.reversed().size(270., delta), 260.);
        assert_eq!(x.size(610., delta), 620.);
        assert_eq!(
            ChannelGrip::new("y", Axis::Horizontal, 120., 400.)
                .reversed()
                .size(160., delta),
            210.
        );
    }
}
