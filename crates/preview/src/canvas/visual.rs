use super::{visual_layout::DiffIndex, visual_review::ReviewState, *};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Poll, Waker},
};

pub(super) const TOP_SCROLL_TOLERANCE: f64 = 1.0;

pub(super) struct VisualDiff {
    pub(super) before_engine: RenderEngine,
    pub(super) before_images: Images,
    pub(super) before: Arc<PreviewSnapshot>,
    pub(super) plan: Arc<FrameDiffPlan>,
    pub(super) index: DiffIndex,
    pub(super) mode: DiffLayoutMode,
    pub(super) review: ReviewState,
    pub(super) serial: u64,
}

#[derive(Default)]
pub(super) struct Load {
    request: Option<Request>,
    running: bool,
    serial: u64,
}

struct Request {
    after: Arc<PreviewSnapshot>,
    banner: DiffOverlayBanner,
    mode: DiffLayoutMode,
    queued: Option<(Arc<PreviewSnapshot>, Arc<FrameDiffPlan>)>,
}

enum VisualLanding {
    Preserve(Viewport),
    Refit(Option<Anchor>),
}

impl Load {
    pub(super) fn snapshot(&self) -> Option<Arc<PreviewSnapshot>> {
        self.request.as_ref().map(|request| request.after.clone())
    }

    pub(super) fn update_banner(&mut self, banner: &DiffOverlayBanner) {
        if let Some(request) = &mut self.request {
            request.banner = banner.clone();
        }
    }
}

pub(super) struct RenderSettings {
    pub(super) budget_mib: usize,
    pub(super) workers: usize,
    pub(super) policy: PreviewAdmissionPolicy,
}

impl RenderSettings {
    pub(super) fn new(engine: &RenderEngine) -> Self {
        let stats = engine.stats();
        Self {
            budget_mib: stats.budget >> 20,
            workers: stats.total_workers,
            policy: PreviewAdmissionPolicy::default(),
        }
    }
}

const VISIBLE_ONLY: PreviewAdmissionPolicy = PreviewAdmissionPolicy {
    allow_prefetch: false,
    allow_thumbnails: false,
};

/// A single foreground waiter for output from either raster engine.
#[derive(Default)]
pub(super) struct OutputWake {
    ready: AtomicBool,
    waker: OnceLock<Waker>,
}

impl OutputWake {
    pub(super) fn subscribe(
        engine: &mut RenderEngine,
        cx: &mut Context<PreviewCanvas>,
    ) -> (Arc<Self>, gpui::Task<()>) {
        let wake = Arc::new(Self::default());
        wake.connect(engine);
        let weak = Arc::downgrade(&wake);
        let task = cx.spawn(async move |view, cx| {
            std::future::poll_fn(|task| {
                let Some(wake) = weak.upgrade() else {
                    return Poll::Ready(());
                };
                wake.waker.get_or_init(|| task.waker().clone());
                if wake.ready.swap(false, Ordering::AcqRel) {
                    let Some(view) = view.upgrade() else {
                        return Poll::Ready(());
                    };
                    view.update(cx, |this, cx| {
                        if this.book.is_some() {
                            cx.notify();
                        } else if this.engine.stats().active_workers > 0 {
                            // A canceled raster can finish after the last empty frame.
                            this.engine.pump();
                        }
                    });
                }
                Poll::Pending
            })
            .await;
        });
        (wake, task)
    }

    fn connect(self: &Arc<Self>, engine: &mut RenderEngine) {
        let weak = Arc::downgrade(self);
        engine.on_output(move || {
            if let Some(wake) = weak.upgrade()
                && !wake.ready.swap(true, Ordering::AcqRel)
                && let Some(waker) = wake.waker.get()
            {
                waker.wake_by_ref();
            }
        });
    }
}

impl PreviewCanvas {
    /// Request a visual comparison. Keep the displayed book while preparing both layouts.
    pub fn enter_visual_diff(&mut self, input: VisualDiffInput, cx: &mut Context<Self>) {
        let mode = self.diff_layout_mode();
        self.visual_load.serial = self.visual_load.serial.wrapping_add(1);
        let old = self.visual_load.request.replace(Request {
            after: input.after,
            banner: input.banner,
            mode,
            queued: Some((input.before, input.plan)),
        });
        self.retire(old);
        if let Some(visual) = &mut self.visual {
            visual.review = ReviewState::default();
        }
        self.start_visual_load(cx);
        cx.notify();
    }

