//! Native menu commands and tab operations share one floating menu.
//! Commands are typed values, so dispatch never holds a stale view or file path.
use super::*;
use typeditor_sidebar::{
    contracts::RowId,
    panels::{Command as FileCommand, FileKind, FileScope},
};

#[derive(Clone)]
pub(super) enum Command {
    Editor(EntityId, K),
    File(RowId, FileCommand),
    Recent(PathBuf),
    Scope(FileScope),
    LocateCurrent,
    CollapseFiles,
    Create(PathBuf, bool),
    CopyPath(PathBuf),
    Title(title::MenuCommand),
    Tab(TabId, K),
    Harness(settings::HarnessChoice),
    Attach(FileId, PathBuf),
    PinSelection(motion::SelectionKey),
    Toolbar(surface::RunAction),
}

#[derive(Clone)]
pub(super) struct MenuRow {
    label: String,
    description: Option<String>,
    glyph: Option<&'static str>,
    command: Command,
    enabled: bool,
    divider: bool,
    checked: bool,
}

impl MenuRow {
    pub fn new(label: String, glyph: Option<&'static str>, command: Command) -> Self {
        Self {
            label,
            description: None,
            glyph,
            command,
            enabled: true,
            divider: false,
            checked: false,
        }
    }
    pub fn description(mut self, description: Option<String>) -> Self {
        self.description = description;
        self
    }
    pub fn enabled(mut self, yes: bool) -> Self {
        self.enabled = yes;
        self
    }
    pub fn divider(mut self, yes: bool) -> Self {
        self.divider = yes;
        self
    }

    pub fn checked(mut self, value: bool) -> Self {
        self.checked = value;
        self
    }

    pub fn frame(id: impl Into<ElementId>, theme: Theme, active: bool) -> Stateful<Div> {
        let hover = theme.mode().surfaces().toolbar_hover_rgba;
        row()
            .id(id)
            .h(px(24.))
            .flex_shrink_0()
            .rounded(px(ROW_RADIUS))
            .px_2()
            .gap_2()
            .when(active, |d| d.bg(rgb(theme.selected_bg())))
            .hover(move |d| d.bg(rgba(hover)))
    }

    fn render(
        &self,
        i: usize,
        active: bool,
        interactive: bool,
        has_icons: bool,
        theme: Theme,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        if matches!(
            self.command,
            Command::Harness(settings::HarnessChoice::Heading)
        ) {
            return row()
                .id(("group", i))
                .debug_selector(move || format!("menu-heading-{i}"))
                .px(px(10.))
                .pt(px(6.))
                .pb(px(4.))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .text_color(rgb(theme.ui().text_secondary))
                .child(
                    div()
                        .debug_selector(move || format!("menu-heading-label-{i}"))
                        .child(self.label.clone()),
                );
        }
        Self::frame(("menu-row", i), theme, active)
            .px(px(10.))
            .debug_selector(move || format!("menu-row-{i}"))
            .role(Role::MenuItem)
            .aria_label(self.label.clone())
            .when_some(self.description.clone(), |d, description| {
                d.h(px(42.))
                    .tooltip(move |w, cx| Tooltip::new(description.clone()).build(w, cx))
            })
            .when(!self.enabled, |d| d.opacity(0.45))
            .when(self.enabled && interactive, |d| {
                let command = self.command.clone();
                d.cursor_pointer().on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.finish_menu(Some(command.clone()), w, cx);
                }))
            })
            .when(has_icons, |d| {
                d.child(
                    div()
                        .size(px(16.))
                        .flex_shrink_0()
                        .when_some(self.glyph, |d, g| {
                            d.child(chrome::icon(g, 16., theme.icon_fg()))
                        }),
                )
            })
            .child(
                col()
                    .flex_1()
                    .child(
                        div()
                            .debug_selector(move || format!("menu-option-label-{i}"))
                            .truncate()
                            .child(self.label.clone()),
                    )
                    .when_some(self.description.clone(), |d, text| {
                        d.child(
                            div()
                                .debug_selector(move || format!("menu-description-{i}"))
                                .truncate()
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(rgb(theme.ui().text_secondary))
                                .child(text),
                        )
                    }),
            )
            .when(self.checked, |d| {
                d.child(chrome::icon("check", 16., theme.link()))
            })
    }
}

