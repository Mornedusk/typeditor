use super::*;
use crate::contracts::{PageRangeSpec, PdfStandard};
use parking_lot::Mutex;
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    time::Duration,
};
use tempfile::tempdir;
use typeditor_core::contracts::{
    BuildId, PageIndex, PageMeta, PagedDocument, PreviewSnapshot, Severity,
};
use typst::{
    foundations::{Content, Smart},
    layout::{Abs, Frame, Size},
    visualize::Color,
};
use typst_layout::Page;

// Independent test cases share the process-wide admission slot.
pub(super) static ENGINE: Mutex<()> = Mutex::new(());
const BUILD: BuildId = BuildId::new(7, 42);
pub(super) const TIMEOUT: Duration = Duration::from_secs(30);

fn page(width: f64, height: f64, rgba: [u8; 4]) -> Page {
    let [r, g, b, a] = rgba;
    Page {
        frame: Frame::hard(Size::new(Abs::pt(width), Abs::pt(height))),
        bleed: Default::default(),
        fill: Smart::Custom(Some(Color::from_u8(r, g, b, a).into())),
        numbering: None,
        supplement: Content::empty(),
        // Deliberately unrelated to physical page number.
        number: 1428,
    }
}

fn snapshot(pages: Vec<Page>) -> Arc<PreviewSnapshot> {
    let meta: Vec<_> = pages
        .iter()
        .map(|page| PageMeta {
            width_pt: page.frame.width().to_pt(),
            height_pt: page.frame.height().to_pt(),
            structural_hash: 0,
        })
        .collect();
    Arc::new(PreviewSnapshot {
        id: BUILD,
        sequence: 2,
        compiled_at_unix_ms: 1_753_000_000_000,
        doc: Arc::new(PagedDocument::new(
            pages.into_iter().collect(),
            Default::default(),
        )),
        pages: Arc::new(PageIndex::new(meta).unwrap()),
        source_map: Default::default(),
        outline: Arc::from([]),
        diagnostics: Arc::from([]),
        compile_ms: 1.,
        is_incremental: false,
    })
}

fn job(dir: &Path, format: ExportFormat) -> ExportJobRequest {
    let name = match format {
        ExportFormat::Pdf { .. } => "book.pdf",
        ExportFormat::Png { .. } => "book.png",
        ExportFormat::Svg => "book.svg",
    };
    ExportJobRequest {
        job_id: 1428,
        snapshot: snapshot(vec![
            page(10., 15., [255, 0, 0, 255]),
            page(72., 36., [255, 0, 0, 128]),
            page(32., 24., [17, 34, 51, 255]),
        ]),
        version: ExportVersion::Current {
            id: BUILD,
            sequence: 2,
        },
        format,
        range: PageRangeSpec::All,
        output_path: dir.join(name),
        overwrite: Arc::from([]),
    }
}

fn run(request: ExportJobRequest) -> ExportOutcome {
    let handle = ExportEngine::new().submit(&request).unwrap();
    handle.result.recv_timeout(TIMEOUT).unwrap()
}

fn completed(request: ExportJobRequest) -> Vec<PathBuf> {
    match run(request) {
        ExportOutcome::Completed { files } => files,
        unexpected => panic!("{unexpected:?}"),
    }
}

fn failed(request: ExportJobRequest) -> String {
    match run(request) {
        ExportOutcome::Failed {
            message,
            completed_files: 0,
        } => message,
        unexpected => panic!("{unexpected:?}"),
    }
}

