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

pub(super) fn snapshot(generation: u64, book: Vec<Page>) -> Arc<PreviewSnapshot> {
    let meta = book
        .iter()
        .map(|p| PageMeta {
            width_pt: p.frame.width().to_pt(),
            height_pt: p.frame.height().to_pt(),
            structural_hash: 42, // Force candidate collisions.
        })
        .collect::<Vec<_>>();
    Arc::new(PreviewSnapshot {
        compiled_at_unix_ms: 0,
        sequence: generation,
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
    assert_eq!(thumb.tile_rect.height, 320);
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
                    .visible_pages_at(view, geometry::density(3))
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
        assert!(zero.visible_pages_at(view, 1.).is_empty());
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
                    .visible_pages_at(next, (next.scale() * dpi) as f32)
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
fn fractional_alpha_raster_has_straight_bgra_channels() {
    let p = page(2., 2., Color::from_u8(250, 110, 50, 128));
    let pixels = draw(&p, PaperColorMode::Standard);
    assert_eq!(&pixels.pixels()[..4], &[49, 109, 249, 128]);
}

pub(super) fn demand(
    doc: &PreviewSnapshot,
    epoch: u64,
    pages: impl IntoIterator<Item = u32>,
) -> RenderDemand {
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
        s.used() <= s.budget && s.thumbnails <= cache::thumbnail_budget(s.budget),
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

pub(super) fn settle(engine: &mut RenderEngine) -> Vec<ReadyRaster> {
    let mut results = Vec::new();
    until(engine, |engine| {
        while let Some(key) = engine.take_retired() {
            engine.ack_retired(key);
        }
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
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    engine.set_worker_count(usize::MAX);
    assert_eq!(RenderEngine::worker_count_range(), 1..=6);
    engine.demand_native(demand(&book, 1, 1..=6), &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().active_workers, 6);
    let reserved = engine.stats().reserved;
    engine.set_worker_count(0);
    assert_eq!(engine.stats().reserved, reserved);
    invariant(engine.stats());
    let mut pages = Vec::new();
    until(&mut engine, |e| {
        if e.stats().ready_items > 0 && e.stats().active_workers <= 1 {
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
    engine.demand_native(demand(&book, 2, 7..=12), &[], 1.);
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
    engine.demand_native(demand(&before, 1, visible), &[], 1.);
    let first = settle(&mut engine);
    assert_eq!(first.len(), 3);
    let old = engine.stats().raster_count;
    let identities = (1..=3000)
        .map(|page| engine.digest(page).unwrap())
        .collect::<Vec<_>>();
    let previous = engine.lookup(3000, 0, false).unwrap();
    changed[1427].fill = Smart::Custom(Some(Color::RED.into()));
    let after = snapshot(2, changed);
    engine.publish(Some(after.clone()));
    engine.demand_native(demand(&after, 2, visible), &[], 1.);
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
    engine.demand_native(demand(&a, 1, 1..=3), &[], 1.);
    let old = settle(&mut engine);
    assert_eq!(old.len(), 1);
    let identity = engine.digest(2).unwrap();
    let b = snapshot(2, vec![decorated(345, Color::BLACK); 6]);
    engine.publish(Some(b.clone()));
    engine.demand_native(demand(&b, 2, 1..=6), &[], 1.);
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
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    let mut d = demand(&doc, 1, 1..=110);
    d.target_page = Some(120);
    engine.demand_native(d, &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().active_workers + engine.stats().queued, 64);
    engine.demand_native(demand(&doc, 2, 1..=100), &[], 1.);
    until(&mut engine, |e| e.stats().ready_items == 8);
    assert!(engine.stats().stale_drops > 0);
    assert!(engine.take_ready(1).is_none());
    engine.demand_native(demand(&doc, 3, [120]), &[], 1.);
    assert_eq!(engine.stats().ready, 0);
    engine.demand_native(demand(&doc, 1, [15]), &[], 1.);
    let fresh = settle(&mut engine);
    assert!(
        fresh
            .iter()
            .all(|r| r.view_epoch == ViewEpoch(3) && r.page_1based == 120)
    );
    assert_eq!(fresh.len(), 1);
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
    for id in 0..47 {
        enter(&mut cache, charge(id, 1024, false));
    }
    let last = charge(47, 1024, false);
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
    let mut cache = cache::Cache::new(usize::MAX);
    assert_eq!(cache.stats.budget, 2048 << 20);
    for id in 0..60 {
        enter(&mut cache, charge(id, 1024, false));
    }
    cache.begin_frame();
    cache.set_budget(192);
    assert_eq!(cache.stats.budget, 2048 << 20);
    assert!(!cache.reserve(charge(61, 16, false)));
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
fn partitioned_cache_counts_peer_retirements_until_acknowledged() {
    let host_mib = 192;
    let host_bytes = host_mib << 20;
    let mut after = cache::Cache::new(host_mib);
    let mut before = cache::Cache::new(host_mib);
    for id in 0..47 {
        enter(&mut after, charge(id, 1024, false));
    }
    after.retire_all();
    after.partition(&mut before, host_mib);

    let candidate = charge(47, 1024, false);
    let debt = after.stats.retiring;
    assert_eq!(debt, after.stats.used());
    assert!(debt < host_bytes && debt + candidate.total() > host_bytes);
    assert!(!before.reserve(candidate));
    assert_eq!(before.stats.used(), 0);

    let retired = after.take_retired().unwrap();
    assert_eq!(after.stats.retiring, debt);
    assert!(!before.reserve(candidate));
    after.ack(retired);
    assert!(after.shrinking());
    assert!(before.reserve(candidate));
    assert_eq!(before.stats.reserved, candidate.total());
    assert!(after.stats.used() + before.stats.used() <= host_bytes);
    before.finish(candidate, None);
    assert_eq!(before.stats.used(), 0);
}

#[test]
fn thumbnails_have_a_hard_cap_and_cancellation_returns_credit() {
    let mut cache = cache::Cache::new(256);
    for id in 0..256 {
        let c = charge(id, 320, true);
        if !cache.reserve(c) {
            break;
        }
        cache.finish(c, Some(c));
        cache.dequeue(c, true);
        invariant(cache.stats);
    }
    assert!(cache.stats.thumbnails > 63 << 20);
    for (mib, expected) in [(192, 64), (256, 64), (1000, 150), (2048, 256)] {
        assert_eq!(cache::thumbnail_budget(mib << 20), expected << 20);
    }
    assert!(!cache.reserve(charge(300, 320, true)));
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
fn fast_scroll_admits_visible_strip_before_resuming_neighbors() {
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
    engine.demand_native(d.clone(), &[12], 1.);
    engine.pump();
    let stats = engine.stats();
    assert_eq!(stats.active_workers, 2);
    // No final velocity sample: the quiet-time wake must resume work.
    let results = settle(&mut engine);
    assert_eq!(results.len(), 13);
    assert!(stats.thumbnails > 0);
    assert!(
        results
            .iter()
            .any(|r| r.page_1based == 12 && r.buffer.height() == 320)
    );
    assert!(start.elapsed() >= Duration::from_millis(50));
    assert!(engine.stats().thumbnails > 0);
    assert!(engine.lookup(12, 0, true).is_some());
    let mut pages = results.iter().map(|r| r.page_1based).collect::<Vec<_>>();
    pages.sort();
    assert_eq!(pages, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 12]);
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
    engine.demand_native(demand(&doc, 1, [1]), &[], 1.);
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
fn pressure_does_not_enable_lower_density_paper_backings() {
    let mut engine = RenderEngine::new(256).unwrap();
    let doc = snapshot(
        1,
        (1..=8)
            .map(|i| page(i as f64 * 20., 30., Color::WHITE))
            .collect(),
    );
    engine.publish(Some(doc.clone()));
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    let mut d = demand(&doc, 1, [4]);
    d.bucket = 24;
    engine.demand_native(d.clone(), &[8], 64.);
    let result = settle(&mut engine);
    assert_eq!(result.len(), 1);
    assert_eq!(Some(result[0].key), engine.visible_tiles(4).next());
    assert!(engine.lookup(4, d.bucket, false).is_none());
    assert!(engine.lookup(8, d.bucket, true).is_none());
    d.paper = PaperColorMode::DarkPaper;
    d.view_epoch = ViewEpoch(2);
    engine.demand_native(d, &[], 1.);
    assert!(engine.lookup(4, 24, false).is_none());
    let dark = settle(&mut engine);
    assert_ne!(dark[0].key.page_digest, result[0].key.page_digest);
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
    engine.demand_native(demand(&doc, 1, [1]), &[], 1.);
    let result = settle(&mut engine);
    let key = result[0].key;
    assert!(engine.evict(key));
    assert_eq!(engine.take_retired(), Some(key));
    engine.demand_native(demand(&doc, 2, [1]), &[], 1.);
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
fn oversize_draw_is_cropped_instead_of_reducing_the_page() {
    let doc = snapshot(1, vec![oversize_embedded_draw(2600.)]);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 1, [1]), &[], 1.);
    let results = settle(&mut engine);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].key.dpi_bucket, 0);
    assert_eq!(&results[0].buffer.pixels()[..4], &[90, 60, 20, 255]);
    assert!(!engine.lookup(1, 0, false).unwrap().is_fallback);
    engine.demand_native(demand(&doc, 2, [1]), &[], 1.);
    assert!(settle(&mut engine).is_empty());
}

#[test]
fn oversized_image_thumbnail_crops_in_scratch_and_releases_ready_charge() {
    let mut engine = RenderEngine::try_default().unwrap();
    let doc = snapshot(1, vec![oversize_embedded_draw(2600.)]);
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 1, []), &[1], 1.);
    until(&mut engine, |e| e.stats().ready_items == 1);
    assert_eq!(engine.stats().ready, engine.stats().thumbnails);
    engine.demand_native(demand(&doc, 2, []), &[], 1.);
    assert_eq!(engine.stats().used(), 0);
    assert_eq!(engine.stats().thumbnails, 0);
    engine.demand_native(demand(&doc, 3, []), &[1], 1.);
    let results = settle(&mut engine);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].key.tile_rect.width, 320);
    assert_eq!(&results[0].buffer.pixels()[..4], &[90, 60, 20, 255]);
    assert!(!engine.lookup(1, 0, true).unwrap().is_fallback);
    assert_eq!(engine.stats().thumbnails, engine.stats().used());
}

#[test]
fn impossible_embedded_draw_quiesces_after_bounded_attempts() {
    let doc = snapshot(1, vec![oversize_embedded_draw(1e60)]);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 1, [1]), &[], 1.);
    assert!(settle(&mut engine).is_empty());
    let attempts = engine.stats().raster_count;
    assert!(attempts <= 3);
    assert_eq!(engine.unresolved_native_pages().collect::<Vec<_>>(), [1]);
    assert_eq!(engine.failure_count() as u64, attempts);
    for epoch in 2..14 {
        engine.demand_native(demand(&doc, epoch, [1]), &[], 1.);
        engine.pump();
        assert!(!engine.pending());
        assert_eq!(engine.stats().raster_count, attempts);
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

#[test]
fn native_tiles_match_the_device_extent_at_fractional_dpi() {
    let sheet = page(595., 842., Color::WHITE);
    let plan = raster::OutputPlan::new(&sheet);
    for (zoom, scale, expected) in [
        (0.51, 1.5, (607, 859)),
        (1., 1.25, (992, 1403)),
        (1., 1.75, (1388, 1965)),
        (1., 2.25, (1785, 2526)),
    ] {
        let view = Viewport {
            zoom,
            ..Default::default()
        };
        let p = (view.scale() * scale) as f32;
        let grid = plan.native([1; 32], dpi_bucket(zoom, scale), p).unwrap();
        assert_eq!(
            (grid.full.tile_rect.width, grid.full.tile_rect.height),
            expected
        );
        let mut pixels = 0;
        for key in grid.tiles(grid.full.tile_rect) {
            assert!(key.tile_rect.byte_len().unwrap() <= raster::UPLOAD_LIMIT);
            let (actual, buffer) =
                raster::render_native(&sheet, key, PaperColorMode::Standard, p, &false.into())
                    .unwrap();
            assert_eq!(actual, key);
            pixels += buffer.width() * buffer.height();
        }
        assert_eq!(pixels, expected.0 * expected.1);
    }
    for p in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(plan.native([1; 32], 0, p).is_none());
    }
}

#[test]
fn native_grid_renders_only_intersecting_translated_tiles_and_clips_edges() {
    let mut sheet = page(595., 842., Color::WHITE);
    // Straddle two grid seams at 300% and 2x (8 pixels/pt).
    sheet.frame.push(
        Point::new(Abs::pt(255.), Abs::pt(255.)),
        FrameItem::Shape(
            Geometry::Rect(Size::splat(Abs::pt(2.))).filled(Color::BLACK),
            typst::syntax::Span::detached(),
        ),
    );
    let plan = raster::OutputPlan::new(&sheet);
    let p = (Viewport {
        zoom: 3.,
        ..Default::default()
    }
    .scale()
        * 2.) as f32;
    let grid = plan.native([2; 32], dpi_bucket(3., 2.), p).unwrap();
    assert!(grid.tiled());
    let region = TileRect {
        x: 2047,
        y: 2047,
        width: 2,
        height: 2,
    };
    let keys: Vec<_> = grid.tiles(region).collect();
    assert_eq!(keys.len(), 4);
    let key = keys[3];
    assert_eq!(
        key.tile_rect,
        TileRect {
            x: 2048,
            y: 2048,
            width: 1024,
            height: 1024
        }
    );
    let (_, buffer) =
        raster::render_native(&sheet, key, PaperColorMode::Standard, p, &false.into()).unwrap();
    assert_eq!((buffer.width(), buffer.height()), (1024, 1024));
    assert_eq!(&buffer.pixels()[..4], &[0, 0, 0, 255]);
    assert_eq!(&buffer.pixels()[28..32], &[0, 0, 0, 255]);
    assert_eq!(&buffer.pixels()[32..36], &[255; 4]);
    let edge = grid
        .tiles(TileRect {
            x: 4759,
            y: 6735,
            width: 80,
            height: 80,
        })
        .next()
        .unwrap();
    assert_eq!(
        edge.tile_rect,
        TileRect {
            x: 4096,
            y: 6144,
            width: 664,
            height: 592
        }
    );
    assert_eq!(grid.tiles(TileRect { x: 4760, ..region }).count(), 0);
    assert_eq!(grid.tiles(TileRect { width: 0, ..region }).count(), 0);
    // Exceeds only the byte budget, not the edge limit.
    assert!(
        raster::OutputPlan::new(&page(3000., 3000., Color::WHITE))
            .native([0; 32], 0, 1.)
            .unwrap()
            .tiled()
    );
}

#[test]
fn native_cache_separates_same_bucket_densities_and_reuses_viewport_overlap() {
    let doc = snapshot(1, vec![page(595., 842., Color::WHITE)]);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    let request = |epoch, x| {
        let mut d = demand(&doc, epoch, [1]);
        d.bucket = dpi_bucket(3., 2.);
        Arc::make_mut(&mut d.visible)[0].region.x = x;
        d
    };
    engine.demand_native(request(1, 0), &[], 8.);
    assert_eq!(settle(&mut engine).len(), 1);
    let first = engine.visible_tiles(1).next().unwrap();
    assert!(engine.lookup(1, 12, false).is_none());
    engine.demand_native(request(2, 470), &[], 8.);
    assert!(settle(&mut engine).is_empty());
    engine.demand_native(request(3, 1540), &[], 8.);
    until(&mut engine, |e| e.stats().ready_items == 1);
    engine.demand_native(request(4, 1550), &[], 8.);
    let moved = settle(&mut engine);
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].view_epoch, ViewEpoch(4));
    assert_eq!(moved[0].key.tile_rect.x, 1024);
    assert_eq!(engine.stats().raster_count, 2);
    engine.demand_native(request(5, 0), &[], 8.01);
    let changed = settle(&mut engine);
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].key.tile_rect, first.tile_rect);
    assert_ne!(changed[0].key, first);
    assert!(
        !engine.pin(first),
        "settled tile grids retire obsolete scales"
    );
    while let Some(key) = engine.take_retired() {
        engine.ack_retired(key);
    }
    engine.demand_native(request(6, 0), &[], 8.);
    assert_eq!(settle(&mut engine).len(), 1);
    assert!(engine.lookup(1, 12, false).is_none());
    engine.publish(None);
    while let Some(key) = engine.take_retired() {
        engine.ack_retired(key);
    }
    assert_eq!(engine.stats().used(), 0);
}

