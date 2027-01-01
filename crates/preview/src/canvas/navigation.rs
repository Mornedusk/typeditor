use super::*;
use crate::layout::Anchor;
use typeditor_core::contracts::{OutlineEntry, OutlineKind, PageIndex};
use typeditor_theme::tokens::scrollbar::ScrollbarThumb;

const BEACON_MS: u64 = 950;

/// Built once on the background executor. Keep only heading indices so a
/// scrub does not allocate copies of the outline or scan labels and figures.
pub(super) struct Book {
    pub snapshot: Arc<PreviewSnapshot>,
    pub layout: LayoutIndex,
    chapters: Chapters,
}

impl Book {
    pub fn new(snapshot: Arc<PreviewSnapshot>) -> Self {
        Self {
            layout: LayoutIndex::new(snapshot.pages.clone()),
            chapters: Chapters::new(&snapshot.outline),
            snapshot,
        }
    }

    pub fn chapter(&self, page: u32) -> Option<&str> {
        let i = self.chapters.lookup(page)?;
        Some(&self.snapshot.outline[i].title)
    }
}

pub(super) struct Chapters(Vec<(u32, usize)>);
impl Chapters {
    pub fn new(entries: &[OutlineEntry]) -> Self {
        let mut headings: Vec<_> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                (entry.kind == OutlineKind::Heading && entry.page? > 0).then_some((entry.page?, i))
            })
            .collect();
        headings.sort_unstable();
        headings.dedup_by_key(|pair| pair.0);
        Self(headings)
    }

    pub fn lookup(&self, page: u32) -> Option<usize> {
        let end = self.0.partition_point(|&(p, _)| p <= page);
        Some(self.0[end.checked_sub(1)?].1)
    }
}

/// Keep pointer coordinates only. A new layout or viewport can change both
/// the thumb travel and the document range before the next pointer event.
pub(super) struct Scrub {
    grab: f32,
    pub(super) y: f32,
}

impl Scrub {
    pub(super) fn new(thumb: ScrollbarThumb, y: f32) -> Self {
        let grab = if (thumb.top..=thumb.top + thumb.height).contains(&y) {
            y - thumb.top
        } else {
            thumb.height / 2.
        };
        Self { grab, y }
    }

    pub(super) fn offset(&self, height: f64, current: f64, content: f64) -> Option<f64> {
        let thumb = ScrollbarThumb::layout(height as f32, current, content);
        if thumb.height <= 0. {
            return None;
        }
        let range = (content - height).max(0.);
        let grab = self.grab.clamp(0., thumb.height);
        Some(thumb.progress(self.y, grab) * range)
    }
}

struct Motion {
    from: Viewport,
    to: Viewport,
    start: u64,
}

/// Only automatic targets are revoked by a selection or lock change. All
/// destinations, including explicit toolbar jumps, are tied to one layout.
#[derive(Clone, Copy)]
pub(super) enum Destination {
    Follow(BeaconTarget),
    Beacon(BeaconTarget),
    Jump(PagePosition),
    Fit { whole_page: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ZoomMode {
    FitWidth,
    FitPage,
    Fixed,
}
impl ZoomMode {
    fn fit(whole: bool) -> Self {
        if whole { Self::FitPage } else { Self::FitWidth }
    }
}

pub(super) struct Navigation {
    pub layout: LayoutIndex,
    pub view: Viewport,
    pub mode: PreviewViewMode,
    pub sync: SyncLockState,
    pub epoch: ViewEpoch,
    pub target: Option<u32>,
    pub beacon: Option<BeaconTarget>,
    pub probe: beacon::Probe,
    beacon_started: bool,
    automatic: bool,
    pending: Option<(BuildId, Destination)>,
    pub reduced: bool,
    pub scale: f64,
    pub velocity: f64,
    pub zoom_mode: ZoomMode,
    pub focus: Option<u32>,
    scrolled: Option<u64>,
    motion: Option<Motion>,
    scrub: Option<Scrub>,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            layout: LayoutIndex::new(Arc::new(PageIndex::default())),
            view: Viewport {
                zoom: 1.,
                ..Default::default()
            },
            mode: PreviewViewMode::default(),
            sync: SyncLockState::default(),
            epoch: ViewEpoch::default(),
            target: None,
            beacon: None,
            probe: Default::default(),
            beacon_started: false,
            automatic: false,
            pending: None,
            reduced: false,
            scale: 1.,
            velocity: 0.,
            zoom_mode: ZoomMode::FitWidth,
            focus: None,
            scrolled: None,
            motion: None,
            scrub: None,
        }
    }
}

