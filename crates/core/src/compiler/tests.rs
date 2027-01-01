use super::*;
use std::{collections::HashMap, path::PathBuf, sync::LazyLock};
use typst::{
    Library, LibraryExt, World,
    diag::{FileError, FileResult, SourceDiagnostic},
    foundations::{Bytes, Datetime, Duration as TimeDelta},
    layout::{Frame, FrameItem},
    text::{Font, FontBook},
    utils::LazyHash,
};
use typst_ide::IdeWorld;
use typst_kit::fonts::{FontStore, embedded};
use typst_syntax::{DiagSpan, RootedPath, Source, VirtualPath, VirtualRoot};

static LIBRARY: LazyLock<LazyHash<Library>> = LazyLock::new(|| LazyHash::new(Library::default()));
static FONTS: LazyLock<FontStore> = LazyLock::new(|| {
    let mut fonts = FontStore::new();
    fonts.extend(embedded());
    fonts
});
fn file(name: &str) -> FileId {
    RootedPath::new(VirtualRoot::Project, VirtualPath::new(name).unwrap()).intern()
}
fn build(n: u64) -> BuildId {
    BuildId::new(1, n)
}
const MAIN: &str = "main.typ";
const CHAPTER: &str = "chapters/six.typ";
const WAIT: Duration = Duration::from_secs(60);

struct Gate {
    entered: Sender<()>,
    resume: Receiver<()>,
}
impl Gate {
    fn new() -> (Self, Receiver<()>, Sender<()>) {
        let (entered, wait) = bounded(1);
        let (resume, rx) = bounded(1);
        (
            Self {
                entered,
                resume: rx,
            },
            wait,
            resume,
        )
    }
    fn block(self) {
        self.entered.send(()).unwrap();
        self.resume.recv_timeout(WAIT).unwrap()
    }
}
struct TestWorld {
    released: Option<Sender<(BuildId, String)>>,
    panic_on_source_map: bool,
    id: BuildId,
    chapter_read: Mutex<bool>,
    files: HashMap<FileId, Source>,
    gate: Mutex<Option<Gate>>,
}
impl TestWorld {
    fn new(id: BuildId, main: &str, chapter: &str, gate: Option<Gate>) -> Self {
        let files = [(MAIN, main), (CHAPTER, chapter)]
            .into_iter()
            .map(|(name, text)| {
                let id = file(name);
                (id, Source::new(id, text.into()))
            })
            .collect();
        Self {
            released: None,
            panic_on_source_map: false,
            id,
            chapter_read: Mutex::new(false),
            files,
            gate: Mutex::new(gate),
        }
    }
}
impl Drop for TestWorld {
    fn drop(&mut self) {
        if let Some(sender) = &self.released {
            let _ = sender.try_send((
                self.id,
                std::thread::current().name().unwrap_or_default().to_owned(),
            ));
        }
    }
}
impl World for TestWorld {
    fn main(&self) -> FileId {
        file(MAIN)
    }
    fn library(&self) -> &LazyHash<Library> {
        &LIBRARY
    }
    fn book(&self) -> &LazyHash<FontBook> {
        FONTS.book()
    }
    fn font(&self, i: usize) -> Option<Font> {
        FONTS.font(i)
    }
    fn today(&self, _: Option<TimeDelta>) -> Option<Datetime> {
        None
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == file(CHAPTER) {
            *self.chapter_read.lock() = true;
        }
        if let Some(g) = self.gate.lock().take() {
            g.block()
        }
        self.files
            .get(&id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(id.vpath().get_without_slash().into()))
    }
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        Ok(Bytes::from_string(self.source(id)?.text().to_string()))
    }
}
impl IdeWorld for TestWorld {
    fn upcast(&self) -> &dyn World {
        self
    }
}
impl FrozenWorld for TestWorld {
    fn build_id(&self) -> BuildId {
        self.id
    }
    fn path_for(&self, id: FileId) -> Option<PathBuf> {
        Some(PathBuf::from("project").join(id.vpath().get_without_slash()))
    }
    fn source_map(&self) -> Arc<SourceMap> {
        assert!(!self.panic_on_source_map, "source map panic");
        Arc::new(
            self.files
                .keys()
                .filter(|&&id| id == file(MAIN) || *self.chapter_read.lock())
                .map(|&id| {
                    (
                        id,
                        SourceVersion {
                            path: self.path_for(id).unwrap(),
                            rev: FileRev(self.id.r#gen),
                        },
                    )
                })
                .collect(),
        )
    }
}
#[derive(Default)]
struct Provider {
    asset_trims: Mutex<Vec<usize>>,
    released: Mutex<Option<Sender<(BuildId, String)>>>,
    provider_drop: Mutex<Option<Sender<String>>>,
    text: Mutex<(String, String)>,
    gate: Mutex<Option<Gate>>,
    validation: Mutex<Option<Gate>>,
    requests: Mutex<Vec<BuildId>>,
    validations: Mutex<Vec<(BuildId, CompileOutcome)>>,
    validation_result: Mutex<Option<Result<ReadSetStatus, ServiceError>>>,
}
impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(sender) = self.provider_drop.get_mut() {
            let _ = sender.try_send(std::thread::current().name().unwrap_or_default().to_owned());
        }
    }
}
impl Provider {
    fn setup(main: &str, chapter: &str) -> (Arc<Self>, Compiler, Receiver<()>) {
        let p = Arc::new(Self::default());
        *p.text.lock() = (main.to_owned(), chapter.to_owned());
        let c = Compiler::new(p.clone()).unwrap();
        let rx = c.subscribe();
        (p, c, rx)
    }
}
impl WorldProvider for Provider {
    fn evict_binary_assets(&self, max_bytes: usize) {
        self.asset_trims.lock().push(max_bytes);
    }

    fn freeze(&self, id: BuildId) -> Result<Arc<dyn FrozenWorld>, ServiceError> {
        self.requests.lock().push(id);
        let text = self.text.lock();
        let mut world = TestWorld::new(id, &text.0, &text.1, self.gate.lock().take());
        world.released = self.released.lock().clone();
        Ok(Arc::new(world))
    }
    fn validate_read_set(
        &self,
        world: &dyn FrozenWorld,
        outcome: CompileOutcome,
    ) -> Result<ReadSetStatus, ServiceError> {
        self.validations.lock().push((world.build_id(), outcome));
        if let Some(g) = self.validation.lock().take() {
            g.block()
        }
        self.validation_result
            .lock()
            .take()
            .unwrap_or(Ok(ReadSetStatus::Valid))
    }
}
fn publish(c: &Compiler, rx: &Receiver<()>, id: BuildId) -> Arc<BuildPublication> {
    c.request(id, BuildTrigger::Refresh).unwrap();
    rx.recv_timeout(WAIT).unwrap();
    let p = c.latest().unwrap();
    assert_eq!(p.id, id);
    p
}

