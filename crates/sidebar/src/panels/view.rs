mod rows;
use super::*;
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{self, Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use std::{ops::Range, time::Duration};
use typeditor_core::contracts::OutlineKind;
use typeditor_theme::contracts::{
    I18nBundle, ISLAND_RADIUS, PANE_PADDING_X, ROW_INSET, ROW_RADIUS, TAB_RADIUS, TextKey as Key,
    ThemeMode, ThemeProvider, Translator, UiColorTokens,
};

use typeditor_theme::tokens::{FOCUS_CLEARANCE, FocusInputFrame, METRICS, Theme, input_frame};
use typeditor_theme::ui::{ControlSize, TextSize, UiButton, UiDisclosure, UiToggle};

const OUTLINE_FILTERS: [(OutlineKind, Key, &str); 5] = [
    (OutlineKind::Heading, Key::OutlineHeadings, "heading"),
    (OutlineKind::Figure, Key::OutlineFigures, "figure"),
    (OutlineKind::Table, Key::OutlineTables, "table"),
    (OutlineKind::Equation, Key::OutlineEquations, "equation"),
    (OutlineKind::Label, Key::OutlineLabels, "tag"),
];

#[derive(Clone)]
pub struct DraggedWorkspacePath {
    pub path: PathBuf,
    pub is_dir: bool,
    pub label: String,
}
struct DragPill(String, ThemeMode);
impl Render for DragPill {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        typeditor_theme::tokens::popup_frame(self.1)
            .px(px(8.))
            .py(px(3.))
            .max_w(px(280.))
            .truncate()
            .text_ellipsis_middle()
            .text_color(rgb(typeditor_theme::tokens::Theme::new(self.1)
                .ui()
                .text_primary))
            .child(self.0.clone())
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum SidebarEvent {
    Intent(AppIntent),
    FocusEditor,
    LayoutChanged,
    ScopeMenu(Point<Pixels>, FileScope),
    Expand(PathBuf),
    Locate,
    CreateMenu(Point<Pixels>),
    FileMenu {
        position: Point<Pixels>,
        id: RowId,
        kind: FileKind,
        path: PathBuf,
    },
}

// Pass each native path as a single argument. Never invoke a shell.
pub fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    use std::process::Command;
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("explorer.exe");
        const CREATE_NO_WINDOW: u32 = 1 << 27;
        cmd.creation_flags(CREATE_NO_WINDOW)
            .arg("/select,")
            .arg(path);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut cmd = Command::new("open");
        cmd.arg("-R").arg(path);
        cmd
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(path.parent().unwrap_or(&path));
        cmd
    };
    cmd.status().map(|_| ())
}

fn labels(tab: SidebarTab) -> (Key, Key) {
    match tab {
        SidebarTab::Files => (Key::SidebarFiles, Key::FilterFiles),
        SidebarTab::Search => (Key::SidebarSearch, Key::SearchInFiles),
        SidebarTab::Outline => (Key::SidebarOutline, Key::SearchOutline),
        SidebarTab::Packages => (Key::SidebarPackages, Key::SearchPackages),
        SidebarTab::Symbols => (Key::SidebarSymbols, Key::SearchSymbols),
    }
}

// GPUI 0.3 snaps a 1px focus border to the nearest device pixel, with
// half-pixel ties rounded down. Count it once in the island's 4px inset.
fn snapped_stroke(scale: f32) -> f32 {
    (typeditor_theme::tokens::METRICS.focus_ring_width * scale - 0.5)
        .ceil()
        .max(1.)
        / scale
}

fn inset_padding(scale: f32) -> f32 {
    PANE_PADDING_X - FOCUS_CLEARANCE - snapped_stroke(scale)
}

