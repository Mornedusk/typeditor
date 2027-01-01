use super::{checkpoint::*, *};
use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};
use typeditor_core::diff::{TextPatchEdit, applied_hunks, minimal_text_edits};
use typeditor_editor::view::AppliedInlineHunk;

static NEXT_HUNK: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ChangedFile {
    pub(in crate::shell) baseline: Option<Arc<str>>,
    pub(in crate::shell) current: Arc<str>,
    pub(in crate::shell) deleted: bool,
    pub(in crate::shell) hunks: Vec<AppliedInlineHunk>,
    pub(in crate::shell) added: usize,
    pub(in crate::shell) removed: usize,
    pub(in crate::shell) stamp: project::DiskStamp,
}

impl ChangedFile {
    fn between(
        baseline: Option<Arc<str>>,
        current: Option<Arc<str>>,
        previous: Option<&Self>,
    ) -> Option<Self> {
        if baseline == current {
            return None;
        }
        let deleted = current.is_none();
        let current = current.unwrap_or_default();
        let mut hunks = applied_hunks(baseline.as_deref().unwrap_or_default(), &current);
        // File existence itself is actionable, even for an empty file.
        if hunks.is_empty() {
            hunks.push(typeditor_core::diff::AppliedDiffHunk {
                current_utf8: 0..0,
                baseline_removed: String::new(),
                added_lines: 0,
                removed_lines: 0,
            });
        }
        let mut old = previous
            .into_iter()
            .flat_map(|file| {
                let edits = minimal_text_edits(&file.current, &current);
                let mut shift = Shift::new(&edits);
                file.hunks
                    .iter()
                    .filter_map(|hunk| {
                        let range = shift.project(&hunk.current_utf8)?;
                        (file.current[hunk.current_utf8.clone()] == current[range.clone()])
                            .then_some((range, hunk))
                    })
                    .collect::<Vec<_>>()
            })
            .peekable();
        let mut added = 0;
        let mut removed = 0;
        let hunks = hunks
            .into_iter()
            .map(|hunk| {
                added += hunk.added_lines;
                removed += hunk.removed_lines;
                let key = (hunk.current_utf8.start, hunk.current_utf8.end);
                while old
                    .peek()
                    .is_some_and(|(range, _)| (range.start, range.end) < key)
                {
                    old.next();
                }
                let id = if old.peek().is_some_and(|(range, old)| {
                    *range == hunk.current_utf8 && old.baseline_removed == hunk.baseline_removed
                }) {
                    old.next().map(|(_, old)| old.id)
                } else {
                    None
                };
                AppliedInlineHunk {
                    id: id.unwrap_or_else(|| {
                        NEXT_HUNK
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                                id.checked_add(1)
                            })
                            .expect("AI review hunk IDs exhausted")
                    }),
                    current_utf8: hunk.current_utf8,
                    baseline_removed: hunk.baseline_removed,
                }
            })
            .collect();
        let stamp = project::DiskStamp::new(&current);
        Some(Self {
            baseline,
            current,
            deleted,
            hunks,
            added,
            removed,
            stamp,
        })
    }

    fn after_local(&self, current: Arc<str>) -> Option<Self> {
        if self.current == current {
            return Some(self.clone());
        }
        let edits = minimal_text_edits(&self.current, &current);
        let mut shift = Shift::new(&edits);
        let retained: Vec<_> = self
            .hunks
            .iter()
            .filter_map(|hunk| {
                shift
                    .project(&hunk.current_utf8)
                    .map(|range| (range, &hunk.baseline_removed))
            })
            .collect();
        let mut baseline = current.to_string();
        for (range, removed) in retained.into_iter().rev() {
            baseline.replace_range(range, removed);
        }
        Self::between(Some(Arc::from(baseline)), Some(current), Some(self))
    }

    fn after_keep(&self, id: u64) -> Option<Self> {
        if self.hunks.len() == 1 {
            return None;
        }
        let mut baseline = self.current.to_string();
        for hunk in self.hunks.iter().rev().filter(|hunk| hunk.id != id) {
            baseline.replace_range(hunk.current_utf8.clone(), &hunk.baseline_removed);
        }
        Self::between(
            Some(Arc::from(baseline)),
            Some(self.current.clone()),
            Some(self),
        )
    }
}

