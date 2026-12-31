//! Publish snapshots and coalesced wake hints without going through the
//! session queue. Never hold the journal lock over I/O or decoding.
use super::*;
use crossbeam_channel::TrySendError;
use std::{
    collections::VecDeque,
    sync::{MutexGuard, atomic::AtomicU32},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const HISTORY: usize = 1000;
pub(super) const MAX_DETAIL: usize = 4096;

#[derive(Default)]
pub(super) struct State {
    journal: Mutex<Journal>,
    pid: AtomicU32,
}

#[derive(Default)]
struct Journal {
    snapshot: LspTelemetry,
    entries: VecDeque<Arc<LspLogEntry>>,
    last_id: u64,
    listeners: Vec<Sender<()>>,
}

impl Journal {
    fn wake(&mut self) {
        self.listeners
            .retain(|tx| !matches!(tx.try_send(()), Err(TrySendError::Disconnected(_))));
    }

    fn push(&mut self, level: LspLogLevel, method: &str, detail: &str, elapsed_ms: Option<f64>) {
        if self.entries.len() == HISTORY {
            self.entries.pop_front();
        }
        self.last_id += 1;
        self.entries.push_back(Arc::new(LspLogEntry {
            id: self.last_id,
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            level,
            method: method.into(),
            detail: detail[..detail.floor_char_boundary(MAX_DETAIL)].into(),
            elapsed_ms,
        }));
        self.wake();
    }
}

impl State {
    fn lock(&self) -> MutexGuard<'_, Journal> {
        self.journal.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, status: LspStatus) {
        let mut journal = self.lock();
        if journal.snapshot.status == status {
            return;
        }
        journal.snapshot.status = status.clone();
        use LspLogLevel::{Error, Lifecycle};
        match status {
            LspStatus::Starting => journal.push(Lifecycle, "start", "Starting Tinymist", None),
            LspStatus::Ready { version } => journal.push(
                Lifecycle,
                "initialize",
                &format!("tinymist v{version}"),
                None,
            ),
            LspStatus::Stopped => journal.push(Lifecycle, "stop", "Tinymist stopped", None),
            LspStatus::Unavailable { reason } => journal.push(Error, "start", &reason, None),
            LspStatus::Failed { message } => journal.push(Error, "session", &message, None),
        }
    }

    pub fn process(&self, pid: Option<u32>) {
        let mut journal = self.lock();
        self.pid.store(pid.unwrap_or_default(), Ordering::Release);
        journal.wake();
    }

    pub fn documents(&self, count: usize, main: &Option<PathBuf>) {
        let mut journal = self.lock();
        journal.snapshot.open_documents = count;
        journal.snapshot.main_file.clone_from(main);
        journal.wake();
    }

    pub fn log(&self, level: LspLogLevel, method: &str, detail: &str) {
        self.lock().push(level, method, detail, None);
    }

    pub fn finish(
        &self,
        method: &str,
        started: Instant,
        result: std::result::Result<usize, &LspError>,
    ) {
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        let (level, detail) = match result {
            Ok(count) => (LspLogLevel::Response, format!("{count} results")),
            Err(e @ (LspError::Cancelled | LspError::Busy)) => {
                (LspLogLevel::Warning, e.to_string())
            }
            Err(e) => (LspLogLevel::Error, e.to_string()),
        };
        let mut journal = self.lock();
        if result.is_ok() {
            journal.snapshot.requests_completed += 1;
        } else {
            journal.snapshot.requests_failed += 1;
        }
        journal.push(level, method, &detail, Some(elapsed));
    }
}

impl LspClient {
    pub fn telemetry(&self) -> LspTelemetry {
        let journal = self.state.lock();
        LspTelemetry {
            pid: self.pid(),
            ..journal.snapshot.clone()
        }
    }

    pub fn status(&self) -> LspStatus {
        self.state.lock().snapshot.status.clone()
    }

    pub fn process_id(&self) -> Option<u32> {
        self.pid()
    }

    /// The current Tinymist child, available without locking the journal.
    /// Cleared after the session reaps the child, including on restart.
    pub fn pid(&self) -> Option<u32> {
        std::num::NonZeroU32::new(self.state.pid.load(Ordering::Acquire)).map(u32::from)
    }

    /// Return retained entries newer than the exclusive cursor, oldest first.
    pub fn logs_since(&self, last_id: u64) -> Vec<LspLogEntry> {
        let entries = {
            let journal = self.state.lock();
            let start = journal.entries.partition_point(|e| e.id <= last_id);
            journal.entries.range(start..).cloned().collect::<Vec<_>>()
        };
        entries.into_iter().map(|entry| (*entry).clone()).collect()
    }

    /// Preserve counters and cursors across clears.
    pub fn clear_logs(&self) {
        let mut journal = self.state.lock();
        journal.entries.clear();
        journal.wake();
    }

    /// Subscribe before reading the initial snapshot. Each listener has an
    /// independent capacity-one channel. Re-read telemetry and logs on wake.
    pub fn subscribe_events(&self) -> Receiver<()> {
        let (tx, rx) = bounded(1);
        self.state.lock().listeners.push(tx);
        rx
    }
}
