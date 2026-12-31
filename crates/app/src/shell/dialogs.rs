use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use typeditor_core::compiler::SearchHit;

#[derive(Default, Clone)]
enum Cursor {
    #[default]
    Start,
    File(PathBuf, usize),
    Index(usize),
}

pub(super) const SHORTCUTS: &[(K, &str)] = &[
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
pub(super) fn keys(s: &str) -> String {
    if cfg!(target_os = "macos") {
        s.replace("Ctrl", "⌘").replace("Alt", "⌥")
    } else {
        s.into()
    }
}

#[derive(Clone)]
pub(super) enum Modal {
    Palette,
    About,
    Settings,
    Export,
    Number(K),
    Create(PathBuf),
    Unsaved(Option<FileId>),
    #[cfg(feature = "desktop")]
    Url(String),
}

#[derive(Clone)]
enum Hit {
    About,
    Replace,
    File(PathBuf),
    Source(PathBuf, usize, BuildId),
    Command(K),
    Reference(String),
}
#[derive(Default)]
pub(super) struct Palette {
    generation: Arc<AtomicU64>,
    main: bool,
    selected: usize,
    rows: Vec<PaletteRow>,
    scroll: UniformListScrollHandle,
    pages: Vec<Cursor>,
    next: Option<Cursor>,
}

const PAGE_SIZE: usize = 100;
type PaletteRow = (String, String, Hit);
fn command_hits(rows: &mut Vec<PaletteRow>, tr: &I18nBundle, about: String, q: &str) {
    for k in [
        K::NewFile,
        K::OpenFile,
        K::OpenFolder,
        K::Save,
        K::Compile,
        K::StopCompile,
        K::ExportPdf,
        K::ExportPng,
        K::ExportSvg,
        K::FormatDocument,
        K::ToggleDarkPaper,
        K::SwitchMainEntry,
        K::JumpToPage,
        K::JumpToPreview,
        K::GoToLine,
        K::InsertSymbol,
        K::SwitchTheme,
        K::Settings,
        K::ToggleDrawer,
        K::ToggleSidebar,
        K::Search,
        K::SearchInFiles,
        K::ReplaceInFiles,
    ] {
        if fuzzy(tr.text(k), q) {
            let hint = SHORTCUTS
                .iter()
                .find(|(key, _)| *key == k)
                .map_or_else(|| tr.text(K::Commands).into(), |(_, s)| keys(s));
            rows.push((tr.text(k).into(), hint, Hit::Command(k)));
        }
    }
    let replace = typeditor_sidebar::panels::search::label(tr, "替换", "Replace");
    if fuzzy(&replace, q) {
        rows.push((replace, keys("Ctrl+H"), Hit::Replace));
    }
    if fuzzy(&about, q) || fuzzy("About Typeditor", q) {
        rows.push((about, tr.text(K::Commands).into(), Hit::About));
    }
}
fn index_hit(
    index: &typeditor_core::compiler::SearchIndex,
    p: &BuildPublication,
    tr: &I18nBundle,
    root: &Path,
    hit: &SearchHit,
) -> Option<PaletteRow> {
    Some(match hit {
        SearchHit::Outline(i) => {
            let entry = &index.outline[*i];
            let src = p.source_map.get(&entry.file_id)?;
            let path = src.path.strip_prefix(root).unwrap_or(&src.path).display();
            (
                entry.title.clone(),
                format!(
                    "{path}  {}",
                    entry
                        .page
                        .map_or_else(|| tr.text(K::Unmeasured).into(), |n| n.to_string())
                ),
                Hit::Source(src.path.clone(), entry.byte_offset, p.id),
            )
        }
        SearchHit::Bibliography { key, title } => (
            format!("@{key}"),
            title.clone().unwrap_or_default(),
            Hit::Reference(key.clone()),
        ),
        _ => return None,
    })
}
pub(super) fn fuzzy(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    let mut chars = text.chars();
    query
        .trim()
        .to_lowercase()
        .chars()
        .all(|c| chars.any(|k| k == c))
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
    pub(super) fn shortcut(&mut self, event: &KeystrokeEvent, w: &mut Window, cx: &mut Cx) {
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
            } else if matches!(self.overlay.modal, Some(Modal::About)) {
                if !self.overlay.about.scroll_key(key) {
                    return;
                }
                cx.notify();
            } else if matches!(self.overlay.modal, Some(Modal::Palette))
                && matches!(key, "up" | "down")
            {
                let p = &mut self.overlay.palette;
                let last = p.rows.len().saturating_sub(1);
                p.selected = if key == "up" {
                    p.selected.saturating_sub(1)
                } else {
                    (p.selected + 1).min(last)
                };
                p.scroll.scroll_to_item(p.selected, ScrollStrategy::Nearest);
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

    pub(super) fn command(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        match key {
            K::Search => self.show_find(false, w, cx),
            K::SearchInFiles | K::ReplaceInFiles => {
                self.show_workspace_search(key == K::ReplaceInFiles, w, cx)
            }
            K::NewFile => self.new_document(w, cx),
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
            K::OpenFile
            | K::OpenFolder
            | K::AcademicPaper
            | K::Slides
            | K::Resume
            | K::Book3000 => self.pick(key, w, cx),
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
            K::Compile => self.compile_now(w, cx),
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
                        self.settings.english = key == K::LanguageEnUs;
                        self.settings.json = None
                    }
                    K::SwitchTheme => self.settings.light = !self.settings.light,
                    K::ThemeDark | K::ThemeLight => self.settings.light = key == K::ThemeLight,
                    K::FormatOnSave => self.settings.format = !self.settings.format,
                    K::ReduceMotion => self.settings.reduce = !self.settings.reduce,
                    K::ToggleDarkPaper => {
                        self.settings.dark_paper =
                            self.settings.paper() != PaperColorMode::DarkPaper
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
    pub(super) fn show(&mut self, modal: Modal, w: &mut Window, cx: &mut Cx) {
        self.dismiss_menu(w, cx);
        if self.overlay.modal.is_none() {
            self.overlay.restore = w.focused(cx)
        }
        if matches!(modal, Modal::About) {
            self.overlay.about = about::AboutState::default();
        }
        if matches!(modal, Modal::Settings) {
            if self.settings.needs_harness_detection() {
                self.detect_harnesses(false, w, cx);
            }
            self.settings.reset_input();
            self.settings.begin_dialog();
            let fonts: Arc<gpui::TextSystem> = Arc::clone(w.text_system());
            work(
                w,
                cx,
                move || fonts.all_font_names(),
                |s, names, _, cx| {
                    s.settings.dialog.system_fonts = names.into();
                    cx.notify();
                },
            );
        }
        self.motion.exiting_modal = None;
        self.overlay.modal = Some(modal);
        self.overlay.hud = false;
        self.overlay.notice = None;
        w.focus(&self.focus, cx);
        cx.notify()
    }
    pub(super) fn dismiss(&mut self, w: &mut Window, cx: &mut Cx) {
        self.session.close_queue.clear();
        self.session.closing = None;
        if let Some(modal) = self.overlay.modal.take() {
            self.motion.exiting_modal = Some(modal);
        }
        self.overlay.notice = None;
        self.overlay
            .palette
            .generation
            .fetch_add(1, Ordering::Relaxed);
        if let Some(f) = self.overlay.restore.take() {
            w.focus(&f, cx)
        } else {
            self.focus_editor(w, cx)
        }
        cx.notify()
    }
    pub(super) fn search(&mut self, w: &mut Window, cx: &mut Cx) {
        self.overlay.palette.pages.clear();
        self.search_page(w, cx)
    }
    fn search_page(&mut self, w: &mut Window, cx: &mut Cx) {
        let query = self.overlay.input.read(cx).value().to_string();
        let tr = self.tr.clone();
        let about = self.settings.label(settings::Label::About);
        let cursor = self
            .overlay
            .palette
            .pages
            .last()
            .cloned()
            .unwrap_or_default();
        let (root, files, index, pubn) = if let Some(p) = &self.session.project {
            (
                p.root().to_owned(),
                (!matches!(cursor, Cursor::Index(_))).then(|| p.tree.clone()),
                p.compiler.search_index(p.wanted).ok(),
                p.latest.clone(),
            )
        } else {
            (PathBuf::new(), None, None, None)
        };
        let generation = self.overlay.palette.generation.clone();
        let serial = generation.fetch_add(1, Ordering::Relaxed) + 1;
        let main = self.overlay.palette.main;
        self.overlay.palette.rows.clear();
        self.overlay.palette.selected = 0;
        self.overlay.palette.next = None;
        self.overlay
            .palette
            .scroll
            .scroll_to_item(0, ScrollStrategy::Top);
        work(
            w,
            cx,
            move || {
                let (prefix, q) = match query.chars().next() {
                    Some(c @ ('/' | '#' | '@' | '>')) => (c, &query[1..]),
                    _ => (' ', query.as_str()),
                };
                let mut rows = vec![];
                let cancelled = || generation.load(Ordering::Relaxed) != serial;
                if cancelled() {
                    return (rows, None);
                }
                if matches!(cursor, Cursor::Start) && !main && matches!(prefix, ' ' | '>') {
                    command_hits(&mut rows, &tr, about, q);
                }
                if !matches!(cursor, Cursor::Index(_))
                    && (main || matches!(prefix, ' ' | '/'))
                    && let Some(tree) = files
                {
                    let (dir, offset) = match &cursor {
                        Cursor::File(d, i) => (d.clone(), *i),
                        _ => (PathBuf::new(), 0),
                    };
                    for (folder, i, path) in tree.files_from(dir, offset) {
                        if cancelled() {
                            return (vec![], None);
                        }
                        if main && !path.extension().is_some_and(|e| e == "typ") {
                            continue;
                        }
                        let rel = path
                            .strip_prefix(&root)
                            .unwrap_or(path)
                            .display()
                            .to_string();
                        if fuzzy(&rel, q) {
                            if rows.len() == PAGE_SIZE {
                                return (rows, Some(Cursor::File(folder.clone(), i)));
                            }
                            rows.push((
                                rel,
                                tr.text(K::SidebarFiles).into(),
                                Hit::File(path.clone()),
                            ));
                        }
                    }
                }
                if !main
                    && prefix != '>'
                    && prefix != '/'
                    && let (Some(index), Some(p)) = (index, pubn)
                {
                    let mut offset = if let Cursor::Index(i) = cursor { i } else { 0 };
                    loop {
                        if cancelled() {
                            return (vec![], None);
                        }
                        // Peek past a full page: a nonempty cursor may still
                        // have no hits for the query, so don't offer a blank page.
                        let limit = (PAGE_SIZE - rows.len()).max(1);
                        let (hits, next) = index.search_cursor(&query, false, offset, limit);
                        for hit in &hits {
                            let Some(row) = index_hit(&index, &p, &tr, &root, hit) else {
                                continue;
                            };
                            if rows.len() == PAGE_SIZE {
                                return (rows, Some(Cursor::Index(offset)));
                            }
                            rows.push(row);
                        }
                        let Some(i) = next else {
                            break;
                        };
                        offset = i;
                    }
                }
                (rows, None)
            },
            move |s, (rows, next), _, cx| {
                if s.overlay.palette.generation.load(Ordering::Relaxed) == serial {
                    s.overlay.palette.next = next;
                    s.overlay.palette.rows = rows;
                    cx.notify()
                }
            },
        )
    }
    fn select_hit(&mut self, i: usize, main: bool, w: &mut Window, cx: &mut Cx) {
        let Some((_, _, hit)) = self.overlay.palette.rows.get(i).cloned() else {
            return;
        };
        self.dismiss(w, cx);
        match hit {
            Hit::About => self.menu_command(&title::MenuCommand::About, w, cx),
            Hit::File(path) if main || self.overlay.palette.main => {
                self.intent(AppIntent::SetMainEntry(path), w, cx)
            }
            Hit::File(path) => self.navigate(path, None, w, cx),
            Hit::Source(path, byte, id)
                if self
                    .session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.wanted == id) =>
            {
                self.navigate(path, Some(byte), w, cx)
            }
            Hit::Source(..) => self.notify_error(K::WaitingForLayout, "", cx),
            Hit::Reference(key) => self.intent(AppIntent::InsertText(format!("@{key}")), w, cx),
            Hit::Command(k) => self.command(k, w, cx),
            Hit::Replace => self.show_find(true, w, cx),
        }
    }
    pub(super) fn confirm(&mut self, w: &mut Window, cx: &mut Cx) {
        match self.overlay.modal.clone() {
            Some(Modal::Settings) => self.confirm_setting(w, cx),
            Some(Modal::Palette) => self.select_hit(self.overlay.palette.selected, false, w, cx),
            Some(Modal::Number(k)) => {
                let n = self
                    .overlay
                    .input
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<u32>()
                    .unwrap_or_default();
                match k {
                    K::JumpToPage if n > 0 && n <= self.total().unwrap_or(0) => {
                        self.dismiss(w, cx);
                        self.intent(
                            AppIntent::JumpToPage(PagePosition {
                                page_1based: n,
                                x_pt: 0.,
                                y_pt: 0.,
                            }),
                            w,
                            cx,
                        )
                    }
                    K::Zoom if (1..=6400).contains(&n) => {
                        self.dismiss(w, cx);
                        self.preview(PreviewCommand::Zoom(n as f64 / 100.), cx)
                    }
                    K::GoToLine
                        if n > 0
                            && self.editor().is_some_and(|v| {
                                n as usize <= v.read(cx).snapshot().lines_len()
                            }) =>
                    {
                        self.dismiss(w, cx);
                        if let Some(view) = self.editor() {
                            if self.layout.preset == LayoutPreset::Review {
                                self.layout(LayoutPreset::Split, w, cx)
                            }
                            self.layout.temporary = false;
                            self.jump(
                                view.read(cx).snapshot().line_start_offset(n as usize - 1),
                                self.now(),
                                w,
                                cx,
                            );
                        }
                    }
                    _ => self.notify_error(
                        if k == K::JumpToPage {
                            K::InvalidPage
                        } else {
                            K::InvalidRange
                        },
                        "",
                        cx,
                    ),
                }
            }
            #[cfg(feature = "desktop")]
            Some(Modal::Url(url)) => {
                cx.open_url(&url);
                self.dismiss(w, cx)
            }
            Some(Modal::Create(dir)) => {
                self.dismiss(w, cx);
                work(
                    w,
                    cx,
                    move || project::create(&dir, K::CreateMain, false),
                    |s, result, w, cx| match result {
                        Ok(path) => s.open(path, w, cx),
                        Err(e) => s.notify_error(K::SaveFailed, e, cx),
                    },
                )
            }
            _ => {}
        }
    }

    fn palette_rows(
        &mut self,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut Cx,
    ) -> Vec<Stateful<Div>> {
        let ui = self.ui();
        range.map(|i| {
            let (label,hint,hit) = &self.overlay.palette.rows[i];
            let is_typ = !self.overlay.palette.main && matches!(hit, Hit::File(path) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("typ")));
            menus::MenuRow::frame(("result",i),self.theme,i == self.overlay.palette.selected)
                .mx(px(ROW_INSET)).cursor_pointer()
                .on_click(cx.listener(move |s, _, w, cx| s.select_hit(i,false,w,cx)))
                .child(div().flex_1().truncate().child(label.clone()))
                .child(div().max_w(px(220.)).truncate().text_color(rgb(ui.text_muted)).child(hint.clone()))
                .when(is_typ, |d| d.child(self.action(("choose-main",i),self.t(K::SetMainEntry),false,cx,move |s, w, cx| s.select_hit(i,true,w,cx))))
        }).collect()
    }

    fn palette_body(&self, w: &Window, cx: &mut Cx) -> Div {
        let len = self.overlay.palette.rows.len();
        let max_height = (f32::from(w.viewport_size().height) - 240.).clamp(96., 352.);
        let results = uniform_list("palette-list", len, cx.processor(Self::palette_rows))
            .track_scroll(&self.overlay.palette.scroll)
            .w_full()
            .h(px((len as f32 * 32.).min(max_height)));
        let pagination = row()
            .when(!self.overlay.palette.pages.is_empty(), |d| {
                d.child(self.action(
                    "previous",
                    self.t(K::PreviousPage),
                    false,
                    cx,
                    |s, w, cx| {
                        s.overlay.palette.pages.pop();
                        s.search_page(w, cx)
                    },
                ))
            })
            .when(self.overlay.palette.next.is_some(), |d| {
                d.child(
                    self.action("more", self.t(K::ShowMore), false, cx, |s, w, cx| {
                        if let Some(next) = s.overlay.palette.next.take() {
                            s.overlay.palette.pages.push(next);
                        }
                        s.search_page(w, cx)
                    }),
                )
            });
        col()
            .gap_2()
            .child(surface::TextField(
                self.overlay.input.clone(),
                self.theme.mode(),
            ))
            .when(
                self.session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.current().is_none()),
                |d| d.child(self.t(K::Indexing)),
            )
            .when(len == 0, |d| d.child(self.t(K::NoResults)))
            .child(results)
            .child(pagination)
    }
    pub(super) fn dialog(&self, modal: &Modal, w: &mut Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let (title, body) = match modal {
            Modal::About => (
                self.settings.label(settings::Label::About),
                self.about_body(w, cx),
            ),
            Modal::Palette => (
                self.t(if self.overlay.palette.main {
                    K::SwitchMainEntry
                } else {
                    K::CommandSearch
                }),
                self.palette_body(w, cx),
            ),
            Modal::Settings => (self.t(K::Settings), self.settings_body(w, cx)),
            Modal::Export => (self.t(K::Export), self.export_body(cx)),
            Modal::Unsaved(id) => {
                let target = *id;
                let names = self
                    .session
                    .tabs
                    .iter()
                    .filter(|t| target.map_or_else(|| t.dirty(cx), |id| id == t.id))
                    .map(|t| name(&t.path))
                    .collect::<Vec<_>>()
                    .join(" · ");
                (
                    self.t(K::SaveChanges),
                    col().gap_3().child(names).child(
                        row()
                            .gap_2()
                            .child(self.action(
                                "discard",
                                self.t(K::Discard),
                                false,
                                cx,
                                move |s, w, cx| {
                                    let remaining = std::mem::take(&mut s.session.close_queue);
                                    s.dismiss(w, cx);
                                    s.session.close_queue = remaining;
                                    if let Some(id) = target {
                                        s.close_tab(id, true, w, cx)
                                    } else {
                                        s.close_canvas(w, cx);
                                        w.remove_window()
                                    }
                                },
                            ))
                            .child(spacer())
                            .child(self.button(K::Close, self.t(K::Cancel), false, cx))
                            .child(self.primary_action(
                                "save",
                                self.t(K::Save),
                                "save",
                                cx,
                                move |s, w, cx| {
                                    let remaining = std::mem::take(&mut s.session.close_queue);
                                    s.dismiss(w, cx);
                                    s.session.close_queue = remaining;
                                    s.save_and_close(target, w, cx);
                                },
                            )),
                    ),
                )
            }
            other => {
                let (title, content) = match other {
                    Modal::Create(dir) => (K::CreateMain, div().child(dir.display().to_string())),
                    #[cfg(feature = "desktop")]
                    Modal::Url(url) => (K::OpenExternalLink, div().child(url.clone())),
                    Modal::Number(k) => (
                        *k,
                        div().child(surface::TextField(
                            self.overlay.input.clone(),
                            self.theme.mode(),
                        )),
                    ),
                    _ => unreachable!(),
                };
                (
                    self.t(title),
                    col()
                        .gap_3()
                        .child(content)
                        .child(row().justify_end().child(self.primary_action(
                            "confirm",
                            self.t(K::Confirm),
                            "check",
                            cx,
                            Self::confirm,
                        ))),
                )
            }
        };
        let panel = match modal {
            Modal::Settings => Some(("settings", 968., 688.)),
            Modal::About => Some(("about", 620., 540.)),
            _ => None,
        };
        let header = row()
            .child(
                div()
                    .text_size(px(if panel.is_some() { 15. } else { 16. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.clone()),
            )
            .child(spacer())
            .child(
                (if matches!(modal, Modal::Settings) {
                    self.action("settings-close", "", false, cx, Self::finish_settings)
                } else {
                    self.button(K::Close, "", false, cx)
                })
                .when(panel.is_some(), |d| d.size(px(24.)).p_0().tab_index(0))
                .icon_hint(self.t(K::Close))
                .child(chrome::icon("x", 14., ui.text_primary)),
            );
        let frame = col()
            .id("workbench-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .max_w(px(f32::from(w.viewport_size().width) - 28.))
            .max_h(px(f32::from(w.viewport_size().height) - 48.))
            .rounded(px(DIALOG_RADIUS))
            .border_1()
            .border_color(rgb(self.theme.control_border()))
            .bg(rgb(self.theme.dialog_bg()))
            .shadow_md();
        let dialog = if let Some((name, width, height)) = panel {
            frame
                .debug_selector(move || format!("{name}-dialog"))
                .when(matches!(modal, Modal::About), |d| {
                    d.on_mouse_down_out(cx.listener(|s, e: &MouseDownEvent, w, cx| {
                        if e.button == MouseButton::Left {
                            s.dismiss(w, cx);
                        }
                    }))
                })
                .w(px(width))
                .h(px(height))
                .max_w(w.viewport_size().width - px(32.))
                .max_h(w.viewport_size().height - px(32.))
                .p_0()
                .gap_0()
                .overflow_hidden()
                .child(
                    header
                        .debug_selector(move || format!("{name}-header"))
                        .h(px(40.))
                        .line_height(px(20.))
                        .flex_shrink_0()
                        .pl(px(16.))
                        .pr(px(if matches!(modal, Modal::Settings) {
                            16.
                        } else {
                            8.
                        }))
                        .border_b_1()
                        .border_color(rgb(ui.border_subtle)),
                )
                .child(body)
        } else {
            frame.w(px(620.)).p(px(18.)).gap_3().child(header).child(
                div()
                    .id("dialog-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
        };
        surface::modal_shell(self.theme, self.motion.modal, dialog)
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn palette_resumes_after_a_full_page_and_new_queries_cancel_old_results() {
    use super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let text = (0..205)
        .map(|i| format!("= Entry{i:03}\n"))
        .collect::<String>();
    let (_tmp, app, mut v, shell) = project_window(&text);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.command(K::CommandPalette, w, cx);
            s.overlay
                .input
                .update(cx, |i, cx| i.set_value("#Entry", w, cx));
            s.search(w, cx);
        })
    });
    v.run_until_parked();
    let mut results = vec![];
    for i in 0..3 {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let p = &mut s.overlay.palette;
                assert_eq!(p.rows.len(), if i == 2 { 5 } else { 100 });
                results.extend(p.rows.iter().map(|r| r.0.clone()));
                if i < 2 {
                    p.pages.push(p.next.take().unwrap());
                    s.search_page(w, cx);
                } else {
                    assert!(p.next.is_none());
                    s.overlay
                        .input
                        .update(cx, |i, cx| i.set_value("#Entry000", w, cx));
                    s.search(w, cx);
                    s.overlay
                        .input
                        .update(cx, |i, cx| i.set_value("#Entry204", w, cx));
                    s.search(w, cx);
                }
            })
        });
        v.run_until_parked();
    }
    assert_eq!(
        results,
        (0..205).map(|i| format!("Entry{i:03}")).collect::<Vec<_>>()
    );
    v.update(|_, cx| {
        let p = &shell.read(cx).overlay.palette;
        assert!(p.pages.is_empty() && p.next.is_none());
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].0, "Entry204");
    });
    app.quit();
}
