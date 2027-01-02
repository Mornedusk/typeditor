use super::*;
use card::CardLines;
use model::{DragKey, DragScope, Filter, Projection, Slide, displacement};
use std::ops::Range;
use typeditor_theme::contracts::PANE_PADDING_X;

mod card;
mod model;
#[cfg(test)]
mod tests;
mod toolbar;

const CARD_CONTROL: f32 = 26.;
const TOOLBAR_CONTROL: f32 = 28.;
const CARD_PAD_X: f32 = 12.;
const CARD_PAD_Y: f32 = 10.;
const CARD_BORDER: f32 = 1.;
const CARD_GAP: f32 = 8.;
const BADGE_INSET_TOP: f32 = 4.;
const TITLE_LINE: f32 = 21.;
const METADATA_LINE: f32 = 20.;

#[derive(Clone, Copy)]
enum Control {
    Card,
    Delete,
    Toolbar,
}

struct Drag {
    key: DragKey,
    grab_y: Pixels,
    pointer_y: Pixels,
    target: Option<usize>,
}

pub(super) struct Cards {
    search: Entity<InputState>,
    _search_events: Subscription,
    _activation: Subscription,
    filter: Filter,
    sort: BibSort,
    fields: BibFields,
    defaults: (BibSort, BibFields),
    projection: Projection,
    metadata_lines: usize,
    scroll: UniformListScrollHandle,
    drag: Option<Drag>,
    slides: HashMap<usize, Slide>,
}

impl Cards {
    pub(super) fn new(
        settings: &Settings,
        w: &mut Window,
        cx: &mut Context<BibManagerView>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(w, cx).placeholder(settings.bundle().text(K::BibSearch).to_owned())
        });
        let events = cx.subscribe_in(&search, w, |view, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                view.list.filter.query = input.read(cx).value();
                view.reset_card_projection(cx);
            }
        });
        let activation = cx.observe_window_activation(w, |view, w, cx| {
            if !w.is_window_active() && view.list.drag.take().is_some() {
                cx.notify();
            }
        });
        Self {
            search,
            _search_events: events,
            _activation: activation,
            filter: Filter::default(),
            sort: settings.bib_sort,
            fields: settings.bib_fields,
            defaults: (settings.bib_sort, settings.bib_fields),
            projection: Projection::default(),
            metadata_lines: 0,
            scroll: UniformListScrollHandle::new(),
            drag: None,
            slides: HashMap::new(),
        }
    }

    fn reorder_enabled(&self) -> bool {
        self.sort == BibSort::Source && !self.filter.active()
    }

    fn row_height(&self) -> f32 {
        let body_lines = 1. + self.metadata_lines as f32;
        CARD_CONTROL
            + BADGE_INSET_TOP
            + body_lines * METADATA_LINE
            + 2. * (CARD_PAD_Y + CARD_BORDER)
            + CARD_GAP
    }

    fn fit_metadata(&mut self, entries: &[BibEntry]) {
        self.metadata_lines = self
            .projection
            .indices
            .iter()
            .map(|&index| CardLines::for_entry(&entries[index], self.fields).len())
            .max()
            .unwrap_or_default();
    }

    fn slot_at(&self, p: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<usize> {
        if !bounds.contains(&p) {
            return None;
        }
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        let y = f32::from(p.y - bounds.top() - offset);
        (y >= 0.).then_some((y / self.row_height()) as usize)
    }

    fn advance(&mut self, now: Instant, reduced: bool) -> bool {
        let height = self.row_height();
        let scroll = self.scroll.0.borrow();
        let first = (f32::from(-scroll.base_handle.offset().y).max(0.) / height) as usize;
        let visible = (f32::from(scroll.base_handle.bounds().size.height) / height).ceil() as usize;
        let range = first..(first + visible + 1).min(self.projection.indices.len());
        drop(scroll);

        let destination = self
            .drag
            .as_ref()
            .and_then(|drag| drag.target.map(|to| (drag.key.slot, to)));
        let mut moving = false;
        self.slides.retain(|slot, _| range.contains(slot));
        for slot in range {
            let target = destination.map_or(0., |(from, to)| displacement(slot, from, to));
            if target != 0. || self.slides.contains_key(&slot) {
                moving |= self
                    .slides
                    .entry(slot)
                    .or_default()
                    .sample(now, reduced, target);
            }
        }
        self.slides.retain(|slot, slide| {
            slide.value() != 0.
                || destination.is_some_and(|(from, to)| displacement(*slot, from, to) != 0.)
        });
        moving
    }
}

impl BibManagerView {
    pub(super) fn refresh_cards(&mut self, cx: &mut Context<Self>) {
        let projection = Projection::build(
            &self.doc.entries,
            &self.pinned,
            &self.counts,
            &self.list.filter,
            self.list.sort,
        );
        let preserve_drag = self.list.drag.as_ref().is_some_and(|drag| {
            drag.key.scope.stamp == self.stamp()
                && self.list.reorder_enabled()
                && self.list.projection == projection
        });
        self.list.projection = projection;
        self.list.fit_metadata(&self.doc.entries);
        if !preserve_drag {
            self.list.drag = None;
            self.list.slides.clear();
        }
        cx.notify();
    }

    fn reset_card_projection(&mut self, cx: &mut Context<Self>) {
        self.list
            .scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
        self.refresh_cards(cx);
    }

