mod rows;
use super::*;
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{self, Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};
use typeditor_core::contracts::OutlineKind;
use typeditor_theme::contracts::{
    BUTTON_RADIUS, I18nBundle, ISLAND_GAP, ISLAND_RADIUS, ROW_INSET, ROW_RADIUS, TAB_RADIUS,
    TextKey as Key, ThemeMode, ThemeProvider, Translator, UiColorTokens,
};

const OUTLINE_FILTERS: [(OutlineKind, Key, &str); 5] = [
    (OutlineKind::Heading, Key::OutlineHeadings, "heading"),
    (OutlineKind::Figure, Key::OutlineFigures, "figure"),
    (OutlineKind::Table, Key::OutlineTables, "table"),
    (OutlineKind::Equation, Key::OutlineEquations, "equation"),
    (OutlineKind::Label, Key::OutlineLabels, "tag"),
];

#[derive(Debug, Clone, PartialEq)]
pub enum SidebarEvent {
    Intent(AppIntent),
    FocusEditor,
    LayoutChanged,
    Scope(FileScope),
    Expand(PathBuf),
    Locate,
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
        SidebarTab::Outline => (Key::SidebarOutline, Key::SearchOutline),
        SidebarTab::Packages => (Key::SidebarPackages, Key::SearchPackages),
        SidebarTab::Symbols => (Key::SidebarSymbols, Key::SearchSymbols),
    }
}

const SLIDE_DURATION: Duration = Duration::from_millis(140);
const SLIDE_DISTANCE: f32 = 24.;

// GPUI 0.3 snaps a 1px layout border to the nearest device pixel, with
// half-pixel ties rounded down. Count it once in the island's 4px inset.
fn inset_padding(scale: f32) -> f32 {
    ROW_INSET - (scale - 0.5).ceil().max(1.) / scale
}

#[derive(Default)]
enum OverlaySlide {
    #[default]
    Idle,
    Pending,
    Playing(Instant),
}

impl OverlaySlide {
    fn transition(&mut self, before: Placement, after: Placement) {
        if !after.visible || after.pinned {
            *self = Self::Idle;
        } else if !before.visible || before.pinned {
            *self = Self::Pending;
        }
    }

    // Keep the clock on the view so replacing a tab's subtree cannot restart it.
    // A hidden view may have waited before mounting, so start on its first frame.
    fn offset(&mut self, now: Instant, reduced_motion: bool) -> Option<f32> {
        let start = match *self {
            Self::Idle => return None,
            Self::Pending => now,
            Self::Playing(start) => start,
        };
        let elapsed = now.saturating_duration_since(start);
        if reduced_motion || elapsed >= SLIDE_DURATION {
            *self = Self::Idle;
            return None;
        }
        *self = Self::Playing(start);
        let progress = elapsed.as_secs_f32() / SLIDE_DURATION.as_secs_f32();
        Some((ease_in_out(progress) - 1.) * SLIDE_DISTANCE)
    }
}

struct ResizeHandle;

#[derive(Default)]
struct Resize {
    width: f32,
    pointer_x: Pixels,
}

impl Resize {
    fn width_at(&self, x: Pixels) -> f32 {
        self.width + f32::from(x - self.pointer_x)
    }
}

