use super::*;
use std::{
    borrow::Cow,
    fs,
    io::{self, Read},
    path::Component,
    sync::Weak,
    time::SystemTime,
};
use typeditor_ai::FileEditRecord;
use typeditor_core::vfs::{IGNORED_TREE_DIRS, canonical_root};

pub(super) const FILE_TEXT_LIMIT: u64 = 4 << 20;
// Keep peer hints and retained missing targets within the same budget.
pub(super) const PATH_LIMIT: usize = 4096;
const PATH_BYTES_LIMIT: usize = 4096;

#[derive(Default)]
pub(super) struct EditRecords {
    records: VecDeque<Edit>,
    bytes: u64,
}

struct Edit {
    request: Request,
    path: String,
    before: BeforeEdit,
}

enum BeforeEdit {
    Text(String),
    Absent,
    Diff(String),
}

impl EditRecords {
    pub(super) fn push(
        &mut self,
        request: Request,
        record: &mut FileEditRecord,
        in_flight: (usize, u64),
    ) {
        let diff = if record.created {
            None
        } else {
            record.unified_diff.as_ref()
        };
        let payload = record.old_text.as_ref().or(diff);
        let len = payload.map_or(0, String::len) as u64;
        let cost = len + record.path.len() as u64 + size_of::<Edit>() as u64;
        if (payload.is_some() || record.created)
            && !record.path.is_empty()
            && record.path.len() <= PATH_BYTES_LIMIT
            && !record.path.contains('\0')
            && len <= FILE_TEXT_LIMIT
            && self.records.len() + in_flight.0 < PATH_LIMIT
            && self.bytes + in_flight.1 + cost <= media::TEXT_LIMIT
        {
            let before = if let Some(text) = record.old_text.take() {
                Some(BeforeEdit::Text(text))
            } else if record.created {
                Some(BeforeEdit::Absent)
            } else {
                record.unified_diff.take().map(BeforeEdit::Diff)
            };
            if let Some(before) = before {
                self.records.push_back(Edit {
                    request,
                    path: std::mem::take(&mut record.path),
                    before,
                });
                self.bytes += cost;
            }
        }
    }

    pub(super) fn size(&self) -> (usize, u64) {
        (self.records.len(), self.bytes)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub(super) fn prepend(&mut self, mut earlier: Self) {
        self.bytes += earlier.bytes;
        while let Some(edit) = earlier.records.pop_back() {
            self.records.push_front(edit);
        }
    }

    pub(super) fn contains(&self, request: Request) -> bool {
        self.records
            .binary_search_by_key(&request.serial, |edit| edit.request.serial)
            .is_ok()
    }

    pub(super) fn first(&self) -> Option<Request> {
        self.records.front().map(|edit| edit.request)
    }

    pub(super) fn take_through(&mut self, request: Option<Request>) -> Self {
        let end = request.map_or(self.records.len(), |request| {
            self.records
                .partition_point(|edit| edit.request.serial <= request.serial)
        });
        self.drain(..end)
    }

    pub(super) fn remove(&mut self, request: Request) -> Self {
        let start = self
            .records
            .partition_point(|edit| edit.request.serial < request.serial);
        let end = start
            + self
                .records
                .range(start..)
                .take_while(|edit| edit.request == request)
                .count();
        self.drain(start..end)
    }

    fn drain(&mut self, range: impl std::ops::RangeBounds<usize>) -> Self {
        let records = self.records.drain(range).collect::<VecDeque<_>>();
        let bytes = records.iter().map(Edit::size).sum();
        self.bytes -= bytes;
        Self { records, bytes }
    }
}

impl Edit {
    fn size(&self) -> u64 {
        let payload = match &self.before {
            BeforeEdit::Text(text) | BeforeEdit::Diff(text) => text.len(),
            BeforeEdit::Absent => 0,
        };
        (payload + self.path.len() + size_of::<Self>()) as u64
    }
}

pub(super) type FrozenFiles = Box<dyn FnOnce() -> Vec<(PathBuf, typst::foundations::Bytes)> + Send>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DiskText {
    Text(Arc<str>),
    Excluded,
}

pub(super) type Snapshot = BTreeMap<PathBuf, DiskText>;

pub(super) struct OpenText {
    pub(super) path: PathBuf,
    pub(super) rope: Rope,
    pub(super) stamp: project::DiskStamp,
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Reported,
    Added,
    Created,
    Missing,
}

pub(super) type Targets = BTreeMap<PathBuf, Target>;

#[derive(Clone, Copy)]
enum Origin {
    Inferred,
    Absent,
}

#[derive(Clone)]
pub(super) struct Sources {
    pub(super) cursor: u64,
    since: SystemTime,
    stamps: BTreeMap<PathBuf, project::DiskStamp>,
    targets: Targets,
    origins: BTreeMap<PathBuf, Origin>,
}

impl Sources {
    pub(super) fn freeze(
        root: &Path,
        cursor: u64,
        since: SystemTime,
        files: FrozenFiles,
        tabs: Vec<OpenText>,
    ) -> (Self, Snapshot, BTreeMap<PathBuf, Rope>) {
        let mut sources = Self {
            cursor,
            since,
            stamps: BTreeMap::new(),
            targets: BTreeMap::new(),
            origins: BTreeMap::new(),
        };
        let mut disk = Snapshot::new();
        let mut local = BTreeMap::new();
        let mut left = media::TEXT_LIMIT;
        // Tabs take precedence, including clean tabs whose contents have
        // diverged from disk and snapshots containing an active composition.
        for OpenText { path, rope, stamp } in tabs {
            if !eligible_path(root, &path) || disk.contains_key(&path) || path_size(&path) > left {
                continue;
            }
            left -= path_size(&path);
            let len = rope.len() as u64;
            let entry = if len <= FILE_TEXT_LIMIT {
                let text = rope.chunks().collect::<String>();
                bounded_text(&text, &mut left)
            } else {
                DiskText::Excluded
            };
            if matches!(entry, DiskText::Text(_)) {
                sources.stamps.insert(path.clone(), stamp);
                local.insert(path.clone(), rope);
            }
            disk.insert(path, entry);
        }
        for (path, bytes) in files() {
            if eligible_path(root, &path) && path_size(&path) <= left && !disk.contains_key(&path) {
                left -= path_size(&path);
                disk.insert(path, {
                    std::str::from_utf8(bytes.as_slice())
                        .map_or(DiskText::Excluded, |text| bounded_text(text, &mut left))
                });
            }
        }
        (sources, disk, local)
    }

