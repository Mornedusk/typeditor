//! Lossless BibTeX parsing, source patches, and bibliography queries.

mod edit;
mod parse;
mod query;
#[cfg(test)]
mod tests;

pub use edit::{
    BibEditError, BibEntryUpdate, NewBibEntry, TextPatch, patch_create_entry, patch_delete_entry,
    patch_reorder_entries, patch_set_tags, patch_update_entry,
};
pub use parse::{BibDiagnostic, BibDiagnosticKind, BibDocument, BibEntry, BibField, parse_bibtex};
pub use query::{BibSidecar, BibSidecarMeta, export_slim_bibtex, matches_query};
