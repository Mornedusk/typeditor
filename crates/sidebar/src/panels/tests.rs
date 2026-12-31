use super::*;
use crate::contracts::{MAX_SEARCH_BATCH, SidebarTab::*};
use std::{collections::HashMap, fs};
use typeditor_core::contracts::{
    BuildId, FileRev, OutlineEntry, OutlineKind, PagePosition, SourceMap, SourceVersion,
};
use typst_syntax::Source;

fn files() -> SidebarModel {
    let mut m = SidebarModel::default();
    m.files_fixture(
        Path::new("book"),
        [
            "main.typ",
            "chapters/one.typ",
            "chapters/nested/two.typ",
            "ref.bib",
            "a.png",
            "out.pdf",
        ]
        .map(Into::into),
        Path::new("main.typ"),
        &["chapters/one.typ".into()],
    );
    m
}

fn titles(m: &SidebarModel) -> Vec<&str> {
    (0..m.len())
        .map(|i| m.row(i).unwrap().title.as_str())
        .collect()
}

#[test]
fn nested_entry_expands_only_ancestors_and_collapse_survives_refresh() {
    let mut m = SidebarModel::default();
    let refresh = |m: &mut SidebarModel| {
        m.files_fixture(
            Path::new("book"),
            [
                "src/sub/main.typ",
                "src/sub/x.typ",
                "src/other/y.typ",
                "art/a.png",
                "top.typ",
            ]
            .map(Into::into),
            Path::new("src/sub/main.typ"),
            &[],
        )
    };
    refresh(&mut m);
    assert_eq!(
        titles(&m),
        ["art", "src", "other", "sub", "main.typ", "x.typ", "top.typ"]
    );
    let main = m.row(4).unwrap().id;
    let last = m.row(5).unwrap().id;
    assert_eq!(
        m.active_list().guides(main).collect::<Vec<_>>(),
        [(1, true)]
    );
    assert_eq!(
        m.active_list().guides(last).collect::<Vec<_>>(),
        [(1, false)]
    );
    m.select(main);
    assert_eq!(
        m.execute(Command::Copy),
        Some(Action::Copy("src/sub/main.typ".into()))
    );
    assert_eq!(
        m.execute(Command::Reveal),
        Some(Action::Reveal(PathBuf::from("book/src/sub/main.typ")))
    );
    m.search("main".into());
    m.execute(Command::CollapseAll);
    refresh(&mut m);
    assert_eq!(titles(&m), ["art", "src", "top.typ"]);
    assert!(m.state(Files).expanded.is_empty());
    let src = m.row(1).unwrap().id;
    assert_eq!(m.active_list().get(src).unwrap().child_count, 2);
    m.toggle_row(src);
    refresh(&mut m);
    assert_eq!(titles(&m), ["art", "src", "other", "sub", "top.typ"]);
}

#[test]
fn ancestors_filter_and_independent_state() {
    let mut m = files();
    let first = m.row(0).unwrap().id;
    assert_eq!(
        titles(&m),
        ["chapters", "a.png", "main.typ", "out.pdf", "ref.bib"]
    );
    assert!(!titles(&m).contains(&"two.typ"));
    m.record_scroll(1, 3.5);
    let anchor = m.state(Files).first_visible;
    m.search("NESTED\\two".into());
    assert_eq!(titles(&m), ["chapters", "nested", "two.typ"]);
    assert!(!m.state(Files).expanded.contains(&first));
    let selected = m.state(Files).selected;
    m.record_scroll(1, 5.);
    m.show(Symbols);
    m.search("integral".into());
    m.record_scroll(0, 9.);
    m.show(Files);
    assert_eq!(m.state(Files).selected, selected);
    assert_eq!(m.state(Files).offset_px, 5.);
    assert_eq!(m.state(Symbols).offset_px, 9.);
    assert_eq!(m.state(Symbols).query, "integral");
    assert_eq!(m.execute(Command::Escape), None);
    assert_eq!(m.state(Files).first_visible, anchor);
    assert_eq!(m.state(Files).offset_px, 3.5);
    assert!(!titles(&m).contains(&"two.typ"));
    assert_eq!(m.execute(Command::Escape), Some(Action::FocusEditor));
}

