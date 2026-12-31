//! Single-flight background export of a successful document lease.
//!
//! The caller waits for the requested build and passes its snapshot, or obtains
//! explicit consent for a previous success after a failed build. The
//! confirmation must use the original snapshot's publication timestamp.
//!
//! Parse text with [`PageRangeSpec::parse`](crate::contracts::PageRangeSpec::parse).
//! Run [`ExportEngine::preflight`] on a worker to warm the shared export thread,
//! display the paths and conflicts,
//! then set `request.overwrite` to the specific paths approved by the user.
//! Use absolute output paths if the working directory can change.
//!
//! Borrow a named request from its owner. For foreground use, the compiler's
//! retirement pin or a background owner must keep the snapshot and document
//! alive until all foreground references have been released. Standalone users
//! should retire the original request on that background owner, including on
//! rejection. Borrowing a temporary sole owner would drop it at the end of the
//! calling statement. A handle does not pin the snapshot for the caller.
//!
//! ```no_run
//! use typeditor_export::contracts::ExportJobRequest;
//! use typeditor_export::engine::{ExportEngine, ExportError, ExportHandle};
//!
//! fn start(request: &ExportJobRequest) -> Result<ExportHandle, ExportError> {
//!     // The owner retains its request even when submission fails.
//!     ExportEngine::new().submit(request)
//! }
//!
//! // Keep the handle in the UI, polling once per frame. Call handle.cancel()
//! // when the user requests cancellation.
//! # fn poll(handle: &ExportHandle) {
//! let progress = handle.progress.try_recv().ok();
//! let outcome = handle.result.try_recv().ok();
//! # }
//! ```
//!
//! Dropping the handle detaches the job. Cancellation is cooperative. A Typst
//! call in flight can finish, then its output is discarded before publication.
//! Each published file is final even if a later page fails or is cancelled.
//!
//! Two to six image workers prepare at most one unpublished file each.
//! Each PNG worker uses one canvas (up to 256 MiB, 32,768 pixels per edge) and
//! streams rows to the temporary file. Embedded images and renderer scratch
//! space may use additional memory. PDF is encoded as one buffer. Partial PDFs
//! use Typst's physical page filter, which cannot produce tagged output.
//! Standards requiring tags therefore require the full document.

mod encode;
mod output;
#[cfg(test)]
mod tests;

use crate::contracts::{
    ExportFormat, ExportJobRequest, ExportOutcome, ExportProgress, ExportStage, ExportVersion,
    PageRangeError,
};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use std::{
    collections::HashSet,
    io,
    ops::RangeInclusive,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use thiserror::Error;

pub use output::ExportPreview;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("another export is already running")]
    Busy,
    #[error("could not start the export worker: {0}")]
    Spawn(io::Error),
    #[error(
        "the export snapshot does not match the requested build or previous-version confirmation"
    )]
    Version,
    #[error("the export requires a successful document and matching page index")]
    Document,
    #[error(transparent)]
    Range(#[from] PageRangeError),
    #[error("unsupported PNG resolution {0} DPI (choose 144, 300 or 600)")]
    Dpi(u32),
    #[error("page {0} has invalid dimensions or exceeds the PNG raster limit")]
    Dimensions(u32),
    #[error("{0}")]
    Pdf(String),
    #[error("{path}: {message}")]
    Output { path: PathBuf, message: String },
    #[error("export cancelled")]
    Cancelled,
}

/// The process has one export slot, shared by all windows and engine instances.
#[derive(Debug, Default, Clone, Copy)]
pub struct ExportEngine;

#[derive(Debug)]
pub struct ExportHandle {
    /// Capacity one. A newer event supersedes an unread event.
    pub progress: Receiver<ExportProgress>,
    /// Exactly one terminal outcome, independent of progress consumption.
    pub result: Receiver<ExportOutcome>,
    cancelled: Arc<AtomicBool>,
}

impl ExportHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);

struct Flight;

impl Drop for Flight {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

impl ExportEngine {
    pub fn new() -> Self {
        Self
    }

    /// Synchronous filesystem inspection for a background dialog task.
    /// Does not create files, reserve targets or grant overwrite permission.
    pub fn preflight(&self, request: &ExportJobRequest) -> Result<ExportPreview, ExportError> {
        let preview = output::inspect(request, selection(request)?, &AtomicBool::new(false))?;
        Job::channel().map_err(ExportError::Spawn)?;
        Ok(preview)
    }

    /// Reject concurrent submissions immediately, without queuing any leases.
    /// Only clone the request once the slot, selection and worker are ready.
    /// The worker releases its own lease before reporting the result. The
    /// caller retains the original and must arrange its background retirement
    /// on both success and failure (see the [module docs](crate::engine)).
    ///
    /// Applications that skip preflight pay thread startup on first use.
    /// The worker performs all filesystem checks, page scans and encoding,
    /// reporting errors via `result`.
    pub fn submit(&self, request: &ExportJobRequest) -> Result<ExportHandle, ExportError> {
        Self::submit_with(request, Job::channel)
    }

