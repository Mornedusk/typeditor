use super::*;
use build_log::ExportPhase;
use std::sync::Weak;
#[cfg(feature = "desktop")]
use std::sync::atomic::{AtomicBool, Ordering};
use typeditor_export::contracts::{LatexExportOptions, LatexExportRequest};
use typeditor_export::engine::{ExportEngine, ExportError, ExportHandle};

mod latex;
#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests;

enum Request {
    Paged(ExportJobRequest),
    Latex(LatexExportRequest),
}

#[derive(PartialEq, Eq)]
enum ExportSource {
    Paged(ExportVersion),
    Latex(Vec<(FileId, FileRev, FileRev)>),
}

struct Running {
    handle: ExportHandle,
    build: BuildId,
    pages: u32,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Export {
    target: Option<BuildId>,
    format: ExportFormat,
    latex: Option<LatexExportOptions>,
    // The weak identity tracks the clean After for a visual diff, or the legacy overlay.
    overlay: Option<Weak<PreviewSnapshot>>,
    visual: bool,
    pub(in crate::shell) marked: Option<Arc<PreviewSnapshot>>,
    #[cfg(feature = "desktop")]
    preparing_diff: Option<Arc<AtomicBool>>,
    #[cfg(feature = "desktop")]
    _diff_modal: Option<Subscription>,
    path: PathBuf,
    pub(super) range: Option<PageRangeSpec>,
    previous: Option<u64>,
    waiting: bool,
    checking: bool,
    serial: u64,
    conflicts: Vec<PathBuf>,
    conflict_source: Option<ExportSource>,
    running: Option<Running>,
    progress: Option<ExportProgress>,
    outcome: Option<ExportOutcome>,
}
fn extension(f: ExportFormat) -> &'static str {
    match f {
        ExportFormat::Pdf { .. } => "pdf",
        ExportFormat::Png { .. } => "png",
        ExportFormat::Svg => "svg",
    }
}
fn timestamp(ms: u64) -> String {
    let t = ms / 1000;
    format!("{:02}:{:02}:{:02} UTC", t / 3600 % 24, t / 60 % 60, t % 60)
}
/// Bind confirmation to the failure the user saw. Its retained snapshot
/// carries the original compile time even if the UI skipped that publication.
pub(super) fn export_snapshot(
    publication: &BuildPublication,
    previous: Option<u64>,
) -> Result<(Arc<PreviewSnapshot>, ExportVersion), K> {
    let snapshot = publication.last_success.clone().ok_or(K::CompileFailed)?;
    let count = snapshot.pages.len() as u32;
    let version = if project::current_success(publication).is_some() {
        ExportVersion::Current {
            id: publication.id,
            sequence: publication.sequence,
        }
    } else if previous == Some(publication.sequence)
        && publication.outcome == CompileOutcome::Failure
    {
        ExportVersion::ConfirmedPrevious {
            requested: publication.id,
            requested_sequence: publication.sequence,
            confirmed_sequence: snapshot.sequence,
            confirmed: snapshot.id,
            page_count: count,
            compiled_at_unix_ms: snapshot.compiled_at_unix_ms,
        }
    } else {
        return Err(K::ConfirmOldVersion);
    };
    Ok((snapshot, version))
}
impl Export {
    pub(super) fn failed(&self) -> bool {
        matches!(self.outcome, Some(ExportOutcome::Failed { .. })) && !self.busy()
    }
    pub fn busy(&self) -> bool {
        self.waiting || self.checking || self.running.is_some()
    }
    pub fn invalidate(&mut self) {
        self.serial += 1;
        self.waiting = false;
        self.checking = false;
        self.conflicts.clear();
        self.conflict_source = None;
        self.outcome = None;
    }
    pub(super) fn range(
        &self,
        input: &str,
        total: u32,
    ) -> Result<(PageRangeSpec, u32), PageRangeError> {
        let range = match self.range {
            Some(r) => r,
            None => PageRangeSpec::parse(input, total)?,
        };
        let pages = range.resolve(total)?;
        let count = if matches!(self.format, ExportFormat::Pdf { .. }) {
            1
        } else {
            pages.end() - pages.start() + 1
        };
        Ok((range, count))
    }
    pub(super) fn change(&mut self, format: ExportFormat, page: u32) {
        if self.overlay.is_some() && !matches!(format, ExportFormat::Pdf { .. }) {
            return;
        }
        self.invalidate();
        if self.latex.take().is_some() || extension(self.format) != extension(format) {
            self.range = Some(if matches!(format, ExportFormat::Pdf { .. }) {
                PageRangeSpec::All
            } else {
                PageRangeSpec::Current(page)
            });
        }
        self.format = format;
        self.path.set_extension(extension(format));
    }
    fn select_latex(&mut self) {
        if self.overlay.is_some() {
            return;
        }
        self.invalidate();
        self.latex = Some(LatexExportOptions::default());
        self.path.set_extension("tex");
    }
    fn paged_format(&self) -> Option<ExportFormat> {
        self.latex.is_none().then_some(self.format)
    }
    fn cancel(&mut self) {
        #[cfg(feature = "desktop")]
        if let Some(job) = self.preparing_diff.take() {
            job.store(true, Ordering::Relaxed);
        }
        if let Some(job) = &self.running {
            job.handle.cancel()
        } else {
            self.invalidate();
            self.outcome = Some(ExportOutcome::Cancelled { completed_files: 0 })
        }
    }
}
impl Workbench {
    pub(super) fn start_export(
        &mut self,
        format: ExportFormat,
        range: PageRangeSpec,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(p) = &self.session.project else {
            return;
        };
        if !self.session.export.busy() {
            if let Some(marked) = self.session.export.marked.take() {
                retire(marked, cx);
            }
            self.session.export = Export {
                target: Some(p.vfs.build_id()),
                format,
                path: p.root().join(p.main()).with_extension(extension(format)),
                range: Some(range),
                serial: self.session.export.serial + 1,
                ..Default::default()
            };
            self.overlay
                .export_input
                .update(cx, |v, cx| v.set_value("", w, cx));
        }
        self.show(Modal::Export, w, cx)
    }

