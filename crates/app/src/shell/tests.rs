use super::{
    K, Settings,
    dialogs::fuzzy,
    export::Export,
    navigation::coordinates,
    pane_grid::split_width,
    project::{self, Overlay, Project, Start},
};
use crate::contracts::{ReplayAction, ReplayDriver};
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use typeditor_core::contracts::{
    BuildId, BuildPublication, BuildTrigger, CompileOutcome, CompilerService, EditTxn, FileRev,
    PageRangeError, PageRangeSpec, ProjectConfig, Rope,
};
use typeditor_export::{
    contracts::{ExportFormat, ExportJobRequest, ExportOutcome, ExportVersion},
    engine::ExportEngine,
};

#[cfg(all(feature = "desktop", debug_assertions))]
pub(super) fn assert_surface_paint(
    v: &mut gpui::VisualTestContext,
    shell: &gpui::Entity<super::Workbench>,
    frames: &[&'static str],
    dividers: &[&'static str],
) {
    use gpui::{Edges, px, rgb};
    let (ui, quads, scale) =
        v.update(|w, cx| (shell.read(cx).ui(), w.painted_quads(), w.scale_factor()));
    for &id in frames.iter().chain(dividers) {
        let bounds = v.debug_bounds(id).expect(id);
        let rect = v.update(|w, _| w.pixel_snap_bounds(bounds)).scale(scale);
        assert!(
            quads.iter().any(|q| q.bounds == rect
                && if frames.contains(&id) {
                    q.border_color == rgb(ui.border_strong).into()
                        && q.border_widths == Edges::all(px(1.).scale(scale))
                } else {
                    q.background == rgb(ui.border_subtle).into()
                }),
            "wrong paint at {id} {rect:?}"
        );
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn notifications_and_rail_paint_frame_and_divider_tokens() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    for key in [K::ThemeDark, K::ThemeLight] {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.command(key, w, cx);
                s.session.loading = true;
                s.overlay.notice = Some(K::FileChanged);
                cx.notify();
            })
        });
        v.run_until_parked();
        assert_surface_paint(
            &mut v,
            &shell,
            &["index-hint", "notice-toast"],
            &["rail-divider"],
        );
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
pub(super) fn assert_field_paint(
    window: &gpui::Window,
    frame: gpui::Bounds<gpui::Pixels>,
    host: gpui::Bounds<gpui::Pixels>,
    color: u32,
) {
    use gpui::{Edges, px, rgb};
    let scale = window.scale_factor();
    // GPUI splits border quads into four masked strips. The shadow is painted
    // against the enclosing viewport, before the strips and the frame fill.
    let clearance = frame.dilate(px(4.));
    assert_eq!(
        host.intersect(&clearance),
        clearance,
        "halo clipped by {host:?}"
    );
    let frame = window.pixel_snap_bounds(frame);
    assert!(
        window.painted_quads().iter().any(|q| {
            q.bounds == frame.scale(scale)
                && q.border_color == rgb(color).into()
                && q.border_widths == Edges::all(px(1.).scale(scale))
        }),
        "expected unclipped 1px #{color:06x} at {frame:?}"
    );
}

pub(super) fn contrast(a: u32, b: u32) -> f64 {
    fn luminance(color: u32) -> f64 {
        let channel = |shift: u32| {
            let c = f64::from((color >> shift) & 255) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

// These workflows share the process-wide compiler, export slot, and memory
// pressure monitor. Running a 3,000-page build alongside a small edit can
// legitimately suspend the background edit until pressure recovers.
pub(super) static WORKFLOW: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(super) struct Temp(pub(super) PathBuf);
impl Temp {
    pub(super) fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "typeditor-workbench-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        Self(typeditor_core::vfs::canonical_root(&root).expect("canonical test workspace"))
    }
    pub(super) fn open(&self) -> Project {
        Project::open(
            ProjectConfig::new(&self.0, "main.typ"),
            vec![],
            Settings::default(),
        )
        .unwrap()
        .0
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub(super) fn wait(p: &Project, id: BuildId) -> Arc<BuildPublication> {
    wait_after(p, id, None)
}
fn wait_after(p: &Project, id: BuildId, after: Option<u64>) -> Arc<BuildPublication> {
    let rx = p.compiler.subscribe();
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(result) = p
            .compiler
            .latest()
            .filter(|b| b.id == id && after.is_none_or(|seq| b.sequence > seq))
        {
            return result;
        }
        if let Err(e) = rx.recv_deadline(until) {
            panic!(
                "publication {id:?}: {e}, VFS {:?}, compiler {:?}, memory {:?}",
                p.vfs.build_id(),
                p.compiler.status(),
                p.compiler.memory_status()
            );
        }
    }
}
// GPUI records debug selectors only in debug builds with test-support.
#[cfg(all(feature = "desktop", debug_assertions))]
pub(super) fn project_window(
    source: &str,
) -> (
    Temp,
    gpui::TestAppContext,
    gpui::VisualTestContext,
    gpui::Entity<super::Workbench>,
) {
    use gpui::{px, size};

    let temp = Temp::new();
    fs::write(temp.0.join("main.typ"), source).unwrap();
    fs::create_dir_all(temp.0.join("src/deeper")).unwrap();
    fs::write(temp.0.join("src/chapter.typ"), "= Nested").unwrap();
    fs::write(temp.0.join("src/deeper/part.typ"), "= Later").unwrap();
    let mut settings = Settings::load_from(temp.0.join(".cache/test-config/settings.json"));
    settings.reduce = true;
    settings.set_probe_state(false, true);
    let (project, doc) = Project::open(
        ProjectConfig::new(&temp.0, "main.typ"),
        vec![],
        settings.clone(),
    )
    .unwrap();
    let publication = wait(&project, project.wanted);
    assert!(publication.last_success.is_some());
    let viewport = size(px(1440.), px(900.));
    let (app, mut visual, shell) = welcome_window(settings, viewport);
    assert!(visual.debug_bounds("welcome-body").unwrap().size.height > px(700.));
    assert!(visual.debug_bounds("title-search").is_none());
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.settings.recent.push(temp.0.join("main.typ"));
            cx.notify();
        });
    });
    visual.run_until_parked();
    assert_eq!(
        visual.debug_bounds("search-field").unwrap().size.height,
        px(30.)
    );
    let new = visual.debug_bounds("welcome-new").unwrap();
    let open = visual.debug_bounds("welcome-open").unwrap();
    assert_eq!(new.size.height, px(26.));
    assert_eq!(new.top(), open.top());
    assert!(new.right() < open.left());
    visual.update(|w, cx| {
        assert_eq!(w.viewport_size(), viewport);
        shell.update(cx, |s, cx| {
            s.install(project, doc, false, w, cx);
            s.test_live(w, cx);
            assert!(s.editor().is_some() && s.session.canvas.is_some());
            assert!(s.session.sidebar.read(cx).model().placement().pinned);
        });
    });
    visual.run_until_parked();
    (temp, app, visual, shell)
}

#[cfg(feature = "desktop")]
pub(super) fn welcome_window(
    settings: Settings,
    viewport: gpui::Size<gpui::Pixels>,
) -> (
    gpui::TestAppContext,
    gpui::VisualTestContext,
    gpui::Entity<super::Workbench>,
) {
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    let bundle = settings.bundle();
    let theme = settings.theme();
    let mut app = TestAppContext::single();
    app.update(|cx| {
        gpui_component::init(cx);
        typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
    });
    let mut workbench = None;
    let window = app.open_window(viewport, |w, cx| {
        let shell = cx.new(|cx| super::Workbench::new(settings, bundle, w, cx));
        workbench = Some(shell.clone());
        gpui_component::Root::new(shell, w, cx)
    });
    let shell = workbench.expect("workbench created");
    let visual = VisualTestContext::from_window(*window, &app);
    visual.run_until_parked();
    (app, visual, shell)
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn outline_source_page_and_problem_clicks_beacon_even_in_click_only_mode() {
    use typeditor_core::contracts::SyncLockState;
    use typeditor_preview::contracts::PreviewCommand;
    let _lane = WORKFLOW.lock();
    for (selector, page) in [
        ("outline-row-Nested", 2),
        ("problem-item-0", 3),
        ("outline-page", 2),
    ] {
        let source = "First page\n#pagebreak()\n#include \"src/chapter.typ\"\n#pagebreak()\nThird page\n#set text(font: \"NoSuchTypeditorFont\")\nDiagnostic";
        let (_dir, app, mut v, shell) = project_window(source);
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.preview(PreviewCommand::SetSync(SyncLockState::ClickOnly), cx);
                if selector.starts_with("outline") {
                    s.session.sidebar.update(cx, |side, cx| {
                        side.update_model(cx, |m| m.show(super::SidebarTab::Outline))
                    });
                } else {
                    s.show_drawer(K::DrawerProblems, w, cx);
                }
                cx.notify()
            })
        });
        v.run_until_parked();
        static BADGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let selector = if selector == "outline-page" {
            let id = v.update(|_, cx| {
                shell
                    .read(cx)
                    .session
                    .sidebar
                    .read(cx)
                    .model()
                    .row(0)
                    .unwrap()
                    .id
                    .0
            });
            BADGE.get_or_init(|| format!("outline-page-{id}")).as_str()
        } else {
            selector
        };
        let b = v
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        v.simulate_click(b.center(), Default::default());
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.page(cx), Some(page), "{selector}");
            assert!(
                s.session.canvas.as_ref().unwrap().read(cx).beacon_active(),
                "{selector}"
            );
            if selector == "outline-row-Nested" {
                assert!(s.active().unwrap().path.ends_with("chapter.typ"));
            }
        });
        app.quit();
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn settled_cursor_resumes_scroll_pause_and_explicit_jump_overrides_click_only() {
    use typeditor_core::contracts::{CursorQuery, SyncLockState};
    use typeditor_preview::contracts::PreviewCommand;
    let _lane = WORKFLOW.lock();
    let source = "First page\n#pagebreak()\nSecond page\n#pagebreak()\nFinal paragraph";
    let (_temp, app, mut visual, shell) = project_window(source);
    let emit = |visual: &mut gpui::VisualTestContext, byte, mode| {
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.jump(byte, s.now(), w, cx);
                s.preview(PreviewCommand::SetSync(mode), cx);
                let build_id = s.session.project.as_ref().unwrap().wanted;
                s.editor().unwrap().update(cx, |editor, cx| {
                    let sel = editor.selection();
                    assert_eq!(sel.head_utf8, byte);
                    cx.emit(super::CursorSettled {
                        query: CursorQuery {
                            query_id: 1,
                            file_id: sel.file_id,
                            rev: sel.rev,
                            byte_offset: byte,
                            build_id,
                        },
                        from_click: false,
                    });
                });
            })
        });
        visual.run_until_parked();
    };
    let state = |visual: &mut gpui::VisualTestContext| {
        visual.update(|_, cx| {
            let s = shell.read(cx);
            assert!(!s.activity.pending);
            let canvas = s.session.canvas.as_ref().unwrap().read(cx);
            (canvas.sync(), s.page(cx), canvas.beacon_active())
        })
    };
    emit(
        &mut visual,
        source.find("paragraph").unwrap() + 2,
        SyncLockState::PausedByScroll,
    );
    assert_eq!(
        state(&mut visual),
        (SyncLockState::Following, Some(3), false)
    );
    emit(&mut visual, 2, SyncLockState::ClickOnly);
    assert_eq!(
        state(&mut visual),
        (SyncLockState::ClickOnly, Some(3), false)
    );
    visual.simulate_keystrokes("f4");
    visual.run_until_parked();
    assert_eq!(
        state(&mut visual),
        (SyncLockState::ClickOnly, Some(1), true)
    );
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn granted_window_decorations_keep_chrome_and_panes_inside_the_frame() {
    use gpui::{
        Bounds, Decorations, Tiling, VisualTestContext, WindowDecorations, point, px, size,
    };

    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("= Heading");
    let handle = visual.update(|w, cx| {
        assert_eq!(
            super::window_options(cx).window_decorations,
            Some(WindowDecorations::Client)
        );
        w.window_handle()
    });
    // At 1× scale this width makes a change of two 1px borders alter the
    // snapped automatic sidebar width while leaving room for both panes.
    visual.simulate_scale_factor_change(1.);
    let viewport = size(px(1604.), px(900.));
    visual.simulate_resize(viewport);
    visual.run_until_parked();

    let partial = Tiling {
        left: true,
        bottom: true,
        ..Tiling::default()
    };
    let client = |tiling| Decorations::Client { tiling };
    let bounds = |visual: &mut VisualTestContext, selector| {
        visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"))
    };
    let shadow = px(if cfg!(target_os = "linux") { 20. } else { 0. });
    for (decorations, untiled) in [
        (Decorations::Server, [false; 4]),
        (client(Tiling::default()), [true; 4]),
        (client(partial), [false, true, true, false]),
        (client(Tiling::tiled()), [false; 4]),
        (Decorations::Server, [false; 4]),
    ] {
        let frame = |shadow| {
            let [left, top, right, bottom] =
                untiled.map(|edge| if edge { shadow + px(1.) } else { px(0.) });
            Bounds::from_corners(
                point(left, top),
                point(viewport.width - right, viewport.height - bottom),
            )
        };
        app.simulate_window_decorations_change(handle, decorations);
        visual.run_until_parked();
        let content = frame(shadow);
        let workspace_height = content.size.height - px(40.) - px(26.);
        let title_end = content.top() + px(40.);
        let status_start = content.bottom() - px(26.);
        let dock_width = px((f32::from(content.size.width) * 0.165).round() + 6.);
        let panes_left = content.left() + px(42.) + dock_width;

        visual.update(|w, cx| {
            assert_eq!(w.window_decorations(), decorations);
            assert_eq!(w.viewport_size(), viewport);

            // On Windows and macOS WindowBorder draws the 1px frame with
            // zero shadow. Restore that inset before drawing the frame.
            if !cfg!(target_os = "linux") {
                w.set_client_inset(px(20.));
                let with_shadow = super::content_bounds(w);
                w.set_client_inset(shadow);
                assert_eq!(with_shadow, frame(px(20.)), "{decorations:?}");
            }

            // The test platform reports the decoration mode through its
            // appearance callback. Draw the next frame for this mode.
            w.refresh();
            w.draw(cx).clear(cx);
            assert_eq!(super::content_bounds(w), content, "{decorations:?}");
            assert_eq!(
                shell.read(cx).layout.grid.workspace_size(),
                (f32::from(content.size.width), f32::from(workspace_height)),
                "{decorations:?}"
            );
        });

        let rect =
            |left, top, right, bottom| Bounds::from_corners(point(left, top), point(right, bottom));
        assert_eq!(
            bounds(&mut visual, "workspace"),
            rect(content.left(), title_end, content.right(), status_start),
            "{decorations:?}"
        );
        assert_eq!(
            bounds(&mut visual, "status-bar"),
            rect(
                content.left(),
                status_start,
                content.right(),
                content.bottom()
            ),
            "{decorations:?}"
        );
        assert_eq!(bounds(&mut visual, "sidebar-dock").size.width, dock_width);
        let panes = bounds(&mut visual, "workspace-panes");
        assert_eq!(
            panes,
            rect(
                panes_left,
                title_end + px(3.),
                content.right(),
                status_start - px(3.)
            ),
            "{decorations:?}"
        );
        let preview = bounds(&mut visual, "preview-slot");
        assert_eq!(preview.right(), panes.right() - px(6.));
        assert_eq!(preview.size.height, panes.size.height);
        assert!(preview.size.width >= px(320.));

        let drag = bounds(&mut visual, "title-drag-space");
        assert_eq!((drag.top(), drag.bottom()), (content.top(), title_end));
        assert!(drag.size.width >= px(32.), "{decorations:?} {drag:?}");
        let brand = bounds(&mut visual, "title-brand-mark");
        let project = bounds(&mut visual, "switch-project");
        let target = bounds(&mut visual, "title-target");
        let build = bounds(&mut visual, "build-action");
        let assistant = bounds(&mut visual, "title-toggle-assistant");
        // TestWindow uses the platform defaults: Windows retains three
        // controls, macOS reserves its traffic lights on the left, and
        // Linux shows the default right-side trio only in granted CSD.
        let title_padding = if cfg!(target_os = "macos") { 80. } else { 12. };
        let right_controls = if cfg!(target_os = "windows")
            || (cfg!(target_os = "linux") && matches!(decorations, Decorations::Client { .. }))
        {
            3. * 34.
        } else {
            0.
        };
        assert_eq!(brand.left(), content.left() + px(title_padding));
        assert_eq!(assistant.right(), content.right() - px(right_controls + 8.));
        assert_eq!(project.right(), drag.left());
        assert_eq!(drag.right(), target.left());
        assert!(target.right() <= build.left() && build.right() <= assistant.left());
        for control in [brand, project, target, build, assistant] {
            assert!(control.top() >= drag.top() && control.bottom() <= drag.bottom());
        }
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn open_project_stretches_workspace_to_window_height() {
    use gpui::{VisualTestContext, px};
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("= 第一章\nHello");
    let bounds = |visual: &mut VisualTestContext, name| {
        let b = visual
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("missing {name}"));
        eprintln!("{name} {b:?}");
        assert!(b.size.height > px(700.), "{name} collapsed to {b:?}");
        b
    };
    let workspace = bounds(&mut visual, "workspace");
    assert!(visual.debug_bounds("title-search").is_none());
    let drag = visual.debug_bounds("title-drag-space").unwrap();
    assert!(drag.size.width >= px(32.));
    assert!(drag.left() >= visual.debug_bounds("switch-project").unwrap().right());
    assert!(drag.right() <= visual.debug_bounds("build-action").unwrap().left());
    let tabs = visual.debug_bounds("file-tabs").unwrap();
    let toolbar = visual.debug_bounds("preview-toolbar").unwrap();
    assert_eq!(tabs.size.height, px(40.));
    assert_eq!(tabs.bottom(), toolbar.bottom(), "misaligned pane dividers");
    assert_eq!(
        visual.debug_bounds("file-tab-0").unwrap().size.height,
        px(28.)
    );
    assert!(visual.debug_bounds("right-rail").is_none());
    assert_eq!(
        visual.debug_bounds("activity-rail").unwrap().size.width,
        px(42.)
    );
    let rail = bounds(&mut visual, "activity-rail");
    let sidebar = bounds(&mut visual, "sidebar-island");
    let header = visual.debug_bounds("sidebar-header").unwrap();
    assert_eq!(header.size.height, px(40.));
    assert_eq!(
        header.bottom(),
        visual.debug_bounds("file-tabs").unwrap().bottom()
    );
    let scope = visual.debug_bounds("scope-trigger").unwrap();
    assert_eq!(scope.left() - sidebar.left(), px(6.));
    bounds(&mut visual, "workspace-body");
    bounds(&mut visual, "workspace-panes");
    let editor = bounds(&mut visual, "editor-viewport");
    let preview = bounds(&mut visual, "preview-pane");
    assert_eq!(workspace.size.height, rail.size.height);
    assert!(rail.right() <= sidebar.left() && sidebar.right() <= editor.left());
    assert!(editor.right() <= preview.left());
    let list = visual.debug_bounds("sidebar-list").unwrap();
    assert!(
        list.size.height > px(600.),
        "file tree collapsed to {list:?}"
    );

    // A floating sidebar preserves its height and releases its entire dock.
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.session.sidebar.update(cx, |side, cx| {
                side.update_model(cx, |m| m.set_pinned(false))
            });
            cx.notify();
        });
    });
    visual.run_until_parked();
    let overlay = bounds(&mut visual, "sidebar-island");
    let expanded = bounds(&mut visual, "editor-viewport");
    assert_eq!(overlay.size.height, sidebar.size.height);
    assert!(expanded.left() < overlay.right() && expanded.size.width > editor.size.width);

    // Docking the assistant changes only width. The drawer consumes pane
    // height below the editor and preview without shortening the sidebars.
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.session.drawer.show(K::DrawerProblems);
            s.settings.clear_probe_results();
            assert!(s.settings.needs_harness_detection());
            s.show(super::Modal::Settings, w, cx);
            assert!(!s.settings.needs_harness_detection());
        });
    });
    visual.run_until_parked();
    let assistant = bounds(&mut visual, "assistant-panel");
    assert_composer(&mut visual);
    let workspace = bounds(&mut visual, "workspace");
    assert!(workspace.right() <= assistant.left());
    let panes = visual.debug_bounds("workspace-panes").unwrap();
    let drawer = visual.debug_bounds("bottom-drawer").unwrap();
    assert!(visual.debug_bounds("drawer-problems").is_some());
    assert!(visual.debug_bounds("drawer-log").is_some());
    assert!(visual.debug_bounds("drawer-timing").is_none());
    assert!(panes.size.height > px(400.) && drawer.size.height >= px(120.));
    assert!(panes.bottom() <= drawer.top() && drawer.bottom() <= workspace.bottom());
    assert_settings_split(&mut visual);
    assert_eq!(
        visual.debug_bounds("assistant-resize").unwrap().size.width,
        px(8.)
    );
    let click = |visual: &mut VisualTestContext, selector| {
        let b = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(b.center(), Default::default());
        visual.run_until_parked();
    };
    click(&mut visual, "settings-tab-8");
    assert!(visual.debug_bounds("agent-backend").is_none());
    assert!(visual.debug_bounds("harness-profile-0").is_some());
    assert!(visual.debug_bounds("harness-profile-3").is_some());
    assert!(visual.debug_bounds("agent-settings").is_some());
    click(&mut visual, "agent-effort");
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    click(&mut visual, "settings-tab-3");
    assert!(visual.debug_bounds("primary-font").is_some());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
