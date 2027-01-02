use super::*;
use crate::contracts::{I18nBundle, IconRole, Locale, TextKey, Translator};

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
            [0xDFE3EB, 0xB9C0CE, 0xADB7C7, 0x393B40],
            [
                0x8DB9FF, 0x68C995, 0xFF9399, 0x79B8FF, 0xBCA5FF, 0xE2B665, 0x5DCCC7, 0xCFB58A,
            ],
        ),
        (
            MODES[1],
            [0xE4E7EC, 0xEFF1F4, 0xF7F8FA, 0xFBFCFD, 0xFFFFFF, 0xE6E9EF],
            [0xD1DAE6, 0xDAE2EC, 0xE1E8F1, 0xE4EBF3, 0xE7EEF5, 0xD3DCE8],
            [0x222630, 0x404753, 0x495460, 0xCFD4DE],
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
                ui.border_strong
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
            match th.mode() {
                ThemeMode::Dark => [0x356CDA, 0x3C72DF, 0x336AD8],
                ThemeMode::Light => [0x3062C6, 0x2856AD, 0x224A97],
            }
        );
        assert_eq!(ui.bg_paper, 0xffffff);
        assert_eq!(s.dark_paper_bg, th.pair(0x1A1C20, 0x191A1C));
        assert_eq!(ui.border_subtle, th.pair(0x2F3136, 0xE1E4EA));
        assert_eq!(s.active_wash, th.pair(0x637B9A, 0x7B9EC8));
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
                th.pair(0x2D323C, 0xE7ECF3)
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

pub(crate) fn contrast(foreground: Rgb, background: Rgb) -> f64 {
    let fg = luminance(foreground);
    let bg = luminance(background);
    (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
}

fn assert_contrast(foreground: Rgb, background: Rgb, minimum: f64) {
    let ratio = contrast(foreground, background);
    assert!(
        ratio >= minimum,
        "#{foreground:06X} on #{background:06X} has contrast {ratio}, expected at least {minimum}"
    );
}

#[test]
fn selected_controls_keep_cobalt_visible_inside_and_out() {
    for theme in MODES {
        let ui = theme.ui();
        let s = theme.mode().surfaces();
        let selected = theme.selected_bg();
        assert_eq!(s.focus, 0x3574F0);
        assert_eq!(selected, theme.pair(0x262B34, 0xDAE2EC));
        for (surface, host, fill) in [
            ("sidebar", ui.bg_sidebar, s.active_bg(ui.bg_sidebar)),
            ("tab", ui.bg_editor, theme.tab_selected_bg()),
            ("rail", ui.bg_window, selected),
            ("title toggle", ui.bg_window, selected),
            (
                "settings list",
                theme.pair(ui.bg_sidebar, ui.bg_window),
                selected,
            ),
            ("preview toggle", ui.bg_editor, selected),
            ("zoom preset", s.popup_bg, selected),
        ] {
            assert_eq!(fill, selected, "{surface}");
            #[cfg(feature = "gpui")]
            {
                use ::gpui::{InteractiveElement, Styled, div, rgb};
                let mut toggle = toggle_frame(div().id(surface), theme.mode(), host, true);
                assert_eq!(
                    toggle.style().background,
                    Some(rgb(fill).into()),
                    "{surface}"
                );
            }
            assert_contrast(s.focus, host, 3.20);
            assert_contrast(s.focus, fill, 3.20);
            for ink in [
                ui.text_primary,
                ui.text_secondary,
                ui.text_muted,
                theme.icon_fg(),
            ] {
                assert_contrast(ink, fill, 4.5);
            }
        }
    }
}

#[test]
fn file_ink_and_focus_contrast_on_active_sidebar_rows_and_tabs() {
    for theme in MODES {
        let ui = theme.ui();
        let s = theme.mode().surfaces();
        let active = [s.active_bg(ui.bg_sidebar), theme.tab_selected_bg()];
        for bg in active {
            assert_contrast(s.focus, bg, 3.2);
        }
        for (role, dark, light) in [
            (IconRole::Neutral, 0x9AA1AE, 0x58606E),
            (IconRole::Teal, 0x56B2AC, 0x1E6F6B),
            (IconRole::Crimson, 0xD87A7C, 0xA8343C),
            (IconRole::Amber, 0xC8A05A, 0x825A16),
            (IconRole::Azure, 0x6FA0E3, 0x275CA3),
            (IconRole::Violet, 0xA596D6, 0x5D459B),
            (IconRole::Emerald, 0x69B082, 0x236D42),
        ] {
            let ink = theme.mode().file_icon(role);
            assert_eq!(ink, theme.pair(dark, light));
            for bg in active {
                assert_contrast(ink, bg, 4.5);
            }
            for bg in [ui.bg_sidebar, ui.bg_window, ui.bg_editor, ui.bg_elevated] {
                assert_contrast(ink, bg, 4.5);
                assert_contrast(ink, theme.active_surface(bg), 3.);
            }
            assert_contrast(ink, theme.mode().surfaces().tree_selected_bg, 3.);
        }
    }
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
        assert_ne!(ui.border_strong, s.control_border);
        assert_contrast(s.inlay_fg, s.inlay_bg, 4.5);
        if theme.mode() == ThemeMode::Dark {
            assert_eq!((s.inlay_fg, s.inlay_bg), (0xA2A5AA, 0x252830));
            assert_contrast(s.inlay_fg, s.inlay_bg, 5.96);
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
                for edge in [theme.grip_hover(), ui.accent_brand] {
                    assert_contrast(edge, bg, 3.);
                }
            }
        }
        assert_eq!(theme.selected_bg(), s.active_bg(ui.bg_sidebar));
        assert_eq!(theme.selected_fg(), ui.text_primary);
    }
}

