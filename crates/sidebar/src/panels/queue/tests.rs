use super::*;
use crate::contracts::SidebarTab::{Files, Outline};
use crate::panels::{RowKind, source_outline};
use typeditor_core::contracts::{FileRev, SourceVersion};

fn files(names: &[&str]) -> Input {
    Input::Tree {
        root: "book".into(),
        data: TreeData {
            pages: vec![names.iter().map(|p| (PathBuf::from(p), false)).collect()],
            ..Default::default()
        },
    }
}
fn source(text: &str) -> Input {
    Input::Source {
        source: Source::detached(text),
        path: "book/main.typ".into(),
        pages: Arc::default(),
    }
}
fn layout(text: &str, page: u32) -> Input {
    let src = Source::detached(text);
    let mut entries = source_outline(&src);
    for entry in &mut entries {
        entry.page = Some(page);
    }
    Input::Layout {
        total_pages: page as usize,
        entries: entries.into(),
        positions: Arc::default(),
        sources: Arc::new(SourceMap::from([(
            src.id(),
            SourceVersion {
                path: "book/main.typ".into(),
                rev: FileRev(1),
            },
        )])),
    }
}

#[test]
fn coalesces_repeated_file_requests_and_rejects_old_project() {
    let mut model = SidebarModel::default();
    model.expect_build(BuildId::new(7, 1));
    let target = Target::Files(Some(7));
    let first = model.submit(target, files(&["initial.typ"])).unwrap();
    assert!(model.indexing(Files));
    assert!(!model.indexing(Outline));
    for _ in 0..30 {
        assert!(model.submit(target, files(&["obsolete.typ"])).is_none());
    }
    assert!(model.submit(target, files(&["new.typ"])).is_none());
    let latest = model.finish(first.run()).unwrap();
    assert!(model.is_empty());
    assert!(model.queue.files.pending.is_none());
    model.set_main(Some("book/changed.typ".into()));
    model.expect_build(BuildId::new(7, 2));
    assert!(model.finish(latest.run()).is_none());
    assert!(!model.indexing(Files));
    assert_eq!(model.row(0).unwrap().title, "new.typ");
    assert_eq!(model.main().unwrap().to_string_lossy(), "book/changed.typ");
    let job = model.submit(target, files(&["wrong-project.typ"])).unwrap();
    model.expect_build(BuildId::new(8, 1));
    assert!(!model.indexing(Files));
    assert!(model.finish(job.run()).is_none());
    assert_eq!(model.row(0).unwrap().title, "new.typ");
    assert!(model.queue.files.active.is_none());
}

#[test]
fn source_cannot_displace_pending_active_or_published_layout() {
    let mut model = SidebarModel::default();
    model.show(Outline);
    let build = BuildId::new(1, 7);
    model.expect_build(build);
    model.expect_publication(build, 1);
    let raw = model
        .submit(Target::Source(build), source("= Raw"))
        .unwrap();
    assert!(
        model
            .submit(Target::Layout(build, 1), layout("= Placed", 1428))
            .is_none()
    );
    assert!(
        model
            .submit(Target::Source(build), source("= Late"))
            .is_none()
    );
    let placed = model.finish(raw.run()).unwrap();
    assert!(model.is_empty());
    assert!(
        model
            .submit(Target::Source(build), source("= Still late"))
            .is_none()
    );
    assert!(model.finish(placed.run()).is_none());
    assert_eq!(model.row(0).unwrap().title, "Placed");
    assert!(
        matches!(model.row(0).unwrap().kind,RowKind::Outline {position:Some(p),..} if p.page_1based==1428)
    );
    assert!(!model.chapters.stale);
    assert!(
        model
            .submit(Target::Source(build), source("= Late again"))
            .is_none()
    );
    model.follow_source(Source::detached("").id(), 1);
    assert_eq!(model.highlighted(), Some(model.row(0).unwrap().id));
}

#[test]
fn old_build_cannot_publish_or_evict_a_newer_pending_request() {
    let mut model = SidebarModel::default();
    model.show(Outline);
    let first = BuildId::new(3, 8);
    let next = BuildId::new(3, 9);
    model.expect_build(first);
    model.expect_publication(first, 1);
    let stale = model
        .submit(Target::Layout(first, 1), layout("= Old", 1))
        .unwrap();
    model.expect_build(next);
    model.expect_publication(next, 1);
    assert!(
        model
            .submit(Target::Source(next), source("= Current"))
            .is_none()
    );
    assert!(
        model
            .submit(Target::Layout(first, 1), layout("= Wrong", 2))
            .is_none()
    );
    let job = model.finish(stale.run()).unwrap();
    assert!(model.is_empty());
    assert!(model.finish(job.run()).is_none());
    assert_eq!(model.row(0).unwrap().title, "Current");
    assert!(model.chapters.stale && model.chapters.source_current);
    let stale = model
        .submit(Target::Layout(next, 1), layout("= Wrong", 5))
        .unwrap();
    model.expect_build(BuildId::new(4, 0));
    assert!(model.finish(stale.run()).is_none());
    assert!(model.is_empty());
    assert!(!model.chapters.source_current);
}

