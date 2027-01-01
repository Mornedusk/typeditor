//! Staging, disk rollback, and bounded sparse workspace edit history.
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use typeditor_core::{
    contracts::{FileId, FileRev, LspError, LspFileTextEdit, LspTextEdit, LspWorkspaceEdit, Rope},
    lsp::apply_text_edits,
    vfs::canonical_root,
};
use typeditor_editor::view::WorkspaceHistoryAction;

pub(super) struct BufferEdit {
    pub(super) id: FileId,
    pub(super) revision: FileRev,
    pub(super) range: std::ops::Range<usize>,
    pub(super) replacement: Arc<str>,
}

const HISTORY_BYTES: usize = 8 * 1024 * 1024;

struct Delta {
    start: usize,
    old: Box<str>,
    new: Box<str>,
}

struct HistoryFile {
    path: PathBuf,
    pre: [u8; 32],
    post: [u8; 32],
    committed: Option<(FileId, FileRev)>,
    deltas: Box<[Delta]>,
}

impl HistoryFile {
    fn bytes(&self) -> usize {
        self.deltas
            .iter()
            .map(|d| d.old.len() + d.new.len() + size_of::<Delta>())
            .sum::<usize>()
            + size_of::<Self>()
            + self.path.as_os_str().len()
    }

    // Ranges were validated against the original buffer by apply_text_edits.
    // Match its stable ordering, including multiple inserts at a single offset.
    fn deltas(before: &str, mut edits: Vec<LspTextEdit>, offset: usize) -> Box<[Delta]> {
        edits.sort_by_key(|e| (e.range_utf8.start, e.range_utf8.end));
        edits
            .into_iter()
            .filter_map(|e| {
                let old = &before[e.range_utf8.clone()];
                let new = e.new_text.as_str();
                if old == new {
                    return None;
                }
                let prefix = old.floor_char_boundary(
                    old.bytes()
                        .zip(new.bytes())
                        .take_while(|(a, b)| a == b)
                        .count(),
                );
                let suffix = old[prefix..]
                    .bytes()
                    .rev()
                    .zip(new[prefix..].bytes().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                let end = old.ceil_char_boundary(old.len() - suffix);
                Some(Delta {
                    start: offset + e.range_utf8.start + prefix,
                    old: old[prefix..end].into(),
                    new: new[prefix..new.len() - (old.len() - end)].into(),
                })
            })
            .collect()
    }

    fn replay(&self, undo: bool) -> LspFileTextEdit {
        let mut shift = 0isize;
        let edits = self
            .deltas
            .iter()
            .map(|d| {
                let (start, from, to) = if undo {
                    let start = d.start.wrapping_add_signed(shift);
                    shift += d.new.len() as isize - d.old.len() as isize;
                    (start, &d.new, &d.old)
                } else {
                    (d.start, &d.old, &d.new)
                };
                LspTextEdit {
                    range_utf8: start..start + from.len(),
                    new_text: to.to_string(),
                }
            })
            .collect();
        LspFileTextEdit {
            path: self.path.clone(),
            base_digest: Some(if undo { self.post } else { self.pre }),
            version: None,
            edits,
        }
    }
}

pub(super) struct WorkspaceEntry {
    pub(super) id: u64,
    files: Vec<HistoryFile>,
    bytes: usize,
}

impl WorkspaceEntry {
    pub(super) fn replay(
        &self,
        open: &OpenBuffers,
        undo: bool,
        active: &Path,
    ) -> io::Result<Option<LspWorkspaceEdit>> {
        let Some((id, rev, _)) = open.get(active) else {
            return Ok(None);
        };
        let active = canonical_root(active)?;
        if !self.files.iter().any(|f| f.path == active) {
            return Ok(None);
        }
        // A matching marker/revision identifies the normal path.
        // Reopened tabs and local undo may have a different rev.
        // Both cases still go through full digest verification.
        for file in &self.files {
            if canonical_root(&file.path)? != file.path
                || (undo && file.committed == Some((*id, *rev)) && file.path != active)
            {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
        }
        Ok(Some(LspWorkspaceEdit {
            changes: self.files.iter().map(|file| file.replay(undo)).collect(),
        }))
    }
}

#[derive(Default)]
pub(super) struct WorkspaceEditHistory {
    pub(super) next: u64,
    undo: VecDeque<Arc<WorkspaceEntry>>,
    redo: Vec<Arc<WorkspaceEntry>>,
    pub(super) busy: bool,
    pub(super) pending: VecDeque<(String, WorkspaceOperation)>,
}

impl WorkspaceEditHistory {
    pub(super) fn top(&self, undo: bool) -> Option<&Arc<WorkspaceEntry>> {
        if undo {
            self.undo.back()
        } else {
            self.redo.last()
        }
    }

