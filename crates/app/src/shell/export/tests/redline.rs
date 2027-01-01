use super::super::*;
use crate::shell::tests::{Temp, WORKFLOW, project_window, wait};
use std::{fs, prelude::v1::test};
use typeditor_core::{diff::PageBand, vfs::OverlayWorld};
use typeditor_preview::{DiffOverlayBanner, VisualDiffInput};
use typst::layout::{Frame, FrameItem};
use typst::visualize::{Color, Paint};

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

fn comparison(visual: &mut VisualTestContext, shell: &Entity<Workbench>) -> VisualDiffInput {
    visual.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.diff.active());
        assert!(s.diff_available(K::ExitDiff, cx));
        let displayed = s
            .session
            .canvas
            .as_ref()
            .expect("canvas")
            .read(cx)
            .overlay_snapshot()
            .expect("displayed After");
        let input = s.session.diff.visual_input().expect("visual comparison");
        assert!(Arc::ptr_eq(&displayed, &input.after));
        assert!(input.plan.added_marks > 0);
        assert!(input.plan.deleted_marks > 0);
        assert!(input.plan.change_count > 0);
        let mut marked_before = false;
        let mut marked_after = false;
        for band in input.plan.pages.iter().flat_map(|page| &page.bands) {
            if let PageBand::Change {
                before,
                after,
                hunks,
                ..
            } = band
            {
                assert!(hunks.is_empty(), "manual comparison has review links");
                marked_before |= before.as_ref().is_some_and(|slice| !slice.marks.is_empty());
                marked_after |= after.as_ref().is_some_and(|slice| !slice.marks.is_empty());
            }
        }
        assert!(marked_before && marked_after);
        input.clone()
    })
}

fn rendered_text(snapshot: &PreviewSnapshot) -> String {
    rendered_text_matching(snapshot, |_| true)
}

fn rendered_text_matching(snapshot: &PreviewSnapshot, matches: impl Fn(&Paint) -> bool) -> String {
    fn collect(frame: &Frame, matches: &impl Fn(&Paint) -> bool, text: &mut String) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Text(run) if matches(&run.fill) => text.push_str(&run.text),
                FrameItem::Group(group) => collect(&group.frame, matches, text),
                _ => {}
            }
        }
    }

    let mut text = String::new();
    for page in snapshot.doc.pages() {
        collect(&page.frame, &matches, &mut text);
    }
    text
}

fn assert_clean(input: &VisualDiffInput, before: &str, after: &str, build: BuildId) {
    for (snapshot, expected) in [(&input.before, before), (&input.after, after)] {
        assert_eq!(snapshot.id, build);
        assert_eq!(rendered_text(snapshot).trim(), expected);
        assert_eq!(
            rendered_text_matching(snapshot, |fill| *fill == Paint::Solid(Color::BLACK)).trim(),
            expected
        );
    }
}

fn assert_marked(marked: &PreviewSnapshot, before: &str, after: &str) {
    for (expected, (r, g, b)) in [(before, (0x9f, 0x2d, 0x2d)), (after, (0x18, 0x5c, 0x34))] {
        let fill = Paint::Solid(Color::from_u8(r, g, b, 0xff));
        assert_eq!(
            rendered_text_matching(marked, |paint| paint == &fill),
            expected
        );
    }
}

fn click(visual: &mut VisualTestContext, selector: &'static str) {
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    visual.simulate_click(bounds.center(), Default::default());
    visual.run_until_parked();
}

