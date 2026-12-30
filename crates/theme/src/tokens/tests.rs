use super::*;
use crate::contracts::{I18nBundle, IconRole, Locale, TextKey, Translator};

const ROLES: [(SyntaxRole, Rgb, Rgb); 19] = [
    (SyntaxRole::Text, 0xBCBEC4, 0x080808),
    (SyntaxRole::Heading, 0xCF8E6D, 0x871094),
    (SyntaxRole::Strong, 0xDFE1E5, 0x000000),
    (SyntaxRole::Emphasis, 0xCF8E6D, 0x871094),
    (SyntaxRole::Reference, 0x71A1FE, 0x2F5EB9),
    (SyntaxRole::Label, 0x71A1FE, 0x2F5EB9),
    (SyntaxRole::MathDelimiter, 0xCF8E6D, 0x0033B3),
    (SyntaxRole::MathOperator, 0x56A8F5, 0x00627A),
    (SyntaxRole::MathSymbol, 0x2AACB8, 0x1750EB),
    (SyntaxRole::MathVariable, 0xBCBEC4, 0x080808),
    (SyntaxRole::Number, 0x2AACB8, 0x1750EB),
    (SyntaxRole::Keyword, 0xCF8E6D, 0x0033B3),
    (SyntaxRole::Function, 0x56A8F5, 0x00627A),
    (SyntaxRole::String, 0x6AAB73, 0x046812),
    (SyntaxRole::Comment, 0x7E8289, 0x595959),
    (SyntaxRole::Raw, 0xBCBEC4, 0x080808),
    (SyntaxRole::Link, 0x71A1FE, 0x2F5EB9),
    (SyntaxRole::Punctuation, 0x9FA2A8, 0x5F6269),
    (SyntaxRole::Error, 0xF57E84, 0xB23B4A),
];
const MODES: [Theme; 2] = [Theme::new(ThemeMode::Dark), Theme::new(ThemeMode::Light)];
#[test]
fn frame_palette() {
    for (th, frame, canvas, island, pop) in [
        (MODES[0], 0x26282C, 0x131417, 0x191A1C, 0x33363D),
        (MODES[1], 0xEBECF0, 0xE6E8EC, 0xFFFFFF, 0xFFFFFF),
    ] {
        let ui = th.ui();
        assert_eq!(
            (
                ui.bg_window,
                ui.bg_canvas,
                ui.bg_sidebar,
                ui.bg_editor,
                th.popup_bg()
            ),
            (frame, canvas, island, island, pop)
        );
    }
}
#[test]
fn exact_syntax() {
    for (role, d, l) in ROLES {
        assert_eq!(MODES[0].syntax().color(role), d);
        assert_eq!(MODES[1].syntax().color(role), l);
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

#[test]
fn semantic_ink_is_legible_on_selected_surfaces() {
    for (mode, worst_case_base) in [(ThemeMode::Dark, 0x33363D), (ThemeMode::Light, 0xE4E7EC)] {
        let s = mode.surfaces();
        let bg = s.active_bg(worst_case_base);
        for role in [
            IconRole::Neutral,
            IconRole::Blue,
            IconRole::Emerald,
            IconRole::Crimson,
            IconRole::Azure,
            IconRole::Violet,
            IconRole::Amber,
            IconRole::Teal,
            IconRole::Sand,
        ] {
            assert_contrast(s.icon(role), bg, 4.5);
        }
        assert_contrast(s.control_border, bg, 3.);
        for fill in [s.primary, s.primary_hover, s.primary_pressed] {
            assert_contrast(s.primary_button_fg, fill, 4.5);
            if let Some(border) = s.primary_border {
                assert_contrast(border, fill, 3.);
            }
        }
    }
}

#[test]
fn shared_surfaces_preserve_selection_contrast_and_file_semantics() {
    for t in MODES {
        let surfaces = t.mode().surfaces();
        assert_eq!(t.selected_bg(), surfaces.selection_bg);
        assert_eq!(t.selected_fg(), surfaces.selection_fg);
        assert_eq!(t.popup_bg(), surfaces.popup_bg);
        assert_eq!(t.icon_fg(), surfaces.file_icon_folder);
        assert_eq!(t.image_fg(), surfaces.file_icon_image);
        assert_eq!(t.pdf_fg(), surfaces.file_icon_pdf);
        assert_eq!(t.ui().accent_fg, surfaces.file_icon_typst);
        assert_contrast(t.selected_fg(), t.selected_bg(), 4.5);
        assert_contrast(t.link(), t.selected_bg(), 3.);
    }
}

#[test]
fn input_placeholders_and_selected_success_labels_have_text_contrast() {
    let dark = Theme::new(ThemeMode::Dark);
    assert_eq!(dark.input_muted(), 0xA9B0BB);
    assert_eq!(dark.success_on_selection(), 0x92E1AD);
    assert_contrast(dark.input_muted(), 0x2F3134, 4.5);
    for theme in [dark, Theme::new(ThemeMode::Light)] {
        assert_contrast(
            theme.success_on_selection(),
            theme.ui().accent_selected,
            4.5,
        );
    }
}

#[test]
fn controls_are_distinct_on_islands() {
    for t in MODES {
        assert_contrast(t.control_border(), t.ui().bg_editor, 3.);
    }
}
#[test]
fn label_matrix() {
    for t in MODES {
        let u = t.ui();
        for bg in [
            u.bg_editor,
            u.bg_elevated,
            u.bg_window,
            t.popup_bg(),
            t.dialog_bg(),
            t.ui().accent_selected,
            t.tab_selected_bg(),
            t.tab_inactive_bg(),
            t.toolbar_hover_bg(),
        ] {
            assert_contrast(u.text_primary, bg, 4.5);
        }
        for fg in [u.text_secondary, u.text_muted, u.accent_fg, t.link()] {
            assert_contrast(fg, u.bg_editor, 4.5);
        }
    }
}
#[test]
fn opaque_grip_hover_contrasts_with_window_channel() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let t = Theme::new(mode);
        assert_contrast(t.grip_hover(), t.ui().bg_window, 3.0);
    }
}

