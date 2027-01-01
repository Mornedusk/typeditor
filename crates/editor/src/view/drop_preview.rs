use super::{AssetDropSource, EditorAssetDrop, EditorView, is_supported_image_path};
use gpui::{
    Bounds, BoxShadow, Context, DragMoveEvent, ExternalPaths, Hsla, Pixels, Point, ShapedLine,
    SharedString, Window, black, fill, point, px, quad, rgb, size,
};
use std::{ffi::OsString, path::Path, time::Instant};
use typeditor_theme::contracts::{CARD_RADIUS, MotionKind, MotionPhase, MotionTokens, TextKey};

#[derive(Default)]
pub(super) struct DropPreview {
    position: Option<Point<Pixels>>,
    label: SharedString,
    external_label: Option<ExternalLabel>,
    caret: LandingTrack,
    row_height: Pixels,
    visibility: typeditor_theme::contracts::MotionTransition,
    label_cache: Option<Box<LabelCache>>,
}

enum ExternalLabel {
    Name(OsString),
    Count(usize, String),
}

struct LabelCache {
    font: gpui::Font,
    font_size: Pixels,
    color: Hsla,
    room: Pixels,
    line: Option<ShapedLine>,
}

struct DropGeometry {
    viewport: Bounds<Pixels>,
    target: Bounds<Pixels>,
    caret: Point<Pixels>,
}

#[derive(Default)]
struct LandingTrack {
    current: Option<Point<Pixels>>,
    target: Option<Point<Pixels>>,
    last: Option<Instant>,
}

impl LandingTrack {
    fn sample(
        &mut self,
        target: Point<Pixels>,
        now: Instant,
        device_scale: f32,
        reduced: bool,
    ) -> Point<Pixels> {
        let Some(current) = self.current.filter(|_| !reduced) else {
            self.current = Some(target);
            self.target = Some(target);
            self.last = None;
            return target;
        };
        let tolerance = px(0.5 / device_scale);
        let spec = MotionTokens::standard().resolve(MotionKind::Micro, MotionPhase::Enter, false);
        let half_duration = f32::from(spec.duration_ms) / 2.;
        // Match the micro curve's remaining distance at its midpoint. An
        // exponential response keeps moving from the displayed position on retarget.
        let remaining = 1. - spec.curve.sample(0.5);
        let previous_target = self.target.unwrap_or(target);
        let advanced = self.last.map_or(current, |last| {
            let elapsed = now.saturating_duration_since(last).as_secs_f32() * 1000.;
            previous_target + (current - previous_target) * remaining.powf(elapsed / half_duration)
        });
        let distance = target - advanced;
        let settled = distance.x.abs().max(distance.y.abs()) <= tolerance;
        let next = if settled { target } else { advanced };
        self.current = Some(next);
        self.target = Some(target);
        self.last = (!settled).then_some(now);
        next
    }
}

fn supported_paths(paths: &ExternalPaths) -> impl Iterator<Item = &Path> {
    paths
        .paths()
        .iter()
        .map(std::path::PathBuf::as_path)
        .filter(|path| is_supported_image_path(path))
}

impl ExternalLabel {
    fn text(&self) -> SharedString {
        match self {
            Self::Name(name) => name.to_string_lossy().replace(['\r', '\n'], " ").into(),
            Self::Count(count, translation) => {
                translation.replace("{count}", &count.to_string()).into()
            }
        }
    }
}

impl EditorView {
    pub(super) fn has_drop_preview(&self) -> bool {
        self.drop_preview.position.is_some()
    }

    /// Show the proposed insertion for the given window-space pointer position.
    pub fn update_drop_preview(
        &mut self,
        position: Point<Pixels>,
        label: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.composing {
            self.clear_drop_preview(window, cx);
            return;
        }
        let preview = &mut self.drop_preview;
        if preview.position == Some(position) && preview.label == label {
            return;
        }
        let label_changed = preview.label != label;
        let target_changed = preview.position.replace(position).is_none_or(|before| {
            self.projection.drop_hit(before).1 != self.projection.drop_hit(position).1
        });
        if label_changed {
            preview.label = label;
            preview.label_cache = None;
        }
        if target_changed || label_changed {
            cx.notify();
        }
    }

