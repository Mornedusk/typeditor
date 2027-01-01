//! One foreground clock and at most one pending platform callback per workbench.
//! Layout, input and visibility remain authoritative while the painted surfaces catch up.
use super::*;
use typeditor_editor::view::SelectionAnchor;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SelectionKey(pub FileId, pub FileRev, pub usize, pub usize);
impl From<&SelectionAnchor> for SelectionKey {
    fn from(a: &SelectionAnchor) -> Self {
        Self(a.file_id, a.rev, a.range_utf8.start, a.range_utf8.end)
    }
}
impl Workbench {
    pub(super) fn selection_key(&self, cx: &App) -> Option<SelectionKey> {
        let sel = self.editor()?.read(cx).selection();
        (sel.anchor_utf8 != sel.head_utf8).then_some(SelectionKey(
            sel.file_id,
            sel.rev,
            sel.anchor_utf8.min(sel.head_utf8),
            sel.anchor_utf8.max(sel.head_utf8),
        ))
    }
    pub(super) fn selection_anchor(&self, w: &Window, cx: &App) -> Option<SelectionAnchor> {
        let editor = self.editor()?;
        if self.overlay.modal.is_some()
            || self.overlay.menu.is_some()
            || !editor.focus_handle(cx).contains_focused(w, cx)
        {
            return None;
        }
        editor.read(cx).selection_pill_anchor().filter(|a| {
            Some(SelectionKey::from(a)) != self.motion.dismissed_selection
                && a.text_bounds.right().floor() - a.text_bounds.left().ceil() >= px(43.)
                && a.text_bounds.bottom().floor() - a.text_bounds.top().ceil() >= px(38.)
        })
    }
}
use typeditor_theme::contracts::{
    CycleTrack,
    MotionKind::{self, Micro, Modal as Dialog, Panel, Popover},
    MotionPhase::{Enter, Exit},
    MotionSpec, MotionTokens, MotionTrack,
};

const TOKENS: MotionTokens = MotionTokens::standard();
const HIDDEN: Track = Track {
    motion: MotionTrack::settled(0.),
    started: None,
};

/// Absolute age and clamped frame time are deliberately separate. A change
/// starts its own clock even when another surface is already moving.
#[derive(Clone, Copy)]
pub(super) struct Track {
    motion: MotionTrack,
    started: Option<Instant>,
}
impl Track {
    pub fn value(self) -> f32 {
        self.motion.value()
    }
    pub fn target(self) -> f32 {
        self.motion.target()
    }
    pub fn is_active(self) -> bool {
        self.motion.is_active()
    }
    pub fn effectively_open(self) -> bool {
        self.target() > 0.
    }
    pub fn mounted(self) -> bool {
        self.effectively_open() || self.value() > 0.001
    }
    pub fn snap(&mut self, value: f32) {
        self.started = None;
        self.motion.snap(value);
    }
    pub(super) fn at(open: bool) -> Self {
        let mut t = HIDDEN;
        t.snap(f32::from(open));
        t
    }
    pub(super) fn collapsed() -> Self {
        HIDDEN
    }
    pub(super) fn expand(&mut self, open: bool, reduced: bool) {
        let mut spec = TOKENS.resolve(Dialog, Enter, reduced);
        if open {
            spec.curve = typeditor_theme::contracts::MotionCurve::EaseOutQuart;
        }
        self.retarget(f32::from(open), spec);
    }
    fn retarget(&mut self, value: f32, spec: MotionSpec) {
        let previous = self.target();
        self.motion.retarget(value, spec);
        if !self.is_active() || previous != self.target() {
            self.started = None;
        }
    }
    fn advance(&mut self, now: Instant, delta: f32) {
        if !self.is_active() {
            return;
        }
        let started = self.started.get_or_insert(now);
        let age = now.saturating_duration_since(*started).as_secs_f32() * 1000.;
        self.motion.advance_with_deadline(delta.min(age), age);
    }
    // A dock lives in logical pixels, so a new endpoint never rescales the
    // current painted edge. Only direct manipulation bypasses interpolation.
    pub(super) fn dock(&mut self, extent: f32, reduced: bool) {
        let phase = if extent > 0. { Enter } else { Exit };
        self.retarget(extent, TOKENS.resolve(Panel, phase, reduced));
    }
}

