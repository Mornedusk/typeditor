#[cfg(feature = "gpui")]
use crate::contracts::ThemeMode;
#[cfg(feature = "gpui")]
use ::gpui::{
    AnyElement, App, BoxShadow, Div, EntityId, FocusHandle, Role, SharedString, Stateful, Window,
    div, prelude::*, px, rgb, rgba, svg, transparent_black,
};
#[cfg(feature = "gpui")]
use gpui_component::tooltip::Tooltip;
#[cfg(feature = "gpui")]
use std::time::Duration;

#[cfg(feature = "gpui")]
pub fn icon_svg(id: &'static str, size: f32, color: u32) -> ::gpui::Svg {
    svg()
        .path(format!("icons/{id}.svg"))
        .size(px(size))
        .text_color(rgb(color))
}

/// Icon-only actions expose the same localized name to screen readers and hover.
#[cfg(feature = "gpui")]
pub trait IconHint {
    fn icon_hint(self, label: impl Into<SharedString>) -> Self;
}

#[cfg(feature = "gpui")]
impl IconHint for Stateful<Div> {
    fn icon_hint(self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.role(Role::Button)
            .aria_label(label.clone())
            .tooltip(move |window, cx| {
                let text = label.clone();
                Tooltip::element(move |_, _| {
                    let hint = text.clone();
                    div()
                        .debug_selector(move || format!("icon-hint-{hint}"))
                        .child(text.clone())
                })
                .build(window, cx)
            })
            .tooltip_show_delay(Duration::ZERO)
    }
}

/// Shared zero-offset cobalt falloff, painted behind the one-pixel core.
#[cfg(feature = "gpui")]
pub fn focus_ring_shadow(mode: ThemeMode) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), rgba(mode.surfaces().focus_halo_rgba).into())
        .blur_radius(px(3.))
        .spread_radius(px(1.5))
}

/// Apply to a frame that already reserves its border at rest.
#[cfg(feature = "gpui")]
pub fn focus_ring<T: Styled>(frame: T, mode: ThemeMode) -> T {
    frame
        .border_color(rgb(mode.surfaces().focus))
        .shadow(vec![focus_ring_shadow(mode)])
}

#[cfg(feature = "gpui")]
pub fn field_border<T: Styled>(frame: T, mode: ThemeMode, focused: bool) -> T {
    let frame = frame.border(px(super::METRICS.focus_ring_width));
    if focused {
        focus_ring(frame, mode)
    } else {
        frame.border_color(rgb(mode.surfaces().control_border))
    }
}

/// Add pointer feedback without changing the reserved stroke width.
#[cfg(feature = "gpui")]
pub fn control_hover<T: InteractiveElement>(frame: T, mode: ThemeMode) -> T {
    frame.hover(move |d| d.border_color(rgb(mode.surfaces().control_border_hover)))
}

/// Hover must never paint over the focused field's cobalt stroke.
#[cfg(feature = "gpui")]
pub fn interactive_field_border(
    frame: Div,
    field: EntityId,
    mode: ThemeMode,
    focused: bool,
) -> Stateful<Div> {
    // GPUI records hover transitions and invalidates the view by element ID.
    let frame = field_border(frame.id(("field-frame", field)), mode, focused);
    if focused {
        frame
    } else {
        control_hover(frame, mode)
    }
}

/// Apply the field border at layout time to a caller-styled frame.
#[cfg(feature = "gpui")]
#[derive(IntoElement)]
pub struct FocusInputFrame {
    pub field: EntityId,
    pub focus: FocusHandle,
    pub mode: ThemeMode,
    pub frame: Div,
}

#[cfg(feature = "gpui")]
impl ParentElement for FocusInputFrame {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.frame.extend(children);
    }
}

#[cfg(feature = "gpui")]
impl RenderOnce for FocusInputFrame {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        interactive_field_border(
            self.frame,
            self.field,
            self.mode,
            self.focus.is_focused(window),
        )
    }
}

/// Reserve the stroke on unframed buttons so keyboard navigation never reflows content.
#[cfg(feature = "gpui")]
pub fn keyboard_focus<T: Styled + InteractiveElement>(button: T, mode: ThemeMode) -> T {
    button
        .border(px(super::METRICS.focus_ring_width))
        .border_color(transparent_black())
        .focus_visible(move |d| focus_ring(d, mode))
}

#[cfg(feature = "gpui")]
pub fn toggle_frame(
    button: Stateful<Div>,
    mode: ThemeMode,
    host: crate::contracts::Rgb,
    active: bool,
) -> Stateful<Div> {
    let theme = super::Theme::new(mode);
    let hover = theme.hover_surface(host);
    keyboard_focus(button, mode)
        .aria_toggled(active.into())
        .when(active, |d| d.bg(rgb(theme.selected_bg())))
        .when(!active, |d| d.hover(move |d| d.bg(rgb(hover))))
}