fn finish_pdf(visual: &mut VisualTestContext, shell: &Entity<Workbench>, output: &Path) {
    visual.update(|_, cx| {
        let export = &shell.read(cx).session.export;
        let job = export.running.as_ref().expect("submitted export job");
        let mut select = crossbeam_channel::Select::new();
        select.recv(&job.handle.result);
        select
            .ready_timeout(Duration::from_secs(30))
            .expect("PDF worker completed");
    });
    change(visual, shell, |s, w, cx| {
        s.poll_export(w, cx);
        assert!(matches!(
            &s.session.export.outcome,
            Some(ExportOutcome::Completed { files }) if files.len() == 1 && files[0] == output
        ));
        s.dismiss(w, cx);
    });
    let pdf = fs::read(output).expect("exported redline PDF");
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(pdf.ends_with(b"%%EOF") || pdf.ends_with(b"%%EOF\n"));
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
fn compare_saved_rediffs_clean_pages_and_exports_marked_text() {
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
    let first = comparison(&mut visual, &shell);
    assert!(visual.debug_bounds("preview-overlay-banner").is_some());
    visual.update(|_, cx| assert!(shell.read(cx).preview_shown()));
    assert_clean(&first, SAVED, EDITED, initial_live.id);
    assert_live(&mut visual, &shell, &initial_live, EDITED);

    replace(&mut visual, &shell, EDITED, SUPERSEDED);
    replace(&mut visual, &shell, SUPERSEDED, FINAL);
    // The rediff timer is 300 ms on GPUI's controllable clock.
    visual.executor().advance_clock(Duration::from_millis(299));
    visual.run_until_parked();
    let pending = comparison(&mut visual, &shell);
    assert!(Arc::ptr_eq(&first.before, &pending.before));
    assert!(Arc::ptr_eq(&first.after, &pending.after));
    assert!(Arc::ptr_eq(&first.plan, &pending.plan));
    let latest_live = live(&mut visual, &shell);
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    let latest = comparison(&mut visual, &shell);
    assert!(latest.after.sequence > first.after.sequence);
    assert_clean(&latest, SAVED, FINAL, latest_live.id);
    visual.update(|_, cx| assert!(shell.read(cx).session.export.marked.is_none()));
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
        assert!(Arc::ptr_eq(&bound.expect("bound overlay"), &latest.after));
        let marked = e.marked.as_ref().expect("marked PDF snapshot");
        assert!(!Arc::ptr_eq(marked, &latest.after));
        assert_eq!(marked.id, latest.after.id);
        let request = s.export_request(cx).expect("ready marked PDF request");
        assert!(Arc::ptr_eq(&request.snapshot, marked));
        assert_marked(marked, SAVED, FINAL);
        let text = rendered_text(marked);
        assert!(
            !text.contains(SUPERSEDED) && !text.contains(EDITED),
            "{text:?}"
        );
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
    finish_pdf(&mut visual, &shell, &output);
    click(&mut visual, "preview-overlay-exit");
    assert_exited(&mut visual, &shell, latest_live.id);
    assert_live(&mut visual, &shell, &latest_live, FINAL);
    app.quit();
}

#[test]
fn pending_replacement_exports_only_the_displayed_generation() {
    fn step_until<T>(
        visual: &mut VisualTestContext,
        stage: &str,
        mut ready: impl FnMut(&App) -> Option<T>,
        mut before_tick: impl FnMut(&mut VisualTestContext),
    ) -> T {
        let executor = visual.executor();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(result) = visual.update(|_, cx| ready(cx)) {
                return result;
            }
            assert!(Instant::now() < deadline, "{stage} timed out");
            before_tick(visual);
            assert!(executor.tick(), "executor parked during {stage}");
        }
    }

    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    let output = temp.0.join("main-diff.pdf");
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, SAVED, EDITED);
    let working = live(&mut visual, &shell);
    change(&mut visual, &shell, |s, w, cx| {
        assert!(!s.session.diff.active());
        // Closing the initial canvas during fixture setup advances the idle sequence.
        s.session.diff = Default::default();
        s.compare_saved(w, cx);
    });
    let first = comparison(&mut visual, &shell);
    assert_eq!(first.after.sequence, 1);
    assert_clean(&first, SAVED, EDITED, working.id);
    let canvas = visual.update(|_, cx| {
        let canvas = shell.read(cx).session.canvas.clone().expect("canvas");
        let displayed = canvas
            .read(cx)
            .displayed_overlay_snapshot()
            .expect("installed Working comparison");
        assert!(Arc::ptr_eq(&displayed, &first.after));
        canvas
    });

    replace(&mut visual, &shell, EDITED, SUPERSEDED);
    replace(&mut visual, &shell, SUPERSEDED, FINAL);
    let replacement = live(&mut visual, &shell);

    let executor = visual.executor();
    // Advance only the clock. Draining the executor here can install the replacement.
    executor
        .dispatcher()
        .as_test()
        .expect("GPUI test dispatcher")
        .scheduler()
        .clock()
        .advance(Duration::from_millis(300));
    let queued = step_until(
        &mut visual,
        "replacement comparison queueing",
        |cx| {
            shell
                .read(cx)
                .session
                .diff
                .visual_input()
                .filter(|input| input.after.sequence == 3)
                .cloned()
        },
        |_| {},
    );
    assert_clean(&queued, SAVED, FINAL, replacement.id);
    assert_ne!(queued.after.id, first.after.id);
    let assert_pending = |cx: &App| {
        let canvas = canvas.read(cx);
        let latest = canvas.overlay_snapshot().expect("queued After");
        let displayed = canvas
            .displayed_overlay_snapshot()
            .expect("displayed After while replacement is pending");
        assert!(Arc::ptr_eq(&latest, &queued.after));
        assert!(Arc::ptr_eq(&displayed, &first.after));
    };
    let emit_export = |visual: &mut VisualTestContext| {
        visual.update(|_, cx| {
            canvas.update(cx, |_, cx| cx.emit(CanvasEvent::ExportOverlayPdf));
        });
    };
    let assert_request = |s: &Workbench, cx: &App, after: &Arc<PreviewSnapshot>, text, absent| {
        assert!(matches!(s.overlay.modal, Some(Modal::Export)));
        let e = &s.session.export;
        assert_eq!(e.target, Some(after.id));
        let lease = e.overlay.as_ref().expect("export lease");
        assert!(std::sync::Weak::ptr_eq(lease, &Arc::downgrade(after)));
        let marked = e.marked.as_ref().expect("marked PDF snapshot");
        assert_ne!(Arc::as_ptr(marked), Arc::as_ptr(after));
        assert_eq!((marked.id, marked.sequence), (after.id, after.sequence));
        assert_marked(marked, SAVED, text);
        let rendered = rendered_text(marked);
        assert!(!rendered.contains(absent), "{rendered:?}");
        assert!(!rendered.contains(SUPERSEDED), "{rendered:?}");
        let request = s.export_request(cx).expect("ready PDF request");
        assert!(Arc::ptr_eq(&request.snapshot, marked));
        assert_eq!(
            request.version,
            ExportVersion::Current {
                id: after.id,
                sequence: after.sequence,
            }
        );
        assert!(matches!(request.format, ExportFormat::Pdf { .. }));
        assert_eq!(request.output_path, output);
    };

    visual.update(|_, cx| assert_pending(cx));
    emit_export(&mut visual);
    let keep_replacement_pending = |visual: &mut VisualTestContext| {
        visual.update(|_, cx| {
            assert_pending(cx);
            // Re-submit the same genuine generation so an outstanding layout callback
            // cannot install it during this tick. Export tasks still run normally.
            canvas.update(cx, |canvas, cx| {
                canvas.enter_visual_diff(queued.clone(), cx)
            });
        });
    };
    let export_check_complete = |cx: &App| (!shell.read(cx).session.export.checking).then_some(());
    step_until(
        &mut visual,
        "marked PDF preparation",
        export_check_complete,
        keep_replacement_pending,
    );
    visual.update(|w, cx| {
        assert_pending(cx);
        shell.update(cx, |s, cx| {
            assert_request(s, cx, &first.after, EDITED, FINAL);
            s.submit_export(w, cx);
        });
    });
    step_until(
        &mut visual,
        "PDF preflight",
        export_check_complete,
        keep_replacement_pending,
    );
    visual.update(|_, cx| {
        assert_pending(cx);
        let running = shell
            .read(cx)
            .session
            .export
            .running
            .as_ref()
            .expect("Working PDF handed off to the writer");
        assert_eq!(running.build, first.after.id);
    });
    finish_pdf(&mut visual, &shell, &output);
    let first_pdf = temp.0.join("working-diff.pdf");
    fs::rename(&output, &first_pdf).expect("retain Working PDF for the second export");

    visual.update(|_, cx| {
        let displayed = canvas
            .read(cx)
            .displayed_overlay_snapshot()
            .expect("installed Replacement comparison");
        assert!(Arc::ptr_eq(&displayed, &queued.after));
    });
    emit_export(&mut visual);
    visual.run_until_parked();
    change(&mut visual, &shell, |s, w, cx| {
        assert_request(s, cx, &queued.after, FINAL, EDITED);
        s.submit_export(w, cx);
    });
    finish_pdf(&mut visual, &shell, &output);
    assert!(first_pdf.is_file());
    app.quit();
}

