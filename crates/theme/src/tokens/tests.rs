use super::*;
use crate::contracts::{I18nBundle, Locale, TextKey, Translator};

const ROLES: [(SyntaxRole, Rgb, Rgb); 19] = [
    (SyntaxRole::Text, 0xF0F4F8, 0x141B24),
    (SyntaxRole::Heading, 0x91BCFF, 0x2459A8),
    (SyntaxRole::Strong, 0xF4C18B, 0x894909),
    (SyntaxRole::Emphasis, 0xE8AFD8, 0x903971),
    (SyntaxRole::Reference, 0x64D8C8, 0x006F66),
    (SyntaxRole::Label, 0xA5C6FF, 0x325BA0),
    (SyntaxRole::MathDelimiter, 0xF0BD78, 0x874B0A),
    (SyntaxRole::MathOperator, 0xF0BD78, 0x874B0A),
    (SyntaxRole::MathSymbol, 0x69DCCF, 0x006A63),
    (SyntaxRole::MathVariable, 0xB3D7FF, 0x24578D),
    (SyntaxRole::Number, 0xB3D7FF, 0x24578D),
    (SyntaxRole::Keyword, 0xC8ACFF, 0x7040A3),
    (SyntaxRole::Function, 0x8EC9FF, 0x185F9F),
    (SyntaxRole::String, 0xA7D99B, 0x356A32),
    (SyntaxRole::Comment, 0x99A7B6, 0x596775),
    (SyntaxRole::Raw, 0xF0F4F8, 0x141B24),
    (SyntaxRole::Link, 0x70CDD5, 0x006A75),
    (SyntaxRole::Punctuation, 0xC0CAD3, 0x455564),
    (SyntaxRole::Error, 0xFF8D91, 0xB6293D),
];

#[test]
fn exact_semantic_palettes() {
    let dark = Theme::default();
    let light = Theme::new(ThemeMode::Light);
    assert_eq!(dark.mode(), ThemeMode::Dark);
    assert_eq!(light.mode(), ThemeMode::Light);
    let d = dark.ui();
    let l = light.ui();
    for (actual, expected) in [
        ((d.bg_window, l.bg_window), (0x11141B, 0xF5F7F9)),
        ((d.bg_sidebar, l.bg_sidebar), (0x1E2330, 0xEFF2F5)),
        ((d.bg_editor, l.bg_editor), (0x161A23, 0xFFFFFF)),
        ((d.bg_canvas, l.bg_canvas), (0x11141B, 0xE6EBF0)),
        ((d.bg_paper, l.bg_paper), (0xFFFFFF, 0xFFFFFF)),
        ((d.bg_elevated, l.bg_elevated), (0x262C3B, 0xFFFFFF)),
        ((d.border_subtle, l.border_subtle), (0x333C4E, 0xDDE2E8)),
        ((d.border_strong, l.border_strong), (0x5C6B85, 0xA3AFBB)),
        (
            (d.control_border(), l.control_border()),
            (0x72869A, 0x708091),
        ),
        ((d.text_primary, l.text_primary), (0xF0F4F8, 0x141B24)),
        ((d.text_secondary, l.text_secondary), (0xC0CAD3, 0x455564)),
        ((d.text_muted, l.text_muted), (0x99A7B6, 0x596775)),
        ((d.accent_brand, l.accent_brand), (0x239DAD, 0x239DAD)),
        ((d.accent_fg, l.accent_fg), (0x70CDD5, 0x006A75)),
        ((d.accent_selected, l.accent_selected), (0x243743, 0xDDF2F4)),
        (
            (d.diagnostic_error, l.diagnostic_error),
            (0xFF8D91, 0xB6293D),
        ),
        (
            (d.diagnostic_warning, l.diagnostic_warning),
            (0xF1C36C, 0x885300),
        ),
        ((d.diagnostic_info, l.diagnostic_info), (0x89BCFF, 0x235EAE)),
        (
            (d.diagnostic_success, l.diagnostic_success),
            (0x74D4A1, 0x196C45),
        ),
    ] {
        assert_eq!(actual, expected);
    }
}

