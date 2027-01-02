//! The viewport is a single GPUI element. Prepaint resolves geometry once;
//! mouse hits, platform input bounds and painting all see this generation.
mod review;

use super::{
    EditorView, FormatStatus, Palette, RopeExt, SelectionAnchor, TextKey, diagnostics,
    projection::{Ink, Row, RowKind},
};
use gpui::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, ElementInputHandler, Entity,
    ExternalPaths, Font, GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, ShapedLine,
    Style, TextAlign, UnderlineStyle, Window, div, fill, outline, point, prelude::*, px, relative,
    rgb, size,
};
use gpui_component::ActiveTheme;
use std::{ops::Range, time::Duration};
use typeditor_core::contracts::{DiagnosticItem, Severity};
use typeditor_theme::contracts::{ROW_RADIUS, Rgb};
use unicode_segmentation::UnicodeSegmentation;

struct EditorElement {
    view: Entity<EditorView>,
    font: Font,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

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
    ) -> Vec<AnyElement> {
        self.view.update(cx, |view, cx| {
            view.ide.bounds = Some(bounds);
            if std::mem::take(&mut view.ime.pending_input) {
                window.notify_text_input_changed(&view.focus);
            }
            if std::mem::take(&mut view.ime.pending_selection) {
                window.notify_text_selection_changed(&view.focus);
            }
            view.scale = window.scale_factor();
            if bounds.size.height <= px(0.) || bounds.size.width <= px(0.) {
                view.chrome.map.reset(cx);
                return Vec::new();
            }
            let mut projection = std::mem::take(&mut view.projection);
            let visible = projection.layout(view, bounds, self.font.clone(), window);
            view.projection = projection;
            view.check_popup_anchor(window, cx);
            view.update_rail(bounds);
            view.chrome.map.prepare(view.rev, view.scale, cx);
            view.analyze(visible, cx);
            review::prepaint(view, window, cx)
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        actions: &mut Vec<AnyElement>,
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
        let owner = self.view.downgrade();
        // A platform submit can jump outside the editor without a final move.
        window.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, window, cx| {
            if phase.capture()
                && e.button == gpui::MouseButton::Left
                && let Some(view) = owner.upgrade()
                && view.read(cx).has_drop_preview()
            {
                view.update(cx, |view, cx| view.clear_drop_preview(window, cx));
            }
        });
        self.view.update(cx, |view, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                view.paint_viewport(view.text_room(bounds), &self.font, window, cx);
                view.paint_rail(bounds, window);
            });
        });
        if !actions.is_empty() {
            let bounds = self.view.read(cx).projection.viewport;
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for toolbar in actions {
                    toolbar.paint(window, cx);
                }
            });
        }
    }
}

// Cover the selection with one opaque 15% tint over the editor background.
fn active_match_bg(palette: &Palette) -> Rgb {
    let base = palette.ui.bg_editor;
    let beacon = palette.surfaces.jump_beacon;
    let channel =
        |shift: u32| (85 * ((base >> shift) & 255) + 15 * ((beacon >> shift) & 255) + 50) / 100;
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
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

pub(super) fn paint_text(
    line: &ShapedLine,
    x: Pixels,
    baseline: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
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

fn strike_bytes(
    mut leading: impl Iterator<Item = (usize, char)>,
    mut trailing: impl Iterator<Item = (usize, char)>,
) -> Option<Range<usize>> {
    let (start, _) = leading.find(|(_, ch)| !ch.is_whitespace())?;
    let (last, ch) = trailing.find(|(_, ch)| !ch.is_whitespace())?;
    Some(start..last + ch.len_utf8())
}

fn extend_strike(span: &mut Option<Range<Pixels>>, left: Pixels, right: Pixels) {
    let (left, right) = (left.min(right), left.max(right));
    if left < right {
        *span = Some(match span.take() {
            Some(span) => span.start.min(left)..span.end.max(right),
            None => left..right,
        });
    }
}

fn glyph_strike_span(
    glyphs: impl Iterator<Item = (usize, Pixels)>,
    bytes: Range<usize>,
    width: Pixels,
) -> Option<Range<Pixels>> {
    // GPUI emits glyphs in visual order. A logical byte range can cover
    // several disconnected runs, so collect the visual extent of its cells.
    let mut glyphs = glyphs.peekable();
    let mut span = None;
    while let Some((byte, x)) = glyphs.next() {
        if bytes.contains(&byte) {
            extend_strike(&mut span, x, glyphs.peek().map_or(width, |&(_, x)| x));
        }
    }
    span
}

fn deleted_text_strike_span(line: &ShapedLine) -> Option<Range<Pixels>> {
    let text = line.text.as_str();
    let bytes = strike_bytes(text.char_indices(), text.char_indices().rev())?;
    if bytes == (0..text.len()) {
        return (line.width > px(0.)).then_some(px(0.)..line.width);
    }
    let glyphs = line.runs.iter().flat_map(|run| {
        run.glyphs
            .iter()
            .map(|glyph| (glyph.index, glyph.position.x))
    });
    glyph_strike_span(glyphs, bytes, line.width)
}

fn deleted_row_strike_span(row: &Row) -> Option<Range<Pixels>> {
    let mut span = None;
    for piece in &row.pieces {
        let Ink::Text(line, _) = &piece.ink else {
            continue;
        };
        if let Some(part) = deleted_text_strike_span(line) {
            let x = px(piece.x);
            extend_strike(&mut span, x + part.start, x + part.end);
        }
    }
    span
}

/// Retain the full line across horizontal scrolling and keep one overflow result.
pub(super) struct DiagnosticCache {
    serial: u64,
    full: ShapedLine,
    overflow: Option<(u32, Option<ShapedLine>)>,
}

fn cached_diagnostic<'a>(
    cache: &'a mut Option<Box<DiagnosticCache>>,
    serial: u64,
    room: Pixels,
    message: &str,
    shape: impl Fn(String) -> ShapedLine,
) -> Option<&'a ShapedLine> {
    let make_cache = || DiagnosticCache {
        serial,
        full: shape(message.lines().next().unwrap_or_default().to_owned()),
        overflow: None,
    };
    let cached = cache.get_or_insert_with(|| Box::new(make_cache()));
    if cached.serial != serial {
        **cached = make_cache();
    }
    if cached.full.width <= room {
        return Some(&cached.full);
    }
    let room_bits = f32::from(room).to_bits();
    if cached
        .overflow
        .as_ref()
        .is_some_and(|(bits, _)| *bits != room_bits)
    {
        cached.overflow = None;
    }
    cached
        .overflow
        .get_or_insert_with(|| (room_bits, fit_diagnostic(&cached.full, room, shape)))
        .1
        .as_ref()
}

