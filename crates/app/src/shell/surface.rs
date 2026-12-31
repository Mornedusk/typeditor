//! Shared workbench surfaces. Containers own their outer spacing. The frame
//! consumes the full remaining rectangle without changing child coordinates.
use super::*;
use typeditor_theme::contracts::ISLAND_RADIUS;

/// Keep component inputs in dialogs and prompt cards on the same focus
/// treatment as compound fields without changing the component's sizing.
#[derive(IntoElement)]
pub(super) struct TextField(pub Entity<InputState>, pub ThemeMode);

impl RenderOnce for TextField {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        interactive_field_border(
            div()
                .w_full()
                .min_w_0()
                .h_8()
                .rounded(px(BUTTON_RADIUS))
                .bg(rgb(self.1.surfaces().input_bg)),
            self.0.entity_id(),
            self.1,
            self.0.focus_handle(cx).is_focused(w),
        )
        .child(Input::new(&self.0).appearance(false).h_full())
    }
}

fn floating_card(theme: Theme) -> Div {
    typeditor_theme::tokens::popup_frame(theme.mode())
        .flex()
        .flex_col()
}

/// A departing overlay still paints its normal layout. Its hitboxes are
/// registered under an empty mask, without masking the actual paint pass.
pub(super) fn interactive(child: impl IntoElement, enabled: bool) -> AnyElement {
    let child = child.into_any_element();
    if enabled {
        child
    } else {
        PaintOnly(child).into_any_element()
    }
}

struct PaintOnly(AnyElement);
impl Element for PaintOnly {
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
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(w, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        w.with_content_mask(Some(ContentMask::default()), |w| self.0.prepaint(w, cx));
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(w, cx);
    }
}

/// Selection and comment overlays share positioning in window coordinates.
/// Use the measured content height, including wrapped action rows.
#[derive(Clone, Copy)]
pub(super) struct AnchorArea {
    pub first: Bounds<Pixels>,
    pub last: Bounds<Pixels>,
    pub bounds: Bounds<Pixels>,
}
impl AnchorArea {
    pub fn inset(mut self, w: &Window) -> Self {
        self.bounds = self
            .bounds
            .intersect(&Bounds::new(Default::default(), w.viewport_size()))
            .inset(px(4.));
        self
    }
    pub fn place(self, child: impl IntoElement, track: motion::Track, enabled: bool) -> AnyElement {
        let mut child = interactive(child, enabled);
        canvas(
            move |_, w, cx| {
                let b = self.bounds;
                let sz = child.layout_as_root(
                    size(
                        AvailableSpace::MaxContent,
                        AvailableSpace::Definite(b.size.height.max(px(0.))),
                    ),
                    w,
                    cx,
                );
                let shift = px(motion::offset(
                    typeditor_theme::contracts::MotionKind::Popover,
                    track,
                ));
                let x = (self.first.center().x - sz.width * 0.5)
                    .clamp(b.left(), (b.right() - sz.width).max(b.left()));
                let above = self.first.top() - b.top();
                let below = b.bottom() - self.last.bottom();
                let need = sz.height + px(6.);
                let top = if above >= need {
                    self.first.top() - need + shift
                } else if below >= need || self.last.center().y < b.center().y {
                    self.last.bottom() + px(6.) - shift
                } else {
                    self.last.top() - need + shift
                };
                let y = top.clamp(b.top(), (b.bottom() - sz.height).max(b.top()));
                child.prepaint_at(point(x, y), w, cx);
                child
            },
            |_, mut child, w, cx| child.paint(w, cx),
        )
        .absolute()
        .size_0()
        .into_any_element()
    }
}

