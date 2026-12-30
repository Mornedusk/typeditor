//! Shared menu commands for the native macOS menu and inline desktop menus.
use super::*;
use chrome::icon;
use menus::{Command, ContextMenu, MenuRow};
use settings::Label as L;

#[derive(Default)]
pub(super) struct History {
    entries: Vec<TabId>,
    cursor: usize,
}
impl History {
    pub fn visit(&mut self, id: TabId) {
        if self.entries.get(self.cursor) == Some(&id) {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        if self.entries.len() == 128 {
            self.entries.remove(0);
        }
        self.entries.push(id);
        self.cursor = self.entries.len() - 1;
    }
    pub fn remove(&mut self, id: TabId) {
        let mut kept = 0;
        let mut cursor = 0;
        for i in 0..self.entries.len() {
            let entry = self.entries[i];
            if entry != id && (kept == 0 || self.entries[kept - 1] != entry) {
                self.entries[kept] = entry;
                kept += 1;
            }
            if i == self.cursor {
                cursor = kept.saturating_sub(1)
            }
        }
        self.entries.truncate(kept);
        self.cursor = cursor;
    }
    pub fn current(&self) -> Option<TabId> {
        self.entries.get(self.cursor).copied()
    }
    fn adjacent(&self, delta: isize) -> Option<usize> {
        self.cursor
            .checked_add_signed(delta)
            .filter(|&i| i < self.entries.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Action)]
#[action(no_json)]
pub(super) enum MenuCommand {
    Run(K),
    About,
    Assistant,
    Back,
    Forward,
}
use MenuCommand::{About, Assistant, Back, Forward, Run};

type Sections = &'static [&'static [MenuCommand]];
const GROUPS: &[(L, Sections)] = &[
    (
        L::MenuFile,
        &[
            &[Run(K::OpenFolder), Run(K::OpenFile), Run(K::NewFile)],
            &[Run(K::Save), Run(K::SaveAs)],
            &[Run(K::Export)],
            &[Run(K::Settings)],
        ],
    ),
    (
        L::MenuEdit,
        &[
            &[Run(K::SelectAll), Run(K::FormatDocument)],
            &[Run(K::InsertSymbol), Run(K::SidebarPackages)],
        ],
    ),
    (
        L::MenuView,
        &[
            &[
                Run(K::ToggleSidebar),
                Run(K::ToggleDrawer),
                Run(K::TogglePreview),
                Assistant,
            ],
            &[
                Run(K::LayoutSplit),
                Run(K::LayoutWrite),
                Run(K::LayoutReview),
            ],
            &[
                Run(K::SwitchTheme),
                Run(K::ToggleInlineMath),
                Run(K::ToggleMinimap),
            ],
        ],
    ),
    (
        L::MenuGo,
        &[
            &[Back, Forward],
            &[Run(K::QuickOpen), Run(K::GoToLine)],
            &[
                Run(K::JumpToPage),
                Run(K::JumpToPreview),
                Run(K::SidebarOutline),
            ],
        ],
    ),
    (
        L::MenuBuild,
        &[
            &[Run(K::Compile), Run(K::StopCompile)],
            &[Run(K::SwitchMainEntry)],
            &[Run(K::DrawerProblems), Run(K::DrawerBuildLog)],
            &[Run(K::Export)],
        ],
    ),
    (
        L::MenuHelp,
        &[&[Run(K::Shortcuts), Run(K::CommandPalette)], &[About]],
    ),
];

fn commands(sections: Sections) -> impl Iterator<Item = (bool, MenuCommand)> {
    sections
        .iter()
        .filter(|group| !group.is_empty())
        .enumerate()
        .flat_map(|(g, group)| {
            group
                .iter()
                .enumerate()
                .map(move |(i, &op)| (g > 0 && i == 0, op))
        })
}

impl MenuCommand {
    fn glyph(self) -> &'static str {
        match self {
            About => "info",
            Back => "back",
            Forward => "forward",
            Assistant => "assistant",
            Run(k) => match k {
                K::OpenFolder => "folder-open",
                K::OpenFile => "document",
                K::NewFile => "new-file",
                K::Save => "save",
                K::SaveAs => "save-as",
                K::Export => "export",
                K::Settings => "settings",
                K::FormatDocument => "format",
                K::SelectAll => "select-all",
                K::ToggleInlineMath => "inline-math",
                K::ToggleMinimap => "minimap",
                K::CommandPalette => "search",
                K::ExportPdf => "export",
                K::InsertSymbol => "symbols",
                K::SidebarPackages => "packages",
                K::TogglePreview => "preview-panel",
                K::ToggleSidebar => "left-panel",
                K::ToggleDrawer => "bottom-panel",
                K::LayoutSplit => "layout-split",
                K::LayoutWrite => "layout-write",
                K::LayoutReview => "layout-review",
                K::SwitchTheme => "theme",
                K::QuickOpen => "search",
                K::GoToLine => "line-number",
                K::JumpToPage => "page-number",
                K::JumpToPreview => "locate-current",
                K::SidebarOutline => "outline",
                K::Compile => "play",
                K::StopCompile => "stop",
                K::SwitchMainEntry => "file-typst-main",
                K::DrawerProblems => "problems",
                K::DrawerBuildLog => "build-log",
                K::Shortcuts => "keybindings",
                _ => "command",
            },
        }
    }
    pub(super) fn radio(self) -> bool {
        matches!(self, Run(K::LayoutSplit | K::LayoutWrite | K::LayoutReview))
    }
    pub(super) fn shortcut(self) -> Option<String> {
        let Run(k) = self else { return None };
        if k == K::SelectAll {
            return Some(dialogs::keys("Ctrl+A"));
        }
        dialogs::SHORTCUTS
            .iter()
            .find(|(key, _)| *key == k)
            .map(|(_, keys)| dialogs::keys(keys))
    }
}
impl Workbench {
    fn menu_label(&self, command: MenuCommand) -> String {
        let label = match command {
            About => L::About,
            Back => L::HistoryBack,
            Forward => L::HistoryForward,
            Assistant => L::ToggleAssistant,
            Run(K::NewFile) => L::NewDocument,
            Run(K::JumpToPreview) if self.tr.text(K::JumpToPreview) == K::JumpToPreview.zh_cn() => {
                L::RevealPreview
            }
            Run(K::ToggleSidebar) => L::ToggleLeft,
            Run(K::ToggleDrawer) => L::ToggleBottom,
            Run(K::TogglePreview) => L::ToggleLive,
            Run(K::DrawerBuildLog) => L::BuildLog,
            Run(key @ (K::OpenFile | K::OpenFolder | K::Export | K::SaveAs)) => {
                return format!("{}…", self.t(key));
            }
            Run(k) => return self.t(k),
        };
        self.settings.label(label)
    }
    pub(super) fn install_menus(&self, cx: &mut Cx) {
        if cfg!(target_os = "macos") {
            let app = Menu::new(self.t(K::AppName))
                .items([MenuItem::action(self.t(K::Settings), Run(K::Settings))]);
            let groups = GROUPS.iter().map(|(label, items)| {
                Menu::new(self.settings.label(*label)).items(commands(items).flat_map(
                    |(divider, op)| {
                        divider
                            .then(MenuItem::separator)
                            .into_iter()
                            .chain([MenuItem::action(self.menu_label(op), op)])
                    },
                ))
            });
            cx.set_menus(std::iter::once(app).chain(groups))
        }
    }
    fn available(&self, command: MenuCommand) -> bool {
        match command {
            Back => self.nav.history.adjacent(-1).is_some(),
            Forward => self.nav.history.adjacent(1).is_some(),
            Run(K::StopCompile) => self.compiling(),
            About
            | Assistant
            | Run(
                K::OpenFolder
                | K::OpenFile
                | K::NewFile
                | K::Settings
                | K::SwitchTheme
                | K::Shortcuts
                | K::CommandPalette,
            ) => true,
            Run(
                K::SelectAll
                | K::Save
                | K::SaveAs
                | K::FormatDocument
                | K::GoToLine
                | K::JumpToPreview,
            ) => self.active().is_some(),
            _ => self.session.project.is_some(),
        }
    }
    pub(super) fn menu_command(&mut self, command: &MenuCommand, w: &mut Window, cx: &mut Cx) {
        if self.overlay.modal.is_some() || !self.available(*command) {
            return;
        }
        match *command {
            About => self.show(Modal::About, w, cx),
            Back | Forward => {
                let history = &mut self.nav.history;
                let delta = if *command == Back { -1 } else { 1 };
                if let Some(index) = history.adjacent(delta) {
                    history.cursor = index;
                    let id = history.entries[index];
                    self.select_tab(id, w, cx);
                }
            }
            Assistant => {
                self.assistant.open = !self.assistant.open;
                if self.assistant.open && self.settings.needs_harness_detection() {
                    self.detect_harnesses(false, w, cx);
                }
                if !self.assistant.open {
                    self.finish_resize(w, cx);
                    self.focus_editor(w, cx)
                }
                cx.notify()
            }
            Run(k @ (K::ToggleInlineMath | K::ToggleMinimap)) => {
                self.toggle_editor_option(k, w, cx)
            }
            Run(K::SelectAll) => {
                if let Some(editor) = self.editor() {
                    editor.update(cx, |view, cx| view.select_all(w, cx));
                }
            }
            Run(k) => self.command(k, w, cx),
        }
    }
    fn menu_button(&self, label: L, items: Sections, cx: &mut Cx) -> Stateful<Div> {
        self.action(
            ("title-menu", label as usize),
            self.settings.label(label),
            false,
            cx,
            move |s, w, cx| {
                let rows = commands(items)
                    .map(|(divider, op)| s.command_row(op, s.menu_label(op), cx).divider(divider));
                s.open_menu(toolbar_menu(w, rows), w, cx)
            },
        )
        .h(px(26.))
        .px(px(6.))
        .text_size(px(12.))
        .tab_index(0)
        .focus_visible({
            let blue = self.ui().accent_brand;
            move |d| d.border_2().border_color(rgb(blue)).px(px(4.))
        })
        .debug_selector(move || format!("title-menu-{}", label as usize))
    }
    fn checked(&self, op: MenuCommand, cx: &App) -> bool {
        match op {
            Assistant => self.assistant.open,
            Run(K::ToggleSidebar) => {
                self.layout.preset == LayoutPreset::Split
                    && self.session.sidebar.read(cx).model().placement().visible
            }
            Run(K::ToggleDrawer) => self.drawer_visible(),
            Run(K::TogglePreview) => self.preview_shown(),
            Run(K::LayoutSplit) => self.layout.preset == LayoutPreset::Split,
            Run(K::LayoutWrite) => self.layout.preset == LayoutPreset::Write,
            Run(K::LayoutReview) => self.layout.preset == LayoutPreset::Review,
            Run(k @ (K::DrawerProblems | K::DrawerBuildLog)) => self.drawer_tab_active(k),
            _ => false,
        }
    }
    fn command_row(&self, op: MenuCommand, label: String, cx: &App) -> MenuRow {
        MenuRow::new(label, Some(op.glyph()), Command::Title(op))
            .enabled(self.available(op))
            .checked(self.checked(op, cx))
    }
    fn more_menus(&mut self, folded_project: bool, w: &mut Window, cx: &mut Cx) {
        let mut rows = Vec::new();
        if folded_project {
            rows.extend(self.project_rows(cx));
            rows.push(self.command_row(Run(K::ExportPdf), self.t(K::ExportPdf), cx));
            rows.push(self.mode_row(cx));
        }
        for &(label, items) in GROUPS {
            for (i, (divider, op)) in commands(items).enumerate() {
                let text = format!("{}  /  {}", self.settings.label(label), self.menu_label(op));
                rows.push(
                    self.command_row(op, text, cx)
                        .divider(divider || (i == 0 && !rows.is_empty())),
                );
            }
        }
        self.open_menu(toolbar_menu(w, rows), w, cx);
    }