#[test]
fn borders_step_from_dividers_to_frames_to_controls_in_both_modes() {
    for theme in MODES {
        let ui = theme.ui();
        let s = theme.mode().surfaces();
        assert_eq!(theme.control_border(), s.control_border);
        let levels = [
            ui.border_subtle,
            ui.border_strong,
            s.control_border,
            s.control_border_hover,
        ]
        .map(luminance);
        for pair in levels.windows(2) {
            match theme.mode() {
                ThemeMode::Dark => assert!(pair[0] < pair[1]),
                ThemeMode::Light => assert!(pair[0] > pair[1]),
            }
        }
        for bg in [
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_editor,
            s.combo_bg,
            s.input_bg,
            s.popup_bg,
        ] {
            assert!(contrast(s.control_border_hover, bg) > contrast(s.control_border, bg));
            assert_contrast(s.focus, bg, 3.2);
        }
    }
}

#[test]
fn unchecked_checkbox_edge_is_visible_on_both_sides() {
    for theme in MODES {
        let ui = theme.ui();
        let s = theme.mode().surfaces();
        let pressed_base = theme.pair(ui.bg_window, ui.bg_elevated);
        assert_contrast(s.checkbox_border, s.input_bg, 3.);
        assert_contrast(s.checkbox_border, theme.active_surface(pressed_base), 3.);
        for host in [
            s.popup_bg,
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_editor,
            ui.bg_elevated,
            ui.bg_canvas,
        ] {
            assert_contrast(s.checkbox_border, host, 3.);
            assert_contrast(s.checkbox_border, theme.hover_surface(host), 3.);
        }
    }
}

#[test]
fn field_and_tree_ink_stays_legible_with_gunmetal_frames() {
    for theme in MODES {
        let s = theme.mode().surfaces();
        let ui = theme.ui();
        let hosts: &[u32] = match theme.mode() {
            ThemeMode::Dark => &[
                0x111215, 0x141518, 0x191A1E, 0x1E1F22, 0x24262C, 0x292B32, 0x2B2D30,
            ],
            ThemeMode::Light => &[0xF0F2F5, 0xF7F8FA, 0xFBFCFD, 0xFFFFFF],
        };
        assert_eq!(s.focus, 0x3574F0);
        for host in hosts.iter().copied().chain([
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_canvas,
            ui.bg_editor,
            ui.bg_elevated,
            s.popup_bg,
            s.input_bg,
            s.combo_bg,
        ]) {
            assert_contrast(s.focus, host, 3.20);
        }
        for bg in [s.input_bg, s.combo_bg, s.tree_selected_bg] {
            for ink in [ui.text_primary, ui.text_muted, s.icon(IconRole::Neutral)] {
                assert_contrast(ink, bg, 4.5);
            }
        }
    }
}

#[cfg(feature = "gpui")]
#[test]
fn focus_halo_is_centered_and_leaves_layout_unchanged() {
    use ::gpui::{Styled, div, px, rgba};
    for theme in MODES {
        let mode = theme.mode();
        let mut idle = field_border(div(), mode, false);
        let mut focused = field_border(div(), mode, true);
        assert_eq!(idle.style().border_widths, focused.style().border_widths);
        assert!(idle.style().box_shadow.is_none());
        let shadows = focused.style().box_shadow.as_ref().unwrap();
        assert_eq!(shadows.len(), 1);
        let halo = &shadows[0];
        assert_eq!(halo.offset, Default::default());
        assert_eq!(halo.blur_radius, px(3.));
        assert_eq!(halo.spread_radius, px(1.5));
        assert_eq!(halo.color, rgba(mode.surfaces().focus_halo_rgba).into());
        assert!(!halo.inset);
    }
}

