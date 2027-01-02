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

const FOCUS_COBALT: Rgb = 0x3574F0;

/// Shared workbench dimensions in logical pixels.
pub const PAPER_RADIUS: f32 = 2.;
pub const CHECKBOX_RADIUS: f32 = 3.;
pub const CONTROL_RADIUS: f32 = 4.;
pub const CARD_RADIUS: f32 = 6.;
pub const ISLAND_RADIUS: f32 = 8.;
pub const MODAL_RADIUS: f32 = 10.;
pub const ISLAND_GAP: f32 = 6.;
/// Horizontal inset shared by pane headers, controls and content.
pub const PANE_PADDING_X: f32 = 8.;
/// Center workspace height reserved when sizing the bottom drawer.
pub const WORKSPACE_MIN_HEIGHT: f32 = 160.;
pub const ROW_INSET: f32 = 4.;
pub const ROW_RADIUS: f32 = CONTROL_RADIUS;
pub const BUTTON_RADIUS: f32 = CONTROL_RADIUS;
pub const TAB_RADIUS: f32 = CARD_RADIUS;
pub const POPOVER_RADIUS: f32 = ISLAND_RADIUS;
pub const DIALOG_RADIUS: f32 = MODAL_RADIUS;

/// Shared scrollbar dimensions in logical pixels and thumb opacity.
pub const SCROLLBAR_TRACK_WIDTH: f32 = 10.;
pub const SCROLLBAR_THUMB_WIDTH: f32 = 6.;
pub const SCROLLBAR_MIN_HEIGHT: f32 = 28.;
pub const SCROLLBAR_IDLE_OPACITY: f32 = 0.85;
pub const SCROLLBAR_HOVER_OPACITY: f32 = 1.;

/// Semantic icon ink. Neutral follows secondary text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconRole {
    Neutral,
    Blue,
    Emerald,
    Crimson,
    Azure,
    Violet,
    Amber,
    Teal,
    Sand,
}

/// Resolved surface and icon colors. Fields ending in `_rgba` store
/// 0xRRGGBBAA overlays for gpui::rgba. All other colors are opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceTokens {
    pub neutral: Rgb,
    pub blue: Rgb,
    pub emerald: Rgb,
    pub crimson: Rgb,
    pub azure: Rgb,
    pub violet: Rgb,
    pub amber: Rgb,
    pub teal: Rgb,
    pub sand: Rgb,
    /// Resting fields and buttons strengthen on hover. Focus uses cobalt.
    pub control_border: Rgb,
    pub control_border_hover: Rgb,
    pub checkbox_border: Rgb,
    /// Opaque focus stroke and its translucent outer shadow.
    pub focus: Rgb,
    pub focus_halo_rgba: u32,
    pub input_bg: Rgb,
    /// Raised material shared by pickers and secondary buttons.
    pub combo_bg: Rgb,
    pub tree_selected_bg: Rgb,
    /// Tint source only. Use `active_bg` for an opaque selected surface.
    pub active_wash: Rgb,
    pub primary: Rgb,
    pub primary_hover: Rgb,
    pub primary_pressed: Rgb,
    /// Dark controls need a contrasting outline. Light controls stand alone.
    pub primary_border: Option<Rgb>,
    pub popup_bg: Rgb,
    pub selection_bg: Rgb,
    pub selection_fg: Rgb,
    /// Shared by the preview beacon and editor pulse for bidirectional jumps.
    pub jump_beacon: Rgb,
    pub diff_inserted: Rgb,
    /// Changed byte runs within inserted lines.
    pub diff_inserted_emphasis: Rgb,
    /// Removed text uses the low-saturation red conflict surface.
    pub diff_deleted: Rgb,
    /// Changed byte runs within removed lines.
    pub diff_deleted_emphasis: Rgb,
    /// Composited over the editor background, including the light overlay.
    pub inlay_bg: Rgb,
    pub inlay_fg: Rgb,
    pub gutter_line_number: Rgb,
    pub gutter_border: Rgb,
    pub dark_paper_bg: Rgb,
    pub primary_button_fg: Rgb,
    pub modal_scrim_rgba: u32,
}

impl SurfaceTokens {
    pub const fn icon(&self, role: IconRole) -> Rgb {
        match role {
            IconRole::Neutral => self.neutral,
            IconRole::Blue => self.blue,
            IconRole::Emerald => self.emerald,
            IconRole::Crimson => self.crimson,
            IconRole::Azure => self.azure,
            IconRole::Violet => self.violet,
            IconRole::Amber => self.amber,
            IconRole::Teal => self.teal,
            IconRole::Sand => self.sand,
        }
    }

