use super::*;
use typeditor_core::compiler::SearchHit;

pub(super) const SHORTCUTS: &[(K, &str)] = &[
    (K::NewFile, "Ctrl+N"),
    (K::OpenFile, "Ctrl+O"),
    (K::CommandPalette, "Ctrl+K"),
    (K::QuickOpen, "Ctrl+P"),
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
    (K::Compile, "Ctrl+Enter"),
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
    File(PathBuf),
    Source(PathBuf, usize, BuildId),
    Command(K),
    Reference(String),
}
#[derive(Default)]
pub(super) struct Palette {
    serial: u64,
    main: bool,
    selected: usize,
    rows: Vec<(String, String, Hit)>,
    scroll: UniformListScrollHandle,
    more: bool,
    skip: usize,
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
        let placement = self.sidebar.read(cx).model().placement();
        placement.visible
            && !placement.pinned
            && !self.sidebar.focus_handle(cx).contains_focused(w, cx)
    }
    pub(super) fn shortcut(&mut self, event: &KeystrokeEvent, w: &mut Window, cx: &mut Cx) {
        if !self.focus.contains_focused(w, cx) && !self.focus.is_focused(w) {
            return;
        }
        let k = &event.keystroke;
        let key = k.key.as_str();
        if self.input.read(cx).is_composing()
            || self.draft.read(cx).is_composing()
            || self.export_input.read(cx).is_composing()
            || self.editor().is_some_and(|v| v.read(cx).is_composing(cx))
        {
            return;
        }
        if self.modal.is_some() {
            if key == "escape" {
                if matches!(self.modal, Some(Modal::Settings))
                    && !self.focus.is_focused(w)
                    && !self.input.focus_handle(cx).is_focused(w)
                {
                    // Give the focused Select first refusal on Escape.
                    return;
                }
                self.dismiss(w, cx)
            } else if matches!(self.modal, Some(Modal::Palette)) && matches!(key, "up" | "down") {
                let p = &mut self.palette;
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
            let m = k.modifiers;
            let cmd = if m.secondary(cx) && !m.alt {
                match (m.shift, key) {
                    (false, "l") if self.editor().is_some() => {
                        self.attach_reference(cx);
                        w.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    (false, "k") => K::CommandPalette,
                    (false, "p") => K::QuickOpen,
                    (false, "b") => K::ToggleSidebar,
                    (false, "j") => K::ToggleDrawer,
                    (false, "s") => K::Save,
                    (false, "g") => {
                        #[cfg(feature = "desktop")]
                        if self
                            .canvas
                            .as_ref()
                            .is_some_and(|v| v.focus_handle(cx).contains_focused(w, cx))
                        {
                            return;
                        }
                        K::GoToLine
                    }
                    (false, "enter") => K::Compile,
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
            } else if (key == "f4" && m == Modifiers::default())
                || (m.alt && m.secondary(cx) && !m.shift && key == "j")
            {
                K::JumpToPreview
            } else if m.alt && m.shift && key == "f" {
                K::FormatDocument
            } else if key == "escape"
                && (self.hud
                    || self.notice.is_some()
                    || self.temporary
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
            K::NewFile => self.new_document(w, cx),
            K::JumpToPreview => self.jump_to_preview(w, cx),
            K::SaveAs => self.save_copy(w, cx),
            K::Shortcuts => {
                self.settings.show_shortcuts();
                self.show(Modal::Settings, w, cx);
            }
            K::LayoutSplit | K::LayoutWrite | K::LayoutReview => {
                self.preview_visible = true;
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
                self.palette.main = key == K::SwitchMainEntry;
                self.input.update(cx, |i, cx| {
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
                let was_hidden = self.layout != LayoutPreset::Split;
                if was_hidden {
                    self.layout(LayoutPreset::Split, w, cx);
                }
                let visible = self.sidebar.update(cx, |s, cx| {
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
            K::ToggleDrawer
            | K::DrawerProblems
            | K::DrawerBuildLog
            | K::DrawerTiming
            | K::CloseDrawer => {
                let was_hidden = self.layout == LayoutPreset::Write;
                if was_hidden {
                    self.layout(LayoutPreset::Split, w, cx)
                }
                self.hud = false;
                if was_hidden && key == K::ToggleDrawer {
                    self.drawer.open = true;
                } else {
                    self.drawer.show(key);
                }
            }
            K::Performance => self.hud = !self.hud,
            K::TogglePreview => {
                if self.preview_shown() {
                    if self.layout == LayoutPreset::Review {
                        self.layout(LayoutPreset::Split, w, cx);
                    }
                    if self.layout == LayoutPreset::Split {
                        self.preview_visible = false
                    }
                    self.temporary = false;
                    self.focus_editor(w, cx)
                } else {
                    self.show_preview(w, cx)
                }
            }
            K::Close => {
                if self.modal.is_some() {
                    self.dismiss(w, cx)
                } else if self.notice.take().is_none() {
                    if self.hud {
                        self.hud = false
                    } else if self.temporary {
                        self.temporary = false;
                        self.focus_editor(w, cx)
                    } else {
                        self.sidebar
                            .update(cx, |s, cx| s.update_model(cx, |m| m.dismiss_overlay()));
                        self.focus_editor(w, cx)
                    }
                }
            }
            K::CloseTab => {
                if let Some(id) = self.active {
                    self.close_selected(id, w, cx)
                }
            }
            K::Compile => self.compile_now(w, cx),
            K::FormatDocument | K::Save => {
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
                self.input.update(cx, |i, cx| {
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
        if self.modal.is_none() {
            self.restore = w.focused(cx)
        }
        if matches!(modal, Modal::Settings) {
            if self.settings.needs_harness_detection() {
                self.detect_harnesses(false, w, cx);
            }
            self.settings.reset_input();
            let fonts: Arc<gpui::TextSystem> = Arc::clone(w.text_system());
            work(
                w,
                cx,
                move || fonts.all_font_names(),
                |s, names, _, cx| {
                    s.settings.system_fonts = names.into();
                    cx.notify();
                },
            );
        }
        self.modal = Some(modal);
        self.hud = false;
        self.notice = None;
        w.focus(&self.focus, cx);
        cx.notify()
    }
    pub(super) fn dismiss(&mut self, w: &mut Window, cx: &mut Cx) {
        self.close_queue.clear();
        self.close_after_save = None;
        self.modal = None;
        self.notice = None;
        self.palette.serial += 1;
        if let Some(f) = self.restore.take() {
            w.focus(&f, cx)
        } else {
            self.focus_editor(w, cx)
        }
        cx.notify()
    }
    pub(super) fn search(&mut self, w: &mut Window, cx: &mut Cx) {
        self.palette.skip = 0;
        self.search_page(w, cx)
    }
    fn search_page(&mut self, w: &mut Window, cx: &mut Cx) {
        let query = self.input.read(cx).value().to_string();
        let tr = self.tr.clone();
        let (root, files, index, pubn) = if let Some(p) = &self.project {
            (
                p.root().to_owned(),
                Some(p.tree.clone()),
                p.compiler.search_index(p.wanted).ok(),
                p.latest.clone(),
            )
        } else {
            (PathBuf::new(), None, None, None)
        };
        self.palette.serial += 1;
        let serial = self.palette.serial;
        let skip = self.palette.skip;
        let main = self.palette.main;
        self.palette.rows.clear();
        self.palette.selected = 0;
        self.palette.more = false;
        self.palette.scroll.scroll_to_item(0, ScrollStrategy::Top);
        work(
            w,
            cx,
            move || {
                let (prefix, q) = match query.chars().next() {
                    Some(c @ ('/' | '#' | '@' | '>')) => (c, &query[1..]),
                    _ => (' ', query.as_str()),
                };
                let mut rows = vec![];
                let mut passed = 0;
                let mut push = |row| {
                    passed += 1;
                    if passed > skip {
                        rows.push(row)
                    }
                    rows.len() >= 101
                };
                if !main && matches!(prefix, ' ' | '>') {
                    for k in [
                        K::NewFile,
                        K::OpenFile,
                        K::OpenFolder,
                        K::Save,
                        K::Compile,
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
                    ] {
                        if fuzzy(tr.text(k), q) {
                            let hint = SHORTCUTS
                                .iter()
                                .find(|(key, _)| *key == k)
                                .map_or_else(|| tr.text(K::Commands).into(), |(_, s)| keys(s));
                            push((tr.text(k).into(), hint, Hit::Command(k)));
                        }
                    }
                }
                if main || matches!(prefix, ' ' | '/') {
                    for path in files.iter().flat_map(explorer::Explorer::files) {
                        if main && !path.extension().is_some_and(|e| e == "typ") {
                            continue;
                        }
                        let rel = path
                            .strip_prefix(&root)
                            .unwrap_or(path)
                            .display()
                            .to_string();
                        if fuzzy(&rel, q)
                            && push((
                                rel,
                                tr.text(K::SidebarFiles).into(),
                                Hit::File(path.clone()),
                            ))
                        {
                            return rows;
                        }
                    }
                }
                if !main
                    && prefix != '>'
                    && prefix != '/'
                    && let (Some(index), Some(p)) = (index, pubn)
                {
                    let mut offset = 0;
                    loop {
                        let hits = index.search(&query, offset);
                        for hit in &hits {
                            let row = match hit {
                                SearchHit::Outline(i) => {
                                    let entry = &index.outline[*i];
                                    let Some(src) = p.source_map.get(&entry.file_id) else {
                                        continue;
                                    };
                                    let path =
                                        src.path.strip_prefix(&root).unwrap_or(&src.path).display();
                                    (
                                        entry.title.clone(),
                                        format!(
                                            "{path}  {}",
                                            entry.page.map_or_else(
                                                || tr.text(K::Unmeasured).into(),
                                                |n| n.to_string()
                                            )
                                        ),
                                        Hit::Source(src.path.clone(), entry.byte_offset, p.id),
                                    )
                                }
                                SearchHit::Bibliography { key, title } => (
                                    format!("@{key}"),
                                    title.clone().unwrap_or_default(),
                                    Hit::Reference(key.clone()),
                                ),
                                _ => continue,
                            };
                            if push(row) {
                                return rows;
                            }
                        }
                        if hits.len() < 100 {
                            break;
                        }
                        offset += 100;
                    }
                }
                rows
            },
            move |s, mut rows, _, cx| {
                if s.palette.serial == serial {
                    s.palette.more = rows.len() > 100;
                    rows.truncate(100);
                    s.palette.rows = rows;
                    cx.notify()
                }
            },
        )
    }
    fn select_hit(&mut self, i: usize, main: bool, w: &mut Window, cx: &mut Cx) {
        let Some((_, _, hit)) = self.palette.rows.get(i).cloned() else {
            return;
        };
        self.dismiss(w, cx);
        match hit {
            Hit::File(path) if main || self.palette.main => {
                self.intent(AppIntent::SetMainEntry(path), w, cx)
            }
            Hit::File(path) => self.navigate(path, None, w, cx),
            Hit::Source(path, byte, id)
                if self.project.as_ref().is_some_and(|p| p.wanted == id) =>
            {
                self.navigate(path, Some((byte, self.now())), w, cx)
            }
            Hit::Source(..) => self.notify_error(K::WaitingForLayout, "", cx),
            Hit::Reference(key) => self.intent(AppIntent::InsertText(format!("@{key}")), w, cx),
            Hit::Command(k) => self.command(k, w, cx),
        }
    }
    pub(super) fn confirm(&mut self, w: &mut Window, cx: &mut Cx) {
        match self.modal.clone() {
            Some(Modal::Settings) => self.confirm_setting(w, cx),
            Some(Modal::Palette) => self.select_hit(self.palette.selected, false, w, cx),
            Some(Modal::Number(k)) => {
                let n = self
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
                            if self.layout == LayoutPreset::Review {
                                self.layout(LayoutPreset::Split, w, cx)
                            }
                            self.temporary = false;
                            self.jump(
                                view.read(cx).snapshot().line_start_offset(n as usize - 1),
                                self.now(),
                                w,
                                cx,
                            )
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
            let (label,hint,hit) = &self.palette.rows[i];
            let is_typ = !self.palette.main && matches!(hit, Hit::File(path) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("typ")));
            row()
                .id(("result",i))
                .h(px(32.))
                .mx(px(ROW_INSET))
                .rounded(px(ROW_RADIUS))
                .px_2()
                .gap_2()
                .cursor_pointer()
                .when(i == self.palette.selected, |d| d.bg(rgb(ui.accent_selected)))
                .hover(move |d| d.bg(rgb(ui.bg_sidebar)))
                .on_click(cx.listener(move |s, _, w, cx| s.select_hit(i,false,w,cx)))
                .child(div().flex_1().truncate().child(label.clone()))
                .child(div().max_w(px(220.)).truncate().text_color(rgb(ui.text_muted)).child(hint.clone()))
                .when(is_typ, |d| d.child(self.action(("choose-main",i),self.t(K::SetMainEntry),false,cx,move |s, w, cx| s.select_hit(i,true,w,cx))))
        }).collect()
    }

    fn palette_body(&self, w: &Window, cx: &mut Cx) -> Div {
        let len = self.palette.rows.len();
        let max_height = (f32::from(w.viewport_size().height) - 240.).clamp(96., 352.);
        let results = uniform_list("palette-list", len, cx.processor(Self::palette_rows))
            .track_scroll(&self.palette.scroll)
            .w_full()
            .h(px((len as f32 * 32.).min(max_height)));
        let pagination = row()
            .when(self.palette.skip > 0, |d| {
                d.child(self.action(
                    "previous",
                    self.t(K::PreviousPage),
                    false,
                    cx,
                    |s, w, cx| {
                        s.palette.skip = s.palette.skip.saturating_sub(100);
                        s.search_page(w, cx)
                    },
                ))
            })
            .when(self.palette.more, |d| {
                d.child(
                    self.action("more", self.t(K::ShowMore), false, cx, |s, w, cx| {
                        s.palette.skip += 100;
                        s.search_page(w, cx)
                    }),
                )
            });
        col()
            .gap_2()
            .child(Input::new(&self.input))
            .when(
                self.project.as_ref().is_some_and(|p| p.current().is_none()),
                |d| d.child(self.t(K::Indexing)),
            )
            .when(len == 0, |d| d.child(self.t(K::NoResults)))
            .child(results)
            .child(pagination)
    }
    pub(super) fn dialog(&self, modal: &Modal, w: &mut Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let (title, body) = match modal {
            Modal::Palette => (
                if self.palette.main {
                    K::SwitchMainEntry
                } else {
                    K::CommandSearch
                },
                self.palette_body(w, cx),
            ),
            Modal::Settings => (K::Settings, self.settings_body(w, cx)),
            Modal::Export => (K::Export, self.export_body(cx)),
            Modal::Unsaved(id) => {
                let target = *id;
                let names = self
                    .tabs
                    .iter()
                    .filter(|t| target.map_or_else(|| t.dirty(cx), |id| id == t.id))
                    .map(|t| name(&t.path))
                    .collect::<Vec<_>>()
                    .join(" · ");
                (
                    K::SaveChanges,
                    col().gap_3().child(names).child(
                        row()
                            .gap_2()
                            .child(self.action(
                                "discard",
                                self.t(K::Discard),
                                false,
                                cx,
                                move |s, w, cx| {
                                    let remaining = std::mem::take(&mut s.close_queue);
                                    s.dismiss(w, cx);
                                    s.close_queue = remaining;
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
                                    let remaining = std::mem::take(&mut s.close_queue);
                                    s.dismiss(w, cx);
                                    s.close_queue = remaining;
                                    s.close_after_save = target;
                                    for t in &s.tabs {
                                        if target.map_or_else(|| t.dirty(cx), |id| id == t.id) {
                                            t.view.update(cx, |v, cx| v.request_save(w, cx));
                                        }
                                    }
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
                    Modal::Number(k) => (*k, div().child(Input::new(&self.input))),
                    _ => unreachable!(),
                };
                (
                    title,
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
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000066))
            .occlude()
            .child(
                col()
                    .w(px(if matches!(modal, Modal::Settings) {
                        980.
                    } else {
                        620.
                    }))
                    .when(matches!(modal, Modal::Settings), |d| d.h(px(720.)))
                    .max_w(px(f32::from(w.viewport_size().width) - 28.))
                    .max_h(px(f32::from(w.viewport_size().height) - 48.))
                    .rounded(px(DIALOG_RADIUS))
                    .border_1()
                    .border_color(rgb(ui.border_strong))
                    .bg(rgb(self.theme.dialog_bg()))
                    .shadow_md()
                    .p(px(18.))
                    .gap_3()
                    .child(
                        row()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.t(title)),
                            )
                            .child(spacer())
                            .child(self.button(K::Close, "", false, cx).child(chrome::icon(
                                "x",
                                14.,
                                ui.text_primary,
                            ))),
                    )
                    .child(if matches!(modal, Modal::Settings) {
                        col()
                            .flex_1()
                            .w_full()
                            .overflow_hidden()
                            .child(body)
                            .into_any_element()
                    } else {
                        div()
                            .id("dialog-scroll")
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(body)
                            .into_any_element()
                    }),
            )
    }
}
