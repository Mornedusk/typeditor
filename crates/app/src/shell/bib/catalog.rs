use super::*;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};
use typeditor_editor::CitationCatalogEntry;

mod index;
#[cfg(test)]
mod tests;

use index::{Index, Kind};

#[derive(Clone, Default)]
struct Publication {
    entries: Arc<[CitationCatalogEntry]>,
    counts: Arc<HashMap<String, usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Version {
    entity: EntityId,
    revision: FileRev,
    disk: project::DiskStamp,
    dirty: bool,
}

struct Buffer {
    path: PathBuf,
    version: Version,
    text: Rope,
}

impl Buffer {
    fn version(tab: &Tab, cx: &App) -> Version {
        Version {
            entity: tab.view.entity_id(),
            revision: tab.view.read(cx).revision(),
            disk: tab.disk,
            dirty: tab.dirty(cx),
        }
    }
}

#[derive(Default)]
pub(in crate::shell) struct Catalog {
    epoch: Option<u64>,
    index: Index,
    published: Publication,
    editors: HashMap<EntityId, WeakEntity<EditorView>>,
    bibs: HashSet<EntityId>,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    pending: Option<bool>,
}

impl Catalog {
    pub(in crate::shell) fn counts(&self) -> Arc<HashMap<String, usize>> {
        self.published.counts.clone()
    }
}

impl Drop for Catalog {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Workbench {
    pub(in crate::shell) fn refresh_citations(&mut self, disk: bool, cx: &mut Cx) {
        let Some(project) = self.session.project.as_ref() else {
            return;
        };
        let epoch = project.wanted.project_epoch;
        let vfs = project.vfs.clone();
        let changed_project = self.session.citations.epoch != Some(epoch);
        if changed_project {
            if self.session.citations.epoch.is_some() {
                self.clear_citations(cx);
            }
            self.session.citations.epoch = Some(epoch);
        }

        let catalog = &mut self.session.citations;
        let disk = disk || changed_project;
        if catalog.task.is_some() {
            catalog.pending = Some(catalog.pending == Some(true) || disk);
            return;
        }

        if !disk
            && !catalog.index.has_bibliography()
            && catalog.published.entries.is_empty()
            && !self
                .session
                .tabs
                .iter()
                .any(|tab| Kind::for_path(&tab.path) == Some(Kind::Bibtex))
        {
            return;
        }

        // Take one persistent snapshot per relevant tab when a pass begins.
        let buffers: Vec<_> = self
            .session
            .tabs
            .iter()
            .filter(|tab| Kind::for_path(&tab.path).is_some())
            .map(|tab| Buffer {
                path: tab.path.clone(),
                version: Buffer::version(tab, cx),
                text: tab.view.read(cx).snapshot(),
            })
            .collect();
        let versions: Vec<_> = buffers.iter().map(|b| b.version).collect();
        let mut index = std::mem::take(&mut catalog.index);
        let previous = catalog.published.clone();
        let cancel = catalog.cancel.clone();
        let flag = cancel.clone();
        let job = cx.background_spawn(async move {
            let published = index.refresh(&vfs, disk, buffers, previous, &flag);
            (index, published)
        });
        catalog.task = Some(cx.spawn(async move |shell, cx| {
            let (index, published) = job.await;
            if let Err(error) = shell.update(cx, |s, cx| {
                let catalog = &mut s.session.citations;
                if !Arc::ptr_eq(&catalog.cancel, &cancel)
                    || s.session.project.as_ref().map(|p| p.wanted.project_epoch) != Some(epoch)
                {
                    retire((index, published), cx);
                    return;
                }
                if let Some(task) = catalog.task.take() {
                    task.detach();
                }
                catalog.index = index;
                let pending = catalog.pending.take();
                let current = s
                    .session
                    .tabs
                    .iter()
                    .filter(|tab| Kind::for_path(&tab.path).is_some())
                    .map(|tab| Buffer::version(tab, cx));
                if pending.is_some() || !current.eq(versions) {
                    retire(published, cx);
                    s.refresh_citations(pending.unwrap_or(false), cx);
                    return;
                }
                if let Some(published) = published {
                    s.publish_citations(published, cx);
                }
            }) {
                tracing::trace!(%error, "discarding citation catalog after workbench teardown");
            }
        }));
    }

    pub(in crate::shell) fn clear_citations(&mut self, cx: &mut App) {
        let mut previous = std::mem::take(&mut self.session.citations);
        previous.cancel.store(true, Ordering::Relaxed);
        drop(previous.task.take());

        let published = &self.session.citations.published;
        for tab in &self.session.tabs {
            if Kind::for_path(&tab.path) == Some(Kind::Typst) {
                previous
                    .editors
                    .insert(tab.view.entity_id(), tab.view.downgrade());
            }
            if let Some(bib) = &tab.bib {
                bib.update(cx, |view, cx| view.set_counts(published.counts.clone(), cx));
            }
        }
        for editor in previous.editors.values().filter_map(WeakEntity::upgrade) {
            editor.update(cx, |view, cx| {
                view.set_citations(published.entries.clone());
                cx.notify();
            });
        }
        let retired = (
            std::mem::take(&mut previous.index),
            std::mem::take(&mut previous.published),
        );
        cx.background_spawn(async move { drop(retired) }).detach();
    }

    fn publish_citations(&mut self, published: Publication, cx: &mut Cx) {
        let catalog = &mut self.session.citations;
        let entries_changed = !Arc::ptr_eq(&catalog.published.entries, &published.entries);
        let counts_changed = !Arc::ptr_eq(&catalog.published.counts, &published.counts);
        let mut editors = HashMap::new();
        let mut bibs = HashSet::new();
        for tab in &self.session.tabs {
            if Kind::for_path(&tab.path) == Some(Kind::Typst) {
                let id = tab.view.entity_id();
                editors.insert(id, tab.view.downgrade());
                if entries_changed || !catalog.editors.contains_key(&id) {
                    tab.view.update(cx, |view, cx| {
                        view.set_citations(published.entries.clone());
                        cx.notify();
                    });
                }
            }
            if let Some(bib) = &tab.bib {
                let id = bib.entity_id();
                bibs.insert(id);
                if counts_changed || !catalog.bibs.contains(&id) {
                    bib.update(cx, |view, cx| view.set_counts(published.counts.clone(), cx));
                }
            }
        }
        catalog.editors = editors;
        catalog.bibs = bibs;
        let previous = std::mem::replace(&mut catalog.published, published);
        if entries_changed || counts_changed {
            retire(previous, cx);
        }
    }
}
