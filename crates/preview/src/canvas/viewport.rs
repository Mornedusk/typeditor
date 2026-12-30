use super::*;
use crate::{
    contracts::{RenderDemand, TileRect},
    layout::dpi_bucket,
};
use gpui::{
    BoxShadow, ClickEvent, ContentMask, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, Point, ScrollEvent, Style, WeakEntity, div, fill, outline, point, prelude::*, px,
    quad, relative, rgb, size,
};
use images::Drawn;
use smallvec::SmallVec;
use std::time::Duration;

use typeditor_theme::{
    contracts::{ISLAND_GAP, MotionKind, ROW_RADIUS, SCROLLBAR_TRACK_WIDTH as TRACK},
    tokens::scrollbar::paint_vertical_scrollbar,
};

/// Snap shared edges in window space before subtracting them. The chrome
/// keeps the full width even when the paper and thumbnail column resize.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct PaneBounds {
    pub body: Bounds<Pixels>,
    pub paper: Bounds<Pixels>,
    pub strip: Bounds<Pixels>,
}
impl PaneBounds {
    fn new(body: Bounds<Pixels>, strip_width: f32, scale: f32) -> Self {
        let snap = |p: Pixels| px((f32::from(p) * scale).round() / scale);
        let split = body.left() + px(strip_width).min(body.size.width);
        let strip = Bounds::from_corners(
            body.origin.map(snap),
            point(snap(split), snap(body.bottom())),
        );
        let left = snap((split + px(ISLAND_GAP)).min(body.right()));
        let top = snap(body.top());
        let right = snap(body.right() - px(ISLAND_GAP)).max(left);
        let bottom = snap(body.bottom() - px(ISLAND_GAP)).max(top);
        let paper = Bounds::from_corners(point(left, top), point(right, bottom));
        Self { body, paper, strip }
    }
    pub fn strip_height(self) -> f64 {
        f64::from(self.strip.size.height)
    }
}

struct PaperViewport(WeakEntity<PreviewCanvas>);

/// One layout node, independent of document length. Mouse capture here lets
/// the scrubber continue tracking outside the pane until the button comes up.
impl Element for PaperViewport {
    type RequestLayoutState = ();
    type PrepaintState = gpui::HitboxId;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let paper = self
            .0
            .update(cx, |canvas, _| {
                canvas.redraw |= canvas.resize_pane(bounds, window.scale_factor());
                canvas.area.paper
            })
            .unwrap_or_default();
        let track = Bounds::new(
            point(paper.right() - px(TRACK), paper.top()),
            size(px(TRACK), paper.size.height),
        );
        window.insert_hitbox(track, gpui::HitboxBehavior::Normal).id
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        track: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let track = *track;
        let hovered = track.is_hovered(window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let _ = self
                .0
                .update(cx, |canvas, cx| canvas.paint(hovered, window, cx));
        });
        let view = self.0.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if !phase.capture() {
                return;
            }
            let Some(entity) = view.upgrade() else {
                return;
            };
            if entity.read(cx).nav.scrubbing() {
                entity.update(cx, |this, cx| {
                    let (_, y) = this.local(e.position);
                    this.nav.drag(y, this.now());
                    if e.pressed_button != Some(MouseButton::Left) {
                        this.nav.release();
                    }
                    cx.stop_propagation();
                    cx.notify();
                });
            } else if track.is_hovered(window) != hovered {
                cx.notify(entity.entity_id());
            }
        });
        let view = self.0.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
            if phase.capture()
                && e.button == MouseButton::Left
                && let Some(entity) = view.upgrade()
                && entity.read(cx).nav.scrubbing()
            {
                entity.update(cx, |this, cx| {
                    let (_, y) = this.local(e.position);
                    this.nav.drag(y, this.now());
                    this.nav.release();
                    cx.stop_propagation();
                    cx.notify();
                });
            }
        });
    }
}

