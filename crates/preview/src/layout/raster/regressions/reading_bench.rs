//! Run in a fresh process for each document and DPI. For example, in PowerShell
//! set `$env:TYPEDITOR_READING_DOC = 'pdf'` and `$env:TYPEDITOR_READING_DPI = '100'`,
//! then run `cargo test --release --locked -p typeditor-preview --features canvas
//! layout::raster::regressions::reading_bench::reading_viewport_release -- --exact --ignored --nocapture`.
//! Repeat with `pdf` and `text` at `100`, `125`, and `150`. Redirect each run to
//! its own log. Repeat the same matrix on both revisions on the same machine.
//! Worker timing excludes scheduler admission, compilation, and indexing. Ready
//! timing includes admission and delivery to the foreground, through BGRA promotion.
//! The GPU statistics are the engine's logical upload charges, without a window.

use super::{grid_pdf, pdf_assets::PdfAssetStats, *};
use crate::{
    contracts::{ReadyRaster, RenderDemand, VisiblePage},
    layout::{RenderEngine, RenderStats, dpi_bucket},
};
use crossbeam_channel::Receiver;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use typeditor_core::contracts::{BuildId, PageIndex, PageMeta, PreviewSnapshot, ViewEpoch};
use typst::diag::FileError;

const PDF_PAGES: u32 = 22;
const TEXT_PAGES: u32 = 3000;
const TEXT_SAMPLES: u32 = 25;
const TIMEOUT: Duration = Duration::from_secs(60);

struct Book {
    fixture: Fixture,
    pdfs: HashMap<FileId, Bytes>,
}

impl World for Book {
    fn main(&self) -> FileId {
        self.fixture.main()
    }
    fn library(&self) -> &LazyHash<Library> {
        self.fixture.library()
    }
    fn book(&self) -> &LazyHash<FontBook> {
        self.fixture.book()
    }
    fn font(&self, index: usize) -> Option<Font> {
        self.fixture.font(index)
    }
    fn today(&self, offset: Option<TimeDelta>) -> Option<Datetime> {
        self.fixture.today(offset)
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        self.fixture.source(id)
    }
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.pdfs
            .get(&id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(id.vpath().get_without_slash().into()))
    }
}

fn file_id(name: &str) -> FileId {
    RootedPath::new(VirtualRoot::Project, VirtualPath::new(name).unwrap()).intern()
}

fn pdf_book() -> (String, HashMap<FileId, Bytes>, usize) {
    let mut source = String::from(
        "#set page(width: 600pt, height: 460pt, margin: 24pt, fill: white)\n\
         #set text(size: 11pt)\n",
    );
    let mut pdfs = HashMap::new();
    let mut encoded_bytes = 0;
    for page in 1..=PDF_PAGES {
        let left = 2 * page - 1;
        let right = 2 * page;
        for id in [left, right] {
            // Crop the survey grid to a 320×200 view box without moving the
            // xref offsets. All 44 unique 1024×640 surfaces fit the base cache.
            let pdf = String::from_utf8(grid_pdf(1 + id as usize % 2, id as f32 / 100.))
                .unwrap()
                .replace("/MediaBox [0 0 320 240]", "/MediaBox [0 0 320 200]");
            encoded_bytes += pdf.len();
            pdfs.insert(
                file_id(&format!("survey-{id}.pdf")),
                Bytes::from_string(pdf),
            );
        }
        if page > 1 {
            source.push_str("#pagebreak()\n");
        }
        writeln!(
            source,
            r#"= Survey sheet {page}
Visible contour grids, reference and comparison panels. Calibration $ y = x^2 + {page} $.
#grid(columns: (1fr, 1fr), gutter: 12pt,
  image("survey-{left}.pdf", width: 250pt), image("survey-{right}.pdf", width: 250pt),
  image("survey-{right}.pdf", width: 250pt), image("survey-{left}.pdf", width: 250pt),
)"#,
        )
        .unwrap();
    }
    assert_eq!(pdfs.len(), PDF_PAGES as usize * 2);
    (source, pdfs, encoded_bytes)
}