#[test]
fn tree_keys_and_dependency_pin_keep_open_separate_from_main() {
    let mut m = files();
    let folder = m.row(0).unwrap().id;
    m.select(folder);
    m.execute(Command::Left);
    let collapsed = m.len();
    m.execute(Command::Right);
    assert!(m.len() > collapsed);
    m.execute(Command::Right);
    assert_ne!(m.state(Files).selected, Some(folder));
    m.search("one.typ".into());
    assert!(matches!(
        m.row(1).unwrap().kind,
        RowKind::File {
            dependency: true,
            ..
        }
    ));
    let path = PathBuf::from("book/chapters/one.typ");
    assert_eq!(
        m.execute(Command::Enter),
        Some(Action::Intent(AppIntent::OpenFile(path.clone())))
    );
    assert_eq!(m.main(), Some(Path::new("book/main.typ")));
    assert_eq!(
        m.execute(Command::SetMain),
        Some(Action::Intent(AppIntent::SetMainEntry(path.clone())))
    );
    assert_eq!(m.main(), Some(path.as_path()));
    m.set_main(Some("book/missing.typ".into()));
    assert!(m.missing_main());
}

#[test]
fn search_caps_batches_and_preserves_identity_on_refresh() {
    let mut m = SidebarModel::default();
    let paths = || (0..10_000).map(|i| PathBuf::from(format!("chapter/{i:05}.typ")));
    m.files_fixture(
        Path::new("root"),
        paths(),
        Path::new("chapter/00000.typ"),
        &[],
    );
    assert_eq!(m.len(), 10001);
    assert_eq!(m.rows(9810..9829).count(), 19);
    assert_eq!(m.rows(9999..usize::MAX).count(), 2);
    assert_eq!(m.rows(12000..12020).count(), 0);
    let selected = m.row(1428).unwrap().id;
    m.select(selected);
    m.files_fixture(
        Path::new("root"),
        paths().rev(),
        Path::new("chapter/00000.typ"),
        &[],
    );
    assert_eq!(m.state(Files).selected, Some(selected));
    m.search(".typ".into());
    assert_eq!(m.len(), MAX_SEARCH_BATCH);
    while m.has_more() {
        assert!(m.load_more() <= MAX_SEARCH_BATCH);
    }
    assert_eq!(m.len(), 10001);
    assert!(m.row(m.len()).is_none());
    m.search("no-hits".into());
    assert!(m.is_empty());
    assert_eq!(m.execute(Command::Enter), None);
    m.search(String::new());
    assert_eq!(m.state(Files).selected, Some(selected));
}

#[test]
fn split_overlay_restores_width_and_collapses_only_after_jump() {
    let mut m = files();
    m.fit(720.);
    m.resize(800.);
    assert_eq!(m.placement().occupied_width(), 720.);
    m.resize(50.);
    assert_eq!(m.placement().occupied_width(), 184.);
    m.fit(183.);
    assert!(!m.placement().visible);
    m.rail(Files);
    assert_eq!(m.placement().occupied_width(), 0.);
    m.execute(Command::Down);
    m.execute(Command::Enter);
    assert!(m.placement().visible);
    m.search("main.typ".into());
    m.execute(Command::Enter);
    assert!(!m.placement().visible);
    m.fit(300.);
    assert_eq!(m.placement().occupied_width(), 184.);
    m.rail(Files);
    assert!(!m.placement().visible);
    m.rail(Outline);
    assert!(m.placement().visible);
}

#[test]
fn source_structure_and_folded_highlight_are_independent_from_focus() {
    let source = Source::detached(
        "= Chapter\n== 高斯积分\n$ integral $ <gauss>\n#figure[graph]\n=== Result",
    );
    let mut m = SidebarModel::default();
    let build = BuildId::new(1, 1);
    m.show(Outline);
    assert!(m.source_fixture(build, &source, Path::new("book.typ")));
    assert_eq!(titles(&m), ["Chapter", "高斯积分", "Result"]);
    for kind in [
        OutlineKind::Equation,
        OutlineKind::Label,
        OutlineKind::Figure,
    ] {
        m.toggle_outline_kind(kind);
    }
    assert_eq!(m.len(), 6);
    for kind in [
        OutlineKind::Heading,
        OutlineKind::Equation,
        OutlineKind::Label,
        OutlineKind::Figure,
    ] {
        assert!(
            (0..m.len())
                .any(|i| matches!(m.row(i).unwrap().kind,RowKind::Outline{kind:k,..} if k==kind))
        );
    }
    m.follow_source(source.id(), source.text().len());
    assert_eq!(m.highlighted(), Some(m.row(5).unwrap().id));
    m.collapse_to(2);
    assert_eq!(m.len(), 2);
    assert_eq!(m.highlighted(), Some(m.row(1).unwrap().id));
    m.collapse_to(1);
    assert_eq!(m.len(), 1);
    m.search("gauss".into());
    assert_eq!(titles(&m), ["Chapter", "高斯积分", "gauss"]);
    assert!(
        matches!(m.execute(Command::Enter),Some(Action::Intent(AppIntent::JumpToSource(loc))) if loc.line==2 && loc.byte_offset==source.text().find("<gauss>").unwrap())
    );
    m.search(String::new());
    assert_eq!(m.len(), 1);
    m.collapse_to(3);
    assert_eq!(m.len(), 6);
}