#[test]
fn exact_whole_page_wins_proximity_and_survives_recompile() {
    let mut engine = RenderEngine::try_default().unwrap();
    let doc = snapshot(1, vec![decorated(0, Color::BLUE)]);
    engine.publish(Some(doc.clone()));
    let mut last = None;
    for (epoch, p) in [(1, 1.001), (2, 1.002)] {
        engine.demand_native(demand(&doc, epoch, [1]), &[], p);
        if epoch == 2 {
            assert!(engine.lookup(1, 0, false).is_none());
        }
        let out = settle(&mut engine);
        let key = engine.lookup(1, 0, false).unwrap().key;
        assert_eq!(out.len(), 1);
        assert_eq!(key, out[0].key);
        assert_ne!(last, Some(key));
        last = Some(key);
    }
    let doc = snapshot(2, vec![decorated(99, Color::BLUE)]);
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 3, [1]), &[], 1.002);
    assert!(settle(&mut engine).is_empty());
    assert_eq!(Some(engine.lookup(1, 0, false).unwrap().key), last);
}

#[test]
fn extreme_zoom_does_not_allocate_textures_for_off_tile_embedded_images() {
    let mut sheet = page(595., 842., Color::WHITE);
    let image = oversize_embedded_draw(200.);
    sheet
        .frame
        .push_frame(Point::new(Abs::pt(300.), Abs::pt(210.)), image.frame);
    sheet.frame.push(
        Point::zero(),
        FrameItem::Shape(
            Geometry::Rect(Size::splat(Abs::pt(1.))).filled(Color::BLACK),
            typst::syntax::Span::detached(),
        ),
    );
    let p = (Viewport {
        zoom: 64.,
        ..Default::default()
    }
    .scale()
        * 2.) as f32;
    let grid = raster::OutputPlan::new(&sheet)
        .native([1; 32], dpi_bucket(64., 2.), p)
        .unwrap();
    let key = grid
        .tiles(TileRect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        })
        .next()
        .unwrap();
    let (_, pixels) =
        raster::render_native(&sheet, key, PaperColorMode::Standard, p, &false.into()).unwrap();
    assert_eq!((pixels.width(), pixels.height()), (1024, 1024));
    assert_eq!(&pixels.pixels()[..4], &[0, 0, 0, 255]);
    assert_eq!(&pixels.pixels()[1024..1028], &[255; 4]);
}

#[test]
fn last_device_pixel_is_visible_and_clickable_at_fractional_dpi() {
    for (w, h) in [(658.5, 2000.), (2000., 658.5)] {
        let sheet = page(w, h, Color::WHITE);
        let index = LayoutIndex::new(snapshot(1, vec![sheet.clone()]).pages.clone());
        let v = Viewport {
            width: 3000.,
            height: 3000.,
            zoom: 1.,
            ..Default::default()
        };
        let p = (v.scale() * 1.75) as f32;
        let grid = raster::OutputPlan::new(&sheet)
            .native([1; 32], dpi_bucket(1., 1.75), p)
            .unwrap();
        let device = index.device_page(0, v, 1.75, (0., 0.)).unwrap();
        assert_eq!(device.full, grid.full.tile_rect);
        assert_eq!(device.full.width.min(device.full.height), 1537);
        let visible = index.visible_pages_at(v, p);
        assert_eq!(visible[0].region, device.full);
        let last = grid.tiles(visible[0].region).last().unwrap().tile_rect;
        assert_eq!(last.x + last.width, device.full.width);
        assert_eq!(last.y + last.height, device.full.height);
        assert_eq!(last.width.min(last.height), 513);
        let x = (device.x + f64::from(device.full.width) - 0.25) / 1.75;
        let y = (device.y + f64::from(device.full.height) - 0.25) / 1.75;
        let hit = index.hit_device(v, 1.75, (0., 0.), x, y).unwrap();
        assert!((w - 0.25..w).contains(&hit.x_pt) && (h - 0.25..h).contains(&hit.y_pt));
    }
}

#[test]
fn visible_embedded_raster_at_150_percent_2x_stays_native() {
    let mut sheet = oversize_embedded_draw(500.);
    sheet.frame.set_size(Size::splat(Abs::pt(500.)));
    let p = 4.;
    let grid = raster::OutputPlan::new(&sheet)
        .native([1; 32], dpi_bucket(1.5, 2.), p)
        .unwrap();
    assert!(!grid.tiled());
    assert!(grid.full.tile_rect.byte_len().unwrap() < raster::MAX_BYTES);
    let mut area = 0;
    for key in grid.tiles(grid.full.tile_rect) {
        let (actual, buffer) =
            raster::render_native(&sheet, key, PaperColorMode::Standard, p, &false.into()).unwrap();
        assert_eq!(actual, key);
        assert_eq!(&buffer.pixels()[..4], &[90, 60, 20, 255]);
        assert_eq!(
            &buffer.pixels()[buffer.pixels().len() - 4..],
            &[90, 60, 20, 255]
        );
        area += buffer.width() * buffer.height();
    }
    assert_eq!(area, 2000 * 2000);
}

#[test]
fn over_budget_grid_and_queue_backlog_reach_complete_native_coverage() {
    for region in [
        TileRect {
            x: 1500,
            y: 1500,
            width: 3840,
            height: 2160,
        },
        TileRect {
            x: 0,
            y: 0,
            width: 100_000,
            height: 8,
        },
    ] {
        let doc = snapshot(1, vec![page(100_000., 8000., Color::WHITE)]);
        let mut engine = RenderEngine::new(192).unwrap();
        engine.publish(Some(doc.clone()));
        let mut d = demand(&doc, 1, [1]);
        Arc::make_mut(&mut d.visible)[0].region = region;
        engine.demand_native(d, &[], 1.);
        settle(&mut engine);
        let keys = engine.visible_tiles(1).collect::<Vec<_>>();
        if region.width > 4000 {
            assert!(keys.len() > 64);
        }
        assert!(keys.iter().all(|&key| engine.pin(key)));
        assert_eq!(
            keys.iter()
                .map(|key| {
                    let t = key.tile_rect;
                    let w = (t.x + t.width).min(region.x + region.width) - t.x.max(region.x);
                    let h = (t.y + t.height).min(region.y + region.height) - t.y.max(region.y);
                    w * h
                })
                .sum::<u32>(),
            region.width * region.height
        );
        invariant(engine.stats());
    }
}

#[test]
fn admission_tiers_can_be_disabled_independently() {
    let doc = snapshot(
        1,
        (1..=6)
            .map(|i| page(40. * f64::from(i), 30., Color::WHITE))
            .collect(),
    );
    for allow_prefetch in [true, false] {
        let mut engine = RenderEngine::new(192).unwrap();
        engine.publish(Some(doc.clone()));
        engine.demand_native(demand(&doc, 1, [1]), &[6], 1.);
        let policy = PreviewAdmissionPolicy {
            allow_prefetch,
            allow_thumbnails: !allow_prefetch,
        };
        assert!(engine.set_admission_policy(policy));
        assert!(!engine.set_admission_policy(policy));
        let out = settle(&mut engine);
        let has = |p| out.iter().any(|img| img.page_1based == p);
        assert!(has(1));
        assert_eq!(has(2), allow_prefetch);
        assert!(has(6));
        assert_eq!(engine.stats().thumbnails > 0, !allow_prefetch);
    }
}

