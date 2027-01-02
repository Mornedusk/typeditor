use super::{
    AppSettings, BibFields, BibSort, BibView, Category, CompileMode, EditField, Standard, Zoom,
};
use crate::shell::tests::Temp;
use std::fs;
use typeditor_core::{
    compiler::Compiler,
    contracts::{BuildTrigger, CompileOutcome, CompilerService, ProjectConfig},
};
use typeditor_export::contracts::{ExportFormat, PdfStandard};
use typeditor_preview::contracts::PreviewCommand;
use typeditor_theme::contracts::{TextKey as K, ThemeProvider, Translator};

#[test]
fn settings_ink_and_focus_are_distinct_from_resting_outlines() {
    fn luminance(color: u32) -> f64 {
        let linear = |shift: u32| {
            let c = f64::from((color >> shift) & 255) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }
    for light in [false, true] {
        let theme = AppSettings {
            light,
            ..Default::default()
        }
        .theme();
        let ui = theme.ui();
        let s = theme.mode().surfaces();
        assert_eq!(ui.border_strong, theme.pair(0x393B40, 0xCFD4DE));
        assert_ne!(s.focus, s.control_border);
        for bg in [
            ui.bg_sidebar,
            ui.bg_window,
            ui.bg_editor,
            s.input_bg,
            s.combo_bg,
            s.tree_selected_bg,
        ] {
            for ink in [ui.text_muted, theme.icon_fg()] {
                let (a, b) = (luminance(bg), luminance(ink));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast >= 4.5, "{ink:x} on {bg:x} = {contrast}");
            }
        }
    }
}

