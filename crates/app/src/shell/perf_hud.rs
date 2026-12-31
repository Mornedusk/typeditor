//! Sampling and the transient performance popover.
use super::*;
use settings::Label as L;

#[cfg(feature = "desktop")]
fn preview_budget(memory: MemoryStatus, budget_mib: usize) -> (usize, PreviewAdmissionPolicy) {
    (
        (memory.preview_budget((budget_mib as u64) << 20) >> 20) as usize,
        PreviewAdmissionPolicy {
            allow_prefetch: memory.allow_prefetch(),
            allow_thumbnails: memory.allow_thumbnails(),
        },
    )
}
impl Workbench {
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
        if !changed && (!memory.compile_paused || previous.rss_bytes == memory.rss_bytes) {
            return;
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                v.set_compile_paused(memory.compile_paused, memory.rss_bytes, cx);
                if previous.pressure != memory.pressure {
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
        let old_page = self.activity.perf.current_page;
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
}

const REFRESH: Duration = Duration::from_millis(250);
const HISTORY: usize = 240;
const EDGE: f32 = 10.;
const BOTTOM: f32 = METRICS.status_bar_height + 6.;
const UI_BUDGET_MS: f64 = 3.5;
const PADDING: f32 = 12.;
const GAP: f32 = 12.;
const HEADER: f32 = 28.;
const ROW: f32 = 24.;
const SHELL: f32 = 2. * (PADDING + 1.);

/// Scoped to consecutive frames displaying this HUD. The clock starts at
/// workbench render and stops at HUD paint. This measures UI work, excluding
/// idle time between frames and asynchronous GPU presentation.
#[derive(Default)]
pub(super) struct HudSamples {
    inflight: bool,
    resources: [Option<u64>; 4],
    children: Vec<Process>,
    frames: VecDeque<Duration>,
    refreshed: Option<Instant>,
    over_budget: bool,
    rows: Vec<(SharedString, SharedString)>,
}

impl HudSamples {
    fn observe(&mut self, elapsed: Duration) {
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
    fn refresh(
        &mut self,
        now: Instant,
        rows: impl FnOnce(Option<f64>) -> Vec<(SharedString, SharedString)>,
    ) {
        if self
            .refreshed
            .is_none_or(|last| now.saturating_duration_since(last) >= REFRESH)
        {
            let p99 = self.p99();
            self.over_budget = p99.is_some_and(|ms| ms > UI_BUDGET_MS);
            self.rows = rows(p99);
            self.refreshed = Some(now);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    name: &'static str,
    pid: u32,
    start: u64,
    rss: u64,
}
const SERVICE: &str = "Tinymist LSP";
#[derive(PartialEq, Eq, Clone)]
struct ChildQuery {
    service: Option<u32>,
    harness: Option<PathBuf>,
    generation: u64,
}
impl ChildQuery {
    fn capture(s: &Workbench) -> Self {
        Self {
            service: s
                .session
                .project
                .as_ref()
                .and_then(|p| p.lsp.as_ref())
                .and_then(|l| l.process_id()),
            harness: s
                .settings
                .current_profile()
                .filter(|_| s.live.connected())
                .and_then(|p| p.executable_path.clone()),
            generation: s.live.generation,
        }
    }
    fn sample(&self) -> Vec<Process> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let pids = self.service.map(|pid| [Pid::from_u32(pid)]);
        let executable = self.harness.as_ref().and_then(|p| p.canonicalize().ok());
        let mut kind = ProcessRefreshKind::nothing().with_memory().without_tasks();
        let scope = if executable.is_some() {
            kind = kind.with_exe(UpdateKind::Always);
            ProcessesToUpdate::All
        } else if let Some(pids) = &pids {
            ProcessesToUpdate::Some(pids)
        } else {
            return vec![];
        };
        let Ok(mut system) = System::new() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(scope, true, kind);
        let parent = Pid::from_u32(std::process::id());
        let mut children = Vec::new();
        for (&pid, p) in system.processes() {
            if p.parent() != Some(parent) {
                continue;
            }
            let pid = pid.as_u32();
            let name = if self.service == Some(pid) {
                SERVICE
            } else if executable.is_some()
                && p.exe().and_then(|v| v.canonicalize().ok()) == executable
            {
                "AI Harness"
            } else {
                continue;
            };
            children.push(Process {
                name,
                pid,
                start: p.start_time(),
                rss: p.memory(),
            });
        }
        children.sort_by_key(|p| (p.name != SERVICE, p.pid));
        children
    }
}

fn resources(p: &PerfSnapshot, children: &[Process]) -> [Option<u64>; 4] {
    [
        p.rss_bytes,
        p.cache_used_bytes
            .zip(p.gpu_used_bytes)
            .and_then(|(used, gpu)| used.checked_sub(gpu)),
        p.gpu_used_bytes,
        children.iter().find(|p| p.name == SERVICE).map(|p| p.rss),
    ]
}
fn resource_colors(theme: Theme) -> [u32; 4] {
    let palette = theme.mode().surfaces();
    let gpu_slate = theme.pair(0x8A919F, 0x707782);
    [
        palette.blue,
        palette.neutral,
        gpu_slate,
        theme.ui().text_primary,
    ]
}

fn segments(data: [Option<u64>; 4], width: u32) -> Vec<(usize, u32)> {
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

impl Workbench {
    pub(super) fn poll_hud(&mut self, cx: &mut Cx) {
        let Some(samples) = self.activity.hud.clone().filter(|h| {
            let hud = h.read(cx);
            self.overlay.hud
                && !hud.inflight
                && hud.refreshed.is_none_or(|last| last.elapsed() >= REFRESH)
        }) else {
            return;
        };
        let request = ChildQuery::capture(self);
        let detailed = self.settings.hud_details;
        samples.update(cx, |h, _| h.inflight = true);
        let task = cx.background_spawn(async move {
            let children = if detailed {
                request.sample()
            } else {
                Vec::new()
            };
            (request, children)
        });
        cx.spawn(async move |view, cx| {
            let (request, children) = task.await;
            let _ = view.update(cx, |s, cx| {
                if s.activity.hud.as_ref() != Some(&samples) {
                    return;
                }
                let mut redraw = false;
                samples.update(cx, |hud, cx| {
                    hud.inflight = false;
                    if !s.overlay.hud || ChildQuery::capture(s) != request {
                        return;
                    }
                    let now = Instant::now();
                    if hud
                        .refreshed
                        .is_some_and(|last| now.saturating_duration_since(last) < REFRESH)
                    {
                        return;
                    }
                    let values = resources(&s.activity.perf, &children);
                    let p99 = hud.p99();
                    let rows = s.measurements(p99, cx);
                    let changed = hud.resources != values
                        || hud.children != children
                        || hud.rows != rows
                        || hud.over_budget != p99.is_some_and(|value| value > UI_BUDGET_MS);
                    hud.refresh(now, |_| rows);
                    hud.resources = values;
                    hud.children = children;
                    redraw = changed;
                });
                if redraw {
                    cx.notify()
                }
            });
        })
        .detach();
    }
    fn measurements(&self, p99: Option<f64>, cx: &App) -> Vec<(SharedString, SharedString)> {
        let p = &self.activity.perf;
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
        let project = self.session.project.as_ref();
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
            self.activity
                .memory
                .last_eviction
                .map_or_else(|| "—".into(), |(_, d)| ms(Some(d.as_secs_f64() * 1000.))),
        );
        rows
    }
    pub(super) fn performance(&self, w: &mut Window, start: Instant, cx: &mut Cx) -> Div {
        let size = w.viewport_size();
        let width = (f32::from(size.width) - 2. * EDGE).clamp(0., 436.);
        let height = (f32::from(size.height) - BOTTOM - EDGE).max(0.);
        let Some(samples) = self.activity.hud.clone() else {
            return div();
        };
        if samples.read(cx).rows.is_empty() {
            samples.update(cx, |h, cx| {
                h.rows = self.measurements(None, cx);
                h.resources = resources(&self.activity.perf, &[]);
            });
        }
        let table = self.metrics_table(width, height, samples.read(cx));
        let close = self
            .action("close-hud", "", false, cx, |s, _, cx| {
                s.overlay.hud = false;
                cx.notify();
            })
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
        .border_color(rgb(self.theme.mode().surfaces().control_border))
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
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, _, cx| {
                    let elapsed = start.elapsed();
                    samples.update(cx, |hud, _| hud.observe(elapsed));
                },
            )
            .absolute()
            .size(px(1.)),
        )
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
    fn memory_card(&self, width: f32, hud: &HudSamples) -> Div {
        let colors = resource_colors(self.theme);
        let labels = [
            "Typeditor · RSS",
            self.bilingual("预览缓存 · 非显存", "Preview cache · non-GPU"),
            self.bilingual("显存 · 逻辑", "GPU · logical"),
            "Tinymist LSP · RSS",
        ];
        let compact = width < 360.;
        let segments = segments(hud.resources, width.round() as u32);
        let count = segments.len();
        let heading = self.bilingual("常驻内存", "Resident memory");
        let caption = self.bilingual(
            "指标相对大小 · 口径有重叠",
            "Relative sizes · values overlap",
        );
        let value = |v: Option<u64>| v.map_or_else(|| self.t(K::Unmeasured), bytes);
        let mut card = col().flex_shrink_0().pt(px(8.)).child(
            row()
                .when(compact, |d| d.flex_col().items_start())
                .child(
                    div()
                        .h(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .child(format!("{heading}  {}", value(hud.resources[0]))),
                )
                .when(!compact, |d| d.child(spacer()))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(self.ui().text_secondary))
                        .child(caption),
                ),
        );
        let per_row = if compact { 1 } else { 2 };
        for start in (0..4).step_by(per_row) {
            card = card.child(
                row()
                    .mt(px(if start == 0 { 6. } else { 4. }))
                    .gap(px(12.))
                    .children((start..start + per_row).map(|i| {
                        col()
                            .debug_selector(move || format!("resource-{i}"))
                            .flex_1()
                            .child(
                                row()
                                    .gap(px(6.))
                                    .h(px(18.))
                                    .child(div().size(px(6.)).rounded(px(3.)).bg(rgb(colors[i])))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(rgb(self.ui().text_secondary))
                                            .child(labels[i]),
                                    ),
                            )
                            .child(
                                div()
                                    .pl(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .font_family("monospace")
                                    .text_size(px(13.))
                                    .h(px(18.))
                                    .child(value(hud.resources[i])),
                            )
                    })),
            );
        }
        card.child(
            row()
                .debug_selector(|| "resource-bar".into())
                .mt(px(8.))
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
        )
    }
    fn metrics_table(&self, width: f32, height: f32, hud: &HudSamples) -> Stateful<Div> {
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
                v.child(self.memory_card(width, hud))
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
                                        .font_family("monospace")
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
                    c.text_right().when(!header, |c| c.font_family("monospace"))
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
        let app = ("Typeditor", std::process::id(), hud.resources[0]);
        let children = hud.children.iter().map(|p| (p.name, p.pid, Some(p.rss)));
        for (index, (name, pid, rss)) in std::iter::once(app).chain(children).enumerate() {
            let status = self.bilingual("运行中", "Running");
            let rss = rss.map_or_else(|| self.t(K::Unmeasured), bytes);
            let header = row()
                .gap(px(8.))
                .child(cell(0, name.into(), false))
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
        Duration, HISTORY, HudSamples, Instant, REFRESH, Theme, ThemeMode, resource_colors,
    };

    #[test]
    fn resource_legend_and_segments_contrast_with_popup() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            for (i, ink) in resource_colors(theme).into_iter().enumerate() {
                let ratio = crate::shell::tests::contrast(ink, theme.popup_bg());
                let minimum = if i == 2 { 4.4 } else { 3.0 };
                assert!(ratio >= minimum, "{mode:?} series {i} #{ink:06X}: {ratio}");
            }
        }
    }

    #[test]
    fn ui_budget_is_strict_and_sampled_with_the_value() {
        let mut hud = HudSamples::default();
        let now = Instant::now();
        hud.observe(Duration::from_micros(3500));
        hud.refresh(now, |_| vec![]);
        assert!(!hud.over_budget);
        hud.observe(Duration::from_micros(3501));
        hud.refresh(now + REFRESH, |_| vec![]);
        assert!(hud.over_budget);
    }

    #[test]
    fn hud_samples_are_bounded_and_refresh_at_most_four_times_per_second() {
        let mut samples = HudSamples::default();
        assert_eq!(samples.p99(), None);
        for ms in 1..=HISTORY + 1 {
            samples.observe(Duration::from_millis(ms as u64));
        }
        assert_eq!(samples.frames.len(), HISTORY);
        assert_eq!(samples.p99(), Some(239.));
        let now = Instant::now();
        samples.refresh(now, |_| Vec::new());
        samples.refresh(now + Duration::from_millis(249), |_| {
            panic!("early refresh")
        });
        samples.refresh(now + REFRESH, |_| vec![("a".into(), "b".into())]);
        assert_eq!(samples.rows.len(), 1);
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
                ..Default::default()
            },
            384,
        );
        assert_eq!(
            (budget, p.allow_prefetch, p.allow_thumbnails),
            (mb, prefetch, thumbs)
        );
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn logical_gpu_is_excluded_and_cumulative_rounding_closes_the_bar() {
    let p = PerfSnapshot {
        rss_bytes: Some(400),
        cache_used_bytes: Some(200),
        gpu_used_bytes: Some(100),
        ..Default::default()
    };
    let child = Process {
        name: SERVICE,
        pid: 12,
        start: 1,
        rss: 200,
    };
    let weights = resources(&p, &[child]);
    assert_eq!(weights, [Some(400), Some(100), Some(100), Some(200)]);
    assert_eq!(
        segments(weights, 400),
        vec![(0, 199), (1, 49), (2, 50), (3, 99)]
    );
    assert!(segments([Some(0), None, None, None], 400).is_empty());
    assert_eq!(
        segments([Some(1), None, Some(0), Some(u64::MAX)], 400),
        vec![(0, 0), (3, 399)]
    );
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
