use super::*;
use crate::tokens::tests::contrast;
use ::gpui::accesskit::{Action, Node, Toggled};

const MODES: [ThemeMode; 2] = [ThemeMode::Dark, ThemeMode::Light];

fn node(frame: &Stateful<Div>, role: Role) -> Node {
    assert_eq!(frame.a11y_role(), Some(role));
    let mut node = Node::new(role);
    frame.write_a11y_info(&mut node);
    node
}

fn check_ink(mode: ThemeMode, foreground: Rgb, fill: Rgb) {
    let ratio = contrast(foreground, fill);
    assert!(
        ratio >= 4.5,
        "{mode:?} #{foreground:06X} on #{fill:06X} scored {ratio:.4}"
    );
}

#[test]
fn button_variants_use_accessible_ink_in_all_pointer_states() {
    for mode in MODES {
        let theme = Theme::new(mode);
        let ui = theme.ui();
        for host in [
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_editor,
            ui.bg_elevated,
            ui.bg_canvas,
        ] {
            for variant in [
                ButtonVariant::Ghost,
                ButtonVariant::Outlined,
                ButtonVariant::Primary,
                ButtonVariant::Danger,
                ButtonVariant::DangerSolid,
            ] {
                let button = UiButton::new("button", mode, host, "Run").variant(variant);
                let paint = button.paint();
                let fills = [paint.background.unwrap_or(host), paint.hover, paint.pressed];
                assert_eq!(fills, variant.fills(mode, host));
                let hover = paint.hover_style(StyleRefinement::default());
                assert_eq!(hover.background, Some(rgb(fills[1]).into()));
                assert_eq!(
                    hover.border_color,
                    (variant == ButtonVariant::Outlined)
                        .then(|| rgb(mode.surfaces().control_border_hover).into())
                );
                for fill in fills {
                    check_ink(mode, paint.foreground, fill);
                    if matches!(variant, ButtonVariant::Primary | ButtonVariant::DangerSolid) {
                        assert!(
                            contrast(fill, host) >= 3.0,
                            "{mode:?} #{fill:06X} on #{host:06X}"
                        );
                    }
                }
                let frame = button.build();
                let button_node = node(&frame, Role::Button);
                assert!(button_node.supports_action(Action::Focus));
                assert_eq!(button_node.toggled(), None);

                let disabled = UiButton::new("disabled", mode, host, "Run")
                    .variant(variant)
                    .disabled("Unavailable");
                let paint = disabled.paint();
                assert_eq!(paint.hover_border, None);
                check_ink(mode, paint.foreground, paint.background.unwrap_or(host));
                let disabled_node = node(&disabled.build(), Role::Button);
                assert_eq!(disabled_node.description(), Some("Unavailable"));
                assert!(!disabled_node.supports_action(Action::Focus));
                assert!(!disabled_node.supports_action(Action::Click));
            }
        }
    }
}

#[test]
fn dark_primary_uses_the_cobalt_palette_without_an_outline() {
    let mode = ThemeMode::Dark;
    let host = Theme::new(mode).ui().bg_elevated;
    let button = UiButton::new("primary", mode, host, "Apply").variant(ButtonVariant::Primary);
    let paint = button.paint();
    assert_eq!(paint.background, Some(0x356CDA));
    assert_eq!([paint.hover, paint.pressed], [0x3C72DF, 0x336AD8]);
    assert_eq!(paint.foreground, 0xFFFFFF);
    assert_eq!(paint.border, None);
    assert!(contrast(0x356CDA, host) >= 3.10);
    assert_eq!(
        button.build().style().background,
        Some(rgb(0x356CDA).into())
    );
}

