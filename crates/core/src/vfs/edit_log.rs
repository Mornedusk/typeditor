//! Byte transforms between the validated source and the live Rope.
//! Never retain an old Rope, text payload or parser tree here.
use super::*;
use std::{collections::VecDeque, sync::Weak};

const LIMIT: usize = 4096;

#[derive(Default)]
pub(super) struct EditLog(VecDeque<Delta>);

struct Delta {
    pin: Weak<()>,
    base: FileRev,
    new: FileRev,
    start: usize,
    removed: usize,
    inserted: usize,
}

// Right affinity at an insertion keeps a target on the original character.
// Positions inside replaced text collapse to the start of the replacement.
fn shift(byte: usize, start: usize, removed: usize, inserted: usize) -> usize {
    if byte < start {
        byte
    } else if byte - start < removed {
        start
    } else {
        (byte - removed).saturating_add(inserted)
    }
}

impl EditLog {
    pub fn prune(&mut self) -> bool {
        while self.0.front().is_some_and(|d| d.pin.strong_count() == 0) {
            self.0.pop_front();
        }
        !self.0.is_empty()
    }

    pub fn push(&mut self, base: FileRev, new: FileRev, edits: &[EditTxn], pin: Weak<()>) {
        if self.0.back().is_some_and(|d| d.new != base) {
            self.0.clear();
        }
        if edits.len() > LIMIT {
            self.0.clear();
            return;
        }
        while self.0.len() + edits.len() > LIMIT {
            let oldest = self.0.front().expect("nonempty edit history").base;
            while self.0.front().is_some_and(|d| d.base == oldest) {
                self.0.pop_front();
            }
        }
        self.0.extend(edits.iter().map(|edit| Delta {
            pin: pin.clone(),
            base,
            new,
            start: edit.range_utf8.start,
            removed: edit.range_utf8.len(),
            inserted: edit.inserted.len(),
        }));
    }
}

impl Vfs {
    /// Returns None for a stale buffer, an external replacement or a gap
    /// in history. No parsing or disk reads on the foreground.
    pub fn map_to_current(
        &self,
        file: FileId,
        compiled: FileRev,
        current: FileRev,
        byte: usize,
    ) -> Option<usize> {
        self.map_byte(file, compiled, current, byte, false)
    }

    pub fn map_to_compiled(
        &self,
        file: FileId,
        compiled: FileRev,
        current: FileRev,
        byte: usize,
    ) -> Option<usize> {
        self.map_byte(file, compiled, current, byte, true)
    }

    fn map_byte(
        &self,
        file: FileId,
        compiled: FileRev,
        current: FileRev,
        byte: usize,
        reverse: bool,
    ) -> Option<usize> {
        let state = self.0.state.lock();
        let version = state.snapshot.files.get(&file)?;
        if version.rev != current || (reverse && !version.valid_offset(byte)) {
            return None;
        }
        if compiled == current {
            return version.valid_offset(byte).then_some(byte);
        }
        let edits = &state.edits.get(&file)?.0;
        let first = edits.partition_point(|d| d.base < compiled);
        if edits.get(first)?.base != compiled || edits.back()?.new != current {
            return None;
        }
        let mapped = if reverse {
            edits
                .range(first..)
                .rev()
                .fold(byte, |pos, d| shift(pos, d.start, d.inserted, d.removed))
        } else {
            edits
                .range(first..)
                .fold(byte, |pos, d| shift(pos, d.start, d.removed, d.inserted))
        };
        (reverse || version.valid_offset(mapped)).then_some(mapped)
    }
}
