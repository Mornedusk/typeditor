use super::*;
use typeditor_sidebar::panels::PackagePaths;

/// Workspace subscribers own live LSP documents and process lifetime.
pub(in crate::shell) enum LspSettingsChanged {
    Configure(LspConfig),
    Restart,
}
impl EventEmitter<LspSettingsChanged> for Workbench {}

impl AppSettings {
    pub(super) fn enabled_fonts(&self) -> Vec<PathBuf> {
        self.font_paths
            .iter()
            .filter(|p| !self.disabled_font_paths.contains(p))
            .cloned()
            .collect()
    }
    pub fn lsp_config(&self) -> LspConfig {
        LspConfig {
            enabled: self.lsp_enabled,
            override_path: self.lsp_override_path.clone(),
            font_paths: self.enabled_fonts(),
            system_fonts: self.scan_system_fonts,
            inlay_parameter_hints: self.inlay && self.parameters,
            inlay_type_hints: self.inlay && self.inlay_type_hints,
        }
    }
    fn editor_features(
        &self,
        bytes: usize,
    ) -> (
        bool,
        typeditor_editor::InlayHintsConfig,
        typeditor_editor::view::ConcealmentConfig,
    ) {
        use typeditor_editor::{
            InlayHintsConfig,
            view::{ConcealmentConfig, MathConcealMode},
        };
        let rich = bytes <= media::LARGE_TEXT_OPTIMIZE_BYTES;
        let hints = InlayHintsConfig {
            enabled: rich && self.lsp_enabled && self.inlay,
            parameter_names: rich && self.parameters,
            type_hints: rich && self.inlay_type_hints,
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
        config.font_paths = self.enabled_fonts();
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
    fn worker_count(&self) -> usize {
        self.render_workers
            .unwrap_or_else(typeditor_preview::layout::RenderEngine::default_worker_count)
    }
    #[cfg(feature = "desktop")]
    pub fn configure_canvas(&self, canvas: &mut PreviewCanvas) {
        canvas.set_worker_count(self.worker_count());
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
            self.expect(p.vfs.build_id(), BuildTrigger::Refresh, w, cx);
        }
    }
    pub(in crate::shell) fn compile_manual(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(p) = &self.session.project {
            self.expect_with_manual(p.vfs.build_id(), BuildTrigger::Refresh, true, w, cx);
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
        v.set_auto_pair(self.settings.auto_pair, cx);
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
        self.refresh_bib_settings(w, cx);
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
        let fonts_changed = old.font_paths != cfg.font_paths
            || old.disabled_font_paths != cfg.disabled_font_paths
            || old.scan_system_fonts != cfg.scan_system_fonts;
        let reload = cache_changed || fonts_changed;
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
        if fonts_changed
            || old.lsp_enabled != cfg.lsp_enabled
            || old.lsp_override_path != cfg.lsp_override_path
            || old.inlay != cfg.inlay
            || old.parameters != cfg.parameters
            || old.inlay_type_hints != cfg.inlay_type_hints
        {
            cx.emit(LspSettingsChanged::Configure(cfg.lsp_config()));
        }
        let update_editor = old.auto_pair != cfg.auto_pair
            || old.format != cfg.format
            || old.primary_font != cfg.primary_font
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
                    v.set_worker_count(self.settings.worker_count())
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
        if old.click_only != self.settings.click_only {
            self.preview(PreviewCommand::SetSync(self.settings.sync()), cx)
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
        if old.bib_view != self.settings.bib_view
            || old.bib_sort != self.settings.bib_sort
            || old.bib_fields != self.settings.bib_fields
            || old.bib_strip_private_fields != self.settings.bib_strip_private_fields
            || old.bib_tag_presets != self.settings.bib_tag_presets
            || old.light != self.settings.light
            || old.english != self.settings.english
            || old.json != self.settings.json
            || old.reduce != self.settings.reduce
        {
            self.refresh_bib_settings(w, cx);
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

impl AppSettings {
    pub(in crate::shell) fn begin_dialog(&mut self) {
        self.dialog.source_menu = None;
        self.dialog.tools.invalidate();
        self.agent.clear_detail();
        self.normalize();
    }

    fn restore_page(&mut self, page: Category) {
        let d = Self::default();
        self.reset_input();
        self.dialog.source_menu = None;
        match page {
            Category::General => {
                self.light = d.light;
                self.reduce = d.reduce;
            }
            Category::Interface => {
                self.use_builtin_locale(d.english);
                self.pinned = d.pinned;
            }
            Category::Editor => {
                self.soft_wrap = d.soft_wrap;
                self.auto_pair = d.auto_pair;
                self.tab_width = d.tab_width;
                self.minimap_enabled = d.minimap_enabled;
                self.minimap_max_width = d.minimap_max_width;
                self.format = d.format;
                self.auto_save = d.auto_save;
            }
            Category::Typography => {
                self.primary_font = d.primary_font;
                self.fallback_fonts = d.fallback_fonts;
                self.font_size_px = d.font_size_px;
                self.line_height = d.line_height;
                self.ligatures = d.ligatures;
            }
            Category::Hints => {
                self.inlay = d.inlay;
                self.parameters = d.parameters;
                self.inlay_type_hints = d.inlay_type_hints;
                self.inline_math_mode = d.inline_math_mode;
                self.inline_refs_citations = d.inline_refs_citations;
                self.inline_footnotes = d.inline_footnotes;
                self.image_hover_preview = d.image_hover_preview;
            }
            Category::Compiler => {
                self.compile_mode = d.compile_mode;
                self.debounce_ms = d.debounce_ms;
                self.lsp_enabled = d.lsp_enabled;
                self.lsp_override_path = None;
            }
            Category::Sources => {
                self.font_paths.clear();
                self.disabled_font_paths.clear();
                self.scan_system_fonts = d.scan_system_fonts;
                self.package_cache_path = None;
            }
            Category::Preview => {
                self.pdf_standard = d.pdf_standard;
                self.png_dpi = d.png_dpi;
                self.default_zoom = d.default_zoom;
                self.dark_paper = d.dark_paper;
                self.spread = d.spread;
                self.click_only = d.click_only;
                self.budget = d.budget;
                self.render_workers = d.render_workers;
                self.hud_details = d.hud_details;
            }
            Category::Agent => self.agent = d.agent,
            Category::Shortcuts => {}
            Category::Bibliography => {
                self.bib_view = d.bib_view;
                self.bib_sort = d.bib_sort;
                self.bib_fields = d.bib_fields;
                self.bib_strip_private_fields = d.bib_strip_private_fields;
                self.bib_tag_presets.clear();
            }
        }
    }
}
impl Workbench {
    pub(super) fn reset_page(&mut self, page: Category, w: &mut Window, cx: &mut Cx) {
        self.change_settings(w, cx, |c| c.restore_page(page));
        match page {
            Category::General | Category::Interface | Category::Preview => {
                self.apply_settings(w, cx)
            }
            Category::Agent => self.detect_harnesses(false, w, cx),
            _ => {}
        }
    }
    pub(super) fn commit_pending(&mut self, w: &mut Window, cx: &mut Cx) -> bool {
        if self.settings.dialog.editing != EditField::None {
            if self.overlay.input.read(cx).is_composing() {
                return false;
            }
            self.confirm_setting(w, cx);
            if self.settings.dialog.editing != EditField::None {
                w.focus(&self.overlay.input.focus_handle(cx), cx);
                return false;
            }
        }
        !self.settings.dialog.invalid
    }
    pub(in crate::shell) fn finish_settings(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.commit_pending(w, cx) {
            self.dismiss(w, cx)
        }
    }
}
