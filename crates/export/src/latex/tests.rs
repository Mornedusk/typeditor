use crate::{
    LatexExportRequest,
    contracts::{ExportOutcome, ExportStage},
    engine::{
        ExportEngine, Job,
        tests::{ENGINE, TIMEOUT},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::tempdir;
use typeditor_core::contracts::BuildId;

const CHART: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
const REFERENCES: &str = r#"
@article{used,
  title = {An Observable Result},
  file = {private-used.pdf},
}
@article{other,
  title = {A Different Result},
  file = {private-other.pdf},
}
"#;

fn request(root: &Path, source: &str) -> LatexExportRequest {
    let source_root = root.join("source");
    let output_dir = root.join("export");
    fs::create_dir(&source_root).unwrap();
    fs::create_dir(&output_dir).unwrap();
    LatexExportRequest {
        job_id: 73,
        build_id: BuildId::new(4, 19),
        main_source: Arc::from(source),
        source_root,
        main_path: PathBuf::from("main.typ"),
        output_path: output_dir.join("paper.tex"),
        ..Default::default()
    }
}

fn run(request: &LatexExportRequest) -> ExportOutcome {
    ExportEngine::new()
        .submit_latex(request)
        .unwrap()
        .result
        .recv_timeout(TIMEOUT)
        .unwrap()
}

fn failure_before_publication(outcome: ExportOutcome) -> String {
    match outcome {
        ExportOutcome::Failed {
            completed_files: 0,
            message,
        } => message,
        unexpected => panic!("{unexpected:?}"),
    }
}

fn entries(dir: &Path) -> BTreeSet<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

#[test]
fn academic_source_exports_document_bibliography_assets_and_progress() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(
        dir.path(),
        r#"
#set document(title: [An Experiment])
= Results <results>
As shown in @used, $x^2 + 1$ is positive. See @results.
#figure(image("figures/plot.png"), caption: [Observed values]) <observations>
#bibliography("refs.bib")
"#,
    );
    request.options.bundle_assets = true;
    request.options.bundle_slim_bib = true;
    let plot = Path::new("figures").join("plot.png");
    let mut pixels = Vec::new();
    let mut encoder = png::Encoder::new(&mut pixels, 1, 1);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut image = encoder.write_header().unwrap();
    image.write_image_data(&[0]).unwrap();
    image.finish().unwrap();
    fs::create_dir(request.source_root.join("figures")).unwrap();
    fs::write(request.source_root.join(&plot), &pixels).unwrap();
    fs::write(request.source_root.join("refs.bib"), REFERENCES).unwrap();

    let output = request.output_path.parent().unwrap();
    let bib = output.join("paper-slim.bib");
    let exported_plot = output.join(plot);
    let engine = ExportEngine::new();
    let preview = engine.preflight_latex(&request).unwrap();
    assert_eq!(
        preview.files,
        [
            request.output_path.clone(),
            bib.clone(),
            exported_plot.clone()
        ]
    );
    assert!(preview.conflicts.is_empty());
    assert!(entries(output).is_empty());

    let handle = engine.submit_latex(&request).unwrap();
    assert_eq!(
        handle.result.recv_timeout(TIMEOUT).unwrap(),
        ExportOutcome::Completed {
            files: preview.files,
        }
    );
    let progress = handle.progress.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(progress.job_id, request.job_id);
    assert_eq!(progress.build_id, request.build_id);
    assert_eq!(progress.stage, ExportStage::Finalizing);
    assert_eq!(progress.completed_files, 3);
    assert_eq!(progress.total_files, Some(3));

    let tex = fs::read_to_string(&request.output_path).unwrap();
    for expected in [
        r"\documentclass{article}",
        r"\begin{document}",
        r"\title{An Experiment}",
        r"\section{Results}",
        r"\label{results}",
        r"\ref{results}",
        r"\cite{used}",
        r"\begin{figure}",
        r"\includegraphics{figures/plot.png}",
        r"\caption{Observed values}",
        r"\label{observations}",
        r"\bibliography{paper-slim}",
        r"\end{document}",
    ] {
        assert!(tex.contains(expected), "missing {expected:?} in {tex}");
    }
    assert!(tex.contains("$x^2 + 1$"), "{tex}");
    let bib = fs::read_to_string(bib).unwrap();
    assert!(bib.contains("@article{used,") && bib.contains("An Observable Result"));
    assert!(!bib.contains("private-used.pdf") && !bib.contains("@article{other,"));
    assert_eq!(fs::read(exported_plot).unwrap(), pixels);
}

#[test]
fn inline_sources_override_disk_and_supply_missing_project_files() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(
        dir.path(),
        r#"
Source citation @used.
#image("missing.svg")
#figure(image("chart.svg"), caption: [Chart])
#image("chart.svg")
#bibliography("refs.bib")
"#,
    );
    let chapter = request.source_root.join("chapter");
    fs::create_dir(&chapter).unwrap();
    request.main_path = chapter.join("main.typ");
    fs::write(&request.main_path, "stale disk main").unwrap();
    fs::write(chapter.join("chart.svg"), b"stale disk image").unwrap();
    fs::write(
        chapter.join("refs.bib"),
        "@article{other, title={Stale disk bib}}",
    )
    .unwrap();
    request.options.bundle_assets = true;
    request.options.bundle_slim_bib = true;
    request.options.strip_private_bib_fields = false;
    request.options.full_document = false;
    request.cited_keys = Arc::from([String::from("other")]);
    let chart = Path::new("chapter").join("chart.svg");
    let missing = Path::new("chapter").join("missing.svg");
    request.asset_sources = Arc::new(BTreeMap::from([
        (chart.clone(), Arc::from(CHART)),
        (missing.clone(), Arc::from(CHART)),
    ]));
    request.bibliography_sources = Arc::new(BTreeMap::from([(
        Path::new("chapter").join("refs.bib"),
        Arc::from(REFERENCES),
    )]));

    let output = request.output_path.parent().unwrap();
    let bib = output.join("paper-slim.bib");
    let chart = output.join(chart);
    let missing = output.join(missing);
    let preview = ExportEngine::new().preflight_latex(&request).unwrap();
    assert_eq!(
        preview.files,
        [
            request.output_path.clone(),
            bib.clone(),
            chart.clone(),
            missing.clone()
        ]
    );
    assert_eq!(
        run(&request),
        ExportOutcome::Completed {
            files: preview.files,
        }
    );
    let tex = fs::read_to_string(&request.output_path).unwrap();
    assert!(tex.contains("Source citation"), "{tex}");
    assert!(!tex.contains(r"\documentclass"), "{tex}");
    assert!(
        tex.contains("chapter/chart.svg") && tex.contains("chapter/missing.svg"),
        "{tex}"
    );
    assert_eq!(fs::read(chart).unwrap(), CHART);
    assert_eq!(fs::read(missing).unwrap(), CHART);
    let bib = fs::read_to_string(bib).unwrap();
    assert!(bib.contains("@article{other,") && bib.contains("A Different Result"));
    assert!(bib.contains("private-other.pdf"));
    assert!(!bib.contains("@article{used,"));
}