fn assert_settings_split(visual: &mut gpui::VisualTestContext) {
    use gpui::px;
    let dialog = visual.debug_bounds("settings-dialog").unwrap();
    let header = visual.debug_bounds("settings-header").unwrap();
    let columns = visual.debug_bounds("settings-columns").unwrap();
    let nav = visual.debug_bounds("settings-nav").unwrap();
    let content = visual.debug_bounds("settings-content").unwrap();
    // The only inset around the header and split is the dialog's 1px border.
    assert_eq!(dialog.size, gpui::size(px(968.), px(688.)));
    assert_eq!(header.top(), dialog.top() + px(1.));
    assert_eq!(header.left(), dialog.left() + px(1.));
    assert_eq!(header.right(), dialog.right() - px(1.));
    assert_eq!(header.size.height, px(40.));
    assert_eq!(columns.top(), header.bottom());
    let footer = visual.debug_bounds("settings-footer").unwrap();
    assert_eq!(columns.bottom(), footer.top());
    assert_eq!(footer.size.height, px(50.));
    assert_eq!(footer.bottom(), dialog.bottom() - px(1.));
    assert_eq!(nav.left(), header.left());
    assert_eq!(nav.right(), content.left());
    assert_eq!(content.right(), header.right());
    for pane in [nav, content] {
        assert_eq!(pane.top(), columns.top());
        assert_eq!(pane.bottom(), columns.bottom());
    }
    let first = visual.debug_bounds("settings-tab-0").unwrap();
    let second = visual.debug_bounds("settings-tab-1").unwrap();
    assert_eq!(first.left() - nav.left(), px(6.));
    assert_eq!(first.top() - nav.top(), px(66.));
    assert_eq!(first.size.height, px(24.));
    assert_eq!(second.top(), first.bottom());
}

#[cfg(all(feature = "desktop", debug_assertions))]
fn assert_composer(v: &mut gpui::VisualTestContext) {
    use gpui::px;
    let card = v.debug_bounds("assistant-composer").unwrap();
    let footer = v.debug_bounds("assistant-actions").unwrap();
    let thread = v.debug_bounds("assistant-thread").unwrap();
    assert!((px(72.)..=px(200.)).contains(&card.size.height), "{card:?}");
    assert!(thread.bottom() <= card.top() && footer.bottom() <= card.bottom());
    assert_eq!(footer.size.height, px(30.));
    let mut end = footer.left();
    let compact = v.debug_bounds("assistant-more").is_some();
    let mut controls = vec!["attach-current", "assistant-model"];
    if compact {
        assert!(
            v.debug_bounds("assistant-effort").is_none()
                && v.debug_bounds("assistant-fast").is_none()
        );
        controls.push("assistant-more");
    } else {
        controls.extend(["assistant-effort", "assistant-fast"]);
    }
    controls.push("send-chat");
    for selector in controls {
        let b = v
            .debug_bounds(selector)
            .or_else(|| {
                if selector == "send-chat" {
                    v.debug_bounds("copy-fallback")
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert!(
            end <= b.left() && b.right() <= footer.right(),
            "{selector} {b:?} after {end:?} in {footer:?}"
        );
        if selector == "assistant-model" {
            let gap = px(super::assistant::GAP);
            let attach = v.debug_bounds("attach-current").unwrap();
            let last_control = ["assistant-more", "assistant-fast", "assistant-effort"]
                .into_iter()
                .find_map(|id| v.debug_bounds(id))
                .unwrap_or(b);
            let next_control = ["chat-usage", "stop-chat", "send-chat", "copy-fallback"]
                .into_iter()
                .find_map(|id| v.debug_bounds(id))
                .unwrap();
            assert_eq!(attach.left(), footer.left());
            assert_eq!(next_control.left() - last_control.right(), gap);
            assert!(b.left() - attach.right() >= gap);
        }
        if selector == "send-chat" {
            assert_eq!(b.right(), footer.right());
        }
        assert_eq!(b.center().y, footer.center().y, "{selector}");
        end = b.right();
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn file_header_opens_only_the_two_creation_commands() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut v, _) = project_window("= Main");
    let add = v.debug_bounds("sidebar-create").unwrap();
    assert_eq!(add.size, gpui::size(gpui::px(24.), gpui::px(24.)));
    v.simulate_click(add.center(), Default::default());
    v.run_until_parked();
    assert!(v.debug_bounds("menu-row-0").is_some());
    assert!(v.debug_bounds("menu-row-1").is_some());
    assert!(v.debug_bounds("menu-row-2").is_none());
    v.simulate_keystrokes("escape");
    v.run_until_parked();
    assert!(v.debug_bounds("workbench-menu").is_none());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions, any(unix, windows)))]
#[test]
fn aliased_workspace_paths_reuse_text_and_media_tabs_and_preserve_jumps() -> gpui::Result<()> {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    #[cfg(unix)]
    let links = Temp::new();
    #[cfg(unix)]
    let alias = {
        let link = links.0.join("workspace");
        std::os::unix::fs::symlink(&dir.0, &link)?;
        link
    };
    #[cfg(windows)]
    let alias = dir.0.canonicalize()?; // Windows verbatim path, unlike the VFS root.
    assert_ne!(alias, dir.0);
    assert_eq!(
        project::canonical_or_clean(&alias.join("new.typ"))?,
        dir.0.join("new.typ")
    );

    let target = dir.0.join("src/chapter.typ");
    for path in [
        target.clone(),
        dir.0.join("main.typ"),
        alias.join("src").join("chapter.typ"),
    ] {
        v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(path, Some(2), w, cx)));
        v.run_until_parked();
    }
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().expect("chapter tab");
        assert_eq!(s.session.tabs.len(), 2);
        assert_eq!(tab.path, target);
        assert_eq!(tab.view.read(cx).selection().head_utf8, 2);
    });

    v.update(|w, cx| shell.update(cx, |s, cx| s.open(alias.join("main.typ"), w, cx)));
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.session.tabs.len(), 2);
        assert_eq!(s.active().expect("main tab").path, dir.0.join("main.typ"));
    });

    let pdf = dir.0.join("src/report.pdf");
    fs::write(&pdf, b"%PDF-1.7")?;
    for path in [alias.join("src").join("report.pdf"), pdf.clone()] {
        v.update(|w, cx| shell.update(cx, |s, cx| s.open(path, w, cx)));
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.session.media.len(), 1);
            assert_eq!(s.active_media().expect("PDF tab").file.path, pdf);
        });
    }
    app.quit();
    Ok(())
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn switching_tabs_retires_outgoing_minimap_images_and_rebuilds_on_return() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(&"first\n".repeat(300));
    v.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(900.)));
    v.run_until_parked();
    let images = |v: &mut gpui::VisualTestContext| {
        v.update(|w, cx| {
            let editor = shell.read(cx).editor().unwrap();
            let images = editor
                .read(cx)
                .debug_minimap_images()
                .cloned()
                .collect::<Vec<_>>();
            assert!(images.iter().any(|image| w.has_image_atlas_entry(image)));
            (editor, images)
        })
    };
    let (first, old) = images(&mut v);
    let chapter = dir.0.join("src/chapter.typ");
    v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(chapter, None, w, cx)));
    v.run_until_parked();
    let (second, other) = images(&mut v);
    assert_ne!(first, second);
    v.update(|w, cx| {
        assert_eq!(first.read(cx).debug_minimap_images().count(), 0);
        assert!(old.iter().all(|image| !w.has_image_atlas_entry(image)));
        shell.update(cx, |s, cx| s.activate(s.session.tabs[0].id, w, cx));
    });
    v.run_until_parked();
    assert_eq!(images(&mut v).0, first);
    v.update(|w, cx| {
        assert_eq!(second.read(cx).debug_minimap_images().count(), 0);
        assert!(other.iter().all(|image| !w.has_image_atlas_entry(image)));
    });
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn tab_history_works_without_title_bar_arrows() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    v.simulate_accessibility_activation();
    let path = dir.0.join("src/chapter.typ");
    v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(path.clone(), None, w, cx)));
    v.run_until_parked();
    for (key, expected) in [("alt-left", dir.0.join("main.typ")), ("alt-right", path)] {
        v.update(|w, cx| {
            let s = shell.read(cx);
            assert_eq!(s.session.tabs.len(), 2);
            let tree: serde_json::Value =
                serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
            for label in [K::HistoryBack, K::HistoryForward] {
                let name = s.t(label);
                assert!(
                    !tree["nodes"]
                        .as_object()
                        .unwrap()
                        .values()
                        .any(|node| node["aria"]["label"] == name)
                );
            }
        });
        v.simulate_keystrokes(key);
        v.run_until_parked();
        v.update(|_, cx| assert_eq!(shell.read(cx).active().unwrap().path, expected));
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn title_keeps_command_and_file_shortcuts_without_a_search_box() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let shortcuts = if cfg!(target_os = "macos") {
        [("cmd-k", ""), ("cmd-p", "/")]
    } else {
        [("ctrl-k", ""), ("ctrl-p", "/")]
    };
    for (shortcut, query) in shortcuts {
        v.simulate_keystrokes(shortcut);
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(matches!(s.overlay.modal, Some(super::Modal::Palette)));
            assert_eq!(s.overlay.input.read(cx).value(), query);
        });
        v.simulate_keystrokes("escape");
        v.run_until_parked();
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn filled_tabs_and_toggles_paint_the_shared_selection_without_a_bottom_dash() {
    use gpui::{px, rgb, size};
    use typeditor_theme::contracts::{ThemeMode, ThemeProvider};

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("= Heading");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.session.sidebar.update(cx, |side, cx| {
                side.update_model(cx, |m| m.show(super::SidebarTab::Outline))
            });
            s.show_drawer(K::DrawerProblems, w, cx);
        })
    });
    for (key, mode) in [
        (K::ThemeDark, ThemeMode::Dark),
        (K::ThemeLight, ThemeMode::Light),
    ] {
        v.update(|w, cx| shell.update(cx, |s, cx| s.command(key, w, cx)));
        v.run_until_parked();
        let ui = v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.theme.mode(), mode);
            s.ui()
        });
        for filter in ["drawer-filter-error", "drawer-filter-warning"] {
            let button = v.debug_bounds(filter).expect("drawer filter");
            v.simulate_click(button.center(), Default::default());
            v.run_until_parked();
            let (quads, scale) = v.update(|w, _| (w.painted_quads(), w.scale_factor()));
            for (selector, host) in [
                ("file-tab-0", ui.bg_sidebar),
                ("title-LayoutSplit", ui.bg_sidebar),
                ("left-tool-outline", ui.bg_window),
                ("title-toggle-left-panel", ui.bg_window),
                ("title-toggle-bottom-panel", ui.bg_window),
                ("title-toggle-preview-panel", ui.bg_window),
                (filter, ui.bg_sidebar),
                ("outline-filter-heading", ui.bg_sidebar),
            ] {
                let bounds = v
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("missing {selector}"))
                    .scale(scale);
                let wash = typeditor_theme::tokens::Theme::new(mode).selected_bg();
                assert_ne!(wash, host);
                assert!(
                    quads
                        .iter()
                        .any(|q| q.bounds == bounds && q.background == rgb(wash).into()),
                    "{mode:?} {selector} missing active fill at {bounds:?}"
                );
                assert!(
                    !quads.iter().any(|q| q.bounds == bounds
                        && q.border_color == rgb(mode.surfaces().control_border).into()),
                    "{mode:?} {selector} painted a control outline on an active toggle"
                );
                assert!(
                    !quads.iter().any(|q| bounds.contains(&q.bounds.center())
                        && q.bounds.size == size(px(14.), px(2.)).scale(scale)),
                    "{mode:?} {selector} painted a redundant dash"
                );
            }
        }
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn earlier_same_build_wake_cannot_end_a_manual_refresh() {
    let _lane = WORKFLOW.lock();
    for stop in [false, true] {
        let (_dir, app, mut v, shell) = project_window("= Unchanged");
        let hold = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                // Keep GPUI inside this update until the background wake is queued.
                let p = s.session.project.as_ref().expect("project");
                let id = p.wanted;
                assert_eq!(p.latest.as_ref().expect("initial").sequence, 1);
                p.compiler
                    .request(id, BuildTrigger::Refresh)
                    .expect("background refresh");
                assert_eq!(wait_after(p, id, Some(1)).sequence, 2);
                let hold = super::title::hold_compile_lane();
                s.command(K::Compile, w, cx);
                s.refresh_project(w, cx);
                let p = s.session.project.as_ref().expect("project");
                assert_eq!(p.latest.as_ref().expect("earlier wake").sequence, 2);
                assert_eq!(p.compiler.status().pending, Some(id));
                assert_eq!(p.manual_compile, Some((id, 3)));
                hold
            })
        });
        v.run_until_parked();
        let rebuild = v.debug_bounds("build-action").expect("rebuild");
        let cancel = v.debug_bounds("build-stop").expect("stop");
        assert_eq!(rebuild.size, cancel.size);
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                if stop {
                    s.stop_compile(cx);
                    drop(hold);
                } else {
                    drop(hold);
                    let p = s.session.project.as_ref().expect("project");
                    let next = wait_after(p, p.wanted, Some(2));
                    assert_eq!(next.sequence, 3);
                    assert_eq!(p.manual_compile, Some((next.id, next.request_ticket)));
                    s.refresh_project(w, cx);
                }
                assert_eq!(
                    s.session.project.as_ref().expect("project").manual_compile,
                    None
                );
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("build-stop").is_none());
        app.quit();
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn publication_between_manual_target_selection_and_admission_cannot_hide_stop() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("= Unchanged");
    let hold = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let p = s.session.project.as_ref().expect("project");
            let hold = super::title::hold_compile_lane();
            let refresh = || {
                p.compiler
                    .request_tracked(p.wanted, BuildTrigger::Refresh)
                    .unwrap()
            };
            // Skip an admission so neither sequence nor sequence + 1 can
            // stand in for the ticket of the manual request.
            let cancelled = refresh();
            p.compiler.cancel().expect("cancel pending");
            let background = refresh();
            assert!(background > cancelled);

            // Split compile_manual at its handoff to expect_with_manual.
            let target = p.vfs.build_id();
            assert_eq!(p.compiler.latest().expect("initial").sequence, 1);
            drop(hold);
            let earlier = wait_after(p, target, Some(1));
            assert_eq!((earlier.sequence, earlier.request_ticket), (2, background));
            let hold = super::title::hold_compile_lane();
            s.expect_with_manual(target, BuildTrigger::Refresh, true, w, cx);
            s.refresh_project(w, cx);
            let p = s.session.project.as_ref().expect("project");
            assert_eq!(p.latest.as_ref().expect("background").sequence, 2);
            assert_eq!(p.manual_compile, Some((target, background + 1)));
            hold
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("build-stop").is_some());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            drop(hold);
            let p = s.session.project.as_ref().expect("project");
            let next = wait_after(p, p.wanted, Some(2));
            assert_eq!(next.sequence, 3);
            assert_eq!(p.manual_compile, Some((next.id, next.request_ticket)));
            // Keep the compiler busy so only the matching publication can clear Stop.
            let _hold = super::title::hold_compile_lane();
            p.compiler
                .request(p.wanted, BuildTrigger::Refresh)
                .expect("next refresh");
            s.refresh_project(w, cx);
            let p = s.session.project.as_ref().expect("project");
            assert_eq!(p.compiler.status().pending, Some(p.wanted));
            assert_eq!(p.manual_compile, None);
            p.compiler.cancel().expect("cancel pending");
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("build-stop").is_none());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn status_problems_and_rail_toggle_only_the_visible_drawer_tab() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let click = |v: &mut gpui::VisualTestContext, selector, expected: Option<K>| {
        let target = v
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        v.simulate_click(target.center(), Default::default());
        v.run_until_parked();
        assert_eq!(
            v.debug_bounds("bottom-drawer").is_some(),
            expected.is_some()
        );
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(
                s.session.drawer.open.then_some(s.session.drawer.tab),
                expected.map(|key| if key == K::DrawerProblems {
                    super::drawer::Page::Problems
                } else {
                    super::drawer::Page::Build
                }),
                "{selector}"
            );
        });
    };
    click(&mut v, "status-problems", Some(K::DrawerProblems));
    click(&mut v, "status-problems", None);
    click(&mut v, "left-tool-problems", Some(K::DrawerProblems));
    click(&mut v, "left-tool-build-log", Some(K::DrawerBuildLog));
    click(&mut v, "left-tool-build-log", None);
    click(&mut v, "left-tool-build-log", Some(K::DrawerBuildLog));
    click(&mut v, "status-problems", Some(K::DrawerProblems));
    click(&mut v, "drawer-problems", Some(K::DrawerProblems));
    v.update(|w, cx| shell.update(cx, |s, cx| s.layout(super::LayoutPreset::Write, w, cx)));
    v.run_until_parked();
    assert!(v.debug_bounds("bottom-drawer").is_none());
    assert!(v.debug_bounds("status-bar").is_none());
    v.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-shift-d"
    } else {
        "ctrl-shift-d"
    });
    v.run_until_parked();
    assert!(v.debug_bounds("bottom-drawer").is_some());
    v.update(|_, cx| assert_eq!(shell.read(cx).layout.preset, super::LayoutPreset::Split));
    click(&mut v, "left-tool-problems", None);
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn performance_tooltip_uses_custom_frame_and_compile_labels() {
    use typeditor_theme::contracts::{I18nBundle, Locale};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.simulate_accessibility_activation();
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.tr = I18nBundle::from_json(
                Locale::Custom("test".into()),
                r#"{"UiFrameTime":"Frame latency","LastCompile":"Build duration"}"#,
            )
            .unwrap();
            cx.notify();
        })
    });
    v.run_until_parked();
    v.update(|w, _| {
        let tree: serde_json::Value =
            serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
        assert!(
            tree["nodes"]
                .as_object()
                .unwrap()
                .values()
                .filter_map(|n| n["aria"]["label"].as_str())
                .any(|label| label.contains("Frame latency") && label.contains("Build duration"))
        );
    });
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn status_retains_published_diagnostics_during_edit_recompilation() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.simulate_accessibility_activation();
    v.run_until_parked();
    for (text, before, after) in [("#unknown", (0, 0), (1, 0)), ("Hello", (1, 0), (0, 0))] {
        let bounds = v.debug_bounds("status-problems").expect("published counts");
        v.update(|w, cx| {
            let s = shell.read(cx);
            let p = s.session.project.as_ref().unwrap();
            assert_eq!(s.published_counts(p), Some(before));
            p.compiler.set_debounce(Some(Duration::from_secs(1)));
            s.editor().unwrap().update(cx, |e, cx| {
                assert!(e.insert_text(Some(0..e.snapshot().len()), text, w, cx));
            });
        });
        v.run_until_parked();
        assert_eq!(v.debug_bounds("status-problems"), Some(bounds));
        assert_eq!(
            v.debug_bounds("status-dot-problems").is_some(),
            before.0 > 0
        );
        assert!(v.debug_bounds("perf-latency").is_some());
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let p = s.session.project.as_ref().unwrap();
                assert!(p.current().is_none());
                assert_eq!(p.compiler.status().pending, Some(p.wanted));
                assert_eq!(s.published_counts(p), Some(before));
                assert!(s.activity.frames.read(cx).live_frame_ms().is_some());
                let tree: serde_json::Value =
                    serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
                assert!(tree["nodes"].as_object().unwrap().values().any(|node| {
                    node["aria"]["label"].as_str().is_some_and(|label| {
                        label.starts_with(&s.t(K::TooltipPerformance))
                            && label.contains(&s.t(K::Compiling))
                            && label.matches(" ms").count() == 2
                    })
                }));
                p.compiler.set_debounce(Some(Duration::ZERO));
                wait(p, p.wanted);
                s.refresh_project(w, cx);
                // The new publication is installed before drawer indexing finishes.
                let p = s.session.project.as_ref().unwrap();
                assert!(p.current().is_some());
                assert_eq!(s.published_counts(p), Some(before));
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(
                s.published_counts(s.session.project.as_ref().unwrap()),
                Some(after)
            );
        });
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn status_tab_order_paints_clear_focus_inside_full_height_targets() {
    use gpui::{px, rgb, size};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    for (theme, width) in [
        (K::ThemeDark, 1440.),
        (K::ThemeLight, 1440.),
        (K::ThemeLight, 340.),
    ] {
        v.simulate_resize(size(px(width), px(720.)));
        v.update(|w, cx| shell.update(cx, |s, cx| s.command(theme, w, cx)));
        v.run_until_parked();
        let bar = v.debug_bounds("status-bar").expect("status bar");
        let problems = v
            .debug_bounds("status-face-DrawerProblems")
            .expect("diagnostics");
        v.simulate_keystrokes("tab");
        // Enter the status strip through the window's current tab order.
        for _ in 0..64 {
            v.run_until_parked();
            if v.update(|w, cx| {
                let bounds = w.pixel_snap_bounds(problems).scale(w.scale_factor());
                if w.painted_quads()
                    .iter()
                    .any(|q| q.bounds == bounds && q.border_color == rgb(0x3574F0).into())
                {
                    return true;
                }
                w.focus_next(cx);
                false
            }) {
                break;
            }
        }
        let mut faces = vec!["status-face-DrawerProblems"];
        if width > 1180. {
            faces.extend([
                "status-face-GoToLine",
                "status-face-FormatOnSave",
                "status-face-JumpToPage",
                "status-face-Zoom",
            ]);
        }
        faces.push("status-face-Performance");
        for (i, id) in faces.into_iter().enumerate() {
            if i > 0 {
                v.simulate_keystrokes("tab");
                v.run_until_parked();
            }
            let face = v.debug_bounds(id).expect(id);
            assert_eq!(face.size.height, px(18.));
            v.update(|w, _| assert_field_paint(w, face, bar, 0x3574F0));
        }
        for id in ["status-problems", "perf-trigger"] {
            let hit = v.debug_bounds(id).expect(id);
            assert_eq!(hit.size.height, px(24.));
            assert_eq!(hit.center().y, bar.center().y);
        }
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn status_has_one_main_selector_and_one_frame_build_and_memory_trigger() {
    use gpui::{px, size};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.simulate_accessibility_activation();
    v.run_until_parked();
    v.update(|w, cx| {
        let s = shell.read(cx);
        let tree: serde_json::Value =
            serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
        let hint = s.t(K::TooltipPerformance);
        let mut triggers = tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .map(|node| &node["aria"])
            .filter(|aria| aria["role"] == "Button")
            .filter_map(|aria| aria["label"].as_str())
            .filter(|label| label.starts_with(&hint));
        let label = triggers.next().unwrap();
        assert!(triggers.next().is_none());
        assert!(label.contains(&s.t(K::UiFrameTime)), "{label}");
        assert!(label.contains(&s.t(K::LastCompile)), "{label}");
        assert!(
            label.contains(&s.t(K::PreviewCache)) && label.contains("MiB"),
            "{label}"
        );
        assert_eq!(label.matches(" ms").count(), 2, "{label}");
        assert!(!s.overlay.hud);
        assert!(s.activity.frames.read(cx).live_frame_ms().is_some());
    });
    for (width, group_count) in [(1440., 4), (900., 3), (510., 3), (420., 2), (340., 1)] {
        v.simulate_resize(size(px(width), px(720.)));
        v.run_until_parked();
        let bar = v.debug_bounds("status-bar").unwrap();
        assert_eq!(bar.size.height, px(26.));
        let groups = [
            "status-editor",
            "status-formatter",
            "status-preview",
            "perf-trigger",
        ]
        .into_iter()
        .filter_map(|name| v.debug_bounds(name))
        .collect::<Vec<_>>();
        assert_eq!(groups.len(), group_count, "width {width}");
        let dividers = ["status-divider-0", "status-divider-1", "status-divider-2"]
            .into_iter()
            .filter_map(|name| v.debug_bounds(name))
            .collect::<Vec<_>>();
        assert_eq!(dividers.len(), groups.len() - 1);
        for (divider, pair) in dividers.iter().zip(groups.windows(2)) {
            assert_eq!(divider.size, size(px(1.), px(11.)));
            assert_eq!(divider.left() - pair[0].right(), px(12.));
            assert_eq!(pair[1].left() - divider.right(), px(12.));
        }
        let button = v.debug_bounds("perf-trigger").unwrap();
        assert_eq!(button.center().y, bar.center().y);
        if width > 1050. {
            assert!(v.debug_bounds("title-target").is_some());
            assert_eq!(
                v.debug_bounds("status-build"),
                v.debug_bounds("status-problems")
            );
        }
        let latency = v.debug_bounds("perf-latency").unwrap();
        let memory = v.debug_bounds("perf-memory").unwrap();
        assert_eq!(button.right(), bar.right() - px(12.));
        assert!(latency.left() >= button.left() && latency.right() < memory.left());
        assert!(memory.right() <= button.right());
        for (part, open) in [(latency, true), (memory, false)] {
            v.simulate_click(part.center(), Default::default());
            v.run_until_parked();
            assert_eq!(v.debug_bounds("performance-hud").is_some(), open);
        }
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn left_rail_outline_and_hud_have_distinct_bounded_surfaces() {
    use gpui::{px, size};
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut v, shell) = project_window("= Heading");
    let rail = v.debug_bounds("activity-rail").unwrap();
    assert_eq!(rail.size.width, px(42.));
    for (selector, icon) in [
        ("left-tool-files", "rail-icon-files"),
        ("left-tool-search", "rail-icon-search"),
        ("left-tool-outline", "rail-icon-outline"),
        ("left-tool-packages", "rail-icon-packages"),
        ("left-tool-symbols", "rail-icon-symbols"),
        ("left-tool-problems", "rail-icon-problems"),
        ("left-tool-build-log", "rail-icon-build-log"),
        ("left-tool-lsp", "rail-icon-lsp"),
        ("left-tool-settings", "rail-icon-settings"),
    ] {
        let button = v.debug_bounds(selector).unwrap();
        assert_eq!(button.size, size(px(34.), px(34.)), "{selector}");
        assert!(button.left() >= px(4.), "{selector}");
        assert!(button.left() - rail.left() >= px(4.), "{selector}");
        assert!(rail.right() - button.right() >= px(4.), "{selector}");
        let glyph = v.debug_bounds(icon).expect(icon);
        assert_eq!(glyph.size, size(px(22.), px(22.)), "{icon}");
        assert_eq!(glyph.center(), button.center(), "{icon}");
    }
    let files = v.debug_bounds("left-tool-files").unwrap();
    let indicator = v.debug_bounds("rail-indicator-files").unwrap();
    assert_eq!(indicator.size, size(px(2.), px(14.)));
    assert_eq!(indicator.left() - files.left(), px(2.));
    assert_eq!(indicator.center().y, files.center().y);
    let search = v.debug_bounds("left-tool-search").unwrap();
    let hint = if cfg!(target_os = "macos") {
        "icon-hint-在文件中搜索  ⌘+Shift+F"
    } else {
        "icon-hint-在文件中搜索  Ctrl+Shift+F"
    };
    for (x, visible) in [
        (search.left() + px(1.), true),
        (rail.left() + px(1.), false),
    ] {
        v.simulate_mouse_move(gpui::point(x, search.center().y), None, Default::default());
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(500));
        v.run_until_parked();
        assert_eq!(v.debug_bounds(hint).is_some(), visible);
    }
    assert!(
        v.debug_bounds("right-tool-timing").is_none()
            && v.debug_bounds("right-tool-preview").is_none()
    );
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.session.sidebar.update(cx, |side, cx| {
                side.update_model(cx, |m| m.show(super::SidebarTab::Outline))
            })
        })
    });
    v.run_until_parked();
    assert_eq!(v.debug_bounds("search-field").unwrap().size.height, px(30.));
    let filters = v.debug_bounds("outline-filters").unwrap();
    assert_eq!(filters.size.height, px(26.));
    let edge = v.debug_bounds("sidebar-island").unwrap().left() + px(8.);
    for id in ["search-field", "outline-filter-heading", "outline-level-1"] {
        assert_eq!(v.debug_bounds(id).unwrap().left(), edge, "{id}")
    }
    let mut x = filters.left() + px(8.);
    for id in [
        "outline-filter-heading",
        "outline-filter-figure",
        "outline-filter-table",
        "outline-filter-equation",
        "outline-filter-tag",
    ] {
        let b = v.debug_bounds(id).unwrap();
        assert_eq!(b.size, size(px(26.), px(26.)));
        assert_eq!(b.left(), x);
        x = b.right() + px(4.);
    }
    // GPUI debug selectors are static, while outline row IDs are content-derived.
    static BADGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let id = v.update(|_, cx| {
        shell
            .read(cx)
            .session
            .sidebar
            .read(cx)
            .model()
            .row(0)
            .unwrap()
            .id
            .0
    });
    let badge = v
        .debug_bounds(BADGE.get_or_init(|| format!("outline-page-{id}")))
        .unwrap();
    assert_eq!(badge.size.height, px(16.));
    assert!(
        badge.right()
            <= filters.right()
                - px(typeditor_theme::contracts::PANE_PADDING_X
                    + typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH)
    );
    let trigger = v.debug_bounds("perf-trigger").unwrap();
    assert_eq!(trigger.right(), px(1428.));
    v.simulate_click(trigger.center(), Default::default());
    v.run_until_parked();
    let hud = v.debug_bounds("performance-hud").unwrap();
    let bar = v.debug_bounds("status-bar").unwrap();
    assert_eq!(
        hud.bottom_right(),
        gpui::point(px(1430.), bar.top() - px(6.))
    );
    assert_eq!(hud.size.width, px(436.));
    let label = v.debug_bounds("perf-label-0").unwrap();
    let value = v.debug_bounds("perf-value-0").unwrap();
    assert_eq!(label.size.width, px(142.));
    assert_eq!(value.left() - label.right(), px(12.));
    assert!(value.right() <= hud.right() - px(12.));
    v.simulate_resize(size(px(340.), px(320.)));
    v.run_until_parked();
    let compact = v.debug_bounds("performance-hud").unwrap();
    let value = v.debug_bounds("perf-value-0").unwrap();
    assert_eq!(compact.size.width, px(320.));
    assert!(value.right() <= compact.right() - px(12.) && compact.top() >= px(10.));
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.overlay.notice = Some(K::FileChanged);
            cx.notify();
        })
    });
    v.run_until_parked();
    let close = v.debug_bounds("close-hud").unwrap();
    v.simulate_click(close.center(), Default::default());
    v.run_until_parked();
    assert!(v.debug_bounds("performance-hud").is_none());
    v.update(|_, cx| assert_eq!(shell.read(cx).overlay.notice, Some(K::FileChanged)));
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn tab_popup_uses_compact_rows_and_dismisses_with_escape() {
    use gpui::{MouseButton, px};
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut v, shell) = project_window("= Heading");
    let tab = v.debug_bounds("file-tab-0").unwrap();
    v.simulate_mouse_down(tab.center(), MouseButton::Right, Default::default());
    v.simulate_mouse_up(tab.center(), MouseButton::Right, Default::default());
    v.run_until_parked();
    let menu = v.debug_bounds("workbench-menu").unwrap();
    let first = v.debug_bounds("menu-row-0").unwrap();
    assert_surface_paint(
        &mut v,
        &shell,
        &["workbench-menu"],
        &["menu-divider-3", "menu-divider-6"],
    );
    assert_eq!(first.top() - menu.top(), px(6.));
    assert_eq!(first.size.height, px(26.));
    v.simulate_keystrokes("down escape");
    v.run_until_parked();
    assert!(v.debug_bounds("workbench-menu").is_none());
    app.quit();
}

