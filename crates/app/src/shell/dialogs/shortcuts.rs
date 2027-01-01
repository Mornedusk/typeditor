use super::Modal;
use crate::shell::*;

pub(in crate::shell) const SHORTCUTS: &[(K, &str)] = &[
    (K::NewFile, "Ctrl+N"),
    (K::OpenFile, "Ctrl+O"),
    (K::CommandPalette, "Ctrl+K"),
    (K::QuickOpen, "Ctrl+P"),
    (K::Search, "Ctrl+F"),
    (K::SearchInFiles, "Ctrl+Shift+F"),
    (K::ReplaceInFiles, "Ctrl+Shift+H"),
    (K::ToggleSidebar, "Ctrl+B"),
    (K::SidebarFiles, "Ctrl+Shift+E"),
    (K::SidebarOutline, "Ctrl+Shift+O"),
    (K::InsertSymbol, "Ctrl+Shift+M"),
    (K::ToggleDrawer, "Ctrl+J"),
    (K::DrawerProblems, "Ctrl+Shift+D"),
    (K::CurrentDiagnostic, "F8"),
    (K::GoToLine, "Ctrl+G"),
    (K::JumpToPreview, "F4 / Ctrl+Alt+J"),
    (K::Save, "Ctrl+S"),
    (K::Compile, "F5 / Ctrl+Shift+B / Ctrl+Enter"),
    (K::StopCompile, "Shift+F5"),
    (K::FormatDocument, "Alt+Shift+F"),
    (K::ExportPdf, "Ctrl+Shift+P"),
    (K::Close, "Esc"),
];
pub(in crate::shell) fn keys(s: &str) -> String {
    if cfg!(target_os = "macos") {
        s.replace("Ctrl", "⌘").replace("Alt", "⌥")
    } else {
        s.into()
    }
}

