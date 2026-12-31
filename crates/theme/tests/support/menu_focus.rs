use gpui::{App, Edges, InteractiveElement, VisualTestContext, div, px, rgb};
use gpui_component::{FocusableExt, button::Button};
use typeditor_theme::{contracts::ThemeMode, tokens::focus_ring_shadow};

pub fn assert_trigger(
    v: &mut VisualTestContext,
    id: &'static str,
    mode: ThemeMode,
    trigger: impl FnOnce(&App) -> Button,
) {
    let bounds = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
    v.simulate_keystrokes("tab");
    // Walk the actual window's tab order without depending on the number of
    // preceding controls in the current responsive layout.
    for _ in 0..64 {
        v.run_until_parked();
        let focused = v.update(|window, cx| {
            let scale = window.scale_factor();
            let frame = window.pixel_snap_bounds(bounds).scale(scale);
            if window.painted_quads().iter().any(|q| {
                q.bounds == frame
                    && q.border_color == rgb(0x3574f0).into()
                    && q.border_widths == Edges::all(window.pixel_snap(px(1.)).scale(scale))
            }) {
                return window.focused(cx);
            }
            window.focus_next(cx);
            None
        });
        if let Some(handle) = focused {
            assert_eq!(v.debug_bounds(id), Some(bounds), "{id} moved on focus");
            // GPUI exposes painted quads but not shadows under test-support.
            // Resolve the production trigger's focus-visible style with the
            // actual focused handle and keyboard input modality.
            v.draw(bounds.origin, bounds.size, |window, cx| {
                let trigger = trigger(cx);
                assert!(
                    !trigger.is_focus_ring_enabled(),
                    "{id} has a second focus ring"
                );
                let mut button = InteractiveElement::track_focus(trigger, &handle);
                let style = button.interactivity().compute_style(None, None, window, cx);
                assert_eq!(style.border_color, Some(rgb(0x3574f0).into()));
                assert_eq!(style.box_shadow, [focus_ring_shadow(mode)]);
                div()
            });
            return;
        }
    }
    let scale = v.update(|window, _| window.scale_factor());
    panic!("{id} never painted its keyboard focus border in {mode:?} at {scale}x");
}
