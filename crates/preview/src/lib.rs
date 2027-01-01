pub mod contracts;

#[cfg(feature = "layout")]
pub mod layout;

#[cfg(feature = "canvas")]
pub mod canvas;

#[cfg(feature = "canvas")]
pub use canvas::{
    BandReviewAction, CanvasEvent, DiffLayoutMode, DiffOverlayBanner, PreviewCanvas,
    VisualDiffInput,
};
