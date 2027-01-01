//! Renderer-independent defaults for the workbench.
//! Switch the small theme handle at paint time. Paper is a separate document concern.
//!
//! ```
//! use typeditor_theme::contracts::{I18nBundle, Locale, TextKey, ThemeMode, ThemeProvider, Translator};
//! use typeditor_theme::tokens::{ISLAND_RADIUS, Theme};
//!
//! let theme = Theme::new(ThemeMode::Dark);
//! let active = theme.pill(true, false);
//! assert_eq!(active.background, Some(theme.tab_selected_bg()));
//! assert_eq!(ISLAND_RADIUS, 8.);
//!
//! let mut strings = I18nBundle::default();
//! assert_eq!(strings.text(TextKey::PinSidebar), "固定");
//! strings.switch(Locale::EnUs, Some(r#"{"Save":"Save File"}"#))?;
//! assert_eq!(strings.text(TextKey::PinSidebar), "Pin");
//! # Ok::<(), typeditor_theme::contracts::CatalogError>(())
//! ```
//! After initialization and successful changes, call
//! `typeditor_theme::sync_gpui_theme!(cx, &theme, &strings)` from the app.

mod chrome;
mod gpui;
#[cfg(feature = "gpui")]
pub use gpui::{
    FocusInputFrame, IconHint, control_hover, field_border, focus_ring, focus_ring_shadow,
    icon_svg, input_frame, interactive_field_border, keyboard_focus, popup_frame,
    popup_frame_compact, toggle_frame,
};
mod locale;
#[cfg(feature = "gpui")]
pub mod scrollbar;
#[cfg(feature = "gpui")]
pub use scrollbar::{ScrollbarThumb, paint_vertical_scrollbar};
#[cfg(test)]
mod tests;
pub use chrome::*;

use crate::contracts::{
    LayoutMetrics, Rgb, SyntaxColorTokens, SyntaxRole, ThemeMode, ThemeProvider, UiColorTokens,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Theme(ThemeMode);

impl Theme {
    pub const fn new(mode: ThemeMode) -> Self {
        Self(mode)
    }
}

impl ThemeProvider for Theme {
    fn mode(&self) -> ThemeMode {
        self.0
    }

    fn ui(&self) -> &UiColorTokens {
        match self.0 {
            ThemeMode::Dark => &DARK_UI,
            ThemeMode::Light => &LIGHT_UI,
        }
    }

    fn syntax(&self) -> &SyntaxColorTokens {
        match self.0 {
            ThemeMode::Dark => &DARK_SYNTAX,
            ThemeMode::Light => &LIGHT_SYNTAX,
        }
    }

    fn metrics(&self) -> &LayoutMetrics {
        &METRICS
    }
}

/// Space to reserve between a focusable frame and a clipping edge.
pub const FOCUS_CLEARANCE: f32 = 4.;

pub const METRICS: LayoutMetrics = LayoutMetrics {
    title_bar_height: 40.0,
    activity_rail_width: RAIL_BUTTON_SIZE + 2. * FOCUS_CLEARANCE,
    sidebar_width: 240.,
    sidebar_min_width: 184.,
    tree_row_height: 24.0,
    tree_indent: 18.0,
    tab_height: 40.0,
    breadcrumb_height: 24.,
    editor_fraction: 0.50,
    editor_min_width: 400.,
    preview_min_width: 320.,
    toolbar_height: 40.0,
    page_margin: 24.,
    page_gap: 16.,
    drawer_height: 180.,
    drawer_min_height: 120.,
    status_bar_height: 26.0,
    spread_min_width: 864.,
    editor_font_size: 13.0,
    editor_line_height: 22.,
    ui_font_size: 13.,
    ui_line_height: 18.2,
    status_font_size: 12.,
    status_line_height: 16.8,
    focus_ring_width: 1.,
};

pub const DARK_UI: UiColorTokens = palette(ThemeMode::Dark);
pub const LIGHT_UI: UiColorTokens = palette(ThemeMode::Light);

const fn palette(mode: ThemeMode) -> UiColorTokens {
    let s = mode.surfaces();
    let (bg_window, bg_sidebar, bg_editor, bg_elevated, bg_canvas, text_primary, hairline) =
        match mode {
            ThemeMode::Dark => (
                0x141518, 0x191A1E, 0x1E1F22, 0x24262C, 0x111215, 0xDFE3EB, 0x2F3136,
            ),
            ThemeMode::Light => (
                0xE4E7EC, 0xEFF1F4, 0xF7F8FA, 0xFBFCFD, 0xE6E9EF, 0x222630, 0xE1E4EA,
            ),
        };
    UiColorTokens {
        bg_window,
        bg_sidebar,
        bg_editor,
        bg_elevated,
        bg_canvas,
        bg_paper: 0xFFFFFF,
        border_subtle: hairline,
        border_strong: match mode {
            ThemeMode::Dark => 0x393B40,
            ThemeMode::Light => 0xCFD4DE,
        },
        text_primary,
        text_secondary: s.neutral,
        text_muted: mode.text_muted(),
        accent_brand: s.blue,
        accent_selected: s.active_bg(bg_editor),
        diagnostic_error: s.crimson,
        diagnostic_warning: s.amber,
        diagnostic_info: s.azure,
        diagnostic_success: s.emerald,
    }
}

pub const DARK_SYNTAX: SyntaxColorTokens = syntax(ThemeMode::Dark);
pub const LIGHT_SYNTAX: SyntaxColorTokens = syntax(ThemeMode::Light);

const fn syntax(mode: ThemeMode) -> SyntaxColorTokens {
    let ui = palette(mode);
    let s = mode.surfaces();
    SyntaxColorTokens {
        current_line: match mode {
            ThemeMode::Dark => 0x24272E,
            ThemeMode::Light => ui.bg_elevated,
        },
        text: ui.text_primary,
        heading: s.blue,
        strong: ui.text_primary,
        emphasis: s.sand,
        reference: s.blue,
        label: s.teal,
        math_delimiter: s.violet,
        math_operator: s.azure,
        math_symbol: s.teal,
        math_variable: ui.text_primary,
        number: s.teal,
        keyword: s.violet,
        function: s.azure,
        string: s.emerald,
        comment: ui.text_muted,
        raw: ui.text_primary,
        link: s.azure,
        punctuation: ui.text_secondary,
        error: s.crimson,
    }
}

impl SyntaxColorTokens {
    /// Roles already reflect the innermost Markup, Math or Code context.
    pub const fn color(&self, role: SyntaxRole) -> Rgb {
        match role {
            SyntaxRole::Text => self.text,
            SyntaxRole::Heading => self.heading,
            SyntaxRole::Strong => self.strong,
            SyntaxRole::Emphasis => self.emphasis,
            SyntaxRole::Reference => self.reference,
            SyntaxRole::Label => self.label,
            SyntaxRole::MathDelimiter => self.math_delimiter,
            SyntaxRole::MathOperator => self.math_operator,
            SyntaxRole::MathSymbol => self.math_symbol,
            SyntaxRole::MathVariable => self.math_variable,
            SyntaxRole::Number => self.number,
            SyntaxRole::Keyword => self.keyword,
            SyntaxRole::Function => self.function,
            SyntaxRole::String => self.string,
            SyntaxRole::Comment => self.comment,
            SyntaxRole::Raw => self.raw,
            SyntaxRole::Link => self.link,
            SyntaxRole::Punctuation => self.punctuation,
            SyntaxRole::Error => self.error,
        }
    }
}
