//! Logical pixels, except opacity and font weights. The active tab keeps
//! equal insets on every side of its track. Only its shadow is offset.

use super::METRICS;
use crate::contracts::{Rgb, UiColorTokens};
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
    pub shadow: Shadow,
}

/// Shared by file tabs, drawer tabs and layout switches.
pub const PILL: PillMetrics = PillMetrics {
    slot_height: METRICS.tab_height,
    padding_y: 4.,
    padding_x: 8.,
    radius: BUTTON_RADIUS,
    gap: 4.,
    border_width: 1.,
    shadow: Shadow {
        offset_y: 1.,
        blur: 3.,
        opacity: 0.10,
    },
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillStyle {
    /// None means transparent. There is no separate indicator or divider.
    pub background: Option<Rgb>,
    pub foreground: Rgb,
    pub border: Option<Rgb>,
    /// All states share the same position within the slot.
    pub offset_y: f32,
    pub shadow: Option<Shadow>,
    pub weight: u16,
}

impl UiColorTokens {
    /// Cyan is reserved for small marks and focus. These surfaces carry text.
    pub fn primary_surface(&self, hovered: bool) -> Rgb {
        match (self.bg_window == super::DARK_UI.bg_window, hovered) {
            (true, false) => 0x225158,
            (true, true) => 0x285D65,
            (false, false) => 0xDAEDEF,
            (false, true) => 0xCDE6E9,
        }
    }

    pub fn active_file_surface(&self) -> Rgb {
        if self.bg_window == super::DARK_UI.bg_window {
            0x2C3949
        } else {
            self.bg_elevated
        }
    }

    /// Opaque outline for controls that need a visible boundary. The two
    /// built-in palettes share the paper color but have distinct window colors.
    pub fn control_border(&self) -> Rgb {
        if self.bg_window == super::DARK_UI.bg_window {
            0x72869A
        } else {
            0x708091
        }
    }

    pub fn pill(&self, active: bool, hovered: bool) -> PillStyle {
        if active {
            PillStyle {
                background: Some(self.bg_elevated),
                foreground: self.text_primary,
                border: Some(self.border_subtle),
                offset_y: 0.,
                shadow: Some(PILL.shadow),
                weight: 600,
            }
        } else {
            PillStyle {
                background: hovered.then_some(self.bg_elevated),
                foreground: if hovered {
                    self.text_primary
                } else {
                    self.text_secondary
                },
                border: None,
                offset_y: 0.,
                shadow: None,
                weight: 400,
            }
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
    radius: ROW_RADIUS + ROW_INSET,
    border_width: 1.,
    shadow: Shadow {
        offset_y: 2.,
        blur: 8.,
        opacity: 0.08,
    },
    header_height: 32.,
    padding_x: ROW_INSET,
    pin_height: 24.,
    pin_padding_x: 8.,
};

pub const ICON_SIZE: f32 = 16.;
pub const WORKSPACE_GAP: f32 = 6.;
pub const CONTROL_MIN_SIZE: f32 = 24.;
pub const RAIL_BUTTON_SIZE: f32 = 36.;
/// Rows, inline badges and small actions share the innermost corner.
pub const ROW_RADIUS: f32 = 4.;
pub const ROW_INSET: f32 = 4.;
pub const BUTTON_RADIUS: f32 = 6.;
/// The track nests inside the 36 px slot. Its inset is independent of the
/// padding around each segment's text.
pub const SEGMENT_TRACK_PADDING: f32 = 2.;
pub const SEGMENT_TRACK_RADIUS: f32 = PILL.radius + SEGMENT_TRACK_PADDING;
pub const POPOVER_RADIUS: f32 = ROW_RADIUS + ROW_INSET;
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