pub(super) struct ContextMenu {
    anchor: Point<Pixels>,
    corner: Anchor,
    items: Vec<MenuRow>,
    selected: Option<usize>,
    scroll: ScrollHandle,
}
impl ContextMenu {
    pub fn new(anchor: Point<Pixels>, items: impl IntoIterator<Item = MenuRow>) -> Self {
        Self {
            anchor,
            corner: Anchor::TopLeft,
            items: items.into_iter().collect(),
            selected: None,
            scroll: ScrollHandle::new(),
        }
    }
    pub fn above(mut self) -> Self {
        self.corner = Anchor::BottomLeft;
        self
    }
    fn step(&mut self, down: bool) {
        let n = self.items.len();
        let mut index = self
            .selected
            .unwrap_or(if down { n.saturating_sub(1) } else { 0 });
        for _ in 0..n {
            index = (index + if down { 1 } else { n - 1 }) % n;
            if self.items[index].enabled {
                self.selected = Some(index);
                self.scroll.scroll_to_item(index);
                break;
            }
        }
    }
    pub fn render(
        &self,
        focus: Option<&FocusHandle>,
        motion: motion::Track,
        theme: Theme,
        w: &Window,
        cx: &mut Cx,
    ) -> Deferred {
        let has_icons = self.items.iter().any(|item| item.glyph.is_some());
        let body = col()
            .id("menu-body")
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(self.items.iter().enumerate().map(|(i, item)| {
                col()
                    .flex_shrink_0()
                    .when(item.divider, |d| {
                        d.child(
                            div()
                                .my(px(4.))
                                .h(px(1.))
                                .bg(rgb(theme.mode().surfaces().popup_border)),
                        )
                    })
                    .child(item.render(
                        i,
                        self.selected == Some(i),
                        focus.is_some(),
                        has_icons,
                        theme,
                        cx,
                    ))
            }));
        let card = surface::popover(
            theme,
            motion,
            if self.corner == Anchor::BottomLeft {
                surface::PopoverOrigin::Bottom
            } else {
                surface::PopoverOrigin::Top
            },
        )
        .id("workbench-menu")
        .when_some(focus, |d, focus| d.track_focus(focus))
        .debug_selector(|| "workbench-menu".into())
        .occlude()
        .w(px(
            if self.items.iter().any(|item| item.description.is_some()) {
                368.
            } else {
                252.
            },
        ))
        .max_w(w.viewport_size().width - px(12.))
        .max_h(w.viewport_size().height - px(12.))
        .p(px(6.))
        .when(focus.is_some(), |d| {
            d.on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss_menu(w, cx)))
        })
        .child(body);
        deferred(
            anchored()
                .anchor(self.corner)
                .position(self.anchor)
                .snap_to_window_with_margin(px(6.))
                .child(surface::interactive(card, focus.is_some())),
        )
        .with_priority(3)
    }
}

pub(super) struct ActiveMenu {
    menu: ContextMenu,
    focus: FocusHandle,
    restore: Option<WeakFocusHandle>,
}
impl ActiveMenu {
    pub fn render(&self, theme: Theme, motion: motion::Track, w: &Window, cx: &mut Cx) -> Deferred {
        self.menu.render(Some(&self.focus), motion, theme, w, cx)
    }
}