fn text_book() -> String {
    format!(
        r#"#set page(width: 595pt, height: 842pt, margin: 28pt, fill: white)
#set text(size: 10pt)
#for record in range(1, {end}) {{
  if record > 1 {{ pagebreak() }}
  heading(level: 1)[Survey record #record]
  for row in range(1, 25) {{
    block(height: 30pt, spacing: 0pt)[
      *Record #record / station #row.* Checked bearings, reference markers, and instrument drift. \
      Correction and residual estimate $ r_#row = sum_(k=1)^n k^2 / (1 + x^2) + sqrt(1 + #row) $.
    ]
  }}
}}"#,
        end = TEXT_PAGES + 1,
    )
}

fn compile_book(source: String, pdfs: HashMap<FileId, Bytes>) -> Arc<PreviewSnapshot> {
    let fonts: Vec<_> = typst_assets::fonts()
        .flat_map(|data| Font::iter(Bytes::new(data)))
        .collect();
    let world = Book {
        fixture: Fixture {
            library: LazyHash::new(Library::default()),
            book: LazyHash::new(FontBook::from_fonts(&fonts)),
            fonts,
            source: Source::new(file_id("reading.typ"), source),
            asset: Bytes::new(Vec::<u8>::new()),
        },
        pdfs,
    };
    let doc = typst::compile::<PagedDocument>(&world)
        .output
        .expect("compile the reading benchmark document");
    let meta: Vec<_> = doc
        .pages()
        .iter()
        .map(|page| PageMeta {
            width_pt: page.frame.width().to_pt(),
            height_pt: page.frame.height().to_pt(),
            structural_hash: 0,
        })
        .collect();
    Arc::new(PreviewSnapshot {
        compiled_at_unix_ms: 0,
        sequence: 1,
        id: BuildId::new(1, 1),
        doc: Arc::new(doc),
        pages: Arc::new(PageIndex::new(meta).unwrap()),
        source_map: Arc::default(),
        outline: Arc::default(),
        diagnostics: Arc::default(),
        compile_ms: 0.,
        is_incremental: false,
    })
}

struct Work {
    density: f32,
    elapsed: Duration,
    pdf: PdfAssetStats,
}

// Observe the worker request without replicating its density selection or drawing.
#[derive(Default)]
struct Meter(Mutex<Option<Work>>);

impl RasterBackend for Meter {
    fn has_cold_pdf(&self, page: &Page, density: f32, assets: &PdfAssetCache) -> bool {
        TypstCpuBackend.has_cold_pdf(page, density, assets)
    }

    fn render(&self, request: RasterRequest<'_>) -> Option<(RasterKey, BgraBuffer)> {
        let RasterTarget::Main { density } = request.target else {
            panic!("speculative thumbnail in reading benchmark");
        };
        let assets = request.assets;
        let start = Instant::now();
        let result = TypstCpuBackend.render(request);
        let work = Work {
            density,
            elapsed: start.elapsed(),
            pdf: assets.stats(),
        };
        assert!(self.0.lock().unwrap().replace(work).is_none());
        result
    }
}

fn until(
    engine: &mut RenderEngine,
    wakes: &Receiver<()>,
    mut done: impl FnMut(&mut RenderEngine) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        engine.begin_frame();
        engine.pump();
        if done(engine) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "reading raster timeout: {:?}",
            engine.stats()
        );
        if !engine.needs_frame() {
            wakes
                .recv_deadline(deadline)
                .expect("reading raster worker wake");
        }
    }
}

#[derive(Default, Debug)]
struct Peaks {
    reserved: usize,
    ready: usize,
    retiring: usize,
    page_cache: usize,
    cpu_resident: usize,
    gpu_logical: usize,
}

impl Peaks {
    fn observe(&mut self, stats: RenderStats) {
        self.reserved = self.reserved.max(stats.reserved);
        self.ready = self.ready.max(stats.ready);
        self.retiring = self.retiring.max(stats.retiring);
        self.page_cache = self.page_cache.max(stats.used());
        self.cpu_resident = self.cpu_resident.max(stats.resident_cpu);
        self.gpu_logical = self.gpu_logical.max(stats.gpu_logical);
    }
}

fn acknowledge(engine: &mut RenderEngine, images: &mut HashMap<RasterKey, BgraBuffer>) {
    while let Some(key) = engine.take_retired() {
        drop(images.remove(&key));
        engine.ack_retired(key);
    }
}

fn ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.
}

fn latency(values: &mut [Duration]) -> (f64, f64, f64) {
    values.sort_unstable();
    let rank = |pct: usize| ms(values[(values.len() * pct).div_ceil(100) - 1]);
    (rank(50), rank(95), rank(99))
}

