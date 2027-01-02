mod patch;

#[cfg(feature = "vfs")]
pub(crate) use patch::trim_equal_bytes;
pub use patch::{AppliedDiffHunk, TextPatchEdit, applied_hunks, minimal_text_edits};
