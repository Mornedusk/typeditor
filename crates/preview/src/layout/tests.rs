use super::*;
use crate::contracts::*;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use typeditor_core::contracts::{
    BuildId, PageIndex, PageMeta, PagePosition, PagedDocument, PreviewSnapshot, ViewEpoch,
};
use typst_layout::Page;
use typst_library::{
    foundations::{Content, Smart},
    layout::{Abs, Frame, FrameItem, Point, Size},
    visualize::{Color, Geometry},
};

fn plan(page: &Page, digest: [u8; 32], bucket: i16, thumbnail: bool) -> Option<RasterKey> {
    raster::OutputPlan::new(page).key(digest, bucket, thumbnail)
}

fn page(w: f64, h: f64, color: Color) -> Page {
    Page {
        frame: Frame::hard(Size::new(Abs::pt(w), Abs::pt(h))),
        fill: Smart::Custom(Some(color.into())),
        bleed: Default::default(),
        numbering: None,
        supplement: Content::empty(),
        number: 1,
    }
}

fn snapshot(generation: u64, book: Vec<Page>) -> Arc<PreviewSnapshot> {
    let meta = book
        .iter()
        .map(|p| PageMeta {
            width_pt: p.frame.width().to_pt(),
            height_pt: p.frame.height().to_pt(),
            structural_hash: 42, // Force candidate collisions.
        })
        .collect::<Vec<_>>();
    Arc::new(PreviewSnapshot {
        id: BuildId::new(1, generation),
        doc: Arc::new(PagedDocument::new(
            book.into_iter().collect(),
            Default::default(),
        )),
        pages: Arc::new(PageIndex::new(meta).unwrap()),
        source_map: Arc::default(),
        outline: Arc::default(),
        diagnostics: Arc::default(),
        compile_ms: 0.,
        is_incremental: false,
    })
}

#[test]
fn dpi_and_fallback_are_bounded() {
    assert_eq!(dpi_bucket(0.75, 1.), 0);
    assert_eq!(dpi_bucket(0.75, 2.), 4);
    let sheet = page(595., 842., Color::WHITE);
    let key = plan(&sheet, [0; 32], 32, false).unwrap();
    assert!(key.dpi_bucket < 32);
    assert!(key.tile_rect.byte_len().unwrap() <= 32 << 20);
    let thumb = plan(&sheet, [0; 32], 32, true).unwrap();
    assert!(thumb.tile_rect.height <= 160);
    assert!(plan(&page(5., 0., Color::WHITE), [0; 32], 5, false).is_none());
}

#[test]
fn a4_at_actual_size_renders_at_the_requested_hidpi_bucket() {
    let sheet = page(595., 842., Color::WHITE);
    for scale in [1., 1.25, 1.5, 2.] {
        let bucket = dpi_bucket(1., scale);
        let key = plan(&sheet, [0; 32], bucket, false).unwrap();
        assert_eq!(key.dpi_bucket, bucket);
    }
    let bucket = dpi_bucket(1., 2.);
    assert_eq!(bucket, 6);
    let key = plan(&sheet, [0; 32], bucket, false).unwrap();
    let (actual, buffer) =
        raster::render(&sheet, key, PaperColorMode::Standard, &false.into()).unwrap();
    assert_eq!(actual.dpi_bucket, 6);
    assert_eq!((buffer.width(), buffer.height()), (1683, 2382));
}

fn mixed(n: usize) -> Arc<PageIndex> {
    let mut seed = 1428u64;
    let mut random = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as u32
    };
    let pages = (0..n)
        .map(|i| PageMeta {
            width_pt: 200. + (random() % 5400) as f64 / 8.,
            height_pt: if i % 53 == 0 {
                0.
            } else {
                350. + (random() % 6000) as f64 / 8.
            },
            structural_hash: i as u64,
        })
        .collect::<Vec<_>>();
    Arc::new(PageIndex::new(pages).unwrap())
}

fn modes() -> [PreviewViewMode; 2] {
    [
        PreviewViewMode::SingleContinuous,
        PreviewViewMode::TwoPageSpread,
    ]
}

fn viewport(mode: PreviewViewMode) -> Viewport {
    Viewport {
        mode,
        width: 900.,
        height: 701.,
        zoom: 1.125,
        ..Default::default()
    }
}

