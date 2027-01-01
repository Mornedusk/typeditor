use super::*;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Weak,
};

mod actions;
mod checkpoint;
mod model;
mod reverse;
mod ui;

use checkpoint::{EditRecords, FrozenFiles, OpenText, Sources, Target, Targets};
use diff::AiRedlineUpdate;
pub(super) use model::ChangedFile;
use model::Model;

#[derive(Default)]
pub(super) struct AiChangeSet {
    pub(super) files: BTreeMap<PathBuf, ChangedFile>,
    pub(super) collapsed: bool,
    pub(super) turn: usize,
    pub(super) pending_jump: Option<PathBuf>,
    lease: Arc<()>,
    window: Option<AnyWindowHandle>,
    // While a worker owns the state, wakes collapse into one subsequent scan.
    state: Option<ScanState>,
    busy: bool,
    tracking: bool,
    rescan: bool,
    immediate: bool,
    resets: BTreeSet<PathBuf>,
    local: BTreeMap<PathBuf, Rope>,
    saving: BTreeMap<u64, (FileId, PathBuf, Rope)>,
    saved: BTreeMap<PathBuf, (u64, Rope)>,
    latest_save: Option<u64>,
    keeps: Vec<Keep>,
    #[cfg(feature = "desktop")]
    band_keep: Option<BandRows>,
    disk_reverts: usize,
    disk_lease: Arc<()>,
    reviewed_disk: BTreeMap<PathBuf, Option<project::DiskStamp>>,
    pending: VecDeque<Checkpoint>,
    targets: Targets,
    diffs: Vec<String>,
    diff_bytes: usize,
    edits: EditRecords,
    edits_deferred: bool,
    scanning_edits: (usize, u64),
    request: Option<Request>,
    discard: Option<Request>,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Request {
    serial: u64,
    turn: usize,
    generation: u64,
}

struct Checkpoint {
    request: Request,
    files: FrozenFiles,
    tabs: Vec<OpenText>,
    cursor: u64,
    since: std::time::SystemTime,
}

struct Keep {
    path: PathBuf,
    expected: Arc<str>,
    hunk: Option<u64>,
}

#[cfg(feature = "desktop")]
type BandRows = BTreeMap<PathBuf, (Arc<ChangedFile>, BTreeSet<u64>)>;

impl AiChangeSet {
    fn has_keeps(&self) -> bool {
        #[cfg(feature = "desktop")]
        if self.band_keep.is_some() {
            return true;
        }
        !self.keeps.is_empty()
    }

    fn enqueue_checkpoint(&mut self, checkpoint: Checkpoint) -> Option<Checkpoint> {
        let replaced = self
            .pending
            .pop_back_if(|old| !self.edits.contains(old.request));
        self.pending.push_back(checkpoint);
        replaced
    }

