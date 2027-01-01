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
    picker: Option<(u64, Task<()>)>,
}

#[cfg(feature = "desktop")]
struct Comparison {
    id: FileId,
    filename: String,
    baseline: Baseline,
    stats: Option<DiffStats>,
}

#[cfg(feature = "desktop")]
enum Baseline {
    Disk(PathBuf),
    Frozen(Arc<str>),
}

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
        self.session_token += 1;
        self.debounce = None;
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
        self.picker = None;
        self.running = None;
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
        #[cfg(not(feature = "desktop"))]
        let _ = cx;
    }
}

#[cfg(feature = "desktop")]
impl Workbench {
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
        self.exit_diff(cx);
        self.session.diff.comparison = Some(Comparison {
            id,
            filename: name(&baseline),
            baseline: Baseline::Disk(baseline),
            stats: None,
        });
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
            .is_some_and(|active| active.id == id)
        {
            self.exit_diff(cx);
        } else {
            self.diff_changed(w, cx);
        }
    }

    pub(super) fn diff_changed(&mut self, w: &mut Window, cx: &mut Cx) {
        let diff = &mut self.session.diff;
        let Some(active) = &diff.comparison else {
            return;
        };
        if matches!(&active.baseline, Baseline::Frozen(_))
            && let Some(job) = &diff.running
        {
            job.store(true, Ordering::Relaxed);
        }
        diff.generation += 1;
        let generation = diff.generation;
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

    fn run_diff(&mut self, w: &mut Window, cx: &mut Cx) {
        let diff = &mut self.session.diff;
        // Typst compiles synchronously on the worker. Edits and comparisons
        // within the project share this slot until the worker returns.
        if diff.running.is_some() || diff.debounce.is_some() {
            return;
        }
        let (Some(active), Some(p)) = (&diff.comparison, &self.session.project) else {
            return;
        };
        let id = active.id;
        let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id) else {
            self.exit_diff(cx);
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = cancelled.clone();
        diff.running = Some(cancelled.clone());
        let generation = diff.generation;
        let session_token = diff.session_token;
        let baseline = match &active.baseline {
            Baseline::Frozen(text) => text.clone(),
            Baseline::Disk(path) => {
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
                            && let Some(active) = &mut s.session.diff.comparison
                        {
                            match result {
                                Some(Ok(text)) => active.baseline = Baseline::Frozen(text),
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
        let current = view.snapshot();
        let revision = view.revision();
        let vfs = p.vfs.clone();
        let compiler = p.compiler.clone();
        work(
            w,
            cx,
            move || {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                let base = vfs.freeze_latest();
                let build = base.build_id();
                let current = current.as_str().map_or_else(
                    || Cow::Owned(current.chunks().collect::<String>()),
                    Cow::Borrowed,
                );
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                let redline = redline(&baseline, &current);
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                let source = Source::new(id, redline.typst_source);
                let world = Arc::new(OverlayWorld::new(
                    base.clone(),
                    HashMap::from([(id, source.clone())]),
                    None,
                ));
                let mut result = compiler.compile_overlay(world.clone(), generation);
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                if let Ok(output) = &result {
                    let used = output.snapshot.as_ref().map_or_else(
                        || world.source_map().contains_key(&id),
                        |s| s.source_map.contains_key(&id),
                    );
                    if !used {
                        let detached =
                            OverlayWorld::new(base, HashMap::from([(id, source)]), Some(id));
                        if cancelled.load(Ordering::Relaxed) {
                            return None;
                        }
                        result = compiler.compile_overlay(Arc::new(detached), generation);
                    }
                }
                let result = result
                    .map_err(|error| error.to_string())
                    .and_then(|output| {
                        let snapshot = output.snapshot.ok_or_else(|| {
                            output
                                .diagnostics
                                .iter()
                                .find(|item| item.severity == Severity::Error)
                                .map_or_else(
                                    || "No comparison pages".into(),
                                    |item| item.message.clone(),
                                )
                        })?;
                        Ok((snapshot, redline.stats))
                    });
                Some((build, result))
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
                let Some(tab) = s.session.tabs.iter().find(|tab| tab.id == id) else {
                    retire(result, cx);
                    s.exit_diff(cx);
                    return;
                };
                if tab.view.read(cx).revision() != revision
                    || s.session
                        .project
                        .as_ref()
                        .is_some_and(|p| p.vfs.build_id() != build)
                {
                    retire(result, cx);
                    s.diff_changed(w, cx);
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
                        let banner = diff_banner(&s.tr, active, stats, false);
                        canvas.update(cx, |v, cx| v.enter_overlay(snapshot, banner, cx));
                        if s.overlay.notice == Some(K::DiffFailed) {
                            s.overlay.notice = None;
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        // An established comparison can recover on the next edit.
                        if active.stats.is_none() {
                            s.exit_diff(cx);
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
            let banner = diff_banner(&self.tr, active, stats, compiling);
            canvas.update(cx, |v, cx| v.update_overlay_banner(banner, cx));
        }
    }
}

#[cfg(feature = "desktop")]
fn diff_banner(
    tr: &I18nBundle,
    active: &Comparison,
    stats: DiffStats,
    compiling: bool,
) -> DiffOverlayBanner {
    DiffOverlayBanner {
        title: tr
            .text(K::DiffTitle)
            .replace("{file}", &active.filename)
            .into(),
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
