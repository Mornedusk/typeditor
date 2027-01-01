use super::*;
use std::ops::Range;

const MAX_OPS: usize = 64;
const MAX_BYTES: usize = 256 * 1024;

#[derive(Clone)]
struct Delta {
    range: Range<usize>,
    inserted: Arc<str>,
}

/// A compact replay plan, never a linked list of previous file versions.
/// None means diff the last parsed source against the latest complete Rope.
#[derive(Clone, Default)]
struct Pending {
    base: Option<Source>,
    operations: Option<Vec<Delta>>,
    bytes: usize,
}

impl Pending {
    fn push(&mut self, edit: &EditTxn) {
        let Some(ops) = &mut self.operations else {
            return;
        };
        self.bytes = self
            .bytes
            .saturating_add(edit.range_utf8.len())
            .saturating_add(edit.inserted.len());
        if ops.len() >= MAX_OPS || self.bytes > MAX_BYTES {
            self.operations = None;
            self.bytes = 0;
        } else {
            ops.push(Delta {
                range: edit.range_utf8.clone(),
                inserted: edit.inserted.clone(),
            });
        }
    }
}

#[derive(Clone)]
struct Parsed {
    source: Source,
    #[cfg(test)]
    reparsed: Vec<Range<usize>>,
}

#[derive(Clone)]
enum Content {
    Raw(FileResult<Bytes>),
    Asset(blake3::Hash),
    Overlay(Pending),
    Parsed(Parsed),
}

pub(super) struct FileVersion {
    pub id: FileId,
    pub rev: FileRev,
    pub path: PathBuf,
    content: Mutex<Content>,
    rope: OnceLock<Rope>,
    text_history: bool,
    // Only workers take this lock. Foreground edits can copy the replay
    // plan under the short content lock even during a large parse.
    parsing: Mutex<()>,
}

impl FileVersion {
    pub(super) fn detached(&self) -> Self {
        // Freeze the parse state before sampling the Rope. A parse publishes
        // its Rope before replacing the content with the parsed source.
        let content = self.content.lock().clone();
        Self {
            id: self.id,
            rev: self.rev,
            path: self.path.clone(),
            content: Mutex::new(content),
            rope: self.rope.clone(),
            text_history: self.text_history,
            parsing: Mutex::new(()),
        }
    }

    pub fn disk(id: FileId, rev: FileRev, read: &DiskRead) -> Self {
        // A missing project file still reads as missing until the first edit.
        // Use an empty baseline for explicit creation from the editor.
        let rope = if matches!(read.digest, Err(FileError::NotFound(_))) && package(id).is_none() {
            OnceLock::from(Rope::new())
        } else {
            OnceLock::new()
        };
        let content = match (&read.digest, &read.data) {
            (Err(err), _) => Content::Raw(Err(err.clone())),
            (Ok(_), Some(bytes)) => Content::Raw(Ok(bytes.clone())),
            (Ok(hash), None) => Content::Asset(*hash),
        };
        Self {
            id,
            rev,
            path: read.probe.path.clone(),
            content: Mutex::new(content),
            rope,
            text_history: false,
            parsing: Mutex::new(()),
        }
    }

    pub(super) fn refreshed(&self, rev: FileRev, read: &DiskRead) -> Self {
        let mut next = Self::disk(self.id, rev, read);
        next.text_history = self.was_text();
        next
    }

    fn overlay(id: FileId, rev: FileRev, path: PathBuf, rope: Rope, pending: Pending) -> Self {
        Self {
            id,
            rev,
            path,
            content: Mutex::new(Content::Overlay(pending)),
            rope: OnceLock::from(rope),
            text_history: false,
            parsing: Mutex::new(()),
        }
    }

    pub fn alias(&self, id: FileId, rev: FileRev, path: PathBuf) -> FileResult<Self> {
        // Spans embed FileId. Sharing the Rope is safe, sharing a parsed tree is not.
        let rope = self.rope.get().ok_or(FileError::NotSource)?.clone();
        Ok(Self::overlay(id, rev, path, rope, Pending::default()))
    }

    /// An asset with no editor or parsed source attached.
    pub(super) fn raw_asset(&self) -> bool {
        self.rope.get().is_none() && matches!(*self.content.lock(), Content::Asset(_))
    }

    /// A Rope or raw text candidate is available without an asset load.
    pub(super) fn has_text(&self) -> bool {
        matches!(
            *self.content.lock(),
            Content::Raw(Ok(_)) | Content::Overlay(_) | Content::Parsed(_)
        )
    }

    /// Keep text refresh eligibility through disk errors or detached replacements.
    pub(super) fn was_text(&self) -> bool {
        self.text_history || self.has_text()
    }

    pub fn bytes(&self, load: impl FnOnce(blake3::Hash) -> FileResult<Bytes>) -> FileResult<Bytes> {
        let asset = match &*self.content.lock() {
            Content::Raw(raw) => return raw.clone(),
            Content::Asset(hash) => Some(*hash),
            Content::Overlay(_) => None,
            Content::Parsed(p) => return Ok(Bytes::from_string(p.source.clone())),
        };
        match asset {
            Some(hash) => load(hash),
            None => self.source(load).map(Bytes::from_string),
        }
    }

