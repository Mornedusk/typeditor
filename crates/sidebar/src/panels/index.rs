use super::{Command, PackageRow};
use crate::contracts::{MAX_SEARCH_BATCH, PanelState, RowId};
use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
};
use typeditor_core::contracts::{OutlineKind, PagePosition, SourceLocation};
use typst_library::foundations::Value;

pub(super) fn id(key: impl Hash) -> RowId {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    RowId(h.finish())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    Typst,
    Bibliography,
    Image,
    Pdf,
    Attachment,
}

impl FileKind {
    pub(super) fn of(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "typ" => Self::Typst,
            "bib" | "yaml" | "yml" => Self::Bibliography,
            "png" | "jpg" | "jpeg" | "webp" | "svg" | "gif" | "bmp" | "tiff" => Self::Image,
            "pdf" => Self::Pdf,
            _ => Self::Attachment,
        }
    }
}

#[derive(Debug, Clone)]
pub enum RowKind {
    File {
        kind: FileKind,
        path: PathBuf,
        dependency: bool,
    },
    Outline {
        kind: OutlineKind,
        level: u32,
        location: Option<SourceLocation>,
        position: Option<PagePosition>,
    },
    Package(PackageRow),
    Symbol {
        glyph: String,
    },
}

#[derive(Debug, Clone)]
pub struct Row {
    pub id: RowId,
    pub title: String,
    pub depth: usize,
    pub has_children: bool,
    pub kind: RowKind,
}

pub(super) struct Node {
    pub row: Row,
    parent: Option<usize>,
    search: String,
    end: usize,
    pub child_count: usize,
    pub role: Option<&'static str>,
}

impl Node {
    pub fn new(
        id: RowId,
        title: String,
        kind: RowKind,
        parent: Option<usize>,
        depth: usize,
    ) -> Self {
        let search = title.to_lowercase();
        Self {
            row: Row {
                id,
                title,
                depth,
                has_children: false,
                kind,
            },
            parent,
            search,
            end: 0,
            child_count: 0,
            role: None,
        }
    }
}

pub(super) fn files(
    root: &Path,
    files: impl IntoIterator<Item = PathBuf>,
    dependencies: &[PathBuf],
) -> Vec<Node> {
    project_nodes(root, files, dependencies, &HashSet::new())
}
pub(super) fn project_nodes(
    root: &Path,
    files: impl IntoIterator<Item = PathBuf>,
    dependencies: &[PathBuf],
    dirs: &HashSet<PathBuf>,
) -> Vec<Node> {
    let mut paths = BTreeMap::new();
    let deps: HashSet<_> = dependencies.iter().map(|p| root.join(p)).collect();
    for path in files {
        let full = root.join(path);
        let Ok(relative) = full.strip_prefix(root) else {
            continue;
        };
        if relative
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            continue;
        }
        for ancestor in relative.ancestors().skip(1) {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            paths.insert(ancestor.to_owned(), FileKind::Folder);
        }
        paths.entry(relative.to_owned()).or_insert_with(|| {
            if dirs.contains(&full) {
                FileKind::Folder
            } else {
                FileKind::of(&full)
            }
        });
    }
    // Order folders before files within each directory, preserving preorder
    // so a collapsed subtree is contiguous in the flat index.
    let mut paths: Vec<_> = paths.into_iter().collect();
    paths.sort_by_cached_key(|(path, kind)| {
        let mut key: Vec<_> = path.iter().map(|part| (false, part.to_owned())).collect();
        if let Some(leaf) = key.last_mut() {
            leaf.0 = *kind != FileKind::Folder;
        }
        key
    });
    let mut nodes = Vec::with_capacity(paths.len());
    let mut parents = HashMap::new();
    for (relative, kind) in paths {
        let Some(name) = relative.file_name() else {
            continue;
        };
        let parent = relative.parent().and_then(|p| parents.get(p)).copied();
        let path = root.join(&relative);
        let dependency = kind == FileKind::Typst && deps.contains(&path);
        let mut node = Node::new(
            id(&path),
            name.to_string_lossy().into_owned(),
            RowKind::File {
                kind,
                path,
                dependency,
            },
            parent,
            relative.components().count() - 1,
        );
        node.search = relative.to_string_lossy().replace('\\', "/").to_lowercase();
        if kind == FileKind::Folder {
            node.row.has_children = true;
            parents.insert(relative, nodes.len());
        }
        nodes.push(node);
    }
    nodes
}