#[test]
fn randomized_3000_mixed_paper_matches_linear_rows() {
    let pages = mixed(3000);
    let index = LayoutIndex::new(pages.clone());
    let mut seed = 0x1428u32;
    let mut unit = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(seed) / f64::from(u32::MAX)
    };
    for (mode, stride) in modes().into_iter().zip([1, 2]) {
        for _ in 0..320 {
            let mut view = viewport(mode);
            view.zoom = 0.04 + unit() * 7.;
            let extent = index.extent(view);
            view.scroll_y = unit() * (extent.1 + 500.);
            view.scroll_x = unit() * (extent.0 - view.width).max(0.);
            view.height = unit() * 1500. + 1.;
            let mut top = 24.;
            let mut widest = 0_f64;
            let mut expected = Vec::new();
            let mut actual_pages = Vec::new();
            let s = view.zoom * 96. / 72.;
            for i in (0..3000).step_by(stride) {
                let w =
                    pages.widths[i..i + stride].iter().sum::<f64>() * s + 16. * (stride - 1) as f64;
                widest = widest.max(w);
                let h = pages.heights[i..i + stride]
                    .iter()
                    .copied()
                    .fold(0., f64::max)
                    * s;
                if top + h > view.scroll_y && top < view.scroll_y + view.height {
                    expected.extend(i..i + stride);
                    let mut x = (extent.0.max(view.width) - w) / 2. - view.scroll_x;
                    for j in i..i + stride {
                        let w = pages.widths[j] * s;
                        let h = pages.heights[j] * s;
                        let rect = index.rect(j, view).unwrap();
                        assert!(
                            (rect.x - x).abs() < 1e-7
                                && (rect.y - (top - view.scroll_y)).abs() < 1e-6
                        );
                        if x < view.width && x + w > 0. && h > 0. && top + h > view.scroll_y {
                            actual_pages.push((j + 1) as u32)
                        }
                        x += w + 16.;
                    }
                }
                top += h + 16.;
            }
            assert!(
                (extent.1 - (top + 8.)).abs() < 1e-6 && (extent.0 - (widest + 48.)).abs() < 1e-7
            );
            assert!(index.visible(view).eq(expected));
            assert!(
                index
                    .visible_pages(view, 3)
                    .iter()
                    .map(|p| p.page_1based)
                    .eq(actual_pages)
            );
        }
    }
}

#[test]
fn empty_zero_height_gap_and_unpaired_tail() {
    for mode in modes() {
        let view = viewport(mode);
        let empty = LayoutIndex::new(mixed(0));
        assert!(empty.visible(view).is_empty());
        assert_eq!(empty.current_page(view), None);
        assert_eq!(empty.extent(view), (0., 0.));
        let zero = LayoutIndex::new(mixed(1));
        assert!(zero.visible_pages(view, 0).is_empty());
        assert_eq!(zero.hit_test(view, 450., 24.), None);
        let layout = LayoutIndex::new(mixed(5));
        let v = Viewport {
            width: 4000.,
            height: 12000.,
            ..view
        };
        let last = layout.rect(4, v).unwrap();
        assert!((last.x + last.width / 2. - 2000.).abs() < 1e-8);
        assert!(layout.rect(5, v).is_none());
        assert!(layout.hit_test(v, 2000., last.y - 8.).is_none());
        assert!(layout.hit_test(v, 2000., last.y + last.height).is_none());
        assert_eq!(layout.hit_test(v, 2000., last.y).unwrap().page_1based, 5);
        if mode == PreviewViewMode::TwoPageSpread {
            let a = layout.rect(2, v).unwrap();
            let b = layout.rect(3, v).unwrap();
            assert_eq!(a.y, b.y);
            assert_eq!(a.x + a.width + 16., b.x);
            assert!(layout.hit_test(v, b.x - 8., b.y + 1.).is_none());
        }
    }
}

#[test]
fn last_page_device_round_trip_and_pointer_zoom() {
    let index = LayoutIndex::new(mixed(3000));
    for mode in modes() {
        let target = PagePosition {
            page_1based: 3000,
            x_pt: 100.25,
            y_pt: 303.5,
        };
        let v = index.place(viewport(mode), target, 351.25, 440.75);
        for dpi in [1., 1.25, 2.] {
            let (x, y) = index.point(v, target).unwrap();
            let (dx, dy) = (x * dpi, y * dpi);
            assert_eq!(index.hit_test(v, dx / dpi, dy / dpi), Some(target));
            let next = index.zoom_at(v, 14.823, x, y);
            let (sx, sy) = index.point(next, target).unwrap();
            assert!((sx - x).abs() < 1e-7 && (sy - y).abs() < 1e-7);
            let pos = index.hit_test(next, x, y).unwrap();
            assert_eq!(pos.page_1based, 3000);
            assert!((pos.x_pt - target.x_pt).abs() < 1e-8 && (pos.y_pt - target.y_pt).abs() < 1e-8);
            assert!(
                index
                    .visible_pages(next, dpi_bucket(next.zoom, dpi))
                    .iter()
                    .any(|p| p.page_1based == 3000)
            );
        }
    }
}

#[test]
fn anchor_precedence_and_tail_deletion() {
    let from = LayoutIndex::new(mixed(3000));
    let v = Viewport {
        width: 120.,
        height: 120.,
        zoom: 3.,
        ..Default::default()
    };
    let target = PagePosition {
        page_1based: 3000,
        x_pt: 100.,
        y_pt: 120.,
    };
    let v = from.place(v, target, 60., 60.);
    let anchor = from.anchor(v, 60., 60.).unwrap();
    let to = LayoutIndex::new(mixed(93));
    let source = PagePosition {
        page_1based: 32,
        ..target
    };
    let next = Viewport {
        mode: PreviewViewMode::TwoPageSpread,
        ..v
    };
    let restored = to.restore(next, anchor, Some(source), Some(28));
    assert_eq!(to.hit_test(restored, 60., 60.), Some(source));
    let restored = to.restore(next, anchor, None, Some(28));
    let hit = to.hit_test(restored, 60., 60.).unwrap();
    assert_eq!(hit.page_1based, 28);
    let a = from.rect(2999, v).unwrap();
    let b = to.rect(27, restored).unwrap();
    assert!(((60. - a.y) / a.height - (60. - b.y) / b.height).abs() < 1e-8);
    let restored = to.restore(next, anchor, None, None);
    assert_eq!(to.current_page(restored), Some(93));
    let fit = to.fit_zoom(next, 28, true);
    let fitted = Viewport { zoom: fit, ..next };
    let left = to.rect(26, fitted).unwrap();
    let right = to.rect(27, fitted).unwrap();
    assert!(left.width + right.width + 16. <= next.width - 48. + 1e-8);
    assert!(left.height.max(right.height) <= next.height - 48. + 1e-8);
}