pub(super) fn fit_diagnostic(
    line: &ShapedLine,
    room: Pixels,
    shape: impl Fn(String) -> ShapedLine,
) -> Option<ShapedLine> {
    let available = room - shape("…".into()).width;
    if available <= px(0.) {
        return None;
    }
    // Kerning and ligatures may change at the cut. Verify the shaped
    // candidate including the ellipsis before letting it reach the mask.
    let limit = line.index_for_x(available).unwrap_or(line.len());
    let prefix = line
        .text
        .grapheme_indices(true)
        .take_while(|(at, _)| *at <= limit)
        .last()?
        .0;
    let mut text = line.text[..prefix].trim_end();
    while !text.is_empty() {
        let candidate = shape(format!("{text}…"));
        if candidate.width <= room {
            return Some(candidate);
        }
        text = &text[..text.grapheme_indices(true).next_back()?.0];
    }
    None
}

fn fragments(row: &Row, range: &Range<usize>, mut emit: impl FnMut(f32, f32)) {
    if row.kind == RowKind::Source
        && (range.start >= row.source.end || range.end <= row.source.start)
    {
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
    /// Project both selection edges with the same visible glyph fragments
    /// and newline cells as painting, independently of drag direction.
    pub fn selection_pill_anchor(&self) -> Option<SelectionAnchor> {
        let selected = self.selected_range();
        if self.dragging || self.ime.composing || selected.is_empty() || self.chrome.scrubbing() {
            return None;
        }
        let projection = &self.projection;
        let mut first = None;
        let mut last = None;
        for (row, top) in projection.rows() {
            if row.kind != RowKind::Source {
                continue;
            }
            let mut row_bounds: Option<Bounds<Pixels>> = None;
            let mut include = |left: f32, width: f32| {
                let bounds = Bounds::new(
                    point(projection.origin_x() + px(left), top),
                    size(px(width.max(1.)), px(row.height)),
                )
                .intersect(&projection.viewport);
                if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
                    row_bounds = Some(row_bounds.map_or(bounds, |prev| prev.union(&bounds)));
                }
            };
            fragments(row, &selected, &mut include);
            if row.end_of_line && selected.contains(&row.source.end) {
                include(row.width, self.palette.metrics.editor_font_size * 0.5);
            }
            if let Some(bounds) = row_bounds {
                first.get_or_insert(bounds);
                last = Some(bounds);
            }
        }
        Some(SelectionAnchor {
            file_id: self.id,
            rev: self.rev,
            range_utf8: selected,
            first_row: first?,
            last_row: last?,
            text_bounds: projection.viewport,
        })
    }

    /// Return the visible hunk action row and the editor text viewport in window coordinates.
    pub fn hunk_comment_anchor(&self, hunk_id: u64) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        if self.ime.composing {
            return None;
        }
        self.review.applied_by_id(hunk_id)?;
        let viewport = self.hunk_comment_viewport();
        let (row, top) = self
            .projection
            .rows()
            .find(|(row, _)| row.kind == RowKind::Actions(hunk_id))?;
        let bounds = Bounds::new(
            point(viewport.left(), top),
            size(viewport.size.width, px(row.height)),
        )
        .intersect(&viewport);
        (bounds.size.width > px(0.) && bounds.size.height > px(0.)).then_some((bounds, viewport))
    }

    /// Return the editor text viewport in window coordinates for hunk comment placement.
    pub fn hunk_comment_viewport(&self) -> Bounds<Pixels> {
        self.projection.viewport
    }

    fn paint_viewport(
        &mut self,
        bounds: Bounds<Pixels>,
        font: &Font,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.analysis.uploads.begin();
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
        let x = projection.origin_x();
        let caret = projection.bounds(self.selection.head_utf8);
        let frame = ViewportPaint {
            bounds,
            viewport,
            selected: self.selected_range(),
            pulse_row: pulse
                .and_then(|(byte, alpha)| projection.bounds(byte).map(|b| (b.top(), alpha))),
            font_size: px(self.palette.metrics.editor_font_size),
            reviewing: !self.review.is_empty() && !self.ime.composing,
        };
        let content = ContentPaint {
            frame: &frame,
            palette: &self.palette,
            find: &self.find,
            decorations: &self.decorations,
            committed: &self.committed,
            preedit: self.ime.preedit.as_ref(),
            review: &self.review,
            marked: self.ime.marked.as_ref(),
            shift: self.display_shift(),
            beacon: rgb(self.palette.surfaces.jump_beacon).into(),
            active_fill: rgb(active_match_bg(&self.palette)).into(),
            accent: rgb(self.palette.ui.accent_brand).into(),
        };
        let mut last_numbered = None;
        let mask = ContentMask { bounds: viewport };
        let paint_pending = |pending: Option<(RowPaint<'_>, Option<SourcePaint<'_>>)>,
                             uploads: &mut super::vector::Uploads,
                             window: &mut Window,
                             cx: &mut App| {
            if let Some((geom, source)) = pending {
                window.with_content_mask(Some(mask), |window| {
                    content.paint_content_pass(geom, source, uploads, window, cx);
                });
            }
        };
        let mut pending_content = None;
        for (row, top) in projection.rows() {
            let next_content = if matches!(row.kind, RowKind::Actions(_)) {
                None
            } else {
                let geom = RowPaint { row, top, x };
                let active = caret.is_some_and(|c| c.top() == top);
                let (gutter, source) =
                    content.prepare_row(geom, active, &mut last_numbered, || {
                        self.bulb_visible(window)
                    });
                self.paint_gutter_pass(&frame, geom, gutter, font, window, cx);
                Some((geom, source))
            };
            // A wavy underline can reach into the next row. Paint that row's
            // background first so it cannot cover the preceding underline.
            paint_pending(
                std::mem::replace(&mut pending_content, next_content),
                &mut self.analysis.uploads,
                window,
                cx,
            );
        }
        paint_pending(pending_content, &mut self.analysis.uploads, window, cx);
        let surfaces = self.palette.surfaces;
        window.paint_quad(fill(
            Bounds::new(
                point(viewport.left() - px(1.), viewport.top()),
                size(px(1.), viewport.size.height),
            ),
            rgb(surfaces.gutter_border),
        ));
        window.with_content_mask(Some(mask), |window| {
            if self.focus.is_focused(window)
                && let Some(caret) = caret
            {
                self.paint_caret(caret, pulse, window);
            }
            self.paint_drop_preview(window, cx);
        });
    }

    fn paint_gutter_pass(
        &self,
        frame: &ViewportPaint,
        geom: RowPaint<'_>,
        gutter: GutterRow<'_>,
        font: &Font,
        window: &mut Window,
        cx: &mut App,
    ) {
        let RowPaint { row, top, .. } = geom;
        let GutterRow {
            active,
            numbered,
            inserted,
            deleted,
            diagnostic,
        } = gutter;
        let ViewportPaint {
            bounds,
            viewport,
            font_size,
            reviewing,
            ..
        } = *frame;
        let ui = self.palette.ui;
        let surfaces = self.palette.surfaces;
        let number_size = (font_size - px(1.)).max(px(1.));
        if active && frame.selected.is_empty() {
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left(), top),
                    size(bounds.size.width, px(row.height)),
                ),
                rgb(self.palette.syntax.current_line),
            ));
        }
        if let Some((y, alpha)) = frame.pulse_row
            && top == y
        {
            let glow = Hsla::from(rgb(surfaces.jump_beacon));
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
        if inserted || deleted {
            let (bg, tint, sign) = if inserted {
                (surfaces.diff_inserted, ui.diagnostic_success, "+")
            } else {
                (surfaces.diff_deleted, ui.diagnostic_error, "−")
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left(), top),
                    size(bounds.size.width, px(row.height)),
                ),
                rgb(bg),
            ));
            window.paint_quad(fill(
                Bounds::new(point(bounds.left(), top), size(px(2.), px(row.height))),
                rgb(tint),
            ));
            let sign = row.sign.get_or_init(|| {
                let mut run = window.text_style().to_run(sign.len());
                run.color = rgb(ui.text_primary).into();
                Box::new(
                    window
                        .text_system()
                        .shape_line(sign.into(), px(13.), &[run], None),
                )
            });
            paint_text(
                sign,
                viewport.left() - px(10.) - sign.width * 0.5,
                top + px(row.baseline),
                window,
                cx,
            );
        }
        if !numbered {
            return;
        }
        if !reviewing && let Some(closed) = self.fold_state(row.lines.start) {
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
        let emphasized = active || inserted || deleted;
        let line = row.labels[usize::from(emphasized)].get_or_init(|| {
            let label = if row.lines.len() == 1 {
                (row.lines.start + 1).to_string()
            } else {
                format!("{}–{}", row.lines.start + 1, row.lines.end)
            };
            let mut run = window.text_style().to_run(label.len());
            run.font = font.clone();
            run.color = rgb(if emphasized {
                ui.text_primary
            } else {
                surfaces.gutter_line_number
            })
            .into();
            let mut line = window.text_system().shape_line(
                label.clone().into(),
                number_size,
                std::slice::from_ref(&run),
                None,
            );
            let max = px((self.projection.gutter - 37.).max(1.));
            if line.width > max {
                let small = number_size * (max / line.width);
                line = window
                    .text_system()
                    .shape_line(label.into(), small, &[run], None);
            }
            Box::new(line)
        });
        let x = viewport.left() - px(if reviewing { 24. } else { 20. }) - line.width;
        paint_text(
            line,
            x,
            top + px((row.height + f32::from(line.ascent - line.descent)) * 0.5),
            window,
            cx,
        );
        if let Some(item) = diagnostic {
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

    fn paint_caret(&self, caret: Bounds<Pixels>, pulse: Option<(usize, f32)>, window: &mut Window) {
        let surfaces = self.palette.surfaces;
        let ui = self.palette.ui;
        if let Some((_, alpha)) = pulse {
            let color = Hsla::from(rgb(surfaces.jump_beacon));
            let halo = caret.dilate(px(3. + 4. * (1. - alpha)));
            window.paint_quad(fill(halo, color.opacity(0.18 * alpha)).corner_radii(px(4.)));
            window.paint_quad(
                outline(halo, color.opacity(alpha), Default::default()).corner_radii(px(4.)),
            );
        }
        window.paint_quad(fill(caret, rgb(ui.text_primary)));
    }
}

struct ViewportPaint {
    bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    selected: Range<usize>,
    pulse_row: Option<(Pixels, f32)>,
    font_size: Pixels,
    reviewing: bool,
}

#[derive(Clone, Copy)]
struct RowPaint<'a> {
    row: &'a Row,
    top: Pixels,
    x: Pixels,
}