    pub fn diff_layout_mode(&self) -> DiffLayoutMode {
        self.visual_load.request.as_ref().map_or_else(
            || {
                self.visual
                    .as_ref()
                    .map_or(DiffLayoutMode::default(), |v| v.mode)
            },
            |request| request.mode,
        )
    }

    pub fn set_diff_layout_mode(&mut self, mode: DiffLayoutMode, cx: &mut Context<Self>) {
        if self.diff_layout_mode() == mode || !self.visual_diff_active() {
            return;
        }
        if let Some(request) = &mut self.visual_load.request {
            request.mode = mode;
        }
        let anchor = if self.nav.view.scroll_y <= TOP_SCROLL_TOLERANCE {
            None
        } else {
            self.nav.center_anchor()
        };
        if let Some(visual) = &mut self.visual {
            visual.mode = mode;
            visual.review = ReviewState::default();
            let layout = visual.index.layout(mode);
            self.install_visual_layout(layout, VisualLanding::Refit(anchor));
        }
        cx.notify();
    }

    /// A comparison has been requested or is already displayed.
    pub fn visual_diff_active(&self) -> bool {
        self.visual.is_some() || self.visual_diff_loading()
    }

    pub(super) fn visual_diff_loading(&self) -> bool {
        self.visual_load.request.is_some()
    }

    pub(super) fn cancel_visual_load(&mut self) -> bool {
        let request = self.visual_load.request.take();
        let canceled = request.is_some();
        self.retire(request);
        canceled
    }

    fn start_visual_load(&mut self, cx: &mut Context<Self>) {
        if self.visual_load.running {
            return;
        }
        let Some(request) = &mut self.visual_load.request else {
            return;
        };
        let Some((before, plan)) = request.queued.take() else {
            return;
        };
        let after = request.after.clone();
        self.visual_load.running = true;
        let serial = self.visual_load.serial;
        let (budget, _) = self.visual_budget_mib();
        let task = cx.background_spawn(async move {
            let before_engine = RenderEngine::new(budget)?;
            let index = DiffIndex::new(&plan, &before.pages, &after.pages);
            let book = Book::new(after);
            Ok::<_, rayon::ThreadPoolBuildError>((before_engine, before, plan, index, book))
        });
        cx.spawn(async move |view, cx| {
            let mut prepared = Some(task.await);
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    this.visual_load.running = false;
                    if this.visual_load.serial == serial
                        && let Some(request) = this.visual_load.request.take()
                        && let Some(prepared) = prepared.take()
                    {
                        match prepared {
                            Ok((before_engine, before, plan, index, book)) => {
                                let visual = VisualDiff {
                                    before_engine,
                                    before_images: Images::default(),
                                    before,
                                    plan,
                                    index,
                                    mode: request.mode,
                                    review: ReviewState::default(),
                                    serial,
                                };
                                this.install_visual_diff(visual, book, request.banner, cx);
                            }
                            Err(error) => {
                                this.retire(Some(request.after));
                                tracing::warn!(%error, "could not start visual diff renderer");
                                if this.overlay.is_none() {
                                    cx.emit(CanvasEvent::OverlayExited);
                                }
                                cx.notify();
                            }
                        }
                    }
                    this.start_visual_load(cx);
                });
            }
            if let Some(stale) = prepared {
                cx.background_spawn(async move { drop(stale) }).detach();
            }
        })
        .detach();
    }

    fn install_visual_diff(
        &mut self,
        visual: VisualDiff,
        book: Book,
        banner: DiffOverlayBanner,
        cx: &mut Context<Self>,
    ) {
        let replacing = self.visual.is_some();
        let landing = if !replacing {
            self.landing().or_else(|| self.session.landing.take())
        } else {
            None
        };
        let visual_landing = if replacing {
            VisualLanding::Preserve(self.nav.view)
        } else if self.nav.view.scroll_y <= TOP_SCROLL_TOLERANCE {
            VisualLanding::Refit(None)
        } else {
            VisualLanding::Refit(landing.as_ref().map(|landing| landing.anchor))
        };
        self.begin_overlay(book.snapshot.clone(), banner, landing);
        self.retire_visual(Some(cx));
        if let Some(overlay) = &mut self.overlay
            && overlay.live_strip.is_none()
        {
            overlay.live_strip = Some(std::mem::take(&mut self.strip));
        }
        let layout = visual.index.layout(visual.mode);
        self.visual = Some(Box::new(visual));
        // Partition both engines before either comparison snapshot can admit raster work.
        self.apply_render_settings();
        if let Some(visual) = &mut self.visual {
            self.output_wake.connect(&mut visual.before_engine);
            visual.before_engine.publish(Some(visual.before.clone()));
        }
        self.engine.publish(Some(book.snapshot.clone()));
        self.book = Some(book);
        self.session.landing = None;
        self.install_visual_layout(layout, visual_landing);
        cx.notify();
    }

    fn install_visual_layout(&mut self, layout: LayoutIndex, landing: VisualLanding) {
        self.nav.release();
        self.nav.cancel_navigation();
        self.nav.velocity = 0.;
        self.nav.mode = PreviewViewMode::SingleContinuous;
        self.nav.view.mode = PreviewViewMode::SingleContinuous;
        match landing {
            VisualLanding::Preserve(view) => {
                self.nav.layout = layout;
                self.nav.view = self.nav.layout.clamp(view);
                self.nav.invalidate();
            }
            VisualLanding::Refit(anchor) => {
                self.nav.replace_anchored(layout, None, None, anchor);
            }
        }
        self.nav.target = self.nav.current();
        self.session.last_demand = None;
        self.session.restore = None;
        self.session.bar.dismiss();
    }

    /// The after engine is already unpublished by reset_display.
    pub(super) fn retire_visual(&mut self, cx: Option<&mut App>) {
        if let Some(mut visual) = self.visual.take() {
            visual.before_engine.publish(None);
            self.retire_visual_images(&mut visual, None, cx);
            self.retire(Some(visual));
        }
    }

    /// Logical shares of the host's raster budget, ordered before then after.
    pub(super) fn visual_budget_mib(&self) -> (usize, usize) {
        let budget = self.render_settings.budget_mib;
        (budget / 2, budget.div_ceil(2))
    }

    pub(super) fn apply_render_budget(&mut self) {
        let budget = self.render_settings.budget_mib;
        if let Some(visual) = &mut self.visual {
            self.engine
                .partition_budget(&mut visual.before_engine, budget);
        } else {
            self.engine.set_budget(budget);
        }
    }

    pub(super) fn apply_render_workers(&mut self) {
        let workers = self.render_settings.workers;
        if let Some(visual) = &mut self.visual {
            self.engine
                .partition_workers(&mut visual.before_engine, workers);
        } else {
            self.engine.set_worker_count(workers);
        }
    }

    pub(super) fn apply_render_settings(&mut self) {
        self.apply_render_budget();
        self.apply_render_workers();
        if let Some(visual) = &mut self.visual {
            self.engine.set_admission_policy(VISIBLE_ONLY);
            visual.before_engine.set_admission_policy(VISIBLE_ONLY);
        } else {
            self.engine
                .set_admission_policy(self.render_settings.policy);
        }
    }
}