pub struct Sidebar {
    pub workspace_search: Entity<search::SearchPanel>,
    pub(super) model: SidebarModel,
    ui: UiColorTokens,
    pub(super) scope: FileScope,
    filter: bool,
    locate: Option<PathBuf>,
    mode: ThemeMode,
    island_frame: fn(ThemeMode, Div) -> AnyElement,
    i18n: I18nBundle,
    focus: FocusHandle,
    scope_open: bool,
    filter_focus: [FocusHandle; OUTLINE_FILTERS.len()],
    inputs: [Entity<InputState>; TABS.len()],
    scroll: [UniformListScrollHandle; TABS.len()],
    paths: PackagePaths,
    package_generation: u64,
    local_loaded: bool,
    refreshing: bool,
    offline: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SidebarEvent> for Sidebar {}
impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Sidebar {
    pub fn new(
        theme: &dyn ThemeProvider,
        i18n: I18nBundle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs = TABS.map(|tab| {
            cx.new(|cx| {
                InputState::new(window, cx).placeholder(i18n.text(labels(tab).1).to_owned())
            })
        });
        let subscriptions = inputs
            .iter()
            .enumerate()
            .filter(|(i, _)| TABS[*i] != SidebarTab::Search)
            .map(|(i, input)| {
                cx.subscribe_in(
                    input,
                    window,
                    move |this, input, event: &InputEvent, _, cx| {
                        if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                            cx.notify();
                        }
                        if matches!(event, InputEvent::Change) {
                            let query = input.read(cx).value().to_string();
                            if this.model.state(TABS[i]).query != query {
                                this.update_model(cx, |m| m.list_mut(TABS[i]).search_ui(query));
                            }
                        }
                    },
                )
            })
            .collect();
        Self {
            workspace_search: cx.new(|cx| {
                search::SearchPanel::new(
                    inputs[SidebarTab::Search as usize].clone(),
                    theme.mode(),
                    i18n.clone(),
                    window,
                    cx,
                )
            }),
            model: SidebarModel {
                recycler: Some(cx.background_executor().clone()),
                ..SidebarModel::default()
            },
            ui: *theme.ui(),
            scope: FileScope::default(),
            filter: false,
            locate: None,
            mode: theme.mode(),
            island_frame: |_, content| content.into_any_element(),
            i18n,
            focus: cx.focus_handle(),
            scope_open: false,
            filter_focus: OUTLINE_FILTERS.map(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
            inputs,
            scroll: std::array::from_fn(|_| UniformListScrollHandle::new()),
            paths: PackagePaths::default(),
            package_generation: 0,
            local_loaded: false,
            refreshing: false,
            offline: false,
            _subscriptions: subscriptions,
        }
    }
    /// Install the shell's island paint pass without making this crate
    /// depend on the workbench. Margins and slide offsets remain external.
    pub fn set_island_frame(&mut self, frame: fn(ThemeMode, Div) -> AnyElement) {
        self.island_frame = frame;
    }
    pub fn model(&self) -> &SidebarModel {
        &self.model
    }
    pub fn set_style(
        &mut self,
        theme: &dyn ThemeProvider,
        i18n: I18nBundle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ui = *theme.ui();
        self.mode = theme.mode();
        self.i18n = i18n;
        self.workspace_search.update(cx, |panel, cx| {
            panel.set_style(self.mode, self.i18n.clone(), window, cx)
        });
        for (tab, input) in TABS.into_iter().zip(&self.inputs) {
            let placeholder = self.text(labels(tab).1);
            input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        }
        cx.notify();
    }
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.active == SidebarTab::Search {
            self.workspace_search
                .update(cx, |panel, cx| panel.focus_query(None, window, cx));
            return;
        }
        window.focus(
            &self.inputs[self.model.active as usize].focus_handle(cx),
            cx,
        );
    }
    fn text(&self, key: Key) -> String {
        self.i18n.text(key).to_owned()
    }
    fn height(tab: SidebarTab) -> f32 {
        match tab {
            SidebarTab::Files | SidebarTab::Outline => 24.,
            SidebarTab::Search => 26.,
            SidebarTab::Symbols => 28.,
            SidebarTab::Packages => 34.,
        }
    }

    fn scroll_anchor(tab: SidebarTab, y: f32) -> (usize, f32) {
        let h = Self::height(tab);
        let y = y.max(0.);
        ((y / h) as usize, y % h)
    }

    fn scroll_y(tab: SidebarTab, first: usize, offset: f32) -> f32 {
        first as f32 * Self::height(tab) + offset
    }

    fn remember_scroll(&mut self) {
        let tab = self.model.active;
        let y = -f32::from(self.scroll[tab as usize].0.borrow().base_handle.offset().y);
        let (first, offset) = Self::scroll_anchor(tab, y);
        self.model.record_scroll(first, offset);
    }

