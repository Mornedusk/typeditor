//! Sampling and the transient performance popover.
use super::*;
use gpui_component::ActiveTheme;
use settings::Label as L;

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
    processes: Vec<Process>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    kind: ProcessKind,
    pid: u32,
    rss: u64,
}

#[derive(PartialEq, Eq)]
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

    fn sample(&self, cache: &mut Option<sysinfo::System>) -> Vec<Process> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

        let app = std::process::id();
        let mut pids = vec![Pid::from_u32(app)];
        for pid in [self.service, self.harness]
            .into_iter()
            .flatten()
            .map(Pid::from_u32)
        {
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        // A partial refresh does not discard handles outside the requested set.
        if cache
            .as_ref()
            .is_none_or(|s| s.processes().keys().any(|pid| !pids.contains(pid)))
        {
            *cache = System::new().ok();
        }
        let Some(system) = cache.as_mut() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().without_tasks().with_memory(),
        );
        pids.into_iter()
            .filter_map(|pid| {
                let p = system.process(pid)?;
                if matches!(p.status(), ProcessStatus::Dead | ProcessStatus::Zombie) {
                    return None;
                }
                let pid = pid.as_u32();
                let kind = if pid == app {
                    ProcessKind::App
                } else if Some(pid) == self.service {
                    ProcessKind::Tinymist
                } else {
                    ProcessKind::Assistant
                };
                Some(Process {
                    kind,
                    pid,
                    rss: p.memory(),
                })
            })
            .collect()
    }
}

fn resources(processes: &[Process]) -> [Option<u64>; 3] {
    let mut rss = [None; 3];
    for process in processes {
        *rss[process.kind as usize].get_or_insert(0) += process.rss;
    }
    rss
}

fn resource_colors(theme: Theme) -> [u32; 3] {
    let palette = theme.mode().surfaces();
    [palette.blue, palette.teal, palette.violet]
}

fn segments(data: [Option<u64>; 3], width: u32) -> Vec<(usize, u32)> {
    let weights = data.map(|v| u128::from(v.unwrap_or_default()));
    let total: u128 = weights.iter().sum();
    let count = weights.iter().filter(|&&v| v > 0).count();
    if count == 0 {
        return vec![];
    }
    let usable = u128::from(width.saturating_sub(count as u32 - 1));
    let (mut sum, mut last) = (0, 0);
    weights
        .into_iter()
        .enumerate()
        .filter(|(_, n)| *n > 0)
        .map(|(i, w)| {
            sum += w;
            let edge = ((sum * usable + total / 2) / total) as u32;
            let size = edge - last;
            last = edge;
            (i, size)
        })
        .collect()
}
fn bytes(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64)
    } else {
        format_bytes(n)
    }
}

pub(super) struct PerfHudView {
    owner: WeakEntity<Workbench>,
    details: HudDetails,
    _poll: Task<()>,
}

