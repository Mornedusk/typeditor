use super::{PreviewAdmissionPolicy, RenderEngine};
use crate::layout::{
    geometry::density,
    raster::regressions::{compile, grid_pdf},
    tests::{demand, settle, snapshot},
};
use std::sync::Arc;
use typeditor_core::contracts::{BuildId, PreviewSnapshot, ViewEpoch};
use typst_layout::Page;

const MIB: usize = 1 << 20;

fn fixture() -> Page {
    compile(r#"#image("grid.pdf", width: 320pt)"#, grid_pdf(16, 2.))
}

fn publication(epoch: u64, generation: u64, page: Page) -> Arc<PreviewSnapshot> {
    let mut doc = snapshot(generation, vec![page]);
    Arc::get_mut(&mut doc).expect("new snapshot is unique").id = BuildId::new(epoch, generation);
    doc
}

fn render_visible(engine: &mut RenderEngine, doc: &PreviewSnapshot, view: u64, bucket: i16) {
    let scale = density(bucket);
    let frame = &doc.doc.pages()[0].frame;
    let width = (frame.width().to_pt() * f64::from(scale)).round() as u32;
    let height = (frame.height().to_pt() * f64::from(scale)).round() as u32;
    let view_epoch = ViewEpoch(view);
    let mut request = demand(doc, view, [1]);
    request.bucket = bucket;
    engine.demand_native(request, &[], scale);
    let outputs = settle(engine);
    let [out] = outputs.as_slice() else {
        panic!("expected one visible PDF raster, got {}", outputs.len());
    };
    assert_eq!(
        (out.build_id, out.view_epoch, out.page_1based),
        (doc.id, view_epoch, 1)
    );
    assert_eq!((out.buffer.width(), out.buffer.height()), (width, height));
    assert!(
        out.buffer
            .pixels()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[0] < 240),
        "the PDF grid should leave visible ink"
    );
    assert_eq!(engine.unresolved_native_pages().next(), None);
}

#[test]
fn pdf_assets_follow_project_publications() {
    let page = fixture();
    let mut engine = RenderEngine::try_default().expect("start preview workers");
    let assets = engine.scheduler.pdf_assets.clone();

    let first = publication(1, 1, page.clone());
    engine.publish(Some(first.clone()));
    render_visible(&mut engine, &first, 1, 0);
    let cold = assets.stats();
    assert!(cold.bytes > 0);
    assert_eq!(cold.cold_pdf_renders, 1);

    let newer = publication(1, 2, page.clone());
    engine.publish(Some(newer.clone()));
    assert_eq!(assets.stats().bytes, cold.bytes);
    engine.publish(Some(first.clone()));
    assert!(
        engine
            .doc
            .as_ref()
            .is_some_and(|doc| Arc::ptr_eq(doc, &newer))
    );
    assert_eq!(assets.stats().bytes, cold.bytes);

    // Change the page raster key while still sampling the same PDF surface.
    render_visible(&mut engine, &newer, 2, -4);
    let warm = assets.stats();
    assert!(warm.hits > cold.hits);
    assert_eq!(warm.cold_pdf_renders, cold.cold_pdf_renders);

    let switched = publication(2, 1, page);
    engine.publish(Some(switched.clone()));
    assert_eq!(assets.stats().bytes, 0);
    render_visible(&mut engine, &switched, 3, 0);
    let active_bytes = assets.stats().bytes;
    assert!(active_bytes > 0);

    engine.publish(Some(first));
    assert!(
        engine
            .doc
            .as_ref()
            .is_some_and(|doc| Arc::ptr_eq(doc, &switched))
    );
    assert_eq!(assets.stats().bytes, active_bytes);

    engine.publish(None);
    assert_eq!(assets.stats().bytes, 0);
    assert!(settle(&mut engine).is_empty());
}

#[test]
fn pdf_asset_budget_tracks_pressure_and_the_raw_user_budget() {
    let mut engine = RenderEngine::try_default().expect("start preview workers");
    let assets = engine.scheduler.pdf_assets.clone();
    let doc = publication(1, 1, fixture());
    let normal = PreviewAdmissionPolicy::default();
    let warning = PreviewAdmissionPolicy {
        allow_prefetch: true,
        allow_thumbnails: false,
    };
    let critical = PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    };
    assert_eq!(assets.stats().budget, 128 * MIB);
    engine.publish(Some(doc.clone()));
    render_visible(&mut engine, &doc, 1, 0);
    let resident = assets.stats().bytes;
    assert!(resident > MIB && resident <= 32 * MIB);

    assert!(engine.set_admission_policy(warning));
    assert_eq!(assets.stats().budget, 32 * MIB);
    assert_eq!(assets.stats().bytes, resident);
    assert!(settle(&mut engine).is_empty());
    assert!(!engine.set_admission_policy(warning));
    assert!(!engine.pending(), "identical pressure queued work");
    assert_eq!(assets.stats().bytes, resident);

    assert!(engine.set_admission_policy(critical));
    let critical_before_render = assets.stats();
    assert_eq!(critical_before_render.budget, 0);
    assert_eq!(critical_before_render.bytes, 0);
    render_visible(&mut engine, &doc, 2, -4);
    let critical_after_render = assets.stats();
    assert_eq!(critical_after_render.bytes, 0);
    assert!(critical_after_render.cold_pdf_renders > critical_before_render.cold_pdf_renders);

    assert!(engine.set_admission_policy(normal));
    assert_eq!(assets.stats().budget, 128 * MIB);
    render_visible(&mut engine, &doc, 3, 4);
    assert!(assets.stats().bytes > MIB);

    engine.set_budget(1);
    assert_eq!(assets.stats().budget, MIB);
    assert_eq!(assets.stats().bytes, 0);
    assert!(engine.set_admission_policy(warning));
    assert_eq!(assets.stats().budget, MIB);
    assert!(engine.set_admission_policy(normal));
    assert_eq!(assets.stats().budget, MIB);
}

#[test]
fn pdf_assets_are_engine_local_and_cleared_on_drop() {
    let mut first = RenderEngine::try_default().expect("start first preview engine");
    let mut second = RenderEngine::try_default().expect("start second preview engine");
    let first_assets = first.scheduler.pdf_assets.clone();
    let second_assets = second.scheduler.pdf_assets.clone();
    assert!(!Arc::ptr_eq(&first_assets, &second_assets));
    let doc = publication(1, 1, fixture());

    first.publish(Some(doc.clone()));
    render_visible(&mut first, &doc, 1, 0);
    assert!(first_assets.stats().bytes > 0);
    assert_eq!(second_assets.stats().bytes, 0);

    second.publish(Some(doc.clone()));
    render_visible(&mut second, &doc, 1, 0);
    let second_bytes = second_assets.stats().bytes;
    assert!(second_bytes > 0);
    assert_eq!(second_assets.stats().cold_pdf_renders, 1);

    drop(first);
    assert_eq!(first_assets.stats().bytes, 0);
    assert_eq!(second_assets.stats().bytes, second_bytes);
}
