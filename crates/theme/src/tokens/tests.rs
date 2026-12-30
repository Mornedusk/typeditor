use super::*;
use crate::contracts::{I18nBundle, IconRole, Locale, TextKey, Translator};

#[test]
fn every_text_key_has_a_production_reference() -> std::io::Result<()> {
    use std::{collections::HashSet, fs, path::Path};

    let mut used = HashSet::new();
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("..")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if entry.file_name() != "tests" {
                    dirs.push(path);
                }
                continue;
            }
            // The catalog uses bare names and English uses Self::. Count
            // TextKey:: references in the production formatting helpers too.
            if path.extension().is_none_or(|ext| ext != "rs") || entry.file_name() == "tests.rs" {
                continue;
            }
            let src = fs::read_to_string(path)?;
            let mut test_indent = None;
            for line in src.lines() {
                let code = line.trim_start();
                let indent = line.len() - code.len();
                if test_indent.is_some() {
                    if test_indent == Some(indent)
                        && (code == "}" || code.starts_with("mod ") && code.ends_with(';'))
                    {
                        test_indent = None;
                    }
                    continue;
                }
                if [
                    "#[cfg(test",
                    "#[cfg(all(test",
                    "#[test]",
                    "#[::core::prelude::v1::test]",
                ]
                .iter()
                .any(|attr| code.starts_with(attr))
                {
                    test_indent = Some(indent);
                    continue;
                }
                if code.starts_with("//") {
                    continue;
                }
                for token in
                    code.split(|c: char| !c.is_ascii_alphanumeric() && c != ':' && c != '_')
                {
                    if let Some(("TextKey" | "K" | "Key", name)) = token.rsplit_once("::") {
                        used.insert(name.to_owned());
                    }
                }
            }
        }
    }
    let unused: Vec<_> = TextKey::ALL
        .iter()
        .filter(|key| !used.contains(&format!("{key:?}")))
        .collect();
    assert!(unused.is_empty(), "{unused:?}");
    Ok(())
}

