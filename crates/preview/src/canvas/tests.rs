use super::*;
use crate::contracts::{BgraBuffer, RasterKey, RenderDemand, TileRect};
use std::time::Duration;
use typeditor_core::contracts::{OutlineEntry, OutlineKind, PageIndex, PageMeta, PagedDocument};
use typst_layout::Page;
use typst_library::{
    foundations::{Content, Smart},
    layout::{Abs, Frame, Size},
    visualize::Color,
};

pub(super) mod compile_status {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use typeditor_core::contracts::{CursorQuery, DiagnosticItem, ServiceError};

    #[derive(Default)]
    struct TestIde {
        click: Option<(BuildId, u64, SourceLocation)>,
        calls: AtomicUsize,
    }
    impl IdeService for TestIde {
        fn jump_from_click(&self, query: ClickQuery) -> Result<JumpTarget, ServiceError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.click
                .as_ref()
                .filter(|(id, sequence, _)| (*id, *sequence) == (query.build_id, query.sequence))
                .map(|(_, _, location)| location.clone().into())
                .ok_or(ServiceError::NotReady)
        }
        fn jump_from_cursor(&self, _: CursorQuery) -> Result<Vec<PagePosition>, ServiceError> {
            Err(ServiceError::NotReady)
        }
    }

    pub(in crate::canvas) fn pending() -> (TestAppContext, VisualTestContext, Entity<PreviewCanvas>)
    {
        pending_at(600.)
    }

    fn pending_at(width: f32) -> (TestAppContext, VisualTestContext, Entity<PreviewCanvas>) {
        let mut app = TestAppContext::single();
        app.update(gpui_component::init);
        let mut canvas = None;
        let window = app.open_window(size(px(width), px(480.)), |window, cx| {
            let view = cx.new(|cx| {
                let mut view = PreviewCanvas::new(
                    RenderEngine::try_default().unwrap(),
                    Arc::new(TestIde::default()),
                    Instant::now() - Duration::from_secs(1),
                    cx,
                );
                view.expect_build(BuildId::new(4, 1), false);
                view.builds.pending_since = Some(0);
                view
            });
            canvas = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let mut visual = VisualTestContext::from_window(*window, &app);
        visual.run_until_parked();
        assert!(frame(&mut visual) > 0);
        #[cfg(debug_assertions)]
        {
            assert_eq!(
                visual.debug_bounds("preview-toolbar").unwrap().size.height,
                px(40.)
            );
            if width >= 354. {
                assert_eq!(
                    visual.debug_bounds("preview-next").unwrap().size,
                    size(px(24.), px(24.))
                );
            }
        }
        (app, visual, canvas.unwrap())
    }

    #[cfg(debug_assertions)]
    #[test]
    fn compact_toolbar_keeps_primary_actions_without_duplicate_menus() {
        for width in [
            224., 249., 250., 316., 320., 352., 353., 354., 400., 405., 406., 450., 600.,
        ] {
            let (_app, mut visual, canvas) = pending_at(width);
            let export = visual.debug_bounds("preview-export").unwrap();
            let sync = visual.debug_bounds("preview-sync").unwrap();
            let paper = visual.debug_bounds("preview-dark").unwrap();
            let zoom = visual.debug_bounds("preview-zoom").unwrap();
            assert_eq!(zoom.size.width, px(52.));
            assert_eq!(export.right(), px(width - 8.));
            assert_eq!(export.top(), px(8.));
            assert!(zoom.right() <= sync.left() && sync.right() <= paper.left());
            assert!(
                paper.right() <= export.left() && export.right() <= px(width),
                "{width}: {export:?}"
            );
            assert_eq!(
                visual.debug_bounds("preview-thumbnails").is_some(),
                width >= 250.
            );
            assert_eq!(visual.debug_bounds("preview-next").is_some(), width >= 354.);
            for id in ["preview-fit-width", "preview-fit-page"] {
                assert_eq!(visual.debug_bounds(id).is_some(), width >= 406.);
            }
            assert!(visual.debug_bounds("preview-more").is_none());
            assert!(visual.debug_bounds("preview-export-format").is_none());
            if (320.0..=400.0).contains(&width) {
                for open in [true, false] {
                    let toggle = visual.debug_bounds("preview-thumbnails").unwrap();
                    visual.simulate_click(toggle.center(), Default::default());
                    frame(&mut visual);
                    visual.update(|_, cx| assert_eq!(canvas.read(cx).thumbnails(), open));
                }
            }
        }
    }

    pub(in crate::canvas) fn frame(visual: &mut VisualTestContext) -> usize {
        let callbacks = visual.update(|window, cx| window.simulate_next_frame(cx));
        visual.run_until_parked();
        callbacks
    }

    fn idle(visual: &mut VisualTestContext, canvas: &Entity<PreviewCanvas>) {
        // Let the last request made before suspension run once.
        visual.run_until_parked();
        frame(visual);
        visual.update(|_, cx| {
            let view = canvas.read(cx);
            assert!(!view.session.redraw && view.session.wake.is_none());
            assert_eq!(view.compile.progress_at(&view.builds), None);
        });
        for _ in 0..240 {
            assert_eq!(frame(visual), 0);
        }
    }

    #[test]
    fn clearing_publication_resets_the_session_and_invalidates_work() {
        let (mut app, _visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| {
            let snapshot = snapshot();
            view.queue(snapshot.clone());
            let book = Book::new(snapshot);
            let area = Viewport {
                width: 400.,
                height: 300.,
                ..Default::default()
            };
            let anchor = book.layout.anchor(area, 35., 45.).unwrap();
            view.session.prepared = Some(Book::new(book.snapshot.clone()));
            view.session.restore = Some((view.nav.epoch, anchor, [3; 32]));
            view.session.last_demand = Some((view.nav.epoch, true));
            view.session.redraw = true;
            view.waiting();
            view.set_compile_deferred(true, cx);
            view.session.wake = Some((
                u64::MAX,
                cx.spawn(async |_, _| std::future::pending::<()>().await),
            ));
            view.nav.replace(book.layout.clone(), None, None);
            view.book = Some(book);
            view.set_thumbnails(true);
            view.command(PreviewCommand::SetPaper(PaperColorMode::DarkPaper));
            assert_eq!(view.current_page(), Some(1));
            let prepare_id = view.prepare_id;
            let query_id = view.query_id;

            view.publish(None);

            assert!(view.session.queued.is_none());
            assert!(view.session.prepared.is_none());
            assert!(view.session.restore.is_none());
            assert!(view.session.last_demand.is_none());
            assert!(view.session.notice.is_none());
            assert!(view.session.wake.is_none());
            assert!(!view.session.redraw);
            assert_eq!(view.prepare_id, prepare_id.wrapping_add(1));
            assert_eq!(view.query_id, query_id.wrapping_add(1));
            assert_eq!(view.displayed_build(), None);
            assert_eq!(view.builds.wanted, None);
            assert_eq!(view.builds.success, None);
            assert_eq!(view.current_page(), None);
            assert!(!view.thumbnails());
            assert_eq!(view.paper(), PaperColorMode::DarkPaper);
            assert!(view.compile.deferred);
        });
    }

    #[test]
    fn motion_strip_resizes_hit_geometry_and_stops_on_the_terminal_frame() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| view.set_compile_deferred(true, cx));
        idle(&mut visual, &canvas);
        for open in [true, false] {
            canvas.update(&mut app, |view, cx| {
                view.set_thumbnails(open);
                cx.notify();
            });
            visual.run_until_parked();
            app.executor().advance_clock(Duration::from_millis(16));
            assert!(frame(&mut visual) > 0);
            visual.update(|_, cx| {
                let view = canvas.read(cx);
                let w = view.strip.width();
                assert!(w > 0. && w < thumbnails::WIDTH as f32, "{w}");
                assert!((f32::from(view.area.strip.size.width) - w).abs() <= 0.5);
                assert_eq!(view.area.paper.left(), view.area.strip.right() + px(6.));
                assert_eq!(view.strip.hit(1., 3).is_some(), open);
                assert!(!view.strip.rows(3, 320., false).is_empty());
            });
            for _ in 0..if open { 5 } else { 4 } {
                app.executor().advance_clock(Duration::from_millis(30));
                assert!(frame(&mut visual) > 0);
            }
            assert_eq!(frame(&mut visual), 0);
            app.read(|cx| {
                assert_eq!(
                    canvas.read(cx).strip.width(),
                    if open { thumbnails::WIDTH as f32 } else { 0. }
                )
            });
        }
        for open in [true, false] {
            canvas.update(&mut app, |view, cx| {
                view.nav.reduced = open;
                cx.set_reduce_motion(!open);
                view.set_thumbnails(open);
                cx.notify();
            });
            visual.run_until_parked();
            app.read(|cx| {
                assert_eq!(
                    canvas.read(cx).strip.width(),
                    if open { thumbnails::WIDTH as f32 } else { 0. }
                )
            });
            assert_eq!(frame(&mut visual), 0);
        }
    }

    #[test]
    fn motion_strip_reverses_from_its_current_width_and_stops_scheduling() {
        use typeditor_theme::contracts::MAX_WALL_DEADLINE_MS;

        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| view.set_compile_deferred(true, cx));
        idle(&mut visual, &canvas);

        canvas.update(&mut app, |view, cx| {
            view.set_thumbnails(true);
            cx.notify();
        });
        visual.run_until_parked();
        app.executor().advance_clock(Duration::from_millis(32));
        assert!(frame(&mut visual) > 0);
        let opening_width = app.read(|cx| canvas.read(cx).strip.width());
        assert!(opening_width > 0. && opening_width < thumbnails::WIDTH as f32);

        canvas.update(&mut app, |view, cx| {
            view.set_thumbnails(false);
            cx.notify();
        });
        visual.run_until_parked();
        app.read(|cx| assert_eq!(canvas.read(cx).strip.width(), opening_width));

        app.executor().advance_clock(Duration::from_millis(16));
        assert!(frame(&mut visual) > 0);
        let closing_width = app.read(|cx| canvas.read(cx).strip.width());
        assert!(closing_width > 0. && closing_width < opening_width);

        app.executor()
            .advance_clock(Duration::from_millis(MAX_WALL_DEADLINE_MS as u64));
        assert!(frame(&mut visual) > 0);
        app.read(|cx| assert_eq!(canvas.read(cx).strip.width(), 0.));
        assert_eq!(frame(&mut visual), 0);
    }

    #[test]
    fn paused_progress_stops_and_only_explicit_retry_emits() {
        let (mut app, mut visual, canvas) = pending();
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        canvas.update(&mut app, |view, cx| {
            view.set_compile_paused(true, Some(3_328_599_654), cx);
            assert_eq!(view.compile.pause.unwrap().gib_tenths, Some(31));
        });
        idle(&mut visual, &canvas);
        assert!(events.try_recv().is_err());
        #[cfg(debug_assertions)]
        {
            let button = visual.debug_bounds("preview-retry").unwrap();
            visual.simulate_click(button.center(), Default::default());
            visual.run_until_parked();
            assert_eq!(events.try_recv().unwrap(), CanvasEvent::RetryCompile);
            assert!(events.try_recv().is_err());
        }
    }

    #[test]
    fn deferred_stays_idle_through_pressure_recovery_and_resumes_on_admission() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| {
            view.set_compile_deferred(true, cx);
            view.set_compile_paused(true, None, cx);
            view.set_compile_paused(false, None, cx);
        });
        idle(&mut visual, &canvas);
        #[cfg(debug_assertions)]
        assert!(visual.debug_bounds("preview-retry").is_some());
        canvas.update(&mut app, |view, cx| view.set_compile_deferred(false, cx));
        visual.run_until_parked();
        assert!(frame(&mut visual) > 0);
        assert!(frame(&mut visual) > 0);
        visual.update(|w, cx| canvas.update(cx, |view, cx| view.close(w, cx)));
        idle(&mut visual, &canvas);
    }

    #[test]
    fn closing_many_residents_releases_atlas_in_batches_without_frame_polling() {
        let (app, mut visual, canvas) = pending();
        let count = images::RETIRE_BATCH + 1;
        let sizes = (0..count)
            .map(|i| (40. + i as f64, 20.))
            .collect::<Vec<_>>();
        let snap = sized_snapshot(&sizes);
        let visible = LayoutIndex::new(snap.pages.clone()).visible_pages_at(
            Viewport {
                zoom: 1.,
                width: 600.,
                height: 4000.,
                ..Default::default()
            },
            1.,
        );
        assert_eq!(visible.len(), count);
        visual.update(|window, cx| {
            canvas.update(cx, |view, cx| {
                let engine = &mut view.engine;
                engine.publish(Some(snap.clone()));
                engine.demand_native(
                    RenderDemand {
                        build_id: snap.id,
                        view_epoch: ViewEpoch(1),
                        visible,
                        target_page: None,
                        bucket: 0,
                        velocity: 0.,
                        paper: PaperColorMode::Standard,
                    },
                    &[],
                    1.,
                );
                let start = Instant::now();
                while engine.pending() {
                    engine.pump();
                    view.images.begin();
                    view.images.promote(engine, snap.id, ViewEpoch(1));
                    assert!(start.elapsed() < Duration::from_secs(10));
                    std::thread::yield_now();
                }
                assert_eq!(engine.stats().raster_count as usize, count);
                view.close(window, cx);
                assert_eq!(view.stats().resident_cpu, 0);
                assert!(view.stats().retiring > 0);
                assert!(view.images.retiring().is_empty());
            });
        });
        idle(&mut visual, &canvas);
        app.executor().advance_clock(Duration::from_millis(10));
        visual.run_until_parked();
        visual.update(|_, cx| assert_eq!(canvas.read(cx).images.retiring().len(), count));
        assert_eq!(frame(&mut visual), 0);
    }

    fn with_source(snapshot: &mut Arc<PreviewSnapshot>) -> SourceLocation {
        let location = SourceLocation {
            file_id: typst::syntax::Source::detached("test").id(),
            path: "example.typ".into(),
            byte_offset: 1,
            line: 0,
            col: 1,
        };
        Arc::get_mut(snapshot).unwrap().source_map = Arc::new(
            [(
                location.file_id,
                typeditor_core::contracts::SourceVersion {
                    path: location.path.clone(),
                    rev: typeditor_core::contracts::FileRev(1),
                },
            )]
            .into_iter()
            .collect(),
        );
        location
    }

    fn visible_page_center(view: &PreviewCanvas) -> gpui::Point<gpui::Pixels> {
        let origin = view.area.paper.origin;
        let page = view
            .nav
            .layout
            .device_page(
                0,
                view.nav.view,
                view.nav.scale,
                (f64::from(origin.x), f64::from(origin.y)),
            )
            .unwrap();
        let visible = page.intersection(view.nav.view, view.nav.scale).unwrap();
        let x = f64::from(visible.x) + f64::from(visible.width) / 2.;
        let y = f64::from(visible.y) + f64::from(visible.height) / 2.;
        assert!(view.images.page_draw(1).unwrap().visual_at(x, y).is_some());
        let point = origin
            + gpui::point(
                px(((page.x + x) / view.nav.scale) as f32),
                px(((page.y + y) / view.nav.scale) as f32),
            );
        assert!(view.area.paper.contains(&point));
        point
    }

    #[test]
    fn reverse_click_waits_for_replacement_pixels_on_a_changed_page() {
        let (mut app, mut visual, canvas) = pending();
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        canvas.update(&mut app, |v, cx| {
            v.publish(Some(snapshot()));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.shown_pixel(1) == Some([225, 100, 25, 255])
        });
        let next = BuildId::new(4, 2);
        let hold = canvas.update(&mut app, |v, cx| {
            let hold = v.engine.park_rasters();
            let mut second = colored_snapshot(&[(40., 20.)], 2, 71);
            Arc::get_mut(&mut second).unwrap().id = next;
            v.ide = Arc::new(TestIde {
                click: Some((next, 2, with_source(&mut second))),
                ..Default::default()
            });
            v.publish(Some(second));
            cx.notify();
            hold
        });
        wait_for(&mut visual, &canvas, |v| {
            v.displayed_build() == Some(next) && v.stats().active_workers > 0
        });
        let point = app.read(|cx| {
            let v = canvas.read(cx);
            assert!(v.images.page_draw(1).unwrap().inherited);
            assert_eq!(v.images.shown_pixel(1), Some([225, 100, 25, 255]));
            visible_page_center(v)
        });
        visual.simulate_click(point, Default::default());
        visual.run_until_parked();
        assert!(
            events.try_recv().is_err(),
            "old pixels must not navigate build 2"
        );
        drop(hold);
        wait_for(&mut visual, &canvas, |v| {
            v.images.shown_pixel(1) == Some([225, 100, 71, 255])
        });
        visual.simulate_click(point, Default::default());
        visual.run_until_parked();
        assert!(matches!(events.try_recv(), Ok(CanvasEvent::Source {
            build_id, sequence: 2, ..
        }) if build_id == next));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn same_generation_refresh_replaces_pixels_and_retains_them_through_failure() {
        let (mut app, mut visual, canvas) = pending();
        let first = snapshot();
        let second = colored_snapshot(&[(40., 20.)], 2, 71);
        let mut recovery = colored_snapshot(&[(40., 20.)], 4, 153);
        let location = with_source(&mut recovery);
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        for (sequence, snap, red) in [
            (1, &first, 25),
            (2, &second, 71),
            (3, &second, 71),
            (4, &recovery, 153),
        ] {
            let failed = sequence == 3;
            let publication = BuildPublication {
                sequence,
                request_ticket: 0,
                id: snap.id,
                last_success: Some(snap.clone()),
                outcome: if failed {
                    CompileOutcome::Failure
                } else {
                    CompileOutcome::Success
                },
                source_map: Arc::default(),
                diagnostics: Arc::default(),
                compile_ms: 0.,
            };
            canvas.update(&mut app, |view, cx| {
                assert!(view.publish_build(&publication));
                assert!(!view.publish_build(&publication));
                view.publish(Some(first.clone()));
                cx.notify();
            });
            let start = Instant::now();
            loop {
                visual.run_until_parked();
                frame(&mut visual);
                if app.read(|cx| {
                    canvas
                        .read(cx)
                        .images
                        .matches(1, snap.id, Some(snap.sequence))
                }) {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "render timeout at {sequence}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            app.read(|cx| {
                let view = canvas.read(cx);
                assert_eq!(view.builds.sequence, Some(sequence));
                assert_eq!(view.builds.failure.is_some(), failed);
                assert_eq!(view.images.shown_pixel(1), Some([225, 100, red, 255]));
                assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, snap));
            });
            #[cfg(debug_assertions)]
            assert!(visual.debug_bounds("preview-failure").is_none());
            #[cfg(debug_assertions)]
            assert!(visual.debug_bounds("preview-last-success").is_none());
        }
        // Click a quarter across the actual paper, independent of SSAA texture size.
        let (before_click, point) = canvas.update(&mut app, |view, _| {
            view.ide = Arc::new(TestIde {
                click: Some((recovery.id, recovery.sequence, location.clone())),
                ..Default::default()
            });
            let drawn = view.images.page_draw(1).unwrap();
            assert!(drawn.keys[0].tile_rect.width > drawn.full.width);
            let origin = view.area.paper.origin;
            let page = view
                .nav
                .layout
                .device_page(
                    0,
                    view.nav.view,
                    view.nav.scale,
                    (f64::from(origin.x), f64::from(origin.y)),
                )
                .unwrap();
            let pos = origin
                + gpui::point(
                    px(((page.x + f64::from(page.full.width) / 4.) / view.nav.scale) as f32),
                    px(((page.y + f64::from(page.full.height) / 2.) / view.nav.scale) as f32),
                );
            ((view.nav.view, view.nav.epoch), pos)
        });
        visual.simulate_click(point, Default::default());
        visual.run_until_parked();
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(view.beacon_active());
            assert_eq!((view.nav.view, view.nav.epoch), before_click);
            let mark = view.nav.beacon.unwrap();
            assert_eq!((mark.page_1based, mark.x_pt, mark.y_pt), (1, 10., 10.));
        });
        let CanvasEvent::Source {
            build_id,
            sequence,
            intent: AppIntent::JumpToSource(loc),
            ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected reverse jump to the recovered snapshot");
        };
        assert_eq!(
            (build_id, sequence, loc),
            (recovery.id, recovery.sequence, location)
        );
        let hold = canvas.update(&mut app, |view, cx| {
            let hold = view.engine.park_rasters();
            view.nav.reduced = true;
            view.expect_build(BuildId::new(4, 2), true);
            view.command(PreviewCommand::Zoom(2.));
            cx.notify();
            hold
        });
        frame(&mut visual);
        canvas.update(&mut app, |view, cx| {
            assert!(view.images.page_draw(1).unwrap().inherited);
            assert!(!view.builds.current(recovery.id));
            view.click(
                PagePosition {
                    page_1based: 1,
                    x_pt: 12.,
                    y_pt: 8.,
                },
                cx,
            );
            // Simulate an intervening viewport update before dispatch.
            view.nav.invalidate();
        });
        wait_for(&mut visual, &canvas, |view| {
            view.nav.beacon.is_some_and(|b| {
                view.images.page_draw(1).unwrap().inherited
                    && view.nav.next_wake(b.started_at_ms) == Some(b.started_at_ms + 950)
            })
        });
        assert!(
            matches!(events.try_recv(), Ok(CanvasEvent::Source { build_id, sequence, .. })
            if (build_id, sequence) == (recovery.id, recovery.sequence))
        );
        drop(hold);
    }

    #[test]
    fn explicit_beacons_paint_on_current_pending_and_failed_pages_while_follow_stays_quiet() {
        let (mut app, mut visual, canvas) = pending();
        let doc = sized_snapshot(&[(595., 842.); 2]);
        canvas.update(&mut app, |view, cx| {
            view.command(PreviewCommand::Beacon(mark(1)));
            assert!(!view.beacon_active());
            assert!(matches!(
                view.session.notice,
                Some((TextKey::WaitingForLayout, _))
            ));
            view.publish(Some(doc.clone()));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1).is_some()
        });
        let page = PagePosition {
            page_1based: 2,
            x_pt: 0.,
            y_pt: 0.,
        };
        let target = BeaconTarget {
            width_pt: 0.,
            height_pt: 0.,
            ..mark(2)
        };
        canvas.update(&mut app, |view, cx| {
            view.nav.reduced = true;
            view.command(PreviewCommand::Jump(page));
            assert!(view.beacon_active());
            cx.notify();
        });
        visual.run_until_parked();
        let id = BuildId::new(4, 2);
        for state in ["current", "pending", "failed"] {
            canvas.update(&mut app, |view, cx| {
                if state == "pending" {
                    view.expect_build(id, true);
                } else if state == "failed" {
                    assert!(view.publish_build(&BuildPublication {
                        sequence: 2,
                        request_ticket: 0,
                        id,
                        last_success: Some(doc.clone()),
                        outcome: CompileOutcome::Failure,
                        source_map: Arc::default(),
                        diagnostics: Arc::default(),
                        compile_ms: 0.,
                    }));
                }
                if state != "current" {
                    view.command(PreviewCommand::Jump(position(1)));
                    assert!(!view.beacon_active());
                }
                let before = view.nav.epoch;
                view.follow(doc.id, Some(mark(1)));
                assert!(!view.beacon_active());
                assert_eq!(view.nav.epoch == before, state != "current");
                assert_eq!(view.nav.target, Some(1));
                view.command(PreviewCommand::Beacon(target));
                assert!(view.beacon_active());
                assert_eq!(view.nav.target, Some(2));
                cx.notify();
            });
            // Only the first paint of a matched raster schedules the static hold.
            wait_for(&mut visual, &canvas, |view| {
                view.nav.beacon.is_some_and(|mark| {
                    view.nav.next_wake(mark.started_at_ms) == Some(mark.started_at_ms + 950)
                        && view.images.matches(2, doc.id, Some(doc.sequence))
                })
            });
        }
    }

    pub(in crate::canvas) fn overlay_banner(
        title: &'static str,
        compiling: bool,
    ) -> DiffOverlayBanner {
        DiffOverlayBanner {
            title: title.into(),
            added_label: "+2".into(),
            deleted_label: "-1".into(),
            export_pdf_label: "Export Diff PDF".into(),
            exit_label: "Exit Diff".into(),
            compiling,
        }
    }

    fn success(snapshot: &Arc<PreviewSnapshot>) -> BuildPublication {
        BuildPublication {
            sequence: snapshot.sequence,
            request_ticket: 0,
            id: snapshot.id,
            last_success: Some(snapshot.clone()),
            outcome: CompileOutcome::Success,
            source_map: snapshot.source_map.clone(),
            diagnostics: Arc::default(),
            compile_ms: 0.,
        }
    }

    #[test]
    fn overlay_keeps_live_publications_monotonic_and_restores_latest_success() {
        let (mut app, mut visual, canvas) = pending();
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        let pages = [(40., 400.), (40., 401.)];
        let live = sized_snapshot(&pages);
        let latest = colored_snapshot(&pages, 5, 71);
        let diff = colored_snapshot(&[(40., 400.)], 1, 153);
        let replacement = colored_snapshot(&[(40., 400.)], 1, 201);
        let mut stale_success = colored_snapshot(&[(40., 20.)], 4, 101);
        Arc::get_mut(&mut stale_success).unwrap().id = BuildId::new(4, 2);
        let failed = BuildId::new(4, 3);
        let banner = overlay_banner("Diff", false);
        let busy = overlay_banner("Updating diff", true);

        canvas.update(&mut app, |view, cx| {
            assert!(view.publish_build(&success(&live)));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 25, 255])
        });
        let published = |view: &PreviewCanvas| {
            let builds = &view.builds;
            (
                builds.wanted,
                builds.sequence,
                builds.success,
                builds.success_sequence,
                builds.pending_since,
                builds
                    .failure
                    .as_ref()
                    .map(|f| (f.count, f.message.clone())),
            )
        };
        let live_viewport = canvas.update(&mut app, |view, cx| {
            view.nav.reduced = true;
            view.command(PreviewCommand::SetSync(SyncLockState::Following));
            view.command(PreviewCommand::Zoom(1.25));
            view.command(PreviewCommand::Jump(position(2)));
            let viewport = view.viewport();
            assert_eq!(view.current_page(), Some(2));
            view.expect_build(live.id, false);
            let before = published(view);
            assert!(before.4.is_some());
            view.enter_overlay(diff.clone(), banner.clone(), cx);
            assert!(view.is_overlay_active());
            assert!(Arc::ptr_eq(&view.overlay_snapshot().unwrap(), &diff));
            assert_eq!(published(view), before);
            viewport
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 153, 255])
        });
        let failure = BuildPublication {
            id: failed,
            sequence: 6,
            outcome: CompileOutcome::Failure,
            diagnostics: Arc::from([DiagnosticItem {
                file_path: None,
                severity: Severity::Error,
                line: None,
                col: None,
                byte_range: None,
                message: "Live compile failed".into(),
                hints: Vec::new(),
            }]),
            ..success(&stale_success)
        };
        let after_failure = (
            Some(failed),
            Some(6),
            Some(latest.id),
            Some(5),
            None,
            Some((1, Some(gpui::SharedString::from("Live compile failed")))),
        );
        canvas.update(&mut app, |view, cx| {
            let before = published(view);
            let epoch = view.view_epoch();
            view.update_overlay_banner(busy.clone(), cx);
            assert_eq!(&view.overlay.as_ref().unwrap().banner, &busy);
            assert!(Arc::ptr_eq(&view.overlay_snapshot().unwrap(), &diff));
            assert_eq!(view.view_epoch(), epoch);
            assert_eq!(published(view), before);

            assert!(view.publish_build(&success(&latest)));
            assert!(!view.publish_build(&success(&latest)));
            assert!(!view.publish_build(&success(&live)));
            assert!(view.publish_build(&failure));
            assert!(!view.publish_build(&failure));
            assert_eq!(published(view), after_failure);
            cx.notify();
        });
        frame(&mut visual);
        canvas.update(&mut app, |view, cx| {
            assert_eq!(view.images.shown_pixel(1), Some([225, 100, 153, 255]));
            assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, &diff));
            view.command(PreviewCommand::Zoom(2.));
            view.command(PreviewCommand::Jump(position(1)));
            assert_ne!(view.viewport().zoom, live_viewport.zoom);
            let before = published(view);
            view.enter_overlay(replacement.clone(), banner.clone(), cx);
            assert_eq!(&view.overlay.as_ref().unwrap().banner, &banner);
            assert_eq!(published(view), before);
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 201, 255])
        });
        canvas.update(&mut app, |view, cx| {
            let before = published(view);
            view.exit_overlay(cx);
            assert_eq!(published(view), before);
            assert!(!view.is_overlay_active());
            assert!(view.overlay_snapshot().is_none());
            view.exit_overlay(cx);
        });
        wait_for(&mut visual, &canvas, |view| {
            view.current_page() == Some(2)
                && view.images.shown_pixel(2) == Some([225, 100, 71, 255])
                && view.session.restore.is_none()
        });
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, &latest));
            assert_eq!(published(view), after_failure);
            assert_eq!(view.sync(), SyncLockState::Following);
            assert_eq!(view.viewport().zoom, live_viewport.zoom);
            assert!((view.viewport().scroll_y - live_viewport.scroll_y).abs() < 0.5);
        });
        assert_eq!(events.try_recv().unwrap(), CanvasEvent::OverlayExited);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn overlay_restores_a_live_publication_before_the_first_layout() {
        for preparing in [false, true] {
            overlay_during_live_preparation(preparing);
        }
    }

    fn overlay_during_live_preparation(preparing: bool) {
        let (mut app, mut visual, canvas) = pending();
        let live = snapshot();
        canvas.update(&mut app, |view, cx| {
            assert!(view.publish_build(&success(&live)));
            assert!(view.book.is_none());
            assert!(Arc::ptr_eq(view.session.queued.as_ref().unwrap(), &live));
            if preparing {
                view.prepare(cx);
                assert!(view.session.queued.is_none());
                assert!(Arc::ptr_eq(view.session.loading.as_ref().unwrap(), &live));
            }
            view.enter_overlay(
                colored_snapshot(&[(40., 20.)], 1, 153),
                overlay_banner("Diff", false),
                cx,
            );
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 153, 255])
        });
        canvas.update(&mut app, |view, cx| view.exit_overlay(cx));
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 25, 255])
        });
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, &live));
            assert!(view.builds.current(live.id));
        });
    }

    #[test]
    fn overlay_navigates_without_live_pages_and_exits_to_the_pending_build() {
        let (mut app, mut visual, canvas) = pending();
        let diff = sized_snapshot(&[(595., 842.); 2]);
        canvas.update(&mut app, |view, cx| {
            assert!(view.builds.success.is_none());
            view.nav.reduced = true;
            view.enter_overlay(diff.clone(), overlay_banner("Diff", false), cx);
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.page_draw(1).is_some()
        });
        canvas.update(&mut app, |view, cx| {
            view.command(PreviewCommand::Jump(position(2)));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |view| {
            view.current_page() == Some(2) && view.images.page_draw(2).is_some()
        });
        canvas.update(&mut app, |view, cx| view.exit_overlay(cx));
        frame(&mut visual);
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(!view.is_overlay_active());
            assert!(view.book.is_none());
            assert!(view.images.page_draw(2).is_none());
            assert_eq!(view.total_pages(), 0);
            assert_eq!(view.builds.wanted, Some(diff.id));
            assert_eq!(view.builds.pending_since, Some(0));
            assert_eq!(view.builds.sequence, None);
            assert_eq!(view.builds.success, None);
        });
    }

    #[test]
    fn overlay_suppresses_source_sync_even_with_matching_live_build_and_sequence() {
        let (mut app, mut visual, canvas) = pending();
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        let mut live = sized_snapshot(&[(40., 160.)]);
        let mut diff = colored_snapshot(&[(40., 160.)], 1, 153);
        let location = with_source(&mut live);
        assert_eq!(location, with_source(&mut diff));
        assert_eq!((live.id, live.sequence), (diff.id, diff.sequence));
        let ide = Arc::new(TestIde {
            click: Some((live.id, live.sequence, location.clone())),
            ..Default::default()
        });
        canvas.update(&mut app, |view, cx| {
            view.ide = ide.clone();
            view.nav.reduced = true;
            view.command(PreviewCommand::SetSync(SyncLockState::Following));
            assert!(view.publish_build(&success(&live)));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.matches(1, live.id, Some(live.sequence))
        });
        canvas.update(&mut app, |view, cx| {
            view.enter_overlay(diff.clone(), overlay_banner("Diff", false), cx);
        });
        let target = BeaconTarget {
            x_pt: 10.,
            y_pt: 80.,
            ..mark(1)
        };
        wait_for(&mut visual, &canvas, |view| {
            view.images.matches(1, diff.id, Some(diff.sequence))
                && view.images.shown_pixel(1) == Some([225, 100, 153, 255])
        });
        let point = canvas.update(&mut app, |view, _| {
            let before = (view.viewport(), view.view_epoch());
            view.follow(live.id, Some(target));
            // Even a matching live layout becoming available cannot replay
            // a follow that arrived while the synthetic page was visible.
            view.nav
                .apply_pending(&view.builds, Some(live.id), view.now());
            assert!(!view.beacon_active());
            view.command(PreviewCommand::Beacon(target));
            assert!(!view.beacon_active());
            assert_eq!((view.viewport(), view.view_epoch()), before);
            visible_page_center(view)
        });
        visual.simulate_click(point, Default::default());
        visual.run_until_parked();
        assert_eq!(ide.calls.load(Ordering::Relaxed), 0);
        assert!(events.try_recv().is_err());

        canvas.update(&mut app, |view, cx| {
            view.exit_overlay(cx);
            assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, &live));
            assert_eq!(view.sync(), SyncLockState::Following);
            let epoch = view.view_epoch();
            view.follow(live.id, Some(target));
            assert_ne!(view.view_epoch(), epoch);
            assert!(view.viewport().scroll_y > 0.);
            assert_eq!(view.nav.target, Some(1));
            assert!(!view.beacon_active());
            view.command(PreviewCommand::Beacon(target));
            assert!(view.beacon_active());
            cx.notify();
        });
        assert_eq!(events.try_recv().unwrap(), CanvasEvent::OverlayExited);
        wait_for(&mut visual, &canvas, |view| {
            view.images.matches(1, live.id, Some(live.sequence))
                && view.images.shown_pixel(1) == Some([225, 100, 25, 255])
        });
        let point = app.read(|cx| visible_page_center(canvas.read(cx)));
        visual.simulate_click(point, Default::default());
        visual.run_until_parked();
        assert_eq!(ide.calls.load(Ordering::Relaxed), 1);
        let CanvasEvent::Source {
            build_id,
            sequence,
            intent: AppIntent::JumpToSource(actual),
            ..
        } = events.try_recv().unwrap()
        else {
            panic!("expected reverse jump to the restored live snapshot");
        };
        assert_eq!(
            (build_id, sequence, actual),
            (live.id, live.sequence, location)
        );
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn overlay_epoch_switch_discards_saved_live_from_the_previous_project() {
        let (mut app, mut visual, canvas) = pending();
        let live = snapshot();
        let old_live = Arc::downgrade(&live);
        let diff = colored_snapshot(&[(40., 20.)], 1, 153);
        let next = BuildId::new(5, 1);
        canvas.update(&mut app, |view, cx| {
            assert!(view.publish_build(&success(&live)));
            view.enter_overlay(diff.clone(), overlay_banner("Diff", false), cx);
        });
        drop(live);
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 153, 255])
        });
        assert_ne!(old_live.strong_count(), 0);
        canvas.update(&mut app, |view, cx| {
            view.expect_build(next, false);
            assert!(view.is_overlay_active());
            assert!(Arc::ptr_eq(&view.overlay_snapshot().unwrap(), &diff));
            assert_eq!(view.builds.wanted, Some(next));
            assert_eq!(view.builds.success, None);
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |_| old_live.strong_count() == 0);
        canvas.update(&mut app, |view, cx| {
            assert_eq!(view.images.shown_pixel(1), Some([225, 100, 153, 255]));
            view.exit_overlay(cx);
        });
        frame(&mut visual);
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(view.book.is_none());
            assert_eq!(view.builds.wanted, Some(next));
            assert_eq!(view.builds.sequence, None);
        });
    }

    #[test]
    fn overlay_cycles_and_project_release_retire_painted_images_and_snapshots() {
        let (mut app, mut visual, canvas) = pending();
        let live = snapshot();
        let live_weak = Arc::downgrade(&live);
        canvas.update(&mut app, |view, cx| {
            assert!(view.publish_build(&success(&live)));
            cx.notify();
        });
        drop(live);
        let painted_images = |visual: &mut VisualTestContext| {
            visual.update(|window, cx| {
                let view = canvas.read(cx);
                let draw = view.images.page_draw(1).unwrap();
                let textures: Vec<_> = draw
                    .keys
                    .iter()
                    .flat_map(|&key| view.images.textures(key))
                    .collect();
                assert!(!textures.is_empty());
                assert!(textures.iter().all(|img| window.has_image_atlas_entry(img)));
                textures
            })
        };
        for red in [71, 153, 201] {
            wait_for(&mut visual, &canvas, |view| {
                view.images.shown_pixel(1) == Some([225, 100, 25, 255])
                    && !view.engine.pending()
                    && view.stats().retiring == 0
            });
            let live_textures = painted_images(&mut visual);
            let diff = colored_snapshot(&[(40., 20.)], 1, red);
            let diff_weak = Arc::downgrade(&diff);
            canvas.update(&mut app, |view, cx| {
                view.enter_overlay(diff, overlay_banner("Diff", false), cx);
            });
            wait_for(&mut visual, &canvas, |view| {
                view.images.shown_pixel(1) == Some([225, 100, red, 255])
                    && !view.engine.pending()
                    && view.stats().retiring == 0
            });
            // Keep the old handles alive so GPUI's dead-image reaping cannot
            // satisfy the atlas assertions in place of explicit retirement.
            visual.update(|window, _| {
                assert!(
                    live_textures
                        .iter()
                        .all(|img| !window.has_image_atlas_entry(img))
                );
            });
            let diff_textures = painted_images(&mut visual);
            assert_ne!(diff_weak.strong_count(), 0);
            canvas.update(&mut app, |view, cx| {
                view.exit_overlay(cx);
            });
            wait_for(&mut visual, &canvas, |view| {
                diff_weak.strong_count() == 0
                    && view.images.shown_pixel(1) == Some([225, 100, 25, 255])
                    && view.stats().retiring == 0
            });
            visual.update(|window, cx| {
                let view = canvas.read(cx);
                assert!(Arc::ptr_eq(
                    &view.book.as_ref().unwrap().snapshot,
                    &live_weak.upgrade().unwrap(),
                ));
                assert!(
                    diff_textures
                        .iter()
                        .all(|img| !window.has_image_atlas_entry(img))
                );
            });
        }

        let final_diff = colored_snapshot(&[(40., 20.)], 1, 239);
        let final_weak = Arc::downgrade(&final_diff);
        canvas.update(&mut app, |view, cx| {
            view.enter_overlay(final_diff, overlay_banner("Diff", false), cx);
        });
        wait_for(&mut visual, &canvas, |view| {
            view.images.shown_pixel(1) == Some([225, 100, 239, 255])
        });
        let textures = painted_images(&mut visual);
        assert_ne!(live_weak.strong_count(), 0);
        canvas.update(&mut app, |view, cx| {
            view.release_project();
            assert!(!view.is_overlay_active());
            assert!(view.overlay_snapshot().is_none());
            assert!(view.book.is_none());
            assert_eq!(view.builds.wanted, None);
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |view| {
            live_weak.strong_count() == 0
                && final_weak.strong_count() == 0
                && view.stats().used() == 0
        });
        visual.update(|window, _| {
            assert!(
                textures
                    .iter()
                    .all(|img| !window.has_image_atlas_entry(img))
            );
        });
    }

    fn wait_for(
        visual: &mut VisualTestContext,
        canvas: &Entity<PreviewCanvas>,
        ready: impl Fn(&PreviewCanvas) -> bool,
    ) {
        let start = Instant::now();
        loop {
            frame(visual);
            if visual.update(|_, cx| ready(canvas.read(cx))) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(15), "preview timeout");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn scrub_last(warm: bool) {
        use gpui::{MouseButton, point};
        let (mut app, mut visual, canvas) = pending();
        let pages: Vec<_> = (0..7).map(|i| (595., 842. + f64::from(i))).collect();
        canvas.update(&mut app, |view, cx| {
            view.engine.set_worker_count(if warm { 4 } else { 1 });
            view.engine
                .set_admission_policy(crate::layout::PreviewAdmissionPolicy {
                    allow_prefetch: true,
                    allow_thumbnails: false,
                });
            view.publish(Some(sized_snapshot(&pages)));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.page_draw(1).is_some() && !v.engine.pending()
        });
        let (thumb, bottom, before) = app.read(|cx| {
            let v = canvas.read(cx);
            let b = v.area.paper;
            let thumb = v.nav.thumb().unwrap();
            let x = b.right() - px(4.);
            (
                point(x, b.top() + px(thumb.top + thumb.height / 2.)),
                point(x, b.bottom()),
                v.stats().raster_count,
            )
        });
        assert_eq!(before, if warm { 7 } else { 1 });
        visual.simulate_mouse_move(thumb, None, Default::default());
        visual.simulate_mouse_down(thumb, MouseButton::Left, Default::default());
        canvas.update(&mut app, |v, _| v.engine.set_worker_count(4));
        visual.simulate_mouse_move(bottom, MouseButton::Left, Default::default());
        frame(&mut visual);
        if !warm {
            wait_for(&mut visual, &canvas, |v| !v.engine.pending());
        }
        // CPU prefetch can finish before this page has ever been on the GPU.
        // Its first scrub frame must already contain native pixels, and
        // every deferred frame must add a band without losing earlier ones.
        let mut uploaded = 0;
        while visual.update(|window, cx| {
            let v = canvas.read(cx);
            let key = v.engine.visible_tiles(7).next().unwrap();
            let textures = v.images.textures(key);
            assert!(textures.len() > uploaded);
            assert!(textures.iter().all(|img| window.has_image_atlas_entry(img)));
            assert_eq!(v.images.pixel(key), Some([225, 100, 25, 255]));
            assert_eq!(v.images.deferred(), !v.images.warm(key));
            if warm {
                assert_eq!(v.last_upload_bytes(), 0);
            }
            uploaded = textures.len();
            v.images.deferred()
        }) {
            assert!(frame(&mut visual) > 0);
        }
        app.read(|cx| {
            let v = canvas.read(cx);
            assert!(v.nav.scrubbing());
            assert_eq!(v.current_page(), Some(7));
            assert_eq!(v.images.page_draw(7).unwrap().keys.len(), 1);
            assert_eq!(v.images.shown_pixel(7), Some([225, 100, 25, 255]));
            assert_eq!(v.stats().raster_count, before + u64::from(!warm));
            assert!(!v.images.deferred());
            if warm {
                assert_eq!(v.last_upload_bytes(), 0);
            } else {
                let page = v.images.page_draw(7).unwrap();
                assert_eq!(page.keys[0].tile_rect, page.full);
            }
        });
        visual.simulate_mouse_up(bottom, MouseButton::Left, Default::default());
        wait_for(&mut visual, &canvas, |v| {
            !v.nav.scrubbing() && !v.engine.pending()
        });
        app.read(|cx| {
            let v = canvas.read(cx);
            assert_eq!(v.stats().raster_count, 7 + u64::from(!warm));
            let page = v.images.page_draw(7).unwrap();
            assert!(page.keys[0].tile_rect.width > page.full.width);
        });
    }

    #[test]
    fn scrubbing_paints_warmed_pages_live_without_skeleton() {
        scrub_last(true);
    }

    #[test]
    fn scrubbing_renders_cold_page_while_thumb_held() {
        scrub_last(false);
    }

    #[test]
    fn evicting_a_banded_page_drops_every_gpui_atlas_entry() {
        let (mut app, mut visual, canvas) = pending_at(1500.);
        canvas.update(&mut app, |v, cx| {
            v.publish(Some(sized_snapshot(&[(595., 842.)])));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.page_draw(1).is_some_and(|d| !d.inherited) && !v.engine.pending()
        });
        // Keep strong handles so automatic dead-image reaping cannot hide
        // an omitted drop_image call, even for bands outside the viewport.
        let textures = visual.update(|window, cx| {
            canvas.update(cx, |v, cx| {
                let key = v.images.page_draw(1).unwrap().keys[0];
                let textures = v.images.textures(key);
                assert!(textures.len() > 1);
                assert!(textures.iter().all(|img| window.has_image_atlas_entry(img)));
                assert!(v.engine.evict(key));
                v.images.retire(&mut v.engine, Some(window), cx, 1);
                assert!(!v.images.resident(key));
                assert_eq!(v.images.retiring(), [key]);
                v.publish(None);
                cx.notify();
                textures
            })
        });
        frame(&mut visual);
        visual.update(|window, _| {
            assert!(
                textures
                    .iter()
                    .all(|img| !window.has_image_atlas_entry(img))
            );
        });
    }

    #[test]
    fn normal_hidpi_a4_page_renders_whole_without_tiling_or_patchwork() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| {
            view.publish(Some(sized_snapshot(&[(595., 842.)])));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.shown_pixel(1).is_some() && !v.engine.pending()
        });
        // GPUI's test window uses 1x. Select the equivalent physical density
        // of 100% at 1.5x and 2x, and 150% at 2x.
        for scale in [1.5, 2., 3.] {
            let previous = app.read(|cx| canvas.read(cx).images.page_draw(1).unwrap().keys[0]);
            let hold = canvas.update(&mut app, |v, cx| {
                let hold = v.engine.park_rasters();
                v.command(PreviewCommand::Zoom(scale / v.nav.scale));
                cx.notify();
                hold
            });
            frame(&mut visual);
            app.read(|cx| {
                let v = canvas.read(cx);
                assert!(!v.engine.is_tiled(1));
                assert_eq!(v.engine.visible_tiles(1).count(), 1);
                assert_eq!(v.images.page_draw(1).unwrap().keys.as_slice(), &[previous]);
                assert!(v.images.shown_pixel(1).is_some());
                let changed = v.engine.visible_tiles(1).next() != Some(previous);
                assert_eq!(v.images.page_draw(1).unwrap().inherited, changed);
                if changed {
                    assert!(v.stats().active_workers > 0);
                }
            });
            drop(hold);
            wait_for(&mut visual, &canvas, |v| {
                v.images.page_draw(1).is_some_and(|d| !d.inherited)
            });
            canvas.update(&mut app, |v, cx| {
                let key = v.images.page_draw(1).unwrap().keys[0];
                let density = (scale * 4. / 3.) as f32;
                let drawn = v.images.page_draw(1).unwrap();
                assert_eq!(drawn.full.width, (595. * density).round() as u32);
                assert_eq!(drawn.full.height, (842. * density).round() as u32);
                assert_eq!(drawn.source(key), key.tile_rect);
                assert!(
                    key.tile_rect.width >= drawn.full.width
                        && key.tile_rect.height >= drawn.full.height
                );
                assert!(!v.images.deferred());
                cx.notify();
            });
            frame(&mut visual);
            app.read(|cx| {
                let v = canvas.read(cx);
                assert_eq!(v.session.last_demand, Some((v.nav.epoch, false)));
                assert!(v.images.shown_pixel(1).is_some());
                assert_eq!(v.images.uploaded(), 0);
                assert!(!v.images.deferred());
            });
        }
    }

    #[test]
    fn fit_width_strip_resize_submits_immediately_and_reuses_the_shown_tier() {
        let (mut app, mut visual, canvas) = pending_at(690.);
        canvas.update(&mut app, |view, cx| {
            view.publish(Some(sized_snapshot(&[(595., 842.)])));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.shown_pixel(1).is_some() && !v.engine.pending()
        });
        let (before, key, count) = canvas.update(&mut app, |view, cx| {
            view.set_thumbnails(true);
            cx.notify();
            (
                view.viewport().zoom,
                view.images.page_draw(1).unwrap().keys[0],
                view.stats().raster_count,
            )
        });
        visual.run_until_parked();
        for _ in 0..3 {
            app.executor().advance_clock(Duration::from_millis(16));
            frame(&mut visual);
            app.read(|cx| {
                let v = canvas.read(cx);
                assert!(v.viewport().zoom < before);
                assert_eq!(v.session.last_demand, Some((v.nav.epoch, false)));
                assert!(!v.images.low());
                assert_eq!(v.images.page_draw(1).unwrap().keys.as_slice(), &[key]);
                assert_eq!(v.stats().raster_count, count);
            });
        }
    }

    #[test]
    fn tiled_publication_retains_each_region_until_its_replacement_is_painted() {
        let (mut app, mut visual, canvas) = pending();
        let page = [(595., 842.)];
        canvas.update(&mut app, |v, cx| {
            v.engine.set_worker_count(1);
            v.publish(Some(sized_snapshot(&page)));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.shown_pixel(1).is_some()
        });
        let (whole, paused) = canvas.update(&mut app, |v, cx| {
            let whole = v.images.page_draw(1).unwrap().keys[0];
            let paused = v.engine.park_rasters();
            v.command(PreviewCommand::Zoom(4.));
            // Straddle the 1024px cell boundary on both axes.
            v.nav.view.scroll_x = 800.;
            v.nav.view.scroll_y = 800.;
            v.nav.invalidate();
            cx.notify();
            (whole, paused)
        });
        wait_for(&mut visual, &canvas, |v| v.stats().active_workers == 1);
        frame(&mut visual);
        assert_eq!(
            frame(&mut visual),
            0,
            "parked workers should not poll each VSync"
        );
        drop(paused);
        let start = Instant::now();
        while !app.read(|cx| canvas.read(cx).engine.completion_waiting()) {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
        let paused = app.read(|cx| canvas.read(cx).engine.park_rasters());
        wait_for(&mut visual, &canvas, |v| {
            v.images.page_draw(1).unwrap().keys.len() == 2
        });
        app.read(|cx| {
            let v = canvas.read(cx);
            let drawn = v.images.page_draw(1).unwrap();
            assert!(drawn.inherited);
            assert_eq!(drawn.keys[0], whole);
            assert_eq!(v.engine.visible_tiles(1).count(), 4);
            assert!(v.engine.visible_tiles(1).any(|k| k == drawn.keys[1]));
        });
        drop(paused);
        wait_for(&mut visual, &canvas, |v| {
            v.engine.is_tiled(1)
                && !v.engine.pending()
                && !v.images.deferred()
                && v.images.page_draw(1).unwrap().keys.len() == 4
        });
        let (old, hold) = canvas.update(&mut app, |v, cx| {
            let old = v.images.page_draw(1).unwrap().keys.clone();
            let hold = v.engine.park_rasters();
            let mut next = colored_snapshot(&page, 2, 71);
            Arc::get_mut(&mut next).unwrap().id = BuildId::new(4, 2);
            v.publish(Some(next));
            cx.notify();
            (old, hold)
        });
        let next = BuildId::new(4, 2);
        wait_for(&mut visual, &canvas, |v| {
            v.displayed_build() == Some(next) && v.stats().active_workers == 1
        });
        let verify = |v: &PreviewCanvas, fresh: usize| {
            let drawn = v.images.page_draw(1).unwrap();
            assert_eq!(drawn.keys.len(), 4);
            assert_eq!(v.images.matches(1, next, Some(2)), fresh == 4);
            assert_eq!(
                drawn.keys.iter().filter(|key| !old.contains(key)).count(),
                fresh
            );
            for original in &old {
                let key = drawn
                    .keys
                    .iter()
                    .find(|k| k.tile_rect == original.tile_rect)
                    .unwrap();
                let red = if key == original { 25 } else { 71 };
                assert_eq!(v.images.pixel(*key), Some([225, 100, red, 255]));
                // Probe just inside each tile at the shared, visible corner.
                let tile = key.tile_rect;
                let x = old.iter().map(|k| k.tile_rect.x).max().unwrap();
                let y = old.iter().map(|k| k.tile_rect.y).max().unwrap();
                let sample =
                    |start: u32, edge: u32| f64::from(edge) + if start == edge { 1. } else { -1. };
                let point = PagePosition {
                    page_1based: 1,
                    x_pt: sample(tile.x, x) * page[0].0 / f64::from(drawn.full.width),
                    y_pt: sample(tile.y, y) * page[0].1 / f64::from(drawn.full.height),
                };
                assert_eq!(
                    v.shown_point(point),
                    (key != original).then_some((next, 2)),
                    "{tile:?}"
                );
            }
        };
        for _ in 0..3 {
            frame(&mut visual);
            app.read(|cx| verify(canvas.read(cx), 0));
        }
        // Allow the one outstanding job to finish without pumping the queue,
        // then park every lane again before admitting the next cell.
        drop(hold);
        let start = Instant::now();
        while !app.read(|cx| canvas.read(cx).engine.completion_waiting()) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        let hold = app.read(|cx| canvas.read(cx).engine.park_rasters());
        // A 1024-square tile has two bands. If the first uses the entire
        // budget, the masked replacement must leave all four old tiles live.
        frame(&mut visual);
        if app.read(|cx| canvas.read(cx).images.deferred()) {
            app.read(|cx| verify(canvas.read(cx), 0));
            assert!(frame(&mut visual) > 0);
        }
        app.read(|cx| verify(canvas.read(cx), 1));
        for _ in 1..3 {
            frame(&mut visual);
            app.read(|cx| verify(canvas.read(cx), 1));
        }
        drop(hold);
        wait_for(&mut visual, &canvas, |v| {
            v.images.matches(1, next, Some(2)) && !v.engine.pending() && v.stats().retiring == 0
        });
        app.read(|cx| {
            let view = canvas.read(cx);
            verify(view, 4);
            assert!(old.iter().all(|&key| !view.images.resident(key)));
        });
    }

    #[test]
    fn zoom_uses_cached_ancestor_cells_across_seams_without_a_previous_frame() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |v, cx| {
            v.engine.set_worker_count(1);
            v.engine
                .set_admission_policy(crate::layout::PreviewAdmissionPolicy {
                    allow_prefetch: false,
                    allow_thumbnails: false,
                });
            v.publish(Some(sized_snapshot(&[(600., 900.)])));
            cx.notify();
        });
        // First publication centers the paper. Position the four-cell seam
        // only after that layout has been installed.
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.page_draw(1).is_some()
        });
        canvas.update(&mut app, |v, cx| {
            v.command(PreviewCommand::Zoom(4.));
            v.nav.view.scroll_x = 800.;
            v.nav.view.scroll_y = 800.;
            v.nav.invalidate();
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.page_draw(1).is_some_and(|d| d.keys.len() == 4)
        });
        let (old, hold) = canvas.update(&mut app, |v, cx| {
            // Return to this part of the page with no retained draw list.
            let old = v.images.take_page_draw(1).unwrap().keys;
            let hold = v.engine.park_rasters();
            v.command(PreviewCommand::Zoom(8.));
            v.nav.view.scroll_x = 1800.;
            v.nav.view.scroll_y = 1800.;
            v.nav.invalidate();
            cx.notify();
            (old, hold)
        });
        wait_for(&mut visual, &canvas, |v| v.stats().active_workers == 1);
        app.read(|cx| {
            let v = canvas.read(cx);
            let d = v.images.page_draw(1).unwrap();
            assert!(d.inherited);
            assert_eq!(d.keys.len(), 4);
            assert!(old.iter().all(|k| d.keys.contains(k)));
            let visual = v.engine.digest(1).unwrap();
            let around = |edge: u32| {
                let center = f64::from(edge) * 2.;
                [center - 0.5, center, center + 0.5]
            };
            let x_edge = old.iter().map(|k| k.tile_rect.x).max().unwrap();
            let y_edge = old.iter().map(|k| k.tile_rect.y).max().unwrap();
            for x in around(x_edge) {
                for y in around(y_edge) {
                    assert_eq!(d.visual_at(x, y), Some(visual), "({x}, {y})");
                }
            }
        });
        drop(hold);
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending()
                && v.stats().retiring == 0
                && !v.images.page_draw(1).unwrap().inherited
        });
        app.read(|cx| {
            let v = canvas.read(cx);
            assert!(old.iter().all(|k| !v.images.resident(*k)));
            assert_eq!(v.stats().retiring, 0);
        });
    }

    #[test]
    fn edit_and_manual_failures_leave_the_last_good_scene_unchanged() {
        let (mut app, mut visual, canvas) = pending();
        let snap = snapshot();
        canvas.update(&mut app, |v, cx| {
            v.publish(Some(snap.clone()));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.shown_pixel(1).is_some()
        });
        let failure = |generation| BuildPublication {
            sequence: generation,
            request_ticket: 0,
            id: BuildId::new(4, generation),
            last_success: Some(snap.clone()),
            outcome: CompileOutcome::Failure,
            source_map: Arc::default(),
            diagnostics: Arc::default(),
            compile_ms: 0.,
        };
        idle(&mut visual, &canvas);
        let quads = visual.update(|w, _| w.painted_quads().len());
        for (generation, edit) in [(2, true), (3, false)] {
            let publication = failure(generation);
            canvas.update(&mut app, |view, cx| {
                view.expect_build(publication.id, edit);
                assert!(view.publish_build(&publication));
                cx.notify();
            });
            visual.run_until_parked();
            idle(&mut visual, &canvas);
            visual.update(|w, cx| {
                let view = canvas.read(cx);
                assert!(view.builds.failure.is_some());
                assert!(!view.builds.current(snap.id));
                assert_eq!(view.images.shown_pixel(1), Some([225, 100, 25, 255]));
                // A dimming overlay would add a quad even without a banner.
                assert_eq!(w.painted_quads().len(), quads);
            });
            #[cfg(debug_assertions)]
            {
                assert!(visual.debug_bounds("preview-failure").is_none());
                assert!(visual.debug_bounds("preview-last-success").is_none());
            }
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn first_failure_message_uses_the_entire_slot_before_problems() {
        let mut action_width = None;
        for width in [610., 340.] {
            let (mut app, mut visual, canvas) = pending_at(width);
            for message in [
                "unknown variable: diff".to_owned(),
                "cannot reference heading ".repeat(16),
            ] {
                canvas.update(&mut app, |v, cx| {
                    v.builds.failure = Some(Failure {
                        count: 1,
                        message: Some(message.into()),
                    });
                    cx.notify();
                });
                visual.run_until_parked();
                let label = visual
                    .debug_bounds("preview-failure-message")
                    .expect("error");
                let action = visual.debug_bounds("preview-problems").expect("action");
                assert_eq!(label.right() + px(6.), action.left());
                assert!(label.size.width > px(0.));
                assert_eq!(
                    *action_width.get_or_insert(action.size.width),
                    action.size.width
                );
            }
        }
    }

    #[test]
    fn first_failure_without_a_book_is_immediate_even_for_an_edit() {
        let (mut app, visual, canvas) = pending();
        canvas.update(&mut app, |v, cx| {
            let id = BuildId::new(4, 2);
            v.expect_build(id, true);
            assert!(v.publish_build(&BuildPublication {
                sequence: 2,
                request_ticket: 0,
                id,
                last_success: None,
                outcome: CompileOutcome::Failure,
                source_map: Arc::default(),
                diagnostics: Arc::default(),
                compile_ms: 0.,
            }));
            cx.notify();
        });
        visual.run_until_parked();
        app.read(|cx| assert!(canvas.read(cx).builds.failure.is_some()));
        #[cfg(debug_assertions)]
        {
            let mut visual = visual;
            assert!(visual.debug_bounds("preview-failure").is_some());
            let mut events = app.events::<CanvasEvent, _>(&canvas);
            let button = visual.debug_bounds("preview-problems").unwrap();
            visual.simulate_click(button.center(), Default::default());
            visual.run_until_parked();
            assert!(matches!(events.try_recv(), Ok(CanvasEvent::Problems)));
        }
    }

    #[test]
    fn typing_keeps_previous_pixels_without_dimming_or_last_success_badge() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |v, cx| {
            v.publish(Some(snapshot()));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.shown_pixel(1).is_some() && !v.engine.pending()
        });
        let next = BuildId::new(4, 2);
        let hold = canvas.update(&mut app, |v, cx| {
            v.expect_build(next, true);
            assert_eq!(
                v.compile.progress_at(&v.builds),
                v.builds.pending_since.map(|t| t + 800)
            );
            cx.notify();
            v.engine.park_rasters()
        });
        frame(&mut visual);
        #[cfg(debug_assertions)]
        assert!(visual.debug_bounds("preview-last-success").is_none());
        canvas.update(&mut app, |v, cx| {
            assert_eq!(v.images.shown_pixel(1), Some([225, 100, 25, 255]));
            let mut doc = colored_snapshot(&[(40., 20.)], 2, 71);
            Arc::get_mut(&mut doc).unwrap().id = next;
            v.publish(Some(doc));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.displayed_build() == Some(next) && v.stats().raster_count == 2
        });
        for _ in 0..3 {
            frame(&mut visual);
            app.read(|cx| {
                let v = canvas.read(cx);
                assert_eq!(v.images.shown_pixel(1), Some([225, 100, 25, 255]));
                assert!(!v.images.matches(1, next, Some(2)));
            });
            #[cfg(debug_assertions)]
            assert!(visual.debug_bounds("preview-last-success").is_none());
        }
        drop(hold);
        wait_for(&mut visual, &canvas, |v| v.images.matches(1, next, Some(2)));
        app.read(|cx| {
            assert_eq!(
                canvas.read(cx).images.shown_pixel(1),
                Some([225, 100, 71, 255])
            )
        });
    }

    #[test]
    fn cold_main_jump_leaves_paper_clear_while_the_strip_image_is_resident() {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |v, cx| {
            v.nav.reduced = true;
            v.engine
                .set_admission_policy(crate::layout::PreviewAdmissionPolicy {
                    allow_prefetch: false,
                    allow_thumbnails: true,
                });
            v.publish(Some(sized_snapshot(&[(595., 842.), (595., 844.)])));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.page_draw(1).is_some() && !v.engine.pending()
        });
        let hold = canvas.update(&mut app, |v, cx| {
            let thumbnail = v.engine.lookup(2, 0, true).unwrap().key;
            assert_eq!(thumbnail.tile_rect.height, 320);
            assert!(v.engine.is_thumbnail(thumbnail) && v.images.resident(thumbnail));
            let hold = v.engine.park_rasters();
            v.command(PreviewCommand::Jump(position(2)));
            cx.notify();
            hold
        });
        wait_for(&mut visual, &canvas, |v| {
            v.current_page() == Some(2) && v.stats().active_workers > 0
        });
        canvas.update(&mut app, |v, _| {
            assert!(v.engine.page_backing(2).is_none());
            assert!(v.images.page_draw(2).is_none());
        });
        drop(hold);
        wait_for(&mut visual, &canvas, |v| v.images.page_draw(2).is_some());
        app.read(|cx| {
            let v = canvas.read(cx);
            assert!(
                !v.engine
                    .is_thumbnail(v.images.page_draw(2).unwrap().keys[0])
            );
        });
    }

    #[test]
    fn closed_rail_prewarms_each_manuscript_page_then_sleeps() {
        let (mut app, mut visual, canvas) = pending();
        let pages: Vec<_> = (0..22).map(|i| (120. + f64::from(i), 600.)).collect();
        canvas.update(&mut app, |v, cx| {
            v.engine
                .set_admission_policy(crate::layout::PreviewAdmissionPolicy {
                    allow_prefetch: false,
                    allow_thumbnails: true,
                });
            v.publish(Some(sized_snapshot(&pages)));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.page_draw(1).is_some() && !v.engine.pending()
        });
        canvas.update(&mut app, |v, _| {
            assert!(!v.strip.open);
            for page in 1..=22 {
                let hit = v.engine.lookup(page, 0, true).unwrap();
                assert!(!hit.is_fallback && v.images.resident(hit.key));
            }
            assert!(v.stats().thumbnails <= 64 << 20);
        });
        idle(&mut visual, &canvas);
    }

    #[test]
    fn long_book_renders_only_the_rail_window_even_while_dragging() {
        let (mut app, mut visual, canvas) = pending();
        let pages: Vec<_> = (0..3000)
            .map(|i| (60. + f64::from(i) / 100., 800.))
            .collect();
        canvas.update(&mut app, |v, cx| {
            v.nav.reduced = true;
            v.engine.set_budget(192);
            v.engine
                .set_admission_policy(crate::layout::PreviewAdmissionPolicy {
                    allow_prefetch: false,
                    allow_thumbnails: true,
                });
            v.publish(Some(sized_snapshot(&pages)));
            v.command(PreviewCommand::Zoom(1.));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.page_draw(1).is_some() && !v.engine.pending()
        });
        canvas.update(&mut app, |v, cx| {
            assert_eq!(v.stats().thumbnails, 0);
            v.set_thumbnails(true);
            cx.notify();
        });
        frame(&mut visual);
        canvas.update(&mut app, |v, cx| {
            let h = v.area.strip_height();
            let thumb = v.strip.thumb(3000, h).unwrap();
            v.strip
                .begin_scrub(thumb, thumb.top + thumb.height / 2., 3000, h);
            v.strip.drag(h as f32 / 2., 3000, h, false);
            v.session.last_demand = None;
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.thumbnail_pages().any(|p| p > 1400)
        });
        canvas.update(&mut app, |v, _| {
            assert!(v.strip.scrubbing());
            let demand = v
                .strip
                .demand(3000, v.area.strip_height(), v.current_page(), false);
            for &page in demand.visible.iter().chain(&demand.warm) {
                assert!(!v.engine.lookup(page, 0, true).unwrap().is_fallback);
            }
            assert!(v.engine.lookup(2900, 0, true).is_none());
            assert!(v.stats().raster_count < 80);
            assert!(v.stats().thumbnails <= 64 << 20);
        });
    }

    #[test]
    fn strip_paints_the_previous_thumbnail_until_the_new_build_uploads() {
        let (mut app, mut visual, canvas) = pending();
        let pages = [(595., 842.), (596., 843.)];
        canvas.update(&mut app, |v, cx| {
            v.nav.reduced = true;
            v.publish(Some(sized_snapshot(&pages)));
            v.set_thumbnails(true);
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| {
            v.images.thumbnail_pages().count() == 2 && !v.engine.pending()
        });
        let next = BuildId::new(4, 2);
        let (old, hold) = canvas.update(&mut app, |v, cx| {
            let hold = v.engine.park_rasters();
            let old = v.images.thumbnail(2).unwrap();
            assert!(v.engine.is_thumbnail(old));
            let mut doc = colored_snapshot(&pages, 2, 71);
            Arc::get_mut(&mut doc).unwrap().id = next;
            v.publish(Some(doc));
            cx.notify();
            (old, hold)
        });
        wait_for(&mut visual, &canvas, |v| {
            v.displayed_build() == Some(next) && v.stats().active_workers > 0
        });
        canvas.update(&mut app, |v, _| {
            assert!(v.engine.lookup(2, 0, true).is_none());
            assert_eq!(v.images.thumbnail(2).unwrap(), old);
            assert_eq!(v.images.pixel(old), Some([225, 100, 25, 255]));
        });
        drop(hold);
        wait_for(&mut visual, &canvas, |v| {
            !v.engine.pending() && v.images.thumbnail(2).is_some_and(|k| k != old)
        });
        app.read(|cx| {
            let v = canvas.read(cx);
            assert_eq!(
                v.images.pixel(v.images.thumbnail(2).unwrap()),
                Some([225, 100, 71, 255])
            );
            assert!(!v.images.resident(old));
        });
    }

    #[test]
    fn thumbnail_track_paints_scrubs_independently_and_hides_when_pages_fit() {
        use gpui::{Hsla, MouseButton, point, rgb};
        use typeditor_theme::contracts::{
            SCROLLBAR_HOVER_OPACITY, SCROLLBAR_IDLE_OPACITY, SCROLLBAR_THUMB_WIDTH,
            SCROLLBAR_TRACK_WIDTH,
        };

        for pages in [2, 22] {
            let (mut app, mut visual, canvas) = pending();
            canvas.update(&mut app, |view, cx| {
                view.nav.reduced = true;
                view.publish(Some(sized_snapshot(&vec![(612., 792.); pages])));
                view.set_thumbnails(true);
                cx.notify();
            });
            visual.run_until_parked();
            frame(&mut visual);
            let (strip, ink, page) = app.read(|cx| {
                let v = canvas.read(cx);
                (
                    v.area.strip,
                    Hsla::from(rgb(v.ui.text_muted)),
                    v.current_page(),
                )
            });
            assert_eq!(strip.size.width, px(thumbnails::WIDTH as f32));
            let lane_right = strip.right() - px(SCROLLBAR_TRACK_WIDTH);
            let center = point(
                lane_right + px(SCROLLBAR_TRACK_WIDTH / 2.),
                strip.center().y,
            );
            let painted = |v: &mut VisualTestContext, opacity| {
                v.update(|w, _| {
                    w.painted_quads().into_iter().any(|q| {
                        q.bounds.size.width == px(SCROLLBAR_THUMB_WIDTH).scale(w.scale_factor())
                            && q.bounds.center().x == center.x.scale(w.scale_factor())
                            && q.background == ink.opacity(opacity).into()
                    })
                })
            };
            if pages == 2 {
                assert!(!painted(&mut visual, SCROLLBAR_IDLE_OPACITY));
                visual.simulate_mouse_down(center, MouseButton::Left, Default::default());
                app.read(|cx| assert!(!canvas.read(cx).strip.scrubbing()));
                visual.simulate_mouse_up(center, MouseButton::Left, Default::default());
                continue;
            }
            assert!(painted(&mut visual, SCROLLBAR_IDLE_OPACITY));
            visual.update(|w, cx| {
                let scale = w.scale_factor();
                let accent = rgb(canvas.read(cx).ui.accent_brand);
                assert!(
                    w.painted_quads()
                        .iter()
                        .any(|q| q.border_color == accent.into()
                            && q.border_widths.top == px(2.).scale(scale)
                            && q.bounds.right() < lane_right.scale(scale)
                            && q.bounds.center().x
                                == ((strip.left() + lane_right) / 2.).scale(scale))
                );
            });
            visual.simulate_mouse_move(center, None, Default::default());
            visual.run_until_parked();
            assert!(painted(&mut visual, SCROLLBAR_HOVER_OPACITY));
            visual.simulate_click(center, Default::default());
            visual.run_until_parked();
            app.read(|cx| {
                let v = canvas.read(cx);
                assert_eq!(v.current_page(), page);
                assert!(!v.strip.scrubbing());
                assert!(
                    (11..=12)
                        .contains(&v.strip.hit(f64::from(center.y - strip.top()), 22).unwrap())
                );
            });
            visual.simulate_mouse_down(center, MouseButton::Left, Default::default());
            app.read(|cx| assert!(canvas.read(cx).strip.scrubbing()));
            let outside = point(strip.right() + px(30.), strip.bottom() + px(12.));
            visual.simulate_mouse_move(outside, MouseButton::Left, Default::default());
            visual.simulate_mouse_up(outside, MouseButton::Left, Default::default());
            visual.run_until_parked();
            app.read(|cx| {
                let v = canvas.read(cx);
                assert!(!v.strip.scrubbing());
                assert_eq!(v.strip.hit(v.area.strip_height() - 1., 22), Some(22));
                assert_eq!(v.current_page(), page);
            });
        }
    }

    fn scrub_across_geometry_change(
        rail: bool,
        initial_pages: usize,
        initial_height: f32,
        pages: usize,
    ) {
        use gpui::{MouseButton, point};

        let (mut app, mut visual, canvas) = pending();
        let pane = |v: &PreviewCanvas| if rail { v.area.strip } else { v.area.paper };
        let thumb = |v: &PreviewCanvas| {
            if rail {
                v.strip.thumb(v.total_pages(), v.area.strip_height())
            } else {
                v.nav.thumb()
            }
        };
        // Allow for the toolbar and the paper well's bottom inset.
        let chrome =
            visual.update(|w, cx| w.viewport_size().height - pane(canvas.read(cx)).size.height);
        visual.simulate_resize(size(px(600.), px(initial_height) + chrome));
        canvas.update(&mut app, |v, cx| {
            v.nav.reduced = true;
            v.set_thumbnails(rail);
            v.publish(Some(sized_snapshot(&vec![(595., 842.); initial_pages])));
            cx.notify();
        });
        wait_for(&mut visual, &canvas, |v| thumb(v).is_some());
        let start = app.read(|cx| {
            let v = canvas.read(cx);
            let area = pane(v);
            assert_eq!(area.size.height, px(initial_height));
            let t = thumb(v).unwrap();
            point(
                area.right() - px(4.),
                area.top() + px(t.top + t.height - 1.),
            )
        });
        visual.simulate_mouse_down(start, MouseButton::Left, Default::default());
        visual.simulate_mouse_move(
            start + point(px(0.), px(75.)),
            MouseButton::Left,
            Default::default(),
        );
        app.read(|cx| {
            let v = canvas.read(cx);
            assert!(if rail {
                v.strip.scrubbing()
            } else {
                v.nav.scrubbing()
            });
            assert!(thumb(v).unwrap().top > 0.);
        });
        if initial_pages != pages {
            // Two short pages fit the paper viewport as well as the rail.
            let page_height = if pages == 2 { 80. } else { 842. };
            canvas.update(&mut app, |v, cx| {
                v.publish(Some(colored_snapshot(
                    &vec![(595., page_height); pages],
                    2,
                    71,
                )));
                cx.notify();
            });
            wait_for(&mut visual, &canvas, |v| v.total_pages() == pages as u32);
        } else {
            visual.simulate_resize(size(px(600.), px(440.) + chrome));
            visual.run_until_parked();
        }
        let bottom = app.read(|cx| {
            let v = canvas.read(cx);
            if pages == 2 {
                assert!(!v.nav.scrubbing() && !v.strip.scrubbing());
                assert_eq!(v.nav.view.scroll_y, 0.);
                assert_eq!(v.strip.scroll_offset(), 0.);
            }
            let area = pane(v);
            assert_eq!(area.size.height, px(440.));
            point(area.right() - px(4.), area.bottom())
        });
        visual.simulate_mouse_move(bottom, MouseButton::Left, Default::default());
        visual.run_until_parked();
        app.read(|cx| {
            let v = canvas.read(cx);
            if pages == 2 {
                assert!(thumb(v).is_none());
                assert!(!v.nav.scrubbing() && !v.strip.scrubbing());
                assert_eq!(v.nav.view.scroll_y, 0.);
                assert_eq!(v.strip.scroll_offset(), 0.);
            } else {
                let t = thumb(v).unwrap();
                assert_eq!(t.top, t.travel);
                if rail {
                    assert!(v.strip.scrubbing());
                    assert_eq!(v.strip.scroll_offset(), 22. * 146. - v.area.strip_height());
                    assert_eq!(v.strip.hit(v.area.strip_height() - 1., 22), Some(22));
                } else {
                    assert!(v.nav.scrubbing());
                    let view = v.nav.view;
                    assert_eq!(view.height, 440.);
                    assert_eq!(view.scroll_y, v.nav.layout.extent(view).1 - view.height);
                    assert_eq!(v.current_page(), Some(22));
                }
            }
        });
        visual.simulate_mouse_up(bottom, MouseButton::Left, Default::default());
        app.read(|cx| {
            let v = canvas.read(cx);
            assert!(!v.nav.scrubbing() && !v.strip.scrubbing());
        });
    }

    #[test]
    fn scrub_reaches_last_page_after_document_growth() {
        for rail in [true, false] {
            scrub_across_geometry_change(rail, 11, 440., 22);
        }
    }

    #[test]
    fn scrub_reaches_last_page_after_viewport_resize() {
        for rail in [true, false] {
            scrub_across_geometry_change(rail, 22, 860., 22);
        }
    }

    #[test]
    fn scrub_ends_when_recompiled_document_fits() {
        for rail in [true, false] {
            scrub_across_geometry_change(rail, 22, 440., 2);
        }
    }

    #[test]
    fn preview_track_captures_only_its_width_and_releases_outside() {
        use gpui::{MouseButton, point};
        use typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH;

        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| {
            view.publish(Some(sized_snapshot(&[(595., 842.); 16])));
            cx.notify();
        });
        visual.run_until_parked();
        frame(&mut visual);
        let bounds = app.read(|cx| {
            let view = canvas.read(cx);
            assert!(view.nav.thumb().is_some());
            view.area.paper
        });
        let edge = bounds.right() - px(SCROLLBAR_TRACK_WIDTH);
        let outside = point(edge - px(1.), bounds.center().y);
        let inside = point(edge + px(1.), bounds.center().y);
        visual.simulate_mouse_move(outside, None, Default::default());
        visual.simulate_mouse_down(outside, MouseButton::Left, Default::default());
        app.read(|cx| assert!(!canvas.read(cx).nav.scrubbing()));
        visual.simulate_mouse_up(outside, MouseButton::Left, Default::default());
        visual.simulate_mouse_move(inside, None, Default::default());
        visual.simulate_mouse_down(inside, MouseButton::Left, Default::default());
        app.read(|cx| assert!(canvas.read(cx).nav.scrubbing()));
        let bottom = point(bounds.left(), bounds.bottom() + px(5.));
        visual.simulate_mouse_move(bottom, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(bottom, MouseButton::Left, Default::default());
        app.read(|cx| {
            assert!(!canvas.read(cx).nav.scrubbing());
            assert_eq!(canvas.read(cx).current_page(), Some(16));
        });
    }

    #[test]
    fn paused_banner_keeps_the_last_valid_book_interactive() {
        let (mut app, mut visual, canvas) = pending();
        let snap = snapshot();
        canvas.update(&mut app, |view, cx| {
            view.publish(Some(snap.clone()));
            cx.notify();
        });
        visual.run_until_parked();
        frame(&mut visual);
        canvas.update(&mut app, |view, cx| {
            assert_eq!(view.displayed_build(), Some(snap.id));
            view.expect_build(BuildId::new(4, 2), false);
            view.set_compile_paused(true, None, cx);
        });
        visual.run_until_parked();
        frame(&mut visual);
        #[cfg(debug_assertions)]
        assert!(visual.debug_bounds("preview-retry").is_some());
        #[cfg(debug_assertions)]
        assert!(visual.debug_bounds("preview-last-success").is_some());
        app.read(|cx| {
            let view = canvas.read(cx);
            assert_eq!(view.total_pages(), 1);
            assert_eq!(view.current_page(), Some(1));
            assert!(Arc::ptr_eq(&view.book.as_ref().unwrap().snapshot, &snap));
            assert!(view.compile.progress_at(&view.builds).is_none());
        });
    }
}

