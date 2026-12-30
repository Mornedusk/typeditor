pub mod contracts;
pub mod outline;
mod paths;
pub mod search;

pub use contracts::search::*;
pub use search::{
    replace_in_files, replace_in_text, search_in_text, search_workspace, sort_results,
};

#[cfg(feature = "vfs")]
pub mod vfs;

#[cfg(feature = "compiler")]
pub mod compiler;