#[test]
fn source_categories_preserve_folds_query_and_utf8_targets() {
    use OutlineKind::*;
    let src = Source::detached(
        "= 章\n== Details\n#figure(table([β]), caption: [Data]) <data>\n#table([δ])\n#figure[Chart]\n$ x $\n= End",
    );
    let mut m = SidebarModel::default();
    m.show(Outline);
    assert!(m.source_fixture(BuildId::new(3, 1), &src, Path::new("book.typ")));
    assert!(m.categories.contains(Heading));
    for kind in [Figure, Table, Equation, Label] {
        assert!(!m.categories.contains(kind));
    }
    assert_eq!(titles(&m), ["章", "Details", "End"]);
    assert!(!m.row(1).unwrap().has_children);
    let chapter = m.row(0).unwrap().id;
    m.toggle_row(chapter);
    m.toggle_outline_kind(Table);
    assert_eq!(titles(&m), ["章", "End"]);
    m.toggle_outline_kind(Heading);
    assert_eq!(titles(&m), ["Data", "δ"]);
    assert!(m.rows(0..m.len()).all(|r| r.depth == 0 && !r.has_children));
    m.search("Data".into());
    assert_eq!(m.len(), 1);
    let table = m.row(0).unwrap().id;
    m.record_scroll(0, 6.5);
    m.show(Files);
    m.search("unrelated".into());
    m.show(Outline);
    assert!(m.categories.contains(Table));
    assert!(!m.categories.contains(Heading));
    assert_eq!(m.state(Outline).query, "Data");
    assert!(
        matches!(m.execute(Command::Enter),Some(Action::Intent(AppIntent::JumpToSource(loc)))
        if loc.byte_offset == src.text().find("figure(").unwrap() && loc.line == 2)
    );
    m.toggle_outline_kind(Table);
    assert!(m.is_empty());
    assert_eq!(m.execute(Command::Enter), None);
    m.toggle_outline_kind(Label);
    assert_eq!(titles(&m), ["data"]);
    m.toggle_outline_kind(Table);
    assert_eq!(m.state(Outline).selected, Some(table));
    assert_eq!(m.state(Outline).first_visible, Some(table));
    assert_eq!(m.state(Outline).offset_px, 6.5);
    m.toggle_outline_kind(Heading);
    assert_eq!(m.len(), 4);
    m.search(String::new());
    assert_eq!(titles(&m), ["章", "End"]);
    m.toggle_row(chapter);
    assert_eq!(m.len(), 6);
    assert_eq!(m.state(Files).query, "unrelated");
}

#[test]
fn literal_table_wrappers_are_single_rows_and_keep_nested_content() {
    use OutlineKind::*;
    let src = Source::detached(
        "#table([A])\n#figure(table([$ x $])) <t>\n#figure[#table([C])]\n#figure([a], kind: table)\n#figure(table([x]), kind: image)\n#figure[table()]",
    );
    let entries = source_outline(&src);
    assert_eq!(
        entries.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [Table, Table, Equation, Label, Table, Table, Figure, Figure]
    );
    assert_eq!(entries[0].byte_offset, 1);
    assert_eq!(entries[1].byte_offset, src.text().find("figure").unwrap());
}

