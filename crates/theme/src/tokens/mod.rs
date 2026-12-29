//! Renderer-independent defaults for the workbench.
//! Switch the small theme handle at paint time. Paper is a separate document concern.
//!
//! ```
//! use typeditor_theme::contracts::{I18nBundle, Locale, TextKey, ThemeMode, ThemeProvider, Translator};
//! use typeditor_theme::tokens::{PILL, SIDEBAR_ISLAND, Theme};
//!
//! let theme = Theme::new(ThemeMode::Dark);
//! let active = theme.ui().pill(true, false);
//! assert_eq!(active.offset_y, 0.);
//! assert_eq!(active.shadow, Some(PILL.shadow));
//! assert_eq!(SIDEBAR_ISLAND.radius, 8.);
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
mod english;
mod gpui;
mod locale;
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

pub const METRICS: LayoutMetrics = LayoutMetrics {
    title_bar_height: 36.,
    activity_rail_width: 44.,
    sidebar_width: 240.,
    sidebar_min_width: 184.,
    sidebar_max_width: 400.,
    tree_row_height: 26.,
    tree_indent: 12.,
    tab_height: 36.,
    breadcrumb_height: 24.,
    editor_fraction: 0.55,
    editor_min_width: 400.,
    preview_min_width: 320.,
    toolbar_height: 32.,
    page_margin: 24.,
    page_gap: 16.,
    drawer_height: 200.,
    drawer_min_height: 120.,
    drawer_max_fraction: 0.45,
    status_bar_height: 24.,
    collapse_sidebar_below: 948.,
    single_pane_below: 764.,
    spread_min_width: 864.,
    editor_font_size: 14.,
    editor_line_height: 22.,
    ui_font_size: 13.,
    ui_line_height: 20.,
    status_font_size: 12.,
    status_line_height: 16.,
    focus_ring_width: 2.,
};

pub const DARK_UI: UiColorTokens = UiColorTokens {
    bg_window: 0x191D23,
    bg_sidebar: 0x1E232B,
    bg_editor: 0x15191F,
    bg_canvas: 0x252B33,
    bg_paper: 0xFFFFFF,
    bg_elevated: 0x273039,
    border_subtle: 0x303741,
    border_strong: 0x53606D,
    text_primary: 0xEDF1F5,
    text_secondary: 0xC0CAD3,
    text_muted: 0x99A7B6,
    accent_brand: 0x239DAD,
    accent_fg: 0x5CD3DC,
    accent_selected: 0x20383E,
    diagnostic_error: 0xFF8D91,
    diagnostic_warning: 0xF1C36C,
    diagnostic_info: 0x89BCFF,
    diagnostic_success: 0x74D4A1,
};

pub const LIGHT_UI: UiColorTokens = UiColorTokens {
    bg_window: 0xF5F7F9,
    bg_sidebar: 0xEFF2F5,
    bg_editor: 0xFFFFFF,
    bg_canvas: 0xE6EBF0,
    bg_paper: 0xFFFFFF,
    bg_elevated: 0xFFFFFF,
    border_subtle: 0xDDE2E8,
    border_strong: 0xA3AFBB,
    text_primary: 0x1A242E,
    text_secondary: 0x455564,
    text_muted: 0x596775,
    accent_brand: 0x239DAD,
    accent_fg: 0x006A75,
    accent_selected: 0xDDF2F4,
    diagnostic_error: 0xB6293D,
    diagnostic_warning: 0x885300,
    diagnostic_info: 0x235EAE,
    diagnostic_success: 0x196C45,
};

pub const DARK_SYNTAX: SyntaxColorTokens = SyntaxColorTokens {
    current_line: 0x202833,
    text: DARK_UI.text_primary,
    heading: 0x91BCFF,
    strong: 0xF4C18B,
    emphasis: 0xE8AFD8,
    reference: 0x64D8C8,
    label: 0xA5C6FF,
    math_delimiter: 0xF0BD78,
    math_operator: 0xF0BD78,
    math_symbol: 0x69DCCF,
    math_variable: 0xB3D7FF,
    number: 0xB3D7FF,
    keyword: 0xC8ACFF,
    function: 0x8EC9FF,
    string: 0xA7D99B,
    comment: DARK_UI.text_muted,
    raw: DARK_UI.text_primary,
    link: DARK_UI.accent_fg,
    punctuation: DARK_UI.text_secondary,
    error: DARK_UI.diagnostic_error,
};

pub const LIGHT_SYNTAX: SyntaxColorTokens = SyntaxColorTokens {
    current_line: 0xF0F5FA,
    text: LIGHT_UI.text_primary,
    heading: 0x2459A8,
    strong: 0x894909,
    emphasis: 0x903971,
    reference: 0x006F66,
    label: 0x325BA0,
    math_delimiter: 0x874B0A,
    math_operator: 0x874B0A,
    math_symbol: 0x006A63,
    math_variable: 0x24578D,
    number: 0x24578D,
    keyword: 0x7040A3,
    function: 0x185F9F,
    string: 0x356A32,
    comment: LIGHT_UI.text_muted,
    raw: LIGHT_UI.text_primary,
    link: LIGHT_UI.accent_fg,
    punctuation: LIGHT_UI.text_secondary,
    error: LIGHT_UI.diagnostic_error,
};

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
