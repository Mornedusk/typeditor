use super::*;
use std::{collections::BTreeMap, io::Read, path::Component};
use typst_syntax::{ast, parse};

pub(crate) struct Plan {
    pub config: ProjectConfig,
    pub(super) inventory: Option<explorer::Explorer>,
}

impl From<ProjectConfig> for Plan {
    fn from(config: ProjectConfig) -> Self {
        Self {
            config,
            inventory: None,
        }
    }
}

pub(crate) enum Start {
    Project(Plan),
    Empty(explorer::Explorer),
    Media(media::Attachment),
}

pub(crate) fn is_typ(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("typ"))
}

pub(super) fn entry_path(config: &mut ProjectConfig) -> io::Result<PathBuf> {
    if !config.root.is_absolute()
        || !config
            .main
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    config.root = canonical_root(&config.root)?;
    config.main = relative_entry(&config.root, &config.main)?;
    Ok(config.root.join(&config.main))
}

// Only score admitted files. Inspect a short syntax prefix to distinguish
// top-level document markup from examples or headings inside #let bodies.
fn score(file: &Path) -> io::Result<u8> {
    use typeditor_core::vfs::{FileKindCheck, inspect_path_for_editor};
    let FileKindCheck::Text { bytes: size } =
        inspect_path_for_editor(file, media::TEXT_LIMIT).map_err(io::Error::other)?
    else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    if size == 0 {
        return Ok(0);
    }
    let mut bytes = [0; 8192];
    let len = size.min(bytes.len() as u64) as usize;
    fs::File::open(file)?.read_exact(&mut bytes[..len])?;
    // An incomplete scalar at the end of this prefix is harmless for ranking.
    let tree = parse(&String::from_utf8_lossy(&bytes[..len]));
    let Some(body) = tree.cast::<ast::Markup>() else {
        return Ok(1);
    };
    let mut rank = 1;
    for expr in body.exprs() {
        match expr {
            ast::Expr::Heading(_) | ast::Expr::ShowRule(_) => return Ok(3),
            ast::Expr::SetRule(rule) if matches!(rule.target(), ast::Expr::Ident(i) if i.as_str() == "page") =>
            {
                return Ok(3);
            }
            ast::Expr::FuncCall(call) if matches!(call.callee(), ast::Expr::Ident(i) if i.as_str() == "bibliography") =>
            {
                return Ok(3);
            }
            ast::Expr::Text(_)
            | ast::Expr::Equation(_)
            | ast::Expr::FuncCall(_)
            | ast::Expr::ModuleInclude(_) => rank = 2,
            _ => {}
        }
    }
    Ok(rank)
}

fn choose<'a>(files: impl Iterator<Item = &'a PathBuf>) -> Option<&'a Path> {
    let files = files.filter(|p| is_typ(p)).take(32).collect::<Vec<_>>();
    let mut best = None;
    for &file in &files {
        if let Ok(rank) = score(file)
            && best.is_none_or(|(old, _)| rank > old)
        {
            best = Some((rank, file.as_path()));
            if rank == 3 {
                break;
            }
        }
    }
    best.map(|(_, file)| file)
        .or_else(|| files.first().map(|p| p.as_path()))
}