    pub(super) fn inherit_targets(&mut self, previous: &Self) {
        self.targets.clone_from(&previous.targets);
        for evidence in self.targets.values_mut() {
            if matches!(evidence, Target::Missing) {
                *evidence = Target::Reported;
            }
        }
    }

    pub(super) fn confirm(&mut self, path: &Path) {
        self.origins.remove(path);
    }

    pub(super) fn observe_edits(
        &mut self,
        root: &Path,
        lease: &Weak<()>,
        model: &mut Model,
        edits: &EditRecords,
        request: Option<Request>,
        resets: &BTreeSet<PathBuf>,
    ) -> io::Result<bool> {
        if edits.is_empty() {
            return Ok(false);
        }
        check_root(root, lease)?;
        // Keep each path's evidence in delivery order, with one disk sample
        // even when several edits to that file arrived during a busy scan.
        let mut indices = BTreeMap::new();
        let mut grouped = Vec::<(PathBuf, Vec<&BeforeEdit>)>::new();
        for edit in edits
            .records
            .iter()
            .filter(|edit| Some(edit.request) == request)
        {
            let path = root.join(&edit.path);
            if !eligible_path(root, &path)
                || matches!(&edit.before, BeforeEdit::Text(text) if !looks_like_text(text.as_bytes()))
            {
                continue;
            }
            #[cfg(windows)]
            let key = windows_path_key(&path).unwrap_or_else(|| path.clone());
            #[cfg(not(windows))]
            let key = path.clone();
            let index = *indices.entry(key).or_insert(grouped.len());
            if index == grouped.len() {
                grouped.push((path, Vec::new()));
            }
            grouped[index].1.push(&edit.before);
        }

        let mut left = media::TEXT_LIMIT.saturating_sub(snapshot_size(model.disk()));
        let mut originals = media::TEXT_LIMIT.saturating_sub(model.review_baseline_size());
        let mut read_budget = media::TEXT_LIMIT;
        let mut reverse_budget = media::TEXT_LIMIT;
        let mut applied = false;
        #[cfg(windows)]
        let mut missing_keys = None;
        for (path, records) in grouped {
            check_lease(lease)?;
            let (path, current) = match read_text(root, &path, &mut read_budget) {
                Ok(ReadText::Text(text, _, real)) => (real, Some(text)),
                Ok(ReadText::Missing(path)) => {
                    #[cfg(windows)]
                    let path = missing_keys
                        .get_or_insert_with(|| {
                            model
                                .disk()
                                .keys()
                                .chain(model.deleted_paths())
                                .chain(model.newly_saved_paths())
                                .chain(self.origins.keys())
                                .filter_map(|path| Some((windows_path_key(path)?, path.clone())))
                                .collect::<BTreeMap<_, _>>()
                        })
                        .get(&windows_path_key(&path).unwrap_or_else(|| path.clone()))
                        .cloned()
                        .unwrap_or(path);
                    (path, None)
                }
                Ok(ReadText::Unavailable) | Err(_) => continue,
            };
            let old = model.disk().get(&path);
            if matches!(old, Some(DiskText::Excluded)) {
                continue;
            }
            let cost = path_size(&path);
            let available = left + old.map_or(0, |entry| cost + text_size(entry));
            let next_cost = current.as_ref().map_or(0, |text| cost + text.len() as u64);
            if next_cost > available {
                continue;
            }
            let origin = self.origins.get(&path);
            let known = model.is_saving(&path)
                || matches!(origin, Some(Origin::Absent))
                || (!matches!(origin, Some(Origin::Inferred))
                    && (old.is_some() || model.has_row(&path)));
            let baseline = if known {
                None
            } else {
                let Some(before) = edit_baseline(current.as_deref(), &records, &mut reverse_budget)
                else {
                    continue;
                };
                let previous_cost = cost + before.as_ref().map_or(0, |text| text.len() as u64);
                if previous_cost > originals {
                    continue;
                }
                originals -= previous_cost;
                Some(before.map(Arc::from))
            };
            let absent = current.is_none()
                && (matches!(baseline, Some(None)) || matches!(origin, Some(Origin::Absent)));
            let unchanged_open = self.stamps.get(&path).is_some_and(|stamp| {
                current
                    .as_deref()
                    .is_some_and(|text| *stamp == project::DiskStamp::new(text))
                    && !model.is_saving(&path)
            });
            if unchanged_open && !resets.contains(&path) {
                continue;
            }
            self.targets.remove(&path);
            if absent && (origin.is_some() || self.origins.len() < PATH_LIMIT) {
                self.origins.insert(path.clone(), Origin::Absent);
            } else {
                self.origins.remove(&path);
            }
            self.stamps.remove(&path);
            left = available - next_cost;
            applied |= model.observe_edit(path, current, baseline, unchanged_open);
        }
        check_lease(lease)?;
        Ok(applied)
    }