    /// Begin dismissing the current preview.
    pub fn clear_drop_preview(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.drop_preview.position.is_some() {
            self.drop_preview.dismiss();
            cx.notify();
        }
    }

    /// Resolve a window-space position to the projected UTF-8 insertion offset.
    pub fn drop_offset_for_point(&self, position: Point<Pixels>) -> usize {
        self.projection.drop_hit(position).0
    }

    pub(super) fn move_file_drop(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = event.event.position;
        if self.ime.composing || !event.bounds.contains(&position) {
            self.clear_drop_preview(window, cx);
            return;
        }
        let Some(paths) = event.dragged_item().downcast_ref::<ExternalPaths>() else {
            return;
        };
        let mut images = supported_paths(paths);
        let Some(name) = images.next().and_then(Path::file_name) else {
            self.clear_drop_preview(window, cx);
            return;
        };
        let count = images.count() + 1;
        let translation = (count > 1).then(|| self.strings.text(TextKey::DropImagesCount));
        let cache = &mut self.drop_preview.external_label;
        let changed = match (cache.as_ref(), translation) {
            (Some(ExternalLabel::Name(previous)), None) => previous != name,
            (Some(ExternalLabel::Count(previous, previous_translation)), Some(translation)) => {
                *previous != count || previous_translation != translation
            }
            _ => true,
        };
        let label = if changed {
            let entry = match translation {
                Some(translation) => ExternalLabel::Count(count, translation.to_owned()),
                None => ExternalLabel::Name(name.to_owned()),
            };
            let text = entry.text();
            *cache = Some(entry);
            text
        } else {
            self.drop_preview.label.clone()
        };
        self.update_drop_preview(position, label, window, cx);
    }

    pub(super) fn allows_file_drop(&self, paths: &ExternalPaths) -> bool {
        !self.ime.composing && supported_paths(paths).next().is_some()
    }

    pub(super) fn submit_file_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_drop_preview(window, cx);
        if self.ime.composing {
            return;
        }
        let paths = supported_paths(paths)
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        if !paths.is_empty() {
            let offset = self.drop_offset_for_point(window.mouse_position());
            cx.emit(EditorAssetDrop {
                range: offset..offset,
                source: AssetDropSource::Paths(paths),
            });
        }
    }

    pub(super) fn paint_drop_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime.composing {
            if self.drop_preview.position.is_some() || self.drop_preview.visibility.value() > 0. {
                self.drop_preview = DropPreview::default();
            }
            return;
        }
        // A platform drag can end while another surface occludes the root hitbox.
        if self.drop_preview.external_label.is_some() && !cx.has_active_drag() {
            self.drop_preview.dismiss();
        }
        if self.drop_preview.position.is_none()
            && !self.drop_preview.visibility.is_active()
            && self.drop_preview.visibility.value() == 0.
        {
            return;
        }
        let viewport = self.projection.viewport;
        let target = self
            .drop_preview
            .position
            .and_then(|position| self.projection.drop_hit(position).1);
        let preview = &mut self.drop_preview;
        let now = cx.background_executor().now();
        let reduced = self.reduced || cx.reduce_motion();
        let fading = preview
            .visibility
            .sample(now, reduced, MotionKind::Popover, target.is_some());
        if fading {
            window.request_animation_frame();
        } else if preview.visibility.value() == 0. {
            *preview = DropPreview::default();
            return;
        }
        let Some(target) = target.or(preview
            .caret
            .target
            .map(|origin| Bounds::new(origin, size(px(1.), preview.row_height))))
        else {
            return;
        };
        preview.row_height = target.size.height;
        let scale = window.scale_factor();
        let caret = preview.caret.sample(target.origin, now, scale, reduced);
        if preview.caret.last.is_some() && !fading {
            window.request_animation_frame();
        }
        let opacity = preview.visibility.value();
        if opacity == 0. {
            return;
        }
        let accent = Hsla::from(rgb(self.palette.surfaces.focus));
        window.paint_quad(fill(
            Bounds::new(
                point(viewport.left(), target.top()),
                size(viewport.size.width, target.size.height),
            ),
            accent.opacity(0.13 * opacity),
        ));
        if let Some(slot) = slot_bounds(viewport, caret, target.size.height, scale) {
            window.paint_quad(fill(slot, accent.opacity(opacity)).corner_radii(px(1.)));
        }
        preview.paint_label(
            DropGeometry {
                viewport,
                target,
                caret,
            },
            self.palette,
            window,
            cx,
        );
    }
}