    // Moving between stacks never duplicates deltas or increases the total.
    pub(super) fn commit(
        &mut self,
        action: WorkspaceHistoryAction,
        tx: &mut Transaction,
    ) -> Vec<Arc<WorkspaceEntry>> {
        let mut evicted = Vec::new();
        use WorkspaceHistoryAction::*;
        match action {
            Local => {}
            Record(_) if tx.history.is_empty() => {}
            Record(id) => {
                let files = std::mem::take(&mut tx.history);
                evicted = std::mem::take(&mut self.redo);
                let bytes = tx.history_bytes;
                self.undo
                    .push_back(Arc::new(WorkspaceEntry { id, files, bytes }));
                let mut total: usize = self.undo.iter().map(|e| e.bytes).sum();
                while self.undo.len() > 32 || total > HISTORY_BYTES {
                    if let Some(old) = self.undo.pop_front() {
                        total -= old.bytes;
                        evicted.push(old);
                    }
                }
            }
            Undo(_) => {
                if let Some(entry) = self.undo.pop_back() {
                    self.redo.push(entry);
                }
            }
            Redo(_) => {
                if let Some(entry) = self.redo.pop() {
                    self.undo.push_back(entry);
                }
            }
        }
        evicted
    }
}

pub(super) enum WorkspaceOperation {
    Apply(LspWorkspaceEdit),
    Replay {
        entry: Arc<WorkspaceEntry>,
        undo: bool,
        active: PathBuf,
    },
}

struct StagedFile(PathBuf);
impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!("Workspace staging cleanup: {error}");
        }
    }
}
impl StagedFile {
    fn write(path: &Path, text: &str, permissions: fs::Permissions) -> io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = path.with_file_name(format!(
            ".typeditor-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = fs::File::create_new(&path)?;
        let staged = Self(path);
        f.write_all(text.as_bytes())?;
        f.set_permissions(permissions)?;
        f.sync_all()?;
        Ok(staged)
    }
}
struct DiskEdit {
    path: PathBuf,
    before: Arc<str>,
    after: Arc<str>,
    next: StagedFile,
    backup: StagedFile,
    written: bool,
}
impl Drop for DiskEdit {
    fn drop(&mut self) {
        if self.written
            && fs::read_to_string(&self.path).as_deref().ok() == Some(self.after.as_ref())
            && let Err(error) = fs::rename(&self.backup.0, &self.path)
        {
            tracing::error!("Workspace rollback: {error}");
        }
    }
}
#[derive(Default)]
pub(super) struct Transaction {
    pub(super) buffers: Vec<BufferEdit>,
    files: Vec<DiskEdit>,
    history: Vec<HistoryFile>,
    history_bytes: usize,
}
pub(super) type OpenBuffers = HashMap<PathBuf, (FileId, FileRev, Rope)>;

fn digest_chunks<'a>(chunks: impl IntoIterator<Item = &'a str>) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    for chunk in chunks {
        hash.update(chunk.as_bytes());
    }
    hash.finalize().into()
}

fn check_base_digest(base: Option<[u8; 32]>, digest: [u8; 32]) -> io::Result<()> {
    if base.is_some_and(|base| base != digest) {
        return Err(io::ErrorKind::ResourceBusy.into());
    }
    Ok(())
}

