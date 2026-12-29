//! The native shell. A project owns a single VFS and compiler. Tabs retain
//! their EditorView, while the canvas survives every layout change.
mod assets;
mod assistant;
mod chrome;
mod dialogs;
mod drawer;
mod explorer;
mod export;
mod headless;
mod launch;
pub use launch::run_cli;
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
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use typeditor_core::{
    compiler::{Compiler, MemoryStatus, Pressure},
    contracts::*,
    vfs::Vfs,
};
use typeditor_editor::{
    contracts::{EditorEvent, SyntaxMode},
    view::{CursorSettled, EditorDocument, EditorView, SaveReady},
};
use typeditor_export::contracts::{
    ExportFormat, ExportJobRequest, ExportOutcome, ExportProgress, ExportVersion, PdfStandard,
};
use typeditor_preview::contracts::{PaperColorMode, PreviewCommand, PreviewViewMode};
#[cfg(feature = "desktop")]
use typeditor_preview::{
    canvas::{CanvasEvent, ExportPreset, PreviewCanvas},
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
        I18nBundle, Locale, TextKey as K, ThemeMode, ThemeProvider, Translator, UiColorTokens,
    },
    tokens::{METRICS, PILL, Theme},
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
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1340.), px(856.)),
                    cx,
                ))),
                window_min_size: Some(size(px(510.), px(400.))),
                ..TitleBar::window_options()
            };
            let task = cx.open_window(options, move |window, cx| {
                window.set_window_title(bundle.text(K::AppName));
                let shell = cx.new(|cx| Workbench::new(settings, bundle, window, cx));
                ready(shell.read(cx).replay.driver());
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabId {
    Text(FileId),
    Media(u64),
}

struct Tab {
    id: FileId,
    path: PathBuf,
    view: Editor,
    disk: Rope,
    saved: FileRev,
    conflict: bool,
    _subscriptions: Vec<Subscription>,
}
impl Tab {
    fn dirty(&self, cx: &App) -> bool {
        self.saved != self.view.read(cx).revision()
    }
}

pub struct Workbench {
    focus: FocusHandle,
    restore: Option<FocusHandle>,
    settings: Settings,
    theme: Theme,
    tr: I18nBundle,
    sidebar: Entity<Sidebar>,
    project: Option<Project>,
    folder: Option<explorer::Explorer>,
    tabs: Vec<Tab>,
    media: Vec<media::MediaTab>,
    active: Option<TabId>,
    close_queue: VecDeque<TabId>,
    close_after_save: Option<FileId>,
    history: title::History,
    preview_visible: bool,
    assistant_open: bool,
    references: Vec<assistant::Reference>,
    welcome_tab: K,
    welcome_search: Entity<InputState>,
    window_active: bool,
    resize_origin: Option<(Point<Pixels>, f32)>,
    width_dirty: bool,
    draft: Entity<gpui_component::input::TextareaState>,
    layout: LayoutPreset,
    fraction: f32,
    temporary: bool,
    fit: f32,
    scale_factor: f32,
    loading: bool,
    generation: u64,
    nav_serial: u64,
    follow_serial: u64,
    settled: Option<navigation::ForwardJump>,
    #[cfg(feature = "desktop")]
    canvas: Option<Entity<PreviewCanvas>>,
    drawer: Drawer,
    hud: bool,
    modal: Option<Modal>,
    input: Entity<InputState>,
    export_input: Entity<InputState>,
    palette: Palette,
    export: Export,
    notice: Option<(K, String)>,
    started: Instant,
    activity_pending: bool,
    updates: Option<Task<()>>,
    perf: PerfSnapshot,
    memory: MemoryStatus,
    replay: replay::Port,
    _subscriptions: Vec<Subscription>,
}
impl Workbench {
    fn new(settings: Settings, tr: I18nBundle, w: &mut Window, cx: &mut Cx) -> Self {
        let theme = settings.theme();
        let focus = cx.focus_handle();
        let sidebar = cx.new(|cx| Sidebar::new(&theme, tr.clone(), w, cx));
        sidebar.update(cx, |v, cx| {
            v.update_model(cx, |m| m.set_pinned(settings.pinned))
        });
        if settings.packages().cache != typeditor_sidebar::panels::PackagePaths::default().cache {
            sidebar.update(cx, |side, cx| {
                side.reload_packages(settings.packages(), false, cx)
            })
        }
        let input = cx.new(|cx| InputState::new(w, cx));
        let export_input = cx.new(|cx| InputState::new(w, cx));
        let weak = cx.weak_entity();
        let welcome_search =
            cx.new(|cx| InputState::new(w, cx).placeholder(tr.text(K::SearchProjects).to_owned()));
        let subscriptions = vec![
            cx.subscribe(&welcome_search, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.intercept_keystrokes(move |event, w, cx| {
                let _ = weak.update(cx, |s, cx| s.shortcut(event, w, cx));
            }),
            cx.subscribe_in(
                &sidebar,
                w,
                |s, _, event: &SidebarEvent, w, cx| match event {
                    SidebarEvent::Intent(intent) => s.intent(intent.clone(), w, cx),
                    SidebarEvent::FocusEditor => s.focus_editor(w, cx),
                    SidebarEvent::LayoutChanged => cx.notify(),
                    SidebarEvent::Scope(scope) => s.change_scope(*scope, cx),
                    SidebarEvent::Locate => s.locate_current(w, cx),
                    SidebarEvent::Expand(path) => s.expand(path.clone(), None, w, cx),
                    SidebarEvent::NewItem { directory, folder } => {
                        s.new_item(directory.clone(), *folder, w, cx)
                    }
                },
            ),
            cx.subscribe(&export_input, |s, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && !s.export.busy() {
                    s.export.invalidate();
                    cx.notify()
                }
            }),
            cx.subscribe_in(&input, w, |s, _, event: &InputEvent, w, cx| match event {
                InputEvent::Change => {
                    if matches!(s.modal, Some(Modal::Palette)) {
                        s.search(w, cx)
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !s.input.read(cx).is_composing() => {
                    s.confirm(w, cx)
                }
                _ => {}
            }),
        ];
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
        let shell = Self {
            focus,
            restore: None,
            settings,
            theme,
            tr,
            sidebar,
            project: None,
            folder: None,
            tabs: vec![],
            media: vec![],
            active: None,
            close_queue: VecDeque::new(),
            close_after_save: None,
            history: title::History::default(),
            preview_visible: true,
            assistant_open: false,
            references: vec![],
            welcome_tab: K::WelcomeProjects,
            welcome_search,
            window_active: w.is_window_active(),
            resize_origin: None,
            width_dirty: false,
            draft: cx.new(|cx| gpui_component::input::TextareaState::new(w, cx).rows(9)),
            layout: LayoutPreset::Split,
            fraction: METRICS.editor_fraction,
            temporary: false,
            fit: -1.,
            scale_factor: w.scale_factor(),
            loading: false,
            generation: 0,
            nav_serial: 0,
            follow_serial: 0,
            settled: None,
            #[cfg(feature = "desktop")]
            canvas: None,
            drawer: Drawer::default(),
            hud: false,
            modal: None,
            input,
            export_input,
            palette: Palette::default(),
            export: Export::default(),
            notice: None,
            started,
            activity_pending: false,
            updates: None,
            perf: PerfSnapshot::default(),
            memory: MemoryStatus::default(),
            replay,
            _subscriptions: subscriptions,
        };
        shell.install_menus(cx);
        shell
    }
    fn t(&self, k: K) -> String {
        if k == K::DrawerBuildLog && self.tr.text(k) == k.zh_cn() {
            return self.settings.label(settings::Label::BuildLog);
        }
        self.tr.text(k).to_owned()
    }
    fn ui(&self) -> UiColorTokens {
        *self.theme.ui()
    }
    fn active(&self) -> Option<&Tab> {
        self.tabs
            .iter()
            .find(|t| Some(TabId::Text(t.id)) == self.active)
    }
    fn editor(&self) -> Option<Editor> {
        self.active().map(|t| t.view.clone())
    }
    fn focus_editor(&self, w: &mut Window, cx: &mut Cx) {
        if let Some(view) = self.editor() {
            w.focus(&view.focus_handle(cx), cx)
        } else {
            w.focus(&self.focus, cx)
        }
    }
    fn notify_error(&mut self, key: K, detail: impl ToString, cx: &mut Cx) {
        tracing::warn!(?key,detail=%detail.to_string());
        self.notice = Some((key, String::new()));
        cx.notify();
    }
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    // Compiler, VFS and replay inputs wake the window themselves. A timer
    // exists only for visible metrics, export progress or a replay in flight.
    fn schedule_activity(&mut self, w: &Window, cx: &mut Cx) {
        if self.activity_pending {
            return;
        }
        let ms = if self.replay.active() && !self.loading {
            12
        } else if self.export.busy() {
            60
        } else if self.hud {
            250
        } else {
            return;
        };
        self.activity_pending = true;
        cx.spawn_in(w, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await;
            let _ = view.update_in(cx, |s, w, cx| {
                s.activity_pending = false;
                if s.replay.active() {
                    s.replay_step(w, cx);
                    s.refresh_project(w, cx);
                }
                if s.export.busy() {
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