#[test]
fn danger_solid_uses_red_fills_white_ink_and_neutral_disabled_paint() {
    for (mode, fills) in [
        (ThemeMode::Dark, [0xC9434E, 0xCD454F, 0xC44149]),
        (ThemeMode::Light, [0xBA3740, 0xC53E47, 0xB0303A]),
    ] {
        let theme = Theme::new(mode);
        let ui = theme.ui();
        let host = ui.bg_elevated;
        let button =
            || UiButton::new("stop", mode, host, "Stop").variant(ButtonVariant::DangerSolid);
        let paint = button().paint();
        assert_eq!(
            [paint.background.unwrap_or(host), paint.hover, paint.pressed],
            fills
        );
        assert_eq!(paint.foreground, 0xFFFFFF);
        assert_eq!(paint.border, None);
        let rest = Some(rgb(fills[0]).into());
        assert_eq!(button().build().style().background, rest);
        assert_eq!(button().trigger().style().background, rest);

        let disabled = button().disabled("Unavailable");
        let paint = disabled.paint();
        assert_eq!(paint.background, None);
        assert_eq!(paint.foreground, ui.text_muted);
        assert_eq!(paint.border, Some(mode.surfaces().control_border));
        let mut disabled_trigger = disabled.trigger();
        let mut primary_trigger = UiButton::new("primary", mode, host, "Apply")
            .variant(ButtonVariant::Primary)
            .disabled("Unavailable")
            .trigger();
        let disabled_style = disabled_trigger.style();
        let primary_style = primary_trigger.style();
        assert_eq!(disabled_style.background, primary_style.background);
        assert_eq!(disabled_style.border_color, primary_style.border_color);
        assert_eq!(disabled_style.text.color, primary_style.text.color);
    }
}

#[test]
fn solid_button_keyboard_focus_separates_the_stroke_from_the_fill() {
    use super::buttons::primary_focus_style;
    use crate::tokens::{METRICS, focus_ring_shadow};

    for mode in MODES {
        let theme = Theme::new(mode);
        let ui = theme.ui();
        let focus = mode.surfaces().focus;
        for host in [
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_editor,
            ui.bg_elevated,
            ui.bg_canvas,
        ] {
            for variant in [ButtonVariant::Primary, ButtonVariant::DangerSolid] {
                let button = || UiButton::new("button", mode, host, "Run").variant(variant);
                let mut frame = button().build();
                assert_eq!(
                    frame.style().border_color,
                    Some(::gpui::transparent_black())
                );
                assert_eq!(frame.style().box_shadow, None);
                let mut trigger = button().trigger();
                assert_eq!(trigger.style().border_color, frame.style().border_color);
                assert_eq!(trigger.style().box_shadow, None);
            }
            let focused = primary_focus_style(StyleRefinement::default(), mode, host);
            assert_eq!(focused.border_color, Some(rgb(host).into()));
            let shadows = focused.box_shadow.expect("focus shadows");
            assert_eq!(shadows.len(), 2);
            assert_eq!(shadows[0], focus_ring_shadow(mode));
            let stroke = &shadows[1];
            assert_eq!(stroke.color, rgb(focus).into());
            assert_eq!(stroke.blur_radius, px(0.));
            assert_eq!(stroke.spread_radius, px(METRICS.focus_ring_width));
            assert!(!stroke.inset);
            assert!(contrast(focus, host) >= 3.2);
        }
    }
}

#[test]
fn checkbox_has_a_distinct_boundary_on_popup_and_panel_hosts() {
    for mode in MODES {
        let theme = Theme::new(mode);
        let s = mode.surfaces();
        for host in [s.popup_bg, theme.ui().bg_elevated] {
            let mut square = UiCheckbox::new("check", mode, host, "Option", true).square();
            let fill = if mode == ThemeMode::Dark && host == s.popup_bg {
                s.primary_hover
            } else {
                s.primary
            };
            assert_eq!(square.style().background, Some(rgb(fill).into()));
            let edge = s.primary_border.unwrap_or(fill);
            assert_eq!(square.style().border_color, Some(rgb(edge).into()));
            assert!(contrast(edge, host) >= 3.0);
            check_ink(mode, s.primary_button_fg, fill);

            let mut unchecked = UiCheckbox::new("uncheck", mode, host, "Option", false).square();
            assert_eq!(unchecked.style().background, Some(rgb(s.input_bg).into()));
            assert_eq!(
                unchecked.style().border_color,
                Some(rgb(s.checkbox_border).into())
            );
            for surface in [host, s.input_bg] {
                assert!(
                    contrast(s.checkbox_border, surface) >= 3.0,
                    "{mode:?} checkbox border on #{surface:06X}"
                );
            }
        }
    }
}