pub(super) type RunAction = std::rc::Rc<dyn Fn(&mut Workbench, &mut Window, &mut Cx)>;
pub(super) struct ToolbarAction {
    id: &'static str,
    glyph: &'static str,
    label: String,
    pub shortcut: Option<String>,
    run: RunAction,
}
impl ToolbarAction {
    pub fn new(
        id: &'static str,
        glyph: &'static str,
        label: String,
        run: impl Fn(&mut Workbench, &mut Window, &mut Cx) + 'static,
    ) -> Self {
        Self {
            id,
            glyph,
            label,
            shortcut: None,
            run: std::rc::Rc::new(run),
        }
    }
}
pub(super) fn advance(w: &Window, text: &str, font_size: f32) -> Pixels {
    w.text_system()
        .shape_line(
            text.to_owned().into(),
            px(font_size),
            &[w.text_style().to_run(text.len())],
            None,
        )
        .width
        .ceil()
}
/// Fit the same label before and after selection, including fractional DPI.
pub(super) fn selectable_advance(w: &Window, cx: &App, text: &str, size: f32) -> Pixels {
    use gpui_component::ActiveTheme;
    let mut run = w.text_style().to_run(text.len());
    run.font.family = cx.theme().font_family.clone();
    let label = SharedString::from(text.to_owned());
    let mut width = px(0.);
    for weight in [FontWeight::NORMAL, FontWeight::SEMIBOLD] {
        run.font.weight = weight;
        width = width.max(
            w.text_system()
                .shape_line(label.clone(), px(size), std::slice::from_ref(&run), None)
                .width,
        );
    }
    let scale = w.scale_factor();
    (width * scale).ceil() / scale
}

impl Workbench {
    pub(super) fn floating_toolbar(
        &self,
        id: &'static str,
        area: AnchorArea,
        track: motion::Track,
        mut actions: Vec<ToolbarAction>,
        w: &Window,
        cx: &mut Cx,
    ) -> AnyElement {
        let area = area.inset(w);
        let width = area.bounds.size.width;
        if width < px(35.) || area.bounds.size.height < px(30.) || actions.is_empty() {
            return div().into_any_element();
        }
        let ui = self.ui();
        let mut bar = row()
            .id(id)
            .debug_selector(move || id.into())
            .occlude()
            .h(px(30.))
            .border_1()
            .border_color(rgb(ui.border_strong))
            .p(px(2.))
            .rounded(px(8.))
            .bg(rgb(self.theme.popup_bg()))
            .opacity(track.value())
            .shadow(vec![
                BoxShadow::new(
                    px(0.),
                    px(2.),
                    black().opacity(if self.theme.mode() == ThemeMode::Dark {
                        0.20
                    } else {
                        0.10
                    }),
                )
                .blur_radius(px(8.)),
            ])
            .text_color(rgb(ui.text_secondary))
            .text_size(px(12.))
            .line_height(px(16.));
        let minimum = px(5. + 30. * actions.len() as f32);
        if width < minimum {
            let more = if self.settings.english {
                "More"
            } else {
                "更多"
            };
            actions = vec![ToolbarAction::new(
                "selection-more",
                "more-horizontal",
                more.into(),
                move |s, w, cx| {
                    let rows = actions.iter().map(|a| {
                        menus::MenuRow::new(
                            a.label.clone(),
                            Some(a.glyph),
                            menus::Command::Toolbar(a.run.clone()),
                        )
                    });
                    s.open_menu(menus::ContextMenu::new(w.mouse_position(), rows), w, cx)
                },
            )];
        }
        // A row is either fully labelled or entirely icon-only.
        let required = actions.iter().fold(px(5.), |width, a| {
            width + px(35.) + advance(w, &a.label, 12.)
        });
        let show_labels = required <= width;
        for (i, a) in actions.into_iter().enumerate() {
            if i > 0 {
                bar = bar.child(
                    div()
                        .debug_selector(move || format!("{id}-divider-{i}"))
                        .w(px(1.))
                        .h(px(14.))
                        .bg(rgb(ui.border_subtle)),
                );
            }
            let run = a.run;
            let mouse = run.clone();
            let tooltip = a
                .shortcut
                .as_ref()
                .map_or_else(|| a.label.clone(), |key| format!("{}  {key}", a.label));
            let hover = self.theme.hover_surface(self.theme.popup_bg());
            let button = row()
                .id(a.id)
                .debug_selector(move || a.id.into())
                .tab_index(0)
                .icon_hint(tooltip)
                .h(px(24.))
                .px(px(7.))
                .map(|d| keyboard_focus(d, self.theme.mode()))
                .rounded(px(5.))
                .gap(px(5.))
                .cursor_pointer()
                .whitespace_nowrap()
                .hover(move |d| d.bg(rgb(hover)))
                .child(chrome::icon(a.glyph, 13., ui.text_secondary))
                .when(show_labels, |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("{}-label", a.id))
                            .child(a.label),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, w, cx| {
                        w.prevent_default();
                        cx.stop_propagation();
                        mouse(s, w, cx)
                    }),
                )
                .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
                    if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        run(s, w, cx)
                    }
                }));
            bar = bar.child(button);
        }
        area.place(bar, track, track.effectively_open())
    }
}

