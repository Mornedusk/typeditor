//! OpenIDEA geometry in logical pixels.
use super::METRICS;
use super::Theme;
use crate::contracts::{Rgb, ThemeMode, ThemeProvider};
use std::time::Duration;

/// A black shadow centered horizontally on the surface, without spread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub offset_y: f32,
    pub blur: f32,
    pub opacity: f32,
}

pub const PAPER_SHADOW: Shadow = Shadow {
    offset_y: 2.,
    blur: 8.,
    opacity: 0.14,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillMetrics {
    pub slot_height: f32,
    pub padding_y: f32,
    pub padding_x: f32,
    pub radius: f32,
    pub gap: f32,
    pub border_width: f32,
}

/// Shared by file tabs, drawer tabs and layout switches.
pub const PILL: PillMetrics = PillMetrics {
    slot_height: METRICS.tab_height,
    padding_y: 6.,
    padding_x: 8.,
    radius: TAB_RADIUS,
    gap: 4.,
    border_width: 1.,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillStyle {
    /// None means transparent. There is no separate indicator or divider.
    pub background: Option<Rgb>,
    pub foreground: Rgb,
    pub border: Option<Rgb>,
    pub weight: u16,
}
impl Theme {
    pub const fn pair(self, dark: Rgb, light: Rgb) -> Rgb {
        match self.0 {
            ThemeMode::Dark => dark,
            ThemeMode::Light => light,
        }
    }
    pub const fn popup_bg(self) -> Rgb {
        self.pair(0x26282C, 0xFFFFFF)
    }
    pub const fn dialog_bg(self) -> Rgb {
        self.pair(0x191A1C, 0xF7F8F9)
    }
    pub const fn tab_selected_bg(self) -> Rgb {
        self.pair(0x233558, 0xE3EBFE)
    }
    pub const fn tab_selected_border(self) -> Rgb {
        self.pair(0x2E4D89, 0xA7C5FF)
    }
    pub const fn tab_inactive_bg(self) -> Rgb {
        self.pair(0x26282C, 0xE9EAEE)
    }
    pub const fn tree_selected_bg(self) -> Rgb {
        self.pair(0x2A4371, 0xD0DFFE)
    }
    pub const fn tree_selected_inactive_bg(self) -> Rgb {
        self.pair(0x33353B, 0xE9EAEE)
    }
    pub const fn toolbar_hover_bg(self) -> Rgb {
        self.pair(0x2E2F30, 0xEDEDED)
    }
    pub const fn control_border(self) -> Rgb {
        self.pair(0x64676C, 0x929498)
    }
    pub const fn link(self) -> Rgb {
        self.pair(0x71A1FE, 0x2F5EB9)
    }
    pub const fn icon_fg(self) -> Rgb {
        self.pair(0xCED0D6, 0x6C707E)
    }
    pub const fn pdf_fg(self) -> Rgb {
        self.pair(0xF06A6C, 0xD9383A)
    }
    pub const fn image_fg(self) -> Rgb {
        self.pair(0x548AF7, 0x3574F0)
    }
    pub const fn primary_button_bg(self, hovered: bool) -> Rgb {
        if hovered {
            self.pair(0x4774CB, 0x3061C2)
        } else {
            0x3871E1
        }
    }
    pub fn pill(self, active: bool, hovered: bool) -> PillStyle {
        PillStyle {
            background: if active {
                Some(self.tab_selected_bg())
            } else {
                hovered.then_some(self.toolbar_hover_bg())
            },
            foreground: if active || hovered {
                self.ui().text_primary
            } else {
                self.ui().text_secondary
            },
            border: active.then_some(self.tab_selected_border()),
            weight: if active { 600 } else { 400 },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IslandMetrics {
    /// Inside the sidebar allocation, so it does not change window breakpoints.
    pub margin: f32,
    pub radius: f32,
    pub border_width: f32,
    pub shadow: Shadow,
    pub header_height: f32,
    pub padding_x: f32,
    /// Reserve the trailing end of the header for the visible pin action.
    pub pin_height: f32,
    pub pin_padding_x: f32,
}

/// Use bg_sidebar, border_subtle and an accent_fg pin at top right.
pub const SIDEBAR_ISLAND: IslandMetrics = IslandMetrics {
    margin: WORKSPACE_GAP,
    radius: ISLAND_RADIUS,
    border_width: 0.,
    shadow: Shadow {
        offset_y: 6.,
        blur: 20.,
        opacity: 0.45,
    },
    header_height: 41.,
    padding_x: ROW_INSET,
    pin_height: 20.,
    pin_padding_x: 8.,
};

pub const ICON_SIZE: f32 = 16.;
pub const WORKSPACE_GAP: f32 = 6.;
pub const CONTROL_MIN_SIZE: f32 = 24.;
pub const RAIL_BUTTON_SIZE: f32 = 30.;
/// Rows, inline badges and small actions share the innermost corner.
pub const ROW_RADIUS: f32 = 4.;
pub const ROW_INSET: f32 = 4.;
pub const BUTTON_RADIUS: f32 = 4.;
pub const ISLAND_RADIUS: f32 = 10.;
pub const TAB_RADIUS: f32 = 6.;
pub const FRAME_INSET_Y: f32 = 3.;
/// The track nests inside the 36 px slot. Its inset is independent of the
/// padding around each segment's text.
pub const SEGMENT_TRACK_PADDING: f32 = 2.;
pub const SEGMENT_TRACK_RADIUS: f32 = PILL.radius + SEGMENT_TRACK_PADDING;
pub const POPOVER_RADIUS: f32 = 10.;
pub const DIALOG_RADIUS: f32 = 10.;
pub const DIALOG_TITLE_SIZE: f32 = 16.;
pub const DIALOG_TITLE_LINE_HEIGHT: f32 = 24.;
pub const SPLITTER_WIDTH: f32 = 1.;
pub const SPLITTER_HIT_WIDTH: f32 = 8.;
pub const THUMBNAIL_RAIL_WIDTH: f32 = 112.;
pub const SCROLL_THUMB_MIN_HEIGHT: f32 = 28.;

pub const fn hover_duration(reduced_motion: bool) -> Duration {
    if reduced_motion {
        Duration::ZERO
    } else {
        Duration::from_millis(80)
    }
}
