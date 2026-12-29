//! The viewport is a single GPUI element. Prepaint resolves geometry once;
//! mouse hits, platform input bounds and painting all see this generation.
use super::{
    EditorView, FormatStatus, TextKey, diagnostics,
    projection::{Ink, Row},
};
use gpui::{
    App, Bounds, ContentMask, Context, Element, ElementId, ElementInputHandler, Entity, Font,
    GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, ShapedLine, Style, TextAlign,
    UnderlineStyle, Window, div, fill, outline, point, prelude::*, px, relative, rgb, size,
};
use gpui_component::ActiveTheme;
use std::{ops::Range, time::Duration};
use typeditor_core::contracts::Severity;

struct EditorElement {
    view: Entity<EditorView>,
    font: Font,
}

impl Element for EditorElement {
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
        self.view.update(cx, |view, cx| {
            view.ide.bounds = Some(bounds);
            view.update_rail(bounds);
            view.scale = window.scale_factor();
            if bounds.size.height <= px(0.) || bounds.size.width <= px(0.) {
                return;
            }
            let mut projection = std::mem::take(&mut view.projection);
            let room = view.text_room(bounds);
            let visible = projection.layout(view, room, self.font.clone(), window);
            view.projection = projection;
            view.analyze(visible, cx);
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
        window.handle_input(
            &self.view.read(cx).focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        // Keep an active scrub captured across the pane boundary. Without
        // capture GPUI delivers on_mouse_move only inside the div hitbox.
        let owner = self.view.downgrade();
        window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
            if phase.capture()
                && let Some(view) = owner.upgrade()
                && view.read(cx).chrome.scrubbing()
            {
                view.update(cx, |view, cx| {
                    if e.pressed_button == Some(gpui::MouseButton::Left) {
                        view.rail_move(e.position, cx);
                        cx.stop_propagation();
                    } else {
                        view.end_scrub(cx);
                    }
                });
            }
        });
        self.view.update(cx, |view, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                view.paint_viewport(view.text_room(bounds), &self.font, window, cx);
                view.paint_rail(bounds, window);
            });
        });
    }
}

fn pulse_alpha(elapsed: Duration, reduced: bool) -> Option<f32> {
    let t = elapsed.as_secs_f32() / 0.9;
    if t >= 1. {
        None
    } else if reduced {
        Some(1.)
    } else {
        Some(1. - t)
    }
}

