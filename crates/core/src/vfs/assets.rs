use super::*;
use blake3::Hash;
use std::collections::BTreeMap;

pub(super) const BUDGET: usize = 64 << 20;
pub(super) const FILE_LIMIT: usize = 8 << 20;

/// A digest names the same bytes across aliases and frozen generations.
/// Neither index holds a file version, and no version owns a cache entry.
#[derive(Default)]
pub(super) struct Assets {
    clock: u64,
    entries: HashMap<Hash, (u64, Bytes)>,
    order: BTreeMap<u64, Hash>,
    pub(super) bytes: usize,
}

impl Assets {
    pub(super) fn peek(&self, hash: Hash) -> Option<Bytes> {
        self.entries.get(&hash).map(|(_, data)| data.clone())
    }

    pub(super) fn get(&mut self, hash: Hash) -> Option<Bytes> {
        let (stamp, data) = self.entries.get_mut(&hash)?;
        self.order.remove(stamp);
        self.clock += 1;
        *stamp = self.clock;
        self.order.insert(*stamp, hash);
        Some(data.clone())
    }

    pub(super) fn insert(&mut self, hash: Hash, data: &Bytes) {
        let len = data.as_slice().len();
        if len == 0 || len > FILE_LIMIT || self.get(hash).is_some() {
            return;
        }
        self.trim(BUDGET - len);
        self.clock += 1;
        self.order.insert(self.clock, hash);
        self.entries.insert(hash, (self.clock, data.clone()));
        self.bytes += len;
    }

    pub(super) fn trim(&mut self, limit: usize) {
        while self.bytes > limit {
            let Some((_, hash)) = self.order.pop_first() else {
                break;
            };
            if let Some((_, data)) = self.entries.remove(&hash) {
                self.bytes -= data.as_slice().len();
            }
        }
    }
}

impl Inner {
    /// Re-resolve containment and use the same stable, double-probed read as
    /// discovery. Never serve a newer disk generation to an older world.
    pub(super) fn asset(&self, id: FileId, hash: Hash) -> FileResult<Bytes> {
        if let Some(data) = self.assets.lock().get(hash) {
            return Ok(data);
        }
        let data = self.read_asset(id, hash, &self.root(id))?;
        self.assets.lock().insert(hash, &data);
        Ok(data)
    }

    pub(super) fn read_asset(
        &self,
        id: FileId,
        hash: Hash,
        root: &FileResult<PathBuf>,
    ) -> FileResult<Bytes> {
        let read = DiskRead::read(self, id, root);
        if read.stable
            && read.digest == Ok(hash)
            && let Some(data) = read.data
        {
            return Ok(data);
        }
        Err(FileError::Other(Some(
            "asset changed since snapshot".into(),
        )))
    }
}
