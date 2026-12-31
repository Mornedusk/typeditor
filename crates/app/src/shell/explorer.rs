//! Project listings are immutable, one-directory snapshots. Only an explicit
//! disclosure, locate operation or watch invalidation enumerates another page.
use super::*;
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
};
use typeditor_core::{
    compiler::{DependencyGraph, DependencyKind},
    vfs::list_project_dir,
};
use typeditor_sidebar::panels::{FileScope, TreeData};

#[derive(Clone, PartialEq)]
pub(super) struct Directory {
    items: Arc<[(PathBuf, bool)]>,
    folders: HashSet<PathBuf>,
}
type Page = Arc<Directory>;
pub(super) type Dependencies = Arc<[(PathBuf, &'static str)]>;
type Pages = BTreeMap<PathBuf, Page>;
#[derive(Clone)]
pub(super) struct Explorer {
    pub root: PathBuf,

    pages: Pages,
    stamp: Option<SystemTime>,
    pub(super) scope: FileScope,
}
fn list(root: &Path, vfs: Option<&Vfs>, dir: &Path) -> io::Result<Page> {
    let entries = match vfs {
        Some(v) => v.list_dir(dir, false),
        None => list_project_dir(root, dir, false),
    }
    .map_err(io::Error::other)?;
    let folders = entries
        .iter()
        .filter(|e| e.is_dir)
        .map(|e| e.relative.clone())
        .collect();
    Ok(Arc::new(Directory {
        items: entries.into_iter().map(|e| (e.path, e.is_dir)).collect(),
        folders,
    }))
}
impl Explorer {
    pub fn open(root: &Path, vfs: Option<&Vfs>) -> io::Result<Self> {
        let stamp = fs::metadata(root)?.modified().ok();
        let page = list(root, vfs, Path::new(""))?;
        Ok(Self {
            root: root.to_owned(),
            pages: BTreeMap::from([(PathBuf::new(), page)]),
            stamp,
            scope: FileScope::ProjectFiles,
        })
    }
    /// A folder inventory may be reused when resolution finds a main entry.
    /// Bind the default scope here regardless of how the inventory was loaded.
    pub fn for_project(mut self, main: &Path) -> Self {
        if project::is_typ(main) {
            self.scope = FileScope::MainDag;
        }
        self
    }
    pub fn is_current(&self, root: &Path) -> bool {
        self.root == root
            && self.stamp.is_some()
            && self.stamp == fs::metadata(root).and_then(|m| m.modified()).ok()
    }
    pub fn files(&self) -> impl Iterator<Item = &PathBuf> {
        self.files_from(PathBuf::new(), 0).map(|(_, _, file)| file)
    }
    pub fn files_from(
        &self,
        dir: PathBuf,
        offset: usize,
    ) -> impl Iterator<Item = (&PathBuf, usize, &PathBuf)> {
        self.pages
            .range(dir.clone()..)
            .flat_map(move |(path, page)| {
                let first = if *path == dir { offset } else { 0 };
                page.items
                    .iter()
                    .enumerate()
                    .skip(first)
                    .filter_map(move |(i, (file, folder))| (!folder).then_some((path, i, file)))
            })
    }
    pub fn refresh(&self, vfs: &Vfs) -> Option<Pages> {
        let changed = self
            .pages
            .iter()
            .filter_map(|(dir, prev)| {
                let next = list(&self.root, Some(vfs), dir).ok()?;
                (next != *prev).then(|| (dir.clone(), next))
            })
            .collect::<Pages>();
        (!changed.is_empty()).then_some(changed)
    }
    pub fn merge(&mut self, changes: Pages) {
        self.pages.extend(changes);
        // A renamed or removed directory must not reappear via a stale child page.
        let mut live = HashSet::new();
        for dir in self.pages.keys() {
            if dir.as_os_str().is_empty()
                || dir.parent().is_some_and(|parent| {
                    live.contains(parent)
                        && self
                            .pages
                            .get(parent)
                            .is_some_and(|p| p.folders.contains(dir))
                })
            {
                live.insert(dir.clone());
            }
        }
        self.pages.retain(|dir, _| live.contains(dir));
    }
}
pub(super) fn reachable(graph: Option<&DependencyGraph>, main: PathBuf) -> Dependencies {
    let mut result = vec![(main.clone(), "")];
    let Some(g) = graph else { return result.into() };
    let Some(id) = g.main else {
        return result.into();
    };
    let paths: HashMap<_, _> = g.nodes.iter().map(|n| (n.id, &n.path)).collect();
    if paths.get(&id).copied() != Some(&main) {
        return result.into();
    }
    let mut edges: HashMap<_, Vec<_>> = HashMap::new();
    for edge in g.edges.iter() {
        edges.entry(edge.from).or_default().push(edge)
    }
    let mut visited = HashSet::from([id]);
    let mut queue = VecDeque::from([id]);
    while let Some(parent) = queue.pop_front() {
        for e in edges.get(&parent).into_iter().flatten() {
            if visited.insert(e.to)
                && let Some(path) = paths.get(&e.to)
            {
                let role = match e.kind {
                    DependencyKind::Import => "import",
                    DependencyKind::Include => "include",
                    DependencyKind::Bibliography => "bib",
                    DependencyKind::Image => "image",
                    DependencyKind::Asset => "asset",
                };
                result.push(((*path).clone(), role));
                queue.push_back(e.to);
            }
        }
    }
    result.into()
}

impl Workbench {
    pub(super) fn explorer(&self) -> Option<&Explorer> {
        self.session
            .project
            .as_ref()
            .map(|p| &p.tree)
            .or(self.session.folder.as_ref())
    }
    fn explorer_mut(&mut self) -> Option<&mut Explorer> {
        self.session
            .project
            .as_mut()
            .map(|p| &mut p.tree)
            .or(self.session.folder.as_mut())
    }
    pub(super) fn browse(&mut self, tree: Explorer, w: &mut Window, cx: &mut Cx) {
        self.nav.nav_serial += 1;
        self.close_canvas(w, cx);
        self.layout.tab_strip.invalidate();
        self.set_active_tab(None, cx);
        self.session.tabs.clear();
        self.clear_media(w, cx);
        self.rotate_assistant(&tree.root, w, cx);
        self.session.closing = None;
        self.session.close_queue.clear();
        self.dismiss_menu(w, cx);
        self.session.drawer = Drawer::default();
        self.nav.history = title::History::default();
        typeditor_core::compiler::register_child_pid(None);
        retire(self.session.project.take(), cx);
        self.session.sidebar.update(cx, |v, cx| {
            v.update_model(cx, |m| m.show(SidebarTab::Files))
        });
        w.set_window_title(&format!("{} · {}", name(&tree.root), self.t(K::AppName)));
        self.session.folder = Some(tree);
        self.sync_search_target(w, cx);
        self.search_changed(cx);
        self.sync_files(cx);
        cx.notify()
    }
    pub(super) fn sync_files(&self, cx: &mut Cx) {
        let Some(tree) = self.explorer() else { return };
        let data = TreeData {
            scope: tree.scope,
            pages: tree.pages.values().map(|p| p.items.clone()).collect(),
            dependencies: self
                .session
                .project
                .as_ref()
                .map(|p| {
                    if p.dependencies.is_empty() {
                        reachable(None, p.root().join(p.main()))
                    } else {
                        p.dependencies.clone()
                    }
                })
                .unwrap_or_default(),
        };
        self.session.sidebar.update(cx, |s, cx| {
            s.queue_tree(
                tree.root.clone(),
                self.session.project.as_ref().map(|p| p.main().to_owned()),
                data,
                cx,
            )
        })
    }
    pub(super) fn change_scope(&mut self, scope: FileScope, cx: &mut Cx) {
        if let Some(tree) = self.explorer_mut() {
            tree.scope = scope;
            self.sync_files(cx)
        }
    }
    pub(super) fn locate_current(&mut self, w: &Window, cx: &mut Cx) {
        let Some(path) = self
            .active()
            .map(|t| t.path.clone())
            .or_else(|| self.active_media().map(|t| t.file.path.clone()))
        else {
            return;
        };
        if let Some(parent) = path.parent() {
            self.expand(parent.to_owned(), Some(path), w, cx)
        }
    }
    pub(super) fn expand(
        &mut self,
        path: PathBuf,
        locate: Option<PathBuf>,
        w: &Window,
        cx: &mut Cx,
    ) {
        let Some(tree) = self.explorer() else { return };
        let Ok(rel) = path.strip_prefix(&tree.root) else {
            return;
        };
        let root = tree.root.clone();
        let dirs = if locate.is_some() {
            let mut v = rel
                .ancestors()
                .filter(|d| *d == rel || !tree.pages.contains_key(*d))
                .map(Path::to_owned)
                .collect::<Vec<_>>();
            v.reverse();
            v
        } else {
            vec![rel.to_owned()]
        };
        let vfs = self.session.project.as_ref().map(|p| p.vfs.clone());
        let epoch = vfs.as_ref().map(|v| v.build_id().project_epoch);
        let current = root.clone();
        work(
            w,
            cx,
            move || {
                dirs.into_iter()
                    .map(|dir| list(&root, vfs.as_ref(), &dir).map(|p| (dir, p)))
                    .collect::<io::Result<Pages>>()
            },
            move |s, pages, _, cx| {
                if s.session.project.as_ref().map(|p| p.wanted.project_epoch) != epoch {
                    return;
                }
                let Some(tree) = s.explorer_mut().filter(|t| t.root == current) else {
                    return;
                };
                match pages {
                    Ok(pages) => {
                        tree.merge(pages);
                        if locate.is_some() {
                            tree.scope = FileScope::ProjectFiles;
                        }
                        s.sync_files(cx);
                        if let Some(p) = locate {
                            s.session.sidebar.update(cx, |v, cx| v.locate_file(p, cx))
                        }
                    }
                    Err(e) => s.notify_error(K::OpenFailed, e, cx),
                }
            },
        )
    }
    pub(super) fn new_item(&self, directory: PathBuf, folder: bool, w: &Window, cx: &mut Cx) {
        let label = self.t(if folder { K::NewFolder } else { K::NewFile });
        let current = directory.clone();
        work(
            w,
            cx,
            move || {
                let path = rfd::FileDialog::new()
                    .set_directory(&directory)
                    .set_title(label)
                    .save_file()?;
                Some(if path.parent() != Some(directory.as_path()) {
                    Err(io::ErrorKind::InvalidInput.into())
                } else if folder {
                    fs::create_dir(&path).map(|_| path)
                } else {
                    fs::File::create_new(&path).map(|_| path)
                })
            },
            move |s, result, w, cx| match result {
                Some(Ok(path)) => {
                    s.expand(current, Some(path.clone()), w, cx);
                    if !folder {
                        s.intent(AppIntent::OpenFile(path), w, cx)
                    }
                }
                Some(Err(e)) => s.notify_error(K::SaveFailed, e, cx),
                None => {}
            },
        )
    }
}