#[test]
fn bibliography_array_merges_disk_and_overridden_sources_once() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(
        dir.path(),
        r#"
See @used and @local.
#bibliography(("a-refs.bib", "b-overrides.bib", "./a-refs.bib"))
"#,
    );
    request.options.bundle_slim_bib = true;
    fs::write(request.source_root.join("a-refs.bib"), REFERENCES).unwrap();
    fs::write(
        request.source_root.join("b-overrides.bib"),
        "@article{local, title={On Disk}}",
    )
    .unwrap();
    request.bibliography_sources = Arc::new(BTreeMap::from([(
        PathBuf::from("b-overrides.bib"),
        Arc::from("@article{local, title={Inline Revision}, owner={private-owner}}"),
    )]));

    let bib = request.output_path.with_file_name("paper-slim.bib");
    assert_eq!(
        run(&request),
        ExportOutcome::Completed {
            files: vec![request.output_path.clone(), bib.clone()],
        }
    );
    let bib = fs::read_to_string(bib).unwrap();
    assert_eq!(bib.matches("@article{used,").count(), 1, "{bib}");
    assert_eq!(bib.matches("@article{local,").count(), 1, "{bib}");
    assert!(
        bib.contains("An Observable Result") && bib.contains("Inline Revision"),
        "{bib}"
    );
    for excluded in [
        "@article{other,",
        "On Disk",
        "private-used.pdf",
        "private-owner",
    ] {
        assert!(!bib.contains(excluded), "unexpected {excluded:?} in {bib}");
    }
    let tex = fs::read_to_string(&request.output_path).unwrap();
    assert!(
        tex.contains(r"\cite{used}") && tex.contains(r"\cite{local}"),
        "{tex}"
    );
    assert_eq!(tex.matches(r"\bibliography{").count(), 1, "{tex}");
    assert!(tex.contains(r"\bibliography{paper-slim}"), "{tex}");
}