const ROLES: [SyntaxRole; 19] = [
    SyntaxRole::Text,
    SyntaxRole::Heading,
    SyntaxRole::Strong,
    SyntaxRole::Emphasis,
    SyntaxRole::Reference,
    SyntaxRole::Label,
    SyntaxRole::MathDelimiter,
    SyntaxRole::MathOperator,
    SyntaxRole::MathSymbol,
    SyntaxRole::MathVariable,
    SyntaxRole::Number,
    SyntaxRole::Keyword,
    SyntaxRole::Function,
    SyntaxRole::String,
    SyntaxRole::Comment,
    SyntaxRole::Raw,
    SyntaxRole::Link,
    SyntaxRole::Punctuation,
    SyntaxRole::Error,
];
const MODES: [Theme; 2] = [Theme::new(ThemeMode::Dark), Theme::new(ThemeMode::Light)];
#[test]
fn frame_palette() {
    for (th, bases, selected, text, icons) in [
        (
            MODES[0],
            [0x141518, 0x191A1E, 0x1E1F22, 0x24262C, 0x292B32, 0x111215],
            [0x22272F, 0x262B34, 0x2A3038, 0x2F3540, 0x333945, 0x20252D],
            [0xDFE3EB, 0xB9C0CE, 0xADB7C7, 0x7E8590],
            [
                0x8DB9FF, 0x68C995, 0xFF9399, 0x79B8FF, 0xBCA5FF, 0xE2B665, 0x5DCCC7, 0xCFB58A,
            ],
        ),
        (
            MODES[1],
            [0xE4E7EC, 0xEFF1F4, 0xF7F8FA, 0xFBFCFD, 0xFFFFFF, 0xE6E9EF],
            [0xCFD7E3, 0xD8DFE9, 0xDFE5EE, 0xE2E8F1, 0xE5EBF2, 0xD1D9E5],
            [0x222630, 0x404753, 0x495460, 0x707782],
            [
                0x1D52A6, 0x0F653D, 0xA02638, 0x11569A, 0x603CAE, 0x794D00, 0x005F65, 0x6A502F,
            ],
        ),
    ] {
        let ui = th.ui();
        let s = th.mode().surfaces();
        assert_eq!(
            [
                ui.bg_window,
                ui.bg_sidebar,
                ui.bg_editor,
                ui.bg_elevated,
                th.popup_bg(),
                ui.bg_canvas
            ],
            bases
        );
        assert!(
            bases[..5]
                .windows(2)
                .all(|p| luminance(p[0]) < luminance(p[1]))
        );
        assert_eq!(bases.map(|b| th.active_surface(b)), selected);
        assert_eq!(
            [
                ui.text_primary,
                ui.text_secondary,
                ui.text_muted,
                th.control_border()
            ],
            text
        );
        assert_eq!(
            [
                s.blue,
                ui.diagnostic_success,
                ui.diagnostic_error,
                ui.diagnostic_info,
                s.violet,
                ui.diagnostic_warning,
                s.teal,
                s.sand
            ],
            icons
        );
        assert_eq!(
            [s.primary, s.primary_hover, s.primary_pressed],
            [0x3062C6, 0x2856AD, 0x224A97]
        );
        assert_eq!(ui.bg_paper, 0xffffff);
        assert_eq!(s.dark_paper_bg, th.pair(0x1A1C20, 0x191A1C));
        assert_eq!(ui.border_subtle, th.pair(0x2B2E36, 0xD1D6DF));
        assert_eq!(
            (s.primary_button_fg, s.primary_border),
            (0xffffff, (th.mode() == ThemeMode::Dark).then_some(0xA2C3FF))
        );
        assert_eq!(s.active_wash, th.pair(0x637B9A, 0x708EB8));
        let syntax = th.syntax();
        assert_eq!(
            [
                syntax.keyword,
                syntax.string,
                syntax.number,
                syntax.link,
                syntax.comment,
                syntax.current_line
            ],
            [
                s.violet,
                s.emerald,
                s.teal,
                s.azure,
                ui.text_muted,
                th.pair(0x24272E, 0xFBFCFD)
            ]
        );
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
    for theme in MODES {
        let s = theme.mode().surfaces();
        let ui = theme.ui();
        assert_eq!(s.gutter_line_number, ui.text_muted);
        assert_contrast(s.gutter_line_number, ui.bg_editor, 4.5);
        assert_eq!(theme.icon_fg(), ui.text_secondary);
        assert_eq!(theme.link(), ui.accent_brand);
        assert_eq!(ui.accent_selected, s.active_bg(ui.bg_editor));
        assert_eq!(ui.border_strong, s.control_border);
        assert_contrast(s.inlay_fg, s.inlay_bg, 4.5);
        if theme.mode() == ThemeMode::Dark {
            assert_eq!((s.inlay_fg, s.inlay_bg), (0xA2A5AA, 0x252830));
            assert_contrast(s.inlay_fg, s.inlay_bg, 5.96);
            assert_contrast(s.control_border, s.active_bg(s.popup_bg), 3.11);
        }
        for base in [
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_editor,
            ui.bg_elevated,
            s.popup_bg,
            ui.bg_canvas,
        ] {
            let hover = theme.hover_surface(base);
            assert_eq!(
                hover,
                if [s.popup_bg, ui.bg_elevated].contains(&base) {
                    ui.bg_editor
                } else {
                    ui.bg_elevated
                }
            );
            for bg in [base, theme.active_surface(base), hover] {
                let thumb = |shift: u32| {
                    (85 * ((ui.text_muted >> shift) & 255) + 15 * ((bg >> shift) & 255) + 50) / 100
                };
                assert_contrast(thumb(16) << 16 | thumb(8) << 8 | thumb(0), bg, 3.);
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
                for ink in [
                    ui.text_primary,
                    ui.text_secondary,
                    ui.text_muted,
                    theme.input_muted(),
                ] {
                    assert_contrast(ink, bg, 4.5);
                }
                for edge in [s.control_border, theme.grip_hover(), ui.accent_brand] {
                    assert_contrast(edge, bg, 3.);
                }
                for fill in [s.primary, s.primary_hover, s.primary_pressed] {
                    assert_contrast(s.primary_button_fg, fill, 4.5);
                    assert_contrast(s.primary_border.unwrap_or(fill), bg, 3.);
                    if let Some(border) = s.primary_border {
                        assert_contrast(border, fill, 3.);
                    }
                }
            }
        }
        assert_eq!(theme.selected_bg(), s.active_bg(s.popup_bg));
        assert_eq!(theme.selected_fg(), ui.text_primary);
    }
}

#[test]
fn syntax_contrast() {
    for t in MODES {
        for role in ROLES {
            for base in [t.ui().bg_editor, t.ui().bg_canvas, t.syntax().current_line] {
                for bg in [base, t.active_surface(base)] {
                    assert_contrast(t.syntax().color(role), bg, 4.5);
                }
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
        (40., 26., 40., 40., 24., 18., 24., 180.)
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