impl RowPaint<'_> {
    fn baseline(self) -> Pixels {
        self.top + px(self.row.baseline)
    }

    fn rect(self, left: f32, width: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(self.x + px(left), self.top),
            size(px(width.max(1.)), px(self.row.height)),
        )
    }
}

struct GutterRow<'a> {
    active: bool,
    numbered: bool,
    inserted: bool,
    deleted: bool,
    diagnostic: Option<&'a DiagnosticItem>,
}

struct SourcePaint<'a> {
    visible: Range<usize>,
    diagnostic: Option<(Pixels, &'a DiagnosticItem)>,
}

struct ContentPaint<'a> {
    frame: &'a ViewportPaint,
    palette: &'a Palette,
    find: &'a super::find::State,
    decorations: &'a super::DocumentDecorationState,
    committed: &'a super::Rope,
    preedit: Option<&'a super::buffer::Preedit>,
    review: &'a super::diff::Review,
    marked: Option<&'a Range<usize>>,
    shift: super::buffer::EditShift<'static>,
    beacon: Hsla,
    active_fill: Hsla,
    accent: Hsla,
}

impl<'a> ContentPaint<'a> {
    fn prepare_row(
        &self,
        geom: RowPaint<'_>,
        active: bool,
        last_numbered: &mut Option<usize>,
        bulb_visible: impl FnOnce() -> bool,
    ) -> (GutterRow<'a>, Option<SourcePaint<'a>>) {
        let RowPaint { row, x, .. } = geom;
        if row.kind != RowKind::Source {
            return (
                GutterRow {
                    active,
                    numbered: false,
                    inserted: false,
                    deleted: matches!(row.kind, RowKind::Deleted(_)),
                    diagnostic: None,
                },
                None,
            );
        }
        let numbered = *last_numbered != Some(row.lines.start) || row.lines.len() != 1;
        if numbered {
            *last_numbered = Some(row.lines.start);
        }
        let label_x = x + px(row.width + 16.);
        let viewport = self.frame.viewport;
        let label = row.end_of_line && label_x >= viewport.left() && label_x < viewport.right();
        let diagnostic = if label || numbered {
            self.decorations
                .diagnostics
                .visible(row.lines.clone(), self.committed, self.preedit)
        } else {
            None
        };
        let inserted = self.frame.reviewing
            && self.review.applied_in_line(
                self.committed.line_start_offset(row.lines.start)
                    ..self.committed.line_start_offset(row.lines.end),
            );
        let gutter = GutterRow {
            active,
            numbered,
            inserted,
            deleted: false,
            diagnostic: diagnostic.filter(|_| numbered && !(active && bulb_visible())),
        };
        let source = SourcePaint {
            visible: self.preedit.map_or_else(
                || row.source.clone(),
                |p| p.source_window(self.committed.len(), row.source.clone()),
            ),
            diagnostic: diagnostic.filter(|_| label).map(|item| (label_x, item)),
        };
        (gutter, Some(source))
    }

