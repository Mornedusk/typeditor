use super::{AppSettings, Category, CompileMode, EditField, Label, Standard, Zoom};
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};
use typeditor_core::{
    compiler::Compiler,
    contracts::{BuildTrigger, CompileOutcome, CompilerService, ProjectConfig},
};
use typeditor_export::contracts::{ExportFormat, PdfStandard};
use typeditor_preview::contracts::PreviewCommand;
use typeditor_theme::contracts::{TextKey as K, ThemeProvider, Translator};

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
fn serialized_preferences_preserve_font_order_and_skip_transient_state() {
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
            system_fonts: vec!["Example Mono".into()].into(),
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
    let dir = std::env::temp_dir().join(format!(
        "typeditor-settings-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("settings.json");
    let mut settings = AppSettings::default();
    settings.write(&path, 1).unwrap();
    settings.budget = 768;
    settings.write(&path, 2).unwrap();
    let loaded: AppSettings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(loaded.budget, 768);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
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
    cfg.dialog.system_fonts = vec!["test".into()].into();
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
        (1024, 144, Some(400))
    );
    assert!(
        typeditor_preview::layout::RenderEngine::worker_count_range().contains(&cfg.render_workers)
    );
    assert!(cfg.font_paths.is_empty());
    cfg.budget = usize::MAX;
    cfg.normalize();
    assert_eq!(
        cfg.budget,
        typeditor_preview::layout::MAX_CACHE_MIB as usize
    );
    assert_eq!(super::CACHE_OPTIONS, [256, 512, 1024, 2048]);
}

#[test]
fn minimap_and_preview_budget_defaults_and_round_trip() {
    let mut cfg: AppSettings = serde_json::from_str("{}").unwrap();
    assert_eq!((cfg.minimap_max_width, cfg.budget), (88, 1024));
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
    let dir = std::env::temp_dir().join(format!(
        "typeditor-compiler-settings-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let fonts = dir.join("fonts");
    let cache = dir.join("packages");
    fs::create_dir_all(&fonts).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(dir.join("main.typ"), "= Typst\n$ integral_0^1 x^2 dif x $").unwrap();
    let settings = AppSettings {
        font_paths: vec![fonts.clone()],
        package_cache_path: Some(cache.clone()),
        scan_system_fonts: false,
        debounce_ms: Some(130),
        compile_mode: CompileMode::Manual,
        ..Default::default()
    };
    let vfs = settings
        .open_vfs(ProjectConfig::new(&dir, "main.typ"))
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
    drop(compiler);
    fs::remove_file(dir.join("main.typ")).unwrap();
    fs::remove_dir(fonts).unwrap();
    fs::remove_dir(cache).unwrap();
    fs::remove_dir(dir).unwrap();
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
    for &key in Label::ALL {
        cfg.english = false;
        let zh = cfg.label(key);
        cfg.english = true;
        let en = cfg.label(key);
        assert!(!zh.is_empty() && !en.is_empty() && zh != en);
    }
    cfg.install_locale(r#"{"PrimaryFont":"Police","Settings":"Réglages"}"#.into())
        .unwrap();
    assert_eq!(cfg.bundle().text(K::Language), "Interface Language");
    for bad in [
        r#"{"PrimaryFont":" "}"#,
        r#"{"PrimaryFont":"X","PrimaryFont":"Y"}"#,
        r#"{"Unknown":"X"}"#,
        r#"{"Pages":"{current}"}"#,
        r#"{"EditorFonts":"{x}"}"#,
    ] {
        assert!(cfg.install_locale(bad.into()).is_err());
        assert_eq!(cfg.label(Label::PrimaryFont), "Police");
        assert_eq!(cfg.bundle().text(K::Settings), "Réglages");
    }
    cfg.json = None;
    assert_eq!(cfg.bundle().text(K::Settings), "Settings");
    assert_eq!(cfg.label(Label::PrimaryFont), "Primary Code Font");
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
        assert_eq!(control.size.height, gpui::px(34.));
    }
    let add = add_button.center();
    v.simulate_click(add, Default::default());
    v.run_until_parked();
    let argument = v.debug_bounds("harness-input-AgentArg(0)").unwrap();
    assert_eq!(argument.left(), name.left());
    assert_eq!(argument.size.height, gpui::px(34.));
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
    let row = v.debug_bounds("settings-tab-4").unwrap();
    let mark = v.debug_bounds("settings-indicator-4").unwrap();
    assert!((row.center().y - mark.center().y).abs() <= gpui::px(0.5));
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn model_trigger_hugs_short_labels_and_never_pushes_send_offscreen() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use gpui::px;
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Hello");
    let mut widths = Vec::new();
    for label in ["o3", "a-very-long-custom-model-name-that-must-ellipsize"] {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.settings.assistant_width = Some(700.);
                s.assistant.open = true;
                s.live.snapshot.options[0].choices[0].label = label.to_owned();
                cx.notify();
            })
        });
        v.run_until_parked();
        let attach = v.debug_bounds("attach-current").unwrap();
        let model = v.debug_bounds("assistant-model").unwrap();
        let send = v
            .debug_bounds("send-chat")
            .or_else(|| v.debug_bounds("copy-fallback"))
            .unwrap();
        let footer = v.debug_bounds("assistant-actions").unwrap();
        assert_eq!(
            model.left() - attach.right(),
            px(crate::shell::assistant::GAP)
        );
        assert_eq!(send.right(), footer.right());
        assert!(model.right() < send.left());
        widths.push(model.size.width);
    }
    assert!(widths[0] < widths[1], "{widths:?}");
    app.quit();
}
