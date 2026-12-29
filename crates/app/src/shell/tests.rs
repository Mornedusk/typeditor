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
#[test]
fn opening_binary_media_never_constructs_a_typst_project() {
    use super::media::Kind;
    let temp = Temp::new();
    for ext in ["PNG", "jpg", "jpeg", "WEBP", "gif", "svg", "pDf"] {
        let file = temp.0.join(format!("插图.{ext}"));
        fs::write(&file, [0xff, 0xd8, 0x80, 0x00]).unwrap();
        let Start::Media(item) = project::resolve(file.clone()).unwrap() else {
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
        assert!(matches!(project::resolve(file).unwrap(), Start::Project(_)));
    }
    let folder = temp.0.join("book.pdf");
    fs::create_dir(&folder).unwrap();
    assert!(matches!(project::resolve(folder).unwrap(), Start::Empty(_)));
}

#[test]
fn pdf_handler_receives_one_literal_absolute_argument() {
    let temp = Temp::new();
    let file = temp.0.join("论文 & 100% $(echo) #1.pdf");
    fs::write(&file, b"%PDF-1.7").unwrap();
    let command = super::media::pdf_command(&file).unwrap();
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        vec![file.as_os_str()]
    );
    assert!(super::media::pdf_command(std::path::Path::new("local.pdf")).is_err());
    let text = temp.0.join("a.pdf.txt");
    fs::write(&text, "").unwrap();
    assert!(super::media::pdf_command(&text).is_err());
}

#[test]
fn empty_folder_requires_explicit_creation_and_never_overwrites() {
    let temp = Temp::new();
    assert!(matches!(
        project::resolve(temp.0.clone()).unwrap(),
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