    fn next_checkpoint(&mut self) -> Option<Checkpoint> {
        self.pending.pop_front_if(|pending| {
            self.edits
                .first()
                .is_none_or(|request| pending.request.serial <= request.serial)
        })
    }
}

#[derive(Default)]
struct ScanState {
    model: Model,
    request: Option<Request>,
    sources: Option<Sources>,
    prior: Option<(Option<Request>, Model, Option<Sources>)>,
    published: model::Rows,
    // Disk changes awaiting publication when another wake superseded the scan.
    unpublished_typ: BTreeSet<PathBuf>,
}

struct ScanResult {
    state: ScanState,
    delta: BTreeMap<PathBuf, Option<ChangedFile>>,
    rows: model::Rows,
    observed_typ: BTreeSet<PathBuf>,
    redline: AiRedlineUpdate,
    saved: BTreeMap<PathBuf, (u64, Rope)>,
    disk: std::io::Result<()>,
    reviewed: BTreeMap<PathBuf, Option<project::DiskStamp>>,
    before_disk: Option<(Model, Sources)>,
    resets: BTreeSet<PathBuf>,
    kept: bool,
    rejected_band_keep: bool,
    edited: bool,
    edits: EditRecords,
}

impl ScanState {
    fn redline_update(
        &self,
        delta: &BTreeMap<PathBuf, Option<ChangedFile>>,
        before_disk: Option<&Model>,
        saved: &BTreeMap<PathBuf, (u64, Rope)>,
        reviewed: &BTreeMap<PathBuf, Option<project::DiskStamp>>,
    ) -> (BTreeSet<PathBuf>, AiRedlineUpdate) {
        let mut observed = BTreeSet::new();
        let mut update = AiRedlineUpdate::Refresh;
        for (path, row) in delta {
            let Some(row) = row.as_ref().filter(|_| project::is_typ(path)) else {
                continue;
            };
            if reviewed.get(path) == Some(&(!row.deleted).then_some(row.stamp)) {
                continue;
            }
            // The pre-scan model already includes local edits, Keep and tab resets.
            // An inline Revert can also save. Check the acknowledged bytes because
            // the agent may have written again before this scan reached the file.
            let written = before_disk.is_some_and(|before| {
                let disk = self.model.disk().get(path);
                if before.is_saving(path) {
                    return saved.get(path).is_some_and(|(_, rope)| {
                        !matches!(disk, Some(checkpoint::DiskText::Text(text))
                            if checkpoint::rope_matches(rope, text))
                    });
                }
                !before.has_row(path) || before.disk().get(path) != disk
            });
            if !written && !self.unpublished_typ.contains(path) {
                continue;
            }
            observed.insert(path.clone());
            // A disk write can match a projected editor buffer but change which
            // portions are pending review. Only a new revision clears dismissal.
            if self.published.get(path).is_none_or(|old| {
                old.deleted != row.deleted || old.stamp != row.stamp || old.baseline != row.baseline
            }) {
                update = AiRedlineUpdate::Edited;
            } else if update == AiRedlineUpdate::Refresh {
                update = AiRedlineUpdate::Observed;
            }
        }
        (observed, update)
    }

    fn discard(&mut self, request: Request) {
        if self.request == Some(request)
            && let Some((request, model, sources)) = self.prior.take()
        {
            self.request = request;
            self.model = model;
            self.sources = sources;
        }
    }
}

impl Workbench {
    pub(super) fn ai_checkpoint(&mut self, turn: usize, w: &mut Window, cx: &mut Cx) {
        let Some(project) = &self.session.project else {
            return;
        };
        let started = std::time::Instant::now();
        let since = std::time::SystemTime::now();
        let cursor = project.vfs.creation_cursor();
        let files = Box::new(project.vfs.tracked_text_files());
        let tabs = self
            .session
            .tabs
            .iter()
            .map(|tab| OpenText {
                path: tab.path.clone(),
                rope: tab.view.read(cx).snapshot(),
                stamp: tab.disk,
            })
            .collect::<Vec<_>>();
        tracing::trace!(
            elapsed_us = started.elapsed().as_micros(),
            tabs = tabs.len(),
            "froze AI review inputs"
        );

        let changes = &mut self.session.ai_changes;
        changes.serial += 1;
        let request = Request {
            serial: changes.serial,
            turn,
            generation: self.live.generation,
        };
        changes.request = Some(request);
        changes.disk_lease = Arc::new(());
        let replaced = changes.enqueue_checkpoint(Checkpoint {
            request,
            files,
            tabs,
            cursor,
            since,
        });
        retire(replaced, cx);
        changes.window = Some(w.window_handle());
        cx.defer_in(w, Self::run_ai_scan);
    }

    pub(super) fn ai_file_edited(
        &mut self,
        mut record: typeditor_ai::FileEditRecord,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let changes = &mut self.session.ai_changes;
        if self.session.project.is_some()
            && let Some(request) = changes
                .request
                .filter(|request| request.generation == self.live.generation)
        {
            changes
                .edits
                .push(request, &mut record, changes.scanning_edits);
            if !changes.edits.is_empty() && !changes.edits_deferred {
                // Drain this UI batch before sampling disk for successive patches.
                changes.edits_deferred = true;
                let lease = Arc::downgrade(&changes.lease);
                cx.defer_in(w, move |s, w, cx| {
                    if lease_matches(&lease, &s.session.ai_changes.lease) {
                        s.session.ai_changes.edits_deferred = false;
                        s.run_ai_scan(w, cx);
                    }
                });
            }
        }
        retire(record, cx);
    }