#[test]
fn inline_preferences_upgrade_existing_settings_and_round_trip() {
    let mut cfg: AppSettings = serde_json::from_str(r#"{"font_size_px":18}"#).unwrap();
    assert_eq!(cfg.font_size_px, 18);
    assert!(cfg.inline_refs_citations && cfg.inline_footnotes && cfg.image_hover_preview);
    assert_eq!(
        serde_json::to_value(&cfg).unwrap()["inline_math_mode"],
        "all"
    );
    cfg.inline_refs_citations = false;
    cfg.inline_footnotes = false;
    cfg.image_hover_preview = false;
    for mode in ["off", "display_only", "all"] {
        use typeditor_editor::view::MathConcealMode;
        let mut json = serde_json::to_value(&cfg).unwrap();
        json["inline_math_mode"] = mode.into();
        let restored: AppSettings = serde_json::from_value(json).unwrap();
        let live = restored.concealment();
        assert_eq!(
            live.math_mode,
            match mode {
                "all" => MathConcealMode::All,
                "off" => MathConcealMode::Off,
                _ => MathConcealMode::DisplayOnly,
            }
        );
        assert!(!live.footnotes && !live.refs_and_citations && !live.image_hover);
        assert_eq!(
            serde_json::to_value(&restored).unwrap()["inline_math_mode"],
            mode
        );
        assert!(
            !restored.inline_refs_citations
                && !restored.inline_footnotes
                && !restored.image_hover_preview
        );
    }
}

#[test]
fn custom_font_and_delay_edits_validate_before_changing_live_values() {
    let mut prefs = AppSettings {
        dialog: super::SettingsDialogState {
            editing: EditField::Primary,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(!prefs.accept("   "));
    assert!(prefs.accept("Example Mono"));
    prefs.dialog.editing = EditField::Fallback;
    assert!(!prefs.accept("Example Mono"));
    assert!(prefs.accept("  汉字测试  "));
    assert_eq!(prefs.primary_font, "Example Mono");
    assert_eq!(prefs.fallback_fonts[0], "汉字测试");
    prefs.dialog.editing = EditField::Delay;
    assert!(!prefs.accept("401"));
    assert!(!prefs.accept("-1"));
    assert_eq!(prefs.debounce_ms, None);
    assert!(prefs.accept("160"));
    assert_eq!(prefs.debounce_ms, Some(160));
}

#[test]
fn bibliography_preferences_default_and_round_trip() -> serde_json::Result<()> {
    let mut settings: AppSettings = serde_json::from_str(r#"{"font_size_px":18}"#)?;
    let fields = BibFields {
        show_authors: true,
        show_venue_year: true,
        show_tags: true,
        show_doi_url: true,
        show_abstract: false,
        show_cited_badge: true,
    };
    assert_eq!(settings.bib_view, BibView::Entries);
    assert_eq!(settings.bib_sort, BibSort::Source);
    assert_eq!(settings.bib_fields, fields);
    assert!(settings.bib_strip_private_fields);
    assert!(settings.bib_tag_presets.is_empty());
    assert_eq!(
        serde_json::from_str::<AppSettings>(r#"{"bib_fields":{"show_tags":false}}"#)?.bib_fields,
        BibFields {
            show_tags: false,
            ..fields
        }
    );

    settings.bib_view = BibView::Source;
    settings.bib_sort = BibSort::Citations;
    settings.bib_fields = BibFields {
        show_authors: false,
        show_venue_year: false,
        show_tags: false,
        show_doi_url: false,
        show_abstract: true,
        show_cited_badge: false,
    };
    settings.bib_strip_private_fields = false;
    settings.dialog.editing = EditField::BibTagPresets;
    assert!(settings.accept("  方法学, review, 深度学习  "));
    assert_eq!(settings.bib_tag_presets, "方法学, review, 深度学习");
    assert_eq!(settings.dialog.editing, EditField::None);
    let mut restored: AppSettings = serde_json::from_value(serde_json::to_value(&settings)?)?;
    assert_eq!(restored.bib_view, settings.bib_view);
    assert_eq!(restored.bib_sort, settings.bib_sort);
    assert_eq!(restored.bib_fields, settings.bib_fields);
    assert_eq!(
        restored.bib_strip_private_fields,
        settings.bib_strip_private_fields
    );
    assert_eq!(restored.bib_tag_presets, settings.bib_tag_presets);

    restored.dialog.editing = EditField::BibTagPresets;
    assert!(!restored.accept("one\ntwo"));
    assert_eq!(restored.bib_tag_presets, settings.bib_tag_presets);
    assert!(restored.accept(""));
    assert!(restored.bib_tag_presets.is_empty());
    assert_eq!(restored.font_size_px, 18);
    Ok(())
}

#[test]
fn serialized_preferences_preserve_font_order_and_skip_transient_state() {
    let fonts = std::sync::Arc::new(vec!["Example Mono".into()]);
    let settings = AppSettings {
        primary_font: "JetBrains Mono".into(),
        fallback_fonts: vec![
            "思源黑体".into(),
            "PingFang SC".into(),
            "Microsoft YaHei UI".into(),
        ],
        font_size_px: 18,
        line_height: 1.75,
        ligatures: true,
        tab_width: 2,
        soft_wrap: false,
        format: true,
        dialog: super::SettingsDialogState {
            category: Category::Editor,
            editing: EditField::Delay,
            invalid: true,
            system_fonts: std::sync::Arc::downgrade(&fonts),
            ..Default::default()
        },
        ..Default::default()
    };
    let json = serde_json::to_value(&settings).unwrap();
    for key in [
        "dialog",
        "category",
        "editing",
        "invalid",
        "translations",
        "system_fonts",
    ] {
        assert!(json.get(key).is_none())
    }
    assert_eq!(json["format_on_save"], true);
    assert_eq!(json["font_size_px"], 18);
    let restored: AppSettings = serde_json::from_value(json).unwrap();
    assert_eq!(restored.primary_font, settings.primary_font);
    assert_eq!(restored.fallback_fonts, settings.fallback_fonts);
    assert_eq!(restored.editor_theme().metrics().editor_line_height, 31.5);
    assert!(!restored.soft_wrap && restored.ligatures);
    assert_eq!(restored.tab_width, 2);
}

#[test]
fn preference_file_is_replaced_without_leaving_temporary_files() {
    let dir = Temp::new();
    let path = dir.0.join("settings.json");
    let mut settings = AppSettings::default();
    settings.write(&path, 1).unwrap();
    settings.budget = 768;
    settings.write(&path, 2).unwrap();
    let loaded: AppSettings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(loaded.budget, 768);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[test]
fn assistant_preferences_round_trip_without_transient_ui() {
    let mut cfg = AppSettings::default();
    assert_eq!(cfg.assistant_width, None);
    cfg.assistant_width = Some(730.);
    cfg.agent.active = "custom".into();
    cfg.agent.current_mut().unwrap().effort = typeditor_ai::ThinkingEffort::XHigh;
    cfg.agent.current_mut().unwrap().fast_mode = true;
    cfg.agent.implicit_selection = false;
    cfg.dialog.editing = EditField::AgentCommand;
    assert!(cfg.accept("C:/Program Files/tools/agent.exe"));
    let fonts = std::sync::Arc::new(vec!["test".into()]);
    cfg.dialog.system_fonts = std::sync::Arc::downgrade(&fonts);
    let json = serde_json::to_value(&cfg).unwrap();
    assert_eq!(json["assistant_width"], 730.);
    assert!(json.get("system_fonts").is_none());
    let mut restored: AppSettings = serde_json::from_value(json).unwrap();
    assert!(restored.agent.active == "custom");
    assert_eq!(
        restored.agent.current().unwrap().effort,
        typeditor_ai::ThinkingEffort::High
    );
    assert!(!restored.agent.current().unwrap().fast_mode && !restored.agent.implicit_selection);
    assert_eq!(
        restored.agent.field_value(EditField::AgentCommand),
        "C:/Program Files/tools/agent.exe"
    );
    restored.assistant_width = Some(42.);
    restored.normalize();
    assert_eq!(restored.assistant_width, Some(260.));
}

#[test]
fn invalid_preferences_are_bounded_and_fallback_duplicates_are_removed() {
    let mut cfg: AppSettings = serde_json::from_str(
        r#"{
        "primary_font":" abc ", "fallback_fonts":["ABC","Noto"," noto ","","第二"],
        "font_size_px":255,"line_height":0.5,"tab_width":1,"preview_cache_mib":42,
        "render_workers":999,"debounce_ms":720,"png_dpi":0,"font_paths":["relative/path"]
    }"#,
    )
    .unwrap();
    cfg.normalize();
    assert_eq!(cfg.primary_font, "abc");
    assert_eq!(cfg.fallback_fonts, ["Noto", "第二"]);
    assert_eq!(
        (cfg.font_size_px, cfg.line_height, cfg.tab_width),
        (24, 1.2, 4)
    );
    assert_eq!(
        (cfg.budget, cfg.png_dpi, cfg.debounce_ms),
        (AppSettings::default().budget, 144, Some(400))
    );
    assert!(
        typeditor_preview::layout::RenderEngine::worker_count_range()
            .contains(&cfg.render_workers.unwrap())
    );
    assert!(cfg.font_paths.is_empty());
    cfg.budget = usize::MAX;
    cfg.normalize();
    assert_eq!(
        cfg.budget,
        typeditor_preview::layout::MAX_CACHE_MIB as usize
    );
    assert_eq!(super::CACHE_OPTIONS, [256, 384, 512, 1024, 2048]);
}

#[test]
fn minimap_and_preview_budget_defaults_and_round_trip() {
    let mut cfg: AppSettings = serde_json::from_str("{}").unwrap();
    cfg.normalize();
    assert_eq!(
        (cfg.minimap_max_width, cfg.budget),
        (88, AppSettings::default().budget)
    );
    for (width, budget) in [(64, 256), (88, 512), (112, 1024), (140, 2048)] {
        cfg.minimap_max_width = width;
        cfg.budget = budget;
        let mut restored: AppSettings =
            serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        restored.normalize();
        assert_eq!(
            (restored.minimap_max_width, restored.budget),
            (width, budget)
        );
    }
    cfg.minimap_max_width = 113;
    cfg.normalize();
    assert_eq!(cfg.minimap_max_width, 88);
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn minimap_width_changes_the_live_editor_text_viewport() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use gpui::{Focusable, px, size};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.simulate_resize(size(px(3200.), px(900.)));
    v.update(|w, cx| {
        let editor = shell.read(cx).editor().unwrap();
        w.focus(&editor.focus_handle(cx), cx);
        editor.update(cx, |e, cx| e.select_all(w, cx));
    });
    let mut right = Vec::new();
    for limit in [64, 88, 112, 140, 64] {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.change_settings(w, cx, |cfg| cfg.minimap_max_width = limit);
            })
        });
        v.run_until_parked();
        right.push(v.update(|_, cx| {
            shell
                .read(cx)
                .editor()
                .unwrap()
                .read(cx)
                .selection_pill_anchor()
                .unwrap()
                .text_bounds
                .right()
        }));
    }
    assert!(right[..4].windows(2).all(|p| p[0] > p[1]), "{right:?}");
    assert_eq!(right[0], right[4]);
    app.quit();
}

#[test]
fn manual_build_and_on_save_do_not_schedule_per_edit() {
    let mut prefs = AppSettings::default();
    assert!(prefs.should_compile(BuildTrigger::Edit));
    assert!(prefs.should_compile(BuildTrigger::ExternalChange));
    for mode in [CompileMode::OnSave, CompileMode::Manual] {
        prefs.compile_mode = mode;
        assert!(!prefs.should_compile(BuildTrigger::Edit));
        assert!(!prefs.should_compile(BuildTrigger::ExternalChange));
        assert!(prefs.should_compile(BuildTrigger::Refresh));
        assert_eq!(
            prefs.should_compile(BuildTrigger::Initial),
            mode == CompileMode::OnSave
        );
    }
}

#[test]
fn custom_paths_and_embedded_fonts_reach_a_real_manual_build() {
    let temp = Temp::new();
    let dir = &temp.0;
    let fonts = dir.join("fonts");
    let cache = dir.join("packages");
    fs::create_dir_all(&fonts).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(dir.join("main.typ"), "= Typst\n$ integral_0^1 x^2 dif x $").unwrap();
    let settings = AppSettings {
        font_paths: vec![fonts],
        package_cache_path: Some(cache),
        scan_system_fonts: false,
        debounce_ms: Some(130),
        compile_mode: CompileMode::Manual,
        ..Default::default()
    };
    let vfs = settings
        .open_vfs(ProjectConfig::new(dir, "main.typ"))
        .unwrap();
    assert_eq!(vfs.config().font_paths, settings.font_paths);
    assert_eq!(vfs.config().package_cache_path, settings.packages().cache);
    let build = vfs.build_id();
    let compiler = Compiler::new(std::sync::Arc::new(vfs)).unwrap();
    settings.configure_compiler(&compiler);
    assert!(
        compiler.latest().is_none()
            && compiler.status().pending.is_none()
            && compiler.status().running.is_none()
    );
    let published = compiler.subscribe();
    compiler.request(build, BuildTrigger::Refresh).unwrap();
    published
        .recv_timeout(std::time::Duration::from_secs(45))
        .unwrap();
    let publication = compiler.latest().unwrap();
    assert_eq!(publication.id, build);
    assert_eq!(publication.outcome, CompileOutcome::Success);
    assert_eq!(publication.last_success.as_ref().unwrap().pages.len(), 1);
}

#[test]
fn export_presets_and_renderer_commands_use_selected_settings() {
    let mut prefs = AppSettings {
        default_zoom: Zoom::Actual,
        png_dpi: 600,
        ..Default::default()
    };
    assert!(matches!(prefs.zoom(), PreviewCommand::Zoom(1.0)));
    assert_eq!(prefs.png(), ExportFormat::Png { dpi: 600 });
    for (chosen, expected) in [
        (Standard::Pdf17, PdfStandard::V_1_7),
        (Standard::A2b, PdfStandard::A_2b),
        (Standard::A3b, PdfStandard::A_3b),
    ] {
        prefs.pdf_standard = chosen;
        assert_eq!(
            prefs.pdf(),
            ExportFormat::Pdf {
                pdf_standard: Some(expected)
            }
        );
    }
}

#[test]
fn settings_catalog_is_complete_and_overrides_are_atomic() {
    let mut cfg = AppSettings::default();
    for english in [false, true] {
        cfg.english = english;
        let bundle = cfg.bundle();
        for &key in K::ALL {
            let expected = if english { key.en_us() } else { key.zh_cn() };
            assert!(!expected.trim().is_empty(), "{key:?}");
            assert_eq!(bundle.text(key), expected, "{key:?}");
        }
    }

    let json =
        r#"{"PrimaryFont":"Police","Settings":"Réglages","Copied":"Copié","Enabled":"Activé"}"#;
    cfg.install_locale(json.into()).unwrap();
    let installed = cfg.translations.clone().unwrap();
    let expected = [
        (K::PrimaryFont, "Police"),
        (K::Settings, "Réglages"),
        (K::Copied, "Copié"),
        (K::Enabled, "Activé"),
        (K::Language, "Interface Language"),
    ];
    for (key, value) in expected {
        assert_eq!(cfg.bundle().text(key), value);
    }

    for bad in [
        r#"{"PrimaryFont":" "}"#,
        r#"{"PrimaryFont":"X","PrimaryFont":"Y"}"#,
        r#"{"Copied":"New","Enabled":"A","Enabled":"B"}"#,
        r#"{"Copied":"A","Copied":"B"}"#,
        r#"{"Copied":"Changed","Enabled":"{unexpected}"}"#,
        r#"{"Unknown":42}"#,
        r#"{"Pages":"{current}"}"#,
        r#"{"EditorFonts":"{x}"}"#,
    ] {
        assert!(cfg.install_locale(bad.into()).is_err(), "{bad}");
        assert_eq!(cfg.json.as_deref(), Some(json));
        assert!(std::sync::Arc::ptr_eq(
            cfg.translations.as_ref().unwrap(),
            &installed
        ));
        for (key, value) in expected {
            assert_eq!(cfg.bundle().text(key), value);
        }
    }

    cfg.use_builtin_locale(true);
    assert!(cfg.json.is_none());
    assert!(cfg.translations.is_none());
    for (key, value) in [
        (K::Settings, "Settings"),
        (K::PrimaryFont, "Primary Code Font"),
        (K::Copied, "Copied"),
        (K::Enabled, "Enabled"),
    ] {
        assert_eq!(cfg.bundle().text(key), value);
    }
}

#[test]
fn saved_locale_keeps_known_overrides_alongside_retired_and_future_keys() {
    let dir = Temp::new();
    let path = dir.0.join("settings.json");
    let overrides = r#"{
        "WelcomeTemplates": "Templates",
        "Settings": "Preferences",
        "NewFromTemplate": "New from Template",
        "AcademicPaper": "Academic Paper",
        "Book3000": "3,000-Page Book",
        "Resume": "Résumé",
        "Slides": "Slides",
        "TemplateAcademic": "Sections, figures and references",
        "TemplateBook": "Long document with 3,000 pages",
        "TemplateSlides": "Widescreen presentation",
        "TemplateResume": "Profile and project experience",
        "BuildLog": "Compiler output",
        "FutureWizardLabel": "{new_param}",
        "DropImagesCount": "Dropping {count} images"
    }"#;
    let saved = serde_json::json!({"english": true, "locale_json": overrides});
    fs::write(&path, saved.to_string()).unwrap();

    let loaded = AppSettings::load_from(path);
    let bundle = loaded.bundle();
    assert_eq!(loaded.json.as_deref(), Some(overrides));
    assert_eq!(bundle.text(K::Settings), "Preferences");
    assert_eq!(bundle.text(K::DrawerBuildLog), "Compiler output");
    assert_eq!(bundle.text(K::DropImagesCount), "Dropping {count} images");
    assert_eq!(
        bundle.text(K::UniverseTemplates),
        "Typst Universe Templates"
    );
}

