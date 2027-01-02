use super::tests::compile_status::{frame, overlay_banner, pending};
use super::*;
use gpui::{Entity, RenderImage, VisualTestContext};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    path::PathBuf,
    sync::OnceLock,
    time::Duration,
};
use typeditor_core::{
    contracts::{FileRev, PageIndex, PageMeta, PagedDocument, SourceVersion},
    diff::{SourceHunkRef, frame_diff},
};
use typeditor_theme::contracts::ThemeMode;
use typst::{
    Library, LibraryExt, World, WorldExt,
    diag::{FileError, FileResult},
    foundations::{Bytes, Datetime, Duration as TypstDuration},
    syntax::{FileId, RootedPath, Source, Span, VirtualPath, VirtualRoot},
    text::{Font, FontBook},
    utils::LazyHash,
};

const ENTRY: &str = "review.typ";
const HUNK_ID: u64 = 87;
const HEADER: &str = "#set page(width: 164pt, height: 220pt, margin: 16pt)\n\
    #set text(font: \"Libertinus Serif\", fallback: false, size: 16pt)\n";

struct FixtureFonts {
    fonts: Vec<Font>,
    book: LazyHash<FontBook>,
    library: LazyHash<Library>,
}

struct ReviewWorld {
    assets: &'static FixtureFonts,
    source: Source,
}

impl World for ReviewWorld {
    fn main(&self) -> FileId {
        self.source.id()
    }

