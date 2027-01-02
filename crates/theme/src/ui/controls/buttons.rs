mod inset;

use super::{Control, ControlSize, Paint, TextSize, control_builders};
use crate::{
    contracts::{BUTTON_RADIUS, Rgb, ThemeMode, ThemeProvider},
    tokens::{METRICS, PILL, Theme, focus_ring_shadow, icon_svg, keyboard_focus, toggle_frame},
};
use ::gpui::{
    BoxShadow, Div, ElementId, FontWeight, Role, SharedString, Stateful, StyleRefinement,
    prelude::*, px, rgb, transparent_black,
};
use gpui_component::{
    Disableable, FocusableExt, Sizable,
    button::{Button, ButtonVariants},
};
use std::time::Duration;

fn button_focus<T: Styled + InteractiveElement>(
    frame: T,
    variant: ButtonVariant,
    mode: ThemeMode,
    host: Rgb,
) -> T {
    if matches!(variant, ButtonVariant::Primary | ButtonVariant::DangerSolid) {
        frame
            .border(px(METRICS.focus_ring_width))
            .border_color(transparent_black())
            .focus_visible(move |d| primary_focus_style(d, mode, host))
    } else {
        keyboard_focus(frame, mode)
    }
}

pub(super) fn primary_focus_style(
    style: StyleRefinement,
    mode: ThemeMode,
    host: Rgb,
) -> StyleRefinement {
    let width = px(METRICS.focus_ring_width);
    let stroke =
        BoxShadow::new(px(0.), px(0.), rgb(mode.surfaces().focus).into()).spread_radius(width);
    // GPUI paints shadows in the supplied order.
    style
        .border_color(rgb(host))
        .shadow(vec![focus_ring_shadow(mode), stroke])
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Ghost,
    Outlined,
    Primary,
    Danger,
    DangerSolid,
}

impl ButtonVariant {
    /// Effective background at rest, on hover, and during a press.
    pub fn fills(self, mode: ThemeMode, host: Rgb) -> [Rgb; 3] {
        let theme = Theme::new(mode);
        let s = mode.surfaces();
        match self {
            Self::Primary => return [s.primary, s.primary_hover, s.primary_pressed],
            Self::Danger => return [host, s.diff_deleted, s.diff_deleted_emphasis],
            Self::DangerSolid => {
                return match mode {
                    ThemeMode::Dark => [0xC9434E, 0xCD454F, 0xC44149],
                    ThemeMode::Light => [0xBA3740, 0xC53E47, 0xB0303A],
                };
            }
            Self::Ghost | Self::Outlined => {}
        }
        let pressed = if mode == ThemeMode::Dark && host == theme.ui().bg_elevated {
            theme.selected_bg()
        } else {
            theme.active_surface(host)
        };
        [host, theme.hover_surface(host), pressed]
    }

    fn paint(self, control: &Control) -> Paint {
        let mut paint = control.paint();
        let s = control.mode.surfaces();
        if control.enabled() {
            let [rest, hover, pressed] = self.fills(control.mode, control.host);
            paint.hover = hover;
            paint.pressed = pressed;
            match self {
                Self::Ghost => {}
                Self::Outlined => {
                    paint.border = Some(s.control_border);
                    paint.hover_border = Some(s.control_border_hover);
                }
                Self::Primary | Self::DangerSolid => {
                    paint.background = Some(rest);
                    if self == Self::Primary {
                        paint.border = s.primary_border;
                    }
                    paint.foreground = s.primary_button_fg;
                }
                Self::Danger => paint.foreground = s.crimson,
            }
        } else if matches!(self, Self::Outlined | Self::Primary | Self::DangerSolid) {
            paint.border = Some(s.control_border);
        }
        paint
    }
}

#[derive(Default)]
struct ButtonContent {
    icon: Option<&'static str>,
    icon_only: bool,
    icon_size: Option<f32>,
}

impl ButtonContent {
    fn icon_size(&self, control: &Control) -> f32 {
        self.icon_size.unwrap_or(control.size.icon_size())
    }

    fn apply(&self, control: &Control, frame: Stateful<Div>, foreground: Rgb) -> Stateful<Div> {
        frame
            .when_some(self.icon, |d, glyph| {
                d.child(icon_svg(glyph, self.icon_size(control), foreground).flex_shrink_0())
            })
            .when(!self.icon_only, |d| d.child(control.caption()))
    }
}

macro_rules! icon_builders {
    () => {
        pub fn icon(mut self, glyph: &'static str) -> Self {
            self.content.icon = Some(glyph);
            self.content.icon_only = false;
            self
        }

        pub fn icon_only(mut self, glyph: &'static str) -> Self {
            self.content.icon = Some(glyph);
            self.content.icon_only = true;
            self
        }

        pub fn icon_size(mut self, size: f32) -> Self {
            self.content.icon_size = Some(size);
            self
        }
    };
}

pub struct UiButton {
    control: Control,
    variant: ButtonVariant,
    content: ButtonContent,
}