#[test]
fn argument_rows_preserve_spaces_and_reject_stale_indices() {
    let mut settings = AppSettings::default();
    let index = settings.agent.current().unwrap().extra_args.len();
    assert!(
        settings
            .agent
            .edit_field(EditField::AgentArg(index), " two words ")
    );
    assert_eq!(
        settings.agent.field_value(EditField::AgentArg(index)),
        " two words "
    );
    assert!(
        !settings
            .agent
            .edit_field(EditField::AgentArg(index + 2), "bad")
    );
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn capabilities_remove_controls_and_argument_rows_are_editable() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.change_settings(w, cx, |c| c.agent.active = "custom".into());
            s.assistant.open = true;
            s.show(crate::shell::Modal::Settings, w, cx);
            s.settings.dialog.category = Category::Agent;
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(
        v.debug_bounds("assistant-effort").is_none() && v.debug_bounds("assistant-fast").is_none()
    );
    assert!(v.debug_bounds("agent-effort").is_none());
    assert!(v.debug_bounds("assistant-model").is_none());
    assert!(v.debug_bounds("assistant-profile").is_some());
    assert!(v.debug_bounds("agent-model").is_some());
    assert!(v.debug_bounds("protocol").is_some());
    let name = v.debug_bounds("harness-input-AgentName").unwrap();
    let add_button = v.debug_bounds("add-arg").unwrap();
    assert_eq!(name.left(), add_button.left());
    for selector in [
        "harness-input-AgentName",
        "harness-input-AgentCommand",
        "harness-input-AgentWorkDir",
    ] {
        let control = v.debug_bounds(selector).unwrap();
        assert_eq!(control.left(), name.left());
        assert_eq!(control.size.height, gpui::px(26.));
    }
    let add = add_button.center();
    v.simulate_click(add, Default::default());
    v.run_until_parked();
    let argument = v.debug_bounds("harness-input-AgentArg(0)").unwrap();
    assert_eq!(argument.left(), name.left());
    assert_eq!(argument.size.height, gpui::px(26.));
    v.simulate_keystrokes("a space b");
    v.run_until_parked();
    v.update(|_, cx| {
        assert_eq!(
            shell
                .read(cx)
                .settings
                .current_profile()
                .unwrap()
                .extra_args,
            ["a b"]
        )
    });
    let remove = v.debug_bounds("remove-arg-0").unwrap().center();
    v.simulate_click(remove, Default::default());
    v.run_until_parked();
    v.update(|_, cx| {
        assert!(
            shell
                .read(cx)
                .settings
                .current_profile()
                .unwrap()
                .extra_args
                .is_empty()
        )
    });
    v.simulate_scale_factor_change(1.25);
    v.run_until_parked();
    let row = v.debug_bounds("settings-tab-8").unwrap();
    assert!((row.size.height - gpui::px(24.)).abs() <= gpui::px(0.5));
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn assistant_trigger_renders_complete_profile_and_model_names_at_each_scale() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use gpui::px;
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Hello");
    for light in [false, true] {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.light = light;
                s.settings.assistant_width = Some(480.);
                s.apply_settings(w, cx);
                s.assistant.open = true;
                cx.notify();
            })
        });
        for scale in [1., 1.25, 1.5] {
            v.simulate_scale_factor_change(scale);
            for (profile, expected, connected, pending) in [
                ("codex", "Codex", false, false),
                ("dsh", "DSH", false, false),
                ("codex", "AGY", true, false),
                ("codex", "GPT-6.3-Astra", true, false),
                ("codex", "GPT-6.3-Astra", true, true),
            ] {
                v.update(|w, cx| {
                    shell.update(cx, |s, cx| {
                        s.assistant.trigger_layout.take();
                        s.settings.agent.active = profile.into();
                        s.settings.set_probe_state(!connected, connected);
                        s.live = Default::default();
                        if connected {
                            s.test_live(w, cx);
                            let snap = &mut s.live.snapshot;
                            snap.options[0].choices[0].label =
                                typeditor_ai::ChoiceLabel::Peer(expected.into());
                            if pending {
                                snap.pending.insert("model".into(), "on".into());
                            }
                        }
                        cx.notify();
                    })
                });
                v.run_until_parked();
                let (button, label) = if connected {
                    ("assistant-model", "assistant-model-label")
                } else {
                    ("assistant-profile", "assistant-profile-label")
                };
                let frame = v.debug_bounds(button).unwrap();
                let slot = v.debug_bounds(label).unwrap();
                let icon = v.debug_bounds("assistant-model-icon").unwrap();
                assert!(slot.left() >= icon.right() && slot.right() <= frame.right() - px(4.));
                v.update(|w, cx| {
                    let s = shell.read(cx);
                    assert_eq!(s.settings.light, light);
                    assert_eq!(s.settings.detecting(), !connected);
                    assert_eq!(s.live.connected(), connected);
                    assert_eq!(w.scale_factor(), scale);
                    let layout = s.assistant.trigger_layout.borrow();
                    let layout = layout.as_ref().expect("rendered trigger label");
                    assert_eq!(
                        layout.text(),
                        expected,
                        "light={light}, {scale}x, pending={pending}"
                    );
                    let lines = layout.line_layouts();
                    assert_eq!(lines.len(), 1);
                    assert!(
                        lines[0].unwrapped_layout.width <= slot.size.width,
                        "{expected} in {slot:?}"
                    );
                });
            }
        }
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn model_trigger_hugs_short_labels_and_never_pushes_send_offscreen() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use gpui::{px, size};
    use typeditor_ai::ContextUsage;
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Hello");
    v.simulate_resize(size(px(1920.), px(900.)));
    let mut widths = Vec::new();
    for label in ["o3", "a-very-long-custom-model-name-that-must-ellipsize"] {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.settings.assistant_width = Some(700.);
                s.assistant.open = true;
                s.live.snapshot.options[0].choices[0].label =
                    typeditor_ai::ChoiceLabel::Peer(label.to_owned());
                s.live.snapshot.usage = Some(ContextUsage {
                    used_tokens: 500,
                    max_tokens: 1000,
                    percent: None,
                });
                cx.notify();
            })
        });
        v.run_until_parked();
        let attach = v.debug_bounds("attach-current").unwrap();
        let model = v.debug_bounds("assistant-model").unwrap();
        let context = v.debug_bounds("chat-usage").unwrap();
        let send = v
            .debug_bounds("send-chat")
            .or_else(|| v.debug_bounds("copy-fallback"))
            .unwrap();
        let footer = v.debug_bounds("assistant-actions").unwrap();
        let gap = px(crate::shell::assistant::GAP);
        assert_eq!(attach.left(), footer.left());
        assert!(model.left() - attach.right() >= gap);
        let last = if let Some(more) = v.debug_bounds("assistant-more") {
            assert_ne!(
                label, "o3",
                "short labels should leave room for reasoning and Fast"
            );
            assert_eq!(more.left() - model.right(), gap);
            more
        } else {
            let effort = v.debug_bounds("assistant-effort").unwrap();
            let fast = v.debug_bounds("assistant-fast").unwrap();
            assert_eq!(effort.left() - model.right(), gap);
            assert_eq!(fast.left() - effort.right(), gap);
            fast
        };
        if label == "o3" {
            assert!(model.left() - attach.right() > gap);
        }
        assert_eq!(context.left() - last.right(), gap);
        assert_eq!(send.left() - context.right(), gap);
        assert_eq!(send.right(), footer.right());
        widths.push(model.size.width);
    }
    assert!(widths[0] < widths[1], "{widths:?}");
    app.quit();
}

