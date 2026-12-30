//! Cross-thread contracts. Text offsets are UTF-8 bytes, lines and scalar
//! columns are zero-based except for search result lines, and physical page
//! numbers are one-based.
mod document;
pub mod lsp;
mod navigation;
mod pages;
pub mod search;
mod services;

pub use document::*;
pub use lsp::*;
pub use navigation::*;
pub use pages::*;
pub use ropey::Rope;
pub use search::*;
pub use services::*;
pub use typst_layout::PagedDocument;
pub use typst_syntax::FileId;

#[cfg(test)]
mod tests;