pub(super) fn point_target(pos: PagePosition, now: u64) -> BeaconTarget {
    BeaconTarget {
        page_1based: pos.page_1based,
        x_pt: pos.x_pt,
        y_pt: pos.y_pt,
        width_pt: 0.,
        height_pt: 0.,
        started_at_ms: now,
    }
}

fn position(mark: BeaconTarget) -> PagePosition {
    PagePosition {
        page_1based: mark.page_1based,
        x_pt: mark.x_pt,
        y_pt: mark.y_pt,
    }
}

impl Navigation {
    fn set_beacon(&mut self, mark: Option<BeaconTarget>) {
        self.beacon = mark;
        self.probe = Default::default();
        self.beacon_started = false;
    }

    pub fn cancel_navigation(&mut self) {
        self.pending = None;
        self.automatic = false;
        self.motion = None;
        self.set_beacon(None);
        self.target = None;
    }

    pub fn cancel_follow(&mut self) {
        if matches!(self.pending, Some((_, Destination::Follow(_)))) {
            self.pending = None;
        }
        if self.automatic {
            self.motion = None;
            self.set_beacon(None);
            self.target = None;
            self.automatic = false;
        }
    }

    pub fn set_sync(&mut self, sync: SyncLockState) {
        if sync != SyncLockState::Following {
            self.cancel_follow();
        }
        self.sync = sync;
    }

    pub fn follow(
        &mut self,
        id: BuildId,
        target: Option<BeaconTarget>,
        builds: &Publications,
        displayed: Option<BuildId>,
        now: u64,
    ) {
        let Some(mark) = target else {
            self.cancel_follow();
            return;
        };
        if self.sync == SyncLockState::Following && builds.current(id) {
            self.request(Destination::Follow(mark), builds, displayed, now);
        }
    }

    pub fn request(
        &mut self,
        destination: Destination,
        builds: &Publications,
        displayed: Option<BuildId>,
        now: u64,
    ) {
        self.request_document(
            destination,
            builds.success.map(|id| (id, builds.current(id))),
            displayed,
            now,
            false,
        );
    }

    pub fn request_overlay(
        &mut self,
        destination: Destination,
        id: BuildId,
        displayed: Option<BuildId>,
        now: u64,
    ) {
        self.request_document(destination, Some((id, true)), displayed, now, true);
    }

    fn request_document(
        &mut self,
        destination: Destination,
        document: Option<(BuildId, bool)>,
        displayed: Option<BuildId>,
        now: u64,
        overlay: bool,
    ) {
        if let Destination::Fit { whole_page } = destination {
            self.zoom_mode = ZoomMode::fit(whole_page);
        }
        let Some((id, current)) = document else {
            return;
        };
        if self.scrubbing() {
            return;
        }
        self.pending = None;
        if displayed == Some(id) && self.view.width > 0. && self.view.height > 0. {
            // Manual page navigation remains available on the last successful
            // layout during a build failure. Never queue against that layout.
            self.apply(destination, now, current && !overlay);
        } else if current {
            self.pending = Some((id, destination));
        }
    }

    pub fn apply_pending_overlay(&mut self, id: BuildId, displayed: Option<BuildId>, now: u64) {
        if let Some((pending_id, destination)) = self.pending.take()
            && pending_id == id
        {
            self.request_overlay(destination, id, displayed, now);
        }
    }

    pub fn apply_pending(&mut self, builds: &Publications, displayed: Option<BuildId>, now: u64) {
        let Some((id, destination)) = self.pending.take() else {
            return;
        };
        if !builds.current(id)
            || matches!(destination, Destination::Follow(_))
                && self.sync != SyncLockState::Following
        {
            return;
        }
        self.request(destination, builds, displayed, now);
    }

