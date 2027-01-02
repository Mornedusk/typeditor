//! Window-independent virtual paper and rendering.
//!
//! Build [LayoutIndex] once per successful publication (off the paint path).
//! Keep logical coordinates in f64 through scroll subtraction. Convert only
//! the resulting [PaperRect] to the window's pixel type. One foreground
//! [RenderEngine] owns the process raster budget and workers. See its methods
//! for the image ownership, upload, and deferred retirement protocol.
//!
//! Shell sequence
//!
//! 1. Create one engine with [RenderEngine::new] and retain it while
//!    switching projects. Call publish(None) on close and continue pumping
//!    until pending is false and all retired images have been acknowledged.
//! 2. Before replacing a successful snapshot, capture [LayoutIndex::anchor]
//!    and [RenderEngine::digest]. Restore using a source position resolved
//!    against the new build. If unavailable, retry with [RenderEngine::nearest]
//!    once indexing completes, only if the user hasn't moved in the meantime.
//! 3. On viewport changes issue a new ViewEpoch with [LayoutIndex::visible_pages_at]
//!    and [RenderEngine::demand_native] at the same physical density.
//! 4. Each frame begin_frame, pin in-use native images, pump, then promote
//!    ready buffers and look up resident keys. Promote up to 8 MiB per frame,
//!    or 32 MiB for the first image. Check the 1,200 µs cold upload budget
//!    between texture paints. At 240 Hz, the foreground p99 target is
//!    3.5 ms and needs measurement on the target hardware.
//!    Drain take_retired, release the corresponding platform images, and call
//!    ack_retired only when no submitted draw can reference them.
//!
//! Native demand uses [LayoutIndex::visible_pages_at] and
//! [RenderEngine::demand_native]. Oversized pages are rendered into translated
//! hard frames on a fixed device grid. Paint resident whole-page backing
//! beneath partial grids until the last visible native cell is uploaded.

mod cache;
mod digest;
mod engine;
mod geometry;
mod raster;
mod scheduler;

#[cfg(feature = "canvas")]
pub(crate) use cache::stand_in_cost;

pub use cache::{MAX_CACHE_MIB, RenderStats};
#[cfg(test)]
use digest::visual_digest;
pub use engine::{CacheHit, PreviewAdmissionPolicy, RenderEngine};
pub use geometry::{Anchor, LayoutIndex, PaperRect, Viewport, dpi_bucket};
#[cfg(feature = "canvas")]
pub(crate) use geometry::{overlaps, scaled_edge, scaled_rect, uncovered};
#[cfg(feature = "canvas")]
pub(crate) use {cache::PixelSource, engine::ThumbnailDemand, raster::UPLOAD_LIMIT};

#[cfg(test)]
mod tests;

// Index, dispatch and promote the target once before the center-out walk.
fn demand_order(demand: &crate::contracts::RenderDemand) -> impl Iterator<Item = u32> + '_ {
    let visible = &demand.visible;
    let middle = visible.len() / 2;
    let center_out = (0..visible.len()).map(move |step| {
        let idx = if step.is_multiple_of(2) {
            middle + step / 2
        } else {
            middle - step.div_ceil(2)
        };
        visible[idx].page_1based
    });
    let target = demand.target_page;
    target
        .into_iter()
        .chain(center_out.filter(move |&p| Some(p) != target))
}
