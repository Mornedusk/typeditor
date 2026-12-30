pub mod contracts;

#[cfg(feature = "view")]
pub mod view;

pub use contracts::{InlayHintsConfig, LspEditorEvent};