#[test]
fn dark_gradient_preserves_pixels_across_tiling_threshold() {
    use typst::{
        layout::{Angle, Ratio},
        visualize::{Gradient, LinearGradient, Paint, ProcessColorSpace},
    };
    let render = |width, tiled| {
        let mut sheet = page(width, 64., Color::WHITE);
        sheet.fill = Smart::Custom(Some(Paint::Gradient(Gradient::Linear(Arc::new(
            LinearGradient {
                stops: vec![(Color::WHITE, Ratio::zero()), (Color::BLACK, Ratio::one())],
                angle: Angle::deg(90.),
                space: ProcessColorSpace::Srgb.into(),
                relative: Smart::Auto,
                anti_alias: true,
            },
        )))));
        let grid = raster::OutputPlan::new(&sheet)
            .native([1; 32], 0, 1.)
            .unwrap();
        assert_eq!(grid.tiled(), tiled);
        let key = grid.tiles(grid.full.tile_rect).next().unwrap();
        let (_, buffer) =
            raster::render_native(&sheet, key, PaperColorMode::DarkPaper, 1., &false.into())
                .unwrap();
        buffer
            .pixels()
            .chunks_exact(buffer.width() as usize * 4)
            .flat_map(|row| row[..1024].iter().copied())
            .collect::<Vec<_>>()
    };
    let a = render(4096., false);
    let b = render(4100., true);
    assert!(a.iter().zip(&b).all(|(a, b)| a == b));
    assert_ne!(a[0], a[a.len() - 4]);
}

#[test]
fn transformed_large_raster_keeps_texel_transition_in_translated_crop() {
    use typst::{
        foundations::Bytes,
        layout::{GroupItem, Ratio, Transform},
        syntax::Span,
        visualize::{Image, ImageScaling, PixelEncoding, PixelFormat, RasterImage},
    };
    let mut sheet = page(550., 550., Color::WHITE);
    let mut layer = Frame::hard(Size::splat(Abs::pt(250.)));
    let src = RasterImage::plain(
        Bytes::new(vec![255, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 255]),
        PixelFormat {
            width: 2,
            height: 2,
            encoding: PixelEncoding::Rgb8,
        },
    )
    .unwrap();
    layer.push(
        Point::zero(),
        FrameItem::Image(
            Image::new(src, None, Smart::Custom(ImageScaling::Pixelated)),
            layer.size(),
            Span::detached(),
        ),
    );
    let mut group = GroupItem::new(layer);
    group.transform = Transform::scale(Ratio::new(2.), Ratio::new(2.));
    sheet.frame.push(
        Point::new(Abs::pt(25.), Abs::pt(25.)),
        FrameItem::Group(group),
    );
    let mut grid = raster::OutputPlan::new(&sheet)
        .native([1; 32], 8, 4.)
        .unwrap();
    assert!(grid.refine());
    let key = grid
        .tiles(TileRect {
            x: 1030,
            y: 40,
            width: 400,
            height: 250,
        })
        .next()
        .unwrap();
    let (_, buffer) =
        raster::render_native(&sheet, key, PaperColorMode::Standard, 4., &false.into()).unwrap();
    let pixel = |x: usize, y: usize| &buffer.pixels()[4 * (y * 400 + x)..4 * (y * 400 + x + 1)];
    assert_eq!(pixel(0, 0), &[255, 255, 255, 255]);
    assert_eq!(pixel(69, 100), &[0, 0, 255, 255]);
    assert_eq!(pixel(70, 100), &[255, 0, 0, 255]);
}

#[test]
fn fractional_scroll_keeps_last_physical_row_across_logical_page_end() {
    let sheet = page(2000., 658.5, Color::WHITE);
    let layout = LayoutIndex::new(snapshot(1, vec![sheet]).pages.clone());
    let mut v = Viewport {
        width: 800.,
        height: 400.,
        ..Viewport::default()
    };
    v.scroll_y = 24. + 658.5 * v.scale();
    assert!(layout.visible(v).is_empty());
    let visible = layout.visible_in_window(v, 1.75, (0., 0.3));
    assert_eq!(visible[0].region.height, 1);
    assert_eq!(visible[0].region.y, 1536);
    assert!(layout.hit_device(v, 1.75, (0., 0.3), 25., 0.01).is_some());
}

#[derive(Clone, Copy)]
enum ImageProbe {
    Svg,
    Translucent(usize),
}

