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
    Assistant,
}
use MenuCommand::{Assistant, Run};

const GROUPS: &[(L, &[MenuCommand])] = &[
    (
        L::MenuFile,
        &[
            Run(K::OpenFolder),
            Run(K::OpenFile),
            Run(K::NewFile),
            Run(K::Save),
            Run(K::SaveAs),
            Run(K::Export),
            Run(K::Settings),
        ],
    ),
    (
        L::MenuEdit,
        &[
            Run(K::FormatDocument),
            Run(K::InsertSymbol),
            Run(K::SidebarPackages),
        ],
    ),
    (
        L::MenuView,
        &[
            Run(K::ToggleSidebar),
            Run(K::ToggleDrawer),
            Run(K::TogglePreview),
            Assistant,
            Run(K::LayoutSplit),
            Run(K::LayoutWrite),
            Run(K::LayoutReview),
            Run(K::SwitchTheme),
        ],
    ),
    (
        L::MenuGo,
        &[
            Run(K::QuickOpen),
            Run(K::GoToLine),
            Run(K::JumpToPage),
            Run(K::JumpToPreview),
            Run(K::SidebarOutline),
        ],
    ),
    (
        L::MenuBuild,
        &[
            Run(K::Compile),
            Run(K::StopCompile),
            Run(K::SwitchMainEntry),
            Run(K::DrawerProblems),
            Run(K::DrawerBuildLog),
            Run(K::Export),
        ],
    ),
    (L::MenuHelp, &[Run(K::Shortcuts), Run(K::CommandPalette)]),
];
impl Workbench {
    fn menu_label(&self, command: MenuCommand) -> String {
        let label = match command {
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
                Menu::new(self.settings.label(*label)).items(
                    items
                        .iter()
                        .map(|&command| MenuItem::action(self.menu_label(command), command)),
                )
            });
            cx.set_menus(std::iter::once(app).chain(groups))
        }
    }
    fn available(&self, command: MenuCommand) -> bool {
        match command {
            Run(K::StopCompile) => self.compiling(),
            Assistant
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
            Assistant => {
                self.assistant.open = !self.assistant.open;
                if self.assistant.open {
                    self.sync_implicit(w, cx)
                }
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
    fn menu_button(&self, label: L, items: &'static [MenuCommand], cx: &mut Cx) -> Stateful<Div> {
        self.action(
            ("title-menu", label as usize),
            self.settings.label(label),
            false,
            cx,
            move |s, w, cx| {
                let rows = items.iter().map(|&op| s.command_row(op, s.menu_label(op)));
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
        .px(px(5.))
        .text_size(px(13.))
        .debug_selector(move || format!("title-menu-{}", label as usize))
    }
    fn command_row(&self, op: MenuCommand, label: String) -> MenuRow {
        let glyph = match op {
            Run(K::OpenFolder) => Some("folder-open"),
            Run(K::OpenFile) => Some("document"),
            Run(K::NewFile) => Some("new-file"),
            Run(K::Settings) => Some("settings"),
            Run(K::Export) => Some("export"),
            Run(K::Compile) => Some("play"),
            Run(K::StopCompile) => Some("stop"),
            Run(K::DrawerProblems) => Some("problems"),
            Run(K::DrawerBuildLog) => Some("build-log"),
            Run(K::TogglePreview) => Some("preview-panel"),
            Run(K::ToggleSidebar) => Some("left-panel"),
            Run(K::ToggleDrawer) => Some("bottom-panel"),
            Assistant => Some("assistant"),
            _ => None,
        };
        MenuRow::new(label, glyph, Command::Title(op)).enabled(self.available(op))
    }
    fn more_menus(&mut self, w: &mut Window, cx: &mut Cx) {
        let mut rows = Vec::new();
        for &(label, items) in &GROUPS[1..] {
            for (i, &op) in items.iter().enumerate() {
                let text = format!("{}  /  {}", self.settings.label(label), self.menu_label(op));
                rows.push(
                    self.command_row(op, text)
                        .divider(i == 0 && !rows.is_empty()),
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
        let ui = self.ui();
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
            } else {
                if width > 720. {
                    bar = bar.child(self.menu_button(L::MenuFile, GROUPS[0].1, cx));
                }
                bar = bar.child(
                    self.action("more-menus", "", false, cx, Self::more_menus)
                        .child(icon("more-horizontal", 16., ui.text_secondary)),
                );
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
        let ui = self.ui();
        let (key, glyph, color, shortcut) = if self.compiling() {
            (K::StopCompile, "stop", ui.diagnostic_error, "Shift+F5")
        } else {
            (
                K::Compile,
                "play",
                ui.diagnostic_success,
                "F5 / Ctrl+Shift+B / Ctrl+Enter",
            )
        };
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
            dialogs::keys(shortcut)
        );
        let label = self.t(key);
        self.action("build-action", "", false, cx, move |s, w, cx| {
            s.command(key, w, cx)
        })
        .debug_selector(|| "build-action".into())
        .aria_label(label.clone())
        .w(px(if compact { 26. } else { 68. }))
        .h(px(26.))
        .px_0()
        .rounded(px(typeditor_theme::contracts::TAB_RADIUS))
        .gap(px(4.))
        .child(icon(glyph, 14., color))
        .when(!compact, |d| d.child(label))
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
                self.command_row(Run(K::OpenFolder), self.t(K::OpenFolder))
                    .divider(true),
                self.command_row(Run(K::OpenFile), self.t(K::OpenFile)),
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
                    .ml(px(6.))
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
        let mut center = row().gap(px(2.)).mx(px(8.)).flex_shrink_0();
        if width >= 840. {
            for (delta, glyph, key) in [
                (-1, "back", L::HistoryBack),
                (1, "forward", L::HistoryForward),
            ] {
                let tip = self.settings.label(key);
                let index = self.nav.history.adjacent(delta);
                let button = row()
                    .id(glyph)
                    .justify_center()
                    .size(px(24.))
                    .rounded(px(4.))
                    .aria_label(tip.clone())
                    .child(icon(glyph, 16., ui.text_secondary));
                center = center.child(if let Some(i) = index {
                    button
                        .cursor_pointer()
                        .role(Role::Button)
                        .hover(move |d| d.bg(rgb(ui.bg_elevated)))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(id) = s.nav.history.entries.get(i).copied() {
                                s.nav.history.cursor = i;
                                s.select_tab(id, w, cx)
                            }
                        }))
                        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                } else {
                    button.opacity(0.45)
                });
            }
        }
        let full = width >= 740.;
        let hint = self.t(K::SearchWorkspaceHint);
        center = center.child(
            row()
                .id("title-search")
                .role(Role::Button)
                .tab_index(0)
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(|s, _, w, cx| s.command(K::CommandPalette, w, cx)))
                .aria_label(hint.clone())
                .debug_selector(|| "title-search".into())
                .when(width >= 840., |d| d.ml(px(6.)))
                .w(px(if full {
                    (width - 1050.).clamp(240., 340.)
                } else {
                    26.
                }))
                .h(px(26.))
                .px(px(if full { 8. } else { 0. }))
                .gap(px(6.))
                .rounded(px(6.))
                .bg(rgb(ui.bg_elevated))
                .border_1()
                .border_color(rgb(ui.border_strong))
                .hover(move |d| d.border_color(rgb(ui.text_muted)))
                .child(icon("search", 13., ui.text_muted))
                .when(full, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .child(hint.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .px(px(4.))
                            .rounded(px(4.))
                            .bg(rgb(ui.bg_window))
                            .child(dialogs::keys("Ctrl+K")),
                    )
                })
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
        );
        let left = bar.w_auto().flex_1().min_w_auto();
        let mut bar = row()
            .flex_1()
            .min_w_auto()
            .justify_end()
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
        let side = self.session.sidebar.read(cx).model().placement();
        for (op, glyph, active) in [
            (
                Run(K::ToggleSidebar),
                "left-panel",
                self.layout.preset == LayoutPreset::Split && side.visible,
            ),
            (
                Run(K::ToggleDrawer),
                "bottom-panel",
                self.session.drawer.open && self.layout.preset != LayoutPreset::Write,
            ),
            (Run(K::TogglePreview), "preview-panel", self.preview_shown()),
            (Assistant, "assistant", self.assistant.open),
        ] {
            let tip = self.menu_label(op);
            let enabled = self.available(op);
            let active = enabled && active;
            bar = bar.child(
                self.action(glyph, "", active, cx, move |s, w, cx| {
                    s.menu_command(&op, w, cx)
                })
                .aria_label(tip.clone())
                .aria_toggled(active.into())
                .size(px(26.))
                .px_0()
                .when(!enabled, |d| d.opacity(0.45).cursor_default())
                .child(icon(
                    glyph,
                    16.,
                    if active {
                        ui.text_primary
                    } else {
                        ui.text_secondary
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
            .child(center)
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::{History, TabId};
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
