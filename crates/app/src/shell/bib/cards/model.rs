use super::*;
use std::{cmp::Reverse, collections::BTreeSet};
use typeditor_theme::contracts::{MotionKind, MotionTransition};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    All,
    Cited,
    Uncited,
}

impl Status {
    pub(super) const ALL: [Self; 3] = [Self::All, Self::Cited, Self::Uncited];

    pub(super) fn label(self) -> K {
        match self {
            Self::All => K::BibAll,
            Self::Cited => K::BibCited,
            Self::Uncited => K::BibUncited,
        }
    }
}

#[derive(Default)]
pub(super) struct Filter {
    pub query: SharedString,
    pub status: Status,
    pub kind: Option<String>,
    pub tag: Option<String>,
}

impl Filter {
    pub(super) fn active(&self) -> bool {
        !self.query.trim().is_empty()
            || self.status != Status::All
            || self.kind.is_some()
            || self.tag.is_some()
    }

    fn matches(&self, entry: &BibEntry, count: usize) -> bool {
        let status_matches = match self.status {
            Status::All => true,
            Status::Cited => count > 0,
            Status::Uncited => count == 0,
        };
        status_matches
            && self
                .kind
                .as_ref()
                .is_none_or(|kind| *kind == entry.entry_type)
            && self
                .tag
                .as_ref()
                .is_none_or(|tag| entry.tags().contains(tag))
            && typeditor_core::bib::matches_query(entry, self.query.as_ref())
    }
}

pub(super) fn citation_count(counts: &HashMap<String, usize>, entry: &BibEntry) -> usize {
    counts.get(&entry.key).copied().unwrap_or_default()
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Projection {
    pub indices: Vec<usize>,
    pub kinds: Vec<String>,
    pinned_len: usize,
}

impl Projection {
    pub(super) fn build(
        entries: &[BibEntry],
        pinned: &HashSet<String>,
        counts: &HashMap<String, usize>,
        filter: &Filter,
        sort: BibSort,
    ) -> Self {
        let mut kinds = BTreeSet::new();
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            kinds.insert(entry.entry_type.as_str());
            if filter.matches(entry, citation_count(counts, entry)) {
                if pinned.contains(&entry.key) {
                    first.push(index);
                } else {
                    rest.push(index);
                }
            }
        }
        for group in [&mut first, &mut rest] {
            match sort {
                BibSort::Source => {}
                BibSort::Year => group.sort_by_cached_key(|&i| Reverse(entries[i].year())),
                BibSort::Author => {
                    group.sort_by_cached_key(|&i| entries[i].author().to_lowercase())
                }
                BibSort::Title => group.sort_by_cached_key(|&i| entries[i].title().to_lowercase()),
                BibSort::Citations => {
                    group.sort_by_key(|&i| Reverse(citation_count(counts, &entries[i])));
                }
            }
        }
        let pinned_len = first.len();
        first.append(&mut rest);
        Self {
            indices: first,
            kinds: kinds.into_iter().map(str::to_owned).collect(),
            pinned_len,
        }
    }

    pub(super) fn same_group(&self, from: usize, to: usize) -> bool {
        (from < self.pinned_len) == (to < self.pinned_len)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DragScope {
    pub owner: EntityId,
    pub stamp: (u64, FileRev),
}

#[derive(Clone, Copy)]
pub(super) struct DragKey {
    pub scope: DragScope,
    pub slot: usize,
    pub index: usize,
}

impl DragKey {
    pub(super) fn target(
        self,
        scope: DragScope,
        enabled: bool,
        projection: &Projection,
        slot: Option<usize>,
    ) -> Option<(usize, usize)> {
        let slot = slot?;
        let &index = projection.indices.get(slot)?;
        (enabled
            && self.scope == scope
            && projection.indices.get(self.slot) == Some(&self.index)
            && projection.same_group(self.slot, slot))
        .then_some((slot, index))
    }

    pub(super) fn reorder(
        self,
        scope: DragScope,
        enabled: bool,
        projection: &Projection,
        slot: Option<usize>,
    ) -> Option<(usize, usize)> {
        let (slot, index) = self.target(scope, enabled, projection, slot)?;
        (slot != self.slot).then_some((self.index, index))
    }
}

pub(super) fn displacement(slot: usize, from: usize, to: usize) -> f32 {
    if from < slot && slot <= to {
        -1.
    } else if to <= slot && slot < from {
        1.
    } else {
        0.
    }
}

#[derive(Default)]
pub(super) struct Slide {
    start: f32,
    target: f32,
    value: f32,
    transition: MotionTransition,
}

impl Slide {
    pub(super) fn sample(&mut self, now: Instant, reduced: bool, target: f32) -> bool {
        if self.target != target {
            self.start = self.value;
            self.target = target;
            self.transition = MotionTransition::default();
        }
        if self.value == self.target {
            return false;
        }
        let moving = self
            .transition
            .sample(now, reduced, MotionKind::Panel, true);
        self.value = if moving {
            self.start + (self.target - self.start) * self.transition.value()
        } else {
            self.target
        };
        moving
    }

    pub(super) fn value(&self) -> f32 {
        self.value
    }
}

#[cfg(test)]
mod tests;