    pub fn update_model<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut SidebarModel) -> R,
    ) -> R {
        let before = (self.model.active, self.model.placement());
        self.remember_scroll();
        let result = change(&mut self.model);
        let list = self.model.active_list();
        let i = list
            .state
            .first_visible
            .and_then(|id| list.index(id))
            .unwrap_or_default();
        let offset = Self::scroll_y(self.model.active, i, list.state.offset_px);
        self.scroll[self.model.active as usize]
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-offset)));
        if before != (self.model.active, self.model.placement()) {
            cx.emit(SidebarEvent::LayoutChanged);
        }
        if self.model.active == SidebarTab::Packages
            && self.model.placement.visible
            && !self.local_loaded
        {
            self.reload_packages(self.paths.clone(), false, cx);
        }
        cx.notify();
        result
    }

    /// The cached view never requires network access. A registry refresh
    /// publishes local results first, and keeps them on network failure.
    pub fn reload_packages(&mut self, paths: PackagePaths, online: bool, cx: &mut Context<Self>) {
        self.paths = paths.clone();
        self.local_loaded = true;
        self.package_generation += 1;
        self.refreshing = true;
        self.offline = false;
        let generation = self.package_generation;
        cx.spawn(async move |this, cx| {
            let local_paths = paths.clone();
            let catalog = cx
                .background_spawn(async move { PackageCatalog::local(&local_paths) })
                .await;
            let accepted = this
                .update(cx, |s, cx| {
                    if s.package_generation != generation {
                        return false;
                    }
                    s.refreshing = online;
                    s.update_model(cx, |m| m.set_packages(catalog.clone()));
                    true
                })
                .unwrap_or(false);
            if !online || !accepted {
                return;
            }
            let (updated, offline) = cx
                .background_spawn(async move {
                    let mut updated = catalog;
                    let offline = updated.refresh(&paths).is_err();
                    (updated, offline)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.package_generation == generation {
                    s.refreshing = false;
                    s.offline = offline;
                    s.update_model(cx, |m| m.set_packages(updated));
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn locate_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.locate = Some(path);
        self.finish_locate(cx)
    }
    pub(super) fn finish_locate(&mut self, cx: &mut Context<Self>) {
        if self.model.indexing(SidebarTab::Files) {
            return;
        }
        let Some(path) = self.locate.take() else {
            return;
        };
        let Some(root) = self.model.root.clone() else {
            return;
        };
        let id = index::id(&path);
        self.update_model(cx, |m| {
            let l = m.list_mut(SidebarTab::Files);
            l.search(String::new());
            l.reveal_main(&root, &path);
            l.select(id);
        });
        if let Some(i) = self.model.list(SidebarTab::Files).index(id) {
            self.scroll[SidebarTab::Files as usize].scroll_to_item(i, ScrollStrategy::Nearest)
        }
    }
    fn expanded(&self, id: RowId, cx: &mut Context<Self>) {
        let list = self.model.active_list();
        if list.open(id)
            && let Some(RowKind::File {
                path,
                kind: FileKind::Folder,
                ..
            }) = list.get(id).map(|n| &n.row.kind)
        {
            cx.emit(SidebarEvent::Expand(path.clone()))
        }
    }
    pub fn file_command(
        &mut self,
        id: RowId,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.active == SidebarTab::Files && self.model.active_list().index(id).is_some() {
            self.perform(Some(id), command, window, cx)
        }
    }
    fn perform(
        &mut self,
        id: Option<RowId>,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = self.update_model(cx, |m| {
            if let Some(id) = id {
                m.active_list().index(id)?;
                m.select(id);
            }
            m.execute(command)
        });
        let list = self.model.active_list();
        if matches!(
            command,
            Command::Up | Command::Down | Command::Left | Command::Right
        ) && let Some(i) = list.state.selected.and_then(|id| list.index(id))
        {
            self.scroll[self.model.active as usize].scroll_to_item(i, ScrollStrategy::Nearest);
        }
        if id.is_some() {
            window.focus(&self.focus, cx);
        }
        if matches!(command, Command::Enter | Command::Right)
            && let Some(id) = list.state.selected
        {
            self.expanded(id, cx)
        }
        match action {
            Some(super::Action::Intent(intent)) => cx.emit(SidebarEvent::Intent(intent)),
            Some(super::Action::Copy(value)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(value))
            }
            Some(super::Action::Reveal(path)) => {
                cx.background_spawn(async move {
                    if let Err(err) = reveal(&path) {
                        eprintln!("{err}");
                    }
                })
                .detach();
            }
            Some(super::Action::FocusEditor) => cx.emit(SidebarEvent::FocusEditor),
            None => {}
        }
    }
    fn shortcut(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window)
            && !self.inputs[self.model.active as usize]
                .focus_handle(cx)
                .is_focused(window)
        {
            cx.propagate();
            return;
        }
        if self.inputs[self.model.active as usize]
            .read(cx)
            .is_composing()
        {
            return;
        }
        cx.stop_propagation();
        self.perform(None, cmd, window, cx);
    }
    fn keyboard(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let command = match e.keystroke.key.as_str() {
            "up" => Command::Up,
            "down" => Command::Down,
            "left" => Command::Left,
            "right" => Command::Right,
            "enter" => Command::Enter,
            "escape" => Command::Escape,
            _ => return,
        };
        self.shortcut(command, window, cx);
    }

    pub fn show_scope_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.scope_open != open {
            self.scope_open = open;
            cx.notify();
        }
    }
    fn scope_switcher(&self, inset: f32, cx: &Context<Self>) -> impl IntoElement {
        let scope = self.scope;
        let label = self.text(if scope == FileScope::ProjectFiles {
            Key::ScopeProjectFiles
        } else {
            Key::ScopeMainDag
        });
        let ui = self.ui;
        div().flex().flex_1().min_w_0().child(
            UiDisclosure::new(
                "scope",
                self.mode,
                ui.bg_sidebar,
                label.clone(),
                self.scope_open,
            )
            .size(ControlSize::Lg)
            .frame()
            .debug_selector(|| "scope-trigger".into())
            .pl(px(typeditor_theme::tokens::PANE_TITLE_X - inset))
            .pr(px(6.))
            .min_w_0()
            .justify_start()
            .gap(px(4.))
            .child(
                div()
                    .debug_selector(|| "scope-label".into())
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
            .child(
                svg()
                    .path("icons/chevron-down.svg")
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(rgb(ui.text_muted)),
            )
            .on_click(cx.listener(move |_, e: &ClickEvent, _, cx| {
                cx.emit(SidebarEvent::ScopeMenu(e.position(), scope))
            })),
        )
    }

    fn header(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        // Snap the trigger once; the remaining inset ends on the common optical rail.
        let inset = (6. * window.scale_factor()).round() / window.scale_factor();
        let trigger_inset = inset + snapped_stroke(window.scale_factor());
        let pinned = self.model.placement.pinned;
        let filter_hint = self.text(Key::FilterFiles);
        let ui = self.ui;
        let files = self.model.active == SidebarTab::Files;
        div()
            .debug_selector(|| "sidebar-header".into())
            .h(px(typeditor_theme::tokens::METRICS.toolbar_height))
            .relative()
            .flex()
            .items_center()
            .gap(px(2.))
            .pl(px(if files {
                inset
            } else {
                typeditor_theme::tokens::PANE_TITLE_X
            }))
            .pr(px(PANE_PADDING_X))
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(rgb(ui.text_primary))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgb(ui.border_subtle)),
            )
            .flex_shrink_0()
            .when(files, |d| {
                d.child(self.scope_switcher(trigger_inset, cx))
                    .child(
                        UiButton::new("plus", self.mode, ui.bg_sidebar, self.text(Key::NewFile))
                            .size(ControlSize::Sm)
                            .icon_only("plus")
                            .build()
                            .debug_selector(|| "sidebar-create".into())
                            .on_click(cx.listener(|_, e: &ClickEvent, _, cx| {
                                cx.emit(SidebarEvent::CreateMenu(e.position()))
                            })),
                    )
                    .when(self.model.placement().width >= 240., |d| {
                        d.child(
                            UiButton::new(
                                "locate-current",
                                self.mode,
                                ui.bg_sidebar,
                                self.text(Key::LocateCurrentFile),
                            )
                            .size(ControlSize::Sm)
                            .icon_only("locate-current")
                            .build()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Locate))),
                        )
                    })
                    .when(self.model.placement().width >= 214., |d| {
                        d.child(
                            UiButton::new(
                                "collapse-all",
                                self.mode,
                                ui.bg_sidebar,
                                self.text(Key::CollapseAll),
                            )
                            .size(ControlSize::Sm)
                            .icon_only("collapse-all")
                            .build()
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.update_model(cx, SidebarModel::collapse_files)
                            })),
                        )
                    })
                    .child(
                        UiDisclosure::new(
                            "filter",
                            self.mode,
                            ui.bg_sidebar,
                            filter_hint.clone(),
                            self.filter,
                        )
                        .size(ControlSize::Sm)
                        .frame()
                        .size(px(24.))
                        .px_0()
                        .justify_center()
                        .flex_shrink_0()
                        .child(rows::icon("filter").with_size(px(14.)))
                        .tooltip(move |w, cx| Tooltip::new(filter_hint.clone()).build(w, cx))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.filter = !s.filter;
                            if s.filter {
                                s.focus_search(w, cx)
                            } else {
                                s.update_model(cx, |m| m.search(String::new()))
                            }
                            cx.notify()
                        })),
                    )
            })
            .when(!files, |d| {
                d.child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .debug_selector(|| "sidebar-title".into())
                        .child(self.text(labels(self.model.active).0)),
                )
            })
            .child(
                UiToggle::new(
                    if pinned { "unpin" } else { "pin" },
                    self.mode,
                    ui.bg_sidebar,
                    self.text(if pinned {
                        Key::UnpinSidebar
                    } else {
                        Key::PinSidebar
                    }),
                    pinned,
                )
                .size(ControlSize::Sm)
                .icon_only(if pinned { "unpin" } else { "pin" })
                .build()
                .on_click(
                    cx.listener(move |s, _, _, cx| s.update_model(cx, |m| m.set_pinned(!pinned))),
                ),
            )
    }
    fn outline_left(index: usize, window: &Window) -> Pixels {
        let scale = window.scale_factor();
        px(((PANE_PADDING_X + 30. * index as f32) * scale).round() / scale)
    }
    fn outline_filters(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut bar = div()
            .debug_selector(|| "outline-filters".into())
            .relative()
            .tab_group()
            .flex_shrink_0()
            .h(px(26.));
        for (index, (kind, key, glyph)) in OUTLINE_FILTERS.into_iter().enumerate() {
            let active = self.model.chapters.applied.contains(kind);
            let state = if active { Key::Enabled } else { Key::Disabled };
            let label = format!("{} ({})", self.text(key), self.text(state));
            let tip = move |text: String| {
                Tooltip::new(text)
                    .rounded(px(TAB_RADIUS))
                    .py(px(6.))
                    .px(px(10.))
            };
            let focus = &self.filter_focus[index];
            let mut button = UiToggle::new(
                ("outline-filter", index),
                self.mode,
                self.ui.bg_sidebar,
                label.clone(),
                active,
            )
            .frame()
            .size(px(26.))
            .px_0()
            .justify_center()
            .absolute()
            .top_0()
            .left(Self::outline_left(index, window))
            .debug_selector(move || format!("outline-filter-{glyph}"))
            .track_focus(focus)
            .child(rows::icon(glyph));
            if focus.is_focused(window) && window.last_input_was_keyboard() {
                let view = tip(label.clone()).build(window, cx);
                button = button.child(deferred(
                    anchored()
                        .offset(point(px(0.), px(24.)))
                        .snap_to_window()
                        .child(view),
                ));
            }
            bar = bar.child(
                button
                    .tooltip(move |w, cx| tip(label.clone()).build(w, cx))
                    .tooltip_show_delay(Duration::from_millis(400))
                    .on_click(cx.listener(move |s, _, _, cx| s.toggle_outline_kind(kind, cx))),
            );
        }
        bar
    }

    fn controls(&self, window: &Window, cx: &Context<Self>) -> Div {
        let bar = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .px(px(PANE_PADDING_X))
            .h(px(28.))
            .text_size(px(12.));
        match self.model.active {
            SidebarTab::Outline => {
                if !self.model.has_headings() && self.model.mode.is_some() {
                    return bar.child(
                        UiButton::new(
                            "heading",
                            self.mode,
                            self.ui.bg_sidebar,
                            self.text(Key::InsertHeading),
                        )
                        .size(ControlSize::Lg)
                        .text_size(TextSize::Sm)
                        .build()
                        .px(px(8.))
                        .on_click(
                            cx.listener(|s, _, w, cx| {
                                s.perform(None, Command::InsertHeading, w, cx)
                            }),
                        ),
                    );
                }
                let mut bar = bar.relative().px_0();
                let level_width = 28.;
                let stride = level_width + 2.;
                let scale = window.scale_factor();
                let left = |x: f32| px(((PANE_PADDING_X + x) * scale).round() / scale);
                for level in 1..=3u32 {
                    let hint = self
                        .text(Key::CollapseToLevel)
                        .replace("{level}", &level.to_string());
                    bar = bar.child(
                        UiButton::new(
                            ("depth", level as usize),
                            self.mode,
                            self.ui.bg_sidebar,
                            hint.clone(),
                        )
                        .size(ControlSize::Sm)
                        .text_size(TextSize::Sm)
                        .frame()
                        .child(format!("H{level}"))
                        .px_0()
                        .w(px(level_width))
                        .justify_center()
                        .absolute()
                        .top(px(1.))
                        .left(left((level - 1) as f32 * stride))
                        .debug_selector(move || format!("outline-level-{level}"))
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.update_model(cx, |m| m.collapse_to(level))
                        })),
                    );
                }
                let hint = self.text(Key::ExpandAll);
                bar.child(
                    UiButton::new("expand", self.mode, self.ui.bg_sidebar, hint)
                        .icon_only("expand-selected")
                        .build()
                        .absolute()
                        .top(px(1.))
                        .left(left(2. * stride + level_width + 12.))
                        .debug_selector(|| "outline-expand".into())
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.update_model(cx, |m| m.collapse_to(u32::MAX))
                        })),
                )
            }
            SidebarTab::Packages => {
                let hint = self.text(Key::PackageRegistry);
                let refresh = self.text(Key::Refresh);
                bar.child(
                    UiToggle::new(
                        "cache",
                        self.mode,
                        self.ui.bg_sidebar,
                        self.text(Key::CachedPackages),
                        !self.model.registry,
                    )
                    .size(ControlSize::Lg)
                    .text_size(TextSize::Sm)
                    .build()
                    .px(px(8.))
                    .when(!self.model.registry, |d| {
                        d.font_weight(FontWeight::SEMIBOLD)
                    })
                    .on_click(
                        cx.listener(|s, _, _, cx| s.update_model(cx, |m| m.show_registry(false))),
                    ),
                )
                .child(
                    UiToggle::new(
                        "registry",
                        self.mode,
                        self.ui.bg_sidebar,
                        "@preview",
                        self.model.registry,
                    )
                    .size(ControlSize::Lg)
                    .text_size(TextSize::Sm)
                    .build()
                    .px(px(8.))
                    .when(self.model.registry, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.update_model(cx, |m| m.show_registry(true));
                        s.reload_packages(s.paths.clone(), true, cx);
                    })),
                )
                .child(
                    UiButton::new("refresh", self.mode, self.ui.bg_sidebar, refresh)
                        .size(ControlSize::Lg)
                        .icon_only("retry")
                        .build()
                        .w(px(34.))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.reload_packages(s.paths.clone(), s.model.registry, cx)
                        })),
                )
            }
            _ => div(),
        }
    }

    fn visible_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if range.end >= self.model.len() {
            self.continue_search(window, cx);
        }
        let page_width = if self.model.active == SidebarTab::Outline {
            rows::page_width(window, self.model.chapters.total_pages)
        } else {
            px(0.)
        };
        self.model
            .rows(range)
            .map(|row| self.render_row(row, window, page_width, cx))
            .collect()
    }
    fn continue_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.has_more() {
            return;
        }
        let tab = self.model.active;
        let progress = self.model.active_list().search_progress();
        let query = self.model.state(tab).query.clone();
        cx.on_next_frame(window, move |s, _, cx| {
            if s.model.placement().visible
                && s.model.active == tab
                && s.model.active_list().search_progress() == progress
                && s.model.state(tab).query == query
                && s.model.has_more()
            {
                s.model.active_mut().load_more_ui();
                cx.notify();
            }
        });
    }
}