/// TextView code blocks and message controls carry independent keyed state.
/// A timer ends the hold. The window only requests frames during either fade.
pub(super) struct CopyFeedback {
    pub confirmed: Option<Instant>,
    track: Track,
    tick: Option<Instant>,
}
impl Default for CopyFeedback {
    fn default() -> Self {
        Self {
            confirmed: None,
            track: HIDDEN,
            tick: None,
        }
    }
}
impl CopyFeedback {
    pub fn sample(&mut self, now: Instant, reduced: bool) -> (f32, bool) {
        target(&mut self.track, self.confirmed.is_some(), Micro, reduced);
        if self.track.is_active() {
            let dt = self.tick.map_or(0., |prev| {
                now.saturating_duration_since(prev).as_secs_f32() * 1000.
            });
            self.track.advance(now, dt);
        }
        let active = self.track.is_active();
        self.tick = active.then_some(now);
        (self.track.value(), active)
    }
}

/// The last value paints during dismissal without keeping its input handlers live.
pub(super) struct Overlay<T> {
    pub track: Track,
    snapshot: Option<T>,
}
impl<T: Clone> Overlay<T> {
    fn new() -> Self {
        Self {
            track: HIDDEN,
            snapshot: None,
        }
    }
    fn sync(&mut self, data: Option<&T>, reduced: bool) {
        target(&mut self.track, data.is_some(), Popover, reduced);
        if data.is_some() || !self.track.mounted() {
            self.snapshot = data.cloned();
        }
    }
    pub fn visible(&self) -> Option<&T> {
        self.snapshot.as_ref().filter(|_| self.track.mounted())
    }
}

// Scalar inputs that can change while the workbench has no live overlay
// payloads. A settled frame can reuse its endpoints until one of them moves.
#[derive(Clone, Copy, PartialEq)]
struct DockTargets {
    sidebar: f32,
    floating: bool,
    assistant: f32,
    drawer: f32,
    hud: bool,
    loading: bool,
    notice: Option<K>,
    category: f32,
}

pub(super) struct WorkbenchMotion {
    pub preview_dock: Track,
    pub files: Overlay<assistant::Completion>,
    pub slash: Overlay<assistant::SlashMenu>,
    pub selection: Overlay<chat::Excerpt>,
    pub comment: Overlay<chat::CommentEditor>,
    pub history: Track,
    pub review: Track,
    pub review_mount: Track,
    pub pending_comments: Arc<Vec<chat::Comment>>,
    pub cards: HashMap<(usize, usize), Track>,
    pub tools: HashMap<usize, Track>,
    pub summaries: HashMap<usize, Track>,
    pub modal: Track,
    pub exiting_modal: Option<Modal>,
    pub exiting_sheet: Option<Entity<settings::Filter>>,
    pub exiting_wizard: Option<Box<new_project::Wizard>>,
    pub hud: Track,
    pub menu: Track,
    pub selection_pill: Track,
    pub selection_anchor: Option<SelectionAnchor>,
    pub dismissed_selection: Option<SelectionKey>,
    pub exiting_menu: Option<menus::ContextMenu>,
    pub loading: Track,
    pub notice: Track,
    pub notice_key: Option<K>,
    pub sidebar_dock: Track,
    pub sidebar_float: Track,
    pub assistant_dock: Track,
    pub drawer_dock: Track,
    pub settings_indicator: Track,
    pub tokens: HashMap<SharedString, assistant::TokenPaint>,
    pub ai_copy_badge: Track,
    pub ai_focus: Track,
    pub ai_diff_review: Track,
    pub review_count: usize,
    pub ai_trace: Track,
    pub ai_ambient: CycleTrack,
    settled: Option<DockTargets>,
    #[cfg(test)]
    pub pumps: usize,
    last_tick: Option<Instant>,
    assistant_tick: Option<Instant>,
    // GPUI can't cancel a queued callback. If motion stops and restarts in
    // one platform frame, reuse that callback rather than submitting two.
    queued: bool,
    #[cfg(test)]
    pub requests: usize,
}

fn target(track: &mut Track, visible: bool, kind: MotionKind, reduced: bool) {
    let phase = if visible { Enter } else { Exit };
    track.retarget(
        if visible { 1. } else { 0. },
        TOKENS.resolve(kind, phase, reduced),
    );
}

pub(super) fn offset(kind: MotionKind, track: Track) -> f32 {
    let phase = if track.target() == 0. { Exit } else { Enter };
    // Instant and settled tracks never displace their final layout.
    (1. - track.value()) * TOKENS.resolve(kind, phase, !track.is_active()).offset_px
}

