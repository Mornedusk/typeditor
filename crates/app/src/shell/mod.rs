//! The native shell. A project owns a single VFS and compiler. Tabs retain
//! their EditorView, while the canvas survives every layout change.
mod about;
mod ai_review;
mod assets;
mod assets_import;
mod assistant;
mod bib;
mod brand_icons;
mod build_log;
mod chat;
mod chrome;
use chrome::IconHint;
mod dialogs;
mod diff;
mod drawer;
mod find_replace;
#[path = "lsp/mod.rs"]
mod lsp_panel;
mod menus;
mod motion;
mod new_project;
mod pane_grid;
mod perf_hud;
mod status_bar;
mod surface;
mod units;
mod workspace_search;
use units::{format_bytes, format_mib};
mod explorer;
mod export;
mod headless;
mod launch;
pub use launch::run_cli;
mod closing;
mod media;
mod navigation;
mod project;
mod replay;
mod resize;
mod session;
mod settings;
mod tabs;
#[cfg(test)]
mod tests;
mod title;
mod welcome;

use dialogs::{Modal, Palette};
use drawer::Drawer;
use export::Export;
use gpui::{prelude::*, *};
use gpui_component::{
    Root, RopeExt, TitleBar,
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use project::{Opened, Overlay, Project, Start};
pub use replay::WindowReplay;
use settings::Settings;
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use typeditor_core::{
    compiler::{Compiler, MemoryStatus, Pressure},
    contracts::*,
    vfs::Vfs,
};
use typeditor_editor::{
    contracts::{EditorEvent, SyntaxMode},
    view::{
        CursorSettled, EditorContextMenuRequested, EditorDocument, EditorView, SaveAborted,
        SaveReady,
    },
};
use typeditor_export::contracts::{
    ExportFormat, ExportJobRequest, ExportOutcome, ExportProgress, ExportVersion, PdfStandard,
};
use typeditor_preview::contracts::{PaperColorMode, PreviewCommand, PreviewViewMode};
#[cfg(feature = "desktop")]
use typeditor_preview::{
    canvas::{CanvasEvent, PreviewAdmissionPolicy, PreviewCanvas},
    contracts::PreviewController,
    layout::RenderEngine,
};
use typeditor_sidebar::{
    contracts::SidebarTab,
    panels::{ImportEdit, InsertionMode, Sidebar, SidebarEvent, plan_import},
};
use typeditor_theme::tokens::{
    BUTTON_RADIUS, DIALOG_RADIUS, POPOVER_RADIUS, ROW_INSET, ROW_RADIUS, SEGMENT_TRACK_PADDING,
    SEGMENT_TRACK_RADIUS,
};
use typeditor_theme::{
    contracts::{
        I18nBundle, Locale, TAB_RADIUS, TextKey as K, ThemeMode, ThemeProvider, Translator,
        UiColorTokens,
    },
    tokens::{
        METRICS, Theme, control_hover, field_border, focus_ring, interactive_field_border,
        keyboard_focus,
    },
};

type Cx<'a> = Context<'a, Workbench>;
type Editor = Entity<EditorView>;

pub fn run(path: Option<PathBuf>) {
    run_with_replay(path, |_| {})
}

/// Deliver a connected driver once the native workbench has been created.
/// Consumers can move it to a harness thread and await a real build sample.
pub fn run_with_replay(path: Option<PathBuf>, ready: impl FnOnce(WindowReplay) + 'static) {
    run_desktop(path.map(launch::Open::Path), ready)
}

fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1340.), px(856.)),
            cx,
        ))),
        window_min_size: Some(size(px(510.), px(400.))),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

/// The workbench content area inside the shadow and frame border, in window coordinates.
fn content_bounds(w: &Window) -> Bounds<Pixels> {
    let viewport = w.viewport_size();
    let mut insets = gpui_component::window_paddings(w);
    if let Decorations::Client { tiling } = w.window_decorations() {
        let border = px(1.);
        if !tiling.top {
            insets.top += border;
        }
        if !tiling.bottom {
            insets.bottom += border;
        }
        if !tiling.left {
            insets.left += border;
        }
        if !tiling.right {
            insets.right += border;
        }
    }
    Bounds::from_corners(
        point(insets.left, insets.top),
        point(
            viewport.width - insets.right,
            viewport.height - insets.bottom,
        ),
    )
}

