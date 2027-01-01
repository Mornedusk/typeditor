use super::*;
use std::{collections::BTreeMap, sync::Weak};

mod actions;
mod checkpoint;
mod model;
mod ui;

use checkpoint::OpenText;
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
    local: BTreeMap<PathBuf, Rope>,
    saving: BTreeMap<u64, (FileId, PathBuf, Rope)>,
    saved: BTreeMap<PathBuf, (u64, Rope)>,
    latest_save: Option<u64>,
    keeps: Vec<Keep>,
    pending: Option<Checkpoint>,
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
    done: async_channel::Sender<bool>,
}

struct Keep {
    path: PathBuf,
    expected: Arc<str>,
    hunk: Option<u64>,
}

#[derive(Default)]
struct ScanState {
    model: Model,
    request: Option<Request>,
    prior: Option<(Option<Request>, Model)>,
    published: model::Rows,
}

impl ScanState {
    fn discard(&mut self, request: Request) {
        if self.request == Some(request)
            && let Some((request, model)) = self.prior.take()
        {
            self.request = request;
            self.model = model;
        }
    }
}

impl Workbench {
    pub(super) fn ai_checkpoint(
        &mut self,
        turn: usize,
        w: &mut Window,
        cx: &mut Cx,
        done: impl FnOnce(&mut Self, bool, &mut Window, &mut Cx) + 'static,
    ) {
        if self.session.loading {
            done(self, false, w, cx);
            return;
        }
        if self.session.project.is_none() {
            done(self, true, w, cx);
            return;
        }
        let changes = &mut self.session.ai_changes;
        changes.serial += 1;
        let request = Request {
            serial: changes.serial,
            turn,
            generation: self.live.generation,
        };
        let (tx, rx) = async_channel::bounded(1);
        changes.request = Some(request);
        changes.pending = Some(Checkpoint { request, done: tx });
        changes.window = Some(w.window_handle());
        let lease = Arc::downgrade(&changes.lease);
        cx.spawn_in(w, async move |view, cx| {
            let succeeded = matches!(rx.recv().await, Ok(true));
            if let Err(error) = view.update_in(cx, |s, w, cx| {
                let valid = succeeded
                    && lease_matches(&lease, &s.session.ai_changes.lease)
                    && s.session.ai_changes.request == Some(request)
                    && s.live.generation == request.generation
                    && !s.session.loading;
                done(s, valid, w, cx);
            }) {
                tracing::debug!(%error, "AI checkpoint completed after its window closed");
            }
        })
        .detach();
        self.run_ai_scan(w, cx);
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
        changes.pending = None;
        changes.discard = Some(request);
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
                if changes.files.contains_key(&tab.path) {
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
            || changes.rescan
            || changes.pending.is_some()
            || changes.discard.is_some()
            || !changes.saving.is_empty()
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
            || !changes.saving.is_empty()
            || !(changes.rescan
                || changes.pending.is_some()
                || changes.discard.is_some()
                || !changes.local.is_empty()
                || !changes.keeps.is_empty())
        {
            return;
        }
        let Some(project) = &self.session.project else {
            return;
        };
        changes.busy = true;
        let pending = changes.pending.take();
        let versions = pending
            .as_ref()
            .map(|_| tab_versions(&self.session.tabs, cx));
        let tabs = if pending.is_some() {
            self.session
                .tabs
                .iter()
                .map(|tab| OpenText {
                    path: tab.path.clone(),
                    rope: tab.view.read(cx).snapshot(),
                    dirty: tab.dirty(cx),
                })
                .collect()
        } else {
            Vec::new()
        };
        let lease = Arc::downgrade(&changes.lease);
        let scan_lease = lease.clone();
        let epoch = project.wanted.project_epoch;
        let root = project.root().to_owned();
        let mut state = changes.state.take().unwrap_or_default();
        let rescan = std::mem::take(&mut changes.rescan);
        let local = std::mem::take(&mut changes.local);
        let saved = std::mem::take(&mut changes.saved);
        let latest_save = changes.latest_save;
        let keeps = std::mem::take(&mut changes.keeps);
        let discard = changes.discard.take();
        let checkpoint = pending.as_ref().map(|checkpoint| checkpoint.request);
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
                            state.model.local(&path, rope)
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::debug!(%error, ?path, "AI review could not resolve edited tab")
                        }
                    }
                }
                for (path, (_, rope)) in saved {
                    match project::canonical_or_clean(&path) {
                        Ok(path) if checkpoint::in_workspace(&root, &path) => {
                            state.model.saved(path, rope)
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::debug!(%error, ?path, "AI review could not resolve saved tab")
                        }
                    }
                }
                for keep in keeps {
                    state.model.keep(&keep.path, &keep.expected, keep.hunk);
                    if let Some((_, prior)) = &mut state.prior {
                        prior.keep(&keep.path, &keep.expected, keep.hunk);
                    }
                }
                let mut before_disk = None;
                let result = (|| {
                    if checkpoint.is_some() || (rescan && state.request.is_some()) {
                        let disk = checkpoint::snapshot(&root, &scan_lease, state.model.disk())?;
                        before_disk = Some(state.model.clone());
                        if let Some(request) = checkpoint {
                            let local = checkpoint::open_text(&root, tabs, &disk)?;
                            if state.request.is_some() {
                                state.model.observe(disk);
                                state.prior = Some((state.request, state.model.clone()));
                                state.model.set_open(local);
                            } else {
                                state.prior = Some((None, Model::default()));
                                state.model.start(disk, local);
                            }
                            state.request = Some(request);
                        } else {
                            state.model.observe(disk);
                        }
                    }
                    Ok::<(), std::io::Error>(())
                })();
                let delta = state.model.rows_since(&state.published);
                let rows = state.model.row_refs();
                (state, delta, rows, result, before_disk)
            },
            move |s, (mut state, delta, rows, result, before_disk), w, cx| {
                if !lease_matches(&lease, &s.session.ai_changes.lease)
                    || !s
                        .session
                        .project
                        .as_ref()
                        .is_some_and(|p| p.wanted.project_epoch == epoch)
                {
                    retire((state, delta, rows, before_disk), cx);
                    return;
                }
                let save_raced = s.session.ai_changes.latest_save != latest_save;
                let accepted = checkpoint.is_some_and(|request| {
                    result.is_ok()
                        && !save_raced
                        && s.session.ai_changes.request == Some(request)
                        && s.live.generation == request.generation
                        && !s.session.loading
                        && versions.as_ref().is_some_and(|old| {
                            old.iter().all(|(_, _, composing)| !composing)
                                && *old == tab_versions(&s.session.tabs, cx)
                        })
                });
                if let Some(request) = checkpoint.filter(|_| !accepted) {
                    state.discard(request);
                }
                match before_disk {
                    Some(prior) if save_raced => {
                        retire(std::mem::replace(&mut state.model, prior), cx)
                    }
                    prior => retire(prior, cx),
                }
                if let Err(error) = result {
                    if checkpoint.is_some() {
                        s.notify_error(K::AiCheckpointFailed, error, cx);
                    } else {
                        tracing::warn!(%error, "AI review could not scan workspace");
                    }
                }
                let changes = &mut s.session.ai_changes;
                changes.busy = false;
                changes.tracking = state.request.is_some();
                if let Some(request) = state.request {
                    changes.turn = request.turn;
                }
                let publish = changes.local.is_empty()
                    && changes.keeps.is_empty()
                    && changes.discard.is_none()
                    && !save_raced
                    && checkpoint.is_none_or(|_| accepted);
                let updated = publish && !delta.is_empty();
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
                    retire(std::mem::replace(&mut state.published, rows), cx);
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
                    retire((delta, rows), cx);
                    // Restore or publish the valid rows without requiring another
                    // external wake, even for a rejected checkpoint.
                    changes.rescan = true;
                }
                changes.state = Some(state);
                if updated {
                    for id in projected {
                        s.project_ai_tab(id, w, cx);
                    }
                    s.ai_diff_changed(w, cx);
                    s.notify_assistant(cx);
                    cx.notify();
                }
                if let Some(pending) = pending
                    && let Err(error) = pending.done.try_send(accepted)
                {
                    tracing::debug!(%error, "AI checkpoint requester closed");
                }
                s.run_ai_scan(w, cx);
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

fn tab_versions(tabs: &[Tab], cx: &App) -> Vec<(FileId, FileRev, bool)> {
    tabs.iter()
        .map(|tab| {
            let view = tab.view.read(cx);
            (tab.id, view.revision(), view.is_composing(cx))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
            prior: Some((Some(first), Model::default())),
            ..ScanState::default()
        };
        state.discard(first);
        assert_eq!(state.request, Some(second));
        state.discard(second);
        assert_eq!(state.request, Some(first));
    }
}