fn decorated(offset: usize, color: Color) -> Page {
    use typst::{
        model::{Destination, Url},
        syntax::{Source, Span},
    };
    let mut p = page(32., 32., Color::WHITE);
    let span = if offset == 0 {
        Span::detached()
    } else {
        Source::detached("shape").root().span()
    };
    let size = Size::splat(Abs::pt(12.));
    p.frame.push(
        Point::zero(),
        FrameItem::Shape(Geometry::Rect(size).filled(color), span),
    );
    let url = Url::new(format!("https://example.org/{offset}")).unwrap();
    p.frame
        .push(Point::zero(), FrameItem::Link(Destination::Url(url), size));
    p
}

#[test]
fn digest_tracks_drawing_and_excludes_metadata() {
    let light = PaperColorMode::Standard;
    let a = decorated(0, Color::BLUE);
    let mut b = decorated(513, Color::BLUE);
    b.number = 77;
    let digest = visual_digest(&a, light);
    assert_eq!(digest, visual_digest(&b, light));
    assert_ne!(digest, visual_digest(&a, PaperColorMode::DarkPaper));
    assert_ne!(digest, visual_digest(&decorated(0, Color::RED), light));
    b.frame.translate(Point::new(Abs::pt(1.), Abs::zero()));
    assert_ne!(digest, visual_digest(&b, light));
    let mut c = a.clone();
    c.fill = Smart::Custom(None);
    assert_ne!(digest, visual_digest(&c, light));
    c = a.clone();
    c.frame.set_size(Size::splat(Abs::pt(33.)));
    assert_ne!(digest, visual_digest(&c, light));
}

fn draw(page: &Page, paper: PaperColorMode) -> BgraBuffer {
    let key = plan(page, visual_digest(page, paper), 0, false).unwrap();
    raster::render(page, key, paper, &false.into()).unwrap().1
}

#[test]
fn dark_paper_preserves_photos_and_vector_colors() {
    use typst::{
        foundations::Bytes,
        syntax::Span,
        visualize::{Image, PixelEncoding, PixelFormat, RasterImage},
    };
    let mut p = decorated(0, Color::RED);
    let format = PixelFormat {
        encoding: PixelEncoding::Rgb8,
        width: 1,
        height: 1,
    };
    let img = RasterImage::plain(Bytes::new(vec![90, 80, 66]), format).unwrap();
    p.frame.push(
        Point::splat(Abs::pt(16.)),
        FrameItem::Image(
            Image::plain(img),
            Size::splat(Abs::pt(8.)),
            Span::detached(),
        ),
    );
    let day = draw(&p, PaperColorMode::Standard);
    let night = draw(&p, PaperColorMode::DarkPaper);
    let sample = |image: &BgraBuffer, i: usize| {
        <&[u8; 4]>::try_from(&image.pixels()[i * 132..i * 132 + 4])
            .copied()
            .unwrap()
    };
    assert_eq!(sample(&day, 20), [66, 80, 90, 255]);
    assert_eq!(sample(&day, 20), sample(&night, 20));
    assert_eq!(sample(&day, 3), sample(&night, 3));
    assert_eq!(sample(&day, 30), [255; 4]);
    assert_eq!(sample(&night, 30), [31, 31, 31, 255]);
    assert_eq!(p.fill_or_white(), Some(Color::WHITE.into()));
}

#[test]
fn premultiplied_conversion_transparent_and_fractional() {
    for (mut pixel, want) in [
        ([0, 0, 0, 0], [0, 0, 0, 0]),
        ([34, 17, 99, 255], [99, 17, 34, 255]),
        ([64, 32, 128, 128], [254, 63, 127, 128]),
    ] {
        swap_rgba_pa_to_bgra(&mut pixel);
        assert_eq!(pixel, want);
    }
    let p = page(2., 2., Color::from_u8(250, 110, 50, 128));
    let pixels = draw(&p, PaperColorMode::Standard);
    assert_eq!(&pixels.pixels()[..4], &[49, 109, 249, 128]);
}

fn demand(doc: &PreviewSnapshot, epoch: u64, pages: impl IntoIterator<Item = u32>) -> RenderDemand {
    RenderDemand {
        build_id: doc.id,
        view_epoch: ViewEpoch(epoch),
        visible: pages
            .into_iter()
            .map(|page_1based| VisiblePage {
                page_1based,
                region: TileRect {
                    x: 0,
                    y: 0,
                    width: 5,
                    height: 5,
                },
            })
            .collect(),
        target_page: None,
        bucket: 0,
        velocity: 0.,
        paper: PaperColorMode::Standard,
    }
}