/// Rebase disjoint ranges, in order, through a patch. Edits touching a pending
/// deletion anchor are ambiguous and retire that anchor.
struct Shift<'a> {
    edits: std::iter::Peekable<std::slice::Iter<'a, TextPatchEdit>>,
    offset: isize,
}

impl<'a> Shift<'a> {
    fn new(edits: &'a [TextPatchEdit]) -> Self {
        Self {
            edits: edits.iter().peekable(),
            offset: 0,
        }
    }

    fn project(&mut self, range: &Range<usize>) -> Option<Range<usize>> {
        while let Some(edit) = self.edits.peek() {
            if edit.range.end > range.start || (range.is_empty() && edit.range.start == range.start)
            {
                break;
            }
            self.offset += edit.replacement.len() as isize - edit.range.len() as isize;
            self.edits.next();
        }
        if self.edits.peek().is_some_and(|edit| {
            edit.range.start < range.end || (range.is_empty() && edit.range.start == range.start)
        }) {
            return None;
        }
        Some(
            range.start.checked_add_signed(self.offset)?
                ..range.end.checked_add_signed(self.offset)?,
        )
    }
}

#[derive(Clone, Default)]
pub(super) struct Model {
    disk: Arc<Snapshot>,
    local: BTreeMap<PathBuf, Rope>,
    saved: BTreeMap<PathBuf, Rope>,
    files: Rows,
}

pub(super) type Rows = BTreeMap<PathBuf, Arc<ChangedFile>>;

impl Model {
    pub(super) fn observe(&mut self, mut disk: Snapshot) {
        for (path, entry) in &mut disk {
            if let Some(old) = self.disk.get(path).filter(|old| *old == entry)
                && !self.saved.contains_key(path)
            {
                *entry = old.clone();
            } else {
                self.observe_path(path, Some(entry));
            }
        }
        // A missing entry represents a deletion; an excluded entry exists but
        // cannot be safely reviewed as a text edit.
        let old_disk = self.disk.clone();
        let newly_saved = self
            .saved
            .keys()
            .filter(|path| !old_disk.contains_key(*path))
            .cloned()
            .collect::<Vec<_>>();
        for path in old_disk
            .keys()
            .chain(&newly_saved)
            .filter(|path| !disk.contains_key(*path))
        {
            self.observe_path(path, None);
        }
        self.saved.clear();
        self.disk = Arc::new(disk);
    }

    fn observe_path(&mut self, path: &Path, next: Option<&DiskText>) {
        if matches!(next, Some(DiskText::Excluded))
            || matches!(self.disk.get(path), Some(DiskText::Excluded))
        {
            self.files.remove(path);
            return;
        }
        let current = text(next);
        let saved = self.saved.get(path);
        if saved.is_some_and(|saved| {
            current
                .as_deref()
                .is_some_and(|text| rope_matches(saved, text))
        }) {
            if self.local.get(path).is_some_and(|local| {
                current
                    .as_deref()
                    .is_some_and(|text| rope_matches(local, text))
            }) {
                self.local.remove(path);
            }
            return;
        }
        let previous = self.files.get(path);
        let baseline = previous.map_or_else(
            || {
                saved
                    .map(|rope| Arc::from(rope.chunks().collect::<String>()))
                    .or_else(|| text(self.disk.get(path)))
            },
            |file| file.baseline.clone(),
        );
        let change = ChangedFile::between(baseline, current, previous.map(Arc::as_ref));
        self.set(path, change);
    }

    pub(super) fn disk(&self) -> &Snapshot {
        &self.disk
    }

    pub(super) fn start(&mut self, disk: Snapshot, local: BTreeMap<PathBuf, Rope>) {
        self.disk = Arc::new(disk);
        self.set_open(local);
    }

    pub(super) fn set_open(&mut self, local: BTreeMap<PathBuf, Rope>) {
        self.local = local
            .into_iter()
            .filter(|(path, value)| {
                !text(self.disk.get(path))
                    .as_deref()
                    .is_some_and(|text| rope_matches(value, text))
            })
            .collect();
    }