#[test]
fn syntax_contrast() {
    for theme in MODES {
        let mode = theme.mode();
        let syntax = theme.syntax();
        for (surface, base) in [
            ("editor", theme.ui().bg_editor),
            ("canvas", theme.ui().bg_canvas),
            ("current line", syntax.current_line),
        ] {
            for (state, bg) in [("base", base), ("active", theme.active_surface(base))] {
                let (role, ratio) = ROLES
                    .into_iter()
                    .map(|role| {
                        let ratio = contrast(syntax.color(role), bg);
                        assert!(
                            ratio >= 4.5,
                            "{mode:?} / {surface} ({state}) #{bg:06X} / {role:?} has contrast {ratio}, expected at least 4.5"
                        );
                        (role, ratio)
                    })
                    .min_by(|left, right| left.1.total_cmp(&right.1))
                    .expect("syntax roles are nonempty");
                println!(
                    "{mode:?} / {surface} ({state}) #{bg:06X} minimum {ratio:.6}:1 ({role:?})"
                );
            }
        }
    }
}

#[test]
fn syntax_contrast_current_line_lift() {
    for theme in MODES {
        let editor = theme.ui().bg_editor;
        let wash = theme.syntax().current_line;
        let ratio = contrast(wash, editor);
        let mode = theme.mode();
        let range = match mode {
            ThemeMode::Dark => {
                assert!(luminance(wash) > luminance(editor));
                1.24..=1.30
            }
            ThemeMode::Light => {
                assert!(luminance(wash) < luminance(editor));
                1.10..=1.14
            }
        };
        println!("{mode:?} / current line #{wash:06X} on editor #{editor:06X} {ratio:.6}:1");
        assert!(
            range.contains(&ratio),
            "{mode:?} current-line contrast {ratio} is outside {range:?}"
        );
    }
}

#[test]
fn diff_emphasis_keeps_aa_contrast() {
    for theme in MODES {
        let surfaces = theme.mode().surfaces();
        let ui = theme.ui();
        for (line, emphasis) in [
            (surfaces.diff_inserted, surfaces.diff_inserted_emphasis),
            (surfaces.diff_deleted, surfaces.diff_deleted_emphasis),
        ] {
            let line_luminance = luminance(line);
            let emphasis_luminance = luminance(emphasis);
            match theme.mode() {
                ThemeMode::Dark => assert!(emphasis_luminance > line_luminance),
                ThemeMode::Light => assert!(emphasis_luminance < line_luminance),
            }
            assert_contrast(line, emphasis, 1.30);
            for bg in [line, emphasis] {
                for role in ROLES {
                    assert_contrast(theme.syntax().color(role), bg, 4.5);
                }
                assert_contrast(ui.diagnostic_error, bg, 4.5);
            }
        }
    }
}

