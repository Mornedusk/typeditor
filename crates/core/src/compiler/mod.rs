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
//!     // Wakes coalesce publications, cancellation and memory transitions.
//!     // Read status and latest once on subscribe and after every wake.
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
//! query worker and check query ID, publication, revision and cursor again at
//! application time. Pass only the successful snapshot to preview/export.
//! Read [Compiler::memory_status] on subscriber wakes. Shutdown is asynchronous.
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
mod sync_map;
#[cfg(test)]
mod tests;

pub use dag::{DependencyEdge, DependencyGraph, DependencyKind, DependencyNode};
pub use ide::nearest_visible;
pub use index::{SearchHit, SearchIndex};
pub use memory::{MemoryStatus, Pressure, adaptive_preview_budget_mib, register_child_pid};
pub use process::request_comemo_evict;

use crate::contracts::*;
use crate::subscribers::Subscribers;
use arc_swap::ArcSwapOption;
#[cfg(test)]
use crossbeam_channel::Sender;
use crossbeam_channel::{Receiver, bounded};
use memory::Event;
use parking_lot::Mutex;
use process::Runtime;
use rayon::ThreadPool;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, OnceLock, atomic::Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use typst::diag::SourceDiagnostic;

pub struct Compiler {
    entry: Arc<Entry>,
}

/// The diagnostics and optional successful snapshot from an isolated compile.
#[derive(Debug)]
pub struct OverlayCompileOutput {
    pub snapshot: Option<Arc<PreviewSnapshot>>,
    pub diagnostics: Arc<[DiagnosticItem]>,
    pub compile_ms: f64,
}

struct Entry {
    runtime: Arc<Runtime>,
    state: Mutex<State>,
    latest: ArcSwapOption<Published>,
}

// A running job retains the project until after its Finished event. Shutdown
// can therefore close admission without waiting for synchronous Typst.
struct Project {
    runtime: Arc<Runtime>,
    provider: Arc<dyn WorldProvider>,
    syntax: Mutex<index::SyntaxCache>,
}

/// A failed publication retains only the last successful navigation lease.
/// Its own frozen world is retired as soon as compilation finishes.
struct Published {
    publication: Arc<BuildPublication>,
    lease: Option<Arc<NavigationLease>>,
    search: Arc<SearchIndex>,
    graph: Arc<DependencyGraph>,
}

struct NavigationLease {
    ide: IdeLease,
    // Shared across readers and failed refreshes of this exact success.
    map: OnceLock<sync_map::SyncMap>,
}

// Until publication, early returns (including validation errors) and unwinds
// transfer heavy allocations to maintenance instead of holding up the next job.
struct Unpublished<'a> {
    runtime: &'a Runtime,
    world: Option<Arc<dyn FrozenWorld>>,
    document: Option<PagedDocument>,
}

impl Unpublished<'_> {
    fn compile(
        &mut self,
        id: BuildId,
        pool: &ThreadPool,
    ) -> (impl Iterator<Item = SourceDiagnostic> + use<>, f64) {
        let world = self.world.as_deref().expect("frozen world");
        let document = &mut self.document;
        let (messages, ms) = pool.install(|| {
            let _span = tracing::info_span!("compile", ?id).entered();
            let start = Instant::now();
            let result = typst::compile::<PagedDocument>(world.upcast());
            let ms = start.elapsed().as_secs_f64() * 1000.;
            let errors = match result.output {
                Ok(doc) => {
                    *document = Some(doc);
                    Default::default()
                }
                Err(errors) => errors,
            };
            (errors.into_iter().chain(result.warnings), ms)
        });
        tracing::debug!(?id, compile_ms = ms, "Typst compile finished");
        (messages, ms)
    }

    fn index(
        &self,
        pool: &ThreadPool,
        messages: impl Iterator<Item = SourceDiagnostic>,
        compile_ms: f64,
    ) -> IndexedCompile {
        let world = self.world.as_deref().expect("frozen world");
        let mut diagnostics = Vec::new();
        let pages = self
            .document
            .as_ref()
            .and_then(|doc| match index::pages(doc, pool) {
                Ok(pages) => Some(pages),
                Err(error) => {
                    diagnostics.push(index::project_error(error.to_string()));
                    None
                }
            });
        diagnostics.extend(messages.map(|d| index::diagnostic(world, &d)));
        IndexedCompile {
            pages,
            diagnostics: diagnostics.into(),
            compile_ms,
        }
    }
}