#[test]
fn segmented_toggles_are_tabs() {
    for mode in MODES {
        let theme = Theme::new(mode);
        let host = theme.ui().bg_elevated;
        for active in [false, true] {
            let tab = UiToggle::new("tab", mode, host, "Details", active)
                .variant(ToggleVariant::Segmented)
                .icon_only("chevron-right");
            let paint = tab.paint();
            for fill in [paint.background.unwrap_or(host), paint.hover, paint.pressed] {
                check_ink(mode, paint.foreground, fill);
            }
            let tab = node(&tab.build(), Role::Tab);
            assert_eq!(tab.label(), Some("Details"));
            assert_eq!(tab.is_selected(), Some(active));
            assert_eq!(tab.toggled(), None);

            let toggle = UiToggle::new("toggle", mode, host, "Details", active).build();
            assert_eq!(node(&toggle, Role::Button).toggled(), Some(active.into()));
        }
    }
}

#[test]
fn disclosures_use_neutral_fills_in_both_expansion_states() {
    for mode in MODES {
        let theme = Theme::new(mode);
        let ui = theme.ui();
        for host in [
            ui.bg_sidebar,
            ui.bg_editor,
            ui.bg_elevated,
            theme.popup_bg(),
        ] {
            for expanded in [false, true] {
                let disclosure = UiDisclosure::new("disclosure", mode, host, "Details", expanded);
                let paint = disclosure.control.paint();
                assert_eq!(paint.hover, theme.hover_surface(host));
                for fill in [paint.background.unwrap_or(host), paint.hover, paint.pressed] {
                    assert_ne!(fill, theme.selected_bg(), "{mode:?} on #{host:06X}");
                }
                assert!(contrast(mode.surfaces().focus, paint.pressed) >= 3.2);
                let mut frame = disclosure.build();
                assert_eq!(frame.style().background, None);
                let disclosure_node = node(&frame, Role::Button);
                assert_eq!(disclosure_node.is_expanded(), Some(expanded));
                assert_eq!(disclosure_node.is_selected(), None);
                assert_eq!(disclosure_node.toggled(), None);
            }
        }
    }
}

#[test]
fn active_toggles_keep_their_selected_fill_during_a_press() {
    for mode in MODES {
        let theme = Theme::new(mode);
        let s = mode.surfaces();
        let host = theme.ui().bg_sidebar;
        for variant in [ToggleVariant::Ghost, ToggleVariant::Outlined] {
            let toggle = UiToggle::new("toggle", mode, host, "Pin", true).variant(variant);
            let paint = toggle.paint();
            let mut frame = toggle.build();
            assert_eq!(paint.foreground, s.neutral);
            assert_eq!(paint.pressed, theme.selected_bg());
            assert_eq!(frame.style().background, Some(rgb(paint.pressed).into()));
            assert!(contrast(s.focus, paint.pressed) >= 3.2);
            check_ink(mode, paint.foreground, paint.pressed);
        }
    }
}

#[test]
fn disabled_checkbox_keeps_its_name_reason_and_checked_state() {
    let mode = ThemeMode::Dark;
    let host = Theme::new(mode).ui().bg_editor;
    let checkbox = UiCheckbox::new("checkbox", mode, host, "Option", true)
        .disabled("Requires a project")
        .frame();
    let checkbox = node(&checkbox, Role::CheckBox);
    assert_eq!(checkbox.label(), Some("Option"));
    assert_eq!(checkbox.description(), Some("Requires a project"));
    assert_eq!(checkbox.toggled(), Some(Toggled::True));
    assert!(!checkbox.supports_action(Action::Focus));
    assert!(!checkbox.supports_action(Action::Click));
}

#[test]
fn custom_button_and_toggle_frames_accept_a_caller_tooltip() {
    let mode = ThemeMode::Dark;
    let host = Theme::new(mode).ui().bg_editor;
    for (frame, reason) in [
        (
            UiButton::new("button", mode, host, "Previous")
                .icon_only("chevron-left")
                .frame(),
            None,
        ),
        (
            UiButton::new("button", mode, host, "Previous")
                .disabled("First page")
                .frame(),
            Some("First page"),
        ),
        (
            UiToggle::new("toggle", mode, host, "Pin", false)
                .icon_only("pin")
                .frame(),
            None,
        ),
        (
            UiToggle::new("toggle", mode, host, "Pin", false)
                .disabled("No document")
                .frame(),
            Some("No document"),
        ),
    ] {
        let frame = frame.tooltip(|window, cx| Tooltip::new("Caller tooltip").build(window, cx));
        let node = node(&frame, Role::Button);
        assert_eq!(node.description(), reason);
    }
}
