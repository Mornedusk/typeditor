//! Sampling and the transient performance popover.
use super::*;
use gpui_component::ActiveTheme;
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate,
    System,
};

mod gpu;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct GpuSample {
    usage: Option<f32>,
    dedicated: Option<(u64, u64, u64)>,
}

#[cfg(feature = "desktop")]
fn preview_budget(memory: MemoryStatus, budget_mib: usize) -> (usize, PreviewAdmissionPolicy) {
    let adaptive = typeditor_core::compiler::adaptive_preview_budget_mib(
        budget_mib as u32,
        memory.available_bytes,
    );
    (
        (memory.preview_budget(u64::from(adaptive) << 20) >> 20) as usize,
        PreviewAdmissionPolicy {
            allow_prefetch: memory.allow_prefetch(),
            allow_thumbnails: memory.allow_thumbnails(),
        },
    )
}
impl Workbench {
    #[cfg(feature = "desktop")]
    pub(super) fn preview_budget_mib(&self) -> usize {
        preview_budget(self.activity.memory, self.settings.budget).0
    }
    #[cfg(feature = "desktop")]
    pub(super) fn apply_preview_budget(
        &self,
        v: &mut PreviewCanvas,
        cx: &mut Context<PreviewCanvas>,
    ) {
        let (budget, admission) = preview_budget(self.activity.memory, self.settings.budget);
        if v.stats().budget != budget << 20 {
            v.set_budget(budget);
        }
        v.set_admission_policy(admission, cx);
    }

    pub(super) fn apply_memory(&mut self, memory: MemoryStatus, cx: &mut Cx) {
        let previous = std::mem::replace(&mut self.activity.memory, memory);
        let changed = previous.pressure != memory.pressure
            || previous.compile_paused != memory.compile_paused;
        #[cfg(feature = "desktop")]
        let budget_changed =
            preview_budget(previous, self.settings.budget).0 != self.preview_budget_mib();
        #[cfg(feature = "desktop")]
        let changed = changed || budget_changed;
        if !changed && (!memory.compile_paused || previous.rss_bytes == memory.rss_bytes) {
            return;
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                v.set_compile_paused(memory.compile_paused, memory.rss_bytes, cx);
                if previous.pressure != memory.pressure || budget_changed {
                    self.apply_preview_budget(v, cx);
                    cx.notify()
                }
            });
        }
        cx.notify()
    }
    pub(super) fn sample(&mut self, cx: &mut Cx) {
        let Some(p) = &self.session.project else {
            return;
        };
        let memory = p.compiler.memory_status();
        self.apply_memory(memory, cx);
        let Some(p) = &self.session.project else {
            return;
        };
        let perf = self.snapshot(p, memory, cx);
        let old_page = self.activity.perf.current_page;
        if perf.current_page != old_page
            && let Some(page) = perf.current_page
            && let Ok(search) = p.compiler.search_index(p.wanted)
        {
            let id = search.heading_at_page(page, 0.).map(|h| h.id);
            self.session
                .sidebar
                .update(cx, |s, cx| s.update_model(cx, |m| m.follow_heading(id)))
        }
        let changed = old_page != perf.current_page
            || self.activity.perf.cache_used_bytes != perf.cache_used_bytes;
        self.activity.perf = perf;
        self.activity.replay.update_perf(&self.activity.perf);
        if changed {
            cx.notify()
        }
    }

    fn snapshot(&self, p: &Project, memory: MemoryStatus, cx: &App) -> PerfSnapshot {
        let perf = PerfSnapshot {
            compile_ms: p.latest.as_ref().map(|b| b.compile_ms),
            comemo_active: Some(true),
            rss_bytes: memory.rss_bytes,
            total_pages: self.total(),
            current_page: self.page(cx),
            ..Default::default()
        };
        #[cfg(feature = "desktop")]
        let mut perf = perf;
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            let stats = canvas.read(cx).stats();
            perf.cache_used_bytes = Some(stats.used() as u64);
            perf.cache_budget_bytes = Some(stats.budget as u64);
            perf.gpu_used_bytes = Some(stats.gpu_logical as u64);
            perf.active_workers = Some(stats.active_workers as u32);
            perf.total_workers = Some(stats.total_workers as u32);
            perf.raster_ms = stats.raster_ms;
        }
        perf
    }
}

const REFRESH: Duration = Duration::from_millis(250);
const HISTORY: usize = 240;
const EDGE: f32 = 10.;
const BOTTOM: f32 = METRICS.status_bar_height + 6.;
pub(super) const UI_BUDGET_MS: f64 = 3.5;
const PADDING: f32 = 12.;
const GAP: f32 = 12.;
const HEADER: f32 = 28.;
const ROW: f32 = 24.;
const SHELL: f32 = 2. * (PADDING + 1.);

// GPUI's click recognizer refreshes the entire window on both mouse edges.
// Neither HUD control paints a pressed state. Consume only left presses here
// and keep the button's normal on_click for keyboard and accessibility.
pub(super) fn hud_pointer(button: Stateful<Div>, w: &mut Window, cx: &mut Cx) -> Stateful<Div> {
    let pressed = w.use_keyed_state("hud-pointer", cx, |_, _| false);
    let down = pressed.clone();
    let outside = pressed.clone();
    button
        .capture_any_mouse_down(move |event, w, cx| {
            if event.button == MouseButton::Left {
                w.prevent_default();
                cx.stop_propagation();
                down.update(cx, |state, _| *state = true);
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            outside.update(cx, |state, _| *state = false);
        })
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |s, _, w, cx| {
                if pressed.update(cx, |state, _| std::mem::take(state)) {
                    cx.stop_propagation();
                    s.command(K::Performance, w, cx);
                }
            }),
        )
}

/// Only the popup owns process data, background requests and table refreshes.
#[derive(Default)]
struct HudDetails {
    resources: ResourceSample,
    refreshed: Option<Instant>,
    over_budget: bool,
    rows: Vec<(SharedString, SharedString)>,
}

/// Sample render to paint, excluding idle time and asynchronous presentation.
/// Never notify or request a frame from paint. The next render reads the sample.
pub(super) fn frame_probe(samples: Entity<HudSamples>, start: Instant) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, _, cx| {
            let now = Instant::now();
            samples.update(cx, |hud, _| hud.observe(now, now.duration_since(start)));
        },
    )
    .absolute()
    .size(px(1.))
}

#[derive(Default)]
pub(super) struct HudSamples {
    warmed_up: bool,
    frames: VecDeque<Duration>,
    live: Option<(Instant, f64)>,
    gpu_slot: std::sync::OnceLock<std::sync::Arc<gpu::Slot>>,
}

impl HudSamples {
    pub(super) fn live_frame_ms(&self) -> Option<f64> {
        self.live.map(|(_, ms)| ms)
    }

    fn observe(&mut self, now: Instant, elapsed: Duration) {
        if !self.warmed_up {
            self.warmed_up = true;
            return;
        }
        if self
            .live
            .is_none_or(|(last, _)| now.saturating_duration_since(last) >= REFRESH)
        {
            self.live = Some((now, elapsed.as_secs_f64() * 1000.));
        }
        if self.frames.len() >= HISTORY {
            self.frames.pop_front();
        }
        self.frames.push_back(elapsed);
    }
    fn p99(&self) -> Option<f64> {
        let rank = (self.frames.len() * 99).div_ceil(100).checked_sub(1)?;
        let mut frames: Vec<_> = self.frames.iter().copied().collect();
        let (_, value, _) = frames.select_nth_unstable(rank);
        Some(value.as_secs_f64() * 1000.)
    }
}