    pub(super) fn update_card_settings(
        &mut self,
        settings: &Settings,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = settings.bundle().text(K::BibSearch).to_owned();
        self.list
            .search
            .update(cx, |input, cx| input.set_placeholder(placeholder, w, cx));
        let (sort, fields) = self.list.defaults;
        self.list.defaults = (settings.bib_sort, settings.bib_fields);
        if fields != settings.bib_fields {
            self.list.fields = settings.bib_fields;
            self.list.fit_metadata(&self.doc.entries);
            self.list.drag = None;
            self.list.slides.clear();
        }
        if sort != settings.bib_sort {
            self.list.sort = settings.bib_sort;
            self.reset_card_projection(cx);
        } else {
            cx.notify();
        }
    }

    fn card_scope(&self, cx: &Context<Self>) -> DragScope {
        DragScope {
            owner: cx.entity_id(),
            stamp: self.stamp(),
        }
    }

    fn start_card_drag(
        &mut self,
        key: DragKey,
        grip_offset: Pixels,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.list.reorder_enabled() && key.scope == self.card_scope(cx) && self.is_current(cx) {
            let top = self.list.scroll.0.borrow().base_handle.bounds().top();
            self.list.drag = Some(Drag {
                key,
                grab_y: grip_offset + px(CARD_PAD_Y + CARD_BORDER),
                pointer_y: w.mouse_position().y - top,
                target: Some(key.slot),
            });
            cx.notify();
        }
    }

    fn move_card_drag(
        &mut self,
        event: &DragMoveEvent<DragKey>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.list.drag.is_none() {
            return;
        }
        let key = *event.drag(cx);
        let p = event.event.position;
        let target = key.target(
            self.card_scope(cx),
            self.list.reorder_enabled() && self.is_current(cx),
            &self.list.projection,
            self.list.slot_at(p, event.bounds),
        );
        if let Some(drag) = &mut self.list.drag {
            let pointer_y = p.y - event.bounds.top();
            if drag.target != target.map(|(slot, _)| slot) || drag.pointer_y != pointer_y {
                drag.target = target.map(|(slot, _)| slot);
                drag.pointer_y = pointer_y;
                cx.notify();
            }
        }
    }

    fn drop_card(&mut self, key: &DragKey, w: &mut Window, cx: &mut Context<Self>) {
        if self.list.drag.take().is_none() {
            return;
        }
        let bounds = self.list.scroll.0.borrow().base_handle.bounds();
        let reorder = key.reorder(
            self.card_scope(cx),
            self.list.reorder_enabled() && self.is_current(cx),
            &self.list.projection,
            self.list.slot_at(w.mouse_position(), bounds),
        );
        if let Some((from, to)) = reorder {
            self.reorder(from, to, w, cx);
        }
        cx.notify();
    }

    fn card_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let height = self.list.row_height();
        range
            .map(|slot| {
                let mut row = div().relative().w_full().h(px(height));
                let hidden = self
                    .list
                    .drag
                    .as_ref()
                    .is_some_and(|drag| drag.target.is_some() && drag.key.slot == slot);
                if !hidden {
                    let offset = self.list.slides.get(&slot).map_or(0., Slide::value);
                    row = row.child(self.card_at(slot, px(offset * height), false, cx));
                }
                row
            })
            .collect()
    }

    pub(super) fn render_cards(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.list.drag.is_some() && !cx.has_active_drag() {
            self.list.drag = None;
        }
        if (self.list.drag.is_some() || !self.list.slides.is_empty())
            && self.list.advance(Instant::now(), self.reduce)
        {
            w.request_animation_frame();
        }

        let len = self.list.projection.indices.len();
        let lifted = self.list.drag.as_ref().and_then(|drag| {
            drag.target.map(|_| {
                surface::interactive(
                    self.card_at(drag.key.slot, drag.pointer_y - drag.grab_y, true, cx),
                    false,
                )
            })
        });
        let viewport = div()
            .id("bib-card-viewport")
            .debug_selector(|| "bib-card-viewport".into())
            .relative()
            .size_full()
            .overflow_hidden()
            .on_drag_move(cx.listener(Self::move_card_drag))
            .on_drop(cx.listener(Self::drop_card))
            .on_mouse_exit(cx.listener(|s, _, _, cx| {
                if let Some(drag) = &mut s.list.drag {
                    drag.target = None;
                    cx.notify();
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    if s.list.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(
                uniform_list("bib-card-list", len, cx.processor(Self::card_rows))
                    .track_scroll(&self.list.scroll)
                    .size_full(),
            )
            .children(lifted);
        div()
            .flex()
            .flex_col()
            .size_full()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap(px(CARD_GAP))
            .child(self.card_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(len == 0, |d| {
                        if self.is_current(cx)
                            && self.doc.entries.is_empty()
                            && !self.doc.diagnostics.is_empty()
                        {
                            d.child(self.parse_failure(cx))
                        } else {
                            d.debug_selector(|| "bib-no-entries".into())
                                .px(px(PANE_PADDING_X))
                                .py(px(TOOLBAR_CONTROL))
                                .text_size(px(METRICS.ui_font_size))
                                .text_color(rgb(self.theme.ui().text_secondary))
                                .child(self.t(K::BibNoEntries))
                        }
                    })
                    .when(len != 0, |d| d.child(viewport)),
            )
            .into_any_element()
    }
}