#[test]
fn pressure_wakes_all_entries_defers_initial_allows_refresh_and_resumes() {
    // The scheduler and pressure policy are process-wide. Exercise the real
    // maintenance clock without pausing unrelated parallel compiler tests.
    const CHILD: &str = "TYPEDITOR_PRESSURE_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let thread = std::thread::current();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let (a, first, first_rx) = Provider::setup("first", "");
    let (b, second, second_rx) = Provider::setup("second", "");
    let slow = first.subscribe();
    first.set_memory_pressure(Pressure::Warning);
    for rx in [&first_rx, &second_rx] {
        rx.recv_timeout(WAIT).unwrap();
    }
    assert_eq!(second.memory_status().pressure, Pressure::Warning);
    first.set_memory_pressure(Pressure::Critical);
    for rx in [&first_rx, &second_rx] {
        rx.recv_timeout(WAIT).unwrap();
    }
    assert_eq!(first.memory_status().pressure, Pressure::Critical);
    // The first transition evicts. A sustained critical sample pauses.
    if !first.memory_status().compile_paused {
        first_rx.recv_timeout(WAIT).unwrap();
        second_rx.recv_timeout(WAIT).unwrap();
    }
    assert!(second.memory_status().compile_paused);
    assert_eq!(slow.len(), 1);
    // Critical and pause may have landed on either side of the first receive.
    flush(&first.entry.runtime);
    for provider in [&a, &b] {
        assert_eq!(*provider.asset_trims.lock(), [16 << 20, 0]);
    }
    let _ = first_rx.try_recv();
    let _ = second_rx.try_recv();
    first.request(build(1), BuildTrigger::Initial).unwrap();
    second.request(build(2), BuildTrigger::Initial).unwrap();
    assert!(first_rx.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(a.requests.lock().is_empty());
    assert_eq!(first.status().pending, Some(build(1)));
    let forced = publish(&first, &first_rx, build(1));
    assert_eq!(forced.outcome, CompileOutcome::Success);
    assert_eq!(*a.requests.lock(), [build(1)]);
    assert!(second.memory_status().compile_paused);
    assert!(b.requests.lock().is_empty());
    assert_eq!(second.status().pending, Some(build(2)));

    // Block the resumed build before publication. Both wakes must therefore
    // come from recovery, including the idle entry with no pending request.
    let (gate, started, release) = Gate::new();
    *b.gate.lock() = Some(gate);
    first.set_memory_pressure(Pressure::Normal);
    first_rx.recv_timeout(WAIT).unwrap();
    second_rx.recv_timeout(WAIT).unwrap();
    assert!(!second.memory_status().compile_paused);
    assert_eq!(second.memory_status().pressure, Pressure::Normal);
    started.recv_timeout(WAIT).unwrap();
    assert!(second.latest().is_none());
    release.send(()).unwrap();
    second_rx.recv_timeout(WAIT).unwrap();
    assert_eq!(second.latest().unwrap().id, build(2));
    assert_eq!(*b.requests.lock(), [build(2)]);
}

fn query(name: &str, offset: usize) -> CursorQuery {
    CursorQuery {
        build_id: build(1),
        file_id: file(name),
        rev: FileRev(1),
        byte_offset: offset,
        query_id: 7,
    }
}
fn click(position: PagePosition) -> ClickQuery {
    ClickQuery {
        build_id: build(1),
        sequence: 1,
        position,
        view_epoch: ViewEpoch(1),
        query_id: 5,
    }
}
fn rendered(frame: &Frame, output: &mut String) {
    for (_, item) in frame.items() {
        match item {
            FrameItem::Text(text) => output.push_str(&text.text),
            FrameItem::Group(g) => rendered(&g.frame, output),
            _ => {}
        }
    }
}

#[test]
fn parallel_page_metadata_matches_serial_hashes_in_document_order() {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let world = TestWorld::new(
        build(1),
        "#for i in range(20) { if i > 0 { pagebreak() }; [Page #i] }",
        "",
        None,
    );
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .stack_size(16 << 20)
        .build()
        .unwrap();
    let doc = pool.install(|| typst::compile::<PagedDocument>(&world).output.unwrap());
    let index = index::pages(&doc, &pool).unwrap();
    assert_eq!(index.len(), 20);
    for (i, page) in doc.pages().iter().enumerate() {
        let mut hash = DefaultHasher::new();
        page.hash(&mut hash);
        assert_eq!(
            index.page(i),
            Some(PageMeta {
                width_pt: page.frame.width().to_pt(),
                height_pt: page.frame.height().to_pt(),
                structural_hash: hash.finish(),
            })
        );
    }
}

#[test]
fn cancel_clears_pending_debounced_build_and_wakes_subscribers() {
    // Hold the shared scheduler until Stop wins admission, even if this test
    // thread is descheduled for longer than the debounce window.
    let (other, busy, done) = Provider::setup("Occupy scheduler", "");
    let (gate, entered, resume) = Gate::new();
    *other.gate.lock() = Some(gate);
    busy.request(build(1), BuildTrigger::Refresh).unwrap();
    entered.recv_timeout(WAIT).unwrap();

    let (provider, compiler, wake) = Provider::setup("Edit", "");
    let second = compiler.subscribe();
    compiler.request(build(2), BuildTrigger::Edit).unwrap();
    let deadline = compiler.entry.state.lock().pending.unwrap().due;
    assert_eq!(compiler.status().pending, Some(build(2)));
    compiler.cancel().unwrap();
    assert_eq!(compiler.status().pending, None);
    assert_eq!(compiler.status().running, None);
    wake.try_recv().unwrap();
    second.try_recv().unwrap();
    assert!(matches!(
        compiler.request(build(1), BuildTrigger::Refresh),
        Err(ServiceError::Stale)
    ));
    resume.send(()).unwrap();
    done.recv_timeout(WAIT).unwrap();
    assert!(matches!(
        wake.recv_deadline(deadline),
        Err(crossbeam_channel::RecvTimeoutError::Timeout)
    ));
    assert!(compiler.latest().is_none());
    assert!(provider.requests.lock().is_empty());
    compiler.shutdown();
    assert_eq!(
        compiler.subscribe().try_recv(),
        Err(crossbeam_channel::TryRecvError::Disconnected)
    );
    assert!(matches!(compiler.cancel(), Err(ServiceError::Stopped)));
}

#[test]
fn cancel_discards_in_flight_build_and_allows_subsequent_compile() {
    let (provider, compiler, wake) = Provider::setup("Before", "");
    let first = publish(&compiler, &wake, build(1));
    let timing = compiler.entry.state.lock().timing.ewma;
    let (released, retired) = bounded(1);
    *provider.released.lock() = Some(released);
    provider.text.lock().0 = "#unknown_variable".into();
    let (gate, entered, resume) = Gate::new();
    *provider.gate.lock() = Some(gate);
    compiler.request(build(2), BuildTrigger::Refresh).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    assert_eq!(compiler.status().running, Some(build(2)));
    compiler.request(build(3), BuildTrigger::Edit).unwrap();
    compiler.cancel().unwrap();
    wake.try_recv().unwrap();
    assert!(compiler.status().running.is_none());
    assert!(compiler.status().pending.is_none());
    assert_eq!(compiler.entry.state.lock().running, Some(build(2)));
    resume.send(()).unwrap();

    // A publication on another entry proves the single-flight slot was
    // released. Cancellation itself must produce no second wake.
    let (_, other, completed) = Provider::setup("Next entry", "");
    publish(&other, &completed, build(1));
    assert_eq!(
        retired.recv_timeout(WAIT).unwrap(),
        (build(2), "typst-maintenance".to_owned())
    );
    assert!(wake.is_empty());
    assert!(Arc::ptr_eq(&first, &compiler.latest().unwrap()));
    assert_eq!(compiler.entry.state.lock().timing.ewma, timing);
    assert_eq!(compiler.entry.state.lock().cancelled, None);
    provider.text.lock().0 = "After".into();
    let next = publish(&compiler, &wake, build(3));
    assert_eq!(next.sequence, first.sequence + 1);
    assert_eq!(next.outcome, CompileOutcome::Success);
    assert_eq!(*provider.requests.lock(), [build(1), build(2), build(3)]);
}

#[test]
fn same_id_refresh_ticket_follows_the_winner_at_publication() {
    let (provider, compiler, wake) = Provider::setup("Unchanged", "");
    let id = build(1);
    let first = publish(&compiler, &wake, id);
    assert_eq!((first.sequence, first.request_ticket), (1, 1));

    // Hold validation immediately before publication. A request that wins
    // the entry lock joins the running job, even for a forced refresh.
    let (gate, entered, resume) = Gate::new();
    *provider.validation.lock() = Some(gate);
    let refresh = || compiler.request_tracked(id, BuildTrigger::Refresh).unwrap();
    let background = refresh();
    entered.recv_timeout(WAIT).unwrap();
    assert_eq!(refresh(), background);
    assert_eq!(compiler.latest().unwrap().sequence, 1);
    resume.send(()).unwrap();
    wake.recv_timeout(WAIT).unwrap();

    // When publication wins, even a caller that just saw sequence 1 must
    // wait for a different ticket. No publication need follow a skipped job.
    let second = compiler.latest().unwrap();
    assert_eq!((second.sequence, second.request_ticket), (2, background));
    *provider.validation_result.lock() = Some(Err(ServiceError::Stale));
    let skipped = refresh();
    assert!(skipped > second.request_ticket);
    wake.recv_timeout(WAIT).unwrap();
    assert!(compiler.status().running.is_none());
    assert!(compiler.status().pending.is_none());
    assert!(Arc::ptr_eq(&second, &compiler.latest().unwrap()));

    *provider.validation_result.lock() = Some(Err(ServiceError::NotReady));
    let manual = refresh();
    assert!(manual > skipped);
    wake.recv_timeout(WAIT).unwrap();
    let third = compiler.latest().unwrap();
    assert_eq!((third.sequence, third.request_ticket), (3, manual));
    assert_eq!(provider.requests.lock().len(), 5);

    *provider.validation_result.lock() = Some(Err(ServiceError::Other("failed".into())));
    let failure = refresh();
    wake.recv_timeout(WAIT).unwrap();
    let failed = compiler.latest().unwrap();
    assert_eq!(failed.outcome, CompileOutcome::Failure);
    assert_eq!(failed.request_ticket, failure);
}

#[test]
fn cancelled_validation_cannot_displace_same_id_refresh() {
    for result in [
        Ok(ReadSetStatus::Valid),
        Ok(ReadSetStatus::Conflict(build(2))),
        Err(ServiceError::Other("discarded failure".into())),
        Err(ServiceError::NotReady),
    ] {
        refresh_during_cancelled_validation(result);
    }
}

fn refresh_during_cancelled_validation(result: Result<ReadSetStatus, ServiceError>) {
    let (provider, compiler, wake) = Provider::setup("First attempt", "");
    let id = build(1);
    let (gate, entered, resume) = Gate::new();
    *provider.validation.lock() = Some(gate);
    *provider.validation_result.lock() = Some(result);
    let cancelled = compiler.request_tracked(id, BuildTrigger::Initial).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    compiler.cancel().unwrap();
    wake.try_recv().unwrap();
    let (next_gate, next_entered, next_resume) = Gate::new();
    *provider.gate.lock() = Some(next_gate);
    provider.text.lock().0 = "Second attempt".into();
    let ticket = compiler.request_tracked(id, BuildTrigger::Refresh).unwrap();
    assert!(ticket > cancelled);
    assert_eq!(
        compiler.request_tracked(id, BuildTrigger::Refresh).unwrap(),
        ticket
    );
    assert_eq!(compiler.status().pending, Some(id));
    assert_eq!(compiler.status().running, None);
    assert_eq!(*provider.requests.lock(), [id]);
    resume.send(()).unwrap();
    next_entered.recv_timeout(WAIT).unwrap();
    assert_eq!(compiler.status().running, Some(id));
    assert_eq!(compiler.status().pending, None);
    assert!(compiler.entry.state.lock().timing.ewma.is_none());
    assert!(compiler.latest().is_none());
    assert!(wake.is_empty());
    next_resume.send(()).unwrap();
    wake.recv_timeout(WAIT).unwrap();
    let published = compiler.latest().unwrap();
    assert_eq!((published.id, published.sequence), (id, 1));
    assert_eq!(published.request_ticket, ticket);
    assert_eq!(published.outcome, CompileOutcome::Success);
    assert!(!published.last_success.as_ref().unwrap().is_incremental);
    assert_eq!(*provider.requests.lock(), [id, id]);
}

#[test]
fn actual_single_flight_twenty_edits_only_latest_survives() {
    let (p, c, rx) = Provider::setup("Start", "");
    let (gate, entered, resume) = Gate::new();
    *p.gate.lock() = Some(gate);
    c.request(build(1), BuildTrigger::Initial).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    for i in 2..=21 {
        p.text.lock().0 = format!("Value {i}");
        c.request(build(i), BuildTrigger::Edit).unwrap();
        let s = c.status();
        assert_eq!(s.pending, Some(build(i)));
        assert_eq!(s.running, Some(build(1)));
    }
    assert!(matches!(
        c.request(build(20), BuildTrigger::Refresh),
        Err(ServiceError::Stale)
    ));
    assert!(rx.is_empty());
    resume.send(()).unwrap();
    rx.recv_timeout(WAIT).unwrap();
    assert_eq!(c.latest().unwrap().sequence, 1);
    assert_eq!(
        c.latest().unwrap().last_success.as_ref().unwrap().id,
        build(21)
    );
    assert_eq!(*p.requests.lock(), [build(1), build(21)]);
    assert_eq!(
        *p.validations.lock(),
        [(build(21), CompileOutcome::Success)]
    );
    assert!((1..=4).contains(&c.status().compile_threads));
}

#[test]
fn rejected_after_index_and_read_set_conflict() {
    let (p, c, rx) = Provider::setup("Old", "");
    let (gate, entered, resume) = Gate::new();
    *p.validation.lock() = Some(gate);
    c.request(build(1), BuildTrigger::Initial).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    c.request(build(2), BuildTrigger::Refresh).unwrap();
    resume.send(()).unwrap();
    rx.recv_timeout(WAIT).unwrap();
    assert_eq!(c.latest().unwrap().sequence, 1);
    assert_eq!(
        c.latest().unwrap().last_success.as_ref().unwrap().id,
        build(2)
    );
    *p.validation_result.lock() = Some(Ok(ReadSetStatus::Conflict(build(4))));
    c.request(build(3), BuildTrigger::Refresh).unwrap();
    rx.recv_timeout(WAIT).unwrap();
    assert_eq!(c.latest().unwrap().sequence, 2);
    assert_eq!(
        c.latest().unwrap().last_success.as_ref().unwrap().id,
        build(4)
    );
    assert_eq!(*p.requests.lock(), [build(1), build(2), build(3), build(4)]);
}

#[test]
fn failure_retains_only_same_epoch_and_wakes_coalesce() {
    let (p, c, rx) = Provider::setup("Valid", "");
    let slow = c.subscribe();
    let ok = publish(&c, &rx, build(1));
    let old = ok.last_success.as_ref().unwrap();
    p.text.lock().0 = "#unknownvariable".into();
    let bad = publish(&c, &rx, build(2));
    assert_eq!(bad.outcome, CompileOutcome::Failure);
    assert_eq!(p.validations.lock()[1].1, CompileOutcome::Failure);
    assert!(Arc::ptr_eq(old, bad.last_success.as_ref().unwrap()));
    assert_eq!(c.ide_lease(build(1), 1).unwrap().world.build_id(), build(1));
    assert_eq!(bad.source_map[&file(MAIN)].rev, FileRev(2));
    assert_eq!(bad.diagnostics.len(), 1);
    let message = &bad.diagnostics[0];
    assert_eq!((message.line, message.col), (Some(0), Some(1)));
    assert_eq!(slow.capacity(), Some(1));
    assert_eq!(slow.len(), 1);
    let next = BuildId::new(2, 0);
    c.request(next, BuildTrigger::Edit).unwrap();
    assert!(c.latest().is_none());
    assert!(c.ide_lease(build(1), 1).is_err());
    rx.recv_timeout(WAIT).unwrap();
    assert!(c.latest().unwrap().last_success.is_none());
    c.shutdown();
    assert!(matches!(
        c.request(next, BuildTrigger::Refresh),
        Err(ServiceError::Stopped)
    ));
    assert!(rx.recv_timeout(WAIT).is_err());
}

#[test]
fn docs_sample_renders_and_jumps_to_calculated_value() {
    let sample = r##"#import calc: sqrt as root, round
#set text(lang: "zh", font: ("Libertinus Serif", "SimSun"))
#set math.equation(numbering: "(1)")
#show heading: set text(fill: rgb("#146F69"))

// 半轴上的高斯积分
#let area(a) = root(calc.pi / a) / 2

= 高斯积分
当 $a > 0$ 时，*高斯核* 关于原点对称。只需计算 _正半轴_ 上的面积。

$ integral_0^infinity e^(-a x^2) dif x = 1/2 sqrt(pi / a) $ <gauss>

由 @gauss 可知，当 $a = 1$ 时，面积约为 #round(area(1), digits: 4)。"##;
    let (_, c, rx) = Provider::setup(sample, "");
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let snapshot = p.last_success.as_ref().unwrap();
    let mut text = String::new();
    rendered(&snapshot.doc.pages()[0].frame, &mut text);
    assert!(text.contains("0.8862"), "{text}");
    let cursor = query(MAIN, sample.find("area(1)").unwrap() + 1);
    let positions = c.jump_from_cursor(cursor).unwrap();
    assert!(!positions.is_empty());
}

#[test]
fn sync_map_coalesces_glyphs_across_three_thousand_pages() {
    let text = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\n\n".repeat(20);
    let world = TestWorld::new(build(1), &text, "", None);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .stack_size(16 << 20)
        .build()
        .unwrap();
    let one = pool.install(|| typst::compile::<PagedDocument>(&world).output.unwrap());
    assert_eq!(one.pages().len(), 1);
    let doc = PagedDocument::new(
        vec![one.pages()[0].clone(); 3000].into(),
        Default::default(),
    );
    let start = Instant::now();
    let map = pool.install(|| sync_map::SyncMap::build(&world, &doc));
    let (anchors, bytes) = map.storage();
    eprintln!(
        "3000 repeated pages: {anchors} anchors, {bytes} index bytes, {:?}",
        start.elapsed()
    );
    assert_eq!(anchors, 3000 * 20);
    assert!(bytes <= 5 * 1024 * 1024);
    assert_eq!(map.forward(file(MAIN), 12).len(), 3000);
}

#[test]
fn only_a_forward_miss_initializes_the_successful_build_sync_index() {
    let text = "#set heading(numbering: \"1.\")\n= Intro <tag>\n#pagebreak()\n#ref(<tag>)\n#pagebreak()\nFinal page";
    let (_, c, rx) = Provider::setup(text, "");
    let p = publish(&c, &rx, build(1));
    let nav = c.displayed_lease(p.id).unwrap();
    assert_eq!(nav.ide.snapshot.doc.pages().len(), 3);
    assert!(nav.map.get().is_none());

    let byte = text.find("Final").unwrap() + 2;
    let mut pos = c.jump_from_cursor(query(MAIN, byte)).unwrap()[0];
    assert_eq!(pos.page_1based, 3);
    pos.x_pt += 0.1;
    pos.y_pt += 4.;
    assert!(
        typst_ide::jump_from_click(
            &*nav.ide.world,
            &*nav.ide.snapshot.doc,
            &pos.try_into().unwrap()
        )
        .is_none()
    );
    assert_eq!(
        c.resolve_position(click(pos)).unwrap().unwrap().byte_offset,
        byte
    );
    assert!(nav.map.get().is_none());

    let reference = text.find("#ref").unwrap();
    let hits = c.jump_from_cursor(query(MAIN, reference)).unwrap();
    assert_eq!(hits[0].page_1based, 2);
    assert!(nav.map.get().is_some());
    assert_eq!(
        c.resolve_position(click(hits[0]))
            .unwrap()
            .unwrap()
            .byte_offset,
        reference
    );

    let refreshed = publish(&c, &rx, build(1));
    assert!(refreshed.sequence > p.sequence);
    assert!(c.displayed_lease(p.id).unwrap().map.get().is_none());
}

#[test]
fn generated_reference_tracks_its_rendered_page_and_source() {
    let text = "#set heading(numbering: \"1.\")\n= Intro <tag>\n#pagebreak()\n#ref(<tag>)\n#pagebreak()\nTail";
    let (_, c, rx) = Provider::setup(text, "");
    let publication = publish(&c, &rx, build(1));
    assert_eq!(publication.outcome, CompileOutcome::Success);
    let doc = &publication.last_success.as_ref().unwrap().doc;
    assert_eq!(doc.pages().len(), 3);
    // Read the actual glyph baseline independently of the navigation index.
    fn baseline(frame: &Frame) -> Option<[typst::layout::Point; 2]> {
        frame.items().find_map(|(pos, item)| match item {
            FrameItem::Text(run) if run.text.as_str() == "Section\u{a0}1" => {
                Some([*pos, *pos + typst::layout::Point::with_x(run.width())])
            }
            FrameItem::Group(g) => {
                baseline(&g.frame).map(|ends| ends.map(|p| *pos + p.transform(g.transform)))
            }
            _ => None,
        })
    }
    let [point, end] = baseline(&doc.pages()[1].frame).unwrap();
    let start = text.find("#ref").unwrap();
    let reference = start..start + "#ref(<tag>)".len();
    for byte in reference.clone() {
        let hits = c.jump_from_cursor(query(MAIN, byte)).unwrap();
        assert!(
            !hits.is_empty() && hits.iter().all(|p| p.page_1based == 2),
            "{byte}: {hits:?}"
        );
    }
    for (dx, dy) in [(0., 0.), (0.15, -1.)] {
        let q = click(PagePosition {
            page_1based: 2,
            x_pt: point.x.to_pt() + dx,
            y_pt: point.y.to_pt() + dy,
        });
        let location = c.resolve_position(q).unwrap().unwrap();
        assert_eq!(location.file_id, file(MAIN));
        assert_eq!(location.byte_offset, start);
        assert!(matches!(
            c.jump_from_click(q).unwrap(),
            JumpTarget::Page { page_1based: 1, .. }
        ));
    }
    // Just beyond the hyperlink, an ordinary click also resolves to source.
    let beside = click(PagePosition {
        page_1based: 2,
        x_pt: end.x.to_pt() + 0.15,
        y_pt: end.y.to_pt() - 1.,
    });
    assert!(matches!(c.jump_from_click(beside).unwrap(),
        JumpTarget::File { file_id, byte_offset, .. }
            if file_id == file(MAIN) && reference.contains(&byte_offset)));
}

#[test]
fn sync_map_covers_nonprinting_syntax_and_repeated_includes() {
    let text = "#set heading(numbering: \"1.\")\n= Section <sec>\n\n#ref(<sec>)\n\n// gap\n\n#figure(rect(width: 30pt, height: 20pt, fill: red), caption: [Caption])\n\n#include \"chapters/six.typ\"\n#pagebreak()\n#include \"chapters/six.typ\"";
    let chapter = "$ E times B $";
    let (_, c, rx) = Provider::setup(text, chapter);
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    for byte in 0..=text.len() {
        let positions = c.jump_from_cursor(query(MAIN, byte)).unwrap();
        assert!(!positions.is_empty(), "missing position at {byte}");
    }
    for token in ["#ref", "#figure", "\n\n", "// gap"] {
        let byte = text.find(token).unwrap() + 1;
        assert_eq!(
            c.jump_from_cursor(query(MAIN, byte)).unwrap()[0].page_1based,
            1
        );
    }
    let hits = c
        .jump_from_cursor(query(CHAPTER, chapter.find("times").unwrap() + 2))
        .unwrap();
    assert_eq!(
        hits.iter().map(|p| p.page_1based).collect::<Vec<_>>(),
        [1, 2]
    );
    let mut padding = hits[1];
    padding.y_pt += 4.;
    assert!(matches!(c.jump_from_click(click(padding)).unwrap(),
        JumpTarget::File { file_id, line: 0, .. } if file_id == file(CHAPTER)));
    let mut border = c
        .jump_from_cursor(query(MAIN, text.find("rect").unwrap() + 1))
        .unwrap()[0];
    border.x_pt -= 4.;
    border.y_pt -= 5.;
    assert!(matches!(c.jump_from_click(click(border)).unwrap(),
        JumpTarget::File { file_id, line: 7, .. } if file_id == file(MAIN)));
}

#[test]
fn math_identifier_and_leading_resolve_in_page_space() {
    let text = "$ E times B $\n#pagebreak()\n#move(dx: 13pt, dy: 10pt)[Été Target]";
    let (_, c, rx) = Provider::setup(text, "");
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let math = c
        .jump_from_cursor(query(MAIN, text.find("times").unwrap() + 2))
        .unwrap();
    assert_eq!(math[0].page_1based, 1);
    let byte = text.find("Target").unwrap() + 2;
    let pos = c.jump_from_cursor(query(MAIN, byte)).unwrap()[0];
    assert_eq!(pos.page_1based, 2);
    let below = |distance| PagePosition {
        x_pt: pos.x_pt + 0.1,
        y_pt: pos.y_pt + distance,
        ..pos
    };
    let lease = c.ide_lease(build(1), 1).unwrap();
    assert!(
        typst_ide::jump_from_click(
            &*lease.world,
            &*lease.snapshot.doc,
            &below(4.).try_into().unwrap()
        )
        .is_none()
    );
    for distance in [4., 18.] {
        assert!(matches!(
            c.jump_from_click(click(below(distance))).unwrap(),
            JumpTarget::File { file_id, byte_offset, .. } if file_id == file(MAIN) && byte_offset == byte
        ));
    }
    assert_eq!(
        c.jump_from_click(click(below(18.1))).unwrap(),
        JumpTarget::None
    );
}

#[test]
fn repeated_chapter_exact_utf8_click_round_trip() {
    let chapter = "= Sample\n\nÉté Target";
    let main = "#include \"chapters/six.typ\"\n#include \"chapters/six.typ\"\n#pagebreak()\n#include \"chapters/six.typ\"";
    let (_, c, rx) = Provider::setup(main, chapter);
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let q = query(CHAPTER, chapter.find("Target").unwrap() + 2);
    let matches = c.jump_from_cursor(q).unwrap();
    assert_eq!(
        matches.iter().map(|m| m.page_1based).collect::<Vec<_>>(),
        [1, 1, 2]
    );
    let mut pos = nearest_visible(&matches, 2..=2, 1).unwrap();
    assert_eq!(pos.page_1based, 2);
    pos.x_pt += 0.1;
    pos.y_pt -= 1.;
    let target = c.jump_from_click(click(pos)).unwrap();
    assert_eq!(
        target,
        JumpTarget::File {
            file_id: file(CHAPTER),
            path: PathBuf::from("project").join(CHAPTER),
            byte_offset: q.byte_offset,
            line: 2,
            col: 6
        }
    );
    let new = CursorQuery {
        rev: FileRev(2),
        byte_offset: q.byte_offset + 4,
        ..q
    };
    assert!(matches!(c.jump_from_cursor(new), Err(ServiceError::Stale)));
    let s = p.last_success.as_ref().unwrap();
    let headings: Vec<_> = s
        .outline
        .iter()
        .filter(|e| e.kind == OutlineKind::Heading)
        .collect();
    assert_eq!(headings.len(), 3, "{headings:?}");
    assert_ne!(headings[0].id, headings[1].id);
    assert_eq!(headings[2].page, Some(2));
}

#[test]
fn outline_separates_tables_figures_and_labels_without_duplicate_rows() {
    use OutlineKind::{Equation, Figure, Heading, Label, Table};
    let main = r#"
= Results <results>
#let icon = bytes("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><circle r='3'/></svg>")
#figure(image(icon, format: "svg"), caption: [Photo]) <photo>
#figure(table(columns: 2, [A], [B]), caption: [Data]) <data>
#figure([Custom], caption: [Manual], kind: table) <manual>
#table(columns: 1, [Value]) <standalone>
#figure(table([Cell]), kind: image, caption: [Diagram]) <diagram>
$ x = 1 $ <formula>
"#;
    let expected = [
        Heading, Label, Figure, Label, Table, Label, Table, Label, Table, Label, Figure, Label,
        Equation, Label,
    ];
    let kinds = |rows: &[OutlineEntry]| rows.iter().map(|e| e.kind).collect::<Vec<_>>();
    let syntax = crate::outline::extract_source_outline(&Source::new(file(MAIN), main.into()));
    assert_eq!(
        syntax.iter().map(|e| e.kind).collect::<Vec<_>>(),
        expected,
        "{syntax:?}"
    );

    let (_, c, rx) = Provider::setup(main, "");
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let ix = c.search_index(build(1)).unwrap();
    assert_eq!(kinds(&ix.outline), expected, "{:?}", ix.outline);
    assert!(ix.outline.iter().all(|e| e.page == Some(1)));
    assert!(
        syntax
            .iter()
            .zip(ix.outline.iter())
            .all(|(a, b)| a.id == b.id)
    );
    let titles = ix
        .outline
        .iter()
        .filter(|e| matches!(e.kind, Figure | Table))
        .map(|e| e.title.as_str())
        .collect::<Vec<_>>();
    assert_eq!(titles, ["Photo", "Data", "Manual", "standalone", "Diagram"]);
    assert_eq!(ix.search_cursor("#Data", true, 0, 100).0.len(), 1);
    assert_eq!(ix.search_cursor("@standalone", true, 0, 100).0.len(), 1);
}

#[test]
fn resolved_table_kind_replaces_syntax_guess_and_preserves_reused_body() {
    let main = r#"
#let data = table([Cell])
#figure(data, caption: [Computed])
#pagebreak()
#data
"#;
    let (_, c, rx) = Provider::setup(main, "");
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let s = p.last_success.as_ref().unwrap();
    assert_eq!(s.outline.len(), 2, "{:?}", s.outline);
    assert_eq!(s.outline[0].title, "Computed");
    for (i, e) in s.outline.iter().enumerate() {
        assert_eq!(e.kind, OutlineKind::Table);
        assert_eq!(e.page, Some(i as u32 + 1));
    }
}

#[test]
fn geometry_dynamic_outline_and_search() {
    let main = r#"#set page(width: 220pt, height: 300pt)
#for n in range(2) { heading(level: 2)[Dynamic #n] }
#figure([Sample],caption: [Example]) <demo>
$ x = 1 $ <eq>
#set page(width: 340pt, height: 400pt)
= Static
"#;
    let (_, c, rx) = Provider::setup(main, "");
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let s = p.last_success.as_ref().unwrap();
    assert_eq!(&*s.pages.widths, &[220., 340.]);
    assert_eq!(&*s.pages.heights, &[300., 400.]);
    assert_ne!(s.pages.structural_hashes[0], s.pages.structural_hashes[1]);
    let ix = c.search_index(build(1)).unwrap();
    assert_eq!(ix.search_cursor("#Dyn", true, 0, 100).0.len(), 2);
    assert_eq!(ix.search_cursor("@demo", true, 0, 100).0.len(), 1);
    assert_eq!(ix.search_cursor("/main", true, 0, 100).0.len(), 1);
    for kind in [
        OutlineKind::Heading,
        OutlineKind::Figure,
        OutlineKind::Label,
        OutlineKind::Equation,
    ] {
        assert!(
            s.outline.iter().any(|e| e.kind == kind && e.page.is_some()),
            "{:?}",
            s.outline
        );
    }
    assert_eq!(
        s.outline
            .iter()
            .filter(|e| e.kind == OutlineKind::Heading)
            .count(),
        3,
        "{:?}",
        s.outline
    );
}

#[test]
fn hints_keep_order_and_secondary_locations() {
    let world = TestWorld::new(build(1), "abc", "é\n你a", None);
    let d = SourceDiagnostic::error(DiagSpan::from_range(file(MAIN), 1..2), "error")
        .with_hint("first")
        .with_spanned_hint("second", DiagSpan::from_range(file(CHAPTER), 6..7))
        .with_hint("third");
    let d = index::diagnostic(&world, &d);
    assert_eq!(
        d.hints
            .iter()
            .map(|h| h.message.as_str())
            .collect::<Vec<_>>(),
        ["first", "second", "third"]
    );
    assert!(d.hints[0].location.is_none());
    let loc = d.hints[1].location.as_ref().unwrap();
    assert_eq!((loc.file_id, loc.line, loc.col), (file(CHAPTER), 1, 1));
}

#[test]
fn live_debounce_override_reschedules_only_edits_and_restores_ewma() {
    let (provider, compiler, wake) = Provider::setup("First", "");
    let (gate, entered, resume) = Gate::new();
    *provider.gate.lock() = Some(gate);
    compiler.set_debounce(Some(Duration::from_millis(37)));
    compiler.request(build(1), BuildTrigger::Initial).unwrap();
    entered.recv_timeout(WAIT).unwrap();

    // Keep the lane busy so deadlines can be asserted without sleeping.
    let ms = Duration::from_millis;
    let start = Instant::now();
    let due = || compiler.entry.state.lock().pending.unwrap().due;
    {
        let mut state = compiler.entry.state.lock();
        state.timing.sample(1000.);
        state.enqueue(build(2), BuildTrigger::Edit, start);
        state.enqueue(build(3), BuildTrigger::ExternalChange, start + ms(10));
    }
    assert_eq!(due(), start + ms(47));
    compiler.set_debounce(None);
    assert_eq!(due(), start + ms(360));
    compiler.set_debounce(Some(Duration::MAX));
    assert_eq!(due(), start + ms(1000));
    compiler.set_debounce(Some(Duration::ZERO));
    assert_eq!(due(), start + ms(10));

    compiler.request(build(3), BuildTrigger::Refresh).unwrap();
    let immediate = due();
    compiler.set_debounce(Some(ms(200)));
    assert_eq!(due(), immediate);
    resume.send(()).unwrap();
    wake.recv_timeout(WAIT).unwrap();
    assert_eq!(compiler.latest().unwrap().id, build(3));
    assert_eq!(*provider.requests.lock(), [build(1), build(3)]);
}

#[test]
fn deterministic_debounce_and_cap() {
    let mut state = State::default();
    let start = Instant::now();
    let ms = Duration::from_millis;
    assert_eq!(state.timing.debounce(), ms(250));
    state.timing.pages = 1000;
    assert_eq!(state.timing.debounce(), ms(250));
    state.timing.pages = 0;
    state.timing.sample(100.);
    state.timing.sample(500.);
    assert_eq!(state.timing.ewma, Some(200.));
    assert_eq!(state.timing.debounce(), ms(250));
    state.timing.sample(3400.);
    assert_eq!(state.timing.debounce(), ms(350));
    state.timing.sample(10000.);
    assert_eq!(state.timing.debounce(), ms(450));
    for i in 0..20 {
        state.enqueue(build(i), BuildTrigger::Edit, start + ms(i * 50));
        assert_eq!(
            state.pending.unwrap().due,
            start + ms((i * 50 + 450).min(1000))
        );
    }
}

#[test]
fn typing_waits_for_a_pause_but_initial_and_manual_compile_are_immediate() {
    // Hold the scheduler so we can inspect deadlines without timing a sleep.
    let (provider, busy, wake) = Provider::setup("Occupy scheduler", "");
    let (gate, entered, resume) = Gate::new();
    *provider.gate.lock() = Some(gate);
    busy.request(build(1), BuildTrigger::Initial).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    // The manual Compile command uses Refresh in the service contract.
    for trigger in [BuildTrigger::Initial, BuildTrigger::Refresh] {
        let (_, compiler, _) = Provider::setup("$ x $", "");
        let pending = || compiler.entry.state.lock().pending.unwrap();
        let id = build(1);
        let edit_ticket = compiler.request_tracked(id, BuildTrigger::Edit).unwrap();
        assert_eq!(
            compiler
                .request_tracked(id, BuildTrigger::ExternalChange)
                .unwrap(),
            edit_ticket
        );
        let edit = pending();
        assert_eq!(
            edit.due - edit.debounced_at.unwrap(),
            Duration::from_millis(250)
        );
        let before = Instant::now();
        assert!(compiler.request_tracked(id, trigger).unwrap() > edit_ticket);
        let immediate = pending();
        assert!(immediate.debounced_at.is_none());
        assert!((before..=Instant::now()).contains(&immediate.due));
        assert_eq!(immediate.force, trigger == BuildTrigger::Refresh);
    }
    resume.send(()).unwrap();
    wake.recv_timeout(WAIT).unwrap();
}

#[test]
fn delayed_click_cannot_navigate_a_newer_same_build_link() {
    let text = r#"#link("https://example.org/a")[Go]"#;
    let (provider, compiler, wake) = Provider::setup(text, "");
    let first = publish(&compiler, &wake, build(1));
    let initial = first.last_success.as_ref().unwrap();
    assert!(initial.compiled_at_unix_ms > 0);
    let mut pos = compiler
        .jump_from_cursor(query(MAIN, text.find("Go").unwrap() + 1))
        .unwrap()[0];
    pos.x_pt += 0.1;
    pos.y_pt -= 1.;
    let delayed = ClickQuery {
        sequence: initial.sequence,
        ..click(pos)
    };
    assert_eq!(
        compiler.jump_from_click(delayed).unwrap(),
        JumpTarget::Url("https://example.org/a".into())
    );

    provider.text.lock().0 = text.replace("/a", "/b");
    let next = publish(&compiler, &wake, first.id);
    assert!(matches!(
        compiler.jump_from_click(delayed),
        Err(ServiceError::Stale)
    ));
    let current = ClickQuery {
        sequence: next.sequence,
        ..delayed
    };
    assert_eq!(
        compiler.jump_from_click(current).unwrap(),
        JumpTarget::Url("https://example.org/b".into())
    );

    provider.text.lock().0 = "#unknown_variable".into();
    let failed = publish(&compiler, &wake, first.id);
    assert_eq!(failed.outcome, CompileOutcome::Failure);
    assert_eq!(
        failed.last_success.as_ref().unwrap().compiled_at_unix_ms,
        next.last_success.as_ref().unwrap().compiled_at_unix_ms
    );
    assert_eq!(
        compiler.jump_from_click(current).unwrap(),
        JumpTarget::Url("https://example.org/b".into())
    );
}

#[test]
fn link_clicks_return_url_position_or_miss() {
    let text = r#"#link("https://example.org")[External] #link(<dest>)[Internal]
#pagebreak()
= Destination <dest>"#;
    let (_, c, rx) = Provider::setup(text, "");
    let result = publish(&c, &rx, build(1));
    assert_eq!(
        result.outcome,
        CompileOutcome::Success,
        "{:?}",
        result.diagnostics
    );
    let resolve = |word: &str| {
        let mut pos = c
            .jump_from_cursor(query(MAIN, text.find(word).unwrap() + 1))
            .unwrap()[0];
        pos.x_pt += 0.1;
        pos.y_pt -= 1.;
        c.jump_from_click(click(pos)).unwrap()
    };
    assert_eq!(
        resolve("External"),
        JumpTarget::Url("https://example.org".into())
    );
    assert!(matches!(
        resolve("Internal"),
        JumpTarget::Page { page_1based: 2, .. }
    ));
    assert_eq!(
        c.jump_from_click(click(PagePosition {
            page_1based: 1,
            x_pt: 0.,
            y_pt: 0.
        }))
        .unwrap(),
        JumpTarget::None
    );
    let ix = c.search_index(build(1)).unwrap();
    assert_eq!(ix.heading_at_page(2, 500.).unwrap().title, "Destination");
    assert_eq!(
        ix.heading_at_source(file(MAIN), text.len()).unwrap().page,
        Some(2)
    );
}

fn flush(runtime: &Runtime) {
    // Two fences put a complete maintenance turn (including retain) behind
    // each change in external ownership, independent of the RSS sample clock.
    struct Fence(Sender<()>);
    impl Drop for Fence {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    for _ in 0..2 {
        let (tx, rx) = bounded(1);
        runtime.send(Event::Release(Box::new(Fence(tx))));
        rx.recv_timeout(WAIT).unwrap();
    }
}

/// Freeze maintenance after all prior handoffs. While parked we can prove
/// that dropping the last UI lease does not run a destructor on that thread.
pub(super) fn park(runtime: &Runtime) -> Sender<()> {
    struct Park(Gate);
    impl Drop for Park {
        fn drop(&mut self) {
            let _ = self.0.entered.send(());
            let _ = self.0.resume.recv_timeout(WAIT);
        }
    }
    flush(runtime);
    let (gate, entered, resume) = Gate::new();
    runtime.send(Event::Release(Box::new(Park(gate))));
    entered.recv_timeout(WAIT).unwrap();
    resume
}

#[test]
fn document_only_lease_does_not_pin_the_entire_snapshot() {
    let (provider, c, rx) = Provider::setup("First", "");
    let first = publish(&c, &rx, build(1));
    let old = Arc::downgrade(first.last_success.as_ref().unwrap());
    let doc = first.last_success.as_ref().unwrap().doc.clone();
    let document = Arc::downgrade(&doc);
    drop(first);
    provider.text.lock().0 = "Second".into();
    publish(&c, &rx, build(2));
    let resume = park(&c.entry.runtime);
    assert!(old.upgrade().is_none());
    drop(doc);
    assert_eq!(document.strong_count(), 1);
    drop(resume);
    flush(&c.entry.runtime);
    assert!(document.upgrade().is_none());
    c.shutdown();
    flush(&c.entry.runtime);
    assert_eq!(Arc::strong_count(&provider), 1);
}

#[test]
fn overlay_maps_diagnostics_without_touching_the_live_publication() {
    let (provider, c, rx) = Provider::setup("= Live", "");
    // Keep ambient memory-pressure wakes out of the admission assertions.
    let resume_maintenance = park(&c.entry.runtime);
    for () in rx.try_iter() {}
    let live = publish(&c, &rx, build(1));
    let search = c.search_index(build(1)).unwrap();
    let graph = c.dependency_graph(build(1)).unwrap();
    let (gate, entered, resume_live) = Gate::new();
    *provider.validation.lock() = Some(gate);
    c.request(build(2), BuildTrigger::Refresh).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    let state = || {
        let s = c.entry.state.lock();
        (
            s.newest,
            s.wanted,
            s.running,
            s.pending.map(|p| p.id),
            s.next_ticket,
            s.running_ticket,
            s.pending_ticket,
            s.sequence,
            s.timing.ewma,
            s.timing.pages,
            s.priority,
        )
    };
    let before = state();
    assert_eq!(c.status().running, Some(build(2)));
    let warning = "#let value = decimal(1.2)";
    let chapter = format!("{warning}\n= Overlay\n\nOverlay body");
    let main = "#include \"chapters/six.typ\"";
    let output = c
        .compile_overlay(Arc::new(TestWorld::new(build(2), main, &chapter, None)), 42)
        .unwrap();
    let snapshot = output.snapshot.unwrap();
    assert_eq!((snapshot.id, snapshot.sequence), (build(2), 42));
    assert!(!snapshot.is_incremental);
    assert!(snapshot.compiled_at_unix_ms > 0);
    assert!(output.compile_ms.is_finite() && output.compile_ms >= 0.);
    assert_eq!(snapshot.compile_ms, output.compile_ms);
    assert_eq!(snapshot.pages.len(), 1);
    assert_eq!(snapshot.doc.pages().len(), 1);
    assert_eq!(snapshot.source_map[&file(CHAPTER)].rev, FileRev(2));
    assert_eq!(snapshot.outline[0].title, "Overlay");
    assert!(Arc::ptr_eq(&snapshot.diagnostics, &output.diagnostics));
    let [message] = output.diagnostics.as_ref() else {
        panic!("expected one warning: {:?}", output.diagnostics);
    };
    let path = PathBuf::from("project").join(CHAPTER);
    assert_eq!(message.file_path.as_ref(), Some(&path));
    assert_eq!(message.severity, Severity::Warning);
    assert_eq!((message.line, message.col), (Some(0), warning.find("1.2")));
    assert_eq!(&chapter[message.byte_range.clone().unwrap()], "1.2");
    assert!(message.message.contains("imprecise float literal"));

    let chapter = format!("{warning}\n#unknownvariable");
    let bad = c
        .compile_overlay(Arc::new(TestWorld::new(build(3), main, &chapter, None)), 43)
        .unwrap();
    assert!(bad.snapshot.is_none());
    assert!(bad.compile_ms.is_finite() && bad.compile_ms >= 0.);
    let [error, warning] = bad.diagnostics.as_ref() else {
        panic!("expected an error and a warning: {:?}", bad.diagnostics);
    };
    assert_eq!(error.severity, Severity::Error);
    assert_eq!(error.file_path.as_ref(), Some(&path));
    assert_eq!((error.line, error.col), (Some(1), Some(1)));
    assert_eq!(
        &chapter[error.byte_range.clone().unwrap()],
        "unknownvariable"
    );
    assert_eq!(warning.severity, Severity::Warning);
    assert_eq!(warning.file_path.as_ref(), Some(&path));
    assert!(Arc::ptr_eq(&live, &c.latest().unwrap()));
    assert!(Arc::ptr_eq(&search, &c.search_index(build(1)).unwrap()));
    assert!(Arc::ptr_eq(&graph, &c.dependency_graph(build(1)).unwrap()));
    let project = c.entry.state.lock().project.clone().unwrap();
    assert!(project.syntax.lock().dependencies(file(MAIN)).is_empty());
    assert_eq!(state(), before);
    assert!(rx.is_empty());
    assert_eq!(*provider.requests.lock(), [build(1), build(2)]);
    assert_eq!(
        *provider.validations.lock(),
        [
            (build(1), CompileOutcome::Success),
            (build(2), CompileOutcome::Success)
        ]
    );
    resume_live.send(()).unwrap();
    rx.recv_timeout(WAIT).unwrap();
    assert_eq!(c.latest().unwrap().id, build(2));
    drop(resume_maintenance);
}

#[test]
fn overlay_retires_failed_and_panicking_worlds_on_maintenance() {
    let (_, c, _) = Provider::setup("", "");
    let (release, drops) = bounded(2);
    let mut invalid = TestWorld::new(build(1), "#unknownvariable", "", None);
    invalid.released = Some(release.clone());
    let bad = c.compile_overlay(Arc::new(invalid), 1).unwrap();
    assert!(bad.snapshot.is_none());
    let diagnostics = Arc::downgrade(&bad.diagnostics);
    let resume = park(&c.entry.runtime);
    drop(bad);
    let pinned = diagnostics.strong_count();
    drop(resume);
    flush(&c.entry.runtime);
    assert_eq!(pinned, 1);
    assert_eq!(diagnostics.strong_count(), 0);

    let mut panicking = TestWorld::new(build(2), "= Valid", "", None);
    panicking.released = Some(release);
    panicking.panic_on_source_map = true;
    assert!(matches!(
        c.compile_overlay(Arc::new(panicking), 2),
        Err(ServiceError::Other(ref message)) if message.as_ref() == "Typst worker panicked"
    ));
    for id in [build(1), build(2)] {
        assert_eq!(
            drops.recv_timeout(WAIT).unwrap(),
            (id, "typst-maintenance".into())
        );
    }
}

#[test]
fn overlay_world_and_independent_document_retire_after_shutdown() {
    let (_, c, _) = Provider::setup("", "");
    let (release, drops) = bounded(2);
    let (gate, entered, resume) = Gate::new();
    let mut world = TestWorld::new(build(1), "= Overlay", "", Some(gate));
    world.released = Some(release.clone());
    let output = std::thread::scope(|scope| {
        let worker = scope.spawn(|| c.compile_overlay(Arc::new(world), 1));
        entered.recv_timeout(WAIT).unwrap();
        c.shutdown();
        resume.send(()).unwrap();
        worker.join().unwrap().unwrap()
    });
    // The world drains even while the returned document is leased.
    assert_eq!(
        drops.recv_timeout(WAIT).unwrap(),
        (build(1), "typst-maintenance".into())
    );
    let snapshot = output.snapshot.unwrap();
    let doc = snapshot.doc.clone();
    let document = Arc::downgrade(&doc);
    let preview = Arc::downgrade(&snapshot);
    drop(snapshot);
    let resume = park(&c.entry.runtime);
    let preview_count = preview.strong_count();
    drop(doc);
    let document_count = document.strong_count();
    drop(resume);
    flush(&c.entry.runtime);
    assert_eq!(preview_count, 0);
    assert_eq!(document_count, 1);
    assert_eq!(document.strong_count(), 0);

    let mut world = TestWorld::new(build(2), "#unknownvariable", "", None);
    world.released = Some(release);
    assert!(matches!(
        c.compile_overlay(Arc::new(world), 2),
        Err(ServiceError::Stopped)
    ));
    assert_eq!(
        drops.recv_timeout(WAIT).unwrap(),
        (build(2), "typst-maintenance".into())
    );
    assert!(c.latest().is_none());
}

#[test]
fn independent_ui_leases_retire_on_maintenance_after_switch_and_shutdown() {
    let (provider, c, rx) = Provider::setup("= Heading\n\nBody", "");
    let runtime = c.entry.runtime.clone();
    let (tx, drops) = crossbeam_channel::unbounded();
    *provider.released.lock() = Some(tx);
    let slow = c.subscribe();
    let fast = c.subscribe();
    let first = publish(&c, &rx, build(1));
    fast.recv_timeout(WAIT).unwrap();
    let second_reader = c.latest().unwrap();
    assert!(Arc::ptr_eq(&first, &second_reader));
    let snapshot = first.last_success.clone().unwrap();
    let pages = snapshot.pages.clone();
    let outline = snapshot.outline.clone();
    let doc = snapshot.doc.clone();
    let sources = first.source_map.clone();
    let diagnostics = first.diagnostics.clone();
    let search = c.search_index(build(1)).unwrap();
    let graph = c.dependency_graph(build(1)).unwrap();
    let nodes = graph.nodes.clone();
    let edges = graph.edges.clone();
    let world = c.ide_lease(build(1), 1).unwrap().world;
    let publication = Arc::downgrade(&first);
    let preview = Arc::downgrade(&snapshot);
    drop(first);
    // Switching entry immediately unpublishes the old result. Both readers
    // can still hold the data they obtained from the first notification.
    publish(&c, &rx, BuildId::new(2, 0));
    assert_eq!(slow.len(), 1);
    assert_eq!(fast.len(), 1);
    drop(c);
    let resume = park(&runtime);
    drop(second_reader);
    drop(snapshot);
    assert_eq!(publication.strong_count(), 1);
    assert!(preview.strong_count() > 0);
    drop(resume);
    let resume = park(&runtime);
    assert_eq!(publication.strong_count(), 0);
    assert_eq!(preview.strong_count(), 0);
    // Every remaining parent and child has a separate background pin.
    macro_rules! release {
        ($($value:ident),*) => {
            $(let $value={
                let weak=Arc::downgrade(&$value);
                drop($value);
                assert!(weak.strong_count()>0,stringify!($value));
                weak
            };)*
        }
    }
    release!(
        search,
        graph,
        nodes,
        edges,
        doc,
        pages,
        sources,
        outline,
        diagnostics,
        world
    );
    drop(resume);
    flush(&runtime);
    for n in [
        search.strong_count(),
        graph.strong_count(),
        nodes.strong_count(),
        edges.strong_count(),
        doc.strong_count(),
        pages.strong_count(),
        sources.strong_count(),
        outline.strong_count(),
        diagnostics.strong_count(),
        world.strong_count(),
    ] {
        assert_eq!(n, 0);
    }
    let mut actual: Vec<_> = drops.try_iter().collect();
    actual.sort();
    assert_eq!(
        actual,
        [
            (build(1), "typst-maintenance".into()),
            (BuildId::new(2, 0), "typst-maintenance".into())
        ]
    );
}

#[test]
fn repeated_failures_share_one_success_without_pinning_failed_publications() {
    let (provider, c, rx) = Provider::setup("= Success", "");
    let first = publish(&c, &rx, build(1));
    let old = Arc::downgrade(first.last_success.as_ref().unwrap());
    let world = Arc::downgrade(&c.ide_lease(build(1), 1).unwrap().world);
    drop(first);
    provider.text.lock().0 = "#unknown_variable".into();
    let mut failures = Vec::new();
    for n in 2..=21 {
        let failure = publish(&c, &rx, build(n));
        assert_eq!(failure.outcome, CompileOutcome::Failure);
        assert_eq!(c.dependency_graph(build(n)).unwrap().build_id, build(n));
        assert!(matches!(
            c.dependency_graph(build(1)),
            Err(ServiceError::Stale)
        ));
        assert!(Arc::ptr_eq(
            failure.last_success.as_ref().unwrap(),
            &old.upgrade().unwrap()
        ));
        failures.push((
            Arc::downgrade(&failure),
            Arc::downgrade(&failure.diagnostics),
            Arc::downgrade(&c.search_index(build(n)).unwrap()),
        ));
    }
    flush(&c.entry.runtime);
    for (p, d, s) in &failures[..19] {
        assert_eq!(
            (p.strong_count(), d.strong_count(), s.strong_count(),),
            (0, 0, 0)
        );
    }
    // The live publication, IDE lease and one pin. The
    // successful world is held only by the IDE lease and one pin.
    assert_eq!(old.strong_count(), 3);
    assert_eq!(world.strong_count(), 2);
    let late = c.latest().unwrap();
    c.shutdown();
    let resume = park(&c.entry.runtime);
    drop(late);
    assert_eq!(failures[19].0.strong_count(), 1);
    drop(resume);
    flush(&c.entry.runtime);
    assert_eq!(old.strong_count(), 0);
    assert_eq!(world.strong_count(), 0);
    assert_eq!(failures[19].1.strong_count(), 0);
}

#[test]
fn late_world_drop_is_reaped_without_another_compiler_event() {
    let (provider, c, rx) = Provider::setup("A", "");
    let (sender, drops) = bounded(1);
    *provider.released.lock() = Some(sender);
    publish(&c, &rx, build(1));
    let world = c.ide_lease(build(1), 1).unwrap().world;
    c.shutdown();
    flush(&c.entry.runtime);
    drop(c);
    assert!(drops.is_empty());
    drop(world);
    assert_eq!(
        drops.recv_timeout(WAIT).unwrap(),
        (build(1), "typst-maintenance".into())
    );
}

#[test]
fn failed_world_and_last_project_release_off_caller() {
    let (provider, c, rx) = Provider::setup("#unknown_variable", "");
    let (world_tx, world_rx) = bounded(1);
    *provider.released.lock() = Some(world_tx);
    let (project_tx, project_rx) = bounded(1);
    *provider.provider_drop.lock() = Some(project_tx);
    drop(provider);
    let failure = publish(&c, &rx, build(1));
    assert_eq!(failure.outcome, CompileOutcome::Failure);
    assert_eq!(
        world_rx.recv_timeout(WAIT).unwrap(),
        (build(1), "typst-maintenance".into())
    );
    assert!(c.latest().is_some());
    let resume = park(&c.entry.runtime);
    drop(c);
    assert!(project_rx.is_empty());
    drop(resume);
    assert_eq!(project_rx.recv_timeout(WAIT).unwrap(), "typst-maintenance");
}

#[test]
fn stale_inflight_build_cannot_publish_after_shutdown() {
    let (provider, c, rx) = Provider::setup("First", "");
    let (gate, entered, resume) = Gate::new();
    *provider.gate.lock() = Some(gate);
    c.request(build(1), BuildTrigger::Initial).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    c.shutdown();
    resume.send(()).unwrap();
    assert!(rx.recv_timeout(WAIT).is_err());
    assert!(c.latest().is_none());
}

#[test]
fn same_generation_refresh_fences_lease_through_failure_and_recovery() {
    let (provider, c, rx) = Provider::setup("First", "");
    let id = build(1);
    let first = publish(&c, &rx, id);
    assert_eq!(first.sequence, 1);
    let initial = c.ide_lease(id, first.sequence).unwrap();
    assert_eq!(initial.snapshot.pages.len(), 1);
    provider.text.lock().0 = "Changed #pagebreak() Second".into();
    let changed = publish(&c, &rx, id);
    assert_eq!(changed.sequence, 2);
    let displayed = c.ide_lease(id, changed.sequence).unwrap();
    assert_eq!(displayed.snapshot.pages.len(), 2);
    assert!(matches!(
        c.ide_lease(id, first.sequence),
        Err(ServiceError::Stale)
    ));
    assert!(matches!(
        c.ide_lease(build(2), changed.sequence),
        Err(ServiceError::Stale)
    ));

    provider.text.lock().0 = "#unknown_variable".into();
    let failed = publish(&c, &rx, id);
    assert_eq!(failed.sequence, 3);
    assert_eq!(failed.outcome, CompileOutcome::Failure);
    assert!(Arc::ptr_eq(
        failed.last_success.as_ref().unwrap(),
        &displayed.snapshot
    ));
    assert!(matches!(
        c.ide_lease(id, failed.sequence),
        Err(ServiceError::Stale)
    ));
    assert!(Arc::ptr_eq(
        &c.ide_lease(id, changed.sequence).unwrap().snapshot,
        &displayed.snapshot
    ));

    provider.text.lock().0 = "Recovered".into();
    let recovered = publish(&c, &rx, id);
    assert_eq!(recovered.sequence, 4);
    assert_eq!(recovered.outcome, CompileOutcome::Success);
    assert_eq!(
        c.ide_lease(id, recovered.sequence)
            .unwrap()
            .snapshot
            .pages
            .len(),
        1
    );
    assert!(matches!(
        c.ide_lease(id, changed.sequence),
        Err(ServiceError::Stale)
    ));
}

#[test]
fn unrelated_buffer_cannot_jump_or_trigger_an_extra_freeze() {
    let (provider, c, rx) = Provider::setup("Main", "unrelated");
    let publication = publish(&c, &rx, build(1));
    assert!(!publication.source_map.contains_key(&file(CHAPTER)));
    assert!(matches!(
        c.jump_from_cursor(query(CHAPTER, 0)),
        Err(ServiceError::Stale)
    ));
    assert_eq!(*provider.requests.lock(), [build(1)]);
}

#[test]
fn one_span_wrapped_across_pages_only_returns_exact_cluster() {
    let text = format!(
        "#set page(width: 90pt,height: 60pt,margin: 5pt)\n{}",
        "天地玄黄".repeat(90)
    );
    let (_, c, rx) = Provider::setup(&text, "");
    let p = publish(&c, &rx, build(1));
    assert_eq!(p.outcome, CompileOutcome::Success, "{:?}", p.diagnostics);
    let lease = c.ide_lease(build(1), 1).unwrap();
    let source = lease.world.source(file(MAIN)).unwrap();
    let offset = text.len() - 6;
    let native = typst_ide::jump_from_cursor(&*lease.snapshot.doc, &source, offset);
    assert!(native.len() > 1, "{native:?}");
    let exact = c.jump_from_cursor(query(MAIN, offset)).unwrap();
    assert_eq!(exact.len(), 1, "{exact:?}");
    assert_eq!(
        exact[0].page_1based as usize,
        native.last().unwrap().page.get()
    );
}