#[test]
fn syntax_contrast() {
    for t in MODES {
        for (role, _, _) in ROLES {
            for bg in [t.ui().bg_editor, t.ui().bg_canvas] {
                assert_contrast(t.syntax().color(role), bg, 4.5);
            }
        }
    }
}
#[test]
fn frame_metrics() {
    let m = METRICS;
    assert_eq!(
        (
            m.title_bar_height,
            m.status_bar_height,
            m.activity_rail_width,
            m.toolbar_height,
            m.tree_row_height,
            m.tree_indent,
            m.breadcrumb_height,
            m.drawer_height
        ),
        (40., 32., 40., 40., 24., 18., 24., 180.)
    );
}
#[test]
fn selected_tabs() {
    for t in MODES {
        let p = t.pill(true, false);
        assert_eq!(p.background, Some(t.tab_selected_bg()));
        assert_eq!(p.border, Some(t.tab_selected_border()));
        assert!(t.pill(false, false).background.is_none());
        assert_eq!(t.pill(false, true).background, Some(t.toolbar_hover_bg()));
    }
}
#[test]
fn geometry() {
    assert_eq!(PILL.slot_height - 2. * PILL.padding_y, 28.);
    assert_eq!(ISLAND_RADIUS - ROW_INSET, ROW_RADIUS);
    assert_eq!(
        (PILL.radius, BUTTON_RADIUS, POPOVER_RADIUS, DIALOG_RADIUS),
        (6., 4., 8., 10.)
    );
}
#[test]
fn primary_actions() {
    for t in MODES {
        assert_eq!(t.primary_button_bg(false), 0x3062C6);
        assert_ne!(t.primary_button_bg(true), t.primary_button_bg(false));
    }
}
#[test]
fn openidea_translations() {
    let en = I18nBundle::builtin(Locale::EnUs);
    for (k, v) in [
        (TextKey::AcceptHunk, "Accept"),
        (TextKey::RejectHunk, "Reject"),
        (TextKey::ScopeMainDag, "Main document dependencies"),
        (TextKey::ScopeProjectFiles, "Project files"),
        (TextKey::LocateCurrentFile, "Locate current file"),
        (TextKey::InlayHints, "Inlay hints"),
        (TextKey::InlayParameterHints, "Parameter name hints"),
        (TextKey::InlayTypeHints, "Inferred type hints"),
        (TextKey::WelcomeProjects, "Projects"),
        (TextKey::WelcomeTemplates, "Templates"),
        (TextKey::WelcomeCustomize, "Customize"),
        (TextKey::SearchProjects, "Search projects"),
        (TextKey::NewTypstProject, "New Typst project"),
        (TextKey::RecentProjectsEmpty, "No recent projects"),
        (TextKey::HarnessAutoDetect, "Detect again"),
        (TextKey::HarnessAdd, "Add harness"),
        (TextKey::HarnessDelete, "Delete"),
        (TextKey::HarnessExecutablePath, "Executable path"),
        (TextKey::HarnessWorkDir, "Working directory"),
        (TextKey::HarnessDetected, "Detected"),
        (TextKey::HarnessNotFound, "Not detected"),
        (TextKey::CloseAll, "Close all"),
        (TextKey::SetAsMainEntry, "Set as main entry"),
    ] {
        assert_eq!(en.text(k), v);
    }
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

#[test]
fn hover_uses_the_motion_contract_and_respects_reduction() {
    use crate::contracts::{MotionKind, MotionPhase, MotionTokens};
    for reduced in [true, false] {
        let spec = MotionTokens::standard().resolve(MotionKind::Micro, MotionPhase::Enter, reduced);
        assert_eq!(
            hover_duration(reduced).as_millis(),
            u128::from(spec.duration_ms)
        );
    }
}
