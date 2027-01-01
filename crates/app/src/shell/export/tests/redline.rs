use super::super::*;
use crate::shell::tests::{Temp, WORKFLOW, project_window, wait};
use std::{fs, prelude::v1::test};
use typst::layout::{Frame, FrameItem};

const SAVED: &str = "Baseline";
const EDITED: &str = "Working";
const SUPERSEDED: &str = "Intermediate";
const FINAL: &str = "Replacement";

fn change(
    visual: &mut VisualTestContext,
    shell: &Entity<Workbench>,
    action: impl FnOnce(&mut Workbench, &mut Window, &mut Cx),
) {
    visual.update(|w, cx| shell.update(cx, |s, cx| action(s, w, cx)));
    visual.run_until_parked();
}

fn replace(visual: &mut VisualTestContext, shell: &Entity<Workbench>, before: &str, after: &str) {
    change(visual, shell, |s, w, cx| {
        s.editor().expect("active editor").update(cx, |editor, cx| {
            assert_eq!(editor.snapshot(), before);
            assert!(editor.insert_text(Some(0..before.len()), after, w, cx));
        });
    });
}

fn live(visual: &mut VisualTestContext, shell: &Entity<Workbench>) -> Arc<BuildPublication> {
    let publication = visual.update(|_, cx| {
        let project = shell.read(cx).session.project.as_ref().expect("project");
        wait(project, project.vfs.build_id())
    });
    change(visual, shell, |s, w, cx| s.refresh_project(w, cx));
    publication
}

fn redline(visual: &mut VisualTestContext, shell: &Entity<Workbench>) -> Arc<PreviewSnapshot> {
    visual.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.diff.active());
        assert!(s.diff_available(K::ExitDiff, cx));
        s.session
            .canvas
            .as_ref()
            .expect("canvas")
            .read(cx)
            .overlay_snapshot()
            .expect("compiled redline")
    })
}

fn rendered_text(snapshot: &PreviewSnapshot) -> String {
    fn collect(frame: &Frame, text: &mut String) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Text(run) => text.push_str(&run.text),
                FrameItem::Group(group) => collect(&group.frame, text),
                _ => {}
            }
        }
    }

    let mut text = String::new();
    for page in snapshot.doc.pages() {
        collect(&page.frame, &mut text);
    }
    text
}

fn click(visual: &mut VisualTestContext, selector: &'static str) {
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    visual.simulate_click(bounds.center(), Default::default());
    visual.run_until_parked();
}

fn assert_live(
    visual: &mut VisualTestContext,
    shell: &Entity<Workbench>,
    publication: &Arc<BuildPublication>,
    source: &str,
) {
    let snapshot = publication.last_success.as_ref().expect("live snapshot");
    assert_eq!(rendered_text(snapshot).trim(), source);
    visual.update(|_, cx| {
        let s = shell.read(cx);
        let p = s.session.project.as_ref().expect("project");
        let (rev, live_source) = p.vfs.source(p.vfs.main()).expect("live VFS source");
        let editor = s.editor().expect("active editor");
        assert_eq!(p.vfs.build_id(), publication.id);
        assert!(Arc::ptr_eq(
            &p.compiler.latest().expect("compiler publication"),
            publication
        ));
        assert_eq!(
            p.displayed_snapshot(),
            Some((snapshot.id, snapshot.sequence))
        );
        assert_eq!(live_source.text(), source);
        assert_eq!(editor.read(cx).snapshot(), source);
        assert_eq!(editor.read(cx).revision(), rev);
    });
}

fn assert_exited(visual: &mut VisualTestContext, shell: &Entity<Workbench>, live: BuildId) {
    assert!(visual.debug_bounds("preview-overlay-banner").is_none());
    visual.update(|_, cx| {
        let s = shell.read(cx);
        assert!(!s.session.diff.active());
        assert!(!s.diff_available(K::ExitDiff, cx));
        let canvas = s.session.canvas.as_ref().expect("canvas").read(cx);
        assert!(!canvas.is_overlay_active());
        assert_eq!(canvas.displayed_build(), Some(live));
    });
}