    pub(super) fn preview_shown(&self) -> bool {
        match self.layout.preset {
            LayoutPreset::Review => true,
            LayoutPreset::Write => self.layout.temporary,
            LayoutPreset::Split => {
                self.layout.preview_visible
                    && (self.layout.grid.fits_pair() || self.layout.temporary)
            }
        }
    }

    pub(super) fn title(&self, width: f32, cx: &mut Cx) -> impl IntoElement + use<> {
        let bar = TitleBar::new()
            .h(px(METRICS.title_bar_height))
            .bg(rgb(self.ui().bg_window))
            .border_b_0()
            .on_close_window(cx.listener(|s, _, w, cx| {
                if s.can_close(w, cx) {
                    w.remove_window()
                }
            }));
        let tools = MainToolbar {
            shell: cx.entity(),
            width,
        };
        if width < MINIMAL_WIDTH + NATIVE_RESERVE {
            col()
                .child(bar)
                .child(row().h(px(40.)).pl(px(12.)).child(tools))
                .into_any_element()
        } else {
            bar.child(tools).into_any_element()
        }
    }

    fn compiling(&self) -> bool {
        self.session.project.as_ref().is_some_and(|p| {
            let status = p.compiler.status();
            status.running.is_some() || status.pending.is_some()
        })
    }
    pub(super) fn stop_compile(&mut self, cx: &mut Cx) {
        if !self.compiling() {
            return;
        }
        let Some(p) = self.session.project.as_mut() else {
            return;
        };
        if let Err(e) = p.compiler.cancel() {
            self.session.drawer.compiler_failure(p.wanted, &e);
            self.notify_error(K::CompileFailed, e, cx);
            return;
        }
        p.deferred = true;
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| v.set_compile_deferred(true, cx));
        }
        cx.notify()
    }
    fn build_button(&self, running: bool, cx: &mut Cx) -> Stateful<Div> {
        let key = if running { K::StopCompile } else { K::Compile };
        let palette = self.theme.mode().surfaces();
        let duration = self
            .session
            .project
            .as_ref()
            .and_then(|p| p.latest.as_ref())
            .map_or_else(|| "—".into(), |b| format!("{:.0} ms", b.compile_ms));
        let tip = format!(
            "{} · {} · {}",
            self.toolbar_tip(Run(key)),
            self.settings.mode_label(),
            duration
        );
        self.toolbar_button("build-action", tip, cx, move |s, w, cx| {
            s.command(key, w, cx)
        })
        .child(icon(
            Run(key).glyph(),
            14.,
            if running {
                palette.crimson
            } else {
                palette.emerald
            },
        ))
    }

    fn toolbar_tip(&self, op: MenuCommand) -> String {
        let mut label = self.menu_label(op);
        if let Some(keys) = op.shortcut() {
            label.push_str(" · ");
            label.push_str(&keys);
        }
        label
    }

    fn toolbar_button(
        &self,
        id: &'static str,
        tip: String,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let blue = self.theme.mode().surfaces().blue;
        self.action(id, "", false, cx, run)
            .debug_selector(move || id.into())
            .icon_hint(tip)
            .tab_index(0)
            .size(px(BUTTON))
            .rounded(px(TAB_RADIUS))
            .p_0()
            .focus_visible(move |d| d.border_2().border_color(rgb(blue)))
    }

    fn project_rows(&self, cx: &App) -> Vec<MenuRow> {
        let mut rows = self
            .settings
            .recent
            .iter()
            .map(|p| {
                MenuRow::new(
                    p.display().to_string(),
                    Some("folder"),
                    Command::Recent(p.clone()),
                )
            })
            .collect::<Vec<_>>();
        rows.extend([
            self.command_row(Run(K::OpenFolder), self.t(K::OpenFolder), cx)
                .divider(true),
            self.command_row(Run(K::OpenFile), self.t(K::OpenFile), cx),
        ]);
        rows
    }

    fn switch_project(&mut self, w: &mut Window, cx: &mut Cx) {
        self.open_menu(toolbar_menu(w, self.project_rows(cx)), w, cx)
    }

    fn mode_row(&self, cx: &App) -> MenuRow {
        self.command_row(
            Run(K::Settings),
            format!("{} · {}…", self.settings.mode_label(), self.t(K::Settings)),
            cx,
        )
    }

    fn target_menu(&mut self, folded_mode: bool, w: &mut Window, cx: &mut Cx) {
        let Some(project) = &self.session.project else {
            return;
        };
        let root = project.root();
        let current = root.join(project.main());
        let mut rows = vec![
            MenuRow::new(
                project.main().display().to_string(),
                Some("file-typst"),
                Command::MainEntry(root.to_owned(), current.clone()),
            )
            .checked(true),
        ];
        // Use the explorer's immutable directory snapshots. The searchable switcher
        // handles large inventories without constructing an unbounded menu.
        let mut seen = std::collections::HashSet::from([&current]);
        for path in project
            .dependencies
            .iter()
            .map(|(path, _)| path)
            .chain(project.tree.files())
            .filter(|p| p.starts_with(root) && project::is_typ(p) && seen.insert(*p))
            .take(24)
        {
            rows.push(MenuRow::new(
                path.strip_prefix(root)
                    .unwrap_or(path)
                    .display()
                    .to_string(),
                Some("file-typst"),
                Command::MainEntry(root.to_owned(), path.clone()),
            ));
        }
        rows.push(
            self.command_row(Run(K::SwitchMainEntry), self.t(K::SwitchMainEntry), cx)
                .divider(true),
        );
        if folded_mode {
            rows.push(self.mode_row(cx));
        }
        self.open_menu(toolbar_menu(w, rows), w, cx);
    }

    fn target_button(
        &self,
        project: &Project,
        plan: ToolbarPlan,
        state: status_bar::CompileState,
        w: &Window,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        use status_bar::CompileState;
        let palette = self.theme.mode().surfaces();
        let dot = match state {
            CompileState::Busy => Some(palette.emerald),
            CompileState::Failure => Some(palette.crimson),
            _ => None,
        };
        let label = name(project.main());
        let text =
            plan.target > BUTTON && surface::advance(w, ".typ", 12.) <= px(plan.target - 48.);
        let tip = format!(
            "{} · {}",
            self.t(K::SwitchMainEntry),
            project.root().join(project.main()).display()
        );
        self.toolbar_button("title-target", tip, cx, move |s, w, cx| {
            s.target_menu(plan.mode == 0., w, cx)
        })
        .w(px(if text { plan.target } else { BUTTON }))
        .gap(px(4.))
        .child(
            div()
                .relative()
                .flex_shrink_0()
                .size(px(16.))
                .child(icon("file-typst", 16., palette.neutral))
                .when_some(dot, |d, color| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(0.5))
                            .right(px(0.5))
                            .debug_selector(|| "target-status".into())
                            .size(px(5.))
                            .rounded(px(2.5))
                            .bg(rgb(color)),
                    )
                }),
        )
        .when(text, |d| {
            d.px(px(6.))
                .text_size(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .child(label),
                )
                .child(icon("chevron-down", 12., palette.neutral).flex_shrink_0())
        })
    }

    fn layout_control(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        if width == BUTTON {
            let current = match self.layout.preset {
                LayoutPreset::Split => K::LayoutSplit,
                LayoutPreset::Write => K::LayoutWrite,
                LayoutPreset::Review => K::LayoutReview,
            };
            return row().child(
                self.toolbar_button("title-layout", self.t(current), cx, |s, w, cx| {
                    let rows = LAYOUTS.map(|key| s.command_row(Run(key), s.t(key), cx));
                    s.open_menu(toolbar_menu(w, rows), w, cx);
                })
                .child(icon(Run(current).glyph(), 16., ui.text_secondary)),
            );
        }
        let text = width == 152.;
        row()
            .debug_selector(|| "title-layout".into())
            .flex_shrink_0()
            .h(px(28.))
            .w(px(width))
            .rounded(px(SEGMENT_TRACK_RADIUS))
            .p(px(SEGMENT_TRACK_PADDING))
            .gap(px(2.))
            .bg(rgb(ui.bg_sidebar))
            .children(LAYOUTS.map(|key| {
                let op = Run(key);
                let active = self.checked(op, cx);
                let label = match key {
                    K::LayoutWrite if self.settings.english => "Write".into(),
                    K::LayoutWrite => "写作".into(),
                    _ => self.t(key),
                };
                self.panel_toggle(
                    ("toolbar-layout", key as usize),
                    active,
                    ui.bg_sidebar,
                    cx,
                    move |s, w, cx| s.command(key, w, cx),
                )
                .debug_selector(move || format!("title-{key:?}"))
                .icon_hint(self.toolbar_tip(op))
                .tab_index(0)
                .h(px(24.))
                .w(px(if text { 48. } else { 24. }))
                .p_0()
                .rounded(px(TAB_RADIUS))
                .text_size(px(12.))
                .focus_visible(move |d| d.border_2().border_color(rgb(ui.accent_brand)))
                .when(active, |d| {
                    d.font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(ui.text_primary))
                })
                .map(|d| {
                    if text {
                        d.child(label)
                    } else {
                        d.when(active, |d| d.border_1().border_color(rgb(ui.border_strong)))
                            .child(icon(
                                op.glyph(),
                                16.,
                                if active {
                                    ui.text_primary
                                } else {
                                    ui.text_secondary
                                },
                            ))
                    }
                })
            }))
    }

    fn utility_controls(&self, folded: bool, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let palette = self.theme.mode().surfaces();
        let group = row().flex_shrink_0().gap(px(6.)).child(
            self.toolbar_button(
                "search-everywhere",
                self.toolbar_tip(Run(K::CommandPalette)),
                cx,
                |s, w, cx| s.command(K::CommandPalette, w, cx),
            )
            .child(icon("search", 16., palette.neutral)),
        );
        if folded {
            return group.child(
                self.toolbar_button(
                    "title-more",
                    self.settings.label(L::MoreMenus),
                    cx,
                    |s, w, cx| {
                        let mut rows = LAYOUTS.map(|k| s.command_row(Run(k), s.t(k), cx)).to_vec();
                        rows.extend(PANELS.into_iter().enumerate().map(|(i, op)| {
                            s.command_row(op, s.menu_label(op), cx).divider(i == 0)
                        }));
                        s.open_menu(toolbar_menu(w, rows), w, cx);
                    },
                )
                .child(icon("more-horizontal", 16., palette.neutral)),
            );
        }
        group.child(row().gap(px(2.)).children(PANELS.map(|op| {
            let glyph = op.glyph();
            let enabled = self.available(op);
            let active = enabled && self.checked(op, cx);
            let signal = if op != Assistant || !active {
                None
            } else if self.assistant.chat.waiting() {
                Some(palette.amber)
            } else if self.assistant.chat.running() && !self.assistant.chat.cancelling() {
                Some(palette.emerald)
            } else {
                None
            };
            self.tool_toggle(
                glyph,
                active,
                ui.bg_window,
                cx,
                enabled.then_some(move |s: &mut Self, w: &mut Window, cx: &mut Cx| {
                    s.menu_command(&op, w, cx)
                }),
            )
            .debug_selector(move || format!("title-toggle-{glyph}"))
            .icon_hint(self.toolbar_tip(op))
            .size(px(BUTTON))
            .p_0()
            .rounded(px(TAB_RADIUS))
            .child(icon(
                glyph,
                16.,
                if !enabled {
                    ui.text_muted
                } else if op == Assistant && signal.is_none() {
                    palette.violet
                } else {
                    palette.neutral
                },
            ))
            .when_some(signal, |d, color| {
                d.relative().child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(1.))
                        .size(px(8.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(palette.active_bg(ui.bg_window)))
                        .bg(rgb(color)),
                )
            })
        })))
    }

    fn workspace_title(&self, width: f32, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let measured = GROUPS
            .iter()
            .map(|(label, _)| {
                f32::from(surface::advance(w, &self.settings.label(*label), 12.)) + 12.
            })
            .sum::<f32>();
        let plan = ToolbarPlan::fit(width, NATIVE_RESERVE, measured);
        let mut left = row().flex_shrink_0().gap(px(10.));
        if !plan.minimal {
            left = left.child(
                div()
                    .debug_selector(|| "title-brand-mark".into())
                    .flex_shrink_0()
                    .child(assets::BrandMark(22.)),
            );
        }
        if plan.menus > BUTTON && !cfg!(target_os = "macos") {
            left = left.child(
                row()
                    .debug_selector(|| "title-menu-strip".into())
                    .w(px(plan.menus))
                    .flex_shrink_0()
                    .justify_between()
                    .children(
                        GROUPS
                            .iter()
                            .map(|&(label, items)| self.menu_button(label, items, cx)),
                    ),
            );
        } else if !cfg!(target_os = "macos") || plan.project == 0. {
            left = left.child(
                self.toolbar_button(
                    "more-menus",
                    self.settings.label(L::MoreMenus),
                    cx,
                    move |s, w, cx| {
                        s.more_menus(plan.project == 0. && s.session.project.is_some(), w, cx)
                    },
                )
                .child(icon("more-horizontal", 16., ui.text_secondary)),
            );
        }
        let Some(project) = self.session.project.as_ref() else {
            return left;
        };
        if plan.project > 0. {
            let project_name = name(project.root());
            left = left.child(
                self.toolbar_button(
                    "switch-project",
                    project.root().display().to_string(),
                    cx,
                    Self::switch_project,
                )
                .w(px(plan.project))
                .px(px(6.))
                .gap(px(4.))
                .text_size(px(13.))
                .child(
                    welcome::project_badge(&project_name, true, self.theme, w)
                        .mr(px(2.))
                        .debug_selector(|| "title-project-badge".into()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_middle()
                        .child(project_name),
                )
                .child(icon("chevron-down", 12., ui.text_muted).flex_shrink_0()),
            );
        }
        let (_, state) = self.compile_badge(project);
        let running = matches!(state, status_bar::CompileState::Busy);
        let mut right = row().flex_shrink_0().gap(px(4.));
        if !plan.minimal {
            right = right.child(self.target_button(project, plan, state, w, cx));
            if plan.mode > 0. {
                let label = self.settings.mode_label();
                let full = surface::advance(w, &label, 12.) <= px(plan.mode - 24.);
                right = right.child(
                    self.toolbar_button("title-compile-mode", label.clone(), cx, |s, w, cx| {
                        s.open_menu(toolbar_menu(w, [s.mode_row(cx)]), w, cx);
                    })
                    .ml(px(2.))
                    .w(px(plan.mode))
                    .text_size(px(12.))
                    .gap(px(4.))
                    .map(|d| {
                        if full {
                            d.child(label)
                                .child(icon("chevron-down", 12., ui.text_secondary))
                        } else {
                            d.child(icon("compiler", 16., ui.text_secondary))
                        }
                    }),
                );
            }
        }
        right = right.child(self.build_button(running, cx));
        if !plan.minimal {
            right = right.child(
                self.toolbar_button(
                    "title-export",
                    self.toolbar_tip(Run(K::ExportPdf)),
                    cx,
                    |s, w, cx| s.command(K::ExportPdf, w, cx),
                )
                .child(icon("export", 16., ui.text_secondary)),
            );
            if plan.layout > 0. {
                right = right.child(self.layout_control(plan.layout, cx).ml(px(8.)));
            }
            right = right.child(self.utility_controls(plan.layout == 0., cx).ml(px(8.)));
        }
        row()
            .w_full()
            .min_w_0()
            .h_full()
            .line_height(px(18.))
            .pr(px(8.))
            .child(left)
            .child(
                spacer()
                    .h_full()
                    .debug_selector(|| "title-drag-space".into()),
            )
            .child(right)
    }
}

