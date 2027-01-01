//! Mount one [Sidebar] as the first child of the work area when docked,
//! last when floating (absolute overlay). Use [Sidebar::update_model] for
//! rail clicks, Ctrl+B, selection changes and [SidebarModel::expect_build].
//! Then call [Sidebar::queue_tree], [Sidebar::queue_source] or
//! [Sidebar::queue_outline] to prepare and publish indexes asynchronously.
//! Subscribe to [SidebarEvent] to route navigation and restore editor focus.
mod index;
mod outline;
mod packages;
mod queue;
pub mod search;
mod tree;
pub use tree::{FileScope, TreeData};
mod view;

use crate::contracts::{AppIntent, PanelState, RowId, SidebarTab};
use index::List;
pub use index::{FileKind, Row, RowKind};
use outline::Chapters;
pub use outline::source_outline;
pub use packages::{ImportEdit, PackageCatalog, PackagePaths, PackageRow, plan_import};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};
pub use view::{DraggedWorkspacePath, Sidebar, SidebarEvent, reveal, styled_search_input};

pub const TABS: [SidebarTab; 5] = [
    SidebarTab::Files,
    SidebarTab::Search,
    SidebarTab::Outline,
    SidebarTab::Packages,
    SidebarTab::Symbols,
];

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum InsertionMode {
    Markup,
    Math,
    Code,
}