pub(super) fn nav(count: usize) -> Navigation {
    let pages = PageIndex::new(vec![
        PageMeta {
            width_pt: 595.,
            height_pt: 842.,
            structural_hash: 0
        };
        count
    ])
    .unwrap();
    let mut nav = Navigation::default();
    nav.resize(920., 700., 1.);
    nav.replace(LayoutIndex::new(Arc::new(pages)), None, None);
    nav
}

fn position(page_1based: u32) -> PagePosition {
    PagePosition {
        page_1based,
        x_pt: 150.,
        y_pt: 210.,
    }
}

#[test]
fn new_canvas_fits_width_before_or_after_measurement_until_explicit_zoom() {
    let mut a = nav(2);
    let mut b = Navigation::default();
    b.replace(a.layout.clone(), None, None);
    for width in [485., 710.] {
        for n in [&mut a, &mut b] {
            n.resize(width, 700., 1.);
            assert_eq!(n.view.zoom, n.layout.fit_zoom(n.view, 1, false));
            let paper = n.layout.rect(0, n.view).unwrap();
            assert!((paper.x - 24.).abs() < 0.01 && (paper.width - width + 48.).abs() < 0.01);
        }
    }
    a.zoom(1., 150., 200.);
    a.resize(440., 600., 1.);
    assert_eq!(a.view.zoom, 1.);
}
#[test]
fn spread_breakpoint_uses_canvas_and_preserves_right_page_focus() {
    let mut nav = nav(3000);
    nav.mode = PreviewViewMode::TwoPageSpread;
    nav.resize(863., 700., 1.);
    assert_eq!(nav.view.mode, PreviewViewMode::SingleContinuous);
    nav.resize(864., 700., 1.);
    assert_eq!(nav.view.mode, PreviewViewMode::TwoPageSpread);
    nav.jump(position(1428), None, 0);
    assert_eq!(nav.current(), Some(1428));
    let a = nav.layout.rect(1426, nav.view).unwrap();
    let b = nav.layout.rect(1427, nav.view).unwrap();
    assert!((b.x - a.x - a.width - 16.).abs() < 1e-6);
    assert!(nav.layout.hit_test(nav.view, b.x - 8., 100.).is_none());
    nav.resize(800., 700., 1.);
    assert_eq!(nav.current(), Some(1428));
}

