mod workbench {
    use super::super::{
        BuildTrigger, ExportFormat, ExportOutcome, K, LatexExportOptions, Modal, PageRangeSpec,
        Project, ProjectConfig, Settings,
    };
    use crate::shell::tests::{Temp, WORKFLOW, project_window, welcome_window};
    use gpui::{VisualTestContext, px, size};
    use std::{fs, path::PathBuf, time::Duration};
    use typeditor_core::contracts::CompilerService;

    const DISK_MAIN: &str = "Saved main text";
    const EDITED_MAIN: &str = r#"
= Unsaved main heading

See @used.
#image("chart.svg")
#bibliography("refs.bib")
"#;
    const DISK_BIB: &str = "@article{used, title={Disk title}}";
    const EDITED_BIB: &str = r#"
@article{used,
  title = {Unsaved bibliography title},
  file = {local-only.pdf},
  owner = {private-owner},
}
@article{unused, title = {Uncited title}}
"#;
    const CHART: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="green"/></svg>"#;

    fn click(v: &mut VisualTestContext, selector: &'static str) {
        let bounds = v
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing export control {selector}"));
        v.simulate_click(bounds.center(), Default::default());
        v.run_until_parked();
    }

    #[test]
    fn latex_command_opens_source_options_and_switches_back_from_paged_formats() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| shell.update(cx, |s, cx| s.command(K::ExportLatex, w, cx)));
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            let e = &s.session.export;
            assert!(matches!(s.overlay.modal, Some(Modal::Export)));
            assert_eq!(e.path, temp.0.join("main.tex"));
            assert_eq!(
                e.latex,
                Some(LatexExportOptions {
                    full_document: true,
                    document_class: "article".into(),
                    bundle_slim_bib: false,
                    bundle_assets: false,
                    strip_private_bib_fields: true,
                })
            );
            assert_eq!(
                e.target,
                s.session.project.as_ref().map(|p| p.vfs.build_id())
            );
        });

        let options = |v: &mut VisualTestContext| {
            v.update(|_, cx| shell.read(cx).session.export.latex.clone().unwrap())
        };
        let defaults = LatexExportOptions::default();
        click(&mut v, "latex-check-LatexStripPrivate");
        assert_eq!(options(&mut v), defaults);
        click(&mut v, "latex-class-report");
        assert_eq!(options(&mut v).document_class, "report");
        click(&mut v, "latex-check-LatexFullDocument");
        assert_eq!(options(&mut v).full_document, !defaults.full_document);
        click(&mut v, "latex-check-LatexBundleBib");
        assert!(options(&mut v).bundle_slim_bib);
        click(&mut v, "latex-check-LatexStripPrivate");
        assert!(!options(&mut v).strip_private_bib_fields);
        click(&mut v, "latex-check-LatexBundleAssets");
        assert!(options(&mut v).bundle_assets);
        click(&mut v, "latex-check-LatexBundleBib");
        click(&mut v, "latex-check-LatexStripPrivate");
        let changed = options(&mut v);
        assert!(!changed.bundle_slim_bib && !changed.strip_private_bib_fields);

        for (format, suffix, range) in [
            (
                ExportFormat::Png { dpi: 144 },
                "png",
                PageRangeSpec::Current(1),
            ),
            (ExportFormat::Svg, "svg", PageRangeSpec::Current(1)),
            (
                ExportFormat::Pdf { pdf_standard: None },
                "pdf",
                PageRangeSpec::All,
            ),
        ] {
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    let e = &mut s.session.export;
                    e.change(format, 1);
                    assert!(e.latex.is_none());
                    assert_eq!(e.format, format);
                    assert_eq!(e.range, Some(range));
                    assert_eq!(e.path, temp.0.join("main").with_extension(suffix));
                    e.select_latex();
                    assert_eq!(e.path, temp.0.join("main.tex"));
                    assert_eq!(e.latex.as_ref(), Some(&LatexExportOptions::default()));
                    cx.notify();
                });
            });
        }
        app.quit();
    }

    #[test]
    fn cancelled_pdf_preflight_leaves_a_fresh_export_untouched() {
        let _lane = WORKFLOW.lock();
        let (temp, app, mut v, shell) = project_window("Working");
        let regular_output = temp.0.join("main.pdf");
        let cancelled_output = temp.0.join("cancelled.pdf");

        // Replace the modal before the cancelled preflight can hand off to the writer.
        let regular_serial = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.refresh_project(w, cx);
                let format = s.settings.pdf();
                s.start_export(format, PageRangeSpec::All, w, cx);
                s.session.export.path = cancelled_output.clone();
                s.submit_export(w, cx);
                let e = &mut s.session.export;
                assert!(e.checking);
                let cancelled_serial = e.serial;
                e.cancel();
                assert_eq!(
                    e.outcome,
                    Some(ExportOutcome::Cancelled { completed_files: 0 })
                );
                s.dismiss(w, cx);
                s.start_export(format, PageRangeSpec::All, w, cx);
                assert!(s.session.export.serial > cancelled_serial);
                s.session.export.serial
            })
        });
        v.run_until_parked();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(matches!(s.overlay.modal, Some(Modal::Export)));
                assert_eq!(s.overlay.notice, None);
                let e = &s.session.export;
                assert_eq!(e.serial, regular_serial);
                assert_eq!(e.path, regular_output);
                assert!(!e.busy());
                assert!(e.outcome.is_none());
                assert!(!cancelled_output.exists());
                assert!(!regular_output.exists());
                s.dismiss(w, cx);
            });
        });
        app.quit();
    }

    #[test]
    fn static_latex_exports_dirty_buffers_and_reconfirms_changed_overwrite_targets() {
        let _lane = WORKFLOW.lock();
        let temp = Temp::new();
        let main = temp.0.join("main.typ");
        let refs = temp.0.join("refs.bib");
        let chart = temp.0.join("chart.svg");
        fs::write(&main, DISK_MAIN).unwrap();
        fs::write(&refs, DISK_BIB).unwrap();
        fs::write(&chart, CHART).unwrap();

        let config = temp.0.join(".cache/test-config/settings.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            r#"{"compile_mode":"manual","auto_save":false,"reduce_motion":true,"lsp_enabled":false}"#,
        )
        .unwrap();
        let mut settings = Settings::load_from(config);
        assert!(!settings.should_compile(BuildTrigger::Initial));
        assert!(!settings.should_compile(BuildTrigger::Edit));
        assert!(!settings.auto_save && !settings.lsp_enabled && settings.reduce);
        settings.set_probe_state(false, true);
        let (project, doc) = Project::open(
            ProjectConfig::new(&temp.0, "main.typ"),
            vec![],
            settings.clone(),
        )
        .unwrap();
        assert!(project.compiler.latest().is_none());
        let (app, mut v, shell) = welcome_window(settings, size(px(1440.), px(900.)));
        v.update(|w, cx| shell.update(cx, |s, cx| s.install(project, doc, false, w, cx)));
        v.update(|w, cx| {
            shell.read(cx).editor().unwrap().update(cx, |editor, cx| {
                assert!(editor.insert_text(Some(0..DISK_MAIN.len()), EDITED_MAIN, w, cx));
            });
            shell.update(cx, |s, cx| s.navigate(refs.clone(), None, w, cx));
        });
        v.run_until_parked();
        v.update(|w, cx| {
            let s = shell.read(cx);
            assert_eq!(s.active().unwrap().path, refs);
            s.editor().unwrap().update(cx, |editor, cx| {
                assert!(editor.insert_text(Some(0..DISK_BIB.len()), EDITED_BIB, w, cx));
            });
        });
        v.run_until_parked();

        let output = Temp::new();
        let tex = output.0.join("paper.tex");
        let bib = output.0.join("paper-slim.bib");
        let asset = output.0.join("chart.svg");
        fs::write(&tex, "previous TeX").unwrap();
        fs::write(&bib, "previous bibliography").unwrap();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                for path in [&main, &refs] {
                    let tab = s.session.tabs.iter().find(|tab| &tab.path == path).unwrap();
                    assert!(tab.dirty(cx));
                    assert!(!tab.conflict);
                }
                s.command(K::ExportLatex, w, cx);
                let e = &mut s.session.export;
                e.path = tex.clone();
                e.invalidate();
                cx.notify();
            });
        });
        v.run_until_parked();
        click(&mut v, "latex-check-LatexBundleBib");
        click(&mut v, "latex-check-LatexBundleAssets");

        let submit = |v: &mut VisualTestContext, cancel_preflight: bool| {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.submit_export(w, cx);
                    assert!(s.session.export.checking, "{:?}", s.overlay.notice);
                    assert!(s.session.export.busy());
                    assert!(!s.session.export.waiting);
                    assert!(s.export_caption().is_some());
                    if cancel_preflight {
                        s.session.export.cancel();
                        cx.notify();
                    }
                });
            });
            // Drain preflight without advancing the virtual timer that polls completed jobs.
            while v.cx.background_executor.tick() {}
        };
        let assert_conflicts = |v: &mut VisualTestContext, expected: &[PathBuf]| {
            v.update(|_, cx| {
                let s = shell.read(cx);
                let e = &s.session.export;
                assert_eq!(e.conflicts, expected, "{:?}", s.overlay.notice);
                assert!(!e.busy());
                assert!(e.outcome.is_none());
            });
            assert_eq!(fs::read_to_string(&tex).unwrap(), "previous TeX");
            assert_eq!(fs::read_to_string(&bib).unwrap(), "previous bibliography");
        };

        submit(&mut v, false);
        assert_conflicts(&mut v, &[tex.clone(), bib.clone()]);
        assert!(!asset.exists());
        fs::write(&asset, "new asset conflict").unwrap();
        submit(&mut v, false);
        let expected = vec![tex.clone(), bib.clone(), asset.clone()];
        assert_conflicts(&mut v, &expected);
        assert_eq!(fs::read_to_string(&asset).unwrap(), "new asset conflict");

        submit(&mut v, true);
        v.update(|_, cx| {
            let e = &shell.read(cx).session.export;
            assert_eq!(
                e.outcome,
                Some(ExportOutcome::Cancelled { completed_files: 0 })
            );
            assert!(!e.busy());
            assert!(e.conflicts.is_empty());
        });
        assert_eq!(fs::read_to_string(&tex).unwrap(), "previous TeX");
        assert_eq!(fs::read_to_string(&bib).unwrap(), "previous bibliography");
        assert_eq!(fs::read_to_string(&asset).unwrap(), "new asset conflict");
        submit(&mut v, false);
        assert_conflicts(&mut v, &expected);

        // A dirty bibliography outside the compiler's dependency set has a
        // new editor revision even when the project build ID stays the same.
        let revised_title = "Revised unsaved bibliography title";
        let revised_bib = EDITED_BIB.replace("Unsaved bibliography title", revised_title);
        let build = v.update(|w, cx| {
            let s = shell.read(cx);
            let build = s.session.project.as_ref().unwrap().vfs.build_id();
            let tab = s.session.tabs.iter().find(|tab| tab.path == refs).unwrap();
            tab.view.clone().update(cx, |editor, cx| {
                assert!(editor.insert_text(Some(0..EDITED_BIB.len()), &revised_bib, w, cx));
            });
            build
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let p = shell.read(cx).session.project.as_ref().unwrap();
            assert_eq!(p.vfs.build_id(), build);
        });
        submit(&mut v, false);
        assert_conflicts(&mut v, &expected);
        assert_eq!(fs::read_to_string(&asset).unwrap(), "new asset conflict");

        submit(&mut v, false);
        let result = v.update(|_, cx| {
            let s = shell.read(cx);
            let e = &s.session.export;
            assert!(e.conflicts.is_empty());
            assert!(e.busy());
            e.running.as_ref().unwrap().handle.result.clone()
        });
        let mut ready = crossbeam_channel::Select::new();
        ready.recv(&result);
        ready
            .ready_timeout(Duration::from_secs(30))
            .expect("LaTeX worker did not finish");
        assert!(!result.is_empty(), "LaTeX worker disconnected");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let job = s.session.export.running.as_ref().unwrap();
                assert!(!job.handle.progress.is_empty());
                s.poll_export(w, cx);
                let e = &s.session.export;
                assert_eq!(
                    e.outcome,
                    Some(ExportOutcome::Completed { files: expected })
                );
                assert!(!e.busy());
                assert_eq!(s.export_caption(), Some(s.t(K::ExportComplete)));
                assert!(
                    s.session
                        .project
                        .as_ref()
                        .unwrap()
                        .compiler
                        .latest()
                        .is_none()
                );
            });
        });

        let latex = fs::read_to_string(tex).unwrap();
        for fragment in [
            r"\documentclass{article}",
            "Unsaved main heading",
            r"\cite{used}",
            r"\bibliography{paper-slim}",
            "chart.svg",
        ] {
            assert!(latex.contains(fragment), "missing {fragment:?} in {latex}");
        }
        assert!(!latex.contains(DISK_MAIN), "{latex}");
        let slim = fs::read_to_string(bib).unwrap();
        assert!(
            slim.contains("@article{used,") && slim.contains(revised_title),
            "{slim}"
        );
        for excluded in [
            "Disk title",
            "Unsaved bibliography title",
            "local-only.pdf",
            "private-owner",
            "@article{unused,",
            "Uncited title",
        ] {
            assert!(
                !slim.contains(excluded),
                "unexpected {excluded:?} in {slim}"
            );
        }
        assert_eq!(fs::read(asset).unwrap(), CHART.as_bytes());
        assert_eq!(fs::read_to_string(main).unwrap(), DISK_MAIN);
        assert_eq!(fs::read_to_string(refs).unwrap(), DISK_BIB);
        app.quit();
    }
}
