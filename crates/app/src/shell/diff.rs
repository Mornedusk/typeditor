use super::*;

#[cfg(feature = "desktop")]
use std::{
    borrow::Cow,
    io::{self, Read},
    ops::Range,
    sync::{
        Weak,
        atomic::{AtomicBool, Ordering},
    },
};
#[cfg(feature = "desktop")]
use typeditor_core::{
    compiler::OverlayCompileOutput,
    diff::{
        DiffStats, FrameDiffPlan, RedlineDiff, SourceHunkRef, frame_diff, redline,
        redline_excerpt_fallback,
    },
    vfs::OverlayWorld,
};
#[cfg(feature = "desktop")]
use typeditor_preview::{DiffOverlayBanner, VisualDiffInput};
#[cfg(feature = "desktop")]
use typst::WorldExt;
#[cfg(feature = "desktop")]
use typst_syntax::{Source, Span};

#[derive(Default)]
pub(super) struct Diff {
    #[cfg(feature = "desktop")]
    comparison: Option<Comparison>,
    #[cfg(feature = "desktop")]
    generation: u64,
    #[cfg(feature = "desktop")]
    session_token: u64,
    #[cfg(feature = "desktop")]
    debounce: Option<Task<()>>,
    #[cfg(feature = "desktop")]
    running: Option<Arc<AtomicBool>>,
    #[cfg(feature = "desktop")]
    ai_deferred: bool,
    #[cfg(feature = "desktop")]
    dismissed_ai_redline: bool,
    #[cfg(feature = "desktop")]
    picker: Option<(u64, Task<()>)>,
    #[cfg(feature = "desktop")]
    requested_export: Option<ReadyDiff>,
    #[cfg(feature = "desktop")]
    displayed_export: Option<ReadyDiff>,
    #[cfg(feature = "desktop")]
    export_observer: Option<Subscription>,
    #[cfg(feature = "desktop")]
    export_release: Option<Subscription>,
    #[cfg(all(test, feature = "desktop"))]
    visual_input: Option<VisualDiffInput>,
}

#[derive(PartialEq, Eq)]
pub(super) enum AiRedlineUpdate {
    Refresh,
    Observed,
    Edited,
}

#[cfg(feature = "desktop")]
struct Comparison {
    kind: ComparisonKind,
    stats: Option<DiffStats>,
}

#[cfg(feature = "desktop")]
enum ComparisonKind {
    Manual {
        id: FileId,
        filename: String,
        baseline: Baseline,
    },
    Ai,
}

#[cfg(feature = "desktop")]
enum Baseline {
    Disk(PathBuf),
    Frozen(Arc<str>),
}

#[cfg(feature = "desktop")]
struct AiSource {
    path: PathBuf,
    baseline: Option<Arc<str>>,
    current: Arc<str>,
    hunks: Vec<HunkRange>,
}

#[cfg(feature = "desktop")]
struct HunkRange {
    id: u64,
    current: Range<usize>,
    removed_bytes: usize,
}

#[cfg(feature = "desktop")]
enum DiffInput {
    Manual {
        id: FileId,
        baseline: Arc<str>,
        current: Rope,
    },
    Ai(Vec<AiSource>),
}

#[cfg(feature = "desktop")]
struct CompiledDiff {
    before: Arc<PreviewSnapshot>,
    after: Arc<PreviewSnapshot>,
    plan: FrameDiffPlan,
    export: DiffExportInput,
}

#[cfg(feature = "desktop")]
struct ReadyDiff {
    after: Weak<PreviewSnapshot>,
    revision: Option<(FileId, FileRev)>,
    input: Arc<DiffExportInput>,
}

#[cfg(feature = "desktop")]
impl ReadyDiff {
    fn matches(&self, after: &Arc<PreviewSnapshot>) -> bool {
        std::ptr::eq(self.after.as_ptr(), Arc::as_ptr(after))
    }
}

#[cfg(feature = "desktop")]
struct DiffExportInput {
    base: Arc<dyn FrozenWorld>,
    sources: HashMap<FileId, (Source, Source)>,
    root: Option<FileId>,
    sequence: u64,
}

impl Diff {
    #[cfg(all(test, feature = "desktop"))]
    pub(in crate::shell) fn visual_input(&self) -> Option<&VisualDiffInput> {
        self.visual_input.as_ref()
    }

    #[cfg(feature = "desktop")]
    fn drop_visual_input(&mut self, cx: &mut App) {
        self.export_observer = None;
        let requested = self.requested_export.take();
        let displayed = self.displayed_export.take();
        if requested.is_some() || displayed.is_some() {
            cx.background_spawn(async move { drop((requested, displayed)) })
                .detach();
        }
        #[cfg(test)]
        if let Some(input) = self.visual_input.take() {
            cx.background_spawn(async move { drop(input) }).detach();
        }
    }

    pub(super) fn active(&self) -> bool {
        #[cfg(feature = "desktop")]
        {
            self.comparison.is_some()
        }
        #[cfg(not(feature = "desktop"))]
        false
    }

    #[cfg(feature = "desktop")]
    fn cancel(&mut self, cx: &mut Cx) {
        self.generation += 1;
        self.drop_visual_input(cx);
        self.debounce = None;
        self.ai_deferred = false;
        if let Some(job) = &self.running {
            job.store(true, Ordering::Relaxed);
        }
        if let Some(comparison) = self.comparison.take() {
            retire(comparison, cx);
        }
    }

    #[cfg(feature = "desktop")]
    pub(super) fn close_canvas(&mut self, cx: &mut Cx) {
        self.cancel(cx);
        self.dismissed_ai_redline = false;
        self.session_token += 1;
        self.picker = None;
    }

    #[cfg(feature = "desktop")]
    pub(super) fn ai_active(&self) -> bool {
        matches!(
            self.comparison,
            Some(Comparison {
                kind: ComparisonKind::Ai,
                ..
            })
        )
    }