#[test]
fn same_point_survives_zoom_and_dpi_change_near_tail() {
    let mut nav = nav(3000);
    nav.jump(position(2999), None, 0);
    let before = nav.layout.hit_test(nav.view, 400., 270.).unwrap();
    nav.zoom(4., 400., 270.);
    nav.resize(920., 700., 2.);
    let after = nav.layout.hit_test(nav.view, 400., 270.).unwrap();
    assert_eq!(before.page_1based, after.page_1based);
    assert!((before.x_pt - after.x_pt).abs() < 1e-7);
    assert!((before.y_pt - after.y_pt).abs() < 1e-7);
}

#[test]
fn scrub_tracks_geometry_and_requests_only_landing() {
    let mut nav = nav(3000);
    assert_eq!(nav.thumb().unwrap().height, 28.);
    nav.begin_scrub(2., 0);
    assert!(nav.scrubbing());
    assert!(nav.resize(1000., 400., 2.));
    assert_eq!(
        (nav.view.width, nav.view.height, nav.scale),
        (1000., 400., 2.)
    );
    nav.drag(350., 40);
    assert_eq!(nav.target, None);
    assert_eq!(nav.sync, SyncLockState::PausedByScroll);
    nav.drag(3000., 80);
    assert_eq!(nav.current(), Some(3000));
    nav.release();
    assert_eq!(nav.target, Some(3000));
    assert_eq!(nav.velocity, 0.);
    assert_eq!(nav.next_wake(81), None);
}