    pub(super) fn start_latex_export(&mut self, w: &mut Window, cx: &mut Cx) {
        let select = !self.session.export.busy() && self.session.project.is_some();
        self.start_export(self.settings.pdf(), PageRangeSpec::All, w, cx);
        if select {
            self.session.export.select_latex();
        }
    }

    #[cfg(feature = "desktop")]
    pub(super) fn start_overlay_export(
        &mut self,
        snapshot: Arc<PreviewSnapshot>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let e = &mut self.session.export;
        if self.session.diff.active() && e.preparing_diff.take().is_some() {
            e.checking = false;
            e.marked = Some(snapshot);
            cx.notify();
        } else {
            if !self.session.export.busy() {
                self.open_overlay_export(&snapshot, w, cx);
            } else {
                self.show(Modal::Export, w, cx);
            }
            retire(snapshot, cx);
        }
    }

    #[cfg(feature = "desktop")]
    fn open_overlay_export(
        &mut self,
        snapshot: &Arc<PreviewSnapshot>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(p) = &self.session.project else {
            return;
        };
        let mut path = p.root().join(p.main());
        let mut filename = path.file_stem().unwrap_or_default().to_os_string();
        filename.push("-diff.pdf");
        path.set_file_name(filename);
        self.release_marked_export(cx);
        self.session.export = Export {
            target: Some(snapshot.id),
            format: self.settings.pdf(),
            path,
            range: Some(PageRangeSpec::All),
            overlay: Some(Arc::downgrade(snapshot)),
            serial: self.session.export.serial + 1,
            ..Default::default()
        };
        self.show(Modal::Export, w, cx);
    }

    #[cfg(feature = "desktop")]
    pub(super) fn begin_diff_export(
        &mut self,
        after: &Arc<PreviewSnapshot>,
        job: Arc<AtomicBool>,
        renew: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) -> u64 {
        if renew {
            self.release_marked_export(cx);
        } else {
            self.open_overlay_export(after, w, cx);
        }
        let e = &mut self.session.export;
        e.invalidate();
        e.target = Some(after.id);
        e.overlay = Some(Arc::downgrade(after));
        e.visual = true;
        e.checking = true;
        e.preparing_diff = Some(job);
        e._diff_modal.get_or_insert_with(|| {
            cx.observe_self(|s, cx| {
                let e = &s.session.export;
                let dismissed = !matches!(s.overlay.modal, Some(Modal::Export));
                let done = matches!(
                    e.outcome,
                    Some(ExportOutcome::Completed { .. } | ExportOutcome::Cancelled { .. })
                );
                if dismissed || done {
                    s.release_marked_export(cx);
                    let e = &mut s.session.export;
                    if dismissed && e.running.is_none() {
                        e.preparing_diff = None;
                        e.invalidate();
                    }
                    e._diff_modal = None;
                } else if e.marked.is_some()
                    && e.overlay
                        .as_ref()
                        .is_none_or(|lease| s.current_overlay(lease, cx).is_none())
                {
                    s.release_marked_export(cx);
                }
            })
        });
        self.overlay.notice = None;
        cx.notify();
        e.serial
    }