    pub(super) fn local(&mut self, path: &Path, current: Rope) {
        let prior = self.local.insert(path.to_owned(), current.clone());
        if let Some(file) = self.files.get(path)
            && !file.deleted
            && prior
                .as_ref()
                .is_none_or(|prior| rope_matches(prior, &file.current))
            && !rope_matches(&current, &file.current)
        {
            let change = file.after_local(Arc::from(current.chunks().collect::<String>()));
            self.set(path, change);
        }
    }

    pub(super) fn saved(&mut self, path: PathBuf, current: Rope) {
        self.saved.insert(path, current);
    }

    pub(super) fn keep(&mut self, path: &Path, expected: &Arc<str>, hunk: Option<u64>) {
        let Some(file) = self.files.get(path).filter(|file| {
            hunk.map_or_else(
                || Arc::ptr_eq(&file.current, expected),
                |id| file.hunks.iter().any(|hunk| hunk.id == id),
            )
        }) else {
            return;
        };
        let change = hunk.and_then(|id| file.after_keep(id));
        self.set(path, change);
    }

    fn set(&mut self, path: &Path, file: Option<ChangedFile>) {
        if let Some(file) = file {
            self.files.insert(path.to_owned(), Arc::new(file));
        } else {
            self.files.remove(path);
        }
    }

    pub(super) fn rows_since(&self, previous: &Rows) -> BTreeMap<PathBuf, Option<ChangedFile>> {
        let updates = self
            .files
            .iter()
            .filter(|(path, file)| {
                !previous
                    .get(*path)
                    .is_some_and(|old| Arc::ptr_eq(old, file))
            })
            .map(|(path, file)| (path.clone(), Some(file.as_ref().clone())));
        let removals = previous
            .keys()
            .filter(|path| !self.files.contains_key(*path))
            .map(|path| (path.clone(), None));
        updates.chain(removals).collect()
    }

    pub(super) fn row_refs(&self) -> Rows {
        self.files.clone()
    }
}