impl WorkbenchMotion {
    pub fn new() -> Self {
        Self {
            preview_dock: HIDDEN,
            files: Overlay::new(),
            slash: Overlay::new(),
            selection: Overlay::new(),
            comment: Overlay::new(),
            history: HIDDEN,
            review: HIDDEN,
            review_mount: HIDDEN,
            pending_comments: Arc::default(),
            cards: HashMap::new(),
            tools: HashMap::new(),
            summaries: HashMap::new(),
            modal: HIDDEN,
            exiting_modal: None,
            exiting_sheet: None,
            exiting_wizard: None,
            hud: HIDDEN,
            menu: HIDDEN,
            selection_pill: HIDDEN,
            selection_anchor: None,
            dismissed_selection: None,
            exiting_menu: None,
            loading: HIDDEN,
            notice: HIDDEN,
            notice_key: None,
            sidebar_dock: HIDDEN,
            sidebar_float: HIDDEN,
            assistant_dock: HIDDEN,
            drawer_dock: HIDDEN,
            settings_indicator: HIDDEN,
            tokens: HashMap::new(),
            ai_copy_badge: HIDDEN,
            ai_focus: HIDDEN,
            ai_diff_review: HIDDEN,
            review_count: 0,
            ai_trace: HIDDEN,
            ai_ambient: CycleTrack::default(),
            settled: None,
            #[cfg(test)]
            pumps: 0,
            last_tick: None,
            assistant_tick: None,
            queued: false,
            #[cfg(test)]
            requests: 0,
        }
    }

    pub fn reset_assistant(&mut self) {
        self.settled = None;
        self.files = Overlay::new();
        self.slash = Overlay::new();
        self.selection = Overlay::new();
        self.comment = Overlay::new();
        self.history = HIDDEN;
        self.review = HIDDEN;
        self.review_mount = HIDDEN;
        self.pending_comments = Arc::default();
        self.cards.clear();
        self.tools.clear();
        self.summaries.clear();
        self.tokens.clear();
        self.ai_copy_badge = HIDDEN;
        self.ai_focus = HIDDEN;
        self.ai_diff_review = HIDDEN;
        self.ai_trace = HIDDEN;
        self.review_count = 0;
        self.ai_ambient.stop();
        self.assistant_tick = None;
    }

    fn shell_tracks(&mut self) -> impl Iterator<Item = &mut Track> {
        [
            &mut self.preview_dock,
            &mut self.selection.track,
            &mut self.comment.track,
            &mut self.modal,
            &mut self.hud,
            &mut self.menu,
            &mut self.selection_pill,
            &mut self.notice,
            &mut self.loading,
            &mut self.sidebar_dock,
            &mut self.sidebar_float,
            &mut self.assistant_dock,
            &mut self.drawer_dock,
            &mut self.settings_indicator,
        ]
        .into_iter()
    }

    fn assistant_tracks(&mut self) -> impl Iterator<Item = &mut Track> {
        [
            &mut self.files.track,
            &mut self.slash.track,
            &mut self.history,
            &mut self.review,
            &mut self.review_mount,
            &mut self.ai_copy_badge,
            &mut self.ai_focus,
            &mut self.ai_diff_review,
            &mut self.ai_trace,
        ]
        .into_iter()
        .chain(self.tokens.values_mut().map(|t| &mut t.track))
        .chain(self.cards.values_mut())
        .chain(self.tools.values_mut())
        .chain(self.summaries.values_mut())
    }

    #[cfg(all(test, feature = "desktop", debug_assertions))]
    pub fn idle(&self) -> bool {
        self.last_tick.is_none() && self.assistant_tick.is_none()
    }

    fn pump_shell(&mut self, now: Instant, reduced: bool) {
        #[cfg(test)]
        {
            self.pumps += 1;
        }
        let delta = elapsed_ms(self.last_tick, now);
        for track in self.shell_tracks() {
            advance(track, now, delta, reduced);
        }
        // Finish a floating-to-pinned transfer only when the whole dock fits.
        if self.sidebar_dock.effectively_open() && !self.sidebar_dock.is_active() {
            self.sidebar_float.snap(0.);
        }
        if !self.menu.effectively_open() && !self.menu.is_active() {
            self.exiting_menu = None;
        }
        if self.modal.value() == 0. && !self.modal.is_active() {
            self.exiting_modal = None;
            self.exiting_sheet = None;
            self.exiting_wizard = None;
        }
        if self.notice.value() == 0. && !self.notice.is_active() {
            self.notice_key = None;
        }
        let active = self.shell_tracks().any(|track| track.is_active());
        self.last_tick = active.then_some(now);
    }