fn probe_sheet(probe: ImageProbe) -> Page {
    use typst::{
        foundations::Bytes,
        syntax::Span,
        visualize::{Image, PixelEncoding, PixelFormat, RasterImage, SvgImage},
    };
    let mut sheet = page(500., 500., Color::WHITE);
    let mut push = |image| {
        sheet.frame.push(
            Point::zero(),
            FrameItem::Image(image, Size::splat(Abs::pt(500.)), Span::detached()),
        );
    };
    match probe {
        ImageProbe::Svg => {
            let svg=SvgImage::new(Bytes::new(br#"<svg xmlns="http://www.w3.org/2000/svg" width="500" height="500"><rect width="500" height="500" fill="rgb(183,37,12)"/></svg>"#.to_vec())).unwrap();
            push(Image::new(svg, None, Smart::Auto));
        }
        ImageProbe::Translucent(layers) => {
            for i in 0..layers {
                let rgba = [250 - i as u8 * 40, 40 + i as u8 * 50, 120, 128];
                let raster = RasterImage::plain(
                    Bytes::new(rgba.repeat(4)),
                    PixelFormat {
                        width: 2,
                        height: 2,
                        encoding: PixelEncoding::Rgba8,
                    },
                )
                .unwrap();
                push(Image::new(raster, None, Smart::Auto));
            }
        }
    }
    sheet
}

fn assert_native_probe(probe: ImageProbe, paper: PaperColorMode) {
    let sheet = probe_sheet(probe);
    // Uniform colors make the expected source-over result independent of
    // scale. Compare the native tiles to Typst's own unsplit composition.
    let reference = draw(&sheet, paper);
    let expected = &reference.pixels()[..4];
    assert_ne!(expected[0], expected[2]);
    let doc = snapshot(1, vec![sheet]);
    let mut engine = RenderEngine::new(192).unwrap();
    engine.publish(Some(doc.clone()));
    // Exercise both the whole-page path and genuine over-budget
    // subdivision, including the combined scratch of all four layers.
    for (epoch, density, tiled) in [(1, 4., false), (3, 6., true)] {
        let mut request = demand(&doc, epoch, [1]);
        request.paper = paper;
        request.bucket = dpi_bucket(f64::from(density) * 0.375, 2.);
        Arc::make_mut(&mut request.visible)[0].region = TileRect {
            x: 0,
            y: 0,
            width: 512,
            height: 512,
        };
        engine.demand_native(request.clone(), &[], density);
        let results = settle(&mut engine);
        assert!(!engine.pending());
        assert_eq!(engine.unresolved_native_pages().count(), 0);
        let keys = engine.visible_tiles(1).collect::<Vec<_>>();
        assert!(!keys.is_empty());
        assert_eq!(engine.is_tiled(1), tiled);
        let mut area = 0;
        for &key in &keys {
            assert_eq!(key.dpi_bucket, request.bucket);
            assert!(engine.pin(key));
            let tile = key.tile_rect;
            let buffer = &results.iter().find(|out| out.key == key).unwrap().buffer;
            assert_eq!((buffer.width(), buffer.height()), (tile.width, tile.height));
            let w = tile.width.min(512 - tile.x);
            let h = tile.height.min(512 - tile.y);
            area += w * h;
            for y in [0, h / 2, h - 1] {
                for x in [0, w / 2, w - 1] {
                    let i = 4 * (y * tile.width + x) as usize;
                    assert_eq!(&buffer.pixels()[i..i + 4], expected);
                }
            }
        }
        assert_eq!(area, 512 * 512);
        if !tiled {
            assert_eq!(keys.len(), 1);
            assert_eq!(keys[0].tile_rect.width, 2000);
        } else if matches!(probe, ImageProbe::Translucent(4)) {
            assert!(
                keys.iter()
                    .all(|k| k.tile_rect.width <= 512 && k.tile_rect.height <= 512)
            );
        }
        let rendered = engine.stats().raster_count;
        request.view_epoch = ViewEpoch(epoch + 1);
        engine.demand_native(request, &[], density);
        assert!(settle(&mut engine).is_empty());
        assert_eq!(engine.stats().raster_count, rendered);
        assert_eq!(engine.unresolved_native_pages().count(), 0);
    }
    assert_eq!(engine.stats().budget, 192 << 20);
}

#[test]
fn audit_native_svg_light() {
    assert_native_probe(ImageProbe::Svg, PaperColorMode::Standard);
}
#[test]
fn audit_native_svg_dark() {
    assert_native_probe(ImageProbe::Svg, PaperColorMode::DarkPaper);
}
#[test]
fn audit_native_translucent_light() {
    assert_native_probe(ImageProbe::Translucent(1), PaperColorMode::Standard);
}
#[test]
fn audit_native_translucent_dark() {
    assert_native_probe(ImageProbe::Translucent(1), PaperColorMode::DarkPaper);
}
#[test]
fn audit_native_four_layers_light() {
    assert_native_probe(ImageProbe::Translucent(4), PaperColorMode::Standard);
}
#[test]
fn audit_native_four_layers_dark() {
    assert_native_probe(ImageProbe::Translucent(4), PaperColorMode::DarkPaper);
}

#[test]
fn svg_window_keeps_scaled_and_translated_vector_edges() {
    use typst::{
        foundations::Bytes,
        layout::{GroupItem, Ratio, Transform},
        syntax::Span,
        visualize::{Image, SvgImage},
    };
    let mut sheet = page(600., 600., Color::WHITE);
    let svg=SvgImage::new(Bytes::new(br#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400" viewBox="0 0 100 100"><rect x="50" y="50" width="50" height="50" fill="red"/></svg>"#.to_vec())).unwrap();
    let mut layer = Frame::hard(Size::splat(Abs::pt(250.)));
    layer.push(
        Point::zero(),
        FrameItem::Image(
            Image::new(svg, None, Smart::Auto),
            layer.size(),
            Span::detached(),
        ),
    );
    let mut group = GroupItem::new(layer);
    group.transform = Transform::scale(Ratio::new(2.), Ratio::new(2.));
    sheet.frame.push(
        Point::new(Abs::pt(25.), Abs::pt(35.)),
        FrameItem::Group(group),
    );
    let mut grid = raster::OutputPlan::new(&sheet)
        .native([1; 32], 8, 4.)
        .unwrap();
    assert!(grid.refine());
    let key = grid
        .tiles(TileRect {
            x: 1030,
            y: 1080,
            width: 300,
            height: 300,
        })
        .next()
        .unwrap();
    for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
        let (_, buffer) = raster::render_native(&sheet, key, paper, 4., &false.into()).unwrap();
        let pixel = |x: usize, y: usize| &buffer.pixels()[4 * (y * 300 + x)..4 * (y * 300 + x + 1)];
        assert_eq!(pixel(70, 60), &[0, 0, 255, 255]);
        assert_eq!(pixel(69, 60), pixel(0, 0));
        assert_eq!(pixel(70, 59), pixel(0, 0));
        assert_ne!(pixel(70, 60), pixel(0, 0));
    }
}

#[test]
fn directional_prefetch_promotes_native_keys_without_a_second_raster() {
    for (velocity, expected, next) in [(1., [5, 6, 4, 7, 3], 6), (-1., [5, 4, 6, 3, 7], 4)] {
        let mut engine = RenderEngine::new(192).unwrap();
        let doc = snapshot(
            1,
            (1..=10)
                .map(|i| page(100. + f64::from(i), 150., Color::WHITE))
                .collect(),
        );
        let density = 1.02;
        engine.publish(Some(doc.clone()));
        let mut d = demand(&doc, 1, [5]);
        d.velocity = velocity;
        engine.demand_native(d, &[], density);
        let results = settle(&mut engine);
        let pages = results
            .iter()
            .take(5)
            .map(|r| r.page_1based)
            .collect::<Vec<_>>();
        assert_eq!(pages, expected);
        assert_eq!(results.len(), 10);
        for out in &results {
            let sheet = &doc.doc.pages()[out.page_1based as usize - 1];
            assert_eq!(
                Some(out.key.tile_rect),
                raster::dimensions_at(sheet.frame.size(), density)
            );
            assert_ne!(
                out.key.tile_rect,
                plan(sheet, [0; 32], 0, false).unwrap().tile_rect
            );
        }
        let jobs = engine.stats().raster_count;
        engine.demand_native(demand(&doc, 2, [next]), &[], density);
        let hit = engine.lookup(next, 0, false).unwrap();
        assert!(!hit.is_fallback);
        assert_eq!(Some(hit.key), engine.visible_tiles(next).next());
        assert_eq!(engine.stats().raster_count, jobs);
        assert!(settle(&mut engine).iter().all(|r| r.page_1based != next));
    }
}

#[test]
fn fast_jump_cancels_inflight_prewarm_before_landing() {
    let mut engine = RenderEngine::new(192).unwrap();
    let doc = snapshot(
        1,
        (1..=40)
            .map(|i| page(120. + f64::from(i), 100., Color::WHITE))
            .collect(),
    );
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    engine.set_worker_count(4);
    engine.demand_native(demand(&doc, 1, [3]), &[], 1.03);
    engine.pump();
    until(&mut engine, |e| e.take_ready(usize::MAX).is_some());
    let (gate, arrived, release) = Gate::new();
    engine.prewarm_gate = Some(gate);
    until(&mut engine, |_| !arrived.is_empty());
    assert_eq!(engine.stats().active_workers, 1);
    assert_eq!(engine.stats().queued, 0);
    let mut jump = demand(&doc, 2, [37]);
    jump.velocity = 9.;
    jump.target_page = Some(37);
    engine.demand_native(jump, &[], 1.03);
    until(&mut engine, |e| e.stats().ready_items > 0);
    drop(release);
    until(&mut engine, |e| e.stats().stale_drops == 1);
    assert_eq!(
        engine.take_ready(raster::MAX_BYTES).unwrap().page_1based,
        37
    );
    assert!(engine.lookup(4, 0, false).is_none());
}

#[test]
fn tiled_entry_band_is_resident_before_scroll_in_both_directions() {
    for (start, next, velocity) in [(1, 2, 0.5), (2, 1, -0.5)] {
        let mut engine = RenderEngine::new(192).unwrap();
        let doc = snapshot(
            1,
            vec![
                page(130., 1200., Color::WHITE),
                page(145., 1200., Color::WHITE),
            ],
        );
        let density = 4.13;
        engine.publish(Some(doc.clone()));
        // Cross the seam from the foot of page one to the head of page
        // two (and vice versa), including the partial last grid cell.
        let edge = |epoch, number| {
            let mut d = demand(&doc, epoch, [number]);
            d.velocity = velocity;
            let region = &mut Arc::make_mut(&mut d.visible)[0].region;
            region.width = 430;
            region.height = 220;
            if number == 1 {
                let height = raster::dimensions_at(doc.doc.pages()[0].frame.size(), density)
                    .unwrap()
                    .height;
                region.y = height - region.height;
            }
            d
        };
        engine.demand_native(edge(1, start), &[], density);
        let warm = settle(&mut engine);
        engine.demand_native(edge(2, next), &[], density);
        let key = engine.visible_tiles(next).next().unwrap();
        assert!(engine.is_tiled(next));
        assert!(warm.iter().any(|r| r.page_1based == next && r.key == key));
        assert!(engine.unresolved_native_pages().next().is_none());
        let count = engine.stats().raster_count;
        assert!(settle(&mut engine).is_empty());
        assert_eq!(engine.stats().raster_count, count);
    }
}

#[test]
fn parallel_index_matches_serial_pages_and_cancels_before_publication() {
    use std::sync::atomic::Ordering;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    let source = oversize_embedded_draw(20.);
    let doc = snapshot(
        1,
        (0..3000)
            .map(|i| {
                if i % 7 == 0 {
                    source.clone()
                } else {
                    page(100. + (i % 113) as f64, 200., Color::WHITE)
                }
            })
            .collect(),
    );
    let index = digest::Digests::default();
    index.prioritize(&demand(&doc, 1, [2999, 3000]), &[]);
    pool.install(|| index.index(&doc, None));
    assert_eq!(index.progress(), 3000);
    assert!(index.done());
    for (i, sheet) in doc.doc.pages().iter().enumerate() {
        let number = i as u32 + 1;
        let mode = if i % 2 == 0 {
            PaperColorMode::Standard
        } else {
            PaperColorMode::DarkPaper
        };
        assert_eq!(index.pixels(number, mode), Some(visual_digest(sheet, mode)));
        assert_eq!(
            index.nearest(index.get(number).unwrap(), number),
            Some(number)
        );
    }
    let cancelled = digest::Digests::default();
    cancelled.cancel.store(true, Ordering::Relaxed);
    pool.install(|| cancelled.index(&doc, None));
    assert_eq!(cancelled.progress(), 0);
    assert!(!cancelled.done());
}

#[test]
fn cold_partial_reversed_and_fast_scroll_never_admit_a_thumbnail_as_paper() {
    let sheet = page(595., 842., Color::WHITE);
    let plan = raster::OutputPlan::new(&sheet);
    let doc = snapshot(1, vec![sheet]);
    let mut engine = RenderEngine::new(192).unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 1, []), &[1], 1.);
    let thumb = settle(&mut engine)[0].key;
    let p = 8.;
    let bucket = dpi_bucket(3., 2.);
    let expected = plan
        .native(
            visual_digest(&doc.doc.pages()[0], PaperColorMode::Standard),
            bucket,
            p,
        )
        .unwrap();
    for (epoch, velocity, y) in [(2, 1., 1100), (3, 1., 2100), (4, -1., 650), (5, 8., 4800)] {
        let mut d = demand(&doc, epoch, [1]);
        d.velocity = velocity;
        d.bucket = bucket;
        let region = TileRect {
            x: 0,
            y,
            width: 720,
            height: 1000,
        };
        Arc::make_mut(&mut d.visible)[0].region = region;
        engine.demand_native(d, &[], p);
        assert!(engine.lookup(1, bucket, false).is_none());
        let keys = engine.visible_tiles(1).collect::<Vec<_>>();
        assert_eq!(keys, expected.tiles(region).collect::<Vec<_>>());
        if epoch == 2 {
            assert!(engine.unresolved_native_pages().next().is_some());
            // A speculative tile can finish before either visible worker.
            until(&mut engine, |e| {
                let Some(partial) = e.take_ready(raster::MAX_BYTES) else {
                    return false;
                };
                assert_eq!(partial.key.page_digest, expected.full.page_digest);
                assert_eq!(partial.key.dpi_bucket, bucket);
                keys.contains(&partial.key)
            });
            assert!(engine.unresolved_native_pages().next().is_some());
            assert!(engine.lookup(1, bucket, false).is_none());
        }
        let outputs = settle(&mut engine);
        for result in outputs {
            assert_ne!(result.key, thumb);
            assert_eq!(result.key.page_digest, expected.full.page_digest);
            assert_eq!(result.key.dpi_bucket, bucket);
        }
        assert!(engine.unresolved_native_pages().next().is_none());
        assert!(keys.iter().all(|&k| engine.pin(k)));
        if epoch == 2 {
            let next = TileRect {
                y: y + region.height,
                ..region
            };
            assert!(expected.tiles(next).all(|k| engine.pin(k)));
        }
    }
}

#[test]
fn one_at_a_time_chain_warms_the_entire_paper_without_eviction() {
    let doc = snapshot(
        1,
        (1..=22)
            .map(|i| page(594. + f64::from(i), 842., Color::WHITE))
            .collect(),
    );
    let mut engine = RenderEngine::new(512).unwrap();
    let p = 1.02;
    engine.publish(Some(doc.clone()));
    let mut d = demand(&doc, 1, [5]);
    Arc::make_mut(&mut d.visible)[0].region = TileRect {
        x: 0,
        y: 0,
        width: 900,
        height: 1000,
    };
    engine.demand_native(d.clone(), &[], p);
    let mut results = Vec::new();
    until(&mut engine, |e| {
        let stats = e.stats();
        assert!(stats.active_workers + stats.queued + stats.ready_items <= 1);
        if let Some(out) = e.take_ready(usize::MAX) {
            results.push(out);
        }
        !e.pending()
    });
    assert!(engine.stats().used() <= (512 << 20) * 7 / 10);
    assert_eq!(engine.stats().evictions, 0);
    let count = engine.stats().raster_count;
    assert_eq!(results.len(), 22);
    assert!(results.iter().any(|out| out.page_1based == 13));
    for number in (1..=22).rev() {
        d.view_epoch.0 += 1;
        d.target_page = Some(number);
        Arc::make_mut(&mut d.visible)[0].page_1based = number;
        engine.demand_native(d.clone(), &[], p);
        assert!(
            engine.unresolved_native_pages().next().is_none(),
            "cold page {number}"
        );
        assert!(results.iter().any(|r| r.page_1based == number));
    }
    assert!(settle(&mut engine).is_empty());
    assert_eq!(engine.stats().raster_count, count);
}

#[test]
fn fling_admits_fast_visible_pages_before_speculation() {
    let doc = snapshot(
        1,
        (1..=24)
            .map(|i| page(100. + f64::from(i), 150., Color::WHITE))
            .collect(),
    );
    for limit in 4..=6 {
        let mut engine = RenderEngine::new(192).unwrap();
        engine.set_worker_count(limit);
        engine.publish(Some(doc.clone()));
        until(&mut engine, |e| e.indexed());
        engine.demand_native(demand(&doc, 1, [7]), &[], 1.);
        engine.pump();
        assert_eq!(engine.stats().active_workers, 1);
        let mut d = demand(&doc, 2, [19, 20, 21]);
        d.velocity = 9.;
        d.target_page = Some(21);
        let before = engine.stats().raster_count;
        engine.demand_native(d, &[], 1.);
        engine.pump();
        assert_eq!(engine.stats().raster_count, before + 3);
        assert_eq!(engine.stats().queued, 0);
    }
}

#[cfg(feature = "canvas")]
#[test]
fn cold_jump_never_uses_a_thumbnail_even_under_partial_tiles() {
    let doc = snapshot(1, vec![page(595., 842., Color::WHITE)]);
    let mut engine = RenderEngine::new(192).unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 1, []), &[1], 1.);
    let thumbnail = settle(&mut engine)[0].key;
    let mut d = demand(&doc, 2, [1]);
    Arc::make_mut(&mut d.visible)[0].region = TileRect {
        x: 0,
        y: 0,
        width: 1500,
        height: 1500,
    };
    d.target_page = Some(1);
    d.paper = PaperColorMode::DarkPaper;
    engine.demand_native(d.clone(), &[], 6.);
    assert_eq!(engine.page_backing(1), None);
    d.paper = PaperColorMode::Standard;
    d.view_epoch = ViewEpoch(3);
    engine.demand_native(d, &[], 6.);
    assert_eq!(engine.page_backing(1), None);
    assert_eq!(engine.lookup(1, 0, true).unwrap().key, thumbnail);
    until(&mut engine, |e| e.stats().ready_items > 0);
    let first = engine.take_ready(raster::UPLOAD_LIMIT).unwrap();
    assert!(engine.visible_tiles(1).any(|k| k == first.key));
    assert!(engine.unresolved_native_pages().next().is_some());
    assert_eq!(engine.page_backing(1), None);
    assert_eq!(engine.lookup(1, 0, true).unwrap().key, thumbnail);
}