#[test]
fn project_signals_wake_on_publication_and_untracked_file_creation() {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    fs::write(t.0.join("main.typ"), "Hello").unwrap();
    let project = t.open();
    let events = project.signals.receiver.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let listener = std::thread::spawn(move || {
        while let Ok(signal) = events.recv_blocking() {
            if tx.send(signal).is_err() {
                break;
            }
        }
    });
    let receive = |expected| {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let event = rx
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .unwrap();
            if event == expected {
                break;
            }
        }
    };
    receive(project::Signal::Build);
    assert!(project.compiler.latest().is_some());
    fs::write(t.0.join("new-chapter.typ"), "Heading").unwrap();
    receive(project::Signal::Tree);
    drop(project);
    listener.join().unwrap();
}

#[test]
fn directly_opened_paper_includes_parent_template_in_root() {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    for root in [t.0.clone(), t.0.join("d/".repeat(14))] {
        let folder = root.join("paper");
        fs::create_dir_all(&folder).unwrap();
        fs::write(root.join("ctexart.typ"), "#let title = [Chapter]").unwrap();
        let entry = folder.join("paper.typ");
        let resolve = |source: &str| {
            fs::write(&entry, source).unwrap();
            let Start::Project(plan) =
                project::resolve(entry.clone(), &Default::default()).unwrap()
            else {
                panic!("expected a paper project")
            };
            plan
        };
        let plan = resolve(
            r#"// #include "../../wrong.typ"
#import "../ctexart.typ": *
#title"#,
        );
        assert_eq!(plan.config.root, root);
        assert_eq!(plan.config.main, PathBuf::from("paper/paper.typ"));
        let (p, _) = Project::open(plan, vec![], Settings::default()).unwrap();
        assert!(wait(&p, p.wanted).last_success.is_some());
        drop(p);

        let missing = r#"#include "../../../../../../../../../../nonexistent.typ""#;
        assert_eq!(resolve(missing).config.root, folder);
        let mixed = format!("{missing}\n#import \"../ctexart.typ\": *");
        assert_eq!(resolve(&mixed).config.root, root);
    }
}

#[test]
fn opening_binary_media_never_constructs_a_typst_project() {
    use super::media::Kind;
    let temp = Temp::new();
    for ext in ["PNG", "jpg", "jpeg", "WEBP", "gif", "svg", "pDf"] {
        let file = temp.0.join(format!("插图.{ext}"));
        fs::write(&file, [0xff, 0xd8, 0x80, 0x00]).unwrap();
        let Start::Media(item) = project::resolve(file.clone(), &Default::default()).unwrap()
        else {
            panic!("unexpected text route")
        };
        assert_eq!(item.bytes, 4);
        assert_eq!(item.path, file);
        assert_eq!(
            item.kind,
            if ext == "pDf" { Kind::Pdf } else { Kind::Image }
        );
    }
    for ext in ["typ", "bib", "md", "json", "toml", "txt"] {
        let file = temp.0.join(format!("图.png.{ext}"));
        fs::write(&file, "参考文献").unwrap();
        assert!(matches!(
            project::resolve(file, &Default::default()).unwrap(),
            Start::Project(_)
        ));
    }
    let folder = temp.0.join("book.pdf");
    fs::create_dir(&folder).unwrap();
    assert!(matches!(
        project::resolve(folder, &Default::default()).unwrap(),
        Start::Empty(_)
    ));
}

#[test]
fn pdf_handler_receives_one_literal_absolute_argument() {
    let temp = Temp::new();
    let file = temp.0.join("论文 & 100% $(echo) #1.pdf");
    fs::write(&file, b"%PDF-1.7").unwrap();
    let command = super::media::system_command(&file).unwrap();
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        vec![file.as_os_str()]
    );
    assert!(super::media::system_command(std::path::Path::new("local.pdf")).is_err());
    let text = temp.0.join("a.pdf.txt");
    fs::write(&text, "").unwrap();
    assert!(super::media::system_command(&text).is_ok());
}