#[test]
fn swap_reprojects_only_visibility_and_uses_latest_anchor_and_selection() {
    let mut model = SidebarModel::default();
    let target = Target::Files(None);
    let paths = ["folder/one.typ", "folder/two.typ", "main.typ"];
    let first = model.submit(target, files(&paths)).unwrap();
    model.finish(first.run());
    let folder = model.row(0).unwrap().id;
    model.toggle_row(folder);
    let job = model
        .submit(
            target,
            files(&["a.typ", "folder/one.typ", "folder/two.typ", "main.typ"]),
        )
        .unwrap();
    model.toggle_row(folder);
    model.record_scroll(1, 7.);
    let previous = model.state(Files).first_visible;
    model.search("folder/".into());
    let ready = job.run();
    let row_address = ready.list.get(folder).unwrap() as *const _;
    let retry = model.finish(ready).unwrap();
    assert!(matches!(retry.request.input, Input::Reproject(_)));
    let prepared = retry.run();
    assert_eq!(prepared.list.get(folder).unwrap() as *const _, row_address);
    let selected = model.row(2).unwrap().id;
    model.select(selected);
    model.record_scroll(2, 4.25);
    model.show(Outline);
    assert!(model.finish(prepared).is_none());
    assert_eq!(model.active(), Outline);
    model.show(Files);
    let state = model.state(Files);
    assert_eq!(state.query, "folder/");
    assert_eq!(state.selected, Some(selected));
    assert_eq!(state.first_visible, Some(selected));
    assert_eq!(state.offset_px, 4.25);
    assert!(!state.expanded.contains(&folder));
    model.search(String::new());
    assert_eq!(model.len(), 3);
    assert_eq!(model.state(Files).first_visible, previous);
    assert_eq!(model.state(Files).offset_px, 7.);
}

#[test]
fn ui_search_chunks_a_sparse_scan_and_restores_cached_tree() {
    let mut model = SidebarModel::default();
    let paths: Vec<PathBuf> = (0..2050)
        .map(|i| format!("chapter/{i:04}.typ").into())
        .collect();
    let job = model
        .submit(
            Target::Files(None),
            Input::Tree {
                root: "book".into(),
                data: TreeData {
                    pages: vec![paths.into_iter().map(|p| (p, false)).collect()],
                    ..Default::default()
                },
            },
        )
        .unwrap();
    model.finish(job.run());
    let folder = model.row(0).unwrap().id;
    assert_eq!(model.len(), 1);
    model.active_mut().search_ui("2049.typ".into());
    assert!(model.is_empty() && model.has_more());
    while model.has_more() {
        assert!(model.active_mut().load_more_ui() <= crate::contracts::MAX_SEARCH_BATCH);
    }
    assert_eq!(model.len(), 2);
    assert_eq!(model.row(1).unwrap().title, "2049.typ");
    model.active_mut().search_ui(String::new());
    assert_eq!(model.len(), 1);
    model.toggle_row(folder);
    assert_eq!(model.len(), 2051);
}

#[test]
fn filters_reproject_running_layout_and_never_evict_newer_builds() {
    use OutlineKind::*;
    let mut model = SidebarModel::default();
    model.show(Outline);
    let id = BuildId::new(8, 1);
    model.expect_build(id);
    model.expect_publication(id, 1);
    let text = "= Root\n#figure(table([data]))\n#figure[data]";
    let src = model.submit(Target::Source(id), source(text)).unwrap();
    assert!(model.finish(src.run()).is_none());
    assert_eq!(model.len(), 1);
    model.categories.toggle(Table);
    let filter = model.refilter().unwrap();
    assert!(
        model
            .submit(Target::Layout(id, 1), layout(text, 12))
            .is_none()
    );
    model.categories.toggle(Heading);
    assert!(model.refilter().is_none());
    let compiled = model.finish(filter.run()).unwrap();
    assert_eq!(compiled.request.ticket.target, Target::Layout(id, 1));
    let ready = compiled.run();
    model.categories.toggle(Figure);
    model.search("data".into());
    assert!(model.refilter().is_none());
    let retry = model.finish(ready).unwrap();
    assert!(matches!(retry.request.input, Input::Reproject(_)));
    model.show(Files);
    assert!(model.finish(retry.run()).is_none());
    model.show(Outline);
    assert_eq!(model.len(), 2);
    assert!(model.rows(0..model.len()).all(|r| matches!(
        r.kind, RowKind::Outline { kind: Table | Figure, position: Some(p), .. }
            if p.page_1based == 12
    )));
    assert!(!model.chapters.stale);
    model.categories.toggle(Figure);
    let filter = model.refilter().unwrap();
    model.categories.toggle(Table);
    assert!(model.refilter().is_none());
    let latest = model.finish(filter.run()).unwrap();
    assert!(model.finish(latest.run()).is_none());
    assert!(model.is_empty());
    assert_eq!(model.state(Outline).query, "data");
    model.categories.toggle(Table);
    let filter = model.refilter().unwrap();
    model.expect_build(BuildId::new(9, 1));
    assert!(model.finish(filter.run()).is_none());
    assert!(model.is_empty());
}

