use super::*;
use crate::{
    contracts::RenderDemand,
    layout::{PaperRect, dpi_bucket},
};
use gpui::{
    BoxShadow, ClickEvent, ContentMask, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, Point, ScrollEvent, Style, WeakEntity, div, fill, outline, point, prelude::*, px,
    quad, relative, rgb, rgba, size,
};
use images::Drawn;
use smallvec::SmallVec;
use std::time::Duration;

struct PaperViewport(WeakEntity<PreviewCanvas>);

/// One layout node, independent of document length. Mouse capture here lets
/// the scrubber continue tracking outside the pane until the button comes up.
impl Element for PaperViewport {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
    ) {
        let _ = self.0.update(cx, |canvas, _| {
            canvas.bounds = bounds;
            if canvas.strip.open {
                let width = px(thumbnails::WIDTH as f32);
                canvas.bounds.origin.x += width;
                canvas.bounds.size.width = (bounds.size.width - width).max(px(0.));
            }
            if canvas.nav.resize(
                f64::from(canvas.bounds.size.width),
                f64::from(bounds.size.height),
                f64::from(window.scale_factor()),
            ) {
                canvas.apply_pending();
                canvas.redraw = true;
            }
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let _ = self.0.update(cx, |canvas, cx| canvas.paint(window, cx));
        });
        let view = self.0.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
            if phase.capture()
                && let Some(entity) = view.upgrade()
                && entity.read(cx).nav.scrubbing()
            {
                entity.update(cx, |this, cx| {
                    let (_, y) = this.local(e.position);
                    this.nav.drag(y, this.now());
                    if e.pressed_button != Some(MouseButton::Left) {
                        this.nav.release();
                    }
                    cx.stop_propagation();
                    cx.notify();
                });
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

fn bounds_at(origin: Point<Pixels>, r: PaperRect) -> Bounds<Pixels> {
    Bounds::new(
        origin + point(px(r.x as f32), px(r.y as f32)),
        size(px(r.width as f32), px(r.height as f32)),
    )
}

impl PreviewCanvas {
    fn local(&self, point: Point<Pixels>) -> (f64, f64) {
        let p = point - self.bounds.origin;
        (f64::from(p.x), f64::from(p.y))
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        if self.nav.sync == SyncLockState::Following {
            self.nav.set_sync(SyncLockState::PausedByScroll);
            cx.emit(CanvasEvent::Sync(self.nav.sync));
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.nav.scrubbing() {
            return;
        }
        let delta = event.delta.pixel_delta(px(32.));
        let (dx, dy) = (f64::from(delta.x), f64::from(delta.y));
        let now = self.now();
        if self.strip.open && self.local(event.position).0 < 0. {
            self.strip
                .scroll(-dy, self.total_pages(), self.nav.view.height);
            self.last_demand = None;
        } else if event.modifiers.secondary(cx) || event.modifiers.control {
            let (x, y) = self.local(event.position);
            let zoom = self.nav.view.zoom * (dy / 320.).exp();
            self.nav.zoom(zoom, x, y, now);
        } else {
            self.pause(cx);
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
        self.bar = Toolbar::default();
        let (x, y) = self.local(e.position);
        if x >= self.nav.view.width - 14. && self.nav.thumb().is_some() {
            self.pause(cx);
            self.nav.begin_scrub(y, self.now());
            cx.stop_propagation();
        }
        cx.notify();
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
        let visible = if paused {
            Arc::from([])
        } else {
            self.nav.layout.visible_pages(self.nav.view, bucket)
        };
        let mut thumbnails = SmallVec::<[u32; 48]>::new();
        if self.strip.open && !paused {
            thumbnails.extend(
                self.strip
                    .rows(self.total_pages(), self.nav.view.height, true)
                    .map(|i| i + 1),
            );
        }
        self.engine.demand(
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
        );
        self.last_demand = (!paused).then_some(self.nav.epoch);
    }

    fn paint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.now();
        let v = self.nav.view;
        let bucket = dpi_bucket(v.zoom, self.nav.scale);
        let old_flags = (self.images.stale, self.images.low);
        self.images.begin();
        self.engine.begin_frame();
        if let Some(id) = self.displayed_build() {
            // Protect the small, previously visible frame before the scheduler
            // makes eviction decisions for its replacement.
            let visible = self.nav.layout.visible(v);
            self.images.shown.retain(|page, drawn| {
                visible.contains(&(*page as usize - 1)) && self.engine.pin(drawn.key)
            });
            if self.strip.open {
                self.strip
                    .track(self.current_page(), self.total_pages(), v.height);
            }
            self.issue_demand(id, bucket, now);
            self.engine.pump();
            if self.last_demand == Some(self.nav.epoch) {
                self.images.promote(&mut self.engine, id, self.nav.epoch);
            }
            window.with_content_mask(
                Some(ContentMask {
                    bounds: self.bounds,
                }),
                |window| {
                    for i in visible {
                        let page = i as u32 + 1;
                        let previous = self.images.shown.remove(&page);
                        let Some(r) = self.nav.layout.rect(i, v) else {
                            continue;
                        };
                        if r.x >= v.width
                            || r.x + r.width <= 0.
                            || r.y >= v.height
                            || r.y + r.height <= 0.
                            || r.width <= 0.
                            || r.height <= 0.
                        {
                            continue;
                        }
                        let paper = bounds_at(self.bounds.origin, r);
                        self.paint_page(window, id, page, bucket, paper, previous);
                    }
                    self.paint_beacon(window, now);
                    if let Some(t) = self.nav.thumb() {
                        let thumb = bounds_at(
                            self.bounds.origin,
                            PaperRect {
                                x: v.width - 10.,
                                y: t.top,
                                width: 7.,
                                height: t.height,
                            },
                        );
                        let color: Hsla = rgb(if self.nav.scrubbing() {
                            self.ui.accent_fg
                        } else {
                            self.ui.text_muted
                        })
                        .into();
                        window.paint_quad(fill(thumb, color.opacity(0.8)).corner_radii(px(4.)));
                    }
                },
            );
            self.paint_strip(bucket, window, cx);
        } else {
            // Collect cancelled completions even while the project is closed.
            self.engine.pump();
        }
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
        bucket: i16,
        bounds: Bounds<Pixels>,
        previous: Option<Drawn>,
    ) {
        let shadow = BoxShadow::new(px(0.), px(2.), rgba(0x00000024).into()).blur_radius(px(8.));
        window.paint_drop_shadows(bounds, px(2.).into(), &[shadow]);
        let dark = self.paper == PaperColorMode::DarkPaper;
        window.paint_quad(
            fill(bounds, rgb(if dark { 0x1f1f1f } else { self.ui.bg_paper })).corner_radii(px(2.)),
        );
        let current = self.engine.lookup(page, bucket, false).map(|hit| Drawn {
            key: hit.key,
            id,
            low: hit.low_resolution,
        });
        let drawn = current
            .filter(|d| self.images.paint(d.key, bounds, &mut self.engine, window))
            .or_else(|| {
                previous.filter(|d| {
                    self.engine.pin(d.key)
                        && self.images.paint(d.key, bounds, &mut self.engine, window)
                })
            });
        let stale = self.builds.failure.is_some()
            || self.builds.success != Some(id)
            || drawn.is_some_and(|d| d.id != id);
        if let Some(d) = drawn {
            self.images.shown.insert(page, d);
            self.images.low |= d.low;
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
                        rgba(0xffffff12)
                    } else {
                        rgba(0x0000000b)
                    },
                ));
            }
        }
        if stale {
            self.images.stale = true;
            window.paint_quad(fill(bounds, rgba(0x0000000f)));
        }
        window
            .paint_quad(outline(bounds, rgba(0x00000017), Default::default()).corner_radii(px(2.)));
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

    fn paint_beacon(&mut self, window: &mut Window, now: u64) {
        let Some(b) = self.nav.beacon else {
            return;
        };
        if !self
            .displayed_build()
            .is_some_and(|id| self.images.matches(b.page_1based, id))
        {
            return;
        }
        let v = self.nav.view;
        let Some((x, y)) = self.nav.layout.point(
            v,
            PagePosition {
                page_1based: b.page_1based,
                x_pt: b.x_pt,
                y_pt: b.y_pt,
            },
        ) else {
            return;
        };
        let r = PaperRect {
            x: x - 3.,
            y: y - 3.,
            width: (b.width_pt.max(0.) * v.scale() + 6.).max(24.),
            height: (b.height_pt.max(0.) * v.scale() + 6.).max(16.),
        };
        if r.x >= v.width || r.y >= v.height || r.x + r.width <= 0. || r.y + r.height <= 0. {
            return;
        }
        self.redraw |= self.nav.begin_beacon(now);
        let color: Hsla = rgb(self.ui.accent_fg).into();
        let alpha = self.nav.beacon_alpha(now);
        let band = bounds_at(self.bounds.origin, r);
        let radius = px(3. + 13. * (1. - alpha));
        window.paint_quad(quad(
            band.dilate(radius),
            px(4.) + radius,
            color.opacity(alpha * 0.06),
            px(1.5),
            color.opacity(alpha * 0.65),
            Default::default(),
        ));
        window.paint_quad(quad(
            band,
            px(4.),
            color.opacity(alpha * 0.30),
            px(2.),
            color.opacity(alpha),
            Default::default(),
        ));
    }
}

impl Render for PreviewCanvas {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare(cx);
        self.finish_reflow();
        let now = self.now();
        if self.notice.is_some_and(|(_, until)| until <= now) {
            self.notice = None;
        }
        self.schedule_overlays(now, cx);
        self.captions.update(
            self.current_page().unwrap_or(0),
            self.total_pages(),
            self.nav.view.zoom,
            self.tr.as_ref(),
        );
        let body = div()
            .id("preview-body")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(rgb(self.ui.bg_canvas))
            .on_scroll(cx.listener(Self::scroll))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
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
                    if x < 0.
                        && let Some(page) = this.strip.hit(y, this.total_pages())
                    {
                        this.command(PreviewCommand::Jump(PagePosition {
                            page_1based: page,
                            x_pt: 0.,
                            y_pt: 0.,
                        }));
                        cx.notify();
                    } else if x < this.nav.view.width - 14.
                        && let Some(hit) = this.nav.layout.hit_test(this.nav.view, x, y)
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
            .bg(rgb(self.ui.bg_sidebar))
            .child(self.toolbar(cx))
            .child(body)
            .children(self.overlays(now, cx))
    }
}