#[test]
fn compare_saved_rediffs_live_text_and_exports_the_displayed_snapshot() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    let path = temp.0.join("main.typ");
    let output = temp.0.join("main-diff.pdf");
    change(&mut visual, &shell, |s, w, cx| {
        s.settings.auto_save = false;
        s.layout(LayoutPreset::Write, w, cx);
        assert!(!s.preview_shown());
        assert!(!s.diff_available(K::CompareSaved, cx));
    });

    replace(&mut visual, &shell, SAVED, EDITED);
    let initial_live = live(&mut visual, &shell);
    change(&mut visual, &shell, |s, w, cx| {
        assert!(s.diff_available(K::CompareSaved, cx));
        s.command(K::CompareSaved, w, cx);
    });
    let first = redline(&mut visual, &shell);
    assert!(visual.debug_bounds("preview-overlay-banner").is_some());
    visual.update(|_, cx| assert!(shell.read(cx).preview_shown()));
    let text = rendered_text(&first);
    assert!(text.contains(SAVED) && text.contains(EDITED), "{text:?}");
    assert_live(&mut visual, &shell, &initial_live, EDITED);

    replace(&mut visual, &shell, EDITED, SUPERSEDED);
    replace(&mut visual, &shell, SUPERSEDED, FINAL);
    // The rediff timer is 300 ms on GPUI's controllable clock.
    visual.executor().advance_clock(Duration::from_millis(299));
    visual.run_until_parked();
    assert!(Arc::ptr_eq(&first, &redline(&mut visual, &shell)));
    let latest_live = live(&mut visual, &shell);
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    let latest = redline(&mut visual, &shell);
    assert!(latest.sequence > first.sequence);
    assert_eq!(latest.id, latest_live.id);
    let text = rendered_text(&latest);
    assert!(text.contains(SAVED) && text.contains(FINAL), "{text:?}");
    assert!(
        !text.contains(SUPERSEDED) && !text.contains(EDITED),
        "{text:?}"
    );
    assert_live(&mut visual, &shell, &latest_live, FINAL);
    assert_eq!(fs::read_to_string(&path).expect("saved baseline"), SAVED);

    let existing = b"existing export";
    fs::write(&output, existing).expect("seed overwrite");
    click(&mut visual, "preview-overlay-export");
    change(&mut visual, &shell, |s, w, cx| {
        assert!(matches!(s.overlay.modal, Some(Modal::Export)));
        let e = &s.session.export;
        assert_eq!(e.path, output);
        let bound = e.overlay.as_ref().and_then(std::sync::Weak::upgrade);
        assert!(Arc::ptr_eq(&bound.expect("bound overlay"), &latest));
        s.submit_export(w, cx);
    });
    change(&mut visual, &shell, |s, w, cx| {
        let e = &s.session.export;
        assert!(!e.busy());
        assert_eq!(e.conflicts.as_slice(), std::slice::from_ref(&output));
        assert_eq!(
            fs::read(&output).expect("existing PDF path").as_slice(),
            existing
        );
        s.submit_export(w, cx);
    });
    visual.update(|_, cx| {
        let export = &shell.read(cx).session.export;
        let job = export.running.as_ref().expect("confirmed export job");
        let mut select = crossbeam_channel::Select::new();
        select.recv(&job.handle.result);
        select
            .ready_timeout(Duration::from_secs(30))
            .expect("PDF worker completed");
    });
    change(&mut visual, &shell, |s, w, cx| {
        s.poll_export(w, cx);
        assert!(matches!(
            &s.session.export.outcome,
            Some(ExportOutcome::Completed { files }) if files.as_slice() == std::slice::from_ref(&output)
        ));
        s.dismiss(w, cx);
    });
    let pdf = fs::read(&output).expect("exported redline PDF");
    assert!(pdf.starts_with(b"%PDF-") && pdf.len() > b"%PDF-".len());
    click(&mut visual, "preview-overlay-exit");
    assert_exited(&mut visual, &shell, latest_live.id);
    assert_live(&mut visual, &shell, &latest_live, FINAL);
    app.quit();
}

#[test]
fn invalid_baseline_and_failed_compile_do_not_replace_the_live_canvas() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    let before = live(&mut visual, &shell);
    let missing = temp.0.join("missing.typ");
    change(&mut visual, &shell, |s, w, cx| s.start_diff(missing, w, cx));
    visual.update(|_, cx| assert_eq!(shell.read(cx).overlay.notice, Some(K::DiffFailed)));
    assert_exited(&mut visual, &shell, before.id);

    let broken = "#assert(false)";
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, SAVED, broken);
    let failure = live(&mut visual, &shell);
    assert_eq!(failure.outcome, CompileOutcome::Failure);
    change(&mut visual, &shell, |s, w, cx| s.compare_saved(w, cx));
    assert!(visual.debug_bounds("preview-overlay-banner").is_none());
    visual.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.overlay.notice, Some(K::DiffFailed));
        assert!(!s.session.diff.active());
        assert!(
            !s.session
                .canvas
                .as_ref()
                .expect("canvas")
                .read(cx)
                .is_overlay_active()
        );
        let p = s.session.project.as_ref().expect("project");
        assert!(Arc::ptr_eq(
            &p.compiler.latest().expect("live failure"),
            &failure
        ));
    });
    app.quit();
}