fn slot_bounds(
    viewport: Bounds<Pixels>,
    caret: Point<Pixels>,
    height: Pixels,
    scale: f32,
) -> Option<Bounds<Pixels>> {
    let width = px(2.);
    if viewport.size.width < width
        || caret.y >= viewport.bottom()
        || caret.y + height <= viewport.top()
    {
        return None;
    }
    let snap = |p: Pixels| px((f32::from(p) * scale).round() / scale);
    let x = snap(caret.x).clamp(viewport.left(), viewport.right() - width);
    let top = snap(caret.y).max(viewport.top());
    let bottom = snap(caret.y + height).min(viewport.bottom());
    (bottom > top).then(|| Bounds::new(point(x, top), size(width, bottom - top)))
}

const LABEL_MARGIN: Pixels = px(4.);
const LABEL_PADDING: Pixels = px(8.);

fn label_bounds(
    viewport: Bounds<Pixels>,
    landing: Bounds<Pixels>,
    caret: Point<Pixels>,
    dimensions: gpui::Size<Pixels>,
    slide: Pixels,
) -> Option<Bounds<Pixels>> {
    let safe = viewport.dilate(-LABEL_MARGIN);
    if dimensions.width > safe.size.width || dimensions.height > safe.size.height {
        return None;
    }
    let above = landing.top().min(caret.y) - LABEL_MARGIN - dimensions.height;
    let below = landing.bottom().max(caret.y + landing.size.height) + LABEL_MARGIN;
    let bottom_limit = safe.bottom() - dimensions.height;
    let y = if above >= safe.top() {
        (above - slide).max(safe.top())
    } else if below <= bottom_limit {
        (below + slide).min(bottom_limit)
    } else {
        // During a long glide, keep the label clear of the landing row even
        // if there is no room beyond both the displayed caret and that row.
        let above_landing = landing.top() - LABEL_MARGIN - dimensions.height;
        let below_landing = landing.bottom() + LABEL_MARGIN;
        if above_landing >= safe.top() {
            (above_landing - slide).clamp(safe.top(), bottom_limit)
        } else if below_landing <= bottom_limit {
            (below_landing + slide).max(safe.top())
        } else {
            return None;
        }
    };
    if y < safe.top() || y > bottom_limit {
        return None;
    }
    let x = (caret.x + LABEL_MARGIN).clamp(safe.left(), safe.right() - dimensions.width);
    Some(Bounds::new(point(x, y), dimensions))
}

impl DropPreview {
    fn dismiss(&mut self) {
        if self.visibility.value() == 0. {
            *self = Self::default();
        } else {
            self.position = None;
            self.external_label = None;
        }
    }