impl PerfHudView {
    pub(super) fn new(owner: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        // The task only holds weak handles across awaits. Dropping the popup
        // cancels its timer and prevents an old query updating a reopened HUD.
        let shell = owner.clone();
        let poll = cx.spawn(async move |view, cx| {
            let mut sampler = None;
            while let Ok(request) = shell.read_with(cx, |s, _| ProcessQuery::capture(s)) {
                let (request, processes, cache) = cx
                    .background_spawn(async move {
                        let processes = request
                            .as_ref()
                            .map_or_else(Vec::new, |query| query.sample(&mut sampler));
                        (request, processes, sampler)
                    })
                    .await;
                sampler = cache;
                if view
                    .update(cx, |hud, cx| hud.refresh(request, processes, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
        Self {
            owner,
            details: HudDetails::default(),
            _poll: poll,
        }
    }

    fn refresh(
        &mut self,
        request: Option<ProcessQuery>,
        processes: Vec<Process>,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let s = owner.read(cx);
        if !s.overlay.hud || ProcessQuery::capture(s) != request {
            return;
        }
        let changed = self
            .details
            .refresh(Instant::now(), s.activity.frames.read(cx), |p99| {
                s.measurements(p99, cx)
            })
            || self.details.processes != processes;
        self.details.processes = processes;
        if changed {
            cx.notify();
        }
    }
}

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
        add(self.settings.label(L::UiFrameP99), ms(p99));
        add(
            self.bilingual("绘制耗时", "Raster time").into(),
            ms(p.raster_ms),
        );
        add(
            self.bilingual("实时预览", "Live preview").into(),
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
        add(
            self.settings.label(L::GpuUpload),
            upload.map_or_else(missing, bytes),
        );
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
            kind.map_or_else(
                || self.bilingual("编译耗时", "Compile time").into(),
                |k| self.t(k),
            ),
            ms(latest.map(|p| p.compile_ms)),
        );
        add(
            self.bilingual("comemo 缓存", "comemo cache").into(),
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
            self.bilingual("工作线程", "Workers").into(),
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

    fn metric_group(&self, title: &'static str) -> Div {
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
            self.settings.label(L::Assistant).into(),
        ]
    }

    fn memory_card(&self, width: f32, hud: &HudDetails, mono: &SharedString) -> Div {
        let colors = resource_colors(self.theme);
        let labels = self.process_labels();
        let rss = resources(&hud.processes);
        let total = if rss[ProcessKind::App as usize].is_some() {
            format_mib(rss.iter().flatten().sum())
        } else {
            self.t(K::Unmeasured)
        };
        let segments = segments(rss, width.round() as u32);
        let count = segments.len();
        let mut card = col()
            .flex_shrink_0()
            .pt(px(8.))
            .child(
                row()
                    .h(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .child(div().min_w_0().truncate().child(self.t(K::ResidentMemory)))
                    .child(spacer())
                    .child(div().flex_shrink_0().font_family(mono.clone()).child(total)),
            )
            .child(
                row()
                    .debug_selector(|| "resource-bar".into())
                    .my(px(6.))
                    .h(px(6.))
                    .gap(px(1.))
                    .rounded(px(3.))
                    .when(count == 0, |d| d.bg(rgb(self.ui().border_subtle)))
                    .children(segments.into_iter().enumerate().map(|(j, (i, w))| {
                        div()
                            .debug_selector(move || format!("resource-segment-{i}"))
                            .h(px(6.))
                            .w(px(w as f32))
                            .flex_shrink_0()
                            .when(j == 0, |d| d.rounded_l(px(3.)))
                            .when(j + 1 == count, |d| d.rounded_r(px(3.)))
                            .bg(rgb(colors[i]))
                    })),
            );
        let entries: Vec<_> = rss
            .into_iter()
            .enumerate()
            .filter_map(|(i, bytes)| bytes.map(|n| (i, n)))
            .collect();
        let columns = if width < 380. { 1 } else { 2 };
        let cell_width = if columns == 1 {
            width
        } else {
            (width - GAP) / 2.
        };
        for line in entries.chunks(columns) {
            card = card.child(row().gap(px(GAP)).children(line.iter().map(|&(i, n)| {
                row()
                    .debug_selector(move || format!("resource-{i}"))
                    .w(px(cell_width))
                    .h(px(22.))
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(8.))
                            .rounded(px(2.))
                            .bg(rgb(colors[i])),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(self.ui().text_secondary))
                            .child(labels[i].clone()),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .flex_shrink_0()
                            .child(format_mib(n)),
                    )
            })));
        }
        card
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
        let label_width = 142_f32.min((width - GAP) * 0.48);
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
                v.child(self.memory_card(width, hud, mono))
            });
        for (title, range) in [
            (
                self.bilingual("240 Hz 渲染与帧率", "240 Hz rendering and frames"),
                0..4,
            ),
            (self.bilingual("编译与缓存", "Compilation and cache"), 4..10),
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
            .metric_group(self.bilingual("活跃进程", "Active processes"))
            .debug_selector(|| "process-table".into());
        let labels = [
            self.bilingual("名称", "Name"),
            self.bilingual("状态", "Status"),
            "PID",
            "RSS",
        ];
        let cell = |i: usize, text: String, header: bool| {
            div()
                .min_w_0()
                .truncate()
                .when(i == 0 || compact, |c| c.flex_1())
                .when(!compact && i > 0, |c| {
                    c.flex_shrink_0().w(px([0., 80., 64., 88.][i]))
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
        for (index, process) in hud.processes.iter().enumerate() {
            let name = names[process.kind as usize].to_string();
            let pid = process.pid;
            let status = self.bilingual("运行中", "Running");
            let rss = format_mib(process.rss);
            let header =
                row()
                    .gap(px(8.))
                    .child(cell(0, name, false))
                    .child(cell(1, status.into(), false));
            let entry = if compact {
                col().h(px(44.)).justify_center().child(header).child(
                    row()
                        .gap(px(8.))
                        .child(cell(0, format!("PID {pid}"), false))
                        .child(cell(3, format!("RSS {rss}"), false)),
                )
            } else {
                header
                    .h(px(ROW))
                    .child(cell(2, pid.to_string(), false))
                    .child(cell(3, rss, false))
            };
            processes = processes.child(entry.debug_selector(move || format!("process-{index}")));
        }
        body.child(processes)
    }
}
#[cfg(test)]
mod tests {
    use super::{
        Duration, HISTORY, HudDetails, HudSamples, Instant, REFRESH, Theme, ThemeMode,
        resource_colors,
    };

    #[test]
    fn resource_legend_and_segments_contrast_with_popup() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            for (i, ink) in resource_colors(theme).into_iter().enumerate() {
                let ratio = crate::shell::tests::contrast(ink, theme.popup_bg());
                assert!(ratio >= 4.5, "{mode:?} series {i} #{ink:06X}: {ratio}");
            }
        }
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
fn process_shares_group_ai_once_and_close_the_bar() {
    use ProcessKind::*;
    let process = |kind, pid, rss| Process { kind, pid, rss };
    let processes = [
        process(App, 1, 400),
        process(Tinymist, 2, 200),
        process(Assistant, 3, 150),
        process(Assistant, 4, 50),
    ];
    assert_eq!(resources(&processes[..1]), [Some(400), None, None]);
    assert_eq!(resources(&processes[..2]), [Some(400), Some(200), None]);
    let weights = resources(&processes);
    assert_eq!(weights, [Some(400), Some(200), Some(200)]);
    assert_eq!(weights.iter().flatten().sum::<u64>(), 800);
    assert_eq!(segments(weights, 400), vec![(0, 199), (1, 100), (2, 99)]);
    assert!(segments([Some(0), None, None], 400).is_empty());
    assert_eq!(
        segments([Some(1), None, Some(u64::MAX)], 400),
        vec![(0, 0), (2, 399)]
    );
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
    let mut child = Command::new(&executable)
        .args([
            "--exact",
            "shell::perf_hud::process_sampling_requires_a_running_child",
        ])
        .env(PEER, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let mut query = ProcessQuery {
        service: None,
        harness: Some(child.id()),
        generation: 0,
    };
    let mut cache = None;
    let live = query.sample(&mut cache);
    let repeated = query.sample(&mut cache);
    query.service = Some(child.id());
    let service = query.sample(&mut cache);
    assert!(child.wait()?.success());
    let exited = query.sample(&mut cache);
    let kinds = |processes: &[Process]| {
        processes
            .iter()
            .filter(|p| p.pid == child.id())
            .map(|p| p.kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(&live), [ProcessKind::Assistant]);
    assert_eq!(kinds(&repeated), [ProcessKind::Assistant]);
    assert_eq!(kinds(&service), [ProcessKind::Tinymist]);
    assert!(kinds(&exited).is_empty());
    assert_eq!(exited[0].pid, std::process::id());
    assert!(exited[0].rss > 0);
    Ok(())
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
    let _guard = super::tests::WORKFLOW.lock();
    let (_temp, app, mut v, shell) = super::tests::project_window("= Heading");
    let count = |v: &mut gpui::VisualTestContext| {
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(!s.overlay.hud && s.activity.hud.is_none());
            assert!(!s.activity.pending);
            s.activity.frames.read(cx).frames.len()
        })
    };
    // Let the one-shot build check expire before testing an idle window.
    v.executor().advance_clock(Duration::from_secs(2));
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
    assert_eq!(UI_BUDGET_MS, 3.5);
    v.executor().advance_clock(Duration::from_secs(2));
    v.run_until_parked();
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.activity.hud.is_none());
            s.overlay.hud = true;
            cx.notify();
        })
    });
    v.run_until_parked();
    let notifications = Rc::new(Cell::new(0));
    let (weak, _observers) = v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(!s.activity.pending);
        let hud = s.activity.hud.clone().expect("open HUD");
        let sidebar = s.session.sidebar.clone();
        let editor = s.editor().unwrap();
        let preview = s.session.canvas.clone().unwrap();
        // Force a change independent of real RSS fluctuations.
        hud.update(cx, |view, _| {
            assert!(!view.details.processes.is_empty());
            view.details.processes.clear();
        });
        let count = notifications.clone();
        (
            hud.downgrade(),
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
        assert!(
            !weak
                .upgrade()
                .unwrap()
                .read(cx)
                .details
                .processes
                .is_empty()
        );
    });
    drop(_observers);
    let close = v.debug_bounds("close-hud").unwrap();
    v.simulate_click(close.center(), Default::default());
    v.run_until_parked();
    assert!(weak.upgrade().is_none());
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
            let bar = v.debug_bounds("resource-bar").expect("bar");
            let processes = v.debug_bounds("process-table").expect("table");
            let app = v.debug_bounds("process-0").expect("app");
            assert_eq!(hud.size.width, px(width));
            assert_eq!(bar.size, size(px(width - 36.), px(6.)));
            assert!(bar.bottom() <= v.debug_bounds("perf-label-0").expect("p99").top());
            assert!(processes.top() >= v.debug_bounds("perf-value-9").expect("eviction").bottom());
            assert!(app.right() <= hud.right() - px(12.) && app.bottom() <= hud.bottom());
            assert_eq!(app.size.height, px(if width < 400. { 44. } else { 24. }));
        }
    }
    app.quit();
}
