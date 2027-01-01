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
        if deleted && hunks.is_empty() {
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
        if self.baseline.as_deref() == Some(current.as_ref()) {
            return None;
        }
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

    fn after_keep(&self, ids: &BTreeSet<u64>) -> Option<Self> {
        if ids.is_empty() || self.hunks.iter().all(|hunk| ids.contains(&hunk.id)) {
            return None;
        }
        let mut baseline = self.current.to_string();
        for hunk in self
            .hunks
            .iter()
            .rev()
            .filter(|hunk| !ids.contains(&hunk.id))
        {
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
    // The disk-coordinate row stays available while local edits shift or hide hunks.
    before_local: Rows,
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
            self.before_local.remove(path);
            self.files.remove(path);
            return;
        }
        let previous = self.files.get(path);
        let current = text(next);
        let before_local = self.before_local.remove(path);
        let disk_row = before_local.as_ref().or(previous);
        if let Some(saved) = self.saved.get(path) {
            let matched = current.as_ref().filter(|text| rope_matches(saved, text));
            let saved_text = matched
                .cloned()
                .unwrap_or_else(|| Arc::from(saved.chunks().collect::<String>()));
            let saved_row = if let Some(previous) =
                previous.filter(|row| !row.deleted && row.current == saved_text)
            {
                Some(previous.clone())
            } else {
                disk_row
                    .filter(|row| !row.deleted)
                    .and_then(|row| row.after_local(saved_text.clone()))
                    .map(Arc::new)
            };
            if matched.is_some() {
                self.set_row(path, saved_row);
                if let Some(local) = self.local.remove(path)
                    && !rope_matches(&local, &saved_text)
                {
                    self.local(path, local);
                }
            } else {
                let baseline = saved_row
                    .as_ref()
                    .map_or(Some(saved_text), |row| row.baseline.clone());
                let change = ChangedFile::between(baseline, current, saved_row.as_deref());
                self.set(path, change);
            }
        } else {
            let baseline =
                disk_row.map_or_else(|| text(self.disk.get(path)), |row| row.baseline.clone());
            let change = ChangedFile::between(baseline, current, disk_row.map(Arc::as_ref));
            self.set(path, change);
        }
    }

    pub(super) fn disk(&self) -> &Snapshot {
        &self.disk
    }

    pub(super) fn review_baseline_size(&self) -> u64 {
        self.files
            .iter()
            .filter(|(path, _)| !self.before_local.contains_key(*path))
            .chain(&self.before_local)
            .map(|(path, row)| {
                path_size(path) + row.baseline.as_ref().map_or(0, |text| text.len() as u64)
            })
            .sum()
    }

    pub(super) fn observe_edit(
        &mut self,
        path: PathBuf,
        current: Option<Arc<str>>,
        baseline: Option<Option<Arc<str>>>,
        unchanged_open: bool,
    ) -> bool {
        let next = current.clone().map(DiskText::Text);
        let previous = self.files.get(&path).cloned();
        if let Some(baseline) = baseline {
            let disk_row = self.before_local.remove(&path).or_else(|| previous.clone());
            let change = ChangedFile::between(baseline, current, disk_row.as_deref());
            self.set(&path, change);
            if let Some(local) = self.local.remove(&path) {
                self.local(&path, local);
            }
        } else if !(unchanged_open && !self.has_row(&path))
            && (self.disk.get(&path) != next.as_ref() || self.saved.contains_key(&path))
        {
            self.observe_path(&path, next.as_ref());
        }
        self.saved.remove(&path);
        if self.disk.get(&path) != next.as_ref() {
            let disk = Arc::make_mut(&mut self.disk);
            if let Some(next) = next {
                disk.insert(path.clone(), next);
            } else {
                disk.remove(&path);
            }
        }
        match (previous, self.files.get(&path)) {
            (None, None) => false,
            (Some(previous), Some(next)) => !Arc::ptr_eq(&previous, next),
            _ => true,
        }
    }

    pub(super) fn deleted_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.files
            .iter()
            .filter(|(path, row)| row.deleted && !self.disk.contains_key(*path))
            .map(|(path, _)| path)
    }

    pub(super) fn is_saving(&self, path: &Path) -> bool {
        self.saved.contains_key(path)
    }

    pub(super) fn newly_saved_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.saved
            .keys()
            .filter(|path| !self.disk.contains_key(*path))
    }

    pub(super) fn has_row(&self, path: &Path) -> bool {
        self.files.contains_key(path) || self.before_local.contains_key(path)
    }

    pub(super) fn seed(&mut self, disk: Snapshot) {
        if !disk.is_empty() {
            Arc::make_mut(&mut self.disk).extend(disk);
        }
    }

    pub(super) fn freeze(&mut self, mut disk: Snapshot, local: BTreeMap<PathBuf, Rope>) {
        let previous = &self.files;
        let before_local = &self.before_local;
        disk.retain(|path, _| !previous.get(path).is_some_and(|row| row.deleted));
        merge_baseline(Arc::make_mut(&mut self.disk), disk, |path| {
            local.contains_key(path)
                && !previous.contains_key(path)
                && !before_local.contains_key(path)
        });
        self.set_open(local);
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
        // A new checkpoint can omit a tab or capture it after it became clean.
        // Restore its disk row before an equal snapshot can skip the path.
        self.files.extend(
            self.before_local
                .extract_if(.., |path, _| !self.local.contains_key(path)),
        );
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
            if !self.before_local.contains_key(path) {
                self.before_local.insert(path.to_owned(), file.clone());
            }
            self.set(path, change);
        }
    }

    pub(super) fn reset(&mut self, path: &Path) {
        self.local.remove(path);
        if let Some(row) = self.before_local.remove(path) {
            self.set_row(path, Some(row));
        }
    }

    pub(super) fn saved(&mut self, path: PathBuf, current: Rope) {
        self.saved.insert(path, current);
    }

    pub(super) fn keep(&mut self, path: &Path, expected: &Arc<str>, hunk: Option<u64>) -> bool {
        let Some(file) = self.files.get(path).filter(|file| {
            hunk.map_or_else(
                || Arc::ptr_eq(&file.current, expected),
                |id| file.hunks.iter().any(|hunk| hunk.id == id),
            )
        }) else {
            return false;
        };
        let ids = hunk.into_iter().collect();
        self.resolve_keep(path, file.after_keep(&ids), &ids);
        true
    }

    #[cfg(feature = "desktop")]
    pub(super) fn keep_band(&mut self, rows: &BandRows) -> bool {
        if rows.is_empty()
            || !rows.iter().all(|(path, (expected, ids))| {
                self.files
                    .get(path)
                    .is_some_and(|file| Arc::ptr_eq(file, expected))
                    && !ids.is_empty()
                    && expected
                        .hunks
                        .iter()
                        .filter(|hunk| ids.contains(&hunk.id))
                        .count()
                        == ids.len()
            })
        {
            return false;
        }
        for (path, (file, ids)) in rows {
            self.resolve_keep(path, file.after_keep(ids), ids);
        }
        true
    }

    fn resolve_keep(&mut self, path: &Path, change: Option<ChangedFile>, ids: &BTreeSet<u64>) {
        self.set(path, change);
        if let Some(row) = self.before_local.get(path)
            && (ids.is_empty() || row.hunks.iter().any(|hunk| ids.contains(&hunk.id)))
        {
            if let Some(row) = row.after_keep(ids) {
                self.before_local.insert(path.to_owned(), Arc::new(row));
            } else {
                self.before_local.remove(path);
            }
        }
    }

    #[cfg(feature = "desktop")]
    pub(super) fn keep_prior_band(&mut self, rows: &BandRows) {
        for (path, (_, ids)) in rows {
            if let Some(row) = self.files.get(path)
                && row.hunks.iter().any(|hunk| ids.contains(&hunk.id))
            {
                self.resolve_keep(path, row.after_keep(ids), ids);
            }
        }
    }

    fn set(&mut self, path: &Path, file: Option<ChangedFile>) {
        self.set_row(path, file.map(Arc::new));
    }

    fn set_row(&mut self, path: &Path, file: Option<Arc<ChangedFile>>) {
        if let Some(file) = file {
            self.files.insert(path.to_owned(), file);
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

    #[cfg(feature = "desktop")]
    #[::core::prelude::v1::test]
    fn band_keep_validates_all_paths_before_resolving_multiple_hunks() {
        let main = PathBuf::from("main.typ");
        let include = PathBuf::from("include.typ");
        let mut model = Model::default();
        model.start(
            disk(&[
                ("main.typ", "old A\nspacer\nold B\nspacer\nold C\n"),
                ("include.typ", "old"),
            ]),
            BTreeMap::new(),
        );
        model.observe(disk(&[
            ("main.typ", "new A\nspacer\nnew B\nspacer\nnew C\n"),
            ("include.typ", "new"),
        ]));
        let original = model.row_refs();
        let file = &original[&main];
        let [first, middle, last] = file.hunks.as_slice() else {
            panic!("expected three disjoint hunks");
        };
        let mut band = BandRows::from([
            (
                main.clone(),
                (file.clone(), BTreeSet::from([first.id, last.id])),
            ),
            (
                include.clone(),
                (original[&include].clone(), BTreeSet::from([u64::MAX])),
            ),
        ]);
        assert!(!model.keep_band(&band));
        assert!(model.rows_since(&original).is_empty());

        let other = &original[&include];
        band.insert(
            include.clone(),
            (
                Arc::new(other.as_ref().clone()),
                BTreeSet::from([other.hunks[0].id]),
            ),
        );
        assert!(!model.keep_band(&band));
        assert!(model.rows_since(&original).is_empty());

        band.insert(
            include.clone(),
            (other.clone(), BTreeSet::from([other.hunks[0].id])),
        );
        assert!(model.keep_band(&band));
        assert_eq!(model.rows_since(&original).len(), 2);
        assert!(!model.files.contains_key(&include));
        assert_eq!(
            model.files[&main].hunks.as_slice(),
            std::slice::from_ref(middle)
        );
        assert_eq!(
            model.files[&main].baseline.as_deref(),
            Some("new A\nspacer\nold B\nspacer\nnew C\n")
        );
    }

    #[::core::prelude::v1::test]
    fn restoring_the_baseline_retires_all_hunks_before_and_after_save() {
        let path = Path::new("main.typ");
        let original = "Intro\n旧 text\nMiddle\nRemove me\nEnd\n";
        let edited = "Intro\nNew text\nMiddle\nEnd\n";
        let mut model = Model::default();
        model.start(disk(&[("main.typ", original)]), BTreeMap::new());
        model.observe(disk(&[("main.typ", edited)]));
        assert_eq!(model.files[path].hunks.len(), 2);

        model.local(path, Rope::from(original));
        assert!(model.row_refs().is_empty());
        assert!(model.before_local.contains_key(path));

        model.saved(path.to_owned(), Rope::from(original));
        model.observe(disk(&[("main.typ", original)]));
        assert!(model.row_refs().is_empty());
        assert!(!model.has_row(path));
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
        assert!(created.hunks.is_empty());
        assert_eq!((created.added, created.removed), (0, 0));
        assert_eq!(gone.hunks[0].current_utf8, 0..0);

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

    #[::core::prelude::v1::test]
    fn reset_restores_disk_coordinates_on_equal_disk_and_preserves_other_overlays() {
        let main = Path::new("main.typ");
        let other = Path::new("other.typ");
        let mut model = Model::default();
        model.start(
            disk(&[("main.typ", "intro\nold\n"), ("other.typ", "before\n")]),
            BTreeMap::new(),
        );
        let edited = disk(&[("main.typ", "intro\nnew\n"), ("other.typ", "after\n")]);
        model.observe(edited.clone());
        let disk_row = model.files[main].clone();
        model.local(main, Rope::from("discard me\nintro\nnew\n"));
        model.local(other, Rope::from("after\nkeep typing\n"));
        let other_row = model.files[other].clone();
        let published = model.row_refs();
        assert!(
            published[main]
                .baseline
                .as_deref()
                .is_some_and(|baseline| { baseline.contains("discard me") })
        );

        model.reset(main);
        model.observe(edited);
        assert!(Arc::ptr_eq(&model.files[main], &disk_row));
        assert!(Arc::ptr_eq(&model.files[other], &other_row));
        assert!(!model.local.contains_key(main));
        let delta = model.rows_since(&published);
        assert_eq!(delta.len(), 1);
        let row = delta[main].as_ref().expect("restored main row");
        assert_eq!(row.baseline.as_deref(), Some("intro\nold\n"));
        assert_eq!(row.current.as_ref(), "intro\nnew\n");
    }

    #[::core::prelude::v1::test]
    fn checkpoint_clears_orphaned_rows_and_preserves_genuine_dirty_overlays() {
        let omitted = Path::new("omitted.typ");
        let clean = Path::new("clean.typ");
        let dirty = Path::new("dirty.typ");
        let mut model = Model::default();
        model.start(
            disk(&[
                ("omitted.typ", "old\n"),
                ("clean.typ", "old\n"),
                ("dirty.typ", "old\n"),
            ]),
            BTreeMap::new(),
        );
        let next = disk(&[
            ("omitted.typ", "new\n"),
            ("clean.typ", "new\n"),
            ("dirty.typ", "new\n"),
        ]);
        model.observe(next.clone());
        let original = model.row_refs();
        for path in [omitted, clean, dirty] {
            model.local(path, Rope::from("local\nnew\n"));
        }
        let dirty_row = model.files[dirty].clone();
        assert_eq!(model.before_local.len(), 3);

        model.set_open(BTreeMap::from([
            (clean.to_owned(), Rope::from("new\n")),
            (dirty.to_owned(), Rope::from("local\nnew\n")),
        ]));
        model.observe(next);

        assert!(Arc::ptr_eq(&model.files[omitted], &original[omitted]));
        assert!(Arc::ptr_eq(&model.files[clean], &original[clean]));
        assert!(Arc::ptr_eq(&model.files[dirty], &dirty_row));
        assert_eq!(model.before_local.len(), 1);
        assert!(model.before_local.contains_key(dirty));
    }

    #[::core::prelude::v1::test]
    fn reload_rebases_new_typing_after_an_external_conflict() {
        let path = Path::new("main.typ");
        let mut model = Model::default();
        model.start(disk(&[("main.typ", "intro\nold\n")]), BTreeMap::new());
        model.observe(disk(&[("main.typ", "intro\nfirst AI\n")]));
        model.local(path, Rope::from("discard me\nintro\nfirst AI\n"));
        // File-state wake can observe the conflict before the explicit reload.
        let conflict = disk(&[("main.typ", "intro\nsecond AI\n")]);
        model.observe(conflict.clone());
        assert_eq!(model.files[path].baseline.as_deref(), Some("intro\nold\n"));

        model.reset(path);
        model.observe(conflict);
        model.local(path, Rope::from("new typing\nintro\nsecond AI\n"));
        assert_eq!(
            model.files[path].baseline.as_deref(),
            Some("new typing\nintro\nold\n")
        );
        assert_eq!(
            model.files[path].current.as_ref(),
            "new typing\nintro\nsecond AI\n"
        );
    }

    #[::core::prelude::v1::test]
    fn reset_preserves_kept_hunks_and_an_acknowledged_save() {
        let path = Path::new("main.typ");
        let mut model = Model::default();
        model.start(
            disk(&[("main.typ", "intro\nold A\nspacer\nold B\n")]),
            BTreeMap::new(),
        );
        model.observe(disk(&[("main.typ", "intro\nnew A\nspacer\nnew B\n")]));
        let saved = "saved header\nintro\nnew A\nspacer\nnew B\n";
        model.local(path, Rope::from(saved));
        let row = &model.files[path];
        let kept = row.hunks[0].id;
        let pending = row.hunks[1].id;
        let current = row.current.clone();
        assert!(model.keep(path, &current, Some(kept)));
        model.local(path, Rope::from(format!("discard me\n{saved}")));
        model.saved(path.to_owned(), Rope::from(saved));
        model.observe(disk(&[("main.typ", saved)]));
        model.reset(path);
        model.observe(disk(&[("main.typ", saved)]));
        let row = &model.files[path];
        assert_eq!(row.current.as_ref(), saved);
        assert_eq!(
            row.baseline.as_deref(),
            Some("saved header\nintro\nnew A\nspacer\nold B\n")
        );
        assert_eq!(
            row.hunks.iter().map(|hunk| hunk.id).collect::<Vec<_>>(),
            [pending]
        );

        model.local(path, Rope::from(format!("discard this too\n{saved}")));
        let current = model.files[path].current.clone();
        assert!(model.keep(path, &current, None));
        model.reset(path);
        model.observe(disk(&[("main.typ", saved)]));
        assert!(model.files.is_empty());
    }
}
