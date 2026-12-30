use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::tempdir;
use typeditor_core::{
    FileSearchResult, ReplaceSpec, SearchDismissals, SearchError, SearchEvent, SearchQuery,
    replace_in_files, search_workspace, sort_results,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn query() -> SearchQuery {
    SearchQuery {
        pattern: "foo".into(),
        ..Default::default()
    }
}

fn search(
    root: &Path,
    query: &SearchQuery,
    overlays: Option<HashMap<PathBuf, String>>,
    expect_truncated: bool,
) -> Vec<FileSearchResult> {
    let mut files = Vec::new();
    let events = search_workspace(root.into(), query.clone(), overlays, Arc::default());
    for event in &events {
        match event {
            SearchEvent::File(file) => files.push(file),
            SearchEvent::Completed {
                total_files,
                total_matches,
                truncated,
                ..
            } => {
                assert_eq!(total_files, files.len());
                assert_eq!(
                    total_matches,
                    files.iter().map(|file| file.matches.len()).sum::<usize>()
                );
                assert_eq!(truncated, expect_truncated);
                assert!(events.recv().is_err());
                sort_results(&mut files);
                return files;
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    panic!("missing terminal event")
}

#[test]
fn ignores_filters_binary_and_open_buffers() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    for sub in ["src/sub", "src/target", "build", "chapters"] {
        fs::create_dir_all(root.join(sub))?;
    }
    for file in [
        "src/sub/a.typ",
        "src/target/b.typ",
        "build/b.typ",
        "chapters/c.txt",
        "x.typ",
        "skip.typ",
        "hidden.typ",
        "open.typ",
        "unrelated.pdf",
    ] {
        fs::write(root.join(file), "foo")?;
    }
    fs::write(
        root.join("binary.typ"),
        format!("foo\n{}\0", "a".repeat(100_000)),
    )?;
    fs::write(root.join(".gitignore"), "skip.typ\nignored/\n")?;
    fs::write(root.join(".ignore"), "hidden.typ\n")?;
    let overlays = HashMap::from([
        (root.join("open.typ"), "unsaved".into()),
        (root.join("x.typ"), "foo foo".into()),
        (PathBuf::from("new.typ"), "foo".into()),
        (PathBuf::from("ignored/new.typ"), "foo".into()),
    ]);
    let mut q = query();
    q.files_to_include = "chapters/**, *.{typ,md}".into();
    q.files_to_exclude = "target, *.pdf, build/**".into();
    let paths = |q: &SearchQuery| {
        search(root, q, Some(overlays.clone()), false)
            .into_iter()
            .map(|f| f.rel_path)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        paths(&q),
        ["chapters/c.txt", "new.typ", "src/sub/a.typ", "x.typ"]
    );
    q.use_ignore_files = false;
    assert_eq!(
        paths(&q),
        [
            "chapters/c.txt",
            "hidden.typ",
            "ignored/new.typ",
            "new.typ",
            "skip.typ",
            "src/sub/a.typ",
            "x.typ"
        ]
    );
    q.only_open_files = true;
    assert_eq!(paths(&q), ["ignored/new.typ", "new.typ", "x.typ"]);
    q.only_open_files = false;
    q.files_to_include = "src".into();
    assert_eq!(paths(&q), ["src/sub/a.typ"]);
    Ok(())
}

#[test]
fn ancestor_filters_apply_to_disk_and_new_or_edited_buffers() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    for sub in ["bin1", "src/bin2/sub", "src/ignored", "src/generated"] {
        fs::create_dir_all(root.join(sub))?;
    }
    fs::write(root.join(".gitignore"), "src/ignored/\n")?;
    fs::write(root.join("src/.ignore"), "generated/\n")?;
    for path in [
        "bin1/x.typ",
        "src/bin2/sub/disk.typ",
        "src/open.typ",
        "disk.typ",
    ] {
        fs::write(root.join(path), "foo disk")?;
    }
    let overlays = HashMap::from([
        (root.join("bin1/x.typ"), "foo edited".into()),
        (root.join("bin1/new.typ"), "foo new".into()),
        (root.join("src/bin2/sub/new.typ"), "foo nested".into()),
        (root.join("src/bin3/only/new.typ"), "foo virtual".into()),
        (root.join("src/ignored/x.typ"), "foo ignored".into()),
        (root.join("src/generated/x.typ"), "foo generated".into()),
        (root.join("src/open.txt"), "foo text".into()),
        (root.join("src/open.typ"), "foo edited foo".into()),
        (root.join("src/new.typ"), "foo new".into()),
    ]);
    for use_ignore_files in [false, true] {
        let mut q = SearchQuery {
            files_to_include: "*.typ".into(),
            files_to_exclude: "bin*".into(),
            use_ignore_files,
            ..query()
        };
        let disk = search(root, &q, None, false);
        assert_eq!(
            disk.iter().map(|f| f.rel_path.as_str()).collect::<Vec<_>>(),
            ["disk.typ", "src/open.typ"]
        );
        for only_open_files in [true, false] {
            q.only_open_files = only_open_files;
            let files = search(root, &q, Some(overlays.clone()), false);
            let mut expected = Vec::new();
            if !only_open_files {
                expected.push("disk.typ");
            }
            if !use_ignore_files {
                expected.extend(["src/generated/x.typ", "src/ignored/x.typ"]);
            }
            expected.extend(["src/new.typ", "src/open.typ"]);
            assert_eq!(
                files
                    .iter()
                    .map(|f| f.rel_path.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
            for file in files {
                let source = overlays.get(&file.path).map_or("foo disk", String::as_str);
                assert_eq!(file.matches, typeditor_core::search_in_text(source, &q)?);
                assert_eq!(
                    &file.content_digest,
                    blake3::hash(source.as_bytes()).as_bytes()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn late_nul_cannot_consume_the_last_slot() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    fs::write(
        root.join("binary.typ"),
        format!("foo foo\n{}\0", "a".repeat(100_000)),
    )?;
    let mut q = query();
    q.max_results = 1;
    assert!(search(root, &q, None, false).is_empty());
    Ok(())
}

#[test]
fn invalid_queries_are_terminal_and_budget_is_global() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    for i in 0..20 {
        fs::write(root.join(format!("{i}.typ")), "foo foo")?;
    }
    let mut q = query();
    for (limit, truncated) in [(0, true), (7, true), (39, true), (40, false)] {
        q.max_results = limit;
        let files = search(root, &q, None, truncated);
        assert_eq!(
            files.iter().map(|file| file.matches.len()).sum::<usize>(),
            limit
        );
    }
    q.use_regex = true;
    q.pattern = "(".into();
    let events: Vec<_> = search_workspace(root.into(), q, None, Arc::default())
        .into_iter()
        .collect();
    assert!(matches!(&events[..], [SearchEvent::InvalidPattern(_)]));
    Ok(())
}

#[test]
fn replace_reviewed_ranges_and_keep_unsaved_edits_off_disk() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    for name in ["a.typ", "b.typ", "skip.typ", "open.typ"] {
        fs::write(root.join(name), "Foo FOO foo")?;
    }
    let overlays = HashMap::from([(root.join("open.typ"), "前言 foo".into())]);
    let q = query();
    let files = search(root, &q, Some(overlays.clone()), false);
    let mut dismissed = SearchDismissals::default();
    dismissed.files.insert(root.join("skip.typ"));
    dismissed
        .matches
        .entry(root.join("a.typ"))
        .or_default()
        .insert(4..7);
    let spec = ReplaceSpec {
        replacement: "bar".into(),
        preserve_case: true,
    };
    let result = replace_in_files(root, &files, &q, &spec, Some(&overlays), &dismissed)?;
    assert_eq!(result.files_modified, 3);
    assert_eq!(result.replacements_made, 6);
    assert_eq!(
        result.updated_overlays,
        [(root.join("open.typ"), "前言 bar".into())]
    );
    assert_eq!(fs::read_to_string(root.join("a.typ"))?, "Bar FOO bar");
    assert_eq!(fs::read_to_string(root.join("b.typ"))?, "Bar BAR bar");
    for name in ["skip.typ", "open.typ"] {
        assert_eq!(fs::read_to_string(root.join(name))?, "Foo FOO foo");
    }
    assert_eq!(fs::read_dir(root)?.count(), 4);
    Ok(())
}

#[test]
fn stale_identical_previews_cannot_overwrite_disk_or_open_buffers() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    let path = root.join("entry.typ");
    for (prefix, pattern) in [("a".repeat(600), ".+"), ("Header\n".into(), r"Header\n.+")] {
        let mut q = query();
        q.pattern = pattern.into();
        q.use_regex = true;
        let original = format!("{prefix}old");
        let changed = format!("{prefix}NEW");
        for open in [false, true] {
            fs::write(&path, if open { "disk" } else { &original })?;
            let overlays =
                |content: &str| open.then(|| HashMap::from([(path.clone(), content.to_owned())]));
            let files = search(root, &q, overlays(&original), false);
            assert_eq!(files.len(), 1);
            assert_eq!(
                files[0].matches,
                typeditor_core::search_in_text(&changed, &q)?
            );
            assert_eq!(
                &files[0].content_digest,
                blake3::hash(original.as_bytes()).as_bytes()
            );
            if !open {
                fs::write(&path, &changed)?;
            }
            let current = overlays(&changed);
            let result = replace_in_files(
                root,
                &files,
                &q,
                &ReplaceSpec::default(),
                current.as_ref(),
                &SearchDismissals::default(),
            );
            assert!(matches!(result, Err(SearchError::Stale(p)) if p == path));
            if let Some(current) = current {
                assert_eq!(current[&path], changed);
                assert_eq!(fs::read_to_string(&path)?, "disk");
            } else {
                assert_eq!(fs::read_to_string(&path)?, changed);
            }
        }
    }
    Ok(())
}

#[test]
fn truncated_scan_hashes_even_the_unmatched_tail() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    let path = root.join("entry.typ");
    let mut q = query();
    q.max_results = 1;
    let original = format!("foo foo\n{}", "x".repeat(200_000));
    fs::write(&path, &original)?;
    let files = search(root, &q, None, true);
    assert_eq!(files[0].matches.len(), 1);
    assert_eq!(
        &files[0].content_digest,
        blake3::hash(original.as_bytes()).as_bytes()
    );
    let changed = format!("{original}NEW");
    fs::write(&path, &changed)?;
    let result = replace_in_files(
        root,
        &files,
        &q,
        &ReplaceSpec::default(),
        None,
        &SearchDismissals::default(),
    );
    assert!(matches!(result, Err(SearchError::Stale(p)) if p == path));
    assert_eq!(fs::read_to_string(&path)?, changed);
    Ok(())
}

#[test]
fn stale_batch_fails_before_first_rename() -> TestResult {
    let dir = tempdir()?;
    let root = dir.path();
    for name in ["a.typ", "b.typ"] {
        fs::write(root.join(name), "foo")?;
    }
    let q = query();
    let files = search(root, &q, None, false);
    fs::write(root.join("b.typ"), "new foo")?;
    let spec = ReplaceSpec {
        replacement: "bar".into(),
        preserve_case: false,
    };
    assert!(matches!(
        replace_in_files(root, &files, &q, &spec, None, &SearchDismissals::default()),
        Err(SearchError::Stale(_))
    ));
    assert_eq!(fs::read_to_string(root.join("a.typ"))?, "foo");
    assert_eq!(fs::read_dir(root)?.count(), 2);
    Ok(())
}

#[cfg(unix)]
#[test]
fn no_symlink_cycles_or_writes_through_links() -> TestResult {
    use std::os::unix::fs::symlink;
    let dir = tempdir()?;
    let root = dir.path();
    let file = root.join("a.typ");
    fs::write(&file, "foo")?;
    symlink(root, root.join("loop"))?;
    symlink(&file, root.join("link.typ"))?;
    let q = query();
    let mut files = search(root, &q, None, false);
    assert_eq!(files.len(), 1);
    files[0].path = root.join("link.typ");
    assert!(matches!(
        replace_in_files(
            root,
            &files,
            &q,
            &ReplaceSpec::default(),
            None,
            &SearchDismissals::default()
        ),
        Err(SearchError::InvalidPath(_))
    ));
    assert_eq!(fs::read_to_string(file)?, "foo");
    Ok(())
}