#[test]
fn export_retries_with_excerpts_when_the_document_rejects_inline_highlight() {
    let _lane = WORKFLOW.lock();
    let rule = "#show highlight: it => panic(\"reserved for this template\")";
    let saved = format!("{rule}\n{SAVED}");
    let edited = format!("{rule}\n{EDITED}");
    let (temp, app, mut visual, shell) = project_window(&saved);
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, &saved, &edited);
    let current = live(&mut visual, &shell);
    assert_eq!(current.outcome, CompileOutcome::Success);

    let (compiler, base, id) = visual.update(|_, cx| {
        let project = shell.read(cx).session.project.as_ref().expect("project");
        (
            project.compiler.clone(),
            project.vfs.freeze_latest(),
            project.vfs.main(),
        )
    });
    let inline = typeditor_core::diff::redline(&saved, &edited);
    let world = OverlayWorld::new(
        base,
        [(id, typst_syntax::Source::new(id, inline.typst_source))].into(),
        None,
    );
    let rejected = compiler
        .compile_overlay(Arc::new(world), 0)
        .expect("inline comparison diagnostics");
    assert!(rejected.snapshot.is_none());
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|item| item.message.contains("reserved for this template")),
        "{:?}",
        rejected.diagnostics
    );

    change(&mut visual, &shell, |s, w, cx| s.compare_saved(w, cx));
    let clean = comparison(&mut visual, &shell);
    assert_clean(&clean, SAVED, EDITED, current.id);
    assert!(visual.debug_bounds("preview-overlay-banner").is_some());
    let output = temp.0.join("main-diff.pdf");
    click(&mut visual, "preview-overlay-export");
    change(&mut visual, &shell, |s, w, cx| {
        assert!(matches!(s.overlay.modal, Some(Modal::Export)));
        let e = &s.session.export;
        assert_eq!(e.path, output);
        let bound = e.overlay.as_ref().and_then(std::sync::Weak::upgrade);
        assert!(Arc::ptr_eq(&bound.expect("bound After"), &clean.after));
        let marked = e
            .marked
            .as_ref()
            .expect("automatic excerpt retry succeeded");
        let request = s.export_request(cx).expect("ready excerpt PDF request");
        assert!(Arc::ptr_eq(&request.snapshot, marked));
        assert_marked(marked, SAVED, EDITED);
        assert_eq!(
            rendered_text_matching(marked, |fill| *fill == Paint::Solid(Color::BLACK)).trim(),
            EDITED
        );
        s.submit_export(w, cx);
    });
    finish_pdf(&mut visual, &shell, &output);
    let still_clean = comparison(&mut visual, &shell);
    assert!(Arc::ptr_eq(&still_clean.before, &clean.before));
    assert!(Arc::ptr_eq(&still_clean.after, &clean.after));
    assert_eq!(
        fs::read_to_string(temp.0.join("main.typ")).expect("saved baseline"),
        saved
    );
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
    let broken_baseline = temp.0.join("broken.typ");
    fs::write(&broken_baseline, broken).expect("broken Before source");
    change(&mut visual, &shell, |s, w, cx| {
        s.start_diff(broken_baseline, w, cx)
    });
    visual.update(|_, cx| assert_eq!(shell.read(cx).overlay.notice, Some(K::DiffFailed)));
    assert_exited(&mut visual, &shell, before.id);
    assert_live(&mut visual, &shell, &before, SAVED);
    assert!(visual.debug_bounds("preview-overlay-export").is_none());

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
fn legacy_overlay_toolbar_exports_its_snapshot_without_an_active_comparison() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    let original = live(&mut visual, &shell);
    let overlay = original.last_success.as_ref().expect("original snapshot");
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, SAVED, EDITED);
    let current = live(&mut visual, &shell);
    assert_ne!(original.id, current.id);
    change(&mut visual, &shell, |s, w, cx| {
        assert!(!s.session.diff.active());
        if !s.preview_shown() {
            s.show_preview(w, cx);
        }
        let canvas = s.session.canvas.as_ref().expect("canvas");
        canvas.update(cx, |canvas, cx| {
            canvas.enter_overlay(
                overlay.clone(),
                DiffOverlayBanner {
                    title: "Legacy overlay".into(),
                    added_label: "+1".into(),
                    deleted_label: "-1".into(),
                    export_pdf_label: "Export PDF".into(),
                    exit_label: "Exit comparison".into(),
                    compiling: false,
                },
                cx,
            );
        });
    });
    assert!(visual.debug_bounds("preview-overlay-banner").is_some());
    click(&mut visual, "preview-overlay-export");
    let output = temp.0.join("main-diff.pdf");
    change(&mut visual, &shell, |s, w, cx| {
        assert!(!s.session.diff.active());
        assert!(matches!(s.overlay.modal, Some(Modal::Export)));
        let e = &s.session.export;
        assert!(e.marked.is_none());
        let bound = e.overlay.as_ref().and_then(std::sync::Weak::upgrade);
        assert!(Arc::ptr_eq(&bound.expect("bound legacy overlay"), overlay));
        let request = s.export_request(cx).expect("ready legacy PDF request");
        assert!(Arc::ptr_eq(&request.snapshot, overlay));
        assert_eq!(rendered_text(&request.snapshot).trim(), SAVED);
        assert_eq!(request.output_path, output);
        s.submit_export(w, cx);
    });
    finish_pdf(&mut visual, &shell, &output);
    click(&mut visual, "preview-overlay-exit");
    assert_exited(&mut visual, &shell, current.id);
    assert_live(&mut visual, &shell, &current, EDITED);
    app.quit();
}