impl HudDetails {
    fn refresh(
        &mut self,
        now: Instant,
        samples: &HudSamples,
        rows: impl FnOnce(Option<f64>) -> Vec<(SharedString, SharedString)>,
    ) -> bool {
        if self
            .refreshed
            .is_some_and(|last| now.saturating_duration_since(last) < REFRESH)
        {
            return false;
        }
        let p99 = samples.p99();
        let over_budget = p99.is_some_and(|ms| ms > UI_BUDGET_MS);
        let rows = rows(p99);
        let changed = self.rows != rows || self.over_budget != over_budget;
        self.over_budget = over_budget;
        self.rows = rows;
        self.refreshed = Some(now);
        changed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ProcessKind {
    App,
    Tinymist,
    Assistant,
}

#[derive(Debug, Clone, PartialEq)]
struct Process {
    kind: ProcessKind,
    pid: u32,
    rss: u64,
    cpu: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProcessQuery {
    service: Option<u32>,
    harness: Option<u32>,
    generation: u64,
}

impl ProcessQuery {
    fn capture(s: &Workbench) -> Option<Self> {
        s.settings.hud_details.then(|| Self {
            service: s
                .session
                .project
                .as_ref()
                .and_then(|p| p.lsp.as_ref())
                .and_then(typeditor_core::lsp::LspClient::pid),
            harness: s.live.pid(),
            generation: s.live.generation,
        })
    }
}

#[derive(Default, PartialEq)]
struct ResourceSample {
    processes: Vec<Process>,
    memory: Option<(u64, u64)>,
    cpu: Option<f32>,
    gpu: GpuSample,
}

#[derive(Clone, Copy)]
struct ProcessCpu {
    pid: Pid,
    start_time: u64,
    generation: Option<u64>,
    measured_at: Instant,
    total_ms: u64,
    usage: Option<f32>,
}

impl ProcessCpu {
    fn with_previous(mut self, previous: Self, cores: usize) -> Self {
        if self.start_time != previous.start_time
            || self.generation != previous.generation
            || self.total_ms < previous.total_ms
        {
            return self;
        }
        let elapsed = self
            .measured_at
            .saturating_duration_since(previous.measured_at);
        if elapsed < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL || elapsed.is_zero() {
            return previous;
        }
        let cpu_seconds = (self.total_ms - previous.total_ms) as f64 / 1000.;
        let usage = (100. * cpu_seconds / elapsed.as_secs_f64()) as f32;
        self.usage = cpu_percent(true, Some(usage), cores);
        self
    }
}

struct ResourceSampler {
    host: Option<System>,
    host_baseline: Option<Instant>,
    host_cpu: Option<f32>,
    process_cpu: [Option<ProcessCpu>; 3],
    #[cfg(test)]
    lifetime: std::sync::Arc<()>,
}

impl ResourceSampler {
    fn new() -> Self {
        Self {
            host: Self::system(),
            host_baseline: None,
            host_cpu: None,
            process_cpu: [None; 3],
            #[cfg(test)]
            lifetime: std::sync::Arc::default(),
        }
    }

    fn system() -> Option<System> {
        match System::new() {
            Ok(system) => Some(system),
            Err(error) => {
                tracing::debug!(?error, "HUD system counters unavailable");
                None
            }
        }
    }

    fn sample(&mut self, query: ProcessQuery, now: Instant) -> ResourceSample {
        let mut result = ResourceSample::default();
        let app = Pid::from_u32(std::process::id());
        let mut pids = [app; 3];
        let mut len = 1;
        for pid in [query.service, query.harness]
            .into_iter()
            .flatten()
            .map(Pid::from_u32)
        {
            if !pids[..len].contains(&pid) {
                pids[len] = pid;
                len += 1;
            }
        }
        let pids = &pids[..len];

        // Scoped sysinfo refreshes only evict dead PIDs in the requested set.
        // Release the old process handles before rebuilding on membership removals.
        if self
            .host
            .as_ref()
            .is_some_and(|host| host.processes().keys().any(|pid| !pids.contains(pid)))
        {
            drop(self.host.take());
            self.host = Self::system();
            self.host_baseline = None;
        }
        let Some(host) = &mut self.host else {
            self.process_cpu = [None; 3];
            return result;
        };
        let ready = self.host_baseline.is_some_and(|last| {
            now.saturating_duration_since(last) >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL
        });
        host.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let total = host.total_memory();
        result.memory = (total > 0).then(|| (host.used_memory(), total));
        // Read process counters close to now, before cold host CPU setup can delay them.
        host.refresh_processes_specifics(
            ProcessesToUpdate::Some(pids),
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_memory()
                .with_cpu(),
        );
        if ready || self.host_baseline.is_none() {
            host.refresh_cpu_specifics(CpuRefreshKind::nothing().with_usage());
            self.host_baseline = Some(now);
            if ready {
                self.host_cpu =
                    cpu_percent(!host.cpus().is_empty(), Some(host.global_cpu_usage()), 1);
            }
        }
        result.cpu = self.host_cpu;
        let cores = host.cpus().len();
        let previous = std::mem::take(&mut self.process_cpu);
        for (slot, &pid) in self.process_cpu.iter_mut().zip(pids) {
            let Some(process) = host.process(pid).filter(|p| {
                p.start_time() != 0
                    && !matches!(p.status(), ProcessStatus::Dead | ProcessStatus::Zombie)
            }) else {
                continue;
            };
            let kind = if pid == app {
                ProcessKind::App
            } else if Some(pid.as_u32()) == query.service {
                ProcessKind::Tinymist
            } else {
                ProcessKind::Assistant
            };
            // Windows supplies cumulative CPU time even on the first refresh,
            // before its own CPU percentage has a valid baseline.
            let mut cpu = ProcessCpu {
                pid,
                start_time: process.start_time(),
                generation: (pid != app && Some(pid.as_u32()) == query.harness)
                    .then_some(query.generation),
                measured_at: now,
                total_ms: process.accumulated_cpu_time(),
                usage: None,
            };
            if let Some(previous) = previous.iter().flatten().find(|p| p.pid == pid) {
                cpu = cpu.with_previous(*previous, cores);
            }
            *slot = Some(cpu);
            result.processes.push(Process {
                kind,
                pid: pid.as_u32(),
                rss: process.memory(),
                cpu: cpu.usage,
            });
        }
        result
    }
}

fn cpu_percent(ready: bool, usage: Option<f32>, cores: usize) -> Option<f32> {
    usage
        .filter(|n| ready && cores > 0 && n.is_finite())
        .map(|n| (n / cores as f32).clamp(0., 100.))
}

fn resource_weights(
    processes: &[Process],
    metric: impl Fn(&Process) -> u64,
    used: u64,
) -> [u64; 4] {
    let mut weights = [0_u64; 4];
    for process in processes {
        let weight = &mut weights[process.kind as usize];
        *weight = weight.saturating_add(metric(process));
    }
    weights[3] = used.saturating_sub(app_total(weights));
    weights
}

fn app_total(weights: [u64; 4]) -> u64 {
    weights[..3].iter().copied().fold(0, u64::saturating_add)
}

fn resource_colors(theme: Theme) -> [u32; 4] {
    let palette = theme.mode().surfaces();
    [
        palette.blue,
        palette.teal,
        palette.violet,
        theme.ui().text_muted,
    ]
}

const RESOURCE_RADIUS: u32 = 3;
const RESOURCE_TRACK_HEIGHT: u32 = 2 * RESOURCE_RADIUS;

fn segments(data: [u64; 4], capacity: u64, width: u32, app_groups: usize) -> [u32; 4] {
    let weights = data.map(u128::from);
    let total = weights.iter().sum::<u128>().max(capacity.into());
    if capacity == 0 || width == 0 {
        return [0; 4];
    }
    let (mut cumulative, mut edge) = (0, 0);
    let mut sizes = weights.map(|weight| {
        cumulative += weight;
        let next = ((cumulative * u128::from(width) + total / 2) / total) as u32;
        let size = next - edge;
        edge = next;
        size
    });

    let active = data.iter().filter(|&&n| n > 0).count() as u32;
    let mut floors = if width >= active * RESOURCE_RADIUS {
        data.map(|n| if n > 0 { RESOURCE_RADIUS } else { 0 })
    } else {
        let apps = data[..app_groups].iter().filter(|&&n| n > 0).count() as u32;
        let minimum = RESOURCE_RADIUS.min(width / apps.max(1));
        std::array::from_fn(|i| {
            if i < app_groups && data[i] > 0 {
                minimum
            } else {
                0
            }
        })
    };
    // GPUI clamps even one-sided radii to half the segment width.
    if width >= (active + active.min(2)) * RESOURCE_RADIUS {
        if let Some(first) = data.iter().position(|&n| n > 0) {
            floors[first] = RESOURCE_TRACK_HEIGHT;
        }
        if let Some(last) = data.iter().rposition(|&n| n > 0) {
            floors[last] = RESOURCE_TRACK_HEIGHT;
        }
    }

    // Use free track space before reducing the longest segment above its floor.
    let mut free = width - edge;
    for i in 0..sizes.len() {
        while sizes[i] < floors[i] {
            if free > 0 {
                free -= 1;
            } else if let Some(donor) = (0..sizes.len())
                .filter(|&j| sizes[j] > floors[j])
                .max_by_key(|&j| sizes[j])
            {
                sizes[donor] -= 1;
            } else {
                break;
            }
            sizes[i] += 1;
        }
    }
    sizes
}

const CPU_SCALE: u64 = 100;
const CPU_CAPACITY: u64 = 100 * CPU_SCALE;
const GIB: f64 = (1_u64 << 30) as f64;

fn cpu_weight(percent: f32) -> u64 {
    if percent > 0. {
        ((f64::from(percent) * CPU_SCALE as f64).round() as u64).max(1)
    } else {
        0
    }
}

fn cpu_label(value: Option<f32>, missing: &str) -> String {
    value.map_or_else(|| missing.into(), |n| format!("{n:.1}%"))
}

fn bytes(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64)
    } else {
        format_bytes(n)
    }
}

struct PollSample {
    resources: ResourceSample,
    #[cfg(test)]
    lifetime: Option<std::sync::Weak<()>>,
}

pub(super) struct PerfHudView {
    owner: WeakEntity<Workbench>,
    details: HudDetails,
    _poll: Task<()>,
    gpu_poll: Option<Task<()>>,
    _owner_observer: Option<gpui::Subscription>,
    #[cfg(test)]
    sampler_lifetime: Option<std::sync::Weak<()>>,
}

impl PerfHudView {
    pub(super) fn new(owner: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        let owner_observer = owner
            .upgrade()
            .map(|shell| cx.observe(&shell, |hud, _, cx| hud.sync_gpu(cx)));
        #[cfg(all(test, feature = "desktop", debug_assertions))]
        let probe = cx
            .try_global::<poll_tests::Probe>()
            .and_then(|p| p.host.clone());
        #[cfg(all(test, feature = "desktop", debug_assertions))]
        let clock = cx.background_executor().clone();
        // The worker owns native counters until the foreground poll drops
        // its channel endpoints, including when a sample is in flight.
        let (requests, pending) = async_channel::bounded::<Option<ProcessQuery>>(1);
        let (results, samples) = async_channel::bounded(1);
        cx.background_spawn(async move {
            let mut sampler: Option<ResourceSampler> = None;
            while let Ok(request) = pending.recv().await {
                if results.is_closed() {
                    break;
                }
                let sample = if let Some(query) = request {
                    let sampler = sampler.get_or_insert_with(ResourceSampler::new);
                    let now = Instant::now();
                    #[cfg(all(test, feature = "desktop", debug_assertions))]
                    let now = if probe.is_some() { clock.now() } else { now };
                    let sample = sampler.sample(query, now);
                    #[cfg(all(test, feature = "desktop", debug_assertions))]
                    if let Some(probe) = &probe {
                        probe.pause(query).await;
                    }
                    sample
                } else {
                    sampler = None;
                    ResourceSample::default()
                };
                let sample = PollSample {
                    resources: sample,
                    #[cfg(test)]
                    lifetime: sampler
                        .as_ref()
                        .map(|s| std::sync::Arc::downgrade(&s.lifetime)),
                };
                if results.send(sample).await.is_err() {
                    break;
                }
            }
        })
        .detach();

        let shell = owner.clone();
        let poll = cx.spawn(async move |view, cx| {
            let clock = cx.background_executor().clone();
            while let Ok(request) = shell.read_with(cx, |s, _| {
                if s.overlay.hud {
                    ProcessQuery::capture(s)
                } else {
                    None
                }
            }) {
                if view.update(cx, |hud, cx| hud.sync_gpu(cx)).is_err() {
                    break;
                }
                let dispatched = clock.now();
                if requests.send(request).await.is_err() {
                    break;
                }
                let Ok(sample) = samples.recv().await else {
                    break;
                };
                let Ok(retry) = view.update(cx, |hud, cx| {
                    #[cfg(test)]
                    {
                        hud.sampler_lifetime = sample.lifetime;
                    }
                    hud.refresh(request, sample.resources, cx)
                }) else {
                    break;
                };
                if !retry {
                    clock
                        .timer(REFRESH.saturating_sub(clock.now().duration_since(dispatched)))
                        .await;
                }
            }
        });
        Self {
            owner,
            details: HudDetails::default(),
            _poll: poll,
            gpu_poll: None,
            _owner_observer: owner_observer,
            #[cfg(test)]
            sampler_lifetime: None,
        }
    }

