//! Renderer-independent, semantic UI contracts. Theme providers and the
//! application-level locale loader live under the tokens feature.
mod i18n;
pub mod motion;

pub use i18n::*;
pub use motion::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// Opaque sRGB in 0xRRGGBB format, suitable for gpui::rgb.
pub type Rgb = u32;

/// Shared workbench dimensions in logical pixels.
pub const ISLAND_RADIUS: f32 = 10.;
pub const ISLAND_GAP: f32 = 6.;
/// Horizontal inset shared by pane headers, controls and content.
pub const PANE_PADDING_X: f32 = 8.;
/// Center workspace height reserved when sizing the bottom drawer.
pub const WORKSPACE_MIN_HEIGHT: f32 = 160.;
pub const ROW_INSET: f32 = 4.;
pub const ROW_RADIUS: f32 = 4.;
pub const BUTTON_RADIUS: f32 = 4.;
pub const TAB_RADIUS: f32 = 6.;
pub const POPOVER_RADIUS: f32 = 10.;
pub const DIALOG_RADIUS: f32 = 10.;

/// Shared scrollbar dimensions in logical pixels and thumb opacity.
pub const SCROLLBAR_TRACK_WIDTH: f32 = 10.;
pub const SCROLLBAR_THUMB_WIDTH: f32 = 6.;
pub const SCROLLBAR_MIN_HEIGHT: f32 = 28.;
pub const SCROLLBAR_IDLE_OPACITY: f32 = 0.85;
pub const SCROLLBAR_HOVER_OPACITY: f32 = 1.;

/// Resolved surface and icon colors. Fields ending in `_rgba` store
/// 0xRRGGBBAA overlays for gpui::rgba. All other colors are opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceTokens {
    pub popup_bg: Rgb,
    pub popup_border: Rgb,
    pub toolbar_hover_rgba: u32,
    pub toolbar_selected: Rgb,
    pub toolbar_selected_hover: Rgb,
    pub tree_selected_inactive: Rgb,
    pub selection_bg: Rgb,
    pub selection_fg: Rgb,
    /// Shared by the preview beacon and editor pulse for bidirectional jumps.
    pub jump_beacon: Rgb,
    pub diff_inserted: Rgb,
    /// Removed text uses the low-saturation red conflict surface.
    pub diff_deleted: Rgb,
    /// Composited over the editor background, including the light overlay.
    pub inlay_bg: Rgb,
    pub inlay_fg: Rgb,
    pub gutter_line_number: Rgb,
    pub gutter_border: Rgb,
    pub dark_paper_bg: Rgb,
    pub file_icon_folder: Rgb,
    pub file_icon_typst: Rgb,
    pub file_icon_bib: Rgb,
    pub file_icon_image: Rgb,
    pub file_icon_pdf: Rgb,
    pub primary_button_fg: Rgb,
    pub resize_hover_rgba: u32,
    pub modal_scrim_rgba: u32,
}