/// Enumerate the same Codex symbols and dotted modifiers that Typst installs
/// into math scope. Keep the bare name even when its default is a variant.
pub(super) fn symbols() -> Vec<Node> {
    let mut symbols = BTreeMap::new();
    for (name, binding) in typst_library::math::module().scope().iter() {
        let Value::Symbol(symbol) = binding.read() else {
            continue;
        };
        symbols.insert(name.to_string(), symbol.get().to_owned());
        for (modifiers, glyph, deprecated) in symbol.variants() {
            if deprecated.is_some() {
                continue;
            }
            let mut full = name.to_string();
            for modifier in modifiers.iter().filter(|s| !s.is_empty()) {
                full.push('.');
                full.push_str(modifier);
            }
            symbols.insert(full, glyph.to_owned());
        }
    }
    symbols
        .into_iter()
        .map(|(name, glyph)| {
            let mut node = Node::new(
                id(&name),
                name,
                RowKind::Symbol {
                    glyph: glyph.clone(),
                },
                None,
                0,
            );
            node.search.push(' ');
            node.search.push_str(&glyph.to_lowercase());
            node
        })
        .collect()
}

/// Files start closed, outlines start open. Sparse exceptions let
/// workers snapshot fold state without cloning every open heading on the UI.
#[derive(Clone, Default)]
struct Folds {
    depth: Option<u32>,
    overrides: HashMap<RowId, bool>,
}

impl Folds {
    fn default_open(&self, row: &Row) -> bool {
        !matches!(
            row.kind,
            RowKind::File {
                kind: FileKind::Folder,
                ..
            }
        ) && !matches!((&row.kind, self.depth), (RowKind::Outline { level, .. }, Some(limit)) if *level >= limit)
    }
    fn open(&self, row: &Row) -> bool {
        self.overrides
            .get(&row.id)
            .copied()
            .unwrap_or(self.default_open(row))
    }
}

const SEARCH_SCAN_ROWS: usize = 512;
const OUTLINE_LEVELS: [u32; 4] = [1, 2, 3, u32::MAX];

struct LevelRows {
    visible: Vec<usize>,
    expanded: HashSet<RowId>,
}

pub(super) struct Projection {
    folds: Arc<Folds>,
    query: String,
    loaded: usize,
    anchors: [Option<RowId>; 2],
}

#[derive(Default)]
pub(super) struct List {
    pub state: PanelState,
    nodes: Vec<Node>,
    by_id: HashMap<RowId, usize>,
    // Both projections are sorted in preorder. Binary search by node index
    // replaces an O(n) reverse-map rewrite on every fold and query change.
    visible: Vec<usize>,
    unfiltered: Vec<usize>,
    folds: Arc<Folds>,
    query: String,
    cursor: usize,
    presets: Vec<LevelRows>,
    pending: Vec<usize>,
    before_search: Option<(Option<RowId>, Option<RowId>, f32)>,
    // Hidden rows are never actionable. Retain just their identity so a
    // temporary category change can restore a later search page and offset.
    hidden_selection: Option<RowId>,
    hidden_scroll: Option<(RowId, f32)>,
}

impl List {
    pub fn remember_filter_anchors(&mut self) {
        self.hidden_selection = self.hidden_selection.or(self.state.selected);
        self.hidden_scroll = self.hidden_scroll.or(self
            .state
            .first_visible
            .map(|id| (id, self.state.offset_px)));
    }

    fn anchors(&self) -> [Option<RowId>; 2] {
        [
            self.hidden_selection.or(self.state.selected),
            self.hidden_scroll.map(|a| a.0).or(self.state.first_visible),
        ]
    }

    pub fn record_scroll(&mut self, first: usize, offset: f32) {
        let id = self.row(first).map(|r| r.id);
        if self.state.first_visible != id {
            self.hidden_scroll = None;
        }
        self.state.first_visible = id;
        self.state.offset_px = offset;
    }

    pub fn projection(&self) -> Projection {
        Projection {
            folds: self.folds.clone(),
            query: self.state.query.clone(),
            loaded: self.len(),
            anchors: self.anchors(),
        }
    }

