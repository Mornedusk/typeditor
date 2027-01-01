//! A single-window preview. Construct with `cx.new(|cx| PreviewCanvas::new(engine,
//! ide, session_start, cx))` and mount the entity as a flex child. Initialize
//! gpui-component in the application for tooltips. Visual comparison adds a
//! second RenderEngine with independent raster and atlas ownership.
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
mod navigation;
#[cfg(test)]
mod tests;
mod thumbnails;
mod toolbar;
mod viewport;
mod visual;
mod visual_layout;
mod visual_review;
#[cfg(test)]
mod visual_tests;

use crate::contracts::{PaperColorMode, PreviewCommand, PreviewController, PreviewViewMode};
use crate::layout::{Anchor, LayoutIndex, RenderEngine, RenderStats, Viewport};
use gpui::{
    App, AppContext, BackgroundExecutor, Bounds, Context, EventEmitter, FocusHandle, Focusable,
    Pixels, SharedString, Window,
};
use images::Images;
use navigation::{Book, Destination, Navigation, ZoomMode};
use std::{sync::Arc, time::Instant};
use toolbar::Toolbar;
use typeditor_core::contracts::{
    AppIntent, BeaconTarget, BuildId, BuildPublication, ClickQuery, CompileOutcome,
    EditorPulseTarget, IdeService, JumpTarget, PagePosition, PreviewSnapshot, Severity,
    SourceLocation, SyncLockState, ViewEpoch,
};
use typeditor_core::diff::{BandHunkLink, FrameDiffPlan};
use typeditor_theme::{
    contracts::{I18nBundle, TextKey, ThemeProvider, Translator, UiColorTokens},
    tokens::Theme,
};

pub use crate::layout::PreviewAdmissionPolicy;

#[derive(Clone, Copy)]
struct MotionFrame {
    now: Instant,
    reduced: bool,
}

/// Canvas actions and overlay lifecycle events.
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
    /// Export the synthetic document held by the active overlay.
    ExportOverlayPdf,
    /// An explicit overlay exit restored the live preview.
    OverlayExited,
    ReviewBandAction {
        band_id: u64,
        hunks: Vec<BandHunkLink>,
        action: BandReviewAction,
    },
    JumpToBandHunk {
        path: std::path::PathBuf,
        byte_offset: usize,
    },
    /// True follows the cursor. False keeps only explicit clicks.
    SyncChanged(bool),
    Paper(PaperColorMode),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffOverlayBanner {
    pub title: SharedString,
    pub added_label: SharedString,
    pub deleted_label: SharedString,
    pub export_pdf_label: SharedString,
    pub exit_label: SharedString,
    pub compiling: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiffLayoutMode {
    #[default]
    InPlace,
    SideBySide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandReviewAction {
    Keep,
    Revert,
    Comment,
}

#[derive(Clone)]
pub struct VisualDiffInput {
    pub before: Arc<PreviewSnapshot>,
    pub after: Arc<PreviewSnapshot>,
    pub plan: Arc<FrameDiffPlan>,
    pub banner: DiffOverlayBanner,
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
    message: Option<gpui::SharedString>,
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

    fn accepts_success(&self, snapshot: &PreviewSnapshot) -> bool {
        self.success.is_none_or(|old| {
            snapshot.id >= old
                && self
                    .success_sequence
                    .is_none_or(|seq| snapshot.sequence > seq)
        })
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
            let message = errors
                .next()
                .map(|d| gpui::SharedString::from(d.message.as_str()));
            Failure {
                count: usize::from(message.is_some()) + errors.count(),
                message,
            }
        });
    }
}

#[derive(Default)]
struct SessionState {
    bar: Toolbar,
    queued: Option<Arc<PreviewSnapshot>>,
    loading: Option<Arc<PreviewSnapshot>>,
    prepared: Option<Book>,
    landing: Option<Landing>,
    restore: Option<(ViewEpoch, Anchor, [u8; 32])>,
    last_demand: Option<(ViewEpoch, bool)>,
    visual_pages: [viewport::visual_paint::PageScratch; 2],
    notice: Option<(TextKey, u64)>,
    wake: Option<(u64, gpui::Task<()>)>,
    redraw: bool,
}

struct Landing {
    anchor: Anchor,
    digest: Option<[u8; 32]>,
}

enum SavedLive {
    Snapshot(Arc<PreviewSnapshot>),
    Book(Book),
}