#[test]
fn image_jobs_trim_the_compiler_cache_after_completion_or_cancellation() {
    use typeditor_core::{
        compiler::{Compiler, request_comemo_evict},
        contracts::{CompileOutcome, FrozenWorld, ReadSetStatus, ServiceError, WorldProvider},
    };
    // Start the real maintenance lane without compiling anything. Export
    // works exclusively from the supplied snapshot, even on cancellation.
    struct SnapshotOnly;
    impl WorldProvider for SnapshotOnly {
        fn freeze(&self, _: BuildId) -> Result<Arc<dyn FrozenWorld>, ServiceError> {
            panic!("export attempted to compile")
        }
        fn validate_read_set(
            &self,
            _: &dyn FrozenWorld,
            _: CompileOutcome,
        ) -> Result<ReadSetStatus, ServiceError> {
            panic!("export attempted to validate a build")
        }
    }
    let _guard = ENGINE.lock();
    let compiler = Compiler::new(Arc::new(SnapshotOnly)).unwrap();
    let wait_for = |age| {
        let deadline = std::time::Instant::now() + TIMEOUT;
        while compiler.memory_status().last_eviction.map(|(n, _)| n) != Some(age) {
            assert!(
                std::time::Instant::now() < deadline,
                "missing eviction at age {age}"
            );
            thread::sleep(Duration::from_millis(1));
        }
    };
    for format in [ExportFormat::Png { dpi: 144 }, ExportFormat::Svg] {
        for cancel in [false, true] {
            // Distinguish this job's eviction from the preceding job's.
            request_comemo_evict(0);
            wait_for(0);
            let dir = tempdir().unwrap();
            let request = job(dir.path(), format);
            if cancel {
                let mut worker = Worker::new(request.job_id, request.snapshot.id);
                worker.cancelled.store(true, Ordering::Release);
                let pages = selection(&request).unwrap();
                let outcome = worker.execute(&Work::Paged(request, pages));
                assert!(matches!(
                    outcome,
                    ExportOutcome::Cancelled { completed_files: 0 }
                ));
            } else {
                assert_eq!(completed(request).len(), 3);
            }
            wait_for(1);
        }
    }
}

#[test]
fn pdf_has_requested_physical_page_count_and_archival_metadata() {
    let _guard = ENGINE.lock();
    for (range, standard, count) in [
        (PageRangeSpec::All, None, 3),
        (PageRangeSpec::parse("2-3", 3).unwrap(), None, 2),
        (PageRangeSpec::Current(2), Some(PdfStandard::A_2b), 1),
        (PageRangeSpec::All, Some(PdfStandard::A_2b), 3),
    ] {
        let dir = tempdir().unwrap();
        let mut request = job(
            dir.path(),
            ExportFormat::Pdf {
                pdf_standard: standard,
            },
        );
        request.range = range;
        let path = request.output_path.clone();
        assert_eq!(completed(request), std::slice::from_ref(&path));
        let bytes = fs::read(path).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains(&format!("/Count {count}")));
        assert_eq!(text.matches("/Type/Page/").count(), count);
        if count == 1 {
            assert!(text.contains("/MediaBox[0 0 72 36]"));
        }
        if standard.is_some() {
            assert!(text.contains("<pdfaid:part>2</pdfaid:part>"));
            assert!(text.contains("<pdfaid:conformance>B</pdfaid:conformance>"));
        }
    }
}