    fn pump_assistant(&mut self, now: Instant, reduced: bool) {
        let delta = elapsed_ms(self.assistant_tick, now);
        let mut active = self.ai_ambient.is_active();
        for track in self.assistant_tracks() {
            advance(track, now, delta, reduced);
            active |= track.is_active();
        }
        self.tools.retain(|_, t| t.is_active());
        self.summaries.retain(|_, t| t.is_active());
        self.cards.retain(|_, t| t.mounted());
        self.tokens.retain(|_, t| t.retained());
        self.ai_ambient
            .advance(delta, TOKENS.ambient_period_ms(reduced));
        if self.ai_diff_review.value() == 0. && !self.ai_diff_review.is_active() {
            self.review_count = 0;
        }
        self.assistant_tick = active.then_some(now);
    }

    fn schedule_frame(&mut self, window: &mut Window, cx: &mut Cx) {
        if self.queued || (self.last_tick.is_none() && self.assistant_tick.is_none()) {
            return;
        }
        self.queued = true;
        #[cfg(test)]
        {
            self.requests += 1;
        }
        // request_animation_frame() is an unconditional on_next_frame(notify).
        // A weak callback lets a reduced-motion change disarm a pending frame.
        let view = cx.weak_entity();
        window.on_next_frame(move |_, cx| {
            let _ = view.update(cx, |s, cx| {
                s.motion.queued = false;
                if s.motion.last_tick.is_some() {
                    cx.notify();
                }
                if s.motion.assistant_tick.is_some() {
                    s.notify_assistant(cx);
                }
            });
        });
    }
}

fn elapsed_ms(last_tick: Option<Instant>, now: Instant) -> f32 {
    last_tick.map_or(0., |then| {
        now.saturating_duration_since(then).as_secs_f32() * 1000.
    })
}

fn advance(track: &mut Track, now: Instant, delta: f32, reduced: bool) {
    if reduced {
        track.snap(track.target())
    } else {
        track.advance(now, delta);
    }
}

impl Workbench {
    pub(super) fn sync_motion(&mut self, w: &mut Window, cx: &mut Cx) {
        let reduced = self.settings.reduce || cx.reduce_motion() || !w.is_visible();
        let placement = self.session.sidebar.read(cx).model().placement();
        let project = self.session.project.is_some();
        let split = self.layout.preset == LayoutPreset::Split;
        let sidebar = (self.session.folder.is_some() || project && split) && placement.visible;
        let drawer = self.drawer_visible();
        use resize::Dock;
        let grid = self.layout.grid;
        if self.motion.dismissed_selection.is_some()
            && self.motion.dismissed_selection != self.selection_key(cx)
        {
            self.motion.dismissed_selection = None;
        }
        let anchor = self.selection_anchor(w, cx);
        let targets = DockTargets {
            sidebar: if sidebar && placement.pinned {
                grid.slot(Dock::Sidebar)
            } else {
                0.
            },
            floating: sidebar && !placement.pinned,
            assistant: if self.assistant.open {
                grid.slot(Dock::Assistant)
            } else {
                0.
            },
            drawer: if drawer { grid.slot(Dock::Drawer) } else { 0. },
            hud: project && self.overlay.hud,
            loading: self.session.loading,
            notice: self.overlay.notice,
            category: self.settings.category_index(),
        };
        let m = &mut self.motion;
        // The grid may have started a preview transition before this call.
        // Resize also writes dock tracks directly. Never skip either path,
        // or a change to a snapshot whose contents can vary while mounted.
        let reusable = self.layout.resize.is_none()
            && !m.preview_dock.is_active()
            && anchor.is_none()
            && self.overlay.modal.is_none()
            && self.overlay.menu.is_none()
            && m.exiting_modal.is_none()
            && m.exiting_menu.is_none()
            && self.assistant.review.selection.is_none()
            && self.assistant.review.editor.is_none();
        if reusable && m.settled == Some(targets) {
            if !w.is_visible() && self.motion.assistant_tick.is_some() {
                self.sync_assistant_motion(w, cx);
            }
            return;
        }
        target(&mut m.selection_pill, anchor.is_some(), Popover, reduced);
        if anchor.is_some() {
            m.selection_anchor = anchor;
        }
        target(&mut m.modal, self.overlay.modal.is_some(), Dialog, reduced);
        target(&mut m.hud, targets.hud, Popover, reduced);
        target(&mut m.loading, targets.loading, Popover, reduced);
        target(&mut m.notice, targets.notice.is_some(), Popover, reduced);
        m.notice_key = targets.notice.or(m.notice_key);
        target(&mut m.menu, self.overlay.menu.is_some(), Popover, reduced);
        // Keep one painted sidebar during a pin change. When unpinning,
        // its new layer starts at the visible extent of the old dock.
        if targets.floating && m.sidebar_dock.target() > 0. {
            m.sidebar_float.snap(
                m.sidebar_float
                    .value()
                    .max((m.sidebar_dock.value() / (grid.slot(Dock::Sidebar))).min(1.)),
            );
        }
        m.sidebar_dock.dock(targets.sidebar, reduced);
        let floating = sidebar && (!placement.pinned || m.sidebar_float.value() > 0.);
        target(&mut m.sidebar_float, floating, Panel, reduced);
        m.assistant_dock.dock(targets.assistant, reduced);
        m.drawer_dock.dock(targets.drawer, reduced);
        let index = targets.category;
        if matches!(self.overlay.modal, Some(Modal::Settings)) && m.modal.value() > 0. {
            m.settings_indicator
                .retarget(index, TOKENS.resolve(Micro, Enter, reduced));
        } else {
            m.settings_indicator.snap(index);
        }
        m.selection
            .sync(self.assistant.review.selection.as_ref(), reduced);
        m.comment
            .sync(self.assistant.review.editor.as_ref(), reduced);
        m.pump_shell(cx.background_executor().now(), reduced);
        m.schedule_frame(w, cx);
        m.settled = (reusable && m.last_tick.is_none()).then_some(targets);
        if !m.selection_pill.mounted() {
            m.selection_anchor = None;
        }
        if (self.motion.assistant_tick.is_some() && !self.motion.assistant_dock.mounted())
            || !w.is_visible()
        {
            self.sync_assistant_motion(w, cx);
        }
        self.check_resize(w, cx);
    }

