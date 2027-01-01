use super::files::{update_pins, write_atomic, write_slim};
use crate::shell::tests::Temp;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::Path,
};
use typeditor_core::bib::{BibSidecar, parse_bibtex};

fn keys(keys: &[&str]) -> HashSet<String> {
    keys.iter().map(|key| (*key).into()).collect()
}

#[test]
fn pins_roundtrip_independently_for_bibliographies_with_the_same_name() {
    let workspace = Temp::new();
    let root = &workspace.0;
    let left = root.join("refs").join("first").join("library.bib");
    let right = root.join("refs").join("second").join("library.bib");
    for path in [&left, &right] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    let sidecar_path = root.join(".typeditor").join("bib-meta.json");
    assert!(update_pins(root, &left, &keys(&[])).unwrap().is_empty());
    assert!(!sidecar_path.exists());
    assert_eq!(
        update_pins(root, &left, &keys(&["gamma", "alpha"])).unwrap(),
        keys(&["alpha", "gamma"])
    );
    assert_eq!(
        update_pins(root, &right, &keys(&["delta"])).unwrap(),
        keys(&["delta"])
    );
    assert_eq!(
        update_pins(root, &left, &keys(&["alpha", "beta"])).unwrap(),
        keys(&["beta", "gamma"])
    );
    assert_eq!(
        update_pins(root, &right, &keys(&[])).unwrap(),
        keys(&["delta"])
    );

    let raw = fs::read(sidecar_path).unwrap();
    let sidecar: BibSidecar = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        sidecar.0.keys().map(String::as_str).collect::<Vec<_>>(),
        ["refs/first/library.bib", "refs/second/library.bib"]
    );
    assert_eq!(
        sidecar.0["refs/first/library.bib"].pinned_keys,
        ["beta", "gamma"]
    );
}

#[test]
fn malformed_sidecar_and_invalid_paths_are_preserved() {
    let workspace = Temp::new();
    let outside = Temp::new();
    let root = &workspace.0;
    let inside = root.join("library.bib");
    let external = outside.0.join("library.bib");
    fs::write(&inside, "in").unwrap();
    fs::write(&external, "out").unwrap();
    let sidecar = root.join(".typeditor").join("bib-meta.json");
    fs::create_dir(sidecar.parent().unwrap()).unwrap();
    for malformed in ["{", r#"{"library.bib":{"pinned_keys":false}}"#] {
        fs::write(&sidecar, malformed).unwrap();
        assert_eq!(
            update_pins(root, &inside, &keys(&[])).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            update_pins(root, &inside, &keys(&["key"]))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), malformed);
    }
    for path in [&external, &Path::new("..").join("library.bib")] {
        assert_eq!(
            update_pins(root, path, &keys(&["key"])).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }
    assert_eq!(fs::read_to_string(external).unwrap(), "out");
}

#[cfg(unix)]
#[test]
fn sidecar_links_and_bibliographies_linked_outside_are_rejected() {
    use std::os::unix::fs::symlink;

    let workspace = Temp::new();
    let outside = Temp::new();
    let root = &workspace.0;
    let bibliography = root.join("library.bib");
    let external = outside.0.join("outside.bib");
    let sidecar_dir = root.join(".typeditor");
    let external_meta = outside.0.join("bib-meta.json");
    fs::write(&external, "outside").unwrap();
    fs::write(&external_meta, "{}").unwrap();
    symlink(&external, &bibliography).unwrap();
    assert!(update_pins(root, &bibliography, &keys(&["key"])).is_err());
    assert!(!sidecar_dir.exists());
    fs::remove_file(&bibliography).unwrap();
    fs::write(&bibliography, "").unwrap();

    symlink(&outside.0, &sidecar_dir).unwrap();
    assert!(update_pins(root, &bibliography, &keys(&["key"])).is_err());
    fs::remove_file(&sidecar_dir).unwrap();
    fs::create_dir(&sidecar_dir).unwrap();
    symlink(&external_meta, sidecar_dir.join("bib-meta.json")).unwrap();
    assert!(update_pins(root, &bibliography, &keys(&["key"])).is_err());
    assert_eq!(fs::read_to_string(external_meta).unwrap(), "{}");
}

#[test]
fn slim_export_publishes_cited_entries_with_optional_private_fields() {
    let workspace = Temp::new();
    let original = workspace.0.join("library.bib");
    let output = workspace.0.join("slim.bib");
    let text = "@string{venue = {A journal}}\n@article{cited, title = {Cited}, file = {local.pdf}}\n@article{unused, title = {Unused}}\n";
    fs::write(&original, text).unwrap();
    let doc = parse_bibtex(text);
    let counts = HashMap::from([("cited".into(), 1), ("unused".into(), 0)]);
    for strip in [false, true] {
        write_slim(&original, &output, text, &doc, &counts, strip).unwrap();
        let exported = fs::read_to_string(&output).unwrap();
        assert!(exported.contains("@string{venue"));
        let exported = parse_bibtex(&exported);
        assert_eq!(exported.entries.len(), 1);
        assert_eq!(exported.entries[0].key, "cited");
        assert_eq!(exported.entries[0].field("file").is_none(), strip);
        assert_eq!(fs::read_to_string(&original).unwrap(), text);
    }
}

#[test]
fn export_refuses_source_aliases_and_failed_publish_removes_temporary_files() {
    let workspace = Temp::new();
    let original = workspace.0.join("library.bib");
    let hard_link = workspace.0.join("alias.bib");
    let directory = workspace.0.join("occupied.bib");
    let text = "@article{cited, title = {Original}}\n";
    fs::write(&original, text).unwrap();
    fs::hard_link(&original, &hard_link).unwrap();
    fs::create_dir(&directory).unwrap();
    for target in [&original, &hard_link] {
        let result = write_slim(
            &original,
            target,
            text,
            &parse_bibtex(text),
            &HashMap::new(),
            true,
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(target).unwrap(), text);
    }
    assert!(write_atomic(&directory, b"replacement", || Ok(())).is_err());
    assert!(directory.is_dir());
    let rejected = workspace.0.join("rejected.bib");
    assert!(
        write_atomic(&rejected, b"replacement", || Err(std::io::Error::other(
            "invalidated"
        )))
        .is_err()
    );
    assert!(!rejected.exists());
    assert_eq!(fs::read_dir(&workspace.0).unwrap().count(), 3);
}