#[test]
fn pdf_a1b_rejects_transparency_without_fallback_or_overwriting() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(
        dir.path(),
        ExportFormat::Pdf {
            pdf_standard: Some(PdfStandard::A_1b),
        },
    );
    let path = request.output_path.clone();
    fs::write(&path, b"existing").unwrap();
    request.overwrite = Arc::from([path.clone()]);
    let reason = failed(request);
    assert!(
        reason.contains("PDF/A-1b compliance") && reason.contains("transparen"),
        "{reason}"
    );
    assert_eq!(fs::read(path).unwrap(), b"existing");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn pdf_a_respects_explicitly_disabled_creation_date() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(
        dir.path(),
        ExportFormat::Pdf {
            pdf_standard: Some(PdfStandard::A_2b),
        },
    );
    let document = Arc::make_mut(&mut Arc::make_mut(&mut request.snapshot).doc);
    document.info_mut().date = Smart::Custom(None);
    let reason = failed(request);
    assert!(
        reason.contains("PDF/A-2b compliance") && reason.contains("missing document date"),
        "{reason}"
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn tagged_standard_rejects_partial_page_range() {
    let dir = tempdir().unwrap();
    let mut request = job(
        dir.path(),
        ExportFormat::Pdf {
            pdf_standard: Some(PdfStandard::A_2a),
        },
    );
    request.range = PageRangeSpec::Current(1);
    assert!(matches!(
        ExportEngine::new().preflight(&request),
        Err(ExportError::Pdf(_))
    ));
}

#[test]
fn png_real_density_dimensions_and_straight_alpha() {
    let _guard = ENGINE.lock();
    for dpi in [144, 300, 600] {
        let dir = tempdir().unwrap();
        let mut request = job(dir.path(), ExportFormat::Png { dpi });
        request.range = PageRangeSpec::parse("2-3", 3).unwrap();
        let files = completed(request);
        assert_eq!(
            files,
            [dir.path().join("book-2.png"), dir.path().join("book-3.png")]
        );
        for (file, color) in files.iter().zip([[255, 0, 0, 128], [17, 34, 51, 255]]) {
            let bytes = fs::read(file).unwrap();
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
            let density = reader.info().pixel_dims.unwrap();
            assert_eq!(density.unit, png::Unit::Meter);
            assert_eq!(density.xppu, (f64::from(dpi) / 0.0254).round() as u32);
            assert_eq!(density.xppu, density.yppu);
            let mut buf = vec![0; reader.output_buffer_size().unwrap()];
            let frame = reader.next_frame(&mut buf).unwrap();
            assert_eq!(frame.color_type, png::ColorType::Rgba);
            if file == &files[0] {
                assert_eq!((frame.width, frame.height), (dpi, dpi / 2));
            }
            assert!(
                buf.as_chunks::<4>().0.iter().all(|p| *p == color),
                "{:?}",
                &buf[..4]
            );
        }
    }
}

#[test]
fn svg_retains_document_colors_and_physical_page_name() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Svg);
    request.range = PageRangeSpec::Current(3);
    request.output_path = dir.path().join("章节.一.svg");
    let files = completed(request);
    assert_eq!(files, [dir.path().join("章节.一-3.svg")]);
    let svg = fs::read_to_string(&files[0]).unwrap();
    assert!(
        svg.contains("<svg") && svg.contains("#112233") && svg.contains("</svg>"),
        "{svg}"
    );
}

#[test]
fn rejects_invalid_syntax_and_revalidates_bounds_against_lease() {
    let dir = tempdir().unwrap();
    let engine = ExportEngine::new();
    let mut request = job(dir.path(), ExportFormat::Svg);
    for text in ["3-2", "0", "1-", "-2", "2.5", "2,3"] {
        assert!(PageRangeSpec::parse(text, 3).is_err());
    }
    for range in [
        PageRangeSpec::parse("1-4", 4).unwrap(),
        PageRangeSpec::Current(0),
        PageRangeSpec::Range { start: 2, end: 1 },
    ] {
        request.range = range;
        assert!(matches!(
            engine.preflight(&request),
            Err(ExportError::Range(_))
        ));
    }
    request.range = PageRangeSpec::All;
    request.snapshot = snapshot(vec![]);
    assert!(matches!(
        engine.preflight(&request),
        Err(ExportError::Range(_))
    ));
}

