//! In-process Typst service. Create one [Compiler] per active entry and share
//! it via Arc. The scheduler, Rayon quota and memory policy are process-wide.
//!
//! ```no_run
//! use std::sync::Arc;
//! use typeditor_core::{compiler::Compiler,contracts::*};
//! fn open(provider: Arc<dyn WorldProvider>, id:BuildId) -> Result<(), ServiceError> {
//!     let compiler=Arc::new(Compiler::new(provider)?);
//!     let wake=compiler.subscribe();
//!     compiler.request(id,BuildTrigger::Initial)?;
//!     // Wakes coalesce publications and pressure or pause changes.
//!     // Read both states once on subscribe and after every wake.
//!     let mut seq=0;
//!     loop {
//!         let memory = compiler.memory_status();
//!         if let Some(p)=compiler.latest() && p.sequence>seq {
//!             seq=p.sequence;
//!             // Post a redraw. At frame time reload latest and check the ID
//!             // against the VFS target before using diagnostics or exporting.
//!             if p.id==id { break }
//!         }
//!         wake.recv().map_err(|_|ServiceError::Stopped)?;
//!     }
//!     Ok(())
//! }
//! ```
//!
//! After each affecting VFS commit call [CompilerService::request] immediately.
//! Use a greater epoch for entry/root/config switches. Run [IdeService] on a
//! query worker and check query ID, view epoch, revision and cursor again at
//! application time. Pass only the successful snapshot to preview/export.
//! Read [Compiler::memory_status] on subscriber wakes and forward OS pressure
//! notifications via [Compiler::set_memory_pressure]. Shutdown is asynchronous.
//! Release UI leases after removing their views so reclamation can finish.
//!
//! # Ownership and retirement
//!
//! The maintenance thread pins each retired publication, snapshot, document,
//! index, frozen world and shared data array until ordinary strong leases drain.
//! Keeping a publication also keeps its last successful snapshot. Clone just
//! the needed Arc for a longer-lived task, and discard superseded results.
//! Shutdown queues retirement and does not join workers or wait for subscribers.
//!
//! The public contracts use ordinary Arc. This cannot intercept a consumer
//! cloning inner values, retaining a provider outside the compiler, extracting
//! Typst internals, or upgrading Weak references to unsized worlds or slices
//! concurrently with their final release. Avoid such upgrades and drop any
//! independently owned heavy values on a worker. A lease retained indefinitely
//! also delays reclamation indefinitely. These guarantees concern ownership,
//! not a measured foreground frame time.
mod dag;
mod ide;
mod index;
mod memory;
mod process;
mod retire;
#[cfg(test)]
mod tests;

pub use dag::{DependencyEdge, DependencyGraph, DependencyKind, DependencyNode};
pub use ide::nearest_visible;
pub use index::{DiagnosticIndex, SearchHit, SearchIndex, syntax_outline};
pub use memory::{MemoryStatus, Pressure};

use crate::contracts::*;
use arc_swap::ArcSwapOption;
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use memory::Event;
use parking_lot::Mutex;
use process::Runtime;
use rayon::ThreadPool;
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

pub struct Compiler {
    entry: Arc<Entry>,
}

struct Entry {
    runtime: Arc<Runtime>,
    state: Mutex<State>,
    latest: ArcSwapOption<Published>,
    snapshot: ArcSwapOption<PreviewSnapshot>,
}

// A running job retains the project until after its Finished event. Shutdown
// can therefore close admission without waiting for synchronous Typst.
struct Project {
    runtime: Arc<Runtime>,
    provider: Arc<dyn WorldProvider>,
    syntax: Mutex<index::SyntaxCache>,
}

