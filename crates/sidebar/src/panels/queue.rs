//! One running and one replaceable pending request per panel. Source-only
//! outlines and compiled layouts share a lane so a late source never downgrades
//! the layout. All expensive work, including retirement, stays off the UI.
#[cfg(test)]
mod tests;

use super::{
    Chapters, List, Row, Sidebar, SidebarModel, TreeData, index::Projection, outline::Categories,
};
use crate::contracts::{RowId, SidebarTab};
use gpui::{AppContext, Context};
use std::{collections::HashMap, mem, path::PathBuf, sync::Arc};
use typeditor_core::contracts::{
    BuildId, OutlineEntry, OutlineKind, PagePosition, PreviewSnapshot, SourceMap,
};
use typst_syntax::Source;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    // The file tree survives ordinary edits. A project switch invalidates it.
    Files(Option<u64>),
    Source(BuildId),
    Layout(BuildId, u64),
    Filter(Option<u64>),
}

impl Target {
    fn tab(self) -> SidebarTab {
        match self {
            Self::Files(_) => SidebarTab::Files,
            _ => SidebarTab::Outline,
        }
    }
}

enum Input {
    Tree {
        root: PathBuf,
        data: TreeData,
    },
    Source {
        source: Source,
        path: PathBuf,
        pages: Arc<HashMap<RowId, u32>>,
    },
    Layout {
        entries: Arc<[OutlineEntry]>,
        positions: Arc<HashMap<u64, PagePosition>>,
        sources: Arc<SourceMap>,
        total_pages: usize,
    },
    Reproject(Box<Prepared>),
    Filter(Arc<[Row]>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ticket {
    target: Target,
    serial: u64,
}

struct Request {
    ticket: Ticket,
    input: Input,
}
struct Job {
    request: Request,
    projection: Projection,
    categories: Categories,
}

struct Prepared {
    ticket: Ticket,
    list: List,
    chapters: Option<Chapters>,
    categories: Categories,
}

impl Job {
    fn run(self) -> Box<Prepared> {
        let Request { ticket, input } = self.request;
        let categories = self.categories;
        let (chapters, nodes) = match (ticket.target, input) {
            (_, Input::Reproject(mut result)) => {
                if let Some(chapters) = &result.chapters
                    && categories != result.categories
                {
                    result.list = List::prepare(categories.nodes(&chapters.rows), self.projection);
                    result.categories = categories;
                } else {
                    result.list.project(self.projection);
                }
                return result;
            }
            (Target::Files(_), Input::Tree { root, data }) => (None, data.nodes(&root)),
            (Target::Filter(_), Input::Filter(rows)) => (None, categories.nodes(&rows)),
            (
                Target::Source(build),
                Input::Source {
                    source,
                    path,
                    pages,
                },
            ) => {
                let chapters = Chapters::from_source(build, &source, &path, &pages);
                let nodes = categories.nodes(&chapters.rows);
                (Some(chapters), nodes)
            }
            (
                Target::Layout(build, _),
                Input::Layout {
                    entries,
                    positions,
                    sources,
                    total_pages,
                },
            ) => {
                let mut chapters = Chapters::prepare(build, &entries, &sources, &positions, None);
                chapters.total_pages = total_pages.max(chapters.total_pages);
                let nodes = categories.nodes(&chapters.rows);
                (Some(chapters), nodes)
            }
            _ => unreachable!("request and target must belong to the same panel"),
        };
        Box::new(Prepared {
            ticket,
            list: List::prepare(nodes, self.projection),
            chapters,
            categories,
        })
    }
}

#[derive(Default)]
struct Lane {
    serial: u64,
    active: Option<Ticket>,
    pending: Option<Request>,
}

#[derive(Default)]
pub(super) struct Queues {
    files: Lane,
    outline: Lane,
    publication: Option<(BuildId, u64)>,
}

impl Queues {
    fn lane(&mut self, target: Target) -> &mut Lane {
        match target {
            Target::Files(_) => &mut self.files,
            _ => &mut self.outline,
        }
    }
}

impl SidebarModel {
    /// Even a failed same-generation refresh supersedes pending layout jobs.
    pub fn expect_publication(&mut self, build: BuildId, sequence: u64) {
        if self.chapters.build == Some(build)
            && self
                .queue
                .publication
                .is_none_or(|(id, old)| id != build || old < sequence)
        {
            self.queue.publication = Some((build, sequence));
        }
    }

    pub(super) fn indexing(&self, tab: SidebarTab) -> bool {
        let lane = match tab {
            SidebarTab::Files => &self.queue.files,
            SidebarTab::Outline => &self.queue.outline,
            _ => return false,
        };
        lane.pending
            .as_ref()
            .map(|r| r.ticket)
            .or(lane.active)
            .is_some_and(|ticket| self.accepts(ticket.target))
    }

    pub(super) fn retire(&self, value: impl Send + 'static) {
        if let Some(executor) = &self.recycler {
            executor
                .spawn(async move {
                    drop(value);
                })
                .detach();
        }
    }

    fn accepts(&self, target: Target) -> bool {
        let wanted = self.chapters.build;
        match target {
            Target::Files(epoch) | Target::Filter(epoch) => {
                wanted.map(|id| id.project_epoch) == epoch
            }
            Target::Source(build) => wanted == Some(build) && self.chapters.stale,
            Target::Layout(build, sequence) => {
                wanted == Some(build) && self.queue.publication == Some((build, sequence))
            }
        }
    }

    // Filters never evict a queued source or compiled outline. That job will
    // pick up the latest categories at start or reproject before publication.
    fn refilter(&mut self) -> Option<Job> {
        if self.chapters.rows.is_empty() {
            self.chapters.applied = self.categories;
            return None;
        }
        if self.queue.outline.active.is_some() || self.categories == self.chapters.applied {
            return None;
        }
        let epoch = self.chapters.build.map(|id| id.project_epoch);
        self.submit(
            Target::Filter(epoch),
            Input::Filter(self.chapters.rows.clone()),
        )
    }

    fn submit(&mut self, target: Target, input: Input) -> Option<Job> {
        if !self.accepts(target) {
            self.retire(input);
            return None;
        }
        let lane = self.queue.lane(target);
        if let Target::Source(id) = target
            && (lane
                .active
                .is_some_and(|t| matches!(t.target,Target::Layout(build,_) if id == build))
                || lane.pending.as_ref().is_some_and(
                    |r| matches!(r.ticket.target,Target::Layout(build,_) if id == build),
                ))
        {
            self.retire(input);
            return None;
        }
        lane.serial += 1;
        let request = Request {
            ticket: Ticket {
                target,
                serial: lane.serial,
            },
            input,
        };
        if lane.active.is_some() {
            if let Some(old) = lane.pending.replace(request) {
                self.retire(old);
            }
            return None;
        }
        self.start(request)
    }

    fn start(&mut self, request: Request) -> Option<Job> {
        let target = request.ticket.target;
        if !self.accepts(target) {
            self.retire(request);
            return if target.tab() == SidebarTab::Outline {
                self.refilter()
            } else {
                None
            };
        }
        self.queue.lane(target).active = Some(request.ticket);
        Some(Job {
            request,
            projection: self.list(target.tab()).projection(),
            categories: self.categories,
        })
    }

    fn finish(&mut self, mut ready: Box<Prepared>) -> Option<Job> {
        let ticket = ready.ticket;
        let target = ticket.target;
        let lane = self.queue.lane(target);
        if lane.active != Some(ticket) {
            self.retire(ready);
            return None;
        }
        lane.active = None;
        if let Some(newer) = lane.pending.take() {
            self.retire(ready);
            return self.start(newer);
        }
        if !self.accepts(target) {
            self.retire(ready);
            return if target.tab() == SidebarTab::Outline {
                self.refilter()
            } else {
                None
            };
        }
        let changed = target.tab() == SidebarTab::Outline && self.categories != ready.categories;
        if changed && matches!(target, Target::Filter(_)) {
            self.retire(ready);
            return self.refilter();
        }
        if changed || !ready.list.ready_for(self.list(target.tab())) {
            // Fold/query changes race the worker. Recompute only visibility,
            // preserving prepared paths, strings, syntax and chapter maps.
            return self.start(Request {
                ticket,
                input: Input::Reproject(ready),
            });
        }
        let refiltered =
            target.tab() == SidebarTab::Outline && ready.categories != self.chapters.applied;
        let list = self.list_mut(target.tab());
        if refiltered {
            list.remember_filter_anchors();
        }
        ready.list.restore(list);
        mem::swap(list, &mut ready.list);
        if let Some(chapters) = &mut ready.chapters {
            self.swap_chapters(chapters);
        }
        if target.tab() == SidebarTab::Outline {
            self.chapters.applied = ready.categories;
        }
        self.retire(ready);
        None
    }
}

impl Sidebar {
    /// Queue the project's latest file set. The main pin immediately follows
    /// the host, and index delivery never overwrites a more recent user pin.
    pub fn queue_tree(
        &mut self,
        root: PathBuf,
        main: Option<PathBuf>,
        data: TreeData,
        cx: &mut Context<Self>,
    ) {
        self.scope = data.scope;
        self.model.file_root(&root);
        // A lazy page is not proof that an unloaded main is missing. Only
        // explicit locate actions expand its parents.
        self.model.main = main.map(|p| root.join(p));
        let epoch = self.model.chapters.build.map(|id| id.project_epoch);
        self.enqueue(Target::Files(epoch), Input::Tree { root, data }, cx);
        cx.notify()
    }
    /// Call after SidebarModel::expect_build. Layout instances take precedence
    /// over source-only rows even if source extraction finishes later.
    pub fn queue_outline(
        &mut self,
        snapshot: &PreviewSnapshot,
        positions: Arc<HashMap<u64, PagePosition>>,
        cx: &mut Context<Self>,
    ) {
        self.enqueue(
            Target::Layout(snapshot.id, snapshot.sequence),
            Input::Layout {
                entries: snapshot.outline.clone(),
                positions,
                sources: snapshot.source_map.clone(),
                total_pages: snapshot.pages.len(),
            },
            cx,
        );
    }

    /// Walk Typst's incremental tree on the background executor.
    pub fn queue_source(
        &mut self,
        build: BuildId,
        source: Source,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let pages = self.model.chapters.pages.clone();
        self.enqueue(
            Target::Source(build),
            Input::Source {
                source,
                path,
                pages,
            },
            cx,
        );
    }

    fn enqueue(&mut self, target: Target, input: Input, cx: &mut Context<Self>) {
        let Some(job) = self.model.submit(target, input) else {
            return;
        };
        if self.model.active() == target.tab() && self.model.is_empty() {
            cx.notify();
        }
        self.run_job(job, cx);
    }

    pub(super) fn toggle_outline_kind(&mut self, kind: OutlineKind, cx: &mut Context<Self>) {
        self.model.categories.toggle(kind);
        if let Some(job) = self.model.refilter() {
            self.run_job(job, cx);
        }
        cx.notify();
    }

    fn run_job(&mut self, mut job: Job, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let result = cx.background_spawn(async move { job.run() }).await;
                let Some(this) = this.upgrade() else {
                    cx.background_spawn(async move { drop(result) }).detach();
                    break;
                };
                let next = this.update(cx, |side, cx| {
                    let next = side.update_model(cx, |model| model.finish(result));
                    side.finish_locate(cx);
                    next
                });
                let Some(next) = next else { break };
                job = next;
            }
        })
        .detach();
    }
}