#[test]
fn png_precheck_rejects_invalid_dpi_geometry_and_excessive_allocation() {
    let dir = tempdir().unwrap();
    let engine = ExportEngine::new();
    let mut request = job(dir.path(), ExportFormat::Png { dpi: 145 });
    assert!(matches!(
        engine.preflight(&request),
        Err(ExportError::Dpi(145))
    ));
    request.format = ExportFormat::Png { dpi: 600 };
    for (w, h) in [(0., 1.), (1., 1e100), (5_000., 1.), (2_000., 2_000.)] {
        request.snapshot = snapshot(vec![page(1., 1., [0; 4]), page(w, h, [0; 4])]);
        assert!(matches!(
            engine.preflight(&request),
            Err(ExportError::Dimensions(2))
        ));
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn previous_requires_exact_lease_epoch_order_count_and_time() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let engine = ExportEngine::new();
    let mut request = job(dir.path(), ExportFormat::Svg);
    let current = BuildId::new(7, 43);
    let previous =
        |requested, confirmed, page_count, compiled_at_unix_ms| ExportVersion::ConfirmedPrevious {
            requested,
            requested_sequence: 3,
            confirmed,
            confirmed_sequence: 2,
            page_count,
            compiled_at_unix_ms,
        };
    for invalid in [
        ExportVersion::Current {
            id: current,
            sequence: 2,
        },
        ExportVersion::Current {
            id: BUILD,
            sequence: 1,
        },
        ExportVersion::Current {
            id: BuildId::new(6, 42),
            sequence: 2,
        },
        previous(BuildId::new(8, 43), BUILD, 3, 1_753_000_000_000),
        previous(BuildId::new(7, 41), BUILD, 3, 1_753_000_000_000),
        previous(current, BuildId::new(7, 41), 3, 1_753_000_000_000),
        previous(current, BUILD, 2, 1_753_000_000_000),
        previous(current, BUILD, 3, 1_753_000_000_001),
        previous(current, BUILD, 3, 0),
        previous(current, BUILD, 3, u64::MAX),
    ] {
        request.version = invalid;
        assert!(matches!(engine.submit(&request), Err(ExportError::Version)));
    }
    request.version = previous(current, BUILD, 3, 1_753_000_000_000);
    let handle = engine.submit(&request).unwrap();
    assert!(
        matches!(handle.result.recv_timeout(TIMEOUT).unwrap(), ExportOutcome::Completed { files } if files.len() == 3)
    );
    let final_event = handle.progress.try_recv().unwrap();
    assert_eq!(final_event.build_id, BUILD);
    assert_eq!(final_event.job_id, 1428);
    assert_eq!(final_event.completed_files, 3);
    assert_eq!(final_event.stage, ExportStage::Finalizing);
}

#[test]
fn failed_refresh_allows_only_exact_earlier_success_on_same_build() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Svg);
    let previous = |requested_sequence, confirmed_sequence| ExportVersion::ConfirmedPrevious {
        requested: BUILD,
        requested_sequence,
        confirmed: BUILD,
        confirmed_sequence,
        page_count: 3,
        compiled_at_unix_ms: 1_753_000_000_000,
    };
    for invalid in [previous(2, 2), previous(1, 2), previous(3, 1)] {
        request.version = invalid;
        assert!(matches!(
            ExportEngine::new().submit(&request),
            Err(ExportError::Version)
        ));
    }
    request.version = previous(3, 2);
    let files = completed(request);
    assert_eq!(files.len(), 3);
    assert!(
        files
            .iter()
            .all(|path| std::fs::read_to_string(path).unwrap().contains("<svg"))
    );
}

#[test]
fn inconsistent_page_index_and_error_diagnostics_are_rejected() {
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Svg);
    let engine = ExportEngine::new();
    let original = request.snapshot.clone();
    Arc::make_mut(&mut request.snapshot).pages = Arc::new(PageIndex::default());
    assert!(matches!(
        engine.preflight(&request),
        Err(ExportError::Document)
    ));
    request.snapshot = original;
    Arc::make_mut(&mut request.snapshot).diagnostics =
        Arc::from([typeditor_core::contracts::DiagnosticItem {
            file_path: None,
            severity: Severity::Error,
            line: None,
            col: None,
            byte_range: None,
            message: "failed build".into(),
            hints: vec![],
        }]);
    assert!(matches!(
        engine.preflight(&request),
        Err(ExportError::Document)
    ));
}

#[test]
fn preview_approves_only_exact_conflicts_before_any_file_is_written() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Svg);
    let engine = ExportEngine::new();
    let files = [1, 2, 3].map(|n| dir.path().join(format!("book-{n}.svg")));
    fs::write(&files[1], b"old").unwrap();
    let preview = engine.preflight(&request).unwrap();
    assert_eq!(preview.files, files);
    assert_eq!(preview.conflicts, [files[1].clone()]);
    assert!(failed(request.clone()).contains("book-2.svg"));
    assert!(!files[0].exists());
    request.overwrite = Arc::from([files[0].clone(), files[1].clone()]);
    assert!(failed(request.clone()).contains("approvals"));
    request.overwrite = preview.conflicts.into();
    fs::write(&files[2], b"new").unwrap();
    assert!(failed(request.clone()).contains("book-3.svg"));
    assert_eq!(fs::read(&files[1]).unwrap(), b"old");
    assert_eq!(fs::read(&files[2]).unwrap(), b"new");
    assert!(!files[0].exists());
    request.overwrite = engine.preflight(&request).unwrap().conflicts.into();
    assert_eq!(completed(request), files);
    assert!(
        files
            .iter()
            .all(|path| fs::read_to_string(path).unwrap().contains("<svg"))
    );
}

