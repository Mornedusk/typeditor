//! Project dependencies. Only files already observed by the frozen world are
//! eligible. Never intern a path from inactive code or probe it on disk.
use crate::contracts::{BuildId, FileId, FrozenWorld, SourceMap};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};
use typst_syntax::{
    Source, SyntaxNode, VirtualPath, VirtualRoot,
    ast::{Arg, ArrayItem, Expr, FuncCall, ModuleImport, ModuleInclude},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DependencyKind {
    Import,
    Include,
    Bibliography,
    Image,
    Asset,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DependencyNode {
    pub id: FileId,
    pub path: PathBuf,
    pub is_main: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DependencyEdge {
    pub from: FileId,
    pub to: FileId,
    pub kind: DependencyKind,
}

/// A single build's project read set. Literal edges describe syntax, while
/// untraceable dynamic inputs are attributed to the main entry. Failed builds
/// can contain cycles, so consumers should track visited IDs when expanding.
#[derive(Debug, Clone, Default)]
pub struct DependencyGraph {
    pub build_id: BuildId,
    pub main: Option<FileId>,
    pub nodes: Arc<[DependencyNode]>,
    pub edges: Arc<[DependencyEdge]>,
}

pub(super) type Literal = (VirtualPath, DependencyKind);

fn path_expr(node: &SyntaxNode) -> Option<(Expr<'_>, DependencyKind)> {
    use DependencyKind::*;
    if let Some(import) = node.cast::<ModuleImport>() {
        return Some((import.source(), Import));
    }
    if let Some(include) = node.cast::<ModuleInclude>() {
        return Some((include.source(), Include));
    }
    let call = node.cast::<FuncCall>()?;
    let Expr::Ident(name) = call.callee() else {
        return None;
    };
    let kind = match name.as_str() {
        "image" => Image,
        "bibliography" => Bibliography,
        "read" | "csv" | "json" | "toml" | "yaml" | "xml" => Asset,
        _ => return None,
    };
    // Options such as alt text and figure titles are not input paths.
    let arg = call.args().items().find_map(|arg| match arg {
        Arg::Pos(value) => Some(value),
        Arg::Named(pair) if matches!(pair.name().as_str(), "path" | "source" | "sources") => {
            Some(pair.expr())
        }
        _ => None,
    })?;
    Some((arg, kind))
}

fn ungroup(mut expr: Expr<'_>) -> Expr<'_> {
    while let Expr::Parenthesized(group) = expr {
        expr = group.expr();
    }
    expr
}

/// Cache resolved virtual paths by source revision. Membership in the read
/// set can change even when the caller's text does not.
pub(super) fn literals(source: &Source) -> Vec<Literal> {
    let id = source.id();
    let mut paths = Vec::new();
    if !matches!(id.get().root(), VirtualRoot::Project) {
        return paths;
    }
    let Some(base) = id.vpath().parent() else {
        return paths;
    };
    let mut stack = vec![source.root()];
    while let Some(node) = stack.pop() {
        stack.extend(node.children().rev());
        let Some((expr, kind)) = path_expr(node) else {
            continue;
        };
        let mut record = |value| {
            if let Expr::Str(s) = ungroup(value) {
                let path = s.get();
                if !(kind == DependencyKind::Import && path.starts_with('@'))
                    && let Ok(path) = base.join(&path)
                {
                    paths.push((path, kind));
                }
            }
        };
        match ungroup(expr) {
            Expr::Array(array) if kind == DependencyKind::Bibliography => {
                for item in array.items() {
                    if let ArrayItem::Pos(value) = item {
                        record(value);
                    }
                }
            }
            value => record(value),
        }
    }
    paths
}

fn inferred_kind(id: FileId) -> DependencyKind {
    use DependencyKind::*;
    match id
        .vpath()
        .extension()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "typ" => Include,
        "bib" | "yml" | "yaml" => Bibliography,
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "svgz" | "webp" | "pdf" => Image,
        _ => Asset,
    }
}

pub(super) fn build<'a>(
    world: &dyn FrozenWorld,
    sources: &SourceMap,
    literals_for: impl Fn(FileId) -> &'a [Literal],
) -> DependencyGraph {
    let main = world.main();
    let mut nodes: Vec<_> = sources
        .iter()
        .filter(|(id, _)| matches!(id.get().root(), VirtualRoot::Project))
        .map(|(&id, source)| DependencyNode {
            id,
            path: source.path.clone(),
            is_main: id == main,
        })
        .collect();
    nodes.sort_unstable_by(|a, b| {
        b.is_main
            .cmp(&a.is_main)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.id.into_raw().cmp(&b.id.into_raw()))
    });
    let by_path: HashMap<_, _> = nodes.iter().map(|n| (n.id.get().vpath(), n.id)).collect();
    let mut reached = HashSet::from([main]);
    let mut seen = HashSet::new();
    let mut edges = Vec::new();
    let mut queue = VecDeque::from([main]);
    while let Some(from) = queue.pop_front() {
        for (path, kind) in literals_for(from) {
            let Some(&to) = by_path.get(path) else {
                continue;
            };
            let edge = DependencyEdge {
                from,
                to,
                kind: *kind,
            };
            if seen.insert(edge.clone()) {
                edges.push(edge);
            }
            if reached.insert(to) && to.vpath().extension() == Some("typ") {
                queue.push_back(to);
            }
        }
    }
    for node in &nodes {
        if !reached.contains(&node.id) {
            edges.push(DependencyEdge {
                from: main,
                to: node.id,
                kind: inferred_kind(node.id),
            });
        }
    }
    DependencyGraph {
        build_id: world.build_id(),
        main: Some(main),
        nodes: nodes.into(),
        edges: edges.into(),
    }
}

#[cfg(all(test, feature = "vfs"))]
mod tests {
    use super::{DependencyEdge, DependencyKind::*};
    use crate::{
        compiler::Compiler,
        contracts::{BuildTrigger, CompileOutcome, CompilerService, ProjectConfig},
        vfs::Vfs,
    };
    use std::{collections::HashSet, fs, sync::Arc, time::Duration};

    #[test]
    fn literal_loader_paths_exclude_options_decoders_and_packages()
    -> Result<(), Box<dyn std::error::Error>> {
        use typst_syntax::{RootedPath, Source, VirtualPath, VirtualRoot};
        let file = RootedPath::new(VirtualRoot::Project, VirtualPath::new("sub/src.typ")?).intern();
        let source = Source::new(
            file,
            r#"
            #import "@preview/example:1.0.0"
            #image(alt: "not-a-file", "figure.png")
            #bibliography(("../a.bib", "/b.yml"))
            #csv("table.csv")
            #json("data.json")
            #toml(("config.toml"))
            #yaml("data.yaml")
            #xml("data.xml")
            #read("../../escape")
            #json.decode("not-a-file")
            #read(dynamic)
        "#
            .into(),
        );
        let literals = super::literals(&source);
        let paths: Vec<_> = literals
            .iter()
            .map(|(path, kind)| (path.get_without_slash(), *kind))
            .collect();
        assert_eq!(
            paths,
            [
                ("sub/figure.png", Image),
                ("a.bib", Bibliography),
                ("b.yml", Bibliography),
                ("sub/table.csv", Asset),
                ("sub/data.json", Asset),
                ("sub/config.toml", Asset),
                ("sub/data.yaml", Asset),
                ("sub/data.xml", Asset),
            ]
        );
        Ok(())
    }

    #[test]
    fn real_project_graph_preserves_literal_parents_and_dynamic_inputs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("parts"))?;
        fs::write(
            root.join("main.typ"),
            r#"
            #import "tpl.typ": body
            #body
            #if false { include "unused.typ" }
        "#,
        )?;
        fs::write(
            root.join("tpl.typ"),
            r#"
            #let body = [#include "parts/ch1.typ"]
        "#,
        )?;
        fs::write(
            root.join("parts/ch1.typ"),
            r#"
            #image("../one.svg")
            #image("/one.svg")
            // #image("/dynamic.svg")
            #let panel(path) = image(path)
            #panel("/dynamic.svg")
            #let text = read("data.txt")
            #text
            #bibliography("/refs.bib", full: true)
        "#,
        )?;
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16"/></svg>"#;
        fs::write(root.join("one.svg"), svg)?;
        fs::write(root.join("dynamic.svg"), svg)?;
        fs::write(root.join("unused.typ"), "never evaluated")?;
        fs::write(root.join("parts/data.txt"), "text")?;
        fs::write(
            root.join("refs.bib"),
            "@book{a, title={Title}, author={Doe, Jane}, year={2024}, publisher={House}}",
        )?;
        let vfs = Arc::new(Vfs::with_system_fonts(
            ProjectConfig::new(root, "main.typ"),
            false,
        )?);
        let compiler = Compiler::new(vfs.clone())?;
        let rx = compiler.subscribe();
        assert!(compiler.latest_dependency_graph().is_none());
        let id = vfs.build_id();
        compiler.request(id, BuildTrigger::Initial)?;
        rx.recv_timeout(Duration::from_secs(30))?;
        let publication = compiler.latest().unwrap();
        assert_eq!(
            publication.outcome,
            CompileOutcome::Success,
            "{:?}",
            publication.diagnostics
        );
        let graph = compiler.dependency_graph(id)?;
        assert!(Arc::ptr_eq(
            &graph,
            &compiler.latest_dependency_graph().unwrap()
        ));
        assert_eq!(graph.build_id, id);
        assert_eq!(graph.main, Some(vfs.main()));
        assert_eq!(graph.nodes.len(), 7);
        assert_eq!(graph.nodes.len(), publication.source_map.len());
        assert!(graph.nodes[0].is_main);
        for node in graph.nodes.iter() {
            assert_eq!(node.is_main, node.id == vfs.main());
            assert_eq!(node.path, publication.source_map[&node.id].path);
        }
        let file = |name: &str| {
            graph
                .nodes
                .iter()
                .find(|n| n.id.vpath().get_without_slash() == name)
                .unwrap()
                .id
        };
        let edge = |from, to, kind| DependencyEdge {
            from: file(from),
            to: file(to),
            kind,
        };
        let expected = [
            edge("main.typ", "tpl.typ", Import),
            edge("tpl.typ", "parts/ch1.typ", Include),
            edge("parts/ch1.typ", "one.svg", Image),
            edge("parts/ch1.typ", "parts/data.txt", Asset),
            edge("parts/ch1.typ", "refs.bib", Bibliography),
            edge("main.typ", "dynamic.svg", Image),
        ];
        assert_eq!(graph.edges.len(), expected.len());
        assert_eq!(
            graph.edges.iter().collect::<HashSet<_>>(),
            expected.iter().collect()
        );

        // Only change the chapter. The cached parent literals are resolved
        // against the new read set, with no old assets leaking into it.
        fs::write(root.join("parts/ch1.typ"), "new chapter")?;
        let next = vfs.refresh_paths(["parts/ch1.typ"]);
        compiler.request(next, BuildTrigger::Refresh)?;
        rx.recv_timeout(Duration::from_secs(30))?;
        let next_graph = compiler.dependency_graph(next)?;
        assert_eq!(next_graph.nodes.len(), 3);
        assert_eq!(&*next_graph.edges, &expected[..2]);
        assert_eq!(graph.nodes.len(), 7);
        Ok(())
    }

    #[test]
    fn cyclic_includes_publish_once_with_finite_graph() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("main.typ"), r#"#include "b.typ""#)?;
        fs::write(dir.path().join("b.typ"), r#"#include "main.typ""#)?;
        let vfs = Arc::new(Vfs::with_system_fonts(
            ProjectConfig::new(dir.path(), "main.typ"),
            false,
        )?);
        let compiler = Compiler::new(vfs.clone())?;
        let rx = compiler.subscribe();
        compiler.request(vfs.build_id(), BuildTrigger::Initial)?;
        rx.recv_timeout(Duration::from_secs(30))?;
        assert_eq!(compiler.latest().unwrap().outcome, CompileOutcome::Failure);
        let graph = compiler.latest_dependency_graph().unwrap();
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.edges.len(), 2);
        assert_eq!(graph.edges[0].from, vfs.main());
        assert_eq!(graph.edges[0].to, graph.edges[1].from);
        assert_eq!(graph.edges[1].to, vfs.main());
        Ok(())
    }
}