#[test]
fn explicit_settle_schedules_visible_tiles_without_cooldown() {
    let doc = snapshot(1, vec![grid_pdf(&[17], 0.4)]);
    let mut engine = RenderEngine::new(192).unwrap();
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let mut d = demand(&doc, 1, [1]);
    d.velocity = -12.;
    engine.demand_native(d.clone(), &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().raster_count, 0);
    d.velocity = 0.;
    engine.demand_native(d, &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().raster_count, 1);
}

/// Park real workers at a known point. Dropping the release sender unblocks
/// all lanes, even on a failed assertion, without relying on elapsed times.
#[derive(Clone)]
pub(super) struct Gate {
    arrived: crossbeam_channel::Sender<()>,
    release: crossbeam_channel::Receiver<()>,
}

impl Gate {
    fn new() -> (
        Self,
        crossbeam_channel::Receiver<()>,
        crossbeam_channel::Sender<()>,
    ) {
        let (arrived, arrivals) = crossbeam_channel::unbounded();
        let (open, release) = crossbeam_channel::bounded(0);
        (Self { arrived, release }, arrivals, open)
    }

    pub(super) fn block(&self) {
        if self.arrived.send(()).is_ok() {
            let _ = self.release.recv();
        }
    }
}

#[test]
fn partitioned_cache_budgets_share_the_clamped_host_budget() {
    let mut after = RenderEngine::new(0).unwrap();
    let mut before = RenderEngine::new(0).unwrap();
    assert_eq!(after.stats().budget, 192 << 20);
    assert_eq!(before.stats().budget, 192 << 20);

    let max = MAX_CACHE_MIB as usize;
    for (host, after_mib, before_mib) in [
        (0, 96, 96),
        (192, 96, 96),
        (193, 97, 96),
        (256, 128, 128),
        (383, 192, 191),
        (512, 256, 256),
        (usize::MAX, max / 2, max / 2),
    ] {
        after.partition_budget(&mut before, host);
        assert_eq!(after.stats().budget, after_mib << 20, "host {host} MiB");
        assert_eq!(before.stats().budget, before_mib << 20, "host {host} MiB");
        assert_eq!(
            after.stats().budget + before.stats().budget,
            host.clamp(192, max) << 20
        );
        after.set_budget(host);
        assert_eq!(after.stats().budget, host.clamp(192, max) << 20);
    }
}

#[test]
fn partitioned_worker_counts_share_the_host_limit_and_restore_standalone() {
    let mut after = RenderEngine::new(192).unwrap();
    let mut before = RenderEngine::new(192).unwrap();
    let range = RenderEngine::worker_count_range();
    let max = *range.end();
    for host in [0, 1, 2, 3, 4, usize::MAX] {
        after.partition_workers(&mut before, host);
        let limit = host.clamp(*range.start(), max);
        let after_slots = after.stats().total_workers;
        let before_slots = before.stats().total_workers;
        assert_eq!(after_slots + before_slots, limit, "host {host}");
        if limit > 1 {
            assert_eq!((after_slots, before_slots), (limit.div_ceil(2), limit / 2));
        }
        after.set_worker_count(host);
        assert_eq!(after.stats().total_workers, limit);
    }
}

const AFTER_PIXEL: [u8; 4] = [0, 0, 255, 255];
const BEFORE_PIXEL: [u8; 4] = [255, 0, 0, 255];

fn indexed_partition_fixture(
    build: u64,
    page_count: u32,
    [blue, green, red, alpha]: [u8; 4],
) -> (RenderEngine, Arc<PreviewSnapshot>) {
    let doc = snapshot(
        build,
        (1..=page_count)
            .map(|n| {
                page(
                    16. + f64::from(n),
                    12.,
                    Color::from_u8(red, green, blue, alpha),
                )
            })
            .collect(),
    );
    let mut engine = RenderEngine::new(192).unwrap();
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    (engine, doc)
}

fn assert_partition_rasters(
    mut outputs: Vec<ReadyRaster>,
    doc: &PreviewSnapshot,
    count: u32,
    pixel: [u8; 4],
) {
    outputs.sort_by_key(|out| out.page_1based);
    assert_eq!(outputs.len(), count as usize);
    for (number, out) in (1..=count).zip(outputs) {
        assert_eq!(out.build_id, doc.id);
        assert_eq!(out.page_1based, number);
        assert_eq!(out.buffer.width(), 16 + number);
        assert_eq!(out.buffer.height(), 12);
        assert_eq!(&out.buffer.pixels()[..4], &pixel);
    }
}

#[test]
fn single_partitioned_worker_runs_either_side_first_and_releases_after_cancellation() {
    for (before_first, cancel_first) in [(false, false), (true, false), (false, true)] {
        let (mut after, after_doc) = indexed_partition_fixture(1, 1, AFTER_PIXEL);
        let (mut before, before_doc) = indexed_partition_fixture(2, 1, BEFORE_PIXEL);
        after.partition_workers(&mut before, 1);
        let after_side = (&mut after, &after_doc, AFTER_PIXEL);
        let before_side = (&mut before, &before_doc, BEFORE_PIXEL);
        let ((first, first_doc, first_pixel), (second, second_doc, second_pixel)) = if before_first
        {
            (before_side, after_side)
        } else {
            (after_side, before_side)
        };

        let (gate, started, release_first) = Gate::new();
        first.next_raster_gate = Some(gate);
        first.demand_native(demand(first_doc, 1, [1]), &[], 1.);
        first.pump();
        started.recv_timeout(Duration::from_secs(15)).unwrap();

        let (gate, started, release_second) = Gate::new();
        second.next_raster_gate = Some(gate);
        second.demand_native(demand(second_doc, 1, [1]), &[], 1.);
        second.pump();
        assert_eq!(first.stats().active_workers, 1);
        assert_eq!(first.stats().total_workers, 1);
        assert_eq!(second.stats().active_workers, 0);
        assert_eq!(second.stats().total_workers, 0);
        assert_eq!(second.stats().queued, 1);
        assert!(second.next_raster_gate.is_some());

        if cancel_first {
            first.publish(None);
            first.pump();
            second.pump();
            assert_eq!(first.stats().active_workers, 1);
            assert_eq!(second.stats().queued, 1);
            assert!(second.next_raster_gate.is_some());
        }

        drop(release_first);
        let first_outputs = settle(first);
        if cancel_first {
            assert!(first_outputs.is_empty());
            assert_eq!(first.stats().stale_drops, 1);
            assert_eq!(first.stats().reserved, 0);
        } else {
            assert_partition_rasters(first_outputs, first_doc, 1, first_pixel);
        }
        until(second, |_| !started.is_empty());
        assert_eq!(second.stats().active_workers, 1);
        assert_eq!(second.stats().total_workers, 1);
        assert_eq!(first.stats().active_workers, 0);
        assert_eq!(first.stats().total_workers, 0);
        drop(release_second);
        assert_partition_rasters(settle(second), second_doc, 1, second_pixel);
    }
}

#[test]
fn replacing_the_before_engine_keeps_its_cancelled_job_in_the_worker_limit() {
    let (mut after, _) = indexed_partition_fixture(1, 1, AFTER_PIXEL);
    let (mut stale, stale_doc) = indexed_partition_fixture(2, 1, BEFORE_PIXEL);
    let (mut before, before_doc) = indexed_partition_fixture(3, 1, BEFORE_PIXEL);
    after.partition_workers(&mut stale, 1);

    let (gate, started, release_stale) = Gate::new();
    stale.next_raster_gate = Some(gate);
    stale.demand_native(demand(&stale_doc, 1, [1]), &[], 1.);
    until(&mut stale, |_| !started.is_empty());
    stale.publish(None);
    drop(stale);
    after.partition_workers(&mut before, 1);

    let (gate, started, release_before) = Gate::new();
    before.next_raster_gate = Some(gate);
    before.demand_native(demand(&before_doc, 1, [1]), &[], 1.);
    before.pump();
    assert_eq!(before.stats().active_workers, 0);
    assert_eq!(before.stats().queued, 1);
    assert!(before.next_raster_gate.is_some());

    drop(release_stale);
    until(&mut before, |_| !started.is_empty());
    drop(release_before);
    assert_partition_rasters(settle(&mut before), &before_doc, 1, BEFORE_PIXEL);
}

#[test]
fn partitioned_workers_admit_one_more_raster_only_after_a_slot_opens() {
    for host in [2, 4] {
        let slots = host / 2;
        let page_count = u32::try_from(slots + 1).unwrap();
        let (mut after, after_doc) = indexed_partition_fixture(1, page_count, AFTER_PIXEL);
        let (mut before, before_doc) = indexed_partition_fixture(2, page_count, BEFORE_PIXEL);
        after.partition_workers(&mut before, host);

        let mut held_sides = Vec::new();
        for (engine, doc, pixel) in [
            (&mut after, &after_doc, AFTER_PIXEL),
            (&mut before, &before_doc, BEFORE_PIXEL),
        ] {
            let mut holds = Vec::new();
            for number in 1..page_count {
                let (gate, started, release) = Gate::new();
                engine.next_raster_gate = Some(gate);
                engine.demand_native(demand(doc, u64::from(number), 1..=number), &[], 1.);
                engine.pump();
                started.recv_timeout(Duration::from_secs(15)).unwrap();
                holds.push(release);
            }
            held_sides.push((engine, doc, pixel, holds));
        }

        let mut waiting = Vec::new();
        for (engine, doc, _, _) in &mut held_sides {
            let (gate, started, release) = Gate::new();
            engine.next_raster_gate = Some(gate);
            engine.demand_native(demand(doc, u64::from(page_count), 1..=page_count), &[], 1.);
            engine.pump();
            assert_eq!(engine.stats().active_workers, slots);
            assert_eq!(engine.stats().queued, 1);
            assert!(engine.next_raster_gate.is_some());
            waiting.push((started, release));
        }

        for ((engine, _, _, holds), (started, _)) in held_sides.iter_mut().zip(&waiting) {
            drop(holds.pop().unwrap());
            until(engine, |_| !started.is_empty());
            assert_eq!(engine.stats().active_workers, slots);
        }
        for ((engine, doc, pixel, holds), (_, release)) in held_sides.into_iter().zip(waiting) {
            drop(holds);
            drop(release);
            assert_partition_rasters(settle(engine), doc, page_count, pixel);
        }
    }
}

#[test]
fn latest_visible_arrival_overtakes_the_previous_stack_even_at_capacity() {
    let doc = snapshot(
        1,
        (1..=67)
            .map(|n| page(f64::from(n), 30., Color::WHITE))
            .collect(),
    );
    let mut engine = RenderEngine::new(192).unwrap();
    engine.set_worker_count(1);
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let (gate, arrived, release) = Gate::new();
    engine.next_raster_gate = Some(gate);
    engine.demand_native(demand(&doc, 1, [1]), &[], 1.);
    until(&mut engine, |_| !arrived.is_empty());
    for end in [65, 66, 67] {
        engine.demand_native(demand(&doc, u64::from(end), 2..=end), &[], 1.);
        engine.pump();
        assert_eq!(engine.stats().queued, 64);
    }
    drop(release);
    let results = settle(&mut engine);
    assert_eq!(results.len(), 66);
    assert_eq!(results[0].page_1based, 67);
    assert_eq!(results[1].page_1based, 66);
}