struct Overlay {
    banner: DiffOverlayBanner,
    snapshot: Arc<PreviewSnapshot>,
    live: Option<SavedLive>,
    live_landing: Option<Landing>,
    live_sync: SyncLockState,
    live_zoom: (f64, ZoomMode),
    live_mode: PreviewViewMode,
    live_strip: Option<thumbnails::Strip>,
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
    session: SessionState,
    captions: toolbar::Captions,
    strip: thumbnails::Strip,
    area: viewport::PaneBounds,
    paper: PaperColorMode,
    builds: Publications,
    compile: CompilePolicy,
    book: Option<Book>,
    overlay: Option<Overlay>,
    visual: Option<Box<visual::VisualDiff>>,
    visual_load: visual::Load,
    render_settings: visual::RenderSettings,
    output_wake: Arc<visual::OutputWake>,
    recycler: BackgroundExecutor,
    prepare_id: u64,
    query_id: u64,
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
        let render_settings = visual::RenderSettings::new(&engine);
        let (output_wake, outputs) = visual::OutputWake::subscribe(&mut engine, cx);
        cx.on_release(|this, cx| {
            this.release_project();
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
            session: SessionState::default(),
            captions: toolbar::Captions::default(),
            strip: thumbnails::Strip::default(),
            area: Default::default(),
            paper: PaperColorMode::Standard,
            builds: Publications::default(),
            compile: CompilePolicy::default(),
            book: None,
            overlay: None,
            visual: None,
            visual_load: visual::Load::default(),
            render_settings,
            output_wake,
            recycler: cx.background_executor().clone(),
            prepare_id: 0,
            query_id: 0,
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
        if let Some(visual) = &self.visual {
            return match visual.mode {
                DiffLayoutMode::InPlace => visual.plan.pages.len(),
                DiffLayoutMode::SideBySide => visual.plan.side_by_side.len(),
            } as u32;
        }
        self.book
            .as_ref()
            .map_or(0, |b| b.snapshot.pages.len() as u32)
    }
    pub fn displayed_build(&self) -> Option<BuildId> {
        self.book.as_ref().map(|b| b.snapshot.id)
    }
    fn active_build(&self) -> Option<BuildId> {
        let book = self.book.as_ref()?;
        (!self.is_overlay_active() && self.builds.success_sequence == Some(book.snapshot.sequence))
            .then_some(book.snapshot.id)
    }
    pub fn stats(&self) -> RenderStats {
        let after = self.engine.stats();
        self.visual.as_ref().map_or(after, |visual| {
            visual::combine_stats(after, visual.before_engine.stats())
        })
    }
    pub fn last_upload_bytes(&self) -> usize {
        self.images.uploaded()
            + self
                .visual
                .as_ref()
                .map_or(0, |visual| visual.before_images.uploaded())
    }
    pub fn set_budget(&mut self, mib: usize) {
        self.render_settings.budget_mib = mib.clamp(192, crate::layout::MAX_CACHE_MIB as usize);
        self.apply_render_budget();
    }

    /// Maximum concurrent rasters. In-flight jobs may finish after a reduction.
    pub fn set_worker_count(&mut self, workers: usize) {
        self.render_settings.workers = workers.clamp(
            *Self::worker_count_range().start(),
            *Self::worker_count_range().end(),
        );
        self.apply_render_workers();
    }

    /// Inclusive bounds for the preview worker control.
    pub fn worker_count_range() -> std::ops::RangeInclusive<usize> {
        RenderEngine::worker_count_range()
    }

    pub fn set_admission_policy(&mut self, policy: PreviewAdmissionPolicy, cx: &mut Context<Self>) {
        self.render_settings.policy = policy;
        if self.visual.is_none() && self.engine.set_admission_policy(policy) {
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
            self.session.wake = None;
            cx.notify();
        }
    }

    /// Manual, save-only and missing-entry builds wait for an explicit wake.
    pub fn set_compile_deferred(&mut self, deferred: bool, cx: &mut Context<Self>) {
        if self.compile.deferred != deferred {
            self.compile.deferred = deferred;
            self.session.wake = None;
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
        let sync = self
            .overlay
            .as_mut()
            .map_or(&mut self.nav.sync, |overlay| &mut overlay.live_sync);
        if active_edit && *sync == SyncLockState::PausedByScroll {
            *sync = SyncLockState::Following;
        }
        if self.overlay.is_none() {
            self.nav.cancel_navigation();
        }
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
        if self.overlay.is_none()
            && (self.builds.wanted != Some(next.id) || next.outcome == CompileOutcome::Failure)
        {
            self.nav.cancel_navigation();
        }
        self.builds.apply(next);
        if let Some(snapshot) = &next.last_success
            && self.builds.accepts_success(snapshot)
        {
            self.queue(snapshot.clone());
        }
        true
    }

    /// Apply an already settled, revalidated cursor target immediately.
    /// Only layout preparation or an unmeasured viewport can defer the move.
    /// Pass None to revoke an automatic follow without cancelling a deliberate
    /// jump. The shell owns cancellation of any outstanding IDE query.
    pub fn follow(&mut self, id: BuildId, target: Option<BeaconTarget>) {
        if !self.is_overlay_active() {
            self.nav
                .follow(id, target, &self.builds, self.active_build(), self.now());
        }
    }

    /// Show a synthetic snapshot while continuing to accept live build publications.
    /// A repeated call replaces the synthetic snapshot and keeps the saved live state.
    pub fn enter_overlay(
        &mut self,
        snapshot: Arc<PreviewSnapshot>,
        banner: DiffOverlayBanner,
        cx: &mut Context<Self>,
    ) {
        self.cancel_visual_load();
        let was_visual = self.visual.is_some();
        let landing = if was_visual {
            None
        } else {
            self.landing().or_else(|| self.session.landing.take())
        };
        self.begin_overlay(snapshot.clone(), banner, landing);
        if was_visual {
            self.retire_visual(Some(cx));
            self.restore_overlay_geometry();
            self.apply_render_settings();
        }
        self.session.queued = Some(snapshot);
        cx.notify();
    }

    fn begin_overlay(
        &mut self,
        snapshot: Arc<PreviewSnapshot>,
        banner: DiffOverlayBanner,
        landing: Option<Landing>,
    ) {
        if let Some(overlay) = &mut self.overlay {
            overlay.banner = banner;
            let old = std::mem::replace(&mut overlay.snapshot, snapshot);
            self.retire(Some(old));
            let book = self.reset_display();
            self.retire(book);
            self.session.landing = landing;
        } else {
            let live_zoom = (self.nav.view.zoom, self.nav.zoom_mode);
            let newest = self
                .session
                .prepared
                .take()
                .map(SavedLive::Book)
                .or_else(|| {
                    self.session
                        .queued
                        .take()
                        .or_else(|| self.session.loading.take())
                        .map(SavedLive::Snapshot)
                });
            let mut displayed = self.reset_display();
            let live = newest.or_else(|| displayed.take().map(SavedLive::Book));
            self.retire(displayed);
            self.overlay = Some(Overlay {
                banner,
                snapshot,
                live,
                live_landing: landing,
                live_sync: self.nav.sync,
                live_zoom,
                live_mode: self.nav.mode,
                live_strip: None,
            });
        }
    }

    /// Update the active overlay's labels and compile state without preparing a layout.
    pub fn update_overlay_banner(&mut self, banner: DiffOverlayBanner, cx: &mut Context<Self>) {
        self.visual_load.update_banner(&banner);
        if let Some(overlay) = &mut self.overlay
            && overlay.banner != banner
        {
            overlay.banner = banner;
            cx.notify();
        }
    }

    /// Restore the latest live snapshot and emit one exit event for the active overlay.
    pub fn exit_overlay(&mut self, cx: &mut Context<Self>) {
        let canceled = self.cancel_visual_load();
        self.restore_overlay_geometry();
        let Some(overlay) = self.overlay.take() else {
            if canceled {
                cx.emit(CanvasEvent::OverlayExited);
                cx.notify();
            }
            return;
        };
        let book = self.reset_display();
        self.retire(book);
        if self.visual.is_some() {
            self.retire_visual(Some(cx));
            self.apply_render_settings();
        }
        self.retire(Some(overlay.snapshot));
        self.nav.set_sync(overlay.live_sync);
        (self.nav.view.zoom, self.nav.zoom_mode) = overlay.live_zoom;
        self.session.landing = overlay.live_landing;
        match overlay.live {
            Some(SavedLive::Snapshot(snapshot)) => self.session.queued = Some(snapshot),
            Some(SavedLive::Book(book)) => self.install_book(book),
            None => {}
        }
        cx.emit(CanvasEvent::OverlayExited);
        cx.notify();
    }

    /// Whether a synthetic overlay or visual comparison is displayed or preparing.
    pub fn is_overlay_active(&self) -> bool {
        self.overlay.is_some() || self.visual_diff_active()
    }

    /// The requested synthetic snapshot or visual comparison's after snapshot.
    /// This is available while layout preparation is in progress.
    pub fn overlay_snapshot(&self) -> Option<Arc<PreviewSnapshot>> {
        self.visual_load.snapshot().or_else(|| {
            self.overlay
                .as_ref()
                .map(|overlay| overlay.snapshot.clone())
        })
    }

    /// The installed synthetic overlay or visual comparison's after snapshot.
    pub fn displayed_overlay_snapshot(&self) -> Option<Arc<PreviewSnapshot>> {
        let overlay = self.overlay.as_ref()?;
        let book = self.book.as_ref()?;
        Arc::ptr_eq(&overlay.snapshot, &book.snapshot).then(|| book.snapshot.clone())
    }

    /// Cancel the project without scheduling draws on a disappearing window.
    /// Atlas retirement continues independently of the view's lifetime.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_project();
        self.retire_closed(window, cx);
    }

    fn release_project(&mut self) {
        // Project teardown drops both documents. Only an explicit exit emits
        // OverlayExited and restores the saved live document.
        self.cancel_visual_load();
        self.restore_overlay_geometry();
        let book = self.reset_display();
        self.retire(book);
        if self.visual.is_some() {
            self.retire_visual(None);
            self.apply_render_settings();
        }
        let overlay = self.overlay.take();
        if let Some(overlay) = &overlay {
            self.nav.set_sync(overlay.live_sync);
            (self.nav.view.zoom, self.nav.zoom_mode) = overlay.live_zoom;
        }
        self.retire(overlay);
        self.builds = Publications::default();
        self.session = SessionState::default();
        self.strip = thumbnails::Strip::default();
    }

    fn retire<T: Send + 'static>(&self, value: Option<T>) {
        if let Some(value) = value {
            self.recycler.spawn(async move { drop(value) }).detach();
        }
    }