    pub(super) fn ai_tool_paths(
        &mut self,
        locations: &[typeditor_ai::ToolLocation],
        diff: Option<&str>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let changes = &mut self.session.ai_changes;
        if changes
            .request
            .is_some_and(|request| request.generation == self.live.generation)
            && let Some(project) = &self.session.project
        {
            checkpoint::collect_targets(project.root(), &mut changes.targets, locations, None);
            if let Some(diff) = diff
                && !diff.is_empty()
                && changes.diffs.len() < checkpoint::PATH_LIMIT
                && (changes.diff_bytes + diff.len()) as u64 <= checkpoint::FILE_TEXT_LIMIT
            {
                changes.diff_bytes += diff.len();
                changes.diffs.push(diff.to_owned());
            }
            changes.rescan = true;
            self.run_ai_scan(w, cx);
        }
    }

    pub(super) fn ai_discard_checkpoint(&mut self, turn: usize, cx: &mut Cx) {
        let changes = &mut self.session.ai_changes;
        let Some(request) = changes
            .request
            .filter(|request| request.turn == turn && request.generation == self.live.generation)
        else {
            return;
        };
        changes.request = None;
        changes.disk_lease = Arc::new(());
        if let Some(index) = changes
            .pending
            .iter()
            .position(|pending| pending.request == request)
        {
            retire(changes.pending.remove(index), cx);
        }
        retire(std::mem::take(&mut changes.targets), cx);
        retire(std::mem::take(&mut changes.diffs), cx);
        retire(changes.edits.remove(request), cx);
        changes.diff_bytes = 0;
        changes.discard = Some(request);
        changes.rescan = true;
        if let Some(window) = changes.window {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                if let Err(error) = window
                    .update(cx, |_, w, cx| view.update(cx, |s, cx| s.run_ai_scan(w, cx)))
                    .and_then(|result| result)
                {
                    tracing::debug!(%error, "AI checkpoint discarded after its window closed");
                }
            });
        }
    }

    pub(super) fn ai_tab_changed(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        let changes = &mut self.session.ai_changes;
        if changes.tracking || changes.request.is_some() {
            if let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id)
                && tab.dirty(cx)
            {
                changes
                    .local
                    .insert(tab.path.clone(), tab.view.read(cx).snapshot());
                if changes.files.contains_key(&tab.path) || changes.resets.contains(&tab.path) {
                    // The editor has already shifted untouched hunk leases
                    // through the edit. Keep them visible until the new projection.
                    self.run_ai_scan(w, cx);
                    return;
                }
            } else {
                self.ai_files_changed(w, cx);
            }
        }
        self.project_ai_tab(id, w, cx);
    }

    pub(super) fn ai_review_pending(&self) -> bool {
        let changes = &self.session.ai_changes;
        changes.busy
            || changes.disk_reverts != 0
            || changes.has_keeps()
            || changes.rescan
            || !changes.pending.is_empty()
            || changes.discard.is_some()
            || !changes.edits.is_empty()
            || !changes.resets.is_empty()
            || !changes.saving.is_empty()
    }

    pub(super) fn ai_tab_reset(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        self.ai_diff_reset(cx);
        let changes = &mut self.session.ai_changes;
        if (changes.tracking || changes.request.is_some() || changes.busy)
            && let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id)
        {
            if let Some(text) = changes.local.remove(&tab.path) {
                retire(text, cx);
            }
            changes.resets.insert(tab.path.clone());
            changes.immediate = true;
            self.run_ai_scan(w, cx);
        }
        self.project_ai_tab(id, w, cx);
    }

    pub(super) fn ai_tab_saving(&mut self, id: FileId, text: Rope) -> Option<u64> {
        let changes = &mut self.session.ai_changes;
        if !changes.tracking && changes.request.is_none() {
            return None;
        }
        let tab = self.session.tabs.iter().find(|tab| tab.id == id)?;
        changes.serial += 1;
        let token = changes.serial;
        changes.latest_save = Some(token);
        changes.saving.insert(token, (id, tab.path.clone(), text));
        Some(token)
    }

    pub(super) fn ai_tab_save_finished(
        &mut self,
        id: FileId,
        token: Option<u64>,
        saved: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(token) = token else { return };
        let changes = &mut self.session.ai_changes;
        if changes
            .saving
            .get(&token)
            .is_none_or(|(file, _, _)| *file != id)
        {
            return;
        }
        let Some((_, path, text)) = changes.saving.remove(&token) else {
            return;
        };
        if saved
            && changes
                .saved
                .get(&path)
                .is_none_or(|(newer, _)| *newer < token)
        {
            if let Some(old) = changes.saved.insert(path, (token, text)) {
                retire(old, cx);
            }
        } else {
            retire(text, cx);
        }
        changes.rescan = true;
        self.run_ai_scan(w, cx);
    }

    pub(super) fn ai_files_changed(&mut self, w: &mut Window, cx: &mut Cx) {
        let changes = &mut self.session.ai_changes;
        if changes.tracking || changes.request.is_some() {
            changes.rescan = true;
            self.run_ai_scan(w, cx);
        }
    }

    pub(super) fn keep_ai(
        &mut self,
        path: Option<&Path>,
        hunk: Option<u64>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let changes = &mut self.session.ai_changes;
        changes.keeps.extend(
            changes
                .files
                .iter()
                .filter(|(key, file)| {
                    path.is_none_or(|path| *key == path)
                        && hunk.is_none_or(|id| file.hunks.iter().any(|hunk| hunk.id == id))
                })
                .map(|(key, file)| Keep {
                    path: key.clone(),
                    expected: file.current.clone(),
                    hunk,
                }),
        );
        self.run_ai_scan(w, cx);
    }

    fn run_ai_scan(&mut self, w: &mut Window, cx: &mut Cx) {
        let changes = &mut self.session.ai_changes;
        if changes.busy
            || changes.disk_reverts != 0
            || changes.edits_deferred
            || !changes.saving.is_empty()
            || !(changes.rescan
                || !changes.pending.is_empty()
                || changes.discard.is_some()
                || !changes.edits.is_empty()
                || !changes.resets.is_empty()
                || !changes.local.is_empty()
                || changes.has_keeps())
        {
            return;
        }
        let Some(project) = &self.session.project else {
            return;
        };
        changes.busy = true;
        let pending = changes.next_checkpoint();
        let lease = Arc::downgrade(&changes.lease);
        let scan_lease = lease.clone();
        let epoch = project.wanted.project_epoch;
        let root = project.root().to_owned();
        let mut state = changes.state.take().unwrap_or_default();
        let rescan = std::mem::take(&mut changes.rescan);
        let resets = std::mem::take(&mut changes.resets);
        // Once the disk scan succeeds, the next pass can project any newer typing.
        let local = if resets.is_empty() {
            std::mem::take(&mut changes.local)
        } else {
            changes
                .local
                .extract_if(.., |path, _| !resets.contains(path))
                .collect::<BTreeMap<_, _>>()
        };
        let saved = std::mem::take(&mut changes.saved);
        let latest_save = changes.latest_save;
        let keeps = std::mem::take(&mut changes.keeps);
        #[cfg(feature = "desktop")]
        let band_keep = changes.band_keep.take();
        let reviewed = std::mem::take(&mut changes.reviewed_disk);
        let discard = changes.discard.take();
        let vfs = project.vfs.clone();
        let mut targets = std::mem::take(&mut changes.targets);
        let diffs = std::mem::take(&mut changes.diffs);
        changes.diff_bytes = 0;
        let edit_request = if let Some(pending) = &pending {
            Some(pending.request)
        } else if discard.is_some()
            && state.request == discard
            && let Some((previous, _, _)) = &state.prior
        {
            *previous
        } else {
            state.request
        };
        let edits = changes.edits.take_through(edit_request);
        changes.scanning_edits = edits.size();
        work(
            w,
            cx,
            move || {
                if let Some(request) = discard {
                    state.discard(request);
                }
                for (path, rope) in local {
                    match project::canonical_or_clean(&path) {
                        Ok(path) if checkpoint::in_workspace(&root, &path) => {
                            if let Some((_, prior, _)) = &mut state.prior {
                                prior.local(&path, rope.clone());
                            }
                            state.model.local(&path, rope);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::debug!(%error, ?path, "AI review could not resolve edited tab")
                        }
                    }
                }
                let mut kept = false;
                #[cfg(feature = "desktop")]
                let rejected_band_keep = band_keep.is_some_and(|rows| {
                    if state.model.keep_band(&rows) {
                        kept = true;
                        if let Some(sources) = &mut state.sources {
                            for path in rows.keys() {
                                sources.confirm(path);
                            }
                        }
                        if let Some((_, prior, _)) = &mut state.prior {
                            prior.keep_prior_band(&rows);
                        }
                        false
                    } else {
                        true
                    }
                });
                #[cfg(not(feature = "desktop"))]
                let rejected_band_keep = false;
                for keep in keeps {
                    if state.model.keep(&keep.path, &keep.expected, keep.hunk) {
                        kept = true;
                        if let Some(sources) = &mut state.sources {
                            sources.confirm(&keep.path);
                        }
                        if let Some((_, prior, _)) = &mut state.prior {
                            prior.keep(&keep.path, &keep.expected, keep.hunk);
                        }
                    }
                }
                for (path, (_, rope)) in &saved {
                    match project::canonical_or_clean(path) {
                        Ok(path) if checkpoint::in_workspace(&root, &path) => {
                            if let Some(sources) = &mut state.sources {
                                sources.confirm(&path);
                            }
                            if let Some((_, prior, _)) = &mut state.prior {
                                prior.saved(path.clone(), rope.clone());
                            }
                            state.model.saved(path, rope.clone());
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::debug!(%error, ?path, "AI review could not resolve saved tab")
                        }
                    }
                }
                if let Some(Checkpoint {
                    request,
                    files,
                    tabs,
                    cursor,
                    since,
                }) = pending
                {
                    let (mut sources, disk, open) =
                        Sources::freeze(&root, cursor, since, files, tabs);
                    if let Some(previous) = &state.sources {
                        sources.inherit_targets(previous);
                    }
                    state.prior = Some((state.request, state.model.clone(), state.sources.take()));
                    if state.request.is_some() {
                        state.model.freeze(disk, open);
                    } else {
                        state.model.start(disk, open);
                    }
                    state.request = Some(request);
                    state.sources = Some(sources);
                }
                let mut before_disk = None;
                let mut edited = false;
                let disk = (|| {
                    if (rescan || !resets.is_empty() || !edits.is_empty())
                        && let Some(sources) = &mut state.sources
                    {
                        for tab_path in &resets {
                            match project::canonical_or_clean(tab_path) {
                                Ok(path) if checkpoint::in_workspace(&root, &path) => {
                                    state.model.reset(&path);
                                    if let Some((_, prior, _)) = &mut state.prior {
                                        prior.reset(&path);
                                    }
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    tracing::debug!(%error, ?tab_path, "AI review could not resolve reset tab");
                                }
                            }
                        }
                        for diff in diffs {
                            checkpoint::collect_targets(&root, &mut targets, &[], Some(&diff));
                        }
                        sources.add_targets(&root, targets);
                        before_disk = Some((state.model.clone(), sources.clone()));
                        edited = sources.observe_edits(
                            &root,
                            &scan_lease,
                            &mut state.model,
                            &edits,
                            state.request,
                            &resets,
                        )?;
                        if rescan || !resets.is_empty() {
                            let (cursor, created) = vfs.created_paths_since(sources.cursor);
                            sources.add_targets(
                                &root,
                                created.into_iter().map(|path| (path, Target::Created)),
                            );
                            sources.observe(&root, &scan_lease, &mut state.model, &resets)?;
                            sources.cursor = cursor;
                        }
                    }
                    Ok::<(), std::io::Error>(())
                })();
                if disk.is_err()
                    && let Some((model, sources)) = before_disk.take()
                {
                    state.model = model;
                    state.sources = Some(sources);
                    edited = false;
                }
                let delta = state.model.rows_since(&state.published);
                let rows = state.model.row_refs();
                let (observed_typ, redline) = state.redline_update(
                    &delta,
                    before_disk.as_ref().map(|(model, _)| model),
                    &saved,
                    &reviewed,
                );
                ScanResult {
                    state,
                    delta,
                    rows,
                    observed_typ,
                    redline,
                    saved,
                    disk,
                    reviewed,
                    before_disk,
                    resets,
                    kept,
                    rejected_band_keep,
                    edited,
                    edits,
                }
            },
            move |s, scan, w, cx| {
                if !lease_matches(&lease, &s.session.ai_changes.lease)
                    || !s
                        .session
                        .project
                        .as_ref()
                        .is_some_and(|p| p.wanted.project_epoch == epoch)
                {
                    retire(scan, cx);
                    return;
                }
                let ScanResult {
                    mut state,
                    delta,
                    rows,
                    observed_typ,
                    redline,
                    mut saved,
                    disk,
                    reviewed,
                    before_disk,
                    resets,
                    kept,
                    rejected_band_keep,
                    edited,
                    edits,
                } = scan;
                let save_raced = s.session.ai_changes.latest_save != latest_save;
                match before_disk {
                    Some((model, sources)) if save_raced => {
                        retire(std::mem::replace(&mut state.model, model), cx);
                        retire(state.sources.replace(sources), cx);
                    }
                    prior => retire(prior, cx),
                }
                let reset_failed = !resets.is_empty() && disk.is_err();
                let edits_applied = edited && !save_raced;
                let changes = &mut s.session.ai_changes;
                if save_raced || disk.is_err() {
                    for (path, stamp) in reviewed {
                        changes.reviewed_disk.entry(path).or_insert(stamp);
                    }
                }
                if !saved.is_empty() && (save_raced || disk.is_err()) {
                    // The rollback retains the model's pending saves. Retry with
                    // their acknowledged text, giving any newer save precedence.
                    saved.append(&mut changes.saved);
                    changes.saved = std::mem::take(&mut saved);
                }
                if let Err(error) = disk {
                    tracing::warn!(%error, "AI review could not observe workspace paths");
                }
                changes.scanning_edits = (0, 0);
                if save_raced && changes.discard != edit_request {
                    changes.edits.prepend(edits);
                } else {
                    retire((edits, saved), cx);
                }
                changes.immediate |= kept || edits_applied;
                // A failed reset waits for another wake. A newer wake queued while
                // the worker ran can retry immediately without spinning on failure.
                let continue_scan = !reset_failed
                    || changes.rescan
                    || !changes.pending.is_empty()
                    || changes.discard.is_some()
                    || !changes.edits.is_empty()
                    || !changes.resets.is_empty();
                if reset_failed || save_raced {
                    changes.resets.extend(resets);
                }
                changes.busy = false;
                changes.tracking = state.request.is_some();
                if let Some(request) = state.request {
                    changes.turn = request.turn;
                }
                let publish = changes.local.is_empty()
                    && !changes.has_keeps()
                    && changes.resets.is_empty()
                    && changes.discard.is_none()
                    && changes.pending.is_empty()
                    && changes.edits.is_empty()
                    && !changes.rescan
                    && !save_raced;
                let updated = publish && !delta.is_empty();
                let immediate = publish && std::mem::take(&mut changes.immediate);
                let projected = if updated {
                    s.session
                        .tabs
                        .iter()
                        .filter(|tab| delta.contains_key(&tab.path))
                        .map(|tab| tab.id)
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                if publish {
                    retire(
                        (
                            std::mem::replace(&mut state.published, rows),
                            std::mem::take(&mut state.unpublished_typ),
                            observed_typ,
                        ),
                        cx,
                    );
                    for (path, file) in delta {
                        let old = if let Some(file) = file {
                            changes.files.insert(path, file)
                        } else {
                            changes.files.remove(&path)
                        };
                        if let Some(old) = old {
                            retire(old, cx);
                        }
                    }
                } else {
                    let stale = if save_raced {
                        observed_typ
                    } else {
                        std::mem::replace(&mut state.unpublished_typ, observed_typ)
                    };
                    retire((delta, rows, stale), cx);
                }
                changes.state = Some(state);
                if rejected_band_keep {
                    s.notify_error(K::FileChanged, "", cx);
                }
                if updated {
                    for id in projected {
                        s.project_ai_tab(id, w, cx);
                    }
                    s.notify_assistant(cx);
                    cx.notify();
                }
                if immediate || updated {
                    s.ai_diff_changed(immediate, redline, w, cx);
                }
                if continue_scan {
                    s.run_ai_scan(w, cx);
                }
                if !s.ai_review_pending() {
                    s.resume_ai_diff(w, cx);
                }
            },
        );
    }
}

