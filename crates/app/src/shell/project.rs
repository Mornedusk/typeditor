mod resolve;
use super::*;
pub(super) use resolve::{Plan, Start, explicit, is_typ, resolve};
use std::{
    fs,
    io::{self, Write},
};
use typeditor_core::{
    compiler::SearchIndex,
    vfs::{WatchGuard, canonical_root},
};

/// Resolve an incoming path on an I/O worker, using the VFS spelling (including
/// normal drive and UNC paths on Windows). A new file may only have a parent.
/// Callers still enforce project containment before admitting a document.
pub(super) fn canonical_or_clean(path: &Path) -> io::Result<PathBuf> {
    match canonical_root(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return Err(e);
            };
            Ok(canonical_root(parent)?.join(name))
        }
        result => result,
    }
}

/// Convert a user-selected entry to the relative form required by ProjectConfig.
/// The caller supplies a canonical workspace root.
pub(super) fn relative_entry(root: &Path, path: &Path) -> io::Result<PathBuf> {
    canonical_or_clean(&root.join(path))?
        .strip_prefix(root)
        .map(Path::to_owned)
        .map_err(|_| io::ErrorKind::InvalidInput.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    Build,
    Tree,
    FileState,
}

/// Crossbeam receivers are blocking. A single sleeping bridge owns no VFS,
/// compiler or window leases. Both upstream mailboxes and the async handoff
/// are bounded, and dropping the project disconnects the shutdown channel.
pub(super) struct Signals {
    pub receiver: async_channel::Receiver<Signal>,
    _stop: crossbeam_channel::Sender<()>,
}
impl Signals {
    fn new(compiler: &Compiler, vfs: &Vfs) -> io::Result<Self> {
        let builds = compiler.subscribe();
        let files = vfs.subscribe();
        let tree = vfs.subscribe_tree();
        let state = vfs.subscribe_file_state();
        let (stop, shutdown) = crossbeam_channel::bounded::<()>(0);
        let (tx, receiver) = async_channel::bounded(2);
        std::thread::Builder::new()
            .name("project-events".into())
            .spawn(move || {
                loop {
                    let signal = crossbeam_channel::select! {
                        recv(shutdown)->_=>break,
                        recv(builds)->r=>r.map(|()|Signal::Build),
                        recv(files)->r=>r.map(|()|Signal::Build),
                        recv(tree)->r=>r.map(|()|Signal::Tree),
                        recv(state)->r=>r.map(|()|Signal::FileState),
                    };
                    let Ok(signal) = signal else { break };
                    if tx.send_blocking(signal).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            receiver,
            _stop: stop,
        })
    }
}

/// Both desktop and JSONL sessions use the same file admission, fonts,
/// watch guard, compiler runtime and debounce policy.
pub(super) struct Engine {
    pub vfs: Vfs,
    pub compiler: Arc<Compiler>,
    pub watch: WatchGuard,
}

fn require_text(check: typeditor_core::vfs::FileKindCheck) -> io::Result<()> {
    if matches!(check, typeditor_core::vfs::FileKindCheck::Text { .. }) {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}
impl Engine {
    pub fn open(mut config: ProjectConfig, settings: &Settings) -> gpui::Result<Self> {
        // VFS construction eagerly loads main. Reject invalid entries first.
        let path = resolve::entry_path(&mut config)?;
        require_text(typeditor_core::vfs::inspect_path_for_editor(
            &path,
            media::TEXT_LIMIT,
        )?)?;
        let vfs = settings.open_vfs(config)?;
        let watch = vfs.watch()?;
        let compiler = Arc::new(Compiler::new(Arc::new(vfs.clone()))?);
        settings.configure_compiler(&compiler);
        Ok(Self {
            vfs,
            compiler,
            watch,
        })
    }
}

/// A retained snapshot is available for navigation, but is never a new success.
pub(super) fn current_success(publication: &BuildPublication) -> Option<&Arc<PreviewSnapshot>> {
    publication.last_success.as_ref().filter(|snapshot| {
        publication.outcome == CompileOutcome::Success
            && (snapshot.id, snapshot.sequence) == (publication.id, publication.sequence)
    })
}

pub(super) struct Project {
    pub lsp: Option<typeditor_core::lsp::LspClient>,
    pub language: lsp_panel::LanguageService,
    pub signals: Signals,
    pub rebased: HashMap<FileId, (FileRev, EditorDocument)>,
    pub scanning: bool,
    pub rescan: bool,
    pub vfs: Vfs,
    pub compiler: Arc<Compiler>,
    pub tree: explorer::Explorer,
    pub wanted: BuildId,
    /// Explicit Compile owns the title controls until its (build, request ticket) completes.
    pub manual_compile: Option<(BuildId, u64)>,
    pub latest: Option<Arc<BuildPublication>>,
    /// Display-only fallback. Commands and jumps still require the current build.
    pub last_search_index: Option<Arc<SearchIndex>>,
    pub dependencies: explorer::Dependencies,
    pub missing: bool,
    pub deferred: bool,
    tab_io: Option<async_channel::Receiver<()>>,
    _watch: WatchGuard,
}

impl Drop for Project {
    fn drop(&mut self) {
        if let Some(client) = &self.lsp {
            client.shutdown();
        }
    }
}

impl Project {
    /// Preserve request order across close -> immediate reopen, including
    /// aliases. Await the predecessor without tying up an executor thread.
    pub fn tab_task<T: Send + 'static>(
        &mut self,
        cx: &mut Cx,
        job: impl FnOnce(&Vfs) -> T + Send + 'static,
    ) -> Task<T> {
        let (done, tail) = async_channel::bounded(1);
        let predecessor = self.tab_io.replace(tail);
        let vfs = self.vfs.clone();
        cx.background_spawn(async move {
            if let Some(ready) = predecessor {
                let _ = ready.recv().await;
            }
            let output = job(&vfs);
            drop(done);
            output
        })
    }

    pub fn root(&self) -> &Path {
        &self.vfs.config().root
    }
    pub fn main(&self) -> &Path {
        &self.vfs.config().main
    }
    pub fn current(&self) -> Option<&BuildPublication> {
        self.latest
            .as_deref()
            .filter(|p| p.id == self.wanted && self.vfs.build_id() == p.id)
    }
    /// A failed refresh can retain the previous success on the same build.
    pub fn displayed_snapshot(&self) -> Option<(BuildId, u64)> {
        let publication = self.current()?;
        let snapshot = publication.last_success.as_ref()?;
        (publication.id == snapshot.id).then_some((snapshot.id, snapshot.sequence))
    }
    /// Check both the UI and the producer. A new result may already be
    /// published before the shell has handled its wake.
    pub fn accepts_source(&self, key: (BuildId, u64)) -> bool {
        self.displayed_snapshot() == Some(key)
            && self.compiler.latest().is_some_and(|publication| {
                publication.id == key.0
                    && publication
                        .last_success
                        .as_ref()
                        .is_some_and(|s| (s.id, s.sequence) == key)
            })
    }
    pub fn open(
        plan: impl Into<Plan>,
        overlays: Vec<Overlay>,
        settings: Settings,
    ) -> gpui::Result<(Self, Opened)> {
        let Plan { config, inventory } = plan.into();
        let Engine {
            vfs,
            compiler,
            watch,
        } = Engine::open(config, &settings)?;
        let mut rebased = HashMap::new();
        for saved in overlays {
            // A fresh epoch starts revisions at zero. Only transfer local changes
            // if its actual on-disk baseline still matches the old editor.
            require_text(vfs.inspect_for_editor(&saved.path, media::TEXT_LIMIT)?)?;
            let id = vfs.file_id(&saved.path)?;
            let (base_rev, source) = vfs.source(id)?;
            if id != saved.id || saved.disk != DiskStamp::new(source.text()) {
                return Err(io::Error::other(saved.path.display().to_string()).into());
            }
            if saved.rev != saved.saved {
                vfs.apply_edit(EditTxn {
                    id,
                    base_rev,
                    new_rev: saved.rev,
                    range_utf8: 0..source.text().len(),
                    inserted: saved.text.to_string().into(),
                    rope_snapshot: Some(saved.text),
                })?;
            } else if base_rev != saved.saved {
                rebased.insert(
                    id,
                    (
                        base_rev,
                        EditorDocument::from_rope(
                            saved.path,
                            base_rev,
                            vfs.build_id(),
                            source,
                            saved.text,
                        ),
                    ),
                );
            }
        }
        let doc = Opened::read(&vfs, &vfs.config().main)?;
        let signals = Signals::new(&compiler, &vfs)?;
        let tree = match inventory {
            Some(snapshot) if snapshot.is_current(&vfs.config().root) => snapshot,
            _ => explorer::Explorer::open(&vfs.config().root, Some(&vfs))?,
        }
        .for_project(&vfs.config().main);
        let wanted = vfs.build_id();
        let deferred = !settings.should_compile(BuildTrigger::Initial);
        if !deferred {
            compiler.request(wanted, BuildTrigger::Initial)?;
        }
        Ok((
            Self {
                lsp: None,
                language: Default::default(),
                vfs,
                compiler,
                signals,
                rebased,
                scanning: false,
                rescan: false,
                tree,
                wanted,
                manual_compile: None,
                latest: None,
                last_search_index: None,
                dependencies: Arc::default(),
                missing: false,
                deferred,
                tab_io: None,
                _watch: watch,
            },
            doc,
        ))
    }
}

pub(super) struct Overlay {
    pub path: PathBuf,
    pub id: FileId,
    pub rev: FileRev,
    pub saved: FileRev,
    pub disk: DiskStamp,
    pub text: Rope,
}

/// Content identity of the last accepted disk revision. Computed on I/O workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DiskStamp {
    len: u64,
    blake3: [u8; 32],
}

impl DiskStamp {
    pub fn new(text: &str) -> Self {
        Self {
            len: text.len() as u64,
            blake3: blake3::hash(text.as_bytes()).into(),
        }
    }

    pub fn from_rope(text: &Rope) -> Self {
        let mut hash = blake3::Hasher::new();
        for chunk in text.chunks() {
            hash.update(chunk.as_bytes());
        }
        Self {
            len: text.len() as u64,
            blake3: hash.finalize().into(),
        }
    }
}

pub(super) struct Opened {
    pub disk: DiskStamp,
    pub path: PathBuf,
    pub id: FileId,
    pub rev: FileRev,
    pub source: typst_syntax::Source,
    pub doc: EditorDocument,
}
pub(super) enum TabContent {
    Document(Box<Opened>),
    Attachment(media::Attachment),
}

impl Opened {
    pub fn inspect(vfs: &Vfs, path: &Path) -> gpui::Result<TabContent> {
        let check = vfs.inspect_for_editor(path, media::TEXT_LIMIT)?;
        if let Some(file) = media::Attachment::from_check(path, check) {
            return Ok(TabContent::Attachment(file));
        }
        Self::read(vfs, path)
            .map(Box::new)
            .map(TabContent::Document)
    }
    fn read(vfs: &Vfs, path: &Path) -> gpui::Result<Self> {
        if media::Kind::of(path).is_some() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
        }
        let id = vfs.file_id(path)?;
        let path = id
            .vpath()
            .realize(&vfs.config().root)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let (rev, source) = vfs.source(id)?;
        let doc = EditorDocument::from_source(&path, rev, vfs.build_id(), source.clone());
        Ok(Self {
            path,
            id,
            rev,
            disk: DiskStamp::new(source.text()),
            source,
            doc,
        })
    }
}