    /// Mix the 18% active wash once over the actual opaque sRGB background.
    pub const fn active_bg(&self, base: Rgb) -> Rgb {
        const fn channel(base: u32, wash: u32) -> u32 {
            (82 * (base & 255) + 18 * (wash & 255) + 50) / 100
        }
        let wash = self.active_wash;
        (channel(base >> 16, wash >> 16) << 16)
            | (channel(base >> 8, wash >> 8) << 8)
            | channel(base, wash)
    }
}

impl ThemeMode {
    /// File glyphs have their own ink so desaturating them does not affect
    /// secondary text, syntax highlighting or diagnostic contrast.
    pub const fn file_icon(self, role: IconRole) -> Rgb {
        let (dark, light) = match role {
            IconRole::Neutral => (0x9AA1AE, 0x58606E),
            IconRole::Teal => (0x56B2AC, 0x1E6F6B),
            IconRole::Crimson => (0xD87A7C, 0xA8343C),
            IconRole::Amber => (0xC8A05A, 0x825A16),
            IconRole::Azure => (0x6FA0E3, 0x275CA3),
            IconRole::Violet => (0xA596D6, 0x5D459B),
            IconRole::Emerald => (0x69B082, 0x236D42),
            IconRole::Blue | IconRole::Sand => return self.surfaces().icon(role),
        };
        match self {
            Self::Dark => dark,
            Self::Light => light,
        }
    }

    pub(crate) const fn text_muted(self) -> Rgb {
        match self {
            Self::Dark => 0xADB7C7,
            Self::Light => 0x495460,
        }
    }