#[test]
fn late_conflict_keeps_completed_page_count_and_cleans_up() {
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Svg);
    let first = dir.path().join("book-1.svg");
    let second = dir.path().join("book-2.svg");
    fs::write(&first, b"approved").unwrap();
    request.overwrite = Arc::from([first.clone()]);
    let preview = ExportEngine::new().preflight(&request).unwrap();
    fs::write(&second, b"concurrent writer").unwrap();
    let mut worker = Worker::new(request.job_id, request.snapshot.id);
    let err = worker.write_files(&request, &(1..=3), preview).unwrap_err();
    assert!(err.to_string().contains("book-2.svg"));
    assert_eq!(worker.event.completed_files, 1);
    assert!(fs::read_to_string(first).unwrap().contains("<svg"));
    assert_eq!(fs::read(second).unwrap(), b"concurrent writer");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn encoders_report_real_write_failure_with_destination_path() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("read-only");
    fs::write(&path, b"original").unwrap();
    let mut read_only = fs::File::open(&path).unwrap();
    for format in [
        ExportFormat::Png { dpi: 144 },
        ExportFormat::Svg,
        ExportFormat::default(),
    ] {
        let request = job(dir.path(), format);
        let worker = Worker::new(request.job_id, request.snapshot.id);
        let document = &request.snapshot.doc;
        let err = match format {
            ExportFormat::Pdf { pdf_standard } => {
                let data = encode::pdf(document, &(1..=3), pdf_standard).unwrap();
                encode::write_data(&data, &mut read_only, &path, &worker.cancelled)
            }
            ExportFormat::Png { dpi } => encode::Image::Png(dpi).write(
                &document.pages()[0],
                1,
                &mut read_only,
                &path,
                &worker.cancelled,
            ),
            ExportFormat::Svg => encode::Image::Svg.write(
                &document.pages()[0],
                1,
                &mut read_only,
                &path,
                &worker.cancelled,
            ),
        }
        .unwrap_err();
        assert!(matches!(err, ExportError::Output { path: p, .. } if p == path));
    }
    assert_eq!(fs::read(path).unwrap(), b"original");
}

#[test]
fn competing_creation_during_encoding_is_never_overwritten() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("target.pdf");
    let mut temp = output::create(&path).unwrap();
    temp.write_all(b"our data").unwrap();
    fs::write(&path, b"other process").unwrap();
    assert!(output::publish(temp, &path, false, &AtomicBool::new(false)).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"other process");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn cancellation_after_writing_removes_temp_and_keeps_approved_original() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("book-2.png");
    fs::write(&path, b"old").unwrap();
    let mut temp = output::create(&path).unwrap();
    temp.write_all(b"partial page").unwrap();
    let result = output::publish(temp, &path, true, &AtomicBool::new(true));
    assert!(matches!(result, Err(ExportError::Cancelled)));
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn single_flight_cancel_mid_job_and_resume_without_leaking_files_or_lease() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Png { dpi: 144 });
    request.snapshot = snapshot(vec![page(144., 144., [0; 4]); 100]);
    let engine = ExportEngine::new();
    let next = job(dir.path(), ExportFormat::Svg);
    let handle = engine.submit(&request).unwrap();
    assert_eq!(handle.progress.capacity(), Some(1));
    assert!(matches!(
        ExportEngine::new().submit(&next),
        Err(ExportError::Busy)
    ));
    assert_sole_owner(&next);
    let reported = loop {
        let event = handle.progress.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(event.build_id, BUILD);
        if event.completed_files > 0 {
            assert_eq!(event.total_files, Some(100));
            break event.completed_files;
        }
    };
    handle.cancel();
    let result = handle.result.recv_timeout(TIMEOUT).unwrap();
    let ExportOutcome::Cancelled { completed_files } = result else {
        panic!("{result:?}")
    };
    assert!((reported..100).contains(&completed_files));
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        completed_files as usize
    );
    for number in 1..=completed_files {
        let file = dir.path().join(format!("book-{number}.png"));
        assert!(fs::read(file).unwrap().ends_with(b"IEND\xaeB`\x82"));
    }
    assert_background_retirement(request);
    assert_eq!(completed(next).len(), 3);
}

