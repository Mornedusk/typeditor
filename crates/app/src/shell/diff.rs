use super::*;

#[cfg(feature = "desktop")]
use std::{
    borrow::Cow,
    io::{self, Read},
    sync::atomic::{AtomicBool, Ordering},
};
#[cfg(feature = "desktop")]
use typeditor_core::{
    diff::{DiffStats, redline},
    vfs::OverlayWorld,
};
#[cfg(feature = "desktop")]
use typeditor_preview::DiffOverlayBanner;
#[cfg(feature = "desktop")]
use typst_syntax::Source;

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
type DiffResult = Result<(Arc<PreviewSnapshot>, DiffStats), String>;

impl Diff {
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
    fn ai_active(&self) -> bool {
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
            // The old overlay is also the marked-up PDF export source.
            if let Some(canvas) = &self.session.canvas {
                canvas.update(cx, |v, cx| v.exit_overlay(cx));
            }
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
        if let Some(canvas) = &self.session.canvas
            && canvas.read(cx).is_overlay_active()
        {
            canvas.update(cx, |v, cx| v.exit_overlay(cx));
        }
        if self.overlay.notice == Some(K::DiffFailed) {
            self.overlay.notice = None;
        }
        cx.notify();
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
        let (input, revision) = match &active.kind {
            ComparisonKind::Manual { id, baseline, .. } => {
                let id = *id;
                let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id) else {
                    diff.running = None;
                    self.exit_diff(cx);
                    return;
                };
                let baseline = match baseline {
                    Baseline::Frozen(text) => text.clone(),
                    Baseline::Disk(path) => {
                        let path = path.clone();
                        work(
                            w,
                            cx,
                            move || {
                                (!cancelled.load(Ordering::Relaxed)).then(|| read_baseline(&path))
                            },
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
                };
                let view = tab.view.read(cx);
                (
                    DiffInput::Manual {
                        id,
                        baseline,
                        current: view.snapshot(),
                    },
                    Some((id, view.revision())),
                )
            }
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
                        current: file.current.clone(),
                    })
                    .collect();
                if sources.is_empty() {
                    diff.running = None;
                    self.clear_diff(cx);
                    return;
                }
                (DiffInput::Ai(sources), None)
            }
        };
        let vfs = p.vfs.clone();
        let starting_build = vfs.build_id();
        let compiler = p.compiler.clone();
        work(
            w,
            cx,
            move || compile_diff(input, &vfs, &compiler, generation, &cancelled),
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
                    || revision.is_some_and(|(id, rev)| {
                        s.session
                            .tabs
                            .iter()
                            .find(|tab| tab.id == id)
                            .is_none_or(|tab| tab.view.read(cx).revision() != rev)
                    })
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
                    Ok((snapshot, stats)) => {
                        active.stats = Some(stats);
                        let banner = diff_banner(&s.tr, &active.kind, stats, false);
                        canvas.update(cx, |v, cx| v.enter_overlay(snapshot, banner, cx));
                        if s.overlay.notice == Some(K::DiffFailed) {
                            s.overlay.notice = None;
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        // An established comparison can recover on the next edit.
                        if active.stats.is_none() {
                            s.clear_diff(cx);
                        }
                        s.update_diff_banner(false, cx);
                        s.notify_error(K::DiffFailed, error, cx);
                    }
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
fn compile_diff(
    input: DiffInput,
    vfs: &Vfs,
    compiler: &Compiler,
    generation: u64,
    cancelled: &AtomicBool,
) -> Option<(BuildId, DiffResult)> {
    let cancelled = || cancelled.load(Ordering::Relaxed);
    if cancelled() {
        return None;
    }
    let base = vfs.freeze_latest();
    let build = base.build_id();
    let (sources, stats, detached_root) = match input {
        DiffInput::Manual {
            id,
            baseline,
            current,
        } => {
            let current = current.as_str().map_or_else(
                || Cow::Owned(current.chunks().collect::<String>()),
                Cow::Borrowed,
            );
            if cancelled() {
                return None;
            }
            let line = redline(&baseline, &current);
            (
                HashMap::from([(id, Source::new(id, line.typst_source))]),
                line.stats,
                id,
            )
        }
        DiffInput::Ai(files) => {
            let mut sources = HashMap::with_capacity(files.len());
            let mut stats = DiffStats::default();
            let mut detached_root = None;
            for file in files {
                if cancelled() {
                    return None;
                }
                let id = match vfs.file_id(&file.path) {
                    Ok(id) => id,
                    Err(error) => {
                        return Some((build, Err(format!("{}: {error}", file.path.display()))));
                    }
                };
                // The model supplies BTreeMap order, independent of the editor tab.
                detached_root.get_or_insert(id);
                if cancelled() {
                    return None;
                }
                let line = redline(file.baseline.as_deref().unwrap_or_default(), &file.current);
                stats.added_units += line.stats.added_units;
                stats.deleted_units += line.stats.deleted_units;
                stats.changed_blocks += line.stats.changed_blocks;
                sources.insert(id, Source::new(id, line.typst_source));
            }
            (sources, stats, detached_root?)
        }
    };
    if cancelled() {
        return None;
    }
    let world = Arc::new(OverlayWorld::new(base, sources.clone(), None));
    let mut result = compiler.compile_overlay(world.clone(), generation);
    if cancelled() {
        return None;
    }
    if let Ok(output) = &result {
        let read = output.snapshot.as_ref().map_or_else(
            || world.source_map(),
            |snapshot| snapshot.source_map.clone(),
        );
        if !sources.keys().any(|id| read.contains_key(id)) && !cancelled() {
            // A fresh frozen reader keeps the entrypoint attempt's read set
            // out of the detached snapshot. A build change rejects both.
            let base = vfs.freeze_latest();
            if base.build_id() == build {
                let world = OverlayWorld::new(base, sources, Some(detached_root));
                result = compiler.compile_overlay(Arc::new(world), generation);
            }
        }
    }
    if cancelled() {
        return None;
    }
    let result = result
        .map_err(|error| error.to_string())
        .and_then(|output| {
            let snapshot = output.snapshot.ok_or_else(|| {
                output
                    .diagnostics
                    .iter()
                    .find(|item| item.severity == Severity::Error)
                    .map_or_else(|| "No comparison pages".into(), |item| item.message.clone())
            })?;
            Ok((snapshot, stats))
        });
    Some((build, result))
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

    #[::core::prelude::v1::test]
    fn ai_redline_resolves_unopened_missing_sources_in_one_project_overlay() {
        let _lane = WORKFLOW.lock();
        let dir = Temp::new();
        let entry = r#"
#include "section/new.typ"
#include "section/deleted.typ"
"#;
        fs::write(dir.0.join("main.typ"), entry).expect("project entrypoint");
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
                },
                AiSource {
                    path: deleted.clone(),
                    baseline: Some("Removed passage.".into()),
                    current: "".into(),
                },
            ]),
            &vfs,
            &compiler,
            49,
            &AtomicBool::new(false),
        )
        .expect("comparison ran");
        let (snapshot, stats) = result.expect("both missing includes supplied by the overlay");
        assert_eq!(
            (snapshot.id, compiled, vfs.build_id()),
            (build, build, build)
        );
        assert_eq!(snapshot.sequence, 49);
        assert!(snapshot.source_map.contains_key(&vfs.main()));
        for path in [added, deleted] {
            let id = vfs.file_id(&path).expect("VFS identity for missing file");
            assert!(snapshot.source_map.contains_key(&id), "{path:?}");
            assert!(vfs.source(id).is_err(), "redline leaked into live sources");
            assert!(!path.exists(), "redline was written to disk");
        }
        assert_eq!(
            stats.added_units,
            redline("", "New passage.").stats.added_units
        );
        assert_eq!(
            stats.deleted_units,
            redline("Removed passage.", "").stats.deleted_units
        );
        assert_eq!(stats.changed_blocks, 2);
        assert!(compiler.latest().is_none());
    }

    #[::core::prelude::v1::test]
    fn ai_redline_retries_a_disconnected_file_with_its_own_relative_includes() {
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
        let input = || {
            DiffInput::Ai(vec![AiSource {
                path: detached.clone(),
                baseline: None,
                current: "Inserted text.\n\n#include \"support.typ\"".into(),
            }])
        };
        assert!(compile_diff(input(), &vfs, &compiler, 1, &AtomicBool::new(true)).is_none());
        let (_, result) = compile_diff(input(), &vfs, &compiler, 2, &AtomicBool::new(false))
            .expect("comparison ran");
        let (snapshot, stats) = result.expect("detached chapter compiles with relative include");
        assert!(stats.added_units > 0);
        for path in [&detached, &support] {
            let id = vfs.file_id(path).expect("section source identity");
            assert!(snapshot.source_map.contains_key(&id), "{path:?}");
        }
        assert!(!snapshot.source_map.contains_key(&vfs.main()));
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