#[test]
fn compiled_filters_keep_repeated_table_instances_and_page_badges() {
    use OutlineKind::*;
    let src = Source::detached("= Data\n#figure(table([A]))\n#figure[img]");
    let mut entries = source_outline(&src);
    let mut second = entries[1].clone();
    second.id = 42;
    second.page = Some(1428);
    entries[1].page = Some(2);
    entries.push(second);
    let sources = SourceMap::from([(
        src.id(),
        SourceVersion {
            path: "included.typ".into(),
            rev: FileRev(2),
        },
    )]);
    let mut m = SidebarModel::default();
    m.show(Outline);
    let build = BuildId::new(6, 2);
    assert!(m.outline_fixture(build, &entries, &sources, &HashMap::new()));
    assert_eq!(titles(&m), ["Data"]);
    m.toggle_outline_kind(Table);
    m.toggle_outline_kind(Heading);
    assert_eq!(m.len(), 2);
    m.select(RowId(42));
    m.record_scroll(1, 8.);
    m.toggle_outline_kind(Figure);
    assert_eq!(m.len(), 3);
    assert_eq!(m.state(Outline).first_visible, Some(RowId(42)));
    assert!(
        matches!(m.execute(Command::Preview), Some(Action::Intent(AppIntent::JumpToPage(p))) if p.page_1based==1428)
    );
    assert!(
        matches!(m.execute(Command::Enter), Some(Action::Intent(AppIntent::JumpToOutline {source: loc, position}))
        if loc.path == Path::new("included.typ") && loc.byte_offset == entries[1].byte_offset
            && position == PagePosition { page_1based: 1428, x_pt: 0., y_pt: 0. })
    );
    m.expect_build(BuildId::new(8, 1));
    assert!(m.categories.contains(Table) && !m.categories.contains(Heading));
    assert!(m.is_empty());
}

#[test]
fn repeated_layout_instances_page_and_source_targets_and_stale_gate() {
    let source = Source::detached("= Heading");
    let mut entries = source_outline(&source);
    entries[0].page = Some(1);
    entries.push(entries[0].clone());
    entries[1].id = 42;
    let pos = PagePosition {
        page_1based: 1428,
        x_pt: 4.,
        y_pt: 70.,
    };
    let sources = SourceMap::from([(
        source.id(),
        SourceVersion {
            path: "h.typ".into(),
            rev: FileRev(1),
        },
    )]);
    let positions = HashMap::from([(42, pos)]);
    let build = BuildId::new(2, 3);
    let mut m = SidebarModel::default();
    m.show(Outline);
    m.expect_build(build);
    assert!(m.outline_fixture(build, &entries, &sources, &positions));
    assert!(!m.source_fixture(build, &source, Path::new("h.typ")));
    m.follow_page(pos);
    m.follow_source(source.id(), 0);
    assert_eq!(m.highlighted(), Some(RowId(42)));
    m.execute(Command::Down);
    assert_ne!(m.state(Outline).selected, m.highlighted());
    m.execute(Command::Down);
    assert!(matches!(
        m.execute(Command::Enter),
        Some(Action::Intent(AppIntent::JumpToOutline { position, .. })) if position == pos
    ));
    assert!(m.placement().visible);
    m.set_pinned(false);
    assert_eq!(
        m.execute(Command::Preview),
        Some(Action::Intent(AppIntent::JumpToPage(pos)))
    );
    assert!(!m.placement().visible);
    m.expect_build(BuildId::new(2, 4));
    assert!(!m.outline_fixture(build, &entries, &sources, &positions));
    assert_eq!(m.execute(Command::Preview), None);
    assert_eq!(m.execute(Command::Enter), None);
    m.expect_build(BuildId::new(3, 1));
    assert!(m.is_empty());
}

#[test]
fn symbols_are_lazy_and_survive_an_empty_projection() {
    let mut model = SidebarModel::default();
    model.show(Outline);
    assert!(model.state(Symbols).query.is_empty());
    assert!(LazyLock::get(&model.lists[Symbols as usize]).is_none());
    model.rail(Symbols);
    assert!(LazyLock::get(&model.lists[Symbols as usize]).is_some());
    let total = model.len();
    assert!(total > 500);
    model.search("no-such-symbol-name".into());
    assert!(model.is_empty());
    model.show(Files);
    model.show(Symbols);
    assert!(model.is_empty());
    model.search(String::new());
    assert_eq!(model.len(), total);
}

