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

struct Parsed {
    source: Source,
    #[cfg(test)]
    reparsed: Vec<Range<usize>>,
}

pub(super) struct FileVersion {
    pub id: FileId,
    pub rev: FileRev,
    pub path: PathBuf,
    raw: Option<FileResult<Bytes>>,
    view: OnceLock<FileResult<Bytes>>,
    rope: OnceLock<Rope>,
    pending: Pending,
    parsed: OnceLock<FileResult<Parsed>>,
}

impl FileVersion {
    pub fn disk(id: FileId, rev: FileRev, path: PathBuf, raw: FileResult<Bytes>) -> Self {
        // A missing project file still reads as missing until the first edit.
        // Use an empty baseline for explicit creation from the editor.
        let rope = if matches!(raw, Err(FileError::NotFound(_))) && package(id).is_none() {
            OnceLock::from(Rope::new())
        } else {
            OnceLock::new()
        };
        Self {
            id,
            rev,
            path,
            raw: Some(raw),
            view: OnceLock::new(),
            rope,
            pending: Pending::default(),
            parsed: OnceLock::new(),
        }
    }

    fn overlay(id: FileId, rev: FileRev, path: PathBuf, rope: Rope, pending: Pending) -> Self {
        Self {
            id,
            rev,
            path,
            raw: None,
            view: OnceLock::new(),
            rope: OnceLock::from(rope),
            pending,
            parsed: OnceLock::new(),
        }
    }

    pub fn alias(&self, id: FileId, rev: FileRev, path: PathBuf) -> FileResult<Self> {
        // Spans embed FileId. Sharing the Rope is safe, sharing a parsed tree is not.
        let rope = self.rope.get().ok_or(FileError::NotSource)?.clone();
        Ok(Self::overlay(id, rev, path, rope, Pending::default()))
    }

    /// A disk payload with no editor or parsed source attached.
    pub(super) fn raw_asset(&self) -> bool {
        matches!(self.raw, Some(Ok(_)))
            && self.rope.get().is_none()
            && self.id.vpath().extension() != Some("typ")
    }

    pub fn bytes(&self) -> FileResult<Bytes> {
        if let Some(raw) = &self.raw {
            return raw.clone();
        }
        self.view
            .get_or_init(|| self.source().map(Bytes::from_string))
            .clone()
    }

    pub fn source(&self) -> FileResult<Source> {
        self.parsed
            .get_or_init(|| self.parse())
            .as_ref()
            .map(|p| p.source.clone())
            .map_err(Clone::clone)
    }

    pub(super) fn valid_offset(&self, byte: usize) -> bool {
        self.rope
            .get()
            .is_some_and(|rope| byte <= rope.len() && rope.is_char_boundary(byte))
    }

    #[cfg(test)]
    pub fn reparsed(&self) -> Option<Vec<Range<usize>>> {
        Some(self.parsed.get()?.as_ref().ok()?.reparsed.clone())
    }

    fn parse(&self) -> FileResult<Parsed> {
        if let Some(raw) = &self.raw {
            let text = raw.as_ref().map_err(Clone::clone)?.as_str()?;
            self.rope.get_or_init(|| Rope::from_str(text));
            return Ok(Parsed {
                source: Source::new(self.id, text.to_owned()),
                #[cfg(test)]
                reparsed: Vec::new(),
            });
        }
        let rope = self.rope.get().ok_or(FileError::NotSource)?;
        #[cfg(test)]
        let mut reparsed = Vec::new();
        let source = if let Some(mut base) = self.pending.base.clone() {
            if let Some(ops) = &self.pending.operations {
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
        let mut pending = match self.parsed.get() {
            Some(Ok(parsed)) => Pending {
                base: Some(parsed.source.clone()),
                operations: Some(Vec::new()),
                bytes: 0,
            },
            _ => self.pending.clone(),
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
        self.pending.operations.as_ref().map(Vec::len)
    }
}

// Compare scalars, not partial UTF-8 suffix bytes. Distinct codepoints
// can share continuation bytes, e.g. U+4E00 and U+4E40.
fn recover(base: &mut Source, rope: &Rope) -> Range<usize> {
    let new = rope.to_string();
    let old = base.text();
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    if prefix == old.len() && prefix == new.len() {
        return 0..0;
    }
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    base.edit(prefix..old.len() - suffix, &new[prefix..new.len() - suffix])
}