impl UiButton {
    pub fn new(
        id: impl Into<ElementId>,
        mode: ThemeMode,
        host: Rgb,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            control: Control::new(id, mode, host, label),
            variant: ButtonVariant::default(),
            content: ButtonContent::default(),
        }
    }

    control_builders!();
    icon_builders!();

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub(super) fn paint(&self) -> Paint {
        let mut paint = self.variant.paint(&self.control);
        if self.variant == ButtonVariant::Ghost && self.content.icon_only && self.control.enabled()
        {
            paint.foreground = self.control.theme().ui().text_secondary;
        }
        paint
    }

    fn styled_frame(&self, paint: Paint, hint: bool) -> Stateful<Div> {
        let control = &self.control;
        let frame = control.base(self.content.icon_only);
        let frame = if control.enabled() {
            button_focus(frame, self.variant, control.mode, control.host)
        } else {
            control.focus(frame)
        };
        control.semantics(paint.apply(frame, control.enabled()), Role::Button, hint)
    }

    /// Use caller-provided children and tooltip.
    pub fn frame(self) -> Stateful<Div> {
        self.styled_frame(self.paint(), false)
    }

    pub fn build(self) -> Stateful<Div> {
        let paint = self.paint();
        let frame = self
            .control
            .disabled_hint(self.styled_frame(paint, self.content.icon_only));
        self.content.apply(&self.control, frame, paint.foreground)
    }

    /// Build the component button required by dropdown menu and popover triggers.
    pub fn trigger(self) -> Button {
        let paint = self.paint();
        let control = self.control;
        let edge = px(control.size.height());
        let button = Button::new(control.id.clone())
            .compact()
            .with_size(edge)
            .h(edge)
            .when(self.content.icon_only, |d| d.w(edge).px(px(0.)))
            .when(!self.content.icon_only, |d| d.px(px(8.)))
            .rounded(px(BUTTON_RADIUS))
            .focus_ring(false)
            .accessibility_label(control.label.clone());
        let button = match self.variant {
            ButtonVariant::Ghost | ButtonVariant::Danger => button.ghost(),
            ButtonVariant::Outlined => button.outline(),
            ButtonVariant::DangerSolid if control.enabled() => button
                .danger()
                .when_some(paint.background, |d, color| d.bg(rgb(color))),
            ButtonVariant::Primary | ButtonVariant::DangerSolid => button.primary(),
        };
        let button = if let Some(reason) = control.disabled.clone() {
            button.disabled(true).tab_stop(false).tooltip(reason)
        } else {
            button_focus(button, self.variant, control.mode, control.host)
                .tab_index(0)
                .active(move |d| d.bg(rgb(paint.pressed)).text_color(rgb(paint.foreground)))
                .when(self.content.icon_only, |d| {
                    d.tooltip(control.label.clone())
                        .tooltip_show_delay(Duration::ZERO)
                })
        };
        // Button replays instance fills over its selected and open styles.
        button
            .text_color(rgb(paint.foreground))
            .when_some(paint.border, |d, color| d.border_color(rgb(color)))
            .when_some(self.content.icon, |d, glyph| {
                d.child(
                    icon_svg(glyph, self.content.icon_size(&control), paint.foreground)
                        .flex_shrink_0(),
                )
            })
            .when(!self.content.icon_only, |d| {
                d.child(
                    control
                        .caption()
                        .text_size(px(control.text_size.px()))
                        .text_color(rgb(paint.foreground)),
                )
            })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToggleVariant {
    #[default]
    Ghost,
    Outlined,
    Segmented,
}

pub struct UiToggle {
    control: Control,
    variant: ToggleVariant,
    content: ButtonContent,
    active: bool,
}

impl UiToggle {
    pub fn new(
        id: impl Into<ElementId>,
        mode: ThemeMode,
        host: Rgb,
        label: impl Into<SharedString>,
        active: bool,
    ) -> Self {
        Self {
            control: Control::new(id, mode, host, label),
            variant: ToggleVariant::default(),
            content: ButtonContent::default(),
            active,
        }
    }

    control_builders!();
    icon_builders!();

    pub fn variant(mut self, variant: ToggleVariant) -> Self {
        self.variant = variant;
        self
    }

    pub(super) fn paint(&self) -> Paint {
        let control = &self.control;
        let theme = control.theme();
        let mut paint = control.paint();
        if self.variant == ToggleVariant::Outlined {
            paint.border = Some(theme.control_border());
        }
        if self.variant == ToggleVariant::Segmented {
            let pill = theme.pill(self.active, false);
            paint.background = pill.background;
            paint.border = pill.border;
            if control.enabled() {
                paint.foreground = pill.foreground;
            }
            if self.active {
                paint.hover = theme.tab_selected_bg();
                paint.pressed = theme.tab_selected_bg();
            }
        } else {
            if control.enabled() {
                paint.foreground = control.mode.surfaces().neutral;
            }
            if self.active {
                paint.pressed = theme.selected_bg();
                if !control.enabled() {
                    paint.background = Some(paint.pressed);
                }
            }
        }
        paint
    }

    fn styled_frame(&self, paint: Paint, hint: bool) -> Stateful<Div> {
        let control = &self.control;
        let frame = control.base(self.content.icon_only);
        if self.variant == ToggleVariant::Segmented {
            let pill = control.theme().pill(self.active, false);
            let frame = control
                .focus(frame)
                .rounded(px(PILL.radius))
                .font_weight(FontWeight(f32::from(pill.weight)))
                .when(!self.content.icon_only, |d| d.px(px(PILL.padding_x)));
            control
                .semantics(paint.apply(frame, control.enabled()), Role::Tab, hint)
                .aria_selected(self.active)
        } else {
            let frame = if control.enabled() {
                toggle_frame(frame, control.mode, control.host, self.active)
                    .active(move |d| d.bg(rgb(paint.pressed)))
            } else {
                control.focus(frame).aria_toggled(self.active.into())
            };
            control.semantics(paint.apply(frame, false), Role::Button, hint)
        }
    }

    /// Use caller-provided children and tooltip.
    pub fn frame(self) -> Stateful<Div> {
        self.styled_frame(self.paint(), false)
    }

    pub fn build(self) -> Stateful<Div> {
        let paint = self.paint();
        let frame = self
            .control
            .disabled_hint(self.styled_frame(paint, self.content.icon_only));
        self.content.apply(&self.control, frame, paint.foreground)
    }
}