#[test]
fn programmatic_jump_never_pauses_and_manual_scroll_cancels_motion() {
    let mut nav = nav(12);
    nav.jump(position(1), None, 100);
    let start = nav.view;
    nav.tick(180);
    assert!(nav.view.scroll_y > start.scroll_y);
    assert_eq!(nav.sync, SyncLockState::Following);
    nav.scroll(0., 10., 190);
    let manual = nav.view;
    nav.tick(500);
    assert_eq!(nav.view, manual);
    assert_eq!(nav.sync, SyncLockState::PausedByScroll);
    nav.sync = SyncLockState::ClickOnly;
    nav.scroll(0., -10., 600);
    assert_eq!(nav.sync, SyncLockState::ClickOnly);
}

#[test]
fn automatic_follow_stays_quiet_and_only_explicit_jump_starts_a_beacon() {
    let mut nav = nav(2);
    let b = BeaconTarget {
        page_1based: 1,
        x_pt: 100.,
        y_pt: 250.,
        width_pt: 9.,
        height_pt: 12.,
        started_at_ms: 40,
    };
    let initial = nav.view;
    let id = BuildId::new(1, 3);
    nav.follow(id, Some(b), &published(id), Some(id), 40);
    assert!(nav.beacon.is_none());
    assert!(!nav.begin_beacon(40));
    assert!(!nav.tick(40));
    assert_eq!(nav.view, initial);
    nav.request(Destination::Beacon(b), &published(id), Some(id), 40);
    assert!(nav.beacon.is_some());
    assert!(nav.begin_beacon(40));
    assert_eq!(nav.beacon_alpha(40), 1.);
    assert!(nav.tick(515));
    assert_eq!(nav.beacon_alpha(515), 0.5);
    assert!(nav.tick(989));
    assert_eq!(nav.beacon_alpha(990), 0.);
    nav.tick(990);
    assert!(nav.beacon.is_none());
    nav.show_beacon(
        BeaconTarget {
            page_1based: 2,
            started_at_ms: 1000,
            ..b
        },
        1000,
    );
    assert_eq!(nav.current(), Some(2));
}