    pub(super) fn add_targets(
        &mut self,
        root: &Path,
        paths: impl IntoIterator<Item = (PathBuf, Target)>,
    ) {
        for (mut path, evidence) in paths {
            if !eligible_path(root, &path) {
                continue;
            }
            if let Ok(real) = canonical_root(&path) {
                if !same_path(&path, &real) || !eligible_path(root, &real) {
                    continue;
                }
                path = real;
            }
            if let Some(current) = self.targets.get_mut(&path) {
                if !matches!(current, Target::Missing)
                    && (matches!(evidence, Target::Created)
                        || matches!((*current, evidence), (Target::Reported, Target::Added)))
                {
                    *current = evidence;
                }
            } else if self.targets.len() < PATH_LIMIT {
                self.targets.insert(path, evidence);
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        root: &Path,
        lease: &Weak<()>,
        model: &mut super::Model,
        reset: &BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        check_root(root, lease)?;
        self.observe_with_budget(root, lease, model, reset, media::TEXT_LIMIT)
    }

    fn observe_with_budget(
        &mut self,
        root: &Path,
        lease: &Weak<()>,
        model: &mut super::Model,
        reset: &BTreeSet<PathBuf>,
        limit: u64,
    ) -> io::Result<()> {
        let mut disk = Snapshot::new();
        let mut left = limit.saturating_sub(snapshot_size(model.disk()));
        let mut seeds = Snapshot::new();
        #[cfg(windows)]
        let known_keys = model
            .disk()
            .keys()
            .chain(model.deleted_paths())
            .chain(model.newly_saved_paths())
            .filter_map(|path| windows_path_key(path))
            .collect::<BTreeSet<_>>();
        for path in model.disk().keys().chain(model.deleted_paths()).chain(
            model
                .newly_saved_paths()
                .filter(|path| !model.has_row(path)),
        ) {
            check_lease(lease)?;
            self.targets.remove(path);
            let cost = path_size(path);
            {
                let old = model.disk().get(path);
                left += old.map_or(0, text_size);
                if old.is_some() {
                    left += cost;
                }
                if cost > left {
                    continue;
                }
                left -= cost;
                match sample_text(root, path, left) {
                    Ok(ReadText::Text(text, _, _)) => {
                        let unchanged = self.stamps.get(path).is_some_and(|stamp| {
                            *stamp == project::DiskStamp::new(&text) && !model.is_saving(path)
                        });
                        let entry = if unchanged && !reset.contains(path) {
                            old.cloned().unwrap_or(DiskText::Excluded)
                        } else {
                            self.stamps.remove(path);
                            let entry = DiskText::Text(text);
                            if unchanged && !model.has_row(path) {
                                seeds.insert(path.clone(), entry.clone());
                            }
                            entry
                        };
                        retain_text(&mut disk, path, entry, &mut left);
                    }
                    Ok(ReadText::Missing(_)) => {
                        self.stamps.remove(path);
                        left += cost;
                    }
                    Ok(ReadText::Unavailable) | Err(_) => {
                        if let Some(old) = old {
                            retain_text(&mut disk, path, old.clone(), &mut left);
                        } else if model.is_saving(path) {
                            disk.insert(path.clone(), DiskText::Excluded);
                        } else {
                            left += cost;
                        }
                    }
                }
            }
        }
        self.targets.retain(|path, evidence| {
            #[cfg(windows)]
            if windows_path_key(path).is_some_and(|key| known_keys.contains(&key)) {
                return false;
            }
            if lease.strong_count() == 0 || path_size(path) > left {
                return true;
            }
            match sample_text(root, path, left - path_size(path)) {
                Ok(ReadText::Text(text, born, real)) => {
                    let origin = self.origins.get(&real);
                    if origin.is_none() && self.origins.len() == PATH_LIMIT {
                        return true;
                    }
                    let created = matches!(origin, Some(Origin::Absent))
                        || match evidence {
                            Target::Created => born.is_none_or(|time| time >= self.since),
                            Target::Added => born.is_some_and(|time| time >= self.since),
                            Target::Missing => true,
                            Target::Reported if born.is_some_and(|time| time >= self.since) => {
                                return true;
                            }
                            Target::Reported => false,
                        };
                    let entry = DiskText::Text(text);
                    if !disk.contains_key(&real) {
                        if matches!(origin, Some(Origin::Absent)) {
                            self.origins.remove(&real);
                        } else {
                            self.origins.insert(real.clone(), Origin::Inferred);
                        }
                        if !created {
                            seeds.insert(real.clone(), entry.clone());
                        }
                        left -= path_size(path);
                        retain_text(&mut disk, &real, entry, &mut left);
                    }
                    false
                }
                Ok(ReadText::Missing(_)) if matches!(evidence, Target::Created) => false,
                Ok(ReadText::Missing(_)) => {
                    *evidence = Target::Missing;
                    true
                }
                _ => true,
            }
        });
        check_lease(lease)?;
        model.seed(seeds);
        model.observe(disk);
        Ok(())
    }
}

pub(super) fn collect_targets(
    root: &Path,
    targets: &mut Targets,
    locations: &[typeditor_ai::ToolLocation],
    diff: Option<&str>,
) {
    let mut add = |raw: &str, evidence| {
        if targets.len() == PATH_LIMIT || raw.len() > PATH_BYTES_LIMIT || raw.contains('\0') {
            return;
        }
        let path = root.join(raw);
        if eligible_path(root, &path) {
            targets
                .entry(path)
                .and_modify(|old| {
                    if matches!(evidence, Target::Added) {
                        *old = evidence;
                    }
                })
                .or_insert(evidence);
        }
    };
    // Only paired file headers supply paths. Hunk payloads are never used as
    // either content or creation evidence.
    if let Some(diff) = diff.filter(|diff| diff.len() as u64 <= FILE_TEXT_LIMIT) {
        let mut old = None;
        let mut hunk = false;
        let mut git = false;
        for line in diff.lines() {
            if line.starts_with("diff --git ") {
                git = true;
                hunk = false;
                old = None;
            } else if line.starts_with("@@") {
                hunk = true;
            } else if !hunk {
                if let Some(previous) = line.strip_prefix("--- ") {
                    old = Some(previous.split('\t').next().unwrap_or_default());
                } else if let Some(next) = line.strip_prefix("+++ ")
                    && let Some(previous) = old.take()
                {
                    let next = next.split('\t').next().unwrap_or_default();
                    let (path, prefix) = if next == "/dev/null" {
                        (previous, "a/")
                    } else {
                        (next, "b/")
                    };
                    let path = if git || previous == "/dev/null" || previous.starts_with("a/") {
                        path.strip_prefix(prefix).unwrap_or(path)
                    } else {
                        path
                    };
                    let evidence = if previous == "/dev/null" {
                        Target::Added
                    } else {
                        Target::Reported
                    };
                    add(path, evidence);
                }
            }
        }
    }
    for location in locations.iter().take(PATH_LIMIT) {
        add(&location.path, Target::Reported);
    }
}

#[cfg(windows)]
fn windows_path_key(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    Some(if let Some(unc) = text.strip_prefix(r"UNC\") {
        PathBuf::from(format!(r"\\{}", unc.to_lowercase()))
    } else {
        PathBuf::from(text.to_lowercase())
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    #[cfg(windows)]
    if let (Some(left), Some(right)) = (windows_path_key(left), windows_path_key(right)) {
        return left == right;
    }
    false
}

pub(super) fn in_workspace(root: &Path, path: &Path) -> bool {
    if let Ok(relative) = path.strip_prefix(root) {
        return eligible_relative(relative);
    }
    #[cfg(windows)]
    if let (Some(root), Some(path)) = (windows_path_key(root), windows_path_key(path)) {
        return path.strip_prefix(root).is_ok_and(eligible_relative);
    }
    false
}

fn eligible_relative(relative: &Path) -> bool {
    !relative.as_os_str().is_empty()
        && relative.components().all(|part| {
            let Component::Normal(name) = part else {
                return false;
            };
            #[cfg(windows)]
            if let Some(name) = name.to_str() {
                let stem = name
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .trim_end()
                    .to_ascii_uppercase();
                if name.contains(':')
                    || name.ends_with(['.', ' '])
                    || matches!(
                        stem.as_str(),
                        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                    )
                    || (stem.starts_with("COM") || stem.starts_with("LPT"))
                        && matches!(
                            &stem[3..],
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                {
                    return false;
                }
            }
            !IGNORED_TREE_DIRS.iter().any(|ignored| {
                if cfg!(windows) {
                    name.eq_ignore_ascii_case(ignored)
                } else {
                    name == *ignored
                }
            })
        })
}

fn eligible_path(root: &Path, path: &Path) -> bool {
    path.as_os_str().len() <= PATH_BYTES_LIMIT
        && in_workspace(root, path)
        && !binary_extension(path)
        && !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_staging_file)
}

pub(super) fn path_size(path: &Path) -> u64 {
    (path.as_os_str().len() + size_of::<(PathBuf, DiskText)>()) as u64
}

fn bounded_text(text: &str, left: &mut u64) -> DiskText {
    let len = text.len() as u64;
    if len > (*left).min(FILE_TEXT_LIMIT) || !looks_like_text(text.as_bytes()) {
        return DiskText::Excluded;
    }
    *left -= len;
    DiskText::Text(Arc::from(text))
}

fn edit_baseline<'a>(
    current: Option<&'a str>,
    records: &[&'a BeforeEdit],
    budget: &mut u64,
) -> Option<Option<Cow<'a, str>>> {
    let checked =
        |text: &str| text.len() as u64 <= FILE_TEXT_LIMIT && looks_like_text(text.as_bytes());
    let exact = |record: &'a BeforeEdit| match record {
        BeforeEdit::Text(text) => checked(text).then_some(Some(Cow::Borrowed(text.as_str()))),
        BeforeEdit::Absent => Some(None),
        BeforeEdit::Diff(_) => None,
    };
    let pivot = records
        .iter()
        .position(|record| !matches!(record, BeforeEdit::Diff(_)));
    let (prefix, mut before) = if let Some(pivot) = pivot {
        (&records[..pivot], exact(records[pivot])?)
    } else {
        (records, current.map(Cow::Borrowed))
    };
    for record in prefix.iter().rev() {
        let BeforeEdit::Diff(diff) = record else {
            return None;
        };
        let cost = (diff.len() + before.as_ref().map_or(0, |text| text.len())) as u64;
        *budget = budget.checked_sub(cost)?;
        before = super::reverse::baseline(before.as_deref(), diff)?.map(Cow::Owned);
        if !before.as_deref().is_none_or(checked) {
            return None;
        }
    }
    Some(before)
}

fn text_size(entry: &DiskText) -> u64 {
    match entry {
        DiskText::Text(text) => text.len() as u64,
        DiskText::Excluded => 0,
    }
}

fn snapshot_size(disk: &Snapshot) -> u64 {
    disk.iter()
        .map(|(path, text)| path_size(path) + text_size(text))
        .sum()
}

pub(super) fn merge_baseline(
    disk: &mut Snapshot,
    incoming: Snapshot,
    replace: impl Fn(&Path) -> bool,
) {
    let mut left = media::TEXT_LIMIT.saturating_sub(snapshot_size(disk));
    for (path, next) in incoming {
        let old = disk.get(&path);
        let available = left + old.map_or(0, |text| path_size(&path) + text_size(text));
        let cost = path_size(&path) + text_size(&next);
        if cost <= available && (old.is_none() || replace(&path)) {
            left = available - cost;
            disk.insert(path, next);
        }
    }
}

fn retain_text(disk: &mut Snapshot, path: &Path, entry: DiskText, left: &mut u64) {
    *left -= text_size(&entry);
    disk.insert(path.to_owned(), entry);
}

enum ReadText {
    Text(Arc<str>, Option<SystemTime>, PathBuf),
    Missing(PathBuf),
    Unavailable,
}

fn sample_text(root: &Path, path: &Path, mut left: u64) -> io::Result<ReadText> {
    read_text(root, path, &mut left).inspect_err(|error| {
        tracing::debug!(%error, ?path, "could not read AI review path");
    })
}

fn read_text(root: &Path, path: &Path, left: &mut u64) -> io::Result<ReadText> {
    if !eligible_path(root, path) {
        return Ok(ReadText::Unavailable);
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(ReadText::Unavailable),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A removed parent is also a deletion. A renamed or redirected
            // ancestor must never turn a path into a review deletion.
            for parent in path
                .ancestors()
                .skip(1)
                .take_while(|parent| same_path(root, parent) || in_workspace(root, parent))
            {
                match canonical_root(parent) {
                    Ok(real)
                        if same_path(parent, &real) && fs::symlink_metadata(parent)?.is_dir() =>
                    {
                        let relative = path.strip_prefix(parent).map_err(io::Error::other)?;
                        return Ok(ReadText::Missing(real.join(relative)));
                    }
                    Ok(_) => return Ok(ReadText::Unavailable),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        match fs::symlink_metadata(parent) {
                            Ok(_) => return Ok(ReadText::Unavailable),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                            Err(error) => return Err(error),
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            return Ok(ReadText::Unavailable);
        }
        Err(error) => return Err(error),
    };
    let limit = FILE_TEXT_LIMIT.min(*left);
    if meta.len() > limit {
        return Ok(ReadText::Unavailable);
    }
    let real = canonical_root(path)?;
    if !same_path(path, &real) {
        return Ok(ReadText::Unavailable);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !super::actions::same_disk_file(&meta, &file.metadata()?)?
        || !same_path(path, &canonical_root(path)?)
    {
        return Ok(ReadText::Unavailable);
    }
    *left -= meta.len();
    let mut bytes = Vec::new();
    (&file).take(meta.len() + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len()
        || !super::actions::same_disk_file(&meta, &file.metadata()?)?
        || !super::actions::same_disk_file(&meta, &fs::symlink_metadata(path)?)?
        || !same_path(path, &canonical_root(path)?)
        || !looks_like_text(&bytes)
    {
        return Ok(ReadText::Unavailable);
    }
    Ok(match std::str::from_utf8(&bytes) {
        Ok(text) => {
            let born = match meta.created() {
                Ok(born) => Some(born),
                Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
                Err(error) => return Err(error),
            };
            ReadText::Text(Arc::from(text), born, real)
        }
        Err(_) => ReadText::Unavailable,
    })
}

fn looks_like_text(bytes: &[u8]) -> bool {
    const MAGIC: &[&[u8]] = &[
        b"%PDF-",
        b"PK\x03\x04",
        b"\x7fELF",
        b"SQLite format 3\0",
        b"RIFF",
    ];
    let prefix = &bytes[..bytes.len().min(8192)];
    !bytes.contains(&0)
        && !MAGIC.iter().any(|magic| prefix.starts_with(magic))
        && prefix
            .iter()
            .filter(|&&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0c))
            .count()
            * 10
            <= prefix.len()
}

fn check_lease(lease: &Weak<()>) -> io::Result<()> {
    if lease.strong_count() == 0 {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn check_root(root: &Path, lease: &Weak<()>) -> io::Result<()> {
    check_lease(lease)?;
    if !same_path(root, &canonical_root(root)?) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

fn is_staging_file(name: &str) -> bool {
    name.starts_with(".typeditor-ai-revert-") && name.ends_with(".tmp")
        // VFS saves use the default tempfile::NamedTempFile prefix and suffix.
        || name.strip_prefix(".tmp").is_some_and(|suffix| {
            suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn binary_extension(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        [
            "pdf", "png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "tif", "tiff", "avif",
            "heic", "mp4", "m4v", "mov", "avi", "mkv", "webm", "mp3", "wav", "flac", "ogg", "m4a",
            "zip", "gz", "bz2", "xz", "zst", "tar", "7z", "rar", "docx", "xlsx", "pptx", "exe",
            "dll", "pdb", "so", "dylib", "o", "obj", "a", "lib", "rlib", "wasm", "bin", "ttf",
            "otf", "woff", "woff2",
        ]
        .iter()
        .any(|name| ext.eq_ignore_ascii_case(name))
    })
}

pub(super) fn rope_matches(rope: &Rope, text: &str) -> bool {
    if rope.len() != text.len() {
        return false;
    }
    let mut offset = 0;
    rope.chunks().all(|chunk| {
        let start = offset;
        offset += chunk.len();
        text.as_bytes()[start..offset] == *chunk.as_bytes()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;

    const EDIT_REQUEST: Request = Request {
        serial: 1,
        turn: 0,
        generation: 0,
    };

    fn edit(path: &str, old: Option<&str>, diff: Option<&str>, created: bool) -> FileEditRecord {
        FileEditRecord {
            path: path.to_owned(),
            old_text: old.map(str::to_owned),
            new_text: None,
            unified_diff: diff.map(str::to_owned),
            created,
        }
    }

    #[::core::prelude::v1::test]
    fn protocol_corrects_generic_observations_and_retains_the_first_baseline() -> io::Result<()> {
        let tmp = Temp::new();
        let root = canonical_root(&tmp.0)?;
        let seeded = root.join("seeded.typ");
        let inferred = root.join("inferred.typ");
        let frozen = root.join("main.typ");
        let (mut sources, disk, open) = Sources::freeze(
            &root,
            0,
            SystemTime::now(),
            Box::new(Vec::new),
            vec![OpenText {
                path: frozen.clone(),
                rope: Rope::from("local baseline"),
                stamp: project::DiskStamp::new("old disk"),
            }],
        );
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        let resets = BTreeSet::new();
        fs::write(&seeded, "agent")?;
        fs::write(&inferred, "new from agent")?;
        fs::write(&frozen, "agent on disk")?;
        sources.since = SystemTime::UNIX_EPOCH;
        sources.add_targets(&root, [(inferred.clone(), Target::Created)]);
        sources.observe(&root, &lease, &mut model, &resets)?;
        assert!(model.row_refs()[&inferred].baseline.is_none());
        sources.since = SystemTime::now() + std::time::Duration::from_secs(1);
        sources.add_targets(&root, [(seeded.clone(), Target::Reported)]);
        sources.observe(&root, &lease, &mut model, &resets)?;
        assert!(!model.has_row(&seeded));

        let mut edits = EditRecords::default();
        for mut record in [
            edit("seeded.typ", Some(""), None, true),
            edit("seeded.typ", Some("intermediate"), None, false),
            edit("inferred.typ", Some("prior contents"), None, false),
            edit("main.typ", Some("peer baseline"), None, false),
        ] {
            edits.push(EDIT_REQUEST, &mut record, (0, 0));
        }
        assert!(sources.observe_edits(
            &root,
            &lease,
            &mut model,
            &edits,
            Some(EDIT_REQUEST),
            &resets
        )?);
        let rows = model.row_refs();
        assert_eq!(rows[&seeded].baseline.as_deref(), Some(""));
        assert_eq!(rows[&inferred].baseline.as_deref(), Some("prior contents"));
        assert_eq!(rows[&frozen].baseline.as_deref(), Some("local baseline"));
        fs::write(&seeded, "agent again")?;
        let mut edits = EditRecords::default();
        edits.push(
            EDIT_REQUEST,
            &mut edit("seeded.typ", Some("agent"), None, false),
            (0, 0),
        );
        assert!(sources.observe_edits(
            &root,
            &lease,
            &mut model,
            &edits,
            Some(EDIT_REQUEST),
            &resets
        )?);
        assert_eq!(model.row_refs()[&seeded].baseline.as_deref(), Some(""));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn protocol_reverses_ordered_patches_and_rejects_unavailable_paths() -> io::Result<()> {
        let tmp = Temp::new();
        let root = canonical_root(&tmp.0)?;
        fs::write(root.join("chain.typ"), "last\n")?;
        fs::write(root.join("binary.typ"), b"text\0bytes")?;
        fs::File::create(root.join("large.typ"))?.set_len(FILE_TEXT_LIMIT + 1)?;
        fs::create_dir(root.join("directory.typ"))?;
        #[cfg(unix)]
        let other = Temp::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&other.0, root.join("outside"))?;
            symlink(other.0.join("absent"), root.join("dangling"))?;
        }
        let (mut sources, disk, open) =
            Sources::freeze(&root, 0, SystemTime::now(), Box::new(Vec::new), Vec::new());
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        let mut edits = EditRecords::default();
        let chain = root.join("chain.typ");
        for mut record in [
            edit(
                "chain.typ",
                None,
                Some("@@ -1 +1 @@\n-first\n+middle\n"),
                false,
            ),
            edit(
                chain.to_str().expect("test path"),
                None,
                Some("@@ -1 +1 @@\n-middle\n+last\n"),
                false,
            ),
            edit(
                "deleted.typ",
                None,
                Some("--- a/deleted.typ\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n"),
                false,
            ),
            edit("binary.typ", Some("original"), None, false),
            edit("large.typ", Some("original"), None, false),
            edit("directory.typ", Some("original"), None, false),
            edit("outside/missing.typ", Some("original"), None, false),
            edit("dangling/missing.typ", Some("original"), None, false),
            edit("../escape.typ", Some("original"), None, false),
        ] {
            #[cfg(not(unix))]
            if record.path.starts_with("outside/") || record.path.starts_with("dangling/") {
                continue;
            }
            edits.push(EDIT_REQUEST, &mut record, (0, 0));
        }
        assert!(sources.observe_edits(
            &root,
            &lease,
            &mut model,
            &edits,
            Some(EDIT_REQUEST),
            &BTreeSet::new()
        )?);
        let rows = model.row_refs();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[&chain].baseline.as_deref(), Some("first\n"));
        let deleted = &rows[&root.join("deleted.typ")];
        assert!(deleted.deleted);
        assert_eq!(deleted.baseline.as_deref(), Some("gone\n"));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn frozen_tab_retains_local_text_until_disk_actually_changes() -> io::Result<()> {
        let root = Temp::new();
        let path = root.0.join("main.typ");
        let closed = root.0.join("chapter.typ");
        fs::write(&path, "old disk")?;
        fs::write(&closed, "agent wrote this before materialization")?;
        let files = {
            let closed = closed.clone();
            Box::new(move || vec![(closed, typst::foundations::Bytes::new(b"old chapter"))])
        };
        let (mut sources, disk, open) = Sources::freeze(
            &root.0,
            0,
            SystemTime::now(),
            files,
            vec![OpenText {
                path: path.clone(),
                rope: Rope::from("local draft"),
                stamp: project::DiskStamp::new("old disk"),
            }],
        );
        let DiskText::Text(frozen) = &disk[&path] else {
            panic!("frozen tab text missing");
        };
        let frozen = frozen.clone();
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert_eq!(
            model.row_refs()[&closed].baseline.as_deref(),
            Some("old chapter")
        );
        assert!(!model.has_row(&path));
        assert!(matches!(&model.disk()[&path], DiskText::Text(text) if Arc::ptr_eq(text, &frozen)));
        fs::write(&path, "agent disk")?;
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert_eq!(
            model.row_refs()[&path].baseline.as_deref(),
            Some("local draft")
        );
        drop(active);
        assert_eq!(
            sources
                .observe(&root.0, &lease, &mut model, &BTreeSet::new())
                .expect_err("expired review lease")
                .kind(),
            io::ErrorKind::Interrupted
        );
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn old_reported_files_are_seeded_and_native_creation_keeps_empty_identity() -> io::Result<()> {
        let root = Temp::new();
        let existing = root.0.join("existing.typ");
        let empty = root.0.join("empty.typ");
        let lookalike = root.0.join("empty2.typ");
        fs::write(&existing, "existing")?;
        fs::write(&lookalike, "untouched")?;
        let (since, evidence) = match fs::metadata(&existing)?.created() {
            Ok(birth) => (birth + std::time::Duration::from_secs(1), Target::Created),
            Err(_) => (SystemTime::now(), Target::Added),
        };
        let (mut sources, disk, open) =
            Sources::freeze(&root.0, 0, since, Box::new(Vec::new), Vec::new());
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        sources.add_targets(&root.0, [(existing.clone(), evidence)]);
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert!(!model.has_row(&existing));
        fs::write(&existing, "changed")?;
        fs::write(&empty, "")?;
        sources.since = SystemTime::UNIX_EPOCH;
        sources.add_targets(&root.0, [(empty.clone(), Target::Created)]);
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        let rows = model.row_refs();
        assert_eq!(rows[&existing].baseline.as_deref(), Some("existing"));
        assert!(rows[&empty].baseline.is_none() && rows[&empty].current.is_empty());
        assert!(!model.disk().contains_key(&lookalike));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn reported_absence_is_creation_evidence_for_this_turn_only() -> io::Result<()> {
        let root = Temp::new();
        let new = root.0.join("new.typ");
        let existing = root.0.join("existing.typ");
        let later = root.0.join("later.typ");
        fs::write(&existing, "initial")?;
        let since = SystemTime::now() + std::time::Duration::from_secs(1);
        let (mut sources, disk, open) =
            Sources::freeze(&root.0, 0, since, Box::new(Vec::new), Vec::new());
        let mut model = Model::default();
        model.start(disk, open);
        let active = Arc::new(());
        let lease = Arc::downgrade(&active);
        sources.add_targets(
            &root.0,
            [&new, &existing, &later].map(|path| (path.clone(), Target::Reported)),
        );
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        fs::write(&new, "appeared")?;
        fs::write(&existing, "modified")?;
        sources.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert!(model.row_refs()[&new].baseline.is_none());
        assert_eq!(
            model.row_refs()[&existing].baseline.as_deref(),
            Some("initial")
        );

        fs::write(&later, "exists before next turn")?;
        let since = fs::metadata(&later)?
            .created()
            .unwrap_or_else(|_| SystemTime::now())
            + std::time::Duration::from_secs(1);
        let (mut next, _, _) = Sources::freeze(&root.0, 0, since, Box::new(Vec::new), Vec::new());
        next.inherit_targets(&sources);
        next.observe(&root.0, &lease, &mut model, &BTreeSet::new())?;
        assert!(!model.has_row(&later));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn file_growth_reserves_space_for_an_unavailable_snapshot() -> io::Result<()> {
        let root = Temp::new();
        let growing = root.0.join("first.typ");
        let unavailable = root.0.join("second.typ");
        let held: Arc<str> = Arc::from("keep this");
        let disk = Snapshot::from([
            (growing.clone(), DiskText::Text(Arc::from("old"))),
            (unavailable.clone(), DiskText::Text(held.clone())),
        ]);
        let budget = snapshot_size(&disk) + 3;
        fs::write(&growing, "123456")?;
        fs::create_dir(&unavailable)?;
        let (mut sources, _, _) = Sources::freeze(
            &root.0,
            0,
            SystemTime::now(),
            Box::new(Vec::new),
            Vec::new(),
        );
        let mut model = Model::default();
        model.start(disk, BTreeMap::new());
        let active = Arc::new(());
        sources.observe_with_budget(
            &root.0,
            &Arc::downgrade(&active),
            &mut model,
            &BTreeSet::new(),
            budget,
        )?;
        assert_eq!(snapshot_size(model.disk()), budget);
        assert!(
            matches!(&model.disk()[&unavailable], DiskText::Text(text) if Arc::ptr_eq(text, &held))
        );
        assert_eq!(model.row_refs().len(), 1);
        assert_eq!(model.row_refs()[&growing].current.as_ref(), "123456");
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn peer_headers_only_supply_bounded_workspace_paths() {
        let root = Temp::new();
        let mut targets = Targets::new();
        let diff = "--- /dev/null\n+++ b/new.typ\n@@ -0,0 +1,2 @@\n--- unrelated.typ\n+++ fake.typ";
        let locations = [
            "../escape.typ",
            "target/build.typ",
            ".tmp123456",
            "asset.PDF",
            "docs/main.typ",
        ]
        .map(|path| typeditor_ai::ToolLocation {
            path: path.to_owned(),
            line: None,
        });
        collect_targets(&root.0, &mut targets, &locations, Some(diff));
        assert_eq!(targets.len(), 2);
        assert!(matches!(targets[&root.0.join("new.typ")], Target::Added));
        assert!(matches!(
            targets[&root.0.join("docs/main.typ")],
            Target::Reported
        ));
        #[cfg(windows)]
        {
            let verbatim = PathBuf::from(format!(r"\\?\{}", root.0.display()).to_uppercase());
            assert!(eligible_path(&root.0, &verbatim.join("MAIN.typ")));
            assert!(!eligible_path(&root.0, &root.0.join("main.typ:stream")));
            assert!(!eligible_path(&root.0, &root.0.join("COM1.typ")));
            assert!(!eligible_path(&root.0, Path::new(r"\\.\NUL")));
            assert!(!eligible_path(
                &root.0,
                &PathBuf::from(format!("{}-neighbor", root.0.display())).join("main.typ")
            ));
        }
        let many = (0..=PATH_LIMIT)
            .map(|i| typeditor_ai::ToolLocation {
                path: format!("file{i}.typ"),
                line: None,
            })
            .collect::<Vec<_>>();
        collect_targets(&root.0, &mut targets, &many, None);
        assert_eq!(targets.len(), PATH_LIMIT);
    }
}