#[test]
fn exiting_during_overwrite_confirmation_rejects_the_retained_snapshot() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, SAVED, EDITED);
    let current = live(&mut visual, &shell);
    change(&mut visual, &shell, |s, w, cx| s.compare_saved(w, cx));
    let input = comparison(&mut visual, &shell);
    assert_clean(&input, SAVED, EDITED, current.id);
    let retained = input.after;

    let output = temp.0.join("main-diff.pdf");
    let existing = b"existing export";
    fs::write(&output, existing).expect("seed overwrite");
    click(&mut visual, "preview-overlay-export");
    change(&mut visual, &shell, |s, w, cx| s.submit_export(w, cx));

    replace(&mut visual, &shell, EDITED, FINAL);
    assert!(Arc::ptr_eq(
        &retained,
        &comparison(&mut visual, &shell).after
    ));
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
        assert!(e.marked.is_none());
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
fn cancelling_pdf_preparation_leaves_a_fresh_export_untouched() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window(SAVED);
    change(&mut visual, &shell, |s, _, _| s.settings.auto_save = false);
    replace(&mut visual, &shell, SAVED, EDITED);
    let current = live(&mut visual, &shell);
    change(&mut visual, &shell, |s, w, cx| s.compare_saved(w, cx));
    let clean = comparison(&mut visual, &shell);
    assert_clean(&clean, SAVED, EDITED, current.id);
    let output = temp.0.join("main-diff.pdf");
    let regular_output = temp.0.join("main.pdf");

    // Cancel, dismiss and replace the modal before the worker callback can run.
    let regular_serial = visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.export_diff_pdf(w, cx);
            assert!(matches!(s.overlay.modal, Some(Modal::Export)));
            let e = &mut s.session.export;
            assert!(e.checking);
            assert!(e.marked.is_none());
            let job = e.preparing_diff.clone().expect("preparation started");
            e.cancel();
            assert!(job.load(std::sync::atomic::Ordering::Relaxed));
            s.dismiss(w, cx);
            s.start_export(s.settings.pdf(), PageRangeSpec::All, w, cx);
            s.session.export.serial
        })
    });
    visual.run_until_parked();
    change(&mut visual, &shell, |s, w, cx| {
        assert!(matches!(s.overlay.modal, Some(Modal::Export)));
        assert_eq!(s.overlay.notice, None);
        let e = &s.session.export;
        assert_eq!(e.serial, regular_serial);
        assert_eq!(e.path, regular_output);
        assert!(e.overlay.is_none() && e.marked.is_none());
        assert!(!e.busy());
        assert!(e.outcome.is_none());
        assert!(!output.exists());
        s.dismiss(w, cx);
    });

    click(&mut visual, "preview-overlay-export");
    change(&mut visual, &shell, |s, w, cx| {
        let e = &s.session.export;
        assert!(e.serial > regular_serial);
        assert_eq!(e.path, output);
        let bound = e.overlay.as_ref().and_then(std::sync::Weak::upgrade);
        assert!(Arc::ptr_eq(
            &bound.expect("fresh After lease"),
            &clean.after
        ));
        let marked = e.marked.as_ref().expect("fresh marked PDF");
        let request = s.export_request(cx).expect("fresh PDF request");
        assert!(Arc::ptr_eq(&request.snapshot, marked));
        assert_marked(marked, SAVED, EDITED);
        s.submit_export(w, cx);
    });
    finish_pdf(&mut visual, &shell, &output);
    assert!(!regular_output.exists());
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
        assert_eq!(tab.path, temp.0.join(&detached));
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
    let input = comparison(&mut visual, &shell);
    assert_clean(&input, "Previous", "Nested", initial_live.id);
    let live_sources = &initial_live
        .last_success
        .as_ref()
        .expect("live snapshot")
        .source_map;
    for snapshot in [&input.before, &input.after] {
        assert_eq!(
            snapshot
                .source_map
                .get(&selected)
                .expect("detached entry")
                .path,
            temp.0.join(&detached)
        );
        assert!(
            live_sources
                .keys()
                .all(|id| !snapshot.source_map.contains_key(id))
        );
    }

    change(&mut visual, &shell, |s, w, cx| {
        s.navigate("main.typ".into(), None, w, cx)
    });
    assert!(Arc::ptr_eq(
        &input.after,
        &comparison(&mut visual, &shell).after
    ));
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
    assert_clean(
        &comparison(&mut visual, &shell),
        SAVED,
        EDITED,
        first_live.id,
    );
    change(&mut visual, &shell, |s, w, cx| {
        s.command(K::ExitDiff, w, cx)
    });
    assert_exited(&mut visual, &shell, first_live.id);
    change(&mut visual, &shell, |s, w, cx| {
        s.start_diff(baseline, w, cx)
    });
    assert_clean(
        &comparison(&mut visual, &shell),
        SAVED,
        EDITED,
        first_live.id,
    );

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