fn invariant(s: RenderStats) {
    assert!(
        s.used() <= s.budget && s.thumbnails <= s.budget / 10,
        "{s:?}"
    );
    assert!(s.ready_items <= 8 && s.queued <= 64 && s.active_workers <= s.total_workers);
}

fn until(engine: &mut RenderEngine, mut done: impl FnMut(&mut RenderEngine) -> bool) {
    let start = Instant::now();
    loop {
        engine.begin_frame();
        engine.pump();
        invariant(engine.stats());
        if done(engine) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "timeout: {:?}",
            engine.stats()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn settle(engine: &mut RenderEngine) -> Vec<ReadyRaster> {
    let mut results = Vec::new();
    until(engine, |engine| {
        while let Some(out) = engine.take_ready(raster::MAX_BYTES) {
            results.push(out);
            invariant(engine.stats());
        }
        !engine.pending()
    });
    results
}

#[test]
fn changing_worker_count_preserves_running_jobs_and_limits_new_dispatch() {
    let mut engine = RenderEngine::try_default().unwrap();
    let book = snapshot(
        1,
        (1..=12)
            .map(|n| page(n as f64, 12., Color::WHITE))
            .collect(),
    );
    engine.publish(Some(book.clone()));
    until(&mut engine, |e| e.indexed());
    engine.set_pressure(true);
    engine.set_worker_count(usize::MAX);
    assert_eq!(RenderEngine::worker_count_range(), 1..=2);
    engine.demand(demand(&book, 1, 1..=6), &[]);
    engine.pump();
    assert_eq!(engine.stats().active_workers, 2);
    let reserved = engine.stats().reserved;
    engine.set_worker_count(0);
    assert_eq!(engine.stats().reserved, reserved);
    invariant(engine.stats());
    let mut pages = Vec::new();
    until(&mut engine, |e| {
        if e.stats().ready_items > 0 {
            assert_eq!(e.stats().total_workers, 1);
            assert!(e.stats().active_workers <= 1);
        }
        while let Some(out) = e.take_ready(raster::MAX_BYTES) {
            pages.push(out.page_1based);
        }
        !e.pending()
    });
    pages.sort_unstable();
    assert_eq!(pages, [1, 2, 3, 4, 5, 6]);
    assert_eq!(engine.stats().reserved, 0);
    assert_eq!(engine.stats().stale_drops, 0);
    engine.demand(demand(&book, 2, 7..=12), &[]);
    engine.pump();
    assert_eq!(engine.stats().active_workers, 1);
    engine.set_worker_count(2);
    engine.pump();
    assert_eq!(engine.stats().active_workers, 2);
    assert_eq!(settle(&mut engine).len(), 6);
    assert_eq!(engine.stats().raster_count, 12);
}

#[test]
fn editing_one_page_with_forced_structural_collision_reuses_all_others() {
    let mut engine = RenderEngine::new(256).unwrap();
    let sheets = (0..3000)
        .map(|i| page(10. + (i % 71) as f64, 10. + (i / 71) as f64, Color::WHITE))
        .collect::<Vec<_>>();
    let mut changed = sheets.clone();
    let before = snapshot(1, sheets);
    let visible = [1, 1428, 3000];
    engine.publish(Some(before.clone()));
    engine.demand(demand(&before, 1, visible), &[]);
    let first = settle(&mut engine);
    assert!(first.len() >= 3 && first.len() <= 7);
    let old = engine.stats().raster_count;
    let identities = (1..=3000)
        .map(|page| engine.digest(page).unwrap())
        .collect::<Vec<_>>();
    let previous = engine.lookup(3000, 0, false).unwrap();
    changed[1427].fill = Smart::Custom(Some(Color::RED.into()));
    let after = snapshot(2, changed);
    engine.publish(Some(after.clone()));
    engine.demand(demand(&after, 2, visible), &[]);
    let results = settle(&mut engine);
    let changed_pages = (1..=3000)
        .filter(|&page| engine.digest(page).unwrap() != identities[page as usize - 1])
        .collect::<Vec<_>>();
    assert_eq!(changed_pages, [1428]);
    assert_eq!(engine.stats().raster_count - old, 1);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].page_1based, 1428);
    assert_eq!(engine.lookup(3000, 0, false), Some(previous));
}

#[test]
fn moved_duplicate_pages_and_pure_span_changes_cost_zero_new_rasters() {
    let mut engine = RenderEngine::new(256).unwrap();
    let sheet = decorated(0, Color::BLACK);
    let a = snapshot(1, vec![sheet.clone(); 3]);
    engine.publish(Some(a.clone()));
    engine.demand(demand(&a, 1, 1..=3), &[]);
    let old = settle(&mut engine);
    assert_eq!(old.len(), 1);
    let identity = engine.digest(2).unwrap();
    let b = snapshot(2, vec![decorated(345, Color::BLACK); 6]);
    engine.publish(Some(b.clone()));
    engine.demand(demand(&b, 2, 1..=6), &[]);
    assert!(settle(&mut engine).is_empty());
    assert_eq!(engine.stats().raster_count, 1);
    assert_eq!(engine.nearest(identity, 5), Some(5));
    assert_eq!(engine.nearest(identity, 3000), Some(6));
    assert_eq!(engine.lookup(6, 0, false).unwrap().key, old[0].key);
}