impl Workbench {
    fn overlay_focused_elsewhere(&self, w: &Window, cx: &App) -> bool {
        let placement = self.session.sidebar.read(cx).model().placement();
        placement.visible
            && !placement.pinned
            && !self
                .session
                .sidebar
                .focus_handle(cx)
                .contains_focused(w, cx)
    }
    pub(in crate::shell) fn shortcut(
        &mut self,
        event: &KeystrokeEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let k = &event.keystroke;
        let key = k.key.as_str();
        if self.overlay.modal.is_none() && self.review_key(key, k.modifiers, w, cx) {
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.menu_key(key, w, cx) {
            w.prevent_default();
            cx.stop_propagation();
            return;
        }
        if !self.focus.contains_focused(w, cx) && !self.focus.is_focused(w) {
            return;
        }
        if self.overlay.input.read(cx).is_composing()
            || self.assistant.draft.read(cx).is_composing()
            || self.overlay.export_input.read(cx).is_composing()
            || self.editor().is_some_and(|v| v.read(cx).is_composing(cx))
        {
            return;
        }
        if self.overlay.modal.is_some() {
            if key == "escape" {
                if matches!(self.overlay.modal, Some(Modal::Settings))
                    && !self.focus.is_focused(w)
                    && !self.overlay.input.focus_handle(cx).is_focused(w)
                {
                    // Give the focused Select first refusal on Escape.
                    return;
                }
                if matches!(self.overlay.modal, Some(Modal::Settings)) {
                    self.finish_settings(w, cx)
                } else {
                    self.dismiss(w, cx)
                }
            } else if matches!(self.overlay.modal, Some(Modal::NewProject))
                && key == "enter"
                && k.modifiers == Modifiers::default()
                && self.focus.is_focused(w)
            {
                self.confirm(w, cx);
            } else if matches!(self.overlay.modal, Some(Modal::About)) {
                if !self.overlay.about.scroll_key(key) {
                    return;
                }
                cx.notify();
            } else if matches!(self.overlay.modal, Some(Modal::Palette))
                && matches!(key, "up" | "down")
            {
                self.overlay.palette.step(key == "down");
                cx.notify()
            } else {
                return;
            }
        } else {
            if self.find_key(key, k.modifiers, w, cx) {
                w.prevent_default();
                cx.stop_propagation();
                return;
            }
            if key == "escape" && self.motion.selection_pill.effectively_open() {
                self.motion.dismissed_selection = self.selection_key(cx);
                w.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            let m = k.modifiers;
            if self.assistant.open
                && m == Modifiers::default()
                && !self.assistant.draft.read(cx).is_composing()
                && self.assistant.draft.focus_handle(cx).is_focused(w)
                && self.completion_key(key, w, cx)
            {
                w.prevent_default();
                cx.stop_propagation();
                return;
            }
            if key == "enter"
                && m == Modifiers::default()
                && self.assistant.open
                && !self.assistant.draft.read(cx).is_composing()
                && self.assistant.draft.focus_handle(cx).is_focused(w)
            {
                w.prevent_default();
                cx.stop_propagation();
                self.submit_prompt(false, w, cx);
                return;
            }
            if m.alt && !m.control && !m.platform && !m.shift && matches!(key, "left" | "right") {
                let command = if key == "left" {
                    title::MenuCommand::Back
                } else {
                    title::MenuCommand::Forward
                };
                self.menu_command(&command, w, cx);
                w.prevent_default();
                cx.stop_propagation();
                return;
            }
            let cmd = if m.secondary(cx) && !m.alt {
                match (m.shift, key) {
                    (false, "l") if self.editor().is_some() => {
                        self.add_to_chat(w, cx);
                        w.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    (false, "k") => K::CommandPalette,
                    (false, "f") => K::Search,
                    (false, "h") => {
                        self.show_find(true, w, cx);
                        w.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    (true, "f") => K::SearchInFiles,
                    (true, "h") => K::ReplaceInFiles,
                    (false, "p") => K::QuickOpen,
                    (false, "b") => K::ToggleSidebar,
                    (false, "j") => K::ToggleDrawer,
                    (false, "s") => K::Save,
                    (false, "g") => {
                        #[cfg(feature = "desktop")]
                        if self
                            .session
                            .canvas
                            .as_ref()
                            .is_some_and(|v| v.focus_handle(cx).contains_focused(w, cx))
                        {
                            return;
                        }
                        K::GoToLine
                    }
                    (false, "enter") | (true, "b") => K::Compile,
                    (false, "o") => K::OpenFile,
                    (false, "n") => K::NewFile,
                    (false, ",") => K::Settings,
                    (false, "w") => K::CloseTab,
                    (true, "p") => K::ExportPdf,
                    (true, "e") => K::SidebarFiles,
                    (true, "o") => K::SidebarOutline,
                    (true, "m") => K::InsertSymbol,
                    (true, "d") => K::DrawerProblems,
                    _ => return,
                }
            } else if key == "f5" && !m.alt && !m.control && !m.platform {
                if m.shift { K::StopCompile } else { K::Compile }
            } else if (key == "f4" && m == Modifiers::default())
                || (m.alt && m.secondary(cx) && !m.shift && key == "j")
            {
                K::JumpToPreview
            } else if m.alt && m.shift && key == "f" {
                K::FormatDocument
            } else if key == "escape"
                && (self.overlay.hud
                    || self.overlay.notice.is_some()
                    || self.layout.temporary
                    || self.overlay_focused_elsewhere(w, cx))
            {
                K::Close
            } else {
                return;
            };
            self.command(cmd, w, cx)
        }
        w.prevent_default();
        cx.stop_propagation()
    }

    pub(in crate::shell) fn command(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        if !self.contextual_command_available(key, cx) {
            return;
        }
        match key {
            K::Search => self.show_find(false, w, cx),
            K::SearchInFiles | K::ReplaceInFiles => {
                self.show_workspace_search(key == K::ReplaceInFiles, w, cx)
            }
            K::NewFile => self.new_document(w, cx),
            K::WelcomeNewProject => self.begin_new_project(w, cx),
            K::JumpToPreview => self.jump_to_preview(w, cx),
            K::SaveAs => self.save_copy(w, cx),
            K::Shortcuts => {
                self.settings.show_shortcuts();
                self.show(Modal::Settings, w, cx);
            }
            K::LayoutSplit | K::LayoutWrite | K::LayoutReview => {
                self.layout.preview_visible = true;
                self.layout(
                    match key {
                        K::LayoutWrite => LayoutPreset::Write,
                        K::LayoutReview => LayoutPreset::Review,
                        _ => LayoutPreset::Split,
                    },
                    w,
                    cx,
                )
            }
            K::OpenFile | K::OpenFolder => self.pick(key, w, cx),
            K::Settings => self.show(Modal::Settings, w, cx),
            K::CommandPalette | K::QuickOpen | K::SwitchMainEntry => {
                self.show(Modal::Palette, w, cx);
                self.overlay.palette.main = key == K::SwitchMainEntry;
                self.overlay.input.update(cx, |i, cx| {
                    i.set_value(if key == K::CommandPalette { "" } else { "/" }, w, cx);
                    i.focus(w, cx)
                });
                self.search(w, cx);
            }
            K::SidebarFiles
            | K::SidebarOutline
            | K::InsertSymbol
            | K::SidebarPackages
            | K::ToggleSidebar => {
                let was_hidden = self.layout.preset != LayoutPreset::Split;
                if was_hidden {
                    self.layout(LayoutPreset::Split, w, cx);
                }
                let visible = self.session.sidebar.update(cx, |s, cx| {
                    s.update_model(cx, |m| match key {
                        K::ToggleSidebar if was_hidden => m.show(m.active()),
                        K::ToggleSidebar => m.toggle(),
                        K::SidebarOutline => m.show(SidebarTab::Outline),
                        K::InsertSymbol => m.show(SidebarTab::Symbols),
                        K::SidebarPackages => m.show(SidebarTab::Packages),
                        _ => m.show(SidebarTab::Files),
                    });
                    let visible = s.model().placement().visible;
                    if visible && key != K::ToggleSidebar {
                        s.focus_search(w, cx)
                    }
                    visible
                });
                if !visible {
                    self.focus_editor(w, cx)
                }
            }
            K::ToggleDrawer | K::DrawerProblems | K::DrawerBuildLog | K::CloseDrawer => {
                let action = if self.drawer_tab_active(key) {
                    K::CloseDrawer
                } else {
                    key
                };
                return self.show_drawer(action, w, cx);
            }
            K::Performance => self.overlay.hud = !self.overlay.hud,
            K::TogglePreview => {
                if self.preview_shown() {
                    if self.layout.preset == LayoutPreset::Review {
                        self.layout(LayoutPreset::Split, w, cx);
                    }
                    if self.layout.preset == LayoutPreset::Split {
                        self.layout.preview_visible = false
                    }
                    self.layout.temporary = false;
                    self.focus_editor(w, cx)
                } else {
                    self.show_preview(w, cx)
                }
            }
            K::Close => {
                if self.overlay.modal.is_some() {
                    self.dismiss(w, cx)
                } else if self.overlay.notice.take().is_none() {
                    if self.overlay.hud {
                        self.overlay.hud = false
                    } else if self.layout.temporary {
                        self.layout.temporary = false;
                        self.focus_editor(w, cx)
                    } else {
                        self.session
                            .sidebar
                            .update(cx, |s, cx| s.update_model(cx, |m| m.dismiss_overlay()));
                        self.focus_editor(w, cx)
                    }
                }
            }
            K::CloseTab => {
                if let Some(id) = self.session.active {
                    self.close_selected(id, w, cx)
                }
            }
            K::Compile => self.compile_manual(w, cx),
            K::StopCompile => self.stop_compile(cx),
            K::FormatDocument | K::Save => {
                if self.session.closing.is_some() {
                    return;
                }
                if let Some(v) = self.editor() {
                    v.update(cx, |v, cx| {
                        if key == K::Save {
                            v.request_save(w, cx)
                        } else {
                            v.format_document(w, cx)
                        }
                    });
                }
            }
            K::JumpToPage | K::GoToLine | K::Zoom => {
                let n = match key {
                    K::JumpToPage => self.page(cx).unwrap_or(1) as usize,
                    K::Zoom => self.zoom(cx).unwrap_or(100),
                    _ => self.cursor(cx).map_or(1, |(row, _)| row + 1),
                };
                self.show(Modal::Number(key), w, cx);
                self.overlay.input.update(cx, |i, cx| {
                    i.set_value(n.to_string(), w, cx);
                    i.focus(w, cx);
                    i.select_all(w, cx)
                });
            }
            K::ExportLatex => self.start_latex_export(w, cx),
            K::CompareFile => self.compare_file(w, cx),
            K::CompareSaved => self.compare_saved(w, cx),
            K::ExitDiff => self.exit_diff(cx),
            K::Export | K::ExportPdf | K::ExportPng | K::ExportSvg => {
                let (format, range) = match key {
                    K::ExportPng => (
                        self.settings.png(),
                        PageRangeSpec::Current(self.page(cx).unwrap_or(1)),
                    ),
                    K::ExportSvg => (
                        ExportFormat::Svg,
                        PageRangeSpec::Current(self.page(cx).unwrap_or(1)),
                    ),
                    _ => (self.settings.pdf(), PageRangeSpec::All),
                };
                self.start_export(format, range, w, cx)
            }
            K::Language => self.import_locale(w, cx),
            K::ThemeDark
            | K::ThemeLight
            | K::SwitchTheme
            | K::LanguageZhCn
            | K::LanguageEnUs
            | K::FormatOnSave
            | K::ReduceMotion
            | K::ToggleDarkPaper
            | K::ClickOnly
            | K::FollowCursor => {
                match key {
                    K::LanguageZhCn | K::LanguageEnUs => {
                        self.settings.use_builtin_locale(key == K::LanguageEnUs);
                    }
                    K::SwitchTheme => self.settings.light = !self.settings.light,
                    K::ThemeDark | K::ThemeLight => self.settings.light = key == K::ThemeLight,
                    K::FormatOnSave | K::ReduceMotion | K::ToggleDarkPaper => {
                        self.settings.toggle_setting_command(key)
                    }
                    _ => {
                        self.settings.click_only = key == K::ClickOnly;
                        self.stop_follow(cx);
                        self.preview(PreviewCommand::SetSync(self.settings.sync()), cx)
                    }
                }
                self.apply_settings(w, cx)
            }
            _ => {}
        }
        cx.notify()
    }
}