impl Transaction {
    pub(super) fn stage(
        root: &Path,
        open: OpenBuffers,
        edit: LspWorkspaceEdit,
        record: bool,
    ) -> io::Result<Self> {
        let root = canonical_root(root)?;
        let mut buffers = HashMap::new();
        for (path, buffer) in open {
            if let Ok(path) = canonical_root(&path)
                && buffers.insert(path, buffer).is_some()
            {
                return Err(io::Error::other("Ambiguous editor path"));
            }
        }
        let mut seen = HashSet::new();
        let mut transaction = Self::default();
        let mut pending = Vec::new();
        for change in edit.changes {
            if !change.path.is_absolute() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let path = canonical_root(&change.path)?;
            if !path.starts_with(&root) || !seen.insert(path.clone()) || !path.is_file() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if let Some(buffer) = buffers.remove(&path) {
                transaction.stage_buffer(path, buffer, change, record)?;
                continue;
            }
            if change.version.is_some() {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            let bytes = fs::read(&path)?;
            let permissions = path.metadata()?.permissions();
            let digest = blake3::hash(&bytes).into();
            check_base_digest(change.base_digest, digest)?;
            let before: Arc<str> = String::from_utf8(bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                .into();
            let after: Arc<str> = apply_text_edits(&before, &change.edits)
                .map_err(io::Error::other)?
                .into();
            if before == after {
                continue;
            }
            if permissions.readonly() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            pending.push((path.clone(), before.clone(), after.clone(), permissions));
            if record {
                transaction.record_file(HistoryFile {
                    path,
                    pre: digest,
                    post: blake3::hash(after.as_bytes()).into(),
                    committed: None,
                    deltas: HistoryFile::deltas(&before, change.edits, 0),
                })?;
            }
        }
        // No temporary files until every decoded snapshot and range has passed.
        for (path, before, after, permissions) in pending {
            transaction.files.push(DiskEdit {
                backup: StagedFile::write(&path, &before, permissions.clone())?,
                next: StagedFile::write(&path, &after, permissions)?,
                path,
                before,
                after,
                written: false,
            });
        }
        Ok(transaction)
    }

    fn stage_buffer(
        &mut self,
        path: PathBuf,
        (id, revision, rope): (FileId, FileRev, Rope),
        mut change: LspFileTextEdit,
        record: bool,
    ) -> io::Result<()> {
        let digest = digest_chunks(rope.chunks());
        check_base_digest(change.base_digest, digest)?;
        let Some((first, rest)) = change.edits.split_first() else {
            return Ok(());
        };
        let (start, end) = rest.iter().fold(
            (first.range_utf8.start, first.range_utf8.end),
            |(start, end), edit| {
                (
                    start.min(edit.range_utf8.start),
                    end.max(edit.range_utf8.end),
                )
            },
        );
        // Ropey's checked slice still requires in-bounds offsets for its character-boundary check.
        if start > end || end > rope.len() {
            return Err(io::Error::other(LspError::InvalidRange));
        }
        let range = start..end;
        let before = Cow::from(rope.try_slice(range.clone()).map_err(io::Error::other)?);
        // Relative offsets let the core validator check UTF-8 and overlap within the span.
        for edit in &mut change.edits {
            let start_offset = edit.range_utf8.start.checked_sub(start);
            let end_offset = edit.range_utf8.end.checked_sub(start);
            let (Some(start_offset), Some(end_offset)) = (start_offset, end_offset) else {
                return Err(io::Error::other(LspError::InvalidRange));
            };
            edit.range_utf8 = start_offset..end_offset;
        }
        let after = apply_text_edits(&before, &change.edits).map_err(io::Error::other)?;
        if before == after {
            return Ok(());
        }
        let next = revision
            .0
            .checked_add(1)
            .ok_or(io::ErrorKind::InvalidData)?;
        if record {
            let prefix = rope.slice(..start);
            let suffix = rope.slice(end..);
            let post = digest_chunks(
                prefix
                    .chunks()
                    .chain([after.as_str()])
                    .chain(suffix.chunks()),
            );
            self.record_file(HistoryFile {
                path,
                pre: digest,
                post,
                committed: Some((id, FileRev(next))),
                deltas: HistoryFile::deltas(&before, change.edits, start),
            })?;
        }
        self.buffers.push(BufferEdit {
            id,
            revision,
            range,
            replacement: after.into(),
        });
        Ok(())
    }

    fn record_file(&mut self, file: HistoryFile) -> io::Result<()> {
        let bytes = self.history_bytes + file.bytes();
        // Fail before staging disk writes or creating editor undo markers.
        if bytes > HISTORY_BYTES {
            return Err(io::Error::other(
                "Workspace edit exceeds the 8 MiB undo budget",
            ));
        }
        self.history_bytes = bytes;
        self.history.push(file);
        Ok(())
    }

    pub(super) fn publish(mut self) -> io::Result<Self> {
        for item in &mut self.files {
            if canonical_root(&item.path)? != item.path
                || fs::read_to_string(&item.path)? != item.before.as_ref()
            {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            fs::rename(&item.next.0, &item.path)?;
            item.written = true;
        }
        Ok(self)
    }

    pub(super) fn accept(&mut self) {
        for file in &mut self.files {
            file.written = false;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::shell::tests::Temp;
    use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};

    fn stage_open(
        root: &Path,
        before: &str,
        digest: [u8; 32],
        edits: Vec<LspTextEdit>,
    ) -> io::Result<Transaction> {
        let path = root.join("main.typ");
        let id =
            RootedPath::new(VirtualRoot::Project, VirtualPath::new("main.typ").unwrap()).intern();
        let rope = Rope::from(before);
        assert!(rope.chunks().count() > 1);
        Transaction::stage(
            root,
            HashMap::from([(path.clone(), (id, FileRev(4), rope))]),
            LspWorkspaceEdit {
                changes: vec![LspFileTextEdit {
                    path,
                    version: Some(4),
                    base_digest: Some(digest),
                    edits,
                }],
            },
            true,
        )
    }

    #[::core::prelude::v1::test]
    fn open_edit_records_full_digests_and_replays_absolute_offsets() -> io::Result<()> {
        let root = Temp::new();
        let path = root.0.join("main.typ");
        fs::write(&path, "saved content")?;
        let padding = "x".repeat(512 * 1024);
        let gap = "y".repeat(16 * 1024);
        let before = format!("{padding}甲{gap}古{padding}");
        let expected = format!("{padding}AB{gap}🙂{padding}");
        let start = padding.len();
        let insert = start + '甲'.len_utf8();
        let tail = insert + gap.len();
        let end = tail + '古'.len_utf8();
        let edits = [
            (tail..end, "🙂"),
            (insert..insert, "A"),
            (start..insert, ""),
            (insert..insert, "B"),
        ]
        .into_iter()
        .map(|(range_utf8, text)| LspTextEdit {
            range_utf8,
            new_text: text.into(),
        })
        .collect();
        let pre = blake3::hash(before.as_bytes()).into();
        let post = blake3::hash(expected.as_bytes()).into();
        let tx = stage_open(&root.0, &before, pre, edits)?;
        assert!(tx.files.is_empty());
        assert_eq!(tx.buffers.len(), 1);
        assert_eq!(tx.buffers[0].range, start..end);
        assert_eq!(
            tx.buffers[0].replacement.as_ref(),
            &expected[start..expected.len() - padding.len()]
        );
        assert_eq!(tx.history.len(), 1);
        let file = &tx.history[0];
        assert!(file.bytes() < 512);
        for (undo, from, to, digest) in [
            (false, &before, &expected, pre),
            (true, &expected, &before, post),
        ] {
            let replay = file.replay(undo);
            assert_eq!(replay.base_digest, Some(digest));
            assert_eq!(apply_text_edits(from, &replay.edits).unwrap(), *to);
        }
        assert_eq!(fs::read_to_string(path)?, "saved content");
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn open_edit_rejects_stale_digest_and_bad_bounds_and_skips_noops() -> io::Result<()> {
        let root = Temp::new();
        let path = root.0.join("main.typ");
        fs::write(&path, "saved content")?;
        let before = format!("甲{}", "x".repeat(1024 * 1024));
        let digest = blake3::hash(before.as_bytes()).into();
        let stage = |range_utf8, new_text: &str, base_digest| {
            stage_open(
                &root.0,
                &before,
                base_digest,
                vec![LspTextEdit {
                    range_utf8,
                    new_text: new_text.into(),
                }],
            )
        };
        let stale = blake3::hash(b"saved content").into();
        assert!(
            matches!(stage(0..3, "替", stale), Err(e) if e.kind() == io::ErrorKind::ResourceBusy)
        );
        let reversed = std::ops::Range { start: 3, end: 0 };
        for range in [1..3, 1..1, before.len()..usize::MAX, reversed] {
            assert!(
                matches!(stage(range, "替", digest), Err(e) if e.kind() == io::ErrorKind::Other)
            );
        }
        for (range, replacement) in [(0..3, "甲"), (before.len()..before.len(), "")] {
            let tx = stage(range, replacement, digest)?;
            assert!(tx.buffers.is_empty());
            assert!(tx.history.is_empty());
        }
        let empty = stage_open(&root.0, &before, digest, Vec::new())?;
        assert!(empty.buffers.is_empty());
        assert!(empty.history.is_empty());
        assert_eq!(fs::read_to_string(path)?, "saved content");
        Ok(())
    }

    pub(in crate::shell::lsp_panel) fn edit(path: PathBuf, end: usize) -> LspFileTextEdit {
        LspFileTextEdit {
            path,
            version: None,
            base_digest: None,
            edits: vec![LspTextEdit {
                range_utf8: 0..end,
                new_text: "New".into(),
            }],
        }
    }

    #[::core::prelude::v1::test]
    fn preflight_refuses_outside_and_invalid_utf8_and_rolls_back_a_concurrent_writer()
    -> io::Result<()> {
        let root = Temp::new();
        let other = Temp::new();
        let a = root.0.join("a.typ");
        let b = root.0.join("b.typ");
        let outside = other.0.join("other.typ");
        for p in [&a, &b, &outside] {
            fs::write(p, "文档")?;
        }
        let stage = |second| {
            Transaction::stage(
                &root.0,
                HashMap::new(),
                LspWorkspaceEdit {
                    changes: vec![edit(a.clone(), 3), second],
                },
                true,
            )
        };
        for invalid in [
            edit(outside.clone(), 3),
            edit(b.clone(), 1),
            edit(a.clone(), 3),
        ] {
            assert!(stage(invalid).is_err());
            assert_eq!(fs::read_to_string(&a)?, "文档");
        }
        let mut large = edit(b.clone(), 3);
        large.edits[0].new_text = "a".repeat(HISTORY_BYTES);
        assert!(stage(large).is_err());
        assert_eq!(fs::read_dir(&root.0)?.count(), 2);
        let tx = stage(edit(b.clone(), 3))?;
        fs::write(&b, "concurrent")?;
        assert!(tx.publish().is_err());
        assert_eq!(fs::read_to_string(&a)?, "文档");
        assert_eq!(fs::read_to_string(&b)?, "concurrent");
        assert_eq!(fs::read_dir(&root.0)?.count(), 2);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn sparse_utf8_history_excludes_unchanged_gaps_and_reverses_offsets() {
        let before = format!("甲{}abc", "x".repeat(1024 * 1024));
        let changes = vec![
            LspTextEdit {
                range_utf8: before.len() - 3..before.len(),
                new_text: "ab🙂".into(),
            },
            LspTextEdit {
                range_utf8: 0..3,
                new_text: String::new(),
            },
            LspTextEdit {
                range_utf8: 3..3,
                new_text: "B".into(),
            },
        ];
        let after = apply_text_edits(&before, &changes).unwrap();
        let file = HistoryFile {
            path: "test.typ".into(),
            pre: blake3::hash(before.as_bytes()).into(),
            post: blake3::hash(after.as_bytes()).into(),
            committed: None,
            deltas: HistoryFile::deltas(&before, changes, 0),
        };
        assert!(file.bytes() < 512);
        assert_eq!(
            apply_text_edits(&after, &file.replay(true).edits).unwrap(),
            before
        );
        assert_eq!(
            apply_text_edits(&before, &file.replay(false).edits).unwrap(),
            after
        );
    }
}