#[test]
fn empty_folder_requires_explicit_creation_and_never_overwrites() {
    let temp = Temp::new();
    assert!(matches!(
        project::resolve(temp.0.clone(), &Default::default()).unwrap(),
        Start::Empty(_)
    ));
    let unrelated = temp.0.join("notes.txt");
    fs::write(&unrelated, "keep").unwrap();
    let path = project::create_main(&temp.0).unwrap();
    assert_eq!(path, temp.0.join("main.typ"));
    assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    fs::write(&path, "私人文稿").unwrap();
    assert_eq!(
        project::create_main(&temp.0).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "私人文稿");
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
}
#[test]
fn new_projects_scaffold_and_compile() {
    use typeditor_core::vfs::{UniverseError, create_empty_project, scaffold_template_from_dir};

    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
    let empty = create_empty_project(&temp.0, "Empty project").unwrap();
    assert_eq!(empty, temp.0.join("Empty project").join("main.typ"));
    assert_eq!(fs::metadata(&empty).unwrap().len(), 0);
    for name in ["", "../escape", "nested/name", "CON"] {
        assert!(matches!(
            create_empty_project(&temp.0, name),
            Err(UniverseError::InvalidProjectName(invalid)) if invalid == name
        ));
    }
    assert!(matches!(
        create_empty_project(&temp.0, "Empty project"),
        Err(UniverseError::DirectoryNotEmpty(path)) if path == empty.parent().unwrap()
    ));

    let package = temp.0.join("package");
    let source = package.join("template");
    let nested = source.join("chapters");
    fs::create_dir_all(&nested).unwrap();
    let chapter = "= Second page";
    fs::write(nested.join("intro.typ"), chapter).unwrap();
    fs::write(
        source.join("main.typ"),
        "= First page\n#pagebreak()\n#include \"chapters/intro.typ\"",
    )
    .unwrap();
    let destination = temp.0.join("From template");
    let scaffold =
        scaffold_template_from_dir(&package, "template", "main.typ", &destination).unwrap();
    assert_eq!(scaffold, destination.join("main.typ"));
    assert_eq!(
        fs::read_to_string(destination.join("chapters").join("intro.typ")).unwrap(),
        chapter
    );
    let occupied = temp.0.join("Occupied");
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("notes.txt"), "keep").unwrap();
    assert!(matches!(
        scaffold_template_from_dir(&package, "template", "main.typ", &occupied),
        Err(UniverseError::DirectoryNotEmpty(path)) if path == occupied
    ));
    assert!(!occupied.join("main.typ").exists());
    assert_eq!(
        fs::read_to_string(occupied.join("notes.txt")).unwrap(),
        "keep"
    );

    for (entry, pages) in [(empty, 1), (scaffold, 2)] {
        let project = Project::open(
            ProjectConfig::new(entry.parent().unwrap(), entry.file_name().unwrap()),
            vec![],
            Settings::default(),
        )
        .unwrap()
        .0;
        let publication = wait(&project, project.wanted);
        assert_eq!(
            publication.outcome,
            CompileOutcome::Success,
            "{entry:?}: {:?}",
            publication.diagnostics
        );
        assert_eq!(
            publication.last_success.as_ref().unwrap().pages.len(),
            pages,
            "{entry:?}"
        );
    }
}
#[test]
fn live_overlay_survives_entry_switch_but_changed_disk_rejects_transfer() {
    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
    let path = temp.0.join("main.typ");
    fs::write(&path, "original").unwrap();
    fs::write(temp.0.join("other.typ"), "#include \"main.typ\"").unwrap();
    let first = temp.open();
    let id = first.vfs.main();
    let transfer = || {
        vec![Overlay {
            path: path.clone(),
            id,
            rev: FileRev(7),
            saved: FileRev(0),
            disk: project::DiskStamp::new("original"),
            text: Rope::from_str("unsaved"),
        }]
    };
    let next = || {
        Project::open(
            ProjectConfig::new(&temp.0, "other.typ"),
            transfer(),
            Settings::default(),
        )
    };
    let second = next().unwrap().0;
    assert_ne!(first.wanted.project_epoch, second.wanted.project_epoch);
    let (rev, source) = second.vfs.source(id).unwrap();
    assert_eq!(rev, FileRev(7));
    assert_eq!(source.text(), "unsaved");
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    fs::write(&path, "external").unwrap();
    assert!(next().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "external");
}
fn failed_after_success(temp: &Temp) -> (Project, Arc<BuildPublication>, Arc<BuildPublication>) {
    let path = temp.0.join("main.typ");
    fs::write(&path, "= 标题").unwrap();
    let project = temp.open();
    let old = wait(&project, project.wanted);
    let id = project.vfs.main();
    let edit = EditTxn {
        id,
        base_rev: FileRev(0),
        new_rev: FileRev(1),
        range_utf8: 0..0,
        inserted: "#nonexistent_variable\n".into(),
        rope_snapshot: None,
    };
    let wanted = project.vfs.apply_edit(edit).unwrap();
    project
        .compiler
        .request(wanted, BuildTrigger::Edit)
        .unwrap();
    let error = wait(&project, wanted);
    assert_eq!(error.outcome, CompileOutcome::Failure);
    assert_eq!(error.last_success.as_ref().unwrap().id, old.id);
    (project, old, error)
}
#[test]
fn coalesced_failure_exports_retained_success_with_its_producer_timestamp() {
    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
    let (project, old, error) = failed_after_success(&temp);
    assert!(matches!(
        super::export::export_snapshot(&error, None),
        Err(K::ConfirmOldVersion)
    ));
    // The shell did not observe the success before this failure arrived.
    assert!(project.latest.is_none());
    let (snapshot, version) = super::export::export_snapshot(&error, Some(error.sequence)).unwrap();
    let success = old.last_success.as_ref().unwrap();
    assert!(
        matches!(&version, ExportVersion::ConfirmedPrevious { compiled_at_unix_ms, confirmed_sequence, .. }
        if *compiled_at_unix_ms == success.compiled_at_unix_ms && *confirmed_sequence == success.sequence)
    );
    let request = ExportJobRequest {
        job_id: 1,
        snapshot,
        version,
        format: ExportFormat::default(),
        range: PageRangeSpec::All,
        output_path: temp.0.join("retained.pdf"),
        overwrite: Arc::from([]),
    };
    let result = ExportEngine::new()
        .submit(&request)
        .unwrap()
        .result
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    assert!(matches!(result, ExportOutcome::Completed { .. }));

    assert!(temp.0.join("retained.pdf").is_file());
}
#[test]
fn failed_compile_retains_snapshot_and_save_refuses_external_change() {
    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
    let (project, _, _) = failed_after_success(&temp);
    let id = project.vfs.main();
    let path = temp.0.join("main.typ");
    fs::write(&path, "outside").unwrap();
    let result = project
        .vfs
        .save_async(id)
        .unwrap()
        .recv_timeout(Duration::from_secs(8))
        .unwrap();
    assert!(result.is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "outside");
}
#[test]
fn export_unsaved_revision_rejects_unapproved_overwrite() {
    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
    let path = temp.0.join("main.typ");
    fs::write(&path, "First").unwrap();
    let project = temp.open();
    let id = project.vfs.main();
    let edit = EditTxn {
        id,
        base_rev: FileRev(0),
        new_rev: FileRev(1),
        range_utf8: 5..5,
        inserted: "\n#pagebreak()\nSecond".into(),
        rope_snapshot: None,
    };
    let wanted = project.vfs.apply_edit(edit).unwrap();
    project
        .compiler
        .request(wanted, BuildTrigger::Edit)
        .unwrap();
    let publication = wait(&project, wanted);
    let snapshot = publication.last_success.clone().unwrap();
    assert_eq!(snapshot.pages.len(), 2);
    let engine = ExportEngine::new();
    for (format, ext) in [
        (ExportFormat::default(), "pdf"),
        (ExportFormat::Png { dpi: 144 }, "png"),
        (ExportFormat::Svg, "svg"),
    ] {
        let request = ExportJobRequest {
            job_id: 1,
            snapshot: snapshot.clone(),
            version: ExportVersion::Current {
                id: wanted,
                sequence: snapshot.sequence,
            },
            format,
            range: PageRangeSpec::Current(2),
            output_path: path.with_extension(ext),
            overwrite: Arc::from([]),
        };
        let preview = engine.preflight(&request).unwrap();
        assert_eq!(preview.files.len(), 1);
        let run = || {
            engine
                .submit(&request)
                .unwrap()
                .result
                .recv_timeout(Duration::from_secs(30))
                .unwrap()
        };
        assert!(matches!(run(), ExportOutcome::Completed { .. }));
        let out = &preview.files[0];
        assert!(fs::metadata(out).unwrap().len() > 20);
        fs::write(out, "mine").unwrap();
        assert_eq!(engine.preflight(&request).unwrap().conflicts, preview.files);
        assert!(matches!(run(), ExportOutcome::Failed { .. }));
        assert_eq!(fs::read_to_string(out).unwrap(), "mine");
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "First");
}
#[test]
fn page_selection_is_revalidated_after_layout_changes() {
    let mut e = Export::default();
    e.change(ExportFormat::Svg, 1428);
    assert!(e.range("", 100).is_err());
    assert_eq!(
        e.range("", 3000).unwrap(),
        (PageRangeSpec::Current(1428), 1)
    );
    e.range = None;
    assert_eq!(e.range("1428-1430", 3000).unwrap().1, 3);
    assert_eq!(e.range("2-1", 3), Err(PageRangeError::Reversed));
    assert!(e.range("0", 3).is_err());
    e.change(ExportFormat::default(), 1);
    assert_eq!(e.range("", 3000).unwrap().1, 1);
}
#[test]
fn utf8_jumps_count_unicode_scalars() {
    let rope = Rope::from_str("a😀\n中文");
    assert_eq!(coordinates(&rope, 2), None);
    assert_eq!(coordinates(&rope, 5), Some((0, 2)));
    assert_eq!(coordinates(&rope, 9), Some((1, 1)));
    assert_eq!(coordinates(&rope, 99), None);
}
#[test]
fn split_clamps_without_changing_saved_preference() {
    assert_eq!(split_width(1000., 0.55), 550.);
    assert_eq!(split_width(720., 0.75), 400.);
    assert_eq!(split_width(800., 0.9), 480.);
}
#[test]
fn fuzzy_search_handles_cjk_and_relative_paths() {
    assert!(fuzzy("章节/高斯积分.typ", "高积T"));
    assert!(!fuzzy("chapters/Intro.typ", "tpz"));
}
#[test]
fn connected_replay_records_only_observed_events() {
    let port = super::replay::Port::new(Instant::now());
    let mut driver = port.driver();
    driver.dispatch(7, ReplayAction::Input("写".into()));
    let mut stages = vec![];
    driver.drain_events(&mut |e| stages.push(e.stage));
    assert!(stages.is_empty());
    assert_eq!(driver.performance().raster_ms, None);
    port.update_perf(&typeditor_core::contracts::PerfSnapshot {
        total_pages: Some(3),
        ..Default::default()
    });
    assert_eq!(driver.performance().total_pages, Some(3));
}

#[test]
fn directory_entry_ranking_and_persisted_main_respect_workspace_boundaries() {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    let other = Temp::new();
    for ignored in typeditor_core::vfs::IGNORED_TREE_DIRS {
        let dir = t.0.join(ignored);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("hidden.typ"), "= Not an entry").unwrap();
    }
    for (path, body) in [
        ("main.typ", ""),
        ("a.typ", "#let template(body) = [= Helper\n#body]"),
        ("b.typ", "// #show: helper\n#let f=42"),
        ("book.typ", "= 文稿\n正文"),
        ("chapter.typ", "= Annex"),
    ] {
        fs::write(t.0.join(path), body).unwrap();
    }
    let mut settings = Settings::default();
    let choose = |s: &Settings| {
        let Start::Project(plan) = project::resolve(t.0.clone(), &s.workspace_mains).unwrap()
        else {
            panic!()
        };
        plan
    };
    let plan = choose(&settings);
    assert_eq!(plan.config.main, PathBuf::from("book.typ"));
    let (p, _) = Project::open(plan, vec![], settings.clone()).unwrap();
    assert_eq!(p.tree.files().count(), 5);
    assert_eq!(p.tree.scope, typeditor_sidebar::panels::FileScope::MainDag);
    settings.remember_main(p.root(), std::path::Path::new("chapter.typ"));
    settings.remember_main(&other.0, std::path::Path::new("other.typ"));
    let restored: Settings =
        serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(restored.workspace_mains.len(), 2);
    assert_eq!(choose(&restored).config.main, PathBuf::from("chapter.typ"));
    fs::remove_file(t.0.join("chapter.typ")).unwrap();
    assert_eq!(choose(&restored).config.main, PathBuf::from("book.typ"));
    fs::write(t.0.join("main.typ"), "Preferred").unwrap();
    assert_eq!(choose(&restored).config.main, PathBuf::from("main.typ"));
    fs::write(t.0.join("chapter.typ"), "= Restored").unwrap();
    assert_eq!(choose(&restored).config.main, PathBuf::from("main.typ"));
}

#[test]
fn absolute_asset_references_promote_only_to_the_nearest_matching_ancestor() {
    let t = Temp::new();
    let folder = t.0.join("docs/nested");
    fs::create_dir_all(&folder).unwrap();
    let entry = folder.join("entry.typ");
    for expr in [
        r#"#image("/assets/figure.png")"#,
        r#"#bibliography("/assets/ref.bib")"#,
        r#"#include "/assets/body.typ""#,
        r#"#import "/assets/lib.typ": *"#,
    ] {
        fs::write(
            &entry,
            format!("// #image(\"/not-real.png\")\n#import \"../theme.typ\": *\n{expr}"),
        )
        .unwrap();
        let asset = expr.split('"').nth(1).unwrap().trim_start_matches('/');
        let target = t.0.join(asset);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, b"test").unwrap();
        let Start::Project(plan) = project::resolve(entry.clone(), &Default::default()).unwrap()
        else {
            panic!()
        };
        assert_eq!(plan.config.root, t.0);
        let near = t.0.join("docs").join(asset);
        fs::create_dir_all(near.parent().unwrap()).unwrap();
        fs::write(near, b"test").unwrap();
        let Start::Project(plan) = project::resolve(entry.clone(), &Default::default()).unwrap()
        else {
            panic!()
        };
        assert_eq!(plan.config.root, t.0.join("docs"));
    }
}

#[test]
fn metadata_cards_precede_editor_and_vfs_admission() {
    use super::{
        media::{Kind, TEXT_LIMIT},
        project::Opened,
    };
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    fs::write(t.0.join("main.typ"), "= Main").unwrap();
    let p = t.open();
    let large = t.0.join("large.typ");
    fs::write(&large, [b'a'; 8192]).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&large)
        .unwrap()
        .set_len(TEXT_LIMIT + 1)
        .unwrap();
    let binary = t.0.join("binary.unknown");
    fs::write(&binary, b"prefix\0tail").unwrap();
    let invalid = t.0.join("bad.typ");
    fs::write(&invalid, b"hey\xff").unwrap();
    for (path, kind) in [
        (large, Kind::TooLarge),
        (binary, Kind::Binary),
        (invalid, Kind::Binary),
    ] {
        let Start::Media(item) = project::resolve(path.clone(), &Default::default()).unwrap()
        else {
            panic!()
        };
        assert_eq!(item.kind, kind);
        assert_eq!(item.bytes, path.metadata().unwrap().len());
        let project::TabContent::Attachment(card) = Opened::inspect(&p.vfs, &path).unwrap() else {
            panic!()
        };
        assert_eq!(card.kind, kind);
        assert!(
            project::Engine::open(
                ProjectConfig::new(&t.0, path.file_name().unwrap()),
                &Settings::default()
            )
            .is_err()
        );
        // A previous VFS read would retain the rejected bytes in its file version.
        fs::write(&path, "safe").unwrap();
        assert!(matches!(
            Opened::inspect(&p.vfs, &path).unwrap(),
            project::TabContent::Document(_)
        ));
    }
    let split = t.0.join("boundary.txt");
    fs::write(&split, format!("{}中", "a".repeat(8191))).unwrap();
    assert!(matches!(
        project::resolve(split.clone(), &Default::default()).unwrap(),
        Start::Project(_)
    ));
    assert!(matches!(
        Opened::inspect(&p.vfs, &split).unwrap(),
        project::TabContent::Document(_)
    ));
}

