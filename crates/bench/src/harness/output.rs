use super::Result;
use crossbeam_channel::RecvTimeoutError;
use std::{
    collections::HashSet,
    fs,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use typeditor_core::contracts::{PageRangeSpec, PreviewSnapshot, ViewEpoch};
use typeditor_export::{
    contracts::{ExportFormat, ExportJobRequest, ExportOutcome, ExportVersion},
    engine::ExportEngine,
};
use typeditor_preview::{
    contracts::{PaperColorMode, RasterKey, RenderDemand, TileRect, VisiblePage},
    layout::{LayoutIndex, PreviewAdmissionPolicy, RenderEngine, Viewport, dpi_bucket},
};

fn wait_for(start: Instant, timeout: Duration) -> Result<()> {
    if start.elapsed() >= timeout {
        return Err(RecvTimeoutError::Timeout.into());
    }
    thread::sleep(Duration::from_millis(1));
    Ok(())
}

/// Use the preview worker's resource cache across all pages. A per-page call
/// to visual_digest would hash entire font files thousands of times.
pub(super) fn index(
    engine: &mut RenderEngine,
    snapshot: &Arc<PreviewSnapshot>,
    timeout: Duration,
) -> Result<Vec<[u8; 32]>> {
    let start = Instant::now();
    engine.publish(Some(snapshot.clone()));
    while !engine.indexed() {
        wait_for(start, timeout)?;
    }
    (1..=snapshot.pages.len())
        .map(|p| {
            engine
                .digest(p as u32)
                .ok_or_else(|| format!("page {p} missing preview digest").into())
        })
        .collect()
}

pub(super) fn diff(previous: &[[u8; 32]], next: &[[u8; 32]]) -> Vec<u32> {
    (0..previous.len().max(next.len()))
        .filter(|&i| previous.get(i) != next.get(i))
        .map(|i| (i + 1) as u32)
        .collect()
}

pub(super) struct RasterSample {
    pub ms: f64,
    pub tiles: usize,
    pub pixels: u64,
}

/// Position the viewport around one whole sheet. Layout owns all physical
/// rounding, including the renderer's single-precision half-pixel ties.
fn full_page(layout: &LayoutIndex, page: u32, density: f32) -> Result<VisiblePage> {
    let mut view = Viewport::default();
    view.width = layout.extent(view).0;
    let paper = page
        .checked_sub(1)
        .and_then(|i| layout.rect(i as usize, view))
        .ok_or("invalid benchmark page")?;
    view.scroll_y = paper.y;
    view.height = paper.height + view.scale() / f64::from(density);
    layout
        .visible_pages_at(view, density)
        .iter()
        .find(|v| v.page_1based == page)
        .copied()
        .ok_or_else(|| "benchmark page outside layout".into())
}

/// Verify the union on each vertical strip. Summing areas would silently
/// accept a duplicated tile masking a hole elsewhere on the page.
fn covers(region: TileRect, tiles: &[TileRect]) -> bool {
    if region.byte_len().is_none() || tiles.is_empty() {
        return false;
    }
    let right = region.x + region.width;
    let bottom = region.y + region.height;
    let mut cuts = vec![region.x, right];
    for t in tiles {
        if t.byte_len().is_none()
            || t.x < region.x
            || t.y < region.y
            || t.x + t.width > right
            || t.y + t.height > bottom
        {
            return false;
        }
        cuts.extend([t.x, t.x + t.width]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut spans = Vec::with_capacity(tiles.len());
    for strip in cuts.windows(2) {
        spans.clear();
        spans.extend(
            tiles
                .iter()
                .filter(|t| t.x <= strip[0] && t.x + t.width >= strip[1])
                .map(|t| (t.y, t.y + t.height)),
        );
        spans.sort_unstable();
        let mut end = region.y;
        for &(y, next) in &spans {
            if y > end {
                return false;
            }
            end = end.max(next);
        }
        if end != bottom {
            return false;
        }
    }
    true
}

/// Only current native keys bind the exact requested density. The engine
/// can replace a failed parent with smaller cells while a frame is in flight.
fn coverage(
    region: TileRect,
    live: impl Iterator<Item = RasterKey>,
    delivered: &HashSet<RasterKey>,
) -> Result<Option<usize>> {
    let mut tiles = Vec::new();
    for key in live {
        if !delivered.contains(&key) {
            return Ok(None);
        }
        tiles.push(key.tile_rect);
    }
    if !covers(region, &tiles) {
        return Err("native tiles do not cover the physical page".into());
    }
    Ok(Some(tiles.len()))
}

/// Isolate the requested page from speculative neighbor timings.
pub(super) fn render(
    engine: &mut RenderEngine,
    snapshot: &PreviewSnapshot,
    page: u32,
    window_scale: f64,
    timeout: Duration,
) -> Result<RasterSample> {
    let epoch = ViewEpoch(snapshot.sequence);
    let view = Viewport::default();
    let density = (view.scale() * window_scale) as f32;
    let bucket = dpi_bucket(view.zoom, window_scale);
    let visible = full_page(&LayoutIndex::new(snapshot.pages.clone()), page, density)?;
    let region = visible.region;
    let start = Instant::now();
    engine.set_admission_policy(PreviewAdmissionPolicy {
        allow_prefetch: false,
        allow_thumbnails: false,
    });
    engine.begin_frame();
    engine.demand_native(
        RenderDemand {
            build_id: snapshot.id,
            view_epoch: epoch,
            visible: Arc::from([visible]),
            target_page: Some(page),
            bucket,
            velocity: 0.,
            paper: PaperColorMode::Standard,
        },
        &[],
        density,
    );
    let mut delivered = HashSet::new();
    loop {
        engine.pump();
        // A lower-resolution backing may arrive before the final tiles.
        if let Some(ready) = engine.take_ready(usize::MAX) {
            if ready.build_id != snapshot.id
                || ready.view_epoch != epoch
                || ready.page_1based != page
                || ready.key.tile_rect.width != ready.buffer.width()
                || ready.key.tile_rect.height != ready.buffer.height()
                || ready.buffer.pixels().is_empty()
                || ready.key.tile_rect.byte_len() != Some(ready.buffer.pixels().len())
            {
                return Err("preview returned a stale, invalid or empty page".into());
            }
            delivered.insert(ready.key);
            let Some(tiles) = coverage(region, engine.visible_tiles(page), &delivered)? else {
                if start.elapsed() >= timeout {
                    return Err(RecvTimeoutError::Timeout.into());
                }
                continue;
            };
            tracing::debug!(build=?ready.build_id, view_epoch=?ready.view_epoch, key=?ready.key, "BGRA ready");
            let ms = engine.stats().raster_ms.ok_or("missing raster timing")?;
            drop(ready);
            // This consumer never uploads. Release both logical reservations.
            engine.retire_all();
            while let Some(key) = engine.take_retired() {
                engine.ack_retired(key);
            }
            return Ok(RasterSample {
                ms,
                tiles,
                pixels: u64::from(region.width) * u64::from(region.height),
            });
        }
        if !engine.pending() {
            return Err("preview ended without the requested page".into());
        }
        wait_for(start, timeout)?;
    }
}

pub(super) fn export(
    snapshot: &Arc<PreviewSnapshot>,
    page: u32,
    ext: &str,
    timeout: Duration,
) -> Result<u64> {
    let (format, range, magic): (_, _, &[u8]) = match ext {
        "pdf" => (ExportFormat::default(), PageRangeSpec::All, b"%PDF-"),
        "png" => (
            ExportFormat::Png { dpi: 144 },
            PageRangeSpec::Current(page),
            b"\x89PNG\r\n\x1a\n",
        ),
        "svg" => (ExportFormat::Svg, PageRangeSpec::Current(page), b"<svg"),
        _ => return Err("unknown export format".into()),
    };
    let dir = tempfile::tempdir()?;
    let handle = ExportEngine::new().submit(&ExportJobRequest {
        job_id: snapshot.id.r#gen,
        snapshot: snapshot.clone(),
        version: ExportVersion::Current {
            id: snapshot.id,
            sequence: snapshot.sequence,
        },
        format,
        range,
        output_path: dir.path().join(format!("book.{ext}")),
        overwrite: Arc::from([]),
    })?;
    let outcome = handle
        .result
        .recv_timeout(timeout)
        .inspect_err(|_| handle.cancel())?;
    match outcome {
        ExportOutcome::Completed { files } if files.len() == 1 => {
            use std::io::Read;
            let mut file = fs::File::open(&files[0])?;
            let mut prefix = vec![0; magic.len()];
            file.read_exact(&mut prefix)?;
            if prefix != magic {
                return Err(format!("unexpected {ext} signature").into());
            }
            Ok(file.metadata()?.len())
        }
        outcome => Err(format!("{ext} export failed: {outcome:?}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typeditor_core::contracts::{PageIndex, PageMeta};

    #[test]
    fn full_page_uses_native_half_pixel_rounding() {
        let meta = PageMeta {
            width_pt: 1152.37494,
            height_pt: 384.,
            structural_hash: 0,
        };
        let layout = LayoutIndex::new(Arc::new(PageIndex::new([meta, meta]).unwrap()));
        let visible = full_page(&layout, 2, 4.0_f32 / 3.).unwrap();
        assert_eq!(
            visible.region,
            TileRect {
                x: 0,
                y: 0,
                width: 1537,
                height: 512
            }
        );
    }

    #[test]
    fn coverage_tracks_subdivision_and_rejects_holes_and_other_densities() {
        let region = TileRect {
            x: 0,
            y: 0,
            width: 1537,
            height: 512,
        };
        let key = |x, y, width, height| RasterKey {
            page_digest: [1; 32],
            dpi_bucket: 2,
            tile_rect: TileRect {
                x,
                y,
                width,
                height,
            },
        };
        let parent = key(0, 0, 1536, 512);
        let edge = key(1536, 0, 1, 512);
        let mut delivered = HashSet::from([edge]);
        assert_eq!(
            coverage(region, [parent, edge].into_iter(), &delivered).unwrap(),
            None
        );
        let mut live = vec![edge, key(0, 0, 512, 512), key(512, 0, 512, 512)];
        for x in [1024, 1280] {
            for y in [0, 256] {
                live.push(key(x, y, 256, 256));
            }
        }
        delivered.extend(live.iter().copied().skip(1).take(live.len() - 2));
        delivered.insert(RasterKey {
            page_digest: [2; 32],
            ..live[live.len() - 1]
        });
        assert_eq!(
            coverage(region, live.iter().copied(), &delivered).unwrap(),
            None
        );
        delivered.insert(live[live.len() - 1]);
        assert_eq!(
            coverage(region, live.iter().copied(), &delivered).unwrap(),
            Some(live.len())
        );
        live[2] = live[1];
        assert!(coverage(region, live.iter().copied(), &delivered).is_err());
        assert!(!covers(
            region,
            &[TileRect {
                width: 1538,
                ..region
            }]
        ));
    }

    #[test]
    fn diff_includes_replaced_inserted_and_removed_physical_pages() {
        let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
        assert!(diff(&[a, b, c], &[a, b, c]).is_empty());
        assert_eq!(diff(&[a, b, c], &[a, c, c]), [2]);
        assert_eq!(diff(&[a, b], &[a, c, b]), [2, 3]);
        assert_eq!(diff(&[a, b, c], &[a]), [2, 3]);
    }
}
