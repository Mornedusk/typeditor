//! Renderer-independent, semantic UI contracts. Theme providers and the
//! application-level locale loader live under the tokens feature.
mod i18n;
pub use i18n::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// Opaque sRGB in 0xRRGGBB format, suitable for gpui::rgb.
pub type Rgb = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiColorTokens {
    pub bg_window: Rgb,
    pub bg_sidebar: Rgb,
    pub bg_editor: Rgb,
    pub bg_canvas: Rgb,
    pub bg_paper: Rgb,
    pub bg_elevated: Rgb,
    pub border_subtle: Rgb,
    pub border_strong: Rgb,
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub text_muted: Rgb,
    pub accent_brand: Rgb,
    pub accent_fg: Rgb,
    pub accent_selected: Rgb,
    pub diagnostic_error: Rgb,
    pub diagnostic_warning: Rgb,
    pub diagnostic_info: Rgb,
    pub diagnostic_success: Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxRole {
    Text,
    Heading,
    Strong,
    Emphasis,
    Reference,
    Label,
    MathDelimiter,
    MathOperator,
    MathSymbol,
    MathVariable,
    Number,
    Keyword,
    Function,
    String,
    Comment,
    Raw,
    Link,
    Punctuation,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxColorTokens {
    pub current_line: Rgb,
    pub text: Rgb,
    pub heading: Rgb,
    pub strong: Rgb,
    pub emphasis: Rgb,
    pub reference: Rgb,
    pub label: Rgb,
    pub math_delimiter: Rgb,
    pub math_operator: Rgb,
    pub math_symbol: Rgb,
    pub math_variable: Rgb,
    pub number: Rgb,
    pub keyword: Rgb,
    pub function: Rgb,
    pub string: Rgb,
    pub comment: Rgb,
    pub raw: Rgb,
    pub link: Rgb,
    pub punctuation: Rgb,
    pub error: Rgb,
}

/// Dimensions are logical pixels. Fraction fields are in [0, 1].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutMetrics {
    pub title_bar_height: f32,
    pub activity_rail_width: f32,
    pub sidebar_width: f32,
    pub sidebar_min_width: f32,
    pub sidebar_max_width: f32,
    pub tree_row_height: f32,
    pub tree_indent: f32,
    pub tab_height: f32,
    pub breadcrumb_height: f32,
    pub editor_fraction: f32,
    pub editor_min_width: f32,
    pub preview_min_width: f32,
    pub toolbar_height: f32,
    pub page_margin: f32,
    pub page_gap: f32,
    pub drawer_height: f32,
    pub drawer_min_height: f32,
    pub drawer_max_fraction: f32,
    pub status_bar_height: f32,
    pub collapse_sidebar_below: f32,
    pub single_pane_below: f32,
    pub spread_min_width: f32,
    pub editor_font_size: f32,
    pub editor_line_height: f32,
    pub ui_font_size: f32,
    pub ui_line_height: f32,
    pub status_font_size: f32,
    pub status_line_height: f32,
    pub focus_ring_width: f32,
}

pub trait ThemeProvider {
    fn mode(&self) -> ThemeMode;
    fn ui(&self) -> &UiColorTokens;
    fn syntax(&self) -> &SyntaxColorTokens;
    fn metrics(&self) -> &LayoutMetrics;
}
