use super::{
    BuildId, ClickQuery, CursorQuery, DiagnosticItem, FileId, JumpTarget, PagePosition,
    PreviewSnapshot, SourceMap,
};
use crossbeam_channel::Receiver;
use std::{path::PathBuf, sync::Arc};
use thiserror::Error;
use typst_ide::IdeWorld;

/// A single freeze attempt. The VFS retains private identity/version stamps
/// for all accesses, including failed reads, until validation finishes.
pub trait FrozenWorld: IdeWorld + std::any::Any {
    fn build_id(&self) -> BuildId;
    fn path_for(&self, file: FileId) -> Option<PathBuf>;
    fn source_map(&self) -> Arc<SourceMap>;
}

#[derive(Debug, Clone, Error)]
pub enum ServiceError {
    #[error("request superseded")]
    Stale,
    #[error("world is not ready")]
    NotReady,
    #[error("service stopped")]
    Stopped,
    #[error("{0}")]
    Other(Arc<str>),
}

/// Frozen world and read tracker share one lifetime. The provider owns the
/// dependency index, so validation and committing the read set are atomic.
/// A conflict returns the replacement build id and commits no dependencies.
pub trait WorldProvider: Send + Sync {
    /// Called on the maintenance thread under memory pressure. Providers
    /// without a binary cache have nothing to release.
    fn evict_binary_assets(&self, _max_bytes: usize) {}

    fn freeze(&self, id: BuildId) -> Result<Arc<dyn FrozenWorld>, ServiceError>;
    fn validate_read_set(
        &self,
        world: &dyn FrozenWorld,
        outcome: CompileOutcome,
    ) -> Result<ReadSetStatus, ServiceError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompileOutcome {
    /// Replace the last dependency set.
    Success,
    /// Retain previous dependencies and merge newly observed paths.
    Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadSetStatus {
    Valid,
    Conflict(BuildId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildTrigger {
    Initial,
    Edit,
    ExternalChange,
    Refresh,
}

/// A successful document stays paired with the exact world used to build it.
/// Keep this lease on the compiler side for queries, send just the snapshot
/// to raster and export workers.
#[derive(Clone)]
pub struct IdeLease {
    pub snapshot: Arc<PreviewSnapshot>,
    pub world: Arc<dyn FrozenWorld>,
}

/// On failure last_success can refer to an older generation of this epoch.
/// Diagnostics and source revisions always belong to id, even on failure.
#[derive(Debug, Clone)]
pub struct BuildPublication {
    pub sequence: u64,
    /// Entry-local admission order. Cancelled and superseded requests can leave gaps.
    pub request_ticket: u64,
    pub id: BuildId,
    pub outcome: CompileOutcome,
    pub last_success: Option<Arc<PreviewSnapshot>>,
    pub source_map: Arc<SourceMap>,
    pub diagnostics: Arc<[DiagnosticItem]>,
    pub compile_ms: f64,
}

/// Nonblocking foreground API. Each subscriber gets a capacity-one hint.
/// Read latest after subscribing and compare sequence numbers on every wake.
pub trait CompilerService: Send + Sync {
    fn request(&self, id: BuildId, trigger: BuildTrigger) -> Result<(), ServiceError>;
    /// Cancel any pending debounced build and mark an in-flight build as
    /// cancelled so its stale result is discarded silently.
    fn cancel(&self) -> Result<(), ServiceError> {
        Ok(())
    }

    fn latest(&self) -> Option<Arc<BuildPublication>>;
    fn subscribe(&self) -> Receiver<()>;
}

/// Run on a query worker. Revalidate the entire input token before applying
/// a result. A stale lease is an error, distinct from a valid empty answer.
/// Preserve every matching position for repeated includes.
pub trait IdeService: Send + Sync {
    fn jump_from_click(&self, query: ClickQuery) -> Result<JumpTarget, ServiceError>;
    fn jump_from_cursor(&self, query: CursorQuery) -> Result<Vec<PagePosition>, ServiceError>;
}