#[test]
fn hidden_late_search_anchor_survives_filter_delivery_and_query_clear() {
    use OutlineKind::*;
    let mut model = SidebarModel::default();
    model.show(Outline);
    let id = BuildId::new(7, 2);
    model.expect_build(id);
    model.expect_publication(id, 1);
    let text = "= Chapter\n#table([item])\n".repeat(260);
    let job = model.submit(Target::Source(id), source(&text)).unwrap();
    model.categories.toggle(Table);
    assert!(model.refilter().is_none());
    let retry = model.finish(job.run()).unwrap();
    assert!(model.finish(retry.run()).is_none());
    assert_eq!(model.len(), 520);
    let table = model.row(431).unwrap().id;
    model.select(table);
    model.record_scroll(431, 11.);
    model.search("item".into());
    assert_eq!(model.len(), 100);
    while model.has_more() {
        model.load_more();
    }
    model.select(table);
    model.record_scroll(431, 7.);
    for step in 0..4 {
        model.categories.toggle(Table);
        let job = model.refilter().unwrap();
        assert!(model.finish(job.run()).is_none());
        if step % 2 == 1 {
            assert_eq!(model.state(Outline).selected, Some(table));
            assert_eq!(model.state(Outline).first_visible, Some(table));
            assert_eq!(
                model.state(Outline).offset_px,
                if step == 3 { 11. } else { 7. }
            );
        } else {
            assert!(model.is_empty());
            if step == 2 {
                model.search(String::new());
                assert_eq!(model.len(), 260);
            }
        }
    }
}

#[test]
fn large_layout_preserves_fold_level_and_cursor_during_swap() {
    let mut model = SidebarModel::default();
    model.show(Outline);
    let id = BuildId::new(8, 1);
    model.expect_build(id);
    model.expect_publication(id, 1);
    model.toggle_outline_kind(OutlineKind::Label);
    let text = "= First\n== Details\n=== Proof\n<ref>\n".repeat(300);
    let job = model
        .submit(Target::Layout(id, 1), layout(&text, 42))
        .unwrap();
    model.collapse_to(1);
    let retry = model.finish(job.run()).unwrap();
    let ready = retry.run();
    model.follow_source(Source::detached("").id(), text.len());
    assert!(model.finish(ready).is_none());
    assert_eq!(model.len(), 300);
    assert_eq!(model.highlighted(), Some(model.row(299).unwrap().id));
    model.collapse_to(2);
    assert_eq!(model.len(), 600);
    model.collapse_to(3);
    assert_eq!(model.len(), 900);
    model.collapse_to(u32::MAX);
    assert_eq!(model.len(), 1200);
}

#[test]
fn page_column_uses_the_document_length_and_survives_source_projections() {
    let mut model = SidebarModel::default();
    model.show(Outline);
    let id = BuildId::new(3, 1);
    model.expect_build(id);
    model.expect_publication(id, 1);
    let mut data = layout("= Introduction", 1);
    if let Input::Layout { total_pages, .. } = &mut data {
        *total_pages = 3000;
    }
    let layout = model.submit(Target::Layout(id, 1), data).unwrap();
    assert!(model.finish(layout.run()).is_none());
    assert_eq!(model.chapters.total_pages, 3000);
    let next = BuildId::new(3, 2);
    model.expect_build(next);
    model.expect_publication(next, 1);
    let draft = model
        .submit(Target::Source(next), source("= Introduction"))
        .unwrap();
    assert!(model.finish(draft.run()).is_none());
    assert_eq!(model.chapters.total_pages, 3000);
    model.expect_build(BuildId::new(4, 1));
    assert_eq!(model.chapters.total_pages, 0);
}

#[test]
fn failed_refresh_rejects_earlier_same_build_outline() {
    let mut model = SidebarModel::default();
    let id = BuildId::new(1, 1);
    model.expect_build(id);
    model.expect_publication(id, 1);
    let job = model
        .submit(Target::Layout(id, 1), layout("= Earlier", 1))
        .unwrap();
    model.expect_publication(id, 2);
    model.finish(job.run());
    assert!(model.chapters.rows.is_empty());
    assert!(!model.accepts(Target::Layout(id, 1)));
}
