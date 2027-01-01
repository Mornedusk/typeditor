use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};
use typeditor_core::search::FileSearchResult;

use super::File;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Item {
    Folder(Arc<str>, usize),
    File(usize),
    Hit(usize, usize),
}

#[derive(Debug)]
pub(super) struct Row {
    pub(super) depth: usize,
    pub(super) item: Item,
}

#[derive(Default)]
struct Folder {
    path: Arc<str>,
    children: BTreeMap<String, Folder>,
    files: Vec<usize>,
}

fn insert_sorted(order: &mut Vec<usize>, files: &[File], id: usize) -> usize {
    let index = order.partition_point(|&i| files[i].rel_path <= files[id].rel_path);
    order.insert(index, id);
    index
}

fn file_rows(
    id: usize,
    file: &File,
    depth: usize,
    closed: &HashSet<Arc<str>>,
    rows: &mut Vec<Row>,
) {
    rows.push(Row {
        depth,
        item: Item::File(id),
    });
    if !closed.contains(file.rel_path.as_str()) {
        rows.extend((0..file.matches.len()).map(|j| Row {
            depth: depth + 1,
            item: Item::Hit(id, j),
        }));
    }
}

impl Folder {
    fn insert(&mut self, files: &[File], id: usize) {
        let mut folder = self;
        let path = &files[id].rel_path;
        let mut start = 0;
        for (end, _) in path.match_indices('/') {
            let part = &path[start..end];
            if !folder.children.contains_key(part) {
                folder.children.insert(
                    part.to_owned(),
                    Folder {
                        path: Arc::from(&path[..=end]),
                        ..Default::default()
                    },
                );
            }
            folder = folder.children.get_mut(part).expect("inserted folder");
            start = end + 1;
        }
        insert_sorted(&mut folder.files, files, id);
    }

    fn flatten(
        &self,
        depth: usize,
        files: &[File],
        closed: &HashSet<Arc<str>>,
        rows: &mut Vec<Row>,
    ) {
        for child in self.children.values() {
            let mut child = child;
            while child.files.is_empty() && child.children.len() == 1 {
                let Some((_, next)) = child.children.first_key_value() else {
                    break;
                };
                child = next;
            }
            rows.push(Row {
                depth,
                item: Item::Folder(child.path.clone(), self.path.len()),
            });
            if !closed.contains(&child.path) {
                child.flatten(depth + 1, files, closed, rows);
            }
        }
        for &i in &self.files {
            file_rows(i, &files[i], depth, closed, rows);
        }
    }
}

#[derive(Default)]
pub(super) struct Results {
    // Arrival indices stay stable while streaming. Only the sorted indexes
    // move, so keyboard selection and folder membership survive insertions.
    pub(super) files: Vec<File>,
    order: Vec<usize>,
    folders: Option<Folder>,
    pub(super) rows: Vec<Row>,
    pub(super) closed: HashSet<Arc<str>>,
    pub(super) selected: Option<usize>,
    pub(super) tree: bool,
    pub(super) total: usize,
    pub(super) truncated: bool,
}

impl Results {
    // Return the retired projection to drop on the background executor.
    pub(super) fn clear(&mut self) -> Self {
        std::mem::replace(
            self,
            Self {
                tree: self.tree,
                ..Self::default()
            },
        )
    }

    pub(super) fn path<'a>(&'a self, item: &'a Item) -> &'a str {
        match item {
            Item::Folder(path, _) => path,
            Item::File(i) | Item::Hit(i, _) => &self.files[*i].rel_path,
        }
    }

    pub(super) fn toggle_layout(&mut self) {
        self.tree = !self.tree;
        self.project();
    }

    pub(super) fn select(&mut self, index: usize) -> Option<usize> {
        self.selected = self.rows.len().checked_sub(1).map(|last| index.min(last));
        self.selected
    }