#[test]
fn headless_project_commands_share_one_session() -> gpui::Result<()> {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    fs::write(t.0.join("main.typ"), "#include \"part.typ\"")?;
    fs::write(t.0.join("part.typ"), "Hello")?;
    let cmd = concat!(
        "\u{feff} \n\n\u{feff}",
        r#"{"cmd":"status"}
{"cmd":"dependencies"}
{"cmd":"list_dir"}
{"cmd":"harnesses"}
{"cmd":"read_file","path":"part.typ"}
{"cmd":"edit_file","path":"part.typ","start":0,"end":5,"text":"World"}
{"cmd":"save_file","path":"part.typ"}
{"cmd":"compile"}
{"cmd":"export","format":"pdf","output":"result.pdf"}
{"cmd":"export","format":"png","output":"result.png"}
{"cmd":"export","format":"svg","output":"result.svg"}
{"cmd":"jump_from_click","page":1,"x_pt":15,"y_pt":22}
{"cmd":"quit"}
"#
    );
    let mut output = vec![];
    super::headless::serve(
        ProjectConfig::new(&t.0, "main.typ"),
        &Settings::default(),
        cmd.as_bytes(),
        &mut output,
    )?;
    let replies = String::from_utf8(output)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(replies.len(), 13);
    assert!(replies.iter().all(|v| v["ok"] == true), "{replies:?}");
    assert_eq!(replies[1]["edges"][0]["kind"], "include");
    assert_eq!(replies[2]["entries"].as_array().map(Vec::len), Some(2));
    assert!(
        replies[3]["harnesses"]
            .as_array()
            .is_some_and(|v| v.len() >= 4)
    );
    assert_eq!(replies[4]["text"], "Hello");
    assert_eq!(fs::read_to_string(t.0.join("part.typ"))?, "World");
    assert!(t.0.join("result.pdf").is_file());
    for i in [8, 9, 10] {
        assert!(
            replies[i]["files"][0]
                .as_str()
                .is_some_and(|p| fs::metadata(p).is_ok_and(|m| m.len() > 20))
        );
    }
    Ok(())
}
#[test]
fn headless_protocol_compiles_and_queries_a_real_document() -> gpui::Result<()> {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    fs::write(t.0.join("main.typ"), "= Hello\nA paragraph here.")?;
    fs::write(t.0.join("data.bin"), b"hi\0")?;
    let commands = r#"{"cmd":"status"}
{"cmd":"compile"}
{"cmd":"outline"}
{"cmd":"diagnostics"}
{"cmd":"memory"}
{"cmd":"inspect_file","path":"data.bin"}
{"cmd":"jump_from_cursor","file":"main.typ","offset":12}
{"cmd":"inspect_file","path":"../escape"}
invalid
{"cmd":"quit"}
{"cmd":"status"}
"#;
    let config = ProjectConfig::new(&t.0, "main.typ");
    let mut output = vec![];
    super::headless::serve(
        config.clone(),
        &Settings::default(),
        commands.as_bytes(),
        &mut output,
    )?;
    let replies: Vec<serde_json::Value> = String::from_utf8(output)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(replies.len(), 10);
    assert!(replies[..7].iter().all(|r| r["ok"] == true), "{replies:?}");
    assert_eq!(replies[0]["pages"], 1);
    assert_eq!(replies[1]["outcome"], "success");
    assert_ne!(replies[0]["sequence"], replies[1]["sequence"]);
    assert_eq!(replies[2]["outline"][0]["title"], "Hello");
    assert_eq!(replies[3]["diagnostics"], serde_json::json!([]));
    assert!(replies[4]["compile_paused"].is_boolean());
    assert_eq!(replies[5]["kind"], "binary");
    assert_eq!(replies[6]["positions"][0]["page"], 1);
    assert_eq!(replies[7]["ok"], false);
    assert_eq!(replies[8]["ok"], false);
    assert_eq!(replies[9]["cmd"], "quit");
    fs::write(t.0.join("main.typ"), "#unknown()")?;
    let mut failure = Vec::new();
    super::headless::serve(
        config,
        &Settings::default(),
        b"{\"cmd\":\"diagnostics\"}\n".as_slice(),
        &mut failure,
    )?;
    let result: serde_json::Value = serde_json::from_slice(&failure)?;
    assert_eq!(result["diagnostics"][0]["severity"], "error");
    Ok(())
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn compile_pause_and_deferred_preview_offer_a_real_retry() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("= Intro");
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings =
                serde_json::from_str(r#"{"compile_mode":"manual","reduce_motion":true}"#).unwrap();
            let id = s.session.project.as_ref().unwrap().wanted;
            s.expect(id, BuildTrigger::Edit, w, cx);
            s.start_canvas(w, cx);
            let project = s.session.project.as_ref().unwrap();
            assert!(project.deferred);
            assert_eq!(s.compile_badge(project).0, s.t(K::CompileDeferred));
        })
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("preview-retry").is_some());
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.apply_memory(
                super::MemoryStatus {
                    compile_paused: true,
                    pressure: super::Pressure::Critical,
                    rss_bytes: Some(4 << 30),
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(
                s.compile_badge(s.session.project.as_ref().unwrap()).0,
                s.t(K::MemoryPaused)
            );
        })
    });
    visual.run_until_parked();
    let retry = visual.debug_bounds("preview-retry").unwrap();
    visual.simulate_click(retry.center(), Default::default());
    visual.run_until_parked();
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let p = s.session.project.as_ref().unwrap();
            assert!(!p.deferred);
            assert!(
                p.compiler.latest().is_some_and(|b| b.id == p.wanted)
                    || p.compiler.status().pending == Some(p.wanted)
                    || p.compiler.status().running == Some(p.wanted)
            );
            s.apply_memory(super::MemoryStatus::default(), cx);
        })
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("preview-retry").is_none());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn breadcrumb_reuses_the_heading_until_cursor_or_publication_changes() {
    let _lane = WORKFLOW.lock();
    // Use a heap-backed heading so clones of the cached SharedString share
    // storage. Short headings are stored inline and copied by value.
    let title = "A heading long enough to require shared storage";
    let initial_text = format!("= {title}\nBody\n= Other\nText");
    let (_dir, app, mut v, shell) = project_window(&initial_text);
    let heading = |v: &mut gpui::VisualTestContext| {
        v.update(|_, cx| {
            let s = shell.read(cx);
            let p = s.session.project.as_ref().unwrap();
            (
                p.wanted,
                s.breadcrumb_heading(p, s.active().unwrap(), cx).unwrap(),
            )
        })
    };
    let (initial, first) = heading(&mut v);
    assert_eq!(first.as_ref(), title);
    v.update(|_, cx| shell.update(cx, |_, cx| cx.notify()));
    v.run_until_parked();
    assert_eq!(first.as_ptr(), heading(&mut v).1.as_ptr());
    let end = initial_text.len();
    v.update(|w, cx| shell.update(cx, |s, cx| assert!(s.jump(end, s.now(), w, cx))));
    assert_eq!(heading(&mut v).1.as_ref(), "Other");
    v.update(|w, cx| {
        shell.read(cx).editor().unwrap().update(cx, |e, cx| {
            assert!(e.insert_text(Some(0..end), &initial_text.replace("Other", "Final"), w, cx));
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let p = s.session.project.as_ref().unwrap();
            assert_ne!(initial, p.wanted);
            wait(p, p.wanted);
            s.refresh_project(w, cx);
            assert_eq!(s.editor().unwrap().read(cx).selection().head_utf8, end);
        })
    });
    assert_eq!(heading(&mut v).1.as_ref(), "Final");
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn pending_edits_and_failed_builds_preserve_breadcrumb_and_dependency_tree() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("= 引言\nBody\n#include \"src/chapter.typ\"");
    let (mut live, initial, deps) = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            // Hold the edited build unpublished until the pending frame has rendered.
            let manual = serde_json::from_str(
                r#"{"compile_mode":"manual","auto_save":false,"reduce_motion":true}"#,
            )
            .unwrap();
            let live = std::mem::replace(&mut s.settings, manual);
            s.jump("= 引言\nBody".len(), s.now(), w, cx);
            let p = s.session.project.as_ref().unwrap();
            assert_eq!(p.dependencies.len(), 2);
            let heading = p
                .last_search_index
                .as_ref()
                .unwrap()
                .heading_at_source(p.vfs.main(), 0)
                .unwrap();
            assert_eq!(heading.title, "引言");
            (live, p.wanted, p.dependencies.clone())
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("breadcrumb-heading").is_some());
    v.simulate_input("x");
    v.run_until_parked();
    assert!(v.debug_bounds("breadcrumb-heading").is_some());
    v.update(|w, cx| {
        let editor = shell.update(cx, |s, cx| {
            let p = s.session.project.as_ref().unwrap();
            assert_ne!(p.wanted, initial);
            assert!(p.compiler.search_index(p.wanted).is_err());
            live.auto_save = false;
            s.settings = live;
            cx.notify();
            s.editor().unwrap()
        });
        editor.update(cx, |e, cx| {
            // Force an incomplete read set and a failed index without any heading.
            assert!(e.insert_text(Some(0..e.snapshot().len()), "$1/21321", w, cx));
        });
    });
    let publish_failure = |v: &mut gpui::VisualTestContext, after| {
        let seq = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let p = s.session.project.as_ref().unwrap();
                let failed = wait_after(p, p.wanted, after);
                assert_eq!(failed.outcome, CompileOutcome::Failure);
                s.refresh_project(w, cx);
                failed.sequence
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("breadcrumb-heading").is_some());
        v.update(|_, cx| {
            let s = shell.read(cx);
            let p = s.session.project.as_ref().unwrap();
            assert_eq!(p.current().unwrap().sequence, seq);
            assert!(
                s.session
                    .drawer
                    .counts(p.current().expect("current build"))
                    .expect("current counts")
                    .0
                    > 0
            );
            assert_eq!(p.dependencies, deps);
            assert_eq!(
                s.session.sidebar.read(cx).model().row(1).unwrap().title,
                "chapter.typ"
            );
        });
        seq
    };
    let failed = publish_failure(&mut v, None);
    assert!(v.debug_bounds("preview-failure").is_none());
    v.simulate_keystrokes("f5");
    // A same-revision manual retry reports errors immediately in Problems
    // while the last good preview stays unobstructed.
    assert!(publish_failure(&mut v, Some(failed)) > failed);
    assert!(v.debug_bounds("status-problems").is_some());
    assert!(v.debug_bounds("preview-failure").is_none());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn disclosure_loads_one_directory_without_switching_the_main() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("#include \"src/chapter.typ\"");
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let m = s.session.sidebar.read(cx).model();
            assert_eq!(m.len(), 2);
            assert_eq!(m.row(0).unwrap().title, "main.typ");
            assert_eq!(m.row(1).unwrap().title, "chapter.typ");
            s.change_scope(typeditor_sidebar::panels::FileScope::ProjectFiles, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let s = shell.read(cx);
        let m = s.session.sidebar.read(cx).model();
        assert_eq!(m.len(), 2);
        let row = m.row(0).unwrap();
        assert_eq!(row.title, "src");
    });
    let b = visual
        .debug_bounds("disclose-src")
        .expect("folder disclosure");
    visual.simulate_click(b.center(), Default::default());
    visual.run_until_parked();
    visual.update(|_, cx| {
        let s = shell.read(cx);
        let m = s.session.sidebar.read(cx).model();
        let labels = m
            .rows(0..m.len())
            .map(|r| r.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["src", "deeper", "chapter.typ", "main.typ"]);
        assert_eq!(
            s.session.project.as_ref().unwrap().main(),
            std::path::Path::new("main.typ")
        );
    });
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.change_scope(typeditor_sidebar::panels::FileScope::MainDag, cx)
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let s = shell.read(cx);
        let m = s.session.sidebar.read(cx).model();
        assert_eq!(m.len(), 2);
        assert_eq!(m.row(0).unwrap().title, "main.typ");
        assert_eq!(m.row(1).unwrap().title, "chapter.typ");
    });
    drop(visual);
    drop(app);
}
#[test]
fn breadcrumb_uses_components_for_mixed_windows_and_unix_paths() {
    let segments = super::chrome::breadcrumb_segments(r"papers\energy_deposition//中文.typ");
    assert!(segments.eq(["papers", "energy_deposition", "中文.typ"]));
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn deep_breadcrumb_keeps_the_extension_when_the_filename_shrinks() {
    use gpui::px;
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hi");
    assert!(v.debug_bounds("breadcrumb-ancestors").is_none());
    let stem = "文档-chapter-".repeat(10);
    let path = dir.0.join("src/deeper").join(format!("{stem}.typ"));
    fs::write(&path, "Body").unwrap();
    v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(path, None, w, cx)));
    v.run_until_parked();
    let ancestors = v.debug_bounds("breadcrumb-ancestors").unwrap();
    let name = v.debug_bounds("breadcrumb-stem").unwrap();
    let suffix = v.debug_bounds("breadcrumb-extension").unwrap();
    let (full, ext) = v.update(|w, _| {
        (
            super::surface::advance(w, &stem, 12.),
            super::surface::advance(w, ".typ", 12.),
        )
    });
    assert!(ancestors.right() < name.left());
    assert!(name.size.width > px(0.) && name.size.width < full);
    assert_eq!(name.right(), suffix.left());
    assert!(suffix.size.width >= ext - px(1.));
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn title_menus_clear_the_brand_mark_and_fit_the_chinese_drawer_label_at_fractional_dpi() {
    use super::{surface::advance, title::MenuCommand};
    use gpui::px;
    static VIEW: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| format!("title-menu-{}", K::MenuView as usize));
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    for scale in [1.25, 1.5] {
        v.simulate_scale_factor_change(scale);
        v.run_until_parked();
        let brand = v.debug_bounds("title-brand-mark").expect("brand mark");
        let menu = v.debug_bounds("main-menu").expect("hamburger");
        assert!((menu.left() - brand.right() - px(8.)).abs() <= px(0.5));
        v.simulate_click(menu.center(), Default::default());
        v.run_until_parked();
        let button = v.debug_bounds(&VIEW).unwrap();
        v.simulate_click(button.center(), Default::default());
        v.run_until_parked();
        let label = v.debug_bounds("menu-option-label-1").unwrap();
        let keys = v.debug_bounds("menu-shortcut-1").unwrap();
        let (text_width, key_width) = v.update(|w, cx| {
            assert_eq!(w.scale_factor(), scale);
            let text = shell.read(cx).t(K::ToggleBottom);
            assert_eq!(text, "切换底部面板");
            let shortcut = MenuCommand::Run(K::ToggleDrawer).shortcut().unwrap();
            (advance(w, &text, 13.), advance(w, &shortcut, 12.))
        });
        // At most two logical pixels of the 8 px reserve may be lost to
        // independently snapped edges. The full shaped label must still fit.
        assert!(
            label.size.width >= text_width + px(6.),
            "{scale}: {label:?} has insufficient room for {text_width:?}"
        );
        assert!(keys.size.width >= key_width - px(1.));
        assert!(keys.left() >= label.right() + px(15.));
        v.simulate_keystrokes("escape escape");
        v.run_until_parked();
    }
    app.quit();
}

#[test]
fn nested_project_browses_without_recursive_entry_search() -> gpui::Result<()> {
    let t = Temp::new();
    fs::create_dir_all(t.0.join("nested/src"))?;
    fs::write(t.0.join("nested/src/main.typ"), "hello")?;
    let Start::Empty(folder) = project::resolve(t.0.clone(), &Default::default())? else {
        panic!("no immediate documents")
    };
    assert_eq!(folder.files().count(), 0);
    assert_eq!(
        folder.scope,
        typeditor_sidebar::panels::FileScope::ProjectFiles
    );
    Ok(())
}

#[cfg(all(feature = "desktop", debug_assertions))]
fn wait_for_review(
    v: &mut gpui::VisualTestContext,
    shell: &gpui::Entity<super::Workbench>,
    expected: usize,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        v.run_until_parked();
        if v.update(|_, cx| {
            let s = shell.read(cx);
            !s.ai_review_pending()
                && s.editor().unwrap().read(cx).applied_diff_hunks().len() == expected
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "waiting for {expected} applied review hunks"
        );
        std::thread::yield_now();
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
fn write_review_edit(
    v: &mut gpui::VisualTestContext,
    shell: &gpui::Entity<super::Workbench>,
    path: &std::path::Path,
    text: &str,
) {
    v.update(|w, cx| shell.update(cx, |s, cx| s.ai_checkpoint(0, w, cx)));
    wait_for_review(v, shell, 0);
    fs::write(path, text).expect("write agent edit to the fixture");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.session.project.as_ref().unwrap().vfs.rescan();
            s.refresh_file_state(w, cx);
        })
    });
    wait_for_review(v, shell, 1);
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn composer_requires_non_whitespace_input_and_keeps_idle_header_clean() {
    use gpui::Focusable;
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut v, shell) = project_window("Original");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.set_probe_state(false, true);
            s.assistant.open = true;
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    for selector in ["preview-edit", "copy-draft", "copy-fallback", "reject-all"] {
        assert!(v.debug_bounds(selector).is_none());
    }
    let send = v.debug_bounds("send-chat").unwrap();
    v.simulate_click(send.center(), Default::default());
    v.run_until_parked();
    v.update(|w, cx| {
        let s = shell.read(cx);
        assert!(!s.assistant.chat.running() && !s.can_send_or_stop(cx));
        let draft = s.assistant.draft.clone();
        draft.update(cx, |d, cx| d.focus(w, cx));
    });
    for (input, ready) in [("   ", false), ("Hello", true)] {
        v.simulate_input(input);
        v.run_until_parked();
        assert_eq!(v.update(|_, cx| shell.read(cx).can_send_or_stop(cx)), ready);
        assert_eq!(v.debug_bounds("send-chat").unwrap(), send);
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn assistant_reviews_applied_changes_to_the_real_editor_buffer() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut visual, shell) = project_window("Original");
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.attach_reference(w, cx);
            s.assistant
                .draft
                .update(cx, |draft, cx| draft.set_value("Agent edit", w, cx));
            cx.notify()
        })
    });
    visual.run_until_parked();
    let click = |v: &mut gpui::VisualTestContext, id: &'static str| {
        let target = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        v.simulate_click(target.center(), Default::default());
        v.run_until_parked()
    };
    let content = |v: &mut gpui::VisualTestContext| {
        v.update(|_, cx| {
            let s = shell.read(cx);
            let e = s.editor().unwrap();
            let view = e.read(cx);
            (view.applied_diff_hunks().len(), view.snapshot().to_string())
        })
    };
    click(&mut visual, "assistant-model");
    assert!(visual.debug_bounds("workbench-menu").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("workbench-menu").is_none());
    let path = dir.0.join("main.typ");
    write_review_edit(&mut visual, &shell, &path, "Agent edit");
    assert_eq!(content(&mut visual), (1, "Agent edit".into()));
    click(&mut visual, "ai-strip-revert-all");
    wait_for_review(&mut visual, &shell, 0);
    assert_eq!(content(&mut visual), (0, "Original".into()));
    write_review_edit(&mut visual, &shell, &path, "Agent edit");
    click(&mut visual, "ai-strip-keep-all");
    wait_for_review(&mut visual, &shell, 0);
    assert_eq!(content(&mut visual), (0, "Agent edit".into()));
    for width in [260., 620.] {
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.assistant_width = Some(width);
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value("line\n".repeat(30), w, cx));
                cx.notify();
            })
        });
        visual.run_until_parked();
        assert_composer(&mut visual);
    }
    drop(visual);
    drop(app);
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn saved_tab_repins_cleanly_reloads_external_text_and_reopens_after_release() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window("First");
    let path = temp.0.join("main.typ");
    visual.update(|w, cx| {
        shell.read(cx).editor().unwrap().update(cx, |v, cx| {
            v.set_format_on_save(false, cx);
            assert!(v.insert_text(Some(0..5), "Saved", w, cx));
        });
    });
    visual.update(|w, cx| shell.update(cx, |s, cx| s.command(K::Save, w, cx)));
    visual.run_until_parked();
    let overlay = visual.update(|_, cx| {
        let t = shell.read(cx).active().unwrap();
        assert!(!t.dirty(cx));
        assert!(t.saved.0 > 0);
        Overlay {
            path: t.path.clone(),
            id: t.id,
            rev: t.view.read(cx).revision(),
            saved: t.saved,
            disk: t.disk,
            text: t.view.read(cx).snapshot(),
        }
    });
    let id = overlay.id;
    let (next, doc) = Project::open(
        ProjectConfig::new(&temp.0, "src/chapter.typ"),
        vec![overlay],
        Settings::default(),
    )
    .unwrap();
    let vfs = next.vfs.clone();
    assert!(!vfs.is_dirty(id));
    visual.update(|w, cx| shell.update(cx, |s, cx| s.install(next, doc, true, w, cx)));
    visual.run_until_parked();
    fs::write(&path, "External change").unwrap();
    vfs.rescan();
    visual.update(|w, cx| shell.update(cx, |s, cx| s.refresh_file_state(w, cx)));
    visual.run_until_parked();
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let t = s.active().unwrap();
            assert_eq!(t.view.read(cx).snapshot().to_string(), "External change");
            assert!(!t.dirty(cx) && !t.conflict);
            assert_eq!(vfs.revision(id), Some(t.saved));
            s.close_tab(id, false, w, cx);
            assert!(s.session.tabs.iter().all(|t| t.id != id));
            s.navigate(path, None, w, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let t = shell.read(cx).active().unwrap();
        assert_eq!(t.id, id);
        assert!(!t.dirty(cx) && !vfs.is_dirty(id) && !vfs.has_conflict(id));
        assert_eq!(vfs.revision(id), Some(t.saved));
    });
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn edit_during_format_aborts_close_and_later_save_does_not_close() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("#let a=1");
    let editor = visual.update(|w, cx| {
        let editor = shell.read(cx).editor().unwrap();
        editor.update(cx, |v, cx| {
            v.set_format_on_save(true, cx);
            assert!(v.insert_text(Some(0..0), " ", w, cx));
        });
        editor
    });
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let id = s.active().unwrap().id;
            s.save_and_close(Some(id), w, cx);
            assert!(s.session.closing.is_some());
            editor.update(cx, |v, cx| assert!(v.insert_text(Some(0..0), " ", w, cx)));
        })
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.session.closing.is_none());
            assert!(s.active().unwrap().dirty(cx));
            s.command(K::Save, w, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| assert!(!shell.read(cx).active().unwrap().dirty(cx)));
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn assistant_draft_and_references_rotate_on_folder_change() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("Original");
    let other = Temp::new();
    let tree = super::explorer::Explorer::open(&other.0, None).unwrap();
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.attach_reference(w, cx);
            assert_eq!(s.assistant.references.len(), 1);
            let first = s.assistant.draft.clone();
            first.update(cx, |draft, cx| draft.set_value("private", w, cx));
            s.browse(tree, w, cx);
            assert_ne!(s.assistant.draft, first);
            assert!(s.assistant.draft.read(cx).value().is_empty());
            assert!(s.assistant.references.is_empty());
            assert_eq!(s.assistant.origin.as_ref(), Some(&other.0));
        })
    });
    app.quit();
}

