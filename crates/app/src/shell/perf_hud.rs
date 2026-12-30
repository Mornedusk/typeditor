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
        if changed || self.overlay.hud {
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
struct HudSamples {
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

impl Workbench {
    fn upload_bytes(&self, cx: &App) -> Option<u64> {
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            return Some(canvas.read(cx).last_upload_bytes() as u64);
        }
        let _ = cx;
        None
    }

    fn measurements(&self, p99: Option<f64>, cx: &App) -> Vec<(SharedString, SharedString)> {
        let p = &self.activity.perf;
        let missing = || self.t(K::Unmeasured);
        let bytes = |n: Option<u64>| n.map_or_else(missing, format_bytes);
        let ms = |n: Option<f64>| n.map_or_else(missing, |v| format!("{v:.2} ms"));
        let mut rows = Vec::with_capacity(12);
        let mut add = |label: String, value: String| rows.push((label.into(), value.into()));
        if let Some(project) = &self.session.project {
            let id = project.wanted;
            let incremental = project
                .latest
                .as_ref()
                .and_then(|p| p.last_success.as_ref())
                .is_some_and(|s| s.is_incremental);
            add(
                self.t(K::MainEntry),
                format!(
                    "{} · {}.{}",
                    project.main().display(),
                    id.project_epoch,
                    id.r#gen
                ),
            );
            add(
                self.t(if incremental {
                    K::IncrementalCompile
                } else {
                    K::ColdCompile
                }),
                ms(p.compile_ms),
            );
        }
        add(self.settings.label(L::UiFrameP99), ms(p99));
        add(
            self.settings.label(L::GpuUpload),
            bytes(self.upload_bytes(cx)),
        );
        add(
            self.t(K::PreviewCache),
            p.cache_used_bytes
                .zip(p.cache_budget_bytes)
                .map_or_else(missing, |(used, budget)| {
                    format!("{} / {}", format_bytes(used), format_bytes(budget))
                }),
        );
        add(self.t(K::Rendering), ms(p.raster_ms));
        add(
            self.t(K::Memoization),
            p.comemo_active.map_or_else(missing, |enabled| {
                format!(
                    "comemo · {}",
                    self.t(if enabled { K::Enabled } else { K::Disabled })
                )
            }),
        );
        add(
            self.t(K::Preview),
            p.current_page
                .zip(p.total_pages)
                .map_or_else(missing, |(a, b)| self.tr.fmt_pages(a, b)),
        );
        add(
            self.t(K::ActiveWorkers),
            p.active_workers
                .zip(p.total_workers)
                .map_or_else(missing, |(a, b)| format!("{a} / {b}")),
        );
        if self.settings.hud_details {
            add(self.t(K::GpuMemory), bytes(p.gpu_used_bytes));
            add(self.t(K::ResidentMemory), bytes(p.rss_bytes));
            add(
                self.t(K::LastEviction),
                ms(self
                    .activity
                    .memory
                    .last_eviction
                    .map(|(_, d)| d.as_secs_f64() * 1000.)),
            );
        }
        rows
    }

    pub(super) fn performance(&self, w: &mut Window, start: Instant, cx: &mut Cx) -> Div {
        let size = w.viewport_size();
        let width = (f32::from(size.width) - 2. * EDGE).clamp(0., 360.);
        let height = (f32::from(size.height) - BOTTOM - EDGE).max(0.);
        let samples = w.use_state(cx, |_, _| HudSamples::default());
        samples.update(cx, |hud, cx| {
            hud.refresh(start, |p99| self.measurements(p99, cx))
        });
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

    fn metrics_table(&self, width: f32, height: f32, samples: &HudSamples) -> Stateful<Div> {
        let rows = &samples.rows;
        let p99_index = if self.session.project.is_some() { 2 } else { 0 };
        let amber = self.theme.mode().surfaces().amber;
        let label_width = (width - SHELL - GAP).max(0.) * (142. / 322.);
        let table_height = (height - SHELL - HEADER)
            .max(0.)
            .min(ROW * rows.len() as f32);
        let features = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));
        col()
            .id("metrics")
            .debug_selector(|| "perf-rows".into())
            .w_full()
            .h(px(table_height))
            .overflow_y_scroll()
            .text_size(px(12.))
            .line_height(px(18.))
            .children(rows.iter().enumerate().map(|(i, (label, value))| {
                let warning = i == p99_index && samples.over_budget;
                let mut hint = format!("{label}  {value}");
                if warning {
                    hint.push_str(if self.settings.english {
                        " · Over the 3.5 ms UI budget"
                    } else {
                        " · 超出 3.5 ms 界面帧预算"
                    });
                }
                row()
                    .id(("perf-row", i))
                    .h(px(ROW))
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(GAP))
                    .child(
                        div()
                            .debug_selector(move || format!("perf-label-{i}"))
                            .w(px(label_width))
                            .flex_shrink_0()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(self.ui().text_secondary))
                            .child(label.clone()),
                    )
                    .when(warning, |d| d.child(chrome::icon("warning", 14., amber)))
                    .child(
                        div()
                            .debug_selector(move || format!("perf-value-{i}"))
                            .when(warning, |d| d.text_color(rgb(amber)))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(i == 0, |d| d.text_ellipsis_middle())
                            .text_right()
                            .font_features(features.clone())
                            .child(value.clone()),
                    )
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, HISTORY, HudSamples, Instant, REFRESH};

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
