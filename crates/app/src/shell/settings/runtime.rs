use super::*;
use typeditor_sidebar::panels::PackagePaths;

impl AppSettings {
    fn editor_features(
        &self,
        bytes: usize,
    ) -> (
        bool,
        typeditor_editor::view::InlayHintsConfig,
        typeditor_editor::view::ConcealmentConfig,
    ) {
        use typeditor_editor::view::{ConcealmentConfig, InlayHintsConfig, MathConcealMode};
        let rich = bytes <= media::LARGE_TEXT_OPTIMIZE_BYTES;
        let hints = InlayHintsConfig {
            enabled: rich && self.inlay,
            parameter_names: rich && self.parameters,
            inferred_types: rich && self.inferred,
        };
        let conceal = if rich {
            self.concealment()
        } else {
            ConcealmentConfig {
                math_mode: MathConcealMode::Off,
                refs_and_citations: false,
                footnotes: false,
                image_hover: false,
            }
        };
        (rich && self.minimap_enabled, hints, conceal)
    }
    pub(super) fn concealment(&self) -> typeditor_editor::view::ConcealmentConfig {
        use typeditor_editor::view::{ConcealmentConfig, MathConcealMode};
        ConcealmentConfig {
            math_mode: match self.inline_math_mode {
                InlineMathMode::All => MathConcealMode::All,
                InlineMathMode::DisplayOnly => MathConcealMode::DisplayOnly,
                InlineMathMode::Off => MathConcealMode::Off,
            },
            refs_and_citations: self.inline_refs_citations,
            footnotes: self.inline_footnotes,
            image_hover: self.image_hover_preview,
        }
    }
    pub fn configure_compiler(&self, compiler: &Compiler) {
        compiler.set_debounce(self.debounce_ms.map(Duration::from_millis));
    }
    pub fn open_vfs(
        &self,
        mut config: ProjectConfig,
    ) -> Result<Vfs, typeditor_core::vfs::VfsError> {
        config.font_paths.clone_from(&self.font_paths);
        config
            .package_cache_path
            .clone_from(&self.package_cache_path);
        Vfs::with_system_fonts(config, self.scan_system_fonts)
    }
    pub fn should_compile(&self, trigger: BuildTrigger) -> bool {
        match trigger {
            BuildTrigger::Refresh => true,
            BuildTrigger::Initial => self.compile_mode != CompileMode::Manual,
            BuildTrigger::Edit | BuildTrigger::ExternalChange => {
                self.compile_mode == CompileMode::Live
            }
        }
    }
    #[cfg(feature = "desktop")]
    pub fn configure_canvas(&self, canvas: &mut PreviewCanvas) {
        canvas.set_worker_count(self.render_workers);
        canvas.command(self.zoom());
    }
    pub fn packages(&self) -> PackagePaths {
        let mut paths = PackagePaths::default();
        if self.package_cache_path.is_some() {
            paths.cache.clone_from(&self.package_cache_path)
        }
        paths
    }
}