#[test]
fn same_build_retained_snapshot_is_not_a_success_even_if_source_id_matches() {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    fs::write(t.0.join("main.typ"), "Success").unwrap();
    let project = t.open();
    let mut publication = (*wait(&project, project.wanted)).clone();
    assert!(project::current_success(&publication).is_some());
    publication.outcome = CompileOutcome::Failure;
    assert!(project::current_success(&publication).is_none());
    publication.outcome = CompileOutcome::Success;
    publication.sequence += 1;
    assert!(project::current_success(&publication).is_none());
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn editor_and_file_menus_isolate_editor_input_and_restore_focus() {
    use gpui::{Focusable, point, px};
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("Original");
    let pos = point(px(400.), px(150.));
    let rev = visual.update(|w, cx| {
        let view = shell.read(cx).editor().unwrap();
        w.focus(&view.focus_handle(cx), cx);
        view.read(cx).revision()
    });
    visual.update(|w, cx| {
        let view = shell.read(cx).editor().unwrap();
        view.update(cx, |v, cx| {
            v.select_all(w, cx);
            cx.emit(super::EditorContextMenuRequested {
                position: pos,
                has_selection: true,
                has_cursor_jump: true,
                can_paste: false,
                inline_math: true,
                minimap: true,
            });
        });
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("workbench-menu").is_some());
    for key in ["delete", "backspace", "x", "left", "right"] {
        visual.simulate_keystrokes(key);
        visual.run_until_parked();
        assert!(visual.debug_bounds("workbench-menu").is_some());
        visual.update(|w, cx| {
            let view = shell.read(cx).editor().unwrap();
            assert!(!view.focus_handle(cx).is_focused(w));
            assert_eq!(view.read(cx).snapshot().to_string(), "Original");
            assert_eq!(view.read(cx).revision(), rev);
        });
    }
    visual.simulate_keystrokes("down down enter");
    visual.update(|w, cx| {
        assert!(
            shell
                .read(cx)
                .editor()
                .unwrap()
                .focus_handle(cx)
                .is_focused(w)
        )
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("workbench-menu").is_none());
    visual.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(
            s.editor().unwrap().read(cx).snapshot().to_string(),
            "Original"
        );
        let sidebar = s.session.sidebar.clone();
        let id = sidebar.read(cx).model().row(0).unwrap().id;
        let path = s.active().unwrap().path.clone();
        sidebar.update(cx, |_, cx| {
            cx.emit(super::SidebarEvent::FileMenu {
                position: pos,
                id,
                kind: typeditor_sidebar::panels::FileKind::Typst,
                path,
            })
        });
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("workbench-menu").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("workbench-menu").is_none());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn window_save_and_close_commits_both_tabs_before_removing_window() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut v, shell) = project_window("Original");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.navigate("src/chapter.typ".into(), None, w, cx)
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        let s = shell.read(cx);
        assert_eq!(s.session.tabs.len(), 2);
        let views = s
            .session
            .tabs
            .iter()
            .map(|t| t.view.clone())
            .collect::<Vec<_>>();
        for view in views {
            view.update(cx, |e, cx| {
                e.set_format_on_save(false, cx);
                assert!(e.insert_text(Some(0..0), "New ", w, cx));
            });
        }
    });
    v.update(|w, cx| shell.update(cx, |s, cx| s.save_and_close(None, w, cx)));
    app.run_until_parked();
    assert_eq!(
        fs::read_to_string(temp.0.join("main.typ")).unwrap(),
        "New Original"
    );
    assert_eq!(
        fs::read_to_string(temp.0.join("src/chapter.typ")).unwrap(),
        "New = Nested"
    );
    app.update(|cx| assert!(cx.windows().is_empty()));
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn reverse_jump_requires_the_displayed_sequence_even_for_an_unchanged_build() {
    use typeditor_core::contracts::{AppIntent, EditorPulseTarget, SourceLocation};
    use typeditor_preview::canvas::CanvasEvent;
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("Original");
    let (build_id, sequence) = visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.refresh_project(w, cx);
            s.jump(0, s.now(), w, cx);
            s.session
                .project
                .as_ref()
                .unwrap()
                .displayed_snapshot()
                .unwrap()
        })
    });
    for (sent, expected) in [(sequence.wrapping_sub(1), 0), (sequence, 4)] {
        visual.update(|_, cx| {
            let s = shell.read(cx);
            let tab = s.active().unwrap();
            let event = CanvasEvent::Source {
                intent: AppIntent::JumpToSource(SourceLocation {
                    file_id: tab.id,
                    path: tab.path.clone(),
                    byte_offset: 4,
                    line: 0,
                    col: 4,
                }),
                pulse: EditorPulseTarget {
                    file_path: tab.path.clone(),
                    line_0based: 0,
                    started_at_ms: s.now(),
                },
                build_id,
                sequence: sent,
            };
            s.session
                .canvas
                .clone()
                .unwrap()
                .update(cx, |_, cx| cx.emit(event));
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert_eq!(
                shell
                    .read(cx)
                    .editor()
                    .unwrap()
                    .read(cx)
                    .selection()
                    .head_utf8,
                expected
            )
        });
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
mod motion_tests {
    use super::{WORKFLOW, project_window, write_review_edit};
    use crate::shell::{
        Cx, K, LayoutPreset, Modal, Workbench,
        menus::{Command, ContextMenu, MenuRow},
        title::MenuCommand,
    };
    use gpui::{Entity, Focusable, MouseButton, VisualTestContext, Window, point, px, size};
    use std::time::Duration;

    type Shell = Entity<Workbench>;
    fn change(
        v: &mut VisualTestContext,
        shell: &Shell,
        change: impl FnOnce(&mut Workbench, &mut Window, &mut Cx),
    ) {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                change(s, w, cx);
                cx.notify();
            })
        });
        v.run_until_parked();
    }
    fn frame(v: &mut VisualTestContext, ms: u64) {
        v.executor().advance_clock(Duration::from_millis(ms));
        v.update(|w, cx| w.simulate_next_frame(cx));
        v.run_until_parked();
    }
    fn idle(v: &mut VisualTestContext, shell: &Shell) {
        let requests = v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            assert!(m.idle(), "animation did not settle");
            m.requests
        });
        change(v, shell, |_, _, _| {});
        frame(v, 10);
        v.update(|_, cx| assert_eq!(shell.read(cx).motion.requests, requests));
    }
    fn settle(v: &mut VisualTestContext, shell: &Shell) {
        for _ in 0..6 {
            frame(v, 30);
        }
        idle(v, shell);
    }
    #[test]
    fn wave7_preview_reverses_then_snaps_to_split_drag_and_sleeps() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Preview");
        change(&mut v, &shell, |s, _, _| s.settings.reduce = false);
        settle(&mut v, &shell);
        let current = |v: &mut VisualTestContext| {
            v.update(|_, cx| shell.read(cx).motion.preview_dock.value())
        };
        let full = current(&mut v);
        assert!(full > 300.);
        let toggle =
            |s: &mut Workbench, w: &mut Window, cx: &mut Cx| s.command(K::TogglePreview, w, cx);
        change(&mut v, &shell, toggle);
        frame(&mut v, 12);
        let closing = current(&mut v);
        intermediate(closing / full);
        assert!(v.debug_bounds("split-resize").is_none());
        change(&mut v, &shell, toggle);
        frame(&mut v, 10);
        assert!(current(&mut v) > closing);
        settle(&mut v, &shell);
        change(&mut v, &shell, toggle);
        settle(&mut v, &shell);
        assert_eq!(current(&mut v), 0.);
        change(&mut v, &shell, toggle);
        frame(&mut v, 12);
        intermediate(current(&mut v) / full);
        settle(&mut v, &shell);
        let pt = v.debug_bounds("split-resize-ink").unwrap().center();
        v.simulate_mouse_down(pt, MouseButton::Left, Default::default());
        v.simulate_mouse_move(
            point(pt.x + px(7.), pt.y),
            MouseButton::Left,
            Default::default(),
        );
        v.run_until_parked();
        let end = point(pt.x + px(19.), pt.y);
        v.simulate_mouse_move(end, MouseButton::Left, Default::default());
        v.run_until_parked();
        let dragged = current(&mut v);
        assert!((dragged - full + 19.).abs() < 1., "{dragged} {full}");
        v.simulate_mouse_up(end, MouseButton::Left, Default::default());
        settle(&mut v, &shell);
        app.quit();
    }
    #[test]
    fn wave7_dual_rail_is_stable_at_fractional_dpi() {
        use crate::shell::SidebarTab::*;
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("= Hello");
        for scale in [1., 1.25, 1.5, 2.] {
            v.simulate_scale_factor_change(scale);
            for tab in [Files, Search, Outline, Packages, Symbols] {
                change(&mut v, &shell, |s, _, cx| {
                    s.session
                        .sidebar
                        .update(cx, |side, cx| side.update_model(cx, |m| m.show(tab)))
                });
                let left = v.debug_bounds("sidebar-island").unwrap().left();
                let label = v
                    .debug_bounds(if tab == Files {
                        "scope-label"
                    } else {
                        "sidebar-title"
                    })
                    .unwrap();
                let x = f32::from(label.left() - left);
                assert!((scale * (x - 12.)).abs() <= 0.501, "{scale} {tab:?} x={x}");
            }
        }
        app.quit()
    }
    #[test]
    fn wave7_assistant_overlays_retarget_and_sleep_in_the_shared_pump() {
        let _lane = WORKFLOW.lock();
        let (_tmp, app, mut v, shell) = project_window("Test");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.assistant.open = true;
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
        });
        settle(&mut v, &shell);
        let composer = v.debug_bounds("assistant-composer").unwrap();
        let panel = v.debug_bounds("assistant-panel").unwrap();
        v.update(|w, _| super::assert_field_paint(w, composer, panel, 0x3574F0));
        v.simulate_input("/");
        v.run_until_parked();
        frame(&mut v, 16);
        intermediate(v.update(|_, cx| shell.read(cx).motion.slash.track.value()));
        settle(&mut v, &shell);
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        frame(&mut v, 12);
        intermediate(v.update(|_, cx| shell.read(cx).motion.slash.track.value()));
        settle(&mut v, &shell);
        v.simulate_keystrokes("backspace");
        v.simulate_input("@");
        v.run_until_parked();
        frame(&mut v, 16);
        intermediate(v.update(|_, cx| shell.read(cx).motion.files.track.value()));
        v.simulate_keystrokes("escape");
        change(&mut v, &shell, |s, _, _| {
            s.live.history_open = true;
        });
        frame(&mut v, 16);
        intermediate(v.update(|_, cx| shell.read(cx).motion.history.value()));
        settle(&mut v, &shell);
        change(&mut v, &shell, |s, _, _| s.live.history_open = false);
        frame(&mut v, 18);
        intermediate(v.update(|_, cx| shell.read(cx).motion.history.value()));
        settle(&mut v, &shell);
        app.quit();
    }
    fn intermediate(p: f32) {
        assert!(p > 0. && p < 1., "progress {p}");
    }

    #[test]
    fn writing_preview_and_animated_docks_respect_the_pair_boundary() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, _, _| {
            s.layout.preset = LayoutPreset::Write;
            s.layout.temporary = true;
        });
        for width in [737., 738., 739., 1005., 1004., 1003.] {
            v.simulate_resize(size(px(width), px(900.)));
            change(&mut v, &shell, |s, _, _| {
                s.settings.reduce = true;
                s.assistant.open = width > 1000.;
            });
            let preview = v.debug_bounds("preview-pane").unwrap();
            assert!(preview.size.width >= px(320.), "{width}: {preview:?}");
            if width == 737. {
                assert!(v.debug_bounds("editor-viewport").is_none());
                continue;
            }
            let ed = v.debug_bounds("editor-viewport").unwrap();
            assert!(ed.size.width >= px(400.), "{width}: {ed:?}");
            assert_eq!(preview.left() - ed.right(), px(6.));
            if width >= 1004. {
                change(&mut v, &shell, |s, _, _| {
                    s.settings.reduce = false;
                    s.assistant.open = false;
                });
                for time in [4, 16, 30, 30, 30, 20] {
                    frame(&mut v, time);
                    assert!(v.debug_bounds("editor-viewport").unwrap().size.width >= px(400.));
                    assert!(v.debug_bounds("preview-pane").unwrap().size.width >= px(320.));
                }
            }
        }
        app.quit();
    }
    #[test]
    fn wall_deadline_is_per_target_and_gpui_reduction_stops_active_motion() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.show(Modal::Palette, w, cx);
        });
        frame(&mut v, 100);
        intermediate(v.update(|_, cx| shell.read(cx).motion.modal.value()));
        change(&mut v, &shell, |s, _, _| s.assistant.open = true);
        frame(&mut v, 80);
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            assert!(!m.modal.is_active());
            assert_eq!(m.modal.value(), 1.);
            assert!(m.assistant_dock.is_active());
        });
        change(&mut v, &shell, |s, w, cx| s.dismiss(w, cx));
        frame(&mut v, 200);
        assert!(v.update(|_, cx| shell.read(cx).motion.exiting_modal.is_none()));
        idle(&mut v, &shell);
        change(&mut v, &shell, |s, w, cx| s.show(Modal::Palette, w, cx));
        frame(&mut v, 12);
        change(&mut v, &shell, |s, _, cx| {
            assert!(!s.settings.reduce);
            cx.set_reduce_motion(true);
        });
        idle(&mut v, &shell);
        assert_eq!(v.update(|_, cx| shell.read(cx).motion.modal.value()), 1.);
        app.quit();
    }

    #[test]
    fn outgoing_drawer_cannot_leave_write_or_change_tabs() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, _, _| {
            s.session.drawer.show(K::DrawerProblems)
        });
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.layout(LayoutPreset::Write, w, cx)
        });
        frame(&mut v, 4);
        assert!(v.debug_bounds("drawer-resize").is_none());
        let log = v.debug_bounds("drawer-log").unwrap();
        v.simulate_click(log.center(), Default::default());
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.layout.preset, LayoutPreset::Write);
            assert_eq!(s.session.drawer.tab, crate::shell::drawer::Page::Problems);
            assert!(!s.motion.drawer_dock.effectively_open());
        });
        settle(&mut v, &shell);
        assert!(v.debug_bounds("bottom-drawer").is_none());
        app.quit();
    }

    #[test]
    fn motion_workflow_never_saves_to_the_os_settings_location() {
        // Give the child a real, writable OS settings destination. Changing
        // the process environment in a parallel test runner would be unsafe.
        let _lane = WORKFLOW.lock();
        let sentinel = super::Temp::new();
        let config = if cfg!(target_os = "macos") {
            sentinel.0.join("Library/Application Support")
        } else {
            sentinel.0.clone()
        };
        let external = config.join("typeditor/settings.json");
        std::fs::create_dir_all(external.parent().unwrap()).unwrap();
        std::fs::write(&external, b"outside").unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env("APPDATA", &sentinel.0)
            .env("USERPROFILE", &sentinel.0)
            .env("HOME", &sentinel.0)
            .env("XDG_CONFIG_HOME", &sentinel.0)
            .args(["--exact","shell::tests::motion_tests::cancelling_resize_commits_once_only_to_private_settings"])
            .output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        assert_eq!(std::fs::read(external).unwrap(), b"outside");
    }

    #[test]
    fn cancelling_resize_commits_once_only_to_private_settings() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut v, shell) = project_window("Hello");
        let private = temp.0.join(".cache/test-config/settings.json");
        change(&mut v, &shell, |s, _, cx| {
            s.assistant.open = true;
            s.settings.reduce = false;
            s.settings.persist(cx);
        });
        settle(&mut v, &shell);
        let grip = v.debug_bounds("assistant-resize").unwrap().center();
        let initial = v.debug_bounds("assistant-panel").unwrap().size.width;
        v.simulate_mouse_down(grip, MouseButton::Left, Default::default());
        for dx in [10., 30.] {
            v.simulate_mouse_move(
                grip - point(px(dx), px(0.)),
                MouseButton::Left,
                Default::default(),
            );
        }
        v.run_until_parked();
        let width = v.update(|_, cx| shell.read(cx).settings.assistant_width);
        assert_eq!(width, Some(f32::from(initial) + 30.));
        change(&mut v, &shell, |s, w, cx| {
            s.menu_command(&MenuCommand::Assistant, w, cx)
        });
        frame(&mut v, 4);
        assert!(v.debug_bounds("assistant-resize").is_none());
        assert!(v.debug_bounds("assistant-panel").is_some());
        v.simulate_mouse_move(
            grip - point(px(95.), px(0.)),
            MouseButton::Left,
            Default::default(),
        );
        v.simulate_mouse_up(grip, MouseButton::Left, Default::default());
        settle(&mut v, &shell);
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(s.layout.resize.is_none());
            assert_eq!(s.settings.assistant_width, width);
            assert!(!cx.has_active_drag());
        });
        let saved: super::Settings =
            serde_json::from_slice(&std::fs::read(&private).unwrap()).unwrap();
        assert_eq!(saved.assistant_width, width);
        app.quit();
    }

    #[test]
    fn lost_capture_releases_the_resize_origin_and_retarget_preserves_pixels() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, _, _| {
            s.settings.reduce = false;
            s.assistant.open = true;
        });
        frame(&mut v, 24);
        let painted = v.debug_bounds("assistant-dock").unwrap().size.width;
        v.simulate_resize(gpui::size(gpui::px(1800.), gpui::px(900.)));
        change(&mut v, &shell, |s, _, _| {
            s.settings.assistant_width = Some(420.)
        });
        assert_eq!(
            v.debug_bounds("assistant-dock").unwrap().size.width,
            painted
        );
        settle(&mut v, &shell);
        let grip = v.debug_bounds("assistant-resize").unwrap().center();
        v.simulate_mouse_down(grip, MouseButton::Left, Default::default());
        for dx in [12., 42.] {
            v.simulate_mouse_move(
                grip - point(px(dx), px(0.)),
                MouseButton::Left,
                Default::default(),
            );
        }
        v.run_until_parked();
        v.update(|w, cx| assert!(cx.stop_active_drag(w)));
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(s.layout.resize.is_none());
            assert_eq!(s.settings.assistant_width, Some(462.));
        });
        app.quit();
    }

    #[test]
    fn menu_exit_restores_focus_and_cannot_execute_retired_commands() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        let open = |v: &mut VisualTestContext, x| {
            change(v, &shell, |s, w, cx| {
                s.settings.reduce = false;
                let item = MenuRow::new(s.t(K::Copy), None, Command::Title(MenuCommand::Assistant));
                s.open_menu(ContextMenu::new(point(px(x), px(220.)), [item]), w, cx);
            })
        };
        change(&mut v, &shell, |s, w, cx| s.focus_editor(w, cx));
        open(&mut v, 300.);
        settle(&mut v, &shell);
        v.simulate_keystrokes("escape");
        frame(&mut v, 8);
        let p = v.update(|w, cx| {
            let s = shell.read(cx);
            assert!(s.editor().unwrap().focus_handle(cx).is_focused(w));
            assert!(s.overlay.menu.is_none());
            s.motion.menu.value()
        });
        intermediate(p);
        let retired = v.debug_bounds("menu-row-0").unwrap().center();
        v.simulate_click(retired, Default::default());
        v.run_until_parked();
        assert!(!v.update(|_, cx| shell.read(cx).assistant.open));
        open(&mut v, 600.);
        assert_eq!(v.update(|_, cx| shell.read(cx).motion.menu.value()), p);
        assert!(v.debug_bounds("menu-row-0").unwrap().left() > retired.x);
        settle(&mut v, &shell);
        v.simulate_click(point(px(50.), px(300.)), Default::default());
        v.run_until_parked();
        for ms in [30, 30, 10] {
            frame(&mut v, ms);
        }
        assert!(v.debug_bounds("workbench-menu").is_some());
        frame(&mut v, 10);
        assert!(v.debug_bounds("workbench-menu").is_none());
        idle(&mut v, &shell);
        app.quit();
    }

    #[test]
    fn busy_strip_is_pinned_above_tall_composer_and_stops_on_close() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("012345678901234567890123456789");
        change(&mut v, &shell, |s, w, cx| s.focus_editor(w, cx));
        for _ in 0..24 {
            v.simulate_keystrokes("shift-right");
            change(&mut v, &shell, |s, w, cx| s.attach_reference(w, cx));
        }
        v.simulate_resize(size(px(510.), px(400.)));
        change(&mut v, &shell, |s, w, cx| {
            assert_eq!(s.assistant.references.len(), 24);
            s.settings.reduce = false;
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("line\n".repeat(32), w, cx));
            s.settings.set_probe_state(true, false);
        });
        frame(&mut v, 20);
        let strip = v.debug_bounds("assistant-busy").unwrap();
        let thread = v.debug_bounds("assistant-thread").unwrap();
        let composer = v.debug_bounds("assistant-composer").unwrap();
        assert!(strip.top() >= thread.bottom() && strip.bottom() <= composer.top());
        assert!(strip.bottom() <= px(400.) && strip.size.height == px(22.));
        change(&mut v, &shell, |s, w, cx| {
            s.menu_command(&MenuCommand::Assistant, w, cx)
        });
        assert!(!v.update(|_, cx| shell.read(cx).motion.ai_ambient.is_active()));
        settle(&mut v, &shell);
        assert!(v.debug_bounds("assistant-busy").is_none());
        app.quit();
    }

    #[test]
    fn modal_exit_reverses_and_tree_selection_settles_without_idle_frames() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.show(Modal::Settings, w, cx)
        });
        let requests = v.update(|_, cx| shell.read(cx).motion.requests);
        change(&mut v, &shell, |_, _, _| {});
        v.update(|_, cx| assert_eq!(shell.read(cx).motion.requests, requests));
        frame(&mut v, 16);
        let entered = v.update(|_, cx| shell.read(cx).motion.modal.value());
        intermediate(entered);
        change(&mut v, &shell, |s, w, cx| s.dismiss(w, cx));
        frame(&mut v, 8);
        let exiting = v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(s.overlay.modal.is_none() && s.motion.exiting_modal.is_some());
            s.motion.modal.value()
        });
        assert!(0. < exiting && exiting < entered);
        let old_tab = v.debug_bounds("settings-tab-1").unwrap();
        v.simulate_click(old_tab.center(), Default::default());
        v.update(|_, cx| assert_eq!(shell.read(cx).settings.category_index(), 0.));
        change(&mut v, &shell, |s, w, cx| s.show(Modal::Settings, w, cx));
        v.update(|_, cx| assert_eq!(shell.read(cx).motion.modal.value(), exiting));
        frame(&mut v, 12);
        v.update(|_, cx| assert!(shell.read(cx).motion.modal.value() > exiting));
        settle(&mut v, &shell);
        let tab = v.debug_bounds("settings-tab-9").unwrap();
        v.simulate_click(tab.center(), Default::default());
        frame(&mut v, 16);
        assert!(v.debug_bounds("breadcrumb-Shortcuts").is_some());
        settle(&mut v, &shell);
        assert_eq!(v.debug_bounds("settings-tab-9").unwrap(), tab);
        change(&mut v, &shell, |s, w, cx| s.dismiss(w, cx));
        settle(&mut v, &shell);
        assert!(v.debug_bounds("settings-dialog").is_none());
        app.quit();
    }

    #[test]
    fn hud_and_menu_share_one_frame_and_release_demand() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.overlay.hud = true;
            let item = MenuRow::new(s.t(K::Copy), None, Command::CopyPath("main.typ".into()));
            s.open_menu(ContextMenu::new(point(px(220.), px(240.)), [item]), w, cx);
        });
        frame(&mut v, 12);
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            intermediate(m.hud.value());
            assert_eq!(m.menu.value(), m.hud.value());
        });
        let start = v.debug_bounds("performance-hud").unwrap();
        settle(&mut v, &shell);
        assert!(v.debug_bounds("performance-hud").unwrap().bottom() < start.bottom());
        v.simulate_keystrokes("escape");
        change(&mut v, &shell, |s, _, _| s.overlay.hud = false);
        frame(&mut v, 12);
        assert!(v.debug_bounds("workbench-menu").is_some());
        assert!(v.debug_bounds("performance-hud").is_some());
        settle(&mut v, &shell);
        assert!(v.debug_bounds("performance-hud").is_none());
        app.quit();
    }

    #[test]
    fn panel_tracks_glide_and_grabbing_handles_snaps_their_geometry() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        let sidebar = |v: &mut VisualTestContext, pinned: bool| {
            change(v, &shell, |s, _, cx| {
                s.settings.reduce = false;
                s.session.sidebar.update(cx, |side, cx| {
                    side.update_model(cx, |m| {
                        m.set_pinned(pinned);
                        m.toggle();
                    })
                });
            })
        };
        sidebar(&mut v, true);
        frame(&mut v, 20);
        intermediate(v.update(|_, cx| shell.read(cx).motion.sidebar_dock.value() / 240.));
        assert!(v.debug_bounds("sidebar-dock").unwrap().size.width < px(240.));
        settle(&mut v, &shell);
        assert!(v.debug_bounds("sidebar-island").is_none());
        sidebar(&mut v, false);
        frame(&mut v, 10);
        let left = v.debug_bounds("sidebar-island").unwrap().left();
        intermediate(v.update(|_, cx| shell.read(cx).motion.sidebar_float.value()));
        settle(&mut v, &shell);
        let resting = v.debug_bounds("sidebar-island").unwrap();
        assert!(left < resting.left());
        for pinned in [true, false] {
            change(&mut v, &shell, |s, _, cx| {
                s.session.sidebar.update(cx, |side, cx| {
                    side.update_model(cx, |m| m.set_pinned(pinned))
                });
            });
            assert_eq!(v.debug_bounds("sidebar-island"), Some(resting));
            frame(&mut v, 16);
            assert_eq!(v.debug_bounds("sidebar-island"), Some(resting));
            settle(&mut v, &shell);
            assert_eq!(v.debug_bounds("sidebar-island"), Some(resting));
        }
        sidebar(&mut v, false);
        frame(&mut v, 16);
        assert!(v.debug_bounds("sidebar-island").is_some());
        settle(&mut v, &shell);
        assert!(v.debug_bounds("sidebar-island").is_none());
        sidebar(&mut v, true);
        change(&mut v, &shell, |s, _, _| {
            s.assistant.open = true;
            s.session.drawer.show(K::DrawerProblems)
        });
        frame(&mut v, 24);
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            for t in [m.sidebar_dock, m.drawer_dock, m.assistant_dock] {
                intermediate(t.value() / t.target());
            }
        });
        for selector in ["sidebar-width", "assistant-resize", "drawer-resize"] {
            assert!(v.debug_bounds(selector).is_none());
        }
        // Grab partway through the transition but past the minimum dock sizes.
        frame(&mut v, 32);
        for (selector, dx, dy) in [
            ("sidebar-width", 18., 0.),
            ("assistant-resize", -18., 0.),
            ("drawer-resize", 0., -18.),
        ] {
            let pt = v.debug_bounds(selector).unwrap().center();
            let end = pt + point(px(dx), px(dy));
            v.simulate_mouse_down(pt, MouseButton::Left, Default::default());
            v.simulate_mouse_move(
                pt + point(px(dx / 2.), px(dy / 2.)),
                MouseButton::Left,
                Default::default(),
            );
            v.simulate_mouse_move(end, MouseButton::Left, Default::default());
            v.simulate_mouse_up(end, MouseButton::Left, Default::default());
            v.run_until_parked();
            let pos = v.debug_bounds(selector).unwrap().center();
            let drift = if dx == 0. {
                pos.y - end.y
            } else {
                pos.x - end.x
            };
            assert!(
                f32::from(drift).abs() <= 1.,
                "{selector}: {pt:?} -> {end:?}, got {pos:?}"
            );
        }
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            for t in [m.sidebar_dock, m.assistant_dock, m.drawer_dock] {
                assert_eq!(t.value(), t.target());
                assert!(t.effectively_open());
                assert!(!t.is_active());
            }
        });
        settle(&mut v, &shell);
        app.quit();
    }

    #[test]
    fn copy_confirmation_holds_without_frames_and_applied_review_clears_after_revert() {
        let _lane = WORKFLOW.lock();
        let (dir, app, mut v, shell) = project_window("Original");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.settings.set_probe_state(false, false);
            s.consume(typeditor_ai::SessionEvent::Disconnected(None), w, cx);
            s.attach_reference(w, cx);
            s.assistant
                .draft
                .update(cx, |draft, cx| draft.insert("Draft", w, cx));
        });
        settle(&mut v, &shell);
        let click = |v: &mut VisualTestContext, id: &'static str| {
            let center = v.debug_bounds(id).unwrap().center();
            v.simulate_click(center, Default::default());
            v.run_until_parked();
        };
        click(&mut v, "copy-fallback");
        frame(&mut v, 16);
        intermediate(v.update(|_, cx| shell.read(cx).motion.ai_copy_badge.value()));
        settle(&mut v, &shell);
        assert!(v.debug_bounds("copy-confirmed").is_some());
        frame(&mut v, 1200);
        assert!(v.debug_bounds("copy-confirmed").is_some());
        change(&mut v, &shell, |s, w, cx| {
            s.assistant.draft.update(cx, |draft, cx| draft.focus(w, cx));
        });
        frame(&mut v, 16);
        intermediate(v.update(|_, cx| shell.read(cx).motion.ai_focus.value()));
        v.simulate_input("!");
        v.run_until_parked();
        settle(&mut v, &shell);
        assert!(v.debug_bounds("copy-confirmed").is_none());
        write_review_edit(&mut v, &shell, &dir.0.join("main.typ"), "Agent edit");
        settle(&mut v, &shell);
        assert!(v.debug_bounds("ai-changes-panel").is_some());
        click(&mut v, "ai-strip-revert-all");
        super::wait_for_review(&mut v, &shell, 0);
        settle(&mut v, &shell);
        assert!(v.debug_bounds("ai-changes-panel").is_none());
        app.quit();
    }

    #[test]
    fn independent_token_tracks_exit_inertly_and_stop() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.attach_reference(w, cx)
        });
        settle(&mut v, &shell);
        change(&mut v, &shell, |s, w, cx| s.attach_reference(w, cx));
        frame(&mut v, 24);
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            assert_eq!(m.tokens.len(), 2);
            assert_eq!(
                m.tokens.values().filter(|t| t.track.value() == 1.).count(),
                1
            );
        });
        settle(&mut v, &shell);
        change(&mut v, &shell, |s, w, cx| {
            s.assistant.draft.update(cx, |d, cx| {
                let r = d.tokens()[0].range();
                d.set_selected_range(r, cx);
                d.replace("", w, cx);
            })
        });
        frame(&mut v, 24);
        assert!(v.debug_bounds("exiting-token").is_some());
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.assistant.draft.read(cx).tokens().len(), 1);
            intermediate(
                s.motion
                    .tokens
                    .values()
                    .find(|t| !t.track.effectively_open())
                    .unwrap()
                    .track
                    .value(),
            );
        });
        // 24 + 30 + 30 + 30 = 114 ms. The final 1 ms is still part of
        // the exit even when the opacity is below the general overlay cutoff.
        for _ in 0..3 {
            frame(&mut v, 30);
        }
        assert!(v.debug_bounds("exiting-token").is_some());
        v.update(|_, cx| assert_eq!(shell.read(cx).motion.tokens.len(), 2));
        frame(&mut v, 1);
        assert!(v.debug_bounds("exiting-token").is_none());
        v.update(|_, cx| assert_eq!(shell.read(cx).motion.tokens.len(), 1));
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = true;
            s.assistant.draft.update(cx, |d, cx| d.set_value("", w, cx));
        });
        v.update(|_, cx| assert!(shell.read(cx).motion.tokens.is_empty()));
        idle(&mut v, &shell);
        app.quit();
    }
    #[test]
    fn ambient_stops_with_detection_and_reduced_motion_disarms_all_tracks() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = project_window("Hello");
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = false;
            s.attach_reference(w, cx);
            s.settings.set_probe_state(true, false);
            s.assistant.trace_open = true;
        });
        frame(&mut v, 16);
        assert!(v.debug_bounds("assistant-busy").is_some());
        let phase = v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            intermediate(m.tokens.values().next().unwrap().track.value());
            intermediate(m.ai_trace.value());
            assert!(m.ai_ambient.is_active());
            assert_ne!(
                m.ai_ambient.staggered_dot(0, 3),
                m.ai_ambient.staggered_dot(1, 3)
            );
            m.ai_ambient.phase()
        });
        frame(&mut v, 20);
        v.update(|_, cx| assert!(shell.read(cx).motion.ai_ambient.phase() > phase));
        v.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        v.run_until_parked();
        v.update(|_, cx| assert!(shell.read(cx).motion.idle()));
        v.simulate_visibility_change(gpui::WindowVisibility::Visible);
        v.run_until_parked();
        frame(&mut v, 12);
        v.update(|_, cx| assert!(shell.read(cx).motion.ai_ambient.is_active()));
        change(&mut v, &shell, |s, _, _| {
            s.settings.set_probe_state(false, false)
        });
        settle(&mut v, &shell);
        assert!(v.debug_bounds("assistant-busy").is_none());
        change(&mut v, &shell, |s, _, _| {
            s.settings.set_probe_state(true, false);
            s.overlay.hud = true;
            s.session.drawer.show(K::DrawerProblems)
        });
        frame(&mut v, 12);
        change(&mut v, &shell, |s, w, cx| {
            s.settings.reduce = true;
            s.show(Modal::Palette, w, cx)
        });
        idle(&mut v, &shell);
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            assert_eq!(m.ai_ambient.phase(), 0.);
            assert!(!m.ai_ambient.is_active());
            assert_eq!(m.modal.value(), 1.);
            assert_eq!(m.drawer_dock.value(), m.drawer_dock.target());
            assert!(m.drawer_dock.effectively_open());
            assert_eq!(m.hud.value(), 0.);
        });
        change(&mut v, &shell, |s, w, cx| s.dismiss(w, cx));
        v.update(|_, cx| {
            let m = &shell.read(cx).motion;
            assert!(m.exiting_modal.is_none());
            assert_eq!(m.modal.value(), 0.);
        });
        idle(&mut v, &shell);
        app.quit();
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn selection_pill_freezes_lines_and_focuses_a_deduplicated_composer() {
    use gpui::{Focusable, px};
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Hello\n世界");
    v.update(|w, cx| {
        let e = shell.read(cx).editor().unwrap();
        w.focus(&e.focus_handle(cx), cx);
        e.update(cx, |e, cx| e.select_all(w, cx));
    });
    v.run_until_parked();
    let pill = v.debug_bounds("selection-pill").unwrap();
    assert_surface_paint(
        &mut v,
        &shell,
        &["selection-pill"],
        &["selection-pill-divider-1"],
    );
    assert_eq!(pill.size.height, px(30.));
    let add = v.debug_bounds("add-to-chat").unwrap();
    let preview = v.debug_bounds("selection-preview").unwrap();
    assert_eq!(add.left() - pill.left(), px(3.));
    assert_eq!(pill.right() - preview.right(), px(3.));
    assert_eq!(add.top() - pill.top(), px(3.));
    assert_eq!(pill.bottom() - preview.bottom(), px(3.));
    assert_eq!(preview.left() - add.right(), px(1.));
    for (button, hint) in [
        (
            add,
            if cfg!(target_os = "macos") {
                "icon-hint-添加到对话  ⌘+L"
            } else {
                "icon-hint-添加到对话  Ctrl+L"
            },
        ),
        (preview, "icon-hint-跳转到预览  F4"),
    ] {
        v.simulate_mouse_move(button.center(), None, Default::default());
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(1));
        v.run_until_parked();
        assert!(v.debug_bounds(hint).is_some(), "{hint}");
    }
    v.simulate_click(add.center(), Default::default());
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.open);
            assert!(s.assistant.draft.focus_handle(cx).is_focused(w));
            s.attach_reference(w, cx);
            assert_eq!(s.assistant.references.len(), 1);
            s.assistant
                .draft
                .update(cx, |input, cx| input.insert("Explain", w, cx));
            let request = s.chat_request(false, cx).unwrap();
            assert_eq!(request.contexts.len(), 1);
            assert_eq!(request.contexts[0].line_range, Some((1, 2)));
            assert_eq!(request.contexts[0].content, "Hello\n世界");
        });
    });
    v.run_until_parked();
    let card = v.debug_bounds("assistant-composer").unwrap();
    let chips = v.debug_bounds("inline-reference-0").unwrap();
    let wrap = v.debug_bounds("composer-wrap-0").unwrap();
    assert_eq!(chips.left() - wrap.left(), px(3.));
    assert_eq!(wrap.right() - chips.right(), px(3.));
    assert_eq!(chips.size.height, px(18.));
    assert!(chips.top() > card.top() && chips.bottom() < card.bottom());
    v.simulate_keystrokes("shift-enter");
    v.run_until_parked();
    v.update(|_, cx| {
        assert!(
            shell
                .read(cx)
                .assistant
                .draft
                .read(cx)
                .value()
                .contains('\n')
        )
    });
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn pane_grid_keeps_four_minima_at_boundary_and_recovers_preferred_widths() {
    use gpui::{px, size};
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Hello");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            cx.notify();
        })
    });
    for width in [1600., 1236., 1235., 1234., 1233., 510., 1600.] {
        v.simulate_resize(size(px(width), px(900.)));
        v.run_until_parked();
        let ai = v.debug_bounds("assistant-panel").unwrap();
        assert!(ai.right() <= px(width));
        assert!(v.debug_bounds("right-rail").is_none());
        if width >= 1236. {
            let side = v.debug_bounds("sidebar-island").unwrap();
            let ed = v.debug_bounds("editor-viewport").unwrap();
            let preview = v.debug_bounds("preview-pane").unwrap();
            assert_eq!(side.left(), px(48.));
            assert_eq!(ed.left() - side.right(), px(6.));
            assert_eq!(preview.left() - ed.right(), px(6.));
            assert_eq!(ai.left() - preview.right(), px(6.));
            assert_eq!(
                side.size.width,
                px(if width == 1236. { 184. } else { 264. })
            );
            assert_eq!(ai.size.width, px(if width == 1236. { 260. } else { 384. }));
            assert!(ed.size.width >= px(400.) && preview.size.width >= px(320.));
        } else {
            assert!(v.debug_bounds("sidebar-island").is_none());
        }
    }
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn selection_actions_stay_inside_text_and_escape_is_per_range() {
    use gpui::{Focusable, px, size};
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut v, shell) = project_window("Original");
    v.update(|w, cx| {
        let e = shell.read(cx).editor().unwrap();
        w.focus(&e.focus_handle(cx), cx);
        e.update(cx, |e, cx| e.select_all(w, cx));
    });
    for width in [1440., 920., 510.] {
        v.simulate_resize(size(px(width), px(900.)));
        v.run_until_parked();
        let b = v.debug_bounds("selection-pill").unwrap();
        for (id, label_id) in [
            ("add-to-chat", "add-to-chat-label"),
            ("selection-preview", "selection-preview-label"),
        ] {
            let button = v.debug_bounds(id).unwrap();
            let label = v.debug_bounds(label_id);
            assert_eq!(
                label.is_some(),
                v.debug_bounds("add-to-chat-label").is_some()
            );
            assert_eq!(
                button.size.width,
                px(29.) + label.map_or(px(0.), |l| l.size.width + px(5.))
            );
        }
        let a = v.update(|_, cx| {
            shell
                .read(cx)
                .editor()
                .unwrap()
                .read(cx)
                .selection_pill_anchor()
                .unwrap()
        });
        let t = a.text_bounds;
        assert!(
            b.left() >= t.left()
                && b.top() >= t.top()
                && b.right() <= t.right()
                && b.bottom() <= t.bottom(),
            "{width} {b:?} {t:?}"
        );
    }
    v.simulate_keystrokes("escape");
    v.run_until_parked();
    assert!(v.debug_bounds("selection-pill").is_none());
    v.update(|_, cx| {
        assert_eq!(
            shell
                .read(cx)
                .editor()
                .unwrap()
                .read(cx)
                .selected_text()
                .unwrap()
                .0,
            "Original"
        )
    });
    v.simulate_keystrokes("shift-left");
    v.run_until_parked();
    assert!(v.debug_bounds("selection-pill").is_some());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn attach_picker_emits_a_deduplicated_path_without_copying_text() {
    use gpui::Focusable;
    let _lane = WORKFLOW.lock();
    let (_t, app, mut v, shell) = project_window("Private text");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            cx.notify();
        })
    });
    v.run_until_parked();
    for _ in 0..2 {
        for selector in ["attach-current", "menu-row-0"] {
            let target = v.debug_bounds(selector).unwrap();
            v.simulate_click(target.center(), Default::default());
            v.run_until_parked();
        }
    }
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.draft.focus_handle(cx).is_focused(w));
            s.assistant.draft.update(cx, |d, cx| d.insert("Ask", w, cx));
            let req = s.chat_request(false, cx).unwrap();
            assert_eq!(req.contexts.len(), 1);
            assert_eq!(
                req.contexts[0].path.as_deref(),
                Some(std::path::Path::new("main.typ"))
            );
            assert!(req.contexts[0].content.is_empty() && req.contexts[0].line_range.is_none());
        })
    });
    app.quit();
}

