use super::*;
use std::{
    fs,
    io::{self, Write},
};
use typeditor_core::vfs::WatchGuard;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    Build,
    Tree,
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

pub(super) struct Project {
    pub signals: Signals,
    pub scanning: bool,
    pub rescan: bool,
    pub vfs: Vfs,
    pub compiler: Arc<Compiler>,
    pub files: Arc<[PathBuf]>,
    pub wanted: BuildId,
    pub latest: Option<Arc<BuildPublication>>,
    pub success_time: Option<(BuildId, u64)>,
    pub dependencies: Vec<PathBuf>,
    pub missing: bool,
    _watch: WatchGuard,
}

impl Project {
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
    pub fn open(
        config: ProjectConfig,
        overlays: Vec<Overlay>,
        settings: Settings,
    ) -> gpui::Result<(Self, Opened)> {
        let vfs = settings.open_vfs(config)?;
        let watch = vfs.watch()?;
        for saved in overlays {
            // A fresh epoch starts revisions at zero. Only transfer local changes
            // if its actual on-disk baseline still matches the old editor.
            let id = vfs.file_id(&saved.path)?;
            let (_, source) = vfs.source(id)?;
            if id != saved.id || saved.disk != source.text() {
                return Err(io::Error::other(saved.path.display().to_string()).into());
            }
            if saved.rev.0 > 0 {
                vfs.apply_edit(EditTxn {
                    id,
                    base_rev: FileRev(0),
                    new_rev: saved.rev,
                    range_utf8: 0..source.text().len(),
                    inserted: saved.text.to_string().into(),
                    rope_snapshot: Some(saved.text),
                })?;
            }
        }
        let doc = Opened::read(&vfs, &vfs.config().main)?;
        let compiler = Arc::new(Compiler::new(Arc::new(vfs.clone()))?);
        let signals = Signals::new(&compiler, &vfs)?;
        let files = scan(&vfs.config().root)?;
        settings.configure_compiler(&compiler);
        let wanted = vfs.build_id();
        if settings.should_compile(BuildTrigger::Initial) {
            compiler.request(wanted, BuildTrigger::Initial)?;
        }
        Ok((
            Self {
                vfs,
                compiler,
                signals,
                scanning: false,
                rescan: false,
                files,
                wanted,
                latest: None,
                success_time: None,
                dependencies: vec![],
                missing: false,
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
    pub disk: Rope,
    pub text: Rope,
}

pub(super) struct Opened {
    pub path: PathBuf,
    pub id: FileId,
    pub rev: FileRev,
    pub source: typst_syntax::Source,
    pub doc: EditorDocument,
}
impl Opened {
    pub fn read(vfs: &Vfs, path: &Path) -> gpui::Result<Self> {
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
            source,
            doc,
        })
    }
}

pub(super) fn scan(root: &Path) -> io::Result<Arc<[PathBuf]>> {
    let mut stack = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if dir != root => continue,
            Err(err) => return Err(err),
        };
        for e in entries.flatten() {
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir()
                && !matches!(
                    e.file_name().to_str(),
                    Some(".git" | ".hg" | ".svn" | "node_modules" | "target")
                )
            {
                stack.push(e.path());
            } else if kind.is_file() {
                files.push(e.path())
            }
        }
    }
    files.sort();
    Ok(files.into())
}

pub(super) enum Start {
    Project(ProjectConfig),
    Empty(PathBuf),
    Media(media::Attachment),
}

// Only static strings in real Typst module expressions may enlarge the
// project. Comments, quoted examples, package specs and dynamic paths cannot.
fn import_depth(source: &str) -> usize {
    use typst_syntax::{ast, parse};
    let syntax = parse(source);
    let mut nodes = vec![&syntax];
    let mut depth = 0;
    while let Some(node) = nodes.pop() {
        nodes.extend(node.children());
        let expr = if let Some(import) = node.cast::<ast::ModuleImport>() {
            import.source()
        } else if let Some(include) = node.cast::<ast::ModuleInclude>() {
            include.source()
        } else {
            continue;
        };
        if let ast::Expr::Str(string) = expr {
            let path = string.get();
            let mut inside = 0usize;
            let mut up = 0;
            if path.starts_with(['@', '/']) {
                continue;
            }
            for part in path.split('/') {
                match part {
                    "" | "." => {}
                    ".." if inside > 0 => inside -= 1,
                    ".." => up += 1,
                    _ => inside += 1,
                }
            }
            depth = depth.max(up);
        }
    }
    depth
}

pub(super) fn resolve(path: PathBuf) -> io::Result<Start> {
    let path = std::path::absolute(path)?;
    if path.is_dir() {
        let entry = if path.join("main.typ").is_file() {
            PathBuf::from("main.typ")
        } else {
            let files = scan(&path)?;
            let Some(file) = files
                .iter()
                .find(|p| p.extension().is_some_and(|e| e == "typ"))
            else {
                return Ok(Start::Empty(path));
            };
            file.strip_prefix(&path)
                .map_err(|_| io::ErrorKind::InvalidInput)?
                .to_path_buf()
        };
        return Ok(Start::Project(ProjectConfig::new(path, entry)));
    }
    let metadata = path.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    if let Some(kind) = media::Kind::of(&path) {
        return Ok(Start::Media(media::Attachment {
            path,
            kind,
            bytes: metadata.len(),
        }));
    }
    let mut root = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("typ"))
    {
        let depth = import_depth(&fs::read_to_string(&path)?);
        if depth > 0 {
            // Never promote a malformed import to a recursive drive-root watch.
            if let Some(candidate) = root.ancestors().nth(depth)
                && candidate.parent().is_some()
                && candidate.is_dir()
            {
                root = candidate;
            }
        }
    }
    let main = path
        .strip_prefix(root)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    Ok(Start::Project(ProjectConfig::new(root, main)))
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