fn beacon_bounds(
    mark: BeaconTarget,
    limits: &std::ops::Range<f64>,
    paper: Bounds<Pixels>,
    well: Bounds<Pixels>,
    scale: f64,
    device: f64,
) -> Option<Bounds<Pixels>> {
    let x = f64::from(paper.left());
    let y = f64::from(paper.top());
    let snap = |p: f64| px(((p * device).round() / device) as f32);
    let left = x + mark.x_pt * scale;
    let top = y + mark.y_pt * scale;
    let right = left + mark.width_pt * scale;
    let bottom = top + mark.height_pt * scale;
    let clip = paper.intersect(&well);
    if right <= f64::from(clip.left())
        || left >= f64::from(clip.right())
        || bottom <= f64::from(clip.top())
        || top >= f64::from(clip.bottom())
    {
        return None;
    }
    let band = Bounds::from_corners(
        point(
            snap(left - 3.),
            snap((top - 1.).max(y + limits.start * scale)),
        ),
        point(
            snap(right + 3.),
            snap((bottom + 1.).min(y + limits.end * scale)),
        ),
    )
    .intersect(&clip);
    (!band.is_empty()).then_some(band)
}

fn tile_bounds(paper: Bounds<Pixels>, rect: TileRect, scale: f32) -> Bounds<Pixels> {
    // Translate on the integer grid before converting to logical pixels.
    let origin = |v: Pixels, d: u32| px(((f32::from(v) * scale).round() + d as f32) / scale);
    Bounds::new(
        point(origin(paper.left(), rect.x), origin(paper.top(), rect.y)),
        size(
            px(rect.width as f32 / scale),
            px(rect.height as f32 / scale),
        ),
    )
}

impl PreviewCanvas {
    fn local(&self, point: Point<Pixels>) -> (f64, f64) {
        let p = point - self.area.paper.origin;
        (f64::from(p.x), f64::from(p.y))
    }

