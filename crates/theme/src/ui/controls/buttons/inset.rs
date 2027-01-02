use super::{Control, Paint, UiButton, UiToggle};
use crate::{
    contracts::ROW_RADIUS,
    tokens::{METRICS, focus_ring},
};
use gpui::{Div, FocusHandle, Role, Stateful, Window, prelude::*, px, rgb, transparent_black};

impl UiButton {
    /// Use a caller-provided face inside a full-size hit target.
    pub fn inset_face(self, face: Div, focus: &FocusHandle, w: &Window) -> Stateful<Div> {
        self.control
            .inset_face(face, focus, w, self.paint(), self.content.icon_only, None)
    }
}

impl UiToggle {
    /// Use a caller-provided face that carries selection and keyboard focus.
    pub fn inset_face(self, face: Div, focus: &FocusHandle, w: &Window) -> Stateful<Div> {
        self.control.inset_face(
            face,
            focus,
            w,
            self.paint(),
            self.content.icon_only,
            Some(self.active),
        )
    }
}

impl Control {
    fn inset_face(
        &self,
        face: Div,
        focus: &FocusHandle,
        w: &Window,
        paint: Paint,
        hint: bool,
        toggled: Option<bool>,
    ) -> Stateful<Div> {
        let focused = self.enabled() && focus.is_focused(w) && w.last_input_was_keyboard();
        let background = if toggled == Some(true) {
            Some(self.theme().selected_bg())
        } else {
            paint.background
        };
        let face = face
            .min_w_0()
            .rounded(px(ROW_RADIUS))
            .border(px(METRICS.focus_ring_width))
            .border_color(transparent_black())
            .when_some(background, |d, fill| d.bg(rgb(fill)))
            .when(focused, |d| focus_ring(d, self.mode));
        let frame = self
            .base(false)
            .track_focus(focus)
            .min_w(px(self.size.height()))
            .flex_shrink_1()
            .px_0()
            .rounded(px(ROW_RADIUS));
        let paint = Paint {
            background: None,
            border: None,
            ..paint
        };
        self.semantics(paint.apply(frame, self.enabled()), Role::Button, hint)
            .when_some(toggled, |d, active| d.aria_toggled(active.into()))
            .child(face)
    }
}