    fn submit_with(
        request: &ExportJobRequest,
        start: impl FnOnce() -> io::Result<Sender<Job>>,
    ) -> Result<ExportHandle, ExportError> {
        if ACTIVE.swap(true, Ordering::AcqRel) {
            return Err(ExportError::Busy);
        }
        let flight = Flight;
        let pages = selection(request)?;
        let ready = start().map_err(ExportError::Spawn)?;
        let (finish, result) = bounded(1);
        let worker = Worker::new(request);
        let handle = ExportHandle {
            progress: worker.stale.clone(),
            result,
            cancelled: worker.cancelled.clone(),
        };
        let job = Job {
            request: request.clone(),
            pages,
            worker,
            flight,
            finish,
        };
        // Even a failed handoff can only release a non-final clone because
        // the owner is borrowed for the entire call.
        ready
            .try_send(job)
            .map_err(|_| ExportError::Spawn(io::Error::other("export worker unavailable")))?;
        Ok(handle)
    }
}

struct Job {
    request: ExportJobRequest,
    pages: RangeInclusive<u32>,
    worker: Worker,
    flight: Flight,
    finish: Sender<ExportOutcome>,
}

impl Job {
    fn channel() -> io::Result<Sender<Self>> {
        static LANE: OnceLock<Sender<Job>> = OnceLock::new();
        if let Some(sender) = LANE.get() {
            return Ok(sender.clone());
        }
        // A cold preflight can race another window. Only one sender is ever
        // published. Any redundant idle receiver disconnects immediately.
        // Failed starts leave initialization open for subsequent retries.
        let (tx, rx) = bounded::<Self>(1);
        thread::Builder::new()
            .name("typeditor-export".into())
            .spawn(move || {
                while let Ok(Job {
                    request,
                    pages,
                    mut worker,
                    flight,
                    finish,
                }) = rx.recv()
                {
                    let _span = tracing::info_span!(
                        "export", job_id = request.job_id, build_id = ?request.snapshot.id
                    )
                    .entered();
                    let outcome = worker.execute(&request, pages);
                    // A caller may submit another job as soon as it sees the result.
                    drop(request);
                    drop(worker);
                    drop(flight);
                    let _ = finish.try_send(outcome);
                }
            })?;
        Ok(LANE.get_or_init(|| tx).clone())
    }
}

fn selection(request: &ExportJobRequest) -> Result<RangeInclusive<u32>, ExportError> {
    let snapshot = &request.snapshot;
    let count = snapshot.doc.pages().len();
    if count != snapshot.pages.len() {
        return Err(ExportError::Document);
    }
    let total = u32::try_from(count).map_err(|_| ExportError::Document)?;
    let matches = match request.version {
        ExportVersion::Current { id, sequence } => {
            id == snapshot.id && sequence == snapshot.sequence
        }
        ExportVersion::ConfirmedPrevious {
            requested,
            requested_sequence,
            confirmed,
            confirmed_sequence,
            page_count,
            compiled_at_unix_ms,
        } => {
            confirmed == snapshot.id
                && requested.project_epoch == confirmed.project_epoch
                && requested.r#gen >= confirmed.r#gen
                && confirmed_sequence == snapshot.sequence
                && requested_sequence > confirmed_sequence
                && page_count == total
                && compiled_at_unix_ms == snapshot.compiled_at_unix_ms
                && compiled_at_unix_ms > 0
                && SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .is_ok_and(|now| now.as_millis() >= u128::from(compiled_at_unix_ms))
        }
    };
    if !matches {
        return Err(ExportError::Version);
    }
    if let ExportFormat::Png { dpi } = request.format
        && !matches!(dpi, 144 | 300 | 600)
    {
        return Err(ExportError::Dpi(dpi));
    }
    Ok(request.range.resolve(total)?)
}

fn checkpoint(cancelled: &AtomicBool) -> Result<(), ExportError> {
    if cancelled.load(Ordering::Acquire) {
        Err(ExportError::Cancelled)
    } else {
        Ok(())
    }
}

struct Worker {
    event: ExportProgress,
    events: Sender<ExportProgress>,
    stale: Receiver<ExportProgress>,
    cancelled: Arc<AtomicBool>,
}

impl Worker {
    fn new(request: &ExportJobRequest) -> Self {
        let (events, stale) = bounded(1);
        Self {
            event: ExportProgress {
                job_id: request.job_id,
                build_id: request.snapshot.id,
                stage: ExportStage::Validating,
                completed_files: 0,
                total_files: None,
            },
            events,
            stale,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    fn report(&mut self, stage: ExportStage) {
        self.event.stage = stage;
        if let Err(TrySendError::Full(event)) = self.events.try_send(self.event) {
            let _ = self.stale.try_recv();
            let _ = self.events.try_send(event);
        }
    }

    fn execute(&mut self, request: &ExportJobRequest, pages: RangeInclusive<u32>) -> ExportOutcome {
        let run = catch_unwind(AssertUnwindSafe(|| {
            self.report(ExportStage::Validating);
            let preview = output::inspect(request, pages.clone(), &self.cancelled)?;
            self.write_files(request, pages, preview)
        }));
        // All encoder threads have joined, including on cancellation or unwind.
        // Trim once per job so parallel pages can share their render cache.
        if matches!(request.format, ExportFormat::Png { .. } | ExportFormat::Svg) {
            typeditor_core::compiler::request_comemo_evict(1);
        }
        let completed_files = self.event.completed_files;
        match run {
            Ok(Ok(files)) => ExportOutcome::Completed { files },
            Ok(Err(ExportError::Cancelled)) => ExportOutcome::Cancelled { completed_files },
            Ok(Err(error)) => ExportOutcome::Failed {
                completed_files,
                message: error.to_string(),
            },
            Err(_) => ExportOutcome::Failed {
                completed_files,
                message: "export worker panicked".into(),
            },
        }
    }

    fn write_files(
        &mut self,
        request: &ExportJobRequest,
        pages: RangeInclusive<u32>,
        preview: ExportPreview,
    ) -> Result<Vec<PathBuf>, ExportError> {
        let approved = preview.approved(request)?;
        checkpoint(&self.cancelled)?;
        let image = match request.format {
            ExportFormat::Pdf { pdf_standard } => {
                self.report(ExportStage::Encoding);
                let path = &preview.files[0];
                let data = encode::pdf(&request.snapshot.doc, &pages, pdf_standard)?;
                checkpoint(&self.cancelled)?;
                self.report(ExportStage::Writing);
                let mut temp = output::create(path)?;
                encode::write_data(&data, &mut temp, path, &self.cancelled)?;
                self.publish(temp, path, &approved)?;
                None
            }
            ExportFormat::Png { dpi } => Some(encode::Image::Png(dpi)),
            ExportFormat::Svg => Some(encode::Image::Svg),
        };
        if let Some(image) = image {
            let files = &preview.files;
            let cancelled = self.cancelled.clone();
            self.write_images(files, &approved, |index| {
                checkpoint(&cancelled)?;
                let number = *pages.start() + index as u32;
                let path = &files[index];
                let mut temp = output::create(path)?;
                let page = &request.snapshot.doc.pages()[number as usize - 1];
                image.write(page, number, &mut temp, path, &cancelled)?;
                Ok(temp)
            })?;
        }
        self.event.total_files = Some(self.event.completed_files);
        self.report(ExportStage::Finalizing);
        Ok(preview.files)
    }

    fn publish(
        &mut self,
        temp: NamedTempFile,
        path: &Path,
        approved: &HashSet<&Path>,
    ) -> Result<(), ExportError> {
        output::publish(temp, path, approved.contains(path), &self.cancelled)?;
        self.event.completed_files += 1;
        self.report(ExportStage::Writing);
        Ok(())
    }

    // A rendezvous per encoder bounds outstanding work, even if the first
    // page takes much longer than the others. Only this thread may commit
    // files or advance progress. Dropping the receivers releases all blocked
    // senders and their unpublished NamedTempFiles before the scope joins.
    fn write_images(
        &mut self,
        files: &[PathBuf],
        approved: &HashSet<&Path>,
        encode: impl Fn(usize) -> Result<NamedTempFile, ExportError> + Sync,
    ) -> Result<(), ExportError> {
        self.event.total_files = Some(files.len() as u32);
        self.report(ExportStage::Encoding);
        if let [path] = files {
            return self.publish(encode(0)?, path, approved);
        }
        let cores = thread::available_parallelism().map_or(1, usize::from);
        let width = cores.div_ceil(2).clamp(2, 6).min(files.len());
        thread::scope(|scope| {
            let mut lanes = Vec::with_capacity(width);
            let encode = &encode;
            for lane in 0..width {
                let (tx, rx) = bounded(0);
                thread::Builder::new()
                    .name(format!("export-image-{lane}"))
                    .spawn_scoped(scope, move || {
                        for index in (lane..files.len()).step_by(width) {
                            let result = encode(index);
                            let failed = result.is_err();
                            if tx.send(result).is_err() || failed {
                                break;
                            }
                        }
                    })
                    .map_err(ExportError::Spawn)?;
                lanes.push(rx);
            }
            for (index, path) in files.iter().enumerate() {
                checkpoint(&self.cancelled)?;
                if index > 0 {
                    self.report(ExportStage::Encoding);
                }
                let temp = lanes[index % width]
                    .recv()
                    .map_err(|_| output::error(path, "image encoder stopped"))??;
                self.publish(temp, path, approved)?;
            }
            Ok(())
        })
    }
}
