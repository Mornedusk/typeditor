//! The overview shares the projection's measured scroll extent. The parser
//! builds a bounded set of projected textures off-thread.
use super::*;
use gpui::{Bounds, Hsla, MouseDownEvent, Pixels, Point, black, fill, point, px, rgb, size, white};

use typeditor_theme::{
    contracts::{SCROLLBAR_TRACK_WIDTH as TRACK, ThemeMode},
    tokens::scrollbar::{ScrollbarThumb, paint_vertical_scrollbar},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rail {
    Minimap,
    Scrollbar,
}

#[derive(Default)]
pub(super) struct Chrome {
    pub action_hover: Option<diff::ReviewControl>,
    disabled: bool,
    max_width: minimap::MaxWidth,
    hover: Option<Rail>,
    drag: Option<(Rail, f32)>,
    height: f32,
    inactive: bool,
    pub map: minimap::Cache,
}

impl Chrome {
    pub fn reset_document(&mut self, cx: &mut App) {
        self.map.retire(None, cx);
        *self = Self {
            inactive: self.inactive,
            disabled: self.disabled,
            max_width: self.max_width,
            ..Default::default()
        };
    }
    pub fn dismiss(&mut self) {
        self.action_hover = None;
        self.drag = None;
        self.hover = None;
    }
    pub fn set_projection(&mut self, projection: &projection::SourceProjection, text: &Rope) {
        if !self.inactive && self.map.width() > 0. {
            self.map.project(projection, text, self.height);
        }
    }
    pub fn request(
        &mut self,
        viewport: Range<usize>,
        total: usize,
        scale: f32,
        colors: SyntaxColorTokens,
        tab: usize,
        cx: &mut App,
    ) -> Option<minimap::Request> {
        if self.inactive || self.map.width() == 0. {
            self.map.reset(cx);
            return None;
        }
        self.map.trim(cx);
        if viewport.is_empty() || viewport.start >= total {
            return None;
        }
        self.map.request(scale, colors, tab)
    }
    pub fn over_rail(&self) -> bool {
        self.hover.is_some() || self.scrubbing()
    }
    fn active(&self, rail: Rail) -> bool {
        self.drag.map(|(drag, _)| drag).or(self.hover) == Some(rail)
    }
    pub fn scrubbing(&self) -> bool {
        self.drag.is_some()
    }
    fn map_fill(&self, mode: ThemeMode) -> Hsla {
        let (color, [idle, hover, drag]) = match mode {
            ThemeMode::Dark => (white(), [0.09, 0.14, 0.20]),
            ThemeMode::Light => (black(), [0.07, 0.12, 0.18]),
        };
        color.opacity(if matches!(self.drag, Some((Rail::Minimap, _))) {
            drag
        } else if self.active(Rail::Minimap) {
            hover
        } else {
            idle
        })
    }
}

impl EditorView {
    /// Overlay the full-document track independently of the sliding glyph
    /// tiles. Skip a whole device pixel's worth of hits with a binary seek.
    fn find_ticks(&self, travel: usize, mut emit: impl FnMut(usize, bool)) {
        let hits = &self.find.result;
        let rows = self.projection.minimap_rows();
        if rows == 0 || hits.matches.len() == 0 {
            return;
        }
        let last = rows.saturating_sub(1).max(1);
        let text = self.text();
        let source = |row| {
            let byte = self.projection.minimap_row_start(text, row);
            self.ime.preedit.as_ref().map_or(byte, |p| {
                p.source_window(self.committed.len(), byte..byte).start
            })
        };
        let mut i = 0;
        let mut active = None;
        let mut low = 0;
        while let Some(hit) = hits.matches.get(i) {
            let mut high = rows;
            while low + 1 < high {
                let mid = (low + high) / 2;
                if source(mid) <= hit.start {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            let y = (low * travel + last / 2) / last;
            if y == travel {
                high = rows;
            } else {
                high = ((y + 1) * last - last / 2).div_ceil(travel);
            }
            let next = if high >= rows {
                hits.matches.len()
            } else {
                let limit = source(high);
                hits.matches.partition_point(|r| r.start < limit).max(i + 1)
            };
            if hits.active.is_some_and(|index| (i..next).contains(&index)) {
                active = Some(y);
            } else {
                emit(y, false);
            }
            low = high;
            i = next;
        }
        if let Some(y) = active {
            emit(y, true);
        }
    }
    /// Mount or suspend a tab independently of keyboard focus. Suspending
    /// discards the minimap and fences results still on the parser worker.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.chrome.inactive != active {
            return;
        }
        self.chrome.inactive = !active;
        if !active {
            self.drop_preview = Default::default();
            self.chrome.map.reset(cx);
            self.chrome.dismiss();
            self.ide.leave(cx);
        }
        cx.notify();
    }

    /// Limit the overview in logical pixels. Narrow panes still use the
    /// proportional cap and only whole character cells are reserved.
    pub fn set_minimap_max_width(&mut self, max_width_px: f32, cx: &mut Context<Self>) {
        let limit = minimap::MaxWidth::new(max_width_px);
        if self.chrome.max_width != limit {
            self.chrome.max_width = limit;
            // Only layout knows whether the pane and font permit more columns.
            cx.notify();
        }
    }

    /// Narrow panes automatically hide the overview, retaining this preference.
    pub fn set_minimap_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.chrome.disabled == enabled {
            self.chrome.disabled = !enabled;
            if !enabled {
                self.chrome.map.reset(cx);
            }
            self.chrome.dismiss();
            cx.notify();
        }
    }
    /// Compute both rails from the same advance and gutter as line wrapping.
    pub(super) fn rail_width(&self, pane: Pixels, gutter: Pixels, advance: f32) -> Pixels {
        if self.chrome.disabled {
            return px(TRACK);
        }
        let available = f32::from(pane - gutter) - TRACK - 8.;
        let columns = minimap::columns(f32::from(pane), available, advance, self.chrome.max_width);
        px(TRACK + minimap::width(columns))
    }

    pub(super) fn text_room(&self, mut b: Bounds<Pixels>) -> Bounds<Pixels> {
        b.size.width = (b.size.width - px(TRACK + self.chrome.map.width())).max(px(0.));
        b
    }

    pub(super) fn update_rail(&mut self, b: Bounds<Pixels>) {
        let left = self.projection.viewport.right();
        let width = f32::from(b.right() - left) - TRACK;
        self.chrome
            .map
            .set_geometry(point(left, b.top()), width.max(0.));
        self.chrome.height = f32::from(b.size.height);
        if self.chrome.map.width() == 0. && self.chrome.active(Rail::Minimap) {
            self.chrome.dismiss();
        }
    }
    fn slider(&self, b: Bounds<Pixels>, rail: Rail) -> ScrollbarThumb {
        if rail == Rail::Minimap {
            return self.chrome.map.slider();
        }
        let (y, h) = self.projection.scroll_metrics();
        ScrollbarThumb::layout(f32::from(b.size.height), y, h)
    }
    pub(super) fn paint_rail(&self, b: Bounds<Pixels>, window: &mut Window) {
        let ui = self.palette.ui;
        let x = b.right() - px(TRACK);
        let slider = self.slider(b, Rail::Scrollbar);
        let rect = |left: Pixels, y: f32, w: f32, h: f32| {
            Bounds::new(point(left, b.top() + px(y)), size(px(w), px(h)))
        };
        let width = self.chrome.map.width();
        if width > 0. {
            let left = x - px(width);
            self.chrome
                .map
                .paint(rect(left, 0., width, f32::from(b.size.height)), window);
            let slider = self.chrome.map.slider();
            if slider.height > 0. {
                window.paint_quad(
                    fill(
                        rect(left, slider.top, width, slider.height),
                        self.chrome.map_fill(self.palette.mode),
                    )
                    .corner_radii(px(2.)),
                );
            }
            let scale = window.scale_factor();
            let travel = (f32::from(b.size.height) * scale - 2.).max(0.) as usize;
            self.find_ticks(travel, |y, active| {
                let w = if active { 10. } else { 5. };
                let color = if active {
                    self.palette.surfaces.jump_beacon
                } else {
                    self.palette.surfaces.inlay_fg
                };
                window.paint_quad(fill(
                    rect(x - px(w), y as f32 / scale, w, 2. / scale),
                    rgb(color),
                ));
            });
        }
        paint_vertical_scrollbar(
            window,
            b,
            slider,
            ui.text_muted,
            self.chrome.active(Rail::Scrollbar),
        );
        for &(fraction, severity) in &self.decorations.diagnostics.ticks {
            window.paint_quad(fill(
                rect(
                    x,
                    fraction * (f32::from(b.size.height) - 2.).max(0.),
                    TRACK,
                    2.,
                ),
                diagnostics::color(ui, severity),
            ));
        }
    }
    fn rail_at(&self, b: Bounds<Pixels>, p: Point<Pixels>) -> Option<Rail> {
        if !b.contains(&p) || p.x < self.text_room(b).right() {
            None
        } else if p.x < b.right() - px(TRACK) {
            Some(Rail::Minimap)
        } else {
            Some(Rail::Scrollbar)
        }
    }
    pub(super) fn rail_down(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(b) = self.ide.bounds else {
            return false;
        };
        let Some(rail) = self.rail_at(b, p) else {
            return false;
        };
        let slider = self.slider(b, rail);
        if slider.travel <= 0. {
            return true;
        }
        self.chrome.hover = Some(rail);
        let y = f32::from(p.y - b.top());
        self.ide.dismiss(cx);
        if (slider.top..slider.top + slider.height).contains(&y) {
            self.chrome.drag = Some((rail, y - slider.top));
        } else if rail == Rail::Minimap {
            if let Some((line, byte)) = self.chrome.map.target(p.y, &self.committed) {
                if byte == self.committed.line_start_offset(line) {
                    self.projection.seek_line(&self.committed, line);
                } else {
                    self.projection.reveal(byte, true);
                }
            }
        } else {
            let grab = slider.height * 0.5;
            self.chrome.drag = Some((rail, grab));
            self.projection.scrub(slider.progress(y, grab));
        }
        cx.notify();
        true
    }
    pub(super) fn end_scrub(&mut self, cx: &mut Context<Self>) {
        if self.chrome.drag.take().is_some() {
            cx.notify();
        }
    }
    pub(super) fn leave_rail(&mut self, cx: &mut Context<Self>) {
        let action = self.chrome.action_hover.take();
        if self.chrome.hover.take().is_some() || action.is_some() {
            cx.notify();
        }
    }
    pub(super) fn rail_move(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(b) = self.ide.bounds else {
            return false;
        };
        let hover = self.rail_at(b, p);
        if self.chrome.hover != hover {
            self.chrome.hover = hover;
            if hover.is_some() {
                self.leave_hover(cx);
            }
            cx.notify();
        }
        if let Some((rail, grab)) = self.chrome.drag {
            let slider = self.slider(b, rail);
            let progress = slider.progress(f32::from(p.y - b.top()), grab);
            self.projection.scrub(progress);
            cx.notify();
            return true;
        }
        hover.is_some()
    }
    pub(super) fn open_context(
        &mut self,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.ide.bounds else {
            return;
        };
        if self.ime.composing {
            return;
        }
        self.focus(w, cx);
        let at = self.projection.hit(e.position).min(self.committed.len());
        if !self.selected_range().contains(&at) && e.position.x < self.text_room(room).right() {
            self.select(at, at, false, w, cx);
        }
        self.follow = None;
        self.ide.dismiss(cx);
        let can_paste = cx
            .read_from_clipboard()
            .is_some_and(|item| input::has_paste_content(&item));
        cx.emit(EditorContextMenuRequested {
            position: e.position,
            has_selection: !self.selected_range().is_empty(),
            has_cursor_jump: self
                .analysis
                .snapshot_for(self.build, self.id, self.rev)
                .is_some(),
            can_paste,
            inline_math: self.concealment_config().math_mode != MathConcealMode::Off,
            minimap: !self.chrome.disabled,
        });
        cx.stop_propagation();
        cx.notify();
    }
    pub fn request_jump_to_preview(&mut self, cx: &mut Context<Self>) {
        if self.ime.composing {
            return;
        }
        self.follow = None;
        self.cursor_serial = self.cursor_serial.wrapping_add(1);
        cx.emit(JumpToPreview(
            self.query(self.cursor_serial, self.selection.head_utf8),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimap_ticks_cover_document_and_active_wins_collisions() {
        let (_, mut visual, editor) = crate::view::tests::mounted("a a\nx\na\nx\na");
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                v.set_find_query(
                    Some(FindQuery {
                        pattern: "a".into(),
                        ..Default::default()
                    }),
                    cx,
                );
                let ticks = |view: &EditorView, height| {
                    let mut result = vec![];
                    view.find_ticks(height, |y, active| result.push((y, active)));
                    result
                };
                assert_eq!(ticks(v, 100), [(50, false), (100, false), (0, true)]);
                v.find_prev(cx);
                assert_eq!(ticks(v, 100), [(0, false), (50, false), (100, true)]);
                assert_eq!(ticks(v, 0), [(0, true)]);
                v.set_find_query(None, cx);
                assert!(ticks(v, 100).is_empty());
            })
        });
    }

    #[test]
    fn resizing_keeps_text_minimap_and_scrollbar_hit_regions_adjacent() {
        let (_app, mut visual, editor) = crate::view::tests::mounted(&"text\n".repeat(300));
        visual.update(|window, cx| {
            editor.update(cx, |view, _| {
                let mut widths = Vec::new();
                for width in [540., 820., 1200., 480.] {
                    let pane = Bounds::new(point(px(13.5), px(4.)), size(px(width), px(360.)));
                    let mut projection = std::mem::take(&mut view.projection);
                    projection.layout(view, pane, gpui::font("Consolas"), window);
                    view.projection = projection;
                    view.update_rail(pane);
                    let edge = view.projection.viewport.right();
                    assert_eq!(view.text_room(pane).right(), edge);
                    let hit = |x| view.rail_at(pane, point(x, px(50.)));
                    assert!(hit(edge - px(0.5)).is_none());
                    assert!(hit(pane.right() - px(0.5)) == Some(Rail::Scrollbar));
                    if width >= 520. {
                        assert!(hit(edge + px(0.5)) == Some(Rail::Minimap));
                        assert!(hit(pane.right() - px(TRACK + 0.5)) == Some(Rail::Minimap));
                    } else {
                        assert!(hit(edge + px(0.5)) == Some(Rail::Scrollbar));
                    }
                    widths.push(view.chrome.map.width());
                }
                assert!(widths[0] < widths[1] && widths[1] <= widths[2]);
                assert_eq!(widths[3], 0.);
            });
        });
    }

    #[test]
    fn neutral_overlay_distinguishes_hover_capture_and_the_other_track() {
        for (mode, tint, opacity) in [
            (ThemeMode::Dark, white(), [0.09, 0.14, 0.20]),
            (ThemeMode::Light, black(), [0.07, 0.12, 0.18]),
        ] {
            let mut rail = Chrome::default();
            assert_eq!(rail.map_fill(mode), tint.opacity(opacity[0]));
            rail.hover = Some(Rail::Minimap);
            assert_eq!(rail.map_fill(mode), tint.opacity(opacity[1]));
            rail.drag = Some((Rail::Minimap, 3.));
            rail.hover = Some(Rail::Scrollbar);
            assert_eq!(rail.map_fill(mode), tint.opacity(opacity[2]));
            rail.drag = Some((Rail::Scrollbar, 3.));
            assert_eq!(rail.map_fill(mode), tint.opacity(opacity[0]));
        }
    }

    #[test]
    fn minimap_hover_does_not_highlight_the_scrollbar() {
        let mut rail = Chrome {
            hover: Some(Rail::Minimap),
            ..Default::default()
        };
        assert!(!rail.active(Rail::Scrollbar));
        rail.drag = Some((Rail::Scrollbar, 1.));
        assert!(rail.active(Rail::Scrollbar));
        rail.dismiss();
        assert!(!rail.active(Rail::Scrollbar));
    }
}