/// The prefix and text keep their resting offsets through focus changes.
pub fn styled_search_input(
    input: &Entity<InputState>,
    bundle: I18nBundle,
    mode: ThemeMode,
    cx: &App,
) -> FocusInputFrame {
    let palette = Theme::new(mode);
    let stroke = px(METRICS.focus_ring_width);
    // The input covers the frame's stroke so edge clicks still reach it.
    // A transparent inset preserves the component's original content offsets.
    let search = input_frame(Input::new(input))
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .w_auto()
        .min_w_0()
        .flex_shrink_0()
        .m(-stroke)
        .border(stroke)
        .border_color(transparent_black())
        .px(px(7.))
        .py(px(1.))
        .cleanable(true)
        .prefix(
            svg()
                .debug_selector(|| "search-prefix".into())
                .path("icons/search.svg")
                .size(px(14.))
                .text_color(rgb(palette.input_muted())),
        )
        .gap(px(6.))
        .context_menu(move |menu, _, _| {
            menu.menu(bundle.text(Key::Undo).to_owned(), Box::new(input::Undo))
                .menu(bundle.text(Key::Redo).to_owned(), Box::new(input::Redo))
                .separator()
                .menu(bundle.text(Key::Cut).to_owned(), Box::new(input::Cut))
                .menu(bundle.text(Key::Copy).to_owned(), Box::new(input::Copy))
                .menu(bundle.text(Key::Paste).to_owned(), Box::new(input::Paste))
                .menu(
                    bundle.text(Key::SelectAll).to_owned(),
                    Box::new(input::SelectAll),
                )
        });
    let frame = input_frame(div())
        .debug_selector(|| "search-field".into())
        .flex()
        .flex_col()
        .w_full()
        .flex_shrink_0()
        .bg(rgb(palette.ui().bg_elevated))
        .child(search);
    FocusInputFrame {
        field: input.entity_id(),
        focus: input.focus_handle(cx),
        mode,
        frame,
    }
}
impl Sidebar {
    fn search_input(&self, window: &mut Window, cx: &mut Context<Self>) -> FocusInputFrame {
        let tab = self.model.active;
        let input = &self.inputs[tab as usize];
        let query = &self.model.state(tab).query;
        if !input.read(cx).is_composing() && input.read(cx).value().as_ref() != query {
            input.update(cx, |s, cx| s.set_value(query.clone(), window, cx));
        }
        styled_search_input(input, self.i18n.clone(), self.mode, cx)
    }
    fn panel(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let ui = self.ui;
        let tab = self.model.active;
        if tab == SidebarTab::Search {
            return div()
                .size_full()
                .bg(rgb(ui.bg_sidebar))
                .rounded(px(ISLAND_RADIUS))
                .overflow_hidden()
                .track_focus(&self.focus)
                .child(self.workspace_search.clone());
        }
        let content = div()
            .flex()
            .flex_col()
            .size_full()
            .rounded(px(ISLAND_RADIUS))
            .bg(rgb(ui.bg_sidebar))
            .text_color(rgb(ui.text_primary))
            .text_size(px(13.))
            .line_height(px(20.))
            .gap(px(6.))
            .pb(px(PANE_PADDING_X))
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keyboard))
            .capture_action(
                cx.listener(|s, _: &input::MoveDown, w, cx| s.shortcut(Command::Down, w, cx)),
            )
            .capture_action(
                cx.listener(|s, _: &input::MoveUp, w, cx| s.shortcut(Command::Up, w, cx)),
            )
            .capture_action(
                cx.listener(|s, _: &input::Enter, w, cx| s.shortcut(Command::Enter, w, cx)),
            )
            .capture_action(
                cx.listener(|s, _: &input::Escape, w, cx| s.shortcut(Command::Escape, w, cx)),
            )
            .child(self.header(window, cx))
            .when(tab != SidebarTab::Files || self.filter, |d| {
                d.child(
                    div()
                        .mx(px(PANE_PADDING_X))
                        .flex_shrink_0()
                        .child(self.search_input(window, cx)),
                )
            })
            .when(tab == SidebarTab::Outline, |d| {
                d.child(self.outline_filters(window, cx))
            })
            .when(
                matches!(tab, SidebarTab::Outline | SidebarTab::Packages),
                |d| {
                    d.child(
                        self.controls(window, cx)
                            .when(tab == SidebarTab::Outline, |d| d.h(px(26.))),
                    )
                },
            );
        self.append_rows(content, window, cx)
    }

    fn append_rows(&self, mut content: Div, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let ui = self.ui;
        let tab = self.model.active;
        let indexing = self.model.indexing(tab);
        let status = match tab {
            SidebarTab::Outline
                if self.model.chapters.stale && !self.model.chapters.by_page.is_empty() =>
            {
                Some(Key::LastSuccess)
            }
            SidebarTab::Packages if self.refreshing => Some(Key::Indexing),
            SidebarTab::Packages if self.offline => Some(Key::Offline),
            _ => None,
        };
        if let Some(key) = status {
            content = content.child(
                div()
                    .mx(px(PANE_PADDING_X))
                    .text_size(px(12.))
                    .text_color(rgb(ui.text_muted))
                    .child(self.text(key)),
            );
        }
        if self.model.is_empty() {
            let message = if self.model.has_more() || indexing {
                self.continue_search(window, cx);
                Key::Indexing
            } else {
                Key::NoResults
            };
            return content.child(
                div()
                    .m(px(8.))
                    .text_color(rgb(ui.text_muted))
                    .child(self.text(message)),
            );
        }
        content.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        ("sidebar-list", tab as usize),
                        self.model.len(),
                        cx.processor(Self::visible_rows),
                    )
                    // Nearest reveals against the padded viewport while GPUI
                    // clips to the full list, including room for the halo.
                    .p(px(FOCUS_CLEARANCE))
                    .track_scroll(&self.scroll[tab as usize])
                    .debug_selector(|| "sidebar-list".into())
                    .flex_1()
                    .min_h_0()
                    .size_full(),
                )
                .child(
                    typeditor_theme::vertical_scrollbar!(
                        "sidebar-scroll",
                        &self.scroll[tab as usize],
                        ui.text_muted
                    )
                    .right(px(FOCUS_CLEARANCE)),
                ),
        )
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placement = self.model.placement();
        // The shell keeps the island mounted until its exit finishes.
        let content = self.panel(window, cx);
        div()
            .id("sidebar-island")
            .debug_selector(|| "sidebar-island".into())
            .size_full()
            .occlude()
            .when(!placement.pinned, |d| {
                d.rounded(px(ISLAND_RADIUS)).shadow_md()
            })
            .child((self.island_frame)(self.mode, content))
    }
}