pub(super) fn combine_stats(after: RenderStats, before: RenderStats) -> RenderStats {
    RenderStats {
        budget: after.budget + before.budget,
        reserved: after.reserved + before.reserved,
        ready: after.ready + before.ready,
        resident_effective: after.resident_effective + before.resident_effective,
        resident_cpu: after.resident_cpu + before.resident_cpu,
        gpu_logical: after.gpu_logical + before.gpu_logical,
        retiring: after.retiring + before.retiring,
        thumbnails: after.thumbnails + before.thumbnails,
        active_workers: after.active_workers + before.active_workers,
        total_workers: after.total_workers + before.total_workers,
        queued: after.queued + before.queued,
        ready_items: after.ready_items + before.ready_items,
        raster_count: after.raster_count + before.raster_count,
        raster_ms: [after.raster_ms, before.raster_ms]
            .into_iter()
            .flatten()
            .reduce(f64::max),
        stale_drops: after.stale_drops + before.stale_drops,
        evictions: after.evictions + before.evictions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::tests::{
        compile_status::{frame, overlay_banner, pending},
        snapshot,
    };
    use gpui::{px, size};
    use typeditor_core::diff::{DiffPagePlan, PageBand, SideBySidePair};

    pub(super) fn comparison(before: Arc<PreviewSnapshot>) -> VisualDiffInput {
        VisualDiffInput {
            after: Arc::new((*before).clone()),
            before,
            banner: overlay_banner("Comparison", false),
            plan: Arc::new(FrameDiffPlan {
                pages: vec![DiffPagePlan {
                    after_page_1based: Some(1),
                    width_pt: 40.,
                    bands: vec![PageBand::Untouched {
                        after_page_1based: 1,
                        y0_pt: 0.,
                        y1_pt: 20.,
                    }],
                }],
                side_by_side: vec![SideBySidePair {
                    before_page_1based: Some(1),
                    after_page_1based: Some(1),
                    before_marks: Vec::new(),
                    after_marks: Vec::new(),
                }],
                change_count: 0,
                added_marks: 0,
                deleted_marks: 0,
            }),
        }
    }

    #[test]
    fn visual_fit_recalculates_and_exit_restores_live_geometry_and_host_settings() {
        let (mut app, mut visual, canvas) = pending();
        let live = snapshot();
        let policy = PreviewAdmissionPolicy {
            allow_prefetch: true,
            allow_thumbnails: false,
        };
        visual.simulate_resize(size(px(1200.), px(600.)));
        canvas.update(&mut app, |view, cx| {
            view.nav.reduced = true;
            view.set_worker_count(2);
            view.command(PreviewCommand::SetMode(PreviewViewMode::TwoPageSpread));
            view.set_thumbnails(true);
            view.publish(Some(live.clone()));
            cx.notify();
        });
        frame(&mut visual);
        frame(&mut visual);
        let live_viewport = app.read(|cx| {
            let view = canvas.read(cx);
            assert_eq!(view.viewport().mode, PreviewViewMode::TwoPageSpread);
            assert_eq!(view.strip.width(), thumbnails::WIDTH as f32);
            assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, &live));
            view.viewport()
        });

        let input = comparison(live);
        canvas.update(&mut app, |view, cx| view.enter_visual_diff(input, cx));
        frame(&mut visual);
        frame(&mut visual);
        canvas.update(&mut app, |view, cx| {
            assert!(view.visual.is_some());
            assert_eq!(view.viewport().mode, PreviewViewMode::SingleContinuous);
            assert_eq!(view.strip.width(), 0.);
            assert!(view.viewport().width > live_viewport.width);
            let stacked_zoom = view.viewport().zoom;
            view.set_diff_layout_mode(DiffLayoutMode::SideBySide, cx);
            assert_eq!(view.current_page(), Some(1));
            assert!(view.viewport().zoom < stacked_zoom);
            assert!(matches!(view.nav.zoom_mode, ZoomMode::FitWidth));

            view.set_thumbnails(false);
            assert!(
                !view
                    .overlay
                    .as_ref()
                    .unwrap()
                    .live_strip
                    .as_ref()
                    .unwrap()
                    .open
            );
            view.set_thumbnails(true);
            assert!(!view.thumbnails());
            assert_eq!(view.strip.width(), 0.);

            view.set_budget(640);
            view.set_worker_count(3);
            view.set_admission_policy(policy, cx);
            let diff = view.visual.as_mut().unwrap();
            assert_eq!(diff.before_engine.stats().budget, 320 << 20);
            assert_eq!(diff.before_engine.stats().total_workers, 1);
            assert!(!diff.before_engine.set_admission_policy(VISIBLE_ONLY));
            assert_eq!(view.engine.stats().budget, 320 << 20);
            assert_eq!(view.engine.stats().total_workers, 2);
            assert!(!view.engine.set_admission_policy(VISIBLE_ONLY));

            view.exit_overlay(cx);
            assert!(!view.visual_diff_active());
            assert!(!view.is_overlay_active());
            assert_eq!(view.engine.stats().budget, 640 << 20);
            assert_eq!(view.engine.stats().total_workers, 3);
            assert!(!view.engine.set_admission_policy(policy));
        });
        frame(&mut visual);
        frame(&mut visual);
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(view.thumbnails());
            assert_eq!(view.strip.width(), thumbnails::WIDTH as f32);
            assert_eq!(view.viewport(), live_viewport);
        });
    }
}