fn text(entry: Option<&DiskText>) -> Option<Arc<str>> {
    match entry {
        Some(DiskText::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(entries: &[(&str, &str)]) -> Snapshot {
        entries
            .iter()
            .map(|(path, content)| (PathBuf::from(path), DiskText::Text(Arc::from(*content))))
            .collect()
    }

    #[::core::prelude::v1::test]
    fn empty_creations_and_deletions_keep_file_identity() {
        let mut model = Model::default();
        model.start(disk(&[("gone", ""), ("binary", "text")]), BTreeMap::new());
        let mut next = disk(&[("created", "")]);
        next.insert("binary".into(), DiskText::Excluded);
        model.observe(next);
        let created = &model.files[Path::new("created")];
        let gone = &model.files[Path::new("gone")];
        assert_eq!(model.files.len(), 2);
        assert!(created.baseline.is_none() && !created.deleted);
        assert!(gone.deleted && gone.baseline.as_deref() == Some(""));
        assert_eq!(created.hunks[0].current_utf8, 0..0);
        assert_eq!(gone.hunks[0].current_utf8, 0..0);
        assert_ne!(created.hunks[0].id, gone.hunks[0].id);

        let observed = model.disk().clone();
        let current = created.current.clone();
        model.keep(Path::new("created"), &current, None);
        model.observe(observed);
        assert!(!model.files.contains_key(Path::new("created")));
        model.observe(disk(&[("gone", "")]));
        let deleted_kept_empty = &model.files[Path::new("created")];
        assert!(deleted_kept_empty.deleted);
        assert_eq!(deleted_kept_empty.baseline.as_deref(), Some(""));
        assert!(!model.files.contains_key(Path::new("gone")));
    }

    #[::core::prelude::v1::test]
    fn repeated_hunks_have_distinct_stable_ids_across_turns_and_keep() {
        let path = Path::new("main.typ");
        let initial = "one\nold\ntwo\nold\nthree\nold\nfour\n";
        let edited = "one\nnew\ntwo\nnew\nthree\nnew\nfour\n";
        let mut model = Model::default();
        model.start(disk(&[("main.typ", initial)]), BTreeMap::new());
        model.observe(disk(&[("main.typ", edited)]));
        let first = &model.files[path];
        assert_eq!(first.hunks.len(), 3);
        let [a, b, c] = std::array::from_fn(|index| first.hunks[index].id);
        assert!(a != b && b != c && a != c);

        // A later prompt starts without resetting the still-pending rows.
        model.set_open(BTreeMap::new());
        let shifted = format!("preface\n{edited}");
        model.observe(disk(&[("main.typ", &shifted)]));
        let row = &model.files[path];
        let ids = row.hunks.iter().map(|hunk| hunk.id).collect::<Vec<_>>();
        assert_eq!(&ids[1..], &[a, b, c]);
        let current = row.current.clone();
        model.keep(path, &current, Some(b));
        let row = &model.files[path];
        assert_eq!(
            row.hunks.iter().map(|hunk| hunk.id).collect::<Vec<_>>(),
            [ids[0], a, c]
        );
        assert_eq!(
            row.baseline.as_deref(),
            Some("one\nold\ntwo\nnew\nthree\nold\nfour\n")
        );

        let reverted = shifted.replacen("new", "old", 1);
        model.observe(disk(&[("main.typ", &reverted)]));
        let row = &model.files[path];
        assert_eq!(
            row.hunks.iter().map(|hunk| hunk.id).collect::<Vec<_>>(),
            [ids[0], c]
        );
        let current = row.current.clone();
        model.keep(path, &current, None);
        model.observe(disk(&[("main.typ", &reverted)]));
        assert!(model.files.is_empty());

        model.observe(disk(&[("main.typ", &shifted)]));
        assert!(
            model.files[path]
                .hunks
                .iter()
                .all(|hunk| !ids.contains(&hunk.id))
        );
    }

    #[::core::prelude::v1::test]
    fn user_edits_shift_review_ranges_and_their_saves_remain_outside_review() {
        let path = Path::new("main.typ");
        let mut model = Model::default();
        model.start(
            disk(&[("main.typ", "intro\nold\n"), ("notes", "before")]),
            BTreeMap::new(),
        );
        model.observe(disk(&[("main.typ", "intro\nnew\n"), ("notes", "before")]));
        let id = model.files[path].hunks[0].id;
        model.local(path, Rope::from("personal\nintro\nnew\n"));
        model.local(Path::new("notes"), Rope::from("personal notes"));
        assert_eq!(model.files[path].hunks[0].id, id);
        assert_eq!(model.files[path].hunks[0].current_utf8, 15..19);
        assert_eq!(
            model.files[path].baseline.as_deref(),
            Some("personal\nintro\nold\n")
        );
        model.saved(path.to_owned(), Rope::from("personal\nintro\nnew\n"));
        model.saved("notes".into(), Rope::from("personal notes"));
        model.observe(disk(&[
            ("main.typ", "personal\nintro\nnew\n"),
            ("notes", "personal notes"),
        ]));
        assert_eq!(model.files.len(), 1);
        assert_eq!(model.files[path].hunks[0].id, id);
        assert!(model.local.is_empty());
    }

    #[::core::prelude::v1::test]
    fn acknowledged_save_advances_disk_baseline_while_the_user_keeps_typing() {
        let path = Path::new("main.typ");
        let mut model = Model::default();
        model.start(disk(&[("main.typ", "initial")]), BTreeMap::new());
        model.local(path, Rope::from("typed A"));
        model.local(path, Rope::from("typed B"));
        let before_ack = model.clone();
        model.saved(path.to_owned(), Rope::from("typed A"));
        model.observe(disk(&[("main.typ", "typed A")]));
        assert!(model.files.is_empty());
        assert!(rope_matches(&model.local[path], "typed B"));
        model.observe(disk(&[("main.typ", "external")]));
        assert_eq!(model.files[path].baseline.as_deref(), Some("typed A"));

        // A rejected save contributes no evidence that the resulting write
        // came from the editor, even when its bytes match the attempted save.
        let mut model = before_ack;
        model.observe(disk(&[("main.typ", "typed A")]));
        assert_eq!(model.files[path].baseline.as_deref(), Some("initial"));
        assert_eq!(model.files[path].current.as_ref(), "typed A");
    }
}