    fn library(&self) -> &LazyHash<Library> {
        &self.assets.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.assets.book
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.assets.fonts.get(index).cloned()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main() {
            Ok(self.source.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn file(&self, _: FileId) -> FileResult<Bytes> {
        Err(FileError::AccessDenied)
    }

    fn today(&self, _: Option<TypstDuration>) -> Option<Datetime> {
        None
    }
}

struct Revision {
    snapshot: Arc<PreviewSnapshot>,
    world: ReviewWorld,
    changed_line: Range<usize>,
}

impl Revision {
    fn compile(sequence: u64, label: &str, page_count: usize) -> Self {
        static ASSETS: OnceLock<FixtureFonts> = OnceLock::new();
        let assets = ASSETS.get_or_init(|| {
            let fonts: Vec<_> = typst_assets::fonts()
                .flat_map(|bytes| Font::iter(Bytes::new(bytes)))
                .collect();
            FixtureFonts {
                book: LazyHash::new(FontBook::from_fonts(&fonts)),
                fonts,
                library: LazyHash::new(Library::default()),
            }
        });
        let mut text = String::from(HEADER);
        text.push_str("Résumé\n\n#v(50pt)\n");
        let start = text.len();
        text.push_str(label);
        let changed_line = start..text.len();
        text.push_str("\n\nEnd of review.\n");
        for _ in 1..page_count {
            text.push_str("#pagebreak()\n\nBody of the next page.\n");
        }
        let id = RootedPath::new(
            VirtualRoot::Project,
            VirtualPath::new(ENTRY).expect("valid fixture path"),
        )
        .intern();
        let world = ReviewWorld {
            assets,
            source: Source::new(id, text),
        };
        let doc = typst::compile::<PagedDocument>(&world)
            .output
            .unwrap_or_else(|diagnostics| panic!("Typst fixture failed: {diagnostics:?}"));
        assert_eq!(doc.pages().len(), page_count);
        let pages: Vec<_> = doc
            .pages()
            .iter()
            .map(|page| {
                let mut hasher = DefaultHasher::new();
                page.hash(&mut hasher);
                PageMeta {
                    width_pt: page.frame.width().to_pt(),
                    height_pt: page.frame.height().to_pt(),
                    structural_hash: hasher.finish(),
                }
            })
            .collect();
        Self {
            world,
            changed_line,
            snapshot: Arc::new(PreviewSnapshot {
                id: BuildId::new(4, sequence),
                sequence,
                compiled_at_unix_ms: 0,
                doc: Arc::new(doc),
                pages: Arc::new(PageIndex::new(pages).expect("valid fixture page index")),
                source_map: Arc::new(
                    [(
                        id,
                        SourceVersion {
                            path: PathBuf::from(ENTRY),
                            rev: FileRev(sequence),
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                outline: Arc::default(),
                diagnostics: Arc::default(),
                compile_ms: 0.,
                is_incremental: false,
            }),
        }
    }

    fn resolve(&self, span: Span) -> Option<(PathBuf, Range<usize>)> {
        Some((PathBuf::from(ENTRY), self.world.range(span)?))
    }

    fn compare(&self, after: &Self, linked: bool) -> VisualDiffInput {
        let hunk = SourceHunkRef {
            path: PathBuf::from(ENTRY),
            hunk_id: HUNK_ID,
            baseline_utf8: self.changed_line.clone(),
            current_utf8: after.changed_line.clone(),
        };
        let plan = frame_diff(
            &self.snapshot.doc,
            &after.snapshot.doc,
            if linked {
                std::slice::from_ref(&hunk)
            } else {
                &[]
            },
            &|span| self.resolve(span),
            &|span| after.resolve(span),
        );
        assert!(plan.added_marks > 0 && plan.deleted_marks > 0);
        VisualDiffInput {
            before: self.snapshot.clone(),
            after: after.snapshot.clone(),
            plan: Arc::new(plan),
            banner: overlay_banner("Visual review", false),
        }
    }
}

fn wait_for<T>(
    visual: &mut VisualTestContext,
    canvas: &Entity<PreviewCanvas>,
    description: &str,
    mut probe: impl FnMut(&PreviewCanvas, &Window) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let callbacks = frame(visual);
        if let Some(result) = visual.update(|window, cx| probe(canvas.read(cx), window)) {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        if callbacks == 0 {
            // GPUI runs executor tasks to quiescence in frame(). Raster lanes
            // are OS threads and wake GPUI when they have output.
            std::thread::yield_now();
        }
    }
}

fn wait_for_install(
    visual: &mut VisualTestContext,
    canvas: &Entity<PreviewCanvas>,
    input: &VisualDiffInput,
    previous_serial: Option<u64>,
) -> u64 {
    wait_for(
        visual,
        canvas,
        "visual comparison installation",
        |view, _| {
            let diff = view.visual.as_ref()?;
            if previous_serial == Some(diff.serial)
                || !Arc::ptr_eq(&view.book.as_ref()?.snapshot, &input.after)
            {
                return None;
            }
            assert!(view.visual_diff_active());
            assert!(view.is_overlay_active());
            assert!(Arc::ptr_eq(&view.overlay_snapshot().unwrap(), &input.after));
            Some(diff.serial)
        },
    )
}

fn painted_images(
    engine: &RenderEngine,
    images: &Images,
    window: &Window,
    page: u32,
    paper: PaperColorMode,
) -> Option<Vec<Arc<RenderImage>>> {
    if engine.pending() || engine.unresolved_native_pages().any(|p| p == page) {
        return None;
    }
    let textures: Vec<_> = engine
        .visible_tiles(page)
        .filter(|&key| images.resident(key))
        .flat_map(|key| images.textures(key))
        .filter(|texture| window.has_image_atlas_entry(texture))
        .collect();
    let (dark, light) = textures
        .iter()
        .flat_map(|texture| {
            texture
                .as_bytes(0)
                .expect("painted BGRA frame")
                .as_chunks::<4>()
                .0
                .iter()
        })
        .filter(|pixel| pixel[3] == 255)
        .fold((0, 0), |(dark, light), pixel| {
            (
                dark + usize::from(pixel[0] < 96),
                light + usize::from(pixel[0] > 160),
            )
        });
    (dark > 0
        && light > 0
        && match paper {
            PaperColorMode::Standard => light > dark,
            PaperColorMode::DarkPaper => dark > light,
        })
    .then_some(textures)
}

fn wait_for_both_papers(
    visual: &mut VisualTestContext,
    canvas: &Entity<PreviewCanvas>,
    page: u32,
    paper: PaperColorMode,
) -> [Vec<Arc<RenderImage>>; 2] {
    wait_for(
        visual,
        canvas,
        "nonblank textures on both sides",
        |view, window| {
            let diff = view.visual.as_ref()?;
            let old = painted_images(
                &diff.before_engine,
                &diff.before_images,
                window,
                page,
                paper,
            )?;
            let new = painted_images(&view.engine, &view.images, window, page, paper)?;
            assert!(old.iter().all(|a| new.iter().all(|b| !Arc::ptr_eq(a, b))));
            assert!(diff.before_engine.stats().raster_count > 0);
            assert!(view.engine.stats().raster_count > 0);
            Some([old, new])
        },
    )
}
#[cfg(debug_assertions)]
fn click_control(visual: &mut VisualTestContext, selector: &'static str) {
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    assert!(bounds.size.width > Pixels::ZERO && bounds.size.height > Pixels::ZERO);
    visual.simulate_mouse_move(bounds.center(), None, Default::default());
    visual.simulate_click(bounds.center(), Default::default());
    frame(visual);
}

#[cfg(debug_assertions)]
const DIFF_LAYOUT_STEPS: [(DiffLayoutMode, Option<&str>); 3] = [
    (DiffLayoutMode::InPlace, None),
    (
        DiffLayoutMode::SideBySide,
        Some("preview-diff-side-by-side"),
    ),
    (DiffLayoutMode::InPlace, Some("preview-diff-in-place")),
];

#[cfg(debug_assertions)]
fn publish_live_at_width(
    visual: &mut VisualTestContext,
    canvas: &Entity<PreviewCanvas>,
    revision: &Revision,
    width: f32,
) {
    let width = gpui::px(width);
    visual.simulate_resize(gpui::size(width, gpui::px(480.)));
    visual.update(|_, cx| {
        canvas.update(cx, |view, cx| {
            view.nav.reduced = true;
            view.publish(Some(revision.snapshot.clone()));
            cx.notify();
        });
    });
    wait_for(visual, canvas, "live book at the pane width", |view, _| {
        (view.displayed_build() == Some(revision.snapshot.id) && view.area.body.size.width == width)
            .then_some(())
    });
}

#[cfg(debug_assertions)]
fn assert_diff_chrome(visual: &mut VisualTestContext, stacked: bool) -> Bounds<Pixels> {
    use typeditor_theme::{contracts::PANE_PADDING_X, tokens::FOCUS_CLEARANCE};

    let mut bounds = |id| {
        visual
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"))
    };
    let toolbar = bounds("preview-toolbar");
    let banner = bounds("preview-overlay-banner");
    let title = bounds("preview-overlay-title");
    let switch = bounds("preview-diff-layout");
    let in_place = bounds("preview-diff-in-place");
    let side_by_side = bounds("preview-diff-side-by-side");
    let export = bounds("preview-overlay-export");
    let exit = bounds("preview-overlay-exit");
    let rail = gpui::px(PANE_PADDING_X);
    let clearance = gpui::px(FOCUS_CLEARANCE);
    let bottom_rule = gpui::px(1.);

    assert_eq!(banner.top(), toolbar.bottom());
    assert_eq!(banner.left(), toolbar.left());
    assert_eq!(banner.right(), toolbar.right());
    assert_eq!(title.left() - banner.left(), rail);
    assert_eq!(banner.right() - exit.right(), rail);
    for control in [switch, in_place, side_by_side, export, exit] {
        assert!(control.left() - banner.left() >= clearance);
        assert!(banner.right() - control.right() >= clearance);
        assert!(control.top() - banner.top() >= clearance);
        assert!(banner.bottom() - bottom_rule - control.bottom() >= clearance);
    }
    assert!(side_by_side.left() - in_place.right() >= clearance);
    assert!(exit.left() - export.right() >= clearance);
    assert_eq!(export.center().y, exit.center().y);
    if stacked {
        assert_eq!(switch.left() - banner.left(), rail);
        assert!(switch.top() - export.bottom() >= clearance);
        assert!(switch.top() - exit.bottom() >= clearance);
    } else {
        assert_eq!(switch.center().y, export.center().y);
        assert!(export.left() - switch.right() >= clearance);
    }
    banner
}

#[cfg(debug_assertions)]
#[test]
fn diff_at_live_top_keeps_first_papers_below_the_localized_banner() {
    use typeditor_theme::{contracts::Locale, tokens::METRICS};

    let before = Revision::compile(1, "Copper moon", 4);
    let after = Revision::compile(2, "Violet dawn", 4);
    let comparison = before.compare(&after, true);
    for locale in [Locale::ZhCn, Locale::EnUs] {
        let tr = Arc::new(I18nBundle::builtin(locale));
        let locale = tr.locale();
        let mut input = comparison.clone();
        input.banner.title = tr.text(TextKey::DiffTitle).replace("{file}", ENTRY).into();
        input.banner.export_pdf_label = tr.text(TextKey::DiffExportPdf).into();
        input.banner.exit_label = tr.text(TextKey::ExitDiff).into();
        for (width, stacked) in [(800., false), (METRICS.preview_min_width, true)] {
            let (mut app, mut visual, canvas) = pending();
            canvas.update(&mut app, |view, _| {
                view.set_appearance(&Theme::new(view.mode), tr.clone(), true);
            });
            publish_live_at_width(&mut visual, &canvas, &before, width);
            canvas.update(&mut app, |view, cx| {
                assert_eq!(view.viewport().scroll_y, 0.);
                view.enter_visual_diff(input.clone(), cx);
            });
            wait_for_install(&mut visual, &canvas, &input, None);
            for (mode, selector) in DIFF_LAYOUT_STEPS {
                if let Some(selector) = selector {
                    click_control(&mut visual, selector);
                }
                frame(&mut visual);
                let banner = assert_diff_chrome(&mut visual, stacked);
                app.read(|cx| {
                    let view = canvas.read(cx);
                    let diff = view.visual.as_ref().unwrap();
                    assert_eq!(diff.mode, mode);
                    assert_eq!(view.viewport().scroll_y, 0., "{locale:?} {width} {mode:?}");
                    assert_eq!(banner.bottom(), view.area.body.top());
                    assert!(banner.bottom() <= view.area.paper.top());
                    let cards = diff
                        .index
                        .visible(&diff.plan, diff.mode, &view.nav, view.area.paper)
                        .cards;
                    let first = cards.first().expect("visible first paper");
                    let row = view.nav.layout.rect(0, view.viewport()).unwrap();
                    let row_top = f64::from(view.area.paper.top()) + row.y;
                    assert!((f64::from(first.top()) - row_top).abs() * view.nav.scale <= 0.5);
                    let first_row = cards.iter().take_while(|card| card.top() == first.top());
                    let columns = if mode == DiffLayoutMode::SideBySide {
                        2
                    } else {
                        1
                    };
                    assert_eq!(
                        first_row.clone().count(),
                        columns,
                        "{locale:?} {width} {mode:?}"
                    );
                    for card in first_row {
                        assert!(!card.is_empty());
                        assert!(banner.bottom() <= card.top());
                    }
                    if columns == 2 {
                        assert!(first.right() < cards[1].left());
                    }
                });
            }

            let geometry = |cx: &App| {
                let view = canvas.read(cx);
                (view.area.body, view.area.paper, view.viewport())
            };
            let before_zoom = app.read(geometry);
            let banner = visual.debug_bounds("preview-overlay-banner").unwrap();
            click_control(&mut visual, "preview-zoom-trigger");
            assert!(visual.debug_bounds("preview-zoom-surface").is_some());
            assert!(visual.debug_bounds("preview-overlay-banner").is_none());
            assert_eq!(app.read(geometry), before_zoom);
            visual.simulate_keystrokes("escape");
            frame(&mut visual);
            assert!(visual.debug_bounds("preview-zoom-surface").is_none());
            assert_eq!(visual.debug_bounds("preview-overlay-banner"), Some(banner));
            assert_eq!(app.read(geometry), before_zoom);
        }
    }
}

#[cfg(debug_assertions)]
#[test]
fn diff_landing_respects_top_boundary_and_preserves_mid_scroll_center() {
    use gpui::{px, size};
    use typeditor_theme::tokens::METRICS;

    let before = Revision::compile(1, "Copper moon", 6);
    let after = Revision::compile(2, "Violet dawn", 6);
    let input = before.compare(&after, true);
    let fraction = 0.75;
    for near_top in [true, false] {
        let (mut app, mut visual, canvas) = pending();
        publish_live_at_width(&mut visual, &canvas, &before, 800.);

        let set_scroll = |view: &mut PreviewCanvas, cx: &mut Context<PreviewCanvas>| {
            let viewport = view.viewport();
            let page = view.nav.layout.rect(0, viewport).unwrap();
            let dy = if near_top {
                1.0 - viewport.scroll_y
            } else {
                page.y + page.height * fraction - viewport.height / 2.
            };
            view.nav.scroll(0., dy, view.now());
            cx.notify();
        };
        let assert_center = |view: &PreviewCanvas| {
            let viewport = view.viewport();
            let page = view.nav.layout.rect(0, viewport).unwrap();
            let center = viewport.height / 2.;
            let max_scroll = view.nav.layout.extent(viewport).1 - viewport.height;
            assert!(viewport.scroll_y > 100. && viewport.scroll_y < max_scroll);
            assert!(page.y < center && center < page.y + page.height);
            assert_eq!(view.nav.current(), Some(1));
            let error_px = (page.y + page.height * fraction - center).abs() * view.nav.scale;
            assert!(error_px <= 0.5, "center moved by {error_px} device px");
            (viewport, page.height / viewport.scale())
        };

        canvas.update(&mut app, set_scroll);
        frame(&mut visual);
        let live_center = app.read(|cx| {
            let view = canvas.read(cx);
            if near_top {
                assert_eq!(view.viewport().scroll_y, 1.0);
                None
            } else {
                Some(assert_center(view))
            }
        });
        canvas.update(&mut app, |view, cx| {
            view.enter_visual_diff(input.clone(), cx)
        });
        wait_for_install(&mut visual, &canvas, &input, None);
        for (mode, selector) in DIFF_LAYOUT_STEPS {
            if let Some(selector) = selector {
                if near_top {
                    canvas.update(&mut app, set_scroll);
                    frame(&mut visual);
                    app.read(|cx| assert_eq!(canvas.read(cx).viewport().scroll_y, 1.0));
                }
                click_control(&mut visual, selector);
            }
            frame(&mut visual);
            app.read(|cx| {
                let view = canvas.read(cx);
                assert_eq!(view.visual.as_ref().unwrap().mode, mode);
                if let Some((live_viewport, live_height_pt)) = live_center {
                    let (viewport, height_pt) = assert_center(view);
                    match mode {
                        DiffLayoutMode::InPlace => {
                            assert!(height_pt > live_height_pt + 1.);
                            assert_eq!(viewport.zoom, live_viewport.zoom);
                        }
                        DiffLayoutMode::SideBySide => {
                            assert!((height_pt - live_height_pt).abs() < 0.5);
                            assert!(viewport.zoom < live_viewport.zoom);
                        }
                    }
                } else {
                    assert_eq!(view.viewport().scroll_y, 0.);
                }
            });
        }

        let wide_banner = assert_diff_chrome(&mut visual, false);
        let wide_viewport = app.read(|cx| canvas.read(cx).viewport());
        visual.simulate_resize(size(px(METRICS.preview_min_width), px(480.)));
        frame(&mut visual);
        frame(&mut visual);
        assert!(assert_diff_chrome(&mut visual, true).bottom() > wide_banner.bottom());
        app.read(|cx| {
            let view = canvas.read(cx);
            assert_eq!(view.area.body.size.width, px(METRICS.preview_min_width));
            if !near_top {
                let (viewport, _) = assert_center(view);
                assert!(viewport.zoom < wide_viewport.zoom);
                assert!(viewport.height < wide_viewport.height);
            } else {
                assert_eq!(view.viewport().scroll_y, 0.);
            }
        });
    }
}

#[test]
fn both_layouts_paint_before_and_after_in_each_theme_and_paper_mode() {
    let before = Revision::compile(1, "Copper moon", 1);
    let after = Revision::compile(2, "Violet dawn", 1);
    let input = before.compare(&after, true);
    for theme in [ThemeMode::Dark, ThemeMode::Light] {
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| {
            view.set_appearance(&Theme::new(theme), Arc::new(I18nBundle::default()), true);
            assert_eq!(view.diff_layout_mode(), DiffLayoutMode::InPlace);
            view.enter_visual_diff(input.clone(), cx);
        });
        wait_for_install(&mut visual, &canvas, &input, None);
        for layout in [
            DiffLayoutMode::InPlace,
            DiffLayoutMode::SideBySide,
            DiffLayoutMode::InPlace,
        ] {
            let selector = match layout {
                DiffLayoutMode::SideBySide => "preview-diff-side-by-side",
                DiffLayoutMode::InPlace => "preview-diff-in-place",
            };
            if app.read(|cx| canvas.read(cx).diff_layout_mode()) != layout {
                #[cfg(debug_assertions)]
                click_control(&mut visual, selector);
                #[cfg(not(debug_assertions))]
                {
                    let _ = selector;
                    canvas.update(&mut app, |view, cx| view.set_diff_layout_mode(layout, cx));
                }
            }
            app.read(|cx| assert_eq!(canvas.read(cx).diff_layout_mode(), layout));
            for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
                canvas.update(&mut app, |view, cx| {
                    view.command(PreviewCommand::SetPaper(paper));
                    cx.notify();
                });
                wait_for_both_papers(&mut visual, &canvas, 1, paper);
            }
        }
    }
}

#[cfg(debug_assertions)]
#[test]
fn only_linked_band_controls_and_body_emit_review_events() {
    use gpui::{Edges, Point, point, px, rgb};
    use typeditor_core::diff::PageBand;
    use typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH;

    let before = Revision::compile(1, "Copper moon", 1);
    let after = Revision::compile(2, "Violet dawn", 1);
    let linked = before.compare(&after, true);
    let unlinked = before.compare(&after, false);
    assert!(
        unlinked
            .plan
            .pages
            .iter()
            .flat_map(|page| &page.bands)
            .all(|band| !matches!(band, PageBand::Change { hunks, .. } if !hunks.is_empty()))
    );
    let expected_links = vec![BandHunkLink {
        path: PathBuf::from(ENTRY),
        hunk_id: HUNK_ID,
        line_hint_utf8: after.changed_line.start,
    }];
    let actions = [
        ("preview-band-keep", BandReviewAction::Keep),
        ("preview-band-revert", BandReviewAction::Revert),
        ("preview-band-comment", BandReviewAction::Comment),
    ];

    for layout in [DiffLayoutMode::InPlace, DiffLayoutMode::SideBySide] {
        let (mut app, mut visual, canvas) = pending();
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        canvas.update(&mut app, |view, cx| {
            view.nav.reduced = true;
            view.enter_visual_diff(linked.clone(), cx);
        });
        let serial = wait_for_install(&mut visual, &canvas, &linked, None);
        canvas.update(&mut app, |view, cx| view.set_diff_layout_mode(layout, cx));
        wait_for_both_papers(&mut visual, &canvas, 1, PaperColorMode::Standard);
        let banner = visual.debug_bounds("preview-overlay-banner").unwrap();
        let (body, band_id) = wait_for(&mut visual, &canvas, "clipped linked band", |view, _| {
            view.visual.as_ref()?.review.hits.iter().find_map(|hit| {
                let PageBand::Change { band_id, hunks, .. } =
                    &linked.plan.pages[hit.row].bands[hit.band]
                else {
                    panic!("an untouched band was interactive");
                };
                assert_eq!(hunks, &expected_links);
                assert_eq!(view.area.paper.intersect(&hit.bounds), hit.bounds);
                let body = Point {
                    x: hit.bounds.left() + px(8.),
                    y: hit.bounds.center().y,
                };
                (body.y > banner.bottom() + px(8.)).then_some((body, *band_id))
            })
        });

        visual.simulate_mouse_move(body, None, Default::default());
        frame(&mut visual);
        let bar = visual.debug_bounds("preview-band-review").unwrap();
        let buttons = actions.map(|(selector, _)| visual.debug_bounds(selector).unwrap());
        let paper = app.read(|cx| canvas.read(cx).area.paper);
        let well_right = paper.right() - px(SCROLLBAR_TRACK_WIDTH);
        let inset = px(4.);
        let gap = px(2.);
        assert_eq!(bar.size.height, px(32.));
        assert_eq!(buttons[0].left() - bar.left(), inset);
        assert_eq!(bar.right() - buttons[2].right(), inset);
        assert!(bar.left() >= paper.left() + inset);
        assert!(bar.right() <= well_right - inset);
        assert!(bar.top() >= paper.top().max(banner.bottom()) + inset);
        assert!(bar.bottom() <= paper.bottom() - inset);
        for button in &buttons {
            assert!(button.size.width >= px(24.));
            assert_eq!(button.size.height, px(24.));
            assert_eq!(button.top() - bar.top(), inset);
            assert_eq!(bar.bottom() - button.bottom(), inset);
        }
        for pair in buttons.windows(2) {
            assert_eq!(pair[1].left() - pair[0].right(), gap);
        }
        assert_eq!(
            bar.size.width,
            buttons
                .iter()
                .map(|button| button.size.width)
                .sum::<Pixels>()
                + 2. * (inset + gap)
        );

        // Frame padding and both gaps belong to the toolbar, not the diff beneath it.
        for pos in [
            point(buttons[0].center().x, bar.top() + inset * 0.5),
            point(buttons[0].right() + gap * 0.5, buttons[0].center().y),
            point(buttons[1].right() + gap * 0.5, buttons[1].center().y),
        ] {
            visual.simulate_mouse_move(pos, None, Default::default());
            visual.simulate_click(pos, Default::default());
            frame(&mut visual);
            assert_eq!(visual.debug_bounds("preview-band-review"), Some(bar));
            assert!(
                events.try_recv().is_err(),
                "toolbar whitespace emitted an event"
            );
        }

        for (selector, action) in actions {
            visual.simulate_mouse_move(point(px(2.), px(2.)), None, Default::default());
            frame(&mut visual);
            assert!(visual.debug_bounds(selector).is_none());
            visual.simulate_mouse_move(body, None, Default::default());
            frame(&mut visual);
            assert!(events.try_recv().is_err(), "hover emitted an event");
            click_control(&mut visual, selector);
            assert_eq!(
                events.try_recv().unwrap(),
                CanvasEvent::ReviewBandAction {
                    band_id,
                    hunks: expected_links.clone(),
                    action,
                }
            );
            assert!(
                events.try_recv().is_err(),
                "{selector} emitted a second event"
            );
        }
        for (selector, _) in actions {
            assert!(
                !visual
                    .debug_bounds(selector)
                    .is_some_and(|bounds| bounds.contains(&body))
            );
        }
        visual.simulate_mouse_move(body, None, Default::default());
        visual.simulate_click(body, Default::default());
        frame(&mut visual);
        assert_eq!(
            events.try_recv().unwrap(),
            CanvasEvent::JumpToBandHunk {
                path: expected_links[0].path.clone(),
                byte_offset: expected_links[0].line_hint_utf8,
            }
        );
        assert!(
            events.try_recv().is_err(),
            "body click emitted a second event"
        );

        // Selecting a band keeps its toolbar open when keyboard modality suppresses hover.
        visual.simulate_keystrokes("tab");
        let mut focus_seen = [false; 3];
        for _ in 0..64 {
            frame(&mut visual);
            let borders = visual.update(|window, cx| {
                let scale = window.scale_factor();
                let color = rgb(canvas.read(cx).surfaces.focus).into();
                let stroke = Edges::all(window.pixel_snap(px(1.)).scale(scale));
                let quads = window.painted_quads();
                buttons.map(|button| {
                    let bounds = window.pixel_snap_bounds(button).scale(scale);
                    quads.iter().any(|quad| {
                        quad.bounds == bounds
                            && quad.border_color == color
                            && quad.border_widths == stroke
                    })
                })
            });
            assert!(
                borders.iter().filter(|&&focused| focused).count() <= 1,
                "multiple review buttons painted focus in {layout:?}: {borders:?}"
            );
            if let Some(index) = borders.iter().position(|&focused| focused) {
                focus_seen[index] = true;
                assert_eq!(visual.debug_bounds("preview-band-review"), Some(bar));
                assert_eq!(
                    actions.map(|(selector, _)| visual.debug_bounds(selector)),
                    buttons.map(Some)
                );
                if focus_seen.iter().all(|&seen| seen) {
                    break;
                }
            }
            visual.update(|window, cx| window.focus_next(cx));
        }
        assert_eq!(focus_seen, [true; 3], "review focus borders in {layout:?}");

        canvas.update(&mut app, |view, cx| {
            view.enter_visual_diff(unlinked.clone(), cx);
            assert!(view.visual_diff_loading());
            assert!(
                !view.review_click(body, cx),
                "stale linked body remained active"
            );
        });
        wait_for_install(&mut visual, &canvas, &unlinked, Some(serial));
        wait_for_both_papers(&mut visual, &canvas, 1, PaperColorMode::Standard);
        visual.simulate_mouse_move(point(px(2.), px(2.)), None, Default::default());
        frame(&mut visual);
        visual.simulate_mouse_move(body, None, Default::default());
        frame(&mut visual);
        app.read(|cx| {
            let view = canvas.read(cx);
            assert_eq!(view.diff_layout_mode(), layout);
            assert!(view.visual.as_ref().unwrap().review.hits.is_empty());
        });
        assert!(visual.debug_bounds("preview-band-review").is_none());
        for (selector, _) in actions {
            assert!(
                visual.debug_bounds(selector).is_none(),
                "{selector} on an unlinked band"
            );
        }
        visual.simulate_mouse_move(body, None, Default::default());
        visual.simulate_click(body, Default::default());
        frame(&mut visual);
        assert!(
            events.try_recv().is_err(),
            "unlinked body click emitted an event"
        );
    }
}

#[test]
fn replacement_preserves_viewport_and_rapid_exit_restores_live_preview() {
    let before = Revision::compile(1, "Copper moon", 6);
    let after = Revision::compile(2, "Violet dawn", 6);
    let revised = Revision::compile(3, "Golden dusk", 6);
    let live = Revision::compile(4, "Live manuscript", 6);
    let initial = before.compare(&after, true);
    let replacement = before.compare(&revised, true);
    let (mut app, mut visual, canvas) = pending();
    let mut events = app.events::<CanvasEvent, _>(&canvas);

    canvas.update(&mut app, |view, cx| {
        view.nav.reduced = true;
        view.publish(Some(live.snapshot.clone()));
        cx.notify();
    });
    wait_for(&mut visual, &canvas, "live book", |view, _| {
        (view.displayed_build() == Some(live.snapshot.id)).then_some(())
    });
    let live_viewport = canvas.update(&mut app, |view, cx| {
        view.command(PreviewCommand::Zoom(0.9));
        view.nav.scroll(0., 320., view.now());
        cx.notify();
        view.viewport()
    });

    canvas.update(&mut app, |view, cx| {
        view.enter_visual_diff(initial.clone(), cx)
    });
    let serial = wait_for_install(&mut visual, &canvas, &initial, None);
    canvas.update(&mut app, |view, cx| {
        view.set_diff_layout_mode(DiffLayoutMode::SideBySide, cx);
        view.command(PreviewCommand::Zoom(1.2));
        view.command(PreviewCommand::Jump(PagePosition {
            page_1based: 6,
            x_pt: 0.,
            y_pt: 0.,
        }));
        cx.notify();
    });
    let diff_viewport = app.read(|cx| canvas.read(cx).viewport());
    assert!(diff_viewport.scroll_y > 2. * diff_viewport.height);
    let page = app.read(|cx| canvas.read(cx).current_page().unwrap());
    assert_eq!(page, 6);
    let comparison_textures =
        wait_for_both_papers(&mut visual, &canvas, page, PaperColorMode::Standard);

    let updated_banner = overlay_banner("Updated during preparation", true);
    canvas.update(&mut app, |view, cx| {
        view.enter_visual_diff(replacement.clone(), cx);
        assert_eq!(view.visual.as_ref().unwrap().serial, serial);
        assert!(Arc::ptr_eq(
            &view.overlay_snapshot().unwrap(),
            &replacement.after
        ));
        view.update_overlay_banner(updated_banner.clone(), cx);
    });
    wait_for_install(&mut visual, &canvas, &replacement, Some(serial));
    app.read(|cx| {
        let view = canvas.read(cx);
        assert_eq!(view.diff_layout_mode(), DiffLayoutMode::SideBySide);
        assert_eq!(view.overlay.as_ref().unwrap().banner, updated_banner);
        assert_eq!(view.current_page(), Some(page));
        assert_eq!(view.viewport().zoom, diff_viewport.zoom);
        assert!((view.viewport().scroll_y - diff_viewport.scroll_y).abs() <= 0.5);
    });
    let replacement_textures =
        wait_for_both_papers(&mut visual, &canvas, page, PaperColorMode::Standard);
    wait_for(
        &mut visual,
        &canvas,
        "replaced atlas entries to retire",
        |_, window| retired(&comparison_textures, window).then_some(()),
    );

    let mut stale_a = initial;
    stale_a.after = Arc::new(stale_a.after.as_ref().clone());
    let stale_a_weak = Arc::downgrade(&stale_a.after);
    let mut stale_b = replacement;
    stale_b.after = Arc::new(stale_b.after.as_ref().clone());
    let stale_b_weak = Arc::downgrade(&stale_b.after);
    canvas.update(&mut app, |view, cx| {
        view.enter_visual_diff(stale_a, cx);
        view.enter_visual_diff(stale_b, cx);
        assert!(view.visual_diff_loading());
        view.exit_overlay(cx);
        view.exit_overlay(cx);
    });
    wait_for(
        &mut visual,
        &canvas,
        "live restoration and canceled comparison retirement",
        |view, window| {
            (stale_a_weak.strong_count() == 0
                && stale_b_weak.strong_count() == 0
                && view.displayed_build() == Some(live.snapshot.id)
                && retired(&replacement_textures, window))
            .then_some(())
        },
    );
    app.read(|cx| {
        let view = canvas.read(cx);
        assert!(!view.visual_diff_active());
        assert!(!view.is_overlay_active());
        assert!(view.overlay_snapshot().is_none());
        assert!(Arc::ptr_eq(
            &view.book.as_ref().unwrap().snapshot,
            &live.snapshot
        ));
        assert_eq!(view.viewport().zoom, live_viewport.zoom);
        assert!((view.viewport().scroll_y - live_viewport.scroll_y).abs() <= 0.5);
    });
    assert_eq!(events.try_recv().unwrap(), CanvasEvent::OverlayExited);
    assert!(events.try_recv().is_err());
}

fn retired(textures: &[Vec<Arc<RenderImage>>; 2], window: &Window) -> bool {
    // Keeping the handles alive makes this check depend on explicit atlas eviction.
    textures
        .iter()
        .flatten()
        .all(|image| !window.has_image_atlas_entry(image))
}

#[test]
fn close_and_release_project_retire_both_atlases_and_cancel_pending_installation() {
    let before = Revision::compile(1, "Copper moon", 1);
    let after = Revision::compile(2, "Violet dawn", 1);
    let initial = before.compare(&after, true);
    for close in [false, true] {
        let (mut app, mut visual, canvas) = pending();
        let mut events = app.events::<CanvasEvent, _>(&canvas);
        canvas.update(&mut app, |view, cx| {
            view.command(PreviewCommand::Zoom(1.));
            view.enter_visual_diff(initial.clone(), cx)
        });
        wait_for_install(&mut visual, &canvas, &initial, None);
        let textures = wait_for_both_papers(&mut visual, &canvas, 1, PaperColorMode::Standard);

        let mut pending_input = initial.clone();
        pending_input.after = Arc::new(pending_input.after.as_ref().clone());
        let canceled = Arc::downgrade(&pending_input.after);
        visual.update(|window, cx| {
            canvas.update(cx, |view, cx| {
                view.enter_visual_diff(pending_input, cx);
                if close {
                    view.close(window, cx);
                } else {
                    view.release_project();
                }
                // Keep the test window open and repaint it without the old
                // project, as the host does when it removes a closed pane.
                cx.notify();
            });
        });
        if close {
            // Close unregisters extra batches on the executor's one-millisecond timer.
            visual.run_until_parked();
            let batches = textures
                .iter()
                .map(Vec::len)
                .sum::<usize>()
                .div_ceil(images::RETIRE_BATCH);
            for _ in 0..batches {
                app.executor().advance_clock(Duration::from_millis(1));
                frame(&mut visual);
            }
            visual.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
        let operation = if close { "close" } else { "release_project" };
        wait_for(
            &mut visual,
            &canvas,
            &format!("{operation} to discard the pending snapshot"),
            |_, _| (canceled.strong_count() == 0).then_some(()),
        );
        wait_for(
            &mut visual,
            &canvas,
            &format!("{operation} to retire both sets of atlas entries"),
            |view, window| {
                (retired(&textures, window) && (close || view.stats().used() == 0)).then_some(())
            },
        );
        app.read(|cx| {
            let view = canvas.read(cx);
            assert!(!view.is_overlay_active());
            assert!(!view.visual_diff_active());
            assert!(view.overlay_snapshot().is_none());
            assert!(view.book.is_none());
            assert!(view.builds.wanted.is_none());
            assert_eq!(view.stats().resident_cpu, 0);
            assert_eq!(view.stats().gpu_logical, 0);
        });
        assert!(
            events.try_recv().is_err(),
            "project teardown emitted an exit event"
        );
    }
}
