//! OpenIDEA geometry in logical pixels.
use super::METRICS;
use super::Theme;
pub use crate::contracts::{
    BUTTON_RADIUS, CARD_RADIUS, CHECKBOX_RADIUS, CONTROL_RADIUS, DIALOG_RADIUS, ISLAND_GAP,
    ISLAND_RADIUS, MODAL_RADIUS, PAPER_RADIUS, POPOVER_RADIUS, ROW_INSET, ROW_RADIUS, TAB_RADIUS,
};
use crate::contracts::{MotionKind, MotionPhase, MotionTokens, Rgb, ThemeMode, ThemeProvider};
use std::time::Duration;

/// Leading title ink inside an island, inset from the control rail.
pub const PANE_TITLE_X: f32 = 12.;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillMetrics {
    pub slot_height: f32,
    pub padding_y: f32,
    pub padding_x: f32,
    pub radius: f32,
    pub gap: f32,
}

/// Shared by file tabs, drawer tabs and layout switches.
pub const PILL: PillMetrics = PillMetrics {
    slot_height: METRICS.tab_height,
    padding_y: 6.,
    padding_x: 8.,
    radius: TAB_RADIUS,
    gap: 4.,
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
    pub fn input_muted(self) -> Rgb {
        self.pair(0xA9B0BB, self.ui().text_secondary)
    }
    pub fn success_on_selection(self) -> Rgb {
        self.pair(0x92E1AD, 0x22633B)
    }
    pub const fn popup_bg(self) -> Rgb {
        self.0.surfaces().popup_bg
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
    pub const fn selected_bg(self) -> Rgb {
        self.0.surfaces().selection_bg
    }
    pub const fn selected_fg(self) -> Rgb {
        self.0.surfaces().selection_fg
    }
    pub const fn toolbar_hover_bg(self) -> Rgb {
        self.pair(0x2E2F30, 0xEDEDED)
    }
    /// Solid ink sits on the window channel, independently of pane materials.
    pub const fn grip_hover(self) -> Rgb {
        self.pair(0x5B8FF9, 0x2459C7)
    }
    pub const fn action_border(self) -> Rgb {
        self.pair(0x777C85, 0x81858D)
    }
    pub const fn control_border(self) -> Rgb {
        self.0.surfaces().control_border
    }
    pub fn link(self) -> Rgb {
        self.syntax().link
    }
    pub const fn icon_fg(self) -> Rgb {
        self.0.surfaces().file_icon_folder
    }
    pub const fn pdf_fg(self) -> Rgb {
        self.0.surfaces().file_icon_pdf
    }
    pub const fn image_fg(self) -> Rgb {
        self.0.surfaces().file_icon_image
    }
    pub const fn primary_button_bg(self, hovered: bool) -> Rgb {
        let surface = self.0.surfaces();
        if hovered {
            surface.primary_hover
        } else {
            surface.primary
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

pub const RAIL_BUTTON_SIZE: f32 = 30.;
pub const FRAME_INSET_Y: f32 = 3.;
/// The track nests inside the 36 px slot. Its inset is independent of the
/// padding around each segment's text.
pub const SEGMENT_TRACK_PADDING: f32 = 2.;
pub const SEGMENT_TRACK_RADIUS: f32 = PILL.radius + SEGMENT_TRACK_PADDING;
pub const fn hover_duration(reduced_motion: bool) -> Duration {
    let spec =
        MotionTokens::standard().resolve(MotionKind::Micro, MotionPhase::Enter, reduced_motion);
    Duration::from_millis(spec.duration_ms as u64)
}