    fn sync_gpu(&mut self, cx: &mut Context<Self>) {
        let owner = self.owner.upgrade();
        let active = owner
            .as_ref()
            .map(|owner| owner.read(cx))
            .filter(|s| cfg!(any(windows, test)) && Self::gpu_enabled(s));
        match active {
            Some(s) if self.gpu_poll.is_none() => {
                let slot = s
                    .activity
                    .frames
                    .read(cx)
                    .gpu_slot
                    .get_or_init(Default::default);
                self.gpu_poll = Some(gpu::poll(slot.clone(), cx));
            }
            None if self.gpu_poll.take().is_some() => {
                self.details.resources.gpu = GpuSample::default();
            }
            _ => {}
        }
    }

    fn gpu_enabled(s: &Workbench) -> bool {
        s.overlay.hud && s.settings.hud_details
    }

    fn refresh_gpu(&mut self, sample: GpuSample, cx: &mut Context<Self>) {
        if !self
            .owner
            .upgrade()
            .is_some_and(|owner| Self::gpu_enabled(owner.read(cx)))
        {
            return;
        }
        if self.details.resources.gpu != sample {
            self.details.resources.gpu = sample;
            cx.notify();
        }
    }

    fn refresh(
        &mut self,
        request: Option<ProcessQuery>,
        mut sample: ResourceSample,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(owner) = self.owner.upgrade() else {
            return false;
        };
        let s = owner.read(cx);
        if !s.overlay.hud {
            return request.is_some();
        }
        let current = ProcessQuery::capture(s);
        match (request, current) {
            (Some(request), Some(current)) if request != current => {
                sample.processes.retain(|process| match process.kind {
                    ProcessKind::App => true,
                    ProcessKind::Tinymist => current.service == Some(process.pid),
                    ProcessKind::Assistant => {
                        current.harness == Some(process.pid)
                            && current.service != Some(process.pid)
                            && current.generation == request.generation
                    }
                });
            }
            (_, None) => sample = ResourceSample::default(),
            _ => {}
        }
        sample.gpu = self.details.resources.gpu;
        let changed = self
            .details
            .refresh(Instant::now(), s.activity.frames.read(cx), |p99| {
                s.measurements(p99, cx)
            })
            || self.details.resources != sample;
        self.details.resources = sample;
        if changed {
            cx.notify();
        }
        current != request
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod poll_tests;

impl Render for PerfHudView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let popup = self
            .owner
            .update(cx, |s, cx| s.performance(w, cx, &mut self.details));
        div().absolute().inset_0().size_full().children(popup)
    }
}

impl Workbench {
    fn measurements(&self, p99: Option<f64>, cx: &App) -> Vec<(SharedString, SharedString)> {
        let project = self.session.project.as_ref();
        let memory = project.map_or(self.activity.memory, |p| p.compiler.memory_status());
        let snapshot = project.map(|p| self.snapshot(p, memory, cx));
        let p = snapshot.as_ref().unwrap_or(&self.activity.perf);
        let missing = || self.t(K::Unmeasured);
        let ms = |v: Option<f64>| v.map_or_else(missing, |n| format!("{n:.2} ms"));
        let mut rows = Vec::with_capacity(10);
        let mut add = |label: String, value: String| rows.push((label.into(), value.into()));
        add(self.t(K::UiFrameP99), ms(p99));
        add(self.t(K::RasterTime), ms(p.raster_ms));
        add(
            self.t(K::Preview),
            p.current_page
                .zip(p.total_pages)
                .map_or_else(missing, |(a, b)| self.tr.fmt_pages(a, b)),
        );
        #[cfg(feature = "desktop")]
        let upload = self
            .session
            .canvas
            .as_ref()
            .map(|canvas| canvas.read(cx).last_upload_bytes() as u64);
        #[cfg(not(feature = "desktop"))]
        let upload = {
            let _ = cx;
            None
        };
        add(self.t(K::GpuUpload), upload.map_or_else(missing, bytes));
        add(
            self.t(K::MainEntry),
            project.map_or_else(missing, |p| p.main().display().to_string()),
        );
        let latest = project.and_then(|p| p.latest.as_ref());
        let kind = latest.and_then(|p| project::current_success(p)).map(|b| {
            if b.is_incremental {
                K::IncrementalCompile
            } else {
                K::ColdCompile
            }
        });
        add(
            kind.map_or_else(|| self.t(K::CompileTime), |k| self.t(k)),
            ms(latest.map(|p| p.compile_ms)),
        );
        add(
            self.t(K::ComemoCache),
            p.comemo_active.map_or_else(missing, |b| {
                self.t(if b { K::Enabled } else { K::Disabled })
            }),
        );
        add(
            self.t(K::PreviewCache),
            p.cache_used_bytes
                .zip(p.cache_budget_bytes)
                .map_or_else(missing, |(n, b)| format!("{} / {}", bytes(n), bytes(b))),
        );
        add(
            self.t(K::Workers),
            p.active_workers
                .zip(p.total_workers)
                .map_or_else(missing, |(a, b)| format!("{a} / {b}")),
        );
        add(
            self.t(K::LastEviction),
            memory
                .last_eviction
                .map_or_else(|| "—".into(), |(_, d)| ms(Some(d.as_secs_f64() * 1000.))),
        );
        rows
    }
    fn performance(&self, w: &mut Window, cx: &mut Cx, hud: &mut HudDetails) -> Div {
        let size = content_bounds(w).size;
        let width = (f32::from(size.width) - 2. * EDGE).clamp(0., 436.);
        let height = (f32::from(size.height) - BOTTOM - EDGE).max(0.);
        if hud.rows.is_empty() {
            let p99 = self.activity.frames.read(cx).p99();
            hud.over_budget = p99.is_some_and(|ms| ms > UI_BUDGET_MS);
            hud.rows = self.measurements(p99, cx);
        }
        let table = self.metrics_table(width, height, hud, &cx.theme().mono_font_family);
        let close = self
            .action("close-hud", "", false, cx, |s, _, cx| {
                s.overlay.hud = false;
                cx.notify();
            })
            .map(|button| hud_pointer(button, w, cx))
            .debug_selector(|| "close-hud".into())
            .size(px(24.))
            .px_0()
            .icon_hint(self.t(K::Close))
            .child(chrome::icon("x", 14., self.ui().text_secondary));
        surface::popover(
            self.theme,
            self.motion.hud,
            surface::PopoverOrigin::AnchoredBottom(BOTTOM),
        )
        .debug_selector(|| "performance-hud".into())
        .right(px(EDGE))
        .w(px(width))
        .max_h(px(height))
        .p(px(PADDING))
        .occlude()
        .child(
            row()
                .h(px(HEADER))
                .text_size(px(14.))
                .flex_shrink_0()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.t(K::Performance)),
                )
                .child(close),
        )
        .child(table)
    }

    fn metric_group(&self, title: String) -> Div {
        col()
            .flex_shrink_0()
            .pt(px(8.))
            .mt(px(8.))
            .border_t_1()
            .border_color(rgb(self.ui().border_subtle))
            .child(
                div()
                    .h(px(20.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
    }
    fn process_labels(&self) -> [SharedString; 3] {
        [
            "Typeditor".into(),
            "Tinymist LSP".into(),
            self.t(K::Assistant).into(),
        ]
    }

    fn resource_legend(&self, entries: impl IntoIterator<Item = (u32, SharedString)>) -> Div {
        row()
            .gap(px(8.))
            .h(px(18.))
            .children(entries.into_iter().map(|(color, label)| {
                row()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(6.))
                            .rounded(px(2.))
                            .bg(rgb(color)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(color))
                            .child(label),
                    )
            }))
    }

    fn resource_monitor(&self, width: f32, sample: &ResourceSample, mono: &SharedString) -> Div {
        let colors = resource_colors(self.theme);
        let [app, service, assistant] = self.process_labels();
        let other: SharedString = self.t(K::HudOther).into();
        let legend = || {
            let labels = [
                app.clone(),
                service.clone(),
                assistant.clone(),
                other.clone(),
            ];
            if width < 320. {
                col()
                    .child(self.resource_legend(
                        colors[..2].iter().copied().zip(labels[..2].iter().cloned()),
                    ))
                    .child(self.resource_legend(
                        colors[2..].iter().copied().zip(labels[2..].iter().cloned()),
                    ))
            } else {
                self.resource_legend(colors.into_iter().zip(labels))
            }
        };
        let missing = self.tr.text(K::Unmeasured);
        let track = |id: &'static str, label: K, value: String, widths: [u32; 4]| {
            let active: Vec<(usize, u32)> = widths
                .into_iter()
                .enumerate()
                .filter(|&(_, size)| size > 0)
                .collect();
            let count = active.len();
            let height = px(RESOURCE_TRACK_HEIGHT as f32);
            let radius = px(RESOURCE_RADIUS as f32);
            col()
                .child(
                    row()
                        .h(px(18.))
                        .gap(px(8.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().min_w_0().flex_1().truncate().child(self.t(label)))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(mono.clone())
                                .child(value),
                        ),
                )
                .child(
                    row()
                        .debug_selector(move || id.into())
                        .h(height)
                        .overflow_hidden()
                        .rounded(radius)
                        .bg(rgb(self.ui().border_subtle))
                        .children(active.into_iter().enumerate().map(|(position, (i, size))| {
                            div()
                                .debug_selector(move || {
                                    if id == "resource-bar" {
                                        format!("resource-segment-{i}")
                                    } else {
                                        format!("{id}-segment-{i}")
                                    }
                                })
                                .h(height)
                                .w(px(size as f32))
                                .flex_shrink_0()
                                .bg(rgb(colors[i]))
                                .when(position == 0, |segment| segment.rounded_l(radius))
                                .when(position + 1 == count, |segment| segment.rounded_r(radius))
                        })),
                )
        };
        let width = width as u32;
        let (ram_used, ram_capacity) = sample.memory.unwrap_or_default();
        let rss = resource_weights(&sample.processes, |p| p.rss, ram_used);
        let rss_label =
            if ram_capacity > 0 && sample.processes.iter().any(|p| p.kind == ProcessKind::App) {
                format!(
                    "{:.2} / {:.1} GiB",
                    app_total(rss) as f64 / GIB,
                    ram_capacity as f64 / GIB
                )
            } else {
                missing.into()
            };
        let cpu = resource_weights(
            &sample.processes,
            |p| p.cpu.map_or(0, cpu_weight),
            sample.cpu.map_or(0, cpu_weight),
        );
        let (app_vram, used_vram, total_vram) = sample.gpu.dedicated.unwrap_or_default();
        let other_vram = used_vram.saturating_sub(app_vram);
        let vram = [app_vram, 0, 0, other_vram];
        let vram_label = if total_vram > 0 {
            format!("{} / {}", bytes(used_vram), bytes(total_vram))
        } else {
            missing.into()
        };
        col()
            .pt(px(2.))
            .gap(px(3.))
            .flex_shrink_0()
            .child(track(
                "resource-bar",
                K::ResidentMemory,
                rss_label,
                segments(rss, ram_capacity, width, 3),
            ))
            .child(
                track(
                    "cpu-bar",
                    K::HudCpuUsage,
                    cpu_label(sample.cpu, missing),
                    segments(
                        cpu,
                        if sample.cpu.is_some() {
                            CPU_CAPACITY
                        } else {
                            0
                        },
                        width,
                        3,
                    ),
                )
                .child(legend()),
            )
            .child(track(
                "gpu-bar",
                K::HudGpuUsage,
                cpu_label(sample.gpu.usage, missing),
                segments(
                    [sample.gpu.usage.map_or(0, cpu_weight), 0, 0, 0],
                    CPU_CAPACITY,
                    width,
                    0,
                ),
            ))
            .child(
                track(
                    "vram-bar",
                    K::HudDedicatedMemory,
                    vram_label,
                    segments(vram, total_vram, width, 1),
                )
                .child(self.resource_legend(
                    [(colors[0], app, app_vram), (colors[3], other, other_vram)].map(
                        |(color, label, amount)| {
                            let amount = if total_vram > 0 {
                                bytes(amount)
                            } else {
                                missing.into()
                            };
                            (color, format!("{label} {amount}").into())
                        },
                    ),
                )),
            )
    }
    fn metrics_table(
        &self,
        width: f32,
        height: f32,
        hud: &HudDetails,
        mono: &SharedString,
    ) -> Stateful<Div> {
        let width = (width - SHELL - 10.).max(0.);
        let compact = width < 360.;
        let label_width = 142_f32.min((width - GAP).max(0.) * 0.48);
        let amber = self.theme.mode().surfaces().amber;
        let mut body = col()
            .id("metrics")
            .debug_selector(|| "perf-rows".into())
            .w_full()
            .max_h(px((height - SHELL - HEADER).max(0.)))
            .pr(px(10.))
            .overflow_y_scroll()
            .text_size(px(12.))
            .line_height(px(18.))
            .when(self.settings.hud_details, |v| {
                v.child(self.resource_monitor(width, &hud.resources, mono))
            });
        for (title, range) in [
            (self.t(K::RenderingAndFrames), 0..4),
            (self.t(K::CompilationAndCache), 4..10),
        ] {
            let mut group = self.metric_group(title);
            for i in range {
                if !self.settings.hud_details && !matches!(i, 0 | 2 | 4 | 5) {
                    continue;
                }
                let Some((label, value)) = hud.rows.get(i) else {
                    continue;
                };
                let warning = i == 0 && hud.over_budget;
                let hint = value.clone();
                let truncated = value
                    .chars()
                    .map(|c| if c.is_ascii() { 7.2 } else { 12. })
                    .sum::<f32>()
                    > width - label_width - GAP;
                group = group.child(
                    row()
                        .h(px(ROW))
                        .w_full()
                        .gap(px(GAP))
                        .flex_shrink_0()
                        .child(
                            div()
                                .debug_selector(move || format!("perf-label-{i}"))
                                .w(px(label_width))
                                .min_w_0()
                                .flex_shrink_0()
                                .truncate()
                                .text_color(rgb(self.ui().text_secondary))
                                .child(label.clone()),
                        )
                        .child(
                            row()
                                .id(("metric", i))
                                .debug_selector(move || format!("perf-value-{i}"))
                                .gap(px(4.))
                                .min_w_0()
                                .flex_1()
                                .justify_end()
                                .when(warning, |d| {
                                    d.child(chrome::icon("warning", 14., amber).flex_shrink_0())
                                        .text_color(rgb(amber))
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_right()
                                        .truncate()
                                        .when(i == 4, |d| d.text_ellipsis_middle())
                                        .font_family(mono.clone())
                                        .child(value.clone()),
                                )
                                .when(truncated, |d| {
                                    d.tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                                }),
                        ),
                );
            }
            body = body.child(group)
        }
        if !self.settings.hud_details {
            return body;
        }
        let mut processes = self
            .metric_group(self.t(K::ActiveProcesses))
            .debug_selector(|| "process-table".into());
        let labels = [
            self.tr.text(K::ProcessName),
            self.tr.text(K::ProcessStatus),
            "PID",
            "RSS",
            "CPU %",
        ];
        let cell = |i: usize, text: String, header: bool| {
            div()
                .min_w_0()
                .truncate()
                .when(i == 0 || compact, |c| c.flex_1())
                .when(!compact && i > 0, |c| {
                    c.flex_shrink_0().w(px([0., 66., 55., 73., 58.][i]))
                })
                .when(i >= 2, |c| {
                    c.text_right()
                        .when(!header, |c| c.font_family(mono.clone()))
                })
                .when(header, |c| c.text_color(rgb(self.ui().text_secondary)))
                .child(text)
        };
        if !compact {
            processes = processes.child(
                row().gap(px(8.)).h(px(22.)).children(
                    labels
                        .iter()
                        .enumerate()
                        .map(|(i, l)| cell(i, l.to_string(), true)),
                ),
            );
        }
        let names = self.process_labels();
        for (index, process) in hud.resources.processes.iter().enumerate() {
            let name = names[process.kind as usize].to_string();
            let pid = process.pid;
            let status = self.t(K::ProcessRunning);
            let rss = bytes(process.rss);
            let cpu = cpu_label(process.cpu, self.tr.text(K::Unmeasured));
            let header = row()
                .gap(px(8.))
                .child(cell(0, name, false))
                .child(cell(1, status, false));
            let entry = if compact {
                col().h(px(44.)).justify_center().child(header).child(
                    row()
                        .gap(px(8.))
                        .child(cell(2, format!("PID {pid}"), false))
                        .child(cell(3, format!("RSS {rss}"), false))
                        .child(cell(4, format!("CPU {cpu}"), false)),
                )
            } else {
                header
                    .h(px(ROW))
                    .child(cell(2, pid.to_string(), false))
                    .child(cell(3, rss, false))
                    .child(cell(4, cpu, false))
            };
            processes = processes.child(entry.debug_selector(move || format!("process-{index}")));
        }
        body.child(processes)
    }
}
#[cfg(test)]
mod tests {
    use super::{
        Duration, HISTORY, HudDetails, HudSamples, Instant, REFRESH, Theme, ThemeMode, cpu_label,
        cpu_percent, resource_colors,
    };