    fn paint_content_pass(
        &self,
        geom: RowPaint<'_>,
        source: Option<SourcePaint<'_>>,
        uploads: &mut super::vector::Uploads,
        window: &mut Window,
        cx: &mut App,
    ) {
        let row = geom.row;
        let rect = |left, width| geom.rect(left, width);
        let ui = self.palette.ui;
        let font_size = self.frame.font_size;
        let selected = &self.frame.selected;
        let shift = &self.shift;
        let beacon = self.beacon;
        let active_fill = self.active_fill;
        let inactive_fill = beacon.opacity(0.15);
        if self.frame.reviewing {
            review::paint_emphasis(self.review, self.palette, geom, window);
        }
        if source.is_some() && !selected.is_empty() {
            fragments(row, selected, |l, w| {
                window.paint_quad(fill(rect(l, w), rgb(ui.accent_selected)))
            });
            if row.end_of_line && selected.start <= row.source.end && selected.end > row.source.end
            {
                window.paint_quad(fill(
                    rect(row.width, f32::from(font_size) * 0.5),
                    rgb(ui.accent_selected),
                ));
            }
        }
        if let Some(SourcePaint { visible, .. }) = &source {
            for (r, active) in self.find.result.touching(visible.clone()) {
                let Some(r) = shift.projected_range(&r) else {
                    continue;
                };
                let mut paint = |left, width| {
                    let bounds = rect(left, width);
                    window.paint_quad(fill(
                        bounds,
                        if active { active_fill } else { inactive_fill },
                    ));
                    if active {
                        window.paint_quad(
                            outline(bounds, beacon, Default::default()).corner_radii(px(2.)),
                        );
                    }
                };
                fragments(row, &r, &mut paint);
                if row.end_of_line && r.start <= row.source.end && r.end > row.source.end {
                    paint(row.width, f32::from(font_size) * 0.5);
                } else if r.is_empty()
                    && (row.source.contains(&r.start)
                        || row.end_of_line && r.start == row.source.end)
                {
                    paint(row.caret(r.start), 2.);
                }
            }
        }
        self.paint_row_pieces(geom, uploads, window, cx);
        if let Some(source) = source {
            self.paint_row_decorations(geom, source, window, cx);
        }
    }