#[derive(Default)]
struct Sources {
    parents: Vec<(usize, PathBuf)>,
    absolute: Vec<PathBuf>,
}
impl Sources {
    fn record(&mut self, value: ast::Expr<'_>, module: bool) {
        let ast::Expr::Str(literal) = value else {
            return;
        };
        let path = literal.get();
        if let Some(path) = path.strip_prefix('/') {
            let target = Path::new(path);
            if !path.is_empty()
                && target
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                self.absolute.push(target.to_owned());
            }
        } else if module && !path.starts_with('@') {
            let mut up = 0;
            let mut target = PathBuf::new();
            for part in Path::new(path.as_str()).components() {
                match part {
                    Component::CurDir => {}
                    Component::ParentDir if target.pop() => {}
                    Component::ParentDir => up += 1,
                    Component::Normal(name) => target.push(name),
                    Component::Prefix(_) | Component::RootDir => return,
                }
            }
            if up > 0 && !target.as_os_str().is_empty() {
                self.parents.push((up, target));
            }
        }
    }
    fn parse(source: &str) -> Self {
        let mut refs = Self::default();
        let syntax = parse(source);
        let mut nodes = vec![&syntax];
        while let Some(node) = nodes.pop() {
            nodes.extend(node.children());
            if let Some(import) = node.cast::<ast::ModuleImport>() {
                refs.record(import.source(), true)
            } else if let Some(include) = node.cast::<ast::ModuleInclude>() {
                refs.record(include.source(), true)
            } else if let Some(call) = node.cast::<ast::FuncCall>()
                && matches!(call.callee(), ast::Expr::Ident(id) if matches!(id.as_str(), "image" | "bibliography"))
                && let Some(path) = call.args().items().find_map(|arg| match arg {
                    ast::Arg::Pos(expr) => Some(expr),
                    _ => None,
                })
            {
                refs.record(path, false);
            }
        }
        refs.parents.sort_unstable();
        refs.parents.dedup();
        refs.absolute.sort();
        refs.absolute.dedup();
        refs
    }
    fn root<'a>(&self, dir: &'a Path) -> &'a Path {
        // A missing module must not widen the workspace or hide a nearer real import.
        let (depth, base) = self
            .parents
            .iter()
            .rev()
            .find_map(|(depth, target)| {
                let base = dir.ancestors().nth(*depth)?;
                (base.parent().is_some() && base.join(target).is_file()).then_some((*depth, base))
            })
            .unwrap_or((0, dir));
        if self.absolute.is_empty() {
            return base;
        }
        dir.ancestors()
            .take(5)
            .skip(depth)
            .take_while(|d| d.parent().is_some())
            .find(|d| self.absolute.iter().all(|p| d.join(p).is_file()))
            .unwrap_or(base)
    }
}

pub(crate) fn explicit(mut config: ProjectConfig) -> io::Result<Start> {
    if let Some(file) = media::Attachment::inspect(&entry_path(&mut config)?)? {
        return Ok(Start::Media(file));
    }
    Ok(Start::Project(config.into()))
}

pub(crate) fn resolve(path: PathBuf, mains: &BTreeMap<String, String>) -> io::Result<Start> {
    let path = canonical_root(&path)?;
    if path.is_dir() {
        let root = path;
        let primary = root.join("main.typ");
        let mut snapshot = None;
        let entry = if primary.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            PathBuf::from("main.typ")
        } else if let Some(saved) = root.to_str().and_then(|k| mains.get(k))
            && is_typ(Path::new(saved))
            && entry_path(&mut ProjectConfig::new(&root, saved)).is_ok_and(|p| p.is_file())
        {
            PathBuf::from(saved)
        } else {
            let listing = explorer::Explorer::open(&root, None)?;
            let Some(file) = choose(listing.files()) else {
                return Ok(Start::Empty(listing));
            };
            let entry = file
                .strip_prefix(&root)
                .map_err(io::Error::other)?
                .to_owned();
            snapshot = Some(listing);
            entry
        };
        let mut config = ProjectConfig::new(root, entry);
        if let Some(file) = media::Attachment::inspect(&entry_path(&mut config)?)? {
            return Ok(Start::Media(file));
        }
        return Ok(Start::Project(Plan {
            config,
            inventory: snapshot,
        }));
    }
    if let Some(file) = media::Attachment::inspect(&path)? {
        return Ok(Start::Media(file));
    }
    let mut root = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if is_typ(&path) {
        let mut text = String::new();
        fs::File::open(&path)?
            .take(media::TEXT_LIMIT)
            .read_to_string(&mut text)?;
        root = Sources::parse(&text).root(root);
    }
    let main = path.strip_prefix(root).map_err(io::Error::other)?;
    Ok(Start::Project(ProjectConfig::new(root, main).into()))
}