    #[test]
    fn resource_legend_and_segments_contrast_with_popup() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let ui = typeditor_theme::contracts::ThemeProvider::ui(&theme);
            let colors = resource_colors(theme).into_iter().chain([
                ui.text_primary,
                ui.text_secondary,
                mode.surfaces().amber,
            ]);
            for (i, ink) in colors.enumerate() {
                let ratio = crate::shell::tests::contrast(ink, theme.popup_bg());
                assert!(ratio >= 4.5, "{mode:?} series {i} #{ink:06X}: {ratio}");
            }
        }
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn painted_resource_segments_contrast_with_popup_and_track() {
        use super::{GpuSample, Process, ProcessKind, ResourceSample};
        use crate::shell::{
            Workbench,
            settings::Settings,
            surface::floating_card,
            tests::{Temp, contrast, welcome_window},
        };
        use gpui::{
            Bounds, Context, Corners, Entity, Quad, Render, Rgba, VisualTestContext, Window,
            prelude::*, px, rgb, size,
        };
        use typeditor_theme::contracts::ThemeProvider;

        struct Monitor {
            shell: Entity<Workbench>,
            sample: ResourceSample,
        }

        impl Render for Monitor {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let shell = self.shell.read(cx);
                floating_card(shell.theme)
                    .debug_selector(|| "resource-test-popup".into())
                    .size_full()
                    .child(shell.resource_monitor(360., &self.sample, &"monospace".into()))
            }
        }

        for (mode, sparse) in [ThemeMode::Dark, ThemeMode::Light]
            .into_iter()
            .flat_map(|mode| [(mode, false), (mode, true)])
        {
            let temp = Temp::new();
            let mut settings = Settings::load_from(temp.0.join("settings.json"));
            settings.light = mode == ThemeMode::Light;
            let viewport = size(px(400.), px(240.));
            let (mut app, _welcome, shell) = welcome_window(settings, viewport);
            let mut sample = ResourceSample {
                processes: [
                    ProcessKind::App,
                    ProcessKind::Tinymist,
                    ProcessKind::Assistant,
                ]
                .into_iter()
                .enumerate()
                .map(|(i, kind)| Process {
                    kind,
                    pid: i as u32 + 1,
                    rss: 10,
                    cpu: Some(10.),
                })
                .collect(),
                memory: Some((70, 100)),
                cpu: Some(70.),
                gpu: GpuSample {
                    usage: Some(40.),
                    dedicated: Some((20, 60, 100)),
                },
            };
            if sparse {
                sample.processes[0].rss = 0;
                sample.processes[0].cpu = Some(0.01);
                sample.processes[1].rss = 1;
                sample.processes[1].cpu = None;
                sample.processes[2].rss = 1_000;
                sample.memory = Some((1_002, 10_000));
                sample.cpu = Some(10.02);
                sample.gpu.usage = Some(0.1);
                sample.gpu.dedicated = Some((1, 2, 1_000));
            }
            let window = app.open_window(viewport, |_, _| Monitor { shell, sample });
            let mut visual = VisualTestContext::from_window(*window, &app);
            visual.run_until_parked();

            let (quads, scale) =
                visual.update(|window, _| (window.painted_quads(), window.scale_factor()));
            let mut paint = |selector| {
                let bounds = visual.debug_bounds(selector).expect(selector);
                let bounds = visual.update(|window, _| {
                    Bounds::from_corners(
                        window.pixel_snap_point(bounds.origin).scale(scale),
                        window.pixel_snap_point(bounds.bottom_right()).scale(scale),
                    )
                });
                let radius_sum = |quad: &Quad| {
                    let r = quad.corner_radii;
                    (r.top_left + r.top_right + r.bottom_right + r.bottom_left).as_f32()
                };
                // GPUI may split a rounded fill into a square center and rounded strips.
                quads
                    .iter()
                    .filter_map(|q| {
                        (q.bounds == bounds)
                            .then(|| q.background.as_solid())
                            .flatten()
                            .filter(|color| color.a > 0.)
                            .map(|color| (q, color))
                    })
                    .max_by(|(a, _), (b, _)| radius_sum(a).total_cmp(&radius_sum(b)))
                    .expect(selector)
            };
            let theme = Theme::new(mode);
            let colors = resource_colors(theme);
            let (_, popup) = paint("resource-test-popup");
            assert_eq!(popup, rgb(theme.popup_bg()).into());
            for (bar, selectors) in [
                (
                    "resource-bar",
                    if sparse {
                        &[
                            (1, "resource-segment-1"),
                            (2, "resource-segment-2"),
                            (3, "resource-segment-3"),
                        ][..]
                    } else {
                        &[
                            (0, "resource-segment-0"),
                            (1, "resource-segment-1"),
                            (2, "resource-segment-2"),
                            (3, "resource-segment-3"),
                        ][..]
                    },
                ),
                (
                    "cpu-bar",
                    if sparse {
                        &[
                            (0, "cpu-bar-segment-0"),
                            (2, "cpu-bar-segment-2"),
                            (3, "cpu-bar-segment-3"),
                        ][..]
                    } else {
                        &[
                            (0, "cpu-bar-segment-0"),
                            (1, "cpu-bar-segment-1"),
                            (2, "cpu-bar-segment-2"),
                            (3, "cpu-bar-segment-3"),
                        ][..]
                    },
                ),
                ("gpu-bar", &[(0, "gpu-bar-segment-0")][..]),
                (
                    "vram-bar",
                    &[(0, "vram-bar-segment-0"), (3, "vram-bar-segment-3")][..],
                ),
            ] {
                let (track_quad, track) = paint(bar);
                assert_eq!(track, rgb(theme.ui().border_subtle).into());
                let radius = px(3.).scale(scale);
                let square = px(0.).scale(scale);
                assert_eq!(
                    track_quad.bounds.size.height,
                    px(6.).scale(scale),
                    "{mode:?} {bar}"
                );
                assert_eq!(
                    track_quad.corner_radii,
                    Corners::all(radius),
                    "{mode:?} {bar}"
                );
                let pack = |rgba: Rgba| u32::from(rgba) >> 8;
                for (position, &(index, selector)) in selectors.iter().enumerate() {
                    let (quad, ink) = paint(selector);
                    assert_eq!(ink, rgb(colors[index]).into(), "{mode:?} {selector}");
                    let left = if position == 0 { radius } else { square };
                    let right = if position + 1 == selectors.len() {
                        radius
                    } else {
                        square
                    };
                    assert_eq!(
                        quad.corner_radii,
                        Corners {
                            top_left: left,
                            bottom_left: left,
                            top_right: right,
                            bottom_right: right
                        },
                        "{mode:?} {selector}, sparse={sparse}"
                    );
                    let visible = pack(Rgba::from(track).blend(ink.into()));
                    let popup_ratio = contrast(visible, pack(popup.into()));
                    let track_ratio = contrast(visible, pack(track.into()));
                    assert!(
                        popup_ratio >= 4.5 && track_ratio >= 4.5,
                        "{mode:?} {selector} #{visible:06X}: {popup_ratio:.2} on popup, {track_ratio:.2} on track"
                    );
                }
            }
            app.quit();
        }
    }

    #[test]
    fn cpu_waits_for_a_baseline_and_uses_whole_machine_capacity() {
        assert_eq!(cpu_percent(false, Some(24.), 8), None);
        assert_eq!(cpu_percent(true, Some(24.), 8), Some(3.));
        assert_eq!(cpu_percent(true, Some(800.), 4), Some(100.));
        assert_eq!(cpu_percent(true, Some(-2.), 4), Some(0.));
        assert_eq!(cpu_percent(true, Some(f32::NAN), 4), None);
        assert_eq!(cpu_percent(true, Some(12.), 0), None);
        assert_eq!(cpu_label(None, "—"), "—");
        assert_eq!(cpu_label(Some(0.), "—"), "0.0%");
    }

    #[test]
    fn ui_budget_is_strict_and_sampled_with_the_value() {
        let mut hud = HudDetails::default();
        let mut samples = HudSamples::default();
        let now = Instant::now();
        samples.observe(now, Duration::from_secs(1));
        samples.observe(now, Duration::from_micros(3500));
        hud.refresh(now, &samples, |_| vec![]);
        assert!(!hud.over_budget);
        samples.observe(now + REFRESH, Duration::from_micros(3501));
        hud.refresh(now + REFRESH, &samples, |_| vec![]);
        assert!(hud.over_budget);
    }

    #[test]
    fn live_frame_skips_cold_start_and_throttles_only_the_readout() {
        let mut samples = HudSamples::default();
        let now = Instant::now();
        samples.observe(now, Duration::from_secs(1));
        assert_eq!(samples.live_frame_ms(), None);
        assert_eq!(samples.p99(), None);
        samples.observe(now, Duration::from_micros(1250));
        samples.observe(now + Duration::from_millis(249), Duration::from_millis(12));
        assert_eq!(samples.live_frame_ms(), Some(1.25));
        assert_eq!(samples.p99(), Some(12.));
        samples.observe(now + REFRESH, Duration::from_millis(9));
        assert_eq!(samples.live_frame_ms(), Some(9.));
    }

    #[test]
    fn hud_samples_are_bounded_and_refresh_at_most_four_times_per_second() {
        let mut samples = HudSamples::default();
        let mut hud = HudDetails::default();
        let now = Instant::now();
        for ms in 0..=HISTORY + 1 {
            samples.observe(now, Duration::from_millis(ms as u64));
        }
        assert_eq!(samples.frames.len(), HISTORY);
        assert_eq!(samples.p99(), Some(239.));
        hud.refresh(now, &samples, |_| Vec::new());
        hud.refresh(now + Duration::from_millis(249), &samples, |_| {
            panic!("early refresh")
        });
        hud.refresh(now + REFRESH, &samples, |_| vec![("a".into(), "b".into())]);
        assert_eq!(hud.rows.len(), 1);
    }
}