pub struct Sidebar {
    pub(super) model: SidebarModel,
    slide: OverlaySlide,
    resize: Resize,
    ui: UiColorTokens,
    pub(super) scope: FileScope,
    filter: bool,
    locate: Option<PathBuf>,
    mode: ThemeMode,
    indicator: typeditor_theme::contracts::Rgb,
    island_frame: fn(ThemeMode, Div) -> AnyElement,
    i18n: I18nBundle,
    focus: FocusHandle,
    filter_focus: [FocusHandle; OUTLINE_FILTERS.len()],
    inputs: [Entity<InputState>; 4],
    scroll: [UniformListScrollHandle; 4],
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
            .map(|(i, input)| {
                cx.subscribe_in(
                    input,
                    window,
                    move |this, input, event: &InputEvent, _, cx| {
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
            model: SidebarModel {
                recycler: Some(cx.background_executor().clone()),
                ..SidebarModel::default()
            },
            slide: OverlaySlide::default(),
            resize: Resize::default(),
            ui: *theme.ui(),
            scope: FileScope::default(),
            filter: false,
            locate: None,
            mode: theme.mode(),
            indicator: theme.syntax().link,
            island_frame: |_, content| content.into_any_element(),
            i18n,
            focus: cx.focus_handle(),
            filter_focus: OUTLINE_FILTERS.map(|_| cx.focus_handle()),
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
        self.indicator = theme.syntax().link;
        self.i18n = i18n;
        for (tab, input) in TABS.into_iter().zip(&self.inputs) {
            let placeholder = self.text(labels(tab).1);
            input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        }
        cx.notify();
    }
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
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
            SidebarTab::Symbols | SidebarTab::Packages => 34.,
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
        self.slide.transition(before.1, self.model.placement());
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
        if self
            .filter_focus
            .iter()
            .any(|focus| focus.is_focused(window))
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

    fn pill(&self, id: impl Into<ElementId>, label: String, active: bool) -> Stateful<Div> {
        let ui = self.ui;
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .px(px(8.))
            .h(px(28.))
            .rounded(px(BUTTON_RADIUS))
            .line_height(px(20.))
            .border_1()
            .border_color(transparent_black())
            .whitespace_nowrap()
            .text_color(rgb(ui.text_secondary))
            .when(active, |d| {
                d.bg(rgb(ui.bg_elevated))
                    .border_color(rgb(ui.border_subtle))
                    .text_color(rgb(ui.text_primary))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!active, |d| {
                d.hover(move |s| s.bg(rgb(ui.bg_elevated)).text_color(rgb(ui.text_primary)))
            })
            .child(label)
    }

    fn header(&self, cx: &Context<Self>) -> impl IntoElement {
        use gpui_component::{
            button::{Button, ButtonVariants},
            menu::{DropdownMenu, PopupMenuItem},
        };
        let pinned = self.model.placement.pinned;
        let scope = self.scope;
        let items = [
            (FileScope::ProjectFiles, Key::ScopeProjectFiles),
            (FileScope::MainDag, Key::ScopeMainDag),
        ];
        let weak = cx.weak_entity();
        let ui = self.ui;
        let action = |name: &'static str, key| {
            let hint = self.text(key);
            div()
                .id(name)
                .size(px(20.))
                .rounded(px(BUTTON_RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(rgb(ui.text_secondary))
                .hover(move |d| d.bg(rgb(ui.bg_elevated)))
                .aria_label(hint.clone())
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                .child(rows::icon(name))
        };
        let files = self.model.active == SidebarTab::Files;
        div()
            .h(px(41.))
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(4.))
            .flex_shrink_0()
            .when(files, |d| {
                d.child(
                    div().flex_1().min_w_0().overflow_hidden().child(
                        Button::new("scope")
                            .ghost()
                            .small()
                            .compact()
                            .label(self.text(if scope == FileScope::ProjectFiles {
                                Key::ScopeProjectFiles
                            } else {
                                Key::ScopeMainDag
                            }))
                            .child(rows::icon("chevron-down"))
                            .dropdown_menu(move |mut menu, _, cx| {
                                let Some(v) = weak.upgrade() else { return menu };
                                let s = v.read(cx);
                                for (next, key) in items {
                                    let weak = weak.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(s.text(key))
                                            .checked(scope == next)
                                            .on_click(move |_, _, cx| {
                                                let _ = weak.update(cx, |_, cx| {
                                                    cx.emit(SidebarEvent::Scope(next))
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    ),
                )
                .child(
                    action("locate-current", Key::LocateCurrentFile)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Locate))),
                )
                .child(action("collapse-all", Key::CollapseAll).on_click(
                    cx.listener(|s, _, _, cx| s.update_model(cx, SidebarModel::collapse_files)),
                ))
                .child(
                    action("filter", Key::FilterFiles).on_click(cx.listener(|s, _, w, cx| {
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
                        .child(self.text(labels(self.model.active).0)),
                )
            })
            .child(
                action(
                    if pinned { "unpin" } else { "pin" },
                    if pinned {
                        Key::UnpinSidebar
                    } else {
                        Key::PinSidebar
                    },
                )
                .aria_toggled(pinned.into())
                .on_click(
                    cx.listener(move |s, _, _, cx| s.update_model(cx, |m| m.set_pinned(!pinned))),
                ),
            )
    }
    fn outline_filters(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let surface = self.mode.surfaces();
        let indicator = self.indicator;
        let mut bar = div()
            .debug_selector(|| "outline-filters".into())
            .flex()
            .tab_group()
            .items_center()
            .flex_shrink_0()
            .h(px(32.))
            .gap(px(2.))
            // The island already contributes ROW_INSET on each side.
            .mx(px(-ROW_INSET))
            .px(px(8.));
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
            let mut button = div()
                .id(("outline-filter", index))
                .debug_selector(move || format!("outline-filter-{glyph}"))
                .track_focus(focus)
                .tab_index(index as isize)
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_toggled(active.into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(TAB_RADIUS))
                .cursor_pointer()
                .border_2()
                .border_color(transparent_black())
                .focus_visible(move |d| d.border_color(rgb(indicator)))
                .text_color(rgb(self.ui.text_secondary))
                .when(active, |d| {
                    d.bg(rgb(surface.selection_bg)).text_color(rgb(indicator))
                })
                .when(!active, |d| {
                    d.hover(move |d| d.bg(rgba(surface.toolbar_hover_rgba)))
                })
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

    fn controls(&self, cx: &Context<Self>) -> Div {
        let bar = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .h(px(36.))
            .text_size(px(12.));
        match self.model.active {
            SidebarTab::Outline => {
                if !self.model.has_headings() && self.model.mode.is_some() {
                    return bar.child(
                        self.pill("heading", self.text(Key::InsertHeading), false)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.perform(None, Command::InsertHeading, w, cx)
                            })),
                    );
                }
                let mut bar = bar;
                for level in 1..=3u32 {
                    let hint = self
                        .text(Key::CollapseToLevel)
                        .replace("{level}", &level.to_string());
                    bar = bar.child(
                        self.pill(("depth", level as usize), format!("H{level}"), false)
                            .aria_label(hint.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.update_model(cx, |m| m.collapse_to(level))
                            })),
                    );
                }
                let hint = self.text(Key::ExpandAll);
                bar.child(
                    self.pill("expand", String::new(), false)
                        .child(rows::icon("expand-selected"))
                        .aria_label(hint.clone())
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.update_model(cx, |m| m.collapse_to(u32::MAX))
                        })),
                )
            }
            SidebarTab::Packages => {
                let hint = self.text(Key::PackageRegistry);
                let refresh = self.text(Key::Refresh);
                bar.child(
                    self.pill(
                        "cache",
                        self.text(Key::CachedPackages),
                        !self.model.registry,
                    )
                    .on_click(
                        cx.listener(|s, _, _, cx| s.update_model(cx, |m| m.show_registry(false))),
                    ),
                )
                .child(
                    self.pill("registry", "@preview".into(), self.model.registry)
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.update_model(cx, |m| m.show_registry(true));
                            s.reload_packages(s.paths.clone(), true, cx);
                        })),
                )
                .child(
                    self.pill("refresh", String::new(), false)
                        .child(rows::icon("retry"))
                        .tooltip(move |w, cx| Tooltip::new(refresh.clone()).build(w, cx))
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

impl Sidebar {
    fn search_input(&self, window: &mut Window, cx: &mut Context<Self>) -> Input {
        let ui = self.ui;
        let tab = self.model.active;
        let input = &self.inputs[tab as usize];
        let query = &self.model.state(tab).query;
        if !input.read(cx).is_composing() && input.read(cx).value().as_ref() != query {
            input.update(cx, |s, cx| s.set_value(query.clone(), window, cx));
        }
        let bundle = self.i18n.clone();
        let mut search = Input::new(input)
            .small()
            .rounded(px(BUTTON_RADIUS))
            .border_1()
            .border_color(rgb(ui.border_subtle))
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
        if !query.is_empty() {
            let clear = self.text(Key::ClearSearch);
            search = search.suffix(
                div()
                    .id("clear-search")
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(ROW_RADIUS))
                    .hover(move |s| s.bg(rgb(ui.accent_selected)))
                    .cursor_pointer()
                    .text_color(rgb(ui.text_muted))
                    .child(rows::icon("x"))
                    .tooltip(move |w, cx| Tooltip::new(clear.clone()).build(w, cx))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.update_model(cx, |m| m.search(String::new()));
                        s.focus_search(w, cx);
                    })),
            );
        }
        search
    }

    fn panel(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let ui = self.ui;
        let tab = self.model.active;
        let content = div()
            .flex()
            .flex_col()
            .size_full()
            .rounded(px(ISLAND_RADIUS))
            .bg(rgb(ui.bg_sidebar))
            .text_color(rgb(ui.text_primary))
            .text_size(px(13.))
            .line_height(px(20.))
            .px(px(ROW_INSET))
            .gap(px(4.))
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
            .child(self.header(cx))
            .when(tab != SidebarTab::Files || self.filter, |d| {
                d.child(self.search_input(window, cx))
            })
            .when(tab == SidebarTab::Outline, |d| {
                d.child(self.outline_filters(window, cx))
            })
            .child(
                self.controls(cx)
                    .when(tab == SidebarTab::Outline, |d| d.h(px(28.))),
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
                    .mx(px(4.))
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
            uniform_list(
                ("sidebar-list", tab as usize),
                self.model.len(),
                cx.processor(Self::visible_rows),
            )
            .track_scroll(&self.scroll[tab as usize])
            .debug_selector(|| "sidebar-list".into())
            .flex_1()
            .min_h_0()
            .size_full(),
        )
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placement = self.model.placement();
        if !placement.visible {
            return div().size_0().into_any_element();
        }
        let content = self.panel(window, cx);
        let mut content = div()
            .id("sidebar-island")
            .debug_selector(|| "sidebar-island".into())
            .size_full()
            .occlude()
            .when(!placement.pinned, |d| {
                d.rounded(px(ISLAND_RADIUS)).shadow_md()
            })
            .child((self.island_frame)(self.mode, content));
        let mut slot = div()
            .relative()
            .flex_shrink_0()
            .min_h_0()
            .h_full()
            .w(px(placement.width))
            .py(px(3.))
            .pr(px(ISLAND_GAP));
        if !placement.pinned {
            // Clip the leading edge to the work area so the rail stays clickable.
            slot = slot.absolute().top_0().left_0().overflow_hidden();
            if let Some(offset) = self.slide.offset(Instant::now(), cx.reduce_motion()) {
                content = content.relative().left(px(offset));
                window.request_animation_frame();
            }
            return slot.child(content).into_any_element();
        }
        slot.child(content)
            .child(
                div()
                    .id("sidebar-width")
                    .absolute()
                    .right_0()
                    .top(px(ISLAND_GAP))
                    .bottom(px(ISLAND_GAP))
                    .w(px(8.))
                    .rounded(px(ROW_RADIUS))
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, _, _| {
                            s.resize = Resize {
                                width: placement.width,
                                pointer_x: e.position.x,
                            };
                        }),
                    )
                    .on_drag(ResizeHandle, |_, _, _, cx| cx.new(|_| Empty))
                    .on_drag_move(
                        cx.listener(|s, event: &DragMoveEvent<ResizeHandle>, _, cx| {
                            let width = s.resize.width_at(event.event.position.x);
                            s.update_model(cx, |m| m.resize(width));
                        }),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ISLAND_GAP, ISLAND_RADIUS, OverlaySlide, ROW_RADIUS, Resize, SLIDE_DISTANCE,
        SLIDE_DURATION, Sidebar, SidebarModel, SidebarTab, inset_padding,
    };
    use gpui::px;
    use std::time::Instant;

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
            (SidebarTab::Outline, 24.),
            (SidebarTab::Packages, 34.),
            (SidebarTab::Symbols, 34.),
        ] {
            let y = 1428. * height - 0.5;
            let (row, offset) = Sidebar::scroll_anchor(tab, y);
            assert_eq!((row, offset), (1427, height - 0.5));
            assert_eq!(Sidebar::scroll_y(tab, row, offset), y);
            assert_eq!(Sidebar::scroll_anchor(tab, y + 0.5), (1428, 0.));
        }
        for (scale, stroke) in [(1., 1.), (1.25, 1.), (1.5, 1.), (1.75, 2.), (2., 2.)] {
            let inset = inset_padding(scale) + stroke / scale;
            assert_eq!(ROW_RADIUS + ISLAND_GAP, ISLAND_RADIUS);
            assert_eq!(240. - 2. * (ISLAND_GAP + inset), 220.);
        }
    }

