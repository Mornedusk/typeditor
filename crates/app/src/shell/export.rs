use super::*;
use build_log::ExportPhase;
use typeditor_export::engine::{ExportEngine, ExportError, ExportHandle};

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
    path: PathBuf,
    pub(super) range: Option<PageRangeSpec>,
    previous: Option<u64>,
    waiting: bool,
    checking: bool,
    serial: u64,
    conflicts: Vec<PathBuf>,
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
        self.invalidate();
        if extension(self.format) != extension(format) {
            self.range = Some(if matches!(format, ExportFormat::Pdf { .. }) {
                PageRangeSpec::All
            } else {
                PageRangeSpec::Current(page)
            });
        }
        self.format = format;
        self.path.set_extension(extension(format));
    }
    fn cancel(&mut self) {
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
    fn choose_output(&mut self, w: &mut Window, cx: &mut Cx) {
        let title = self.t(K::ChooseLocation);
        let path = self.session.export.path.clone();
        let serial = self.session.export.serial;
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
                    && !s.session.export.busy()
                {
                    path.set_extension(extension(s.session.export.format));
                    s.session.export.path = path;
                    s.session.export.invalidate();
                    cx.notify()
                }
            },
        )
    }
    fn export_request(&self, cx: &App) -> Result<ExportJobRequest, K> {
        let p = self.session.project.as_ref().ok_or(K::MissingEntry)?;
        if p.missing {
            return Err(K::MissingEntry);
        }
        if !p.compiler.memory_status().allow_export() {
            return Err(K::MemoryPressure);
        }
        let e = &self.session.export;
        if Some(p.vfs.build_id()) != e.target || self.session.tabs.iter().any(|t| t.conflict) {
            return Err(K::ReconfirmExport);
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
            e.format,
            &e.path,
            ExportPhase::Failed(message.clone()),
        );
        self.notify_error(key, message, cx)
    }
    pub(super) fn submit_export(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.session.export.busy() {
            return;
        }
        let request = match self.export_request(cx) {
            Ok(request) => request,
            Err(K::ExportWaiting) => {
                self.session.export.waiting = true;
                self.compile_now(w, cx);
                cx.notify();
                return;
            }
            Err(key) => {
                if let Some(build) = self.session.export.target {
                    self.export_failure(build, key, self.t(key), cx);
                } else {
                    self.notify_error(key, "", cx);
                }
                return;
            }
        };
        self.overlay.notice = None;
        self.session.export.outcome = None;
        self.session.export.checking = true;
        self.session.export.progress = None;
        let approved = std::mem::take(&mut self.session.export.conflicts);
        let serial = self.session.export.serial;
        let started = Instant::now();
        let build = request.snapshot.id;
        work(
            w,
            cx,
            move || {
                let result = ExportEngine::new().preflight(&request);
                (request, result)
            },
            move |s, (r, result), _, cx| {
                let mut request = r;
                if s.session.export.serial != serial
                    || s.session
                        .project
                        .as_ref()
                        .is_none_or(|p| p.wanted.project_epoch != build.project_epoch)
                {
                    retire(request, cx);
                    return;
                }
                s.session.export.checking = false;
                if s.export_request(cx).map(|r| r.version) != Ok(request.version) {
                    retire(request, cx);
                    s.export_failure(build, K::ReconfirmExport, s.t(K::ReconfirmExport), cx);
                    return;
                }
                match result {
                    Ok(preview)
                        if !preview.conflicts.is_empty() && approved != preview.conflicts =>
                    {
                        s.session.export.conflicts = preview.conflicts;
                    }
                    Ok(preview) => {
                        request.overwrite = approved.into();
                        // Preflight resolved the range against this exact snapshot.
                        let pages = match request.range {
                            PageRangeSpec::All => request.snapshot.pages.len() as u32,
                            PageRangeSpec::Current(_) => 1,
                            PageRangeSpec::Range { start, end } => end - start + 1,
                        };
                        s.session.drawer.export_event(
                            build,
                            request.format,
                            preview.files.first().unwrap_or(&request.output_path),
                            ExportPhase::Started,
                        );
                        match ExportEngine::new().submit(&request) {
                            Ok(handle) => {
                                s.session.export.running = Some(Running {
                                    handle,
                                    build,
                                    pages,
                                    started,
                                })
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
                cx.notify()
            },
        );
        cx.notify()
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
                .export_event(job.build, e.format, output, phase);
            self.session.export.outcome = Some(result);
            self.session.export.running = None;
            self.session.export.progress = None;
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
        let total = self.total().unwrap_or(0);
        let page = self.page(cx).unwrap_or(1);
        let target = e.target.unwrap_or_default();
        let mut body = col().gap_3().child(format!(
            "{}   ·   {} {}.{}   ·   {}",
            p.main().display(),
            self.t(K::SourceVersion),
            target.project_epoch,
            target.r#gen,
            self.t(K::TotalPages).replace("{total}", &total.to_string())
        ));
        if let Some(caption) = self.export_caption() {
            body = body.child(caption);
            if e.busy() {
                return body.child(self.action(
                    "cancel-export",
                    self.t(K::CancelExport),
                    false,
                    cx,
                    |s, _, cx| {
                        s.session.export.cancel();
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
        if p.vfs.build_id() != target {
            return body
                .child(self.t(K::ReconfirmExport))
                .child(self.primary_action(
                    "renew",
                    self.t(K::Confirm),
                    "check",
                    cx,
                    |s, _, cx| {
                        s.session.export.target =
                            s.session.project.as_ref().map(|p| p.vfs.build_id());
                        s.session.export.invalidate();
                        s.session.export.previous = None;
                        cx.notify()
                    },
                ));
        }
        if let Some(failure) = p.current().filter(|b| b.outcome == CompileOutcome::Failure) {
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
        let mut formats = self.track();
        for (i, f) in [self.settings.pdf(), self.settings.png(), ExportFormat::Svg]
            .into_iter()
            .enumerate()
        {
            formats = formats.child(self.action(
                ("format", i),
                extension(f).to_uppercase(),
                extension(f) == extension(e.format),
                cx,
                move |s, _, cx| {
                    s.session.export.change(f, page);
                    cx.notify()
                },
            ))
        }
        body = body.child(row().gap_3().child(self.t(K::ExportFormat)).child(formats));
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
            body = body.child(
                row()
                    .gap_2()
                    .child(self.t(K::PageRangeExample))
                    .child(Input::new(&self.overlay.export_input)),
            )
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
        let pending = p.current().is_none();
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
                        .overflow_y_scroll()
                        .children(
                            e.conflicts
                                .iter()
                                .take(5)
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
}