impl InsertionMode {
    pub fn symbol(self, name: &str) -> String {
        match self {
            Self::Markup => format!("${name}$"),
            Self::Math => name.into(),
            Self::Code => format!("sym.{name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Intent(AppIntent),
    Copy(String),
    Reveal(PathBuf),
    FocusEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
    Preview,
    SetMain,
    Copy,
    Reveal,
    CollapseAll,
    CycleVersion,
    InsertHeading,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub visible: bool,
    pub pinned: bool,
    pub width: f32,
}

impl Placement {
    pub fn occupied_width(self) -> f32 {
        if self.visible && self.pinned {
            self.width
        } else {
            0.
        }
    }
}

pub struct SidebarModel {
    active: SidebarTab,
    placement: Placement,
    wide_visibility: Option<bool>,
    available: f32,
    lists: [LazyLock<List>; TABS.len()],
    root: Option<PathBuf>,
    main: Option<PathBuf>,
    mode: Option<InsertionMode>,
    chapters: Chapters,
    categories: outline::Categories,
    packages: PackageCatalog,
    registry: bool,
    queue: queue::Queues,
    recycler: Option<gpui::BackgroundExecutor>,
}

impl Default for SidebarModel {
    fn default() -> Self {
        Self {
            active: SidebarTab::Files,
            placement: Placement {
                visible: true,
                pinned: true,
                width: typeditor_theme::tokens::METRICS.sidebar_width,
            },
            wide_visibility: None,
            available: f32::INFINITY,
            lists: TABS.map(|tab| {
                let init: fn() -> List = match tab {
                    SidebarTab::Symbols => || {
                        let mut list = List::default();
                        list.replace(index::symbols());
                        list
                    },
                    _ => List::default,
                };
                LazyLock::new(init)
            }),
            root: None,
            main: None,
            mode: None,
            chapters: Chapters::default(),
            categories: outline::Categories::default(),
            packages: PackageCatalog::default(),
            registry: false,
            queue: queue::Queues::default(),
            recycler: None,
        }
    }
}

impl SidebarModel {
    pub const MIN_WIDTH: f32 = 184.;
    fn available_width(&self) -> f32 {
        if self.placement().pinned {
            self.available.max(Self::MIN_WIDTH)
        } else {
            // The floating sidebar is constrained by the window, not dock space.
            f32::INFINITY
        }
    }

    pub fn active(&self) -> SidebarTab {
        self.active
    }
    /// Preferred size and visibility survive transient window constraints.
    pub fn preferred_placement(&self) -> Placement {
        Placement {
            visible: self.wide_visibility.unwrap_or(self.placement.visible),
            ..self.placement
        }
    }
    pub fn placement(&self) -> Placement {
        let mut p = self.placement;
        if self.wide_visibility.is_some() {
            p.pinned = false;
        }
        if p.pinned {
            p.width = p.width.min(self.available);
        }
        p
    }

    /// Remaining width after reserving rail and minimum editor/preview
    /// widths. Temporary narrow overlays leave wide state intact.
    pub fn fit(&mut self, available: f32) {
        self.available = available.max(0.);
        if self.available < Self::MIN_WIDTH {
            if self.wide_visibility.is_none() {
                self.wide_visibility = Some(self.placement.visible);
                self.placement.visible = false;
            }
        } else if let Some(visible) = self.wide_visibility.take() {
            self.placement.visible = visible;
        }
    }
    pub fn resize(&mut self, width: f32) {
        if width.is_finite() {
            self.placement.width = width.clamp(Self::MIN_WIDTH, self.available_width());
        }
    }
    pub fn set_pinned(&mut self, pinned: bool) {
        self.placement.pinned = pinned;
    }
    pub fn toggle(&mut self) {
        self.placement.visible = !self.placement.visible;
    }
    pub fn dismiss_overlay(&mut self) {
        if !self.placement().pinned {
            self.placement.visible = false;
        }
    }
    pub fn show(&mut self, tab: SidebarTab) {
        LazyLock::force(&self.lists[tab as usize]);
        self.active = tab;
        self.placement.visible = true;
    }
    pub fn rail(&mut self, tab: SidebarTab) {
        if self.active == tab {
            self.toggle()
        } else {
            self.show(tab)
        }
    }
    pub fn set_target(&mut self, mode: Option<InsertionMode>) {
        self.mode = mode;
    }
    fn file_root(&mut self, root: &Path) {
        if self.root.as_deref() != Some(root) {
            let list = self.list_mut(SidebarTab::Files);
            let old = std::mem::take(list);
            list.search(old.state.query.clone());
            self.retire(old);
            self.root = Some(root.to_owned());
            self.main = None;
        }
    }
    pub fn collapse_files(&mut self) {
        self.list_mut(SidebarTab::Files).collapse_files();
    }
    pub fn set_main(&mut self, main: Option<PathBuf>) {
        if self.main != main
            && let (Some(root), Some(path)) = (&self.root, &main)
        {
            LazyLock::force_mut(&mut self.lists[SidebarTab::Files as usize])
                .reveal_main(root, path);
        }
        self.main = main;
    }
    pub fn main(&self) -> Option<&Path> {
        self.main.as_deref()
    }
    pub fn collapse_to(&mut self, level: u32) {
        self.list_mut(SidebarTab::Outline).expand_to(level);
    }
    pub fn set_packages(&mut self, catalog: PackageCatalog) {
        self.packages = catalog;
        self.show_registry(self.registry);
    }
    pub fn show_registry(&mut self, registry: bool) {
        self.registry = registry;
        let mut nodes = self.packages.rows(registry);
        let old = self.list(SidebarTab::Packages);
        for node in &mut nodes {
            if let RowKind::Package(pkg) = &mut node.row.kind
                && let Some(RowKind::Package(previous)) = old.get(node.row.id).map(|n| &n.row.kind)
            {
                pkg.retain_choice(previous);
            }
        }
        self.list_mut(SidebarTab::Packages).replace(nodes);
    }
    fn list(&self, tab: SidebarTab) -> &List {
        &self.lists[tab as usize]
    }
    fn list_mut(&mut self, tab: SidebarTab) -> &mut List {
        LazyLock::force_mut(&mut self.lists[tab as usize])
    }
    fn active_list(&self) -> &List {
        self.list(self.active)
    }
    fn active_mut(&mut self) -> &mut List {
        self.list_mut(self.active)
    }
    pub fn state(&self, tab: SidebarTab) -> &PanelState {
        // Reading inactive tab metadata must not initialize a catalog.
        static EMPTY: LazyLock<PanelState> = LazyLock::new(PanelState::default);
        LazyLock::get(&self.lists[tab as usize]).map_or(&EMPTY, |list| &list.state)
    }
    pub fn len(&self) -> usize {
        self.active_list().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn row(&self, index: usize) -> Option<&Row> {
        self.active_list().row(index)
    }
    /// The lazy slice requested by GPUI. No allocation or enumeration of the
    /// off-screen prefix, including after a long scroll or a query change.
    pub fn rows(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = &Row> {
        (range.start..range.end.min(self.len())).filter_map(|i| self.row(i))
    }
    pub fn has_more(&self) -> bool {
        self.active_list().has_more()
    }
    pub fn load_more(&mut self) -> usize {
        self.active_mut().load_more()
    }
    pub fn search(&mut self, query: String) {
        self.active_mut().search(query);
    }
    pub fn select(&mut self, id: RowId) {
        self.active_mut().select(id);
    }
    pub fn toggle_row(&mut self, id: RowId) {
        // Filtered rows are a projection, not the stored folder state. Leave
        // search before toggling the actual folder the user clicked.
        if self.active == SidebarTab::Files
            && !self.active_list().state.query.is_empty()
            && let Some(root) = &self.root
            && let Some(index::Node {
                row:
                    Row {
                        kind:
                            RowKind::File {
                                path,
                                kind: FileKind::Folder,
                                ..
                            },
                        ..
                    },
                ..
            }) = self.active_list().get(id)
        {
            let path = path.clone();
            let list = LazyLock::force_mut(&mut self.lists[SidebarTab::Files as usize]);
            let was_open = list.open(id);
            list.search(String::new());
            list.reveal_main(root, &path);
            list.select(id);
            if was_open != list.open(id) {
                return;
            }
        }
        self.active_mut().toggle(id);
    }
    pub fn record_scroll(&mut self, first: usize, offset_px: f32) {
        self.active_mut().record_scroll(first, offset_px);
    }

    pub fn execute(&mut self, command: Command) -> Option<Action> {
        match command {
            Command::CollapseAll if self.active == SidebarTab::Files => {
                self.collapse_files();
                return None;
            }
            Command::Escape => {
                if self.active_list().state.query.is_empty() {
                    self.dismiss_overlay();
                    return Some(Action::FocusEditor);
                }
                self.search(String::new());
                return None;
            }
            Command::Up | Command::Down | Command::Left | Command::Right => {
                self.active_mut().navigate(command);
                return None;
            }
            Command::InsertHeading if self.mode.is_some() => {
                return Some(Action::Intent(AppIntent::InsertText("= ".into())));
            }
            _ => {}
        }
        let mode = self.mode;
        let id = self.active_list().state.selected?;
        if self.active == SidebarTab::Files && matches!(command, Command::Copy | Command::Reveal) {
            let RowKind::File { path, .. } = &self.active_list().get(id)?.row.kind else {
                return None;
            };
            let relative = path.strip_prefix(self.root.as_ref()?).ok()?;
            return Some(if command == Command::Copy {
                Action::Copy(
                    relative
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                )
            } else {
                Action::Reveal(path.clone())
            });
        }
        let layout_current = !self.chapters.stale;
        let node = self.active_mut().get_mut(id)?;
        let intent = match (&mut node.row.kind, command) {
            (
                RowKind::File {
                    kind: FileKind::Folder,
                    ..
                },
                Command::Enter,
            ) => {
                self.toggle_row(id);
                return None;
            }
            (RowKind::File { path, .. }, Command::Enter) => AppIntent::OpenFile(path.clone()),
            (
                RowKind::File {
                    kind: FileKind::Typst,
                    path,
                    ..
                },
                Command::SetMain,
            ) => AppIntent::SetMainEntry(path.clone()),
            (
                RowKind::Outline {
                    location: Some(loc),
                    position: Some(pos),
                    ..
                },
                Command::Enter,
            ) if layout_current => AppIntent::JumpToOutline {
                source: loc.clone(),
                position: *pos,
            },
            (
                RowKind::Outline {
                    location: Some(loc),
                    ..
                },
                Command::Enter,
            ) => AppIntent::JumpToSource(loc.clone()),
            (
                RowKind::Outline {
                    position: Some(pos),
                    ..
                },
                Command::Preview | Command::Enter,
            ) => AppIntent::JumpToPage(*pos),
            (RowKind::Symbol { glyph }, Command::Copy) => return Some(Action::Copy(glyph.clone())),
            (RowKind::Symbol { glyph }, Command::Enter) => {
                let Some(mode) = mode else {
                    return Some(Action::Copy(glyph.clone()));
                };
                AppIntent::InsertText(mode.symbol(&node.row.title))
            }
            (RowKind::Package(pkg), Command::CycleVersion) => {
                pkg.cycle();
                return None;
            }
            (RowKind::Package(pkg), Command::Copy) => return Some(Action::Copy(pkg.import())),
            (RowKind::Package(pkg), Command::Enter) if mode.is_some() => {
                AppIntent::InsertImport(pkg.import())
            }
            _ => return None,
        };
        if (matches!(intent, AppIntent::JumpToPage(_)) && self.chapters.stale)
            || (matches!(intent, AppIntent::JumpToSource(_)) && !self.chapters.source_current)
        {
            return None;
        }
        match &intent {
            AppIntent::SetMainEntry(path) => self.set_main(Some(path.clone())),
            AppIntent::OpenFile(_)
            | AppIntent::JumpToPage(_)
            | AppIntent::JumpToOutline { .. }
            | AppIntent::JumpToSource(_) => self.dismiss_overlay(),
            _ => {}
        }
        Some(Action::Intent(intent))
    }
}

#[cfg(test)]
mod tests;