    #[cfg(feature = "desktop")]
    fn finish_job(&mut self, job: &Arc<AtomicBool>) -> bool {
        if self
            .running
            .as_ref()
            .is_some_and(|running| Arc::ptr_eq(running, job))
        {
            self.running = None;
            return true;
        }
        false
    }
}

impl Workbench {
    pub(super) fn diff_available(&self, key: K, cx: &App) -> bool {
        if key == K::ExitDiff {
            return self.session.diff.active();
        }
        #[cfg(feature = "desktop")]
        if key == K::PreviewRedline {
            return !self.session.loading
                && self.session.project.is_some()
                && self.session.canvas.is_some()
                && self.has_ai_diff_sources();
        }
        #[cfg(feature = "desktop")]
        if !self.session.loading
            && self.session.project.is_some()
            && self.session.canvas.is_some()
            && let Some(tab) = self.active().filter(|tab| project::is_typ(&tab.path))
        {
            return match key {
                K::CompareFile => self.session.diff.picker.is_none(),
                K::CompareSaved => tab.dirty(cx),
                _ => false,
            };
        }
        let _ = cx;
        false
    }

    pub(super) fn compare_file(&mut self, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        {
            let Some(tab) = self
                .active()
                .filter(|_| self.diff_available(K::CompareFile, cx))
            else {
                return;
            };
            let id = tab.id;
            let dir = tab.path.parent().map(Path::to_owned);
            let title = self.t(K::CompareFile);
            let nav = self.nav.nav_serial;
            let session_token = self.session.diff.session_token;
            let picker = cx.spawn_in(w, async move |this, cx| {
                let baseline = cx
                    .background_spawn(async move {
                        let mut dialog = rfd::FileDialog::new()
                            .set_title(title)
                            .add_filter("Typst", &["typ"]);
                        if let Some(dir) = dir {
                            dialog = dialog.set_directory(dir);
                        }
                        dialog.pick_file()
                    })
                    .await;
                if let Err(error) = this.update_in(cx, |s, w, cx| {
                    if s.session
                        .diff
                        .picker
                        .as_ref()
                        .is_none_or(|(token, _)| *token != session_token)
                    {
                        return;
                    }
                    s.session.diff.picker = None;
                    if s.session.diff.session_token == session_token
                        && s.nav.nav_serial == nav
                        && s.session.active == Some(TabId::Text(id))
                        && let Some(path) = baseline
                    {
                        s.start_diff(path, w, cx);
                    }
                    cx.notify();
                }) {
                    tracing::debug!(%error, "Comparison picker outlived its window");
                }
            });
            self.session.diff.picker = Some((session_token, picker));
            cx.notify();
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (w, cx);
    }

    pub(super) fn compare_saved(&mut self, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        if let Some(tab) = self
            .active()
            .filter(|_| self.diff_available(K::CompareSaved, cx))
        {
            self.start_diff(tab.path.clone(), w, cx);
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (w, cx);
    }

    pub(super) fn exit_diff(&mut self, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        {
            if self.session.diff.ai_active() {
                self.session.diff.dismissed_ai_redline = true;
            }
            self.session.diff.session_token += 1;
            self.clear_diff(cx);
        }
        #[cfg(not(feature = "desktop"))]
        let _ = cx;
    }

    pub(super) fn preview_ai_diff(&mut self, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        {
            if !self.diff_available(K::PreviewRedline, cx) {
                return;
            }
            self.session.diff.dismissed_ai_redline = false;
            if !self.preview_shown() {
                self.show_preview(w, cx);
            }
            if self.session.diff.ai_active() {
                self.ai_diff_changed(true, AiRedlineUpdate::Refresh, w, cx);
            } else {
                self.replace_diff(ComparisonKind::Ai, cx);
                self.run_diff(w, cx);
            }
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (w, cx);
    }

    pub(super) fn ai_diff_changed(
        &mut self,
        immediate: bool,
        update: AiRedlineUpdate,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        #[cfg(feature = "desktop")]
        {
            if !self.has_ai_diff_sources() {
                self.session.diff.dismissed_ai_redline = false;
                if self.session.diff.ai_active() {
                    self.clear_diff(cx);
                }
                return;
            }
            if update == AiRedlineUpdate::Edited {
                self.session.diff.dismissed_ai_redline = false;
            }
            let diff = &self.session.diff;
            if diff.ai_active() {
                if immediate || update == AiRedlineUpdate::Edited || diff.debounce.is_none() {
                    // A non-explicit refresh can use the timer armed by the edit.
                    self.invalidate_diff();
                    self.session.diff.debounce = None;
                    self.update_diff_banner(true, cx);
                    self.run_diff(w, cx);
                }
            } else if update != AiRedlineUpdate::Refresh
                && !diff.dismissed_ai_redline
                && diff.comparison.is_none()
                && diff.picker.is_none()
                && self.preview_shown()
            {
                self.preview_ai_diff(w, cx);
            }
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (immediate, update, w, cx);
    }

    pub(super) fn ai_diff_reset(&mut self, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        if let Some(Comparison {
            kind: ComparisonKind::Ai,
            stats,
        }) = &mut self.session.diff.comparison
        {
            *stats = None;
            self.invalidate_diff();
            self.session.diff.debounce = None;
            self.drop_diff_overlay(cx);
        }
        #[cfg(not(feature = "desktop"))]
        let _ = cx;
    }

    pub(super) fn resume_ai_diff(&mut self, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        if self.session.diff.ai_deferred {
            self.run_diff(w, cx);
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (w, cx);
    }
}

#[cfg(feature = "desktop")]
impl Workbench {
    fn has_ai_diff_sources(&self) -> bool {
        self.session
            .ai_changes
            .files
            .keys()
            .any(|path| project::is_typ(path))
    }

    fn clear_diff(&mut self, cx: &mut Cx) {
        self.session.diff.cancel(cx);
        self.drop_diff_overlay(cx);
        if self.overlay.notice == Some(K::DiffFailed) {
            self.overlay.notice = None;
        }
        cx.notify();
    }

    fn drop_diff_overlay(&mut self, cx: &mut Cx) {
        self.session.diff.drop_visual_input(cx);
        self.release_marked_export(cx);
        if let Some(canvas) = &self.session.canvas
            && canvas.read(cx).is_overlay_active()
        {
            canvas.update(cx, |v, cx| v.exit_overlay(cx));
        }
    }

    fn replace_diff(&mut self, kind: ComparisonKind, cx: &mut Cx) {
        self.session.diff.session_token += 1;
        self.clear_diff(cx);
        self.session.diff.comparison = Some(Comparison { kind, stats: None });
    }

    pub(super) fn start_diff(&mut self, baseline: PathBuf, w: &mut Window, cx: &mut Cx) {
        if self.session.loading || self.session.project.is_none() || self.session.canvas.is_none() {
            return;
        }
        let Some(id) = self
            .active()
            .filter(|tab| project::is_typ(&tab.path))
            .map(|tab| tab.id)
        else {
            return;
        };
        if !project::is_typ(&baseline) {
            self.notify_error(K::DiffFailed, "Comparison requires a Typst file", cx);
            return;
        }
        self.replace_diff(
            ComparisonKind::Manual {
                id,
                filename: name(&baseline),
                baseline: Baseline::Disk(baseline),
            },
            cx,
        );
        if !self.preview_shown() {
            self.show_preview(w, cx);
        }
        self.run_diff(w, cx);
    }

    pub(super) fn diff_overlay_exited(&mut self, cx: &mut Cx) {
        // A shell-driven exit can arrive after a replacement has started.
        if self
            .session
            .diff
            .comparison
            .as_ref()
            .is_some_and(|active| active.stats.is_some())
            && self
                .session
                .canvas
                .as_ref()
                .is_some_and(|canvas| !canvas.read(cx).is_overlay_active())
        {
            self.exit_diff(cx);
        }
    }

    pub(super) fn diff_tab_closed(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        if self
            .session
            .diff
            .comparison
            .as_ref()
            .is_some_and(|active| matches!(active.kind, ComparisonKind::Manual { id: target, .. } if target == id))
        {
            self.exit_diff(cx);
        } else {
            self.diff_external_changed(w, cx);
        }
    }

    pub(super) fn diff_external_changed(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.session.diff.ai_active() {
            self.ai_diff_changed(false, AiRedlineUpdate::Refresh, w, cx);
        } else {
            self.diff_changed(w, cx);
        }
    }

    pub(super) fn diff_changed(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.session.diff.active() {
            return;
        }
        self.invalidate_diff();
        let generation = self.session.diff.generation;
        self.update_diff_banner(true, cx);
        self.session.diff.debounce = Some(cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            if let Err(error) = this.update_in(cx, |s, w, cx| {
                if s.session.diff.generation == generation {
                    s.session.diff.debounce = None;
                    s.run_diff(w, cx);
                }
            }) {
                tracing::debug!(%error, "Comparison debounce outlived its window");
            }
        }));
    }

    fn invalidate_diff(&mut self) {
        self.cancel_diff_export_preparation();
        let diff = &mut self.session.diff;
        if !matches!(
            diff.comparison,
            Some(Comparison {
                kind: ComparisonKind::Manual {
                    baseline: Baseline::Disk(_),
                    ..
                },
                ..
            })
        ) && let Some(job) = &diff.running
        {
            job.store(true, Ordering::Relaxed);
        }
        diff.generation += 1;
    }

    fn run_diff(&mut self, w: &mut Window, cx: &mut Cx) {
        // Typst compiles synchronously on the worker. Edits and comparisons
        // within the project share this slot until the worker returns.
        if self.session.diff.running.is_some() || self.session.diff.debounce.is_some() {
            return;
        }
        if self.session.diff.ai_active() && self.ai_review_pending() {
            self.session.diff.ai_deferred = true;
            self.update_diff_banner(true, cx);
            return;
        }
        let diff = &mut self.session.diff;
        diff.ai_deferred = false;
        let (Some(active), Some(p)) = (&diff.comparison, &self.session.project) else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = cancelled.clone();
        diff.running = Some(job.clone());
        let generation = diff.generation;
        let session_token = diff.session_token;
        if let ComparisonKind::Manual {
            baseline: Baseline::Disk(path),
            ..
        } = &active.kind
        {
            let path = path.clone();
            work(
                w,
                cx,
                move || (!cancelled.load(Ordering::Relaxed)).then(|| read_baseline(&path)),
                move |s, result, w, cx| {
                    if !s.session.diff.finish_job(&job) {
                        retire(result, cx);
                        return;
                    }
                    if s.session.diff.session_token == session_token
                        && let Some(Comparison {
                            kind: ComparisonKind::Manual { baseline, .. },
                            ..
                        }) = &mut s.session.diff.comparison
                    {
                        match result {
                            Some(Ok(text)) => *baseline = Baseline::Frozen(text),
                            Some(Err(error)) => {
                                s.exit_diff(cx);
                                s.notify_error(K::DiffFailed, error, cx);
                                return;
                            }
                            None => {}
                        }
                    } else {
                        retire(result, cx);
                    }
                    s.run_diff(w, cx);
                },
            );
            return;
        }
        let Some((input, revision)) = self.diff_input(cx) else {
            self.session.diff.running = None;
            self.clear_diff(cx);
            return;
        };
        let vfs = p.vfs.clone();
        let starting_build = vfs.build_id();
        let compiler = p.compiler.clone();
        work(
            w,
            cx,
            move || {
                compile_diff(
                    input,
                    &vfs,
                    &compiler,
                    starting_build,
                    generation,
                    &cancelled,
                )
            },
            move |s, output, w, cx| {
                if !s.session.diff.finish_job(&job) {
                    retire(output, cx);
                    return;
                }
                let Some((build, result)) = output else {
                    s.run_diff(w, cx);
                    return;
                };
                if s.session.diff.generation != generation {
                    retire(result, cx);
                    s.run_diff(w, cx);
                    return;
                }
                if s.session.diff.ai_active() && s.ai_review_pending() {
                    retire(result, cx);
                    s.session.diff.ai_deferred = true;
                    s.update_diff_banner(true, cx);
                    return;
                }
                if build != starting_build
                    || !s.diff_revision_current(revision, cx)
                    || s.session
                        .project
                        .as_ref()
                        .is_none_or(|p| p.vfs.build_id() != build)
                {
                    retire(result, cx);
                    s.diff_external_changed(w, cx);
                    return;
                }
                let (Some(canvas), Some(active)) =
                    (&s.session.canvas, &mut s.session.diff.comparison)
                else {
                    retire(result, cx);
                    return;
                };
                match result {
                    Ok(compiled) => {
                        let stats = DiffStats {
                            added_units: compiled.plan.added_marks,
                            deleted_units: compiled.plan.deleted_marks,
                            changed_blocks: compiled.plan.change_count,
                        };
                        active.stats = Some(stats);
                        let input = VisualDiffInput {
                            before: compiled.before,
                            after: compiled.after,
                            plan: Arc::new(compiled.plan),
                            banner: diff_banner(&s.tr, &active.kind, stats, false),
                        };
                        let diff = &mut s.session.diff;
                        let previous = diff.requested_export.replace(ReadyDiff {
                            after: Arc::downgrade(&input.after),
                            revision,
                            input: Arc::new(compiled.export),
                        });
                        let displayed = canvas.read(cx).displayed_overlay_snapshot();
                        if let Some(previous) = previous {
                            if displayed
                                .as_ref()
                                .is_some_and(|after| previous.matches(after))
                            {
                                if let Some(stale) = diff.displayed_export.replace(previous) {
                                    retire(stale, cx);
                                }
                            } else {
                                retire(previous, cx);
                            }
                        }
                        if diff.displayed_export.is_some() {
                            diff.export_observer.get_or_insert_with(|| {
                                cx.observe(canvas, |s, canvas, cx| {
                                    let diff = &mut s.session.diff;
                                    let canvas = canvas.read(cx);
                                    let shown = canvas.displayed_overlay_snapshot();
                                    let still_shown = shown.as_ref().is_some_and(|after| {
                                        diff.displayed_export
                                            .as_ref()
                                            .is_some_and(|old| old.matches(after))
                                    });
                                    if !still_shown {
                                        diff.export_observer = None;
                                        if let Some(stale) = diff.displayed_export.take() {
                                            retire(stale, cx);
                                            if matches!(s.overlay.modal, Some(Modal::Export)) {
                                                cx.notify();
                                            }
                                        }
                                    } else if canvas.overlay_snapshot().as_ref().is_some_and(
                                        |queued| {
                                            shown
                                                .as_ref()
                                                .is_some_and(|after| Arc::ptr_eq(queued, after))
                                        },
                                    ) {
                                        // If layout failed, the old comparison is still shown.
                                        diff.export_observer = None;
                                    }
                                })
                            });
                        }
                        diff.export_release.get_or_insert_with(|| {
                            cx.on_release(|s, cx| {
                                if let Some(job) = &s.session.diff.running {
                                    job.store(true, Ordering::Relaxed);
                                }
                                s.session.diff.drop_visual_input(cx);
                            })
                        });
                        #[cfg(test)]
                        if let Some(old) = s.session.diff.visual_input.replace(input.clone()) {
                            retire(old, cx);
                        }
                        canvas.update(cx, |v, cx| v.enter_visual_diff(input, cx));
                        if s.overlay.notice == Some(K::DiffFailed) {
                            s.overlay.notice = None;
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        if active.stats.is_some() {
                            active.stats = None;
                            s.drop_diff_overlay(cx);
                        } else {
                            s.clear_diff(cx);
                        }
                        s.notify_error(K::DiffFailed, error, cx);
                    }
                }
            },
        );
    }

    fn diff_input(&self, cx: &App) -> Option<(DiffInput, Option<(FileId, FileRev)>)> {
        match &self.session.diff.comparison.as_ref()?.kind {
            ComparisonKind::Manual {
                id,
                baseline: Baseline::Frozen(baseline),
                ..
            } => {
                let view = self
                    .session
                    .tabs
                    .iter()
                    .find(|tab| tab.id == *id)?
                    .view
                    .read(cx);
                Some((
                    DiffInput::Manual {
                        id: *id,
                        baseline: baseline.clone(),
                        current: view.snapshot(),
                    },
                    Some((*id, view.revision())),
                ))
            }
            ComparisonKind::Manual {
                baseline: Baseline::Disk(_),
                ..
            } => None,
            ComparisonKind::Ai => {
                let sources: Vec<_> = self
                    .session
                    .ai_changes
                    .files
                    .iter()
                    .filter(|(path, _)| project::is_typ(path))
                    .map(|(path, file)| AiSource {
                        path: path.clone(),
                        baseline: file.baseline.clone(),
                        current: if file.deleted {
                            Arc::default()
                        } else {
                            file.current.clone()
                        },
                        hunks: file
                            .hunks
                            .iter()
                            .map(|hunk| HunkRange {
                                id: hunk.id,
                                current: hunk.current_utf8.clone(),
                                removed_bytes: hunk.baseline_removed.len(),
                            })
                            .collect(),
                    })
                    .collect();
                (!sources.is_empty()).then_some((DiffInput::Ai(sources), None))
            }
        }
    }

    fn diff_revision_current(&self, revision: Option<(FileId, FileRev)>, cx: &App) -> bool {
        revision.is_none_or(|(id, rev)| {
            self.session
                .tabs
                .iter()
                .find(|tab| tab.id == id)
                .is_some_and(|tab| tab.view.read(cx).revision() == rev)
        })
    }

    pub(super) fn available_diff_export(&self, cx: &App) -> Option<Arc<PreviewSnapshot>> {
        self.diff_export_target(cx).map(|(after, _)| after)
    }

    fn diff_export_target(
        &self,
        cx: &App,
    ) -> Option<(Arc<PreviewSnapshot>, &Arc<DiffExportInput>)> {
        let diff = &self.session.diff;
        let requested = diff.requested_export.as_ref()?;
        let project = self.session.project.as_ref().filter(|p| !p.missing)?;
        let build = project.vfs.build_id();
        // The current request must finish compiling before the installed
        // comparison can be exported during a layout handoff.
        if !diff.active()
            || requested.input.sequence != diff.generation
            || requested.input.base.build_id() != build
            || !self.diff_revision_current(requested.revision, cx)
            || (diff.ai_active() && self.ai_review_pending())
        {
            return None;
        }
        let canvas = self.session.canvas.as_ref()?.read(cx);
        let after = canvas.displayed_overlay_snapshot()?;
        if !canvas.visual_diff_active() || after.id.project_epoch != build.project_epoch {
            return None;
        }
        let ready = std::iter::once(requested)
            .chain(diff.displayed_export.as_ref())
            .find(|ready| ready.matches(&after))?;
        Some((after, &ready.input))
    }

    pub(super) fn export_diff_pdf(&mut self, w: &mut Window, cx: &mut Cx) {
        self.prepare_diff_export(false, w, cx);
    }

    pub(super) fn prepare_diff_export(&mut self, renew: bool, w: &mut Window, cx: &mut Cx) {
        if self.session.export.busy() {
            if !renew {
                self.show(Modal::Export, w, cx);
            }
            return;
        }
        let Some((after, input)) = self.diff_export_target(cx) else {
            self.notify_error(K::ReconfirmExport, "", cx);
            return;
        };
        let Some(project) = self.session.project.as_ref() else {
            return;
        };
        if !project.compiler.memory_status().allow_export() {
            self.notify_error(K::MemoryPressure, "", cx);
            return;
        }
        if self.session.diff.running.is_some() {
            return;
        }
        let input = input.clone();
        let compiler = project.compiler.clone();
        let job = Arc::new(AtomicBool::new(false));
        let cancelled = job.clone();
        self.session.diff.running = Some(job.clone());
        let serial = self.begin_diff_export(&after, job.clone(), renew, w, cx);
        work(
            w,
            cx,
            move || compile_marked(&input, &compiler, &cancelled),
            move |s, output, w, cx| {
                if s.session.diff.finish_job(&job) {
                    s.finish_diff_export(serial, output, w, cx);
                    let diff = &s.session.diff;
                    if diff
                        .requested_export
                        .as_ref()
                        .is_none_or(|ready| ready.input.sequence != diff.generation)
                    {
                        s.run_diff(w, cx);
                    }
                } else {
                    retire(output, cx);
                }
            },
        );
    }

    fn update_diff_banner(&self, compiling: bool, cx: &mut Cx) {
        if let (Some(canvas), Some(active)) = (&self.session.canvas, &self.session.diff.comparison)
            && let Some(stats) = active.stats
        {
            let banner = diff_banner(&self.tr, &active.kind, stats, compiling);
            canvas.update(cx, |v, cx| v.update_overlay_banner(banner, cx));
        }
    }
}

#[cfg(feature = "desktop")]
struct BoundSource<'a> {
    id: FileId,
    before: &'a str,
    after: Cow<'a, str>,
    file: Option<&'a AiSource>,
}

#[cfg(feature = "desktop")]
impl DiffInput {
    fn bind(&self, vfs: &Vfs, current: impl Fn() -> bool) -> Result<Vec<BoundSource<'_>>, String> {
        match self {
            Self::Manual {
                id,
                baseline,
                current,
            } => Ok(vec![BoundSource {
                id: *id,
                before: baseline,
                after: current
                    .as_str()
                    .map_or_else(|| Cow::Owned(current.chunks().collect()), Cow::Borrowed),
                file: None,
            }]),
            Self::Ai(files) => files
                .iter()
                .map(|file| {
                    if !current() {
                        return Err("Comparison superseded".into());
                    }
                    let id = vfs
                        .file_id(&file.path)
                        .map_err(|error| format!("{}: {error}", file.path.display()))?;
                    Ok(BoundSource {
                        id,
                        before: file.baseline.as_deref().unwrap_or_default(),
                        after: Cow::Borrowed(&file.current),
                        file: Some(file),
                    })
                })
                .collect(),
        }
    }
}

#[cfg(feature = "desktop")]
impl AiSource {
    fn append_hunks(&self, links: &mut Vec<SourceHunkRef>) -> Result<(), String> {
        let baseline = self.baseline.as_deref().unwrap_or_default();
        let (mut old_end, mut new_end) = (0usize, 0usize);
        for hunk in &self.hunks {
            let baseline_range = || {
                // Equal byte gaps separate the edits. Advance both cursors to
                // account for the cumulative insertion and deletion delta.
                let gap = hunk.current.start.checked_sub(new_end)?;
                let start = old_end.checked_add(gap)?;
                let end = start.checked_add(hunk.removed_bytes)?;
                baseline.get(start..end)?;
                self.current.get(hunk.current.clone())?;
                Some(start..end)
            };
            let baseline_utf8 = baseline_range().ok_or_else(|| {
                format!("Invalid review hunk {} in {}", hunk.id, self.path.display())
            })?;
            old_end = baseline_utf8.end;
            new_end = hunk.current.end;
            links.push(SourceHunkRef {
                path: self.path.clone(),
                hunk_id: hunk.id,
                baseline_utf8,
                current_utf8: hunk.current.clone(),
            });
        }
        Ok(())
    }
}

#[cfg(feature = "desktop")]
fn overlay_snapshot(
    output: OverlayCompileOutput,
    side: &str,
) -> Result<Arc<PreviewSnapshot>, String> {
    output.snapshot.ok_or_else(|| {
        let message = output
            .diagnostics
            .iter()
            .find(|item| item.severity == Severity::Error)
            .map_or("No comparison pages", |item| &item.message);
        format!("{side}: {message}")
    })
}

#[cfg(feature = "desktop")]
fn compile_diff(
    input: DiffInput,
    vfs: &Vfs,
    compiler: &Compiler,
    build: BuildId,
    generation: u64,
    cancelled: &AtomicBool,
) -> Option<(BuildId, Result<CompiledDiff, String>)> {
    let current = || !cancelled.load(Ordering::Relaxed) && vfs.build_id() == build;
    if !current() {
        return None;
    }
    let result = (|| {
        let sources = input.bind(vfs, current)?;
        let first = sources.first().ok_or("No comparison sources")?.id;
        let mut links = Vec::new();
        let mut pairs = HashMap::with_capacity(sources.len());
        for source in sources {
            if !current() {
                return Err("Comparison superseded".into());
            }
            if let Some(file) = source.file {
                file.append_hunks(&mut links)?;
            }
            let before = Source::new(source.id, source.before.to_owned());
            if !current() {
                return Err("Comparison superseded".into());
            }
            let after = Source::new(source.id, source.after.into_owned());
            pairs.insert(source.id, (before, after));
        }
        for root in [None, Some(first)] {
            let (before_base, after_base) = loop {
                if !current() {
                    return Err("Comparison superseded".into());
                }
                // Typst's date lookup uses whole-second offsets. Keep both
                // independent freezes within the same UTC second.
                let second = time::OffsetDateTime::now_utc().unix_timestamp();
                let before = vfs.freeze_latest();
                let after = vfs.freeze_latest();
                if !current() || before.build_id() != build || after.build_id() != build {
                    return Err("Comparison superseded".into());
                }
                if time::OffsetDateTime::now_utc().unix_timestamp() == second {
                    break (before, after);
                }
            };
            let before = pairs
                .iter()
                .map(|(&id, (old, _))| (id, old.clone()))
                .collect();
            let old = Arc::new(OverlayWorld::new(before_base, before, root));
            let old_output = compiler.compile_overlay(old.clone(), generation);
            if !current() {
                return Err("Comparison superseded".into());
            }
            let after = pairs
                .iter()
                .map(|(&id, (_, new))| (id, new.clone()))
                .collect();
            let new = Arc::new(OverlayWorld::new(after_base.clone(), after, root));
            let new_output = compiler.compile_overlay(new.clone(), generation);
            if !current() {
                return Err("Comparison superseded".into());
            }
            if root.is_none() && old_output.is_ok() && new_output.is_ok() {
                let old_reads = old.source_map();
                let new_reads = new.source_map();
                if !pairs
                    .keys()
                    .any(|id| old_reads.contains_key(id) || new_reads.contains_key(id))
                {
                    continue;
                }
            }
            let before = overlay_snapshot(
                old_output.map_err(|error| format!("Before: {error}"))?,
                "Before",
            )?;
            let after = overlay_snapshot(
                new_output.map_err(|error| format!("After: {error}"))?,
                "After",
            )?;
            let resolve = |world: &OverlayWorld, snapshot: &PreviewSnapshot, span: Span| {
                let path = snapshot.source_map.get(&span.id()?)?.path.clone();
                Some((path, world.range(span)?))
            };
            let plan = frame_diff(
                &before.doc,
                &after.doc,
                &links,
                &|span| resolve(&old, &before, span),
                &|span| resolve(&new, &after, span),
            );
            return Ok(CompiledDiff {
                before,
                after,
                plan,
                export: DiffExportInput {
                    // Keep the dependencies discovered by the After compile.
                    base: after_base,
                    sources: pairs,
                    root,
                    sequence: generation,
                },
            });
        }
        Err("No comparison pages".into())
    })();
    current().then_some((build, result))
}

#[cfg(feature = "desktop")]
fn compile_marked(
    input: &DiffExportInput,
    compiler: &Compiler,
    cancelled: &AtomicBool,
) -> Option<Result<Arc<PreviewSnapshot>, String>> {
    let current = || !cancelled.load(Ordering::Relaxed);
    if !current() {
        return None;
    }
    let result = (|| {
        let mut inline_error = None;
        for decorate in [
            redline,
            redline_excerpt_fallback as fn(&str, &str) -> RedlineDiff,
        ] {
            let mut marked = Vec::new();
            let mut overrides = HashMap::with_capacity(input.sources.len());
            for (&id, (before, after)) in &input.sources {
                if !current() {
                    return Err("Comparison superseded".into());
                }
                let result = decorate(before.text(), after.text());
                if result.typst_source != after.text() {
                    marked.push(id);
                }
                overrides.insert(id, Source::new(id, result.typst_source));
            }
            if marked.is_empty() {
                return Err("No marked changes in the PDF".into());
            }
            if !current() {
                return Err("Comparison superseded".into());
            }
            let world = OverlayWorld::new(input.base.clone(), overrides, input.root);
            let output = compiler
                .compile_overlay(Arc::new(world), input.sequence)
                .map_err(|error| format!("PDF: {error}"))?;
            match overlay_snapshot(output, "PDF") {
                Ok(compiled) if marked.iter().any(|id| compiled.source_map.contains_key(id)) => {
                    return Ok(compiled);
                }
                Ok(_) => return Err("No marked changes in the PDF entrypoint".into()),
                Err(error) => {
                    if let Some(first) = inline_error {
                        return Err(format!("{first}; {error}"));
                    }
                    inline_error = Some(error);
                }
            }
        }
        Err("No marked comparison pages".into())
    })();
    current().then_some(result)
}

#[cfg(feature = "desktop")]
fn diff_banner(
    tr: &I18nBundle,
    kind: &ComparisonKind,
    stats: DiffStats,
    compiling: bool,
) -> DiffOverlayBanner {
    DiffOverlayBanner {
        title: match kind {
            ComparisonKind::Manual { filename, .. } => {
                tr.text(K::DiffTitle).replace("{file}", filename).into()
            }
            ComparisonKind::Ai => tr.text(K::PreviewRedline).into(),
        },
        added_label: format!("+{}", stats.added_units).into(),
        deleted_label: format!("-{}", stats.deleted_units).into(),
        export_pdf_label: tr.text(K::DiffExportPdf).into(),
        exit_label: tr.text(K::ExitDiff).into(),
        compiling,
    }
}

#[cfg(feature = "desktop")]
fn read_baseline(path: &Path) -> io::Result<Arc<str>> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular file",
        ));
    }
    let mut text = String::new();
    file.take(media::TEXT_LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > media::TEXT_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Comparison file exceeds the editor size limit",
        ));
    }
    Ok(text.into())
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;
    use crate::shell::tests::{Temp, WORKFLOW};
    use std::fs;

    fn rendered_text(snapshot: &PreviewSnapshot) -> String {
        use typst::layout::{Frame, FrameItem};

        fn collect(frame: &Frame, text: &mut String) {
            for (_, item) in frame.items() {
                match item {
                    FrameItem::Text(run) => text.push_str(&run.text),
                    FrameItem::Group(group) => collect(&group.frame, text),
                    _ => {}
                }
            }
        }

        let mut text = String::new();
        for page in snapshot.doc.pages() {
            collect(&page.frame, &mut text);
        }
        text
    }

    #[::core::prelude::v1::test]
    fn ai_visual_diff_supplies_empty_sources_for_new_and_deleted_includes() {
        use typeditor_core::diff::PageBand;

        let _lane = WORKFLOW.lock();
        let dir = Temp::new();
        fs::write(
            dir.0.join("main.typ"),
            "Shared\n\n#include \"section/new.typ\"\n#include \"section/deleted.typ\"",
        )
        .expect("project entrypoint");
        let section = dir.0.join("section");
        fs::create_dir(&section).expect("chapter directory");
        let added = section.join("new.typ");
        let deleted = section.join("deleted.typ");
        let vfs = Arc::new(
            Vfs::with_system_fonts(ProjectConfig::new(&dir.0, "main.typ"), false)
                .expect("project VFS"),
        );
        let compiler = Compiler::new(vfs.clone()).expect("project compiler");
        let build = vfs.build_id();
        let (compiled, result) = compile_diff(
            DiffInput::Ai(vec![
                AiSource {
                    path: added.clone(),
                    baseline: None,
                    current: "New passage.".into(),
                    hunks: vec![HunkRange {
                        id: 11,
                        current: 0.."New passage.".len(),
                        removed_bytes: 0,
                    }],
                },
                AiSource {
                    path: deleted.clone(),
                    baseline: Some("Removed passage.".into()),
                    current: "".into(),
                    hunks: vec![HunkRange {
                        id: 42,
                        current: 0..0,
                        removed_bytes: "Removed passage.".len(),
                    }],
                },
            ]),
            &vfs,
            &compiler,
            build,
            49,
            &AtomicBool::new(false),
        )
        .expect("comparison ran");
        let result = result.unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            (result.before.id, result.after.id, compiled, vfs.build_id()),
            (build, build, build, build)
        );
        assert!(result.export.root.is_none());
        assert_eq!(result.before.sequence, 49);
        assert_eq!(result.after.sequence, 49);
        assert_eq!(rendered_text(&result.before), "SharedRemoved passage.");
        assert_eq!(rendered_text(&result.after), "SharedNew passage.");
        for path in [&added, &deleted] {
            let id = vfs.file_id(path).expect("VFS identity for missing file");
            for snapshot in [&result.before, &result.after] {
                assert!(snapshot.source_map.contains_key(&vfs.main()));
                assert!(snapshot.source_map.contains_key(&id), "{path:?}");
            }
            assert!(
                vfs.source(id).is_err(),
                "comparison leaked into live sources"
            );
            assert!(!path.exists(), "comparison was written to disk");
        }
        assert!(result.plan.added_marks > 0);
        assert!(result.plan.deleted_marks > 0);
        let mut links = result
            .plan
            .pages
            .iter()
            .flat_map(|page| &page.bands)
            .flat_map(|band| match band {
                PageBand::Change { hunks, .. } => hunks.as_slice(),
                PageBand::Untouched { .. } => &[],
            })
            .map(|hunk| (hunk.path.as_path(), hunk.hunk_id, hunk.line_hint_utf8))
            .collect::<Vec<_>>();
        links.sort_unstable();
        links.dedup();
        assert_eq!(
            links,
            vec![(deleted.as_path(), 42, 0), (added.as_path(), 11, 0)]
        );
        assert!(compiler.latest().is_none());
    }

    #[::core::prelude::v1::test]
    fn ai_visual_diff_retries_both_sides_at_the_same_detached_root() {
        let _lane = WORKFLOW.lock();
        let dir = Temp::new();
        fs::write(dir.0.join("main.typ"), "Unrelated document").expect("project entrypoint");
        let section = dir.0.join("section");
        fs::create_dir(&section).expect("chapter directory");
        let detached = section.join("detached.typ");
        let support = section.join("support.typ");
        fs::write(&support, "Sibling text").expect("nested relative dependency");
        let vfs = Arc::new(
            Vfs::with_system_fonts(ProjectConfig::new(&dir.0, "main.typ"), false)
                .expect("project VFS"),
        );
        let compiler = Compiler::new(vfs.clone()).expect("project compiler");
        let build = vfs.build_id();
        let input = |before: &str, after: &str| {
            DiffInput::Ai(vec![AiSource {
                path: detached.clone(),
                baseline: Some(before.into()),
                current: after.into(),
                hunks: Vec::new(),
            }])
        };
        assert!(
            compile_diff(
                input("", ""),
                &vfs,
                &compiler,
                build,
                1,
                &AtomicBool::new(true)
            )
            .is_none()
        );
        let stale = BuildId {
            r#gen: build.r#gen + 1,
            ..build
        };
        assert!(
            compile_diff(
                input("", ""),
                &vfs,
                &compiler,
                stale,
                1,
                &AtomicBool::new(false)
            )
            .is_none()
        );
        let (_, result) = compile_diff(
            input("Baseline.", "Inserted text.\n\n#include \"support.typ\""),
            &vfs,
            &compiler,
            build,
            2,
            &AtomicBool::new(false),
        )
        .expect("comparison ran");
        let result = result.unwrap_or_else(|error| panic!("{error}"));
        let detached = vfs.file_id(&detached).expect("detached source identity");
        let support = vfs.file_id(support).expect("support source identity");
        assert_eq!(result.export.root, Some(detached));
        for snapshot in [&result.before, &result.after] {
            assert_eq!(snapshot.id, build);
            assert!(snapshot.source_map.contains_key(&detached));
            assert!(!snapshot.source_map.contains_key(&vfs.main()));
        }
        assert!(!result.before.source_map.contains_key(&support));
        assert!(result.after.source_map.contains_key(&support));
        assert_eq!(rendered_text(&result.before), "Baseline.");
        assert_eq!(rendered_text(&result.after), "Inserted text.Sibling text");

        for (input, prefix) in [
            (input("#assert(false)", "Valid after."), "Before:"),
            (input("Valid before.", "#assert(false)"), "After:"),
        ] {
            let (_, result) =
                compile_diff(input, &vfs, &compiler, build, 3, &AtomicBool::new(false))
                    .expect("comparison ran");
            let error = result.err().expect("broken side rejected");
            assert!(error.starts_with(prefix), "{error}");
        }
    }

    #[::core::prelude::v1::test]
    fn hunk_mapping_uses_utf8_byte_deltas_and_rejects_invalid_ranges() {
        let mut file = AiSource {
            path: PathBuf::from("chapter.typ"),
            baseline: Some("旧é删除𐐀".into()),
            current: "🦀é𐐀新".into(),
            hunks: vec![
                HunkRange {
                    id: 1,
                    current: 0..4,
                    removed_bytes: 3,
                },
                HunkRange {
                    id: 2,
                    current: 6..6,
                    removed_bytes: 6,
                },
                HunkRange {
                    id: 3,
                    current: 10..13,
                    removed_bytes: 0,
                },
            ],
        };
        let mut links = Vec::new();
        file.append_hunks(&mut links)
            .expect("valid disjoint ranges");
        assert_eq!(
            links
                .iter()
                .map(|h| (h.hunk_id, h.baseline_utf8.clone(), h.current_utf8.clone()))
                .collect::<Vec<_>>(),
            vec![(1, 0..3, 0..4), (2, 5..11, 6..6), (3, 15..15, 10..13)]
        );
        for bad in [3..4, 7..10, 10..14, Range { start: 13, end: 12 }] {
            file.hunks[2].current = bad;
            assert!(file.append_hunks(&mut Vec::new()).is_err());
        }
    }

    #[cfg(debug_assertions)]
    #[::core::prelude::v1::test]
    fn passive_ai_refresh_preserves_manual_target_picker_and_busy_slot() {
        let _lane = WORKFLOW.lock();
        let (dir, app, mut visual, shell) = crate::shell::tests::project_window("Live paper");
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let job = Arc::new(AtomicBool::new(false));
                s.session.diff.running = Some(job.clone());
                s.start_diff(dir.0.join("main.typ"), w, cx);
                let generation = s.session.diff.generation;
                s.ai_diff_changed(true, AiRedlineUpdate::Refresh, w, cx);
                s.ai_diff_reset(cx);
                assert_eq!(s.session.diff.generation, generation);
                assert!(s.session.diff.active() && !s.session.diff.ai_active());

                let token = s.session.diff.session_token;
                let picker = cx.spawn_in(w, async |_, _| std::future::pending::<()>().await);
                s.session.diff.picker = Some((token, picker));
                s.session.diff.comparison = Some(Comparison {
                    kind: ComparisonKind::Ai,
                    stats: Some(DiffStats::default()),
                });
                s.ai_diff_changed(false, AiRedlineUpdate::Refresh, w, cx);
                assert!(!s.session.diff.active());
                assert_eq!(s.session.diff.session_token, token);
                assert_eq!(
                    s.session.diff.picker.as_ref().map(|(token, _)| *token),
                    Some(token)
                );

                s.close_canvas(w, cx);
                assert!(job.load(Ordering::Relaxed));
                assert!(s.session.diff.picker.is_none());
                assert!(!s.session.diff.finish_job(&Arc::new(AtomicBool::new(true))));
                assert!(s.session.diff.finish_job(&job));
            });
        });
        app.quit();
    }
}