    #[test]
    fn slide_runs_once_per_floating_opening_across_tab_changes() {
        let mut model = SidebarModel::default();
        let mut slide = OverlaySlide::default();
        let start = Instant::now();
        let docked = model.placement();
        model.set_pinned(false);
        let floating = model.placement();
        slide.transition(docked, floating);
        assert_eq!(slide.offset(start, false), Some(-SLIDE_DISTANCE));
        model.rail(SidebarTab::Outline);
        slide.transition(floating, model.placement());
        assert_eq!(
            slide.offset(start + SLIDE_DURATION / 2, false),
            Some(-SLIDE_DISTANCE / 2.)
        );
        assert_eq!(slide.offset(start + SLIDE_DURATION, false), None);
        model.rail(SidebarTab::Symbols);
        slide.transition(floating, model.placement());
        assert_eq!(slide.offset(start + SLIDE_DURATION, false), None);

        model.dismiss_overlay();
        let hidden = model.placement();
        slide.transition(floating, hidden);
        model.toggle();
        slide.transition(hidden, model.placement());
        assert_eq!(
            slide.offset(start + SLIDE_DURATION, false),
            Some(-SLIDE_DISTANCE)
        );
        model.set_pinned(true);
        slide.transition(floating, model.placement());
        assert_eq!(slide.offset(start + SLIDE_DURATION, false), None);
    }