    fn pause(&mut self) {
        if self.nav.sync == SyncLockState::Following {
            self.nav.set_sync(SyncLockState::PausedByScroll);
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.nav.scrubbing() {
            return;
        }
        let delta = event.delta.pixel_delta(px(32.));
        let (dx, dy) = (f64::from(delta.x), f64::from(delta.y));
        let now = self.now();
        if self.strip.open && self.area.strip.contains(&event.position) {
            self.strip
                .scroll(-dy, self.total_pages(), self.area.strip_height());
            self.last_demand = None;
        } else if !self.area.paper.contains(&event.position) {
            return;
        } else if event.modifiers.secondary(cx) || event.modifiers.control {
            let (x, y) = self.local(event.position);
            let zoom = self.nav.view.zoom * (dy / 320.).exp();
            self.nav.zoom(zoom, x, y, now);
        } else {
            self.pause();
            if event.shift && dx == 0. {
                self.nav.scroll(-dy, 0., now);
            } else {
                self.nav.scroll(-dx, -dy, now);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.bar.dismiss();
        let (x, y) = self.local(e.position);
        if self.area.paper.contains(&e.position)
            && x >= self.nav.view.width - f64::from(TRACK)
            && self.nav.thumb().is_some()
        {
            self.pause();
            self.nav.begin_scrub(y, self.now());
            cx.stop_propagation();
        }
        cx.notify();
    }

    fn resize_pane(&mut self, bounds: Bounds<Pixels>, scale: f32) -> bool {
        let area = PaneBounds::new(bounds, self.strip.width(), scale);
        let changed = self.area != area;
        if changed {
            self.area = area;
            self.last_demand = None;
        }
        let resized = self.nav.resize(
            f64::from(area.paper.size.width),
            f64::from(area.paper.size.height),
            f64::from(scale),
        );
        if resized {
            self.apply_pending();
        }
        changed || resized
    }

    fn window_origin(&self) -> (f64, f64) {
        (
            f64::from(self.area.paper.left()),
            f64::from(self.area.paper.top()),
        )
    }

    fn issue_demand(&mut self, id: BuildId, bucket: i16, now: u64) {
        if self.last_demand == Some(self.nav.epoch) {
            return;
        }
        let paused = self.nav.scrubbing() || now < self.nav.zoom_until;
        // An empty demand invalidates the old epoch immediately. Do not raster
        // intermediate scrub pages or every transient pinch density.
        if paused && self.last_demand.is_none() {
            return;
        }
        let density = (self.nav.view.scale() * self.nav.scale) as f32;
        let visible = if paused {
            Arc::from([])
        } else {
            self.nav
                .layout
                .visible_in_window(self.nav.view, self.nav.scale, self.window_origin())
        };
        let mut thumbnails = SmallVec::<[u32; 48]>::new();
        if self.strip.open && !paused {
            thumbnails.extend(
                self.strip
                    .rows(self.total_pages(), self.area.strip_height(), true)
                    .map(|i| i + 1),
            );
        }
        self.engine.demand_native(
            RenderDemand {
                build_id: id,
                view_epoch: self.nav.epoch,
                visible,
                target_page: if paused { None } else { self.nav.target.take() },
                bucket,
                velocity: self.nav.velocity,
                paper: self.paper,
            },
            &thumbnails,
            density,
        );
        self.last_demand = (!paused).then_some(self.nav.epoch);
    }

    fn paint(&mut self, hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.now();
        let v = self.nav.view;
        let bucket = dpi_bucket(v.zoom, self.nav.scale);
        let old_flags = (self.images.stale, self.images.low);
        self.images.begin();
        self.engine.begin_frame();
        let well = self.area.paper;
        window.paint_quad(fill(well, rgb(self.ui.bg_canvas)).corner_radii(px(ROW_RADIUS)));
        if !self.area.strip.is_empty() {
            let strip = self.area.strip;
            window.paint_quad(fill(strip, rgb(self.ui.bg_sidebar)));
            let divider = Bounds::new(
                point(strip.right() - px(1.), strip.top()),
                size(px(1.), strip.size.height),
            );
            window.paint_quad(fill(divider, rgb(self.ui.border_subtle)));
        }
        if let Some(id) = self.displayed_build() {
            // Retain only complete pages for publication transitions.
            let visible = self.nav.layout.device_candidates(v);
            self.images.shown.retain(|page, drawn| {
                visible.contains(&(*page as usize - 1)) && drawn.key.is_some()
            });
            if self.strip.open {
                self.strip.track(
                    self.current_page(),
                    self.total_pages(),
                    self.area.strip_height(),
                );
            }
            self.issue_demand(id, bucket, now);
            self.engine.pump();
            if self.last_demand == Some(self.nav.epoch) {
                self.images.promote(&mut self.engine, id, self.nav.epoch);
            }
            window.with_content_mask(
                Some(ContentMask {
                    bounds: self.area.paper,
                }),
                |window| {
                    for i in visible {
                        let page = i as u32 + 1;
                        let previous = self.images.shown.remove(&page);
                        let scale = self.nav.scale;
                        let origin = self.window_origin();
                        let Some(device) = self.nav.layout.device_page(i, v, scale, origin) else {
                            continue;
                        };
                        if device.intersection(v, scale).is_none() {
                            continue;
                        }
                        let paper = Bounds::new(
                            point(
                                px((origin.0 + device.x / scale) as f32),
                                px((origin.1 + device.y / scale) as f32),
                            ),
                            size(
                                px(device.full.width as f32 / scale as f32),
                                px(device.full.height as f32 / scale as f32),
                            ),
                        );
                        self.paint_page(window, id, page, device.full, paper, previous);
                        if self.nav.beacon.is_some_and(|mark| mark.page_1based == page) {
                            self.paint_beacon(window, paper, now, cx);
                        }
                    }
                    if let Some(t) = self.nav.thumb() {
                        paint_vertical_scrollbar(
                            window,
                            self.area.paper,
                            t,
                            self.ui.text_muted,
                            hovered || self.nav.scrubbing(),
                        );
                    }
                },
            );
            // GPUI masks are rectangular. The inside edge of this shell
            // stroke clips zoomed paper and shadows at the rounded corners.
            window.with_content_mask(Some(ContentMask { bounds: well }), |window| {
                let stroke = px(ROW_RADIUS * 0.5);
                window.paint_quad(quad(
                    well.dilate(stroke),
                    px(ROW_RADIUS) + stroke,
                    gpui::transparent_black(),
                    stroke,
                    rgb(self.ui.bg_editor),
                    Default::default(),
                ));
            });
            self.paint_strip(bucket, window, cx);
            if !self.engine.pending() && self.engine.unresolved_native_pages().next().is_some() {
                self.images.low = true;
            }
        } else {
            // Collect cancelled completions even while the project is closed.
            self.engine.pump();
        }
        // Keep the inner hairline above scrolling paper and shadows without
        // changing the snapped viewport used for fit, raster and hit testing.
        window.paint_quad(
            outline(well, rgb(self.ui.border_subtle), Default::default())
                .corner_radii(px(ROW_RADIUS)),
        );
        self.images
            .retire(&mut self.engine, Some(window), cx, images::RETIRE_BATCH);
        self.after_frame(window, cx);
        // Coalesce animation, bounds, beacon and worker wakes in one callback.
        if std::mem::take(&mut self.redraw)
            || self.engine.has_retirements()
            || self.book.is_some() && self.engine.pending()
            || self.images.deferred
            || old_flags != (self.images.stale, self.images.low)
            || self.restore.is_some() && self.engine.indexed()
        {
            window.request_animation_frame();
        }
    }

    fn paint_page(
        &mut self,
        window: &mut Window,
        id: BuildId,
        page: u32,
        full: TileRect,
        bounds: Bounds<Pixels>,
        previous: Option<Drawn>,
    ) {
        let shadow =
            BoxShadow::new(px(0.), px(2.), gpui::black().opacity(0.14)).blur_radius(px(8.));
        window.paint_drop_shadows(bounds, px(2.).into(), &[shadow]);
        let dark = self.paper == PaperColorMode::DarkPaper;
        let paper: Hsla = rgb(if dark {
            self.surfaces.dark_paper_bg
        } else {
            self.ui.bg_paper
        })
        .into();
        window.paint_quad(fill(bounds, paper).corner_radii(px(2.)));
        let Some(sequence) = self.book.as_ref().map(|b| b.snapshot.sequence) else {
            return;
        };
        let scale = window.scale_factor();
        let density = (self.nav.view.scale() * self.nav.scale) as f32;
        // A whole page and a grid use the exact same admission path.
        // Only a completely cold jump may borrow an existing whole image.
        let mut drawn = None;
        for key in self.engine.visible_tiles(page) {
            let target = tile_bounds(bounds, key.tile_rect, scale);
            if self.engine.pin(key) && self.images.paint(key, target, &mut self.engine, window) {
                drawn = Some(Drawn {
                    id,
                    sequence,
                    key: Some(key),
                    density,
                    paper: self.paper,
                });
            }
        }
        if drawn.is_none()
            && let Some(old) = previous
            && (old.id != id || old.sequence != sequence)
            && old.density == density
            && old.paper == self.paper
            && let Some(key) = old.key.filter(|k| k.tile_rect == full)
            && self.engine.pin(key)
            && self.images.paint(
                key,
                tile_bounds(bounds, full, scale),
                &mut self.engine,
                window,
            )
        {
            drawn = Some(old);
        }
        if drawn.is_none()
            && let Some(key) = self.engine.cold_placeholder(page)
            && self.images.paint(key, bounds, &mut self.engine, window)
        {
            // Never promote a borrowed image to retained native coverage.
            drawn = Some(Drawn {
                id,
                sequence,
                key: None,
                density,
                paper: self.paper,
            });
        }
        let stale = self.builds.failure.is_some()
            || self.builds.success != Some(id)
            || self.builds.success_sequence != Some(sequence)
            || drawn.is_some_and(|d| d.id != id || d.sequence != sequence);
        if let Some(d) = drawn {
            self.images.shown.insert(page, d);
        } else {
            // Quiet fixed skeleton, clipped to the true page. No per-page
            // animation or image allocation while crossing an uncached area.
            for (row, width) in [0.43, 0.72, 0.68, 0.70, 0.52].into_iter().enumerate() {
                let line = Bounds::new(
                    bounds.origin
                        + point(
                            bounds.size.width * 0.14,
                            bounds.size.height * (0.12 + row as f32 * 0.04),
                        ),
                    size(
                        bounds.size.width * width,
                        (bounds.size.height * 0.012).min(px(7.)),
                    ),
                );
                window.paint_quad(fill(
                    line,
                    if dark {
                        gpui::white().opacity(0.07)
                    } else {
                        gpui::black().opacity(0.04)
                    },
                ));
            }
        }
        if stale {
            self.images.stale = true;
            window.paint_quad(fill(bounds, gpui::black().opacity(0.06)));
        }
        window.paint_quad(
            outline(bounds, gpui::black().opacity(0.09), Default::default()).corner_radii(px(2.)),
        );
    }

    fn schedule_overlays(&mut self, now: u64, cx: &mut Context<Self>) {
        let progress = self.compile.progress_at(&self.builds);
        self.redraw = self.nav.tick(now) || !self.nav.reduced && progress.is_some_and(|t| t <= now);
        if self.redraw {
            self.wake = None;
            return;
        }
        let until = [
            self.nav.next_wake(now),
            self.notice.map(|(_, until)| until),
            progress,
        ]
        .into_iter()
        .flatten()
        .filter(|&t| t > now)
        .min();
        let Some(until) = until else {
            self.wake = None;
            return;
        };
        self.schedule_wake(now, until, cx);
    }

    fn schedule_wake(&mut self, now: u64, until: u64, cx: &mut Context<Self>) {
        // Input events can extend a hold every frame. Reuse an already
        // scheduled earlier wake instead of replacing a task per event.
        if self
            .wake
            .as_ref()
            .is_some_and(|(t, _)| now < *t && *t <= until)
        {
            return;
        }
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(until - now));
        self.wake = Some((
            until,
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| {
                    this.wake = None;
                    cx.notify();
                });
            }),
        ));
    }

    fn paint_beacon(
        &mut self,
        window: &mut Window,
        paper: Bounds<Pixels>,
        now: u64,
        cx: &mut Context<Self>,
    ) {
        let (Some(b), Some(limits)) = (self.nav.beacon, &self.nav.probe.limits) else {
            return;
        };
        if !self.active_build().is_some_and(|id| {
            self.builds.current(id)
                && self
                    .images
                    .matches(b.page_1based, id, self.builds.success_sequence)
        }) {
            return;
        }
        let Some(band) = beacon_bounds(
            b,
            limits,
            paper,
            self.area.paper,
            self.nav.view.scale(),
            self.nav.scale,
        ) else {
            return;
        };
        if self.nav.begin_beacon(now) {
            if self.nav.reduced {
                if let Some(until) = self.nav.next_wake(now) {
                    self.schedule_wake(now, until, cx);
                }
            } else {
                self.redraw = true;
            }
        }
        let color: Hsla = rgb(self.ui.accent_fg).into();
        let alpha = self.nav.beacon_alpha(now);
        window.paint_quad(quad(
            band,
            px(ROW_RADIUS),
            color.opacity(alpha * 0.18),
            px(1.),
            color.opacity(alpha * 0.45),
            Default::default(),
        ));
    }
}