#[test]
fn sheet_breakpoints_reserve_one_value_rail_and_keep_the_scroll_gutter() {
    use super::ui::SheetLayout;
    for (window, nav, width) in [
        (1440., 232., 684.),
        (832., 220., 528.),
        (831., 220., 527.),
        (712., 220., 408.),
        (711., 0., 627.),
        (436., 0., 352.),
        (435., 0., 351.),
    ] {
        let l = SheetLayout::new(window);
        assert_eq!((l.nav, l.width), (nav, width));
        assert_eq!(l.stacked(), width < 352.);
        assert_eq!(width - l.value_width(), if l.stacked() { 0. } else { 146. });
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
mod sheet {
    use super::{BibFields, BibSort, BibView};
    use crate::shell::{
        Modal,
        tests::{WORKFLOW, project_window},
    };
    use gpui::{
        Bounds, InputEvent as _, KeyUpEvent, Keystroke, Pixels, VisualTestContext, px, size,
    };

    fn bounds(v: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
        v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"))
    }
    fn click(v: &mut VisualTestContext, id: &'static str) {
        let position = bounds(v, id).center();
        v.simulate_click(position, Default::default());
        v.run_until_parked();
    }
    fn keys(v: &mut VisualTestContext, keys: &str) {
        v.simulate_keystrokes(keys);
        v.run_until_parked();
    }
    fn find(v: &mut VisualTestContext, query: &str) {
        keys(
            v,
            if cfg!(target_os = "macos") {
                "cmd-f"
            } else {
                "ctrl-f"
            },
        );
        v.simulate_input(query);
        v.run_until_parked();
    }
    fn space(v: &mut VisualTestContext) {
        keys(v, "space");
        v.update(|w, cx| {
            w.dispatch_event(
                KeyUpEvent {
                    keystroke: Keystroke::parse("space").unwrap(),
                }
                .to_platform_input(),
                cx,
            );
        });
        v.run_until_parked();
    }

    #[test]
    fn settings_paint_gunmetal_frames_and_distinct_selections_in_both_themes() {
        use gpui::rgb;
        use typeditor_theme::contracts::{DIALOG_RADIUS, ThemeProvider};
        let _lane = WORKFLOW.lock();
        let (tmp, app, mut v, shell) = project_window("Hello");
        for (light, wash) in [(false, 0x262b34), (true, 0xdae2ec)] {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.light = light;
                    s.settings.english = light;
                    s.apply_settings(w, cx);
                    s.settings.font_paths = vec![tmp.0.clone()];
                    s.show(Modal::Settings, w, cx);
                })
            });
            v.run_until_parked();
            click(&mut v, "settings-tab-0");
            let colors = v.update(|_, cx| shell.read(cx).theme.mode().surfaces());
            let assert_frame = |v: &mut VisualTestContext, id, fill| {
                let (quads, scale) = v.update(|w, _| (w.painted_quads(), w.scale_factor()));
                let frame = bounds(v, id).scale(scale);
                // GPUI paints the fill before children and the border after them.
                assert!(
                    quads
                        .iter()
                        .any(|q| q.bounds == frame && q.background == rgb(fill).into()),
                    "incorrect fill on {id}, light={light}"
                );
                assert!(
                    quads.iter().any(|q| q.bounds == frame
                        && q.border_color == rgb(colors.control_border).into()),
                    "incorrect frame on {id}, light={light}"
                );
                assert!(
                    !quads.iter().any(|q| frame.contains(&q.bounds.center())
                        && q.bounds.size == size(px(1.), px(24.)).scale(scale)
                        && q.background == rgb(colors.control_border).into()),
                    "unexpected internal divider on {id}, light={light}"
                );
            };
            assert_frame(&mut v, "settings-search", colors.input_bg);
            assert_frame(&mut v, "theme-select", colors.combo_bg);
            assert_frame(&mut v, "reset-settings", colors.combo_bg);
            let host = bounds(&mut v, "settings-nav");
            let search = bounds(&mut v, "settings-search");
            let icon = bounds(&mut v, "settings-search-icon");
            v.update(|w, _| {
                crate::shell::tests::assert_field_paint(w, search, host, colors.control_border)
            });
            for id in ["theme-select", "reset-settings", "settings-search"] {
                let frame = bounds(&mut v, id);
                v.simulate_mouse_move(frame.center(), None, Default::default());
                v.run_until_parked();
                assert_eq!(bounds(&mut v, id), frame);
                v.update(|w, _| {
                    assert!(
                        w.painted_quads().iter().any(|q| {
                            q.bounds == frame.scale(w.scale_factor())
                                && q.border_color == rgb(colors.control_border_hover).into()
                        }),
                        "incorrect hover stroke on {id}, light={light}"
                    );
                });
            }
            click(&mut v, "settings-search");
            assert_eq!(search, bounds(&mut v, "settings-search"));
            assert_eq!(icon, bounds(&mut v, "settings-search-icon"));
            v.update(|w, _| crate::shell::tests::assert_field_paint(w, search, host, 0x3574F0));
            let footer = bounds(&mut v, "settings-footer");
            v.update(|w, cx| {
                let scale = w.scale_factor();
                let ui = shell.read(cx).ui();
                let radius = px(DIALOG_RADIUS - 1.).scale(scale);
                assert!(
                    w.painted_quads()
                        .iter()
                        .any(|q| q.bounds == footer.scale(scale)
                            && q.background == rgb(ui.bg_sidebar).into()
                            && q.corner_radii.bottom_left == radius
                            && q.corner_radii.bottom_right == radius)
                );
            });
            for (tab, id) in [
                ("settings-tab-6", "font-dir-0"),
                ("settings-tab-8", "harness-profile-0"),
            ] {
                click(&mut v, tab);
                let item = bounds(&mut v, id);
                let selected = bounds(&mut v, tab);
                v.update(|w, _| {
                    assert!(
                        w.painted_quads()
                            .iter()
                            .any(|q| q.bounds == selected.scale(w.scale_factor())
                                && q.background == rgb(colors.tree_selected_bg).into()),
                        "incorrect selection for {tab}, light={light}"
                    );
                    assert!(
                        w.painted_quads()
                            .iter()
                            .any(|q| q.bounds == item.scale(w.scale_factor())
                                && q.background == rgb(wash).into()),
                        "incorrect selection wash for {id}, light={light}"
                    );
                });
            }
            assert_frame(&mut v, "harness-input-AgentCommand", colors.input_bg);
            let path = bounds(&mut v, "harness-input-AgentCommand");
            let folder = bounds(&mut v, "browse-AgentCommand");
            let sources = bounds(&mut v, "sources-AgentCommand");
            assert_eq!(path.right() - sources.right(), px(1.));
            assert_eq!(folder.right(), sources.left());
            click(&mut v, "settings-done");
        }
        app.quit();
    }

    #[test]
    fn unavailable_controls_explain_their_state_and_ignore_clicks() {
        use super::{EditField, K};
        let _lane = WORKFLOW.lock();
        let (tmp, app, mut v, shell) = project_window("Hello");
        v.simulate_accessibility_activation();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.fallback_fonts = vec!["Example".into()];
                s.show(Modal::Settings, w, cx);
            })
        });
        v.run_until_parked();
        let explains = |v: &mut VisualTestContext, reason| {
            v.update(|w, cx| {
                let reason = shell.read(cx).t(reason);
                let tree: serde_json::Value =
                    serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
                assert!(
                    tree["nodes"]
                        .as_object()
                        .unwrap()
                        .values()
                        .any(|n| n["aria"]["role"] == "Button"
                            && n["aria"]["description"]
                                .as_str()
                                .is_some_and(|s| s.contains(&reason))),
                    "missing disabled reason {reason}"
                );
            });
        };
        click(&mut v, "settings-tab-3");
        explains(&mut v, K::FirstFont);
        explains(&mut v, K::LastFont);
        click(&mut v, "fallback-chevron-up-0");
        click(&mut v, "fallback-chevron-down-0");
        click(&mut v, "settings-tab-8");
        explains(&mut v, K::FixedHarness);
        click(&mut v, "harness-remove");
        v.update(|_, cx| assert_eq!(shell.read(cx).settings.profiles().len(), 4));
        click(&mut v, "settings-tab-5");
        explains(&mut v, K::NoSources);
        click(&mut v, "sources-Tinymist");
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                assert!(s.settings.dialog.source_menu.is_none());
                s.settings.lsp_override_path = Some(tmp.0.join("custom-server"));
                cx.notify();
            })
        });
        v.run_until_parked();
        click(&mut v, "sources-Tinymist");
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.settings.dialog.source_menu, Some(EditField::Tinymist));
                s.settings.dialog.source_menu = None;
                s.settings.lsp_enabled = false;
                cx.notify();
            })
        });
        v.run_until_parked();
        explains(&mut v, K::EnableService);
        for id in ["path-Tinymist", "sources-Tinymist", "settings-restart-lsp"] {
            click(&mut v, id);
        }
        v.update(|_, cx| {
            let settings = &shell.read(cx).settings;
            assert_eq!(settings.dialog.editing, EditField::None);
            assert_eq!(settings.dialog.source_menu, None);
            assert_eq!(settings.fallback_fonts, ["Example"]);
        });
        app.quit();
    }

    #[test]
    fn raster_workers_fits_the_localized_default_on_the_cache_budget_row() {
        use super::{K, Translator};
        use crate::shell::surface;
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        for (english, expected) in [(false, "系统默认"), (true, "System Default")] {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.english = english;
                    s.settings.render_workers = None;
                    s.apply_settings(w, cx);
                    s.show(Modal::Settings, w, cx);
                })
            });
            v.run_until_parked();
            click(&mut v, "settings-tab-7");
            for scale in [1., 1.25, 1.5] {
                v.simulate_scale_factor_change(scale);
                v.run_until_parked();
                let budget = bounds(&mut v, "preview-budget");
                let workers = bounds(&mut v, "raster-workers");
                let sheet = bounds(&mut v, "property-sheet");
                assert_eq!(workers.size.width, px(136.), "{expected} at {scale}x");
                assert_eq!(budget.top(), workers.top(), "{expected} at {scale}x");
                assert!(workers.right() <= sheet.right());
                v.update(|w, cx| {
                    let shell = shell.read(cx);
                    let value = shell.tr.text(K::SystemDefault);
                    assert_eq!(value, expected);
                    // Select::small reserves two borders, 8/6 px padding,
                    // a quarter-rem gap and a 0.875-rem trailing caret.
                    let available = workers.size.width - px(2. + 8. + 6.) - w.rem_size() * 1.125;
                    let needed = surface::selectable_advance(w, cx, value, 12.);
                    assert!(
                        needed <= available,
                        "{value} at {scale}x needs {needed:?}, available {available:?}"
                    );
                    let label = shell.tr.text(K::RasterThreads);
                    assert!(workers.left() - budget.right() >= surface::advance(w, label, 13.));
                });
            }
            click(&mut v, "settings-done");
        }
        app.quit();
    }

    #[test]
    fn done_uses_a_borderless_dark_primary_with_contrast_in_all_states() {
        use crate::shell::{K, tests::contrast};
        use gpui::{BoxShadow, Edges, InteractiveElement, Styled, rgb};
        use typeditor_theme::{
            contracts::ThemeProvider,
            tokens::{METRICS, focus_ring_shadow},
        };
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.simulate_keystrokes("tab");
        v.run_until_parked();
        let focus_width = px(METRICS.focus_ring_width);
        let (mut done, expected_shadows, host) = v.update(|w, cx| {
            let focus = w.focused(cx).expect("keyboard focus");
            shell.update(cx, |s, cx| {
                s.command(K::ThemeDark, w, cx);
                let colors = s.theme.mode().surfaces();
                let host = s.ui().bg_sidebar;
                let mut done = s.settings_done(cx);
                assert!(colors.primary_border.is_none());
                assert_eq!(done.style().background, Some(rgb(colors.primary).into()));
                assert!(done.style().border_color.is_none_or(|color| color.a == 0.));
                assert!(
                    done.style()
                        .box_shadow
                        .as_ref()
                        .is_none_or(|shadows| shadows.iter().all(|shadow| !shadow.inset))
                );
                let expected_shadows = [
                    focus_ring_shadow(s.theme.mode()),
                    BoxShadow::new(px(0.), px(0.), rgb(colors.focus).into())
                        .spread_radius(focus_width),
                ];
                assert!(contrast(colors.focus, host) >= 3.2);
                assert_eq!(colors.primary_button_fg, 0xFFFFFF);
                for fill in [colors.primary, colors.primary_hover, colors.primary_pressed] {
                    assert!(contrast(fill, host) >= 3.);
                    assert!(contrast(fill, s.ui().bg_elevated) >= 3.);
                    assert!(contrast(colors.primary_button_fg, fill) >= 4.5);
                }
                (done.track_focus(&focus), expected_shadows, host)
            })
        });
        v.draw(
            gpui::point(px(0.), px(0.)),
            size(px(80.), px(26.)),
            |w, cx| {
                let focused = done.interactivity().compute_style(None, None, w, cx);
                assert_eq!(focused.box_shadow.len(), expected_shadows.len());
                assert!(focused.box_shadow.iter().all(|shadow| !shadow.inset));
                for shadow in expected_shadows {
                    assert!(focused.box_shadow.contains(&shadow), "missing {shadow:?}");
                }
                assert_eq!(focused.border_color, Some(rgb(host).into()));
                assert_eq!(focused.border_widths, Edges::all(focus_width.into()));
                gpui::div()
            },
        );
        app.quit();
    }

    #[test]
    fn settings_pages_share_the_sheet_and_all_booleans_are_square() {
        use super::super::catalog::Field;
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.show(Modal::Settings, w, cx);
                assert_eq!(
                    s.settings_catalog()
                        .iter()
                        .filter(|r| matches!(r.field, Field::Check(_)))
                        .count(),
                    27
                );
            })
        });
        v.run_until_parked();
        let dialog = bounds(&mut v, "settings-dialog");
        assert_eq!(dialog.size, size(px(968.), px(688.)));
        let nav = bounds(&mut v, "settings-nav");
        assert_eq!(nav.size.width, px(232.));
        assert_eq!(bounds(&mut v, "settings-header").size.height, px(40.));
        assert_eq!(bounds(&mut v, "settings-breadcrumb").size.height, px(36.));
        assert_eq!(bounds(&mut v, "settings-search").size.height, px(26.));
        let first = bounds(&mut v, "settings-tab-0");
        assert_eq!(first.top() - nav.top(), px(66.));
        assert_eq!(first.size.height, px(24.));
        assert_eq!(bounds(&mut v, "settings-footer").size.height, px(50.));
        for id in ["reset-settings", "settings-done"] {
            assert_eq!(bounds(&mut v, id).size.height, px(26.));
        }
        for (page, detail, height) in [
            ("settings-tab-5", "settings-scope-5", 12.),
            ("settings-tab-6", "settings-scope-6", 12.),
            ("settings-tab-7", "settings-scope-7", 12.),
            ("settings-tab-8", "settings-profile-count", 16.),
            ("settings-tab-9", "settings-shortcut-count", 16.),
        ] {
            let row = bounds(&mut v, page);
            let mark = bounds(&mut v, detail);
            assert_eq!(row.right() - mark.right(), px(6.), "{detail}");
            assert_eq!(row.center().y, mark.center().y, "{detail}");
            assert_eq!(mark.size.height, px(height), "{detail}");
        }
        let form = bounds(&mut v, "property-sheet");
        assert_eq!(form.size.width, px(684.));
        assert_eq!(form.left() - nav.right(), px(20.));
        let value = form.left() + px(146.);
        assert_eq!(bounds(&mut v, "theme-select").left(), value);
        click(&mut v, "settings-tab-1");
        for id in ["language-select", "sidebar-select"] {
            assert_eq!(bounds(&mut v, id).left(), value, "{id}");
        }
        let mut squares = 0;
        for (tab, checks) in [
            ("settings-tab-0", &["square-Motion"][..]),
            ("settings-tab-1", &[][..]),
            (
                "settings-tab-2",
                &[
                    "square-Wrap",
                    "square-Pair",
                    "square-Minimap",
                    "square-AutoSave",
                    "square-Format",
                ][..],
            ),
            ("settings-tab-3", &["square-Ligatures"][..]),
            (
                "settings-tab-4",
                &[
                    "square-Inlay",
                    "square-Parameters",
                    "square-Types",
                    "square-References",
                    "square-Footnotes",
                    "square-Images",
                ][..],
            ),
            ("settings-tab-5", &["square-Service"][..]),
            ("settings-tab-6", &["square-SystemFonts"][..]),
            (
                "settings-tab-7",
                &["square-Spread", "square-Paper", "square-Hud"][..],
            ),
            (
                "settings-tab-8",
                &["square-Harness", "square-Selection"][..],
            ),
            ("settings-tab-9", &[][..]),
            (
                "settings-tab-10",
                &[
                    "square-BibAuthors",
                    "square-BibVenueYear",
                    "square-BibTags",
                    "square-BibDoiUrl",
                    "square-BibAbstract",
                    "square-BibCitedBadge",
                    "square-BibStripPrivateFields",
                ][..],
            ),
        ] {
            click(&mut v, tab);
            for id in checks {
                let square = bounds(&mut v, id);
                assert_eq!(square.size, size(px(14.), px(14.)), "{id}");
                let indent = if matches!(*id, "square-Parameters" | "square-Types") {
                    22.
                } else {
                    0.
                };
                assert_eq!(
                    square.left() - form.left(),
                    px(if tab == "settings-tab-8" {
                        173.
                    } else {
                        indent
                    }),
                    "{id}"
                );
                squares += 1;
            }
        }
        assert_eq!(squares, 27);
        for id in ["bib-default-view", "bib-default-sort", "bib-tag-presets"] {
            let control = bounds(&mut v, id);
            assert_eq!(control.left(), value, "{id}");
            assert_eq!(control.size.height, px(26.), "{id}");
        }
        click(&mut v, "settings-tab-3");
        let size_field = bounds(&mut v, "font-size");
        let leading = bounds(&mut v, "line-height");
        assert_eq!(size_field.left(), value);
        assert_eq!(leading.size, size(px(76.), px(26.)));
        assert_eq!(size_field.size, leading.size);
        assert_eq!(leading.top(), size_field.top());
        assert_eq!(
            leading.center().y,
            bounds(&mut v, "height-default").center().y
        );
        assert_eq!(
            bounds(&mut v, "primary-font").top(),
            bounds(&mut v, "other-Primary").top()
        );
        assert_eq!(bounds(&mut v, "font-sample").size.height, px(60.));
        click(&mut v, "settings-tab-8");
        let value = value + px(173.);
        let mut previous = None;
        for id in ["harness-add", "harness-remove", "harness-detect"] {
            let button = bounds(&mut v, id);
            assert_eq!(button.size, size(px(24.), px(24.)));
            if let Some(right) = previous {
                assert_eq!(button.left() - right, px(2.));
            }
            previous = Some(button.right());
        }
        assert_eq!(bounds(&mut v, "harness-input-AgentName").left(), value);
        assert_eq!(bounds(&mut v, "protocol").left(), value);
        assert!(bounds(&mut v, "harness-profiles").size.width <= px(160.));
        assert_eq!(bounds(&mut v, "harness-profile-0").size.height, px(24.));
        app.quit();
    }

    #[test]
    fn bibliography_presets_commit_with_done_and_survive_reopening() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.change_settings(w, cx, |cfg| {
                    cfg.bib_view = BibView::Source;
                    cfg.bib_sort = BibSort::Author;
                    cfg.bib_strip_private_fields = false;
                    cfg.font_size_px = 18;
                });
                s.show(Modal::Settings, w, cx);
            })
        });
        v.run_until_parked();
        click(&mut v, "settings-tab-10");
        assert!(v.debug_bounds("breadcrumb-Bibliography").is_some());
        click(&mut v, "check-BibAbstract");
        click(&mut v, "bib-tag-presets");
        assert!(v.debug_bounds("bib-tag-presets-editor").is_some());
        v.simulate_input("方法学, review");
        v.run_until_parked();
        click(&mut v, "settings-done");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.settings.bib_tag_presets, "方法学, review");
                assert!(s.settings.bib_fields.show_abstract);
                s.show(Modal::Settings, w, cx);
            })
        });
        v.run_until_parked();
        click(&mut v, "bib-tag-presets");
        v.update(|_, cx| {
            let input = &shell.read(cx).overlay.input;
            assert_eq!(input.read(cx).value().as_str(), "方法学, review");
        });
        click(&mut v, "reset-settings");
        v.update(|_, cx| {
            let cfg = &shell.read(cx).settings;
            assert!(cfg.bib_tag_presets.is_empty());
            assert_eq!(cfg.bib_view, BibView::Entries);
            assert_eq!(cfg.bib_sort, BibSort::Source);
            assert_eq!(cfg.bib_fields, BibFields::default());
            assert!(cfg.bib_strip_private_fields);
            assert_eq!(cfg.font_size_px, 18);
        });
        assert!(v.debug_bounds("bib-tag-presets").is_some());
        app.quit();
    }

    #[test]
    fn search_navigates_all_pages_keeps_dependencies_and_clears_before_dismiss() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| shell.update(cx, |s, cx| s.show(Modal::Settings, w, cx)));
        v.run_until_parked();
        for (query, id) in [
            ("locale", "language-select"),
            ("parameter", "check-Parameters"),
            ("debounce", "debounce-mode"),
            ("workers", "raster-workers"),
            ("executable", "harness-input-AgentCommand"),
            ("ctrl+n", "settings-tab-9"),
        ] {
            find(&mut v, query);
            assert!(v.debug_bounds("settings-count").is_some(), "{query}");
            assert!(v.debug_bounds(id).is_some(), "{query}");
            if query == "parameter" {
                assert!(v.debug_bounds("check-Inlay").is_some());
                assert!(v.debug_bounds("check-Wrap").is_none());
                click(&mut v, "check-Inlay");
                click(&mut v, "check-Parameters");
                v.update(|_, cx| {
                    let c = &shell.read(cx).settings;
                    assert!(!c.inlay && c.parameters);
                });
            }
            keys(&mut v, "escape");
            assert!(v.debug_bounds("theme-select").is_some());
            assert!(v.debug_bounds("clear-settings").is_none());
        }
        find(&mut v, "notfoundxyz");
        click(&mut v, "clear-empty");
        assert!(v.debug_bounds("theme-select").is_some());
        find(&mut v, "wrap");
        keys(&mut v, "enter");
        space(&mut v);
        v.update(|_, cx| assert!(!shell.read(cx).settings.soft_wrap));
        keys(&mut v, "escape");
        assert!(v.debug_bounds("settings-dialog").is_some());
        keys(&mut v, "escape");
        assert!(v.debug_bounds("settings-dialog").is_none());
        app.quit();
    }

    #[test]
    fn tab_exposes_last_ring_and_narrow_category_picker_keeps_search() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| shell.update(cx, |s, cx| s.show(Modal::Settings, w, cx)));
        v.run_until_parked();
        click(&mut v, "settings-tab-4");
        v.simulate_resize(size(px(1200.), px(380.)));
        v.run_until_parked();
        let view = bounds(&mut v, "settings-viewport");
        assert!(bounds(&mut v, "check-Images").bottom() > view.bottom());
        click(&mut v, "check-Parameters");
        for _ in 0..5 {
            keys(&mut v, "tab");
        }
        let last = bounds(&mut v, "check-Images");
        assert!(last.bottom() + px(4.) <= view.bottom(), "{last:?} {view:?}");
        find(&mut v, "locale");
        assert!(v.debug_bounds("check-Images").is_none());
        keys(&mut v, "escape");
        assert_eq!(bounds(&mut v, "check-Images"), last);
        space(&mut v);
        v.update(|_, cx| assert!(!shell.read(cx).settings.image_hover_preview));
        v.simulate_resize(size(px(430.), px(510.)));
        v.run_until_parked();
        assert!(v.debug_bounds("settings-nav").is_none());
        assert!(v.debug_bounds("settings-search").is_some());
        assert_eq!(
            bounds(&mut v, "settings-dialog").size,
            size(px(398.), px(478.))
        );
        click(&mut v, "category-menu");
        assert!(v.debug_bounds("settings-tab-5").is_some());
        keys(&mut v, "down enter");
        assert!(v.debug_bounds("compile-mode").is_some());
        assert!(v.debug_bounds("settings-tab-5").is_none());
        app.quit();
    }

    #[test]
    fn tree_search_history_and_breadcrumbs_in_both_themes() {
        let _lane = WORKFLOW.lock();
        for light in [false, true] {
            let (_tmp, app, mut v, shell) = project_window("Hello");
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.light = light;
                    s.settings.english = light;
                    s.apply_settings(w, cx);
                    s.show(Modal::Settings, w, cx)
                })
            });
            v.run_until_parked();
            click(&mut v, "settings-tab-3");
            assert!(v.debug_bounds("breadcrumb-Typography").is_some());
            click(&mut v, "settings-toggle-1");
            assert!(v.debug_bounds("settings-tab-3").is_none());
            assert!(v.debug_bounds("breadcrumb-Typography").is_some());
            find(&mut v, "auto pair");
            assert!(v.debug_bounds("settings-tab-2").is_some());
            assert!(v.debug_bounds("settings-tab-3").is_none());
            assert!(v.debug_bounds("breadcrumb-Editor").is_some());
            keys(&mut v, "escape");
            assert!(v.debug_bounds("settings-tab-2").is_none());
            click(&mut v, "settings-group-1");
            assert!(v.debug_bounds("breadcrumb-Typography").is_some());
            click(&mut v, "settings-tab-5");
            assert!(v.debug_bounds("breadcrumb-Compiler").is_some());
            assert!(v.debug_bounds("tinymist-status").is_some());
            click(&mut v, "settings-back");
            assert!(v.debug_bounds("breadcrumb-Typography").is_some());
            click(&mut v, "settings-back");
            assert!(v.debug_bounds("breadcrumb-General").is_some());
            click(&mut v, "settings-forward");
            assert!(v.debug_bounds("breadcrumb-Typography").is_some());
            keys(&mut v, "left left");
            assert!(v.debug_bounds("settings-tab-2").is_none());
            keys(&mut v, "right right enter");
            assert!(v.debug_bounds("breadcrumb-Editor").is_some());
            click(&mut v, "check-Pair");
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert!(!s.settings.auto_pair);
                assert!(!s.session.tabs.is_empty());
                assert!(s.session.tabs.iter().all(|t| !t.view.read(cx).auto_pair()));
            });
            click(&mut v, "reset-settings");
            v.update(|_, cx| {
                let c = &shell.read(cx).settings;
                assert!(c.auto_pair);
                assert_eq!(c.light, light)
            });
            click(&mut v, "settings-done");
            assert!(v.debug_bounds("settings-dialog").is_none());
            app.quit();
        }
    }
    #[test]
    fn settings_reconfigure_and_restart_the_project_server() -> gpui::Result<()> {
        use std::time::{Duration, Instant};
        use typeditor_core::contracts::LspStatus;

        let _lane = WORKFLOW.lock();
        let (tmp, app, mut v, shell) = project_window("#let count = 42");
        let client = v.update(|_, cx| {
            shell
                .read(cx)
                .session
                .project
                .as_ref()
                .and_then(|p| p.lsp.clone())
                .expect("project client")
        });
        let events = client.subscribe_events();
        let until = Instant::now() + Duration::from_secs(30);
        while client.status() == LspStatus::Starting {
            events.recv_deadline(until)?;
        }
        let available = matches!(client.status(), LspStatus::Ready { .. });
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.change_settings(w, cx, |cfg| cfg.lsp_enabled = false)
            })
        });
        v.run_until_parked();
        while client.status() != LspStatus::Stopped {
            events.recv_deadline(until)?;
        }
        assert!(client.pid().is_none());
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.change_settings(w, cx, |cfg| {
                    cfg.lsp_enabled = true;
                    cfg.lsp_override_path = Some(tmp.0.join("missing-tinymist"));
                })
            })
        });
        v.run_until_parked();
        while !matches!(client.status(), LspStatus::Unavailable { .. }) {
            events.recv_deadline(until)?;
        }
        if available {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.change_settings(w, cx, |cfg| cfg.lsp_override_path = None);
                    s.show(Modal::Settings, w, cx);
                })
            });
            while !matches!(client.status(), LspStatus::Ready { .. }) {
                events.recv_deadline(until)?;
            }
            let pid = client.pid().expect("live PID");
            let last = client.logs_since(0).last().expect("initialize").id;
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.change_settings(w, cx, |cfg| {
                        cfg.inlay_type_hints = false;
                        cfg.parameters = false;
                    })
                })
            });
            v.run_until_parked();
            while !client
                .logs_since(last)
                .iter()
                .any(|e| e.method == "workspace/didChangeConfiguration")
            {
                events.recv_deadline(until)?;
            }
            assert_eq!(client.pid(), Some(pid));
            click(&mut v, "settings-tab-5");
            click(&mut v, "settings-restart-lsp");
            while client.pid().is_none_or(|p| p == pid)
                || !matches!(client.status(), LspStatus::Ready { .. })
            {
                events.recv_deadline(until)?;
            }
            assert_eq!(client.telemetry().open_documents, 1);
        }
        app.quit();
        Ok(())
    }

    #[test]
    fn settings_path_focus_keeps_the_editor_and_suffix_aligned() {
        use typeditor_theme::contracts::ThemeProvider;
        let _lane = WORKFLOW.lock();
        for light in [false, true] {
            let (_tmp, app, mut v, shell) = project_window("Hello");
            let idle = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.change_settings(w, cx, |settings| settings.light = light);
                    s.show(Modal::Settings, w, cx);
                    s.theme.mode().surfaces().control_border
                })
            });
            v.run_until_parked();
            click(&mut v, "settings-tab-5");
            click(&mut v, "path-Tinymist");
            let geometry = [0x3574F0, idle].map(|color| {
                if color == idle {
                    // Leave the hover state as well as keyboard focus.
                    let outside = bounds(&mut v, "settings-header").center();
                    v.simulate_mouse_move(outside, None, Default::default());
                    v.update(|w, cx| w.blur(cx));
                    v.run_until_parked();
                }
                let frame = bounds(&mut v, "editing-path");
                let host = bounds(&mut v, "settings-viewport");
                let icon = bounds(&mut v, "browse-Tinymist");
                let text = v.update(|w, cx| {
                    crate::shell::tests::assert_field_paint(w, frame, host, color);
                    shell.read(cx).overlay.input.read(cx).text_bounds().unwrap()
                });
                (frame, icon, text)
            });
            assert_eq!(geometry[0], geometry[1]);
            app.quit();
        }
    }

    #[test]
    fn done_validates_the_current_path_before_dismissal() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| shell.update(cx, |s, cx| s.show(Modal::Settings, w, cx)));
        v.run_until_parked();
        click(&mut v, "settings-tab-5");
        click(&mut v, "path-Tinymist");
        v.simulate_input("relative");
        v.run_until_parked();
        click(&mut v, "settings-done");
        assert!(v.debug_bounds("path-error").is_some());
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(s.settings.lsp_override_path.is_none());
                s.overlay.input.update(cx, |i, cx| i.set_value("", w, cx));
            })
        });
        v.run_until_parked();
        click(&mut v, "settings-done");
        assert!(v.debug_bounds("settings-dialog").is_none());
        app.quit();
    }
    #[test]
    fn harness_master_detail_edits_disabled_profiles_and_removes_nearest() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| shell.update(cx, |s, cx| s.configure_harness(w, cx)));
        v.run_until_parked();
        click(&mut v, "harness-profile-1");
        v.update(|_, cx| {
            let c = &shell.read(cx).settings;
            assert_eq!(c.agent.detail_id(), c.profiles()[1].id)
        });
        click(&mut v, "check-Harness");
        v.update(|_, cx| {
            let c = &shell.read(cx).settings;
            assert!(!c.profiles()[1].enabled);
            assert!(c.agent.current().is_some_and(|p| p.enabled))
        });
        click(&mut v, "reset-harness");
        v.update(|_, cx| assert!(shell.read(cx).settings.profiles()[1].enabled));
        click(&mut v, "harness-add");
        v.update(|_, cx| {
            let c = &shell.read(cx).settings;
            assert_eq!(c.profiles().len(), 5);
            assert_eq!(c.agent.detail_id(), c.profiles()[4].id)
        });
        click(&mut v, "harness-remove");
        v.update(|_, cx| {
            let c = &shell.read(cx).settings;
            assert_eq!(c.profiles().len(), 4);
            assert_eq!(c.agent.detail_id(), c.profiles()[3].id)
        });
        app.quit();
    }

    #[test]
    fn approval_search_opens_the_ai_setting_in_both_languages() {
        use super::super::catalog::Field;

        let _lane = WORKFLOW.lock();
        for english in [false, true] {
            let (_tmp, app, mut v, shell) = project_window("Hello");
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.english = english;
                    s.apply_settings(w, cx);
                    assert_eq!(
                        s.settings_catalog()
                            .iter()
                            .filter(|entry| entry.field == Field::ApprovalMode)
                            .count(),
                        1
                    );
                    s.show(Modal::Settings, w, cx);
                });
            });
            v.run_until_parked();
            assert!(v.debug_bounds("ai-approval-mode").is_none());

            for query in ["权限", "approval"] {
                find(&mut v, query);
                assert!(v.debug_bounds("settings-count").is_some(), "{query}");
                assert!(v.debug_bounds("breadcrumb-Agent").is_some(), "{query}");
                assert!(v.debug_bounds("ai-approval-mode").is_some(), "{query}");
                keys(&mut v, "escape");
                assert!(v.debug_bounds("theme-select").is_some(), "{query}");
                assert!(v.debug_bounds("ai-approval-mode").is_none(), "{query}");
            }
            find(&mut v, "wrap");
            assert!(v.debug_bounds("check-Wrap").is_some());
            assert!(v.debug_bounds("ai-approval-mode").is_none());
            app.quit();
        }
    }

    #[test]
    fn approval_setting_replaces_the_active_transport_in_both_directions() {
        use typeditor_ai::{ApprovalMode, SessionCommand};

        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| shell.update(cx, |s, cx| s.configure_harness(w, cx)));
        v.run_until_parked();

        for (from, to, key) in [
            (ApprovalMode::FullAccess, ApprovalMode::Ask, "down enter"),
            (ApprovalMode::Ask, ApprovalMode::FullAccess, "up enter"),
        ] {
            let (generation, commands) = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    assert_eq!(s.settings.current_profile().unwrap().approval_mode, from);
                    if !s.live.connected() {
                        s.test_live(w, cx);
                    }
                    (
                        s.live.generation,
                        s.live.test_commands.as_ref().unwrap().clone(),
                    )
                })
            });
            click(&mut v, "ai-approval-mode");
            keys(&mut v, key);
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert!(s.settings.profiles().iter().all(|p| p.approval_mode == to));
                assert!(s.live.generation > generation);
                assert!(!s.live.connected());
            });
            assert_eq!(commands.try_recv(), Ok(SessionCommand::Shutdown));
            assert_eq!(
                commands.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            );
        }
        app.quit();
    }
}