    pub const fn surfaces(self) -> SurfaceTokens {
        match self {
            Self::Dark => SurfaceTokens {
                neutral: 0xB9C0CE,
                blue: 0x8DB9FF,
                emerald: 0x68C995,
                crimson: 0xFF9399,
                azure: 0x79B8FF,
                violet: 0xBCA5FF,
                amber: 0xE2B665,
                teal: 0x5DCCC7,
                sand: 0xCFB58A,
                control_border: 0x4E5157,
                control_border_hover: 0x62666F,
                checkbox_border: 0x686D78,
                focus: FOCUS_COBALT,
                focus_halo_rgba: (FOCUS_COBALT << 8) | 0x52,
                input_bg: 0x1E1F22,
                combo_bg: 0x2B2D30,
                tree_selected_bg: 0x2E436E,
                active_wash: 0x637B9A,
                primary: 0x3062C6,
                primary_hover: 0x2856AD,
                primary_pressed: 0x224A97,
                primary_border: Some(0xA2C3FF),
                popup_bg: 0x292B32,
                selection_bg: 0x2A4371,
                selection_fg: 0xDFE1E5,
                jump_beacon: 0xFF5A36,
                diff_inserted: 0x1F3229,
                diff_inserted_emphasis: 0x1C4E35,
                diff_deleted: 0x3B2627,
                diff_deleted_emphasis: 0x732A2E,
                inlay_bg: 0x252830,
                inlay_fg: 0xA2A5AA,
                gutter_line_number: self.text_muted(),
                gutter_border: 0x26282C,
                dark_paper_bg: 0x1A1C20,
                primary_button_fg: 0xFFFFFF,
                modal_scrim_rgba: 0x00000066,
            },
            Self::Light => SurfaceTokens {
                neutral: 0x404753,
                blue: 0x1D52A6,
                emerald: 0x0F653D,
                crimson: 0xA02638,
                azure: 0x11569A,
                violet: 0x603CAE,
                amber: 0x794D00,
                teal: 0x005F65,
                sand: 0x6A502F,
                control_border: 0xC2C8D2,
                control_border_hover: 0x9EA6B3,
                checkbox_border: 0x7C8390,
                focus: FOCUS_COBALT,
                focus_halo_rgba: (FOCUS_COBALT << 8) | 0x3D,
                input_bg: 0xFFFFFF,
                combo_bg: 0xFFFFFF,
                tree_selected_bg: 0xD4E2FF,
                active_wash: 0x7B9EC8,
                primary: 0x3062C6,
                primary_hover: 0x2856AD,
                primary_pressed: 0x224A97,
                primary_border: None,
                popup_bg: 0xFFFFFF,
                selection_bg: 0xE3EBFE,
                selection_fg: 0x000000,
                jump_beacon: 0xE5481F,
                diff_inserted: 0xE2F5E4,
                diff_inserted_emphasis: 0xA0E0A8,
                diff_deleted: 0xFDEAE7,
                diff_deleted_emphasis: 0xFFC2B7,
                inlay_bg: 0xEDEDED,
                inlay_fg: 0x696B71,
                gutter_line_number: self.text_muted(),
                gutter_border: 0xEBECF0,
                dark_paper_bg: 0x191A1C,
                primary_button_fg: 0xFFFFFF,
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
        assert_eq!((DARK.popup_bg, LIGHT.popup_bg), (0x292B32, 0xFFFFFF));
        assert_eq!(
            (DARK.selection_bg, LIGHT.selection_bg),
            (0x2A4371, 0xE3EBFE)
        );
        assert_eq!(
            (DARK.selection_fg, LIGHT.selection_fg),
            (0xDFE1E5, 0x000000)
        );
        assert_eq!((DARK.jump_beacon, LIGHT.jump_beacon), (0xFF5A36, 0xE5481F));
        assert_eq!((DARK.inlay_bg, LIGHT.inlay_bg), (0x252830, 0xEDEDED));
        assert_eq!(
            (DARK.diff_inserted, LIGHT.diff_inserted),
            (0x1F3229, 0xE2F5E4)
        );
        assert_eq!(
            (DARK.diff_inserted_emphasis, LIGHT.diff_inserted_emphasis),
            (0x1C4E35, 0xA0E0A8)
        );
        assert_eq!(
            (DARK.diff_deleted, LIGHT.diff_deleted),
            (0x3B2627, 0xFDEAE7)
        );
        assert_eq!(
            (DARK.diff_deleted_emphasis, LIGHT.diff_deleted_emphasis),
            (0x732A2E, 0xFFC2B7)
        );
        assert_eq!(
            (DARK.control_border, LIGHT.control_border),
            (0x4E5157, 0xC2C8D2)
        );
        assert_eq!(
            (DARK.control_border_hover, LIGHT.control_border_hover),
            (0x62666F, 0x9EA6B3)
        );
        assert_eq!(
            (DARK.checkbox_border, LIGHT.checkbox_border),
            (0x686D78, 0x7C8390)
        );
        assert_eq!((DARK.focus, LIGHT.focus), (0x3574F0, 0x3574F0));
        assert_eq!(
            (DARK.focus_halo_rgba, LIGHT.focus_halo_rgba),
            (0x3574F052, 0x3574F03D)
        );
        assert_eq!((DARK.input_bg, LIGHT.input_bg), (0x1E1F22, 0xFFFFFF));
        assert_eq!((DARK.combo_bg, LIGHT.combo_bg), (0x2B2D30, 0xFFFFFF));
        assert_eq!(
            (DARK.tree_selected_bg, LIGHT.tree_selected_bg),
            (0x2E436E, 0xD4E2FF)
        );
        assert_eq!(
            (DARK.modal_scrim_rgba, LIGHT.modal_scrim_rgba),
            (0x00000066, 0x00000033)
        );
        assert_eq!(
            (DARK.dark_paper_bg, LIGHT.dark_paper_bg),
            (0x1A1C20, 0x191A1C)
        );
        for surface in [DARK, LIGHT] {
            assert_eq!(surface.primary_button_fg, 0xFFFFFF);
        }
    }

    #[test]
    fn active_wash_rounds_each_channel_on_the_host_surface() {
        let dark = ThemeMode::Dark.surfaces();
        let light = ThemeMode::Light.surfaces();
        assert_eq!(dark.active_bg(0x141518), 0x22272F);
        assert_eq!(dark.active_bg(0x191A1E), 0x262B34);
        assert_eq!(dark.active_bg(dark.popup_bg), 0x333945);
        assert_eq!(light.active_bg(0xE4E7EC), 0xD1DAE6);
        assert_eq!(light.active_bg(0xEFF1F4), 0xDAE2EC);
        assert_eq!(light.active_bg(light.popup_bg), 0xE7EEF5);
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
        assert_eq!(POPOVER_RADIUS - ROW_INSET, ROW_RADIUS);
        assert_eq!(ISLAND_RADIUS - 2., TAB_RADIUS);
        assert_eq!(MODAL_RADIUS - 2., ISLAND_RADIUS);
        assert_eq!((PAPER_RADIUS, CHECKBOX_RADIUS), (2., 3.));
        assert_eq!(PANE_PADDING_X, 8.);
        assert_eq!(WORKSPACE_MIN_HEIGHT, 160.);
        assert_eq!((ISLAND_RADIUS, ISLAND_GAP, ROW_INSET), (8., 6., 4.));
        assert_eq!((ROW_RADIUS, BUTTON_RADIUS, TAB_RADIUS), (4., 4., 6.));
        assert_eq!((POPOVER_RADIUS, DIALOG_RADIUS), (8., 10.));
    }
}
