//! Shared menu commands for the native macOS menu and inline desktop menus.
use super::*;
use chrome::icon;
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use settings::Label as L;

use resize::{Axis, ResizableEdge};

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
            Run(K::SwitchMainEntry),
            Run(K::DrawerProblems),
            Run(K::DrawerBuildLog),
            Run(K::DrawerTiming),
            Run(K::Export),
        ],
    ),
    (L::MenuHelp, &[Run(K::Shortcuts), Run(K::CommandPalette)]),
];
impl Workbench {
    pub(super) fn assistant(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let panel = col()
            .debug_selector(|| "assistant-panel".into())
            .size_full()
            .occlude()
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .bg(rgb(ui.bg_sidebar))
            .gap_3()
            .p_3()
            .child(
                row()
                    .gap_2()
                    .child(icon("assistant", 16., ui.accent_fg))
                    .child(self.settings.label(L::Assistant))
                    .child(spacer())
                    .child(
                        self.action("close-assistant", "×", false, cx, |s, w, cx| {
                            s.menu_command(&Assistant, w, cx)
                        })
                        .rounded(px(ROW_RADIUS))
                        .aria_label(self.t(K::Close)),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(ui.text_secondary))
                    .child(self.settings.label(L::AssistantHint)),
            )
            .child(
                col()
                    .flex_1()
                    .child(gpui_component::input::Textarea::new(&self.draft).h_full()),
            )
            .child(row().justify_end().child(self.primary_action(
                "copy-draft",
                self.settings.label(L::CopyDraft),
                "copy",
                cx,
                |s, _, cx| {
                    let text = s.draft.read(cx).value().to_string();
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text))
                    }
                },
            )));
        col()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .py(px(6.))
            .pr(px(6.))
            .child(panel)
            .child(
                ResizableEdge::new("assistant-resize", Axis::X, 260., 620.)
                    .reversed()
                    .reset(340.)
                    .handle(width, cx, |s, value| {
                        s.settings.assistant_width = value;
                        s.width_dirty = true;
                    })
                    .top_0()
                    .left(px(-4.)),
            )
    }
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
            _ => self.project.is_some(),
        }
    }
    pub(super) fn menu_command(&mut self, command: &MenuCommand, w: &mut Window, cx: &mut Cx) {
        if self.modal.is_some() || !self.available(*command) {
            return;
        }
        match *command {
            Assistant => {
                self.assistant_open = !self.assistant_open;
                if !self.assistant_open {
                    self.focus_editor(w, cx)
                }
                cx.notify()
            }
            Run(k) => self.command(k, w, cx),
        }
    }
    fn menu_button(
        &self,
        label: L,
        items: &'static [MenuCommand],
        cx: &Cx,
    ) -> impl IntoElement + use<> {
        let weak = cx.weak_entity();
        let caption = self.settings.label(label);
        Button::new(("title-menu", label as usize))
            .ghost()
            .small()
            .compact()
            .label(caption)
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(entity) = weak.upgrade() else {
                    return menu;
                };
                let shell = entity.read(cx);
                for &op in items {
                    let weak = weak.clone();
                    menu = menu.item(
                        PopupMenuItem::new(shell.menu_label(op))
                            .disabled(!shell.available(op))
                            .on_click(move |_, w, cx| {
                                let _ = weak.update(cx, |s, cx| s.menu_command(&op, w, cx));
                            }),
                    );
                }
                menu
            })
    }

    pub(super) fn preview_shown(&self) -> bool {
        match self.layout {
            LayoutPreset::Review => true,
            LayoutPreset::Write => self.temporary,
            LayoutPreset::Split => {
                self.preview_visible && (self.fit >= METRICS.single_pane_below || self.temporary)
            }
        }
    }

    pub(super) fn title(&self, width: f32, cx: &mut Cx) -> TitleBar {
        let ui = self.ui();
        let mut bar =
            row()
                .w_full()
                .min_w_0()
                .gap(px(2.))
                .pr(px(6.))
                .child(icon("mark", 22., ui.accent_fg));
        if !cfg!(target_os = "macos") {
            if width >= 850. {
                for &(label, items) in GROUPS {
                    bar = bar.child(self.menu_button(label, items, cx))
                }
            } else {
                bar = bar.child(self.menu_button(L::MenuFile, GROUPS[0].1, cx));
                let weak = cx.weak_entity();
                bar = bar.child(
                    Button::new("more-menus")
                        .ghost()
                        .small()
                        .compact()
                        .label("⋯")
                        .dropdown_menu(move |mut menu, _, cx| {
                            let Some(entity) = weak.upgrade() else {
                                return menu;
                            };
                            let shell = entity.read(cx);
                            for &(group, items) in &GROUPS[1..] {
                                for &op in items {
                                    let weak = weak.clone();
                                    let label = format!(
                                        "{}  /  {}",
                                        shell.settings.label(group),
                                        shell.menu_label(op)
                                    );
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .disabled(!shell.available(op))
                                            .on_click(move |_, w, cx| {
                                                let _ = weak
                                                    .update(cx, |s, cx| s.menu_command(&op, w, cx));
                                            }),
                                    );
                                }
                                menu = menu.separator();
                            }
                            menu
                        }),
                );
            }
        }
        let mut center = row().flex_1().min_w_0().justify_center().gap(px(2.));
        if width > 660. {
            for (delta, glyph, key) in [
                (-1, "back", L::HistoryBack),
                (1, "forward", L::HistoryForward),
            ] {
                let tip = self.settings.label(key);
                let enabled = self.history.adjacent(delta).is_some();
                center = center.child(
                    self.action(glyph, "", false, cx, move |s, w, cx| {
                        if let Some(i) = s.history.adjacent(delta) {
                            s.history.cursor = i;
                            s.select_tab(s.history.entries[i], w, cx)
                        }
                    })
                    .size(px(25.))
                    .px_0()
                    .aria_label(tip.clone())
                    .when(!enabled, |d| d.opacity(0.45).cursor_default())
                    .child(icon(glyph, 16., ui.text_secondary))
                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)),
                );
            }
        }
        let project = self
            .project
            .as_ref()
            .map(|p| name(p.root()))
            .or_else(|| self.active_media().map(|m| name(&m.file.path)))
            .unwrap_or_else(|| self.t(K::CommandPalette));
        let tip = format!("{}  {}", self.t(K::CommandPalette), dialogs::keys("Ctrl+K"));
        center = center.child(
            self.action("title-search", "", false, cx, |s, w, cx| {
                s.command(K::CommandPalette, w, cx)
            })
            .aria_label(tip.clone())
            .flex_1()
            .min_w_0()
            .max_w(px(400.))
            .h(px(26.))
            .gap_2()
            .border_1()
            .border_color(rgb(ui.control_border()))
            .bg(rgb(ui.bg_sidebar))
            .child(icon("search", 14., ui.text_muted))
            .child(div().truncate().child(project))
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)),
        );
        bar = bar.child(center);
        let side = self.sidebar.read(cx).model().placement();
        for (op, glyph, active) in [
            (
                Run(K::ToggleSidebar),
                "left-panel",
                self.layout == LayoutPreset::Split && side.visible,
            ),
            (
                Run(K::ToggleDrawer),
                "bottom-panel",
                self.drawer.open && self.layout != LayoutPreset::Write,
            ),
            (Run(K::TogglePreview), "preview-panel", self.preview_shown()),
            (Assistant, "assistant", self.assistant_open),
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
                .size(px(27.))
                .px_0()
                .when(!enabled, |d| d.opacity(0.45).cursor_default())
                .child(icon(
                    glyph,
                    17.,
                    if active {
                        ui.accent_fg
                    } else {
                        ui.text_secondary
                    },
                ))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)),
            );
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