fn assert_sole_owner(request: &ExportJobRequest) {
    assert_eq!(Arc::strong_count(&request.snapshot), 1);
    assert_eq!(Arc::strong_count(&request.snapshot.doc), 1);
}

// The only strong references are the original request and its nested doc.
// A standalone caller can retire both on the owning background thread.
fn assert_background_retirement(request: ExportJobRequest) {
    assert_sole_owner(&request);
    let snapshot = Arc::downgrade(&request.snapshot);
    let document = Arc::downgrade(&request.snapshot.doc);
    let caller = thread::current().id();
    thread::spawn(move || {
        assert_ne!(thread::current().id(), caller);
        assert_sole_owner(&request);
        drop(request);
        assert!(snapshot.upgrade().is_none());
        assert!(document.upgrade().is_none());
    })
    .join()
    .unwrap();
}

#[test]
fn rejected_requests_stay_with_owner_without_a_retirement_backlog() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::Svg);
    request.snapshot = snapshot(vec![page(72., 72., [0; 4]); 3000]);
    request.range = PageRangeSpec::Current(3001);
    let engine = ExportEngine::new();
    for _ in 0..100 {
        assert!(matches!(
            engine.submit(&request),
            Err(ExportError::Range(_))
        ));
        assert_sole_owner(&request);
    }
    request.range = PageRangeSpec::Current(3000);
    // Hold the real process-wide slot at the worker startup boundary.
    let failure = ExportEngine::submit_with(&request, || {
        assert_sole_owner(&request);
        for _ in 0..100 {
            assert!(matches!(engine.submit(&request), Err(ExportError::Busy)));
            assert_sole_owner(&request);
        }
        Err(io::Error::other("thread startup failure"))
    });
    assert!(matches!(failure, Err(ExportError::Spawn(_))));
    assert_background_retirement(request);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert_eq!(completed(job(dir.path(), ExportFormat::Svg)).len(), 3);
}

#[test]
fn preflight_and_sequential_jobs_reuse_one_bounded_worker() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let request = job(dir.path(), ExportFormat::Svg);
    ExportEngine::new().preflight(&request).unwrap();
    let channel = Job::channel().unwrap();
    assert_eq!(channel.capacity(), Some(1));
    assert_eq!(completed(request).len(), 3);
    assert_eq!(completed(job(dir.path(), ExportFormat::default())).len(), 1);
    assert!(channel.same_channel(&Job::channel().unwrap()));
    assert!(channel.is_empty());
}

#[test]
fn paged_startup_rejects_latex_submission() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let paged = job(dir.path(), ExportFormat::Svg);
    let latex = LatexExportRequest::default();
    let engine = ExportEngine::new();

    let paged_start = ExportEngine::submit_with(&paged, || {
        assert!(matches!(
            engine.submit_latex(&latex),
            Err(ExportError::Busy)
        ));
        Err(io::Error::other("paged startup failure"))
    });
    assert!(matches!(paged_start, Err(ExportError::Spawn(_))));
    assert_sole_owner(&paged);
    assert_eq!(completed(paged).len(), 3);
}

#[test]
fn latex_startup_rejects_paged_submission() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let paged = job(dir.path(), ExportFormat::Svg);
    let latex = LatexExportRequest {
        main_source: Arc::from("= Title"),
        output_path: dir.path().join("book.tex"),
        ..Default::default()
    };
    let engine = ExportEngine::new();

    // The incomplete source request must reach startup without source validation.
    let latex_start = ExportEngine::submit_latex_with(&latex, || {
        assert_eq!(Arc::strong_count(&latex.main_source), 1);
        assert!(matches!(engine.submit(&paged), Err(ExportError::Busy)));
        assert_sole_owner(&paged);
        Err(io::Error::other("LaTeX startup failure"))
    });
    assert!(matches!(latex_start, Err(ExportError::Spawn(_))));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert_eq!(completed(paged).len(), 3);
}