#[cfg(feature = "gpui")]
pub fn popup_frame(mode: crate::contracts::ThemeMode) -> ::gpui::Div {
    use ::gpui::{BoxShadow, Styled, black, div, px, rgb};
    let colors = mode.surfaces();
    let alpha = match mode {
        crate::contracts::ThemeMode::Dark => 0.45,
        crate::contracts::ThemeMode::Light => 0.14,
    };
    div()
        .rounded(px(crate::contracts::POPOVER_RADIUS))
        .bg(rgb(colors.popup_bg))
        .border_1()
        .border_color(rgb(super::palette(mode).border_strong))
        .shadow(vec![
            BoxShadow::new(px(0.), px(8.), black().opacity(alpha)).blur_radius(px(24.)),
        ])
}

#[cfg(feature = "gpui")]
pub fn popup_frame_compact(mode: crate::contracts::ThemeMode) -> ::gpui::Div {
    popup_frame(mode)
}

/// Style the actual frame. Input's inherent h() only configures multiline editors.
#[cfg(feature = "gpui")]
pub fn input_frame<T: ::gpui::Styled>(input: T) -> T {
    input
        .h(::gpui::px(30.))
        .rounded(::gpui::px(crate::contracts::CONTROL_RADIUS))
}

/// Synchronize gpui-component 1.2 after its init and on theme or locale changes.
/// The app supplies GPUI and a borrowed ThemeProvider. The optional third
/// argument is a borrowed Translator for component-owned strings.
///
/// ```ignore
/// typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
/// ```
#[macro_export]
macro_rules! sync_gpui_theme {
    ($cx:expr, $theme:expr $(, $bundle:expr)? $(,)?) => {{
        let provider: &dyn $crate::contracts::ThemeProvider = $theme;
        let cx: &mut ::gpui::App = $cx;
        $(
            let translator: &dyn $crate::contracts::Translator = $bundle;
            ::gpui_component::set_locale(match translator.locale() {
                $crate::contracts::Locale::EnUs => "en",
                locale => locale.tag(),
            });
        )?
        let mode = match provider.mode() {
            $crate::contracts::ThemeMode::Dark => ::gpui_component::ThemeMode::Dark,
            $crate::contracts::ThemeMode::Light => ::gpui_component::ThemeMode::Light,
        };
        // Changing mode loads the registered colors. Apply our palette in a
        // separate update so it reaches ThemeTokens and the Base projection.
        if ::gpui_component::Theme::global(cx).mode != mode {
            ::gpui_component::Theme::change(mode, None, cx);
        }
        let reduced = cx.reduce_motion();
        ::gpui_component::Theme::update(cx, |theme| {
            let ui = provider.ui();
            let palette = $crate::tokens::Theme::new(provider.mode());
            let color = |rgb| ::gpui::Hsla::from(::gpui::rgb(rgb));
            let c = &mut theme.colors;
            c.background = color(ui.bg_window);
            c.foreground = color(ui.text_primary);
            c.title_bar = c.background;
            c.status_bar = c.background;
            c.border = color(ui.border_subtle);
            c.title_bar_border = c.border;
            c.status_bar_border = c.border;
            c.window_border = c.border;
            c.input = color(palette.control_border());
            c.scrollbar = ::gpui::transparent_black();
            c.scrollbar_thumb = color(ui.text_muted).opacity($crate::contracts::SCROLLBAR_IDLE_OPACITY);
            c.scrollbar_thumb_hover = color(ui.text_muted).opacity($crate::contracts::SCROLLBAR_HOVER_OPACITY);
            c.switch = c.input;
            c.switch_thumb = color(ui.bg_editor);
            c.ring = color(provider.mode().surfaces().focus);
            c.drag_border = c.ring;
            c.caret = c.ring;
            c.link = color(palette.link());
            c.link_hover = c.link;
            c.link_active = c.link;
            c.primary = color(palette.primary_button_bg(false));
            c.primary_foreground = color(provider.mode().surfaces().primary_button_fg);
            c.primary_hover = color(palette.primary_button_bg(true));
            c.primary_active = color(provider.mode().surfaces().primary_pressed);
            c.button_primary = c.primary;
            c.button_primary_foreground = c.primary_foreground;
            c.button_primary_hover = c.primary_hover;
            c.button_primary_active = c.primary_active;
            c.secondary = color(ui.bg_sidebar);
            c.secondary_foreground = color(ui.text_secondary);
            c.muted = c.secondary;
            c.muted_foreground = color(palette.input_muted());
            c.accent = color(palette.hover_surface(palette.popup_bg()));
            c.accent_foreground = c.foreground;
            // GPUI Base paints the selection over inline objects and custom blocks.
            c.selection = color(ui.accent_brand).opacity(match provider.mode() {
                $crate::contracts::ThemeMode::Dark => 0.32,
                $crate::contracts::ThemeMode::Light => 0.24,
            });
            c.popover = color(palette.popup_bg());
            c.popover_foreground = c.foreground;
            c.secondary_hover = color(ui.bg_elevated);
            c.secondary_active = color(palette.active_surface(ui.bg_sidebar));
            c.button = c.secondary;
            c.button_foreground = c.foreground;
            c.button_hover = c.secondary_hover;
            c.button_active = c.secondary_active;
            c.sidebar = c.secondary;
            c.sidebar_border = c.border;
            c.sidebar_foreground = c.foreground;
            c.sidebar_accent = c.secondary_active;
            c.sidebar_accent_foreground = c.foreground;
            c.sidebar_primary = c.primary;
            c.sidebar_primary_foreground = c.primary_foreground;
            c.list = c.sidebar;
            c.list_head = c.sidebar;
            c.list_even = c.sidebar;
            c.list_hover = color(palette.hover_surface(ui.bg_sidebar));
            c.list_active = c.sidebar_accent;
            c.list_active_border = c.ring;
            // Matched glyphs need text contrast, even on a selected list row.
            c.list_highlight_foreground = color(ui.accent_brand);
            c.tab = theme.transparent;
            c.tab_bar = c.sidebar;
            c.tab_bar_segmented = theme.transparent;
            c.tab_foreground = c.secondary_foreground;
            c.tab_active = color(palette.tab_selected_bg());
            c.tab_active_foreground = c.foreground;
            c.danger = color(ui.diagnostic_error);
            // The component editor resolves its default error text through red.
            c.red = c.danger;
            c.warning = color(ui.diagnostic_warning);
            c.info = color(ui.diagnostic_info);
            c.success = color(ui.diagnostic_success);
            c.danger_foreground = color(ui.bg_editor);
            c.warning_foreground = c.danger_foreground;
            c.info_foreground = c.danger_foreground;
            c.success_foreground = c.danger_foreground;

            let editor = &mut ::std::sync::Arc::make_mut(&mut theme.highlight_theme).style;
            editor.editor_background = Some(color(ui.bg_editor));
            editor.editor_gutter_background = editor.editor_background;
            editor.editor_foreground = Some(color(provider.syntax().text));
            editor.editor_active_line = Some(color(provider.syntax().current_line));
            editor.editor_line_number = Some(c.muted_foreground);
            editor.editor_active_line_number = Some(c.foreground);

            theme.font_size = ::gpui::px(provider.metrics().ui_font_size);
            theme.mono_font_size = ::gpui::px(provider.metrics().editor_font_size);
            theme.radius = ::gpui::px($crate::tokens::BUTTON_RADIUS);
            theme.radius_lg = ::gpui::px($crate::tokens::DIALOG_RADIUS);
            // Our fields paint the halo. Suppress the component library's hard outer band.
            theme.focus_ring = false;
            theme.motion.duration_fast = $crate::tokens::hover_duration(reduced);
        });
    }};
}

