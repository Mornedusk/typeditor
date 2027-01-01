//! Maintenance-thread ownership of retired compiler allocations.
use super::{DependencyEdge, DependencyGraph, DependencyNode, Project, Published, SearchIndex};
use crate::contracts::{
    BuildPublication, DiagnosticItem, FrozenWorld, OutlineEntry, PageIndex, PagedDocument,
    PreviewSnapshot, SourceMap,
};
use std::{collections::HashMap, sync::Arc};

// Every key has a live strong reference in the same table. Allocation
// addresses therefore cannot be recycled while an entry exists. BuildId is
// not an allocation identity (refreshes and multiple projects can share it).
type Pins<T> = HashMap<usize, Arc<T>>;

fn pin<T: ?Sized>(pins: &mut Pins<T>, value: &Arc<T>) {
    let key = Arc::as_ptr(value).cast::<()>() as usize;
    pins.entry(key).or_insert_with(|| value.clone());
}

fn sweep<T>(pins: &mut Pins<T>) {
    // Checking the count is an optimization. try_unwrap claims the last
    // strong reference atomically, including in the presence of Weak readers.
    let mut raced = Vec::new();
    for (key, value) in pins.extract_if(|_, v| Arc::strong_count(v) == 1) {
        if let Err(shared) = Arc::try_unwrap(value) {
            raced.push((key, shared));
        }
    }
    pins.extend(raced);
}

// Arc::try_unwrap requires Sized. These contracts only support ordinary
// strong leases, not racing Weak upgrades (see module documentation).
fn sweep_unsized<T: ?Sized>(pins: &mut Pins<T>) {
    pins.retain(|_, value| Arc::strong_count(value) > 1);
}

#[derive(Default)]
pub(super) struct Retired {
    projects: Pins<Project>,
    publications: Pins<BuildPublication>,
    search: Pins<SearchIndex>,
    navigation: Pins<super::NavigationLease>,
    graphs: Pins<DependencyGraph>,
    nodes: Pins<[DependencyNode]>,
    edges: Pins<[DependencyEdge]>,
    worlds: Pins<dyn FrozenWorld>,
    snapshots: Pins<PreviewSnapshot>,
    documents: Pins<PagedDocument>,
    pages: Pins<PageIndex>,
    sources: Pins<SourceMap>,
    diagnostics: Pins<[DiagnosticItem]>,
    outlines: Pins<[OutlineEntry]>,
}

impl Retired {
    pub fn project(&mut self, project: &Arc<Project>) {
        pin(&mut self.projects, project);
    }

    pub fn world(&mut self, world: &Arc<dyn FrozenWorld>) {
        pin(&mut self.worlds, world);
    }

    pub fn diagnostics(&mut self, diagnostics: &Arc<[DiagnosticItem]>) {
        pin(&mut self.diagnostics, diagnostics);
    }

    pub fn snapshot(&mut self, snapshot: &Arc<PreviewSnapshot>) {
        pin(&mut self.snapshots, snapshot);
        pin(&mut self.documents, &snapshot.doc);
        pin(&mut self.pages, &snapshot.pages);
        pin(&mut self.sources, &snapshot.source_map);
        self.diagnostics(&snapshot.diagnostics);
        pin(&mut self.outlines, &snapshot.outline);
    }

    pub fn publication(&mut self, p: &Published) {
        // Flatten the graph before dropping our Arc<Published>. A reader
        // already inside ArcSwap can still clone any public field. Pinning a
        // whole graph until every child is unique would deadlock on aliases,
        // e.g. N failures share the successful snapshot and its IDE world.
        pin(&mut self.publications, &p.publication);
        pin(&mut self.search, &p.search);
        pin(&mut self.graphs, &p.graph);
        pin(&mut self.nodes, &p.graph.nodes);
        pin(&mut self.edges, &p.graph.edges);
        pin(&mut self.outlines, &p.search.outline);
        pin(&mut self.sources, &p.publication.source_map);
        self.diagnostics(&p.publication.diagnostics);
        if let Some(navigation) = &p.lease {
            pin(&mut self.navigation, navigation);
            let lease = &navigation.ide;
            self.world(&lease.world);
            self.snapshot(&lease.snapshot);
        }
    }

    pub fn sweep(&mut self) {
        // Always drop parents before children. A doc-only lease need not
        // retain a snapshot, its indexes, source map, or frozen world.
        sweep(&mut self.projects);
        sweep(&mut self.publications);
        sweep(&mut self.search);
        sweep(&mut self.navigation);
        sweep(&mut self.graphs);
        sweep_unsized(&mut self.nodes);
        sweep_unsized(&mut self.edges);
        sweep_unsized(&mut self.worlds);
        sweep(&mut self.snapshots);
        sweep(&mut self.documents);
        sweep(&mut self.pages);
        sweep(&mut self.sources);
        sweep_unsized(&mut self.diagnostics);
        sweep_unsized(&mut self.outlines);
    }

    pub fn typst_drained(&self) -> bool {
        self.projects.is_empty() && self.worlds.is_empty() && self.documents.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.typst_drained()
            && self.publications.is_empty()
            && self.search.is_empty()
            && self.navigation.is_empty()
            && self.graphs.is_empty()
            && self.nodes.is_empty()
            && self.edges.is_empty()
            && self.snapshots.is_empty()
            && self.pages.is_empty()
            && self.sources.is_empty()
            && self.diagnostics.is_empty()
            && self.outlines.is_empty()
    }
}