    pub fn source(
        &self,
        load: impl FnOnce(blake3::Hash) -> FileResult<Bytes>,
    ) -> FileResult<Source> {
        let _worker = self.parsing.lock();
        let input = self.content.lock().clone();
        let parsed = match input {
            Content::Overlay(pending) => self.parse_overlay(pending)?,
            Content::Raw(raw) => self.parse_disk(raw?)?,
            Content::Asset(hash) => self.parse_disk(load(hash)?)?,
            Content::Parsed(p) => return Ok(p.source),
        };
        let source = parsed.source.clone();
        let old = std::mem::replace(&mut *self.content.lock(), Content::Parsed(parsed));
        drop(old);
        Ok(source)
    }

    pub(super) fn valid_offset(&self, byte: usize) -> bool {
        self.rope
            .get()
            .is_some_and(|rope| byte <= rope.len() && rope.is_char_boundary(byte))
    }

    #[cfg(test)]
    pub fn reparsed(&self) -> Option<Vec<Range<usize>>> {
        match &*self.content.lock() {
            Content::Parsed(p) => Some(p.reparsed.clone()),
            _ => None,
        }
    }

    fn parse_disk(&self, raw: Bytes) -> FileResult<Parsed> {
        let text = raw.as_str()?;
        self.rope.get_or_init(|| Rope::from_str(text));
        Ok(Parsed {
            source: Source::new(self.id, text.to_owned()),
            #[cfg(test)]
            reparsed: Vec::new(),
        })
    }

    fn parse_overlay(&self, pending: Pending) -> FileResult<Parsed> {
        let rope = self.rope.get().ok_or(FileError::NotSource)?;
        #[cfg(test)]
        let mut reparsed = Vec::new();
        let source = if let Some(mut base) = pending.base {
            if let Some(ops) = &pending.operations {
                for op in ops {
                    if base.text().get(op.range.clone()).is_none() {
                        #[cfg(test)]
                        reparsed.clear();
                        let _range = recover(&mut base, rope);
                        #[cfg(test)]
                        reparsed.push(_range);
                        break;
                    }
                    let _range = base.edit(op.range.clone(), &op.inserted);
                    #[cfg(test)]
                    reparsed.push(_range);
                }
            } else {
                let _range = recover(&mut base, rope);
                #[cfg(test)]
                reparsed.push(_range);
            }
            base
        } else {
            Source::new(self.id, rope.to_string())
        };
        Ok(Parsed {
            source,
            #[cfg(test)]
            reparsed,
        })
    }

    /// Edits in a batch have a single baseline and target revision, sorted
    /// from the end of the file. A snapshot describes the whole transaction.
    pub fn edited(&self, edits: &[EditTxn]) -> Result<Self, VfsError> {
        let head = edits.first().ok_or(EditError::InvalidRange)?;
        if head.new_rev <= self.rev || head.new_rev <= head.base_rev {
            return Err(EditError::NonIncreasing.into());
        }
        let mut pending = match &*self.content.lock() {
            Content::Parsed(parsed) => Pending {
                base: Some(parsed.source.clone()),
                operations: Some(Vec::new()),
                bytes: 0,
            },
            Content::Overlay(pending) => pending.clone(),
            _ => Pending::default(),
        };
        let snapshot = edits.iter().find_map(|e| e.rope_snapshot.as_ref());
        let rope = if head.base_rev != self.rev {
            if head.base_rev < self.rev {
                return Err(EditError::RevisionGap.into());
            }
            pending.operations = None;
            snapshot.ok_or(EditError::RevisionGap)?.clone()
        } else {
            let old = self.rope.get().ok_or(VfsError::NotOpen)?;
            let mut previous = old.len();
            for e in edits {
                let r = &e.range_utf8;
                if r.start > r.end
                    || r.end > previous
                    || !old.is_char_boundary(r.start)
                    || !old.is_char_boundary(r.end)
                {
                    return Err(EditError::InvalidRange.into());
                }
                previous = r.start;
                pending.push(e);
            }
            // Snapshots are trusted contract data. For large pastes reuse
            // the already-built tree instead of inserting the text twice.
            if let Some(snapshot) = snapshot {
                snapshot.clone()
            } else {
                let mut next = old.clone();
                for e in edits {
                    next.try_remove(e.range_utf8.clone())
                        .map_err(|_| EditError::InvalidRange)?;
                    next.try_insert(e.range_utf8.start, &e.inserted)
                        .map_err(|_| EditError::InvalidRange)?;
                }
                next
            }
        };
        Ok(Self::overlay(
            self.id,
            head.new_rev,
            self.path.clone(),
            rope,
            pending,
        ))
    }

    #[cfg(test)]
    pub fn pending_count(&self) -> Option<usize> {
        match &*self.content.lock() {
            Content::Overlay(pending) => pending.operations.as_ref().map(Vec::len),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn parsed_only(&self) -> bool {
        matches!(*self.content.lock(), Content::Parsed(_))
    }
}

fn recover(base: &mut Source, rope: &Rope) -> Range<usize> {
    let new = rope.to_string();
    let (old, replacement) = crate::diff::trim_equal_bytes(base.text(), &new);
    if old.is_empty() && replacement.is_empty() {
        return 0..0;
    }
    base.edit(old, &new[replacement])
}
