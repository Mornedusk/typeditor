use super::*;
use gpui::{
    Bounds, ContentMask, Hsla, KeyDownEvent, Pixels, TextAlign, canvas, div, fill, outline, point,
    px, rgb, size,
};
use gpui_component::{
    ActiveTheme,
    input::{Editor, Escape, GutterStyle, IndentInline, MoveDown, MoveUp, ShowCompletions},
};
use typeditor_core::contracts::Severity;

#[derive(Default)]
pub(super) struct PaintCache {
    digit: Option<(gpui::Font, Pixels, f32, Pixels)>,
    screen: Option<ScreenKey>,
    dots: Vec<(Bounds<Pixels>, Severity)>,
    preview: Option<Box<Preview>>,
}

#[derive(PartialEq)]
struct ScreenKey {
    rev: FileRev,
    diagnostics: u64,
    current_row: usize,
    projection: usize,
    bounds: Bounds<Pixels>,
    input: Bounds<Pixels>,
    scroll_y: f64,
    scroll_x: Pixels,
    text_x: Pixels,
    height: Pixels,
    scale: f32,
}
struct Preview {
    bounds: Bounds<Pixels>,
    line: gpui::ShapedLine,
}

impl PaintCache {
    pub fn invalidate_overlay(&mut self) {
        self.screen = None;
    }

    fn digit_width(&mut self, font: gpui::Font, size: Pixels, window: &Window) -> Pixels {
        let scale = window.scale_factor();
        if let Some((ref face, old_size, dpi, advance)) = self.digit
            && face == &font
            && old_size == size
            && dpi == scale
        {
            return advance;
        }
        let system = window.text_system();
        let id = system.resolve_font(&font);
        let width = "0123456789"
            .chars()
            .map(|ch| system.layout_width(id, size, ch))
            .fold(px(0.), Pixels::max);
        self.digit = Some((font, size, scale, width));
        self.invalidate_overlay();
        width
    }

    fn draw(&self, ui: UiColorTokens, window: &mut Window, cx: &mut App) {
        for &(dot, severity) in &self.dots {
            let color = diagnostics::color(ui, severity);
            let quad = if severity == Severity::Warning {
                outline(dot, color, Default::default())
            } else {
                fill(dot, color)
            };
            window.paint_quad(quad.corner_radii(px(3.5)));
        }
        if let Some(preview) = &self.preview {
            let bounds = preview.bounds;
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let _ = preview.line.paint(
                    bounds.origin,
                    bounds.size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
        }
    }
}

#[derive(Default)]
pub(super) struct Motion {
    reduced: bool,
    landing: Option<Landing>,
    correction: Option<f64>,
    pulse: Option<(usize, Instant)>,
    scroll: Option<(Instant, f64, f64)>,
    last_pulse: Option<u64>,
    strip: Option<Pixels>,
}

#[derive(Clone, Copy)]
struct Landing {
    rev: FileRev,
    byte: usize,
    line: usize,
    remaining: u8,
}

/// Only collected after the input has painted the destination layout.
struct Measurement {
    row: usize,
    line_height: f64,
    viewport: f64,
    content: f64,
    scroll: f64,
}

impl Measurement {
    fn target(&self) -> f64 {
        (self.viewport * 0.4 - self.row as f64 * self.line_height)
            .clamp((self.viewport - self.content).min(0.), 0.)
    }
    fn visible(&self) -> bool {
        let top = self.row as f64 * self.line_height + self.scroll;
        top >= -0.5 && top + self.line_height.min(self.viewport) <= self.viewport + 0.5
    }
}

fn alpha(elapsed: Duration, reduced: bool) -> Option<f32> {
    let t = elapsed.as_secs_f32() / 0.6;
    if t >= 1. {
        return None;
    }
    if reduced {
        return Some(1.);
    }
    Some(if t < 0.2 {
        0.55 + t * 2.25
    } else {
        (1. - t) / 0.8
    })
}

fn eased(start: f64, end: f64, time: Duration) -> f64 {
    let t = (time.as_secs_f64() / 0.16).min(1.);
    start + (end - start) * t * t * (3. - 2. * t)
}

impl Motion {
    pub fn cancel(&mut self) {
        self.scroll = None;
        self.pulse = None;
        self.landing = None;
        self.correction = None;
    }