/// Use the component's native scroll handles and pointer capture with the
/// same track and capsule geometry as the editor and preview canvases.
#[macro_export]
macro_rules! vertical_scrollbar {
    ($id:expr, $handle:expr, $rgb:expr) => {{
        use $crate::contracts::{
            SCROLLBAR_HOVER_OPACITY, SCROLLBAR_IDLE_OPACITY, SCROLLBAR_MIN_HEIGHT,
            SCROLLBAR_THUMB_WIDTH, SCROLLBAR_TRACK_WIDTH,
        };
        let color = ::gpui::Hsla::from(::gpui::rgb($rgb));
        let thumb = |style: ::gpui_component::scroll::ScrollbarThumbStyle, alpha| {
            style
                .width(::gpui::px(SCROLLBAR_THUMB_WIDTH))
                .radius(::gpui::px(SCROLLBAR_THUMB_WIDTH / 2.))
                .min_length(::gpui::px(SCROLLBAR_MIN_HEIGHT))
                .inset(::gpui::px(
                    (SCROLLBAR_TRACK_WIDTH - SCROLLBAR_THUMB_WIDTH) / 2.,
                ))
                .bg(color.opacity(alpha))
        };
        let track = |style: ::gpui_component::scroll::ScrollbarTrackStyle| {
            style
                .width(::gpui::px(SCROLLBAR_TRACK_WIDTH))
                .bg(::gpui::transparent_black())
        };
        ::gpui::div().absolute().inset_0().child(
            ::gpui_component::scroll::Scrollbar::vertical($handle)
                .id($id)
                .styles(|s| {
                    s.track(track)
                        .track_hover(track)
                        .track_active(track)
                        .thumb(|v| thumb(v, SCROLLBAR_IDLE_OPACITY))
                        .thumb_hover(|v| thumb(v, SCROLLBAR_HOVER_OPACITY))
                        .thumb_active(|v| thumb(v, SCROLLBAR_HOVER_OPACITY))
                }),
        )
    }};
}