    fn paint_row_pieces(
        &self,
        geom: RowPaint<'_>,
        uploads: &mut super::vector::Uploads,
        window: &mut Window,
        cx: &mut App,
    ) {
        let RowPaint { row, top, x } = geom;
        let viewport = self.frame.viewport;
        let baseline = geom.baseline();
        let surfaces = self.palette.surfaces;
        let strike = if matches!(row.kind, RowKind::Deleted(_)) {
            deleted_row_strike_span(row)
        } else {
            None
        };
        for piece in &row.pieces {
            let left = x + px(piece.x);
            if left > viewport.right() || left + px(piece.width) < viewport.left() {
                continue;
            }
            match &piece.ink {
                Ink::Text(line, _) => paint_text(line, left, baseline, window, cx),
                Ink::Tab => {}
                Ink::Math(list) => list.paint(point(left, baseline), window, uploads),
                Ink::Hint(line, parameter) => {
                    let x = left + px(if *parameter { 0. } else { 2. });
                    let height = (line.ascent + line.descent + px(2.))
                        .max(px(16.))
                        .min(px(row.height));
                    let top = (baseline - line.ascent - px(1.))
                        .clamp(top, top + (px(row.height) - height));
                    let area = Bounds::new(point(x, top), size(px(piece.width - 2.), height));
                    window.paint_quad(
                        fill(area, rgb(surfaces.inlay_bg)).corner_radii(px(ROW_RADIUS)),
                    );
                    paint_text(line, x + px(4.), baseline, window, cx);
                }
                Ink::Badge { line, lift, .. } => {
                    let y = baseline - px(*lift);
                    let area = Bounds::new(
                        point(left, y - line.ascent - px(1.)),
                        size(px(piece.width), line.ascent + line.descent + px(2.)),
                    );
                    window.paint_quad(
                        fill(area, rgb(surfaces.inlay_bg)).corner_radii(px(ROW_RADIUS)),
                    );
                    paint_text(line, left + px(6.), y, window, cx);
                }
            }
        }
        if let Some(span) = strike {
            self.paint_strike(x + span.start, span.end - span.start, baseline, window);
        }
    }

    fn paint_strike(&self, left: Pixels, width: Pixels, baseline: Pixels, window: &mut Window) {
        let scale = window.scale_factor().max(1.0);
        let thickness_dev = scale.floor().max(1.0);
        let y_dev = (f32::from(baseline - self.frame.font_size * 0.33) * scale).round();
        window.paint_quad(fill(
            Bounds::new(
                point(left, px(y_dev / scale)),
                size(width, px(thickness_dev / scale)),
            ),
            rgb(self.palette.ui.diagnostic_error),
        ));
    }