#[test]
fn symbols_from_typst_include_variants_and_modes() {
    let mut m = SidebarModel::default();
    m.show(Symbols);
    assert!(m.len() > 500);
    for (glyph, name) in [
        ("∫", "integral"),
        ("⇒", "arrow.r.double"),
        ("∞", "infinity"),
    ] {
        m.search(glyph.into());
        let i = titles(&m).iter().position(|s| *s == name).unwrap();
        m.select(m.row(i).unwrap().id);
        assert_eq!(
            m.execute(Command::Copy),
            Some(Action::Copy(glyph.to_owned()))
        );
        m.set_target(None);
        assert_eq!(
            m.execute(Command::Enter),
            Some(Action::Copy(glyph.to_owned()))
        );
        m.search(name.into());
        assert!(titles(&m).contains(&name));
    }
    m.search("integral".into());
    m.select(m.row(0).unwrap().id);
    for (mode, value) in [
        (InsertionMode::Markup, "$integral$"),
        (InsertionMode::Code, "sym.integral"),
        (InsertionMode::Math, "integral"),
    ] {
        m.set_target(Some(mode));
        assert_eq!(
            m.execute(Command::Enter),
            Some(Action::Intent(AppIntent::InsertText(value.into())))
        );
    }
}

#[test]
fn preview_index_skips_metadata_and_rejects_partial_documents() -> serde_json::Result<()> {
    let mut catalog = PackageCatalog::default();
    catalog.merge_index(
        br#"[
        {"name":"cetz","version":"0.3.2","description":"Drawing",
         "authors":["A"],"keywords":["draw"],"categories":["visualization"],
         "template":{"path":"template","entrypoint":"main.typ"}},
        {"name":"missing-version"},
        {"name":"bad","version":"invalid"},
        {"name":"f\u006fo","version":"1.0.0","license":"MIT"}
    ]"#,
    )?;
    assert!(
        catalog
            .merge_index(br#"[{"name":"partial","version":"1.0.0"},"#)
            .is_err()
    );
    let mut model = SidebarModel::default();
    model.show(Packages);
    model.set_packages(catalog);
    model.show_registry(true);
    assert_eq!(titles(&model), ["@preview/cetz", "@preview/foo"]);
    Ok(())
}

#[test]
fn cached_and_registry_versions_have_distinct_download_status_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preview/cetz/0.5.3");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("typst.toml"), "[package]").unwrap();
    fs::write(dir.path().join("preview/index.json"),r#"[{"name":"cetz","version":"0.5.3"},{"name":"cetz","version":"0.10.0"},{"name":"not valid","version":"0.1.0"}]"#).unwrap();
    let mut m = SidebarModel::default();
    m.show(Packages);
    m.set_packages(PackageCatalog::local(&PackagePaths {
        data: None,
        cache: Some(dir.path().into()),
    }));
    let local = "#import \"@preview/cetz:0.5.3\"".to_owned();
    m.execute(Command::Down);
    assert_eq!(m.execute(Command::Copy), Some(Action::Copy(local.clone())));
    assert_eq!(m.execute(Command::Enter), None);
    m.show_registry(true);
    m.search("@preview/cetz".into());
    assert_eq!(m.len(), 1);
    assert!(
        matches!(&m.row(0).unwrap().kind,RowKind::Package(p) if !p.cached() && p.version().minor==10)
    );
    m.execute(Command::CycleVersion);
    m.show_registry(true);
    m.set_target(Some(InsertionMode::Markup));
    assert_eq!(
        m.execute(Command::Enter),
        Some(Action::Intent(AppIntent::InsertImport(local)))
    );
}

#[test]
fn import_placement_ignores_comments_and_nested_scopes() {
    let statement = "#import \"@preview/cetz:0.5.3\"";
    let source = Source::detached(format!(
        "// {statement}\r\n#let f() = {{import \"@preview/cetz:0.5.3\"}}\r\n#import \"local.typ\"\r\n= Heading"
    ));
    assert_eq!(
        plan_import(&source, statement),
        Some(ImportEdit::Insert {
            byte_offset: source.text().find("= Heading").unwrap(),
            text: format!("{statement}\r\n")
        })
    );
    let source = Source::detached(format!("// intro\n{statement}: canvas"));
    assert_eq!(plan_import(&source, statement), Some(ImportEdit::Locate(9)));
}