    pub(super) fn sync_assistant_motion(&mut self, w: &mut Window, cx: &mut Cx) {
        let reduced = self.settings.reduce
            || cx.reduce_motion()
            || !w.is_visible()
            || !self.motion.assistant_dock.mounted();
        let count = if self.assistant.open {
            self.editor().map_or(0, |e| e.read(cx).inline_diff_count())
        } else {
            0
        };
        let busy = self.chat_busy();
        let live = self.assistant.draft.read(cx).tokens();
        let review = &self.assistant.review;
        let m = &mut self.motion;
        let spec = TOKENS.resolve(Popover, Enter, reduced);
        if live.len() != m.tokens.len()
            || live.iter().any(|span| {
                !m.tokens
                    .get(span.token().id())
                    .is_some_and(|state| state.track.effectively_open())
            })
        {
            let mut ids = std::collections::HashSet::with_capacity(live.len());
            for span in live {
                let token = span.token();
                ids.insert(token.id());
                m.tokens
                    .entry(token.id().clone())
                    .or_insert_with(|| assistant::TokenPaint::new(&self.assistant, token))
                    .track
                    .retarget(1., spec);
            }
            for (id, state) in &mut m.tokens {
                if !ids.contains(id) {
                    state.track.retarget(0., spec);
                }
            }
        }
        target(
            &mut m.ai_copy_badge,
            self.assistant.open && self.assistant.copied,
            Micro,
            reduced,
        );
        target(
            &mut m.ai_focus,
            self.assistant.open && self.assistant.draft.focus_handle(cx).is_focused(w),
            Micro,
            reduced,
        );
        if count > 0 {
            m.review_count = count;
        }
        m.ai_diff_review.retarget(
            if count > 0 { 1. } else { 0. },
            TOKENS.resolve(Popover, Enter, reduced),
        );
        // Height glides symmetrically on both expand and collapse.
        m.ai_trace
            .expand(self.assistant.open && self.assistant.trace_open, reduced);
        m.slash.sync(self.assistant.slash.as_ref(), reduced);
        m.files.sync(self.assistant.completion.as_ref(), reduced);
        target(&mut m.history, self.live.history_open, Popover, reduced);
        m.review_mount.expand(!review.comments.is_empty(), reduced);
        m.review.expand(review.expanded, reduced);
        if !review.comments.is_empty() || !m.review_mount.mounted() {
            m.pending_comments = review.comments.clone();
        }
        self.assistant.chat.animate(m, reduced);
        if m.assistant_dock.effectively_open() && busy && !reduced {
            m.ai_ambient.start()
        } else {
            m.ai_ambient.stop()
        }
        m.pump_assistant(cx.background_executor().now(), reduced);
        m.schedule_frame(w, cx);
    }
}
