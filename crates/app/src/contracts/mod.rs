//! Window replay port shared by the shell and the optional bench driver.
//! The UI reports a submitted frame separately from an observed presentation.
use std::sync::Arc;
use typeditor_core::contracts::{AppIntent, BuildId, FileRev, PerfSnapshot, ViewEpoch};
use typeditor_preview::contracts::{PreviewCommand, RasterKey};

#[derive(Debug, Clone)]
pub enum ReplayAction {
    Intent(AppIntent),
    Preview(PreviewCommand),
    Scroll { dx_px: f64, dy_px: f64 },
    Input(String),
    Undo,
    Redo,
    Save,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStage {
    Input,
    EditCommitted,
    CompileStarted,
    CompileFinished,
    RasterReady,
    Submitted,
    Presented,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct ReplayEvent {
    /// Monotonic nanoseconds relative to the start of the replay session.
    pub timestamp_ns: u64,
    pub input_id: u64,
    pub stage: FrameStage,
    pub file_rev: Option<FileRev>,
    pub build_id: Option<BuildId>,
    pub view_epoch: Option<ViewEpoch>,
    pub raster_key: Option<RasterKey>,
    pub frame_id: Option<u64>,
}

pub trait ReplayDriver {
    fn dispatch(&mut self, input_id: u64, action: ReplayAction);
    fn drain_events(&mut self, sink: &mut dyn FnMut(ReplayEvent));
    fn performance(&self) -> Arc<PerfSnapshot>;
}