    pub fn prepare(mut nodes: Vec<Node>, projection: Projection) -> Self {
        for i in (0..nodes.len()).rev() {
            nodes[i].end = nodes[i].end.max(i + 1);
            if let Some(parent) = nodes[i].parent {
                nodes[parent].row.has_children = true;
                nodes[parent].child_count += 1;
                nodes[parent].end = nodes[parent].end.max(nodes[i].end);
            }
        }
        let by_id = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.row.id, i))
            .collect();
        let mut list = Self {
            nodes,
            by_id,
            ..Default::default()
        };
        // Cache the toolbar's four views of a large outline on the worker.
        // The buttons copy flat arrays instead of revisiting titles and
        // hashing every heading on the input frame.
        if list.nodes.len() >= 1024 && matches!(list.nodes[0].row.kind, RowKind::Outline { .. }) {
            for level in OUTLINE_LEVELS {
                let folds = Folds {
                    depth: Some(level),
                    ..Default::default()
                };
                let expanded = list
                    .nodes
                    .iter()
                    .filter(|n| n.row.has_children && folds.default_open(&n.row))
                    .map(|n| n.row.id)
                    .collect();
                let visible = Self::subtree(&list.nodes, &expanded, 0, list.nodes.len()).collect();
                list.presets.push(LevelRows { visible, expanded });
            }
        }
        list.project(projection);
        list
    }

    /// Reuse the prepared rows if search or expansion changed during indexing.
    pub fn project(&mut self, projection: Projection) {
        self.state = PanelState::default();
        self.query.clear();
        self.folds = projection.folds;
        self.unfiltered.clear();
        self.rebuild_tree();
        self.search(projection.query);
        if !self.query.is_empty() {
            while self.has_more()
                && (self.len() < projection.loaded
                    || projection
                        .anchors
                        .iter()
                        .flatten()
                        .any(|&id| self.contains(id) && self.index(id).is_none()))
            {
                self.load_more();
            }
        }
    }

    pub fn ready_for(&self, old: &List) -> bool {
        self.state.query == old.state.query
            && Arc::ptr_eq(&self.folds, &old.folds)
            && (!self.has_more()
                || (self.len() >= old.len()
                    && old
                        .anchors()
                        .into_iter()
                        .flatten()
                        .all(|id| !self.contains(id) || self.index(id).is_some())))
    }

    /// Resolve volatile state at publication, including scrolling that happened
    /// after dispatch. Keep only a visible ancestor if the new tree is folded.
    pub fn restore(&mut self, old: &List) {
        self.before_search = old.before_search;
        self.state.offset_px = old.state.offset_px;
        self.state.first_visible = old
            .state
            .first_visible
            .and_then(|id| self.visible_ancestor(id))
            .or_else(|| self.row(0).map(|r| r.id));
        self.state.selected = old
            .state
            .selected
            .and_then(|id| self.visible_ancestor(id))
            .or(self.state.selected);
        self.hidden_selection = old.hidden_selection.filter(|&id| !self.contains(id));
        self.hidden_scroll = old.hidden_scroll.filter(|&(id, _)| !self.contains(id));
        if let Some(id) = old
            .hidden_selection
            .and_then(|id| self.visible_ancestor(id))
        {
            self.state.selected = Some(id);
        }
        if let Some((id, offset)) = old.hidden_scroll
            && let Some(first) = self.visible_ancestor(id)
        {
            self.state.first_visible = Some(first);
            self.state.offset_px = offset;
        }
    }

    pub fn replace(&mut self, nodes: Vec<Node>) {
        let mut next = Self::prepare(nodes, self.projection());
        next.restore(self);
        *self = next;
    }
    pub fn contains(&self, id: RowId) -> bool {
        self.by_id.contains_key(&id)
    }
    pub fn get(&self, id: RowId) -> Option<&Node> {
        self.nodes.get(*self.by_id.get(&id)?)
    }
    pub fn get_mut(&mut self, id: RowId) -> Option<&mut Node> {
        self.nodes.get_mut(*self.by_id.get(&id)?)
    }
    pub fn len(&self) -> usize {
        self.visible.len()
    }
    pub fn row(&self, i: usize) -> Option<&Row> {
        Some(&self.nodes[*self.visible.get(i)?].row)
    }
    pub fn index(&self, id: RowId) -> Option<usize> {
        self.visible.binary_search(self.by_id.get(&id)?).ok()
    }
    pub fn visible_ancestor(&self, id: RowId) -> Option<RowId> {
        let mut i = *self.by_id.get(&id)?;
        while self.visible.binary_search(&i).is_err() {
            i = self.nodes[i].parent?;
        }
        Some(self.nodes[i].row.id)
    }
    pub fn open(&self, id: RowId) -> bool {
        if self.query.is_empty() {
            self.state.expanded.contains(&id)
        } else {
            self.index(id).is_some_and(|i| {
                self.row(i + 1)
                    .is_some_and(|next| next.depth > self.nodes[self.visible[i]].row.depth)
            })
        }
    }
    pub fn select(&mut self, id: RowId) {
        if self.index(id).is_some() {
            self.hidden_selection = None;
            self.state.selected = Some(id);
        }
    }
    pub fn search(&mut self, query: String) {
        self.begin_search(query, usize::MAX);
    }
    pub fn search_ui(&mut self, query: String) {
        self.begin_search(query, SEARCH_SCAN_ROWS);
    }
    fn begin_search(&mut self, query: String, budget: usize) {
        if self.state.query == query {
            return;
        }
        self.state.query = query;
        let q = self.state.query.trim().replace('\\', "/").to_lowercase();
        if q == self.query {
            return;
        }
        if self.query.is_empty() {
            let [selected, first] = self.anchors();
            self.before_search = Some((
                selected,
                first,
                self.hidden_scroll.map_or(self.state.offset_px, |a| a.1),
            ));
            std::mem::swap(&mut self.visible, &mut self.unfiltered);
        }
        self.hidden_selection = None;
        self.hidden_scroll = None;
        self.query = q;
        self.visible.clear();
        self.pending.clear();
        if self.query.is_empty() {
            std::mem::swap(&mut self.visible, &mut self.unfiltered);
            self.cursor = self.nodes.len();
            if let Some((selected, first, offset)) = self.before_search.take() {
                // The category of the pre-search anchor may have been turned
                // off while the query was active.
                self.hidden_selection = selected.filter(|&id| !self.contains(id));
                self.hidden_scroll = first
                    .filter(|&id| !self.contains(id))
                    .map(|id| (id, offset));
                self.state.selected = selected;
                self.state.first_visible = first;
                self.state.offset_px = offset;
            }
            self.reanchor();
        } else {
            self.cursor = 0;
            self.state.selected = None;
            self.state.first_visible = None;
            self.state.offset_px = 0.;
            self.scan(budget);
        }
    }
    fn reanchor(&mut self) {
        self.state.selected = self.state.selected.and_then(|id| self.visible_ancestor(id));
        self.state.first_visible = self
            .state
            .first_visible
            .and_then(|id| self.visible_ancestor(id))
            .or_else(|| self.row(0).map(|r| r.id));
    }

    fn subtree(
        nodes: &[Node],
        expanded: &HashSet<RowId>,
        mut i: usize,
        end: usize,
    ) -> impl Iterator<Item = usize> {
        std::iter::from_fn(move || {
            if i >= end {
                return None;
            }
            let n = &nodes[i];
            let index = i;
            i = if n.row.has_children && !expanded.contains(&n.row.id) {
                n.end
            } else {
                i + 1
            };
            Some(index)
        })
    }
    fn rebuild_tree(&mut self) {
        self.cursor = self.nodes.len();
        self.pending.clear();
        if self.folds.overrides.is_empty()
            && let Some(i) = OUTLINE_LEVELS
                .iter()
                .position(|&l| l == self.folds.depth.unwrap_or(u32::MAX))
            && let Some(preset) = self.presets.get(i)
        {
            self.visible.clone_from(&preset.visible);
            self.state.expanded.clone_from(&preset.expanded);
            self.reanchor();
            return;
        }
        self.state.expanded.clear();
        for node in &self.nodes {
            if node.row.has_children && self.folds.open(&node.row) {
                self.state.expanded.insert(node.row.id);
            }
        }
        self.visible.clear();
        self.visible.extend(Self::subtree(
            &self.nodes,
            &self.state.expanded,
            0,
            self.nodes.len(),
        ));
        self.reanchor();
    }
    pub fn has_more(&self) -> bool {
        !self.pending.is_empty() || self.cursor < self.nodes.len()
    }
    pub fn load_more(&mut self) -> usize {
        self.scan(usize::MAX)
    }
    pub fn load_more_ui(&mut self) -> usize {
        self.scan(SEARCH_SCAN_ROWS)
    }
    pub fn search_progress(&self) -> (usize, usize) {
        (self.cursor, self.len())
    }
    fn scan(&mut self, budget: usize) -> usize {
        let start = self.len();
        let end = self.cursor.saturating_add(budget).min(self.nodes.len());
        while self.len() - start < MAX_SEARCH_BATCH {
            if let Some(i) = self.pending.pop() {
                self.visible.push(i);
                continue;
            }
            if self.cursor >= end {
                break;
            }
            let mut i = self.cursor;
            self.cursor += 1;
            if !self.nodes[i].search.contains(&self.query) {
                continue;
            }
            // In preorder all ancestors at/before the last hit are already visible.
            while self.visible.last().is_none_or(|&last| i > last) {
                self.pending.push(i);
                let Some(parent) = self.nodes[i].parent else {
                    break;
                };
                i = parent;
            }
        }
        if self.state.selected.is_none() {
            self.state.selected = self.visible[start..]
                .iter()
                .map(|&i| &self.nodes[i])
                .find(|n| n.search.contains(&self.query))
                .map(|n| n.row.id);
        }
        if self.state.first_visible.is_none() {
            self.state.first_visible = self.row(0).map(|r| r.id);
        }
        self.len() - start
    }
    // Seed the pending projection even before the background index exists.
    // Repeated file refreshes must not re-open folders the user closed.
    pub fn reveal_main(&mut self, root: &Path, main: &Path) {
        let Ok(relative) = main.strip_prefix(root) else {
            return;
        };
        let mut parent = root.to_owned();
        let mut changed = false;
        for part in relative.parent().into_iter().flat_map(Path::iter) {
            parent.push(part);
            let folder = id(&parent);
            Arc::make_mut(&mut self.folds)
                .overrides
                .insert(folder, true);
            changed |= self.contains(folder) && self.state.expanded.insert(folder);
        }
        if changed {
            let rows = if self.query.is_empty() {
                &mut self.visible
            } else {
                &mut self.unfiltered
            };
            rows.clear();
            rows.extend(Self::subtree(
                &self.nodes,
                &self.state.expanded,
                0,
                self.nodes.len(),
            ));
        }
    }

    pub fn collapse_files(&mut self) {
        self.search(String::new());
        self.folds = Arc::default();
        self.state.expanded.clear();
        self.visible.clear();
        self.visible.extend(Self::subtree(
            &self.nodes,
            &self.state.expanded,
            0,
            self.nodes.len(),
        ));
        self.reanchor();
    }

    // For each visible indent, continue only if that branch still has a
    // following sibling. Shorten the connector at the last child's midpoint.
    pub fn guides(&self, id: RowId) -> impl Iterator<Item = (usize, bool)> + '_ {
        let mut node = self.by_id.get(&id).copied();
        let mut direct = true;
        std::iter::from_fn(move || {
            let child = &self.nodes[node?];
            let parent = child.parent?;
            node = Some(parent);
            let next = self.visible.partition_point(|&i| i < child.end);
            let continues = self
                .visible
                .get(next)
                .is_some_and(|&i| i < self.nodes[parent].end);
            let draw = direct || continues;
            direct = false;
            Some(draw.then_some((self.nodes[parent].row.depth, continues)))
        })
        .flatten()
    }

    pub fn toggle(&mut self, id: RowId) {
        if !self.query.is_empty() || !self.get(id).is_some_and(|n| n.row.has_children) {
            return;
        }
        let expanded = !self.state.expanded.remove(&id);
        if expanded {
            self.state.expanded.insert(id);
        }
        let folds = Arc::make_mut(&mut self.folds);
        if folds.default_open(&self.nodes[self.by_id[&id]].row) == expanded {
            folds.overrides.remove(&id);
        } else {
            folds.overrides.insert(id, expanded);
        }
        if let Some(pos) = self.index(id) {
            let index = self.visible[pos];
            let end = self.nodes[index].end;
            if expanded && self.folds.depth.is_none() && self.folds.overrides.is_empty() {
                self.visible.splice(pos + 1..pos + 1, index + 1..end);
            } else if expanded {
                self.visible.splice(
                    pos + 1..pos + 1,
                    Self::subtree(&self.nodes, &self.state.expanded, index + 1, end),
                );
            } else {
                let after = self.visible.partition_point(|&i| i < end);
                self.visible.drain(pos + 1..after);
            }
            self.reanchor();
        }
    }
    pub fn expand_to(&mut self, level: u32) {
        if !self.query.is_empty() {
            return;
        }
        self.folds = Arc::new(Folds {
            depth: Some(level),
            ..Default::default()
        });
        self.rebuild_tree();
    }
    pub fn navigate(&mut self, command: Command) {
        self.hidden_selection = None;
        let Some(i) = self.state.selected.and_then(|id| self.index(id)) else {
            self.state.selected = self.row(0).map(|r| r.id);
            return;
        };
        let node = &self.nodes[self.visible[i]];
        let id = node.row.id;
        let next = match command {
            Command::Up => i.saturating_sub(1),
            Command::Down => {
                if i + 1 == self.len() {
                    self.load_more_ui();
                }
                (i + 1).min(self.len() - 1)
            }
            Command::Left if !self.open(id) || !self.query.is_empty() => {
                if let Some(parent) = node.parent {
                    self.state.selected = Some(self.nodes[parent].row.id);
                }
                return;
            }
            Command::Right if self.open(id) => i + 1,
            _ => {
                self.toggle(id);
                return;
            }
        };
        if let Some(row) = self.row(next) {
            self.state.selected = Some(row.id);
        }
    }
}
