//! Only the shell performs filesystem or compiler I/O. Immutable shallow
//! directory pages can be handed to the indexing lane without cloning paths.
use super::*;
use std::sync::Arc;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FileScope {
    MainDag,
    #[default]
    ProjectFiles,
}

pub type DirectoryPage = Arc<[(PathBuf, bool)]>;
#[derive(Default, Clone)]
pub struct TreeData {
    pub scope: FileScope,
    pub pages: Vec<DirectoryPage>,
    /// Root first, then unique reachable files in dependency order.
    pub dependencies: Arc<[(PathBuf, &'static str)]>,
}
impl TreeData {
    pub(super) fn nodes(self, root: &Path) -> Vec<index::Node> {
        match self.scope {
            FileScope::MainDag => self
                .dependencies
                .iter()
                .enumerate()
                .map(|(i, (path, role))| {
                    let path = root.join(path);
                    let mut node = index::Node::new(
                        index::id(&path),
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        RowKind::File {
                            kind: FileKind::of(&path),
                            path,
                            dependency: i > 0,
                        },
                        (i > 0).then_some(0),
                        usize::from(i > 0),
                    );
                    node.role = (i > 0).then_some(*role);
                    node
                })
                .collect(),
            FileScope::ProjectFiles => {
                let items = self.pages.iter().flat_map(|p| p.iter());
                let dirs = items
                    .clone()
                    .filter(|(_, d)| *d)
                    .map(|(path, _)| path.clone())
                    .collect();
                let deps = self
                    .dependencies
                    .iter()
                    .map(|(p, _)| p.clone())
                    .collect::<Vec<_>>();
                index::project_nodes(root, items.map(|(p, _)| p.clone()), &deps, &dirs)
            }
        }
    }
}
#[test]
fn shallow_pages_and_dependency_scope_are_independent() {
    let base = std::env::temp_dir().join("tree");
    let root = base.as_path();
    let folder = root.join("src");
    let mut tree = TreeData {
        pages: vec![vec![(folder.clone(), true), (root.join("noise.bin"), false)].into()],
        dependencies: vec![
            (root.join("main.typ"), ""),
            (folder.join("refs.bib"), "bib"),
        ]
        .into(),
        ..Default::default()
    };
    let shallow = tree.clone().nodes(root);
    assert_eq!(shallow.len(), 2);
    assert!(shallow[0].row.has_children);
    tree.pages
        .push(vec![(folder.join("refs.bib"), false)].into());
    let loaded = tree.clone().nodes(root);
    assert_eq!(loaded[1].row.depth, 1);
    tree.scope = FileScope::MainDag;
    let graph = tree.nodes(root);
    assert_eq!(graph.len(), 2);
    assert_eq!(graph[0].row.title, "main.typ");
    assert_eq!(graph[1].role, Some("bib"));
}