#[test]
fn bounded_queue_drops_running_and_ready_work_on_epoch_change() {
    let mut engine = RenderEngine::new(256).unwrap();
    let doc = snapshot(
        1,
        (1..=120)
            .map(|i| page(i as f64, 16., Color::WHITE))
            .collect(),
    );
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let mut d = demand(&doc, 1, 1..=110);
    d.target_page = Some(120);
    engine.demand(d, &[]);
    engine.pump();
    assert_eq!(engine.stats().active_workers + engine.stats().queued, 64);
    engine.demand(demand(&doc, 2, 1..=100), &[]);
    until(&mut engine, |e| e.stats().ready_items == 8);
    assert!(engine.stats().stale_drops > 0);
    assert!(engine.take_ready(1).is_none());
    engine.demand(demand(&doc, 3, [120]), &[]);
    assert_eq!(engine.stats().ready, 0);
    engine.demand(demand(&doc, 1, [15]), &[]);
    let fresh = settle(&mut engine);
    assert!(
        fresh
            .iter()
            .all(|r| r.view_epoch == ViewEpoch(3) && r.page_1based >= 118)
    );
    assert_eq!(fresh.len(), 3);
    assert!(engine.stats().stale_drops >= 9);
    engine.publish(None);
    assert!(engine.stats().retiring > 0);
    assert_eq!(engine.stats().resident_cpu, 0);
    while let Some(key) = engine.take_retired() {
        engine.ack_retired(key)
    }
    assert_eq!(engine.stats().used(), 0);
}

fn charge(id: u32, edge: u32, thumbnail: bool) -> cache::Charge {
    let mut digest = [0; 32];
    digest[..4].copy_from_slice(&id.to_le_bytes());
    cache::Charge::new(
        RasterKey {
            page_digest: digest,
            dpi_bucket: 0,
            tile_rect: TileRect {
                x: 0,
                y: 0,
                width: edge,
                height: edge,
            },
        },
        thumbnail,
    )
    .unwrap()
}

fn enter(cache: &mut cache::Cache, c: cache::Charge) {
    assert!(cache.reserve(c));
    let used = cache.stats.used();
    invariant(cache.stats);
    cache.finish(c, Some(c));
    assert_eq!(cache.stats.used(), used);
    invariant(cache.stats);
    cache.dequeue(c, true);
    assert_eq!(cache.stats.used(), used);
    invariant(cache.stats);
}

#[test]
fn charged_until_retirement_ack_and_lru_respects_pins() {
    let mut cache = cache::Cache::new(1);
    assert_eq!(cache.stats.budget, 192 << 20);
    for id in 0..23 {
        enter(&mut cache, charge(id, 1024, false));
    }
    let last = charge(23, 1024, false);
    assert!(!cache.reserve(last));
    assert!(!cache.has_events());
    cache.begin_frame();
    assert!(cache.pin(charge(0, 1024, false).key));
    let used = cache.stats.used();
    assert!(!cache.reserve(last));
    let retiring = cache.take_retired().unwrap();
    assert_eq!(retiring, charge(1, 1024, false).key);
    assert!(!cache.pin(retiring));
    assert_eq!(used, cache.stats.used());
    assert!(!cache.reserve(last));
    assert!(!cache.has_events());
    cache.ack(retiring);
    cache.ack(retiring);
    enter(&mut cache, last);
    assert_eq!(used, cache.stats.used());
    cache.retire_all();
    assert_eq!(cache.stats.retiring, used);
    while let Some(key) = cache.take_retired() {
        cache.ack(key)
    }
    assert_eq!(cache.stats.used(), 0);
}

#[test]
fn shrinking_budget_waits_for_ack_and_rejects_admission() {
    let mut cache = cache::Cache::new(999);
    assert_eq!(cache.stats.budget, 384 << 20);
    for id in 0..40 {
        enter(&mut cache, charge(id, 1024, false));
    }
    cache.begin_frame();
    cache.set_budget(192);
    assert_eq!(cache.stats.budget, 384 << 20);
    assert!(!cache.reserve(charge(41, 16, false)));
    while cache.shrinking() {
        cache.maintain();
        assert!(cache.has_events());
        while let Some(key) = cache.take_retired() {
            cache.ack(key);
            invariant(cache.stats)
        }
    }
    assert_eq!(cache.stats.budget, 192 << 20);
    assert!(cache.stats.used() <= 192 << 20);
}