struct IndexedCompile {
    pages: Option<PageIndex>,
    diagnostics: Arc<[DiagnosticItem]>,
    compile_ms: f64,
}

impl IndexedCompile {
    fn snapshot(
        &mut self,
        build: &mut Unpublished<'_>,
        id: BuildId,
        sequence: u64,
        source_map: Arc<SourceMap>,
        outline: Arc<[OutlineEntry]>,
        is_incremental: bool,
    ) -> Option<Arc<PreviewSnapshot>> {
        let pages = self.pages.take()?;
        let doc = build.document.take().expect("indexed document");
        Some(Arc::new(PreviewSnapshot {
            id,
            sequence,
            compiled_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            doc: Arc::new(doc),
            pages: Arc::new(pages),
            source_map,
            outline,
            diagnostics: self.diagnostics.clone(),
            compile_ms: self.compile_ms,
            is_incremental,
        }))
    }
}

impl Drop for Unpublished<'_> {
    fn drop(&mut self) {
        if let Some(world) = self.world.take() {
            self.runtime.send(Event::World(world));
        }
        if let Some(document) = self.document.take() {
            self.runtime.send(Event::Release(Box::new(document)));
        }
    }
}

#[derive(Default)]
struct State {
    project: Option<Arc<Project>>,
    // Admission stays monotonic even when Stop clears the requested target.
    newest: Option<BuildId>,
    wanted: Option<BuildId>,
    running: Option<BuildId>,
    // Applies only to the occupied slot, never to a queued same-ID refresh.
    cancelled: Option<BuildId>,
    pending: Option<Pending>,
    // Tickets identify admissions, even when no publication follows. Each slot's
    // ticket is meaningful only while that slot is occupied.
    next_ticket: u64,
    running_ticket: u64,
    pending_ticket: u64,
    timing: Timing,
    override_debounce: Option<Duration>,
    sequence: u64,
    priority: u64,
    stopped: bool,
    subscribers: Subscribers,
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
            Duration::from_secs_f64((0.35 * ms).clamp(250., 450.) / 1000.)
        } else {
            Duration::from_millis(250)
        }
    }
}

