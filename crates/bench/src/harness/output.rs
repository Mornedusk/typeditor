use super::Result;
use crossbeam_channel::RecvTimeoutError;
use std::{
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
    contracts::{PaperColorMode, RenderDemand},
    layout::{RenderEngine, dpi_bucket},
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
    pub requested: i16,
    pub actual: i16,
}

/// Target-only demand keeps neighbors out of the engine's last raster sample.
pub(super) fn render(
    engine: &mut RenderEngine,
    snapshot: &PreviewSnapshot,
    page: u32,
    timeout: Duration,
) -> Result<RasterSample> {
    let start = Instant::now();
    let epoch = ViewEpoch(snapshot.id.r#gen);
    let bucket = dpi_bucket(1., 1.);
    engine.begin_frame();
    engine.demand(
        RenderDemand {
            build_id: snapshot.id,
            view_epoch: epoch,
            visible: Arc::from([]),
            target_page: Some(page),
            bucket,
            velocity: 0.,
            paper: PaperColorMode::Standard,
        },
        &[],
    );
    loop {
        engine.pump();
        // No upload budget is consumed here. The renderer still enforces
        // its own allocation limits and may return a smaller density.
        if let Some(ready) = engine.take_ready(usize::MAX) {
            if ready.build_id != snapshot.id
                || ready.view_epoch != epoch
                || ready.page_1based != page
                || ready.key.dpi_bucket > bucket
                || ready.buffer.pixels().is_empty()
                || ready.key.tile_rect.byte_len() != Some(ready.buffer.pixels().len())
            {
                return Err("preview returned a stale, invalid or empty page".into());
            }
            tracing::debug!(build=?ready.build_id, view_epoch=?ready.view_epoch, key=?ready.key, "BGRA ready");
            let ms = engine.stats().raster_ms.ok_or("missing raster timing")?;
            let actual = ready.key.dpi_bucket;
            drop(ready);
            // This consumer never uploads. Release both logical reservations.
            engine.retire_all();
            while let Some(key) = engine.take_retired() {
                engine.ack_retired(key);
            }
            return Ok(RasterSample {
                ms,
                requested: bucket,
                actual,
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
        version: ExportVersion::Current(snapshot.id),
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
    use super::diff;

    #[test]
    fn diff_includes_replaced_inserted_and_removed_physical_pages() {
        let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
        assert!(diff(&[a, b, c], &[a, b, c]).is_empty());
        assert_eq!(diff(&[a, b, c], &[a, c, c]), [2]);
        assert_eq!(diff(&[a, b], &[a, c, b]), [2, 3]);
        assert_eq!(diff(&[a, b, c], &[a]), [2, 3]);
    }
}
