use super::{ThumbnailPlan, render_native, thumbnail};
use crate::contracts::{BgraBuffer, PaperColorMode, RasterKey};
use std::sync::atomic::AtomicBool;
use typst_layout::Page;

pub(crate) enum RasterTarget<'a> {
    // The key specifies the entire page or a device-grid crop.
    Main {
        density: f32,
    },
    Thumbnail {
        plan: ThumbnailPlan,
        source: Option<(RasterKey, &'a dyn crate::layout::cache::PixelSource)>,
    },
}

pub(crate) struct RasterRequest<'a> {
    pub page: &'a Page,
    pub key: RasterKey,
    pub paper: PaperColorMode,
    pub target: RasterTarget<'a>,
    pub cancel: &'a AtomicBool,
}

/// Worker boundary. Admission, cancellation ownership and GPU leases stay
/// with the scheduler. Return straight BGRA at the reserved extent.
pub(crate) trait RasterBackend: Send + Sync {
    fn has_cold_pdf(&self, page: &Page, density: f32) -> bool;

    fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)>;
}

pub(crate) struct TypstCpuBackend;

impl RasterBackend for TypstCpuBackend {
    fn has_cold_pdf(&self, page: &Page, density: f32) -> bool {
        super::frame::has_cold_pdf(&page.frame, density)
    }

    fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)> {
        let RasterRequest {
            page,
            key,
            paper,
            target,
            cancel,
        } = request;
        match target {
            RasterTarget::Main { density } => {
                tracing::trace!(
                    cold_pdf = self.has_cold_pdf(page, density),
                    pdf_bytes = super::pdf_assets::ASSETS.stats().bytes,
                    "preview raster"
                );
                render_native(page, key, paper, density, cancel)
            }
            RasterTarget::Thumbnail { plan, source: None } => {
                thumbnail::render_thumbnail(page, key, paper, plan, cancel)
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