impl Workbench {
    pub(super) fn scope_menu(
        &mut self,
        at: Point<Pixels>,
        scope: FileScope,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let items = [
            (FileScope::MainDag, K::ScopeMainDag),
            (FileScope::ProjectFiles, K::ScopeProjectFiles),
        ]
        .map(|(next, key)| {
            MenuRow::new(self.t(key), None, Command::Scope(next)).checked(scope == next)
        });
        let mut actions = Vec::from(items);
        actions.push(
            MenuRow::new(
                self.t(K::LocateCurrentFile),
                Some("locate-current"),
                Command::LocateCurrent,
            )
            .divider(true),
        );
        actions.push(MenuRow::new(
            self.t(K::CollapseAll),
            Some("collapse-all"),
            Command::CollapseFiles,
        ));
        self.open_menu(ContextMenu::new(at, actions), w, cx);
    }
    pub(super) fn open_menu(&mut self, menu: ContextMenu, w: &mut Window, cx: &mut Cx) {
        let scope = menu
            .items
            .first()
            .is_some_and(|item| matches!(item.command, Command::Scope(_)));
        self.session
            .sidebar
            .update(cx, |side, cx| side.show_scope_menu(scope, cx));
        let restore = match self.overlay.menu.take() {
            Some(previous) if previous.focus.is_focused(w) => previous.restore,
            _ => w.focused(cx).map(|f| f.downgrade()),
        };
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        self.motion.exiting_menu = None;
        self.overlay.menu = Some(ActiveMenu {
            menu,
            focus,
            restore,
        });
        cx.notify();
    }
    pub(super) fn dismiss_menu(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(active) = self.overlay.menu.take() else {
            return;
        };
        self.session
            .sidebar
            .update(cx, |side, cx| side.show_scope_menu(false, cx));
        self.motion.exiting_menu = Some(active.menu);
        // Outside clicks can already have focused another control. Never
        // steal focus back or revive a detached editor from an inactive tab.
        if active.focus.is_focused(w) {
            let target = active
                .restore
                .and_then(|weak| weak.upgrade())
                .filter(|f| f.is_rendered(w));
            w.focus(target.as_ref().unwrap_or(&self.focus), cx);
        }
        cx.notify();
    }
    fn finish_menu(&mut self, action: Option<Command>, w: &mut Window, cx: &mut Cx) {
        self.dismiss_menu(w, cx);
        match action {
            Some(Command::File(id, cmd)) => self
                .session
                .sidebar
                .update(cx, |s, cx| s.file_command(id, cmd, w, cx)),
            Some(Command::CopyPath(path)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()))
            }
            Some(Command::Recent(path)) => self.open(path, w, cx),
            Some(Command::Scope(scope)) => self.change_scope(scope, cx),
            Some(Command::LocateCurrent) => self.locate_current(w, cx),
            Some(Command::CollapseFiles) => self
                .session
                .sidebar
                .update(cx, |s, cx| s.update_model(cx, |m| m.collapse_files())),
            Some(Command::Create(dir, folder)) => self.new_item(dir, folder, w, cx),
            Some(Command::Editor(id, key)) => self.editor_action(id, key, w, cx),
            Some(Command::Title(op)) => self.menu_command(&op, w, cx),
            Some(Command::Harness(choice)) => self.select_harness(choice, w, cx),
            Some(Command::Attach(id, path)) => self.attach_file(id, path, w, cx),
            Some(Command::Toolbar(run)) => run(self, w, cx),
            Some(Command::PinSelection(key)) => {
                if self.selection_key(cx) == Some(key) {
                    self.add_to_chat(w, cx)
                }
            }
            Some(Command::Tab(id, key)) => self.tab_action(id, key, w, cx),
            None => {}
        }
    }
    pub(super) fn menu_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
        let Some(active) = self.overlay.menu.as_mut() else {
            return false;
        };
        if !active.focus.is_focused(w) && !self.focus.is_rendered(w) {
            return false;
        }
        let menu = &mut active.menu;
        match key {
            "up" | "down" => {
                menu.step(key == "down");
                cx.notify();
            }
            "enter" => {
                let command = menu.selected.map(|i| menu.items[i].command.clone());
                self.finish_menu(command, w, cx);
            }
            "escape" => self.finish_menu(None, w, cx),
            _ => {}
        }
        true
    }
}