pub(super) enum PopoverOrigin {
    Top,
    Bottom,
    AnchoredBottom(f32),
    AnchoredTop(f32),
}

pub(super) fn popover(theme: Theme, track: motion::Track, origin: PopoverOrigin) -> Div {
    let dy = motion::offset(typeditor_theme::contracts::MotionKind::Popover, track);
    let card = floating_card(theme).opacity(track.value());
    match origin {
        PopoverOrigin::Top => card.relative().top(px(-dy)),
        PopoverOrigin::Bottom => card.relative().top(px(dy)),
        PopoverOrigin::AnchoredTop(top) => card.absolute().top(px(top - dy)),
        PopoverOrigin::AnchoredBottom(bottom) => card.absolute().bottom(px(bottom - dy)),
    }
}

pub(super) fn modal_shell(theme: Theme, track: motion::Track, dialog: Stateful<Div>) -> Div {
    let movement = motion::offset(typeditor_theme::contracts::MotionKind::Modal, track);
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(theme.mode().surfaces().modal_scrim_rgba).opacity(track.value()))
        .occlude()
        .child(dialog.relative().top(px(movement)).opacity(track.value()))
}

pub(super) struct IslandFrame {
    site: &'static std::panic::Location<'static>,
    theme: Theme,
    child: AnyElement,
}

#[track_caller]
pub(super) fn island(theme: Theme, child: impl IntoElement) -> IslandFrame {
    IslandFrame {
        site: std::panic::Location::caller(),
        theme,
        child: col()
            .size_full()
            .overflow_hidden()
            .child(child)
            .into_any_element(),
    }
}

/// GPUI snaps the four edges of each quad independently, with half-pixel
/// ties toward zero. Paths keep fractional coordinates, so anchor the arcs
/// to those same physical edges to avoid a fringe at fractional DPI.
fn snapped(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let edge = |v: Pixels| {
        let x = f32::from(v) * scale;
        px((x.abs() - 0.5).ceil().copysign(x) / scale)
    };
    Bounds::from_corners(bounds.origin.map(edge), bounds.bottom_right().map(edge))
}

/// Separate contours keep GPUI's path binning local to each corner, even
/// when the island spans an entire 4K window.
fn spandrels(bounds: Bounds<Pixels>, radius: Pixels) -> impl Iterator<Item = gpui::Path> {
    [
        (bounds.origin, radius, radius),
        (bounds.top_right(), -radius, radius),
        (bounds.bottom_right(), -radius, -radius),
        (bounds.bottom_left(), radius, -radius),
    ]
    .into_iter()
    .filter_map(move |(corner, dx, dy)| {
        let mut path = PathBuilder::fill();
        path.move_to(corner);
        path.line_to(corner + point(dx, px(0.)));
        // A reflected axis reverses the sweep. The center of the circle is
        // always one radius inward from both edges of the island.
        path.arc_to(
            point(radius, radius),
            px(0.),
            false,
            dx != dy,
            corner + point(px(0.), dy),
        );
        path.close();
        path.build().ok()
    })
}

// A Path clone shares the curves but paint_path bins them again. Isolate the
// overlay so GPUI can replay the already binned scene even as the child changes.
struct IslandTrim {
    bounds: Bounds<Pixels>,
    scale: f32,
    theme: Theme,
    radius: Pixels,
    paths: Vec<gpui::Path>,
}