    fn apply(&mut self, destination: Destination, now: u64, current: bool) {
        match destination {
            Destination::Jump(pos) => {
                // Page navigation keeps the page-top landing, even on a
                // retained layout. Only current mappings may highlight it.
                self.jump(pos, None, now);
                if current {
                    self.mark_point(pos, now);
                }
            }
            Destination::Follow(_) if !current => {}
            Destination::Beacon(mark) => self.show_beacon(mark, now),
            Destination::Follow(mark) => self.navigate(position(mark), None, now, true),
            Destination::Fit { whole_page } => {
                let page = self.current().unwrap_or(1);
                let v = self.view;
                let zoom = self.layout.fit_zoom(v, page, whole_page);
                self.zoom(zoom, v.width / 2., v.height / 2.);
                self.zoom_mode = ZoomMode::fit(whole_page);
                self.view.scroll_x = (self.layout.extent(self.view).0 - v.width).max(0.) / 2.;
                if whole_page {
                    self.jump(
                        PagePosition {
                            page_1based: page,
                            x_pt: 0.,
                            y_pt: 0.,
                        },
                        None,
                        now,
                    );
                }
            }
        }
    }

    pub fn invalidate(&mut self) {
        self.epoch.0 = self.epoch.0.wrapping_add(1);
    }

    pub fn current(&self) -> Option<u32> {
        let page = self.layout.current_page(self.view)?;
        if self.view.mode == PreviewViewMode::TwoPageSpread
            && let Some(focused) = self.focus
            && (focused - 1) / 2 == (page - 1) / 2
        {
            return Some(focused);
        }
        Some(page)
    }

    pub fn center_anchor(&self) -> Option<Anchor> {
        let view = self.view;
        let r = self.layout.rect(self.current()? as usize - 1, view)?;
        // The spread's center is often in the gutter. Sample just inside the
        // focused sheet on both axes, including short right-hand pages where
        // the reading line can fall below the bottom edge. Rects are half open.
        let inside = |center: f64, start: f64, len: f64| {
            let inset = (len / 2.).min(0.5);
            (center - start).clamp(inset, len - inset) + start
        };
        self.layout.anchor(
            view,
            inside(view.width / 2., r.x, r.width),
            inside(view.height / 2., r.y, r.height),
        )
    }

    pub fn effective_mode(&self, width: f64) -> PreviewViewMode {
        if width >= 864. {
            self.mode
        } else {
            PreviewViewMode::SingleContinuous
        }
    }

    pub fn resize(&mut self, width: f64, height: f64, scale: f64) -> bool {
        let mut view = self.view;
        view.width = width;
        view.height = height;
        view.mode = self.effective_mode(width);
        if view == self.view && scale == self.scale {
            return false;
        }
        self.motion = None;
        self.velocity = 0.;
        self.scale = scale;
        if self.zoom_mode != ZoomMode::Fixed {
            let whole = self.zoom_mode == ZoomMode::FitPage;
            view.zoom = self
                .layout
                .fit_zoom(view, self.current().unwrap_or(1), whole);
        }
        self.view = if let Some(anchor) = self.center_anchor() {
            self.layout.restore(view, anchor, None, None)
        } else {
            view.scroll_x = (self.layout.extent(view).0 - width).max(0.) / 2.;
            self.layout.clamp(view)
        };
        self.reconcile_geometry();
        self.invalidate();
        true
    }

    fn reconcile_geometry(&mut self) {
        let (width, content) = self.layout.extent(self.view);
        if self.zoom_mode != ZoomMode::Fixed {
            self.view.scroll_x = (width - self.view.width).max(0.) / 2.;
        }
        if let Some(scrub) = &self.scrub {
            let offset = scrub.offset(self.view.height, self.view.scroll_y, content);
            self.view.scroll_y = offset.unwrap_or(0.);
            if offset.is_none() {
                self.release();
            }
        }
    }

    pub fn thumb(&self) -> Option<ScrollbarThumb> {
        let thumb = ScrollbarThumb::layout(
            self.view.height as f32,
            self.view.scroll_y,
            self.layout.extent(self.view).1,
        );
        (thumb.height > 0.).then_some(thumb)
    }
    pub fn scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    pub fn begin_scrub(&mut self, y: f64, now: u64) {
        if let Some(thumb) = self.thumb().filter(|t| t.travel > 0.) {
            self.scrub = Some(Scrub::new(thumb, y as f32));
            self.drag(y, now);
        }
    }

