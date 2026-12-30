//! Shared workbench surfaces. Containers own their outer spacing. The frame
//! consumes the full remaining rectangle without changing child coordinates.
use super::*;
use typeditor_theme::contracts::ISLAND_RADIUS;

pub(super) trait FloatingCard: Styled {
    fn floating_card(self, theme: Theme) -> Self {
        let colors = theme.mode().surfaces();
        let alpha = match theme.mode() {
            ThemeMode::Dark => 0.45,
            ThemeMode::Light => 0.14,
        };
        self.rounded(px(POPOVER_RADIUS))
            .bg(rgb(colors.popup_bg))
            .border_1()
            .border_color(rgb(colors.popup_border))
            .shadow(vec![
                BoxShadow::new(px(0.), px(8.), black().opacity(alpha)).blur_radius(px(24.)),
            ])
    }
}
impl<T: Styled> FloatingCard for T {}

fn floating_card(theme: Theme) -> Div {
    col().floating_card(theme)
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

pub(super) fn modal_shell(theme: Theme, track: motion::Track, dialog: Div) -> Div {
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
    theme: Theme,
    child: AnyElement,
}

pub(super) fn island(theme: Theme, child: impl IntoElement) -> IslandFrame {
    IslandFrame {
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

impl Element for IslandFrame {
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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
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
        let ui = self.theme.ui();
        let bounds = snapped(bounds, window.scale_factor());
        let radius = px(ISLAND_RADIUS).min(bounds.size.width.min(bounds.size.height) / 2.);
        window.paint_quad(fill(bounds, rgb(ui.bg_editor)).corner_radii(radius));
        self.child.paint(window, cx);
        // The child's rectangular content mask cannot clip its opaque
        // canvas to the rounded quad. A separate layer also keeps GPUI
        // from batching these paths below an opaque child image.
        if radius > px(0.) {
            window.paint_layer(|window| {
                window.paint_quad(quad(
                    bounds,
                    radius,
                    transparent_black(),
                    px(1.),
                    rgb(ui.border_subtle),
                    BorderStyle::default(),
                ));
                for path in spandrels(bounds, radius) {
                    window.paint_path(path, rgb(ui.bg_window));
                }
            });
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
            assert_eq!(style.border_color, Some(rgb(palette.popup_border).into()));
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
            assert_spandrels(bounds, scale);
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