#[test]
#[ignore = "serial Release benchmark for compiled reading workloads and viewport scheduling"]
fn reading_viewport_release() {
    let kind =
        std::env::var("TYPEDITOR_READING_DOC").expect("set TYPEDITOR_READING_DOC=pdf or text");
    let dpi = std::env::var("TYPEDITOR_READING_DPI")
        .expect("set TYPEDITOR_READING_DPI=100, 125, or 150")
        .parse::<u32>()
        .expect("integer DPI percentage");
    assert!(matches!(dpi, 100 | 125 | 150));
    let scale = dpi as f32 / 100.;
    let display = (4. / 3.) * scale;
    let (source, pdfs, encoded_bytes, expected_pages, sample) = match kind.as_str() {
        "pdf" => {
            let (source, pdfs, size) = pdf_book();
            (
                source,
                pdfs,
                size,
                PDF_PAGES,
                (1..=PDF_PAGES).collect::<Vec<_>>(),
            )
        }
        "text" => (
            text_book(),
            HashMap::new(),
            0,
            TEXT_PAGES,
            (0..TEXT_SAMPLES)
                .map(|i| 1 + i * (TEXT_PAGES - 1) / (TEXT_SAMPLES - 1))
                .collect(),
        ),
        _ => panic!("TYPEDITOR_READING_DOC must be pdf or text"),
    };
    let start = Instant::now();
    let doc = compile_book(source, pdfs);
    assert_eq!(doc.doc.pages().len(), expected_pages as usize);
    eprintln!(
        "reading document={kind} dpi_pct={dpi} display_px_per_pt={display:.5} pages={expected_pages} samples={} encoded_pdf_bytes={encoded_bytes} compile_ms={:.3}",
        sample.len(),
        ms(start.elapsed()),
    );

    let meter = Arc::new(Meter::default());
    let mut engine = RenderEngine::with_backend(256, meter.clone()).unwrap();
    // A single foreground slot disables neighbor/prewarm admission. Turning off
    // prefetch in the base engine also drops the PDF asset budget to zero.
    engine.set_worker_count(1);
    let (wake, wakes) = crossbeam_channel::bounded(1);
    engine.on_output(move || match wake.try_send(()) {
        Ok(()) | Err(crossbeam_channel::TrySendError::Full(())) => (),
        Err(crossbeam_channel::TrySendError::Disconnected(())) => (),
    });
    let mut images = HashMap::new();
    engine.publish(Some(doc.clone()));
    until(&mut engine, &wakes, |engine| {
        engine.indexed() && !engine.pending()
    });
    let digests: HashSet<_> = (1..=expected_pages)
        .map(|page| engine.digest(page).unwrap())
        .collect();
    assert_eq!(
        digests.len(),
        expected_pages as usize,
        "duplicate page drawings"
    );

    let mut cold_pdf = PdfAssetStats::default();
    let mut cold_keys = HashMap::new();
    for (pass, phase) in ["cold", "warm"].into_iter().enumerate() {
        if pass == 1 {
            for &key in images.keys() {
                assert!(engine.evict(key));
            }
            acknowledge(&mut engine, &mut images);
            assert!(images.is_empty());
        }
        let mut peaks = Peaks::default();
        let mut times = Vec::with_capacity(sample.len());
        let mut worker_times = Vec::with_capacity(sample.len());
        let mut bgra_sum = 0;
        let mut bgra_single_peak = 0;
        let mut bgra_resident = 0;
        let mut last_pdf = PdfAssetStats::default();
        for (i, &page) in sample.iter().enumerate() {
            let frame = &doc.doc.pages()[(page - 1) as usize].frame;
            let region = dimensions_at(frame.size(), display).unwrap();
            let epoch = ViewEpoch((pass * sample.len() + i + 1) as u64);
            let demand = RenderDemand {
                build_id: doc.id,
                view_epoch: epoch,
                visible: Arc::new([VisiblePage {
                    page_1based: page,
                    region,
                }]),
                target_page: Some(page),
                bucket: dpi_bucket(1., f64::from(scale)),
                velocity: 0.,
                paper: PaperColorMode::Standard,
            };
            let before = engine.stats().raster_count;
            let mut ready = None;
            let start = Instant::now();
            engine.submit_viewport(demand, Default::default(), display, false);
            until(&mut engine, &wakes, |engine| {
                peaks.observe(engine.stats());
                acknowledge(engine, &mut images);
                if let Some(out) = engine.take_ready(MAX_BYTES) {
                    let elapsed = start.elapsed();
                    assert!(
                        ready.replace((out, elapsed)).is_none(),
                        "extra foreground output"
                    );
                    peaks.observe(engine.stats());
                }
                !engine.pending()
            });
            let (
                ReadyRaster {
                    build_id,
                    view_epoch,
                    page_1based,
                    key,
                    buffer,
                },
                elapsed,
            ) = ready.expect("expected a fresh viewport raster, including on the warm pass");
            let work = meter
                .0
                .lock()
                .unwrap()
                .take()
                .expect("real worker invocation");
            assert_eq!(engine.stats().raster_count, before + 1);
            assert_eq!((build_id, view_epoch, page_1based), (doc.id, epoch, page));
            assert_eq!(engine.whole_extent(page), Some(key.tile_rect));
            assert_eq!(
                dimensions_at(frame.size(), work.density),
                Some(key.tile_rect)
            );
            assert_eq!(engine.visible_tiles(page).collect::<Vec<_>>(), [key]);
            assert_eq!(engine.unresolved_native_pages().next(), None);
            let (width, height) = (buffer.width(), buffer.height());
            assert_eq!((width, height), (key.tile_rect.width, key.tile_rect.height));
            assert!(
                buffer.pixels().as_chunks::<4>().0.iter().any(|pixel| {
                    pixel[3] == 255 && pixel[..3].iter().any(|&channel| channel < 240)
                }),
                "blank viewport raster on page {page}"
            );
            if kind == "pdf" {
                let pixels = buffer.pixels().as_chunks::<4>().0;
                let width = width as usize;
                let height = height as usize;
                for (left, right) in [(width / 8, width * 3 / 8), (width * 5 / 8, width * 7 / 8)] {
                    assert!(
                        (height / 3..height * 3 / 8).any(|y| {
                            pixels[y * width + left..y * width + right]
                                .iter()
                                .any(|pixel| pixel[3] == 255 && pixel[0] < 248)
                        }),
                        "blank PDF panel on page {page}"
                    );
                }
            }
            if pass == 0 {
                assert!(cold_keys.insert(page, key).is_none());
            } else {
                assert_eq!(key, cold_keys[&page], "warm redraw changed the raster key");
            }
            let bytes = buffer.pixels().len();
            assert_eq!(key.tile_rect.byte_len(), Some(bytes));
            bgra_sum += bytes;
            bgra_single_peak = bgra_single_peak.max(bytes);
            assert!(images.insert(key, buffer).is_none());
            bgra_resident = bgra_resident.max(
                images
                    .values()
                    .map(|image| image.pixels().len())
                    .sum::<usize>(),
            );
            times.push(elapsed);
            worker_times.push(work.elapsed);
            last_pdf = work.pdf;
            eprintln!(
                "reading phase={phase} page={page} density_px_per_pt={:.5} size={width}x{height} bgra_bytes={bytes} worker_ms={:.3} ready_ms={:.3} pdf_bytes={}",
                work.density,
                ms(work.elapsed),
                ms(elapsed),
                work.pdf.bytes,
            );
        }
        eprintln!(
            "reading phase={phase} samples={} worker_ms_p50_p95_p99={:?} ready_ms_p50_p95_p99={:?} bgra_sum_bytes={bgra_sum} bgra_max_texture_bytes={bgra_single_peak} bgra_peak_resident_bytes={bgra_resident} engine_peak_bytes={peaks:?} engine_end={:?} pdf_end={last_pdf:?}",
            sample.len(),
            latency(&mut worker_times),
            latency(&mut times),
            engine.stats(),
        );
        if kind == "pdf" {
            if pass == 0 {
                assert_eq!(last_pdf.cold_pdf_renders, u64::from(PDF_PAGES) * 2);
                assert!(last_pdf.bytes > 0);
                cold_pdf = last_pdf;
            } else {
                assert_eq!(last_pdf.cold_pdf_renders, cold_pdf.cold_pdf_renders);
                assert!(last_pdf.hits >= cold_pdf.hits + u64::from(PDF_PAGES) * 2);
            }
        } else {
            assert_eq!((last_pdf.bytes, last_pdf.cold_pdf_renders), (0, 0));
        }
    }
}