/// Explicit creation only. A second launch or a concurrent project creator
/// must never truncate an existing main.typ, even through a symlink.
pub(super) fn create(dir: &Path, template: K, english: bool) -> io::Result<PathBuf> {
    let path = dir.join("main.typ");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(template_text(template, english).as_bytes())?;
    file.sync_all()?;
    Ok(path)
}

fn template_text(template: K, en: bool) -> String {
    let title = if en {
        template.en_us()
    } else {
        template.zh_cn()
    };
    let settings = if en {
        "#set text(lang: \"en\")\n"
    } else {
        "#set text(lang: \"zh\", font: (\"Libertinus Serif\", \"Microsoft YaHei\", \"SimSun\", \"PingFang SC\", \"Noto Sans CJK SC\"))\n"
    };
    let body = match template {
        K::Book3000 => {
            let chapter = if en { "Chapter" } else { "第" };
            let mut out =
                String::from("#set page(numbering: \"1\")\n#set heading(numbering: \"1.1\")\n");
            use std::fmt::Write;
            for i in 1u32..=3000 {
                if i > 1 {
                    out.push_str("#pagebreak()\n")
                }
                if (i - 1) % 10 == 0 {
                    let _ = writeln!(
                        out,
                        "= {chapter} {}{} <ch-{}>",
                        i.div_ceil(10),
                        if en { "" } else { " 章" },
                        i.div_ceil(10)
                    );
                }
                let _ = writeln!(out, "== {title} · {i} <p-{i}>\n");
            }
            out
        }
        K::Slides => format!(
            "#set page(width: 25.6cm, height: 14.4cm, margin: 1.5cm)\n#set text(size: 22pt)\n#align(center + horizon)[#text(36pt, weight: \"bold\")[{title}]]\n#pagebreak()\n= {}\n\n- …\n",
            if en { "Overview" } else { "概览" }
        ),
        K::AcademicPaper => format!(
            "#set page(numbering: \"1\")\n#set heading(numbering: \"1.1\")\n#align(center)[#text(20pt, weight: \"bold\")[{title}]]\n\n{}\n",
            if en {
                "= Abstract\n\n= Introduction\n\n= Methods\n\n= Results\n\n= Conclusion"
            } else {
                "= 摘要\n\n= 引言\n\n= 研究方法\n\n= 结果\n\n= 结论"
            }
        ),
        K::Resume => format!(
            "#set page(margin: 2cm)\n#show heading: set text(fill: rgb(\"#126f70\"))\n#text(22pt, weight: \"bold\")[{title}]\n#line(length: 100%)\n{}\n",
            if en {
                "= Education\n\n= Experience\n\n= Projects\n\n= Skills"
            } else {
                "= 教育背景\n\n= 工作经历\n\n= 项目经历\n\n= 专业技能"
            }
        ),
        _ => return String::new(),
    };
    settings.to_owned() + &body
}

#[::core::prelude::v1::test]
fn stamp_matches_saved_rope_and_distinguishes_same_length_external_rewrites() {
    let text = "甲🙂
"
    .repeat(2048);
    let stamp = DiskStamp::from_rope(&Rope::from_str(&text));
    assert!(size_of::<DiskStamp>() <= 48);
    assert_eq!(stamp, DiskStamp::new(&text));
    assert_ne!(stamp, DiskStamp::new(&text.replacen('甲', "乙", 1)));
    assert_ne!(stamp, DiskStamp::new(text.trim_end()));
}
