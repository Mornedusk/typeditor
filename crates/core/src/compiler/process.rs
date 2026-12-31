//! One scheduler, bounded Rayon pool and maintenance lane shared by all entries.
use super::{
    BuildId, Entry, ServiceError,
    memory::{self, Event, MemoryStatus},
};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use parking_lot::Mutex;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

static INSTANCE: OnceLock<Result<Arc<Runtime>, ServiceError>> = OnceLock::new();

pub(super) fn request_memory_sample() {
    if let Some(Ok(runtime)) = INSTANCE.get() {
        runtime.send(Event::Sample);
    }
}

/// After preview or export rendering, ask the existing compiler maintenance
/// thread to trim Typst caches. Coalesce pending requests to the lowest age.
/// This never initializes a compiler or runs eviction on the caller.
pub fn request_comemo_evict(max_age: usize) {
    if let Some(Ok(runtime)) = INSTANCE.get()
        && max_age < usize::MAX
        && runtime.evict_age.fetch_min(max_age, Ordering::Relaxed) == usize::MAX
    {
        runtime.send(Event::Evict);
    }
}

#[test]
fn preview_trim_coalesces_without_waiting_for_maintenance() {
    let runtime = Runtime::get().unwrap();
    let resume = super::tests::park(&runtime);
    for age in [2, 1, 2] {
        request_comemo_evict(age);
    }
    assert_eq!(runtime.evict_age.load(Ordering::Relaxed), 1);
    resume.send(()).unwrap();
}

pub(super) struct Runtime {
    pub(super) pool: ThreadPool,
    entries: Mutex<Vec<Weak<Entry>>>,
    signal: Sender<()>,
    events: Sender<Event>,
    running: AtomicBool,
    evict_age: AtomicUsize,
    pub(super) memory: Mutex<MemoryStatus>,
    pub(super) threads: usize,
    pub(super) priority: AtomicU64,
}