#[test]
fn disconnected_worker_releases_only_its_clone_and_unreserves_slot() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let request = job(dir.path(), ExportFormat::Svg);
    let failure = ExportEngine::submit_with(&request, || Ok(bounded(1).0));
    assert!(matches!(failure, Err(ExportError::Spawn(_))));
    assert_sole_owner(&request);
    let handle = ExportEngine::new().submit(&request).unwrap();
    assert!(matches!(
        handle.result.recv_timeout(TIMEOUT).unwrap(),
        ExportOutcome::Completed { .. }
    ));
    assert_background_retirement(request);
}

#[test]
fn filesystem_errors_have_path_and_clean_up_temporary_files() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = job(dir.path(), ExportFormat::default());
    request.output_path = dir.path().join("missing").join("book.pdf");
    assert!(failed(request.clone()).contains("missing"));
    request.output_path = dir.path().join("blocked.pdf");
    fs::create_dir(&request.output_path).unwrap();
    let mut temp = output::create(&request.output_path).unwrap();
    temp.write_all(b"data").unwrap();
    assert!(output::publish(temp, &request.output_path, false, &AtomicBool::new(false)).is_err());
    assert!(failed(request).contains("blocked.pdf"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn parallel_image_ranges_publish_in_physical_order_with_exact_totals() {
    let _guard = ENGINE.lock();
    for (format, ext) in [
        (ExportFormat::Png { dpi: 144 }, "png"),
        (ExportFormat::Svg, "svg"),
    ] {
        let dir = tempdir().unwrap();
        let mut request = job(dir.path(), format);
        request.snapshot = snapshot((1..=16).map(|n| page(f64::from(n), 10., [0; 4])).collect());
        request.range = PageRangeSpec::Range { start: 2, end: 15 };
        let handle = ExportEngine::new().submit(&request).unwrap();
        let outcome = handle.result.recv_timeout(TIMEOUT).unwrap();
        let ExportOutcome::Completed { files } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(files.len(), 14);
        for (number, path) in (2..=15).zip(&files) {
            assert_eq!(path, &dir.path().join(format!("book-{number}.{ext}")));
            let bytes = fs::read(path).unwrap();
            if ext == "png" {
                assert_eq!(
                    png::Decoder::new(Cursor::new(bytes))
                        .read_info()
                        .unwrap()
                        .info()
                        .width,
                    number * 2
                );
            } else {
                assert!(String::from_utf8(bytes).unwrap().contains("<svg"));
            }
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 14);
        let progress = handle.progress.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(progress.stage, ExportStage::Finalizing);
        assert_eq!(
            (progress.completed_files, progress.total_files),
            (14, Some(14))
        );
    }
}

#[test]
fn second_encoder_can_finish_first_and_cancel_before_ordered_publication() {
    for (format, image) in [
        (ExportFormat::Png { dpi: 144 }, encode::Image::Png(144)),
        (ExportFormat::Svg, encode::Image::Svg),
    ] {
        let dir = tempdir().unwrap();
        let request = job(dir.path(), format);
        let mut worker = Worker::new(request.job_id, request.snapshot.id);
        let progress = worker.stale.clone();
        let cancelled = worker.cancelled.clone();
        let files = output::inspect(&request, 1..=3, &cancelled).unwrap().files;
        let (prepared, second) = bounded(1);
        let result = worker.write_images(&files, &HashSet::new(), |i| {
            let path = &files[i];
            let mut temp = output::create(path)?;
            image.write(
                &request.snapshot.doc.pages()[i],
                i as u32 + 1,
                &mut temp,
                path,
                &cancelled,
            )?;
            match i {
                0 => second.recv_timeout(TIMEOUT).unwrap(),
                1 => {
                    // The first encoder is blocked until another real image is
                    // ready. Hold this second temporary until page 1 commits.
                    assert!(files.iter().all(|p| !p.exists()));
                    prepared.send(()).unwrap();
                    loop {
                        let event = progress.recv_timeout(TIMEOUT).unwrap();
                        if event.completed_files == 1 {
                            assert_eq!(event.total_files, Some(3));
                            break;
                        }
                    }
                    cancelled.store(true, Ordering::Release);
                }
                _ => {}
            }
            Ok(temp)
        });
        assert!(matches!(result, Err(ExportError::Cancelled)));
        assert_eq!(worker.event.completed_files, 1);
        assert!(files[0].exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
