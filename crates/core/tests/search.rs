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