    #[test]
    fn pinned_reopen_and_reduced_motion_are_static() {
        let mut model = SidebarModel::default();
        let mut slide = OverlaySlide::default();
        let now = Instant::now();
        model.toggle();
        let hidden = model.placement();
        model.toggle();
        let docked = model.placement();
        slide.transition(hidden, docked);
        assert_eq!(slide.offset(now, false), None);
        model.fit(160.);
        let collapsed = model.placement();
        model.rail(SidebarTab::Files);
        slide.transition(collapsed, model.placement());
        assert_eq!(slide.offset(now, true), None);
        assert_eq!(slide.offset(now, false), None);
    }

    #[test]
    fn dragging_anywhere_in_the_margin_preserves_the_grab_point() {
        let mut model = SidebarModel::default();
        let width = model.placement().occupied_width();
        for inset in [0., ISLAND_GAP / 2., ISLAND_GAP] {
            let x = px(width - inset);
            let drag = Resize {
                width,
                pointer_x: x,
            };
            assert_eq!(drag.width_at(x), width);
            model.resize(drag.width_at(x + px(19.)));
            assert_eq!(model.placement().occupied_width(), width + 19.);
            model.resize(drag.width_at(x + px(500.)));
            assert_eq!(model.placement().occupied_width(), 400.);
            model.resize(drag.width_at(x - px(500.)));
            assert_eq!(model.placement().occupied_width(), 184.);
        }
    }
}