#[cfg(all(test, feature = "desktop"))]
#[::core::prelude::v1::test]
fn pressure_policy_distinguishes_thumbnail_and_prefetch_admission() {
    use Pressure::*;
    for (pressure, mb, prefetch, thumbs) in [
        (Normal, 384, true, true),
        (Warning, 192, true, false),
        (Critical, 192, false, false),
        (Normal, 384, true, true),
    ] {
        let (budget, p) = preview_budget(
            MemoryStatus {
                pressure,
                available_bytes: 2 << 30,
                ..Default::default()
            },
            384,
        );
        assert_eq!(
            (budget, p.allow_prefetch, p.allow_thumbnails),
            (mb, prefetch, thumbs)
        );
    }
    for (available_mib, expected) in [(0, 192), (512, 256), (1024, 384)] {
        let memory = MemoryStatus {
            available_bytes: available_mib << 20,
            ..Default::default()
        };
        assert_eq!(preview_budget(memory, 384).0, expected);
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn process_shares_group_ai_once_and_keep_host_scale() {
    use ProcessKind::*;
    let process = |kind, pid, rss| Process {
        kind,
        pid,
        rss,
        cpu: None,
    };
    let processes = [
        process(App, 1, 400),
        process(Tinymist, 2, 200),
        process(Assistant, 3, 150),
        process(Assistant, 4, 50),
    ];
    let rss = |processes: &[Process], used| resource_weights(processes, |p| p.rss, used);
    assert_eq!(rss(&processes[..1], 500), [400, 0, 0, 100]);
    assert_eq!(rss(&processes[..2], 500), [400, 200, 0, 0]);
    let weights = rss(&processes, 1200);
    assert_eq!(weights, [400, 200, 200, 400]);
    assert_eq!(app_total(weights), 800);
    assert_eq!(segments(weights, 1600, 400, 3), [100, 50, 50, 100]);
    assert_eq!(segments([17, 0, 0, 0], 640, 400, 3), [11, 0, 0, 0]);
    assert_eq!(segments([0; 4], 640, 400, 3), [0; 4]);
    assert_eq!(segments([1; 4], 0, 400, 3), [0; 4]);
    assert_eq!(segments([1, 1, 1, u64::MAX], u64::MAX, 6, 3), [2, 2, 2, 0]);
    for width in [0, 1, 2, 3, 5, 6, 7, 400, u32::MAX] {
        for data in [
            [1, 1, 1, 0],
            [1, 10, 1, 50],
            [1, 1, 1, u64::MAX],
            [u64::MAX; 4],
        ] {
            let widths = segments(data, 150, width, 3);
            assert!(widths.iter().map(|&n| u64::from(n)).sum::<u64>() <= u64::from(width));
            assert!(widths[..3].iter().all(|&n| n >= 3.min(width / 3)));
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn segment_floors_respect_visibility_and_endcap_thresholds() {
    let sparse = [0, 1_000, 0, 1];
    assert_eq!(segments(sparse, 1_001, 5, 3), [0, 5, 0, 0]);
    assert_eq!(segments(sparse, 1_001, 6, 3), [0, 3, 0, 3]);
    assert_eq!(segments(sparse, 1_001, 11, 3), [0, 8, 0, 3]);
    assert_eq!(segments(sparse, 1_001, 12, 3), [0, 6, 0, 6]);

    let overflow = [1, 1, 1, u64::MAX];
    assert_eq!(segments(overflow, u64::MAX, 11, 3), [3, 3, 3, 2]);
    assert_eq!(segments(overflow, u64::MAX, 12, 3), [3, 3, 3, 3]);
    assert_eq!(segments(overflow, u64::MAX, 18, 3), [6, 3, 3, 6]);

    let tiny_gpu = [1, 0, 0, 0];
    assert_eq!(segments(tiny_gpu, 1_000, 5, 0), [3, 0, 0, 0]);
    assert_eq!(segments(tiny_gpu, 1_000, 6, 0), [6, 0, 0, 0]);
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn process_sampling_requires_a_running_child() -> std::io::Result<()> {
    use std::process::{Command, Stdio};

    const PEER: &str = "TYPEDITOR_HUD_TEST_PEER";
    if std::env::var_os(PEER).is_some() {
        std::io::stdin().read_line(&mut String::new())?;
        return Ok(());
    }
    let executable = std::env::current_exe()?;
    let spawn = || {
        Command::new(&executable)
            .args([
                "--exact",
                "shell::perf_hud::process_sampling_requires_a_running_child",
            ])
            .env(PEER, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
    };
    let mut child = spawn()?;
    let mut service = spawn()?;
    let app = std::process::id();
    let mut query = ProcessQuery {
        service: Some(app),
        harness: None,
        generation: 0,
    };
    let assert_pids = |sampler: &ResourceSampler, sample: &ResourceSample, expected: &[u32]| {
        let actual: Vec<_> = sample.processes.iter().map(|p| p.pid).collect();
        assert_eq!(actual, expected);
        let cache = sampler.host.as_ref().expect("system").processes();
        assert_eq!(cache.len(), expected.len());
        assert!(
            expected
                .iter()
                .all(|pid| cache.contains_key(&Pid::from_u32(*pid)))
        );
        assert_eq!(sampler.process_cpu.iter().flatten().count(), expected.len());
    };
    let child_cpu = |sample: &ResourceSample, pid| {
        sample
            .processes
            .iter()
            .find(|p| p.pid == pid)
            .expect("known process")
            .cpu
    };
    let mut sampler = ResourceSampler::new();
    let interval = sysinfo::MINIMUM_CPU_UPDATE_INTERVAL;
    let start = Instant::now();
    let cold = sampler.sample(query, start);
    assert_pids(&sampler, &cold, &[app]);
    assert_eq!(cold.processes[0].kind, ProcessKind::App);
    assert_eq!(child_cpu(&cold, app), None);

    query.harness = Some(child.id());
    let first_at = start + interval;
    let first = sampler.sample(query, first_at);
    assert_pids(&sampler, &first, &[app, child.id()]);
    assert_eq!(first.processes[1].kind, ProcessKind::Assistant);
    assert_eq!(child_cpu(&first, child.id()), None);
    assert!(child_cpu(&first, app).is_some());

    query.service = Some(child.id());
    let duplicate = sampler.sample(query, first_at);
    assert_pids(&sampler, &duplicate, &[app, child.id()]);
    assert_eq!(duplicate.processes[1].kind, ProcessKind::Tinymist);
    assert_eq!(duplicate.cpu, first.cpu);
    assert_eq!(child_cpu(&duplicate, app), child_cpu(&first, app));

    query.service = Some(service.id());
    let staggered_at = first_at + interval / 2;
    let staggered = sampler.sample(query, staggered_at);
    assert_pids(&sampler, &staggered, &[app, service.id(), child.id()]);
    assert_eq!(sampler.host_baseline, Some(first_at));
    assert_eq!(child_cpu(&staggered, service.id()), None);
    assert_eq!(child_cpu(&staggered, child.id()), None);

    let warmed = sampler.sample(query, first_at + interval);
    assert!(child_cpu(&warmed, child.id()).is_some());
    assert_eq!(child_cpu(&warmed, service.id()), None);
    let warmed_at = staggered_at + interval;
    let warmed = sampler.sample(query, warmed_at);
    assert!(child_cpu(&warmed, service.id()).is_some());
    query.generation += 1;
    let regenerated = sampler.sample(query, warmed_at);
    assert_eq!(child_cpu(&regenerated, child.id()), None);
    assert_eq!(
        child_cpu(&regenerated, service.id()),
        child_cpu(&warmed, service.id())
    );

    query.harness = None;
    let removed = sampler.sample(query, warmed_at);
    assert_pids(&sampler, &removed, &[app, service.id()]);
    assert_eq!(sampler.host_baseline, Some(warmed_at));
    assert_eq!(removed.cpu, warmed.cpu);
    assert_eq!(child_cpu(&removed, app), child_cpu(&warmed, app));
    assert_eq!(
        child_cpu(&removed, service.id()),
        child_cpu(&warmed, service.id())
    );

    for _ in 0..4 {
        query.harness = Some(child.id());
        let readded = sampler.sample(query, warmed_at);
        assert_pids(&sampler, &readded, &[app, service.id(), child.id()]);
        assert_eq!(child_cpu(&readded, child.id()), None);
        query.harness = None;
        let removed = sampler.sample(query, warmed_at);
        assert_pids(&sampler, &removed, &[app, service.id()]);
    }
    query.harness = Some(child.id());
    let readded = sampler.sample(query, warmed_at);
    assert_eq!(child_cpu(&readded, child.id()), None);
    let readded_at = warmed_at + interval;
    let readded = sampler.sample(query, readded_at);
    assert!(child_cpu(&readded, child.id()).is_some());
    assert!(child.wait()?.success());
    let exited = sampler.sample(query, readded_at);
    assert_pids(&sampler, &exited, &[app, service.id()]);
    assert!(service.wait()?.success());
    let exited = sampler.sample(query, readded_at);
    assert_pids(&sampler, &exited, &[app]);
    Ok(())
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn process_cpu_restarts_on_start_time_change_or_counter_regression() {
    let previous = ProcessCpu {
        pid: Pid::from_u32(std::process::id()),
        start_time: 1,
        generation: None,
        measured_at: Instant::now(),
        total_ms: 200,
        usage: Some(10.),
    };
    let measured_at = previous.measured_at + sysinfo::MINIMUM_CPU_UPDATE_INTERVAL;
    let fresh = ProcessCpu {
        start_time: previous.start_time + 1,
        measured_at,
        total_ms: previous.total_ms + 10,
        usage: None,
        ..previous
    };
    assert_eq!(fresh.with_previous(previous, 1).usage, None);
    let regressed = ProcessCpu {
        total_ms: previous.total_ms - 1,
        start_time: previous.start_time,
        ..fresh
    };
    assert_eq!(regressed.with_previous(previous, 1).usage, None);
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn live_hud_host_resource_probe() {
    let opened = Instant::now();
    let mut sampler = ResourceSampler::new();
    let query = ProcessQuery {
        service: None,
        harness: None,
        generation: 0,
    };
    let started = Instant::now();
    let warmup = REFRESH.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    let (first, first_ready) = std::thread::scope(|scope| {
        // Generate app CPU work even while Windows initializes its counters.
        let _busy_core = scope.spawn(|| {
            while started.elapsed() < warmup {
                std::hint::spin_loop();
            }
        });
        let first = sampler.sample(query, started);
        (first, opened.elapsed())
    });
    assert_eq!(first.cpu, None);
    assert_eq!(first.gpu, GpuSample::default());
    let app = first.processes.first().expect("live app process");
    assert_eq!(app.cpu, None);
    assert_eq!(app.pid, std::process::id());
    assert!(app.rss > 0);
    let (used, total) = first.memory.expect("physical RAM counters on first sample");
    assert!(used > 0 && used <= total);
    eprintln!(
        "HUD first sample ready after {first_ready:?}, PID {}, RSS {} B, host RAM {used}/{total} B",
        app.pid, app.rss,
    );

    let sample = sampler.sample(query, Instant::now());
    let cpu_ready = opened.elapsed();
    let (used, total) = sample.memory.expect("physical RAM counters");
    let app = sample.processes.first().expect("live app process");
    let cpu = sample.cpu.expect("host CPU counter after baseline");
    let app_cpu = app.cpu.expect("app CPU counter after baseline");
    assert!((0. ..=100.).contains(&cpu));
    assert!(app_cpu > 0. && app_cpu <= 100.);
    assert!(app.rss > 0 && used > 0 && used <= total);
    assert_eq!(sample.gpu, GpuSample::default());
    eprintln!(
        "HUD CPU sample ready after {cpu_ready:?}, host CPU {cpu:.6}%, app CPU {app_cpu:.6}%, RAM app {} B, host used {used} B, capacity {total} B",
        app.rss,
    );
}

#[cfg(all(test, feature = "desktop"))]
#[::core::prelude::v1::test]
fn warm_title_hover_and_hud_reopen_preserve_the_split_workspace() {
    use super::tests;
    use std::fs;
    use typeditor_sidebar::panels::FileScope;

    let _guard = tests::WORKFLOW.lock();
    let dir = tests::Temp::new();
    for i in 1..50 {
        fs::write(dir.0.join(format!("section-{i}.typ")), "= Section").unwrap();
    }
    let pages = (1..=22)
        .map(|i| format!("= Chapter {i}\n#lorem(120)\n"))
        .collect::<Vec<_>>()
        .join("#pagebreak()\n");
    fs::write(dir.0.join("main.typ"), pages).unwrap();
    let mut settings = Settings::load_from(dir.0.join(".cache/settings.json"));
    settings.reduce = true;
    let (project, doc) = Project::open(
        ProjectConfig::new(&dir.0, "main.typ"),
        vec![],
        settings.clone(),
    )
    .unwrap();
    tests::wait(&project, project.wanted);
    let viewport = size(px(1440.), px(900.));
    let (app, mut v, shell) = tests::welcome_window(settings, viewport);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.install(project, doc, false, w, cx);
            s.change_scope(FileScope::ProjectFiles, cx);
            assert_eq!(s.explorer().unwrap().files().count(), 50);
            assert_eq!(s.total(), Some(22));
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.intent(
                AppIntent::JumpToPage(PagePosition {
                    page_1based: 13,
                    x_pt: 0.,
                    y_pt: 0.,
                }),
                w,
                cx,
            );
        })
    });
    v.executor().advance_clock(Duration::from_secs(2));
    // Release GPUI omits debug selectors. Locate two real title actions by
    // entering them, including the platform-specific window control inset.
    let mut buttons = Vec::new();
    for x in (0..1440).step_by(8) {
        let at = point(px(x as f32), px(METRICS.title_bar_height / 2.));
        v.simulate_mouse_move(at, None, Default::default());
        if let Some(id) = v.update(|_, cx| {
            shell
                .read(cx)
                .layout
                .title_hint
                .as_ref()
                .map(|h| h.0.clone())
        }) && buttons.last().is_none_or(|(last, _)| *last != id)
        {
            buttons.push((id, at));
            if buttons.len() == 2 {
                break;
            }
        }
    }
    assert_eq!(buttons.len(), 2);
    let trigger = point(
        viewport.width - px(24.),
        viewport.height - px(METRICS.status_bar_height / 2.),
    );
    v.simulate_mouse_down(trigger, MouseButton::Left, Default::default());
    v.simulate_mouse_up(buttons[0].1, MouseButton::Left, Default::default());
    v.update(|_, cx| {
        shell.update(cx, |s, _| {
            assert!(
                !s.overlay.hud,
                "dragging off the trigger must cancel the press"
            );
            s.settings.reduce = false;
        })
    });
    let toggle = |v: &mut VisualTestContext, open| {
        v.simulate_mouse_move(trigger, None, Default::default());
        v.simulate_click(trigger, Default::default());
        for _ in 0..HISTORY {
            if !v.update(|_, cx| shell.read(cx).motion.hud.is_active()) {
                break;
            }
            v.executor()
                .advance_clock(Duration::from_secs_f64(1. / 240.));
            v.update(|w, cx| w.simulate_next_frame(cx));
            v.run_until_parked();
        }
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(!s.motion.hud.is_active());
            assert!(s.layout.title_hint.is_none());
            assert_eq!(s.overlay.hud, open);
            assert_eq!(s.activity.hud.is_some(), open);
            assert_ne!(cx.theme().mono_font_family.as_ref(), "monospace");
        });
    };
    toggle(&mut v, true);
    // The page jump beacon expires on the real session clock. Raster workers
    // also run outside GPUI's simulated executor. Wait for both to settle
    // and drain pending paints before observing the next HUD animation.
    let canvas = v.update(|_, cx| shell.read(cx).session.canvas.clone().unwrap());
    let start = Instant::now();
    loop {
        v.executor()
            .advance_clock(Duration::from_secs_f64(1. / 240.));
        v.run_until_parked();
        let (stats, beacon, callbacks) = v.update(|w, cx| {
            let preview = canvas.read(cx);
            (
                preview.stats(),
                preview.beacon_active(),
                w.simulate_next_frame(cx),
            )
        });
        if !beacon
            && callbacks == 0
            && stats.raster_count >= 22
            && stats.thumbnails > 0
            && stats.gpu_logical > 0
            && stats.reserved + stats.ready + stats.retiring == 0
            && stats.active_workers + stats.queued + stats.ready_items == 0
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "preview did not settle: {stats:?}"
        );
        std::thread::yield_now();
    }

    let (pumps, _observers) = v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.page(cx), Some(13));
        assert!(s.layout.grid.dock > 0. && s.layout.grid.preview_slot > 0.);
        let editor = s.editor().unwrap();
        let sidebar = s.session.sidebar.clone();
        (
            s.motion.pumps,
            [
                cx.observe(&editor, |_, _| panic!("hover invalidated editor")),
                cx.observe(&canvas, |canvas, cx| {
                    panic!("hover invalidated preview: {:?}", canvas.read(cx).stats())
                }),
                cx.observe(&sidebar, |_, _| panic!("hover invalidated sidebar")),
            ],
        )
    });
    for i in 0..340 {
        let (id, at) = &buttons[i % 2];
        v.simulate_mouse_move(*at, None, Default::default());
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(&s.layout.title_hint.as_ref().unwrap().0, id);
            assert_eq!(s.motion.pumps, pumps);
        });
    }
    toggle(&mut v, false);
    toggle(&mut v, true);
    v.update(|_, cx| {
        let samples = shell.read(cx).activity.frames.read(cx);
        assert_eq!(samples.frames.len(), HISTORY);
        let p99 = samples.p99().unwrap();
        eprintln!("Warm title hover and HUD reopen P99 {p99:.3} ms");
        if !cfg!(debug_assertions) {
            assert!(p99 <= UI_BUDGET_MS, "warm P99 {p99:.3} ms");
        }
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn closed_hud_samples_rendered_frames_without_scheduling_idle_activity() {
    use super::tests;

    let _guard = tests::WORKFLOW.lock();
    let temp = tests::Temp::new();
    let mut settings = Settings::load_from(temp.0.join("settings.json"));
    settings.reduce = true;
    settings.set_probe_state(false, true);
    let (app, mut v, shell) = tests::welcome_window(settings, size(px(1024.), px(800.)));
    let count = |v: &mut gpui::VisualTestContext| {
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(!s.overlay.hud && s.activity.hud.is_none());
            assert!(!s.activity.pending);
            s.activity.frames.read(cx).frames.len()
        })
    };
    // The frame probe discards its first painted frame.
    v.update(|_, cx| shell.update(cx, |_, cx| cx.notify()));
    let before = count(&mut v);
    v.update(|_, cx| shell.update(cx, |_, cx| cx.notify()));
    let painted = count(&mut v);
    assert!(painted > before);
    v.executor().advance_clock(Duration::from_secs(2));
    assert_eq!(count(&mut v), painted);
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn hud_poll_notifies_only_the_popup_and_close_releases_it() {
    use std::{cell::Cell, rc::Rc};

    let _guard = super::tests::WORKFLOW.lock();
    let (_temp, app, mut v, shell) = super::tests::project_window("= Heading");
    let (gpu, gpu_pause) = poll_tests::Gate::new();
    assert_eq!(UI_BUDGET_MS, 3.5);
    v.executor().advance_clock(Duration::from_secs(2));
    v.run_until_parked();
    v.update(|_, cx| {
        cx.set_global(poll_tests::Probe {
            host: None,
            gpu: gpu_pause,
        });
        shell.update(cx, |s, cx| {
            assert!(s.activity.hud.is_none());
            s.overlay.hud = true;
            cx.notify();
        })
    });
    v.run_until_parked();
    gpu.started.try_recv().expect("GPU poll waiting");
    let notifications = Rc::new(Cell::new(0));
    let sentinel = GpuSample {
        usage: Some(-1.),
        dedicated: None,
    };
    let (weak, sampler, observers) = v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(!s.activity.pending);
        let hud = s.activity.hud.clone().expect("open HUD");
        let sidebar = s.session.sidebar.clone();
        let editor = s.editor().unwrap();
        let preview = s.session.canvas.clone().unwrap();
        // Force a change independent of real RSS fluctuations.
        hud.update(cx, |view, _| {
            assert!(!view.details.resources.processes.is_empty());
            view.details.resources.processes.clear();
            view.details.resources.gpu = sentinel;
        });
        let count = notifications.clone();
        (
            hud.downgrade(),
            hud.read(cx)
                .sampler_lifetime
                .clone()
                .expect("sampler initialized"),
            [
                cx.observe(&hud, move |_, _| count.set(count.get() + 1)),
                cx.observe(&shell, |_, _| panic!("HUD notified Workbench")),
                cx.observe(&sidebar, |_, _| panic!("HUD notified sidebar")),
                cx.observe(&editor, |_, _| panic!("HUD notified editor")),
                cx.observe(&preview, |_, _| panic!("HUD notified preview")),
            ],
        )
    });
    v.executor().advance_clock(REFRESH);
    v.run_until_parked();
    assert_eq!(notifications.get(), 1);
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(!s.activity.pending);
        let hud = weak.upgrade().unwrap();
        assert!(!hud.read(cx).details.resources.processes.is_empty());
        assert_eq!(hud.read(cx).details.resources.gpu, sentinel);
    });
    gpu.resume.try_send(()).unwrap();
    v.run_until_parked();
    assert_eq!(notifications.get(), 2);
    v.update(|_, cx| {
        let hud = weak.upgrade().unwrap();
        assert_ne!(hud.read(cx).details.resources.gpu, sentinel);
        assert!(!hud.read(cx).details.resources.processes.is_empty());
    });
    assert!(sampler.upgrade().is_some());
    drop(observers);

    // Exercise a poll during the exit animation while the HUD entity is
    // still mounted, then reverse the overlay before it gets unmounted.
    v.update(|_, cx| shell.update(cx, |s, _| s.overlay.hud = false));
    v.executor().advance_clock(REFRESH);
    v.run_until_parked();
    assert!(weak.upgrade().is_some());
    assert!(sampler.upgrade().is_none());
    v.update(|_, cx| shell.update(cx, |s, _| s.overlay.hud = true));
    v.executor().advance_clock(REFRESH);
    v.run_until_parked();
    let reopened_sampler = v.update(|_, cx| {
        weak.upgrade()
            .unwrap()
            .read(cx)
            .sampler_lifetime
            .clone()
            .expect("poll resumed")
    });
    assert!(reopened_sampler.upgrade().is_some());

    let close = v.debug_bounds("close-hud").unwrap();
    v.simulate_click(close.center(), Default::default());
    v.run_until_parked();
    assert!(weak.upgrade().is_none());
    assert!(
        reopened_sampler.upgrade().is_none(),
        "background sampler retained after HUD close"
    );
    drop(gpu);
    v.executor().advance_clock(2 * REFRESH);
    v.run_until_parked();
    v.update(|_, cx| assert!(shell.read(cx).activity.hud.is_none()));
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn resource_monitor_is_bounded_in_both_themes_and_compact_mode() {
    let _guard = super::tests::WORKFLOW.lock();
    let (_temp, app, mut v, shell) = super::tests::project_window("= Heading");
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.theme = Theme::new(mode);
                s.overlay.hud = true;
                cx.notify();
            })
        });
        for (window, width) in [(1024., 436.), (360., 340.)] {
            v.simulate_resize(size(px(window), px(940.)));
            v.run_until_parked();
            let hud = v.debug_bounds("performance-hud").expect("hud");
            let bars = ["resource-bar", "cpu-bar", "gpu-bar", "vram-bar"]
                .map(|id| v.debug_bounds(id).expect(id));
            let processes = v.debug_bounds("process-table").expect("table");
            let app = v.debug_bounds("process-0").expect("app");
            assert_eq!(hud.size.width, px(width));
            assert!(
                bars.iter()
                    .all(|bar| bar.size == size(px(width - 36.), px(6.)))
            );
            assert!(bars.windows(2).all(|pair| pair[0].bottom() < pair[1].top()));
            assert!(bars[3].bottom() <= v.debug_bounds("perf-label-0").expect("p99").top());
            assert!(processes.top() >= v.debug_bounds("perf-value-9").expect("eviction").bottom());
            assert!(app.right() <= hud.right() - px(12.) && app.bottom() <= hud.bottom());
            assert_eq!(app.size.height, px(if width < 400. { 44. } else { 24. }));
        }
    }
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.settings.hud_details = false;
            cx.notify();
        })
    });
    v.executor().advance_clock(REFRESH);
    v.run_until_parked();
    for id in [
        "resource-bar",
        "cpu-bar",
        "gpu-bar",
        "vram-bar",
        "process-table",
    ] {
        assert!(v.debug_bounds(id).is_none(), "{id} visible without details");
    }
    for id in [
        "perf-label-0",
        "perf-label-2",
        "perf-label-4",
        "perf-label-5",
    ] {
        assert!(v.debug_bounds(id).is_some(), "{id} missing without details");
    }
    app.quit();
}