impl Render for PreviewCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare(cx);
        self.prepare_beacon(cx);
        self.finish_reflow();
        let now = self.now();
        if self.notice.is_some_and(|(_, until)| until <= now) {
            self.notice = None;
        }
        self.schedule_overlays(now, cx);
        let frame = motion::Frame {
            now: cx.background_executor().now(),
            reduced: self.nav.reduced || cx.reduce_motion(),
        };
        let old_width = self.strip.width();
        self.redraw |= self
            .strip
            .transition
            .sample(frame, MotionKind::Panel, self.strip.open);
        // A strip animation changes the paper geometry before captions are
        // built. Prepaint only has to request another pass for a host resize.
        if self.strip.width() != old_width && !self.area.body.is_empty() {
            self.resize_pane(self.area.body, window.scale_factor());
        }
        self.redraw |= self.bar.advance(frame);
        self.captions.update(
            self.current_page().unwrap_or(0),
            self.total_pages(),
            self.nav.view.zoom,
            self.tr.as_ref(),
        );
        let body = div()
            .id("preview-body")
            .bg(rgb(self.ui.bg_editor))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(cx.listener(Self::scroll))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                if !this.area.paper.contains(&event.position) {
                    return;
                }
                let (x, y) = this.local(event.position);
                this.nav.zoom(
                    this.nav.view.zoom * (1. + f64::from(event.delta)),
                    x,
                    y,
                    this.now(),
                );
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                if let Some(pos) = e.mouse_position() {
                    let (x, y) = this.local(pos);
                    if this.strip.open
                        && this.area.strip.contains(&pos)
                        && let Some(page) = this
                            .strip
                            .hit(f64::from(pos.y - this.area.strip.top()), this.total_pages())
                    {
                        this.command(PreviewCommand::Jump(PagePosition {
                            page_1based: page,
                            x_pt: 0.,
                            y_pt: 0.,
                        }));
                        cx.notify();
                    } else if this.area.paper.contains(&pos)
                        && x < this.nav.view.width - f64::from(TRACK)
                        && let Some(hit) = this.nav.layout.hit_device(
                            this.nav.view,
                            this.nav.scale,
                            this.window_origin(),
                            x,
                            y,
                        )
                    {
                        this.click(hit, cx);
                        cx.notify();
                    }
                }
            }))
            .child(PaperViewport(cx.weak_entity()));
        div()
            .id("typeditor-preview")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .text_size(px(13.))
            .text_color(rgb(self.ui.text_primary))
            .child(self.toolbar(cx))
            .child(body)
            .children(self.overlays(now, frame, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_maps_once_then_clips_the_padding_to_the_page_well_and_line_gap() {
        let paper = Bounds::new(point(px(120.), px(-20.)), size(px(300.), px(500.)));
        let well = Bounds::new(point(px(10.), px(10.)), size(px(380.), px(300.)));
        let mark = BeaconTarget {
            page_1based: 2,
            x_pt: 0.,
            y_pt: 48. - 12.,
            width_pt: 3.,
            height_pt: 12. + 3.,
            started_at_ms: 0,
        };
        for device in [1., 1.25, 2., 3.] {
            let scale = 96. / 72.;
            let band = beacon_bounds(mark, &(0.0..500.), paper, well, scale, device).unwrap();
            let snap = |p: f64| px(((p * device).round() / device) as f32);
            assert_eq!(band.left(), paper.left());
            assert_eq!(band.right(), snap(127.));
            assert_eq!(band.top(), snap(-20. + 47.));
            assert_eq!(band.bottom(), snap(-20. + 69.));
            let wide = BeaconTarget {
                width_pt: 230.,
                ..mark
            };
            let band = beacon_bounds(wide, &(36.0..51.), paper, well, scale, device).unwrap();
            assert_eq!(band.right(), well.right());
            assert_eq!(band.top(), snap(28.));
            assert_eq!(band.bottom(), snap(48.));
            let hidden = BeaconTarget { y_pt: 0., ..mark };
            assert!(beacon_bounds(hidden, &(0.0..500.), paper, well, scale, device).is_none());
        }
    }

    #[test]
    fn snapped_inner_well_drives_fit_demand_and_pointer_geometry() {
        let body = Bounds::new(point(px(21.3), px(83.7)), size(px(687.2), px(582.4)));
        for scale in [1., 1.25, 1.5, 2., 2.25] {
            for width in [0., 38.5, 112.] {
                let area = PaneBounds::new(body, width, scale);
                let paper = area.paper;
                let pixels = |x: Pixels| f32::from(x) * scale;
                let split = body.left() + px(width);
                assert!((pixels(area.strip.right()) - pixels(split).round()).abs() < 0.001);
                assert!((pixels(paper.left()) - pixels(split + px(6.)).round()).abs() < 0.001);
                assert!(
                    (pixels(paper.right()) - pixels(body.right() - px(6.)).round()).abs() < 0.001
                );
                assert!((pixels(paper.top()) - pixels(body.top()).round()).abs() < 0.001);
                assert!(
                    (pixels(paper.bottom()) - pixels(body.bottom() - px(6.)).round()).abs() < 0.001
                );
                for whole in [false, true] {
                    let mut nav = super::super::tests::nav(3);
                    nav.zoom_mode = if whole {
                        navigation::ZoomMode::FitPage
                    } else {
                        navigation::ZoomMode::FitWidth
                    };
                    let scale = f64::from(scale);
                    let origin = (f64::from(paper.left()), f64::from(paper.top()));
                    assert!(nav.resize(
                        f64::from(paper.size.width),
                        f64::from(paper.size.height),
                        scale
                    ));
                    let v = nav.view;
                    assert_eq!(v.zoom, nav.layout.fit_zoom(v, 1, whole));
                    let demand = nav.layout.visible_in_window(v, scale, origin);
                    let first = nav.layout.device_page(0, v, scale, origin).unwrap();
                    assert_eq!(Some(demand[0].region), first.intersection(v, scale));
                    let hit = nav
                        .layout
                        .hit_device(
                            v,
                            scale,
                            origin,
                            (first.x + 15.) / scale,
                            (first.y + 10.) / scale,
                        )
                        .unwrap();
                    assert_eq!(hit.page_1based, 1);
                    assert!((hit.x_pt - 15. * 595. / f64::from(first.full.width)).abs() < 1e-6);
                    assert!(nav.layout.hit_device(v, scale, origin, -1., 20.).is_none());
                    let thumb = nav.thumb().unwrap().thumb_bounds(paper);
                    assert_eq!(thumb.right(), paper.right() - px(2.));
                }
            }
        }
    }

    #[test]
    fn aligned_paper_keeps_integral_extents_and_seamless_tiles_during_scroll() {
        for scale in [1., 1.25, 1.5, 1.75, 2., 2.25, 3.] {
            for offset in [-1234.51, -1.7, 0.25, 0.49, 0.7, 120.3] {
                let paper = tile_bounds(
                    Bounds::new(point(px(-offset), px(offset)), size(px(412.3), px(723.1))),
                    TileRect {
                        x: 0,
                        y: 0,
                        width: (412.3_f32 * scale).round() as u32,
                        height: (723.1_f32 * scale).round() as u32,
                    },
                    scale,
                );
                for v in [paper.left(), paper.top(), paper.right(), paper.bottom()] {
                    let pixel = f32::from(v) * scale;
                    assert!((pixel - pixel.round()).abs() < 0.001);
                }
                assert_eq!(
                    (f32::from(paper.size.width) * scale).round(),
                    (412.3 * scale).round()
                );
                let rect = TileRect {
                    x: 0,
                    y: 0,
                    width: 1536,
                    height: 1536,
                };
                let left = tile_bounds(paper, rect, scale);
                let right = tile_bounds(paper, TileRect { x: 1536, ..rect }, scale);
                let pixel = |x: Pixels| (f32::from(x) * scale).round() as i32;
                assert_eq!(pixel(left.right()), pixel(right.left()));
                assert_eq!(pixel(left.right()) - pixel(left.left()), 1536);
            }
        }
    }
}