#[cfg(test)]
mod tests {
    use super::{ISLAND_RADIUS, ROW_RADIUS, Sidebar, SidebarModel, SidebarTab, inset_padding};
    use typeditor_theme::contracts::{ISLAND_GAP, ROW_INSET};

    #[cfg(debug_assertions)]
    #[test]
    fn search_and_outline_focus_change_only_the_field_stroke() {
        use gpui::{AppContext, TestAppContext, VisualTestContext, px, rgb, size};
        use typeditor_theme::{contracts::ThemeMode, tokens::Theme};

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let mut app = TestAppContext::single();
            let theme = Theme::new(mode);
            app.update(|cx| {
                gpui_component::init(cx);
                typeditor_theme::sync_gpui_theme!(cx, &theme);
                let colors = &gpui_component::Theme::global(cx).colors;
                assert_eq!(colors.ring, rgb(0x3574F0).into());
                assert_eq!(colors.input, rgb(mode.surfaces().control_border).into());
                assert_eq!(
                    colors.list_highlight_foreground,
                    rgb(mode.surfaces().blue).into()
                );
            });
            let mut sidebar = None;
            let window = app.open_window(size(px(320.), px(600.)), |w, cx| {
                let view = cx.new(|cx| Sidebar::new(&theme, Default::default(), w, cx));
                sidebar = Some(view.clone());
                gpui_component::Root::new(view, w, cx)
            });
            let mut v = VisualTestContext::from_window(*window, &app);
            let sidebar = sidebar.unwrap();
            for (tab, field, icon) in [
                (SidebarTab::Search, "search-query", "search-case"),
                (SidebarTab::Outline, "search-field", "search-prefix"),
                (SidebarTab::Packages, "search-field", "search-prefix"),
                (SidebarTab::Symbols, "search-field", "search-prefix"),
            ] {
                let input = v.update(|w, cx| {
                    w.blur(cx);
                    sidebar.update(cx, |s, cx| {
                        s.update_model(cx, |m| m.show(tab));
                        s.inputs[tab as usize].clone()
                    })
                });
                v.run_until_parked();
                let geometry = [mode.surfaces().control_border, 0x3574F0].map(|color| {
                    if color == 0x3574F0 {
                        v.update(|w, cx| sidebar.update(cx, |s, cx| s.focus_search(w, cx)));
                        v.run_until_parked();
                    }
                    let frame = v.debug_bounds(field).expect(field);
                    let icon = v.debug_bounds(icon).expect(icon);
                    let host = v.debug_bounds("sidebar-island").unwrap();
                    let clearance = frame.dilate(px(4.));
                    assert_eq!(host.intersect(&clearance), clearance);
                    let text = v.update(|w, cx| {
                        let scale = w.scale_factor();
                        let frame = w.pixel_snap_bounds(frame);
                        assert!(
                            w.painted_quads().iter().any(|q| {
                                q.bounds == frame.scale(scale)
                                    && q.border_color == rgb(color).into()
                                    && q.border_widths == gpui::Edges::all(px(1.).scale(scale))
                            }),
                            "{tab:?} {mode:?} {color:x}"
                        );
                        input.read(cx).text_bounds().expect("input text")
                    });
                    (frame, icon, text)
                });
                assert_eq!(geometry[0], geometry[1], "{tab:?} {mode:?}");
            }
            app.quit();
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn keyboard_reveal_keeps_the_row_halo_inside_the_list_clip() {
        use super::{
            FOCUS_CLEARANCE, FileKind, OutlineKind, PackageCatalog, RowId, RowKind, index,
        };
        use gpui::{AppContext, TestAppContext, VisualTestContext, px, rgb, size};
        use typeditor_theme::{contracts::ThemeMode, tokens::Theme};

        fn populate(model: &mut SidebarModel, tab: SidebarTab) {
            match tab {
                SidebarTab::Files | SidebarTab::Outline => {
                    let rows = (0..40).map(|i| {
                        let title = format!("item-{i}.typ");
                        let kind = if tab == SidebarTab::Files {
                            RowKind::File {
                                path: title.clone().into(),
                                kind: FileKind::Typst,
                                dependency: false,
                            }
                        } else {
                            RowKind::Outline {
                                kind: OutlineKind::Heading,
                                level: 1,
                                location: None,
                                position: None,
                            }
                        };
                        index::Node::new(RowId(i), title, kind, None, 0)
                    });
                    model.active_mut().replace(rows.collect());
                }
                SidebarTab::Packages => {
                    let mut catalog = PackageCatalog::default();
                    let items: Vec<_> = (0..40)
                        .map(
                            |i| serde_json::json!({"name": format!("pkg-{i}"), "version": "1.0.0"}),
                        )
                        .collect();
                    catalog
                        .merge_index(&serde_json::to_vec(&items).unwrap())
                        .unwrap();
                    model.set_packages(catalog);
                    model.show_registry(true);
                }
                SidebarTab::Symbols => {} // Built into the sidebar model.
                SidebarTab::Search => unreachable!(),
            }
        }

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let mut app = TestAppContext::single();
            app.update(|cx| {
                gpui_component::init(cx);
                typeditor_theme::sync_gpui_theme!(cx, &theme);
            });
            let mut view = None;
            let window = app.open_window(size(px(320.), px(336.)), |w, cx| {
                let sidebar = cx.new(|cx| Sidebar::new(&theme, Default::default(), w, cx));
                view = Some(sidebar.clone());
                gpui_component::Root::new(sidebar, w, cx)
            });
            let mut v = VisualTestContext::from_window(*window, &app);
            let sidebar = view.unwrap();
            for tab in [
                SidebarTab::Files,
                SidebarTab::Outline,
                SidebarTab::Symbols,
                SidebarTab::Packages,
            ] {
                let count = v.update(|w, cx| {
                    sidebar.update(cx, |s, cx| {
                        s.local_loaded = true;
                        s.update_model(cx, |m| {
                            m.show(tab);
                            populate(m, tab);
                        });
                        w.focus(&s.focus, cx);
                        s.model.len()
                    })
                });
                v.run_until_parked();
                for (target, key) in [(count / 2, "down"), (count - 1, "down"), (0, "up")] {
                    let from = if key == "down" { target - 1 } else { 1 };
                    v.update(|_, cx| {
                        sidebar.update(cx, |s, cx| {
                            s.update_model(cx, |m| m.select(m.row(from).unwrap().id));
                        })
                    });
                    v.simulate_keystrokes(key);
                    v.run_until_parked();
                    let clip = v.debug_bounds("sidebar-list").unwrap();
                    v.update(|w, cx| {
                        let m = sidebar.read(cx).model();
                        assert_eq!(m.state(tab).selected, Some(m.row(target).unwrap().id));
                        let scale = w.scale_factor();
                        let safe = clip.dilate(px(-FOCUS_CLEARANCE)).scale(scale);
                        let row = w
                            .painted_quads()
                            .into_iter()
                            .find(|q| {
                                q.border_color == rgb(mode.surfaces().focus).into()
                                    && q.bounds.size.height == px(Sidebar::height(tab)).scale(scale)
                                    && clip.scale(scale).contains(&q.bounds.center())
                            })
                            .unwrap_or_else(|| {
                                panic!("missing focus core on {mode:?} {tab:?} {target}")
                            })
                            .bounds;
                        assert_eq!(
                            row.intersect(&safe),
                            row,
                            "{mode:?} {tab:?} {target}, safe {safe:?}"
                        );
                        assert_eq!(row.size.width, safe.size.width);
                    });
                }
            }
            app.quit();
        }
    }