    fn begin(&mut self, target: &EditorPulseTarget, rev: FileRev, byte: usize) {
        self.cancel();
        self.last_pulse = Some(target.started_at_ms);
        self.landing = Some(Landing {
            byte,
            line: target.line_0based,
            rev,
            remaining: 2,
        });
    }

    fn measured(&mut self, rev: FileRev, caret: usize, layout: Measurement, now: Instant) {
        let Some(mut target) = self.landing else {
            return;
        };
        if target.rev != rev || target.byte != caret {
            self.cancel();
            return;
        }
        if layout.viewport <= 0. || layout.line_height <= 0. || layout.content <= 0. {
            return;
        }
        if layout.visible() && self.pulse.is_none() {
            // File loading and hidden-tab time are not visible feedback.
            self.pulse = Some((target.line, now));
        }
        if self.scroll.is_some() {
            return;
        }
        let end = layout.target();
        if target.remaining > 0 && (!layout.visible() || (end - layout.scroll).abs() > 0.5) {
            self.correction = Some(end);
            target.remaining -= 1;
            self.landing = Some(target);
        } else {
            self.landing = None;
        }
    }
}

impl EditorView {
    pub fn set_reduce_motion(&mut self, reduced: bool) {
        self.motion.reduced = reduced;
    }

    /// Returns true only for a local jump. The caller must validate the
    /// source revision against its mapping lease. Both times are milliseconds
    /// from the shell's monotonic session clock, including tab-open latency.
    pub fn jump_to(
        &mut self,
        loc: &SourceLocation,
        pulse: &EditorPulseTarget,
        now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if pulse.file_path != loc.path
            || pulse.line_0based != loc.line
            || self
                .motion
                .last_pulse
                .is_some_and(|last| last > pulse.started_at_ms)
        {
            return false;
        }
        if loc.file_id != self.id || loc.path != self.path {
            cx.emit(EditorEvent::Intent(AppIntent::OpenFile(loc.path.clone())));
            return false;
        }
        if self.is_composing(cx) {
            return false;
        }
        let Some(byte) = text::location(&self.committed, loc) else {
            return false;
        };
        let Ok(line) = u32::try_from(loc.line) else {
            return false;
        };
        let now = Instant::now();
        self.motion.begin(pulse, self.rev, byte);
        let direct = self.motion.reduced || now_ms.saturating_sub(pulse.started_at_ms) >= 600;
        self.input.update(cx, |state, cx| {
            let unfolded = state.unfold_at(Position::new(line, 0), cx);
            state.set_selected_range(byte..byte, cx);
            state.focus(window, cx);
            let height = f64::from(f32::from(state.input_bounds().size.height));
            if height <= 0. || unfolded || state.line_height().is_none() {
                // Preserve the component's own reveal for the first layout.
                // The overlay will finish positioning with fresh geometry.
                return;
            }
            let h = f64::from(f32::from(
                state
                    .line_height()
                    .unwrap_or(px(self.palette.metrics.editor_line_height)),
            ));
            let row = state.display_map().offset_to_display_row(byte, false);
            let start = state.scroll_y_f64();
            let end = (height * 0.4 - row as f64 * h)
                .clamp((height - state.content_height_f64()).min(0.), 0.);
            if !direct && (start - end).abs() < height && (start - end).abs() > 0.5 {
                self.motion.scroll = Some((now, start, end));
                state.set_scroll_y_f64(start, cx);
            } else {
                state.set_scroll_y_f64(end, cx);
            }
        });
        self.sync_selection(false, cx);
        cx.notify();
        true
    }

    pub fn set_folded(&mut self, line: usize, folded: bool, cx: &mut Context<Self>) -> bool {
        self.input
            .update(cx, |s, cx| s.set_folded(line, folded, cx))
    }

    fn animate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(y) = self.motion.correction.take() {
            self.input
                .update(cx, |state, cx| state.set_scroll_y_f64(y, cx));
        }
        if let Some((start, from, to)) = self.motion.scroll {
            let age = start.elapsed();
            let y = eased(from, to, age);
            self.input
                .update(cx, |state, cx| state.set_scroll_y_f64(y, cx));
            if age >= Duration::from_millis(160) {
                self.motion.scroll = None;
            } else {
                window.request_animation_frame();
            }
        }
        if let Some((_, start)) = self.motion.pulse {
            if alpha(start.elapsed(), self.motion.reduced).is_some() {
                window.request_animation_frame();
            } else {
                self.motion.pulse = None;
            }
        }
    }