fn published(id: BuildId) -> Publications {
    Publications {
        wanted: Some(id),
        success: Some(id),
        ..Default::default()
    }
}

fn mark(page_1based: u32) -> BeaconTarget {
    BeaconTarget {
        page_1based,
        x_pt: 150.,
        y_pt: 210.,
        width_pt: 6.,
        height_pt: 12.,
        started_at_ms: 1,
    }
}

#[test]
fn settled_follow_has_no_second_debounce_and_rejects_late_queries() {
    let id = BuildId::new(1, 42);
    let mut nav = nav(10);
    let builds = published(id);
    nav.follow(id, Some(mark(9)), &builds, Some(id), 120);
    assert_eq!(nav.current(), Some(9));
    assert!(nav.beacon.is_none());
    nav.follow(BuildId::new(1, 41), Some(mark(2)), &builds, Some(id), 121);
    assert_eq!(nav.current(), Some(9));
    nav.set_sync(SyncLockState::PausedByScroll);
    nav.follow(id, Some(mark(2)), &builds, Some(id), 122);
    assert_eq!(nav.current(), Some(9));
    assert!(nav.beacon.is_none());
}

#[test]
fn selection_pause_scroll_and_replacement_revoke_deferred_follows() {
    let id = BuildId::new(1, 42);
    let builds = published(id);
    let old = Some(BuildId::new(1, 41));
    for cancel in [0, 1, 2, 3] {
        let mut nav = nav(10);
        nav.follow(id, Some(mark(9)), &builds, old, 120);
        match cancel {
            0 => nav.follow(id, None, &builds, old, 121),
            1 => nav.set_sync(SyncLockState::ClickOnly),
            2 => nav.scroll(0., 10., 121),
            _ => nav.cancel_navigation(),
        }
        nav.set_sync(SyncLockState::Following);
        nav.apply_pending(&builds, Some(id), 800);
        assert_eq!(nav.current(), Some(1));
        assert!(nav.beacon.is_none());
    }
}

