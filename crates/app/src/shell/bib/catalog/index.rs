use super::*;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs::File,
    io::{self, Read},
};
use typeditor_core::{
    bib::parse_bibtex,
    vfs::{IGNORED_TREE_DIRS, canonical_root, list_project_dir},
};
use typst_syntax::{SyntaxKind, SyntaxNode, ast};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Bibtex,
    Typst,
}

impl Kind {
    pub(super) fn for_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?;
        if ext.eq_ignore_ascii_case("bib") {
            Some(Self::Bibtex)
        } else if ext.eq_ignore_ascii_case("typ") {
            Some(Self::Typst)
        } else {
            None
        }
    }
}

type Counts = HashMap<String, usize>;

#[derive(PartialEq, Eq)]
enum Parsed {
    Bibliography(Vec<CitationCatalogEntry>),
    References(Counts),
}

impl Parsed {
    fn changes_catalog(&self, old: &Self, latest: Option<&Publication>) -> bool {
        if self == old {
            return false;
        }
        let (Self::References(current), Self::References(old), Some(latest)) = (self, old, latest)
        else {
            return true;
        };
        let known = |key: &str| {
            latest
                .entries
                .binary_search_by(|entry| entry.key.as_str().cmp(key))
                .is_ok()
        };
        current
            .iter()
            .any(|(key, count)| old.get(key) != Some(count) && known(key))
            || old
                .keys()
                .any(|key| !current.contains_key(key) && known(key))
    }

    fn new(kind: Kind, source: &str) -> Self {
        match kind {
            Kind::Typst => Self::References(references(&typst_syntax::parse(source))),
            Kind::Bibtex => Self::Bibliography(
                parse_bibtex(source)
                    .entries
                    .iter()
                    .filter(|entry| !entry.key.is_empty())
                    .map(|entry| CitationCatalogEntry {
                        key: entry.key.clone(),
                        entry_type: entry.entry_type.clone(),
                        title: entry.title().to_owned(),
                        authors: entry.author().to_owned(),
                        year: entry.year().to_owned(),
                        venue: entry.venue().to_owned(),
                        doi: entry.doi().to_owned(),
                        url: entry.url().to_owned(),
                        abstract_snippet: entry.abstract_text().to_owned(),
                        tags: entry.tags(),
                        cited_count: 0,
                    })
                    .collect(),
            ),
        }
    }
}

