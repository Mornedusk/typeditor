pub mod bib;
pub mod contracts;
pub mod diff;
pub mod lsp;
pub mod outline;
mod paths;
pub mod search;
mod subscribers;

pub use contracts::search::*;
pub use search::{
    apply_preserve_case, parse_replacement_template, replace_in_files, replace_in_text,
    search_in_text, search_workspace, sort_results,
};

#[cfg(feature = "vfs")]
pub mod vfs;

#[cfg(feature = "compiler")]
pub mod compiler;
