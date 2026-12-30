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
//!    take_ready buffers and lookup resident keys. Charge actual platform
//!    uploads separately, including reuploads. Allow one whole page, then
//!    gate further uploads at 2 MiB and 0.6 ms per frame.
//!    A 240 Hz frame allows about 4.16 ms. The foreground p99 target is
//!    3.5 ms and needs measurement on the target hardware.
//!    Drain take_retired, release the corresponding platform images, and call
//!    ack_retired only when no submitted draw can reference them.
//!
//! Native demand uses [LayoutIndex::visible_pages_at] and
//! [RenderEngine::demand_native]. Oversized pages are rendered into translated
//! hard frames on a fixed device grid. Only the thumbnail strip uses proximity lookup.

mod cache;
mod digest;
mod engine;
mod geometry;
mod raster;

pub use cache::{MAX_CACHE_MIB, RenderStats};
#[cfg(test)]
use digest::visual_digest;
pub use engine::{CacheHit, PreviewAdmissionPolicy, RenderEngine};
pub use geometry::{Anchor, LayoutIndex, PaperRect, Viewport, dpi_bucket};
#[cfg(feature = "canvas")]
pub(crate) use raster::MAX_BYTES as MAX_RASTER_BYTES;

#[cfg(test)]
mod tests;

// Priority order is shared by the digest worker and the foreground heap.
fn center_out(visible: &[crate::contracts::VisiblePage]) -> impl Iterator<Item = u32> + '_ {
    let middle = visible.len() / 2;
    (0..visible.len()).map(move |step| {
        let idx = if step.is_multiple_of(2) {
            middle + step / 2
        } else {
            middle - step.div_ceil(2)
        };
        visible[idx].page_1based
    })
}
