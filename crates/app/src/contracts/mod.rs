//! Window replay reports input, edit and compiler events observed by the shell.
use std::sync::Arc;
use typeditor_core::contracts::{AppIntent, BuildId, FileRev, PerfSnapshot, ViewEpoch};
use typeditor_preview::contracts::PreviewCommand;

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
}

pub trait ReplayDriver {
    fn dispatch(&mut self, input_id: u64, action: ReplayAction);
    fn drain_events(&mut self, sink: &mut dyn FnMut(ReplayEvent));
    fn performance(&self) -> Arc<PerfSnapshot>;
}