fn run_desktop(path: Option<launch::Open>, ready: impl FnOnce(WindowReplay) + 'static) {
    let _ = tracing_subscriber::fmt().try_init();
    let settings = Settings::load();
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            gpui_component::init(cx);
            cx.set_reduce_motion(settings.reduce);
            let theme = settings.theme();
            let bundle = settings.bundle();
            typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let task = cx.open_window(window_options(cx), move |window, cx| {
                window.set_window_title(bundle.text(K::AppName));
                let shell = cx.new(|cx| Workbench::new(settings, bundle, window, cx));
                ready(shell.read(cx).activity.replay.driver());
                let weak = shell.downgrade();
                window.on_window_should_close(cx, move |w, cx| {
                    weak.update(cx, |s, cx| s.can_close(w, cx)).unwrap_or(true)
                });
                shell.update(cx, |s, cx| {
                    window.focus(&s.focus, cx);
                    if let Some(path) = path {
                        s.open_request(path, window, cx)
                    }
                });
                cx.new(|cx| Root::new(shell, window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(e) = task.await {
                    tracing::error!("{e}");
                    cx.update(|cx| cx.quit())
                }
            })
            .detach();
            cx.activate(true);
        });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TabId {
    Text(FileId),
    Media(u64),
}

struct Tab {
    id: FileId,
    path: PathBuf,
    view: Editor,
    bib_view: settings::BibView,
    bib: Option<Entity<bib::BibManagerView>>,
    bib_focus: Option<FocusHandle>,
    disk: project::DiskStamp,
    auto_save: closing::AutoSave,
    saved: FileRev,
    conflict: bool,
    edit_conflict: bool,
    reload: session::FileReload,
    _subscriptions: Vec<Subscription>,
}
impl Tab {
    fn dirty(&self, cx: &App) -> bool {
        self.saved != self.view.read(cx).revision()
    }
}

struct WorkspaceSession {
    sidebar: Entity<Sidebar>,
    drawer: Drawer,
    export: Export,
    diff: diff::Diff,
    ai_changes: ai_review::AiChangeSet,
    project: Option<Project>,
    folder: Option<explorer::Explorer>,
    tabs: Vec<Tab>,
    citations: bib::Catalog,
    media: Vec<media::MediaTab>,
    active: Option<TabId>,
    close_queue: VecDeque<TabId>,
    closing: Option<closing::CloseTransaction>,
    close_serial: u64,
    loading: bool,
    generation: u64,
    #[cfg(feature = "desktop")]
    canvas: Option<Entity<PreviewCanvas>>,
    updates: Option<Task<()>>,
}

struct LayoutState {
    preview_visible: bool,
    window_active: bool,
    resize: Option<resize::Resize>,
    preset: LayoutPreset,
    fraction: f32,
    temporary: bool,
    tab_strip: tabs::TabStrip,
    title_widths: title::Widths,
    title_hint: Option<(ElementId, AnyTooltip)>,
    grid: pane_grid::PaneGrid,
    scale_factor: f32,
}

#[derive(Default)]
struct NavSync {
    breadcrumb: std::cell::RefCell<Option<chrome::Breadcrumb>>,
    history: title::History,
    nav_serial: u64,
    follow_serial: u64,
    settled: Option<navigation::ForwardJump>,
}

struct OverlayState {
    settings: Option<Entity<settings::SettingsModalView>>,
    restore: Option<FocusHandle>,
    hud: bool,
    modal: Option<Modal>,
    menu: Option<menus::ActiveMenu>,
    input: Entity<InputState>,
    export_input: Entity<InputState>,
    palette: Palette,
    about: about::AboutState,
    notice: Option<K>,
}

struct AssistantState {
    #[cfg(test)]
    trigger_layout: std::cell::RefCell<Option<TextLayout>>,
    open: bool,
    origin: Option<PathBuf>,
    token_serial: u64,
    chat: chat::Conversation,
    slash: Option<assistant::SlashMenu>,
    review: chat::Review,
    trace_open: bool,
    copied: bool,
    _draft_events: Subscription,
    references: HashMap<u64, assistant::Reference>,
    completion: Option<assistant::Completion>,
    draft: Entity<gpui_component::input::TextareaState>,
}

struct WelcomeState {
    tab: K,
    search: Entity<InputState>,
    wizard: Option<new_project::Wizard>,
    creating_project: bool,
}

struct ActivityState {
    frames: Entity<perf_hud::HudSamples>,
    hud: Option<Entity<perf_hud::PerfHudView>>,
    started: Instant,
    pending: bool,
    perf: PerfSnapshot,
    memory: MemoryStatus,
    replay: replay::Port,
}

pub struct Workbench {
    find: Option<Entity<find_replace::FindBarView>>,
    find_defaults: find_replace::FindDefaults,
    workspace_search: workspace_search::Controller,
    motion: motion::WorkbenchMotion,
    focus: FocusHandle,
    settings: Settings,
    theme: Theme,
    tr: I18nBundle,
    _subscriptions: Vec<Subscription>,
    session: WorkspaceSession,
    layout: LayoutState,
    nav: NavSync,
    overlay: OverlayState,
    assistant: AssistantState,
    assistant_view: Entity<assistant::AssistantView>,
    drawer_view: Entity<drawer::DrawerView>,
    live: chat::Connection,
    home: WelcomeState,
    activity: ActivityState,
}
impl WorkspaceSession {
    fn new(
        theme: Theme,
        tr: &I18nBundle,
        settings: &Settings,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Self {
        let sidebar = cx.new(|cx| Sidebar::new(&theme, tr.clone(), w, cx));
        sidebar.update(cx, |v, cx| {
            v.set_island_frame(|mode, child| {
                surface::island(Theme::new(mode), child).into_any_element()
            });
            v.update_model(cx, |m| m.set_pinned(settings.pinned))
        });
        if settings.packages().cache != typeditor_sidebar::panels::PackagePaths::default().cache {
            sidebar.update(cx, |side, cx| {
                side.reload_packages(settings.packages(), false, cx)
            })
        }
        Self {
            sidebar,
            drawer: Drawer::default(),
            export: Export::default(),
            diff: Default::default(),
            ai_changes: Default::default(),
            project: None,
            folder: None,
            tabs: vec![],
            citations: bib::Catalog::default(),
            media: vec![],
            active: None,
            close_queue: VecDeque::new(),
            closing: None,
            close_serial: 0,
            loading: false,
            generation: 0,
            #[cfg(feature = "desktop")]
            canvas: None,
            updates: None,
        }
    }
}
impl LayoutState {
    fn new(w: &Window) -> Self {
        Self {
            preview_visible: true,
            window_active: w.is_window_active(),
            resize: None,
            preset: LayoutPreset::Split,
            fraction: METRICS.editor_fraction,
            temporary: false,
            tab_strip: Default::default(),
            title_widths: Default::default(),
            title_hint: None,
            grid: Default::default(),
            scale_factor: w.scale_factor(),
        }
    }
}
impl ActivityState {
    fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let started = Instant::now();
        let replay = replay::Port::new(started);
        let actions = replay.wakeups();
        cx.spawn_in(w, async move |view, cx| {
            while actions.recv().await.is_ok() {
                if view
                    .update_in(cx, |s, w, cx| s.schedule_activity(w, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            started,
            frames: cx.new(|_| perf_hud::HudSamples::default()),
            hud: None,
            pending: false,
            perf: PerfSnapshot::default(),
            memory: MemoryStatus::default(),
            replay,
        }
    }
}
impl Workbench {
    fn new(settings: Settings, tr: I18nBundle, w: &mut Window, cx: &mut Cx) -> Self {
        let theme = settings.theme();
        cx.on_release(|s, cx| {
            if s.session.project.is_some() {
                typeditor_core::compiler::register_child_pid(None);
            }
            s.set_active_tab(None, cx);
            s.clear_citations(cx);
            s.assistant.chat.math.retire(None, cx);
            s.assistant.chat.images.retire(None, cx);
            for tab in s.session.media.drain(..) {
                tab.retire_image(None, cx);
            }
        })
        .detach();
        let owner = cx.weak_entity();
        let mut shell = Self {
            find: None,
            find_defaults: Default::default(),
            workspace_search: workspace_search::Controller::default(),
            motion: motion::WorkbenchMotion::new(),
            session: WorkspaceSession::new(theme, &tr, &settings, w, cx),
            layout: LayoutState::new(w),
            nav: NavSync::default(),
            activity: ActivityState::new(w, cx),
            overlay: OverlayState {
                settings: None,
                restore: None,
                hud: false,
                modal: None,
                menu: None,
                input: cx.new(|cx| InputState::new(w, cx)),
                export_input: cx.new(|cx| InputState::new(w, cx)),
                palette: Palette::default(),
                about: about::AboutState::default(),
                notice: None,
            },
            assistant: AssistantState::new(None, w, cx),
            assistant_view: cx.new(|_| assistant::AssistantView::new(owner.clone())),
            drawer_view: cx.new(|_| drawer::DrawerView::new(owner)),
            live: Default::default(),
            home: WelcomeState {
                tab: K::WelcomeProjects,
                search: cx.new(|cx| {
                    InputState::new(w, cx).placeholder(tr.text(K::SearchProjects).to_owned())
                }),
                wizard: None,
                creating_project: false,
            },
            focus: cx.focus_handle(),
            settings,
            theme,
            tr,
            _subscriptions: vec![],
        };
        shell._subscriptions = shell.bind_inputs(w, cx);
        let mut had_project = false;
        shell._subscriptions.push(cx.observe_self(move |s, cx| {
            // Browsing a folder retires the project and notifies the workbench.
            let previous = std::mem::replace(&mut had_project, s.session.project.is_some());
            if previous && s.session.project.is_none() {
                s.clear_citations(cx);
            }
            if s.find.is_some()
                && let Some(TabId::Text(id)) = s.session.active
                && let Some(tab) = s.session.tabs.iter_mut().find(|tab| tab.id == id)
                && tab.bib_entries().is_some()
            {
                // Find has already focused its input. Mount it without moving focus.
                tab.bib_view = settings::BibView::Source;
                cx.notify();
            }
        }));
        Self::bind_bib_history(cx);
        shell.install_menus(cx);
        shell
    }
    fn bind_inputs(&self, w: &mut Window, cx: &mut Cx) -> Vec<Subscription> {
        let weak = cx.weak_entity();
        vec![
            self.bind_workspace_search(w, cx),
            cx.observe_window_activation(w, |s, w, cx| {
                if !w.is_window_active() {
                    s.finish_resize(w, cx);
                    s.flush_dirty_tabs(w, cx);
                }
            }),
            cx.observe_window_visibility(w, |s, visibility, w, cx| {
                if visibility.is_visible() {
                    cx.notify();
                } else {
                    // Hidden windows may never receive the next paint callback.
                    s.sync_motion(w, cx);
                }
            }),
            cx.subscribe_self(Self::lsp_settings_changed),
            cx.subscribe(&self.home.search, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.intercept_keystrokes(move |event, w, cx| {
                let _ = weak.update(cx, |s, cx| s.shortcut(event, w, cx));
            }),
            cx.subscribe_in(
                &self.session.sidebar,
                w,
                |s, _, event: &SidebarEvent, w, cx| match event {
                    SidebarEvent::Intent(intent) => s.intent(intent.clone(), w, cx),
                    SidebarEvent::FocusEditor => s.focus_editor(w, cx),
                    SidebarEvent::LayoutChanged => {
                        s.search_visibility_changed(cx);
                        cx.notify();
                    }
                    SidebarEvent::ScopeMenu(at, scope) => s.scope_menu(*at, *scope, w, cx),
                    SidebarEvent::CreateMenu(position) => s.create_menu(*position, w, cx),
                    SidebarEvent::Locate => s.locate_current(w, cx),
                    SidebarEvent::Expand(path) => s.expand(path.clone(), None, w, cx),
                    SidebarEvent::FileMenu {
                        position,
                        id,
                        kind,
                        path,
                    } => s.file_menu(*position, *id, *kind, path, w, cx),
                },
            ),
            cx.subscribe(
                &self.overlay.export_input,
                |s, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) && !s.session.export.busy() {
                        s.session.export.invalidate();
                        cx.notify()
                    }
                },
            ),
            cx.subscribe_in(
                &self.overlay.input,
                w,
                |s, _, event: &InputEvent, w, cx| match event {
                    InputEvent::Change => {
                        if matches!(s.overlay.modal, Some(Modal::Palette)) {
                            s.search(w, cx)
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !s.overlay.input.read(cx).is_composing() => {
                        s.confirm(w, cx)
                    }
                    _ => {}
                },
            ),
        ]
    }
    fn t(&self, k: K) -> String {
        self.tr.text(k).to_owned()
    }
    fn ui(&self) -> UiColorTokens {
        *self.theme.ui()
    }
    fn active(&self) -> Option<&Tab> {
        let active = self.session.active?;
        let TabId::Text(id) = active else { return None };
        if let Some(i) = self.layout.tab_strip.index(active) {
            return self.session.tabs.get(i);
        }
        self.session.tabs.iter().find(|t| t.id == id)
    }
    fn editor(&self) -> Option<Editor> {
        self.active().map(|t| t.view.clone())
    }
    fn focus_editor(&self, w: &mut Window, cx: &mut Cx) {
        if let Some(tab) = self.active() {
            if tab.bib_entries().is_some()
                && let Some(focus) = &tab.bib_focus
            {
                w.focus(focus, cx);
            } else {
                w.focus(&tab.view.focus_handle(cx), cx);
            }
        } else {
            w.focus(&self.focus, cx)
        }
    }
    fn notify_error(&mut self, key: K, detail: impl ToString, cx: &mut Cx) {
        tracing::warn!(?key,detail=%detail.to_string());
        self.overlay.notice = Some(key);
        cx.notify();
    }
    fn now(&self) -> u64 {
        self.activity.started.elapsed().as_millis() as u64
    }
    // Compiler, VFS and replay inputs wake the window themselves. A timer
    // exists here only for export progress or a replay in flight.
    fn schedule_activity(&mut self, w: &Window, cx: &mut Cx) {
        if self.activity.pending {
            return;
        }
        let ms = if self.activity.replay.active() && !self.session.loading {
            12
        } else if self.session.export.busy() {
            60
        } else {
            return;
        };
        self.activity.pending = true;
        cx.spawn_in(w, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await;
            let _ = view.update_in(cx, |s, w, cx| {
                s.activity.pending = false;
                if s.activity.replay.active() {
                    s.replay_step(w, cx);
                    s.refresh_project(w, cx);
                }
                if s.session.export.busy() {
                    s.poll_export(w, cx);
                }
                s.sample(cx);
                s.schedule_activity(w, cx);
            });
        })
        .detach();
    }
}

/// Keep file I/O and indexing out of event handlers, including dialogs and
/// preflight. The callback never runs after its owning window disappears.
fn work<T: Send + 'static>(
    w: &Window,
    cx: &mut Cx,
    job: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut Workbench, T, &mut Window, &mut Cx) + 'static,
) {
    let task = cx.background_spawn(async move { job() });
    deliver(w, cx, task, done)
}

fn deliver<T: Send + 'static>(
    w: &Window,
    cx: &mut Cx,
    task: Task<T>,
    done: impl FnOnce(&mut Workbench, T, &mut Window, &mut Cx) + 'static,
) {
    cx.spawn_in(w, async move |view, cx| {
        let value = task.await;
        let _ = view.update_in(cx, |s, w, cx| done(s, value, w, cx));
    })
    .detach()
}

fn retire<T: Send + 'static>(old: T, cx: &mut Cx) {
    cx.background_spawn(async move { drop(old) }).detach()
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
/// Horizontal layout for panes. Leave cross-axis alignment at stretch so
/// children can resolve percentage heights against the allocated workspace.
pub(super) fn hbox() -> Div {
    div().flex().flex_row().min_h_0().min_w_0()
}

/// A single line of vertically centered controls, labels or toolbar items.
fn row() -> Div {
    div().flex().flex_row().items_center()
}
fn col() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
fn spacer() -> Div {
    div().flex_1()
}