#[test]
fn exiting_during_overwrite_confirmation_rejects_the_retained_snapshot() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, SAVED, EDITED);
    change(&mut visual, &shell, |s, w, cx| s.compare_saved(w, cx));
    let retained = redline(&mut visual, &shell);

    let output = temp.0.join("main-diff.pdf");
    let existing = b"existing export";
    fs::write(&output, existing).expect("seed overwrite");
    click(&mut visual, "preview-overlay-export");
    change(&mut visual, &shell, |s, w, cx| s.submit_export(w, cx));

    replace(&mut visual, &shell, EDITED, FINAL);
    assert!(Arc::ptr_eq(&retained, &redline(&mut visual, &shell)));
    change(&mut visual, &shell, |s, w, cx| {
        let e = &s.session.export;
        assert!(matches!(s.overlay.modal, Some(Modal::Export)));
        assert_eq!(e.conflicts.as_slice(), std::slice::from_ref(&output));
        s.submit_export(w, cx);
        assert!(s.session.export.checking);
        assert!(s.session.export.running.is_none());
        // Leave the overlay before the confirmed preflight can hand off to the writer.
        s.exit_diff(cx);
    });
    change(&mut visual, &shell, |s, w, cx| {
        s.poll_export(w, cx);
        assert_eq!(s.overlay.notice, Some(K::ReconfirmExport));
        let e = &s.session.export;
        let lease = e.overlay.as_ref().expect("original export lease");
        assert!(Arc::ptr_eq(
            &lease.upgrade().expect("retained snapshot"),
            &retained
        ));
        assert!(!e.busy());
        assert!(e.outcome.is_none());
        s.dismiss(w, cx);
    });

    visual.executor().advance_clock(Duration::from_millis(300));
    visual.run_until_parked();
    let publication = live(&mut visual, &shell);
    assert_exited(&mut visual, &shell, publication.id);
    assert_live(&mut visual, &shell, &publication, FINAL);
    assert_eq!(
        fs::read(&output).expect("existing PDF path").as_slice(),
        existing
    );
    app.quit();
}

#[test]
fn comparing_a_detached_file_stays_bound_to_that_tab_until_it_closes() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(EDITED);
    let baseline = temp.0.join("baseline.typ");
    fs::write(&baseline, "= Previous").expect("baseline");
    let detached = PathBuf::from("src").join("chapter.typ");
    change(&mut visual, &shell, |s, w, cx| {
        s.navigate(detached.clone(), None, w, cx)
    });
    let selected = visual.update(|_, cx| {
        let tab = shell.read(cx).active().expect("detached tab");
        assert_eq!(tab.path, temp.0.join(detached));
        tab.id
    });
    let initial_live = live(&mut visual, &shell);
    assert!(
        !initial_live
            .last_success
            .as_ref()
            .expect("live snapshot")
            .source_map
            .contains_key(&selected)
    );
    change(&mut visual, &shell, |s, w, cx| {
        s.start_diff(baseline, w, cx)
    });
    let snapshot = redline(&mut visual, &shell);
    assert!(snapshot.source_map.contains_key(&selected));
    let text = rendered_text(&snapshot);
    assert!(
        text.contains("Previous") && text.contains("Nested"),
        "{text:?}"
    );
    assert!(!text.contains(EDITED), "{text:?}");

    change(&mut visual, &shell, |s, w, cx| {
        s.navigate("main.typ".into(), None, w, cx)
    });
    assert!(Arc::ptr_eq(&snapshot, &redline(&mut visual, &shell)));
    change(&mut visual, &shell, |s, w, cx| {
        s.close_selected(TabId::Text(selected), w, cx)
    });
    assert_exited(&mut visual, &shell, initial_live.id);
    assert_live(&mut visual, &shell, &initial_live, EDITED);
    app.quit();
}

#[test]
fn switching_projects_clears_the_active_diff_and_ignores_a_late_result() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(EDITED);
    let first_live = live(&mut visual, &shell);
    let baseline = temp.0.join("baseline.typ");
    fs::write(&baseline, SAVED).expect("baseline");
    change(&mut visual, &shell, |s, w, cx| {
        assert!(s.diff_available(K::CompareFile, cx));
        s.start_diff(baseline.clone(), w, cx);
    });
    assert!(rendered_text(&redline(&mut visual, &shell)).contains(SAVED));
    change(&mut visual, &shell, |s, w, cx| {
        s.command(K::ExitDiff, w, cx)
    });
    assert_exited(&mut visual, &shell, first_live.id);
    change(&mut visual, &shell, |s, w, cx| {
        s.start_diff(baseline, w, cx)
    });
    assert!(rendered_text(&redline(&mut visual, &shell)).contains(SAVED));

    let next = Temp::new();
    let main = next.0.join("main.typ");
    fs::write(&main, FINAL).expect("next entry");
    change(&mut visual, &shell, |s, w, cx| s.open(main, w, cx));
    let next_live = live(&mut visual, &shell);
    assert_exited(&mut visual, &shell, next_live.id);
    assert_live(&mut visual, &shell, &next_live, FINAL);

    let settings = visual.update(|_, cx| shell.read(cx).settings.clone());
    let (project, doc) = Project::open(ProjectConfig::new(&temp.0, "main.typ"), vec![], settings)
        .expect("reopen first project");
    let missing = next.0.join("missing.typ");
    change(&mut visual, &shell, |s, w, cx| {
        // Start a real request and install before the executor can deliver its failure.
        s.start_diff(missing, w, cx);
        assert!(s.session.diff.active());
        s.install(project, doc, false, w, cx);
    });
    let restored = live(&mut visual, &shell);
    assert_ne!(restored.id.project_epoch, next_live.id.project_epoch);
    assert_exited(&mut visual, &shell, restored.id);
    assert_live(&mut visual, &shell, &restored, EDITED);
    visual.update(|_, cx| assert_eq!(shell.read(cx).overlay.notice, None));
    app.quit();
}