impl Workbench {
    pub(super) fn editor_menu(
        &mut self,
        editor: &Editor,
        e: &EditorContextMenuRequested,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let row =
            |key, icon| MenuRow::new(self.t(key), icon, Command::Editor(editor.entity_id(), key));
        let items = [
            row(K::Cut, None).enabled(e.has_selection),
            row(K::Copy, Some("copy")).enabled(e.has_selection),
            row(K::Paste, None).enabled(e.can_paste),
            row(K::SelectAll, None),
            row(K::FormatDocument, Some("editor")).divider(true),
            row(K::JumpToPreview, Some("preview")).enabled(e.has_cursor_jump),
            row(K::ToggleInlineMath, Some("inline-math"))
                .divider(true)
                .checked(e.inline_math),
            row(K::ToggleMinimap, Some("minimap")).checked(e.minimap),
        ];
        self.open_menu(ContextMenu::new(e.position, items), w, cx)
    }
    fn editor_action(&mut self, id: EntityId, key: K, w: &mut Window, cx: &mut Cx) {
        let Some(editor) = self.editor().filter(|e| e.entity_id() == id) else {
            return;
        };
        if matches!(key, K::ToggleInlineMath | K::ToggleMinimap) {
            self.toggle_editor_option(key, w, cx);
            return;
        }
        editor.update(cx, |v, cx| match key {
            K::Copy => v.copy(cx),
            K::Cut => v.cut(w, cx),
            K::Paste => v.paste(w, cx),
            K::SelectAll => v.select_all(w, cx),
            K::JumpToPreview => v.request_jump_to_preview(cx),
            K::FormatDocument => {
                v.format_document(w, cx);
            }
            _ => {}
        });
    }
    fn creation_rows(&self, dir: &Path, divider: bool) -> [MenuRow; 2] {
        [
            (K::NewFile, "new-file", false),
            (K::NewFolder, "new-folder", true),
        ]
        .map(|(key, icon, folder)| {
            MenuRow::new(
                self.t(key),
                Some(icon),
                Command::Create(dir.to_owned(), folder),
            )
            .divider(divider && !folder)
        })
    }

    pub(super) fn create_menu(&mut self, position: Point<Pixels>, w: &mut Window, cx: &mut Cx) {
        if let Some(tree) = self.explorer() {
            let rows = self.creation_rows(&tree.root, false);
            self.open_menu(ContextMenu::new(position, rows), w, cx);
        }
    }

    pub(super) fn file_menu(
        &mut self,
        position: Point<Pixels>,
        id: RowId,
        kind: FileKind,
        path: &Path,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let folder = kind == FileKind::Folder;
        let dir = if folder {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let row = |key, glyph, cmd| MenuRow::new(self.t(key), Some(glyph), cmd);
        let file = |key, glyph, cmd| row(key, glyph, Command::File(id, cmd));
        let mut items = vec![if folder {
            file(K::ToggleFolder, "expand-selected", FileCommand::Enter)
        } else {
            file(K::Open, "external", FileCommand::Enter)
        }];
        if kind == FileKind::Typst {
            items.push(file(K::SetMainEntry, "pin", FileCommand::SetMain));
        }
        items.extend(self.creation_rows(dir, true));
        items.extend([
            row(K::CopyPath, "copy", Command::CopyPath(path.to_owned())).divider(true),
            file(K::CopyRelativePath, "copy", FileCommand::Copy),
            file(K::RevealInFileManager, "external", FileCommand::Reveal),
            file(K::CollapseAll, "collapse-all", FileCommand::CollapseAll).divider(true),
        ]);
        self.open_menu(ContextMenu::new(position, items), w, cx)
    }
}