#[test]
fn thumbnails_have_a_hard_cap_and_cancellation_returns_credit() {
    let mut cache = cache::Cache::new(256);
    for id in 0..256 {
        let c = charge(id, 160, true);
        if !cache.reserve(c) {
            break;
        }
        cache.finish(c, Some(c));
        cache.dequeue(c, true);
        invariant(cache.stats);
    }
    assert!(cache.stats.thumbnails > 25 << 20);
    assert!(!cache.reserve(charge(300, 160, true)));
    cache.begin_frame();
    cache.retire_all();
    assert_eq!(cache.stats.thumbnails, cache.stats.retiring);
    while let Some(key) = cache.take_retired() {
        cache.ack(key)
    }
    let c = charge(1, 144, true);
    assert!(cache.reserve(c));
    cache.finish(c, None);
    assert_eq!(cache.stats.used(), 0);
    assert_eq!(cache.stats.thumbnails, 0);
    assert!(cache.reserve(c));
    cache.finish(c, Some(c));
    cache.dequeue(c, false);
    assert_eq!(cache.stats.used(), 0);
    assert_eq!(cache.stats.thumbnails, 0);
}

#[test]
fn fast_scroll_suspends_neighbors_then_resumes_and_allows_thumbnails() {
    let mut engine = RenderEngine::new(256).unwrap();
    let doc = snapshot(
        1,
        (1..=12)
            .map(|i| page(i as f64, 16., Color::WHITE))
            .collect(),
    );
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let mut d = demand(&doc, 1, [6]);
    d.velocity = -3.5;
    let start = Instant::now();
    engine.demand(d.clone(), &[12]);
    engine.pump();
    let stats = engine.stats();
    assert_eq!(stats.active_workers + stats.queued, 1);
    d.velocity = 0.;
    engine.demand(d, &[12]);
    let results = settle(&mut engine);
    assert_eq!(results.len(), 6);
    assert_eq!(results[0].page_1based, 6);
    assert!(start.elapsed() >= Duration::from_millis(90));
    assert!(engine.stats().thumbnails > 0);
    assert!(engine.lookup(12, 0, true).is_some());
    let mut pages = results.iter().map(|r| r.page_1based).collect::<Vec<_>>();
    pages.sort();
    assert_eq!(pages, [4, 5, 6, 7, 8, 12]);
}

#[test]
fn cancellation_before_allocation_and_close_during_render() {
    let p = page(1024., 1024., Color::WHITE);
    let key = plan(&p, [0; 32], 0, false).unwrap();
    assert!(raster::render(&p, key, PaperColorMode::Standard, &true.into()).is_none());
    let mut engine = RenderEngine::new(256).unwrap();
    let doc = snapshot(1, vec![p]);
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    engine.demand(demand(&doc, 1, [1]), &[]);
    engine.pump();
    assert!(engine.stats().reserved > 0);
    engine.publish(None);
    until(&mut engine, |e| !e.pending());
    assert_eq!(engine.stats().used(), 0);
    assert!(engine.take_ready(raster::MAX_BYTES).is_none());
}

// Exercise the real system glyph path on the desktop target. The synthetic
// shape/image fixtures above keep the rest of the suite font-independent.
#[cfg(target_os = "windows")]
#[test]
fn glyph_offsets_fonts_and_dark_nested_text() {
    use typst::{
        foundations::Bytes,
        layout::{Em, GroupItem},
        syntax::{Source, Span},
        text::{Font, Glyph, Lang, TextItem},
    };
    let font = |family: &str| {
        let path = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap())
            .join("Fonts")
            .join(family);
        let bytes = Bytes::new(std::fs::read(path).unwrap());
        Font::new(bytes, 0).unwrap().instantiate(
            Default::default(),
            Abs::pt(24.),
            &Default::default(),
        )
    };
    let arial = font("arial.ttf");
    let id = arial.ttf().glyph_index('A').unwrap().0;
    let mut text = TextItem {
        font: arial,
        size: Abs::pt(24.),
        fill: Color::BLACK.into(),
        stroke: None,
        lang: Lang::ENGLISH,
        region: None,
        text: "A".into(),
        glyphs: vec![Glyph {
            id,
            x_advance: Em::new(1.),
            y_advance: Em::zero(),
            x_offset: Em::zero(),
            y_offset: Em::zero(),
            range: 0..1,
            span: (Span::detached(), 0),
        }],
    };
    let sheet = |t: &TextItem| {
        let mut p = page(32., 32., Color::WHITE);
        let mut f = Frame::hard(p.frame.size());
        f.push(
            Point::new(Abs::pt(4.), Abs::pt(26.)),
            FrameItem::Text(t.clone()),
        );
        p.frame
            .push(Point::zero(), FrameItem::Group(GroupItem::new(f)));
        p
    };
    let light = PaperColorMode::Standard;
    let p = sheet(&text);
    let a = draw(&p, light);
    let b = draw(&p, PaperColorMode::DarkPaper);
    assert!(
        a.pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.pixels().as_chunks::<4>().0)
            .any(|(day, night)| day[0] < 10 && night[0] > 225)
    );
    let digest = visual_digest(&p, light);
    text.glyphs[0].span = (Source::detached("A").root().span(), 2);
    assert_eq!(digest, visual_digest(&sheet(&text), light));
    text.glyphs[0].y_offset = Em::new(0.1);
    assert_ne!(digest, visual_digest(&sheet(&text), light));
    text.glyphs[0].y_offset = Em::zero();
    text.font = font("times.ttf");
    assert_ne!(digest, visual_digest(&sheet(&text), light));
}