/// All fields belong to one atomic publication. On failure the IDE can still
/// query the new broken source, while navigation uses the retained lease.
struct Published {
    publication: Arc<BuildPublication>,
    lease: Option<IdeLease>,
    world: Option<Arc<dyn FrozenWorld>>,
    diagnostics: Arc<DiagnosticIndex>,
    search: Arc<SearchIndex>,
    graph: Arc<DependencyGraph>,
    previous_graph: Option<Arc<DependencyGraph>>,
}

impl Published {
    fn display_graph(&self) -> &Arc<DependencyGraph> {
        self.previous_graph.as_ref().unwrap_or(&self.graph)
    }
}

#[derive(Default)]
struct State {
    project: Option<Arc<Project>>,
    wanted: Option<BuildId>,
    running: Option<BuildId>,
    pending: Option<Pending>,
    timing: Timing,
    override_debounce: Option<Duration>,
    sequence: u64,
    priority: u64,
    stopped: bool,
    subscribers: Vec<Sender<()>>,
}

#[derive(Clone, Copy)]
struct Pending {
    id: BuildId,
    first: Instant,
    // Only edits and external changes participate in live debounce updates.
    debounced_at: Option<Instant>,
    due: Instant,
    force: bool,
}

#[derive(Default)]
struct Timing {
    ewma: Option<f64>,
    pages: usize,
}
impl Timing {
    fn sample(&mut self, ms: f64) {
        self.ewma = Some(self.ewma.map_or(ms, |old| old * 0.75 + ms * 0.25))
    }
    fn debounce(&self) -> Duration {
        let ms = self.ewma.unwrap_or_default();
        if self.pages >= 1000 || ms >= 200.0 {
            Duration::from_secs_f64((0.2 * ms).clamp(80., 180.) / 1000.)
        } else {
            Duration::from_millis(50)
        }
    }
}