    fn invalidate_load(&mut self) {
        self.prepare_id = self.prepare_id.wrapping_add(1);
        let queued = self.session.queued.take();
        let loading = self.session.loading.take();
        let prepared = self.session.prepared.take();
        if queued.is_some() || loading.is_some() || prepared.is_some() {
            self.retire(Some((queued, loading, prepared)));
        }
    }

    fn reset_display(&mut self) -> Option<Book> {
        // Live and synthetic snapshots can share IDs and sequences. Clear the
        // engine's ordering and raster state before installing either mode.
        self.engine.publish(None);
        self.invalidate_load();
        self.query_id = self.query_id.wrapping_add(1);
        self.nav.release();
        self.nav.velocity = 0.;
        self.nav.cancel_navigation();
        self.nav
            .replace(LayoutIndex::new(Default::default()), None, None);
        self.strip.drag(0., 0, self.area.strip_height(), true);
        self.images.clear_frame();
        self.session.bar.dismiss();
        self.session.landing = None;
        self.session.restore = None;
        self.session.last_demand = None;
        self.session.notice = None;
        self.session.wake = None;
        self.session.redraw = false;
        self.book.take()
    }

    fn landing(&self) -> Option<Landing> {
        let anchor = self.nav.center_anchor()?;
        Some(Landing {
            anchor,
            digest: self.engine.digest(anchor.page_1based),
        })
    }

