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

#[derive(Clone, Copy)]
struct Columns {
    icons: bool,
    checks: bool,
}

// Keep the measured and rendered menu columns in logical pixels.
const ROW_PADDING: f32 = 8.;
const COLUMN_GAP: f32 = 8.;
const SHORTCUT_GAP: f32 = 16.;
const ICON_SIZE: f32 = 16.;
const CHECK_SIZE: f32 = 14.;
const LABEL_SIZE: f32 = 13.;
const DETAIL_SIZE: f32 = 12.;

#[derive(Clone)]
pub(super) struct MenuRow {
    label: String,
    description: Option<String>,
    disabled_hint: Option<String>,
    glyph: Option<&'static str>,
    command: Command,
    enabled: bool,
    divider: bool,
    checked: bool,
    shortcut: Option<String>,
}

impl MenuRow {
    pub fn new(label: String, glyph: Option<&'static str>, command: Command) -> Self {
        let shortcut = match &command {
            Command::Title(op) => op.shortcut(),
            _ => None,
        };
        Self {
            shortcut,
            label,
            description: None,
            disabled_hint: None,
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

    fn leading_ink(&self, theme: Theme) -> u32 {
        if self.enabled {
            theme.icon_fg()
        } else {
            theme.ui().text_muted
        }
    }

    fn is_heading(&self) -> bool {
        matches!(
            self.command,
            Command::Harness(settings::HarnessChoice::Heading)
        )
    }

    fn measured_width(&self, w: &Window, columns: Columns) -> Pixels {
        let inset = px(2. * (ROW_INSET + ROW_PADDING));
        if self.is_heading() {
            let mut run = w.text_style().to_run(self.label.len());
            run.font.weight = FontWeight::SEMIBOLD;
            return inset
                + w.text_system()
                    .shape_line(self.label.clone().into(), px(DETAIL_SIZE), &[run], None)
                    .width
                    .ceil();
        }
        // advance shapes the full run with the window font and rounds up.
        let mut text = surface::advance(w, &self.label, LABEL_SIZE);
        if let Some(desc) = &self.description {
            text = text.max(surface::advance(w, desc, DETAIL_SIZE));
        }
        let mut width = text + inset;
        if columns.icons {
            width += px(ICON_SIZE + COLUMN_GAP);
        }
        if columns.checks {
            width += px(CHECK_SIZE + COLUMN_GAP);
        }
        if let Some(keys) = &self.shortcut {
            width += px(SHORTCUT_GAP) + surface::advance(w, keys, DETAIL_SIZE);
        }
        width
    }
    pub fn frame(id: impl Into<ElementId>, theme: Theme, active: bool) -> Stateful<Div> {
        Self::item_frame(id, theme, active, true)
    }

    fn item_frame(
        id: impl Into<ElementId>,
        theme: Theme,
        active: bool,
        enabled: bool,
    ) -> Stateful<Div> {
        let hover = theme.hover_surface(theme.popup_bg());
        row()
            .id(id)
            .h(px(24.))
            .flex_shrink_0()
            .rounded(px(ROW_RADIUS))
            .px_2()
            .gap_2()
            .when(enabled && active, |d| {
                d.bg(rgb(theme.selected_bg()))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(enabled && !active, |d| d.hover(move |d| d.bg(rgb(hover))))
    }

    fn render(
        &self,
        i: usize,
        active: bool,
        interactive: bool,
        columns: Columns,
        theme: Theme,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        if self.is_heading() {
            return row()
                .id(("group", i))
                .debug_selector(move || format!("menu-heading-{i}"))
                .px(px(ROW_PADDING))
                .pt(px(6.))
                .pb(px(4.))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(DETAIL_SIZE))
                .text_color(rgb(theme.ui().text_secondary))
                .child(
                    div()
                        .debug_selector(move || format!("menu-heading-label-{i}"))
                        .child(self.label.clone()),
                );
        }
        let ink = self.leading_ink(theme);
        Self::item_frame(("menu-row", i), theme, active, self.enabled)
            .h(px(26.))
            .px(px(ROW_PADDING))
            .gap(px(COLUMN_GAP))
            .text_size(px(LABEL_SIZE))
            .debug_selector(move || format!("menu-row-{i}"))
            .role(Role::MenuItem)
            .aria_label(self.label.clone())
            .when_some(self.description.clone(), |d, description| {
                d.h(px(42.))
                    .tooltip(move |w, cx| Tooltip::new(description.clone()).build(w, cx))
            })
            .when(!self.enabled, |d| {
                d.text_color(rgb(ink))
                    .when_some(self.disabled_hint.clone(), |d, hint| {
                        d.aria_description(hint.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    })
            })
            .when(self.enabled && interactive, |d| {
                let command = self.command.clone();
                d.cursor_pointer().on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.finish_menu(Some(command.clone()), w, cx);
                }))
            })
            .when(columns.icons, |d| {
                d.child(
                    div()
                        .size(px(ICON_SIZE))
                        .flex_shrink_0()
                        .when_some(self.glyph, |d, g| {
                            d.debug_selector(move || format!("menu-icon-{i}"))
                                .child(chrome::command_icon(g, ICON_SIZE, ink))
                        }),
                )
            })
            .child(
                col()
                    .min_w_0()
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
                                .text_size(px(DETAIL_SIZE))
                                .line_height(px(16.))
                                .text_color(rgb(ink))
                                .child(text),
                        )
                    }),
            )
            .when_some(self.shortcut.clone(), |d, keys| {
                d.child(
                    div()
                        .debug_selector(move || format!("menu-shortcut-{i}"))
                        .ml(px(SHORTCUT_GAP - COLUMN_GAP))
                        .min_w_0()
                        .truncate()
                        .text_size(px(DETAIL_SIZE))
                        .text_color(rgb(ink))
                        .child(keys),
                )
            })
            .when(columns.checks, |d| {
                let radio = matches!(self.command, Command::Title(op) if op.radio());
                d.child(
                    div()
                        .size(px(CHECK_SIZE))
                        .flex_shrink_0()
                        .when(self.checked, |d| {
                            d.debug_selector(move || format!("menu-checked-{i}")).child(
                                chrome::icon(
                                    if radio { "radio" } else { "check" },
                                    CHECK_SIZE,
                                    if self.enabled {
                                        theme.mode().surfaces().blue
                                    } else {
                                        ink
                                    },
                                ),
                            )
                        }),
                )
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
            items: items
                .into_iter()
                .enumerate()
                .map(|(i, mut item)| {
                    item.divider &= i != 0;
                    item
                })
                .collect(),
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
        let columns = Columns {
            icons: self.items.iter().any(|item| item.glyph.is_some()),
            checks: self.items.iter().any(|item| item.checked),
        };
        // Fractional DPI snaps the card, gutters and text edges independently.
        let rounding = if w.scale_factor().fract() != 0. {
            px(8.)
        } else {
            px(0.)
        };
        let width = self
            .items
            .iter()
            .map(|item| item.measured_width(w, columns) + rounding)
            .fold(px(176.), Pixels::max)
            .min((w.viewport_size().width - px(12.)).max(px(0.)));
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
                                .debug_selector(move || format!("menu-divider-{i}"))
                                .mx(px(8.))
                                .my(px(4.))
                                .h(px(1.))
                                .bg(rgb(theme.mode().surfaces().control_border)),
                        )
                    })
                    .child(item.render(
                        i,
                        self.selected == Some(i),
                        focus.is_some(),
                        columns,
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
        .w(width)
        .max_h(w.viewport_size().height - px(12.))
        .p(px(ROW_INSET - 1.)) // popup_frame already contributes a 1 px border.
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
    pub(super) fn open_menu(&mut self, mut menu: ContextMenu, w: &mut Window, cx: &mut Cx) {
        for item in menu
            .items
            .iter_mut()
            .filter(|item| !item.enabled && !item.is_heading())
        {
            let reason = item
                .description
                .clone()
                .unwrap_or_else(|| match item.command {
                    Command::Title(title::MenuCommand::Run(K::StopCompile)) => {
                        self.t(K::WaitingForBuild)
                    }
                    Command::Title(title::MenuCommand::Run(_))
                        if self.session.project.is_none() || self.active().is_none() =>
                    {
                        self.t(K::OpenFile)
                    }
                    Command::Editor(_, K::JumpToPreview) => self.t(K::WaitingForLayout),
                    _ => self.t(K::Disabled),
                });
            item.disabled_hint = Some(if reason == self.t(K::Disabled) {
                reason
            } else {
                format!("{} · {reason}", self.t(K::Disabled))
            });
        }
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
            row(K::Cut, Some("cut")).enabled(e.has_selection),
            row(K::Copy, Some("copy")).enabled(e.has_selection),
            row(K::Paste, Some("paste")).enabled(e.can_paste),
            row(K::SelectAll, Some("select-all")),
            row(K::FormatDocument, Some("format")).divider(true),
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

#[cfg(test)]
#[::core::prelude::v1::test]
fn menu_commands_never_inherit_title_or_file_colors() {
    use title::MenuCommand::{Assistant, Run};
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        for command in [
            Command::Title(Run(K::OpenFolder)),
            Command::Title(Run(K::Export)),
            Command::Title(Assistant),
            Command::Title(Run(K::Compile)),
            Command::Title(Run(K::StopCompile)),
            Command::Title(Run(K::SwitchMainEntry)),
            Command::Recent(PathBuf::from("main.typ")),
        ] {
            let item = MenuRow::new(String::new(), None, command).checked(true);
            assert_eq!(item.leading_ink(theme), theme.ui().text_secondary);
            assert_eq!(
                item.enabled(false).leading_ink(theme),
                theme.ui().text_muted
            );
        }
    }
}
