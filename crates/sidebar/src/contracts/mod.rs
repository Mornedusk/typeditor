//! Stable row identities survive filtering, collapsing and list recycling.
use std::collections::HashSet;
pub use typeditor_core::contracts::AppIntent;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SidebarTab {
    #[default]
    Files,
    Search,
    Outline,
    Packages,
    Symbols,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowId(pub u64);

#[derive(Debug, Clone, Default)]
pub struct PanelState {
    pub query: String,
    pub expanded: HashSet<RowId>,
    pub selected: Option<RowId>,
    pub first_visible: Option<RowId>,
    pub offset_px: f32,
}

pub const MAX_SEARCH_BATCH: usize = 100;