    fn restore_overlay_geometry(&mut self) {
        if let Some(overlay) = &mut self.overlay {
            self.nav.mode = overlay.live_mode;
            self.nav.view.mode = self.nav.effective_mode(self.nav.view.width);
            if let Some(strip) = overlay.live_strip.take() {
                self.strip = strip;
            }
        }
    }

    fn switch_epoch(&mut self, id: BuildId) {
        if self
            .builds
            .wanted
            .is_some_and(|old| old.project_epoch != id.project_epoch)
        {
            self.cancel_visual_load();
            if let Some(overlay) = &mut self.overlay {
                let old = overlay.live.take();
                overlay.live_landing = None;
                self.retire(old);
                self.builds = Publications::default();
            } else {
                self.release_project();
            }
        }
    }

    fn queue(&mut self, snapshot: Arc<PreviewSnapshot>) {
        self.builds.success = Some(snapshot.id);
        self.builds.success_sequence = Some(snapshot.sequence);
        if let Some(overlay) = &mut self.overlay {
            let old = overlay.live.replace(SavedLive::Snapshot(snapshot));
            self.retire(old);
            return;
        }
        self.query_id = self.query_id.wrapping_add(1);
        self.invalidate_load();
        self.session.queued = Some(snapshot);
        self.nav.cancel_navigation();
        self.session.restore = None;
    }