#[test]
fn nearest_prefers_the_closest_duplicate_and_lower_on_a_tie() {
    let mut engine = RenderEngine::new(256).unwrap();
    let doc = snapshot(
        1,
        (1..=10)
            .map(|i| {
                page(
                    8.,
                    8.,
                    if [1, 3, 9].contains(&i) {
                        Color::BLUE
                    } else {
                        Color::RED
                    },
                )
            })
            .collect(),
    );
    engine.publish(Some(doc));
    until(&mut engine, |e| e.indexed());
    let blue = engine.digest(1).unwrap();
    assert_eq!(engine.nearest(blue, 7), Some(9));
    assert_eq!(engine.nearest(blue, 6), Some(3));
    assert_eq!(engine.nearest(blue, 0), Some(1));
    assert_eq!(engine.nearest(blue, u32::MAX), Some(9));
    assert_eq!(engine.nearest([0; 32], 2), None);
    assert_eq!(engine.stats().raster_count, 0);
}

#[test]
fn pressure_and_same_digest_low_resolution_fallback() {
    let mut engine = RenderEngine::new(256).unwrap();
    let doc = snapshot(
        1,
        (1..=8)
            .map(|i| page(i as f64 * 20., 30., Color::WHITE))
            .collect(),
    );
    engine.publish(Some(doc.clone()));
    engine.set_pressure(true);
    let mut d = demand(&doc, 1, [4]);
    d.bucket = 24;
    engine.demand(d.clone(), &[8]);
    let result = settle(&mut engine);
    assert_eq!(result.len(), 1);
    let hit = engine.lookup(4, d.bucket, false).unwrap();
    assert!(hit.low_resolution);
    assert_eq!(hit.key, result[0].key);
    assert!(engine.lookup(8, d.bucket, true).is_none());
    d.paper = PaperColorMode::DarkPaper;
    d.view_epoch = ViewEpoch(2);
    engine.demand(d, &[]);
    assert!(engine.lookup(4, 24, false).is_none());
    let dark = settle(&mut engine);
    assert_ne!(dark[0].key.page_digest, hit.key.page_digest);
}

#[test]
fn oversize_page_is_reduced_before_raster_and_exact_key_checked() {
    let p = page(1_000_000., 1., Color::BLUE);
    let requested = dpi_bucket(4., 2.);
    let mut key = plan(&p, [0; 32], requested, false).unwrap();
    assert!(key.dpi_bucket < requested && key.tile_rect.width <= 4096);
    let (actual, out) = raster::render(&p, key, PaperColorMode::Standard, &false.into()).unwrap();
    assert_eq!(actual, key);
    assert_eq!(out.width(), key.tile_rect.width);
    assert_eq!(out.height(), 1);
    key.dpi_bucket = requested;
    assert!(raster::render(&p, key, PaperColorMode::Standard, &false.into()).is_none());
}

#[test]
fn geometry_resize_keeps_centered_reading_anchor() {
    let layout = LayoutIndex::new(mixed(3000));
    let pos = PagePosition {
        page_1based: 1428,
        x_pt: 180.,
        y_pt: 200.,
    };
    let v = Viewport {
        width: 240.,
        height: 300.,
        zoom: 3.,
        ..Default::default()
    };
    let v = layout.place(v, pos, 120., 150.);
    let anchor = layout.anchor(v, 120., 150.).unwrap();
    let v = layout.restore(
        Viewport {
            width: 420.,
            height: 400.,
            ..v
        },
        anchor,
        None,
        None,
    );
    assert_eq!(layout.hit_test(v, 210., 200.), Some(pos));
}

#[test]
fn retiring_key_cannot_be_readmitted_before_ack() {
    let mut engine = RenderEngine::try_default().unwrap();
    assert_eq!(engine.stats().budget, 256 << 20);
    let doc = snapshot(1, vec![page(100., 100., Color::BLUE)]);
    engine.publish(Some(doc.clone()));
    engine.demand(demand(&doc, 1, [1]), &[]);
    let result = settle(&mut engine);
    let key = result[0].key;
    assert!(engine.evict(key));
    assert_eq!(engine.take_retired(), Some(key));
    engine.demand(demand(&doc, 2, [1]), &[]);
    engine.pump();
    assert_eq!(engine.stats().raster_count, 1);
    assert!(engine.lookup(1, 0, false).is_none());
    drop(result);
    engine.ack_retired(key);
    let fresh = settle(&mut engine);
    assert_eq!(fresh[0].key, key);
    assert_eq!(engine.stats().raster_count, 2);
}

fn oversize_embedded_draw(side: f64) -> Page {
    use typst::{
        foundations::Bytes,
        syntax::Span,
        visualize::{Image, ImageScaling, PixelEncoding, PixelFormat, RasterImage},
    };
    let mut sheet = page(159., 131., Color::WHITE);
    let img = RasterImage::plain(
        Bytes::new(vec![20, 60, 90]),
        PixelFormat {
            encoding: PixelEncoding::Rgb8,
            width: 1,
            height: 1,
        },
    )
    .unwrap();
    let image = Image::new(img, None, Smart::Custom(ImageScaling::Pixelated));
    sheet.frame.push(
        Point::zero(),
        FrameItem::Image(image, Size::splat(Abs::pt(side)), Span::detached()),
    );
    sheet
}

