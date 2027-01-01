use super::{visual::VisualDiff, visual_layout::BandHit, *};
use gpui::{
    AnyElement, BoxShadow, ClickEvent, Font, Point, Role, black, div, point, prelude::*, px, rgb,
    size, transparent_black,
};
use smallvec::SmallVec;
use std::cell::{Cell, RefCell};
use typeditor_core::diff::{BandHunkLink, PageBand};
use typeditor_theme::{
    contracts::{POPOVER_RADIUS, ROW_INSET, ROW_RADIUS, SCROLLBAR_TRACK_WIDTH, ThemeMode},
    tokens::{FOCUS_CLEARANCE, METRICS, focus_ring_shadow},
};

const BORDER: f32 = 1.;
const BAR_PADDING: f32 = ROW_INSET - BORDER;
const BUTTON_SIZE: f32 = 24.;
const BUTTON_GAP: f32 = 2.;
const BAR_HEIGHT: f32 = BUTTON_SIZE + 2. * (BORDER + BAR_PADDING);
const TEXT_SIZE: f32 = 12.;
const ACTIONS: [(BandReviewAction, TextKey, &str); 3] = [
    (BandReviewAction::Keep, TextKey::AiKeep, "preview-band-keep"),
    (
        BandReviewAction::Revert,
        TextKey::AiRevert,
        "preview-band-revert",
    ),
    (
        BandReviewAction::Comment,
        TextKey::AiComment,
        "preview-band-comment",
    ),
];

struct Labels {
    font: Font,
    scale: f32,
    buttons: [(SharedString, Pixels); ACTIONS.len()],
}

#[derive(Default)]
pub(super) struct ReviewState {
    pub hits: SmallVec<[BandHit; 4]>,
    epoch: Option<ViewEpoch>,
    hovered: Option<BandHit>,
    selected: Option<BandHit>,
    drawn_bar: Cell<Option<Bounds<Pixels>>>,
    labels: RefCell<Option<Labels>>,
}

fn band_geometry(hit: BandHit) -> (usize, usize, Bounds<Pixels>) {
    (hit.row, hit.band, hit.bounds)
}

impl ReviewState {
    /// Return whether the floating controls need another render after paint.
    pub fn set_hits(&mut self, hits: SmallVec<[BandHit; 4]>, epoch: ViewEpoch) -> bool {
        let before = self.anchor().map(band_geometry);
        self.hovered = self.hovered.filter(|hovered| {
            self.epoch == Some(epoch)
                && hits
                    .iter()
                    .any(|&hit| band_geometry(hit) == band_geometry(*hovered))
        });
        let epoch_changed = self.epoch != Some(epoch);
        self.epoch = Some(epoch);
        self.hits = hits;
        let after = self.anchor().map(band_geometry);
        let changed = before != after || epoch_changed && after.is_some();
        if changed {
            self.drawn_bar.set(None);
        }
        changed
    }

    fn anchor(&self) -> Option<BandHit> {
        self.hovered.or_else(|| {
            let selected = self.selected?;
            // Two columns may expose the same band. Prefer the clicked column.
            self.hits
                .iter()
                .copied()
                .filter(|hit| (hit.row, hit.band) == (selected.row, selected.band))
                .min_by_key(|hit| (hit.bounds.center().x - selected.bounds.center().x).abs())
        })
    }

    fn labels(
        &self,
        tr: &dyn Translator,
        window: &Window,
    ) -> [(SharedString, Pixels); ACTIONS.len()] {
        let style = window.text_style();
        let font = style.font();
        let scale = window.scale_factor();
        let labels = ACTIONS.map(|(_, key, _)| tr.text(key));
        if let Some(cached) = self.labels.borrow().as_ref()
            && cached.font == font
            && cached.scale == scale
            && cached
                .buttons
                .iter()
                .zip(labels)
                .all(|((label, _), text)| &**label == text)
        {
            return cached.buttons.clone();
        }
        let buttons = labels.map(|text| {
            let label = SharedString::new(text);
            let width = window
                .text_system()
                .shape_line(
                    label.clone(),
                    px(TEXT_SIZE),
                    &[style.to_run(label.len())],
                    None,
                )
                .width
                .ceil()
                + px(2. * (ROW_INSET + METRICS.focus_ring_width));
            (label, width.max(px(BUTTON_SIZE)))
        });
        self.labels.replace(Some(Labels {
            font,
            scale,
            buttons: buttons.clone(),
        }));
        buttons
    }
}