const BUTTON: f32 = 26.;
const MINIMAL_WIDTH: f32 = 104.;
const NATIVE_RESERVE: f32 = if cfg!(target_os = "macos") { 80. } else { 144. };
const LAYOUTS: [K; 3] = [K::LayoutSplit, K::LayoutWrite, K::LayoutReview];
const PANELS: [MenuCommand; 4] = [
    Run(K::ToggleSidebar),
    Run(K::ToggleDrawer),
    Run(K::TogglePreview),
    Assistant,
];

fn toolbar_menu(w: &Window, rows: impl IntoIterator<Item = MenuRow>) -> ContextMenu {
    ContextMenu::new(
        point(w.mouse_position().x, px(METRICS.title_bar_height)),
        rows,
    )
}

#[derive(IntoElement)]
struct MainToolbar {
    shell: Entity<Workbench>,
    width: f32,
}
impl RenderOnce for MainToolbar {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        self.shell
            .update(cx, |s, cx| s.workspace_title(self.width, w, cx))
    }
}

// All widths are logical pixels. Reserve a drag strip and both native edges
// before laying out the two fixed groups. Only the strip takes surplus space.
#[derive(Clone, Copy, Debug)]
struct ToolbarPlan {
    menus: f32,
    project: f32,
    target: f32,
    mode: f32,
    layout: f32,
    minimal: bool,
}
impl ToolbarPlan {
    fn fit(width: f32, native: f32, measured: f32) -> Self {
        for (breakpoint, menu_budget, project, target, mode, layout) in [
            (1320., 280., 164., 140., 78., 152.),
            (1100., 248., 128., 110., BUTTON, 80.),
            (720., BUTTON, 80., 80., BUTTON, BUTTON),
        ] {
            if width < breakpoint {
                continue;
            }
            let menus = if measured > menu_budget {
                BUTTON
            } else {
                menu_budget
            };
            let need = 54.
                + menus
                + project
                + 32.
                + target
                + mode
                + 78.
                + layout
                + 12.
                + 142.
                + 8.
                + native;
            if need <= width {
                return Self {
                    menus,
                    project,
                    target,
                    mode,
                    layout,
                    minimal: false,
                };
            }
        }
        Self {
            menus: BUTTON,
            project: 0.,
            target: BUTTON,
            mode: 0.,
            layout: 0.,
            minimal: width < 266. + native,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, History, TabId, commands};
    #[test]
    fn toolbar_breakpoints_preserve_complete_groups_and_a_drag_strip() {
        for (width, expected) in [
            (1320., (164., 140., 78., 152.)),
            (1319., (128., 110., 26., 80.)),
            (1100., (128., 110., 26., 80.)),
            (1099., (80., 80., 26., 26.)),
            (720., (80., 80., 26., 26.)),
            (719., (0., 26., 0., 0.)),
            (410., (0., 26., 0., 0.)),
        ] {
            let plan = super::ToolbarPlan::fit(width, 144., 238.);
            assert_eq!(
                (plan.project, plan.target, plan.mode, plan.layout),
                expected
            );
            assert!(!plan.minimal);
        }
        assert!(super::ToolbarPlan::fit(409., 144., 0.).minimal);
        assert_eq!(super::ToolbarPlan::fit(1440., 144., 400.).menus, 26.);
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn toolbar_scales_without_colliding_with_native_controls() {
        use super::super::tests::{WORKFLOW, project_window};
        use gpui::{px, size};
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        for (light, english) in [(false, false), (true, false), (false, true), (true, true)] {
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.english = english;
                    s.settings.light = light;
                    s.tr = s.settings.bundle();
                    s.theme = s.settings.theme();
                    cx.notify();
                })
            });
            for scale in [1., 1.25, 1.5, 2.] {
                v.simulate_scale_factor_change(scale);
                for width in [1440., 1180., 900., 680.] {
                    v.simulate_resize(size(px(width), px(760.)));
                    v.run_until_parked();
                    let plan = super::ToolbarPlan::fit(width, super::NATIVE_RESERVE, 0.);
                    let drag = v.debug_bounds("title-drag-space").expect("drag region");
                    assert!(drag.size.width >= px(31.5), "{width} {scale} {drag:?}");
                    let brand = v.debug_bounds("title-brand-mark").expect("brand");
                    if !cfg!(target_os = "macos") {
                        let strip = v
                            .debug_bounds("title-menu-strip")
                            .or_else(|| v.debug_bounds("more-menus"))
                            .expect("menu access");
                        assert!((strip.left() - brand.right() - px(10.)).abs() <= px(1.));
                        assert!(strip.right() <= drag.left());
                        if let Some(project) = v.debug_bounds("switch-project") {
                            assert!((project.left() - strip.right() - px(10.)).abs() <= px(1.));
                        }
                    }
                    let mut last = drag.right();
                    for (id, expected) in [
                        ("title-target", plan.target),
                        ("title-compile-mode", plan.mode),
                        ("build-action", 26.),
                        ("title-export", 26.),
                        ("title-layout", plan.layout),
                        ("search-everywhere", 26.),
                        (
                            "title-toggle-left-panel",
                            if width >= 720. { 26. } else { 0. },
                        ),
                        (
                            "title-toggle-bottom-panel",
                            if width >= 720. { 26. } else { 0. },
                        ),
                        (
                            "title-toggle-preview-panel",
                            if width >= 720. { 26. } else { 0. },
                        ),
                        (
                            "title-toggle-assistant",
                            if width >= 720. { 26. } else { 0. },
                        ),
                        ("title-more", if width < 720. { 26. } else { 0. }),
                    ] {
                        let bounds = v.debug_bounds(id);
                        if expected == 0. {
                            assert!(bounds.is_none(), "{id}");
                            continue;
                        }
                        let bounds = bounds.expect(id);
                        assert!(
                            bounds.left() >= last && bounds.right() <= px(width - 8.),
                            "{width} {id} {bounds:?} after {last:?}"
                        );
                        assert!(
                            (bounds.size.width - px(expected)).abs() <= px(1.),
                            "{width} {scale} {id} {bounds:?}"
                        );
                        assert!(
                            (bounds.center().y - px(20.)).abs() <= px(0.5),
                            "{width} {scale} {id} {bounds:?}"
                        );
                        last = bounds.right();
                    }
                    if let Some(native) = v.debug_bounds("window-controls") {
                        assert!(native.left() >= last + px(7.5));
                    }
                    if plan.project > 0. {
                        let badge = v.debug_bounds("title-project-badge").expect("badge");
                        let switch = v.debug_bounds("switch-project").expect("project");
                        assert!(switch.right() <= drag.left() && badge.left() >= switch.left());
                        assert_eq!(badge.size, size(px(20.), px(20.)));
                        assert!((switch.size.width - px(plan.project)).abs() <= px(1.));
                    }
                }
            }
        }
        let target = v.debug_bounds("title-target").expect("target");
        v.simulate_click(target.center(), Default::default());
        v.run_until_parked();
        assert!(v.debug_bounds("menu-checked-0").is_some());
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        let search = v.debug_bounds("search-everywhere").expect("search");
        v.simulate_click(search.center(), Default::default());
        v.run_until_parked();
        v.update(|_, cx| {
            assert!(matches!(
                shell.read(cx).overlay.modal,
                Some(super::Modal::Palette)
            ))
        });
        app.quit();
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn build_slot_stops_and_restarts_without_reflow() {
        use super::super::tests::{WORKFLOW, project_window};
        use gpui::{px, size};
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("A");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.session
                    .project
                    .as_ref()
                    .expect("project")
                    .compiler
                    .set_debounce(Some(std::time::Duration::from_secs(2)));
                s.editor()
                    .expect("editor")
                    .update(cx, |e, cx| assert!(e.insert_text(Some(0..1), "B", w, cx)));
            })
        });
        v.run_until_parked();
        let slot = v.debug_bounds("build-action").expect("stop");
        assert_eq!(slot.size, size(px(26.), px(26.)));
        assert_eq!(
            v.debug_bounds("target-status").expect("busy").size,
            size(px(5.), px(5.))
        );
        for deferred in [true, false] {
            v.simulate_click(slot.center(), Default::default());
            v.run_until_parked();
            assert_eq!(v.debug_bounds("build-action"), Some(slot));
            v.update(|_, cx| {
                assert_eq!(
                    shell
                        .read(cx)
                        .session
                        .project
                        .as_ref()
                        .expect("project")
                        .deferred,
                    deferred
                )
            });
        }
        app.quit();
    }

    #[test]
    fn menu_sections_and_icons_match_native_and_compact_order() {
        for ((_, groups), (len, starts)) in GROUPS.iter().zip([
            (7, &[3, 5, 6][..]),
            (4, &[2]),
            (10, &[4, 7]),
            (7, &[2, 4]),
            (6, &[2, 3, 5]),
            (3, &[2]),
        ]) {
            let rows = commands(groups).collect::<Vec<_>>();
            assert_eq!(rows.len(), len);
            assert_eq!(
                rows.iter()
                    .enumerate()
                    .filter_map(|(i, (divider, _))| divider.then_some(i))
                    .collect::<Vec<_>>(),
                starts
            );
            assert!(rows.iter().all(|(_, op)| !op.glyph().is_empty()));
        }
        use gpui::AssetSource;
        let (help, groups) = GROUPS.last().expect("Help menu");
        assert_eq!(*help, super::L::MenuHelp);
        assert_eq!(commands(groups).last(), Some((true, super::About)));
        assert_eq!(super::About.glyph(), "info");
        assert!(
            super::assets::Assets
                .load("icons/info.svg")
                .expect("info icon")
                .is_some()
        );
    }
    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn view_menu_measures_its_rows_and_keeps_checks_and_icons_separate() {
        use super::super::{
            surface,
            tests::{WORKFLOW, project_window},
        };
        use gpui::px;
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hi");
        let (label, groups) = GROUPS[2];
        let expected = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let expected = commands(groups)
                    .map(|(_, op)| {
                        let keys = op
                            .shortcut()
                            .map_or(px(0.), |text| px(16.) + surface::advance(w, &text, 12.));
                        surface::advance(w, &s.menu_label(op), 13.) + keys + px(28. + 26. + 20.)
                    })
                    .fold(px(176.), gpui::Pixels::max);
                let rows = commands(groups)
                    .map(|(divider, op)| s.command_row(op, s.menu_label(op), cx).divider(divider));
                s.open_menu(
                    super::ContextMenu::new(gpui::point(px(50.), px(50.)), rows),
                    w,
                    cx,
                );
                expected
            })
        });
        v.run_until_parked();
        let menu = v.debug_bounds("workbench-menu").unwrap();
        assert!(
            (menu.size.width - expected).abs() <= px(1.),
            "menu {:?} expected {expected:?}",
            label as usize
        );
        for selector in [
            "menu-icon-0",
            "menu-icon-1",
            "menu-icon-2",
            "menu-icon-3",
            "menu-icon-4",
            "menu-icon-5",
            "menu-icon-6",
            "menu-icon-7",
            "menu-checked-4",
        ] {
            assert!(v.debug_bounds(selector).is_some(), "{selector}");
        }
        assert!(
            v.debug_bounds("menu-checked-5").is_none()
                && v.debug_bounds("menu-checked-6").is_none()
        );
        assert!(v.debug_bounds("menu-divider-0").is_none());
        for selector in ["menu-divider-4", "menu-divider-7"] {
            assert_eq!(v.debug_bounds(selector).unwrap().size.height, px(1.));
        }
        app.quit();
    }
    #[test]
    fn closing_a_background_tab_does_not_change_the_active_history_position() {
        let mut h = History::default();
        for id in [1, 2, 1, 3, 4] {
            h.visit(TabId::Media(id))
        }
        h.cursor = 3;
        h.remove(TabId::Media(2));
        assert_eq!(h.current(), Some(TabId::Media(3)));
        assert_eq!(h.adjacent(1), Some(2));
        h.remove(TabId::Media(3));
        assert_eq!(h.current(), Some(TabId::Media(1)));
    }
    #[test]
    fn history_truncates_forward_branch_and_removes_closed_attachments() {
        let mut h = History::default();
        for id in [1, 2, 3] {
            h.visit(TabId::Media(id))
        }
        h.cursor = h.adjacent(-1).unwrap();
        h.visit(TabId::Media(2));
        assert!(h.adjacent(1).is_some());
        h.visit(TabId::Media(4));
        h.remove(TabId::Media(2));
        assert_eq!(h.entries, [TabId::Media(1), TabId::Media(4)]);
        assert_eq!(h.cursor, 1);
        assert!(h.adjacent(1).is_none());
    }
}