    fn paint_row_decorations(
        &self,
        geom: RowPaint<'_>,
        source: SourcePaint<'_>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let RowPaint { row, x, .. } = geom;
        let SourcePaint {
            visible,
            diagnostic,
        } = source;
        let ui = self.palette.ui;
        let font_size = self.frame.font_size;
        let baseline = geom.baseline();
        let rect = |left, width| geom.rect(left, width);
        let shift = &self.shift;
        let accent = self.accent;
        if let Some(marked) = self.marked {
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
        if let Some((label_x, item)) = diagnostic {
            let shape = |message: String| {
                let mut run = window.text_style().to_run(message.len());
                run.color = diagnostics::color(ui, item.severity);
                window
                    .text_system()
                    .shape_line(message.into(), font_size * 0.85, &[run], None)
            };
            let mut cache = row.diagnostic.borrow_mut();
            if let Some(line) = cached_diagnostic(
                &mut cache,
                self.decorations.diagnostics_serial,
                self.frame.viewport.right() - label_x,
                &item.message,
                shape,
            ) {
                paint_text(line, label_x, baseline, window, cx);
            }
        }
        if let Some(pair) = &self.decorations.pair {
            for range in pair {
                let Some(range) = shift.projected_range(range) else {
                    continue;
                };
                fragments(row, &range, |l, w| {
                    window.paint_quad(
                        outline(rect(l, w), accent, Default::default()).corner_radii(px(2.)),
                    )
                });
            }
        }
        let runs = &self.decorations.diagnostics.runs;
        let spans = &self.decorations.spans;
        let start = spans.partition_point(|s| s.range_utf8.end <= visible.start);
        for s in spans[start..]
            .iter()
            .take_while(|s| s.range_utf8.start < visible.end)
        {
            if s.role == super::SyntaxRole::Error
                && let Some(range) = shift.projected_range(&s.range_utf8)
            {
                let style = UnderlineStyle {
                    thickness: px(1.),
                    wavy: true,
                    color: Some(rgb(ui.diagnostic_error).into()),
                };
                fragments(row, &range, |l, w| {
                    window.paint_underline(point(x + px(l), baseline + px(2.)), px(w), &style)
                });
            }
        }
        let i = runs.partition_point(|(r, _)| r.end <= visible.start);
        for (range, severity) in &runs[i..] {
            if range.start >= visible.end {
                break;
            }
            let Some(range) = shift.projected_range(range) else {
                continue;
            };
            let style = UnderlineStyle {
                thickness: px(1.),
                wavy: true,
                color: Some(diagnostics::color(ui, *severity)),
            };
            fragments(row, &range, |l, w| {
                window.paint_underline(point(x + px(l), baseline + px(2.)), px(w), &style)
            });
        }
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
            .cursor(if self.chrome.over_rail() {
                gpui::CursorStyle::Arrow
            } else {
                gpui::CursorStyle::IBeam
            })
            .child(EditorElement {
                view: cx.entity(),
                font,
            });
        let popups = self.popups(window, cx);
        let root = self.events(root, cx);
        let drop_owner = cx.entity().downgrade();
        let editor = self
            .lookup_events(root, cx)
            .on_drag_move::<ExternalPaths>(cx.listener(Self::move_file_drop))
            .can_drop(move |data, _, cx| {
                data.downcast_ref::<ExternalPaths>().is_some_and(|paths| {
                    drop_owner
                        .upgrade()
                        .is_some_and(|editor| editor.read(cx).allows_file_drop(paths))
                })
            })
            .on_drop::<ExternalPaths>(cx.listener(Self::submit_file_drop))
            .on_file_drop_exit(cx.listener(|this, _, window, cx| {
                this.clear_drop_preview(window, cx);
            }))
            .id("typst-editor")
            .track_focus(&self.focus)
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !*inside {
                    this.leave_rail(cx);
                    this.leave_hover(cx)
                }
            }))
            .children(popups)
            .when_some(notice, |d, key| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .right_2()
                        .rounded(px(6.))
                        .p_2()
                        .bg(rgb(self.palette.surfaces.popup_bg))
                        .text_color(rgb(ui.diagnostic_warning))
                        .child(self.strings.text(key).to_owned()),
                )
            });
        self.doc_copy_scope(editor, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typeditor_theme::{
        contracts::{SyntaxRole, ThemeMode},
        tokens::Theme,
    };

    const SYNTAX_ROLES: [SyntaxRole; 19] = {
        use SyntaxRole::*;
        [
            Text,
            Heading,
            Strong,
            Emphasis,
            Reference,
            Label,
            MathDelimiter,
            MathOperator,
            MathSymbol,
            MathVariable,
            Number,
            Keyword,
            Function,
            String,
            Comment,
            Raw,
            Link,
            Punctuation,
            Error,
        ]
    };

    #[test]
    fn hunk_comment_anchor_tracks_the_visible_action_row() {
        use crate::view::{
            ReviewHunkAction,
            tests::{applied_hunk, mounted},
        };

        let source = "new\nnext\n";
        let (_app, mut visual, editor) = mounted(source);
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert_eq!(v.hunk_comment_anchor(7), None);
                v.set_applied_diff(
                    vec![
                        applied_hunk(source, 7, 0..3, "old"),
                        applied_hunk(source, 9, 4..8, "previous"),
                    ],
                    w,
                    cx,
                );
                assert_eq!(v.hunk_comment_anchor(7), None);
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                let (row, top) = v
                    .projection
                    .rows()
                    .find(|(row, _)| row.kind == RowKind::Actions(7))
                    .expect("visible action row");
                let viewport = v.projection.viewport;
                let origin = point(viewport.left(), top);
                let row_bounds = Bounds::new(origin, size(viewport.size.width, px(row.height)));
                assert_eq!(v.hunk_comment_anchor(7), Some((row_bounds, viewport)));
                assert_eq!(v.hunk_comment_anchor(8), None);

                v.ime.composing = true;
                assert_eq!(v.hunk_comment_anchor(7), None);
                v.ime.composing = false;

                v.projection.viewport.size.height = top - viewport.top() + px(5.);
                let clipped = Bounds::new(origin, size(viewport.size.width, px(5.)));
                assert_eq!(
                    v.hunk_comment_anchor(7),
                    Some((clipped, v.projection.viewport))
                );
                v.projection.viewport.size.height = top - viewport.top();
                assert_eq!(v.hunk_comment_anchor(7), None);
                assert_eq!(v.hunk_comment_viewport(), v.projection.viewport);

                v.projection.viewport = viewport;
                v.projection.viewport.size.width = px(0.);
                assert_eq!(v.hunk_comment_anchor(7), None);
                v.projection.viewport = viewport;

                // Keep the old frame while a full projection rebuild is pending.
                v.projection.invalidate();
                assert!(v.review_hunk_action(ReviewHunkAction::Keep(7), w, cx));
                assert!(
                    v.projection
                        .rows()
                        .any(|(row, _)| row.kind == RowKind::Actions(7))
                );
                assert_eq!(v.hunk_comment_anchor(7), None);
                assert!(v.hunk_comment_anchor(9).is_some());
            });
        });
    }

    #[test]
    fn deleted_text_strike_span_uses_trimmed_utf8_boundaries() {
        use crate::view::tests::mounted;

        let (_app, mut visual, _editor) = mounted("source");
        visual.update(|window, _| {
            let shape = |text: &'static str| {
                let run = window.text_style().to_run(text.len());
                window
                    .text_system()
                    .shape_line(text.into(), px(12.), &[run], None)
            };
            for (text, start, end) in [
                ("    title: text  ", 4, 15),
                ("    title: [螺旋波等离子体模式转化],  ", 4, 47),
                ("\t\ttitle", 2, 7),
                ("\u{2003}字\u{00a0}", 3, 6),
                ("plain", 0, 5),
            ] {
                let line = shape(text);
                let expected = line.x_for_index(start)..line.x_for_index(end);
                assert!(expected.start < expected.end, "{text:?}");
                assert_eq!(deleted_text_strike_span(&line), Some(expected), "{text:?}");
            }
            for text in ["", " \t\u{2003}"] {
                assert_eq!(deleted_text_strike_span(&shape(text)), None, "{text:?}");
            }
        });
    }

    #[test]
    fn deleted_strike_covers_reordered_rtl_and_mixed_glyphs() {
        for (text, glyphs, expected) in [
            (" אב ", [5, 3, 1, 0], 10..30),
            (" سص ", [5, 3, 1, 0], 10..30),
            ("Aאב界", [0, 3, 1, 5], 0..40),
        ] {
            let bytes = strike_bytes(text.char_indices(), text.char_indices().rev()).unwrap();
            let glyphs = glyphs
                .into_iter()
                .enumerate()
                .map(|(column, byte)| (byte, px(column as f32 * 10.)));
            assert_eq!(
                glyph_strike_span(glyphs, bytes, px(40.)),
                Some(px(expected.start as f32)..px(expected.end as f32)),
                "{text:?}",
            );
        }
    }

    #[test]
    fn strike_encloses_bidi_subset_and_normalizes_reversed_edges() {
        let glyphs = [(0, 0.), (3, 10.), (1, 20.), (5, 30.)];
        assert_eq!(
            glyph_strike_span(
                glyphs.into_iter().map(|(byte, x)| (byte, px(x))),
                0..3,
                px(40.)
            ),
            Some(px(0.)..px(30.)),
        );
        let mut span = None;
        extend_strike(&mut span, px(20.), px(10.));
        extend_strike(&mut span, px(5.), px(5.));
        assert_eq!(span, Some(px(10.)..px(20.)));
    }

    #[test]
    fn continuation_diagnostic_fits_cjk_and_narrow_splits_without_changing_rows() {
        use crate::view::tests::mounted;
        let src = "很长的中文段落 ".repeat(25);
        let (app, mut visual, editor) = mounted(&src);
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                v.set_soft_wrap(true, w, cx);
                v.decorations.diagnostics = std::sync::Arc::new(diagnostics::Index::build(
                    &v.path,
                    &v.committed,
                    &[DiagnosticItem {
                        file_path: Some(v.path.clone()),
                        severity: Severity::Error,
                        line: None,
                        col: None,
                        byte_range: Some(0..3),
                        message: "unknown variable: diff".into(),
                        hints: vec![],
                    }],
                ));
                cx.notify();
            })
        });
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            let rows = v.projection.rows().map(|(row, _)| row).collect::<Vec<_>>();
            assert!(rows.len() > 1);
            let (last, first) = rows.split_last().expect("continuation");
            assert!(last.end_of_line && first.iter().all(|r| r.diagnostic.borrow().is_none()));
            let cached = last.diagnostic.borrow();
            let line = &cached.as_ref().expect("cached full diagnostic").full;
            assert_eq!(line.text.as_str(), "unknown variable: diff");
        });
        visual.update(|w, _| {
            let shape = |s: String| {
                let run = w.text_style().to_run(s.len());
                w.text_system().shape_line(s.into(), px(12.), &[run], None)
            };
            let line = shape("中文e\u{301}诊断信息".into());
            let mut cache = None;
            let mut fit =
                |width| cached_diagnostic(&mut cache, 0, width, line.text.as_str(), shape).cloned();
            assert!(fit(px(1.)).is_none());
            assert!(fit(shape("中…".into()).width - px(0.1)).is_none());
            for sample in ["中…", "中文…", "中文e\u{301}…"] {
                let width = shape(sample.into()).width + px(0.1);
                assert_eq!(fit(width).expect("elision").text.as_str(), sample);
            }
            let narrow = fit(line.width - px(0.1)).expect("elide");
            assert!(narrow.width < line.width && narrow.text.ends_with('…'));
            assert_eq!(fit(line.width + px(0.1)).expect("full").text, line.text);
        });
    }

    #[test]
    fn diagnostic_cache_reuses_fitted_and_unfittable_rows() {
        use crate::view::tests::mounted;
        use std::cell::Cell;

        let (_app, mut visual, editor) = mounted("source");
        visual.update(|window, cx| {
            let view = editor.read(cx);
            let (row, _) = view.projection.rows().next().expect("mounted source row");
            let mut cache = row.diagnostic.borrow_mut();
            let original = "diagnostic message for a long editor row";
            let replacement = "replacement diagnostic message for an editor row";
            let shape = |text: String| {
                let run = window.text_style().to_run(text.len());
                window
                    .text_system()
                    .shape_line(text.into(), px(12.), &[run], None)
            };
            let narrow = shape("…".into()).width * 0.5;
            let small = shape("diagnostic…".into()).width + px(0.1);
            let medium = shape("diagnostic message…".into()).width + px(0.1);
            let wide = shape(original.into()).width + px(1.);
            let calls = Cell::new(0);
            let full_shapes = Cell::new(0);
            let mut fit = |serial, room, message| {
                cached_diagnostic(&mut cache, serial, room, message, |text| {
                    calls.set(calls.get() + 1);
                    if text == original || text == replacement {
                        full_shapes.set(full_shapes.get() + 1);
                    }
                    shape(text)
                })
                .map(|line| line.text.clone())
            };

            let first = fit(1, small, original).expect("fitted diagnostic");
            assert!(first.ends_with('…'));
            let count = calls.get();
            assert_eq!(fit(1, small, original).as_ref(), Some(&first));
            assert_eq!(calls.get(), count);
            assert_eq!(full_shapes.get(), 1);

            assert!(fit(1, narrow, original).is_none());
            assert_eq!(calls.get(), count + 1);
            assert!(fit(1, narrow, original).is_none());
            assert_eq!(calls.get(), count + 1);

            assert_eq!(
                fit(1, wide, original).expect("full diagnostic").as_str(),
                original
            );
            assert_eq!(calls.get(), count + 1);
            let wider = fit(1, medium, original).expect("wider fitted diagnostic");
            assert!(wider.ends_with('…') && wider.len() > first.len());
            assert!(calls.get() > count + 1);
            assert_eq!(full_shapes.get(), 1);
            let count = calls.get();
            assert_eq!(fit(1, medium, original).as_ref(), Some(&wider));
            assert_eq!(calls.get(), count);

            let updated = fit(2, medium, replacement).expect("updated fitted diagnostic");
            assert!(updated.starts_with("replacement") && updated.ends_with('…'));
            assert!(calls.get() > count);
            assert_eq!(full_shapes.get(), 2);
            let count = calls.get();
            assert_eq!(fit(2, medium, replacement).as_ref(), Some(&updated));
            assert_eq!(calls.get(), count);
        });
    }

    fn contrast(foreground: Rgb, background: Rgb) -> f64 {
        fn luminance(color: Rgb) -> f64 {
            let [_, r, g, b] = color.to_be_bytes().map(|channel| {
                let c = f64::from(channel) / 255.;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        let fg = luminance(foreground);
        let bg = luminance(background);
        (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
    }

    #[test]
    fn deleted_strike_preserves_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let palette = Palette::new(&Theme::new(mode));
            let surfaces = palette.surfaces;
            for background in [
                surfaces.diff_inserted,
                surfaces.diff_inserted_emphasis,
                surfaces.diff_deleted,
                surfaces.diff_deleted_emphasis,
            ] {
                let ratio = contrast(palette.ui.text_primary, background);
                assert!(
                    ratio >= 4.5,
                    "{mode:?} text on #{background:06X}: {ratio}:1"
                );
                let ratio = contrast(palette.ui.diagnostic_error, background);
                assert!(
                    ratio >= 4.5,
                    "{mode:?} deletion strike on #{background:06X}: {ratio}:1"
                );
                for role in SYNTAX_ROLES {
                    let fg = crate::view::projection::shape::color(palette.syntax, role);
                    let ratio = contrast(fg, background);
                    assert!(
                        ratio >= 4.5,
                        "{mode:?} {role:?} on #{background:06X}: {ratio}:1"
                    );
                }
            }
            for (base, emphasis) in [
                (surfaces.diff_inserted, surfaces.diff_inserted_emphasis),
                (surfaces.diff_deleted, surfaces.diff_deleted_emphasis),
            ] {
                let ratio = contrast(emphasis, base);
                assert!(
                    ratio >= 1.30,
                    "{mode:?} emphasis #{emphasis:06X} against base #{base:06X}: {ratio}:1"
                );
            }
        }
    }

    #[test]
    fn review_action_icons_preserve_contrast_in_each_pointer_state() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let palette = Palette::new(&Theme::new(mode));
            let fills = review::toolbar_fills(&palette);
            let outer_ratio = contrast(palette.surfaces.focus, fills[0]);
            assert!(
                outer_ratio >= 3.2,
                "{mode:?} focus against toolbar surface: {outer_ratio}:1"
            );
            for (state, background) in ["rest", "hover", "pressed"].into_iter().zip(fills) {
                let ratio = contrast(palette.ui.text_primary, background);
                assert!(
                    ratio >= 4.5,
                    "{mode:?} {state} icon on #{background:06X}: {ratio}:1"
                );
                let ratio = contrast(palette.surfaces.focus, background);
                assert!(
                    ratio >= 3.2,
                    "{mode:?} {state} focus against #{background:06X}: {ratio}:1"
                );
            }
        }
    }

    #[test]
    fn active_match_and_quickdoc_preserve_syntax_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let palette = Palette::new(&Theme::new(mode));
            let fill = active_match_bg(&palette);
            let base = palette.ui.bg_editor.to_be_bytes();
            let beacon = palette.surfaces.jump_beacon.to_be_bytes();
            for (i, channel) in fill.to_be_bytes().into_iter().enumerate() {
                let expected = 0.85 * f64::from(base[i]) + 0.15 * f64::from(beacon[i]);
                assert_eq!(channel, expected.round() as u8);
            }
            for role in SYNTAX_ROLES {
                let fg = palette.syntax.color(role);
                for background in [fill, palette.ui.bg_elevated, palette.ui.bg_editor] {
                    let ratio = contrast(fg, background);
                    assert!(
                        ratio >= 4.5,
                        "{mode:?} {role:?} on #{background:06X}: {ratio}:1"
                    );
                }
            }
        }
    }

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
