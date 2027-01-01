use super::{PdfAssetCache, ThumbnailPlan, render_region, thumbnail};
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey};
use std::sync::atomic::AtomicBool;
use typst_layout::Page;

pub(in crate::layout) enum RasterTarget<'a> {
    // The key specifies the entire page or a device-grid crop.
    Main {
        density: f32,
    },
    Thumbnail {
        plan: ThumbnailPlan,
        source: Option<(RasterKey, &'a dyn crate::layout::cache::PixelSource)>,
    },
}

pub(in crate::layout) struct RasterRequest<'a> {
    pub page: &'a Page,
    pub key: RasterKey,
    pub paper: PaperColorMode,
    pub target: RasterTarget<'a>,
    pub cancel: &'a AtomicBool,
    pub assets: &'a PdfAssetCache,
}

/// Worker boundary. Admission, cancellation ownership and GPU leases stay
/// with the scheduler. Return straight BGRA at the reserved extent.
pub(in crate::layout) trait RasterBackend: Send + Sync {
    fn has_cold_pdf(&self, page: &Page, density: f32, assets: &PdfAssetCache) -> bool;

    fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)>;
}

pub(in crate::layout) struct TypstCpuBackend;

impl RasterBackend for TypstCpuBackend {
    fn has_cold_pdf(&self, page: &Page, density: f32, assets: &PdfAssetCache) -> bool {
        super::frame::has_cold_pdf(&page.frame, density, assets)
    }

    fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)> {
        let RasterRequest {
            page,
            key,
            paper,
            target,
            cancel,
            assets,
        } = request;
        match target {
            RasterTarget::Main { density } => {
                tracing::trace!(
                    cold_pdf = self.has_cold_pdf(page, density, assets),
                    pdf_bytes = assets.stats().bytes,
                    "preview raster"
                );
                render_region(page, key, paper, density, cancel, 0, assets)
            }
            RasterTarget::Thumbnail { plan, source: None } => {
                thumbnail::render_thumbnail(page, key, paper, plan, cancel, assets)
            }
            RasterTarget::Thumbnail {
                source: Some((whole, bytes)),
                ..
            } => {
                let buffer =
                    thumbnail::downsample(bytes, whole.tile_rect, key.tile_rect, paper, cancel)?;
                Some((key, buffer))
            }
        }
    }
}