#[test]
fn late_second_digest_and_reverse_completion_preserve_target_upload_order() {
    let doc = snapshot(
        1,
        vec![
            page(4096., 2048., Color::WHITE),
            page(40., 40., Color::WHITE),
        ],
    );
    let mut engine = RenderEngine::try_default().unwrap();
    engine.set_worker_count(2);
    let (digest, indexing, release_digest) = Gate::new();
    let (raster, rendering, release_raster) = Gate::new();
    engine.digest_gate = Some((2, digest));
    engine.next_raster_gate = Some(raster);
    engine.publish(Some(doc.clone()));
    let mut d = demand(&doc, 1, [1, 2]);
    d.target_page = Some(1);
    engine.demand_native(d, &[], 1.);

    // Synchronize on worker state. Time only bounds a broken test.
    fn pump_until(engine: &mut RenderEngine, done: impl Fn(&RenderEngine) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done(engine) {
            engine.pump();
            assert!(Instant::now() < deadline, "{:?}", engine.stats());
            std::thread::yield_now();
        }
    }
    pump_until(&mut engine, |_| {
        !indexing.is_empty() && !rendering.is_empty()
    });
    assert!(engine.digest(1).is_some());
    assert!(engine.digest(2).is_none());
    assert_eq!(engine.stats().active_workers, 1);

    // Rebuild while page 1 is in flight. Only page 2 can complete first.
    drop(release_digest);
    pump_until(&mut engine, |e| e.stats().ready_items == 1);
    assert_eq!(engine.stats().active_workers, 1);
    drop(release_raster);
    pump_until(&mut engine, |e| e.stats().ready_items == 2);

    engine.begin_frame();
    let first = engine.take_ready(raster::UPLOAD_LIMIT).unwrap();
    assert_eq!(first.page_1based, 1);
    assert_eq!(first.buffer.pixels().len(), raster::UPLOAD_LIMIT);
    assert!(engine.take_ready(0).is_none());
    assert_eq!(engine.stats().ready_items, 1);
    engine.begin_frame();
    let second = engine.take_ready(raster::UPLOAD_LIMIT).unwrap();
    assert_eq!(second.page_1based, 2);
    assert_eq!(second.buffer.pixels().len(), 6400);
    assert_eq!(engine.stats().ready_items, 0);
}

#[test]
fn changing_target_reorders_ready_pages_without_rerasterizing() {
    let doc = snapshot(
        1,
        vec![page(40., 40., Color::WHITE), page(50., 50., Color::WHITE)],
    );
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let mut d = demand(&doc, 1, [1, 2]);
    d.target_page = Some(2);
    engine.demand_native(d.clone(), &[], 1.);
    until(&mut engine, |e| e.stats().ready_items == 2);
    d.view_epoch = ViewEpoch(2);
    d.target_page = Some(1);
    engine.demand_native(d, &[], 1.);
    engine.pump();
    for page in [1, 2] {
        let out = engine.take_ready(raster::UPLOAD_LIMIT).unwrap();
        assert_eq!(out.page_1based, page);
        assert_eq!(out.view_epoch, ViewEpoch(2));
    }
    assert_eq!(engine.stats().raster_count, 2);
}

#[test]
fn full_dispatch_heap_still_reorders_retained_visible_tail() {
    let doc = snapshot(
        1,
        (1..=68)
            .map(|i| page(f64::from(i), 10., Color::WHITE))
            .collect(),
    );
    let mut engine = RenderEngine::try_default().unwrap();
    engine.set_worker_count(1);
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let mut d = demand(&doc, 1, [1, 2, 3]);
    d.target_page = Some(1);
    engine.demand_native(d, &[], 1.);
    until(&mut engine, |e| e.stats().ready_items == 3);

    // New pages fill the heap before the center-out walk reaches 2 and 1.
    let mut expanded = demand(&doc, 2, 1..=68);
    expanded.target_page = Some(3);
    engine.demand_native(expanded, &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().queued, 63);
    for page in [3, 2, 1] {
        assert_eq!(
            engine.take_ready(raster::UPLOAD_LIMIT).unwrap().page_1based,
            page
        );
    }
}

#[test]
fn visible_raster_completes_with_index_and_speculation_parked_at_every_limit() {
    let book = |generation, color: Color| {
        snapshot(
            generation,
            (1..=32)
                .map(|n| page(100. + f64::from(n), 150., color.clone()))
                .collect(),
        )
    };
    let old = book(1, Color::WHITE);
    let new = book(2, Color::BLACK);
    for (limit, background) in [(1, 0), (2, 1), (3, 1), (4, 1), (5, 1), (6, 1)] {
        let mut engine = RenderEngine::new(192).unwrap();
        engine.set_worker_count(limit);
        let (gate, warming, release_warm) = Gate::new();
        engine.prewarm_gate = Some(gate);
        engine.publish(Some(old.clone()));
        until(&mut engine, |e| e.indexed());
        engine.demand_native(demand(&old, 1, [7]), &[20], 1.);
        engine.pump();
        if limit <= 2 {
            assert_eq!(engine.stats().active_workers, limit);
        }
        until(&mut engine, |e| {
            while e.take_ready(raster::UPLOAD_LIMIT).is_some() {}
            if limit == 1 {
                !e.pending()
            } else {
                warming.len() == background
            }
        });
        assert_eq!(engine.stats().active_workers, background);
        if limit == 1 {
            // A requested strip image still runs after the visible page.
            assert_eq!(engine.stats().raster_count, 2);
            assert!(engine.lookup(20, 0, true).is_some());
        }

        // Hold every digest lane on batch two. Page 2 was indexed by batch
        // one. Old non-preemptible raster jobs still hold their physical lanes.
        let (gate, indexing, release_index) = Gate::new();
        engine.index_gate = Some(gate);
        engine.publish(Some(new.clone()));
        until(&mut engine, |_| indexing.len() == digest::INDEX_THREADS);
        assert!(!engine.indexed());
        assert!(engine.digest(2).is_some());
        engine.demand_native(demand(&new, 2, [2]), &[], 1.);
        until(&mut engine, |e| {
            let Some(out) = e.take_ready(raster::UPLOAD_LIMIT) else {
                return false;
            };
            assert_eq!(out.page_1based, 2);
            assert_eq!(out.build_id, new.id);
            assert_eq!(&out.buffer.pixels()[..4], &[0, 0, 0, 255]);
            true
        });
        assert!(!engine.indexed());
        assert_eq!(warming.len(), background);
        drop((release_index, release_warm));
        engine.publish(None);
        until(&mut engine, |e| {
            while let Some(key) = e.take_retired() {
                e.ack_retired(key);
            }
            !e.pending()
        });
    }
}

fn grid_pdf(pitches: &[usize], stroke: f32) -> Page {
    use std::fmt::Write;
    use typst::{
        Library, LibraryExt, World,
        diag::FileResult,
        foundations::{Bytes, Datetime, Duration as TimeDelta},
        syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot},
        text::{Font, FontBook},
        utils::LazyHash,
    };
    // Build an actual PDF so the regression exercises Hayro's minimum
    // device stroke, including a dense series of short axis ticks.
    let mut stream = format!("1 g 0 0 600 800 re f 0 G {stroke} w\n");
    let width = 600 / pitches.len();
    for (i, &pitch) in pitches.iter().enumerate() {
        let left = i * width;
        let right = left + width;
        for x in (left..=right).step_by(pitch) {
            writeln!(stream, "{x} 0 m {x} 800 l").unwrap();
        }
        stream.push_str("S\n");
        for y in (0..=800).step_by(pitch) {
            writeln!(stream, "{left} {y} m {right} {y} l").unwrap();
        }
        stream.push_str("S\n");
    }
    for x in (0..600).step_by(4) {
        writeln!(stream, "{x} 395 m {x} 405 l S").unwrap();
    }
    let mut pdf = String::from("%PDF-1.4\n");
    let mut xref = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (i, object) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Resources << >> /Contents 4 0 R >>",
        &format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
    ]
    .iter()
    .enumerate()
    {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
    }
    let offset = pdf.len();
    write!(
        pdf,
        "{xref}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )
    .unwrap();

    struct Figure(LazyHash<Library>, LazyHash<FontBook>, Bytes);
    impl World for Figure {
        fn main(&self) -> FileId {
            RootedPath::new(
                VirtualRoot::Project,
                VirtualPath::new("figure.typ").unwrap(),
            )
            .intern()
        }
        fn library(&self) -> &LazyHash<Library> {
            &self.0
        }
        fn book(&self) -> &LazyHash<FontBook> {
            &self.1
        }
        fn font(&self, _: usize) -> Option<Font> {
            None
        }
        fn today(&self, _: Option<TimeDelta>) -> Option<Datetime> {
            None
        }
        fn source(&self, id: FileId) -> FileResult<Source> {
            Ok(Source::new(
                id,
                r#"#set page(width: 600pt, height: 800pt, margin: 0pt, fill: white)
#image("grid.pdf", width: 100%, height: 100%)"#
                    .into(),
            ))
        }
        fn file(&self, _: FileId) -> FileResult<Bytes> {
            Ok(self.2.clone())
        }
    }
    let world = Figure(
        LazyHash::new(Library::default()),
        LazyHash::new(FontBook::new()),
        Bytes::from_string(pdf),
    );
    let compiled = typst::compile::<PagedDocument>(&world).output.unwrap();
    let mut sheet = compiled.pages()[0].clone();
    let mut nested = Frame::hard(sheet.frame.size());
    nested.push(
        Point::zero(),
        FrameItem::Group(typst::layout::GroupItem::new(sheet.frame)),
    );
    sheet.frame = nested;
    sheet
}

fn grid_luminance(image: &BgraBuffer, columns: std::ops::Range<usize>) -> f64 {
    assert_eq!((image.width(), image.height()), (240, 320));
    let interior = image
        .pixels()
        .as_chunks::<{ 240 * 4 }>()
        .0
        .iter()
        .skip(10)
        .take(300)
        .flat_map(|row| &row.as_chunks::<4>().0[columns.clone()]);
    let mut sum = 0u64;
    for pixel in interior {
        assert_eq!(pixel[3], 255);
        assert!(pixel[0] >= 8, "crushed grid intersection");
        sum += u64::from(pixel[0]);
    }
    sum as f64 / (columns.len() as f64 * 300. * 255.)
}

#[test]
fn dense_pdf_figure_stays_bright_on_the_cold_thumbnail_path() {
    let sheet = grid_pdf(&[18], 0.4);
    let doc = snapshot(1, vec![sheet]);
    let mut engine = RenderEngine::try_default().unwrap();
    engine.publish(Some(doc.clone()));
    engine.demand_native(demand(&doc, 1, []), &[1], 1.);
    let mean = grid_luminance(&settle(&mut engine)[0].buffer, 10..230);
    assert!((0.85..0.995).contains(&mean), "figure luminance {mean:.4}");
}

#[test]
fn dense_pdf_mesh_preserves_white_space_on_cold_and_resident_paths() {
    // One full-height panel per pitch. Sample each interior separately
    // so a sparse grid cannot hide a blackout in its dense neighbor.
    let sheet = grid_pdf(&[4, 2, 1], 0.1);
    assert_eq!(raster::OutputPlan::new(&sheet).thumbnail().cold_edge(), 960);
    let doc = snapshot(1, vec![sheet]);
    let mut cold = [0.; 3];
    for edge in [0, 640, 800, 1920, 2560] {
        let mut engine = RenderEngine::try_default().unwrap();
        engine.publish(Some(doc.clone()));
        let p = if edge == 0 { 1. } else { edge as f32 / 800. };
        let resident = if edge > 0 {
            engine.demand_native(demand(&doc, 1, [1]), &[], p);
            let main = settle(&mut engine);
            assert_eq!(main.len(), 1);
            assert_eq!(main[0].buffer.height(), edge);
            assert_eq!(engine.lookup(1, 0, true).is_some(), edge >= 640);
            main
        } else {
            Vec::new()
        };
        engine.demand_native(demand(&doc, 2, (edge > 0).then_some(1)), &[1], p);
        let thumb = settle(&mut engine);
        assert_eq!(thumb.len(), 1);
        assert_eq!(engine.strip_backing(1).is_some(), edge >= 640);
        assert_eq!(engine.stats().raster_count, 1);
        for (i, (pitch, min_mean)) in [
            (4, 0.75),
            (2, 0.60),
            (1, if edge == 1920 { 0.33 } else { 0.45 }),
        ]
        .into_iter()
        .enumerate()
        {
            let start = 80 * i + 10;
            let mean = grid_luminance(&thumb[0].buffer, start..start + 60);
            eprintln!("grid pitch={pitch} pt resident={edge} px mean={mean:.5}");
            assert!(
                (min_mean..0.99).contains(&mean),
                "pitch={pitch} edge={edge} mean={mean:.5}"
            );
            if edge == 0 {
                cold[i] = mean;
            } else {
                // Different intermediate resolutions round fractional texels differently.
                assert!((mean - cold[i]).abs() < 0.01);
            }
        }
        drop(resident);
    }
}