impl ThemeMode {
    pub const fn surfaces(self) -> SurfaceTokens {
        match self {
            Self::Dark => SurfaceTokens {
                popup_bg: 0x26282C,
                popup_border: 0x33353B,
                toolbar_hover_rgba: 0xFFFFFF17,
                toolbar_selected: 0x2E4D89,
                toolbar_selected_hover: 0x2F5EB9,
                tree_selected_inactive: 0x33353B,
                selection_bg: 0x2A4371,
                selection_fg: 0xDFE1E5,
                jump_beacon: 0xFF5A36,
                diff_inserted: 0x294436,
                diff_deleted: 0x45302B,
                inlay_bg: 0x393B40,
                inlay_fg: 0xA2A5AA,
                gutter_line_number: 0x7F8389,
                gutter_border: 0x26282C,
                dark_paper_bg: 0x191A1C,
                file_icon_folder: 0xCED0D6,
                file_icon_typst: 0x70CDD5,
                file_icon_bib: 0x71A1FE,
                file_icon_image: 0x548AF7,
                file_icon_pdf: 0xF06A6C,
                primary_button_fg: 0xFFFFFF,
                resize_hover_rgba: 0x3871E155,
                modal_scrim_rgba: 0x00000066,
            },
            Self::Light => SurfaceTokens {
                popup_bg: 0xFFFFFF,
                popup_border: 0xD1D3D9,
                toolbar_hover_rgba: 0x00000012,
                toolbar_selected: 0xD0DFFE,
                toolbar_selected_hover: 0xBDD3FF,
                tree_selected_inactive: 0xE9EAEE,
                selection_bg: 0xE3EBFE,
                selection_fg: 0x000000,
                jump_beacon: 0xE5481F,
                diff_inserted: 0xBEE6BE,
                diff_deleted: 0xFFD5CC,
                inlay_bg: 0xEDEDED,
                inlay_fg: 0x696B71,
                gutter_line_number: 0x737680,
                gutter_border: 0xEBECF0,
                dark_paper_bg: 0x191A1C,
                file_icon_folder: 0x6C707E,
                file_icon_typst: 0x006A75,
                file_icon_bib: 0x2F5EB9,
                file_icon_image: 0x3574F0,
                file_icon_pdf: 0xD9383A,
                primary_button_fg: 0xFFFFFF,
                resize_hover_rgba: 0x3871E144,
                modal_scrim_rgba: 0x00000033,
            },
        }
    }
}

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
    pub status_bar_height: f32,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_resolve_opaque_colors_and_alpha_overlays_by_mode() {
        const DARK: SurfaceTokens = ThemeMode::Dark.surfaces();
        const LIGHT: SurfaceTokens = ThemeMode::Light.surfaces();
        assert_eq!((DARK.popup_bg, LIGHT.popup_bg), (0x26282C, 0xFFFFFF));
        assert_eq!(
            (DARK.selection_bg, LIGHT.selection_bg),
            (0x2A4371, 0xE3EBFE)
        );
        assert_eq!(
            (DARK.selection_fg, LIGHT.selection_fg),
            (0xDFE1E5, 0x000000)
        );
        assert_eq!((DARK.jump_beacon, LIGHT.jump_beacon), (0xFF5A36, 0xE5481F));
        assert_eq!((DARK.inlay_bg, LIGHT.inlay_bg), (0x393B40, 0xEDEDED));
        assert_eq!(
            (DARK.diff_deleted, LIGHT.diff_deleted),
            (0x45302B, 0xFFD5CC)
        );
        assert_eq!(
            (DARK.file_icon_typst, LIGHT.file_icon_typst),
            (0x70CDD5, 0x006A75)
        );
        assert_eq!(
            (DARK.toolbar_hover_rgba, LIGHT.toolbar_hover_rgba),
            (0xFFFFFF17, 0x00000012)
        );
        assert_eq!(
            (DARK.resize_hover_rgba, LIGHT.resize_hover_rgba),
            (0x3871E155, 0x3871E144)
        );
        assert_eq!(
            (DARK.modal_scrim_rgba, LIGHT.modal_scrim_rgba),
            (0x00000066, 0x00000033)
        );
        for surface in [DARK, LIGHT] {
            assert_eq!(surface.dark_paper_bg, 0x191A1C);
            assert_eq!(surface.primary_button_fg, 0xFFFFFF);
        }
    }

    #[test]
    fn scrollbar_thumb_fits_inside_the_track() {
        const { assert!(SCROLLBAR_THUMB_WIDTH < SCROLLBAR_TRACK_WIDTH) }
        assert_eq!((SCROLLBAR_TRACK_WIDTH, SCROLLBAR_THUMB_WIDTH), (10., 6.));
        assert_eq!(SCROLLBAR_MIN_HEIGHT, 28.);
        assert_eq!(
            (SCROLLBAR_IDLE_OPACITY, SCROLLBAR_HOVER_OPACITY),
            (0.85, 1.)
        );
    }

    #[test]
    fn islands_and_inset_rows_have_concentric_corners() {
        assert_eq!(ISLAND_RADIUS - ISLAND_GAP, ROW_RADIUS);
        assert_eq!(ISLAND_RADIUS - ROW_INSET, TAB_RADIUS);
        assert_eq!(PANE_PADDING_X, 8.);
        assert_eq!(WORKSPACE_MIN_HEIGHT, 160.);
        assert_eq!((ISLAND_RADIUS, ISLAND_GAP, ROW_INSET), (10., 6., 4.));
        assert_eq!((ROW_RADIUS, BUTTON_RADIUS, TAB_RADIUS), (4., 4., 6.));
        assert_eq!((POPOVER_RADIUS, DIALOG_RADIUS), (10., 10.));
    }
}