    #[cfg(feature = "desktop")]
    pub(super) fn finish_diff_export(
        &mut self,
        serial: u64,
        output: Option<Result<Arc<PreviewSnapshot>, String>>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let e = &self.session.export;
        if e.serial != serial || e.preparing_diff.is_none() {
            retire(output, cx);
            return;
        }
        let open = matches!(self.overlay.modal, Some(Modal::Export));
        let available = open
            && e.overlay
                .as_ref()
                .is_some_and(|lease| self.diff_export_matches(lease, cx));
        let error = match output {
            Some(Ok(marked)) if available => {
                self.start_overlay_export(marked, w, cx);
                return;
            }
            Some(Err(message)) if available => (K::DiffFailed, message),
            stale => {
                retire(stale, cx);
                (K::ReconfirmExport, String::new())
            }
        };
        let e = &mut self.session.export;
        e.preparing_diff = None;
        e.checking = false;
        if open {
            self.notify_error(error.0, error.1, cx);
        } else {
            cx.notify();
        }
    }

    #[cfg(feature = "desktop")]
    pub(super) fn cancel_diff_export_preparation(&self) {
        if let Some(job) = &self.session.export.preparing_diff {
            job.store(true, Ordering::Relaxed);
        }
    }

    #[cfg(feature = "desktop")]
    pub(super) fn release_marked_export(&mut self, cx: &mut Cx) {
        self.cancel_diff_export_preparation();
        if let Some(marked) = self.session.export.marked.take() {
            retire(marked, cx);
        }
    }

    fn diff_export_matches(&self, _lease: &Weak<PreviewSnapshot>, _cx: &App) -> bool {
        #[cfg(feature = "desktop")]
        {
            self.available_diff_export(_cx)
                .is_some_and(|after| std::ptr::eq(_lease.as_ptr(), Arc::as_ptr(&after)))
        }
        #[cfg(not(feature = "desktop"))]
        false
    }

    fn choose_output(&mut self, w: &mut Window, cx: &mut Cx) {
        let title = self.t(K::ChooseLocation);
        let path = self.session.export.path.clone();
        let serial = self.session.export.serial;
        let target = self.session.export.target;
        work(
            w,
            cx,
            move || {
                rfd::FileDialog::new()
                    .set_title(title)
                    .set_file_name(name(&path))
                    .save_file()
            },
            move |s, chosen, _, cx| {
                if let Some(mut path) = chosen
                    && serial == s.session.export.serial
                    && target == s.session.export.target
                    && !s.session.export.busy()
                {
                    path.set_extension(s.session.export.paged_format().map_or("tex", extension));
                    s.session.export.path = path;
                    s.session.export.invalidate();
                    cx.notify()
                }
            },
        )
    }
    fn export_project(&self) -> Result<&Project, K> {
        let p = self.session.project.as_ref().ok_or(K::MissingEntry)?;
        if p.missing {
            return Err(K::MissingEntry);
        }
        if !p.compiler.memory_status().allow_export() {
            return Err(K::MemoryPressure);
        }
        let e = &self.session.export;
        let build = p.vfs.build_id();
        let matches = e.target.is_some_and(|target| {
            if e.overlay.is_some() {
                target.project_epoch == build.project_epoch
            } else {
                target == build
            }
        });
        if !matches || self.session.tabs.iter().any(|t| t.conflict) {
            return Err(K::ReconfirmExport);
        }
        Ok(p)
    }

    fn latex_source(&self, p: &Project, cx: &App) -> Result<ExportSource, K> {
        let options = self
            .session
            .export
            .latex
            .as_ref()
            .ok_or(K::ReconfirmExport)?;
        let main = p.vfs.main();
        Ok(ExportSource::Latex(
            self.session
                .tabs
                .iter()
                .filter(|tab| {
                    tab.id == main
                        || (options.bundle_slim_bib
                            && latex::bibliography_path(p.root(), &tab.path).is_some())
                })
                .map(|tab| (tab.id, tab.view.read(cx).revision(), tab.saved))
                .collect(),
        ))
    }