#[test]
fn eight_by_eight_box_rounds_once_and_composites_transparent_pixels() {
    let source = TileRect {
        x: 0,
        y: 0,
        width: 16,
        height: 8,
    };
    let dest = TileRect {
        width: 2,
        height: 1,
        ..source
    };
    let mut input = [0, 0, 0, 255].repeat(16 * 8);
    for (i, pixel) in input.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if i % 16 < 8 {
            *pixel = [i as u8, 255, 3, 255];
        }
    }
    let reduce = |input: &[u8]| {
        raster::downsample(input, source, dest, PaperColorMode::Standard, &false.into())
            .expect("8x downsample")
    };
    assert_eq!(reduce(&input).pixels(), &[60, 255, 3, 255, 0, 0, 0, 255]);
    input[8 * 4 + 3] = 0;
    assert_eq!(reduce(&input).pixels(), &[60, 255, 3, 255, 4, 4, 4, 255]);
}

#[test]
fn thumbnails_reuse_completed_and_resident_pages_without_another_raster() {
    for open_at_start in [true, false] {
        let mut engine = RenderEngine::try_default().unwrap();
        let doc = snapshot(1, vec![page(600., 800., Color::BLUE)]);
        engine.publish(Some(doc.clone()));
        let initial: &[u32] = if open_at_start { &[1] } else { &[] };
        engine.demand_native(demand(&doc, 1, [1]), initial, 1.);
        let mut output = settle(&mut engine);
        if !open_at_start {
            engine.demand_native(demand(&doc, 2, [1]), &[1], 1.);
            output.extend(settle(&mut engine));
        }
        assert_eq!(engine.stats().raster_count, 1);
        assert_eq!(output.len(), 2);
        assert_eq!(output[1].buffer.height(), 320);
        assert_eq!(
            &output[1].buffer.pixels()[..4],
            &output[0].buffer.pixels()[..4]
        );
        assert_eq!(engine.lookup(1, 0, true).unwrap().key, output[1].key);
        assert_eq!(engine.strip_backing(1), Some(output[0].key));
    }
}

#[test]
fn fractional_box_weights_are_exact_in_both_axes_and_alpha_composites_before_filtering() {
    let source = TileRect {
        x: 0,
        y: 0,
        width: 3,
        height: 3,
    };
    let dest = TileRect {
        width: 2,
        height: 2,
        ..source
    };
    let mut input = [0, 0, 0, 255].repeat(9);
    input[0..4].copy_from_slice(&[0, 120, 255, 0]);
    input[16..20].copy_from_slice(&[255, 0, 0, 128]);
    let out = raster::downsample(
        &input,
        source,
        dest,
        PaperColorMode::Standard,
        &false.into(),
    )
    .unwrap();
    assert_eq!(&out.pixels()[..4], &[142, 127, 127, 255]);
    assert_eq!(&out.pixels()[4..], &[28, 14, 14, 255].repeat(3));
}

#[cfg(feature = "canvas")]
#[test]
fn settled_zoom_requests_one_background_trim_after_the_final_upload() {
    let mut engine = RenderEngine::try_default().unwrap();
    let doc = snapshot(1, vec![page(100., 100., Color::WHITE)]);
    engine.publish(Some(doc.clone()));
    engine.submit_viewport(demand(&doc, 1, [1]), Default::default(), 1., false);
    engine.submit_viewport(demand(&doc, 2, [1]), Default::default(), 4. / 3., false);
    until(&mut engine, |engine| engine.has_ready());
    engine.evict_if_idle(|_| panic!("upload still pending"));
    assert_eq!(settle(&mut engine).len(), 1);
    let mut requests = Vec::new();
    for _ in 0..2 {
        engine.evict_if_idle(|age| {
            requests.push(age);
            typeditor_core::compiler::request_comemo_evict(age);
        });
    }
    assert_eq!(requests, [1]);
}

#[cfg(feature = "canvas")]
#[test]
fn widening_reuses_a_single_tier_until_proactive_upgrade_and_prunes_after_paint() {
    let mut engine = RenderEngine::new(192).unwrap();
    let doc = snapshot(1, vec![page(595., 842., Color::WHITE)]);
    engine.publish(Some(doc.clone()));
    let submit = |engine: &mut RenderEngine, epoch, display: f32| {
        let mut d = demand(&doc, epoch, [1]);
        d.bucket = dpi_bucket(f64::from(display) * 0.75, 1.);
        engine.submit_viewport(d, Default::default(), display, false);
    };
    submit(&mut engine, 1, (750. - 60.) / 595.);
    let old = settle(&mut engine)[0].key;
    assert_eq!(old.tile_rect.width, 1190);
    for width in [850, 950, 1050] {
        submit(&mut engine, width, (width as f32 - 60.) / 595.);
        assert_eq!(engine.lookup(1, 0, false).unwrap().key, old);
        assert!(settle(&mut engine).is_empty());
        assert_eq!(engine.stats().raster_count, 1);
    }
    submit(&mut engine, 1051, 1.76);
    engine.pump();
    assert_eq!(engine.stats().active_workers, 1);
    assert_eq!(engine.page_backing(1), Some(old));
    let new = engine.visible_tiles(1).next().unwrap();
    assert_eq!(new.tile_rect.width, (595. * 8f32.sqrt()).round() as u32);
    until(&mut engine, |e| e.has_ready());
    assert_eq!(engine.promote(usize::MAX, true).unwrap().key, new);
    assert!(engine.pin(old));
    engine.confirm_page(1);
    assert!(!engine.pin(old));
    assert!(engine.pin(new));
    assert_eq!(engine.take_retired(), Some(old));
    engine.ack_retired(old);
    for display in [1.759, 1.76, 0.55 * 8f32.sqrt()] {
        submit(&mut engine, 1052, display);
        assert!(settle(&mut engine).is_empty());
        assert_eq!(engine.lookup(1, 0, false).unwrap().key, new);
    }
    submit(&mut engine, 1053, 0.55 * 8f32.sqrt() - 0.001);
    assert_eq!(engine.page_backing(1), Some(new));
    assert_eq!(settle(&mut engine)[0].key, old);
    assert!(!engine.pin(new));
}

#[cfg(feature = "canvas")]
#[test]
fn supersampling_caps_whole_pages_and_preserves_exact_tile_coordinates() {
    let doc = snapshot(
        1,
        vec![
            page(595., 842., Color::WHITE),
            page(760., 1300., Color::WHITE),
            page(760., 1700., Color::WHITE),
            page(2700., 2700., Color::WHITE),
        ],
    );
    let mut engine = RenderEngine::new(192).unwrap();
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    let mut d = demand(&doc, 1, 1..=4);
    Arc::make_mut(&mut d.visible)[3].region.x = 2345;
    engine.submit_viewport(d, Default::default(), 2.4, false);
    for (page, density) in [(1, 4.), (2, 8f32.sqrt()), (3, 2.4)] {
        let sheet = &doc.doc.pages()[page as usize - 1];
        assert_eq!(
            engine.whole_extent(page),
            raster::dimensions_at(sheet.frame.size(), density)
        );
    }
    assert!(engine.is_tiled(4));
    let tile = engine.visible_tiles(4).next().unwrap().tile_rect;
    assert_eq!((tile.x, tile.width), (2048, 1024));
}

#[cfg(feature = "canvas")]
#[test]
fn rail_drag_promotes_running_and_ready_thumbnails_and_discards_only_departures() {
    use super::engine::ThumbnailDemand;
    let doc = snapshot(
        1,
        (1..=30)
            .map(|n| page(f64::from(n), 400., Color::BLUE))
            .collect(),
    );
    let mut e = RenderEngine::new(192).unwrap();
    e.set_worker_count(4);
    e.publish(Some(doc.clone()));
    until(&mut e, |e| e.indexed());
    let strip = |visible: &[u32], warm: &[u32]| ThumbnailDemand {
        visible: smallvec::SmallVec::from_slice(visible),
        warm: smallvec::SmallVec::from_slice(warm),
    };
    let parked = e.park_rasters();
    e.submit_viewport(demand(&doc, 1, []), strip(&[], &[10, 11]), 1., false);
    e.pump();
    assert_eq!(e.stats().active_workers, 2);
    e.submit_viewport(demand(&doc, 1, []), strip(&[11], &[10]), 1., false);
    drop(parked);
    until(&mut e, |e| e.stats().ready_items == 2);
    assert_eq!(e.stats().stale_drops, 0);
    assert_eq!(e.stats().raster_count, 2);
    e.submit_viewport(demand(&doc, 2, []), strip(&[10], &[11]), 1., false);
    e.pump();
    assert_eq!(e.take_ready(usize::MAX).unwrap().page_1based, 10);
    e.submit_viewport(demand(&doc, 3, []), strip(&[12], &[]), 1., true);
    assert_eq!(e.stats().stale_drops, 1);
    let ready = settle(&mut e);
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].page_1based, 12);
    assert_eq!(e.stats().raster_count, 3);
}

#[cfg(feature = "canvas")]
#[test]
fn visible_strip_uses_foreground_slots_before_neighbors() {
    let doc = snapshot(
        1,
        (1..=12)
            .map(|n| page(f64::from(n), 400., Color::BLUE))
            .collect(),
    );
    let mut e = RenderEngine::new(192).unwrap();
    e.set_worker_count(3);
    e.publish(Some(doc.clone()));
    until(&mut e, |e| e.indexed());
    let (gate, arrivals, release) = Gate::new();
    e.next_raster_gate = Some(gate);
    e.demand_native(demand(&doc, 1, [1]), &[10, 9], 1.);
    e.pump();
    assert_eq!(e.stats().active_workers, 3);
    until(&mut e, |e| !arrivals.is_empty() && e.has_ready());
    let first = e.take_ready(usize::MAX).unwrap();
    assert!(matches!(first.page_1based, 9 | 10));
    assert_eq!(first.buffer.height(), 320);
    drop(release);
    settle(&mut e);
}

#[test]
fn main_backing_compares_physical_extents_and_preserves_the_thumbnail() {
    let square = |side| TileRect {
        x: 0,
        y: 0,
        width: side,
        height: side,
    };
    let mut cache = cache::Cache::new(192);
    let digest = [42; 32];
    let mut thumb = charge(5, 320, true);
    thumb.digest = digest;
    enter(&mut cache, thumb);
    let mut keys = Vec::new();
    for (i, edge) in [650, 590, 620, 680].into_iter().enumerate() {
        let mut c = charge(i as u32, edge, false);
        c.key.dpi_bucket = 0;
        c.digest = digest;
        enter(&mut cache, c);
        keys.push(c.key);
    }
    assert_eq!(
        cache.best_main_fallback(digest, square(630), None),
        Some(keys[0])
    );
    assert_eq!(
        cache.best_main_fallback(digest, square(690), None),
        Some(keys[3])
    );
    assert_eq!(
        cache.best_main_fallback(digest, square(600), None),
        Some(keys[2])
    );
    cache.prune(digest, keys[2].page_digest);
    assert_eq!(cache.thumb(digest), Some(thumb.key));
    assert_eq!(
        cache.best_main_fallback(digest, square(700), None),
        Some(keys[2])
    );
    assert_eq!(cache.stats.evictions, 3);
}