#[test]
fn refresh_keeps_later_search_page_and_keyboard_crosses_batch_boundary() {
    let mut m = SidebarModel::default();
    let refresh = |m: &mut SidebarModel| {
        m.files_fixture(
            Path::new("root"),
            (0..240).map(|i| PathBuf::from(format!("chapter-{i}.typ"))),
            Path::new("chapter-0.typ"),
            &[],
        )
    };
    refresh(&mut m);
    m.search("chapter".into());
    m.select(m.row(MAX_SEARCH_BATCH - 1).unwrap().id);
    m.execute(Command::Down);
    assert_eq!(m.len(), 2 * MAX_SEARCH_BATCH);
    let selected = m.row(MAX_SEARCH_BATCH).unwrap().id;
    assert_eq!(m.state(Files).selected, Some(selected));
    m.record_scroll(MAX_SEARCH_BATCH, 7.5);
    refresh(&mut m);
    assert_eq!(m.state(Files).selected, Some(selected));
    assert_eq!(m.state(Files).first_visible, Some(selected));
    assert_eq!(m.state(Files).offset_px, 7.5);
    m.search("chapter-1".into());
    assert_eq!(m.len(), MAX_SEARCH_BATCH);
}

#[test]
fn pending_layout_keeps_old_badge_without_jumping_to_a_stale_page() {
    let src = Source::detached("#heading[Title]\n#math.equation(block: true)[$x$]");
    let mut m = SidebarModel::default();
    m.show(Outline);
    let mut entries = source_outline(&src);
    assert_eq!(entries[0].kind, OutlineKind::Heading);
    assert_eq!(entries[1].kind, OutlineKind::Equation);
    entries[0].page = Some(11);
    m.outline_fixture(
        BuildId::new(1, 1),
        &entries,
        &SourceMap::new(),
        &HashMap::new(),
    );
    let next = BuildId::new(1, 2);
    m.expect_build(next);
    assert!(m.source_fixture(next, &src, Path::new("draft.typ")));
    m.execute(Command::Down);
    assert!(matches!(
        m.row(0).unwrap().kind,
        RowKind::Outline {
            position: Some(PagePosition {
                page_1based: 11,
                ..
            }),
            ..
        }
    ));
    assert_eq!(m.execute(Command::Preview), None);
    assert!(matches!(
        m.execute(Command::Enter),
        Some(Action::Intent(AppIntent::JumpToSource(_)))
    ));
}

impl SidebarModel {
    /// Source provided by the VFS already contains Typst's incremental tree.
    fn source_fixture(&mut self, build: BuildId, source: &Source, path: &Path) -> bool {
        if self
            .chapters
            .build
            .is_some_and(|id| id != build || !self.chapters.stale)
        {
            return false;
        }
        let chapters = Chapters::from_source(build, source, path, &self.chapters.pages);
        self.install_outline(chapters);
        true
    }

    /// Pass an empty positions map when only physical page numbers are known.
    /// Keys are layout instance IDs. Source navigation uses the UTF-8 offset.
    fn outline_fixture(
        &mut self,
        build: BuildId,
        entries: &[OutlineEntry],
        sources: &SourceMap,
        positions: &HashMap<u64, PagePosition>,
    ) -> bool {
        if self.chapters.build.is_some_and(|id| id != build) {
            return false;
        }
        let chapters = Chapters::prepare(build, entries, sources, positions, None);
        self.install_outline(chapters);
        true
    }

    fn install_outline(&mut self, mut chapters: Chapters) {
        let nodes = self.categories.nodes(&chapters.rows);
        chapters.applied = self.categories;
        self.list_mut(SidebarTab::Outline).replace(nodes);
        self.swap_chapters(&mut chapters);
        self.retire(chapters);
    }

    fn missing_main(&self) -> bool {
        self.main
            .as_ref()
            .is_some_and(|path| !self.list(SidebarTab::Files).contains(index::id(path)))
    }

    /// Supply relative paths, or absolute paths under root. Intents carry
    /// absolute paths when root is absolute.
    fn files_fixture(
        &mut self,
        root: &Path,
        files: impl IntoIterator<Item = PathBuf>,
        main: &Path,
        dependencies: &[PathBuf],
    ) {
        self.file_root(root);
        self.set_main(Some(root.join(main)));
        self.list_mut(SidebarTab::Files)
            .replace(index::project_nodes(
                root,
                files,
                dependencies,
                &Default::default(),
            ));
    }
}