fn lease_matches(lease: &Weak<()>, active: &Arc<()>) -> bool {
    Weak::ptr_eq(lease, &Arc::downgrade(active))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn queued_edit_keeps_its_checkpoint_when_a_later_turn_is_rejected() {
        let request = Request {
            serial: 1,
            turn: 0,
            generation: 0,
        };
        let newer = Request {
            serial: 2,
            turn: 1,
            generation: 0,
        };
        let checkpoint = |request| Checkpoint {
            request,
            files: Box::new(Vec::new),
            tabs: Vec::new(),
            cursor: 0,
            since: std::time::SystemTime::now(),
        };
        let record = |path: &str| typeditor_ai::FileEditRecord {
            path: path.to_owned(),
            old_text: Some("before".to_owned()),
            new_text: None,
            unified_diff: None,
            created: false,
        };
        let mut changes = AiChangeSet::default();
        assert!(changes.enqueue_checkpoint(checkpoint(request)).is_none());
        changes.edits.push(request, &mut record("one.typ"), (0, 0));
        changes.edits.push(request, &mut record("two.typ"), (0, 0));
        assert!(changes.enqueue_checkpoint(checkpoint(newer)).is_none());
        assert_eq!(
            changes.next_checkpoint().map(|pending| pending.request),
            Some(request)
        );
        let in_flight = changes.edits.take_through(Some(request));
        assert_eq!(in_flight.size().0, 2);
        changes
            .edits
            .push(newer, &mut record("rejected.typ"), in_flight.size());

        // A save race returns older evidence before the later checkpoint.
        changes.edits.prepend(in_flight);
        assert!(changes.next_checkpoint().is_none());
        assert_eq!(changes.edits.remove(newer).size().0, 1);
        assert_eq!(
            changes.pending.pop_back().map(|pending| pending.request),
            Some(newer)
        );
        assert_eq!(changes.edits.take_through(Some(request)).size().0, 2);
        assert!(changes.edits.is_empty());
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[::core::prelude::v1::test]
    fn checkpoint_returns_with_the_review_worker_pending() {
        let _lane = crate::shell::tests::WORKFLOW.lock();
        let (_temp, app, mut visual, shell) = crate::shell::tests::project_window("Hello");
        visual.update(|w, cx| {
            shell.update(cx, |shell, cx| {
                let start = std::time::Instant::now();
                shell.ai_checkpoint(0, w, cx);
                let elapsed = start.elapsed();
                assert!(shell.ai_review_pending());
                assert!(shell.session.ai_changes.request.is_some());
                eprintln!("AI checkpoint UI call for one open tab: {elapsed:?}");
            });
        });
        visual.run_until_parked();
        app.quit();
    }

    #[::core::prelude::v1::test]
    fn a_stale_project_or_reused_turn_cannot_discard_the_current_checkpoint() {
        let old = AiChangeSet::default();
        let lease = Arc::downgrade(&old.lease);
        let replacement = AiChangeSet::default();
        assert!(lease_matches(&lease, &old.lease));
        assert!(!lease_matches(&lease, &replacement.lease));
        drop(old);
        assert!(!lease_matches(&lease, &replacement.lease));

        let first = Request {
            serial: 1,
            turn: 0,
            generation: 0,
        };
        let second = Request {
            serial: 2,
            turn: 0,
            generation: 1,
        };
        let mut state = ScanState {
            request: Some(second),
            prior: Some((Some(first), Model::default(), None)),
            ..ScanState::default()
        };
        state.discard(first);
        assert_eq!(state.request, Some(second));
        state.discard(second);
        assert_eq!(state.request, Some(first));
    }
}
