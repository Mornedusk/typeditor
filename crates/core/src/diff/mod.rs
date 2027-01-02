mod patch;

#[cfg(feature = "vfs")]
pub(crate) use patch::trim_equal_bytes;
pub use patch::{
    AppliedDiffHunk, MAX_EMPHASIS_BYTES, TextPatchEdit, applied_hunks, inline_emphasis,
    minimal_text_edits,
};