#[test]
fn harness_profile_edits_preserve_configured_mcp_servers() -> serde_json::Result<()> {
    let mut saved = serde_json::to_value(AppSettings::default())?;
    let profiles = saved["agent"]["profiles"].as_array_mut().unwrap();
    let dsh = profiles.iter_mut().find(|p| p["id"] == "dsh").unwrap();
    assert!(dsh.get("mcp_servers").is_none());
    let servers = serde_json::json!([
        {"name": "local", "command": "workspace-mcp", "args": ["--stdio"], "env": []},
        {"type": "http", "name": "remote", "url": "https://example.com/mcp", "headers": []}
    ]);
    dsh["mcp_servers"] = servers.clone();
    saved["agent"]["active"] = "dsh".into();

    let mut settings: AppSettings = serde_json::from_value(saved)?;
    settings.normalize();
    assert_eq!(settings.agent.detail_id(), "dsh");
    assert!(settings.agent.edit_field(EditField::AgentName, "Edited"));
    assert!(
        settings
            .agent
            .edit_field(EditField::AgentArg(0), "--custom")
    );
    settings.normalize();

    let round_trip = serde_json::to_value(settings)?;
    let profiles = round_trip["agent"]["profiles"].as_array().unwrap();
    let dsh = profiles.iter().find(|p| p["id"] == "dsh").unwrap();
    assert_eq!(dsh["display_name"], "Edited");
    assert_eq!(dsh["extra_args"], serde_json::json!(["--custom"]));
    assert_eq!(dsh["mcp_servers"], servers);
    Ok(())
}

