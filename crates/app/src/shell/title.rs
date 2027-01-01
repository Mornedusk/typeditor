//! Shared menu commands for the native macOS menu and inline desktop menus.
use super::*;
use chrome::icon;
use gpui_base::ElementExt;
use menus::{Command, ContextMenu, MenuRow};

// One entry per title slot and window. A project badge must not evict
// the extension measurement on every frame.
#[derive(Default)]
pub(super) struct Widths {
    extension: Width,
    badge: Width,
}

#[derive(Default)]
pub(super) struct Width(std::cell::RefCell<Option<Measurement>>);

struct Measurement {
    text: SharedString,
    scale: u32,
    size: u32,
    font: Font,
    width: Pixels,
}

impl Width {
    pub fn measure(&self, w: &Window, text: &str, size: f32, run: TextRun) -> Pixels {
        let scale = w.scale_factor().to_bits();
        let mut slot = self.0.borrow_mut();
        if let Some(hit) = slot.as_ref()
            && hit.scale == scale
            && hit.size == size.to_bits()
            && hit.font == run.font
            && hit.text.as_ref() == text
        {
            return hit.width;
        }
        let text = SharedString::from(text.to_owned());
        let width = w
            .text_system()
            .shape_line(text.clone(), px(size), std::slice::from_ref(&run), None)
            .width;
        *slot = Some(Measurement {
            text,
            scale,
            size: size.to_bits(),
            font: run.font,
            width,
        });
        width
    }
}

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

pub(super) const CONTEXTUAL_COMMANDS: [K; 4] =
    [K::ExportLatex, K::CompareFile, K::CompareSaved, K::ExitDiff];

// AppKit revalidates items by action type. This action has no listener.
#[derive(Clone, Copy, Debug, PartialEq, Action)]
#[action(no_json)]
struct UnavailableMenuCommand;

#[derive(PartialEq, Eq)]
struct NativeMenuState {
    workbench: EntityId,
    unavailable: [Option<K>; CONTEXTUAL_COMMANDS.len()],
    modal_open: bool,
}

impl Global for NativeMenuState {}