impl State {
    fn current(&self, id: BuildId) -> bool {
        !self.stopped && self.wanted == Some(id) && self.cancelled != Some(id)
    }
    fn active(&self) -> Option<BuildId> {
        self.running.filter(|id| self.cancelled != Some(*id))
    }
    fn enqueue(&mut self, id: BuildId, trigger: BuildTrigger, now: Instant) {
        self.next_ticket = self
            .next_ticket
            .checked_add(1)
            .expect("compiler ticket overflow");
        self.pending_ticket = self.next_ticket;
        let first = self.pending.map_or(now, |p| p.first);
        self.newest = Some(id);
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
        const MAX_WINDOW: Duration = Duration::from_secs(1);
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
        self.subscribers.notify();
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CompilerStatus {
    pub running: Option<BuildId>,
    pub pending: Option<BuildId>,
    pub compile_threads: usize,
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
        });
        runtime.register(&entry);
        Ok(Self { entry })
    }

    /// Compile a caller-supplied overlay with independent diagnostics and
    /// indexing. Call from a worker: this blocks until Typst and indexing
    /// finish. Native VFS worlds are detached before any reads. An overlay
    /// admitted before shutdown can return its result.
    pub fn compile_overlay(
        &self,
        world: Arc<dyn FrozenWorld>,
        sequence: u64,
    ) -> Result<OverlayCompileOutput, ServiceError> {
        let runtime = &self.entry.runtime;
        let mut build = Unpublished {
            runtime,
            world: Some(world),
            document: None,
        };
        // Hold the project open through retirement handoff if shutdown races
        // with the compile. No provider call or indexing uses this lease.
        let _project = self
            .entry
            .state
            .lock()
            .project
            .clone()
            .ok_or(ServiceError::Stopped)?;
        let result = catch_unwind(AssertUnwindSafe(|| {
            #[cfg(feature = "vfs")]
            {
                let world = build.world.as_mut().expect("frozen world");
                // The helper can replace its input Arc. Keep the original
                // pinned here until it can be handed to maintenance.
                let detached = crate::vfs::OverlayWorld::detached_base(world.clone());
                if !Arc::ptr_eq(world, &detached) {
                    runtime.send(Event::World(std::mem::replace(world, detached)));
                }
            }
            let pool = &runtime.pool;
            let id = build.world.as_deref().expect("frozen world").build_id();
            let (messages, ms) = build.compile(id, pool);
            let mut indexed = build.index(pool, messages, ms);
            let snapshot = if let Some(doc) = indexed.pages.as_ref().and(build.document.as_ref()) {
                let world = build.world.as_deref().expect("frozen world");
                let sources = world.source_map();
                let outline = index::SyntaxCache::default()
                    .build(world, &sources, Some(doc))
                    .outline;
                indexed.snapshot(&mut build, id, sequence, sources, outline, false)
            } else {
                None
            };
            runtime.send(Event::Overlay {
                snapshot: snapshot.clone(),
                diagnostics: indexed.diagnostics.clone(),
            });
            OverlayCompileOutput {
                snapshot,
                diagnostics: indexed.diagnostics,
                compile_ms: ms,
            }
        }));
        drop(build);
        // Match export's per-job trim after workers and indexing finish.
        request_comemo_evict(1);
        result.map_err(|_| ServiceError::Other("Typst worker panicked".into()))
    }

    /// Return the ticket of the work admitted or joined under the entry lock.
    /// Compare with [BuildPublication::request_ticket] for same-ID refreshes.
    pub fn request_tracked(&self, id: BuildId, trigger: BuildTrigger) -> Result<u64, ServiceError> {
        self.entry.request(id, trigger)
    }

    pub fn status(&self) -> CompilerStatus {
        let state = self.entry.state.lock();
        CompilerStatus {
            running: state.active(),
            pending: state.pending.map(|p| p.id),
            compile_threads: self.entry.runtime.threads,
        }
    }
    pub fn memory_status(&self) -> MemoryStatus {
        *self.entry.runtime.memory.lock()
    }
    /// Set a fixed edit delay for this entry, or restore adaptive timing with
    /// `None`. Recompute any pending deadline from the last change, preserving
    /// the one-second coalescing limit. Initial builds and refreshes stay immediate.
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
    #[cfg(test)]
    /// Process-wide signal. Send Normal when the operating system clears it.
    pub fn set_memory_pressure(&self, pressure: Pressure) {
        self.entry.runtime.send(Event::Alert(pressure))
    }
    /// Lease only the displayed success, including after a failed refresh.
    pub fn ide_lease(&self, id: BuildId, sequence: u64) -> Result<IdeLease, ServiceError> {
        let lease = self.displayed_lease(id)?;
        if lease.ide.snapshot.sequence != sequence {
            return Err(ServiceError::Stale);
        }
        Ok(lease.ide.clone())
    }

    fn displayed_lease(&self, id: BuildId) -> Result<Arc<NavigationLease>, ServiceError> {
        let p = self
            .entry
            .latest
            .load_full()
            .ok_or(ServiceError::NotReady)?;
        let lease = p.lease.as_ref().ok_or(ServiceError::NotReady)?;
        if lease.ide.snapshot.id != id {
            return Err(ServiceError::Stale);
        }
        Ok(lease.clone())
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
        self.request_tracked(id, trigger).map(|_| ())
    }
    fn cancel(&self) -> Result<(), ServiceError> {
        let mut state = self.entry.state.lock();
        if state.stopped {
            return Err(ServiceError::Stopped);
        }
        let pending = state.pending.take();
        if state.running.is_some() || pending.is_some() {
            state.cancelled = state.running;
            state.wanted = None;
        }
        state.notify();
        Ok(())
    }
    fn latest(&self) -> Option<Arc<BuildPublication>> {
        self.entry
            .latest
            .load()
            .as_ref()
            .map(|p| p.publication.clone())
    }
    fn subscribe(&self) -> Receiver<()> {
        let mut state = self.entry.state.lock();
        if state.stopped {
            return bounded(1).1;
        }
        state.subscribers.subscribe()
    }
}

impl Entry {
    fn request(&self, id: BuildId, trigger: BuildTrigger) -> Result<u64, ServiceError> {
        if self.runtime.memory.lock().compile_paused {
            self.runtime.send(Event::Sample);
        }
        let mut s = self.state.lock();
        if s.stopped {
            return Err(ServiceError::Stopped);
        }
        if let Some(newest) = s.newest {
            if id < newest {
                return Err(ServiceError::Stale);
            }
            if newest.project_epoch != id.project_epoch {
                self.clear();
                s.pending = None;
                s.timing = Timing::default();
            } else if newest == id {
                if s.active() == Some(id) {
                    return Ok(s.running_ticket);
                }
                if s.pending.is_some_and(|pending| match trigger {
                    BuildTrigger::Refresh => pending.force,
                    BuildTrigger::Initial => pending.debounced_at.is_none(),
                    BuildTrigger::Edit | BuildTrigger::ExternalChange => true,
                }) {
                    return Ok(s.pending_ticket);
                }
            }
        }
        s.enqueue(id, trigger, Instant::now());
        s.priority = self.runtime.priority.fetch_add(1, Ordering::Relaxed) + 1;
        self.runtime.wake();
        Ok(s.pending_ticket)
    }

