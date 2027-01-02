mod buttons;
#[cfg(test)]
mod tests;

use ::gpui::{
    Div, ElementId, Role, SharedString, Stateful, StyleRefinement, div, prelude::*, px, rgb,
};
use gpui_component::tooltip::Tooltip;
use std::time::Duration;

use crate::{
    contracts::{BUTTON_RADIUS, CHECKBOX_RADIUS, Rgb, ThemeMode, ThemeProvider},
    tokens::{IconHint, Theme, icon_svg, keyboard_focus},
};

pub use buttons::{ButtonVariant, ToggleVariant, UiButton, UiToggle};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ControlSize {
    Xs,
    Sm,
    #[default]
    Md,
    Lg,
}

impl ControlSize {
    pub const fn height(self) -> f32 {
        match self {
            Self::Xs => 20.,
            Self::Sm => 24.,
            Self::Md => 26.,
            Self::Lg => 28.,
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            Self::Xs => 12.,
            Self::Sm => 14.,
            Self::Md | Self::Lg => 16.,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextSize {
    Xs,
    Sm,
    #[default]
    Md,
    Lg,
}

impl TextSize {
    pub const fn px(self) -> f32 {
        match self {
            Self::Xs => 11.,
            Self::Sm => 12.,
            Self::Md => 13.,
            Self::Lg => 14.,
        }
    }
}

struct Control {
    id: ElementId,
    mode: ThemeMode,
    host: Rgb,
    label: SharedString,
    size: ControlSize,
    text_size: TextSize,
    disabled: Option<SharedString>,
}

#[derive(Clone, Copy)]
struct Paint {
    foreground: Rgb,
    background: Option<Rgb>,
    border: Option<Rgb>,
    hover: Rgb,
    hover_border: Option<Rgb>,
    pressed: Rgb,
}

impl Paint {
    fn hover_style(self, style: StyleRefinement) -> StyleRefinement {
        let style = style.bg(rgb(self.hover));
        if let Some(color) = self.hover_border {
            style.border_color(rgb(color))
        } else {
            style
        }
    }

    fn apply(self, frame: Stateful<Div>, enabled: bool) -> Stateful<Div> {
        frame
            .text_color(rgb(self.foreground))
            .when_some(self.background, |d, color| d.bg(rgb(color)))
            .when_some(self.border, |d, color| d.border_color(rgb(color)))
            .when(enabled, |d| {
                d.hover(move |d| self.hover_style(d))
                    .active(move |d| d.bg(rgb(self.pressed)))
            })
    }
}

impl Control {
    fn new(
        id: impl Into<ElementId>,
        mode: ThemeMode,
        host: Rgb,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            mode,
            host,
            label: label.into(),
            size: ControlSize::default(),
            text_size: TextSize::default(),
            disabled: None,
        }
    }

    fn theme(&self) -> Theme {
        Theme::new(self.mode)
    }

    fn enabled(&self) -> bool {
        self.disabled.is_none()
    }

    fn paint(&self) -> Paint {
        let theme = self.theme();
        let ui = theme.ui();
        // Keep the neutral pressed fill clear of both the selected wash and the focus stroke.
        let press_base = match self.mode {
            ThemeMode::Dark => ui.bg_window,
            ThemeMode::Light => ui.bg_elevated,
        };
        Paint {
            foreground: if self.enabled() {
                ui.text_primary
            } else {
                ui.text_muted
            },
            background: None,
            border: None,
            hover: theme.hover_surface(self.host),
            hover_border: None,
            pressed: theme.active_surface(press_base),
        }
    }

    fn base(&self, icon_only: bool) -> Stateful<Div> {
        let height = px(self.size.height());
        div()
            .id(self.id.clone())
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .whitespace_nowrap()
            .gap(px(6.))
            .h(height)
            .rounded(px(BUTTON_RADIUS))
            .text_size(px(self.text_size.px()))
            .when(icon_only, |d| d.w(height))
            .when(!icon_only, |d| d.px(px(8.)))
    }

    fn focus(&self, frame: Stateful<Div>) -> Stateful<Div> {
        if self.enabled() {
            keyboard_focus(frame, self.mode)
        } else {
            frame.border(px(crate::tokens::METRICS.focus_ring_width))
        }
    }

    fn semantics(&self, frame: Stateful<Div>, role: Role, hint: bool) -> Stateful<Div> {
        match (&self.disabled, hint) {
            (Some(reason), _) => frame
                .role(role)
                .aria_label(self.label.clone())
                .aria_description(reason.clone())
                .a11y_synthetic_children(|tree| tree.parent_node().set_disabled())
                .cursor_default(),
            (None, _) => frame.tab_index(0).cursor_pointer().map(|d| {
                if hint && role == Role::Button {
                    return d.icon_hint(self.label.clone());
                }
                d.role(role).aria_label(self.label.clone()).when(hint, |d| {
                    let label = self.label.clone();
                    d.tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                        .tooltip_show_delay(Duration::ZERO)
                })
            }),
        }
    }

    fn disabled_hint(&self, frame: Stateful<Div>) -> Stateful<Div> {
        frame.when_some(self.disabled.clone(), |d, reason| {
            d.tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
        })
    }

    fn caption(&self) -> Div {
        div().min_w_0().truncate().child(self.label.clone())
    }
}

macro_rules! control_builders {
    () => {
        pub fn size(mut self, size: ControlSize) -> Self {
            self.control.size = size;
            self
        }

        pub fn text_size(mut self, size: TextSize) -> Self {
            self.control.text_size = size;
            self
        }

        pub fn disabled(mut self, reason: impl Into<SharedString>) -> Self {
            self.control.disabled = Some(reason.into());
            self
        }
    };
}

use control_builders;

pub struct UiDisclosure {
    control: Control,
    expanded: bool,
    show_label: bool,
}

impl UiDisclosure {
    pub fn new(
        id: impl Into<ElementId>,
        mode: ThemeMode,
        host: Rgb,
        label: impl Into<SharedString>,
        expanded: bool,
    ) -> Self {
        Self {
            control: Control::new(id, mode, host, label),
            expanded,
            show_label: false,
        }
    }

    control_builders!();

    pub fn with_label(mut self) -> Self {
        self.show_label = true;
        self
    }

    pub fn frame(self) -> Stateful<Div> {
        self.styled_frame(self.control.paint(), false, false)
    }

    fn styled_frame(&self, paint: Paint, icon_only: bool, hint: bool) -> Stateful<Div> {
        let control = &self.control;
        let frame = control.focus(control.base(icon_only));
        control
            .semantics(paint.apply(frame, control.enabled()), Role::Button, hint)
            .aria_expanded(self.expanded)
    }

    pub fn build(self) -> Stateful<Div> {
        let paint = self.control.paint();
        let glyph = if self.expanded {
            "chevron-down"
        } else {
            "chevron-right"
        };
        self.control
            .disabled_hint(self.styled_frame(paint, !self.show_label, !self.show_label))
            .child(icon_svg(glyph, self.control.size.icon_size(), paint.foreground).flex_shrink_0())
            .when(self.show_label, |d| d.child(self.control.caption()))
    }
}

const CHECKBOX_EDGE: f32 = 14.;

pub struct UiCheckbox {
    control: Control,
    checked: bool,
}

impl UiCheckbox {
    pub fn new(
        id: impl Into<ElementId>,
        mode: ThemeMode,
        host: Rgb,
        label: impl Into<SharedString>,
        checked: bool,
    ) -> Self {
        Self {
            control: Control::new(id, mode, host, label),
            checked,
        }
    }

    control_builders!();

    pub fn square(&self) -> Div {
        let control = &self.control;
        let s = control.mode.surfaces();
        let filled = self.checked && control.enabled();
        let (background, border, foreground) = if filled {
            let fill = if control.mode == ThemeMode::Dark && control.host == s.popup_bg {
                s.primary_hover
            } else {
                s.primary
            };
            (fill, s.primary_border.unwrap_or(fill), s.primary_button_fg)
        } else {
            (
                s.input_bg,
                s.checkbox_border,
                control.theme().ui().text_muted,
            )
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .size(px(CHECKBOX_EDGE))
            .rounded(px(CHECKBOX_RADIUS))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(background))
            .when(self.checked, |d| {
                d.child(icon_svg("check", 12., foreground))
            })
    }

    fn styled_frame(&self, square: Div) -> Stateful<Div> {
        let control = &self.control;
        let frame = control.focus(control.base(false).px(px(0.)).justify_start());
        let frame = control.paint().apply(frame, control.enabled());
        control
            .semantics(frame, Role::CheckBox, false)
            .aria_toggled(self.checked.into())
            .child(square)
    }

    pub fn frame(self) -> Stateful<Div> {
        self.styled_frame(self.square())
    }

    /// Decorate the square itself while keeping the accessible checkbox frame.
    pub fn frame_with_square(self, decorate: impl FnOnce(Div) -> Div) -> Stateful<Div> {
        self.styled_frame(decorate(self.square()))
    }

    pub fn build(self) -> Stateful<Div> {
        self.control
            .disabled_hint(self.styled_frame(self.square()))
            .child(self.control.caption())
    }
}
