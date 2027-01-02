#[path = "visual_paint.rs"]
pub(super) mod visual_paint;

use super::*;
use crate::{
    contracts::{RenderDemand, TileRect},
    layout::{dpi_bucket, overlaps, scaled_edge, scaled_rect, uncovered},
};
use gpui::{
    BoxShadow, ClickEvent, ContentMask, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, Point, ScrollEvent, Style, WeakEntity, div, fill, outline, point, prelude::*, px,
    quad, relative, rgb, size,
};
use images::{Coverage, Drawn};
use smallvec::SmallVec;
use std::time::Duration;

use typeditor_theme::{
    contracts::{
        ISLAND_GAP, MotionKind, PAPER_RADIUS, ROW_RADIUS, SCROLLBAR_TRACK_WIDTH as TRACK, ThemeMode,
    },
    tokens::scrollbar::{ScrollbarThumb, paint_vertical_scrollbar},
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
    type PrepaintState = [gpui::HitboxId; 2];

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
        let area = self
            .0
            .update(cx, |canvas, _| {
                canvas.session.redraw |= canvas.resize_pane(bounds, window.scale_factor());
                canvas.area
            })
            .unwrap_or_default();
        [area.paper, area.strip].map(|pane| {
            let width = px(TRACK).min(pane.size.width);
            let track = Bounds::new(
                point(pane.right() - width, pane.top()),
                size(width, pane.size.height),
            );
            window.insert_hitbox(track, gpui::HitboxBehavior::Normal).id
        })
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
        let hovered = track.map(|id| id.is_hovered(window));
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
            if entity.read(cx).scrubbing() {
                entity.update(cx, |this, cx| {
                    this.drag_scrollbar(e.position, e.pressed_button != Some(MouseButton::Left));
                    cx.stop_propagation();
                    cx.notify();
                });
            } else if track.map(|id| id.is_hovered(window)) != hovered {
                cx.notify(entity.entity_id());
            }
        });
        let view = self.0.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
            if phase.capture()
                && e.button == MouseButton::Left
                && let Some(entity) = view.upgrade()
                && entity.read(cx).scrubbing()
            {
                entity.update(cx, |this, cx| {
                    this.drag_scrollbar(e.position, true);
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
    if mark.width_pt <= 0. || mark.height_pt <= 0. {
        // A screen-sized point marks non-text targets even at the page
        // origin. Keep the full marker inside the paper when possible.
        let radius = f64::from(ROW_RADIUS);
        let x = (left - radius)
            .min(f64::from(paper.right()) - 2. * radius)
            .max(x);
        let y = (top - radius)
            .min(f64::from(paper.bottom()) - 2. * radius)
            .max(y);
        let dot = Bounds::from_corners(
            point(snap(x), snap(y)),
            point(snap(x + 2. * radius), snap(y + 2. * radius)),
        )
        .intersect(&clip);
        return (!dot.is_empty()).then_some(dot);
    }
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

pub(super) fn band_bounds(
    paper: Bounds<Pixels>,
    scale: f32,
    height: u32,
    rows: std::ops::Range<u32>,
) -> Bounds<Pixels> {
    let extent = (f32::from(paper.size.height) * scale).round() as u32;
    let y = scaled_edge(rows.start, extent, height);
    tile_bounds(
        paper,
        TileRect {
            x: 0,
            y,
            width: (f32::from(paper.size.width) * scale).round() as u32,
            height: scaled_edge(rows.end, extent, height) - y,
        },
        scale,
    )
}

fn tile_bounds(paper: Bounds<Pixels>, rect: TileRect, scale: f32) -> Bounds<Pixels> {
    // Snap both endpoints in window space. Neighbors derive their shared
    // edge from the same device coordinate, even with fractional DPI.
    let edge = |v: Pixels, d: u32| {
        let scale = f64::from(scale);
        px((((f64::from(v) * scale).round() + f64::from(d)) / scale) as f32)
    };
    let left = edge(paper.left(), rect.x);
    let top = edge(paper.top(), rect.y);
    Bounds::new(
        point(left, top),
        size(
            edge(paper.left(), rect.x + rect.width) - left,
            edge(paper.top(), rect.y + rect.height) - top,
        ),
    )
}

fn intersect_tiles(a: TileRect, b: TileRect) -> TileRect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    TileRect {
        x,
        y,
        width: (a.x + a.width).min(b.x + b.width) - x,
        height: (a.y + a.height).min(b.y + b.height) - y,
    }
}

fn paint_paper(window: &mut Window, bounds: Bounds<Pixels>, mode: ThemeMode, paper: Hsla) {
    let opacity = match mode {
        ThemeMode::Light => 0.08,
        ThemeMode::Dark => 0.16,
    };
    let shadow = BoxShadow::new(px(0.), px(2.), gpui::black().opacity(opacity)).blur_radius(px(6.));
    window.paint_drop_shadows(bounds, px(PAPER_RADIUS).into(), &[shadow]);
    window.paint_quad(fill(bounds, paper).corner_radii(px(PAPER_RADIUS)));
}

fn paint_paper_outline(window: &mut Window, bounds: Bounds<Pixels>) {
    window.paint_quad(
        outline(bounds, gpui::black().opacity(0.09), Default::default())
            .corner_radii(px(PAPER_RADIUS)),
    );
}

struct PageRaster<'a> {
    window: &'a mut Window,
    engine: &'a mut RenderEngine,
    images: &'a mut Images,
    paper: Bounds<Pixels>,
    region: TileRect,
    clipped: bool,
}

impl PageRaster<'_> {
    fn paint_backing(&mut self, page: u32, previous: Option<Drawn>, drawn: &mut Drawn) {
        let region = self.region;
        let bounds = self.paper;
        let scale = self.window.scale_factor();
        let mut missing = SmallVec::<[TileRect; 4]>::new();
        let mut requested = self.engine.visible_tiles(page).peekable();
        if requested.peek().is_none() {
            missing.push(region);
        }
        let mut cold_native = false;
        for key in requested {
            let rect = self
                .engine
                .whole_extent(page)
                .map_or(key.tile_rect, |_| region);
            if self.clipped && !overlaps(rect, region) {
                continue;
            }
            let resident = self.images.resident(key) && self.engine.pin(key);
            if !resident || !self.images.warm(key) {
                cold_native |= resident;
                missing.push(if self.clipped {
                    intersect_tiles(rect, region)
                } else {
                    rect
                });
            }
        }
        if missing.is_empty() {
            return;
        }
        // Keep the cold budget for native pixels if they have arrived.
        // Prefer already painted layers, then rank by source page extent.
        let visual = self.engine.digest(page);
        let mut layers = SmallVec::<[(_, _, _, _); 8]>::new();
        let mut add = |key, source, identity| {
            if cold_native && !self.images.warm(key) {
                return;
            }
            if let Some(cost) = crate::layout::stand_in_cost(source, drawn.full) {
                layers.push((key, source, identity, cost));
            }
        };
        if let Some(current) = visual {
            if let Some(key) = self.engine.page_backing(page) {
                add(key, key.tile_rect, current);
            }
            for (key, source) in self.engine.ancestor_tiles(page) {
                add(key, source, current);
            }
        }
        if let Some(old) = &previous {
            for &key in &old.keys {
                if self.engine.visible_tiles(page).any(|k| k == key) {
                    continue;
                }
                if let Some(layer) = old.coverage.iter().find(|c| c.raster == key.page_digest) {
                    add(key, old.source(key), layer.visual);
                }
            }
        }
        layers.sort_by(|a, b| {
            (!self.images.warm(a.0), Some(a.2) != visual)
                .cmp(&(!self.images.warm(b.0), Some(b.2) != visual))
                .then_with(|| a.3.total_cmp(&b.3))
        });
        for (key, source, identity, _) in layers {
            if missing.is_empty() {
                break;
            }
            if drawn.keys.contains(&key) {
                continue;
            }
            let tile = scaled_rect(key.tile_rect, source, drawn.full);
            let target = tile_bounds(bounds, tile, scale);
            let mut used = false;
            for i in (0..missing.len()).rev() {
                let rect = missing[i];
                if !overlaps(tile, rect) {
                    continue;
                }
                let clip = intersect_tiles(tile, rect);
                let mask = ContentMask {
                    bounds: tile_bounds(bounds, clip, scale),
                };
                let clipped = self.clipped;
                let images = &mut *self.images;
                let engine = &mut *self.engine;
                if self.window.with_content_mask(Some(mask), |window| {
                    if clipped {
                        images.paint_clipped(key, target, engine, window)
                    } else {
                        images.paint(key, target, engine, window)
                    }
                }) {
                    // Consume only successful uploads. A deferred fine texture
                    // can still fall through to an already warm ancestor.
                    missing.swap_remove(i);
                    uncovered(rect, clip, &mut missing);
                    drawn.coverage.push(Coverage {
                        rect: clip,
                        raster: key.page_digest,
                        visual: identity,
                    });
                    used = true;
                }
            }
            if used {
                drawn.keys.push(key);
                if source != drawn.full {
                    drawn.scaled.push((key, source));
                }
            }
        }
        if let Some(old) = previous {
            self.images
                .mark_superseded(old.keys.into_iter().filter(|key| !drawn.keys.contains(key)));
        }
    }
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
        if self.scrubbing() {
            return;
        }
        let delta = event.delta.pixel_delta(px(32.));
        let (dx, dy) = (f64::from(delta.x), f64::from(delta.y));
        let now = self.now();
        if self.strip.open && self.area.strip.contains(&event.position) {
            self.strip
                .scroll(-dy, self.total_pages(), self.area.strip_height());
            self.session.last_demand = None;
        } else if !self.area.paper.contains(&event.position) {
            return;
        } else if event.modifiers.secondary(cx) || event.modifiers.control {
            let (x, y) = self.local(event.position);
            let zoom = self.nav.view.zoom * (dy / 320.).exp();
            self.nav.zoom(zoom, x, y);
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

    fn scrubbing(&self) -> bool {
        self.nav.scrubbing() || self.strip.scrubbing()
    }

    fn drag_scrollbar(&mut self, pos: Point<Pixels>, release: bool) {
        if self.strip.scrubbing() {
            self.strip.drag(
                f32::from(pos.y - self.area.strip.top()),
                self.total_pages(),
                self.area.strip_height(),
                release,
            );
            self.session.last_demand = None;
        } else {
            let (_, y) = self.local(pos);
            self.nav.drag(y, self.now());
            if release {
                self.nav.release();
            }
        }
    }

    fn strip_track(&self, pos: Point<Pixels>) -> Option<ScrollbarThumb> {
        let strip = self.area.strip;
        if strip.contains(&pos)
            && strip.size.width >= px(TRACK)
            && pos.x >= strip.right() - px(TRACK)
        {
            self.strip
                .thumb(self.total_pages(), self.area.strip_height())
        } else {
            None
        }
    }

    fn down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.session.bar.dismiss();
        let (x, y) = self.local(e.position);
        if let Some(thumb) = self.strip_track(e.position) {
            self.strip.begin_scrub(
                thumb,
                f32::from(e.position.y - self.area.strip.top()),
                self.total_pages(),
                self.area.strip_height(),
            );
            self.session.last_demand = None;
            cx.stop_propagation();
        } else if self.area.paper.contains(&e.position)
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
            self.session.last_demand = None;
        }
        let keep_top = self.visual.is_some()
            && self.nav.view.scroll_y <= visual::TOP_SCROLL_TOLERANCE
            && !self.nav.scrubbing();
        let resized = self.nav.resize(
            f64::from(area.paper.size.width),
            f64::from(area.paper.size.height),
            f64::from(scale),
        );
        if resized {
            // The resize refits zoom and horizontal pan around the old center.
            // Keep the paper at the top before applying any queued navigation.
            if keep_top {
                self.nav.view.scroll_y = 0.;
            }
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

    fn issue_demand(&mut self, id: BuildId, bucket: i16) {
        let interactive = self.nav.scrubbing();
        let demand = (self.nav.epoch, interactive);
        if self.session.last_demand == Some(demand) {
            return;
        }
        let density = (self.nav.view.scale() * self.nav.scale) as f32;
        let visible =
            self.nav
                .layout
                .visible_in_window(self.nav.view, self.nav.scale, self.window_origin());
        let thumbnails = self.strip.demand(
            self.total_pages(),
            self.area.strip_height(),
            self.current_page(),
            interactive,
        );
        self.engine.submit_viewport(
            RenderDemand {
                build_id: id,
                view_epoch: self.nav.epoch,
                visible,
                target_page: self.nav.target.take(),
                bucket,
                velocity: self.nav.velocity,
                paper: self.paper,
            },
            thumbnails,
            density,
            interactive,
        );
        self.session.last_demand = Some(demand);
    }

    fn paint(
        &mut self,
        [paper_hovered, strip_hovered]: [bool; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = self.now();
        let bucket = dpi_bucket(self.nav.view.zoom, self.nav.scale);
        let old_low = self.images.low();
        let last_after_upload = self.images.uploaded();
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
        let visual_frame = if self.visual.is_some() {
            self.paint_visual(bucket, last_after_upload, window, cx)
        } else {
            self.session.visual_pages = Default::default();
            if let Some(id) = self.displayed_build() {
                self.paint_document(id, bucket, strip_hovered, now, window, cx);
            } else {
                // Collect cancelled completions even while the project is closed.
                self.engine.pump();
            }
            visual_paint::FrameUpdate::default()
        };
        if self.book.is_some() {
            window.with_content_mask(Some(ContentMask { bounds: well }), |window| {
                if let Some(thumb) = self.nav.thumb() {
                    paint_vertical_scrollbar(
                        window,
                        well,
                        thumb,
                        self.ui.text_muted,
                        paper_hovered || self.nav.scrubbing(),
                    );
                }
                // GPUI masks are rectangular. This stroke covers the rounded well corners.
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
        self.engine
            .evict_if_idle(typeditor_core::compiler::request_comemo_evict);
        // A fling or a held scrub may settle without another input sample.
        if let Some(delay) = [self.engine.cooldown(), visual_frame.cooldown]
            .into_iter()
            .flatten()
            .min()
        {
            self.schedule_wake(now, now + (delay.as_millis() as u64).max(1), cx);
        }
        // Worker completion and indexing have their own event-driven wake.
        if std::mem::take(&mut self.session.redraw)
            || visual_frame.redraw
            || self.engine.needs_frame()
            || self.images.deferred()
            || old_low != self.images.low()
            || self.session.restore.is_some() && self.engine.indexed()
        {
            window.request_animation_frame();
        }
    }

    fn paint_document(
        &mut self,
        id: BuildId,
        bucket: i16,
        strip_hovered: bool,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = self.nav.view;
        let visible = self.nav.layout.device_candidates(v);
        let origin = self.window_origin();
        let scale = self.nav.scale;
        self.images
            .retain_shown(&mut self.engine, &self.nav, &visible, origin, self.paper);
        if self.strip.open {
            self.strip.track(
                self.current_page(),
                self.total_pages(),
                self.area.strip_height(),
            );
        }
        for i in self
            .strip
            .rows(self.total_pages(), self.area.strip_height(), false)
        {
            if let Some(key) = self.images.thumbnail(i + 1) {
                self.engine.pin(key);
            }
        }
        self.issue_demand(id, bucket);
        self.engine.pump();
        self.images.promote(&mut self.engine, id, self.nav.epoch);
        window.with_content_mask(
            Some(ContentMask {
                bounds: self.area.paper,
            }),
            |window| {
                for i in visible {
                    let page = i as u32 + 1;
                    let Some(device) = self.nav.layout.device_page(i, v, scale, origin) else {
                        continue;
                    };
                    let Some(region) = device.intersection(v, scale) else {
                        continue;
                    };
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
                    self.paint_page(window, id, page, device.full, paper, region);
                    if self.nav.beacon.is_some_and(|mark| mark.page_1based == page) {
                        self.paint_beacon(window, paper, now, cx);
                    }
                }
            },
        );
        self.paint_strip(bucket, strip_hovered, window, cx);
        if !self.nav.scrubbing()
            && !self.engine.pending()
            && self.engine.unresolved_native_pages().next().is_some()
        {
            self.images.mark_low();
        }
    }

    fn paper_fill(&self) -> Hsla {
        rgb(if self.paper == PaperColorMode::DarkPaper {
            self.surfaces.dark_paper_bg
        } else {
            self.ui.bg_paper
        })
        .into()
    }

    fn paint_page(
        &mut self,
        window: &mut Window,
        id: BuildId,
        page: u32,
        full: TileRect,
        bounds: Bounds<Pixels>,
        region: TileRect,
    ) {
        paint_paper(window, bounds, self.mode, self.paper_fill());
        let Some(sequence) = self.book.as_ref().map(|b| b.snapshot.sequence) else {
            return;
        };
        let scale = window.scale_factor();
        let mut drawn = Drawn {
            id,
            sequence,
            density: (self.nav.view.scale() * self.nav.scale) as f32,
            scaled: SmallVec::new(),
            paper: self.paper,
            full,
            keys: SmallVec::new(),
            coverage: SmallVec::new(),
            inherited: false,
        };
        let previous = self.images.take_page_draw(page);
        PageRaster {
            window,
            engine: &mut self.engine,
            images: &mut self.images,
            paper: bounds,
            region,
            clipped: false,
        }
        .paint_backing(page, previous, &mut drawn);
        let mut backing_count = drawn.keys.len();
        let backing_regions = drawn.coverage.len();
        let mut complete = true;
        let whole = self.engine.whole_extent(page);
        let visual = self.engine.digest(page);
        for key in self.engine.visible_tiles(page) {
            let target = if whole.is_some() {
                bounds
            } else {
                tile_bounds(bounds, key.tile_rect, scale)
            };
            let Some(visual) = visual else {
                break;
            };
            if !self.engine.pin(key) {
                complete = false;
                continue;
            }
            let rect = if whole.is_some() {
                region
            } else {
                key.tile_rect
            };
            // GPUI resolves the atlas before clipping. Stage replacement
            // bands invisibly so clicks and pixels switch builds together.
            if backing_regions > 0
                && !self.images.warm(key)
                && drawn.coverage[..backing_regions]
                    .iter()
                    .any(|c| overlaps(c.rect, rect))
            {
                let mask = ContentMask {
                    bounds: Bounds::default(),
                };
                if !window.with_content_mask(Some(mask), |window| {
                    self.images.paint(key, target, &mut self.engine, window)
                }) {
                    complete = false;
                    continue;
                }
            }
            if !self.images.paint(key, target, &mut self.engine, window) {
                complete = false;
                continue;
            }
            drawn.keys.push(key);
            drawn.coverage.push(Coverage {
                rect,
                raster: key.page_digest,
                visual,
            });
        }
        if complete && drawn.keys.len() > backing_count {
            self.engine.confirm_page(page);
            self.images
                .mark_superseded(drawn.keys.drain(..backing_count));
            drawn.scaled.clear();
            if let Some(source) = whole
                && source != full
            {
                drawn.scaled.push((drawn.keys[0], source));
            }
        } else {
            // A cold upload can succeed after we drew its predecessor.
            // Keep only tiles that still contribute to the final picture.
            if drawn.keys.len() > backing_count {
                for i in (0..backing_count).rev() {
                    let old = drawn.keys[i];
                    let tile = scaled_rect(old.tile_rect, drawn.source(old), full);
                    if drawn.keys[backing_count..]
                        .iter()
                        .any(|k| k.tile_rect == tile)
                    {
                        backing_count -= 1;
                        self.images.mark_superseded([drawn.keys.remove(i)]);
                        drawn.scaled.retain(|(key, _)| *key != old);
                    }
                }
            }
            drawn.inherited = true;
        }
        self.images.record_page_draw(page, drawn);
        paint_paper_outline(window, bounds);
    }

    fn schedule_overlays(&mut self, now: u64, cx: &mut Context<Self>) {
        let progress = if self.is_overlay_active() {
            None
        } else {
            self.compile.progress_at(&self.builds)
        };
        self.session.redraw =
            self.nav.tick(now) || !self.nav.reduced && progress.is_some_and(|t| t <= now);
        if self.session.redraw {
            self.session.wake = None;
            return;
        }
        let until = [
            self.nav.next_wake(now),
            self.session.notice.map(|(_, until)| until),
            progress,
        ]
        .into_iter()
        .flatten()
        .filter(|&t| t > now)
        .min();
        let Some(until) = until else {
            self.session.wake = None;
            return;
        };
        self.schedule_wake(now, until, cx);
    }

    fn schedule_wake(&mut self, now: u64, until: u64, cx: &mut Context<Self>) {
        // Input events can extend a hold every frame. Reuse an already
        // scheduled earlier wake instead of replacing a task per event.
        if self
            .session
            .wake
            .as_ref()
            .is_some_and(|(t, _)| now < *t && *t <= until)
        {
            return;
        }
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(until - now));
        self.session.wake = Some((
            until,
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| {
                    this.session.wake = None;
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
        if self
            .shown_point(PagePosition {
                page_1based: b.page_1based,
                x_pt: b.x_pt,
                y_pt: b.y_pt,
            })
            .is_none()
        {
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
                self.session.redraw = true;
            }
        }
        let color: Hsla = rgb(self.surfaces.jump_beacon).into();
        let alpha = self.nav.beacon_alpha(now);
        window.paint_quad(quad(
            band,
            px(ROW_RADIUS),
            color.opacity(alpha * 0.30),
            px(1.5),
            color.opacity(alpha * 0.85),
            Default::default(),
        ));
        let accent = Bounds::new(
            band.origin,
            size(px(3.).min(band.size.width), band.size.height),
        );
        window.paint_quad(fill(accent, color.opacity(alpha)));
    }
}

impl Render for PreviewCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare(cx);
        self.prepare_beacon(cx);
        self.finish_reflow();
        let now = self.now();
        if self.session.notice.is_some_and(|(_, until)| until <= now) {
            self.session.notice = None;
        }
        self.schedule_overlays(now, cx);
        let frame = MotionFrame {
            now: cx.background_executor().now(),
            reduced: self.nav.reduced || cx.reduce_motion(),
        };
        let old_width = self.strip.width();
        self.session.redraw |= self.strip.transition.sample(
            frame.now,
            frame.reduced,
            MotionKind::Panel,
            self.strip.open,
        );
        // A strip animation changes the paper geometry before captions are
        // built. Prepaint only has to request another pass for a host resize.
        if self.strip.width() != old_width && !self.area.body.is_empty() {
            self.resize_pane(self.area.body, window.scale_factor());
        }
        self.session.redraw |= self.session.bar.advance(frame);
        self.captions.update(
            self.current_page().unwrap_or(0),
            self.total_pages(),
            self.nav.view.zoom,
            self.tr.as_ref(),
        );
        let (review_dock, overlays) = self.overlays(now, frame, window, cx);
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
                this.nav
                    .zoom(this.nav.view.zoom * (1. + f64::from(event.delta)), x, y);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                this.review_hover(Some(e.position), cx);
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.review_hover(None, cx);
                }
            }))
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                if let Some(pos) = e.mouse_position() {
                    if this.review_click(pos, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    if this.visual.is_some() {
                        return;
                    }
                    let (x, y) = this.local(pos);
                    if this.strip.open
                        && this.area.strip.contains(&pos)
                        && this.strip_track(pos).is_none()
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
            .child(PaperViewport(cx.weak_entity()))
            .children(self.review_bar(window, cx));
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
            .child(self.toolbar(window, cx))
            .children(review_dock)
            .child(body)
            .children(overlays)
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
    fn point_beacons_stay_visible_at_the_page_origin_and_clip_to_the_well() {
        let paper = Bounds::new(point(px(20.), px(30.)), size(px(300.), px(500.)));
        let point_mark = super::super::navigation::point_target(
            PagePosition {
                page_1based: 1,
                x_pt: 0.,
                y_pt: 0.,
            },
            0,
        );
        let dot = beacon_bounds(point_mark, &(0.0..500.), paper, paper, 1., 1.5).unwrap();
        assert_eq!(dot.origin, paper.origin);
        assert_eq!(dot.size, size(px(2. * ROW_RADIUS), px(2. * ROW_RADIUS)));
        let below = Bounds::new(point(px(20.), px(40.)), paper.size);
        assert!(beacon_bounds(point_mark, &(0.0..500.), paper, below, 1., 1.5).is_none());
    }

    #[test]
    fn snapped_inner_well_drives_fit_demand_and_pointer_geometry() {
        let body = Bounds::new(point(px(21.3), px(83.7)), size(px(687.2), px(582.4)));
        for scale in [1., 1.25, 1.5, 2., 2.25] {
            for width in [0., 38.5, thumbnails::WIDTH as f32] {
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