impl Workbench {
    pub(in crate::shell) fn compile_now(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(p) = &self.session.project {
            self.expect(p.vfs.build_id(), BuildTrigger::Refresh, w, cx)
        }
    }
    pub(in crate::shell) fn compile_after_save(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.settings.compile_mode == CompileMode::OnSave {
            self.compile_now(w, cx)
        }
    }
    pub(in crate::shell) fn style_editor(
        &self,
        v: &mut EditorView,
        w: &mut Window,
        cx: &mut Context<EditorView>,
    ) {
        v.set_theme(&self.settings.editor_theme(), cx);
        v.set_font(Some(self.settings.primary_font.clone().into()), cx);
        v.set_typography(
            self.settings.fallback_fonts.clone(),
            self.settings.ligatures,
            self.settings.tab_width,
            w,
            cx,
        );
        v.set_soft_wrap(self.settings.soft_wrap, w, cx);
        let (mini, hints, conceal) = self.settings.editor_features(v.snapshot().len());
        v.set_minimap_enabled(mini, cx);
        v.set_minimap_max_width(self.settings.minimap_max_width as f32, cx);
        v.set_inlay_hints(hints, cx);
        v.set_concealment_config(conceal, cx);
        v.set_translator(Arc::new(self.tr.clone()), cx);
        v.set_format_on_save(self.settings.format, cx);
        v.set_reduce_motion(self.settings.reduce)
    }
    pub(in crate::shell) fn toggle_editor_option(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        self.change_settings(w, cx, |cfg| match key {
            K::ToggleInlineMath => {
                cfg.inline_math_mode = if cfg.inline_math_mode == InlineMathMode::Off {
                    InlineMathMode::All
                } else {
                    InlineMathMode::Off
                }
            }
            K::ToggleMinimap => cfg.minimap_enabled = !cfg.minimap_enabled,
            _ => {}
        })
    }
    pub(in crate::shell) fn apply_settings(&mut self, w: &mut Window, cx: &mut Cx) {
        cx.set_reduce_motion(self.settings.reduce);
        self.theme = self.settings.theme();
        self.tr = self.settings.bundle();
        let hint = self.t(K::SearchProjects);
        self.home
            .search
            .update(cx, |i, cx| i.set_placeholder(hint, w, cx));
        self.install_menus(cx);
        typeditor_theme::sync_gpui_theme!(cx, &self.theme, &self.tr);
        self.session
            .sidebar
            .update(cx, |v, cx| v.set_style(&self.theme, self.tr.clone(), w, cx));
        for t in &self.session.tabs {
            t.view.update(cx, |v, cx| self.style_editor(v, w, cx))
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                v.set_appearance(&self.theme, Arc::new(self.tr.clone()), self.settings.reduce);
                self.apply_preview_budget(v, cx);
                if v.paper() != self.settings.paper() {
                    v.command(PreviewCommand::SetPaper(self.settings.paper()))
                }
                cx.notify()
            })
        }
        self.settings.persist(cx);
        cx.notify()
    }

    /// Compare the affected preferences to avoid restyling every open editor
    /// on unrelated changes, or resetting manual zoom and scroll positions.
    pub(in crate::shell) fn change_settings(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
        edit: impl FnOnce(&mut AppSettings),
    ) {
        let old = self.settings.clone();
        let cfg = &mut self.settings;
        edit(cfg);
        cfg.normalize();
        cfg.agent.refresh_changed_profile(&old.agent);
        let cache_changed = old.package_cache_path != cfg.package_cache_path;
        let reload = cache_changed
            || old.font_paths != cfg.font_paths
            || old.scan_system_fonts != cfg.scan_system_fonts;
        if reload && (self.session.export.busy() || self.session.loading) {
            self.settings = old;
            self.notify_error(
                if self.session.loading {
                    K::Indexing
                } else {
                    K::ExportWriting
                },
                "",
                cx,
            );
            return;
        }
        let update_editor = old.primary_font != cfg.primary_font
            || old.fallback_fonts != cfg.fallback_fonts
            || old.font_size_px != cfg.font_size_px
            || old.line_height != cfg.line_height
            || old.ligatures != cfg.ligatures
            || old.soft_wrap != cfg.soft_wrap
            || old.minimap_enabled != cfg.minimap_enabled
            || old.minimap_max_width != cfg.minimap_max_width
            || old.tab_width != cfg.tab_width
            || old.editor_features(0) != cfg.editor_features(0);
        let zoom_changed = old.default_zoom != cfg.default_zoom;
        let reschedule =
            old.compile_mode != cfg.compile_mode && cfg.compile_mode == CompileMode::Live;
        if let Some(project) = &self.session.project
            && old.debounce_ms != cfg.debounce_ms
        {
            cfg.configure_compiler(&project.compiler);
        }
        if old.pinned != cfg.pinned {
            self.session
                .sidebar
                .update(cx, |s, cx| s.update_model(cx, |m| m.set_pinned(cfg.pinned)));
        }
        if cache_changed {
            self.session
                .sidebar
                .update(cx, |s, cx| s.reload_packages(cfg.packages(), false, cx));
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                if old.render_workers != self.settings.render_workers {
                    v.set_worker_count(self.settings.render_workers)
                }
                if old.budget != self.settings.budget {
                    self.apply_preview_budget(v, cx);
                }
                cx.notify()
            });
        }
        if old.auto_save != self.settings.auto_save {
            let dirty = self
                .session
                .tabs
                .iter()
                .filter(|t| t.dirty(cx))
                .map(|t| t.id)
                .collect::<Vec<_>>();
            for id in dirty {
                self.schedule_auto_save(id, w, cx)
            }
        }
        if update_editor {
            for tab in &self.session.tabs {
                tab.view.update(cx, |v, cx| self.style_editor(v, w, cx))
            }
        }
        if old.spread != self.settings.spread {
            self.preview(
                PreviewCommand::SetMode(
                    if self.settings.spread || self.layout.preset == LayoutPreset::Review {
                        PreviewViewMode::TwoPageSpread
                    } else {
                        PreviewViewMode::SingleContinuous
                    },
                ),
                cx,
            )
        }
        if zoom_changed {
            self.preview(self.settings.zoom(), cx)
        }
        if reload && let Some(p) = &self.session.project {
            // Retained reload checks all tab revisions and disk baselines again
            // after preparing the new font book and project off the UI thread.
            self.load(p.vfs.config().clone(), true, w, cx);
        } else if reschedule {
            self.compile_now(w, cx);
        }
        self.settings.persist(cx);
        cx.notify()
    }
    pub(in crate::shell) fn import_locale(&mut self, w: &mut Window, cx: &mut Cx) {
        let title = self.t(K::Language);
        let mut draft = self.settings.clone();
        work(
            w,
            cx,
            move || {
                let path = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("JSON", &["json"])
                    .pick_file()?;
                Some(
                    fs::read_to_string(path)
                        .map_err(|e| e.to_string())
                        .and_then(|json| {
                            draft.install_locale(json).map_err(|e| e.to_string())?;
                            Ok(draft)
                        }),
                )
            },
            |s, result, w, cx| match result {
                Some(Ok(draft)) if s.settings.locale() == draft.locale() => {
                    s.settings.json = draft.json;
                    s.settings.translations = draft.translations;
                    s.apply_settings(w, cx)
                }
                Some(Err(e)) => {
                    tracing::warn!("{e}");
                    s.notify_error(K::OpenFailed, "", cx)
                }
                _ => {}
            },
        )
    }
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn large_text_disables_expensive_features_per_document() {
    let c = AppSettings::default();
    let (m, h, v) = c.editor_features(media::LARGE_TEXT_OPTIMIZE_BYTES + 1);
    assert!(!m && !h.enabled && !v.refs_and_citations && !v.image_hover && !v.footnotes);
    assert!(
        c.editor_features(media::LARGE_TEXT_OPTIMIZE_BYTES)
            .1
            .enabled
    );
}