type Sections = &'static [&'static [MenuCommand]];
const GROUPS: &[(K, Sections)] = &[
    (
        K::MenuFile,
        &[
            &[
                Run(K::WelcomeNewProject),
                Run(K::OpenFolder),
                Run(K::OpenFile),
                Run(K::NewFile),
            ],
            &[Run(K::Save), Run(K::SaveAs)],
            &[Run(K::Export), Run(K::ExportLatex)],
            &[Run(K::CompareFile), Run(K::CompareSaved)],
            &[Run(K::Settings)],
        ],
    ),
    (
        K::MenuEdit,
        &[
            &[Run(K::SelectAll), Run(K::FormatDocument)],
            &[Run(K::InsertSymbol), Run(K::SidebarPackages)],
        ],
    ),
    (
        K::MenuView,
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
            &[Run(K::ExitDiff)],
        ],
    ),
    (
        K::MenuGo,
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
        K::MenuBuild,
        &[
            &[Run(K::Compile), Run(K::StopCompile)],
            &[Run(K::SwitchMainEntry)],
            &[Run(K::DrawerProblems), Run(K::DrawerBuildLog)],
            &[Run(K::Export)],
        ],
    ),
    (
        K::MenuHelp,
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
                K::WelcomeNewProject => "new-folder",
                K::OpenFolder => "folder-open",
                K::OpenFile => "document",
                K::NewFile => "new-file",
                K::Save => "save",
                K::SaveAs => "save-as",
                K::Export | K::ExportPdf | K::ExportLatex => "export",
                K::CompareFile | K::CompareSaved => "diff",
                K::ExitDiff => "close",
                K::Settings => "settings",
                K::FormatDocument => "format",
                K::SelectAll => "select-all",
                K::ToggleInlineMath => "inline-math",
                K::ToggleMinimap => "minimap",
                K::CommandPalette => "search",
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
            About => K::About,
            Back => K::HistoryBack,
            Forward => K::HistoryForward,
            Assistant => K::ToggleAssistant,
            Run(K::NewFile) => K::NewDocument,
            Run(K::ToggleSidebar) => K::ToggleLeft,
            Run(K::ToggleDrawer) => K::ToggleBottom,
            Run(K::TogglePreview) => K::ToggleLive,
            Run(key @ (K::OpenFile | K::OpenFolder | K::Export | K::SaveAs)) => {
                return format!("{}…", self.t(key));
            }
            Run(k) => k,
        };
        self.t(label)
    }
    pub(super) fn install_menus(&self, cx: &mut Cx) {
        if cfg!(target_os = "macos") {
            let state = self.native_menu_state(cx);
            let app = Menu::new(self.t(K::AppName))
                .items([MenuItem::action(self.t(K::Settings), Run(K::Settings))]);
            let groups = GROUPS.iter().map(|(label, items)| {
                Menu::new(self.t(*label)).items(commands(items).flat_map(|(divider, op)| {
                    let disabled = matches!(op, Run(k) if state.unavailable.contains(&Some(k))
                        || (state.modal_open && CONTEXTUAL_COMMANDS.contains(&k)));
                    let label = self.menu_label(op);
                    let item = if disabled {
                        MenuItem::action(label, UnavailableMenuCommand).disabled(true)
                    } else {
                        MenuItem::action(label, op)
                    };
                    divider.then(MenuItem::separator).into_iter().chain([item])
                }))
            });
            cx.set_menus(std::iter::once(app).chain(groups));
            cx.set_global(state);
        }
    }
    fn native_menu_state(&self, cx: &Cx) -> NativeMenuState {
        NativeMenuState {
            workbench: cx.entity_id(),
            unavailable: self.unavailable_contextual_commands(cx),
            modal_open: self.overlay.modal.is_some(),
        }
    }
    pub(super) fn unavailable_contextual_commands(
        &self,
        cx: &App,
    ) -> [Option<K>; CONTEXTUAL_COMMANDS.len()] {
        CONTEXTUAL_COMMANDS.map(|key| (!self.contextual_command_available(key, cx)).then_some(key))
    }
    pub(super) fn contextual_command_available(&self, key: K, cx: &App) -> bool {
        match key {
            K::ExportLatex => self.session.project.is_some() && !self.session.export.busy(),
            K::CompareFile | K::CompareSaved | K::ExitDiff => self.diff_available(key, cx),
            _ => true,
        }
    }
    fn available(&self, command: MenuCommand, cx: &App) -> bool {
        match command {
            Back => self.nav.history.adjacent(-1).is_some(),
            Forward => self.nav.history.adjacent(1).is_some(),
            Run(K::StopCompile) => self.compiling(),
            Run(key @ (K::ExportLatex | K::CompareFile | K::CompareSaved | K::ExitDiff)) => {
                self.contextual_command_available(key, cx)
            }
            About
            | Assistant
            | Run(
                K::OpenFolder
                | K::OpenFile
                | K::NewFile
                | K::WelcomeNewProject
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
        if self.overlay.modal.is_some() || !self.available(*command, cx) {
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
    fn main_menu_button(&self, folded_project: bool, cx: &mut Cx) -> Div {
        // Track the actual button, including the macOS traffic-light inset and
        // the second toolbar line in narrow windows. Keyboard opens need no pointer.
        let anchor = std::rc::Rc::new(std::cell::Cell::new(Point::default()));
        let position = anchor.clone();
        div()
            .flex_shrink_0()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(button) = bounds.first() {
                    position.set(button.bottom_left() + point(px(0.), px(4.)));
                }
            })
            .child(
                self.toolbar_button("main-menu", self.t(K::MoreMenus), cx, move |s, w, cx| {
                    let categories = GROUPS.iter().map(|&(label, sections)| {
                        let mut rows = commands(sections)
                            .map(|(divider, op)| {
                                s.command_row(op, s.menu_label(op), cx).divider(divider)
                            })
                            .collect::<Vec<_>>();
                        if folded_project && label == K::MenuFile {
                            rows.push(
                                s.command_row(Run(K::ExportPdf), s.t(K::ExportPdf), cx)
                                    .divider(true),
                            );
                            rows.extend(s.recent_projects());
                        }
                        MenuRow::new(s.t(label), None, Command::Category(label, rows))
                    });
                    s.open_menu(ContextMenu::new(anchor.get(), categories), w, cx)
                })
                .child(icon("menu", 16., self.ui().text_primary)),
            )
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
            .enabled(self.available(op, cx))
            .checked(self.checked(op, cx))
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

    pub(super) fn title(&self, width: f32, w: &Window, cx: &mut Cx) -> impl IntoElement + use<> {
        // Native menu validation checks the action type, which is shared by all
        // MenuCommand variants. Refresh contextual items when their state changes.
        if cfg!(target_os = "macos")
            && w.is_window_active()
            && cx.try_global::<NativeMenuState>() != Some(&self.native_menu_state(cx))
        {
            cx.defer_in(w, |s, w, cx| {
                if w.is_window_active()
                    && cx.try_global::<NativeMenuState>() != Some(&s.native_menu_state(cx))
                {
                    s.install_menus(cx);
                }
            });
        }
        let ui = self.ui();
        let available = toolbar_available(width, w, cx);
        let bar = TitleBar::new()
            .h(px(METRICS.title_bar_height))
            .bg(rgb(ui.bg_window))
            .text_color(rgb(ui.text_primary))
            .when(cfg!(target_os = "linux"), |bar| bar.pl_0())
            .border_b_0()
            .on_close_window(cx.listener(|s, _, w, cx| {
                if s.can_close(w, cx) {
                    w.remove_window()
                }
            }));
        let tools = MainToolbar {
            shell: cx.entity(),
            plan: ToolbarPlan::fit(available),
        };
        if available < 0. {
            col()
                .child(bar)
                .child(
                    row()
                        .h(px(METRICS.title_bar_height))
                        .when(!cfg!(target_os = "linux"), |row| row.pl(px(12.)))
                        .child(tools),
                )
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
    fn manual_compiling(&self) -> bool {
        self.session
            .project
            .as_ref()
            .is_some_and(|p| p.manual_compile.is_some())
            && self.compiling()
    }
    pub(super) fn stop_compile(&mut self, cx: &mut Cx) {
        let Some(p) = self.session.project.as_mut() else {
            return;
        };
        let status = p.compiler.status();
        if status.running.is_none() && status.pending.is_none() {
            p.manual_compile = None;
            return;
        }
        if let Err(e) = p.compiler.cancel() {
            self.session.drawer.compiler_failure(p.wanted, &e);
            self.notify_error(K::CompileFailed, e, cx);
            return;
        }
        p.manual_compile = None;
        p.deferred = true;
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| v.set_compile_deferred(true, cx));
        }
        cx.notify()
    }
    fn build_button(&self, control: BuildControl, cx: &mut Cx) -> Stateful<Div> {
        let key = if control == BuildControl::Stop {
            K::StopCompile
        } else {
            K::Compile
        };
        let duration = self
            .session
            .project
            .as_ref()
            .and_then(|p| p.latest.as_ref())
            .map_or_else(|| "—".into(), |b| self.tr.fmt_compile_ms(b.compile_ms));
        let tip = format!(
            "{} · {} · {}",
            self.toolbar_tip(Run(key)),
            self.tr.text(self.settings.mode_key()),
            duration
        );
        let id = if control == BuildControl::Stop {
            "build-stop"
        } else {
            "build-action"
        };
        let (glyph, fill) = control.style(self.theme.mode());
        let palette = self.theme.mode().surfaces();
        let button = self.toolbar_button(id, tip, cx, move |s, w, cx| s.command(key, w, cx));
        if let Some(fill) = fill {
            // Keep the active fill under the pointer, inside the keyboard focus ring.
            button.child(
                row()
                    .size_full()
                    .justify_center()
                    .rounded(px(TAB_RADIUS))
                    .bg(rgb(fill))
                    .child(icon(glyph, 16., palette.primary_button_fg)),
            )
        } else {
            button.child(icon(glyph, 16., palette.emerald))
        }
    }
    fn toolbar_tip(&self, op: MenuCommand) -> String {
        let mut label = self.menu_label(op);
        if let Some(keys) = op.shortcut() {
            label.push_str(" · ");
            label.push_str(&keys);
        }
        label
    }

    // GPUI's delayed tooltip path calls Window::refresh even at zero delay,
    // bypassing every cached pane. Publish the instant hint from the hovered
    // button's prepaint instead. Only enter/leave changes the workbench.
    fn title_hint(&self, button: Stateful<Div>, label: String, cx: &mut Cx) -> Stateful<Div> {
        let id = Element::id(&button).expect("stateful toolbar button");
        let label = SharedString::from(label);
        let mut button = button.role(Role::Button).aria_label(label.clone());
        if let Some((active, hint)) = &self.layout.title_hint
            && *active == id
        {
            let hint = hint.clone();
            button = button
                .capture_any_mouse_down(cx.listener(|s, _, _, cx| {
                    s.layout.title_hint = None;
                    cx.notify();
                }))
                .on_prepaint(move |bounds, w, _| {
                    if bounds.contains(&hint.mouse_position) {
                        w.set_tooltip(hint);
                    }
                });
        }
        button.on_hover(cx.listener(move |s, hovered: &bool, w, cx| {
            if *hovered {
                s.layout.title_hint = Some((
                    id.clone(),
                    AnyTooltip {
                        view: Tooltip::new(label.clone()).build(w, cx),
                        mouse_position: w.mouse_position(),
                        check_visible_and_update: std::rc::Rc::new(|_, _, _| true),
                    },
                ));
            } else if s
                .layout
                .title_hint
                .as_ref()
                .is_some_and(|(active, _)| *active == id)
            {
                s.layout.title_hint = None;
            } else {
                return;
            }
            cx.notify();
        }))
    }

    fn toolbar_button(
        &self,
        id: &'static str,
        tip: String,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.action(id, "", false, cx, run)
            .debug_selector(move || id.into())
            .map(|button| self.title_hint(button, tip, cx))
            .tab_index(0)
            .size(px(BUTTON))
            .rounded(px(TAB_RADIUS))
            .p_0()
    }

    fn recent_projects(&self) -> impl Iterator<Item = MenuRow> {
        self.settings.recent.iter().enumerate().map(|(i, p)| {
            MenuRow::new(
                p.display().to_string(),
                Some("folder"),
                Command::Recent(p.clone()),
            )
            .divider(i == 0)
        })
    }
    fn switch_project(&mut self, w: &mut Window, cx: &mut Cx) {
        let rows = self.recent_projects().chain([
            self.command_row(Run(K::OpenFolder), self.t(K::OpenFolder), cx)
                .divider(true),
            self.command_row(Run(K::OpenFile), self.t(K::OpenFile), cx),
        ]);
        self.open_menu(toolbar_menu(w, rows), w, cx)
    }

    fn target_menu(&mut self, w: &mut Window, cx: &mut Cx) {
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
        const EXT: &str = ".typ";
        let text = plan.target > BUTTON
            && self
                .layout
                .title_widths
                .extension
                .measure(w, EXT, 12., w.text_style().to_run(EXT.len()))
                .ceil()
                <= px(plan.target - 48.);
        let tip = format!(
            "{} · {}",
            self.t(K::SwitchMainEntry),
            project.root().join(project.main()).display()
        );
        self.toolbar_button("title-target", tip, cx, Self::target_menu)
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
                let label = self.t(match key {
                    K::LayoutWrite => K::LayoutWriteShort,
                    _ => key,
                });
                self.panel_toggle(
                    ("toolbar-layout", key as usize),
                    active,
                    ui.bg_sidebar,
                    cx,
                    move |s, w, cx| s.command(key, w, cx),
                )
                .debug_selector(move || format!("title-{key:?}"))
                .map(|button| self.title_hint(button, self.toolbar_tip(op), cx))
                .tab_index(0)
                .h(px(24.))
                .w(px(if text { 48. } else { 24. }))
                .p_0()
                .rounded(px(TAB_RADIUS))
                .text_size(px(12.))
                .when(active, |d| {
                    d.font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(ui.text_primary))
                })
                .map(|d| {
                    if text {
                        d.child(label)
                    } else {
                        d.child(icon(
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
                self.toolbar_button("title-more", self.t(K::MoreMenus), cx, |s, w, cx| {
                    let mut rows = LAYOUTS.map(|k| s.command_row(Run(k), s.t(k), cx)).to_vec();
                    rows.extend(
                        PANELS
                            .into_iter()
                            .enumerate()
                            .map(|(i, op)| s.command_row(op, s.menu_label(op), cx).divider(i == 0)),
                    );
                    s.open_menu(toolbar_menu(w, rows), w, cx);
                })
                .child(icon("more-horizontal", 16., palette.neutral)),
            );
        }
        group.child(row().gap(px(2.)).children(PANELS.map(|op| {
            let glyph = op.glyph();
            let enabled = self.available(op, cx);
            let active = enabled && self.checked(op, cx);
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
            .map(|button| self.title_hint(button, self.toolbar_tip(op), cx))
            .size(px(BUTTON))
            .p_0()
            .rounded(px(TAB_RADIUS))
            .child(icon(
                glyph,
                16.,
                if !enabled {
                    ui.text_muted
                } else if op == Assistant && self.assistant_signal().is_none() {
                    palette.violet
                } else {
                    palette.neutral
                },
            ))
        })))
    }

    fn workspace_title(&self, plan: ToolbarPlan, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let mut left = row()
            .flex_shrink_0()
            // Keep the brand clear of the left controls, including on the welcome screen.
            .when(cfg!(target_os = "linux"), |left| {
                left.pl(px(LINUX_TOOLBAR_PADDING))
            })
            .gap(px(8.))
            .child(
                div()
                    .debug_selector(|| "title-brand-mark".into())
                    .flex_shrink_0()
                    .child(assets::BrandMark(BRAND_EDGE)),
            )
            .child(self.main_menu_button(plan.project == 0. && self.session.project.is_some(), cx));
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
                    welcome::project_badge(&project_name, Some(&self.layout.title_widths.badge), w)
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
        let running = self.manual_compiling();
        let mut right = row().flex_shrink_0().gap(px(4.));
        if !plan.minimal {
            right = right.child(self.target_button(project, plan, state, w, cx));
        }
        right = if running {
            right
                .child(self.build_button(BuildControl::Rebuild, cx))
                .child(self.build_button(BuildControl::Stop, cx))
        } else {
            right.child(self.build_button(BuildControl::Run, cx))
        };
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

#[derive(Clone, Copy, PartialEq)]
enum BuildControl {
    Run,
    Rebuild,
    Stop,
}

impl BuildControl {
    fn style(self, mode: ThemeMode) -> (&'static str, Option<u32>) {
        match self {
            Self::Run => ("play-outline", None),
            Self::Rebuild => (
                "rebuild",
                Some(match mode {
                    ThemeMode::Dark => 0x2E7D4F,
                    ThemeMode::Light => 0x2A824E,
                }),
            ),
            Self::Stop => ("stop", Some(0xC64C56)),
        }
    }
}

const BUTTON: f32 = 26.;
const BRAND_EDGE: f32 = 24.;
const BRAND_MENU: f32 = BRAND_EDGE + 8. + BUTTON;
const MINIMAL_WIDTH: f32 = BRAND_MENU + 32. + BUTTON * 2. + 4. + 8.;
const LINUX_TOOLBAR_PADDING: f32 = 12.;
const LAYOUTS: [K; 3] = [K::LayoutSplit, K::LayoutWrite, K::LayoutReview];
const PANELS: [MenuCommand; 4] = [
    Run(K::ToggleSidebar),
    Run(K::ToggleDrawer),
    Run(K::TogglePreview),
    Assistant,
];

fn toolbar_menu(w: &Window, rows: impl IntoIterator<Item = MenuRow>) -> ContextMenu {
    ContextMenu::new(
        point(
            w.mouse_position().x,
            super::content_bounds(w).top() + px(METRICS.title_bar_height),
        ),
        rows,
    )
}

fn toolbar_available(width: f32, w: &Window, _cx: &App) -> f32 {
    // TitleBar adds 0.75rem in fullscreen, after the left controls on Linux.
    let fullscreen_inset = if w.is_fullscreen() {
        f32::from(rems(0.75).to_pixels(w.rem_size()))
    } else {
        0.
    };
    #[cfg(target_os = "linux")]
    let reserve = LINUX_TOOLBAR_PADDING
        + if matches!(w.window_decorations(), Decorations::Client { .. }) {
            linux_controls_width(
                _cx.button_layout()
                    .unwrap_or_else(WindowButtonLayout::linux_default),
                w.window_controls(),
            )
        } else {
            0.
        };
    #[cfg(not(target_os = "linux"))]
    let reserve = if cfg!(target_os = "macos") { 80. } else { 144. };

    // The Linux reserve includes the toolbar's padding and both control groups.
    width - MINIMAL_WIDTH - reserve - fullscreen_inset
}

#[cfg(any(test, target_os = "linux"))]
fn linux_controls_width(layout: WindowButtonLayout, supported: WindowControls) -> f32 {
    let count = layout
        .left
        .into_iter()
        .chain(layout.right)
        .flatten()
        .filter(|button| match button {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        })
        .count();
    count as f32 * f32::from(gpui_component::TITLE_BAR_HEIGHT)
}

#[derive(IntoElement)]
struct MainToolbar {
    shell: Entity<Workbench>,
    plan: ToolbarPlan,
}
impl RenderOnce for MainToolbar {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        self.shell
            .update(cx, |s, cx| s.workspace_title(self.plan, w, cx))
    }
}

// All widths are logical pixels. Reserve a drag strip and both native edges
// before laying out the two fixed groups. Only the strip takes surplus space.
#[derive(Clone, Copy, Debug)]
struct ToolbarPlan {
    project: f32,
    target: f32,
    layout: f32,
    minimal: bool,
}
impl ToolbarPlan {
    fn fit(available: f32) -> Self {
        // Budget both build buttons even when idle, so starting a build
        // never folds a project or a group of utility controls.
        for (project, target, layout) in [(164., 140., 152.), (128., 110., 80.), (80., 80., BUTTON)]
        {
            let left = 8. + project;
            let right = target + 4. + BUTTON + 4. + 12. + layout + 12. + 142.;
            if left + right <= available {
                return Self {
                    project,
                    target,
                    layout,
                    minimal: false,
                };
            }
        }
        Self {
            project: 0.,
            target: BUTTON,
            layout: 0.,
            minimal: available < 2. * (BUTTON + 4.) + 12. + 2. * BUTTON + 6.,
        }
    }
}

/// Hold the single-flight scheduler between requests so even tiny documents
/// stay pending for a full GPUI frame. Dropping the sender releases the lane.
#[cfg(all(test, feature = "desktop", debug_assertions))]
pub(super) fn hold_compile_lane() -> crossbeam_channel::Sender<()> {
    struct Barrier {
        started: crossbeam_channel::Sender<()>,
        resume: crossbeam_channel::Receiver<()>,
    }
    impl WorldProvider for Barrier {
        fn freeze(&self, _: BuildId) -> Result<Arc<dyn FrozenWorld>, ServiceError> {
            self.started.send(()).expect("scheduler started");
            let _ = self.resume.recv();
            Err(ServiceError::Stale)
        }
        fn validate_read_set(
            &self,
            _: &dyn FrozenWorld,
            _: CompileOutcome,
        ) -> Result<ReadSetStatus, ServiceError> {
            unreachable!("no frozen world")
        }
    }
    let (started, ready) = crossbeam_channel::bounded(1);
    let (release, resume) = crossbeam_channel::bounded(0);
    let compiler = Compiler::new(Arc::new(Barrier { started, resume })).expect("compiler");
    compiler
        .request(BuildId::default(), BuildTrigger::Refresh)
        .expect("request");
    ready
        .recv_timeout(Duration::from_secs(30))
        .expect("scheduler");
    release
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, History, TabId, commands};
    #[test]
    fn toolbar_breakpoints_preserve_complete_groups_and_a_drag_strip() {
        for (available, expected) in [
            (664., (164., 140., 152.)),
            (663., (128., 110., 80.)),
            (526., (128., 110., 80.)),
            (525., (80., 80., 26.)),
            (394., (80., 80., 26.)),
            (393., (0., 26., 0.)),
            (130., (0., 26., 0.)),
        ] {
            let plan = super::ToolbarPlan::fit(available);
            assert_eq!((plan.project, plan.target, plan.layout), expected);
            assert!(!plan.minimal);
        }
        assert!(super::ToolbarPlan::fit(129.).minimal);

        // The documented windowed samples use the Windows reserve of 144px.
        for (width, expected) in [
            (1320., (164., 140., 152.)),
            (900., (128., 110., 80.)),
            (760., (80., 80., 26.)),
            (680., (0., 26., 0.)),
            (428., (0., 26., 0.)),
        ] {
            let plan = super::ToolbarPlan::fit(width - 144. - 154.);
            assert_eq!((plan.project, plan.target, plan.layout), expected);
            assert!(!plan.minimal);
        }
        assert!(super::ToolbarPlan::fit(427. - 144. - 154.).minimal);
    }

    #[test]
    fn linux_reserves_only_configured_and_supported_buttons_on_both_edges() {
        use super::linux_controls_width;
        use gpui::{WindowButton::*, WindowButtonLayout, WindowControls};

        for (layout, expected_widths) in [
            (
                WindowButtonLayout {
                    left: [None; 3],
                    right: [Some(Minimize), Some(Maximize), Some(Close)],
                },
                [102., 68., 68., 34.],
            ),
            (
                WindowButtonLayout {
                    left: [Some(Close), Some(Minimize), None],
                    right: [Some(Maximize), None, None],
                },
                [102., 68., 68., 34.],
            ),
            (
                WindowButtonLayout {
                    left: [Some(Close), Some(Maximize), None],
                    right: [None; 3],
                },
                [68., 68., 34., 34.],
            ),
            (
                WindowButtonLayout {
                    left: [None; 3],
                    right: [Some(Minimize), None, None],
                },
                [34., 0., 34., 0.],
            ),
            (
                WindowButtonLayout {
                    left: [None; 3],
                    right: [None; 3],
                },
                [0.; 4],
            ),
        ] {
            for ((minimize, maximize), width) in
                [(true, true), (false, true), (true, false), (false, false)]
                    .into_iter()
                    .zip(expected_widths)
            {
                assert_eq!(
                    linux_controls_width(
                        layout,
                        WindowControls {
                            minimize,
                            maximize,
                            ..WindowControls::default()
                        }
                    ),
                    width,
                    "{layout:?} minimize={minimize} maximize={maximize}",
                );
            }
        }
    }

    #[test]
    fn caption_control_foreground_contrasts_with_both_titlebar_backgrounds() {
        use super::super::tests::contrast;
        use super::{Theme, ThemeMode, ThemeProvider};

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let ui = theme.ui();
            assert!(contrast(ui.text_primary, ui.bg_window) >= 4.5);
        }
    }

    #[test]
    fn build_controls_use_outline_at_rest_and_filled_rebuild_and_stop() {
        use super::super::tests::contrast;
        use super::{BuildControl::*, Theme, ThemeMode, ThemeProvider};
        for (mode, fill) in [(ThemeMode::Dark, 0x2E7D4F), (ThemeMode::Light, 0x2A824E)] {
            assert_eq!(Run.style(mode), ("play-outline", None));
            assert_eq!(Rebuild.style(mode), ("rebuild", Some(fill)));
            assert_eq!(Stop.style(mode), ("stop", Some(0xC64C56)));
            let stop = Stop.style(mode).1.expect("stop fill");
            assert_eq!(mode.surfaces().primary_button_fg, 0xFFFFFF);
            assert!(contrast(mode.surfaces().primary_button_fg, stop) >= 4.5);
            assert!(contrast(stop, Theme::new(mode).ui().bg_window) >= 3.);
        }
    }
    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn toolbar_scales_without_colliding_with_native_controls() {
        use super::super::tests::{WORKFLOW, project_window};
        use gpui::{px, size};
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        if cfg!(target_os = "linux") {
            let handle = v.update(|w, _| w.window_handle());
            app.simulate_window_decorations_change(
                handle,
                gpui::Decorations::Client {
                    tiling: gpui::Tiling::tiled(),
                },
            );
            v.run_until_parked();
        }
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
                // A snapped right edge is origin + width, which can differ
                // from the next origin by a floating-point rounding error.
                let physical = |edge: gpui::Pixels| (f32::from(edge) * scale).round();
                // The default Linux CSD reserve permits the full toolbar at 932px.
                for width in [1440., 1180., 932., 931., 900., 850., 680.] {
                    v.simulate_resize(size(px(width), px(760.)));
                    v.run_until_parked();
                    let (content, linux_client, frame_right, button_width, right_padding) = v
                        .update(|w, _| {
                            let content = super::super::content_bounds(w);
                            (
                                content,
                                cfg!(target_os = "linux")
                                    && matches!(
                                        w.window_decorations(),
                                        gpui::Decorations::Client { .. }
                                    ),
                                w.pixel_snap(content.right()),
                                w.pixel_snap(gpui_component::TITLE_BAR_HEIGHT),
                                w.pixel_snap(px(8.)),
                            )
                        });
                    // The GPUI test platform has no desktop layout override and supports all buttons.
                    let caption_left = if cfg!(target_os = "macos") { 80. } else { 12. };
                    assert_eq!(linux_client, cfg!(target_os = "linux"));
                    let button_count = if cfg!(target_os = "windows") || linux_client {
                        3.
                    } else {
                        0.
                    };
                    // GPUI snaps the declared width of each button before flex layout.
                    let edge = frame_right - button_width * button_count;
                    let toolbar_right = physical(edge) - physical(right_padding);
                    let content_width = f32::from(content.size.width);
                    let reserve = if cfg!(target_os = "macos") {
                        80.
                    } else if cfg!(target_os = "linux") {
                        12. + 34. * button_count
                    } else {
                        144.
                    };
                    let super::ToolbarPlan {
                        project,
                        target,
                        layout,
                        minimal,
                    } = super::ToolbarPlan::fit(content_width - 154. - reserve);
                    assert!(!minimal);
                    let drag = v.debug_bounds("title-drag-space").expect("drag region");
                    assert!(drag.size.width >= px(31.5), "{width} {scale} {drag:?}");
                    let brand = v.debug_bounds("title-brand-mark").expect("brand");
                    assert_eq!(brand.size, size(px(24.), px(24.)));
                    assert_eq!(physical(brand.top()), physical(content.top() + px(8.)));
                    assert_eq!(
                        physical(brand.left()),
                        physical(content.left() + px(caption_left))
                    );
                    let menu = v.debug_bounds("main-menu").expect("hamburger");
                    for extent in [menu.size.width, menu.size.height] {
                        assert!((physical(extent) - super::BUTTON * scale).abs() <= 0.5);
                    }
                    assert!((menu.left() - brand.right() - px(8.)).abs() <= px(1.));
                    assert!(physical(menu.right()) <= physical(drag.left()));
                    assert_eq!(v.debug_bounds("switch-project").is_some(), project > 0.);
                    assert!(v.debug_bounds("title-menu-strip").is_none());
                    assert!(v.debug_bounds("title-compile-mode").is_none());
                    let mut last = drag.right();
                    for (id, expected) in [
                        ("title-target", target),
                        ("build-action", 26.),
                        ("title-export", 26.),
                        ("title-layout", layout),
                        ("search-everywhere", 26.),
                        (
                            "title-toggle-left-panel",
                            if layout > 0. { 26. } else { 0. },
                        ),
                        (
                            "title-toggle-bottom-panel",
                            if layout > 0. { 26. } else { 0. },
                        ),
                        (
                            "title-toggle-preview-panel",
                            if layout > 0. { 26. } else { 0. },
                        ),
                        ("title-toggle-assistant", if layout > 0. { 26. } else { 0. }),
                        ("title-more", if layout == 0. { 26. } else { 0. }),
                    ] {
                        let bounds = v.debug_bounds(id);
                        if expected == 0. {
                            assert!(bounds.is_none(), "{id}");
                            continue;
                        }
                        let bounds = bounds.expect(id);
                        assert!(
                            physical(bounds.left()) >= physical(last)
                                && physical(bounds.right()) <= toolbar_right,
                            "{width} {id} {bounds:?} after {last:?}"
                        );
                        assert!(
                            (bounds.size.width - px(expected)).abs() <= px(1.),
                            "{width} {scale} {id} {bounds:?}"
                        );
                        assert!(
                            (bounds.center().y - content.top() - px(20.)).abs() <= px(0.5),
                            "{width} {scale} {id} {bounds:?}"
                        );
                        last = bounds.right();
                    }
                    let clearance = physical(edge) - physical(last);
                    assert!(
                        (clearance - 8. * scale).abs() <= 0.5,
                        "{width} {scale}: right clearance is {clearance} device pixels"
                    );
                    if project > 0. {
                        let badge = v.debug_bounds("title-project-badge").expect("badge");
                        let switch = v.debug_bounds("switch-project").expect("project");
                        assert!((switch.left() - menu.right() - px(8.)).abs() <= px(1.));
                        assert!(
                            physical(switch.right()) <= physical(drag.left())
                                && badge.left() >= switch.left()
                        );
                        assert_eq!(badge.size, size(px(20.), px(20.)));
                        assert!((switch.size.width - px(project)).abs() <= px(1.));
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
    fn watch_keeps_the_run_button_and_target_still_until_manual_compile() {
        use super::super::tests::{WORKFLOW, project_window, wait};
        use super::{K, Run};
        use gpui::{px, size};
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("A");
        let hold = super::hold_compile_lane();
        let target = v.debug_bounds("title-target").expect("target");
        let run = v.debug_bounds("build-action").expect("run");
        let export = v.debug_bounds("title-export").expect("export");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.editor()
                    .expect("editor")
                    .update(cx, |e, cx| assert!(e.insert_text(Some(0..1), "BC", w, cx)));
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            let p = s.session.project.as_ref().expect("project");
            assert_eq!(p.compiler.status().pending, Some(p.wanted));
            assert_eq!(p.manual_compile, None);
            assert!(!s.manual_compiling());
            assert!(s.available(Run(K::StopCompile), cx));
        });
        assert_eq!(v.debug_bounds("title-target"), Some(target));
        assert_eq!(v.debug_bounds("build-action"), Some(run));
        assert!(v.debug_bounds("build-stop").is_none());
        assert_eq!(
            v.debug_bounds("target-status").expect("busy").size,
            size(px(5.), px(5.))
        );

        v.simulate_click(run.center(), Default::default());
        v.run_until_parked();
        let rebuild = v.debug_bounds("build-action").expect("rebuild");
        let stop = v.debug_bounds("build-stop").expect("stop");
        assert_eq!(stop.size, size(px(26.), px(26.)));
        assert_eq!(rebuild.size, stop.size);
        assert_eq!(stop.left() - rebuild.right(), px(4.));
        assert_eq!(v.debug_bounds("title-export"), Some(export));
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let p = s.session.project.as_ref().expect("project");
                assert_eq!(p.manual_compile, Some((p.wanted, 3)));
                assert!(s.manual_compiling());
                drop(hold);
                let next = wait(p, p.wanted);
                assert_eq!(p.manual_compile, Some((next.id, next.request_ticket)));
                // Even before GPUI handles the wake, an idle compiler paints Run.
                assert!(!s.manual_compiling());
                s.refresh_project(w, cx);
                assert_eq!(
                    s.session.project.as_ref().expect("project").manual_compile,
                    None
                );
            })
        });
        v.run_until_parked();
        assert_eq!(v.debug_bounds("title-target"), Some(target));
        assert!(v.debug_bounds("build-stop").is_none());
        app.quit();
    }

    #[test]
    fn menu_sections_and_icons_match_native_and_compact_order() {
        for ((_, groups), (len, starts)) in GROUPS.iter().zip([
            (11, &[4, 6, 8, 10][..]),
            (4, &[2]),
            (11, &[4, 7, 10]),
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
        let (file, groups) = GROUPS.first().expect("File menu");
        assert_eq!(*file, super::K::MenuFile);
        let first = commands(groups).next().expect("first File command");
        assert_eq!(first, (false, super::Run(super::K::WelcomeNewProject)));
        assert_eq!(first.1.glyph(), "new-folder");
        for (key, menu, glyph) in [
            (super::K::ExportLatex, super::K::MenuFile, "export"),
            (super::K::CompareFile, super::K::MenuFile, "diff"),
            (super::K::CompareSaved, super::K::MenuFile, "diff"),
            (super::K::ExitDiff, super::K::MenuView, "close"),
        ] {
            let item = super::Run(key);
            let mut matches = GROUPS.iter().flat_map(|&(menu, groups)| {
                commands(groups)
                    .filter(move |&(_, op)| op == item)
                    .map(move |_| menu)
            });
            assert_eq!(matches.next(), Some(menu));
            assert_eq!(matches.next(), None);
            assert_eq!(item.glyph(), glyph);
        }
        let (help, groups) = GROUPS.last().expect("Help menu");
        assert_eq!(*help, super::K::MenuHelp);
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
    fn menu_uses_canonical_overrides_even_when_they_equal_builtin_chinese() {
        use super::super::{
            I18nBundle, K, Locale, Settings,
            tests::{WORKFLOW, welcome_window},
        };
        use gpui::{px, size};

        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.english = true;
        let (app, mut v, shell) = welcome_window(settings, size(px(1024.), px(680.)));
        v.update(|_, cx| {
            shell.update(cx, |s, _| {
                let commands = [
                    (K::DrawerBuildLog, "编译日志", "Build history"),
                    (K::JumpToPreview, "跳转到预览", "Reveal output"),
                ];
                for (key, _, _) in commands {
                    assert_eq!(s.menu_label(super::Run(key)), key.en_us());
                }
                for use_builtin_chinese in [false, true] {
                    let catalog: std::collections::HashMap<_, _> = commands
                        .into_iter()
                        .map(|(key, chinese, custom)| {
                            (key, if use_builtin_chinese { chinese } else { custom })
                        })
                        .collect();
                    s.tr = I18nBundle::from_json(
                        Locale::Custom("test".into()),
                        &serde_json::to_string(&catalog).unwrap(),
                    )
                    .unwrap();
                    for (key, label) in catalog {
                        assert_eq!(s.menu_label(super::Run(key)), label);
                    }
                }
            });
        });
        app.quit();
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
