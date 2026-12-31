//! A single-window preview. Construct with `cx.new(|cx| PreviewCanvas::new(engine,
//! ide, session_start, cx))` and mount the entity as a flex child. Initialize
//! gpui-component in the application for tooltips. Use one layout RenderEngine
//! per active preview, budgeted by the host. Do not share atlas handles.
//!
//! Subscribe to [CanvasEvent]. Forward the source intent and pulse together,
//! suppress the corresponding selection echo, confirm external URLs, and open
//! the shell-owned export dialog on request. The clock origin is shared
//! with editor pulses. Call [PreviewCanvas::expect_build] at edit time and
//! [PreviewCanvas::publish_build] on compiler wakes. Call `cx.notify()` after
//! controller or settings mutations inside entity updates. Pass Review as
//! [PreviewViewMode::TwoPageSpread] (the canvas handles the 864 px breakpoint).
//! The editor owns the 120 ms debounce. On `CursorSettled`, resolve
//! `IdeService::jump_from_cursor` off-thread against the exact build lease.
//! Before forwarding the nearest match to [PreviewCanvas::follow], recheck
//! the active tab, build, query serial, file revision, caret and IME state.
//! Invalidate that query and call `follow(id, None)` on selection changes,
//! composition, tab switches and pause. Do not replay a pre-pause answer
//! on resume. For an explicit user jump use [PreviewCommand::Beacon], even
//! in click-only mode. Call [PreviewCanvas::close] before removing the pane
//! or project.
//!
//! Target 240 Hz (4.16 ms per frame, foreground P99 at most 3.5 ms).
//! Budget 8 MiB per frame for promotion, allowing one larger raster first.
//! Upload large images in visible-first bands of at most 512 rows and 2 MiB.
//! Check the 1,200 µs cutoff between cold uploads. Keep warm backings drawable.
//! GPUI does not expose physical texture residency or presentation timing.

mod beacon;
mod images;
mod motion;
mod navigation;
#[cfg(test)]
mod tests;
mod thumbnails;
mod toolbar;
mod viewport;

use crate::contracts::{PaperColorMode, PreviewCommand, PreviewController, PreviewViewMode};
use crate::layout::{LayoutIndex, RenderEngine, RenderStats, Viewport};
use gpui::{
    App, AppContext, Bounds, Context, EventEmitter, FocusHandle, Focusable, Pixels, Window,
};
use images::Images;
use navigation::{Book, Destination, Navigation};
use std::{sync::Arc, time::Instant};
use toolbar::Toolbar;
use typeditor_core::contracts::{
    AppIntent, BeaconTarget, BuildId, BuildPublication, ClickQuery, CompileOutcome,
    EditorPulseTarget, IdeService, JumpTarget, PagePosition, PreviewSnapshot, Severity,
    SourceLocation, SyncLockState, ViewEpoch,
};
use typeditor_theme::{
    contracts::{I18nBundle, TextKey, ThemeProvider, Translator, UiColorTokens},
    tokens::Theme,
};

pub use crate::layout::PreviewAdmissionPolicy;

/// User actions only. Programmatic scrolling never generates a reverse jump.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasEvent {
    Source {
        intent: AppIntent,
        pulse: EditorPulseTarget,
        build_id: BuildId,
        sequence: u64,
    },
    Url(String),
    Problems,
    /// Explicit user request. The host owns admission and the build lease.
    RetryCompile,
    ExportRequested,
    /// True follows the cursor. False keeps only explicit clicks.
    SyncChanged(bool),
    Paper(PaperColorMode),
}

