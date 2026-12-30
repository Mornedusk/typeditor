//! Shared menu commands for the native macOS menu and inline desktop menus.
use super::*;
use chrome::icon;
use menus::{Command, ContextMenu, MenuRow};
use settings::Label as L;
use typeditor_theme::contracts::IconRole;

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
            &[Run(K::FormatDocument)],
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
            &[Run(K::SwitchTheme)],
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

pub(super) fn bottom_indicator(blue: u32) -> Div {
    div()
        .absolute()
        .bottom(px(1.))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(div().w(px(14.)).h(px(2.)).rounded(px(1.)).bg(rgb(blue)))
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
    pub(super) fn role(self) -> IconRole {
        match self {
            Assistant => IconRole::Violet,
            Run(K::Export) => IconRole::Azure,
            Run(K::Compile) => IconRole::Emerald,
            Run(K::StopCompile) => IconRole::Crimson,
            Run(K::SidebarPackages | K::OpenFolder) => IconRole::Sand,
            Run(K::SwitchMainEntry) => IconRole::Teal,
            _ => IconRole::Neutral,
        }
    }
    pub(super) fn radio(self) -> bool {
        matches!(self, Run(K::LayoutSplit | K::LayoutWrite | K::LayoutReview))
    }
    pub(super) fn shortcut(self) -> Option<String> {
        let Run(k) = self else { return None };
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
            Run(K::Save | K::SaveAs | K::FormatDocument | K::GoToLine | K::JumpToPreview) => {
                self.active().is_some()
            }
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
                s.open_menu(
                    ContextMenu::new(
                        point(w.mouse_position().x, px(METRICS.title_bar_height)),
                        rows,
                    ),
                    w,
                    cx,
                )
            },
        )
        .h(px(26.))
        .px(px(6.))
        .text_size(px(13.))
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
    fn more_menus(&mut self, file_visible: bool, w: &mut Window, cx: &mut Cx) {
        let mut rows = Vec::new();
        for &(label, items) in GROUPS.iter().skip(usize::from(file_visible)) {
            for (i, (divider, op)) in commands(items).enumerate() {
                let text = format!("{}  /  {}", self.settings.label(label), self.menu_label(op));
                rows.push(
                    self.command_row(op, text, cx)
                        .divider(divider || (i == 0 && !rows.is_empty())),
                );
            }
        }
        self.open_menu(
            ContextMenu::new(
                point(w.mouse_position().x, px(METRICS.title_bar_height)),
                rows,
            ),
            w,
            cx,
        );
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

    pub(super) fn title(&self, width: f32, cx: &mut Cx) -> TitleBar {
        let mut bar = row()
            .w_full()
            .min_w_0()
            .gap(px(2.))
            .pr(px(6.))
            .child(assets::BrandMark(22.));
        if !cfg!(target_os = "macos") {
            if width >= 1100. {
                for &(label, items) in GROUPS {
                    bar = bar.child(self.menu_button(label, items, cx))
                }
            } else if width > 720. {
                bar = bar
                    .child(self.menu_button(L::MenuFile, GROUPS[0].1, cx))
                    .child(
                        self.action(
                            "more-menus",
                            self.settings.label(L::MoreMenus),
                            false,
                            cx,
                            |s, w, cx| s.more_menus(true, w, cx),
                        )
                        .h(px(26.))
                        .px(px(6.))
                        .text_size(px(13.)),
                    );
            } else {
                bar = bar.child(self.icon_button(
                    "more-menus",
                    "more-horizontal",
                    self.settings.label(L::MoreMenus),
                    false,
                    cx,
                    |s, w, cx| s.more_menus(false, w, cx),
                ));
            }
        }
        if let Some(project) = &self.session.project {
            bar = self.workspace_title(bar, name(project.root()), width, cx);
        }
        TitleBar::new()
            .h(px(METRICS.title_bar_height))
            .on_close_window(cx.listener(|s, _, w, cx| {
                if s.can_close(w, cx) {
                    w.remove_window()
                }
            }))
            .child(bar)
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
    fn build_button(&self, compact: bool, cx: &mut Cx) -> Stateful<Div> {
        let key = if self.compiling() {
            K::StopCompile
        } else {
            K::Compile
        };
        let op = Run(key);
        let glyph = op.glyph();
        let color = self.theme.mode().surfaces().icon(op.role());
        let duration = self
            .session
            .project
            .as_ref()
            .and_then(|p| p.latest.as_ref())
            .map_or_else(|| "—".into(), |b| format!("{:.0} ms", b.compile_ms));
        let tip = format!(
            "{} · {} · {}",
            self.settings.mode_label(),
            duration,
            op.shortcut().unwrap_or_default()
        );
        let label = self.t(key);
        self.action("build-action", "", false, cx, move |s, w, cx| {
            s.command(key, w, cx)
        })
        .debug_selector(|| "build-action".into())
        .aria_label(label.clone())
        .min_w(px(26.))
        .h(px(26.))
        .px(px(if compact { 6. } else { 10. }))
        .rounded(px(typeditor_theme::contracts::TAB_RADIUS))
        .gap(px(4.))
        .child(icon(glyph, 14., color))
        .when(!compact, |d| {
            d.child(div().debug_selector(|| "build-label".into()).child(label))
        })
        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
    }
    fn switch_project(&mut self, w: &mut Window, cx: &mut Cx) {
        let items = self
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
            .chain([
                self.command_row(Run(K::OpenFolder), self.t(K::OpenFolder), cx)
                    .divider(true),
                self.command_row(Run(K::OpenFile), self.t(K::OpenFile), cx),
            ]);
        self.open_menu(
            ContextMenu::new(point(w.mouse_position().x, px(40.)), items),
            w,
            cx,
        )
    }
    fn workspace_title(&self, mut bar: Div, project: String, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        if width >= 1250. {
            let path = self
                .session
                .project
                .as_ref()
                .map(|p| p.root().display().to_string())
                .unwrap_or_default();
            bar = bar.child(
                self.action("switch-project", "", false, cx, Self::switch_project)
                    .debug_selector(|| "switch-project".into())
                    .ml(px(10.))
                    .h(px(26.))
                    .max_w(px(144.))
                    .gap(px(4.))
                    .aria_label(path.clone())
                    .rounded(px(6.))
                    .child(div().min_w_0().truncate().child(project))
                    .child(icon("chevron-down", 12., ui.text_muted).flex_shrink_0())
                    .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx)),
            );
        }
        // The native TitleBar owns drag handling throughout this empty span.
        let left = bar.w_auto().flex_shrink_0();
        let mut bar = row()
            .flex_shrink_0()
            .gap(px(2.))
            .pr(px(6.))
            .child(self.build_button(width < 900., cx))
            .child(
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx(px(6.))
                    .bg(rgb(ui.border_strong)),
            );
        let palette = self.theme.mode().surfaces();
        for op in [
            Run(K::ToggleSidebar),
            Run(K::ToggleDrawer),
            Run(K::TogglePreview),
            Assistant,
        ] {
            let glyph = op.glyph();
            let active = self.checked(op, cx);
            let tip = self.menu_label(op);
            let enabled = self.available(op);
            let active = enabled && active;
            bar = bar.child(
                self.panel_toggle(glyph, active, ui.bg_window, cx, move |s, w, cx| {
                    s.menu_command(&op, w, cx)
                })
                .aria_label(tip.clone())
                .size(px(26.))
                .px_0()
                .when(!enabled, |d| d.opacity(0.45).cursor_default())
                .when(active, |d| d.child(bottom_indicator(palette.blue)))
                .child(icon(
                    glyph,
                    16.,
                    if active && op != Assistant {
                        palette.blue
                    } else {
                        palette.icon(op.role())
                    },
                ))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)),
            );
        }
        row()
            .w_full()
            .min_w_0()
            .text_size(px(13.))
            .child(left)
            .child(
                spacer()
                    .h_full()
                    .debug_selector(|| "title-drag-space".into()),
            )
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, History, TabId, commands};
    #[test]
    fn menu_sections_and_icons_match_native_and_compact_order() {
        for ((_, groups), (len, starts)) in GROUPS.iter().zip([
            (7, &[3, 5, 6][..]),
            (3, &[1]),
            (8, &[4, 7]),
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
                        surface::advance(w, &s.menu_label(op), 13.) + keys + px(24. + 24. + 22.)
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