    #[test]
    fn package_controls_use_gunmetal_edges_and_legible_ink() {
        use gpui::{Styled, rgb};
        use typeditor_theme::{
            contracts::{ThemeMode, ThemeProvider},
            tokens::Theme,
        };

        fn luminance(color: u32) -> f64 {
            let linear = |channel| {
                let c = f64::from(channel) / 255.;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            let [_, r, g, b] = color.to_be_bytes();
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let ui = theme.ui();
            let active = theme.active_surface(ui.bg_sidebar);
            let edge = ui.border_strong;
            assert_eq!(edge, theme.pair(0x393B40, 0xCFD4DE));
            for id in ["cache", "registry"] {
                let mut toggle = super::UiToggle::new(id, mode, ui.bg_sidebar, id, true)
                    .size(super::ControlSize::Lg)
                    .text_size(super::TextSize::Sm)
                    .build();
                assert_eq!(toggle.style().background, Some(rgb(active).into()));
                assert_eq!(toggle.style().border_color, Some(gpui::transparent_black()));
            }
            let mut version = typeditor_theme::ui::UiBadge::new(
                mode,
                ui.bg_window,
                typeditor_theme::ui::BadgeTone::Outlined,
                "1.0.0",
            )
            .text_size(super::TextSize::Xs)
            .build();
            assert_eq!(version.style().border_color, Some(rgb(edge).into()));
            assert_eq!(version.style().background, Some(rgb(ui.bg_window).into()));
            for bg in [
                ui.bg_sidebar,
                active,
                ui.bg_window,
                theme.hover_surface(ui.bg_sidebar),
            ] {
                for ink in [ui.text_primary, theme.icon_fg(), ui.text_muted] {
                    let (a, b) = (luminance(ink), luminance(bg));
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= 4.5, "#{ink:06x} on #{bg:06x}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn outline_filters_share_neutral_ink_and_a_filled_sidebar_selection() {
        use gpui::{Styled, rgb};
        use typeditor_theme::{
            contracts::{ThemeMode, ThemeProvider},
            tokens::Theme,
        };

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let host = Theme::new(mode).ui().bg_sidebar;
            let wash = mode.surfaces().active_bg(host);
            assert_ne!(wash, host);
            for index in 0..super::OUTLINE_FILTERS.len() {
                let build = |active| {
                    super::UiToggle::new(("outline-filter", index), mode, host, "Filter", active)
                        .frame()
                };
                let mut active = build(true);
                let mut idle = build(false);
                assert_eq!(active.style().background, Some(rgb(wash).into()));
                assert_eq!(idle.style().background, None);
                let tint = mode.surfaces().neutral;
                assert_eq!(active.style().border_color, Some(gpui::transparent_black()));
                assert_eq!(idle.style().border_color, Some(gpui::transparent_black()));
                assert_eq!(idle.style().border_widths, active.style().border_widths);
                assert!(idle.style().box_shadow.is_none());
                assert_eq!(active.style().text.color, Some(rgb(tint).into()));
                assert_eq!(idle.style().text.color, active.style().text.color);
            }
        }
    }

    #[test]
    fn outline_filter_order_matches_the_icon_and_toggle_contract() {
        let mut m = SidebarModel::default();
        let filters = super::OUTLINE_FILTERS;
        assert_eq!(
            filters.map(|(_, _, icon)| icon),
            ["heading", "figure", "table", "equation", "tag"]
        );
        for (i, (kind, _, _)) in filters.into_iter().enumerate() {
            assert_eq!(m.categories.contains(kind), i == 0);
            m.toggle_outline_kind(kind);
        }
        for (i, (kind, _, _)) in filters.into_iter().enumerate() {
            assert_eq!(m.categories.contains(kind), i != 0);
        }
    }

    #[test]
    fn tree_scroll_round_trips_and_insets_count_the_snapped_border() {
        for (tab, height) in [
            (SidebarTab::Files, 24.),
            (SidebarTab::Search, 26.),
            (SidebarTab::Outline, 24.),
            (SidebarTab::Packages, 34.),
            (SidebarTab::Symbols, 28.),
        ] {
            let y = 1428. * height - 0.5;
            let (row, offset) = Sidebar::scroll_anchor(tab, y);
            assert_eq!((row, offset), (1427, height - 0.5));
            assert_eq!(Sidebar::scroll_y(tab, row, offset), y);
            assert_eq!(Sidebar::scroll_anchor(tab, y + 0.5), (1428, 0.));
        }
        for (scale, stroke) in [(1., 1.), (1.25, 1.), (1.5, 1.), (1.75, 2.), (2., 2.)] {
            let inset = inset_padding(scale) + stroke / scale;
            assert_eq!(ROW_RADIUS + ROW_INSET, ISLAND_RADIUS);
            assert_eq!(240. - 2. * (ISLAND_GAP + inset), 220.);
        }
    }

    #[test]
    fn sidebar_model_enforces_the_shared_dock_limits() {
        let mut model = SidebarModel::default();
        model.fit(670.);
        for (width, expected) in [(259., 259.), (800., 670.), (-200., 184.)] {
            model.resize(width);
            assert_eq!(model.placement().occupied_width(), expected);
        }
    }
}