    pub fn drag(&mut self, y: f64, now: u64) {
        if let Some(scrub) = &mut self.scrub {
            scrub.y = y as f32;
            let offset = scrub.offset(
                self.view.height,
                self.view.scroll_y,
                self.layout.extent(self.view).1,
            );
            self.scroll_to(self.view.scroll_x, offset.unwrap_or(0.), now);
            if offset.is_none() {
                self.release();
            }
        }
    }

    pub fn release(&mut self) {
        if self.scrub.take().is_some() {
            self.target = self.current();
            self.velocity = 0.;
            self.invalidate();
        }
    }

    pub fn scroll(&mut self, dx: f64, dy: f64, now: u64) {
        self.scroll_to(self.view.scroll_x + dx, self.view.scroll_y + dy, now);
    }

    fn scroll_to(&mut self, scroll_x: f64, scroll_y: f64, now: u64) {
        let dy = scroll_y - self.view.scroll_y;
        if self.sync == SyncLockState::Following {
            self.sync = SyncLockState::PausedByScroll;
        }
        self.cancel_navigation();
        self.focus = None;
        let elapsed = now
            .saturating_sub(self.scrolled.unwrap_or(now))
            .clamp(8, 100);
        self.velocity = dy / self.view.height.max(1.) * 1000. / elapsed as f64;
        self.scrolled = Some(now);
        self.view = self.layout.clamp(Viewport {
            scroll_x,
            scroll_y,
            ..self.view
        });
        self.invalidate();
    }

    pub fn zoom(&mut self, value: f64, x: f64, y: f64) {
        if self.scrubbing() || !value.is_finite() || value <= 0. {
            return;
        }
        self.motion = None;

        self.zoom_mode = ZoomMode::Fixed;
        self.view = self
            .layout
            .clamp(self.layout.zoom_at(self.view, value.clamp(0.01, 64.), x, y));
        self.velocity = 0.;
        self.invalidate();
    }

    pub fn jump(&mut self, pos: PagePosition, mark: Option<BeaconTarget>, now: u64) {
        self.navigate(pos, mark, now, false);
    }

    fn navigate(
        &mut self,
        pos: PagePosition,
        mark: Option<BeaconTarget>,
        now: u64,
        automatic: bool,
    ) {
        if self.scrubbing() || !pos.x_pt.is_finite() || !pos.y_pt.is_finite() {
            return;
        }
        let v = self.view;
        let Some((x, y)) = self.layout.point(v, pos) else {
            return;
        };
        self.focus = Some(pos.page_1based);
        self.target = self.focus;
        // A follow uses the same centered landing as an explicit jump,
        // but never starts a highlight or a text-line probe.
        self.set_beacon(mark);
        self.automatic = automatic;
        self.motion = None;
        self.velocity = 0.;
        self.invalidate();
        if automatic
            && (0.25 * v.height..=0.75 * v.height).contains(&y)
            && (0.0..v.width).contains(&x)
        {
            return;
        }
        let centered = automatic || mark.is_some();
        let left = if (0.0..v.width).contains(&x) {
            x
        } else if pos.x_pt == 0. && !centered {
            24.
        } else {
            v.width / 2.
        };
        let top = if centered { v.height / 2. } else { 24. };
        let to = self.layout.clamp(self.layout.place(v, pos, left, top));
        let distance = (v.scroll_y - to.scroll_y).hypot(v.scroll_x - to.scroll_x);
        if self.reduced || distance < 1. || (distance > v.height && !centered) {
            self.view = to;
        } else {
            // Skip distant intermediate pages. Animate the landing in a
            // bounded area so only target-page rasters need prioritization.
            if distance > v.height {
                let fraction = v.height * 0.22 / distance;
                self.view.scroll_y = to.scroll_y + (v.scroll_y - to.scroll_y) * fraction;
                self.view.scroll_x = to.scroll_x + (v.scroll_x - to.scroll_x) * fraction;
            }
            self.motion = Some(Motion {
                from: self.view,
                to,
                start: now,
            });
        }
    }