#[test]
fn deferred_jump_and_beacon_cannot_outlive_build_or_manual_scroll() {
    let id = BuildId::new(4, 10);
    let fresh = BuildId::new(4, 11);
    for action in [
        Destination::Jump(position(9)),
        Destination::Beacon(mark(9)),
        Destination::Follow(mark(9)),
    ] {
        for (wanted, success, scroll) in [(fresh, id, false), (fresh, fresh, false), (id, id, true)]
        {
            let mut nav = nav(10);
            let mut builds = published(id);
            nav.request(action, &builds, None, 120);
            builds.wanted = Some(wanted);
            builds.success = Some(success);
            if scroll {
                nav.scroll(0., 10., 122);
                nav.set_sync(SyncLockState::Following);
            }
            nav.apply_pending(&builds, Some(success), 800);
            assert_eq!(nav.current(), Some(1));
            assert_eq!(nav.target, None);
            assert!(nav.beacon.is_none());
        }
    }
}

#[test]
fn click_only_keeps_explicit_beacon_and_fade_waits_for_visible_raster() {
    let id = BuildId::new(1, 42);
    let builds = published(id);
    let mut nav = nav(10);
    nav.set_sync(SyncLockState::ClickOnly);
    nav.request(Destination::Beacon(mark(9)), &builds, None, 100);
    nav.follow(id, Some(mark(2)), &builds, None, 120);
    nav.follow(id, None, &builds, None, 130);
    nav.resize(0., 0., 1.);
    nav.apply_pending(&builds, Some(id), 900);
    assert!(nav.beacon.is_none());
    nav.resize(920., 700., 1.);
    nav.apply_pending(&builds, Some(id), 1600);
    assert_eq!(nav.current(), Some(9));
    assert_eq!(nav.beacon.unwrap().started_at_ms, 1600);
    nav.tick(3000);
    assert!(nav.begin_beacon(3000));
    assert!(!nav.begin_beacon(3450));
    assert_eq!(nav.beacon_alpha(3475), 0.5);
    nav.tick(3950);
    assert!(nav.beacon.is_none());
}