fn paint_text(line: &ShapedLine, x: Pixels, baseline: Pixels, window: &mut Window, cx: &mut App) {
    // Passing the natural height makes GPUI's half-leading exactly zero.
    let _ = line.paint(
        point(x, baseline - line.ascent),
        line.ascent + line.descent,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn fragments(row: &Row, range: &Range<usize>, mut emit: impl FnMut(f32, f32)) {
    if range.start >= row.source.end || range.end <= row.source.start {
        return;
    }
    let first = row.pieces.partition_point(|p| p.source.end <= range.start);
    for p in &row.pieces[first..] {
        if p.source.start >= range.end {
            break;
        }
        p.segments(range, &mut emit);
    }
}

impl EditorView {
    fn paint_viewport(
        &mut self,
        bounds: Bounds<Pixels>,
        font: &Font,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = self.palette.ui;
        self.analysis.uploads.begin();
        let accent = Hsla::from(rgb(ui.accent_brand));
        let pulse = self.pulse.and_then(|(byte, start)| {
            pulse_alpha(start.elapsed(), self.reduced).map(|alpha| (byte, alpha))
        });
        if pulse.is_some() {
            window.request_animation_frame();
        } else {
            self.pulse = None;
        }
        let projection = &self.projection;
        let viewport = projection.viewport;
        let (a, h) = (self.selection.anchor_utf8, self.selection.head_utf8);
        let selected = a.min(h)..a.max(h);
        let caret = projection.bounds(h);
        let pulse_row =
            pulse.and_then(|(byte, alpha)| projection.bounds(byte).map(|b| (b.top(), alpha)));
        let mut last = None;
        let font_size = px(self.palette.metrics.editor_font_size);
        for (row, top) in projection.rows() {
            let active = caret.is_some_and(|c| c.top() == top);
            if active && selected.is_empty() {
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left(), top),
                        size(bounds.size.width, px(row.height)),
                    ),
                    rgb(self.palette.syntax.current_line),
                ));
            }
            if let Some((y, alpha)) = pulse_row
                && top == y
            {
                let glow = Hsla::from(rgb(ui.accent_fg));
                let band = Bounds::new(
                    point(bounds.left(), top),
                    size(bounds.size.width, px(row.height)),
                );
                window.paint_quad(fill(band, glow.opacity(0.32 * alpha)));
                let bar = Bounds::new(band.origin, size(px(3.), band.size.height));
                window.paint_quad(
                    fill(bar.dilate(px(2.)), glow.opacity(0.25 * alpha)).corner_radii(px(3.)),
                );
                window.paint_quad(fill(bar, glow.opacity(alpha)).corner_radii(px(1.5)));
            }
            if last == Some(row.lines.start) && row.lines.len() == 1 {
                continue;
            }
            last = Some(row.lines.start);
            if !self.composing
                && let Some(closed) = self.fold_state(row.lines.start)
            {
                let center = point(viewport.left() - px(6.), top + px(row.height * 0.5));
                let mut path = gpui::PathBuilder::stroke(px(1.5));
                let corners = if closed {
                    [(-2., -3.), (1., 0.), (-2., 3.)]
                } else {
                    [(-3., -1.), (0., 2.), (3., -1.)]
                };
                let at = |(x, y)| center + point(px(x), px(y));
                path.move_to(at(corners[0]));
                path.line_to(at(corners[1]));
                path.line_to(at(corners[2]));
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(ui.text_muted));
                }
            }
            let line = row.labels[usize::from(active)].get_or_init(|| {
                let label = if row.lines.len() == 1 {
                    (row.lines.start + 1).to_string()
                } else {
                    format!("{}–{}", row.lines.start + 1, row.lines.end)
                };
                let mut run = window.text_style().to_run(label.len());
                run.font = font.clone();
                run.color = rgb(if active {
                    ui.text_primary
                } else {
                    ui.text_muted
                })
                .into();
                let mut line = window.text_system().shape_line(
                    label.clone().into(),
                    font_size,
                    std::slice::from_ref(&run),
                    None,
                );
                let max = px((projection.gutter - 26.).max(1.));
                if line.width > max {
                    let small = font_size * (max / line.width);
                    line = window
                        .text_system()
                        .shape_line(label.into(), small, &[run], None);
                }
                Box::new(line)
            });
            let x = viewport.left() - px(12.) - line.width;
            paint_text(
                line,
                x,
                top + px((row.height + f32::from(line.ascent - line.descent)) * 0.5),
                window,
                cx,
            );
            if !self.composing
                && let Some(item) = self.diagnostics.first(row.lines.clone())
            {
                let dot = Bounds::new(
                    point(bounds.left() + px(4.), top + px(row.height * 0.5 - 3.5)),
                    size(px(7.), px(7.)),
                );
                let color = diagnostics::color(ui, item.severity);
                let quad = if item.severity == Severity::Warning {
                    outline(dot, color, Default::default())
                } else {
                    fill(dot, color)
                };
                window.paint_quad(quad.corner_radii(px(3.5)));
            }
        }
        window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
            let x = projection.origin_x();
            for (row, top) in projection.rows() {
                let baseline = top + px(row.baseline);
                let rect = |left: f32, w: f32| {
                    Bounds::new(
                        point(x + px(left), top),
                        size(px(w.max(1.)), px(row.height)),
                    )
                };
                if !selected.is_empty() {
                    fragments(row, &selected, |l, w| {
                        window.paint_quad(fill(rect(l, w), rgb(ui.accent_selected)))
                    });
                    if row.end_of_line
                        && selected.start <= row.source.end
                        && selected.end > row.source.end
                    {
                        window.paint_quad(fill(
                            rect(row.width, f32::from(font_size) * 0.5),
                            rgb(ui.accent_selected),
                        ));
                    }
                }
                for piece in &row.pieces {
                    let left = x + px(piece.x);
                    if left > viewport.right() || left + px(piece.width) < viewport.left() {
                        continue;
                    }
                    match &piece.ink {
                        Ink::Text(line, _) => paint_text(line, left, baseline, window, cx),
                        Ink::Tab => {}
                        Ink::Math(list) => {
                            list.paint(point(left, baseline), window, &mut self.analysis.uploads)
                        }
                        Ink::Badge { line, lift } => {
                            let y = baseline - px(*lift);
                            let area = Bounds::new(
                                point(left, y - line.ascent - px(1.)),
                                size(px(piece.width), line.ascent + line.descent + px(2.)),
                            );
                            window
                                .paint_quad(fill(area, accent.opacity(0.12)).corner_radii(px(4.)));
                            paint_text(line, left + px(4.), y, window, cx);
                        }
                    }
                }
                if let Some(marked) = &self.marked {
                    fragments(row, marked, |l, w| {
                        window.paint_underline(
                            point(x + px(l), baseline + px(1.)),
                            px(w),
                            &UnderlineStyle {
                                thickness: px(1.),
                                wavy: false,
                                color: Some(accent),
                            },
                        )
                    });
                }
                if self.composing {
                    continue;
                }
                if row.end_of_line
                    && x + px(row.width + 52.) < viewport.right()
                    && let Some(item) = self.diagnostics.first(row.lines.clone())
                {
                    let mut cached = row.diagnostic.borrow_mut();
                    if cached
                        .as_ref()
                        .is_none_or(|(serial, _)| *serial != self.diagnostics_serial)
                    {
                        let message: String = item
                            .message
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .chars()
                            .take(120)
                            .collect();
                        let mut run = window.text_style().to_run(message.len());
                        run.color = diagnostics::color(ui, item.severity);
                        let line = window.text_system().shape_line(
                            message.into(),
                            font_size * 0.85,
                            &[run],
                            None,
                        );
                        *cached = Some((self.diagnostics_serial, Box::new(line)));
                    }
                    if let Some((_, line)) = cached.as_ref() {
                        paint_text(line, x + px(row.width + 16.), baseline, window, cx);
                    }
                }
                if let Some(pair) = &self.pair {
                    for range in pair {
                        fragments(row, range, |l, w| {
                            window.paint_quad(
                                outline(rect(l, w), accent, Default::default())
                                    .corner_radii(px(2.)),
                            )
                        });
                    }
                }
                let runs = &self.diagnostics.runs;
                let spans = &self.spans;
                let start = spans.partition_point(|s| s.range_utf8.end <= row.source.start);
                for s in spans[start..]
                    .iter()
                    .take_while(|s| s.range_utf8.start < row.source.end)
                {
                    if s.role == super::SyntaxRole::Error {
                        let style = UnderlineStyle {
                            thickness: px(1.),
                            wavy: true,
                            color: Some(rgb(ui.diagnostic_error).into()),
                        };
                        fragments(row, &s.range_utf8, |l, w| {
                            window.paint_underline(
                                point(x + px(l), baseline + px(2.)),
                                px(w),
                                &style,
                            )
                        });
                    }
                }
                let i = runs.partition_point(|(r, _)| r.end <= row.source.start);
                for (range, severity) in &runs[i..] {
                    if range.start >= row.source.end {
                        break;
                    }
                    let style = UnderlineStyle {
                        thickness: px(1.),
                        wavy: true,
                        color: Some(diagnostics::color(ui, *severity)),
                    };
                    fragments(row, range, |l, w| {
                        window.paint_underline(point(x + px(l), baseline + px(2.)), px(w), &style)
                    });
                }
            }
            if self.focus.is_focused(window)
                && let Some(caret) = caret
            {
                if let Some((_, alpha)) = pulse {
                    let color = Hsla::from(rgb(ui.accent_fg));
                    let halo = caret.dilate(px(3. + 4. * (1. - alpha)));
                    window.paint_quad(fill(halo, color.opacity(0.18 * alpha)).corner_radii(px(4.)));
                    window.paint_quad(
                        outline(halo, color.opacity(alpha), Default::default())
                            .corner_radii(px(4.)),
                    );
                }
                window.paint_quad(fill(caret, rgb(ui.text_primary)));
            }
        });
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = self.palette.ui;
        let mut font = window.text_style().font();
        font.family = self
            .font
            .clone()
            .unwrap_or_else(|| cx.theme().mono_font_family.clone());
        if let Some(typography) = &self.typography {
            typography.apply(&mut font);
        }
        let notice = match self.format_status() {
            FormatStatus::Failed => Some(TextKey::FormatFailed),
            FormatStatus::Stale => Some(TextKey::FormatStale),
            _ => None,
        };
        let root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(ui.bg_editor))
            .cursor(if self.chrome.over_rail() {
                gpui::CursorStyle::Arrow
            } else {
                gpui::CursorStyle::IBeam
            })
            .child(EditorElement {
                view: cx.entity(),
                font,
            });
        self.events(root, cx)
            .id("typst-editor")
            .track_focus(&self.focus)
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !*inside {
                    this.leave_rail(cx);
                    this.leave_hover(cx)
                }
            }))
            .children(self.popup(cx))
            .children(self.context_menu(cx))
            .when_some(notice, |d, key| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .right_2()
                        .rounded(px(6.))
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

    #[test]
    fn pulse_fades_and_expires_even_without_motion() {
        let at = |ms| pulse_alpha(Duration::from_millis(ms), false);
        assert_eq!(at(0), Some(1.));
        assert!(at(120) > at(899));
        assert_eq!(at(900), None);
        assert_eq!(pulse_alpha(Duration::from_millis(500), true), Some(1.));
        assert_eq!(pulse_alpha(Duration::from_millis(900), true), None);
    }
}