    pub(super) fn horizontal(&mut self, index: usize, right: bool) -> Option<usize> {
        let row = self.rows.get(index)?;
        if !matches!(row.item, Item::Hit(..)) && right == self.closed.contains(self.path(&row.item))
        {
            self.toggle(index);
            return None;
        }

        if right {
            let next = index + 1;
            self.rows
                .get(next)
                .filter(|child| child.depth > row.depth)
                .map(|_| next)
        } else {
            self.rows[..index]
                .iter()
                .rposition(|parent| parent.depth < row.depth)
        }
    }

    fn project(&mut self) {
        let selected = self
            .selected
            .and_then(|i| self.rows.get(i))
            .map(|r| r.item.clone());
        self.rows.clear();
        if self.tree {
            let root = self.folders.get_or_insert_with(|| {
                let mut root = Folder::default();
                for &id in &self.order {
                    root.insert(&self.files, id);
                }
                root
            });
            root.flatten(0, &self.files, &self.closed, &mut self.rows);
        } else {
            for &id in &self.order {
                file_rows(id, &self.files[id], 0, &self.closed, &mut self.rows);
            }
        }
        if let Some(index) = self.selected {
            let target = selected
                .and_then(|id| self.rows.iter().position(|r| r.item == id))
                .unwrap_or(index);
            self.select(target);
        }
    }

    pub(super) fn append(&mut self, files: impl Iterator<Item = FileSearchResult>) {
        let first = self.files.len();
        let mut tail = !self.tree;
        for file in files {
            self.total += file.matches.len();
            let id = self.files.len();
            self.files.push(Arc::new(file));
            tail &= insert_sorted(&mut self.order, &self.files, id) == id;
            if let Some(root) = &mut self.folders {
                root.insert(&self.files, id);
            }
        }
        if self.files.len() == first {
            return;
        }
        if tail {
            for id in first..self.files.len() {
                file_rows(id, &self.files[id], 0, &self.closed, &mut self.rows);
            }
        } else {
            self.project();
        }
    }

    pub(super) fn toggle(&mut self, index: usize) {
        let key = match &self.rows[index].item {
            Item::Folder(k, _) => k.clone(),
            Item::File(i) => Arc::from(self.files[*i].rel_path.as_str()),
            Item::Hit(..) => return,
        };
        if !self.closed.remove(&key) {
            self.closed.insert(key);
        }
        self.project();
    }

    pub(super) fn toggle_all(&mut self) {
        if self.closed.is_empty() {
            self.closed
                .extend(self.files.iter().map(|f| Arc::from(f.rel_path.as_str())));
            self.closed
                .extend(self.rows.iter().filter_map(|r| match &r.item {
                    Item::Folder(k, _) => Some(k.clone()),
                    _ => None,
                }));
        } else {
            self.closed.clear();
        }
        self.project();
    }