/// Host policy outlives individual build generations. Memory pressure can
/// temporarily mask a deferred build without changing the user's compile mode.
#[derive(Default)]
struct CompilePolicy {
    pause: Option<MemoryPause>,
    deferred: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MemoryPause {
    // Keep frequent RSS samples from invalidating an unchanged static banner.
    gib_tenths: Option<u64>,
}

impl CompilePolicy {
    fn progress_at(&self, builds: &Publications) -> Option<u64> {
        if self.pause.is_some() || self.deferred {
            return None;
        }
        builds.pending_since.map(|start| start.saturating_add(800))
    }
}

#[derive(Default)]
struct Publications {
    wanted: Option<BuildId>,
    sequence: Option<u64>,
    success_sequence: Option<u64>,
    success: Option<BuildId>,
    failure: Option<Failure>,
    pending_since: Option<u64>,
}

struct Failure {
    count: usize,
    message: Option<String>,
}

impl Publications {
    fn accepts_click(&self, query: &ClickQuery, latest: u64, displayed: Option<BuildId>) -> bool {
        // Coordinates were converted to page points at mouse-up. Viewport
        // changes cannot invalidate them, but replacing the document can.
        self.success == Some(query.build_id)
            && self.success_sequence == Some(query.sequence)
            && latest == query.query_id
            && displayed == Some(query.build_id)
    }

    fn accepts(&self, next: &BuildPublication) -> bool {
        if let Some(wanted) = self.wanted {
            if next.id < wanted {
                return false;
            }
            if wanted.project_epoch == next.id.project_epoch
                && self
                    .sequence
                    .is_some_and(|sequence| next.sequence <= sequence)
            {
                return false;
            }
        }
        match next.outcome {
            CompileOutcome::Success => next
                .last_success
                .as_ref()
                .is_some_and(|s| s.id == next.id && s.sequence == next.sequence),
            CompileOutcome::Failure => next.last_success.as_ref().is_none_or(|s| {
                s.id.project_epoch == next.id.project_epoch
                    && s.id <= next.id
                    && s.sequence < next.sequence
            }),
        }
    }

    fn current(&self, id: BuildId) -> bool {
        self.wanted == Some(id) && self.success == Some(id) && self.failure.is_none()
    }

    fn apply(&mut self, next: &BuildPublication) {
        self.sequence = Some(next.sequence);
        self.wanted = Some(next.id);
        self.pending_since = None;
        self.failure = (next.outcome == CompileOutcome::Failure).then(|| {
            let mut errors = next
                .diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error);
            let message = errors.next().map(|d| d.message.clone());
            Failure {
                count: usize::from(message.is_some()) + errors.count(),
                message,
            }
        });
    }
}

/// GPUI entity implementing the shell's foreground controller port.
pub struct PreviewCanvas {
    focus: FocusHandle,
    engine: RenderEngine,
    ide: Arc<dyn IdeService>,
    start: Instant,
    ui: UiColorTokens,
    mode: typeditor_theme::contracts::ThemeMode,
    surfaces: typeditor_theme::contracts::SurfaceTokens,
    tr: Arc<dyn Translator>,
    nav: Navigation,
    images: Images,
    bar: Toolbar,
    captions: toolbar::Captions,
    strip: thumbnails::Strip,
    area: viewport::PaneBounds,
    paper: PaperColorMode,
    builds: Publications,
    compile: CompilePolicy,
    book: Option<Book>,
    queued: Option<Arc<PreviewSnapshot>>,
    prepared: Option<Book>,
    prepare_id: u64,
    restore: Option<(ViewEpoch, crate::layout::Anchor, [u8; 32])>,
    last_demand: Option<(ViewEpoch, bool)>,
    query_id: u64,
    notice: Option<(TextKey, u64)>,
    wake: Option<(u64, gpui::Task<()>)>,
    redraw: bool,
    _outputs: gpui::Task<()>,
}

