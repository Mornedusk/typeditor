//! Single-worker LRU. Leased entries stay pinned. When the cache cannot
//! retain a new result, its caller owns the only reference.
use super::{
    VectorMathDisplayList,
    world::{Dependencies, Environment},
};
use std::{collections::VecDeque, sync::Arc};

const MAX_ITEMS: usize = 256;
const MAX_BYTES: usize = 15 * 1024 * 1024 / 2;

pub(super) fn key(
    identity: u128,
    prelude: &str,
    formula: &str,
    size_q: u32,
    color: u32,
    display: bool,
    scale: f32,
) -> blake3::Hash {
    let mut hash = blake3::Hasher::new_derive_key("typeditor.math.probes.v1");
    for field in [
        identity.to_le_bytes().as_slice(),
        prelude.as_bytes(),
        formula.as_bytes(),
        &size_q.to_le_bytes(),
        &color.to_le_bytes(),
        &[display as u8],
        &scale.to_bits().to_le_bytes(),
    ] {
        hash.update(&(field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    hash.finalize()
}

struct Entry {
    key: blake3::Hash,
    reads: Dependencies,
    list: Arc<VectorMathDisplayList>,
    weight: usize,
}

pub(super) struct Cache {
    entries: VecDeque<Entry>,
    bytes: usize,
}

impl Default for Cache {
    fn default() -> Self {
        let entries = VecDeque::with_capacity(MAX_ITEMS);
        Self {
            bytes: entries.capacity() * size_of::<Entry>(),
            entries,
        }
    }
}

impl super::Compiler {
    pub(in crate::view) fn images(&self) -> impl Iterator<Item = &Arc<gpui::RenderImage>> {
        self.cache
            .entries
            .iter()
            .flat_map(|entry| entry.list.images())
    }
}

impl Cache {
    pub(super) fn get(
        &mut self,
        key: blake3::Hash,
        env: &Environment,
    ) -> Option<Arc<VectorMathDisplayList>> {
        let i = self
            .entries
            .iter()
            .rposition(|entry| entry.key == key && entry.reads.valid(env))?;
        let entry = self.entries.remove(i)?;
        let list = entry.list.clone();
        self.entries.push_back(entry);
        Some(list)
    }

    fn reserve(&mut self, weight: usize) -> Option<()> {
        let remaining = MAX_BYTES.checked_sub(weight)?;
        // Refuse an oversize admission without flushing usable entries.
        if self.bytes > remaining {
            let reclaimable = self
                .entries
                .iter()
                .filter(|entry| Arc::strong_count(&entry.list) == 1)
                .map(|entry| entry.weight)
                .sum::<usize>();
            if self.bytes - reclaimable > remaining {
                return None;
            }
        }
        while self.entries.len() >= MAX_ITEMS || self.bytes > remaining {
            let i = self
                .entries
                .iter()
                .position(|entry| Arc::strong_count(&entry.list) == 1)?;
            self.bytes -= self.entries.remove(i)?.weight;
        }
        self.bytes += weight;
        Some(())
    }

    pub(super) fn insert(
        &mut self,
        key: blake3::Hash,
        reads: Dependencies,
        list: VectorMathDisplayList,
    ) -> Arc<VectorMathDisplayList> {
        let list = Arc::new(list);
        let weight = list
            .bytes()
            .saturating_add(reads.bytes())
            .saturating_add(2 * size_of::<usize>());
        if self.reserve(weight).is_some() {
            self.entries.push_back(Entry {
                key,
                reads,
                list: list.clone(),
                weight,
            });
        }
        list
    }
}

#[cfg(test)]
impl super::Compiler {
    pub(in crate::view) fn cache_usage(&self) -> (usize, usize) {
        (self.cache.entries.len(), self.cache.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::math::{BuildId, Compiler, Source};

    fn render(compiler: &mut Compiler, color: u32) -> Option<Arc<VectorMathDisplayList>> {
        compiler.compile(crate::view::math::FormulaRequest {
            source: &Source::detached("$x$"),
            range: 0..3,
            display: false,
            provider: None,
            build: BuildId::default(),
            size: 16.0,
            fg: color,
            scale: 1.0,
        })
    }

    #[test]
    fn weighted_admission_protects_live_results_and_evicts_in_access_order() {
        let mut compiler = Compiler::default();
        let mut pinned: Vec<_> = (0..MAX_ITEMS)
            .map(|color| render(&mut compiler, color as u32).expect("small formula"))
            .collect();
        assert!(compiler.cache.bytes <= MAX_BYTES);
        let full = compiler.cache_usage();
        let uncached = render(&mut compiler, 999).expect("valid even when all entries are pinned");
        assert_eq!(Arc::strong_count(&uncached), 1);
        assert_eq!(compiler.cache_usage(), full);
        let last = pinned.pop().expect("last");
        let last_weak = Arc::downgrade(&last);
        drop(last);
        let previous = pinned.pop().expect("previous");
        let previous_weak = Arc::downgrade(&previous);
        drop(previous);
        assert!(render(&mut compiler, MAX_ITEMS as u32 - 2).is_some());
        assert!(render(&mut compiler, 999).is_some());
        assert!(last_weak.upgrade().is_none());
        assert!(previous_weak.upgrade().is_some());
        let before = compiler.cache.bytes;
        assert!(compiler.cache.reserve(MAX_BYTES).is_none());
        assert_eq!(compiler.cache.bytes, before);
        assert_eq!(compiler.cache.entries.len(), MAX_ITEMS);
        let weight = compiler.cache.entries.back().expect("newest").weight;
        assert!(
            compiler
                .cache
                .reserve(MAX_BYTES - before + weight)
                .is_some()
        );
        assert_eq!(compiler.cache.bytes, MAX_BYTES);
        assert!(previous_weak.upgrade().is_none());
        assert!(Arc::ptr_eq(
            &pinned[0],
            &render(&mut compiler, 0).expect("pinned hit")
        ));
    }
}
