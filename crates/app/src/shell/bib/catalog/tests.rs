use super::*;
use crate::shell::tests::Temp;
use std::{fs, prelude::v1::test};

#[test]
fn disk_catalog_deduplicates_keys_and_counts_only_typst_citations() {
    let temp = Temp::new();
    fs::create_dir_all(temp.0.join("nested")).unwrap();
    fs::create_dir_all(temp.0.join(".typeditor")).unwrap();
    fs::create_dir_all(temp.0.join("build")).unwrap();
    fs::write(
        temp.0.join("a.BIB"),
        "@article{alpha, title={Canonical}}\n@misc{archive/item, title={Archive}}",
    )
    .unwrap();
    fs::write(
        temp.0.join("nested/duplicate.bib"),
        "@book{alpha, title={Duplicate}}",
    )
    .unwrap();
    fs::write(
        temp.0.join(".typeditor/cache.bib"),
        "@misc{ignored, title={Ignored}}",
    )
    .unwrap();
    fs::write(temp.0.join("build/copy.typ"), "@alpha").unwrap();
    fs::write(temp.0.join("main.typ"), "Text").unwrap();
    let chapter = temp.0.join("nested/chapter.TYP");
    fs::write(
        &chapter,
        concat!(
            "@alpha @alpha[supplement @alpha] @unknown\n",
            "#cite(<alpha>)\n",
            "#strong(cite(label(\"archive/item\")))\n",
            "#let x = [#cite(<alpha>)]\n",
            "// @alpha #cite(<alpha>)\n",
            "/* @alpha #cite(label(\"archive/item\")) */\n",
            "`@alpha #cite(<alpha>)`\n",
            "#let s = \"@alpha #cite(<alpha>)\"\n",
            "Text <alpha> #label(\"archive/item\") #other(<alpha>)\n",
            "\\@alpha",
        ),
    )
    .unwrap();

    #[cfg(unix)]
    let _outside = {
        use std::os::unix::fs::symlink;
        let outside = Temp::new();
        fs::write(outside.0.join("private.typ"), "@alpha").unwrap();
        symlink(&chapter, temp.0.join("alias.typ")).unwrap();
        symlink(&outside.0, temp.0.join("escape")).unwrap();
        symlink(&temp.0, temp.0.join("nested/cycle")).unwrap();
        outside
    };
    let vfs = Vfs::with_system_fonts(ProjectConfig::new(&temp.0, "main.typ"), false).unwrap();
    let cancel = AtomicBool::new(false);
    let mut index = Index::default();
    let first = index
        .refresh(&vfs, true, vec![], Publication::default(), &cancel)
        .unwrap();
    assert_eq!(
        first.counts.as_ref(),
        &HashMap::from([("alpha".into(), 5), ("archive/item".into(), 1)])
    );
    assert_eq!(first.entries.len(), 2);
    assert_eq!(first.entries[0].title, "Canonical");
    assert_eq!(first.entries[0].cited_count, 5);
    let unchanged = index
        .refresh(&vfs, false, vec![], first.clone(), &cancel)
        .unwrap();
    assert!(Arc::ptr_eq(&unchanged.entries, &first.entries));

    let state = vfs.subscribe_file_state();
    let _watch = vfs.watch().unwrap();
    fs::write(&chapter, "@alpha").unwrap();
    state.recv_timeout(Duration::from_secs(5)).unwrap();
    let edited = index
        .refresh(&vfs, true, vec![], unchanged, &cancel)
        .unwrap();
    assert_eq!(
        edited.counts.as_ref(),
        &HashMap::from([("alpha".into(), 1)])
    );

    fs::remove_file(chapter).unwrap();
    fs::remove_file(temp.0.join("a.BIB")).unwrap();
    vfs.rescan();
    let removed = index.refresh(&vfs, true, vec![], edited, &cancel).unwrap();
    assert!(removed.counts.is_empty());
    assert_eq!(removed.entries.len(), 1);
    assert_eq!(removed.entries[0].title, "Duplicate");
}