#[cfg(test)]
mod budget_tests {
    use super::{tests::comparison, *};
    use crate::canvas::tests::{
        compile_status::{frame, pending},
        snapshot,
    };
    use gpui::{Entity, VisualTestContext};
    use std::time::Duration;

    const LIVE_POLICY: PreviewAdmissionPolicy = PreviewAdmissionPolicy {
        allow_prefetch: true,
        allow_thumbnails: false,
    };

    fn has_painted_page(engine: &RenderEngine, images: &Images, window: &Window) -> bool {
        !engine.pending()
            && engine.unresolved_native_pages().next().is_none()
            && engine.visible_tiles(1).any(|key| {
                images.resident(key)
                    && images
                        .textures(key)
                        .iter()
                        .any(|image| window.has_image_atlas_entry(image))
            })
    }

    fn wait_for_rasters(
        visual: &mut VisualTestContext,
        canvas: &Entity<PreviewCanvas>,
        budget: usize,
        workers: usize,
        previous_counts: [u64; 2],
    ) -> [u64; 2] {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let callbacks = frame(visual);
            if let Some(counts) = visual.update(|window, cx| {
                let view = canvas.read(cx);
                let diff = view.visual.as_ref()?;
                assert_eq!(diff.mode, DiffLayoutMode::SideBySide);
                let before = diff.before_engine.stats();
                let after = view.engine.stats();
                let total = view.stats();
                assert_eq!(before.budget, (budget / 2) << 20);
                assert_eq!(after.budget, budget.div_ceil(2) << 20);
                assert_eq!(total.budget, budget << 20);
                assert!(before.active_workers <= workers);
                assert!(after.active_workers <= workers);
                assert!(total.active_workers <= workers);
                assert_eq!(total.total_workers, workers);
                assert_eq!(total.raster_count, before.raster_count + after.raster_count);
                assert!(total.used() <= total.budget);
                if before.raster_count <= previous_counts[0]
                    || after.raster_count <= previous_counts[1]
                    || !has_painted_page(&diff.before_engine, &diff.before_images, window)
                    || !has_painted_page(&view.engine, &view.images, window)
                {
                    return None;
                }
                if workers >= 2 {
                    assert_eq!(before.total_workers, workers / 2);
                    assert_eq!(after.total_workers, workers.div_ceil(2));
                }
                Some([before.raster_count, after.raster_count])
            }) {
                return counts;
            }
            assert!(
                Instant::now() < deadline,
                "both sides must finish rastering at {budget} MiB with {workers} workers"
            );
            if callbacks == 0 {
                std::thread::yield_now();
            }
        }
    }

    fn assert_standalone(view: &mut PreviewCanvas, budget: usize, workers: usize) {
        assert!(!view.is_overlay_active());
        let stats = view.stats();
        assert_eq!(stats.budget, budget << 20);
        assert_eq!(stats.total_workers, workers);
        assert!(!view.engine.set_admission_policy(LIVE_POLICY));
    }

    #[test]
    fn side_by_side_rasters_finish_and_exit_restores_each_host_limit() {
        let (mut app, mut visual, canvas) = pending();
        let input = comparison(snapshot());
        for budget in [192, 193, 256, 383, 512] {
            for workers in [1, 2, 4] {
                let previous_after = canvas.update(&mut app, |view, cx| {
                    view.nav.reduced = true;
                    view.set_budget(budget);
                    view.set_worker_count(workers);
                    view.set_admission_policy(LIVE_POLICY, cx);
                    assert_standalone(view, budget, workers);
                    let previous_after = view.engine.stats().raster_count;
                    view.enter_visual_diff(input.clone(), cx);
                    view.set_diff_layout_mode(DiffLayoutMode::SideBySide, cx);
                    previous_after
                });
                wait_for_rasters(&mut visual, &canvas, budget, workers, [0, previous_after]);
                canvas.update(&mut app, |view, cx| {
                    view.exit_overlay(cx);
                    assert_standalone(view, budget, workers);
                });
            }
        }
    }

    #[test]
    fn reconfigured_comparison_rasters_finish_and_close_restores_host_limits() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| {
            view.nav.reduced = true;
            view.set_budget(512);
            view.set_worker_count(4);
            view.enter_visual_diff(comparison(snapshot()), cx);
            view.set_diff_layout_mode(DiffLayoutMode::SideBySide, cx);
        });
        let previous_counts = wait_for_rasters(&mut visual, &canvas, 512, 4, [0, 0]);
        canvas.update(&mut app, |view, cx| {
            view.set_budget(193);
            view.set_worker_count(1);
            view.set_admission_policy(LIVE_POLICY, cx);
            view.command(PreviewCommand::SetPaper(PaperColorMode::DarkPaper));
            cx.notify();
        });
        wait_for_rasters(&mut visual, &canvas, 193, 1, previous_counts);
        visual.update(|window, cx| {
            canvas.update(cx, |view, cx| {
                view.close(window, cx);
                assert_standalone(view, 193, 1);
                assert!(view.book.is_none());
            });
        });
    }
}
