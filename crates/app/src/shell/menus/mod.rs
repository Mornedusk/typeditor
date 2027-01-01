//! Native menu commands and tab operations share one floating menu.
//! Commands are typed values, so dispatch never holds a stale view or file path.
use super::*;
use typeditor_editor::contracts::EditorSelection;
use typeditor_sidebar::{
    contracts::RowId,
    panels::{Command as FileCommand, FileKind, FileScope},
};

mod widget;

pub(in crate::shell) use widget::{ActiveMenu, ContextMenu, MenuRow};

#[derive(Clone)]
pub(super) enum Command {
    Editor(EntityId, EditorSelection, EditorAction),
    MainEntry(PathBuf, PathBuf),
    Welcome(K),
    File(RowId, FileCommand),
    Recent(PathBuf),
    Scope(FileScope),
    LocateCurrent,
    CollapseFiles,
    Create(PathBuf, bool),
    CopyPath(PathBuf),
    Category(settings::Label, Vec<MenuRow>),
    Title(title::MenuCommand),
    Tab(TabId, K),
    Harness(settings::HarnessChoice),
    Attach(FileId, PathBuf),
    PinSelection(motion::SelectionKey),
    Toolbar(surface::RunAction),
}

impl Command {
    fn disabled_reason(&self, shell: &Workbench) -> K {
        match self {
            Self::Title(title::MenuCommand::Run(K::StopCompile)) => K::WaitingForBuild,
            Self::Title(title::MenuCommand::Run(_))
                if shell.session.project.is_none() || shell.active().is_none() =>
            {
                K::OpenFile
            }
            Self::Editor(_, _, EditorAction::Preview) => K::WaitingForLayout,
            _ => K::Disabled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorAction {
    Context,
    Cut,
    Copy,
    Paste,
    Definition,
    References,
    Preview,
    Rename,
    Format,
    Chat,
}

impl EditorAction {
    const GROUPS: [&'static [Self]; 5] = [
        &[Self::Context],
        &[Self::Cut, Self::Copy, Self::Paste],
        &[Self::Definition, Self::References, Self::Preview],
        &[Self::Rename, Self::Format],
        &[Self::Chat],
    ];

    fn row(
        self,
        s: &Workbench,
        editor: EntityId,
        selection: EditorSelection,
        event: &EditorContextMenuRequested,
    ) -> MenuRow {
        let localized = |zh: &str, en: &str| {
            if s.settings.english {
                en.to_owned()
            } else {
                zh.to_owned()
            }
        };
        let (label, icon, keys) = match self {
            Self::Context => (
                localized("显示快速修复", "Show Context Actions"),
                "lightbulb",
                "Alt+Enter",
            ),
            Self::Cut => (s.t(K::Cut), "cut", "Ctrl+X"),
            Self::Copy => (s.t(K::Copy), "copy", "Ctrl+C"),
            Self::Paste => (s.t(K::Paste), "paste", "Ctrl+V"),
            Self::Definition => (localized("转到定义", "Go to Definition"), "external", "F12"),
            Self::References => (
                localized("查找引用", "Find References"),
                "link",
                "Shift+F12",
            ),
            Self::Preview => (
                localized("跳转到预览", "Jump to Preview"),
                "locate-current",
                "F4",
            ),
            Self::Rename => (localized("重命名符号", "Rename Symbol"), "write", "F2"),
            Self::Format => (s.t(K::FormatDocument), "format", "Alt+Shift+F"),
            Self::Chat => (s.t(K::AddToChat), "agent", "Ctrl+L"),
        };
        let reason = match self {
            Self::Cut | Self::Copy if !event.has_selection => {
                Some(localized("请先选择文本", "Select text first"))
            }
            Self::Paste if !event.can_paste => {
                Some(localized("剪贴板中没有可粘贴的文本", "No text to paste"))
            }
            Self::Preview if !event.has_cursor_jump => Some(s.t(K::WaitingForLayout)),
            Self::Format | Self::Cut | Self::Paste | Self::Rename | Self::Context
                if s.session.closing.is_some() =>
            {
                Some(localized("文档正在关闭", "Document is closing"))
            }
            _ => None,
        };
        MenuRow::new(label, Some(icon), Command::Editor(editor, selection, self))
            .shortcut(keys)
            .enabled(reason.is_none())
            .disabled_hint(reason)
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
            Some(Command::Editor(id, selection, action)) => {
                self.editor_action(id, selection, action, w, cx)
            }
            Some(Command::Welcome(key)) => self.home_action(key, w, cx),
            Some(Command::MainEntry(root, path)) => {
                if self
                    .session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.root() == root && root.join(p.main()) != path)
                {
                    self.intent(AppIntent::SetMainEntry(path), w, cx);
                }
            }
            Some(Command::Category(..)) => unreachable!("categories open in place"),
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

    pub(super) fn editor_menu(
        &mut self,
        editor: &Editor,
        e: &EditorContextMenuRequested,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let selection = editor.read(cx).selection();
        let items = EditorAction::GROUPS.into_iter().flat_map(|group| {
            group.iter().enumerate().map(|(i, action)| {
                action
                    .row(self, editor.entity_id(), selection, e)
                    .divider(i == 0)
            })
        });
        let menu = ContextMenu::new(e.position, items).select_first_enabled();
        self.open_menu(menu, w, cx)
    }

    fn editor_action(
        &mut self,
        id: EntityId,
        selection: EditorSelection,
        action: EditorAction,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(editor) = self
            .editor()
            .filter(|e| e.entity_id() == id && e.read(cx).selection() == selection)
        else {
            return;
        };
        if self.session.closing.is_some() || editor.read(cx).is_composing(cx) {
            return;
        }
        // EditorView owns the live LSP binding and its unavailable-service notice.
        match action {
            EditorAction::Chat => self.add_to_chat(w, cx),
            EditorAction::Context => editor.update(cx, |v, cx| v.trigger_code_actions(w, cx)),
            EditorAction::Copy => editor.update(cx, |v, cx| v.copy(cx)),
            EditorAction::Cut => editor.update(cx, |v, cx| v.cut(w, cx)),
            EditorAction::Paste => editor.update(cx, |v, cx| v.paste(w, cx)),
            EditorAction::Definition => editor.update(cx, |v, cx| v.goto_definition(w, cx)),
            EditorAction::References => editor.update(cx, |v, cx| v.find_references(w, cx)),
            EditorAction::Preview => editor.update(cx, |v, cx| v.request_jump_to_preview(cx)),
            EditorAction::Rename => editor.update(cx, |v, cx| v.start_rename(w, cx)),
            EditorAction::Format => editor.update(cx, |v, cx| {
                v.format_document(w, cx);
            }),
        }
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