impl State {
    fn current(&self, id: BuildId) -> bool {
        !self.stopped && self.wanted == Some(id)
    }
    fn enqueue(&mut self, id: BuildId, trigger: BuildTrigger, now: Instant) {
        let first = self.pending.map_or(now, |p| p.first);
        self.wanted = Some(id);
        self.pending = Some(Pending {
            id,
            first,
            debounced_at: matches!(trigger, BuildTrigger::Edit | BuildTrigger::ExternalChange)
                .then_some(now),
            due: now,
            force: trigger == BuildTrigger::Refresh,
        });
        self.reschedule();
    }
    fn reschedule(&mut self) {
        const MAX_WINDOW: Duration = Duration::from_millis(400);
        if let Some(pending) = &mut self.pending
            && let Some(last) = pending.debounced_at
        {
            let delay = self
                .override_debounce
                .unwrap_or_else(|| self.timing.debounce());
            pending.due = (last + delay.min(MAX_WINDOW)).min(pending.first + MAX_WINDOW);
        }
    }
    fn notify(&mut self) {
        self.subscribers
            .retain(|s| !matches!(s.try_send(()), Err(TrySendError::Disconnected(_))));
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CompilerStatus {
    pub wanted: Option<BuildId>,
    pub running: Option<BuildId>,
    pub pending: Option<BuildId>,
    pub ewma_ms: Option<f64>,
    pub compile_threads: usize,
    pub stopped: bool,
}

impl Compiler {
    pub fn new(provider: Arc<dyn WorldProvider>) -> Result<Self, ServiceError> {
        let runtime = Runtime::get()?;
        let project = Arc::new(Project {
            runtime: runtime.clone(),
            provider,
            syntax: Mutex::default(),
        });
        let entry = Arc::new(Entry {
            runtime: runtime.clone(),
            state: Mutex::new(State {
                project: Some(project),
                ..State::default()
            }),
            latest: ArcSwapOption::empty(),
            snapshot: ArcSwapOption::empty(),
        });
        runtime.register(&entry);
        Ok(Self { entry })
    }

    pub fn status(&self) -> CompilerStatus {
        let state = self.entry.state.lock();
        CompilerStatus {
            wanted: state.wanted,
            running: state.running,
            pending: state.pending.map(|p| p.id),
            ewma_ms: state.timing.ewma,
            compile_threads: self.entry.runtime.threads,
            stopped: state.stopped,
        }
    }
    pub fn memory_status(&self) -> MemoryStatus {
        *self.entry.runtime.memory.lock()
    }
    /// Set a fixed edit delay for this entry, or restore adaptive timing with
    /// `None`. Recompute any pending deadline from the last change, preserving
    /// the 400 ms coalescing limit. Initial builds and refreshes stay immediate.
    pub fn set_debounce(&self, override_debounce: Option<Duration>) {
        let mut state = self.entry.state.lock();
        if state.override_debounce == override_debounce {
            return;
        }
        state.override_debounce = override_debounce;
        state.reschedule();
        drop(state);
        self.entry.runtime.wake();
    }
    /// Process-wide signal. Send Normal when the operating system clears it.
    pub fn set_memory_pressure(&self, pressure: Pressure) {
        self.entry.runtime.send(Event::Alert(pressure))
    }
    /// Prefer this entry when more than one project is due.
    pub fn activate(&self) {
        self.entry.state.lock().priority =
            self.entry.runtime.priority.fetch_add(1, Ordering::Relaxed) + 1;
        self.entry.runtime.wake()
    }
    pub fn snapshot(&self) -> Option<Arc<PreviewSnapshot>> {
        let _state = self.entry.state.lock();
        self.entry.snapshot.load_full()
    }
    pub fn ide_lease(&self, id: BuildId) -> Result<IdeLease, ServiceError> {
        let p = self
            .entry
            .latest
            .load_full()
            .ok_or(ServiceError::NotReady)?;
        let lease = p.lease.as_ref().ok_or(ServiceError::NotReady)?;
        if lease.snapshot.id != id {
            return Err(ServiceError::Stale);
        }
        Ok(lease.clone())
    }
    pub fn diagnostics(&self, id: BuildId) -> Result<Arc<DiagnosticIndex>, ServiceError> {
        Ok(self.published(id)?.diagnostics.clone())
    }
    pub fn search_index(&self, id: BuildId) -> Result<Arc<SearchIndex>, ServiceError> {
        Ok(self.published(id)?.search.clone())
    }
    /// Read the exact publication, including a validated partial read set on
    /// a Typst error. A service failure before compilation has no graph.
    pub fn dependency_graph(&self, id: BuildId) -> Result<Arc<DependencyGraph>, ServiceError> {
        let published = self.published(id)?;
        if published.graph.main.is_none() {
            return Err(ServiceError::NotReady);
        }
        Ok(published.graph.clone())
    }

    /// Prefer the last successful graph for this epoch while edits are broken.
    /// Before the first success the latest validated partial graph is available.
    pub fn latest_dependency_graph(&self) -> Option<Arc<DependencyGraph>> {
        let published = self.entry.latest.load();
        let graph = published.as_ref()?.display_graph();
        graph.main.map(|_| graph.clone())
    }
    fn published(&self, id: BuildId) -> Result<Arc<Published>, ServiceError> {
        let p = self
            .entry
            .latest
            .load_full()
            .ok_or(ServiceError::NotReady)?;
        if p.publication.id != id {
            return Err(ServiceError::Stale);
        }
        Ok(p)
    }
    /// Stop accepting work and queue subscriber disconnection. In-flight
    /// Typst calls may finish but cannot publish. Maintenance releases the
    /// provider after the last active job.
    pub fn shutdown(&self) {
        let mut s = self.entry.state.lock();
        if s.stopped {
            return;
        }
        s.stopped = true;
        s.pending = None;
        self.entry
            .runtime
            .send(Event::Release(Box::new(std::mem::take(&mut s.subscribers))));
        self.entry.clear();
        if let Some(project) = s.project.take() {
            self.entry.runtime.send(Event::Project(project));
        }
        self.entry.runtime.wake();
    }
}

impl Drop for Compiler {
    fn drop(&mut self) {
        self.shutdown()
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        // The maintenance thread owns the last project Arc. Queue Close after
        // any Finished and query-world events from jobs that held this lease.
        self.runtime.send(Event::Close);
    }
}

impl CompilerService for Compiler {
    fn request(&self, id: BuildId, trigger: BuildTrigger) -> Result<(), ServiceError> {
        self.entry.request(id, trigger)
    }
    fn latest(&self) -> Option<Arc<BuildPublication>> {
        self.entry
            .latest
            .load()
            .as_ref()
            .map(|p| p.publication.clone())
    }
    fn subscribe(&self) -> Receiver<()> {
        let (tx, rx) = bounded(1);
        let mut state = self.entry.state.lock();
        if !state.stopped {
            state.subscribers.push(tx)
        }
        rx
    }
}

impl Entry {
    fn request(&self, id: BuildId, trigger: BuildTrigger) -> Result<(), ServiceError> {
        let mut s = self.state.lock();
        if s.stopped {
            return Err(ServiceError::Stopped);
        }
        if let Some(wanted) = s.wanted {
            if id < wanted {
                return Err(ServiceError::Stale);
            }
            if wanted.project_epoch != id.project_epoch {
                self.clear();
                s.pending = None;
                s.timing = Timing::default();
            } else if wanted == id
                && (s.running == Some(id)
                    || (s.pending.is_some() && trigger != BuildTrigger::Refresh))
            {
                return Ok(());
            }
        }
        s.enqueue(id, trigger, Instant::now());
        s.priority = self.runtime.priority.fetch_add(1, Ordering::Relaxed) + 1;
        self.runtime.wake();
        Ok(())
    }

    fn clear(&self) {
        self.snapshot.store(None);
        if let Some(old) = self.latest.swap(None) {
            self.runtime.send(Event::Retire(old))
        }
    }

    fn run(
        &self,
        project: &Project,
        id: BuildId,
        pool: &ThreadPool,
        attempted: &mut bool,
    ) -> Result<(), ServiceError> {
        let world = project.provider.freeze(id)?;
        if world.build_id() != id || !self.state.lock().current(id) {
            return Err(ServiceError::Stale);
        }
        *attempted = true;
        let (result, ms) = pool.install(|| {
            let _span = tracing::info_span!("compile", ?id).entered();
            let start = Instant::now();
            let result = typst::compile::<PagedDocument>(world.upcast());
            (result, start.elapsed().as_secs_f64() * 1000.)
        });
        tracing::debug!(?id, compile_ms = ms, "Typst compile finished");
        let incremental = {
            let mut s = self.state.lock();
            if !s
                .wanted
                .is_some_and(|w| w.project_epoch == id.project_epoch)
            {
                return Err(ServiceError::Stale);
            }
            let warm = s.timing.ewma.is_some();
            s.timing.sample(ms);
            if !s.current(id) {
                return Err(ServiceError::Stale);
            }
            warm
        };
        let mut messages = Vec::new();
        let document = match result.output {
            Ok(doc) => match index::pages(&doc) {
                Ok(pages) => Some((doc, pages)),
                Err(error) => {
                    messages.push(index::project_error(error.to_string()));
                    None
                }
            },
            Err(errors) => {
                messages.extend(errors.iter().map(|d| index::diagnostic(&*world, d)));
                None
            }
        };
        messages.extend(
            result
                .warnings
                .iter()
                .map(|d| index::diagnostic(&*world, d)),
        );
        let diagnostics: Arc<[DiagnosticItem]> = messages.into();
        let outcome = if document.is_some() {
            CompileOutcome::Success
        } else {
            CompileOutcome::Failure
        };
        if !self.state.lock().current(id) {
            return Err(ServiceError::Stale);
        }
        let sources = world.source_map();
        let (search, graph) = {
            let mut syntax = project.syntax.lock();
            let search = syntax.build(&*world, &sources, document.as_ref().map(|(d, _)| d));
            let graph = dag::build(&*world, &sources, |id| syntax.dependencies(id));
            (Arc::new(search), Arc::new(graph))
        };
        let intervals = Arc::new(DiagnosticIndex::new(id, &sources, diagnostics.clone()));
        if !self.state.lock().current(id) {
            return Err(ServiceError::Stale);
        }
        match project.provider.validate_read_set(&*world, outcome)? {
            ReadSetStatus::Valid => {}
            ReadSetStatus::Conflict(next) => {
                if next <= id {
                    return Err(ServiceError::Stale);
                }
                // Do not overwrite a more recent external request.
                let mut s = self.state.lock();
                if !s.stopped && s.wanted.is_some_and(|w| w < next) {
                    if next.project_epoch != id.project_epoch {
                        self.clear();
                        s.timing = Timing::default();
                        s.pending = None;
                    }
                    s.enqueue(next, BuildTrigger::Initial, Instant::now());
                }
                return Ok(());
            }
        }
        let success = document.map(|(doc, pages)| {
            Arc::new(PreviewSnapshot {
                id,
                doc: Arc::new(doc),
                pages: Arc::new(pages),
                source_map: sources.clone(),
                outline: search.outline.clone(),
                diagnostics: diagnostics.clone(),
                compile_ms: ms,
                is_incremental: incremental,
            })
        });
        let mut s = self.state.lock();
        if !s.current(id) {
            return Err(ServiceError::Stale);
        }
        let lease = if let Some(snapshot) = success {
            s.timing.pages = snapshot.pages.len();
            self.snapshot.store(Some(snapshot.clone()));
            Some(IdeLease {
                snapshot,
                world: world.clone(),
            })
        } else {
            self.previous()
        };
        let publication = BuildPublication {
            sequence: s.sequence + 1,
            id,
            outcome,
            last_success: lease.as_ref().map(|l| l.snapshot.clone()),
            source_map: sources,
            diagnostics,
            compile_ms: ms,
        };
        self.publish(
            &mut s,
            Published {
                publication: Arc::new(publication),
                lease,
                world: Some(world),
                diagnostics: intervals,
                search,
                graph,
                previous_graph: None,
            },
        );
        Ok(())
    }

    fn previous(&self) -> Option<IdeLease> {
        self.latest.load().as_ref().and_then(|p| p.lease.clone())
    }

    fn fail(&self, s: &mut State, id: BuildId, message: String) {
        let diagnostics: Arc<[DiagnosticItem]> = Arc::from([index::project_error(message)]);
        let source_map = Arc::new(SourceMap::new());
        let intervals = Arc::new(DiagnosticIndex::new(id, &source_map, diagnostics.clone()));
        let lease = self.previous();
        let publication = BuildPublication {
            sequence: s.sequence + 1,
            id,
            outcome: CompileOutcome::Failure,
            last_success: lease.as_ref().map(|l| l.snapshot.clone()),
            source_map,
            diagnostics,
            compile_ms: 0.,
        };
        self.publish(
            s,
            Published {
                publication: Arc::new(publication),
                lease,
                world: None,
                diagnostics: intervals,
                search: Arc::default(),
                graph: Arc::new(DependencyGraph {
                    build_id: id,
                    ..Default::default()
                }),
                previous_graph: None,
            },
        );
    }

    fn publish(&self, s: &mut State, mut p: Published) {
        if p.publication.outcome == CompileOutcome::Failure && p.lease.is_some() {
            p.previous_graph = self
                .latest
                .load()
                .as_ref()
                .map(|last| last.display_graph().clone());
        }
        s.sequence = p.publication.sequence;
        if let Some(old) = self.latest.swap(Some(Arc::new(p))) {
            self.runtime.send(Event::Retire(old))
        }
        s.notify();
    }
}