#[test]
fn malformed_bibliography_fails_before_publishing_any_output() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(
        dir.path(),
        r#"
See @used.
#image("chart.svg")
#bibliography(("a-refs.bib", "b-broken.bib"))
"#,
    );
    request.options.bundle_slim_bib = true;
    request.options.bundle_assets = true;
    fs::write(request.source_root.join("a-refs.bib"), REFERENCES).unwrap();
    fs::write(
        request.source_root.join("b-broken.bib"),
        "@article{broken, title={Unclosed",
    )
    .unwrap();
    fs::write(request.source_root.join("chart.svg"), CHART).unwrap();

    let preview = ExportEngine::new().preflight_latex(&request).unwrap();
    assert_eq!(preview.files.len(), 3);
    let failure = failure_before_publication(run(&request));
    assert!(failure.contains("b-broken.bib"), "{failure}");
    assert!(entries(request.output_path.parent().unwrap()).is_empty());
}

#[test]
fn conflict_approval_must_match_current_targets_before_any_publication() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(
        dir.path(),
        "@used\n#image(\"chart.svg\")\n#bibliography(\"refs.bib\")",
    );
    request.options.bundle_assets = true;
    request.options.bundle_slim_bib = true;
    fs::write(request.source_root.join("chart.svg"), CHART).unwrap();
    fs::write(request.source_root.join("refs.bib"), REFERENCES).unwrap();

    let output = request.output_path.parent().unwrap().to_path_buf();
    let bib = output.join("paper-slim.bib");
    let chart = output.join("chart.svg");
    fs::write(&request.output_path, b"old tex").unwrap();
    let engine = ExportEngine::new();
    let confirmed = engine.preflight_latex(&request).unwrap();
    assert_eq!(confirmed.conflicts, [request.output_path.clone()]);
    request.overwrite = confirmed.conflicts.into();

    fs::write(&bib, b"new conflict").unwrap();
    let changed = engine.preflight_latex(&request).unwrap();
    assert_eq!(
        changed.conflicts,
        [request.output_path.clone(), bib.clone()]
    );
    let failure = failure_before_publication(run(&request));
    assert!(
        failure.contains("replacement was not approved"),
        "{failure}"
    );
    assert_eq!(
        entries(&output),
        BTreeSet::from([request.output_path.clone(), bib.clone()])
    );
    assert_eq!(fs::read(&request.output_path).unwrap(), b"old tex");
    assert_eq!(fs::read(&bib).unwrap(), b"new conflict");

    request.overwrite = changed.conflicts.into();
    fs::remove_file(&bib).unwrap();
    let failure = failure_before_publication(run(&request));
    assert!(failure.contains("overwrite approvals changed"), "{failure}");
    assert_eq!(
        entries(&output),
        BTreeSet::from([request.output_path.clone()])
    );
    assert_eq!(fs::read(&request.output_path).unwrap(), b"old tex");

    fs::write(&bib, b"old bib").unwrap();
    fs::write(&chart, b"old chart").unwrap();
    let confirmed = engine.preflight_latex(&request).unwrap();
    assert_eq!(
        confirmed.conflicts,
        [request.output_path.clone(), bib.clone(), chart.clone()]
    );
    request.overwrite = confirmed.conflicts.into();
    assert_eq!(
        run(&request),
        ExportOutcome::Completed {
            files: confirmed.files,
        }
    );
    assert_eq!(fs::read(chart).unwrap(), CHART);
    assert!(fs::read_to_string(bib).unwrap().contains("@article{used,"));
    assert!(
        fs::read_to_string(&request.output_path)
            .unwrap()
            .contains(r"\cite{used}")
    );
}