    fn prepare(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.session.queued.take() {
            let serial = self.prepare_id;
            self.session.loading = Some(snapshot.clone());
            let task = cx.background_spawn(async move { Book::new(snapshot) });
            cx.spawn(async move |entity, cx| {
                let mut ready = Some(task.await);
                let _ = entity.update(cx, |this, cx| {
                    if this.prepare_id == serial {
                        // The prepared book now holds this snapshot.
                        this.session.loading = None;
                        this.session.prepared = ready.take();
                        cx.notify();
                    }
                });
                if let Some(stale) = ready {
                    cx.background_spawn(async move { drop(stale) }).detach();
                }
            })
            .detach();
        }
        if let Some(book) = self.session.prepared.take() {
            self.install_book(book);
        }
    }

    fn install_book(&mut self, book: Book) {
        // The live pointer owns the landing until release. A late digest
        // match must not pull a scrub back to its pre-build anchor.
        let saved = self.session.landing.take();
        let landing = if self.nav.scrubbing() {
            None
        } else {
            saved.or_else(|| self.landing())
        };
        let anchor = landing
            .as_ref()
            .map(|landing| landing.anchor)
            .or_else(|| self.nav.center_anchor());
        self.nav
            .replace_anchored(book.layout.clone(), None, None, anchor);
        self.session.restore = landing.and_then(|landing| {
            landing
                .digest
                .map(|digest| (self.nav.epoch, landing.anchor, digest))
        });
        self.images.retain_thumbnails(book.snapshot.pages.len());
        self.engine.publish(Some(book.snapshot.clone()));
        let old = self.book.replace(book);
        self.retire(old);
        if !self.nav.scrubbing() {
            self.nav.target = self.nav.current();
        }
        self.apply_pending();
    }

    fn apply_pending(&mut self) {
        if let Some(overlay) = &self.overlay {
            self.nav
                .apply_pending_overlay(overlay.snapshot.id, self.displayed_build(), self.now());
        } else {
            self.nav
                .apply_pending(&self.builds, self.active_build(), self.now());
        }
    }

    fn request_navigation(&mut self, destination: Destination) {
        if let Some(overlay) = &self.overlay {
            self.nav.request_overlay(
                destination,
                overlay.snapshot.id,
                self.displayed_build(),
                self.now(),
            );
        } else {
            self.nav
                .request(destination, &self.builds, self.active_build(), self.now());
        }
    }

    fn finish_reflow(&mut self) {
        if self.engine.indexed()
            && let Some((epoch, anchor, digest)) = self.session.restore.take()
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
        self.session.notice = Some((TextKey::WaitingForLayout, self.now() + 1500));
    }

    /// Invert hit_device's page-space conversion against the painted extent.
    /// Only the topmost successful draw under the pointer can authorize a jump.
    fn shown_point(&self, position: PagePosition) -> Option<(BuildId, u64)> {
        let page = position.page_1based;
        let id = self.active_build()?;
        let sequence = self.builds.success_sequence?;
        let drawn = self.images.page_draw(page)?;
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
        if self.is_overlay_active() {
            return;
        }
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
                self.retire(Some(snapshot));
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
        self.release_project();
    }

    fn command(&mut self, cmd: PreviewCommand) {
        let v = self.nav.view;
        match cmd {
            PreviewCommand::SetMode(mode) => {
                if let Some(overlay) = &mut self.overlay {
                    overlay.live_mode = mode;
                }
                if self.visual.is_none() {
                    self.nav.mode = mode;
                    self.nav.resize(v.width, v.height, self.nav.scale);
                }
            }
            PreviewCommand::SetPaper(paper) => {
                if self.paper != paper {
                    self.images.clear_thumbnails();
                    if let Some(visual) = &mut self.visual {
                        visual.before_images.clear_frame();
                    }
                    self.paper = paper;
                }
                self.nav.invalidate();
            }
            PreviewCommand::SetSync(sync) => {
                if let Some(overlay) = &mut self.overlay {
                    overlay.live_sync = sync;
                }
                self.nav.set_sync(sync);
            }
            PreviewCommand::Zoom(value) => self.nav.zoom(value, v.width / 2., v.height / 2.),
            PreviewCommand::Beacon(_) if self.is_overlay_active() => {}
            PreviewCommand::Beacon(_)
                if !self.builds.success.is_some_and(|id| {
                    self.builds.current(id) || self.active_build() == Some(id)
                }) =>
            {
                self.waiting()
            }
            PreviewCommand::FitWidth | PreviewCommand::FitPage => {
                self.request_navigation(Destination::Fit {
                    whole_page: cmd == PreviewCommand::FitPage,
                });
            }
            PreviewCommand::Jump(pos) => self.request_navigation(Destination::Jump(pos)),
            PreviewCommand::Beacon(mark) => self.request_navigation(Destination::Beacon(mark)),
        }
    }
}