impl Runtime {
    pub(super) fn get() -> Result<Arc<Self>, ServiceError> {
        INSTANCE.get_or_init(Self::start).clone()
    }
    pub(super) fn take_evict_age(&self) -> usize {
        self.evict_age.swap(usize::MAX, Ordering::Relaxed)
    }
    fn start() -> Result<Arc<Self>, ServiceError> {
        fn error(e: impl ToString) -> ServiceError {
            ServiceError::Other(e.to_string().into())
        }
        let threads = thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4));
        let pool = ThreadPoolBuilder::new()
            .num_threads(threads)
            .stack_size(16 << 20)
            .thread_name(|i| format!("typst-{i}"))
            .build()
            .map_err(error)?;
        let (signal, rx) = bounded(1);
        let (events, maintenance) = unbounded();
        let runtime = Arc::new(Self {
            entries: Mutex::default(),
            signal,
            events,
            running: AtomicBool::new(false),
            evict_age: AtomicUsize::new(usize::MAX),
            memory: Mutex::default(),
            threads: pool.current_num_threads(),
            pool,
            priority: AtomicU64::new(0),
        });
        // Start workers with weak refs so partial initialization cannot leak a lane.
        let weak = Arc::downgrade(&runtime);
        let (go, ready) = bounded(1);
        thread::Builder::new()
            .name("typst-maintenance".into())
            .spawn(move || {
                if ready.recv().is_ok()
                    && let Some(runtime) = weak.upgrade()
                {
                    memory::maintain(runtime, maintenance)
                }
            })
            .map_err(error)?;
        let handle = runtime.clone();
        thread::Builder::new()
            .name("typst-scheduler".into())
            .stack_size(8 << 20)
            .spawn(move || handle.schedule(rx))
            .map_err(error)?;
        go.send(()).map_err(error)?;
        Ok(runtime)
    }
    pub(super) fn register(&self, entry: &Arc<Entry>) {
        self.entries.lock().push(Arc::downgrade(entry));
        self.send(Event::Open);
    }
    pub(super) fn trim_binary_assets(&self, max_bytes: usize) {
        // Never call into a provider under the scheduler or entry lock.
        let entries = self.entries.lock().clone();
        for entry in entries.iter().filter_map(Weak::upgrade) {
            let project = entry.state.lock().project.clone();
            if let Some(project) = project {
                project.provider.evict_binary_assets(max_bytes);
            }
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
    pub(super) fn wake(&self) {
        let _ = self.signal.try_send(());
    }
    pub(super) fn update_memory(&self, status: MemoryStatus) {
        // The scheduler checks memory while holding entry state. Release the
        // memory lock before visiting any entry to avoid reversing that order.
        let old = std::mem::replace(&mut *self.memory.lock(), status);
        let admission_changed = old.compile_paused != status.compile_paused;
        if admission_changed || old.pressure != status.pressure {
            self.notify_subscribers();
        }
        if admission_changed {
            self.wake();
        }
    }

    fn notify_subscribers(&self) {
        self.entries.lock().retain(|weak| {
            let Some(entry) = weak.upgrade() else {
                return false;
            };
            let mut state = entry.state.lock();
            if state.stopped {
                return false;
            }
            state.notify();
            true
        });
    }
    pub(super) fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn schedule(&self, rx: Receiver<()>) {
        loop {
            let paused = self.memory.lock().compile_paused;
            let now = Instant::now();
            let mut next = None;
            let mut candidate: Option<(u64, Arc<Entry>, BuildId)> = None;
            self.entries.lock().retain(|weak| {
                let Some(entry) = weak.upgrade() else {
                    return false;
                };
                let state = entry.state.lock();
                if state.stopped {
                    return false;
                }
                if let Some(p) = state.pending
                    && (!paused || p.force)
                {
                    if p.due > now {
                        next = Some(next.map_or(p.due, |deadline: Instant| deadline.min(p.due)));
                    } else if candidate.as_ref().is_none_or(|c| state.priority > c.0) {
                        candidate = Some((state.priority, entry.clone(), p.id));
                    }
                }
                true
            });
            let Some((_, entry, id)) = candidate else {
                if let Some(due) = next {
                    let _ = rx.recv_deadline(due);
                } else if rx.recv().is_err() {
                    return;
                }
                continue;
            };
            let (project, force) = {
                let mut state = entry.state.lock();
                let Some(p) = state.pending else { continue };
                if p.id != id
                    || p.due > Instant::now()
                    || (self.memory.lock().compile_paused && !p.force)
                {
                    continue;
                }
                let Some(project) = state.project.clone() else {
                    continue;
                };
                state.pending = None;
                state.running = Some(id);
                state.running_ticket = state.pending_ticket;
                (project, p.force)
            };
            self.running.store(true, Ordering::Release);
            let mut attempted = false;
            let result = catch_unwind(AssertUnwindSafe(|| {
                entry.run(&project, id, &self.pool, &mut attempted)
            }));
            self.running.store(false, Ordering::Release);
            let mut state = entry.state.lock();
            // A new request may reuse this BuildId. Fence the old attempt's
            // errors and retries before releasing its cancellation marker.
            let current = state.current(id);
            if current {
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(ServiceError::Stale)) => state.notify(),
                    Ok(Err(ServiceError::NotReady)) => {
                        let now = Instant::now();
                        // This is a retry of the same admission.
                        state.pending_ticket = state.running_ticket;
                        state.pending = Some(super::Pending {
                            id,
                            first: now,
                            debounced_at: None,
                            due: now + Duration::from_millis(10),
                            force,
                        });
                    }
                    Ok(Err(error)) => entry.fail(&mut state, id, error.to_string()),
                    Err(_) => entry.fail(&mut state, id, "Typst worker panicked".into()),
                }
            }
            state.running = None;
            state.cancelled = None;
            drop(state);
            if attempted {
                self.send(Event::Finished)
            }
        }
    }
}