#[test]
fn global_approval_mode_defaults_and_round_trips_without_profile_overrides()
-> serde_json::Result<()> {
    use typeditor_ai::ApprovalMode;

    let defaults: AppSettings = serde_json::from_str(r#"{"agent":{"active":"codex"}}"#)?;
    let mut saved = serde_json::to_value(defaults)?;
    assert_eq!(saved["agent"]["approval_mode"], "FullAccess");
    for (mode, expected) in [
        ("Ask", ApprovalMode::Ask),
        ("FullAccess", ApprovalMode::FullAccess),
    ] {
        saved["agent"]["approval_mode"] = mode.into();
        saved["agent"]["profiles"][0]["approval_mode"] = "ignored".into();
        let mut restored: AppSettings = serde_json::from_value(saved.clone())?;
        restored.normalize();
        assert_eq!(restored.current_profile().unwrap().approval_mode, expected);
        assert!(
            restored
                .profiles()
                .iter()
                .all(|p| p.approval_mode == expected)
        );
        let round_trip = serde_json::to_value(restored)?;
        assert_eq!(round_trip["agent"]["approval_mode"], mode);
        assert!(
            round_trip["agent"]["profiles"][0]
                .get("approval_mode")
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn legacy_and_new_language_settings_share_one_value() -> serde_json::Result<()> {
    let defaults: AppSettings = serde_json::from_str("{}")?;
    assert!(defaults.auto_pair && defaults.inlay_type_hints && defaults.lsp_enabled);
    assert_eq!(
        defaults.lsp_config(),
        typeditor_core::contracts::LspConfig::default()
    );
    let mut c: AppSettings = serde_json::from_str(r#"{"inferred":false}"#)?;
    assert!(!c.inlay_type_hints);
    c.lsp_override_path = Some(std::env::temp_dir().join("tinymist"));
    c.lsp_enabled = false;
    c.auto_pair = false;
    c.parameters = false;
    c.font_paths = vec![std::env::temp_dir()];
    c.scan_system_fonts = false;
    let json = serde_json::to_value(&c)?;
    assert!(json.get("inferred").is_none());
    let restored: AppSettings = serde_json::from_value(json)?;
    assert!(!restored.auto_pair && !restored.inlay_type_hints);
    let live = restored.lsp_config();
    assert!(
        !live.enabled
            && !live.inlay_parameter_hints
            && !live.inlay_type_hints
            && !live.system_fonts
    );
    assert_eq!(live.override_path, c.lsp_override_path);
    assert_eq!(live.font_paths, c.font_paths);
    Ok(())
}

#[test]
fn every_text_key_has_a_production_reference() -> std::io::Result<()> {
    use std::{
        collections::{HashMap, HashSet},
        path::Path,
    };

    let non_code = regex::Regex::new(
        r##"(?sx) //[^\n]* | /\*.*?\*/ | \b[bc]?r\#*" | "(?:\\.|[^"\\])*" | '(?:\\.|[^'\\\n])'"##,
    )
    .unwrap();
    let references = regex::Regex::new(r"\b(TextKey|K|Key)\s*::\s*([A-Za-z_]\w*)").unwrap();
    let alias = regex::Regex::new(r"\bTextKey\s+as\s+(K|Key)\b").unwrap();
    let test_module = regex::Regex::new(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+);$").unwrap();
    let mut test_paths = HashSet::new();
    let mut imports = HashMap::new();
    let mut modules = Vec::new();
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()?;
    let mut dirs = Vec::new();
    for entry in fs::read_dir(crates)? {
        let src = entry?.path().join("src");
        if src.is_dir() {
            dirs.push(src);
        }
    }
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if entry.file_name() != "tests" {
                    dirs.push(path);
                }
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") || entry.file_name() == "tests.rs" {
                continue;
            }
            // Both foo.rs and foo/mod.rs declare the module owning foo/*.rs.
            let module = match path.file_stem().and_then(|name| name.to_str()) {
                Some("mod" | "lib" | "main") => dir.clone(),
                _ => path.with_extension(""),
            };
            let source = fs::read_to_string(path)?;
            let mut code = source.as_bytes().to_vec();
            let mut offset = 0;
            // Mask comments and literals while preserving line boundaries and indentation.
            while let Some(found) = non_code.find_at(&source, offset) {
                offset = found.end();
                if let Some(open) = found
                    .as_str()
                    .trim_start_matches(['b', 'c'])
                    .strip_prefix('r')
                {
                    let close = format!("\"{}", open.trim_end_matches('"'));
                    offset = source[offset..]
                        .find(&close)
                        .map_or(source.len(), |end| offset + end + close.len());
                }
                for byte in &mut code[found.start()..offset] {
                    if *byte != b'\n' {
                        *byte = b' ';
                    }
                }
            }
            let src = std::str::from_utf8(&code).expect("masked Rust source is UTF-8");
            let mut keys = Vec::new();
            let mut test_indent = None;
            let mut test_path = None;
            for (line, original) in src.lines().zip(source.lines()) {
                let code = line.trim_start();
                let indent = line.len() - code.len();
                if let Some(level) = test_indent {
                    // cfg(test) can guard one field in a production struct or
                    // initializer, one statement, or a complete item/block.
                    if code.is_empty() || indent > level {
                        continue;
                    }
                    if indent == level {
                        // A test-only #[path] may point into another crate's src.
                        // Read just its literal from the unmasked line.
                        if code.starts_with("#[path")
                            && let Some(file) = original.split('"').nth(1)
                        {
                            test_path = Some(dir.join(file).canonicalize()?.with_extension(""));
                        } else if let Some(child) = test_module.captures(code.trim_end()) {
                            test_paths
                                .insert(test_path.take().unwrap_or_else(|| module.join(&child[1])));
                        }
                        if code.ends_with(['}', ',', ';']) {
                            test_indent = None;
                        }
                        continue;
                    }
                    test_indent = None;
                }
                if [
                    "#[cfg(test",
                    "#[cfg(all(test",
                    "#[test]",
                    "#[gpui::test",
                    "#[::core::prelude::v1::test]",
                ]
                .iter()
                .any(|attr| code.starts_with(attr))
                {
                    test_indent = Some(indent);
                    continue;
                }
                for name in alias.captures_iter(code) {
                    imports
                        .entry(name[1].to_owned())
                        .or_insert_with(HashSet::new)
                        .insert(module.clone());
                }
                for reference in references.captures_iter(code) {
                    keys.push((reference[1].to_owned(), reference[2].to_owned()));
                }
            }
            modules.push((module, keys));
        }
    }
    // Resolve after traversal so directory order cannot hide a parent import.
    // Shell and sidebar rows inherit aliases through use super::* while
    // editor syntax uses an unrelated K for SyntaxKind.
    let mut used = HashSet::new();
    for (module, keys) in modules {
        if module.ancestors().any(|path| test_paths.contains(path)) {
            continue;
        }
        for (name, key) in keys {
            if name == "TextKey"
                || imports
                    .get(&name)
                    .is_some_and(|roots| module.ancestors().any(|path| roots.contains(path)))
            {
                used.insert(key);
            }
        }
    }
    let unused: Vec<_> = K::ALL
        .iter()
        .filter(|key| !used.contains(&format!("{key:?}")))
        .collect();
    assert!(unused.is_empty(), "{unused:?}");
    Ok(())
}