    fn clear(&self) {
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
        let mut transient = Unpublished {
            runtime: &self.runtime,
            world: Some(project.provider.freeze(id)?),
            document: None,
        };
        if transient.world.as_ref().expect("just frozen").build_id() != id
            || !self.state.lock().current(id)
        {
            return Err(ServiceError::Stale);
        }
        *attempted = true;
        let (messages, ms) = transient.compile(id, pool);
        if !self.state.lock().current(id) {
            return Err(ServiceError::Stale);
        }
        let mut indexed = transient.index(pool, messages, ms);
        let outcome = if indexed.pages.is_some() {
            CompileOutcome::Success
        } else {
            CompileOutcome::Failure
        };
        if !self.state.lock().current(id) {
            return Err(ServiceError::Stale);
        }
        let world = transient.world.as_deref().expect("frozen world");
        let sources = world.source_map();
        let (search, graph) = {
            let mut syntax = project.syntax.lock();
            let document = indexed.pages.as_ref().and(transient.document.as_ref());
            let search = syntax.build(world, &sources, document);
            let graph = dag::build(world, &sources, |id| syntax.dependencies(id));
            (Arc::new(search), Arc::new(graph))
        };
        if !self.state.lock().current(id) {
            return Err(ServiceError::Stale);
        }
        match project.provider.validate_read_set(world, outcome)? {
            ReadSetStatus::Valid => {}
            ReadSetStatus::Conflict(next) => {
                if next <= id {
                    return Err(ServiceError::Stale);
                }
                // Do not overwrite a more recent external request.
                let mut s = self.state.lock();
                if s.current(id) {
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
        let mut s = self.state.lock();
        if !s.current(id) {
            return Err(ServiceError::Stale);
        }
        let sequence = s.sequence + 1;
        let incremental = s.timing.ewma.is_some();
        s.timing.sample(ms);
        let lease = if let Some(snapshot) = indexed.snapshot(
            &mut transient,
            id,
            sequence,
            sources.clone(),
            search.outline.clone(),
            incremental,
        ) {
            s.timing.pages = snapshot.pages.len();
            Some(Arc::new(NavigationLease {
                map: OnceLock::new(),
                ide: IdeLease {
                    snapshot,
                    world: transient.world.take().expect("compiled world"),
                },
            }))
        } else {
            self.previous()
        };
        let publication = BuildPublication {
            sequence,
            request_ticket: s.running_ticket,
            id,
            outcome,
            last_success: lease.as_ref().map(|l| l.ide.snapshot.clone()),
            source_map: sources,
            diagnostics: indexed.diagnostics,
            compile_ms: ms,
        };
        self.publish(
            &mut s,
            Published {
                publication: Arc::new(publication),
                lease,
                search,
                graph,
            },
        );
        Ok(())
    }

    fn previous(&self) -> Option<Arc<NavigationLease>> {
        self.latest.load().as_ref().and_then(|p| p.lease.clone())
    }

    fn fail(&self, s: &mut State, id: BuildId, message: String) {
        let diagnostics: Arc<[DiagnosticItem]> = Arc::from([index::project_error(message)]);
        let source_map = Arc::new(SourceMap::new());
        let lease = self.previous();
        let publication = BuildPublication {
            sequence: s.sequence + 1,
            request_ticket: s.running_ticket,
            id,
            outcome: CompileOutcome::Failure,
            last_success: lease.as_ref().map(|l| l.ide.snapshot.clone()),
            source_map,
            diagnostics,
            compile_ms: 0.,
        };
        self.publish(
            s,
            Published {
                publication: Arc::new(publication),
                lease,
                search: Arc::default(),
                graph: Arc::new(DependencyGraph {
                    build_id: id,
                    ..Default::default()
                }),
            },
        );
    }

    fn publish(&self, s: &mut State, p: Published) {
        // A subscriber may immediately request another refresh of this ID.
        s.running = None;
        s.sequence = p.publication.sequence;
        if let Some(old) = self.latest.swap(Some(Arc::new(p))) {
            self.runtime.send(Event::Retire(old))
        }
        s.notify();
    }
}