#[test]
fn scratch_fallback_is_charged_once_and_reused_at_actual_bucket() {
    let sheet = oversize_embedded_draw(1900.);
    let digest = visual_digest(&sheet, PaperColorMode::Standard);
    let nominal = plan(&sheet, digest, 0, false).unwrap();
    assert_eq!(nominal.dpi_bucket, 0);
    // The 159x131 page fits easily. The 1900pt image alone exceeds the
    // 32 MiB worker allowance at 1 px/pt, but fits one quarter octave down.
    let expected = plan(&sheet, digest, -1, false).unwrap();
    let doc = snapshot(1, vec![sheet.clone()]);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand(demand(&doc, 1, [1]), &[]);
    until(&mut engine, |e| e.stats().ready_items == 1);
    let stats = engine.stats();
    assert_eq!(stats.reserved, 0);
    let bytes = expected.tile_rect.byte_len().unwrap();
    let gpu = (expected.tile_rect.width as usize * 4).next_multiple_of(256)
        * expected.tile_rect.height as usize;
    assert_eq!(stats.ready, bytes + 1024 + gpu);
    assert!(engine.take_ready(bytes - 1).is_none());
    let result = engine.take_ready(bytes).unwrap();
    assert_eq!(result.key, expected);
    assert_eq!(result.buffer.width(), expected.tile_rect.width);
    assert_eq!(result.buffer.height(), expected.tile_rect.height);
    assert_eq!(&result.buffer.pixels()[..4], &[90, 60, 20, 255]);
    assert_eq!(engine.stats().resident_cpu, bytes + 1024);
    assert_eq!(engine.stats().gpu_logical, gpu);
    assert_eq!(engine.stats().ready, 0);
    assert_eq!(
        engine.lookup(1, 0, false),
        Some(CacheHit {
            key: expected,
            low_resolution: true
        })
    );
    assert!(!engine.lookup(1, -1, false).unwrap().low_resolution);
    engine.demand(demand(&doc, 2, [1]), &[]);
    assert!(settle(&mut engine).is_empty());
    let next = snapshot(2, vec![sheet]);
    engine.publish(Some(next.clone()));
    engine.demand(demand(&next, 3, [1]), &[]);
    assert!(settle(&mut engine).is_empty());
    assert_eq!(engine.stats().raster_count, 1);
    engine.publish(None);
    assert_eq!(engine.take_retired(), Some(expected));
    assert_eq!(engine.stats().retiring, stats.ready);
    drop(result);
    engine.ack_retired(expected);
    assert_eq!(engine.stats().used(), 0);
}

#[test]
fn scratch_fallback_thumbnail_reports_low_resolution_and_releases_ready_charge() {
    let mut engine = RenderEngine::try_default().unwrap();
    let doc = snapshot(1, vec![oversize_embedded_draw(1900.)]);
    engine.publish(Some(doc.clone()));
    engine.demand(demand(&doc, 1, []), &[1]);
    until(&mut engine, |e| e.stats().ready_items == 1);
    assert_eq!(engine.stats().ready, engine.stats().thumbnails);
    engine.demand(demand(&doc, 2, []), &[]);
    assert_eq!(engine.stats().used(), 0);
    assert_eq!(engine.stats().thumbnails, 0);
    engine.demand(demand(&doc, 3, []), &[1]);
    let results = settle(&mut engine);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].key.dpi_bucket, -1);
    assert!(engine.lookup(1, 0, true).unwrap().low_resolution);
    assert_eq!(engine.stats().thumbnails, engine.stats().used());
}

#[test]
fn impossible_embedded_draw_quiesces_after_single_admission() {
    let doc = snapshot(1, vec![oversize_embedded_draw(1e60)]);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand(demand(&doc, 1, [1]), &[]);
    assert!(settle(&mut engine).is_empty());
    for epoch in 2..14 {
        engine.demand(demand(&doc, epoch, [1]), &[]);
        engine.pump();
        assert!(!engine.pending());
        assert_eq!(engine.stats().raster_count, 1);
        assert_eq!(engine.stats().used(), 0);
    }
    assert!(engine.lookup(1, 0, false).is_none());
}

#[test]
fn whole_page_output_handles_exact_and_odd_byte_boundaries() {
    for (width, height, bucket) in [(4096., 2048., 0), (4095., 2049., -1), (723., 727., 0)] {
        let p = page(width, height, Color::WHITE);
        let key = plan(&p, [0; 32], 0, false).unwrap();
        assert_eq!(key.dpi_bucket, bucket);
        let (actual, buffer) =
            raster::render(&p, key, PaperColorMode::Standard, &false.into()).unwrap();
        assert_eq!(actual, key);
        assert_eq!(buffer.pixels().len(), key.tile_rect.byte_len().unwrap());
        assert!(buffer.allocated_bytes() <= 32 << 20);
    }
}