#[test]
fn compiled_document_keeps_source_outline_identity() {
    let _lane = WORKFLOW.lock();
    let t = Temp::new();
    fs::write(
        t.0.join("main.typ"),
        "= First\n#figure(table(columns:1,[X]))\n$ a $\n== Second",
    )
    .unwrap();
    let p = t.open();
    let (_, source) = p.vfs.source(p.vfs.main()).unwrap();
    let entries = typeditor_sidebar::panels::source_outline(&source);
    let result = wait(&p, p.wanted);
    let published = &result.last_success.as_ref().unwrap().outline;
    assert!(entries.len() >= 4);
    for entry in entries {
        assert!(
            published
                .iter()
                .any(|e| e.id == entry.id && e.kind == entry.kind && e.file_id == entry.file_id),
            "{entry:?} {published:?}"
        );
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
mod wave6 {
    use super::*;
    use crate::shell::{LayoutPreset, SidebarTab};
    use gpui::{Focusable, MouseButton, point, px};

    #[test]
    fn wave6_physical_centers_follow_painted_islands_after_scale_changes() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("= Test");
        let mut failures = Vec::new();
        for mode in [LayoutPreset::Split, LayoutPreset::Write] {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.reduce = true;
                    s.layout(mode, w, cx);
                    s.assistant.open = true;
                    if mode == LayoutPreset::Split {
                        s.session.drawer.show(K::DrawerProblems);
                        s.session.sidebar.update(cx, |side, cx| {
                            side.update_model(cx, |m| m.show(SidebarTab::Outline))
                        });
                    }
                    cx.notify()
                })
            });
            for scale in [1., 1.25, 1.5, 2., 1.] {
                v.simulate_scale_factor_change(scale);
                for width in [1440., 1234., 1235., 1236., 1237., 1367., 1599., 1600.] {
                    v.simulate_resize(gpui::size(px(width), px(900.)));
                    v.run_until_parked();
                    let mut get = |id: &'static str| {
                        v.debug_bounds(id)
                            .unwrap_or_else(|| panic!("missing {id} {width} {scale}"))
                    };
                    let assistant = get("assistant-panel");
                    let mut check = |id: &str,
                                     ink: gpui::Bounds<gpui::Pixels>,
                                     a: gpui::Pixels,
                                     b: gpui::Pixels| {
                        let pos = if id == "drawer-resize-ink" {
                            ink.center().y
                        } else {
                            ink.center().x
                        };
                        let err = f32::from(pos - (a + b) * 0.5) * scale;
                        if err.abs() > 0.501 {
                            failures.push(format!(
                                "{width}@{scale} {id} {pos:?} {a:?} {b:?} err {err}"
                            ));
                        }
                    };
                    if mode == LayoutPreset::Write {
                        let island = get("writing-island");
                        check(
                            "assistant-resize-ink",
                            get("assistant-resize-ink"),
                            island.right(),
                            assistant.left(),
                        );
                        let ink = get("assistant-resize-ink");
                        assert!(
                            (ink.top() - island.top().max(assistant.top()) - px(8.)).abs()
                                <= px(0.001)
                        );
                        assert!(
                            (ink.bottom() - island.bottom().min(assistant.bottom()) + px(8.)).abs()
                                <= px(0.001)
                        );
                    } else {
                        let rail = get("activity-rail");
                        let button = get("left-tool-outline");
                        assert!(button.left() - rail.left() >= px(4.));
                        assert!(rail.right() - button.right() >= px(4.));
                        let editor = get("file-tabs");
                        let preview = get("preview-pane");
                        let check_span = |ink: gpui::Bounds<gpui::Pixels>| {
                            assert!((ink.top() - preview.top() - px(8.)).abs() <= px(0.001));
                            assert!((ink.bottom() - preview.bottom() + px(8.)).abs() <= px(0.001));
                        };
                        check_span(get("assistant-resize-ink"));
                        check_span(get("split-resize-ink"));
                        check(
                            "split-resize-ink",
                            get("split-resize-ink"),
                            editor.right(),
                            preview.left(),
                        );
                        check(
                            "assistant-resize-ink",
                            get("assistant-resize-ink"),
                            preview.right(),
                            assistant.left(),
                        );
                        check(
                            "drawer-resize-ink",
                            get("drawer-resize-ink"),
                            preview.bottom(),
                            get("bottom-drawer").top(),
                        );
                        if width < 1236. {
                            assert!(v.debug_bounds("sidebar-width-ink").is_none());
                            continue;
                        }
                        let sidebar = get("sidebar-island");
                        let ink = get("sidebar-width-ink");
                        check_span(ink);
                        check("sidebar-width-ink", ink, sidebar.right(), editor.left());
                        for ids in [
                            &[
                                "outline-filter-heading",
                                "outline-filter-figure",
                                "outline-filter-table",
                                "outline-filter-equation",
                                "outline-filter-tag",
                            ][..],
                            &[
                                "outline-level-1",
                                "outline-level-2",
                                "outline-level-3",
                                "outline-expand",
                            ][..],
                        ] {
                            for (i, id) in ids.iter().enumerate() {
                                let expected = if *id == "outline-expand" {
                                    8. + 2. * 30. + 28. + 12.
                                } else {
                                    8. + i as f32 * 30.
                                };
                                let x = get(id).left() - sidebar.left();
                                if ((f32::from(x) - expected) * scale).abs() > 0.501 {
                                    failures.push(format!("{width}@{scale} {id} {x:?}"));
                                }
                            }
                        }
                    }
                }
            }
        }
        app.quit();
        assert!(failures.is_empty(), "{failures:#?}");
    }
    #[test]
    fn double_click_restores_automatic_sizing_on_all_four_channels() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Test");
        v.simulate_resize(gpui::size(px(1920.), px(1080.)));
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.open = true;
                s.session.drawer.show(K::DrawerProblems);
                cx.notify();
            })
        });
        v.run_until_parked();
        for (id, dx, dy) in [
            ("sidebar-width", 35., 0.),
            ("assistant-resize", -35., 0.),
            ("drawer-resize", 0., -35.),
            ("split-resize", 35., 0.),
        ] {
            let origin = v.debug_bounds(id).unwrap().center();
            let delta = point(px(dx), px(dy));
            v.simulate_mouse_down(origin, MouseButton::Left, Default::default());
            for p in [origin + delta * 0.5, origin + delta] {
                v.simulate_mouse_move(p, MouseButton::Left, Default::default());
            }
            v.simulate_mouse_up(origin + delta, MouseButton::Left, Default::default());
            v.run_until_parked();
            let position = v.debug_bounds(id).unwrap().center();
            assert_ne!(origin, position, "{id}");
            v.simulate_event(gpui::MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 2,
                modifiers: Default::default(),
                first_mouse: false,
            });
            v.simulate_mouse_up(position, MouseButton::Left, Default::default());
            v.run_until_parked();
            assert_eq!(v.debug_bounds(id).unwrap().center(), origin, "{id}");
        }
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.layout.fraction, 0.5);
            assert_eq!(s.settings.sidebar_width, None);
            assert_eq!(s.settings.assistant_width, None);
            assert_eq!(s.settings.drawer_height, None);
        });
        app.quit();
    }

    #[test]
    fn channels_are_centered_and_drawer_reaches_dynamic_limit() {
        use typeditor_theme::contracts::{ISLAND_GAP, WORKSPACE_MIN_HEIGHT};
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Test");
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.open = true;
                s.session.drawer.show(K::DrawerProblems);
                cx.notify()
            })
        });
        v.run_until_parked();
        let sidebar = v.debug_bounds("sidebar-island").unwrap();
        let editor = v.debug_bounds("file-tabs").unwrap();
        let preview = v.debug_bounds("preview-pane").unwrap();
        let assistant = v.debug_bounds("assistant-panel").unwrap();
        let drawer = v.debug_bounds("bottom-drawer").unwrap();
        let drawer_limit = v.debug_bounds("workspace").unwrap().size.height
            - px(WORKSPACE_MIN_HEIGHT + ISLAND_GAP);
        for (id, a, b) in [
            ("sidebar-width-ink", sidebar.right(), editor.left()),
            ("split-resize-ink", editor.right(), preview.left()),
            ("assistant-resize-ink", preview.right(), assistant.left()),
            ("drawer-resize-ink", preview.bottom(), drawer.top()),
        ] {
            let bar = v.debug_bounds(id).unwrap();
            let ink = if id == "drawer-resize-ink" {
                assert_eq!(bar.size.height, px(2.));
                bar.center().y
            } else {
                assert_eq!(bar.size.width, px(2.));
                bar.center().x
            };
            assert!(
                (ink - (a + b) * 0.5).abs() <= px(0.5),
                "{id} {ink:?} outside {a:?} {b:?}"
            );
        }
        let p = v.debug_bounds("drawer-resize").unwrap().center();
        v.simulate_mouse_down(p, MouseButton::Left, Default::default());
        for y in [400., 120.] {
            v.simulate_mouse_move(point(p.x, px(y)), MouseButton::Left, Default::default());
        }
        v.simulate_mouse_up(point(p.x, px(120.)), MouseButton::Left, Default::default());
        v.run_until_parked();
        assert_eq!(
            v.debug_bounds("bottom-drawer").unwrap().size.height,
            drawer_limit
        );
        v.simulate_resize(gpui::size(px(1440.), px(350.)));
        v.run_until_parked();
        assert!(v.debug_bounds("drawer-resize").is_none());
        assert!(v.debug_bounds("editor-viewport").unwrap().size.height > px(0.));
        v.simulate_resize(gpui::size(px(1440.), px(900.)));
        v.run_until_parked();
        assert_eq!(
            v.debug_bounds("bottom-drawer").unwrap().size.height,
            drawer_limit
        );
        app.quit();
    }

    #[test]
    fn tab_strip_reveals_the_last_of_three_hundred_without_mounting_the_middle() {
        let _lane = WORKFLOW.lock();
        let (dir, app, mut v, shell) = project_window("Test");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                for i in 1..300 {
                    s.open_attachment(
                        crate::shell::media::Attachment {
                            path: dir.0.join(format!("report-{i}.pdf")),
                            bytes: 1,
                            kind: crate::shell::media::Kind::Pdf,
                        },
                        w,
                        cx,
                    );
                }
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("file-tab-299").is_some());
        let builds = v.update(|_, cx| shell.read(cx).layout.tab_strip.rebuilds);
        for _ in 0..5 {
            v.update(|_, cx| shell.update(cx, |_, cx| cx.notify()));
            v.run_until_parked();
        }
        assert!(v.debug_bounds("file-tab-150").is_none());
        assert!(v.debug_bounds("file-tab-20").is_none());
        v.update(|w, cx| shell.update(cx, |s, cx| s.activate(s.session.tabs[0].id, w, cx)));
        v.run_until_parked();
        assert!(v.debug_bounds("file-tab-0").is_some());
        assert!(v.debug_bounds("file-tab-299").is_none());
        assert_eq!(
            builds,
            v.update(|_, cx| shell.read(cx).layout.tab_strip.rebuilds)
        );
        app.quit();
    }

    #[test]
    fn auto_save_coalesces_does_not_format_and_preserves_manual_save_shortcut() {
        let _lane = WORKFLOW.lock();
        let (dir, app, mut v, shell) = project_window("Before");
        let file = dir.0.join("main.typ");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(s.settings.auto_save);
                s.focus_editor(w, cx);
                s.editor().unwrap().update(cx, |e, cx| {
                    e.set_format_on_save(true, cx);
                    assert!(e.insert_text(Some(0..6), "#let a=1", w, cx))
                });
            })
        });
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(800));
        v.run_until_parked();
        v.update(|w, cx| {
            shell
                .read(cx)
                .editor()
                .unwrap()
                .update(cx, |e, cx| assert!(e.insert_text(Some(8..8), "2", w, cx)))
        });
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(400));
        v.run_until_parked();
        assert_eq!(fs::read_to_string(&file).unwrap(), "Before");
        v.executor().advance_clock(Duration::from_millis(650));
        v.run_until_parked();
        assert_eq!(fs::read_to_string(&file).unwrap(), "#let a=12");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(!s.active().unwrap().dirty(cx));
                s.settings.auto_save = false;
                s.editor().unwrap().update(cx, |e, cx| {
                    e.set_format_on_save(false, cx);
                    assert!(e.insert_text(Some(0..9), "Manual", w, cx))
                });
            })
        });
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(1500));
        v.run_until_parked();
        assert!(v.update(|_, cx| shell.read(cx).active().unwrap().dirty(cx)));
        assert_eq!(fs::read_to_string(&file).unwrap(), "#let a=12");
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        });
        v.run_until_parked();
        assert_eq!(fs::read_to_string(file).unwrap(), "Manual");
        app.quit();
    }

    #[test]
    fn auto_save_saves_applied_review_edits_and_flushes_when_leaving_the_tab() {
        let _lane = WORKFLOW.lock();
        let (dir, app, mut v, shell) = project_window("Original");
        let path = dir.0.join("main.typ");
        write_review_edit(&mut v, &shell, &path, "Applied!");
        v.update(|w, cx| {
            shell.read(cx).editor().unwrap().update(cx, |e, cx| {
                assert!(e.insert_text(Some(8..8), " edit", w, cx))
            })
        });
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(1200));
        super::wait_for_review(&mut v, &shell, 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), "Applied! edit");
        v.update(|w, cx| {
            shell.read(cx).editor().unwrap().update(cx, |e, cx| {
                assert!(e.insert_text(Some(13..13), " again", w, cx))
            })
        });
        v.run_until_parked();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.open_attachment(
                    crate::shell::media::Attachment {
                        path: dir.0.join("attachment.pdf"),
                        kind: crate::shell::media::Kind::Pdf,
                        bytes: 1,
                    },
                    w,
                    cx,
                )
            })
        });
        v.run_until_parked();
        assert_eq!(fs::read_to_string(path).unwrap(), "Applied! edit again");
        v.update(|_, cx| assert!(!shell.read(cx).session.tabs[0].dirty(cx)));
        app.quit();
    }
    #[test]
    fn inline_tree_drop_is_atomic_and_keeps_prompt_order() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Test");
        v.simulate_accessibility_activation();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.open = true;
                s.assistant.draft.update(cx, |d, cx| {
                    d.set_value("A B", w, cx);
                    d.set_selected_range(2..2, cx);
                });
                cx.notify()
            })
        });
        v.run_until_parked();
        let file = v.debug_bounds("tree-file-main.typ").unwrap().center();
        let card = v.debug_bounds("assistant-composer").unwrap().center();
        v.simulate_mouse_down(file, MouseButton::Left, Default::default());
        for pos in [file + point(px(30.), px(0.)), card] {
            v.simulate_mouse_move(pos, MouseButton::Left, Default::default());
        }
        v.simulate_mouse_up(card, MouseButton::Left, Default::default());
        v.run_until_parked();
        v.update(|w, cx| {
            let remove = shell.read(cx).t(K::RemoveContext);
            let tree: serde_json::Value =
                serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
            assert!(tree["nodes"].as_object().unwrap().values().any(|node| {
                node["aria"]["role"] == "Button" && node["aria"]["label"] == remove
            }));
            shell.update(cx, |s, cx| {
                let req = s.chat_request(false, cx).unwrap();
                assert_eq!(req.prompt.plain.as_ref(), "A @main.typB");
                assert_eq!(req.contexts.len(), 1);
                w.focus(&s.assistant.draft.focus_handle(cx), cx);
            })
        });
        v.simulate_keystrokes("backspace");
        v.run_until_parked();
        v.update(|_, cx| {
            let d = shell.read(cx).assistant.draft.read(cx);
            assert_eq!(d.value().as_ref(), "A B");
            assert!(d.tokens().is_empty())
        });
        app.quit();
    }

    #[test]
    fn inline_completion_is_keyboard_accessible_and_undoable() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("A");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.open = true;
                w.focus(&s.assistant.draft.focus_handle(cx), cx);
                cx.notify()
            })
        });
        v.run_until_parked();
        v.simulate_input("Compare @mai");
        v.run_until_parked();
        assert!(v.debug_bounds("attach-choice-0").is_some());
        v.simulate_keystrokes("enter");
        v.run_until_parked();
        v.simulate_input(" with this");
        v.run_until_parked();
        v.update(|_, cx| {
            let d = shell.read(cx).assistant.draft.read(cx);
            assert_eq!(d.value().as_ref(), "Compare @main.typ with this");
            assert_eq!(d.tokens().len(), 1)
        });
        v.simulate_keystrokes("ctrl-z");
        v.run_until_parked();
        v.update(|_, cx| {
            let d = shell.read(cx).assistant.draft.read(cx);
            assert_eq!(d.tokens().len(), 1)
        });
        app.quit();
    }
    #[test]
    fn title_build_stops_pending_work_and_restarts_immediately() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("A");
        let _hold = crate::shell::title::hold_compile_lane();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.english = true;
                s.tr = s.settings.bundle();
                s.editor()
                    .unwrap()
                    .update(cx, |e, cx| assert!(e.insert_text(Some(0..1), "B", w, cx)));
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("build-stop").is_none());
        v.simulate_keystrokes("shift-f5");
        v.run_until_parked();
        v.update(|_, cx| {
            let p = shell.read(cx).session.project.as_ref().expect("project");
            assert!(p.deferred);
            assert!(p.compiler.status().pending.is_none());
        });
        v.simulate_keystrokes("f5");
        v.run_until_parked();
        for expected in [true, false] {
            let id = if expected {
                "build-stop"
            } else {
                "build-action"
            };
            let button = v.debug_bounds(id).unwrap();
            assert_eq!(button.size.width, px(26.));
            assert_eq!(button.size.height, px(26.));
            assert!(v.debug_bounds("build-label").is_none());
            v.simulate_click(button.center(), Default::default());
            v.run_until_parked();
            v.update(|_, cx| {
                let p = shell.read(cx).session.project.as_ref().unwrap();
                assert_eq!(p.deferred, expected);
                assert_eq!(p.manual_compile, (!expected).then_some((p.wanted, 4)));
                if expected {
                    let status = p.compiler.status();
                    assert!(status.pending.is_none() && status.running.is_none())
                }
            });
        }
        app.quit();
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn drawer_labels_are_centered_and_stable_across_scale_and_selection() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    for scale in [1., 1.25, 1.5, 2., 1.] {
        v.simulate_scale_factor_change(scale);
        let mut previous = None;
        for key in [K::DrawerProblems, K::DrawerBuildLog] {
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.session.drawer.show(key);
                    cx.notify()
                })
            });
            v.run_until_parked();
            let rail = v.debug_bounds("drawer-track").unwrap().left()
                - v.debug_bounds("bottom-drawer").unwrap().left();
            assert!(((f32::from(rail) - 8.) * scale).abs() <= 0.501);
            let bounds = [
                ("drawer-problems", "drawer-first-label"),
                ("drawer-log", "drawer-log-label"),
            ]
            .map(|(pill, label)| {
                let outer = v.debug_bounds(pill).unwrap();
                let inner = v.debug_bounds(label).unwrap();
                let left = f32::from(inner.left() - outer.left());
                let right = f32::from(outer.right() - inner.right());
                // With odd physical widths the remaining pixel goes to one side.
                assert!(
                    (left - right).abs() * scale <= 1.001 && left >= 9.,
                    "{pill} @ {scale} {left} {right}"
                );
                (outer, inner)
            });
            if let Some(prev) = previous {
                assert_eq!(prev, bounds);
            }
            previous = Some(bounds);
        }
    }
    app.quit();
}