#[test]
fn malformed_source_fails_without_files_and_worker_accepts_next_request() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(dir.path(), "#figure(image(\"chart.svg\"\n");
    let engine = ExportEngine::new();
    assert!(engine.preflight_latex(&request).is_err());
    let worker = Job::channel().unwrap();
    let failure = failure_before_publication(run(&request));
    assert!(failure.contains("invalid Typst syntax"), "{failure}");
    assert!(entries(request.output_path.parent().unwrap()).is_empty());

    request.main_source = Arc::from("= Recovered");
    assert_eq!(
        run(&request),
        ExportOutcome::Completed {
            files: vec![request.output_path.clone()],
        }
    );
    assert!(worker.same_channel(&Job::channel().unwrap()));
    assert!(
        fs::read_to_string(&request.output_path)
            .unwrap()
            .contains(r"\section{Recovered}")
    );
}

#[test]
fn cancelling_after_bundle_progress_keeps_only_published_dependencies() {
    let _guard = ENGINE.lock();
    let dir = tempdir().unwrap();
    let mut request = request(dir.path(), "");
    request.options.bundle_assets = true;
    request.options.bundle_slim_bib = true;
    fs::write(request.source_root.join("refs.bib"), REFERENCES).unwrap();
    let mut source = String::from("@used\n#bibliography(\"refs.bib\")\n");
    let mut assets = BTreeMap::new();
    // Exercise a series of actual atomic writes so the receiver can cancel
    // between publications even though the progress channel keeps one event.
    const ASSET_COUNT: u32 = 512;
    let chart: Arc<[u8]> = Arc::from(CHART);
    for index in 0..ASSET_COUNT {
        let file = format!("chart-{index:03}.svg");
        writeln!(source, "#image(\"{file}\")").unwrap();
        assets.insert(PathBuf::from(file), chart.clone());
    }
    request.main_source = Arc::from(source);
    request.asset_sources = Arc::new(assets);

    let engine = ExportEngine::new();
    let preview = engine.preflight_latex(&request).unwrap();
    let handle = engine.submit_latex(&request).unwrap();
    let observed = loop {
        let event = handle.progress.recv_timeout(TIMEOUT).unwrap();
        if event.completed_files > 0 {
            handle.cancel();
            assert_eq!(event.total_files, Some(ASSET_COUNT + 2));
            assert_eq!(event.stage, ExportStage::Writing);
            break event.completed_files;
        }
    };
    let outcome = handle.result.recv_timeout(TIMEOUT).unwrap();
    let ExportOutcome::Cancelled { completed_files } = outcome else {
        panic!("{outcome:?}");
    };
    assert!((observed..=ASSET_COUNT + 1).contains(&completed_files));
    let published = &preview.files[1..=completed_files as usize];
    assert_eq!(
        entries(request.output_path.parent().unwrap()),
        published.iter().cloned().collect::<BTreeSet<_>>()
    );
    let (bib, assets) = published.split_first().unwrap();
    assert!(fs::read_to_string(bib).unwrap().contains("@article{used,"));
    for path in assets {
        assert_eq!(fs::read(path).unwrap(), CHART);
    }
}