fn ungroup(mut expression: ast::Expr<'_>) -> ast::Expr<'_> {
    while let ast::Expr::Parenthesized(group) = expression {
        expression = group.expr();
    }
    expression
}

fn calls(call: ast::FuncCall<'_>, name: &str) -> bool {
    matches!(ungroup(call.callee()), ast::Expr::Ident(id) if id.get() == name)
}

fn citation_key(call: ast::FuncCall<'_>) -> Option<std::borrow::Cow<'_, str>> {
    if !calls(call, "cite") {
        return None;
    }
    let arg = call
        .args()
        .items()
        .find(|arg| !matches!(arg, ast::Arg::Named(_)))?;
    let ast::Arg::Pos(arg) = arg else {
        return None;
    };
    match ungroup(arg) {
        ast::Expr::Label(label) => Some(label.get().into()),
        ast::Expr::FuncCall(label) if calls(label, "label") => {
            let mut args = label.args().items();
            let ast::Arg::Pos(arg) = args.next()? else {
                return None;
            };
            match ungroup(arg) {
                ast::Expr::Str(text) if args.next().is_none() => {
                    Some(text.get().to_string().into())
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn references(root: &SyntaxNode) -> Counts {
    let mut counts = HashMap::new();
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        let Some(node) = children.next() else {
            stack.pop();
            continue;
        };
        let key = match node.kind() {
            SyntaxKind::Ref => node.cast::<ast::Ref>().map(|r| r.target().into()),
            SyntaxKind::FuncCall => node.cast::<ast::FuncCall>().and_then(citation_key),
            SyntaxKind::Raw | SyntaxKind::Str => continue,
            kind if kind.is_trivia() => continue,
            _ => None,
        };
        if let Some(key) = key.filter(|key| !key.is_empty()) {
            *counts.entry(key.into_owned()).or_default() += 1;
        }
        if !node.children().as_slice().is_empty() {
            stack.push(node.children());
        }
    }
    counts
}

fn ignored(relative: &Path) -> bool {
    relative.iter().any(|part| {
        part.eq_ignore_ascii_case(".typeditor")
            || IGNORED_TREE_DIRS
                .iter()
                .any(|name| part.eq_ignore_ascii_case(name))
    })
}

fn contained(root: &Path, real: &Path) -> bool {
    real.strip_prefix(root)
        .is_ok_and(|relative| !ignored(relative))
}

fn buffer_path(root: &Path, path: &Path) -> Option<PathBuf> {
    if !contained(root, path) {
        return None;
    }
    let real = match canonical_root(path) {
        Ok(real) => real,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Keep an open snapshot of a removed file, provided its directory
            // is still within the project and the path is not a dangling link.
            if !path
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                return None;
            }
            canonical_root(path.parent()?)
                .inspect_err(|error| tracing::debug!(%error, path = %path.display(), "could not resolve citation buffer directory"))
                .ok()?
                .join(path.file_name()?)
        }
        Err(error) => {
            tracing::debug!(%error, path = %path.display(), "could not resolve citation buffer");
            return None;
        }
    };
    contained(root, &real).then_some(real)
}

struct DiskFile {
    kind: Kind,
    id: FileId,
    revision: FileRev,
    parsed: Parsed,
}
struct CachedBuffer {
    version: Version,
    kind: Kind,
    parsed: Parsed,
}

#[derive(Default)]
pub(super) struct Index {
    disk: BTreeMap<PathBuf, DiskFile>,
    open: BTreeMap<PathBuf, CachedBuffer>,
    latest: Option<Publication>,
    has_bibliography: bool,
}

impl Index {
    pub(super) fn has_bibliography(&self) -> bool {
        self.has_bibliography
    }

    pub(super) fn refresh(
        &mut self,
        vfs: &Vfs,
        disk: bool,
        buffers: Vec<Buffer>,
        mut previous: Publication,
        cancel: &AtomicBool,
    ) -> Option<Publication> {
        let root = &vfs.config().root;
        let mut overlays: BTreeMap<PathBuf, (Kind, Buffer)> = BTreeMap::new();
        for buffer in buffers {
            if stopped(cancel) {
                return None;
            }
            let Some(path) = buffer_path(root, &buffer.path) else {
                continue;
            };
            let Some(kind) = Kind::for_path(&path).or_else(|| Kind::for_path(&buffer.path)) else {
                continue;
            };
            match overlays.entry(path) {
                Entry::Occupied(mut entry)
                    if buffer.version.dirty && !entry.get().1.version.dirty =>
                {
                    entry.insert((kind, buffer));
                }
                Entry::Vacant(entry) => {
                    entry.insert((kind, buffer));
                }
                Entry::Occupied(_) => {}
            }
        }
        let open_bib = overlays.values().any(|(kind, _)| *kind == Kind::Bibtex);
        let scanned = disk || (!self.has_bibliography && open_bib);
        if scanned {
            self.scan(vfs, &overlays, open_bib, cancel);
        }
        if stopped(cancel) {
            return None;
        }
        if !self.has_bibliography {
            self.open.clear();
            self.latest = None;
            return Some(
                if previous.entries.is_empty() && previous.counts.is_empty() {
                    previous
                } else {
                    Publication::default()
                },
            );
        }
        let mut changed = scanned || self.open.len() != overlays.len();
        let mut open = BTreeMap::new();
        for (path, (kind, buffer)) in overlays {
            if stopped(cancel) {
                return None;
            }
            let old = self.open.remove(&path);
            let parsed = match old {
                Some(old) if old.version == buffer.version && old.kind == kind => old.parsed,
                old => {
                    let parsed = Parsed::new(kind, &snapshot_text(&buffer.text));
                    if !changed {
                        changed = old.is_none_or(|old| {
                            parsed.changes_catalog(&old.parsed, self.latest.as_ref())
                        });
                    }
                    parsed
                }
            };
            open.insert(
                path,
                CachedBuffer {
                    version: buffer.version,
                    kind,
                    parsed,
                },
            );
        }
        self.open = open;
        if !changed && let Some(latest) = &self.latest {
            return Some(latest.clone());
        }

        let effective: BTreeMap<_, _> = self
            .disk
            .iter()
            .map(|(path, file)| (path, &file.parsed))
            .chain(self.open.iter().map(|(path, file)| (path, &file.parsed)))
            .collect();
        let mut entries = BTreeMap::new();
        for parsed in effective.values() {
            if stopped(cancel) {
                return None;
            }
            if let Parsed::Bibliography(bib) = parsed {
                for entry in bib {
                    entries.entry(entry.key.as_str()).or_insert(entry);
                }
            }
        }
        let mut counts = HashMap::new();
        for parsed in effective.values() {
            if stopped(cancel) {
                return None;
            }
            if let Parsed::References(refs) = parsed {
                for (key, count) in refs {
                    if entries.contains_key(key.as_str()) {
                        *counts.entry(key.clone()).or_default() += count;
                    }
                }
            }
        }
        let entries: Vec<_> = entries
            .into_values()
            .map(|entry| CitationCatalogEntry {
                cited_count: counts.get(&entry.key).copied().unwrap_or_default(),
                ..entry.clone()
            })
            .collect();
        if entries.as_slice() != previous.entries.as_ref() {
            previous.entries = entries.into();
        }
        if counts != *previous.counts {
            previous.counts = Arc::new(counts);
        }
        self.latest = Some(previous.clone());
        Some(previous)
    }

    fn scan(
        &mut self,
        vfs: &Vfs,
        overlays: &BTreeMap<PathBuf, (Kind, Buffer)>,
        open_bib: bool,
        cancel: &AtomicBool,
    ) {
        let root = &vfs.config().root;
        let Some(paths) = Self::discover(root, cancel) else {
            return;
        };
        self.has_bibliography = open_bib || paths.values().any(|kind| *kind == Kind::Bibtex);
        let mut next = BTreeMap::new();
        for (path, kind) in paths {
            if stopped(cancel) {
                return;
            }
            let old = self.disk.remove(&path);
            let file = if !self.has_bibliography {
                None
            } else if overlays.contains_key(&path) {
                old
            } else {
                Self::read_disk(vfs, &path, kind, old)
            };
            if let Some(file) = file {
                next.insert(path, file);
            }
        }
        for (path, file) in std::mem::replace(&mut self.disk, next) {
            if stopped(cancel) {
                break;
            }
            // Open tabs own the lifetime of their VFS records. Release only
            // a discovered file whose path is now gone and has no overlay.
            if !overlays.contains_key(&path)
                && path
                    .symlink_metadata()
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                vfs.release_clean(file.id);
            }
        }
    }

    fn discover(root: &Path, cancel: &AtomicBool) -> Option<BTreeMap<PathBuf, Kind>> {
        let mut dirs = vec![PathBuf::new()];
        let mut visited = HashSet::new();
        let mut paths = BTreeMap::new();
        while let Some(dir) = dirs.pop() {
            if stopped(cancel) {
                return None;
            }
            let Ok(real) = canonical_root(&root.join(&dir)).inspect_err(|error| {
                tracing::debug!(%error, directory = %dir.display(), "could not resolve citation directory");
            }) else {
                continue;
            };
            if !contained(root, &real) || !visited.insert(real) {
                continue;
            }
            let Ok(rows) = list_project_dir(root, &dir, false).inspect_err(|error| {
                tracing::debug!(%error, directory = %dir.display(), "could not list citation directory");
            }) else {
                continue;
            };
            for row in rows {
                if stopped(cancel) {
                    return None;
                }
                if ignored(&row.relative) {
                    continue;
                }
                if row.is_dir {
                    dirs.push(row.relative);
                    continue;
                }
                let Some(kind) = Kind::for_path(&row.path) else {
                    continue;
                };
                let Ok(real) = canonical_root(&row.path).inspect_err(|error| {
                    tracing::debug!(%error, path = %row.path.display(), "could not resolve citation file");
                }) else {
                    continue;
                };
                if !contained(root, &real) || row.bytes > media::TEXT_LIMIT {
                    continue;
                }
                paths
                    .entry(real.clone())
                    .or_insert_with(|| Kind::for_path(&real).unwrap_or(kind));
            }
        }
        Some(paths)
    }
    fn read_disk(vfs: &Vfs, path: &Path, kind: Kind, old: Option<DiskFile>) -> Option<DiskFile> {
        if let Some(old) = old
            && old.kind == kind
            && vfs.revision(old.id) == Some(old.revision)
        {
            return Some(old);
        }

        // file_id registers a native watch record even for files outside the
        // compiler's read set. For lowercase .typ it also seeds the syntax tree.
        let id = vfs.file_id(path)
            .inspect_err(|error| tracing::debug!(%error, path = %path.display(), "could not register citation file"))
            .ok()?;
        let (revision, parsed) = match kind {
            Kind::Typst => {
                let (revision, source) = vfs.source(id)
                    .inspect_err(|error| tracing::debug!(%error, path = %path.display(), "could not parse citation source"))
                    .ok()?;
                (revision, Parsed::References(references(source.root())))
            }
            Kind::Bibtex => {
                let revision = vfs.revision(id)?;
                let text = Self::read_bibtex(path)
                    .inspect_err(|error| tracing::debug!(%error, path = %path.display(), "could not read bibliography"))
                    .ok()?;
                if vfs.revision(id) != Some(revision) {
                    return None;
                }
                (revision, Parsed::new(kind, &text))
            }
        };
        Some(DiskFile {
            kind,
            id,
            revision,
            parsed,
        })
    }

    fn read_bibtex(path: &Path) -> io::Result<String> {
        let meta = path.symlink_metadata()?;
        let limit = media::TEXT_LIMIT;
        if !meta.is_file() || meta.len() > limit || canonical_root(path)? != path {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut text = String::new();
        File::open(path)?
            .take(limit + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(text)
    }
}

fn stopped(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}