fn linked_band(visual: &VisualDiff, hit: BandHit) -> Option<(u64, &[BandHunkLink])> {
    match visual.plan.pages.get(hit.row)?.bands.get(hit.band)? {
        PageBand::Change { band_id, hunks, .. } if !hunks.is_empty() => Some((*band_id, hunks)),
        _ => None,
    }
}

impl PreviewCanvas {
    fn current_review(&self) -> Option<&VisualDiff> {
        let visual = self.visual.as_deref()?;
        (visual.review.epoch == Some(self.nav.epoch) && !self.visual_diff_loading())
            .then_some(visual)
    }

    fn review_well(&self) -> Bounds<Pixels> {
        let paper = self.area.paper;
        let right = (paper.right() - px(SCROLLBAR_TRACK_WIDTH)).max(paper.left());
        Bounds::from_corners(paper.origin, point(right, paper.bottom()))
    }

    fn review_hit(&self, pos: Point<Pixels>) -> Option<BandHit> {
        let visual = self.current_review()?;
        let well = self.review_well();
        if !well.contains(&pos) || pos.x >= well.right() {
            return None;
        }
        visual.review.hits.iter().rev().copied().find(|&hit| {
            !hit.bounds.is_empty()
                && hit.bounds.contains(&pos)
                && linked_band(visual, hit).is_some()
        })
    }

    fn review_bar_bounds(&self, hit: BandHit, width: Pixels) -> Option<Bounds<Pixels>> {
        let well = self.review_well();
        let band = well.intersect(&hit.bounds);
        let inset = px(FOCUS_CLEARANCE);
        let height = px(BAR_HEIGHT);
        let min_left = well.left() + inset;
        let max_right = well.right() - inset;
        let min_top = well
            .top()
            .max(self.area.body.top() + px(self.session.bar.review_banner_bottom()))
            + inset;
        let max_top = well.bottom() - inset - height;
        if band.is_empty() || max_right - min_left < width || min_top > max_top {
            return None;
        }
        let left = (band.right() - inset - width).clamp(min_left, max_right - width);
        // A thin or clipped band still gets three full-size hit targets.
        let top = (band.top() + inset).clamp(min_top, max_top);
        Some(Bounds::new(point(left, top), size(width, height)))
    }

    pub(super) fn review_hover(&mut self, pos: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let Some(visual) = self.current_review() else {
            return;
        };
        let bar = visual.review.drawn_bar.get();
        if let (Some(pos), Some(bar)) = (pos, bar)
            && bar.contains(&pos)
        {
            return;
        }
        let hovered = pos.and_then(|pos| self.review_hit(pos));
        if hovered.is_none()
            && let (Some(pos), Some(hit), Some(bar)) = (pos, visual.review.hovered, bar)
        {
            // Bridge the gap left by the inset or well clipping. Another
            // linked band under the pointer takes precedence over this gap.
            let reach = Bounds::from_corners(
                point(
                    bar.left().min(hit.bounds.left()),
                    bar.top().min(hit.bounds.bottom()),
                ),
                point(
                    bar.right().max(hit.bounds.right()),
                    bar.bottom().max(hit.bounds.top()),
                ),
            );
            let in_vertical_gap = pos.y < bar.top() && pos.y >= hit.bounds.bottom()
                || pos.y >= bar.bottom() && pos.y < hit.bounds.top();
            if in_vertical_gap && reach.contains(&pos) && self.review_well().contains(&pos) {
                return;
            }
        }
        if let Some(visual) = &mut self.visual
            && visual.review.hovered.map(band_geometry) != hovered.map(band_geometry)
        {
            visual.review.hovered = hovered;
            cx.notify();
        }
    }