    #[cfg(feature = "desktop")]
    fn available_overlay(&self, cx: &App) -> Option<Arc<PreviewSnapshot>> {
        let p = self.session.project.as_ref().filter(|p| !p.missing)?;
        let target = self.session.export.target?;
        let snapshot = self
            .session
            .canvas
            .as_ref()?
            .read(cx)
            .displayed_overlay_snapshot()?;
        (snapshot.id.project_epoch == target.project_epoch
            && target.project_epoch == p.vfs.build_id().project_epoch)
            .then_some(snapshot)
    }

    #[cfg(not(feature = "desktop"))]
    fn available_overlay(&self, _: &App) -> Option<Arc<PreviewSnapshot>> {
        None
    }

    fn current_overlay(
        &self,
        lease: &Weak<PreviewSnapshot>,
        cx: &App,
    ) -> Option<Arc<PreviewSnapshot>> {
        self.available_overlay(cx)
            .filter(|snapshot| std::ptr::eq(lease.as_ptr(), Arc::as_ptr(snapshot)))
    }

    fn renew_export(&mut self, _w: &mut Window, cx: &mut Cx) {
        if self.session.export.busy() {
            return;
        }
        #[cfg(feature = "desktop")]
        if self.session.export.visual
            || (self.session.export.overlay.is_some() && self.session.diff.active())
        {
            self.prepare_diff_export(true, _w, cx);
            return;
        }
        if self.session.export.overlay.is_some() {
            let Some(snapshot) = self.available_overlay(cx) else {
                return;
            };
            let e = &mut self.session.export;
            e.target = Some(snapshot.id);
            e.overlay = Some(Arc::downgrade(&snapshot));
        } else {
            self.session.export.target = self.session.project.as_ref().map(|p| p.vfs.build_id());
        }
        self.session.export.invalidate();
        self.session.export.previous = None;
        self.overlay.notice = None;
        cx.notify();
    }

    fn export_request(&self, cx: &App) -> Result<ExportJobRequest, K> {
        let p = self.export_project()?;
        let e = &self.session.export;
        if let Some(lease) = &e.overlay {
            let after = self.current_overlay(lease, cx).ok_or(K::ReconfirmExport)?;
            let snapshot = if e.visual {
                e.marked
                    .as_ref()
                    .filter(|marked| marked.id == after.id && marked.sequence == after.sequence)
                    .cloned()
                    .ok_or(K::ReconfirmExport)?
            } else if self.session.diff.active() {
                return Err(K::ReconfirmExport);
            } else {
                after
            };
            return Ok(ExportJobRequest {
                job_id: e.serial,
                version: ExportVersion::Current {
                    id: snapshot.id,
                    sequence: snapshot.sequence,
                },
                snapshot,
                format: e.format,
                range: PageRangeSpec::All,
                output_path: e.path.clone(),
                overwrite: Arc::from([]),
            });
        }
        let publication = p.current().ok_or(K::ExportWaiting)?;
        if p.compiler.latest().is_none_or(|latest| {
            (latest.id, latest.sequence) != (publication.id, publication.sequence)
        }) {
            return Err(K::ReconfirmExport);
        }
        let (snapshot, version) = export_snapshot(publication, e.previous)?;
        let count = snapshot.pages.len() as u32;
        let (range, _) = e
            .range(&self.overlay.export_input.read(cx).value(), count)
            .map_err(|_| K::InvalidRange)?;
        Ok(ExportJobRequest {
            job_id: e.serial,
            snapshot,
            version,
            format: e.format,
            range,
            output_path: e.path.clone(),
            overwrite: Arc::from([]),
        })
    }
    fn export_failure(&mut self, build: BuildId, key: K, message: String, cx: &mut Cx) {
        let e = &self.session.export;
        self.session.drawer.export_event(
            build,
            e.paged_format(),
            &e.path,
            ExportPhase::Failed(message.clone()),
        );
        self.notify_error(key, message, cx)
    }
    pub(super) fn submit_export(&mut self, w: &mut Window, cx: &mut Cx) {
        let e = &self.session.export;
        if e.busy() {
            return;
        }
        let error = if e.latex.is_some() {
            match self.export_project().and_then(|p| {
                Ok((
                    p.vfs.build_id(),
                    self.latex_source(p, cx)?,
                    self.latex_request(cx)?,
                ))
            }) {
                Ok((build, source, prepare)) => {
                    self.check_export(build, source, move || prepare().map(Request::Latex), w, cx);
                    return;
                }
                Err(key) => key,
            }
        } else {
            match self.export_request(cx) {
                Ok(request) => {
                    self.check_export(
                        request.snapshot.id,
                        ExportSource::Paged(request.version),
                        move || Ok(Request::Paged(request)),
                        w,
                        cx,
                    );
                    return;
                }
                Err(K::ExportWaiting) => {
                    self.session.export.waiting = true;
                    self.compile_now(w, cx);
                    cx.notify();
                    return;
                }
                Err(key) => key,
            }
        };
        if let Some(build) = self.session.export.target {
            self.export_failure(build, error, self.t(error), cx);
        } else {
            self.notify_error(error, "", cx);
        }
    }

