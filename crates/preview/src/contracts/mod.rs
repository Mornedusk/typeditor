//! Shared geometry uses points or device pixels, never GPUI logical pixels.
//! The canvas translates to window coordinates only after subtracting scroll.

use std::sync::Arc;
use typeditor_core::contracts::{
    BeaconTarget, BuildId, PagePosition, PreviewSnapshot, SyncLockState, ViewEpoch,
};

/// Half-open, unpadded device-pixel rectangle in the bucket's page space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl TileRect {
    pub fn byte_len(self) -> Option<usize> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        self.x.checked_add(self.width)?;
        self.y.checked_add(self.height)?;
        (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(4)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PaperColorMode {
    #[default]
    Standard,
    DarkPaper,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PreviewViewMode {
    #[default]
    SingleContinuous,
    TwoPageSpread,
}

/// Pixel identity only. Digest includes verified drawing content, dimensions,
/// paper mode, bleed and renderer version. Page and build are routing metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RasterKey {
    pub page_digest: [u8; 32],
    /// Signed quarter-octaves of device pixels per point.
    pub dpi_bucket: i16,
    pub tile_rect: TileRect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisiblePage {
    pub page_1based: u32,
    /// Intersection with viewport, in device pixels at the requested bucket.
    pub region: TileRect,
}

#[derive(Debug, Clone)]
pub struct RenderDemand {
    pub build_id: BuildId,
    pub view_epoch: ViewEpoch,
    pub visible: Arc<[VisiblePage]>,
    pub target_page: Option<u32>,
    pub bucket: i16,
    /// Signed viewports per second. Positive moves toward later pages.
    pub velocity: f64,
    pub paper: PaperColorMode,
}

/// Owned, tightly packed non-premultiplied BGRA. Move the allocation into
/// image::RgbaImage::from_raw for GPUI without reordering channels again.
#[derive(Debug)]
pub struct BgraBuffer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl BgraBuffer {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        let rect = TileRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        (rect.byte_len()? == pixels.len()).then_some(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
    pub fn allocated_bytes(&self) -> usize {
        self.pixels.capacity()
    }
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }
}

/// Validate both epochs and raster identity again before uploading.
#[derive(Debug)]
pub struct ReadyRaster {
    pub build_id: BuildId,
    pub view_epoch: ViewEpoch,
    pub page_1based: u32,
    pub key: RasterKey,
    pub buffer: BgraBuffer,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PreviewCommand {
    SetMode(PreviewViewMode),
    SetPaper(PaperColorMode),
    SetSync(SyncLockState),
    Jump(PagePosition),
    Beacon(BeaconTarget),
    Zoom(f64),
    FitWidth,
    FitPage,
}

/// Foreground port used by the shell, independent of the GPUI entity type.
/// Publishing None releases the current project. Never wait on workers here.
pub trait PreviewController {
    fn publish(&mut self, snapshot: Option<Arc<PreviewSnapshot>>);
    fn command(&mut self, command: PreviewCommand);
    fn current_page(&self) -> Option<u32>;
}

/// For shell wiring tests before attaching a GPUI canvas.
#[derive(Default)]
pub struct RecordingPreview {
    pub build_id: Option<BuildId>,
    pub last_command: Option<PreviewCommand>,
    pub page: Option<u32>,
}

impl PreviewController for RecordingPreview {
    fn publish(&mut self, snapshot: Option<Arc<PreviewSnapshot>>) {
        self.build_id = snapshot.as_ref().map(|s| s.id);
        self.page = snapshot.filter(|s| !s.pages.is_empty()).map(|_| 1);
    }

    fn command(&mut self, command: PreviewCommand) {
        self.last_command = Some(command);
        if let PreviewCommand::Jump(pos) = command {
            self.page = Some(pos.page_1based);
        }
    }

    fn current_page(&self) -> Option<u32> {
        self.page
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_allocations_are_rejected() {
        assert!(BgraBuffer::new(0, 1, vec![]).is_none());
        assert!(BgraBuffer::new(u32::MAX, u32::MAX, vec![]).is_none());
        assert!(BgraBuffer::new(1, 2, vec![0; 7]).is_none());
        let pixels = vec![1, 2, 3, 4];
        let ptr = pixels.as_ptr();
        let owned = BgraBuffer::new(1, 1, pixels).unwrap().into_pixels();
        assert_eq!(owned.as_ptr(), ptr);
    }
}