    pub(super) fn review_click(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(visual) = self.current_review() else {
            return false;
        };
        if visual
            .review
            .drawn_bar
            .get()
            .is_some_and(|bar| bar.contains(&pos))
        {
            return true;
        }
        let Some(hit) = self.review_hit(pos) else {
            return false;
        };
        let Some(first) = linked_band(visual, hit).and_then(|(_, hunks)| hunks.first()) else {
            return false;
        };
        let event = CanvasEvent::JumpToBandHunk {
            path: first.path.clone(),
            byte_offset: first.line_hint_utf8,
        };
        if let Some(visual) = &mut self.visual {
            visual.review.hovered = Some(hit);
            visual.review.selected = Some(hit);
        }
        cx.emit(event);
        cx.notify();
        true
    }

    pub(super) fn review_bar(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let visual = self.visual.as_deref()?;
        visual.review.drawn_bar.set(None);
        let visual = self.current_review()?;
        let hit = visual.review.anchor()?;
        let (band_id, _) = linked_band(visual, hit)?;
        let labels = visual.review.labels(self.tr.as_ref(), window);
        let width = labels.iter().map(|(_, width)| *width).sum::<Pixels>()
            + px(2. * (BORDER + BAR_PADDING) + (ACTIONS.len() - 1) as f32 * BUTTON_GAP);
        let bounds = self.review_bar_bounds(hit, width)?;
        visual.review.drawn_bar.set(Some(bounds));
        let serial = visual.serial;
        let epoch = self.nav.epoch;
        let origin = bounds.origin - self.area.body.origin;
        let hover = Theme::new(self.mode).hover_surface(self.surfaces.popup_bg);
        let mode = self.mode;
        let buttons = ACTIONS
            .into_iter()
            .zip(labels)
            .map(|((action, _, id), (label, width))| {
                div()
                    .id((id, band_id))
                    .debug_selector(move || id.into())
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .cursor_pointer()
                    .w(width)
                    .flex_none()
                    .h(px(BUTTON_SIZE))
                    .rounded(px(ROW_RADIUS))
                    .border(px(METRICS.focus_ring_width))
                    .border_color(transparent_black())
                    .focus_visible(move |style| {
                        // Keep the halo inside its button across the narrow inter-button gap.
                        style
                            .border_color(rgb(mode.surfaces().focus))
                            .shadow(vec![focus_ring_shadow(mode).inset()])
                    })
                    .px(px(ROW_INSET))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |style| style.bg(rgb(hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(visual) = this.current_review()
                            && visual.serial == serial
                            && this.nav.epoch == epoch
                            && visual.review.anchor().map(band_geometry) == Some(band_geometry(hit))
                            && event
                                .mouse_position()
                                .is_none_or(|pos| bounds.contains(&pos))
                            && let Some((current_id, hunks)) = linked_band(visual, hit)
                            && current_id == band_id
                        {
                            cx.emit(CanvasEvent::ReviewBandAction {
                                band_id,
                                hunks: hunks.to_vec(),
                                action,
                            });
                        }
                    }))
            });
        Some(
            div()
                .id(("preview-band-review", serial))
                .debug_selector(|| "preview-band-review".into())
                .absolute()
                .top(origin.y)
                .left(origin.x)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .flex()
                .gap(px(BUTTON_GAP))
                .p(px(BAR_PADDING))
                .rounded(px(POPOVER_RADIUS))
                .border(px(BORDER))
                .border_color(rgb(self.ui.border_strong))
                .bg(rgb(self.surfaces.popup_bg))
                .shadow(vec![
                    BoxShadow::new(
                        px(0.),
                        px(2.),
                        black().opacity(if mode == ThemeMode::Dark { 0.20 } else { 0.10 }),
                    )
                    .blur_radius(px(8.)),
                ])
                .text_size(px(TEXT_SIZE))
                .line_height(px(16.))
                .text_color(rgb(self.ui.text_primary))
                .on_click(|_, _, cx| cx.stop_propagation())
                .children(buttons)
                .into_any_element(),
        )
    }
}