    fn overlay(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.ide.bounds = Some(bounds);
        // The input consumes wheel events on bubble. Observe capture as well
        // so manual navigation always wins over a queued correction.
        if self.motion.landing.is_some()
            || self.motion.pulse.is_some()
            || self.motion.scroll.is_some()
        {
            let view = cx.weak_entity();
            window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, _, cx| {
                if phase.capture() && bounds.contains(&event.position) {
                    let _ = view.update(cx, |this, cx| {
                        this.motion.cancel();
                        cx.notify();
                    });
                }
            });
        }
        let state = self.input.read(cx);
        if let Some(target) = self.motion.landing
            && let Some(height) = state.line_height()
        {
            let before = self.motion.pulse.is_some();
            let layout = Measurement {
                row: state
                    .display_map()
                    .offset_to_display_row(target.byte, false),
                line_height: f64::from(f32::from(height)),
                viewport: f64::from(f32::from(state.input_bounds().size.height)),
                content: state.content_height_f64(),
                scroll: state.scroll_y_f64(),
            };
            self.motion
                .measured(self.rev, state.cursor(), layout, Instant::now());
            if self.motion.correction.is_some() || (!before && self.motion.pulse.is_some()) {
                window.request_animation_frame();
            }
        }
        let mut cache = self.cache.borrow_mut();
        let ui = self.palette.ui;
        let height = state
            .line_height()
            .unwrap_or(px(self.palette.metrics.editor_line_height));
        let left = state.input_bounds().left();
        let teal = Hsla::from(rgb(ui.accent_brand));
        if let Some((row, start)) = self.motion.pulse
            && let Some(opacity) = alpha(start.elapsed(), self.motion.reduced)
            && let Some(line) = state.row_bounds(row)
        {
            let stripe = Bounds::new(point(left, line.top()), size(px(3.), line.size.height));
            window.paint_quad(fill(stripe, teal.opacity(opacity)));
        }
        if self.composing {
            self.paint_cache.invalidate_overlay();
            return;
        }
        if let Some(a) = &cache.analysis
            && a.request.cursor == state.cursor()
            && let Some(pair) = &a.pair
        {
            for r in pair {
                if let Some(rect) = state.range_to_bounds(r)
                    && rect.size.width > px(0.)
                {
                    window.paint_quad(outline(rect, teal, Default::default()).corner_radii(px(2.)));
                }
            }
        }
        // Walk display rows, not the buffer interval between the viewport
        // edges (a folded chapter can hide thousands of buffer rows).
        let map = state.display_map();
        let current = cache.active_row;
        let screen = ScreenKey {
            rev: self.rev,
            diagnostics: self.diagnostics_serial,
            current_row: current,
            projection: map.version(),
            bounds,
            input: state.input_bounds(),
            scroll_y: state.scroll_y_f64(),
            scroll_x: state.scroll_offset().x,
            text_x: state.text_origin_offset().unwrap_or_default(),
            height,
            scale: window.scale_factor(),
        };
        if self.paint_cache.screen.as_ref() == Some(&screen) {
            drop(cache);
            self.paint_cache.draw(ui, window, cx);
            return;
        }
        // A wheel gesture can belong to the scrollable docs card itself.
        // Dismiss only when the underlying input actually moves.
        if self.ide.active()
            && self.paint_cache.screen.as_ref().is_some_and(|old| {
                old.rev == screen.rev
                    && (old.scroll_x != screen.scroll_x || old.scroll_y != screen.scroll_y)
            })
        {
            self.ide.dismiss();
            window.request_animation_frame();
        }
        self.paint_cache.screen = Some(screen);
        self.paint_cache.dots.clear();
        self.paint_cache.preview = None;
        cache.long_visible.clear();
        let h = f64::from(f32::from(height)).max(1.);
        let first = (-state.scroll_y_f64() / h).floor() as usize;
        let count = (f64::from(f32::from(bounds.size.height)) / h).ceil() as usize + 2;
        let mut previous = None;
        let mut preview = None;
        for display in first..(first + count).min(map.display_row_count()) {
            let row = map.display_row_to_buffer_line(display);
            if previous == Some(row) {
                continue;
            }
            previous = Some(row);
            if state.text().slice_line(row).len() > 10_000
                && let Some(line) = state.row_bounds(row)
            {
                let start = state.text().line_start_offset(row);
                let end = state.text().line_end_offset(row);
                let text_x = left + state.text_origin_offset().unwrap_or_default();
                let top = line.top().max(bounds.top());
                let bottom = line.bottom().min(bounds.bottom());
                if top < bottom && text_x < bounds.right() {
                    let (a, _) = state.index_for_mouse_position(point(text_x, top + px(0.5)));
                    let (b, _) = state
                        .index_for_mouse_position(point(bounds.right() - px(1.), bottom - px(0.5)));
                    let first = state
                        .text()
                        .floor_char_boundary(a.min(b).saturating_sub(16).clamp(start, end));
                    let last = state
                        .text()
                        .ceil_char_boundary(a.max(b).saturating_add(16).clamp(start, end));
                    if first < last {
                        cache.long_visible.push(first..last);
                    }
                }
            }
            let folds = map.folded_ranges();
            let end = folds
                .binary_search_by_key(&row, |f| f.start_line)
                .map_or(row + 1, |i| folds[i].end_line);
            let Some(item) = cache.diagnostics.first(row..end) else {
                continue;
            };
            let Some(line) = state.row_bounds(row) else {
                continue;
            };
            let color = diagnostics::color(ui, item.severity);
            let dot = Bounds::new(
                point(left + px(5.), line.top() + height * 0.5 - px(3.5)),
                size(px(7.), px(7.)),
            );
            self.paint_cache.dots.push((dot, item.severity));
            if row == current {
                let end = state.text().line_end_offset(row);
                if let Some(rect) = state.range_to_bounds(&(end..end)) {
                    let origin = point(rect.right() + px(18.), rect.top());
                    let width = bounds.right() - origin.x - px(14.);
                    if width > px(30.) {
                        preview = Some((
                            origin,
                            width,
                            color,
                            item.message
                                .lines()
                                .next()
                                .unwrap_or_default()
                                .chars()
                                .take(240)
                                .collect::<String>(),
                        ));
                    }
                }
            }
        }
        drop(cache);
        if let Some((origin, width, color, mut label)) = preview {
            let shape = |value: &str| {
                let mut run = window.text_style().to_run(value.len());
                run.color = color;
                window
                    .text_system()
                    .shape_line(value.to_owned().into(), px(12.), &[run], None)
            };
            let mut line = shape(&label);
            if line.width > width {
                let limit = line.closest_index_for_x(width - px(15.));
                label.truncate(label.floor_char_boundary(limit.min(label.len())));
                label.push('…');
                line = shape(&label);
            }
            self.paint_cache.preview = Some(Box::new(Preview {
                bounds: Bounds::new(origin, size(width, height)),
                line,
            }));
        }
        self.paint_cache.draw(ui, window, cx);
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.animate(window, cx);
        let ui = self.palette.ui;
        let size = px(self.palette.metrics.editor_font_size);
        let family = self
            .font
            .clone()
            .unwrap_or_else(|| cx.theme().mono_font_family.clone());
        let mut font = window.text_style().font();
        font.family = family;
        if let Some(typography) = &self.typography {
            typography.apply(&mut font);
        }
        let digit = self.paint_cache.digit_width(font.clone(), size, window);
        // Base allocates max(3, digits). Reserve missing advances in the
        // decoration strip before the numbers, keeping right alignment.
        let digits = (self.committed.lines_len().max(1).ilog10() as usize + 1).max(3);
        let strip = px(12.) + digit * 6usize.saturating_sub(digits);
        if self.motion.strip != Some(strip) {
            self.motion.strip = Some(strip);
            self.input
                .update(cx, |s, cx| s.set_gutter_decorations_width(strip, cx));
        }
        let view = cx.weak_entity();
        let editor = Editor::new(&self.input)
            .appearance(false)
            .bordered(false)
            .size_full()
            .h(gpui::relative(1.))
            .aria_label(self.label.clone())
            .font(font)
            .text_size(size)
            .line_height(px(self.palette.metrics.editor_line_height))
            .text_color(rgb(self.palette.syntax.text))
            .gutter_style(
                GutterStyle::default()
                    .with_gap(px(6.))
                    .with_line_number_color(rgb(ui.text_muted).into())
                    .with_active_line_number_color(rgb(ui.text_primary).into()),
            );
        let paint = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        this.overlay(bounds, window, cx)
                    });
                    this.analyze(cx);
                });
            },
        )
        .absolute()
        .size_full()
        .top_0()
        .left_0();
        let notice = match self.format_status() {
            FormatStatus::Failed => Some(TextKey::FormatFailed),
            FormatStatus::Stale => Some(TextKey::FormatStale),
            _ => None,
        };
        div()
            .id("typst-editor")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(ui.bg_editor))
            .capture_action(cx.listener(|this, _: &MoveUp, w, cx| this.key("up", w, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, w, cx| this.key("down", w, cx)))
            .capture_action(cx.listener(|this, _: &Escape, w, cx| this.key("escape", w, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, w, cx| this.key("tab", w, cx)))
            .capture_action(
                cx.listener(|this, _: &ShowCompletions, w, cx| this.key("space", w, cx)),
            )
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                let k = &e.keystroke;
                if k.key == "f8" || (k.key == "space" && k.modifiers.control) {
                    this.key(&k.key, w, cx);
                }
            }))
            .on_mouse_move(cx.listener(Self::pointer))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    this.ide.leave();
                    cx.notify();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.motion.cancel()))
            .child(editor)
            .child(paint)
            .children(self.popup(cx))
            .when_some(notice, |d, key| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .right_2()
                        .rounded_md()
                        .p_2()
                        .bg(rgb(ui.bg_elevated))
                        .text_color(rgb(ui.diagnostic_warning))
                        .child(self.strings.text(key).to_owned()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pending() -> Motion {
        let mut motion = Motion::default();
        motion.begin(
            &EditorPulseTarget {
                file_path: "a.typ".into(),
                line_0based: 2981,
                started_at_ms: 15,
            },
            FileRev(4),
            12345,
        );
        motion
    }
    fn measure(scroll: f64) -> Measurement {
        Measurement {
            row: 3000,
            line_height: 22.,
            viewport: 500.,
            content: 70000.,
            scroll,
        }
    }
    #[test]
    fn opening_slow_tab_pulses_only_after_landing() {
        let mut motion = pending();
        let first = Instant::now();
        motion.measured(
            FileRev(4),
            12345,
            Measurement {
                viewport: 0.,
                ..measure(0.)
            },
            first,
        );
        assert!(motion.landing.is_some());
        assert!(motion.pulse.is_none());
        let ready = first + Duration::from_secs(3);
        motion.measured(FileRev(4), 12345, measure(0.), ready);
        assert_eq!(motion.correction, Some(-65800.));
        assert!(motion.pulse.is_none());
        let painted = ready + Duration::from_millis(8);
        motion.measured(FileRev(4), 12345, measure(-65800.), painted);
        assert_eq!(motion.pulse, Some((2981, painted)));
        assert!(motion.landing.is_none());
    }
    #[test]
    fn reflow_after_unfold_recomputes_the_actual_row() {
        let mut motion = pending();
        let now = Instant::now();
        motion.measured(FileRev(4), 12345, measure(0.), now);
        assert_eq!(motion.correction.take(), Some(-65800.));
        let resized = Measurement {
            row: 3050,
            ..measure(-65800.)
        };
        motion.measured(FileRev(4), 12345, resized, now);
        assert_eq!(motion.correction, Some(-66900.));
    }
    #[test]
    fn input_and_scroll_cancel_deferred_landing() {
        let now = Instant::now();
        for (rev, byte) in [(5, 12345), (4, 12346), (4, 12345)] {
            let mut motion = pending();
            motion.measured(FileRev(4), 12345, measure(0.), now);
            if rev == 4 && byte == 12345 {
                motion.cancel();
            }
            motion.measured(FileRev(rev), byte, measure(-65800.), now);
            assert!(
                motion.landing.is_none() && motion.correction.is_none() && motion.pulse.is_none()
            );
        }
    }
    #[test]
    fn pulse_fades_and_expires() {
        let at = |ms| alpha(Duration::from_millis(ms), false);
        assert!(at(0) < at(120));
        assert!(at(120) > at(590));
        assert!(at(599).is_some());
        assert_eq!(at(600), None);
        assert_eq!(alpha(Duration::from_millis(500), true), Some(1.));
    }
    #[test]
    fn smooth_near_scroll_finishes_at_160ms() {
        assert_eq!(eased(-100., -300., Duration::ZERO), -100.);
        assert_eq!(eased(-100., -300., Duration::from_millis(80)), -200.);
        assert_eq!(eased(-100., -300., Duration::from_millis(160)), -300.);
    }
}