#[test]
fn focused_right_page_preserves_vertical_offset_from_gutter_across_modes() {
    for right_height in [842., 280.] {
        let mut nav = nav(10);
        // Absolute offsets are invariant at a fixed scale. Adaptive fit changes scale.
        nav.zoom(1., 460., 350.);
        let mut pages = vec![
            PageMeta {
                width_pt: 595.,
                height_pt: 842.,
                structural_hash: 0
            };
            10
        ];
        pages[5].height_pt = right_height;
        nav.mode = PreviewViewMode::TwoPageSpread;
        nav.resize(920., 700., 1.);
        nav.replace(
            LayoutIndex::new(Arc::new(PageIndex::new(pages).unwrap())),
            None,
            None,
        );
        nav.focus = Some(6);
        // Center the pair horizontally after switching from the single page
        // view, which would otherwise keep the original left page centered.
        nav.view.scroll_x = (nav.layout.extent(nav.view).0 - nav.view.width) / 2.;
        let sheet = nav.layout.rect(5, nav.view).unwrap();
        nav.view.scroll_y += sheet.y + 80.;
        let before = nav.layout.rect(5, nav.view).unwrap();
        assert!((before.x - 468.).abs() < 1e-6);
        assert!(nav.layout.hit_test(nav.view, 460., 350.).is_none());
        assert_eq!(nav.center_anchor().unwrap().page_1based, 6);
        nav.mode = PreviewViewMode::SingleContinuous;
        nav.resize(920., 700., 1.);
        let after = nav.layout.rect(5, nav.view).unwrap();
        assert!((after.y - before.y).abs() < 1e-6);
    }
}

#[test]
fn static_holds_request_one_deadline_instead_of_continuous_frames() {
    let mut nav = nav(3);
    nav.scroll(0., 50., 10);
    assert!(!nav.tick(11));
    assert_eq!(nav.next_wake(11), Some(110));
    nav.zoom(2., 400., 300.);
    assert!(!nav.tick(13));
    assert_eq!(nav.next_wake(13), None);
    // A pinch supersedes the fling immediately.
    assert_eq!(nav.velocity, 0.);
    assert!(!nav.tick(110));
    assert_eq!(nav.next_wake(142), None);
    nav.reduced = true;
    nav.show_beacon(mark(2), 1100);
    assert!(nav.begin_beacon(1120));
    assert!(!nav.tick(1121));
    assert_eq!(nav.next_wake(1121), Some(2070));
    assert!(!nav.tick(2070));
    assert!(nav.beacon.is_none());
}

#[test]
fn chapter_table_handles_unsorted_headings_labels_and_duplicate_pages() {
    let file_id = typst::syntax::Source::detached("").id();
    let entry = |kind, page| OutlineEntry {
        id: 0,
        level: 1,
        title: String::new(),
        page,
        file_id,
        byte_offset: 0,
        kind,
    };
    let entries = [
        entry(OutlineKind::Heading, Some(30)),
        entry(OutlineKind::Label, Some(25)),
        entry(OutlineKind::Heading, None),
        entry(OutlineKind::Heading, Some(20)),
        entry(OutlineKind::Heading, Some(20)),
    ];
    let table = navigation::Chapters::new(&entries);
    assert_eq!(table.lookup(19), None);
    assert_eq!(table.lookup(20), Some(3));
    assert_eq!(table.lookup(29), Some(3));
    assert_eq!(table.lookup(3000), Some(0));
}

#[test]
fn toolbar_rejects_zero_overflow_non_digits_and_out_of_range() {
    use toolbar::Field;
    for bad in ["", "0", "-3", "+2", "2.1", "3001", "4294967296"] {
        assert_eq!(Field::Page.parse(bad, 3000), None);
    }
    assert_eq!(
        Field::Page.parse("1428", 3000),
        Some(PreviewCommand::Jump(PagePosition {
            page_1based: 1428,
            x_pt: 0.,
            y_pt: 0.
        }))
    );
    assert_eq!(
        Field::Zoom.parse("175", 3000),
        Some(PreviewCommand::Zoom(1.75))
    );
    assert_eq!(Field::Zoom.parse("6401", 3000), None);
    assert_eq!(Field::Zoom.parse("0", 3000), None);
    assert_eq!(
        Field::Zoom.parse("1", 3000),
        Some(PreviewCommand::Zoom(0.01))
    );
    assert_eq!(
        Field::Zoom.parse("6400", 3000),
        Some(PreviewCommand::Zoom(64.))
    );
}

#[test]
fn render_image_keeps_allocation_and_gpui_channel_order_including_alpha() {
    let mut pixels = Vec::new();
    for a in 0..=255u8 {
        let mut actual = [a / 3, a / 2, a, a];
        gpui::swap_rgba_pa_to_bgra(&mut actual);
        pixels.extend(actual);
    }
    let ptr = pixels.as_ptr();
    let image = images::into_image(BgraBuffer::new(256, 1, pixels).unwrap());
    let bytes = image.as_bytes(0).unwrap();
    assert_eq!(image.frame_count(), 1);
    assert_eq!(bytes.as_ptr(), ptr);
    assert_eq!(&bytes[1020..], &[255, 127, 85, 255]);
}

pub(super) fn snapshot() -> Arc<PreviewSnapshot> {
    sized_snapshot(&[(40., 20.)])
}

fn sized_snapshot(sizes: &[(f64, f64)]) -> Arc<PreviewSnapshot> {
    colored_snapshot(sizes, 1, 25)
}