impl Render for IslandTrim {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let trim = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let trim = trim.read(cx);
                let ui = trim.theme.ui();
                // The child's rectangular mask cannot clip opaque images to the
                // rounded frame. Keep this layer above those images on replay.
                window.paint_layer(|window| {
                    window.paint_quad(quad(
                        trim.bounds,
                        trim.radius,
                        transparent_black(),
                        px(1.),
                        rgb(ui.border_strong),
                        BorderStyle::default(),
                    ));
                    for path in &trim.paths {
                        window.paint_path(path.clone(), rgb(ui.bg_window));
                    }
                });
            },
        )
        .size_full()
    }
}

impl Element for IslandFrame {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::CodeLocation(*self.site))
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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
        let scale = window.scale_factor();
        let bounds = snapped(bounds, scale);
        let radius = px(ISLAND_RADIUS).min(bounds.size.width.min(bounds.size.height) / 2.);
        if radius <= px(0.) {
            return None;
        }
        // One entry per mounted island. Absolute coordinates matter when a
        // neighboring pane moves, even if this island's size is unchanged.
        let trim = window.with_element_state(id?, |previous: Option<Entity<IslandTrim>>, _| {
            let trim = previous
                .filter(|v| {
                    let old = v.read(cx);
                    old.bounds == bounds
                        && old.scale == scale
                        && old.theme.mode() == self.theme.mode()
                })
                .unwrap_or_else(|| {
                    cx.new(|_| IslandTrim {
                        bounds,
                        scale,
                        theme: self.theme,
                        radius,
                        paths: spandrels(bounds, radius).collect(),
                    })
                });
            (trim.clone(), trim)
        });
        let mut overlay = trim
            .cached(StyleRefinement::default().size_full())
            .into_any_element();
        overlay.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        Some(overlay)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        overlay: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let ui = self.theme.ui();
        let bounds = snapped(bounds, window.scale_factor());
        let radius = px(ISLAND_RADIUS).min(bounds.size.width.min(bounds.size.height) / 2.);
        window.paint_quad(fill(bounds, rgb(ui.bg_editor)).corner_radii(radius));
        self.child.paint(window, cx);
        if let Some(overlay) = overlay {
            overlay.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn floating_card_uses_popup_palette_and_elevation() {
        for (mode, alpha) in [(ThemeMode::Dark, 0.45), (ThemeMode::Light, 0.14)] {
            let mut card = floating_card(Theme::new(mode));
            let style = card.style();
            let palette = mode.surfaces();
            assert_eq!(style.background, Some(rgb(palette.popup_bg).into()));
            assert_eq!(
                style.border_color,
                Some(rgb(Theme::new(mode).ui().border_strong).into())
            );
            assert_eq!(
                style.box_shadow,
                Some(vec![
                    BoxShadow::new(px(0.), px(8.), black().opacity(alpha)).blur_radius(px(24.))
                ])
            );
        }
    }

    struct FullBleed(Theme);

    impl Render for FullBleed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(px(7.)).child(island(
                self.0,
                div()
                    .size_full()
                    .debug_selector(|| "opaque-child".into())
                    .bg(rgb(self.0.ui().accent_brand)),
            ))
        }
    }

    #[test]
    fn full_bleed_child_fills_rounded_frame() {
        let mut app = TestAppContext::single();
        let theme = Theme::default();
        let window = app.open_window(size(px(323.), px(197.)), |_, _| FullBleed(theme));
        let mut visual = VisualTestContext::from_window(*window, &app);
        visual.run_until_parked();
        let bounds = Bounds::new(point(px(7.), px(7.)), size(px(309.), px(183.)));
        #[cfg(debug_assertions)]
        assert_eq!(visual.debug_bounds("opaque-child"), Some(bounds));
        visual.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let index = quads
                .iter()
                .position(|q| q.background == rgb(theme.ui().accent_brand).into())
                .expect("the opaque child painted");
            let child = &quads[index];
            assert_eq!(child.bounds, bounds.scale(scale));
            assert_eq!(child.corner_radii, Corners::default());
            assert!(quads[..index].iter().any(|q| q.bounds == child.bounds
                && q.corner_radii.top_left == px(ISLAND_RADIUS).scale(scale)
                && q.background == rgb(theme.ui().bg_editor).into()));
            assert!(quads[index + 1..].iter().any(|q| q.bounds == child.bounds
                && q.border_color == rgb(theme.ui().border_strong).into()));
            assert_spandrels(bounds, scale);
        });
        app.quit();
    }

    #[test]
    fn island_trim_survives_redraw_but_tracks_resize_and_theme() {
        let mut app = TestAppContext::single();
        let builds = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = builds.clone();
        let _watch = app.update(|cx| {
            cx.observe_new::<IslandTrim>(move |trim, _, _| {
                assert_eq!(trim.paths.len(), 4);
                count.set(count.get() + 1);
            })
        });
        let window = app.open_window(size(px(323.), px(197.)), |_, _| {
            FullBleed(Theme::new(ThemeMode::Dark))
        });
        let mut visual = VisualTestContext::from_window(*window, &app);
        visual.run_until_parked();
        assert_eq!(builds.get(), 1);
        window.update(&mut app, |_, _, cx| cx.notify()).unwrap();
        visual.run_until_parked();
        assert_eq!(builds.get(), 1);
        visual.simulate_resize(size(px(431.), px(209.)));
        visual.run_until_parked();
        assert_eq!(builds.get(), 2);
        let light = Theme::new(ThemeMode::Light);
        window
            .update(&mut app, |view, _, cx| {
                view.0 = light;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(builds.get(), 3);
        visual.update(|w, _| {
            let bounds = Bounds::new(point(px(7.), px(7.)), size(px(417.), px(195.)));
            assert!(
                w.painted_quads()
                    .iter()
                    .any(|q| q.bounds == bounds.scale(w.scale_factor())
                        && q.border_color == rgb(light.ui().border_strong).into())
            );
        });
        app.quit();
    }

    #[test]
    fn fractional_scale_follows_snapped_quad_edges() {
        let bounds = Bounds::new(point(px(2.), px(3.)), size(px(113.), px(59.)));
        for scale in [1.25, 1.5, 1.75, 2.25] {
            let aligned = snapped(bounds, scale);
            assert_eq!(
                aligned.left().scale(scale),
                ScaledPixels((2. * scale - 0.5).ceil())
            );
            assert_spandrels(aligned, scale);
        }
    }

    // Test-support exposes painted quads but no scene paths. Bin the actual
    // overlay contours through GPUI's device-scale path renderer.
    fn assert_spandrels(bounds: Bounds<Pixels>, scale: f32) {
        let r = px(ISLAND_RADIUS);
        let origins = [
            bounds.origin,
            bounds.top_right() - point(r, px(0.)),
            bounds.bottom_right() - point(r, r),
            bounds.bottom_left() - point(px(0.), r),
        ];
        let paths = spandrels(bounds, r).collect::<Vec<_>>();
        assert_eq!(paths.len(), 4);
        for (index, (path, origin)) in paths.into_iter().zip(origins).enumerate() {
            let painted = PaintedPath::new(path, scale, ContentMask { bounds }, black().into());
            let mut paints = vec![];
            let mut curves = vec![];
            painted.append_to(&mut paints, &mut curves, &mut vec![]);
            let expected = Bounds::new(origin, size(r, r)).scale(scale);
            let actual = paints[0].bounds;
            assert!((actual.left().0 - expected.left().0).abs() < 0.01);
            assert!((actual.top().0 - expected.top().0).abs() < 0.01);
            assert!((actual.right().0 - expected.right().0).abs() < 0.01);
            assert!((actual.bottom().0 - expected.bottom().0).abs() < 0.01);
            let center = [
                expected.bottom_right(),
                expected.bottom_left(),
                expected.origin,
                expected.top_right(),
            ][index];
            // Evaluate GPUI's quadratic midpoints against the inward center.
            // An outward sweep has identical bounds but fails this check.
            let mut arcs = curves.iter().filter(|c| c.a != point(0., 0.)).peekable();
            assert!(arcs.peek().is_some());
            for c in arcs {
                let x = c.p0.x + 0.5 * c.b.x + 0.25 * c.a.x;
                let y = c.p0.y + 0.5 * c.b.y + 0.25 * c.a.y;
                let distance = (x - center.x.0).hypot(y - center.y.0);
                assert!((distance / scale - ISLAND_RADIUS).abs() < 0.1);
            }
        }
    }
}