    fn paint_label(
        &mut self,
        geometry: DropGeometry,
        palette: super::Palette,
        window: &mut Window,
        cx: &mut Context<EditorView>,
    ) {
        let DropGeometry {
            viewport,
            target,
            caret,
        } = geometry;
        let opacity = self.visibility.value();
        let room = viewport.size.width - (LABEL_MARGIN + LABEL_PADDING) * 2.;
        if room <= px(0.) {
            return;
        }
        let font = window.text_style().font();
        let font_size = px(palette.metrics.ui_font_size);
        let color = Hsla::from(rgb(palette.ui.text_primary)).opacity(opacity);
        if self.label_cache.as_ref().is_none_or(|cache| {
            cache.font != font || cache.font_size != font_size || cache.room != room
        }) {
            let shape = |text: SharedString| {
                let mut run = window.text_style().to_run(text.len());
                run.color = color;
                window
                    .text_system()
                    .shape_line(text, font_size, &[run], None)
            };
            let full = shape(self.label.clone());
            let line = if full.width <= room {
                Some(full)
            } else {
                super::paint::fit_diagnostic(&full, room, |text| shape(text.into()))
            };
            let next = LabelCache {
                font,
                font_size,
                color,
                room,
                line,
            };
            if let Some(cache) = &mut self.label_cache {
                **cache = next;
            } else {
                self.label_cache = Some(Box::new(next));
            }
        }
        let Some(cache) = self.label_cache.as_mut() else {
            return;
        };
        let Some(line) = &mut cache.line else {
            return;
        };
        if cache.color != color {
            // GPUI reuses the layout for the same string and font runs and
            // builds the new color decoration inline. Keep the fitted string.
            let mut run = window.text_style().to_run(line.text.len());
            run.color = color;
            *line = window
                .text_system()
                .shape_line(line.text.clone(), font_size, &[run], None);
            cache.color = color;
        }
        let dimensions = size(
            line.width + LABEL_PADDING * 2.,
            line.ascent + line.descent + LABEL_MARGIN * 2.,
        );
        let Some(bounds) = label_bounds(
            viewport,
            target,
            caret,
            dimensions,
            px(self.visibility.offset()),
        ) else {
            return;
        };
        let radius = px(CARD_RADIUS);
        let shadow =
            BoxShadow::new(px(0.), px(2.), black().opacity(0.18 * opacity)).blur_radius(px(4.));
        window.paint_drop_shadows(bounds, radius.into(), &[shadow]);
        window.paint_quad(quad(
            bounds,
            radius,
            Hsla::from(rgb(palette.surfaces.popup_bg)).opacity(0.94 * opacity),
            px(1.),
            Hsla::from(rgb(palette.surfaces.focus)).opacity(0.58 * opacity),
            Default::default(),
        ));
        super::paint::paint_text(
            line,
            bounds.left() + LABEL_PADDING,
            bounds.top() + LABEL_MARGIN + line.ascent,
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{FileDropEvent, VisualTestContext};
    use std::{path::PathBuf, sync::Arc, time::Duration};
    use typeditor_theme::contracts::{I18nBundle, Locale};

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    #[test]
    fn drop_preview_damps_both_axes_and_retargets_after_idle() {
        let mut track = LandingTrack::default();
        let start = Instant::now();
        let t = |ms| start + Duration::from_millis(ms);
        let origin = at(10., 20.);
        let destination = at(110., 220.);
        assert_eq!(track.sample(origin, t(0), 2., false), origin);
        assert!(track.last.is_none());
        assert_eq!(track.sample(destination, t(2000), 2., false), origin);
        let midpoint = track.sample(destination, t(2045), 2., false);
        assert_eq!(midpoint, at(97.5, 195.));
        assert_eq!(track.sample(origin, t(2045), 2., false), midpoint);
        let reversed = track.sample(origin, t(2090), 2., false);
        assert!(origin.x < reversed.x && reversed.x < midpoint.x);
        assert!(origin.y < reversed.y && reversed.y < midpoint.y);
        assert_eq!(track.sample(origin, t(2200), 2., false), origin);
        assert!(track.last.is_none());
        assert_eq!(track.sample(destination, t(4000), 2., true), destination);
        assert!(track.last.is_none());
    }

    #[test]
    fn drop_preview_animates_native_enter_and_exit_then_stops_scheduling() {
        let (app, mut visual, editor) = crate::view::tests::mounted("source");
        let position = app.read(|cx| editor.read(cx).projection.viewport.center());
        let frame = |visual: &mut VisualTestContext, ms| {
            visual.executor().advance_clock(Duration::from_millis(ms));
            let scheduled = visual.update(|window, cx| window.simulate_next_frame(cx));
            visual.run_until_parked();
            scheduled
        };
        let enter = FileDropEvent::Entered {
            position,
            paths: ExternalPaths([PathBuf::from("photo.png")].into_iter().collect()),
        };
        visual.simulate_event(enter.clone());
        assert!(frame(&mut visual, 16) > 0);
        let open = app.read(|cx| {
            let preview = &editor.read(cx).drop_preview;
            assert!(preview.visibility.is_active());
            assert!(preview.visibility.offset() > 0.);
            assert!(preview.label_cache.is_some());
            preview.visibility.value()
        });
        assert!(0. < open && open < 1.);

        visual.simulate_event(FileDropEvent::Exited);
        assert!(frame(&mut visual, 4) > 0);
        let closing = app.read(|cx| {
            let preview = &editor.read(cx).drop_preview;
            assert!(preview.position.is_none());
            assert!(preview.label_cache.is_some());
            preview.visibility.value()
        });
        assert!(0. < closing && closing < open);
        visual.simulate_event(enter);
        assert!(frame(&mut visual, 16) > 0);
        assert!(app.read(|cx| editor.read(cx).drop_preview.visibility.value()) > closing);
        assert!(frame(&mut visual, 181) > 0);
        assert_eq!(
            app.read(|cx| editor.read(cx).drop_preview.visibility.value()),
            1.
        );
        assert_eq!(frame(&mut visual, 16), 0);

        visual.simulate_event(FileDropEvent::Exited);
        assert!(frame(&mut visual, 16) > 0);
        assert!(frame(&mut visual, 181) > 0);
        app.read(|cx| {
            let preview = &editor.read(cx).drop_preview;
            assert_eq!(preview.visibility.value(), 0.);
            assert!(preview.label_cache.is_none());
            assert!(preview.caret.current.is_none());
        });
        assert_eq!(frame(&mut visual, 16), 0);
    }

    #[test]
    fn drop_preview_discards_unpainted_label_when_platform_drag_has_ended() {
        let (app, mut visual, editor) = crate::view::tests::mounted("source");
        visual.update(|window, cx| {
            assert!(!cx.has_active_drag());
            editor.update(cx, |view, cx| {
                let label = ExternalLabel::Name(PathBuf::from("photo.png").into_os_string());
                view.update_drop_preview(
                    view.projection.viewport.center(),
                    label.text(),
                    window,
                    cx,
                );
                view.drop_preview.external_label = Some(label);
                assert_eq!(view.drop_preview.visibility.value(), 0.);
            });
        });
        visual.run_until_parked();
        app.read(|cx| {
            let preview = &editor.read(cx).drop_preview;
            assert!(preview.position.is_none());
            assert!(preview.external_label.is_none());
            assert!(preview.label.is_empty());
            assert!(preview.label_cache.is_none());
        });
        assert_eq!(
            visual.update(|window, cx| window.simulate_next_frame(cx)),
            0
        );
    }

    #[test]
    fn drop_preview_clips_slot_and_places_label_clear_of_landing_row() {
        let viewport = Bounds::new(at(10., 10.), size(px(100.), px(80.)));
        let top = Bounds::new(at(10., 7.), size(px(1.), px(20.)));
        let bottom = Bounds::new(at(110., 85.), size(px(1.), px(20.)));
        let clipped = slot_bounds(viewport, top.origin, top.size.height, 1.25).expect("top slot");
        assert_eq!(clipped.top(), viewport.top());
        let clipped =
            slot_bounds(viewport, bottom.origin, bottom.size.height, 1.25).expect("bottom slot");
        assert_eq!(clipped.right(), viewport.right());
        assert_eq!(clipped.bottom(), viewport.bottom());
        assert!(slot_bounds(viewport, at(50., 90.), px(20.), 1.).is_none());
        let dimensions = size(px(72.), px(22.));
        for row in [top, bottom] {
            let label =
                label_bounds(viewport, row, row.origin, dimensions, px(4.)).expect("visible label");
            assert!(viewport.contains(&label.origin));
            assert!(label.right() < viewport.right());
            assert!(label.bottom() < viewport.bottom());
            assert!(!label.intersects(&row));
        }
        assert!(label_bounds(viewport, top, top.origin, size(px(101.), px(22.)), px(0.)).is_none());
        let short = Bounds::new(at(0., 0.), size(px(100.), px(22.)));
        assert!(label_bounds(short, top, top.origin, dimensions, px(0.)).is_none());
    }

    #[test]
    fn drop_preview_uses_pointer_row_at_shared_wrap_offset() {
        let (app, mut visual, editor) = crate::view::tests::mounted(&"x".repeat(320));
        visual.update(|window, cx| {
            editor.update(cx, |view, cx| view.set_soft_wrap(true, window, cx));
        });
        visual.run_until_parked();
        app.read(|cx| {
            let projection = &editor.read(cx).projection;
            let mut rows = projection.rows();
            let (first, first_y) = rows.next().expect("first wrapped row");
            let (second, second_y) = rows.next().expect("continuation");
            let byte = first.source.end;
            assert_eq!(second.source.start, byte);
            let first_end = point(
                projection.origin_x() + px(first.caret(byte) + 1.),
                first_y + px(first.height / 2.),
            );
            let second_start = point(
                projection.origin_x() + px(second.caret(byte)),
                second_y + px(second.height / 2.),
            );
            let (at, caret) = projection.drop_hit(first_end);
            assert_eq!(at, byte);
            assert_eq!(caret.expect("first row caret").top(), first_y);
            let (at, caret) = projection.drop_hit(second_start);
            assert_eq!(at, byte);
            assert_eq!(caret.expect("continuation caret").top(), second_y);
        });
    }

    #[test]
    fn drop_preview_external_events_filter_paths_and_use_submit_position() {
        let (mut app, mut visual, editor) = crate::view::tests::mounted("first\nsecond\n");
        visual.update(|_, cx| editor.update(cx, |view, _| view.set_reduce_motion(true)));
        let mut received = app.events::<EditorAssetDrop, _>(&editor);
        let (start, end) = app.read(|cx| {
            let editor = editor.read(cx);
            let center = |offset| {
                editor
                    .projection
                    .bounds(offset)
                    .expect("mounted row")
                    .center()
            };
            (center(1), center(8))
        });
        let paths = |names: &[&str]| ExternalPaths(names.iter().map(PathBuf::from).collect());

        visual.simulate_event(FileDropEvent::Entered {
            position: start,
            paths: paths(&["notes.typ", "photo.PNG"]),
        });
        assert!(app.read(|cx| editor.read(cx).has_drop_preview()));
        visual.simulate_event(FileDropEvent::Pending {
            position: at(-1., -1.),
        });
        assert!(!app.read(|cx| editor.read(cx).has_drop_preview()));
        visual.simulate_event(FileDropEvent::Pending { position: start });
        assert!(app.read(|cx| editor.read(cx).has_drop_preview()));
        visual.simulate_event(FileDropEvent::Exited);
        assert!(!app.read(|cx| editor.read(cx).has_drop_preview()));
        assert!(received.try_recv().is_err());

        visual.simulate_event(FileDropEvent::Entered {
            position: start,
            paths: paths(&["notes.typ"]),
        });
        assert!(!app.read(|cx| editor.read(cx).has_drop_preview()));
        visual.simulate_event(FileDropEvent::Submit { position: end });
        assert!(received.try_recv().is_err());

        visual.simulate_event(FileDropEvent::Entered {
            position: start,
            paths: paths(&["notes.typ", "photo.PNG", "diagram.svg"]),
        });
        app.read(|cx| {
            let view = editor.read(cx);
            assert!(view.has_drop_preview());
            assert!(matches!(
                view.drop_preview.external_label,
                Some(ExternalLabel::Count(2, _))
            ));
            assert_ne!(
                view.drop_offset_for_point(start),
                view.drop_offset_for_point(end)
            );
        });
        let expected = app.read(|cx| editor.read(cx).drop_offset_for_point(end));
        visual.simulate_event(FileDropEvent::Submit { position: end });
        assert!(!app.read(|cx| editor.read(cx).has_drop_preview()));
        let event = received.try_recv().expect("image paths drop");
        assert_eq!(event.range, expected..expected);
        let AssetDropSource::Paths(paths) = event.source else {
            panic!("expected image paths");
        };
        assert_eq!(
            paths,
            [PathBuf::from("photo.PNG"), PathBuf::from("diagram.svg")]
        );
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn drop_preview_updates_image_count_when_same_locale_override_changes() {
        let (app, mut visual, editor) = crate::view::tests::mounted("source");
        let locale = Locale::Custom("test".into());
        let set_translator = |visual: &mut VisualTestContext, json| {
            let bundle = I18nBundle::from_json(locale.clone(), json).unwrap();
            visual.update(|_, cx| {
                editor.update(cx, |view, cx| {
                    view.set_reduce_motion(true);
                    view.set_translator(Arc::new(bundle), cx);
                });
            });
        };
        let position = app.read(|cx| editor.read(cx).projection.viewport.center());
        set_translator(&mut visual, r#"{"DropImagesCount":"Images: {count}"}"#);
        visual.simulate_event(FileDropEvent::Entered {
            position,
            paths: ExternalPaths(["photo.png", "diagram.svg"].map(PathBuf::from).into()),
        });
        app.read(|cx| {
            let preview = &editor.read(cx).drop_preview;
            assert_eq!(&*preview.label, "Images: 2");
            assert!(preview.position.is_some());
        });

        set_translator(&mut visual, r#"{"DropImagesCount":"{count} files ready"}"#);
        visual.simulate_event(FileDropEvent::Pending { position });
        app.read(|cx| {
            let preview = &editor.read(cx).drop_preview;
            assert_eq!(&*preview.label, "2 files ready");
            assert!(preview.position.is_some());
        });
    }

    #[test]
    fn drop_preview_rejects_native_submit_outside_or_during_composition() {
        let (mut app, mut visual, editor) = crate::view::tests::mounted("source");
        let mut received = app.events::<EditorAssetDrop, _>(&editor);
        let position = app.read(|cx| editor.read(cx).projection.viewport.center());
        let enter = FileDropEvent::Entered {
            position,
            paths: ExternalPaths([PathBuf::from("photo.png")].into_iter().collect()),
        };

        visual.simulate_event(enter.clone());
        assert!(app.read(|cx| editor.read(cx).has_drop_preview()));
        visual.simulate_event(FileDropEvent::Submit {
            position: at(-1., -1.),
        });
        assert!(!app.read(|cx| editor.read(cx).has_drop_preview()));
        assert!(received.try_recv().is_err());

        visual.update(|window, cx| {
            editor.update(cx, |view, cx| {
                view.ime_update(0..0, "中文", None, window, cx)
            });
        });
        visual.simulate_event(enter);
        assert!(app.read(|cx| editor.read(cx).ime.composing));
        assert!(!app.read(|cx| editor.read(cx).has_drop_preview()));
        visual.simulate_event(FileDropEvent::Submit { position });
        assert!(received.try_recv().is_err());
    }
}