#[test]
fn exact_markup_math_code_colors() {
    let dark = Theme::default();
    let light = Theme::new(ThemeMode::Light);
    assert_eq!(dark.syntax().current_line, 0x202735);
    assert_eq!(light.syntax().current_line, 0xF0F5FA);
    for (role, d, l) in ROLES {
        assert_eq!(dark.syntax().color(role), d, "dark {role:?}");
        assert_eq!(light.syntax().color(role), l, "light {role:?}");
    }
}

fn luminance(rgb: Rgb) -> f64 {
    let linear = |channel: u8| {
        let c = f64::from(channel) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let [_, r, g, b] = rgb.to_be_bytes();
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn assert_contrast(foreground: Rgb, background: Rgb, minimum: f64) {
    let fg = luminance(foreground);
    let bg = luminance(background);
    let ratio = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
    assert!(
        ratio >= minimum,
        "#{foreground:06X} on #{background:06X} has contrast {ratio}, expected at least {minimum}"
    );
}

fn workbench_backgrounds(theme: &Theme) -> [Rgb; 7] {
    let ui = theme.ui();
    [
        ui.bg_window,
        ui.bg_sidebar,
        ui.bg_editor,
        ui.bg_canvas,
        ui.bg_elevated,
        ui.accent_selected,
        theme.syntax().current_line,
    ]
}

#[test]
fn control_edges_have_three_to_one_contrast_on_all_surfaces() {
    // Include the alternate dark canvas and light sidebar in the design audit.
    for (theme, alternate) in [
        (Theme::default(), 0x11151A),
        (Theme::new(ThemeMode::Light), 0xFAFBFC),
    ] {
        let ui = theme.ui();
        for bg in workbench_backgrounds(&theme)
            .into_iter()
            .chain([ui.bg_paper, alternate])
        {
            assert_contrast(ui.control_border(), bg, 3.);
        }
    }
}

#[test]
fn wcag_aa_for_workbench_and_editor_text() {
    for theme in [Theme::default(), Theme::new(ThemeMode::Light)] {
        let ui = theme.ui();
        let syntax = theme.syntax();
        // Document paper and decorative brand colors do not carry UI text.
        assert_eq!(syntax.color(SyntaxRole::Error), ui.diagnostic_error);
        for text in [
            ui.text_primary,
            ui.text_secondary,
            ui.text_muted,
            ui.accent_fg,
            ui.diagnostic_error,
            ui.diagnostic_warning,
            ui.diagnostic_info,
            ui.diagnostic_success,
        ] {
            for bg in workbench_backgrounds(&theme) {
                assert_contrast(text, bg, 4.5);
            }
        }
        for (role, _, _) in ROLES {
            for bg in [ui.bg_editor, syntax.current_line, ui.accent_selected] {
                assert_contrast(syntax.color(role), bg, 4.5);
            }
        }
    }
}

#[test]
fn layout_is_stable_across_modes_and_breakpoints() {
    let theme = Theme::default();
    let m = theme.metrics();
    assert_eq!(m, Theme::new(ThemeMode::Light).metrics());
    assert_eq!(
        (
            m.title_bar_height,
            m.activity_rail_width,
            m.status_bar_height
        ),
        (36., 44., 24.)
    );
    assert_eq!(
        (m.sidebar_min_width, m.sidebar_width, m.sidebar_max_width),
        (184., 240., 400.)
    );
    assert_eq!(
        (m.tree_row_height, m.tree_indent, m.breadcrumb_height),
        (26., 12., 24.)
    );
    assert_eq!(
        (m.editor_fraction, m.editor_min_width, m.preview_min_width),
        (0.55, 400., 320.)
    );
    assert_eq!(
        (m.toolbar_height, m.page_margin, m.page_gap),
        (32., 24., 16.)
    );
    assert_eq!(
        (m.drawer_min_height, m.drawer_height, m.drawer_max_fraction),
        (120., 200., 0.45)
    );
    assert_eq!(
        (
            m.collapse_sidebar_below,
            m.single_pane_below,
            m.spread_min_width
        ),
        (948., 764., 864.)
    );
    assert_eq!(
        m.single_pane_below,
        m.activity_rail_width + m.editor_min_width + m.preview_min_width
    );
    assert_eq!(
        m.collapse_sidebar_below,
        m.single_pane_below + m.sidebar_min_width
    );
    assert_eq!((m.editor_font_size, m.editor_line_height), (14., 22.));
    assert_eq!((m.ui_font_size, m.ui_line_height), (13., 20.));
    assert_eq!((m.status_font_size, m.status_line_height), (12., 16.));
    assert_eq!(m.focus_ring_width, 2.);
    assert_eq!(hover_duration(false).as_millis(), 80);
    assert!(hover_duration(true).is_zero());
}

#[test]
fn floating_tabs_and_sidebar_have_independent_elevation() {
    assert_eq!(METRICS.tab_height, 36.);
    assert_eq!(
        (PILL.slot_height, PILL.padding_y, PILL.padding_x),
        (36., 4., 8.)
    );
    assert_eq!(PILL.radius, 6.);
    assert_eq!(PILL.border_width, 1.);
    assert_eq!(
        (
            SIDEBAR_ISLAND.radius,
            SIDEBAR_ISLAND.border_width,
            SIDEBAR_ISLAND.margin
        ),
        (8., 1., 6.)
    );
    assert_eq!(SIDEBAR_ISLAND.pin_height, CONTROL_MIN_SIZE);
    for ui in [DARK_UI, LIGHT_UI] {
        let idle = ui.pill(false, false);
        let hovered = ui.pill(false, true);
        let selected = ui.pill(true, false);
        assert_eq!(
            (idle.background, idle.border, idle.shadow),
            (None, None, None)
        );
        assert_eq!(
            (hovered.background, hovered.border, hovered.shadow),
            (Some(ui.bg_elevated), None, None)
        );
        assert_eq!(selected, ui.pill(true, true));
        assert_eq!(selected.border, Some(ui.border_subtle));
        assert_eq!(selected.shadow, Some(PILL.shadow));
        assert_eq!(PILL.shadow.offset_y, 1.);
        for style in [idle, hovered, selected] {
            assert_eq!(style.offset_y, 0.);
            for strip in [ui.bg_window, ui.bg_sidebar] {
                assert_contrast(style.foreground, style.background.unwrap_or(strip), 4.5);
            }
        }
    }
}

#[test]
fn button_and_tab_surfaces_keep_large_fills_subdued() {
    for ui in [DARK_UI, LIGHT_UI] {
        for surface in [
            ui.primary_surface(false),
            ui.primary_surface(true),
            ui.active_file_surface(),
        ] {
            assert_ne!(surface, ui.accent_fg);
            assert_contrast(ui.text_primary, surface, 4.5);
            assert_contrast(ui.accent_fg, surface, 3.);
        }
        assert_contrast(ui.control_border(), ui.active_file_surface(), 3.);
        assert_contrast(ui.text_muted, ui.active_file_surface(), 4.5);
    }
}

#[test]
fn workbench_corners_are_concentric() {
    assert_eq!((ROW_RADIUS, ROW_INSET, BUTTON_RADIUS), (4., 4., 6.));
    assert_eq!((SEGMENT_TRACK_RADIUS, SEGMENT_TRACK_PADDING), (8., 2.));
    assert_eq!(SEGMENT_TRACK_RADIUS - SEGMENT_TRACK_PADDING, PILL.radius);
    assert_eq!(SIDEBAR_ISLAND.radius - SIDEBAR_ISLAND.padding_x, ROW_RADIUS);
    assert_eq!(POPOVER_RADIUS - ROW_INSET, ROW_RADIUS);
    assert_eq!(DIALOG_RADIUS, 10.);
}

#[test]
fn english_compile_states_are_actionable() {
    let en = I18nBundle::builtin(Locale::EnUs);
    assert_eq!(
        en.text(TextKey::MemoryPaused),
        "Low memory — compilation and export paused"
    );
    assert_eq!(en.text(TextKey::RetryCompile), "Retry compile now");
    assert_eq!(
        en.text(TextKey::CompileDeferred),
        "Waiting for save or manual compile"
    );
}

#[test]
fn every_key_has_an_explicit_localized_translation() {
    let zh = I18nBundle::builtin(Locale::ZhCn);
    let en = I18nBundle::builtin(Locale::EnUs);
    assert_eq!(zh.locale().tag(), "zh-CN");
    assert_eq!(en.locale().tag(), "en-US");
    for &key in TextKey::ALL {
        assert_eq!(zh.text(key), key.zh_cn());
        assert_eq!(en.text(key), key.en_us());
        assert!(!key.en_us().trim().is_empty());
        assert!(
            !key.en_us().chars().any(|c| ('一'..='鿿').contains(&c)),
            "{key:?}"
        );
    }
    assert_eq!(zh.text(TextKey::UnpinSidebar), "取消固定");
    assert_eq!(en.text(TextKey::UnpinSidebar), "Unpin");
    assert_eq!(en.fmt_footnote("12"), "[Note 12]");
    assert_eq!(en.fmt_compile_ms(18.), "Compiled in 18 ms");
}

#[test]
fn switching_preserves_snapshots_and_uses_the_right_base_language() {
    let mut bundle = I18nBundle::default();
    let old = bundle.clone();
    bundle
        .switch(
            Locale::EnUs,
            Some(r#"{"Save":"Write","Pages":"{total} / {current}"}"#),
        )
        .unwrap();
    assert_eq!(old.text(TextKey::Save), "保存");
    assert_eq!(bundle.text(TextKey::Save), "Write");
    assert_eq!(bundle.fmt_pages(3, 12), "12 / 3");
    for &key in TextKey::ALL {
        if !matches!(key, TextKey::Save | TextKey::Pages) {
            assert_eq!(bundle.text(key), key.en_us());
        }
    }
    bundle
        .switch(
            Locale::Custom("fr-FR".into()),
            Some(r#"{"Save":"Enregistrer"}"#),
        )
        .unwrap();
    assert_eq!(bundle.locale().tag(), "fr-FR");
    assert_eq!(bundle.text(TextKey::Save), "Enregistrer");
    assert_eq!(bundle.text(TextKey::OpenFile), "打开文件");
    bundle
        .switch(Locale::ZhCn, Some(r#"{"Save":"存盘"}"#))
        .unwrap();
    assert_eq!(bundle.text(TextKey::Save), "存盘");
    bundle.switch(Locale::EnUs, None).unwrap();
    assert_eq!(bundle.text(TextKey::Save), "Save");
    bundle.switch(Locale::ZhCn, None).unwrap();
    assert_eq!(bundle.text(TextKey::Save), "保存");
}

#[test]
fn invalid_overrides_never_replace_a_live_bundle() {
    let mut bundle = I18nBundle::builtin(Locale::EnUs);
    for bad in [
        "{",
        "[]",
        "{} {}",
        r#"{"Bogus":"value"}"#,
        r#"{"Save":42}"#,
        r#"{"Save":"  "}"#,
        r#"{"Save":"a","Save":"b"}"#,
        r#"{"Save":"}"}"#,
        r#"{"Errors":"{count"}"#,
        r#"{"Errors":"{n}"}"#,
        r#"{"Pages":"{current}"}"#,
        r#"{"Pages":"{current} {total} {total}"}"#,
    ] {
        assert!(bundle.switch(Locale::ZhCn, Some(bad)).is_err(), "{bad}");
        assert_eq!(bundle.locale(), &Locale::EnUs);
        assert_eq!(bundle.text(TextKey::Save), "Save");
    }
}