impl EventEmitter<CanvasEvent> for PreviewCanvas {}
impl Focusable for PreviewCanvas {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PreviewCanvas {
    /// Use a host-provided engine so worker creation errors can be surfaced by
    /// the shell. The default translator is Simplified Chinese.
    pub fn new(
        mut engine: RenderEngine,
        ide: Arc<dyn IdeService>,
        session_start: Instant,
        cx: &mut Context<Self>,
    ) -> Self {
        // One foreground task per canvas. Coalesce parallel workers and
        // remember arrivals before the executor has registered its waker.
        use std::sync::{
            OnceLock,
            atomic::{AtomicBool, Ordering},
        };
        use std::task::{Poll, Waker};
        let output = Arc::new((AtomicBool::new(false), OnceLock::<Waker>::new()));
        let weak = Arc::downgrade(&output);
        engine.on_output(move || {
            if !output.0.swap(true, Ordering::AcqRel)
                && let Some(waker) = output.1.get()
            {
                waker.wake_by_ref();
            }
        });
        let outputs = cx.spawn(async move |view, cx| {
            std::future::poll_fn(|task| {
                let Some(output) = weak.upgrade() else {
                    return Poll::Ready(());
                };
                output.1.get_or_init(|| task.waker().clone());
                if output.0.swap(false, Ordering::AcqRel) {
                    let _ = view.update(cx, |this, cx| {
                        if this.book.is_some() {
                            cx.notify();
                        }
                    });
                }
                Poll::Pending
            })
            .await;
        });
        cx.on_release(|this, cx| {
            this.release_project(cx);
            this.images.retire(&mut this.engine, None, cx, usize::MAX);
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            engine,
            ide,
            start: session_start,
            ui: *Theme::default().ui(),
            mode: Theme::default().mode(),
            surfaces: Theme::default().mode().surfaces(),
            tr: Arc::new(I18nBundle::default()),
            nav: Navigation::default(),
            images: Images::default(),
            bar: Toolbar::default(),
            captions: toolbar::Captions::default(),
            strip: thumbnails::Strip::default(),
            area: Default::default(),
            paper: PaperColorMode::Standard,
            builds: Publications::default(),
            compile: CompilePolicy::default(),
            book: None,
            queued: None,
            prepared: None,
            prepare_id: 0,
            restore: None,
            last_demand: None,
            query_id: 0,
            notice: None,
            wake: None,
            redraw: false,
            _outputs: outputs,
        }
    }

    pub fn set_appearance(
        &mut self,
        theme: &dyn ThemeProvider,
        tr: Arc<dyn Translator>,
        reduce_motion: bool,
    ) {
        self.ui = *theme.ui();
        self.mode = theme.mode();
        self.surfaces = self.mode.surfaces();
        self.captions = toolbar::Captions::default();
        self.tr = tr;
        self.nav.reduced = reduce_motion;
    }

    pub fn viewport(&self) -> Viewport {
        self.nav.view
    }
    pub fn view_epoch(&self) -> ViewEpoch {
        self.nav.epoch
    }
    pub fn sync(&self) -> SyncLockState {
        self.nav.sync
    }
    pub fn beacon_active(&self) -> bool {
        self.nav.beacon.is_some()
    }
    pub fn paper(&self) -> PaperColorMode {
        self.paper
    }
    pub fn total_pages(&self) -> u32 {
        self.book
            .as_ref()
            .map_or(0, |b| b.snapshot.pages.len() as u32)
    }
    pub fn displayed_build(&self) -> Option<BuildId> {
        self.book.as_ref().map(|b| b.snapshot.id)
    }
    fn active_build(&self) -> Option<BuildId> {
        let book = self.book.as_ref()?;
        (self.builds.success_sequence == Some(book.snapshot.sequence)).then_some(book.snapshot.id)
    }
    pub fn stats(&self) -> RenderStats {
        self.engine.stats()
    }
    pub fn last_upload_bytes(&self) -> usize {
        self.images.uploaded
    }
    pub fn set_budget(&mut self, mib: usize) {
        self.engine.set_budget(mib);
    }

    /// Maximum concurrent rasters. In-flight jobs may finish after a reduction.
    pub fn set_worker_count(&mut self, workers: usize) {
        self.engine.set_worker_count(workers);
    }

    /// Inclusive bounds for the preview worker control.
    pub fn worker_count_range() -> std::ops::RangeInclusive<usize> {
        RenderEngine::worker_count_range()
    }

    pub fn set_admission_policy(&mut self, policy: PreviewAdmissionPolicy, cx: &mut Context<Self>) {
        if self.engine.set_admission_policy(policy) {
            cx.notify();
        }
    }

    /// A compile pause does not revoke the last book or suspend interaction.
    pub fn set_compile_paused(
        &mut self,
        paused: bool,
        rss_bytes: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let pause = paused.then(|| MemoryPause {
            gib_tenths: rss_bytes.map(|n| ((u128::from(n) * 10 + (1 << 29)) >> 30) as u64),
        });
        if self.compile.pause != pause {
            self.compile.pause = pause;
            self.wake = None;
            cx.notify();
        }
    }

    /// Manual, save-only and missing-entry builds wait for an explicit wake.
    pub fn set_compile_deferred(&mut self, deferred: bool, cx: &mut Context<Self>) {
        if self.compile.deferred != deferred {
            self.compile.deferred = deferred;
            self.wake = None;
            cx.notify();
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// Retain navigation on the displayed success through debounce. Edits restore
    /// a paused lock and leave the user's explicit click-only choice intact.
    pub fn expect_build(&mut self, id: BuildId, active_edit: bool) {
        // An explicit refresh may reuse the generation of a pending edit.
        if self
            .builds
            .wanted
            .is_some_and(|old| id < old || (id == old && active_edit))
        {
            return;
        }
        self.switch_epoch(id);
        if active_edit && self.nav.sync == SyncLockState::PausedByScroll {
            self.nav.sync = SyncLockState::Following;
        }
        self.nav.cancel_navigation();
        self.builds.wanted = Some(id);
        self.builds.pending_since.get_or_insert(self.now());
        self.builds.failure = None;
    }

    /// Returns false for obsolete or inconsistent publications. The layout and
    /// chapter tables are constructed asynchronously on the next render.
    pub fn publish_build(&mut self, next: &BuildPublication) -> bool {
        if !self.builds.accepts(next) {
            return false;
        }
        self.switch_epoch(next.id);
        if self.builds.wanted != Some(next.id) || next.outcome == CompileOutcome::Failure {
            self.nav.cancel_navigation();
        }
        self.builds.apply(next);
        if let Some(snapshot) = &next.last_success {
            self.queue(snapshot.clone());
        }
        true
    }

    /// Apply an already settled, revalidated cursor target immediately.
    /// Only layout preparation or an unmeasured viewport can defer the move.
    /// Pass None to revoke an automatic follow without cancelling a deliberate
    /// jump. The shell owns cancellation of any outstanding IDE query.
    pub fn follow(&mut self, id: BuildId, target: Option<BeaconTarget>) {
        self.nav
            .follow(id, target, &self.builds, self.active_build(), self.now());
    }

    /// Cancel the project without scheduling draws on a disappearing window.
    /// Atlas retirement continues independently of the view's lifetime.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_project(cx);
        self.retire_closed(window, cx);
    }

    fn release_project(&mut self, cx: &mut App) {
        // Any of these may own the final reference to a large PagedDocument.
        let old = (self.book.take(), self.prepared.take(), self.queued.take());
        self.publish(None);
        if old.0.is_some() || old.1.is_some() || old.2.is_some() {
            cx.background_spawn(async move { drop(old) }).detach();
        }
    }

    fn switch_epoch(&mut self, id: BuildId) {
        if self
            .builds
            .wanted
            .is_some_and(|old| old.project_epoch != id.project_epoch)
        {
            self.publish(None);
        }
    }

    fn queue(&mut self, snapshot: Arc<PreviewSnapshot>) {
        if self.builds.success.is_some_and(|old| {
            old > snapshot.id
                || old == snapshot.id
                    && self
                        .builds
                        .success_sequence
                        .is_some_and(|seq| snapshot.sequence <= seq)
        }) {
            return;
        }
        self.builds.success = Some(snapshot.id);
        self.builds.success_sequence = Some(snapshot.sequence);
        self.query_id = self.query_id.wrapping_add(1);
        self.prepare_id = self.prepare_id.wrapping_add(1);
        self.queued = Some(snapshot);
        self.prepared = None;
        self.nav.cancel_navigation();
        self.restore = None;
    }

    fn prepare(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.queued.take() {
            let serial = self.prepare_id;
            let task = cx.background_spawn(async move { Book::new(snapshot) });
            cx.spawn(async move |entity, cx| {
                let mut ready = Some(task.await);
                let _ = entity.update(cx, |this, cx| {
                    if this.prepare_id == serial {
                        this.prepared = ready.take();
                        cx.notify();
                    }
                });
                if let Some(stale) = ready {
                    cx.background_spawn(async move { drop(stale) }).detach();
                }
            })
            .detach();
        }
        if let Some(book) = self.prepared.take() {
            // The live pointer owns the landing until release. A late digest
            // match must not pull a scrub back to its pre-build anchor.
            let anchor = if self.nav.scrubbing() {
                None
            } else {
                self.nav.center_anchor()
            };
            let digest = anchor.and_then(|a| self.engine.digest(a.page_1based));
            self.nav.replace(book.layout.clone(), None, None);
            self.restore = anchor.zip(digest).map(|(a, d)| (self.nav.epoch, a, d));
            self.images
                .strip
                .retain(|&page, _| page as usize <= book.snapshot.pages.len());
            self.engine.publish(Some(book.snapshot.clone()));
            if let Some(old) = self.book.replace(book) {
                cx.background_spawn(async move { drop(old) }).detach();
            }
            if !self.nav.scrubbing() {
                self.nav.target = self.nav.current();
            }
            self.apply_pending();
        }
    }

    fn apply_pending(&mut self) {
        self.nav
            .apply_pending(&self.builds, self.active_build(), self.now());
    }

    fn finish_reflow(&mut self) {
        if self.engine.indexed()
            && let Some((epoch, anchor, digest)) = self.restore.take()
            && self.nav.epoch == epoch
            && let Some(page) = self.engine.nearest(digest, anchor.page_1based)
            && page != anchor.page_1based
        {
            self.nav.view = self
                .nav
                .layout
                .restore(self.nav.view, anchor, None, Some(page));
            self.nav.target = Some(page);
            self.nav.invalidate();
        }
    }

    fn waiting(&mut self) {
        self.notice = Some((TextKey::WaitingForLayout, self.now() + 1500));
    }

    /// Invert hit_device's page-space conversion against the painted extent.
    /// Only the topmost successful draw under the pointer can authorize a jump.
    fn shown_point(&self, position: PagePosition) -> Option<(BuildId, u64)> {
        let page = position.page_1based;
        let id = self.active_build()?;
        let sequence = self.builds.success_sequence?;
        let drawn = self.images.shown.get(&page)?;
        if self.builds.success != Some(id)
            || (drawn.id, drawn.sequence) != (id, sequence)
            || drawn.paper != self.paper
        {
            return None;
        }
        let meta = self
            .book
            .as_ref()?
            .snapshot
            .pages
            .page(page.checked_sub(1)? as usize)?;
        let visual = drawn.visual_at(
            position.x_pt * f64::from(drawn.full.width) / meta.width_pt,
            position.y_pt * f64::from(drawn.full.height) / meta.height_pt,
        )?;
        (visual == self.engine.digest(page)?).then_some((id, sequence))
    }

    fn click(&mut self, position: PagePosition, cx: &mut Context<Self>) {
        self.nav.focus = Some(position.page_1based);
        self.query_id = self.query_id.wrapping_add(1);
        self.nav.cancel_follow();
        let Some((build_id, sequence)) = self.shown_point(position) else {
            self.waiting();
            return;
        };
        let query = ClickQuery {
            build_id,
            sequence,
            query_id: self.query_id,
            view_epoch: self.nav.epoch,
            position,
        };
        let ide = self.ide.clone();
        let task = cx.background_spawn(async move { ide.jump_from_click(query) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |this, cx| {
                if !this
                    .builds
                    .accepts_click(&query, this.query_id, this.active_build())
                {
                    return;
                }
                match result {
                    Ok(JumpTarget::File {
                        file_id,
                        path,
                        byte_offset,
                        line,
                        col,
                    }) => {
                        if this
                            .book
                            .as_ref()
                            .and_then(|b| b.snapshot.source_map.get(&file_id))
                            .is_some_and(|s| s.path == path)
                        {
                            let now = this.now();
                            this.nav.mark_point(query.position, now);
                            cx.emit(CanvasEvent::Source {
                                build_id,
                                sequence,
                                pulse: EditorPulseTarget {
                                    file_path: path.clone(),
                                    line_0based: line,
                                    started_at_ms: now,
                                },
                                intent: AppIntent::JumpToSource(SourceLocation {
                                    file_id,
                                    path,
                                    byte_offset,
                                    line,
                                    col,
                                }),
                            });
                        } else {
                            this.waiting();
                        }
                    }
                    Ok(JumpTarget::Page {
                        page_1based,
                        x_pt,
                        y_pt,
                    }) => {
                        let now = this.now();
                        this.nav.show_beacon(
                            navigation::point_target(
                                PagePosition {
                                    page_1based,
                                    x_pt,
                                    y_pt,
                                },
                                now,
                            ),
                            now,
                        );
                    }
                    Ok(JumpTarget::Url(url)) => cx.emit(CanvasEvent::Url(url)),
                    Ok(JumpTarget::None) => {}
                    Err(_) => this.waiting(),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl PreviewController for PreviewCanvas {
    fn current_page(&self) -> Option<u32> {
        self.nav.current()
    }

    fn publish(&mut self, snapshot: Option<Arc<PreviewSnapshot>>) {
        if let Some(snapshot) = snapshot {
            if self.builds.wanted.is_some_and(|id| {
                snapshot.id < id
                    || id.project_epoch == snapshot.id.project_epoch
                        && self
                            .builds
                            .sequence
                            .is_some_and(|seq| snapshot.sequence <= seq)
            }) {
                return;
            }
            self.switch_epoch(snapshot.id);
            self.builds.sequence = Some(snapshot.sequence);
            self.builds.wanted = Some(snapshot.id);
            self.builds.failure = None;
            self.builds.pending_since = None;
            self.queue(snapshot);
            return;
        }
        self.engine.publish(None);
        self.prepare_id = self.prepare_id.wrapping_add(1);
        self.query_id = self.query_id.wrapping_add(1);
        self.nav.release();
        self.nav.velocity = 0.;
        self.nav
            .replace(LayoutIndex::new(Default::default()), None, None);
        self.nav.target = None;
        self.images.clear_frame();
        self.builds = Publications::default();
        self.book = None;
        self.prepared = None;
        self.queued = None;
        self.restore = None;
        self.nav.cancel_navigation();
        self.notice = None;
        self.wake = None;
        self.redraw = false;
        self.last_demand = None;
        self.bar = Toolbar::default();
        self.strip = thumbnails::Strip::default();
    }

    fn command(&mut self, cmd: PreviewCommand) {
        let v = self.nav.view;
        let now = self.now();
        match cmd {
            PreviewCommand::SetMode(mode) => {
                self.nav.mode = mode;
                self.nav.resize(v.width, v.height, self.nav.scale);
            }
            PreviewCommand::SetPaper(paper) => {
                if self.paper != paper {
                    self.images.strip.clear();
                    self.paper = paper;
                }
                self.nav.invalidate();
            }
            PreviewCommand::SetSync(sync) => {
                self.nav.set_sync(sync);
            }
            PreviewCommand::Zoom(value) => self.nav.zoom(value, v.width / 2., v.height / 2.),
            PreviewCommand::Beacon(_)
                if !self.builds.success.is_some_and(|id| {
                    self.builds.current(id) || self.active_build() == Some(id)
                }) =>
            {
                self.waiting()
            }
            PreviewCommand::FitWidth | PreviewCommand::FitPage => self.nav.request(
                Destination::Fit {
                    whole_page: cmd == PreviewCommand::FitPage,
                },
                &self.builds,
                self.active_build(),
                now,
            ),
            PreviewCommand::Jump(pos) => self.nav.request(
                Destination::Jump(pos),
                &self.builds,
                self.active_build(),
                now,
            ),
            PreviewCommand::Beacon(mark) => self.nav.request(
                Destination::Beacon(mark),
                &self.builds,
                self.active_build(),
                now,
            ),
        }
    }
}