    /// Highlight an already positioned point without moving the viewport,
    /// advancing its epoch or initiating another source lookup.
    pub fn mark_point(&mut self, pos: PagePosition, now: u64) {
        if !self.scrubbing()
            && pos.x_pt.is_finite()
            && pos.y_pt.is_finite()
            && self.layout.point(self.view, pos).is_some()
        {
            self.set_beacon(Some(point_target(pos, now)));
        }
    }

    pub fn show_beacon(&mut self, mut mark: BeaconTarget, now: u64) {
        if !mark.width_pt.is_finite() || !mark.height_pt.is_finite() {
            return;
        }
        mark.started_at_ms = now;
        self.jump(position(mark), Some(mark), now);
    }

    /// A first raster can arrive substantially later than the hit or layout.
    /// Start the fade once, on the first frame showing the matched page.
    pub fn begin_beacon(&mut self, now: u64) -> bool {
        if !self.beacon_started
            && let Some(mark) = &mut self.beacon
        {
            self.beacon_started = true;
            mark.started_at_ms = now;
            return true;
        }
        false
    }

    pub fn beacon_alpha(&self, now: u64) -> f32 {
        let Some(b) = self.beacon else {
            return 0.;
        };
        let age = now.saturating_sub(b.started_at_ms);
        if age >= BEACON_MS {
            return 0.;
        }
        if self.reduced {
            return 1.;
        }
        1. - age as f32 / BEACON_MS as f32
    }

    pub fn tick(&mut self, now: u64) -> bool {
        if let Some(m) = &self.motion {
            let t = (now.saturating_sub(m.start) as f64 / 160.).min(1.);
            let smooth = t * t * (3. - 2. * t);
            self.view.scroll_y = m.from.scroll_y + (m.to.scroll_y - m.from.scroll_y) * smooth;
            self.view.scroll_x = m.from.scroll_x + (m.to.scroll_x - m.from.scroll_x) * smooth;
            if t == 1. {
                self.motion = None;
            }
            self.invalidate();
        }
        if self.beacon_started && self.beacon_alpha(now) <= 0. {
            self.set_beacon(None);
            self.automatic = false;
        }
        if self.velocity != 0. && self.scrolled.is_some_and(|t| now.saturating_sub(t) >= 100) {
            // The engine handles its own prefetch cooldown. Do not invalidate
            // an in-flight source click when no geometry has changed.
            self.velocity = 0.;
        }
        self.motion.is_some() || !self.reduced && self.beacon.is_some() && self.beacon_started
    }

    /// Fixed holds do not need a redraw every refresh. Use one wake for the
    /// next transition. Active fades and motion use animation frames instead.
    pub fn next_wake(&self, now: u64) -> Option<u64> {
        let velocity = self
            .scrolled
            .filter(|_| self.velocity != 0. && !self.scrubbing())
            .map(|start| start + 100);
        let pulse = self
            .beacon
            .filter(|_| self.beacon_started && self.reduced)
            .map(|mark| mark.started_at_ms.saturating_add(BEACON_MS));
        [velocity, pulse]
            .into_iter()
            .flatten()
            .filter(|&t| t > now)
            .min()
    }

    pub fn replace(
        &mut self,
        layout: LayoutIndex,
        source: Option<PagePosition>,
        nearest: Option<u32>,
    ) {
        let anchor = self.center_anchor();
        self.replace_anchored(layout, source, nearest, anchor);
    }

    pub fn replace_anchored(
        &mut self,
        layout: LayoutIndex,
        source: Option<PagePosition>,
        nearest: Option<u32>,
        anchor: Option<Anchor>,
    ) {
        self.layout = layout;
        if self.zoom_mode != ZoomMode::Fixed {
            let whole = self.zoom_mode == ZoomMode::FitPage;
            self.view.zoom =
                self.layout
                    .fit_zoom(self.view, anchor.map_or(1, |a| a.page_1based), whole);
        }
        self.view = if let Some(anchor) = anchor {
            self.layout.restore(self.view, anchor, source, nearest)
        } else {
            self.view.scroll_y = 0.;
            self.view.scroll_x = (self.layout.extent(self.view).0 - self.view.width).max(0.) / 2.;
            self.layout.clamp(self.view)
        };
        self.reconcile_geometry();
        self.motion = None;
        self.set_beacon(None);
        self.automatic = false;
        self.focus = None;
        self.invalidate();
    }
}
