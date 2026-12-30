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
//! assert_eq!(ISLAND_RADIUS, 10.);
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
#[cfg(feature = "gpui")]
pub use gpui::{input_frame, popup_frame, popup_frame_compact};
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

pub const METRICS: LayoutMetrics = LayoutMetrics {
    title_bar_height: 40.0,
    activity_rail_width: 40.0,
    sidebar_width: 240.,
    sidebar_min_width: 184.,
    tree_row_height: 24.0,
    tree_indent: 18.0,
    tab_height: 40.0,
    breadcrumb_height: 24.,
    editor_fraction: 0.55,
    editor_min_width: 400.,
    preview_min_width: 320.,
    toolbar_height: 40.0,
    page_margin: 24.,
    page_gap: 16.,
    drawer_height: 200.,
    drawer_min_height: 120.,
    status_bar_height: 32.0,
    spread_min_width: 864.,
    editor_font_size: 13.0,
    editor_line_height: 22.,
    ui_font_size: 13.,
    ui_line_height: 18.2,
    status_font_size: 12.,
    status_line_height: 16.8,
    focus_ring_width: 2.,
};

pub const DARK_UI: UiColorTokens = UiColorTokens {
    bg_window: 0x26282C,
    bg_sidebar: 0x191A1C,
    bg_editor: 0x191A1C,
    bg_canvas: 0x131417,
    bg_paper: 0xFFFFFF,
    bg_elevated: 0x212326,
    border_subtle: 0x26282C,
    border_strong: 0x40434A,
    text_primary: 0xD1D3D9,
    text_secondary: 0x9FA2A8,
    text_muted: 0x8C8F95,
    accent_brand: 0x3871E1,
    accent_fg: 0x70CDD5,
    accent_selected: 0x2A4371,
    diagnostic_error: 0xF57E84,
    diagnostic_warning: 0xD59637,
    diagnostic_info: 0x548AF7,
    diagnostic_success: 0x6DB083,
};

pub const LIGHT_UI: UiColorTokens = UiColorTokens {
    bg_window: 0xEBECF0,
    bg_sidebar: 0xFFFFFF,
    bg_editor: 0xFFFFFF,
    bg_canvas: 0xE6E8EC,
    bg_paper: 0xFFFFFF,
    bg_elevated: 0xF7F8F9,
    border_subtle: 0xE9EAEE,
    border_strong: 0xD1D3D9,
    text_primary: 0x000000,
    text_secondary: 0x5F6269,
    text_muted: 0x6C707E,
    accent_brand: 0x3871E1,
    accent_fg: 0x006A75,
    accent_selected: 0xD0DFFE,
    diagnostic_error: 0xC54E58,
    diagnostic_warning: 0xA56906,
    diagnostic_info: 0x3871E1,
    diagnostic_success: 0x338555,
};

pub const DARK_SYNTAX: SyntaxColorTokens = SyntaxColorTokens {
    current_line: 0x1F2024,
    text: 0xBCBEC4,
    heading: 0xCF8E6D,
    strong: 0xDFE1E5,
    emphasis: 0xCF8E6D,
    reference: 0x71A1FE,
    label: 0x71A1FE,
    math_delimiter: 0xCF8E6D,
    math_operator: 0x56A8F5,
    math_symbol: 0x2AACB8,
    math_variable: 0xBCBEC4,
    number: 0x2AACB8,
    keyword: 0xCF8E6D,
    function: 0x56A8F5,
    string: 0x6AAB73,
    comment: 0x7E8289,
    raw: 0xBCBEC4,
    link: 0x71A1FE,
    punctuation: 0x9FA2A8,
    error: 0xF57E84,
};

pub const LIGHT_SYNTAX: SyntaxColorTokens = SyntaxColorTokens {
    current_line: 0xF5F8FE,
    text: 0x080808,
    heading: 0x871094,
    strong: 0x000000,
    emphasis: 0x871094,
    reference: 0x2F5EB9,
    label: 0x2F5EB9,
    math_delimiter: 0x0033B3,
    math_operator: 0x00627A,
    math_symbol: 0x1750EB,
    math_variable: 0x080808,
    number: 0x1750EB,
    keyword: 0x0033B3,
    function: 0x00627A,
    string: 0x067D17,
    comment: 0x767676,
    raw: 0x080808,
    link: 0x2F5EB9,
    punctuation: 0x5F6269,
    error: 0xC54E58,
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