fn colored_snapshot(sizes: &[(f64, f64)], sequence: u64, red: u8) -> Arc<PreviewSnapshot> {
    let pages = sizes.iter().map(|&(width, height)| Page {
        frame: Frame::hard(Size::new(Abs::pt(width), Abs::pt(height))),
        bleed: Default::default(),
        fill: Smart::Custom(Some(Color::from_u8(red, 100, 225, 255).into())),
        numbering: None,
        supplement: Content::empty(),
        number: 1,
    });
    Arc::new(PreviewSnapshot {
        compiled_at_unix_ms: 0,
        sequence,
        id: BuildId::new(4, 1),
        pages: Arc::new(
            PageIndex::new(
                sizes
                    .iter()
                    .map(|&(width_pt, height_pt)| PageMeta {
                        width_pt,
                        height_pt,
                        structural_hash: 1,
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
        ),
        doc: Arc::new(PagedDocument::new(pages.collect(), Default::default())),
        source_map: Arc::default(),
        outline: Arc::default(),
        diagnostics: Arc::default(),
        compile_ms: 0.,
        is_incremental: false,
    })
}

#[test]
fn large_page_uploads_visible_bands_first_and_preserves_source_and_shared_edges() {
    use crate::layout::PixelSource;
    use gpui::{point, px, size};
    use typst_library::{
        layout::{FrameItem, Point},
        visualize::Geometry,
    };
    let mut snapshot = sized_snapshot(&[(1684., 2381.)]);
    let mut page = snapshot.doc.pages()[0].clone();
    // Asymmetric content distinguishes row offsets and the short last band.
    page.frame.push(
        Point::new(Abs::zero(), Abs::pt(1111.)),
        FrameItem::Shape(
            Geometry::Rect(Size::new(Abs::pt(1684.), Abs::pt(1270.))).filled(Color::BLACK),
            typst::syntax::Span::detached(),
        ),
    );
    Arc::get_mut(&mut snapshot).unwrap().doc =
        Arc::new(PagedDocument::new(vec![page].into(), Default::default()));
    let view = Viewport {
        zoom: 0.75,
        width: 1800.,
        height: 2500.,
        ..Default::default()
    };
    let epoch = ViewEpoch(1);
    let demand = |engine: &mut RenderEngine, thumbnails: &[u32]| {
        engine.demand_native(
            RenderDemand {
                build_id: snapshot.id,
                view_epoch: epoch,
                visible: LayoutIndex::new(snapshot.pages.clone()).visible_pages_at(view, 1.),
                target_page: Some(1),
                bucket: 0,
                velocity: 0.,
                paper: PaperColorMode::Standard,
            },
            thumbnails,
            1.,
        );
        let start = Instant::now();
        while !engine.has_ready() {
            engine.pump();
            assert!(start.elapsed() < Duration::from_secs(15));
            std::thread::yield_now();
        }
    };
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(snapshot.clone()));
    demand(&mut engine, &[]);
    let start = Instant::now();
    let mut images = Images::default();
    images.begin();
    images.promote(&mut engine, snapshot.id, epoch);
    let key = engine.lookup(1, 0, false).unwrap().key;
    let source = images.source(key).clone();
    let stride = 1684 * 4;
    assert_eq!(source.byte_len(), 2381 * stride);
    assert_eq!(&source.row(0, stride).unwrap()[..4], &[225, 100, 25, 255]);
    assert_eq!(&source.row(2380, stride).unwrap()[..4], &[0, 0, 0, 255]);
    assert!(images.textures(key).is_empty());
    assert_eq!(images::UPLOAD_CUTOFF, Duration::from_micros(1200));
    let scale = 1.25;
    let paper = Bounds::new(point(px(8.), px(-1200.)), size(px(961.6), px(1360.)));
    let clip = Bounds::new(point(px(8.), px(0.)), size(px(960.), px(160.)));
    let mut count = 0;
    loop {
        images.begin();
        let mut time = start;
        let mut painted = Vec::new();
        let complete = images.paint_bands(
            key,
            paper,
            scale,
            clip,
            || {
                time += images::UPLOAD_CUTOFF;
                time
            },
            |bounds, image| {
                painted.push((bounds, image));
                true
            },
        );
        count += 1;
        assert_eq!(time - start, 2 * images::UPLOAD_CUTOFF);
        assert_eq!(painted.len(), count);
        assert!(!painted[0].0.intersect(&clip).is_empty());
        assert_eq!(images.warm(key), complete);
        assert_eq!(images.deferred(), !complete);
        if complete {
            assert!(count >= 2381_usize.div_ceil(512));
            painted.sort_by_key(|(b, _)| b.top());
            let mut y = 0;
            let device = |p: Pixels| (f32::from(p) * scale).round() as i32;
            let mut edge = device(paper.top());
            for (bounds, image) in painted {
                assert_eq!(device(bounds.top()), edge);
                let bytes = image.as_bytes(0).unwrap();
                let rows = bytes.len() / stride;
                assert!((1..=512).contains(&rows));
                assert!(bytes.len() <= 2 << 20);
                for (i, row) in bytes.chunks_exact(stride).enumerate() {
                    assert!(std::ptr::eq(row, source.row(y + i, stride).unwrap()));
                }
                y += rows;
                edge = device(bounds.bottom());
                assert_eq!(
                    edge,
                    device(paper.top()) + (y as f64 * 1700. / 2381.).round() as i32
                );
            }
            assert_eq!(y, 2381);
            assert_eq!(edge, device(paper.bottom()));
            break;
        }
        assert!(count < 2381);
    }
    assert!(Arc::ptr_eq(&source, images.source(key)));
    let textures = images.textures(key);
    let total: usize = textures.iter().map(|t| t.as_bytes(0).unwrap().len()).sum();
    assert_eq!(total, 2381 * stride);
    assert_eq!(engine.stats().resident_cpu, total + 1024);
    assert!(source.row(2381, stride).is_none());
    images.begin();
    assert!(images.paint_bands(
        key,
        paper,
        scale,
        clip,
        || panic!("warm draw timed"),
        |_, _| true
    ));
    assert!(!images.deferred());

    let thumbnail = |engine: &mut RenderEngine| {
        demand(engine, &[1]);
        let result = engine.take_ready(usize::MAX).unwrap();
        assert_eq!(result.buffer.height(), 320);
        assert_eq!(engine.stats().raster_count, 1);
        result.buffer
    };
    let actual = thumbnail(&mut engine);
    let mut contiguous = RenderEngine::try_default().unwrap();
    contiguous.publish(Some(snapshot.clone()));
    demand(&mut contiguous, &[]);
    let original = contiguous.take_ready(usize::MAX).unwrap();
    assert_eq!(original.key, key);
    let reference = thumbnail(&mut contiguous);
    assert_eq!(actual.pixels(), reference.pixels());

    drop(source);
    assert!(engine.evict(key));
    let retired = images.drain(&mut engine, 1);
    assert_eq!(retired.textures.len(), textures.len());
    assert!(
        retired
            .textures
            .iter()
            .zip(&textures)
            .all(|(a, b)| Arc::ptr_eq(a, b))
    );
    assert!(!images.resident(key));
}

#[test]
fn full_budget_page_promotes_atomically_and_the_next_waits_one_frame() {
    let snapshot = sized_snapshot(&[(4096., 2048.), (40., 40.)]);
    let view = Viewport {
        zoom: 0.75,
        width: 4200.,
        height: 2300.,
        ..Default::default()
    };
    let layout = LayoutIndex::new(snapshot.pages.clone());
    let epoch = ViewEpoch(1);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(snapshot.clone()));
    engine.demand_native(
        RenderDemand {
            build_id: snapshot.id,
            view_epoch: epoch,
            visible: layout.visible_pages_at(view, 1.),
            target_page: Some(1),
            bucket: 0,
            velocity: 0.,
            paper: PaperColorMode::Standard,
        },
        &[],
        1.,
    );
    let start = Instant::now();
    while engine.stats().ready_items != 2 {
        engine.pump();
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut images = Images::default();
    images.begin();
    images.promote(&mut engine, snapshot.id, epoch);
    assert_eq!(images.uploaded(), 32 << 20);
    assert!(images.deferred());
    assert_eq!(engine.unresolved_native_pages().collect::<Vec<_>>(), [2]);
    images.begin();
    images.promote(&mut engine, snapshot.id, epoch);
    assert_eq!(images.uploaded(), 40 * 40 * 4);
    assert!(!images.deferred());
    assert!(engine.unresolved_native_pages().next().is_none());
}

#[test]
fn extreme_pages_promote_native_tiles_within_each_frame_budget() {
    // Each page exceeds 32 MiB and is taller than the device edge limit.
    assert_eq!(crate::layout::UPLOAD_LIMIT, 32 << 20);
    let s = sized_snapshot(&[(768., 1216.), (769., 1216.)]);
    let layout = LayoutIndex::new(s.pages.clone());
    let view = Viewport {
        zoom: 1.5,
        width: 1700.,
        height: 2100.,
        ..Default::default()
    };
    let bucket = crate::layout::dpi_bucket(view.zoom, 2.);
    let epoch = ViewEpoch(1);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(s.clone()));
    engine.demand_native(
        RenderDemand {
            build_id: s.id,
            view_epoch: epoch,
            visible: layout.visible_pages_at(view, 4.),
            target_page: Some(1),
            bucket,
            velocity: 0.,
            paper: PaperColorMode::Standard,
        },
        &[],
        4.,
    );
    let start = Instant::now();
    let mut images = Images::default();
    let mut uploaded = std::collections::HashSet::new();
    loop {
        engine.begin_frame();
        engine.pump();
        images.begin();
        images.promote(&mut engine, s.id, epoch);
        let mut missing = false;
        for page in 1..=2 {
            for key in engine.visible_tiles(page) {
                assert!(key.tile_rect.byte_len().unwrap() <= crate::layout::UPLOAD_LIMIT);
                if uploaded.contains(&key) {
                    continue;
                }
                if !engine.pin(key) {
                    missing = true;
                    continue;
                }
                uploaded.insert(key);
            }
        }
        assert!(images.uploaded() <= 8 << 20);
        assert!(engine.stats().used() <= 256 << 20);
        if !engine.pending() && !missing {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(uploaded.len() > 10);
    assert!(engine.unresolved_native_pages().next().is_none());
}

#[test]
fn failed_generation_retains_last_success_and_blocks_reverse_mapping() {
    let s = snapshot();
    let mut publications = Publications {
        wanted: Some(s.id),
        success: Some(s.id),
        sequence: Some(1),
        ..Default::default()
    };
    let mut next = BuildPublication {
        sequence: 2,
        request_ticket: 0,
        id: BuildId::new(4, 2),
        outcome: CompileOutcome::Failure,
        last_success: Some(s.clone()),
        source_map: Arc::default(),
        diagnostics: Arc::default(),
        compile_ms: 0.,
    };
    assert!(publications.accepts(&next));
    publications.apply(&next);
    assert_eq!(publications.success, Some(s.id));
    assert!(!publications.current(s.id));
    assert!(!publications.accepts(&next));
    next.sequence = 3;
    next.id = BuildId::new(5, 1);
    assert!(!publications.accepts(&next));
    next.id = s.id;
    next.outcome = CompileOutcome::Success;
    assert!(!publications.accepts(&next));
}

#[test]
fn real_layout_release_defers_accounting_until_after_last_draw() {
    let mut engine = RenderEngine::new(192).unwrap();
    let s = snapshot();
    let layout = LayoutIndex::new(s.pages.clone());
    let view = Viewport {
        zoom: 0.75,
        width: 500.,
        height: 500.,
        ..Default::default()
    };
    engine.publish(Some(s.clone()));
    engine.demand_native(
        RenderDemand {
            build_id: s.id,
            view_epoch: ViewEpoch(1),
            visible: layout.visible_pages_at(view, 1.),
            target_page: Some(1),
            bucket: 0,
            velocity: 0.,
            paper: PaperColorMode::Standard,
        },
        &[],
        1.,
    );
    let mut images = Images::default();
    let start = Instant::now();
    let key = loop {
        engine.pump();
        images.promote(&mut engine, s.id, ViewEpoch(1));
        if let Some(hit) = engine.lookup(1, 0, false) {
            break hit.key;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    };
    assert!(engine.pin(key));
    let used = engine.stats().used();
    assert!(used > 0);
    engine.publish(None);
    assert_eq!(engine.stats().retiring, used);
    let released = images.drain(&mut engine, 32);
    assert_eq!(released.textures.len(), 1);
    assert_eq!(
        released.textures[0].as_bytes(0).unwrap()[..4],
        [225, 100, 25, 255]
    );
    drop(released);
    assert_eq!(images.retiring(), [key]);
    assert_eq!(engine.stats().used(), used);
    engine.ack_retired(key);
    assert_eq!(engine.stats().used(), 0);
}

#[test]
fn latest_click_tracks_the_displayed_success_independently_of_pending_builds() {
    let build = BuildId::new(7, 42);
    let old = BuildId::new(7, 41);
    let state = Publications {
        wanted: Some(BuildId::new(7, 43)),
        success: Some(build),
        success_sequence: Some(9),
        ..Default::default()
    };
    let query = ClickQuery {
        build_id: build,
        sequence: 9,
        view_epoch: ViewEpoch(2),
        query_id: 3,
        position: position(42),
    };
    assert!(state.accepts_click(&query, 3, Some(build)));
    assert!(!state.accepts_click(
        &ClickQuery {
            sequence: 8,
            ..query
        },
        3,
        Some(build)
    ));
    assert!(!state.accepts_click(&query, 4, Some(build)));
    assert!(!state.accepts_click(&query, 3, Some(old)));
    assert!(!state.accepts_click(
        &ClickQuery {
            build_id: old,
            ..query
        },
        3,
        Some(old)
    ));
    let mut images = Images::default();
    let key = RasterKey {
        page_digest: [3; 32],
        dpi_bucket: 0,
        tile_rect: TileRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        },
    };
    images.record_page_draw(
        42,
        images::Drawn {
            id: old,
            sequence: 1,
            keys: smallvec::smallvec![key],
            coverage: Default::default(),
            inherited: false,
            density: 1.,
            scaled: Default::default(),
            full: key.tile_rect,
            paper: PaperColorMode::Standard,
        },
    );
    assert!(!images.matches(42, build, Some(1)));
    assert!(images.matches(42, old, Some(1)));
    let drawn = images.page_draw(42).unwrap();
    assert!(drawn.compatible(1., PaperColorMode::Standard, key.tile_rect));
    assert!(drawn.compatible(1.01, PaperColorMode::Standard, key.tile_rect));
    assert!(!drawn.compatible(1., PaperColorMode::DarkPaper, key.tile_rect));
    assert!(!drawn.compatible(
        1.,
        PaperColorMode::Standard,
        TileRect {
            width: 2,
            ..key.tile_rect
        }
    ));
    images.clear_frame();
    assert!(!images.matches(42, old, Some(1)));
}

#[test]
fn thumbnail_warm_window_tracks_direction_and_stays_bounded_in_a_book() {
    let mut strip = thumbnails::Strip::default();
    let demand = strip.demand(128, 730., Some(99), false);
    assert_eq!(demand.warm.len(), 128);
    assert_eq!(demand.warm[0], 99);
    assert!(strip.demand(129, 730., Some(99), false).warm.is_empty());
    strip.open = true;
    strip.track(Some(1428), 3000, 730.);
    let down = strip.demand(3000, 730., Some(1428), false);
    assert_eq!(down.visible[0], 1428);
    assert_eq!(down.warm.len(), 32);
    assert_eq!(down.warm.iter().min(), Some(&1418));
    assert_eq!(down.warm.iter().max(), Some(&1454));
    strip.scroll(-146., 3000, 730.);
    let up = strip.demand(3000, 730., Some(1428), false);
    assert_eq!(up.visible[0], 1427);
    assert_eq!(up.warm.len(), 32);
    assert_eq!(up.warm.iter().min(), Some(&1401));
    assert_eq!(up.warm.iter().max(), Some(&1437));
    let scrub = strip.demand(3000, 730., Some(1428), true);
    assert!(scrub.warm.is_empty());
    assert_eq!(scrub.visible, up.visible);
}

#[test]
fn thumbnail_label_cache_keeps_one_screen_on_each_side() {
    let mut strip = thumbnails::Strip::default();
    assert!(strip.rows(3000, 730., true).is_empty());
    strip.open = true;
    strip.track(Some(1428), 3000, 730.);
    assert_eq!(strip.rows(3000, 730., false).len(), 5);
    assert_eq!(strip.rows(3000, 730., true).len(), 15);
    assert_eq!(strip.hit(365., 3000), Some(1428));
    strip.scroll(f64::MAX, 3000, 730.);
    assert_eq!(strip.hit(729., 3000), Some(3000));
    strip.track(Some(1), 1, 730.);
    assert_eq!(strip.rows(1, 730., true), 0..1);
    assert_eq!(strip.hit(200., 1), None);
}

#[test]
fn reduced_motion_jumps_immediately_and_velocity_settles_without_changing_epoch() {
    let mut nav = nav(5);
    nav.reduced = true;
    nav.jump(position(1), None, 0);
    assert!(nav.view.scroll_y > 0.);
    nav.scroll(0., 50., 20);
    let epoch = nav.epoch;
    nav.tick(125);
    assert_eq!(nav.epoch, epoch);
    assert_eq!(nav.velocity, 0.);
    assert_eq!(nav.next_wake(125), None);
}
#[test]
fn explicit_beacon_recenters_even_inside_reading_band() {
    let mut nav = nav(5);
    nav.jump(
        PagePosition {
            y_pt: 0.,
            ..position(2)
        },
        None,
        0,
    );
    let mut b = mark(2);
    b.y_pt = nav.view.height * 0.38 / nav.view.scale();
    let pos = PagePosition {
        page_1based: 2,
        x_pt: b.x_pt,
        y_pt: b.y_pt,
    };
    let initial = nav.layout.point(nav.view, pos).unwrap().1;
    assert!((0.25 * nav.view.height..0.5 * nav.view.height).contains(&initial));
    nav.show_beacon(b, 10);
    assert!(nav.tick(90));
    let mid = nav.layout.point(nav.view, pos).unwrap().1;
    nav.tick(170);
    let end = nav.layout.point(nav.view, pos).unwrap().1;
    assert!(initial < mid && mid < end);
    assert!((end - nav.view.height * 0.5).abs() < 0.01);
}

#[test]
fn preview_chrome_uses_shared_color_tokens() {
    for source in [
        include_str!("toolbar.rs"),
        include_str!("viewport.rs"),
        include_str!("thumbnails.rs"),
    ] {
        assert!(!source.contains("0x"));
    }
}