    fn check_export(
        &mut self,
        build: BuildId,
        source: ExportSource,
        prepare: impl FnOnce() -> Result<Request, String> + Send + 'static,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.overlay.notice = None;
        let e = &mut self.session.export;
        e.outcome = None;
        e.checking = true;
        e.progress = None;
        let approved = std::mem::take(&mut e.conflicts);
        let approved_source = e.conflict_source.take();
        let serial = e.serial;
        let started = Instant::now();
        work(
            w,
            cx,
            move || {
                let request = prepare()?;
                let engine = ExportEngine::new();
                let result = match &request {
                    Request::Paged(request) => engine.preflight(request),
                    Request::Latex(request) => engine.preflight_latex(request),
                };
                Ok::<_, String>((request, result))
            },
            move |s, prepared, _, cx| {
                let e = &mut s.session.export;
                if e.serial != serial
                    || e.target
                        .is_none_or(|target| target.project_epoch != build.project_epoch)
                {
                    retire(prepared, cx);
                    return;
                }
                e.checking = false;
                if e.overlay.is_some() && !matches!(s.overlay.modal, Some(Modal::Export)) {
                    retire(prepared, cx);
                    cx.notify();
                    return;
                }
                let e = &s.session.export;
                if e.visual
                    && e.overlay
                        .as_ref()
                        .is_none_or(|lease| !s.diff_export_matches(lease, cx))
                {
                    retire(prepared, cx);
                    s.export_failure(build, K::ReconfirmExport, s.t(K::ReconfirmExport), cx);
                    return;
                }
                let current = match source {
                    ExportSource::Paged(_) => {
                        s.export_request(cx).map(|r| ExportSource::Paged(r.version))
                    }
                    ExportSource::Latex(_) => {
                        s.export_project().and_then(|p| s.latex_source(p, cx))
                    }
                };
                match current {
                    Ok(current) if current == source => {}
                    other => {
                        let key = match other {
                            Err(key @ (K::MissingEntry | K::MemoryPressure)) => key,
                            _ => K::ReconfirmExport,
                        };
                        retire(prepared, cx);
                        s.export_failure(build, key, s.t(key), cx);
                        return;
                    }
                }
                let (mut request, result) = match prepared {
                    Ok(value) => value,
                    Err(message) => {
                        s.export_failure(build, K::ExportFailed, message, cx);
                        return;
                    }
                };
                match result {
                    Ok(preview)
                        if approved != preview.conflicts
                            || (!approved.is_empty()
                                && approved_source.as_ref() != Some(&source)) =>
                    {
                        if preview.conflicts.is_empty() {
                            s.overlay.notice = Some(K::ReconfirmExport);
                        }
                        s.session.export.conflicts = preview.conflicts;
                        s.session.export.conflict_source = Some(source);
                    }
                    Ok(preview) => {
                        let engine = ExportEngine::new();
                        let overwrite = approved.into();
                        let (pages, submitted) = match &mut request {
                            Request::Paged(request) => {
                                request.overwrite = overwrite;
                                // Preflight resolved the range against this snapshot.
                                let pages = match request.range {
                                    PageRangeSpec::All => request.snapshot.pages.len() as u32,
                                    PageRangeSpec::Current(_) => 1,
                                    PageRangeSpec::Range { start, end } => end - start + 1,
                                };
                                (pages, engine.submit(request))
                            }
                            Request::Latex(request) => {
                                request.overwrite = overwrite;
                                (0, engine.submit_latex(request))
                            }
                        };
                        match submitted {
                            Ok(handle) => {
                                let e = &mut s.session.export;
                                s.session.drawer.export_event(
                                    build,
                                    e.paged_format(),
                                    preview.files.first().unwrap_or(&e.path),
                                    ExportPhase::Started,
                                );
                                e.running = Some(Running {
                                    handle,
                                    build,
                                    pages,
                                    started,
                                });
                            }
                            Err(err) => {
                                s.export_failure(build, K::ExportFailed, err.to_string(), cx)
                            }
                        }
                    }
                    Err(err) => s.export_failure(
                        build,
                        if matches!(err, ExportError::Pdf(_)) {
                            K::PdfComplianceFailed
                        } else {
                            K::ExportFailed
                        },
                        err.to_string(),
                        cx,
                    ),
                }
                retire(request, cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn poll_export(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.session.export.waiting
            && self.session.project.as_ref().is_some_and(|p| {
                p.current().is_some()
                    || p.missing
                    || Some(p.vfs.build_id()) != self.session.export.target
            })
        {
            self.session.export.waiting = false;
            self.submit_export(w, cx);
        }
        if let Some(job) = &self.session.export.running {
            let handle = &job.handle;
            if let Ok(progress) = handle.progress.try_recv() {
                self.session.export.progress = Some(progress);
                cx.notify()
            }
            let result = match handle.result.try_recv() {
                Ok(outcome) => outcome,
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(_) => ExportOutcome::Failed {
                    completed_files: 0,
                    message: String::from("Export worker disconnected"),
                },
            };
            let phase = match &result {
                ExportOutcome::Completed { files } => ExportPhase::Completed {
                    files: files.len(),
                    pages: job.pages,
                    elapsed: job.started.elapsed(),
                },
                ExportOutcome::Failed { message, .. } => {
                    tracing::error!("{message}");
                    ExportPhase::Failed(message.clone())
                }
                ExportOutcome::Cancelled { completed_files } => {
                    ExportPhase::Cancelled(*completed_files)
                }
            };
            let e = &self.session.export;
            let output = match &result {
                ExportOutcome::Completed { files } => files.first().unwrap_or(&e.path),
                _ => &e.path,
            };
            self.session
                .drawer
                .export_event(job.build, e.paged_format(), output, phase);
            self.session.export.outcome = Some(result);
            self.session.export.running = None;
            self.session.export.progress = None;
            #[cfg(feature = "desktop")]
            if matches!(
                self.session.export.outcome,
                Some(ExportOutcome::Completed { .. } | ExportOutcome::Cancelled { .. })
            ) {
                self.release_marked_export(cx);
            }
            cx.notify()
        }
    }
    pub(super) fn export_caption(&self) -> Option<String> {
        let e = &self.session.export;
        if e.waiting {
            return Some(self.t(K::ExportWaiting));
        }
        if let Some(progress) = e.progress
            && let Some(total) = progress.total_files
        {
            return Some(
                self.t(K::ExportProgress)
                    .replace("{current}", &progress.completed_files.to_string())
                    .replace("{total}", &total.to_string()),
            );
        }
        if e.busy() {
            return Some(self.t(K::ExportWriting));
        }
        e.outcome.as_ref().map(|result| match result {
            ExportOutcome::Completed { .. } => self.t(K::ExportComplete),
            ExportOutcome::Cancelled { completed_files } => self
                .t(K::ExportCancelled)
                .replace("{count}", &completed_files.to_string()),
            ExportOutcome::Failed { .. } => self.t(K::ExportFailed),
        })
    }
    pub(super) fn export_body(&self, cx: &mut Cx) -> Div {
        let Some(p) = &self.session.project else {
            return col();
        };
        let e = &self.session.export;
        let ui = self.ui();
        let overlay = e
            .overlay
            .as_ref()
            .and_then(|lease| self.current_overlay(lease, cx));
        let stale_overlay =
            e.overlay.is_some() && (overlay.is_none() || (e.visual && e.marked.is_none()));
        let total = if e.visual {
            e.marked.as_ref().map_or(0, |s| s.pages.len() as u32)
        } else if e.overlay.is_some() {
            overlay.as_ref().map_or(0, |s| s.pages.len() as u32)
        } else {
            self.total().unwrap_or(0)
        };
        let page = self.page(cx).unwrap_or(1);
        let target = e.target.unwrap_or_default();
        let mut source = format!(
            "{}   ·   {} {}.{}",
            p.main().display(),
            self.t(K::SourceVersion),
            target.project_epoch,
            target.r#gen,
        );
        if e.latex.is_none() && !stale_overlay {
            source.push_str("   ·   ");
            source.push_str(&self.t(K::TotalPages).replace("{total}", &total.to_string()));
        }
        let mut body = col().gap_3().child(source);
        if e.overlay.is_some() {
            body = body.child(self.t(K::DiffExportPdf));
        }
        if let Some(caption) = self.export_caption() {
            body = body.child(caption);
            if e.busy() {
                return body.child(self.action(
                    "cancel-export",
                    self.t(K::CancelExport),
                    false,
                    cx,
                    |s, _, cx| {
                        let e = &mut s.session.export;
                        e.cancel();
                        if e.running.is_none()
                            && let Some(build) = e.target
                        {
                            s.session.drawer.export_event(
                                build,
                                e.paged_format(),
                                &e.path,
                                ExportPhase::Cancelled(0),
                            );
                        }
                        cx.notify()
                    },
                ));
            }
            if matches!(e.outcome, Some(ExportOutcome::Completed { .. })) {
                return body.child(self.primary_action(
                    "reveal",
                    self.t(K::OpenOutputFolder),
                    "folder",
                    cx,
                    |s, _, cx| cx.reveal_path(&s.session.export.path),
                ));
            }
        }
        if p.missing {
            return body.child(self.t(K::MissingEntry));
        }
        let build = p.vfs.build_id();
        if stale_overlay || (e.overlay.is_none() && build != target) {
            body = body.child(self.t(K::ReconfirmExport));
            let can_renew = if e.visual || self.session.diff.active() && e.overlay.is_some() {
                #[cfg(feature = "desktop")]
                {
                    self.available_diff_export(cx).is_some()
                }
                #[cfg(not(feature = "desktop"))]
                false
            } else {
                !stale_overlay || self.available_overlay(cx).is_some()
            };
            if can_renew {
                body = body.child(self.primary_action(
                    "renew",
                    self.t(K::Confirm),
                    "check",
                    cx,
                    Self::renew_export,
                ));
            }
            return body;
        }
        if e.overlay.is_none() {
            let mut formats = self.track();
            for (i, f) in [self.settings.pdf(), self.settings.png(), ExportFormat::Svg]
                .into_iter()
                .enumerate()
            {
                formats = formats.child(
                    self.action(
                        ("format", i),
                        extension(f).to_uppercase(),
                        e.latex.is_none() && extension(f) == extension(e.format),
                        cx,
                        move |s, _, cx| {
                            s.session.export.change(f, page);
                            cx.notify()
                        },
                    )
                    .h(px(26.)),
                )
            }
            formats = formats.child(
                self.action(
                    ("format", 3usize),
                    self.t(K::LatexFormat),
                    e.latex.is_some(),
                    cx,
                    |s, _, cx| {
                        if s.session.export.latex.is_none() {
                            s.session.export.select_latex();
                            cx.notify();
                        }
                    },
                )
                .h(px(26.)),
            );
            body = body.child(
                row()
                    .child(
                        div()
                            .w(px(latex::LABEL_WIDTH))
                            .flex_shrink_0()
                            .child(self.t(K::ExportFormat)),
                    )
                    .child(formats.ml(px(-SEGMENT_TRACK_PADDING))),
            );
        }
        if e.latex.is_none()
            && e.overlay.is_none()
            && let Some(failure) = p.current().filter(|b| b.outcome == CompileOutcome::Failure)
        {
            let sequence = failure.sequence;
            let confirmed = e.previous == Some(sequence);
            body = body.child(self.t(K::CompileFailed));
            if let Some(snapshot) = &failure.last_success {
                let id = snapshot.id;
                let ms = snapshot.compiled_at_unix_ms;
                body = body
                    .child(format!(
                        "{} · {}.{} · {} · {}",
                        self.t(K::ConfirmOldVersion),
                        id.project_epoch,
                        id.r#gen,
                        timestamp(ms),
                        self.t(K::TotalPages).replace("{total}", &total.to_string())
                    ))
                    .child(self.action(
                        "old",
                        self.t(K::ExportLastSuccess),
                        confirmed,
                        cx,
                        move |s, _, cx| {
                            s.session.export.invalidate();
                            s.session.export.previous = (!confirmed).then_some(sequence);
                            cx.notify()
                        },
                    ))
            }
            if !confirmed {
                return body;
            }
        }
        if e.latex.is_some() {
            body = body.child(self.latex_options(cx));
        } else {
            body = body.child(self.paged_export_options(page, total, cx));
        }
        body = body.child(
            row()
                .gap_2()
                .child(
                    div()
                        .truncate()
                        .flex_1()
                        .child(e.path.display().to_string()),
                )
                .child(self.action(
                    "choose",
                    self.t(K::ChooseLocation),
                    false,
                    cx,
                    Self::choose_output,
                )),
        );
        if e.latex.is_none() {
            let pending = overlay.is_none() && p.current().is_none();
            match e.range(
                &self.overlay.export_input.read(cx).value(),
                if pending { u32::MAX } else { total },
            ) {
                Ok((_, n)) => {
                    if !pending {
                        body = body.child(self.t(K::OutputCount).replace("{count}", &n.to_string()))
                    }
                }
                Err(error) => {
                    return body.child(div().text_color(rgb(ui.diagnostic_error)).child(self.t(
                        match error {
                            PageRangeError::Reversed => K::ReversedRange,
                            PageRangeError::OutOfBounds { .. } => K::InvalidPage,
                            _ => K::InvalidRange,
                        },
                    )));
                }
            }
        }
        let overwrite = !e.conflicts.is_empty();
        if overwrite {
            body = body
                .child(format!(
                    "{} ({})",
                    self.t(K::ConfirmOverwrite),
                    e.conflicts.len()
                ))
                .child(
                    div()
                        .id("conflicts")
                        .max_h(px(100.))
                        .overflow_scroll()
                        .children(
                            e.conflicts
                                .iter()
                                .map(|p| div().child(p.display().to_string())),
                        ),
                )
        }
        body.child(row().justify_end().child(self.primary_action(
            "submit",
            self.t(if overwrite { K::Overwrite } else { K::Export }),
            "export",
            cx,
            Self::submit_export,
        )))
    }

    fn paged_export_options(&self, page: u32, total: u32, cx: &mut Cx) -> Div {
        let e = &self.session.export;
        let mut body = col().gap_3();
        let options = match e.format {
            ExportFormat::Pdf { .. } => vec![
                (
                    self.t(K::StandardPdf),
                    ExportFormat::Pdf {
                        pdf_standard: Some(PdfStandard::V_1_7),
                    },
                ),
                (
                    "PDF/A-2b".into(),
                    ExportFormat::Pdf {
                        pdf_standard: Some(PdfStandard::A_2b),
                    },
                ),
                (
                    "PDF/A-3b".into(),
                    ExportFormat::Pdf {
                        pdf_standard: Some(PdfStandard::A_3b),
                    },
                ),
            ],
            ExportFormat::Png { .. } => [144, 300, 600]
                .map(|dpi| (format!("{dpi} DPI"), ExportFormat::Png { dpi }))
                .to_vec(),
            ExportFormat::Svg => vec![],
        };
        if !options.is_empty() {
            body = body.child(
                row()
                    .gap_2()
                    .child(self.t(if matches!(e.format, ExportFormat::Pdf { .. }) {
                        K::PdfStandard
                    } else {
                        K::Resolution
                    }))
                    .children(options.into_iter().enumerate().map(|(i, (label, f))| {
                        self.action(("option", i), label, e.format == f, cx, move |s, _, cx| {
                            s.session.export.change(f, page);
                            cx.notify()
                        })
                    })),
            )
        }
        if e.overlay.is_some() {
            return body;
        }
        body = body.child(
            row().gap_2().children(
                [
                    (K::AllPages, Some(PageRangeSpec::All)),
                    (K::CurrentPage, Some(PageRangeSpec::Current(page))),
                    (K::PageRange, None),
                ]
                .into_iter()
                .map(|(k, r)| {
                    self.action(
                        ("range", k as usize),
                        self.t(k).replace("{total}", &total.to_string()),
                        e.range == r,
                        cx,
                        move |s, w, cx| {
                            s.session.export.invalidate();
                            s.session.export.range = r;
                            if r.is_none() {
                                s.overlay.export_input.update(cx, |i, cx| i.focus(w, cx))
                            }
                            cx.notify()
                        },
                    )
                }),
            ),
        );
        if e.range.is_none() {
            body = body.child(row().gap_2().child(self.t(K::PageRangeExample)).child(
                surface::text_field(&self.overlay.export_input, self.theme.mode(), cx),
            ))
        }
        body
    }
}