    // The remaining file batches are the replacement allowlist. Collapsing
    // changes only rows. Dismissing removes the exact original byte range.
    pub(super) fn dismiss(&mut self, index: usize) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let i = match row.item {
            Item::Folder(..) => return,
            Item::File(i) => i,
            Item::Hit(i, j) => {
                Arc::make_mut(&mut self.files[i]).matches.remove(j);
                self.total -= 1;
                if !self.files[i].matches.is_empty() {
                    self.project();
                    return;
                }
                i
            }
        };
        let removed = self.files.swap_remove(i);
        self.total -= removed.matches.len();
        self.closed.remove(removed.rel_path.as_str());
        self.order.retain(|&id| id != i);
        if let Some(moved) = self.order.iter_mut().find(|id| **id == self.files.len()) {
            *moved = i;
        }
        self.folders = None;
        self.rows.clear();
        self.project();
    }

    pub(super) fn targets(&self, index: Option<usize>) -> Vec<File> {
        match index.map(|i| self.rows.get(i).map(|row| &row.item)) {
            None => self
                .order
                .iter()
                .map(|&id| self.files[id].clone())
                .collect(),
            Some(Some(Item::File(i))) => vec![self.files[*i].clone()],
            Some(Some(Item::Hit(i, j))) => {
                let file = &self.files[*i];
                vec![Arc::new(FileSearchResult {
                    path: file.path.clone(),
                    rel_path: file.rel_path.clone(),
                    content_digest: file.content_digest,
                    matches: vec![file.matches[*j].clone()],
                })]
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileSearchResult, Item, Results};
    use typeditor_core::search::SearchQuery;

    fn file(path: &str) -> FileSearchResult {
        let query = SearchQuery {
            pattern: "项".into(),
            ..Default::default()
        };
        FileSearchResult {
            path: path.into(),
            rel_path: path.into(),
            content_digest: [0xA5; 32],
            matches: typeditor_core::search::search_in_text("项目 项目", &query).unwrap(),
        }
    }

    #[test]
    fn streamed_order_and_tree_projection_are_independent_of_batch_boundaries() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("z.typ"), file("src/b/two.typ")].into_iter());
        model.append([file("src/b/one.typ"), file("src/a/三.typ")].into_iter());
        model.append([file("a.typ"), file("src/main.typ")].into_iter());
        assert_eq!(model.total, 12);
        let paths = |model: &Results| {
            model
                .rows
                .iter()
                .filter(|r| !matches!(r.item, Item::Hit(..)))
                .map(|r| (r.depth, model.path(&r.item).to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths(&model),
            [
                (0, "src/"),
                (1, "src/a/"),
                (2, "src/a/三.typ"),
                (1, "src/b/"),
                (2, "src/b/one.typ"),
                (2, "src/b/two.typ"),
                (1, "src/main.typ"),
                (0, "a.typ"),
                (0, "z.typ"),
            ]
            .map(|(depth, path)| (depth, path.to_owned()))
        );
        model.toggle(0);
        model.append([file("src/a/one.typ")].into_iter());
        assert_eq!(model.rows.len(), 7);
        model.toggle_layout();
        let sorted = [
            "a.typ",
            "src/a/one.typ",
            "src/a/三.typ",
            "src/b/one.typ",
            "src/b/two.typ",
            "src/main.typ",
            "z.typ",
        ];
        assert_eq!(paths(&model), sorted.map(|p| (0, p.to_owned())));
        assert_eq!(
            model
                .targets(None)
                .iter()
                .map(|f| f.rel_path.as_str())
                .collect::<Vec<_>>(),
            sorted
        );
        model.dismiss(0);
        model.toggle_layout();
        model.toggle(0);
        assert_eq!(model.total, 12);
        assert_eq!(model.path(&model.rows[2].item), "src/a/one.typ");
    }

    #[test]
    fn clear_retires_files_rows_and_fold_state_but_keeps_layout() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("src/a.typ")].into_iter());
        model.toggle(0);
        model.selected = Some(0);
        model.truncated = true;
        let weak = std::sync::Arc::downgrade(&model.files[0]);
        drop(model.clear());
        assert!(weak.upgrade().is_none());
        assert_eq!(model.files.capacity(), 0);
        assert_eq!(model.rows.capacity(), 0);
        assert_eq!(model.order.capacity(), 0);
        assert_eq!(model.closed.capacity(), 0);
        assert!(model.folders.is_none());
        assert!(model.selected.is_none());
        assert_eq!(model.total, 0);
        assert!(!model.truncated);
        assert!(model.tree);
        model.append([file("src/b.typ")].into_iter());
        assert_eq!(model.rows.len(), 4);
    }

    #[test]
    fn compact_chains_and_file_state_survive_view_changes_and_streaming() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("src/ch/one.typ"), file("src/ch/two.typ")].into_iter());
        assert_eq!(model.rows[0].item, Item::Folder("src/ch/".into(), 0));
        assert_eq!(model.rows[2].depth, 2);
        model.toggle(1);
        model.toggle_layout();
        assert_eq!(model.rows.len(), 4);
        model.selected = Some(2);
        let selected = model.rows[2].item.clone();
        model.append([file("a.typ")].into_iter());
        let row = &model.rows[model.selected.unwrap()];
        assert_eq!(model.path(&row.item), "src/ch/two.typ");
        assert_eq!(row.item, selected);
        assert!(matches!(row.item, Item::Hit(_, 0)));
        model.toggle_layout();
        assert!(model.closed.contains("src/ch/one.typ"));
        model.toggle_all();
        model.toggle_all();
        assert_eq!(model.rows.len(), 2);
        model.toggle_all();
        assert_eq!(model.rows.len(), 10);
    }

    #[test]
    fn dismissals_filter_targets_by_exact_offset_even_in_collapsed_files() {
        let mut model = Results::default();
        model.append([file("b.typ"), file("a.typ")].into_iter());
        let hit = model.targets(Some(1));
        assert_eq!(hit[0].matches[0].byte_range, 0..3);
        assert_eq!(hit[0].content_digest, model.files[0].content_digest);
        assert_eq!(model.targets(Some(0))[0].matches.len(), 2);
        model.dismiss(1);
        model.dismiss(2);
        assert_eq!(model.total, 1);
        model.toggle_all();
        let files = model.targets(None);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel_path, "a.typ");
        assert_eq!(files[0].matches[0].byte_range, 7..10);
        model.toggle_all();
        model.dismiss(1);
        assert_eq!(model.total, 0);
        assert!(model.rows.is_empty());
    }

    #[test]
    fn selection_clears_on_empty_rows_and_clamps_to_the_last_row() {
        let mut model = Results {
            selected: Some(5),
            ..Default::default()
        };
        assert_eq!(model.select(5), None);
        assert_eq!(model.selected, None);

        model.append([file("a.typ")].into_iter());
        assert_eq!(model.select(1), Some(1));
        assert_eq!(model.selected, Some(1));
        assert_eq!(model.select(usize::MAX), Some(2));
        assert_eq!(model.selected, Some(2));
    }

    #[test]
    fn horizontal_navigation_stays_within_the_tree_depths() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("src/main.typ"), file("src/sub/nested.typ")].into_iter());

        assert_eq!(model.horizontal(0, true), Some(1));
        assert_eq!(model.horizontal(1, true), Some(2));
        assert_eq!(model.horizontal(2, true), Some(3));
        assert_eq!(model.horizontal(4, true), None);
        assert_eq!(model.horizontal(usize::MAX, true), None);
        assert_eq!(model.horizontal(usize::MAX, false), None);
        assert_eq!(model.horizontal(4, false), Some(2));
        assert_eq!(model.selected, None);

        model.select(2);
        assert_eq!(model.horizontal(2, false), None);
        assert!(model.closed.contains("src/sub/nested.typ"));
        assert_eq!(model.selected, Some(2));
        assert_eq!(model.horizontal(2, false), Some(1));
        assert_eq!(model.horizontal(2, true), None);
        assert!(!model.closed.contains("src/sub/nested.typ"));
        assert_eq!(model.horizontal(2, true), Some(3));
    }

    #[test]
    fn layout_switch_preserves_the_selected_file_and_its_fold_state() {
        let mut model = Results::default();
        model.append([file("src/a.typ"), file("z.typ")].into_iter());
        model.select(0);
        assert_eq!(model.horizontal(0, false), None);
        let item = model.rows[0].item.clone();
        assert_eq!(model.rows.len(), 4);

        model.toggle_layout();
        assert!(model.tree);
        assert_eq!(model.selected, Some(1));
        assert_eq!(model.rows[1].item, item);
        assert_eq!(model.rows.len(), 5);
        assert!(model.closed.contains("src/a.typ"));

        model.toggle_layout();
        assert!(!model.tree);
        assert_eq!(model.selected, Some(0));
        assert_eq!(model.rows[0].item, item);
        assert_eq!(model.rows.len(), 4);
    }
}