#[test]
fn projects_without_bibliographies_leave_closed_typst_files_unregistered() {
    use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};

    let temp = Temp::new();
    fs::write(temp.0.join("main.typ"), "Main").unwrap();
    let chapter = temp.0.join("chapter.typ");
    fs::write(&chapter, "@alpha").unwrap();
    let vfs = Vfs::with_system_fonts(ProjectConfig::new(&temp.0, "main.typ"), false).unwrap();
    let chapter_id = RootedPath::new(
        VirtualRoot::Project,
        VirtualPath::virtualize(&temp.0, &chapter).unwrap(),
    )
    .intern();
    let cancel = AtomicBool::new(false);
    let mut index = Index::default();
    let empty = index
        .refresh(&vfs, true, vec![], Publication::default(), &cancel)
        .unwrap();
    assert!(empty.entries.is_empty());
    assert_eq!(vfs.revision(chapter_id), None);
    fs::write(
        temp.0.join("refs.bib"),
        "@article{alpha, title={Reference}}",
    )
    .unwrap();
    let catalog = index.refresh(&vfs, true, vec![], empty, &cancel).unwrap();
    assert_eq!(catalog.counts.get("alpha"), Some(&1));
    assert!(vfs.revision(chapter_id).is_some());
}
#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn workbench_catalog_feeds_new_editors_and_fences_project_changes() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window("Reference ");
    fs::write(
        temp.0.join("refs.BIB"),
        "@article{alpha, title={Local citations}}",
    )
    .unwrap();
    fs::write(temp.0.join("src/chapter.typ"), "Chapter ").unwrap();
    visual.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.settings.auto_save = false;
            s.refresh_citations(true, cx);
        })
    });
    visual.run_until_parked();
    let chapter = temp.0.join("src/chapter.typ");
    visual.update(|w, cx| shell.update(cx, |s, cx| s.navigate(chapter.clone(), None, w, cx)));
    visual.run_until_parked();
    let editor = visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.active().unwrap().path, chapter);
            let editor = s.editor().unwrap();
            editor.update(cx, |view, cx| {
                view.focus(w, cx);
                view.select_range(8..8, w, cx);
                assert!(view.insert_text(Some(8..8), "@al", w, cx));
                view.trigger_completion(w, cx);
            });
            editor
        })
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-list").is_some());
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(fs::read_to_string(&chapter).unwrap(), "Chapter ");
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.session.citations.counts().get("alpha"), Some(&1));
            editor.update(cx, |view, cx| {
                assert_eq!(view.snapshot(), "Chapter @alpha");
                view.select_range(11..11, w, cx);
                view.trigger_hover(w, cx);
            });
        })
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-quickdoc").is_some());

    let bibliography = temp.0.join("refs.BIB");
    visual.update(|w, cx| shell.update(cx, |s, cx| s.navigate(bibliography.clone(), None, w, cx)));
    visual.run_until_parked();
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let tab = s.active().unwrap();
            assert_eq!(tab.path, bibliography);
            assert_eq!(
                tab.bib.as_ref().unwrap().read(cx).counts.get("alpha"),
                Some(&1)
            );
            tab.view.update(cx, |view, cx| {
                let end = view.snapshot().len();
                assert!(view.insert_text(
                    Some(0..end),
                    "@book{newkey, title={Unsaved bibliography}}",
                    w,
                    cx
                ));
            });
        })
    });
    visual.run_until_parked();
    assert!(fs::read_to_string(&bibliography).unwrap().contains("alpha"));
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.session.citations.published.entries[0].key, "newkey");
            assert!(s.session.citations.counts().is_empty());
            s.navigate(chapter.clone(), None, w, cx);
        })
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.focus(w, cx);
            let end = view.snapshot().len();
            assert!(view.insert_text(Some(end..end), " @new", w, cx));
            view.select_range(end + 5..end + 5, w, cx);
            view.trigger_completion(w, cx);
        })
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-list").is_some());
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    app.read(|cx| {
        assert_eq!(editor.read(cx).snapshot(), "Chapter @alpha @newkey");
        assert_eq!(
            shell.read(cx).session.citations.counts().get("newkey"),
            Some(&1)
        );
    });

    let other = Temp::new();
    fs::write(other.0.join("main.typ"), "Other project").unwrap();
    fs::write(
        other.0.join("refs.bib"),
        "@book{other, title={Other bibliography}}",
    )
    .unwrap();
    let (project, doc) = Project::open(
        ProjectConfig::new(&other.0, "main.typ"),
        vec![],
        Settings::default(),
    )
    .unwrap();
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.refresh_citations(true, cx);
            s.install(project, doc, false, w, cx);
        })
    });
    visual.run_until_parked();
    app.read(|cx| {
        let catalog = &shell.read(cx).session.citations;
        assert!(catalog.counts().is_empty());
        assert_eq!(catalog.published.entries.len(), 1);
        assert_eq!(catalog.published.entries[0].key, "other");
    });
    app.quit();
}