#[test]
fn stand_in_cost_penalizes_magnification_but_keeps_distant_main_images() {
    let rect = |width, height| TileRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let cost = |w, h| cache::stand_in_cost(rect(w, h), rect(1000, 1500));
    assert_eq!(cost(1000, 1500), Some(0.));
    assert!(cost(2000, 3000).unwrap() < cost(500, 750).unwrap());
    assert_eq!(cost(250, 1500), Some(-2. * 0.25_f64.ln()));
    assert_eq!(cost(1000, 375), cost(250, 1500));
    assert!(cost(0, 1500).is_none());
}

#[test]
fn large_book_stops_at_either_byte_or_distance_limit_without_churn() {
    let doc = snapshot(
        1,
        (0..3000)
            .map(|i| page(595. + f64::from(i) / 100., 842., Color::WHITE))
            .collect(),
    );
    for density in [0.25, 2.] {
        let mut engine = RenderEngine::new(256).unwrap();
        engine.publish(Some(doc.clone()));
        engine.demand_native(demand(&doc, 1, [1500]), &[], density);
        let mut count = 0;
        until(&mut engine, |e| {
            let s = e.stats();
            assert!(s.used() <= s.budget * 7 / 10 && s.evictions == 0);
            assert!(s.active_workers + s.ready_items + s.queued <= 1);
            if let Some(out) = e.take_ready(usize::MAX) {
                assert!(out.page_1based.abs_diff(1500) <= 32);
                count += 1;
            }
            !e.pending()
        });
        if density < 1. {
            assert_eq!(count, 1 + 64);
        } else {
            assert!((20..25).contains(&count));
            assert!(engine.stats().used() > engine.stats().budget * 65 / 100);
        }
    }
}

#[cfg(feature = "canvas")]
#[test]
fn closed_strip_waits_for_the_main_chain_then_reuses_its_pixels() {
    let doc = snapshot(
        1,
        (0..22)
            .map(|i| page(500. + f64::from(i), 800., Color::WHITE))
            .collect(),
    );
    let mut engine = RenderEngine::new(512).unwrap();
    engine.publish(Some(doc.clone()));
    let strip = engine::ThumbnailDemand {
        warm: (1..=22).collect(),
        ..Default::default()
    };
    engine.submit_viewport(demand(&doc, 1, [1]), strip, 1., false);
    let results = settle(&mut engine);
    assert_eq!(results.len(), 44);
    assert!(results[..22].iter().all(|r| r.buffer.height() > 320));
    assert!(results[22..].iter().all(|r| r.buffer.height() == 320));
    assert_eq!(engine.stats().raster_count, 22);
}

#[test]
fn single_worker_preempts_visible_cold_pdf_only_for_higher_priority_text() {
    use raster::{RasterBackend, RasterRequest, TypstCpuBackend};
    struct HeldPdf {
        gate: Gate,
        events: crossbeam_channel::Sender<(u64, String, bool)>,
    }
    impl RasterBackend for HeldPdf {
        fn has_cold_pdf(&self, page: &Page, _: f32, _: &raster::PdfAssetCache) -> bool {
            page.number == 7
        }
        fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)> {
            let number = request.page.number;
            if number == 7 {
                self.gate.block();
            }
            self.events
                .send((
                    number,
                    std::thread::current().name()?.to_owned(),
                    request.cancel.load(std::sync::atomic::Ordering::Relaxed),
                ))
                .unwrap();
            TypstCpuBackend.render(request)
        }
    }
    let mut pages = vec![page(200., 200., Color::WHITE); 13];
    pages[6] = grid_pdf(&[21], 0.3);
    pages[6].number = 7;
    pages[12] = raster::regressions::compile("Foreground text", vec![]);
    pages[12].number = 13;
    let doc = snapshot(1, pages);
    let (gate, arrived, release) = Gate::new();
    let (events, log) = crossbeam_channel::unbounded();
    let mut engine = RenderEngine::with_backend(192, Arc::new(HeldPdf { gate, events })).unwrap();
    engine.set_worker_count(1);
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    engine.publish(Some(doc.clone()));
    until(&mut engine, |e| e.indexed());
    engine.demand_native(demand(&doc, 1, [7]), &[], 1.);
    until(&mut engine, |_| !arrived.is_empty());
    let reserved = engine.stats().reserved;
    let mut view = demand(&doc, 2, [7, 13]);
    view.target_page = Some(7);
    engine.demand_native(view, &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().raster_count, 1);
    let mut view = demand(&doc, 3, [7, 13]);
    view.target_page = Some(13);
    engine.demand_native(view, &[], 1.);
    engine.pump();
    assert_eq!(engine.stats().active_workers, 2);
    until(&mut engine, |e| e.has_ready());
    let text = engine.take_ready(raster::MAX_BYTES).unwrap();
    assert_eq!(text.page_1based, 13);
    assert!(text.buffer.pixels().iter().any(|&v| v < 128));
    let (page, lane, cancelled) = log.try_recv().unwrap();
    assert!(page == 13 && lane.contains("-fast-") && !cancelled);
    assert_eq!(engine.stats().reserved, reserved);
    drop(release);
    let retried = settle(&mut engine);
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].page_1based, 7);
    for expected in [true, false] {
        let (page, lane, cancelled) = log.try_recv().unwrap();
        assert!(page == 7 && lane.contains("-slow-"));
        assert_eq!(cancelled, expected);
    }
    assert_eq!(engine.stats().stale_drops, 1);
    assert_eq!(engine.stats().reserved, 0);
    assert_eq!(engine.stats().active_workers, 0);
}

#[test]
fn warm_pdf_moves_from_slow_to_fast_lane_at_a_compatible_density() {
    use raster::{RasterBackend, RasterRequest, TypstCpuBackend};
    struct Recording(crossbeam_channel::Sender<String>);
    impl RasterBackend for Recording {
        fn has_cold_pdf(&self, page: &Page, density: f32, assets: &raster::PdfAssetCache) -> bool {
            TypstCpuBackend.has_cold_pdf(page, density, assets)
        }

        fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)> {
            self.0
                .send(std::thread::current().name()?.to_owned())
                .unwrap();
            TypstCpuBackend.render(request)
        }
    }

    let doc = snapshot(1, vec![grid_pdf(&[31], 0.25)]);
    let (tx, lanes) = crossbeam_channel::unbounded();
    let mut engine = RenderEngine::with_backend(192, Arc::new(Recording(tx))).unwrap();
    engine.publish(Some(doc.clone()));
    for (epoch, density, lane) in [(1, 0.5, "-slow-"), (2, 0.75, "-fast-")] {
        engine.demand_native(demand(&doc, epoch, [1]), &[], density);
        assert_eq!(settle(&mut engine).len(), 1);
        assert!(lanes.try_recv().unwrap().contains(lane));
    }
    assert!(lanes.is_empty());
}

#[cfg(feature = "canvas")]
#[test]
fn scrub_isolates_text_from_saturated_pdf_workers_and_skips_intermediate_figures() {
    use raster::{RasterBackend, RasterRequest};
    struct Gated {
        pdf: Gate,
        lanes: crossbeam_channel::Sender<(u64, String)>,
    }
    impl RasterBackend for Gated {
        fn has_cold_pdf(&self, page: &Page, _: f32, _: &raster::PdfAssetCache) -> bool {
            (2..=12).contains(&page.number)
        }

        fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)> {
            let number = request.page.number;
            let lane = std::thread::current().name()?.to_owned();
            self.lanes.send((number, lane)).ok()?;
            if (2..=12).contains(&number) {
                self.pdf.block();
                return None;
            }
            // Simulate a one-millisecond text page independently of the PDF gate.
            std::thread::sleep(Duration::from_millis(1));
            let r = request.key.tile_rect;
            Some((
                request.key,
                BgraBuffer::new(r.width, r.height, vec![0; r.byte_len()?])?,
            ))
        }
    }
    let pdf = grid_pdf(&[4, 2], 0.1);
    let doc = snapshot(
        1,
        (1..=22)
            .map(|i| {
                let mut sheet = if (2..=12).contains(&i) {
                    let mut sheet = pdf.clone();
                    // Unique visual identities despite the common embedded drawing.
                    sheet.frame.push(
                        Point::zero(),
                        FrameItem::Shape(
                            Geometry::Rect(Size::splat(Abs::pt(i as f64))).filled(Color::BLACK),
                            typst::syntax::Span::detached(),
                        ),
                    );
                    sheet
                } else {
                    page(595. + i as f64, 842., Color::WHITE)
                };
                sheet.number = i;
                sheet
            })
            .collect(),
    );
    for saturated in [false, true] {
        let (pdf, arrived, release) = Gate::new();
        let (lanes, log) = crossbeam_channel::unbounded();
        let mut e = RenderEngine::with_backend(512, Arc::new(Gated { pdf, lanes })).unwrap();
        e.set_worker_count(4);
        e.set_admission_policy(PreviewAdmissionPolicy {
            allow_prefetch: false,
            allow_thumbnails: false,
        });
        e.publish(Some(doc.clone()));
        e.demand_native(demand(&doc, 1, [1]), &[], 1.);
        assert_eq!(settle(&mut e).len(), 1);
        assert_eq!(log.try_recv().unwrap().0, 1);
        if saturated {
            e.demand_native(demand(&doc, 2, 2..=5), &[], 1.);
            until(&mut e, |_| arrived.len() == 2);
            assert_eq!(e.stats().queued, 2);
            assert!(log.try_iter().all(|(_, lane)| lane.contains("-slow-")));
        }
        for p in 2..=12 {
            let mut d = demand(&doc, u64::from(p) + 1, [p]);
            d.velocity = if p % 2 == 0 { 12. } else { 0. };
            e.submit_viewport(d, Default::default(), 1., true);
            e.pump();
            assert!(e.stats().queued <= 1);
        }
        assert_eq!(e.stats().raster_count, if saturated { 3 } else { 1 });
        let start = Instant::now();
        e.submit_viewport(demand(&doc, 14, [13]), Default::default(), 1., true);
        e.pump();
        assert_eq!(e.stats().queued, 0);
        until(&mut e, |e| e.has_ready());
        let landed = e.take_ready(usize::MAX).unwrap();
        eprintln!(
            "page 13 while {} PDF jobs parked: {:?}",
            arrived.len(),
            start.elapsed()
        );
        assert_eq!(landed.page_1based, 13);
        assert_eq!(landed.buffer.height(), 842);
        let (number, lane) = log.try_recv().unwrap();
        assert_eq!(number, 13);
        assert!(lane.contains("-fast-"));
        assert!(log.is_empty());
        assert_eq!(e.stats().active_workers, if saturated { 2 } else { 0 });
        drop(release);
        assert!(settle(&mut e).is_empty());
        assert_eq!(e.stats().stale_drops, if saturated { 2 } else { 0 });
    }
}

#[cfg(feature = "canvas")]
#[test]
fn held_pdf_waits_for_quiet_and_release_upgrades_without_losing_coverage() {
    let doc = snapshot(1, vec![grid_pdf(&[19], 0.4)]);
    let mut e = RenderEngine::new(512).unwrap();
    e.publish(Some(doc.clone()));
    until(&mut e, |e| e.indexed());
    let start = Instant::now();
    e.submit_viewport(demand(&doc, 1, [1]), Default::default(), 1., true);
    e.pump();
    assert_eq!(e.stats().active_workers, 0);
    assert!(e.cooldown().is_some());
    until(&mut e, |e| e.stats().active_workers == 1 || e.has_ready());
    assert!(start.elapsed() >= Duration::from_millis(50));
    let old = settle(&mut e)[0].key;
    assert_eq!(old.tile_rect.height, 800);
    e.submit_viewport(demand(&doc, 2, [1]), Default::default(), 1., false);
    e.pump();
    assert!(e.cooldown().is_none());
    assert_eq!(e.page_backing(1), Some(old));
    until(&mut e, |e| e.has_ready());
    let new = e.promote(usize::MAX, true).unwrap().key;
    assert!(new.tile_rect.height > old.tile_rect.height);
    assert!(e.pin(old));
    e.confirm_page(1);
    assert!(!e.pin(old));
    assert!(e.pin(new));
}