#[test]
fn review_toolbar_icons_keep_aa_contrast_in_each_state() {
    for theme in MODES {
        let ui = theme.ui();
        let focus = theme.mode().surfaces().focus;
        let pressed = match theme.mode() {
            ThemeMode::Dark => theme.selected_bg(),
            ThemeMode::Light => theme.active_surface(ui.bg_elevated),
        };
        for bg in [ui.bg_elevated, theme.hover_surface(ui.bg_elevated), pressed] {
            assert_contrast(ui.text_primary, bg, 4.5);
            assert_contrast(focus, bg, 3.2);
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
        (40., 26., 42., 40., 24., 18., 24., 180.)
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
    for theme in MODES {
        let s = theme.mode().surfaces();
        assert_eq!(theme.primary_button_bg(false), s.primary);
        assert_eq!(theme.primary_button_bg(true), s.primary_hover);
        assert_eq!((s.primary_button_fg, s.primary_border), (0xFFFFFF, None));
        for fill in [s.primary, s.primary_hover, s.primary_pressed] {
            assert_contrast(s.primary_button_fg, fill, 4.5);
        }
    }
}

#[test]
fn primary_boundaries_meet_three_to_one_on_panel_hosts() {
    for theme in MODES {
        let ui = theme.ui();
        let s = theme.mode().surfaces();
        // Primary actions use panel materials. Selected washes and popups
        // have different boundary contrast and are outside this host contract.
        for host in [
            ui.bg_window,
            ui.bg_sidebar,
            ui.bg_editor,
            ui.bg_elevated,
            ui.bg_canvas,
        ] {
            for fill in [s.primary, s.primary_hover, s.primary_pressed] {
                assert_contrast(fill, host, 3.);
            }
        }
    }
}

#[test]
fn dark_primary_contrast_on_elevated_material_uses_unrounded_ratios() {
    let dark = MODES[0];
    let s = dark.mode().surfaces();
    let elevated = dark.ui().bg_elevated;
    for (fill, expected) in [
        (s.primary, 3.102_912_056_2),
        (s.primary_hover, 3.359_141_178_9),
        (s.primary_pressed, 3.020_208_847_0),
    ] {
        let ratio = contrast(fill, elevated);
        assert!((ratio - expected).abs() < 1e-10, "#{fill:06X}: {ratio}:1");
    }
    assert_contrast(s.primary, elevated, 3.10);
}
#[test]
fn openidea_translations() {
    let en = I18nBundle::builtin(Locale::EnUs);
    for (k, v) in [
        (TextKey::AiKeep, "Keep"),
        (TextKey::AiRevert, "Revert"),
        (TextKey::AiComment, "Comment"),
        (TextKey::ScopeMainDag, "Main document dependencies"),
        (TextKey::ScopeProjectFiles, "Project files"),
        (TextKey::LocateCurrentFile, "Locate current file"),
        (TextKey::InlayHints, "Inlay hints"),
        (TextKey::InlayParameterHints, "Parameter name hints"),
        (TextKey::InlayTypeHints, "Inferred type hints"),
        (TextKey::WelcomeProjects, "Projects"),
        (TextKey::WelcomeNewProject, "New Project"),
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
fn project_creation_and_image_import_translations() {
    let zh = I18nBundle::builtin(Locale::ZhCn);
    let en = I18nBundle::builtin(Locale::EnUs);
    for (key, expected_zh, expected_en) in [
        (TextKey::WelcomeNewProject, "新建项目", "New Project"),
        (TextKey::ProjectName, "项目名称", "Project Name"),
        (
            TextKey::ProjectLocation,
            "位置（父文件夹）",
            "Location (Parent Folder)",
        ),
        (TextKey::ProjectTarget, "目标路径", "Target"),
        (
            TextKey::InvalidProjectName,
            "请输入有效的项目名称",
            "Enter a valid project name",
        ),
        (
            TextKey::InvalidProjectLocation,
            "请选择有效的父文件夹",
            "Choose a valid parent folder",
        ),
        (
            TextKey::EmptyProject,
            "空白 Typst 项目",
            "Empty Typst Project",
        ),
        (
            TextKey::UniverseTemplates,
            "Typst Universe 模板",
            "Typst Universe Templates",
        ),
        (TextKey::SearchTemplates, "搜索模板", "Search templates"),
        (
            TextKey::TemplatesLoading,
            "正在加载模板",
            "Loading templates",
        ),
        (
            TextKey::TemplatesOffline,
            "当前离线，仍可使用已缓存的模板",
            "Offline. Cached templates are still available.",
        ),
        (TextKey::CreateProject, "创建", "Create"),
        (TextKey::CreatingProject, "正在创建项目", "Creating project"),
        (
            TextKey::CreateProjectFailed,
            "无法创建项目",
            "Could not create project",
        ),
        (
            TextKey::ProjectNotEmpty,
            "目标已存在且不是空文件夹",
            "The target exists and is not an empty folder",
        ),
        (
            TextKey::ImageImportFailed,
            "无法导入图片",
            "Could not import image",
        ),
    ] {
        assert_eq!(zh.text(key), expected_zh, "{key:?}");
        assert_eq!(en.text(key), expected_en, "{key:?}");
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
        if key == TextKey::FontSample {
            // Both specimens exercise multilingual glyph coverage in the font preview.
            assert_eq!(zh.text(key), "中文排版 · かな · 한글 · ∫ α → β");
            assert_eq!(en.text(key), "Typography · 中文 · かな · 한글 · ∫ α → β");
        } else {
            assert!(
                !key.en_us().chars().any(|c| ('一'..='鿿').contains(&c)),
                "{key:?}"
            );
        }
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
        r#"{"Bogus":false}"#,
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
    bundle
        .switch(
            Locale::ZhCn,
            Some(r#"{"Save":"存盘","FutureKey":"Future translation"}"#),
        )
        .unwrap();
    assert_eq!(bundle.locale(), &Locale::ZhCn);
    assert_eq!(bundle.text(TextKey::Save), "存盘");
    assert_eq!(bundle.text(TextKey::OpenFile), "打开文件");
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
