use super::{
    K, Settings,
    chrome::split_width,
    dialogs::fuzzy,
    drawer::{LOG_LIMIT, TIMING_LIMIT, push},
    export::Export,
    navigation::coordinates,
    project::{self, Overlay, Project, Start},
};
use crate::contracts::{FrameStage, ReplayAction, ReplayDriver};
use std::{
    collections::VecDeque,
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

// These workflows share the process-wide compiler, export slot, and memory
// pressure monitor. Running a 3,000-page build alongside a small edit can
// legitimately suspend the background edit until pressure recovers.
static WORKFLOW: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "typeditor-workbench-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn open(&self) -> Project {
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
fn wait(p: &Project, id: BuildId) -> Arc<BuildPublication> {
    let rx = p.compiler.subscribe();
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(result) = p.compiler.latest().filter(|b| b.id == id) {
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
fn project_window(
    source: &str,
) -> (
    Temp,
    gpui::TestAppContext,
    gpui::VisualTestContext,
    gpui::Entity<super::Workbench>,
) {
    use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};

    let temp = Temp::new();
    fs::write(temp.0.join("main.typ"), source).unwrap();
    fs::create_dir_all(temp.0.join("src/deeper")).unwrap();
    fs::write(temp.0.join("src/chapter.typ"), "= Nested").unwrap();
    fs::write(temp.0.join("src/deeper/part.typ"), "= Later").unwrap();
    let mut settings = Settings::default();
    settings.reduce = true;
    let (project, doc) = Project::open(
        ProjectConfig::new(&temp.0, "main.typ"),
        vec![],
        settings.clone(),
    )
    .unwrap();
    let publication = wait(&project, project.wanted);
    assert!(publication.last_success.is_some());
    let bundle = settings.bundle();
    let theme = settings.theme();
    let mut app = TestAppContext::single();
    app.update(|cx| {
        gpui_component::init(cx);
        typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
    });
    let viewport = size(px(1440.), px(900.));
    let mut workbench = None;
    let window = app.open_window(viewport, |w, cx| {
        let shell = cx.new(|cx| super::Workbench::new(settings, bundle, w, cx));
        workbench = Some(shell.clone());
        gpui_component::Root::new(shell, w, cx)
    });
    let shell = workbench.unwrap();
    let mut visual = VisualTestContext::from_window(*window, &app);
    visual.run_until_parked();
    assert!(visual.debug_bounds("welcome-body").unwrap().size.height > px(700.));
    assert!(visual.debug_bounds("title-search").is_none());
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.settings.recent.push(temp.0.join("main.typ"));
            cx.notify();
        });
    });
    visual.run_until_parked();
    let new = visual.debug_bounds("welcome-new").unwrap();
    let open = visual.debug_bounds("welcome-open").unwrap();
    assert_eq!(new.size.height, px(26.));
    assert_eq!(new.top(), open.top());
    assert!(new.right() < open.left());
    visual.update(|w, cx| {
        assert_eq!(w.viewport_size(), viewport);
        shell.update(cx, |s, cx| {
            s.install(project, doc, false, w, cx);
            assert!(s.editor().is_some() && s.canvas.is_some());
            assert!(s.sidebar.read(cx).model().placement().pinned);
        });
    });
    visual.run_until_parked();
    (temp, app, visual, shell)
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
                let build_id = s.project.as_ref().unwrap().wanted;
                s.editor().unwrap().update(cx, |editor, cx| {
                    let sel = editor.selection();
                    assert_eq!(sel.head_utf8, byte);
                    cx.emit(super::CursorSettled(CursorQuery {
                        query_id: 1,
                        file_id: sel.file_id,
                        rev: sel.rev,
                        byte_offset: byte,
                        build_id,
                    }));
                });
            })
        });
        visual.run_until_parked();
    };
    let state = |visual: &mut gpui::VisualTestContext| {
        visual.update(|_, cx| {
            let s = shell.read(cx);
            assert!(!s.activity_pending);
            (s.canvas.as_ref().unwrap().read(cx).sync(), s.page(cx))
        })
    };
    emit(
        &mut visual,
        source.find("paragraph").unwrap() + 2,
        SyncLockState::PausedByScroll,
    );
    assert_eq!(state(&mut visual), (SyncLockState::Following, Some(3)));
    emit(&mut visual, 2, SyncLockState::ClickOnly);
    assert_eq!(state(&mut visual), (SyncLockState::ClickOnly, Some(3)));
    visual.simulate_keystrokes("f4");
    visual.run_until_parked();
    assert_eq!(state(&mut visual), (SyncLockState::ClickOnly, Some(1)));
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
    assert_eq!(
        visual.debug_bounds("title-search").unwrap().size.width,
        px(240.)
    );
    let tabs = visual.debug_bounds("file-tabs").unwrap();
    let toolbar = visual.debug_bounds("preview-toolbar").unwrap();
    assert_eq!(tabs.size.height, px(41.));
    assert_eq!(tabs.bottom(), toolbar.bottom(), "misaligned pane dividers");
    assert_eq!(
        visual.debug_bounds("file-tab-0").unwrap().size.height,
        px(28.)
    );
    assert_eq!(
        visual.debug_bounds("right-rail").unwrap().size.width,
        px(40.)
    );
    assert_eq!(
        visual.debug_bounds("activity-rail").unwrap().size.width,
        px(40.)
    );
    let rail = bounds(&mut visual, "activity-rail");
    let sidebar = bounds(&mut visual, "sidebar-island");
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
            s.sidebar.update(cx, |side, cx| {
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
            s.assistant_open = true;
            s.drawer.show(K::DrawerProblems);
            assert!(s.settings.needs_harness_detection());
            s.show(super::Modal::Settings, w, cx);
            assert!(!s.settings.needs_harness_detection());
        });
    });
    visual.run_until_parked();
    let assistant = bounds(&mut visual, "assistant-panel");
    for (first, second) in [
        ("assistant-profile", "assistant-model"),
        ("assistant-effort", "assistant-fast"),
    ] {
        let left = visual.debug_bounds(first).unwrap();
        let right = visual.debug_bounds(second).unwrap();
        assert_eq!(left.top(), right.top());
        assert!(left.right() < right.left() && right.right() <= assistant.right());
    }
    let workspace = bounds(&mut visual, "workspace");
    assert!(workspace.right() <= assistant.left());
    let panes = visual.debug_bounds("workspace-panes").unwrap();
    let drawer = visual.debug_bounds("bottom-drawer").unwrap();
    assert!(panes.size.height > px(400.) && drawer.size.height >= px(120.));
    assert!(panes.bottom() <= drawer.top() && drawer.bottom() <= workspace.bottom());
    let columns = visual.debug_bounds("settings-columns").unwrap();
    assert!(columns.size.height > px(500.));
    for part in ["settings-nav", "settings-content"] {
        assert_eq!(
            visual.debug_bounds(part).unwrap().size.height,
            columns.size.height
        );
    }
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
    click(&mut visual, "settings-tab-4");
    assert!(visual.debug_bounds("agent-backend").is_none());
    assert!(visual.debug_bounds("harness-profile-0").is_some());
    assert!(visual.debug_bounds("harness-profile-3").is_some());
    assert!(visual.debug_bounds("agent-settings").is_some());
    click(&mut visual, "agent-effort");
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    click(&mut visual, "settings-tab-1");
    assert!(visual.debug_bounds("primary-font").is_some());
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
    let folder = t.0.join("paper");
    fs::create_dir(&folder).unwrap();
    fs::write(t.0.join("ctexart.typ"), "#let title = [Chapter]").unwrap();
    let entry = folder.join("paper.typ");
    fs::write(
        &entry,
        r#"// #include "../../wrong.typ"
#import "../ctexart.typ": *
#title"#,
    )
    .unwrap();
    let Start::Project(config) = project::resolve(entry.clone(), &Default::default()).unwrap()
    else {
        panic!()
    };
    assert_eq!(config.config.root, t.0);
    assert_eq!(config.config.main, PathBuf::from("paper/paper.typ"));
    let (p, _) = Project::open(config, vec![], Settings::default()).unwrap();
    assert!(wait(&p, p.wanted).last_success.is_some());
    fs::write(
        &entry,
        r#"#include "../../../../../../../../../../escape.typ""#,
    )
    .unwrap();
    let Start::Project(config) = project::resolve(entry, &Default::default()).unwrap() else {
        panic!()
    };
    assert_eq!(config.config.root, folder);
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
    let path = project::create(&temp.0, K::CreateMain, false).unwrap();
    fs::write(&path, "私人文稿").unwrap();
    assert!(project::create(&temp.0, K::Book3000, false).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "私人文稿");
}
#[test]
fn templates_compile_to_actual_physical_pages() {
    let _lane = WORKFLOW.lock();
    for (key, pages) in [
        (K::Resume, 1),
        (K::AcademicPaper, 1),
        (K::Slides, 2),
        (K::Book3000, 3000),
    ] {
        let temp = Temp::new();
        project::create(&temp.0, key, false).unwrap();
        let project = temp.open();
        let publication = wait(&project, project.wanted);
        assert_eq!(
            publication.outcome,
            CompileOutcome::Success,
            "{key:?}: {:?}",
            publication.diagnostics
        );
        assert_eq!(
            publication.last_success.as_ref().unwrap().pages.len(),
            pages,
            "{key:?}"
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
            disk: Rope::from_str("original"),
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
#[test]
fn failed_compile_retains_snapshot_and_save_refuses_external_change() {
    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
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
            version: ExportVersion::Current(wanted),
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
fn drawer_storage_remains_bounded() {
    for cap in [LOG_LIMIT, TIMING_LIMIT] {
        let mut items = VecDeque::new();
        for i in 0..5000 {
            push(&mut items, i, cap)
        }
        assert_eq!(items.len(), cap);
        assert_eq!(items[0], 5000 - cap);
    }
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
    assert!(!stages.contains(&FrameStage::Presented));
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
            let id = s.project.as_ref().unwrap().wanted;
            s.expect(id, BuildTrigger::Edit, w, cx);
            s.start_canvas(w, cx);
            let project = s.project.as_ref().unwrap();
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
                s.compile_badge(s.project.as_ref().unwrap()).0,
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
            let p = s.project.as_ref().unwrap();
            assert!(!p.deferred);
            assert_eq!(p.compiler.status().wanted, Some(p.wanted));
            s.apply_memory(super::MemoryStatus::default(), cx);
        })
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("preview-retry").is_none());
    app.quit();
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn disclosure_loads_one_directory_without_switching_the_main() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut visual, shell) = project_window("#include \"src/chapter.typ\"");
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let m = s.sidebar.read(cx).model();
            assert_eq!(m.len(), 2);
            assert_eq!(m.row(0).unwrap().title, "main.typ");
            assert_eq!(m.row(1).unwrap().title, "chapter.typ");
            s.change_scope(typeditor_sidebar::panels::FileScope::ProjectFiles, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let s = shell.read(cx);
        let m = s.sidebar.read(cx).model();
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
        let m = s.sidebar.read(cx).model();
        let labels = m
            .rows(0..m.len())
            .map(|r| r.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["src", "deeper", "chapter.typ", "main.typ"]);
        assert_eq!(
            s.project.as_ref().unwrap().main(),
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
        let m = s.sidebar.read(cx).model();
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
#[test]
fn assistant_stages_and_reviews_the_real_editor_buffer() {
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut visual, shell) = project_window("Original");
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.attach_reference(cx);
            s.draft
                .update(cx, |draft, cx| draft.set_value("Proposed", w, cx));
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
            (view.inline_diff_count(), view.snapshot().to_string())
        })
    };
    click(&mut visual, "preview-edit");
    assert_eq!(content(&mut visual), (1, "Original".into()));
    click(&mut visual, "reject-all");
    assert_eq!(content(&mut visual), (0, "Original".into()));
    click(&mut visual, "preview-edit");
    click(&mut visual, "accept-all");
    let (count, text) = content(&mut visual);
    assert_eq!(count, 0);
    assert!(text.contains("Proposed"));
    drop(visual);
    drop(app);
}
