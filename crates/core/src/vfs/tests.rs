use super::*;
use crate::contracts::{
    CompileOutcome::{Failure, Success},
    FrozenWorld, PagedDocument,
    ReadSetStatus::{Conflict, Valid},
    ServiceError,
};
use std::{fs, ops::Range, time::Duration};
use tempfile::{TempDir, tempdir};
use typst::World;
use typst_ide::IdeWorld;
use typst_syntax::{RootedPath, VirtualPath, VirtualRoot};

pub(super) fn project(main: &str) -> (TempDir, Vfs) {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.typ"), main).unwrap();
    let vfs = Vfs::new(ProjectConfig::new(dir.path(), "main.typ")).unwrap();
    (dir, vfs)
}

pub(super) fn txn(id: FileId, base: u64, range_utf8: Range<usize>, inserted: &str) -> EditTxn {
    EditTxn {
        id,
        base_rev: FileRev(base),
        new_rev: FileRev(base + 1),
        inserted: inserted.into(),
        range_utf8,
        rope_snapshot: None,
    }
}

fn freeze(vfs: &Vfs) -> Arc<dyn FrozenWorld> {
    vfs.freeze(vfs.build_id()).unwrap()
}

fn virtual_id(root: VirtualRoot, path: &str) -> FileId {
    RootedPath::new(root, VirtualPath::new(path).unwrap()).intern()
}

fn assert_vfs_unchanged(vfs: &Vfs, work: impl FnOnce()) {
    let builds = vfs.subscribe();
    let files = vfs.subscribe_file_state();
    let capture = || {
        let state = vfs.0.state.lock();
        (
            state.build,
            state.snapshot.clone(),
            state.dependencies.clone(),
            state.aliases.clone(),
            state
                .records
                .iter()
                .map(|(&id, record)| {
                    (
                        id,
                        (
                            Arc::as_ptr(&record.lineage),
                            record.dirty,
                            record.digest.clone(),
                            record.conflict.clone(),
                        ),
                    )
                })
                .collect::<HashMap<_, _>>(),
            state.edits.keys().copied().collect::<HashSet<_>>(),
            state.navigation_base.clone(),
            state
                .snapshot
                .discoveries
                .slots
                .lock()
                .keys()
                .copied()
                .collect::<HashSet<_>>(),
            state.snapshot.discoveries.packages.lock().clone(),
        )
    };
    let (build, before, dependencies, aliases, records, edits, navigation, slots, packages) =
        capture();
    let asset_bytes = vfs.0.assets.lock().bytes;
    let events = vfs.0.events.sequence();
    work();
    let (
        new_build,
        after,
        new_dependencies,
        new_aliases,
        new_records,
        new_edits,
        new_navigation,
        new_slots,
        new_packages,
    ) = capture();
    assert_eq!(build, new_build);
    assert!(Arc::ptr_eq(&before.discoveries, &after.discoveries));
    assert_eq!(before.files.size(), after.files.size());
    for (id, version) in before.files.iter() {
        assert!(Arc::ptr_eq(version, &after.files[id]));
    }
    assert_eq!(before.overlays.size(), after.overlays.size());
    for (path, version) in before.overlays.iter() {
        assert!(Arc::ptr_eq(version, &after.overlays[path]));
    }
    assert!(before.next_rev == after.next_rev);
    assert!(before.roots == after.roots);
    assert_eq!(dependencies, new_dependencies);
    assert_eq!(aliases, new_aliases);
    assert_eq!(records, new_records);
    assert_eq!(edits, new_edits);
    assert!(navigation.ptr_eq(&new_navigation));
    assert_eq!(slots, new_slots);
    assert_eq!(packages, new_packages);
    assert_eq!(asset_bytes, vfs.0.assets.lock().bytes);
    assert_eq!(events, vfs.0.events.sequence());
    assert!(builds.is_empty());
    assert!(files.is_empty());
}

#[test]
fn detached_world_keeps_frozen_edits_and_isolates_late_reads() {
    let (dir, vfs) = project("disk");
    let main = vfs.main();
    fs::write(dir.path().join("released.typ"), "released").unwrap();
    let released = vfs.file_id("released.typ").unwrap();
    vfs.release_clean(released);
    let build = vfs.apply_edit(txn(main, 0, 0..4, "first")).unwrap();
    let world = vfs.freeze_latest();
    let regular = freeze(&vfs);
    let live_version = vfs.0.current(main);
    assert_vfs_unchanged(&vfs, || {
        assert_eq!(world.source(main).unwrap().text(), "first");
        assert!(!live_version.parsed_only());
    });
    let alias = FileId::unique(main.get().clone());
    vfs.apply_edit(txn(main, 1, 0..5, "second")).unwrap();
    assert_eq!(vfs.source(released).unwrap().0, FileRev(1));
    vfs.release_clean(released);
    let chapter = virtual_id(VirtualRoot::Project, "chapter.typ");
    let missing = virtual_id(VirtualRoot::Project, "missing.typ");
    let binary = virtual_id(VirtualRoot::Project, "data.bin");
    fs::write(dir.path().join("chapter.typ"), "from disk").unwrap();
    fs::write(dir.path().join("data.bin"), [0, 1, 0xff]).unwrap();

    assert_vfs_unchanged(&vfs, || {
        assert_eq!(world.build_id(), build);
        assert_eq!(world.source(alias).unwrap().id(), alias);
        assert_eq!(world.source(alias).unwrap().text(), "first");
        assert_eq!(world.source_map()[&alias].rev, FileRev(1));
        assert_eq!(world.source(released).unwrap().text(), "released");
        assert_eq!(world.source_map()[&released].rev, FileRev(1));
        assert_eq!(world.source(chapter).unwrap().text(), "from disk");
        assert_eq!(world.file(binary).unwrap().as_slice(), &[0, 1, 0xff]);
        fs::remove_file(dir.path().join("data.bin")).unwrap();
        assert_eq!(world.file(binary).unwrap().as_slice(), &[0, 1, 0xff]);
        assert!(matches!(world.source(missing), Err(FileError::NotFound(_))));
        fs::write(dir.path().join("missing.typ"), "created later").unwrap();
        assert!(matches!(world.file(missing), Err(FileError::NotFound(_))));
        assert!(matches!(
            vfs.validate_read_set(&*world, Success),
            Err(ServiceError::Stale)
        ));

        let overlay = OverlayWorld::new(regular.clone(), HashMap::new(), None);
        assert_eq!(overlay.build_id(), build);
        assert_eq!(overlay.source(main).unwrap().text(), "first");
        assert_eq!(overlay.source(chapter).unwrap().text(), "from disk");
        assert_eq!(overlay.source(missing).unwrap().text(), "created later");
        assert!(regular.source_map().is_empty());
    });
    assert_eq!(vfs.source(main).unwrap().1.text(), "second");
}

#[test]
fn overlay_world_maps_used_sources_and_selects_main() {
    let (dir, vfs) = project("disk");
    let main = vfs.main();
    vfs.apply_edit(txn(main, 0, 0..4, "dirty")).unwrap();
    let alternate = virtual_id(VirtualRoot::Project, "alternate.typ");
    let unused = virtual_id(VirtualRoot::Project, "unused.typ");
    let package = virtual_id(
        VirtualRoot::Package("@local/book:1.0.0".parse().unwrap()),
        "main.typ",
    );
    let base = vfs.freeze_latest();
    let overrides = HashMap::from([
        (main, Source::new(main, "draft".into())),
        (alternate, Source::new(main, "新稿".into())),
        (unused, Source::new(unused, "unused".into())),
        (package, Source::new(package, "package draft".into())),
    ]);
    assert_vfs_unchanged(&vfs, || {
        let world = OverlayWorld::new(base.clone(), overrides.clone(), Some(alternate));
        assert_eq!(world.upcast().main(), alternate);
        assert_eq!(
            world.source_map()[&alternate].path,
            dir.path()
                .canonicalize()
                .map(|p| disk::normal(&p))
                .unwrap()
                .join("alternate.typ")
        );
        assert_eq!(world.source(alternate).unwrap().id(), alternate);
        assert_eq!(world.file(alternate).unwrap().as_slice(), "新稿".as_bytes());
        assert_eq!(world.source(main).unwrap().text(), "draft");
        assert_eq!(world.source(package).unwrap().text(), "package draft");
        assert_eq!(world.source_map()[&main].rev, FileRev(1));
        assert!(!world.source_map().contains_key(&unused));
        let mut files = world.files();
        assert_eq!(files.len(), 3);
        assert_eq!(
            files.drain(..).collect::<HashSet<_>>(),
            HashSet::from([main, alternate, unused])
        );

        let world = OverlayWorld::new(base.clone(), overrides, None);
        assert_eq!(world.upcast().main(), main);
        assert_eq!(world.source_map()[&main].rev, FileRev(1));
    });
    assert_eq!(
        fs::read_to_string(dir.path().join("main.typ")).unwrap(),
        "disk"
    );
    assert!(base.source_map().is_empty());
}

#[test]
fn detached_missing_preview_package_never_enters_download_queue() {
    struct TrackDownloads(Sender<String>);

    impl typst_kit::downloader::Downloader for TrackDownloads {
        fn stream(
            &self,
            _: &dyn std::any::Any,
            url: &str,
        ) -> io::Result<(Option<usize>, Box<dyn io::Read>)> {
            self.0.send(url.to_owned()).map_err(io::Error::other)?;
            Err(io::Error::other("test package is unavailable"))
        }
    }

    let dir = tempdir().unwrap();
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    config.package_path = Some(dir.path().join("packages"));
    config.package_cache_path = Some(dir.path().join("cache"));
    let (started, calls) = bounded(2);
    let vfs = Vfs::with_downloader(config, TrackDownloads(started)).unwrap();
    let id = |spec: &str| virtual_id(VirtualRoot::Package(spec.parse().unwrap()), "main.typ");
    let detached = vfs.freeze_latest();
    assert_vfs_unchanged(&vfs, || {
        assert!(matches!(
            detached.source(id("@preview/detached:1.0.0")),
            Err(FileError::Package(_))
        ));
    });
    // The regular request acts as a FIFO barrier for the download worker.
    let regular = freeze(&vfs);
    assert!(matches!(
        regular.source(id("@preview/regular:1.0.0")),
        Err(FileError::Package(_))
    ));
    let first = calls.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(first.ends_with("/regular-1.0.0.tar.gz"), "{first}");
}

#[cfg(feature = "compiler")]
#[test]
fn compiler_overlay_success_and_failure_leave_dirty_vfs_unchanged() {
    let (dir, vfs) = project("disk");
    let main = vfs.main();
    let published = freeze(&vfs);
    published.source(main).unwrap();
    assert_eq!(vfs.validate_read_set(&*published, Success).unwrap(), Valid);
    vfs.apply_edit(txn(main, 0, 0..4, "dirty")).unwrap();
    assert_eq!(vfs.map_to_current(main, FileRev(0), FileRev(1), 4), Some(5));
    let chapter = virtual_id(VirtualRoot::Project, "chapter.typ");
    fs::write(dir.path().join("chapter.typ"), "= Included").unwrap();
    let compiler = crate::compiler::Compiler::new(Arc::new(vfs.clone())).unwrap();
    let run = |text: &str, sequence| {
        let world = OverlayWorld::new(
            vfs.freeze_latest(),
            HashMap::from([(main, Source::new(main, text.into()))]),
            None,
        );
        compiler.compile_overlay(Arc::new(world), sequence).unwrap()
    };
    assert_vfs_unchanged(&vfs, || {
        let output = run("#include \"chapter.typ\"", 1);
        let snapshot = output.snapshot.unwrap();
        assert_eq!(snapshot.sequence, 1);
        assert_eq!(snapshot.id, vfs.build_id());
        assert_eq!(snapshot.source_map[&main].rev, FileRev(1));
        assert!(snapshot.source_map[&chapter].path.ends_with("chapter.typ"));
    });
    assert_vfs_unchanged(&vfs, || {
        let output = run("#include \"chapter.typ\"\n#include \"missing.typ\"", 2);
        assert!(output.snapshot.is_none());
        assert!(output.diagnostics.iter().any(|item| {
            item.file_path
                .as_deref()
                .is_some_and(|path| path.ends_with("main.typ"))
                && item.message.contains("missing.typ")
        }));
    });
    assert_eq!(vfs.map_to_current(main, FileRev(0), FileRev(1), 4), Some(5));
    assert_eq!(vfs.source(main).unwrap().1.text(), "dirty");
}

#[cfg(feature = "compiler")]
#[test]
fn compiler_overlay_detaches_a_regular_frozen_vfs_world() {
    let (dir, vfs) = project("on disk");
    let main = vfs.main();
    let chapter = virtual_id(VirtualRoot::Project, "chapter.typ");
    fs::write(dir.path().join("chapter.typ"), "= Included").unwrap();
    let build = vfs
        .apply_edit(txn(main, 0, 0..7, "#include \"chapter.typ\""))
        .unwrap();
    let live = freeze(&vfs);
    live.source(main).unwrap();
    let compiler = crate::compiler::Compiler::new(Arc::new(vfs.clone())).unwrap();

    assert_vfs_unchanged(&vfs, || {
        let output = compiler.compile_overlay(live.clone(), 1).unwrap();
        let snapshot = output.snapshot.unwrap();
        assert_eq!(snapshot.id, build);
        assert_eq!(snapshot.source_map[&main].rev, FileRev(1));
        assert!(snapshot.source_map[&chapter].path.ends_with("chapter.typ"));
        assert_eq!(live.source_map().len(), 1);
        assert!(!live.source_map().contains_key(&chapter));
    });
}

#[cfg(any(unix, windows))]
pub(super) fn directory_link(base: &Path, link: &Path, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(base.join(target), base.join(link))
    }
    #[cfg(windows)]
    {
        // Junctions exercise redirection without requiring Developer Mode or elevation.
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("cmd.exe")
            .current_dir(base)
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link.iter().collect::<PathBuf>())
            .arg(target.iter().collect::<PathBuf>())
            .creation_flags(0x0800_0000)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!("mklink failed: {output:?}")));
        }
        Ok(())
    }
}

#[test]
fn edit_log_preserves_a_displayed_base_when_validation_is_superseded() {
    let (_dir, vfs) = project("target");
    let id = vfs.main();
    let validate = || {
        let world = freeze(&vfs);
        world.source(id).unwrap();
        assert_eq!(vfs.validate_read_set(&*world, Success).unwrap(), Valid);
        world
    };
    let displayed = validate();
    vfs.apply_edit(txn(id, 0, 0..0, "a")).unwrap();
    drop(validate());
    vfs.apply_edit(txn(id, 1, 1..1, "b")).unwrap();
    assert_eq!(vfs.map_to_current(id, FileRev(0), FileRev(2), 0), Some(2));
    assert_eq!(vfs.map_to_compiled(id, FileRev(0), FileRev(2), 2), Some(0));
    let next = validate();
    drop(displayed);
    vfs.apply_edit(txn(id, 2, 1..2, "中文")).unwrap();
    assert_eq!(vfs.map_to_current(id, FileRev(2), FileRev(3), 2), Some(7));
    drop(next);
    drop(validate());
    assert!(vfs.0.state.lock().edits.is_empty());
}

#[test]
fn edit_log_maps_utf8_batches_and_resets_only_on_success() {
    let (_dir, vfs) = project("alpha\nbeta\ngamma");
    let id = vfs.main();
    let start = FileRev(0);
    vfs.apply_batch(vec![txn(id, 0, 0..5, "文"), txn(id, 0, 6..10, "🙂beta")])
        .unwrap();
    vfs.apply_edit(txn(id, 1, 4..8, "")).unwrap();
    vfs.apply_edit(txn(id, 2, 4..4, "另一个\n")).unwrap();
    let latest = FileRev(3);
    let end = "文\n另一个\nbeta\n".len();
    assert_eq!(vfs.map_to_compiled(id, start, latest, end), Some(11));
    assert_eq!(vfs.map_to_current(id, start, latest, 11), Some(end));
    assert_eq!(vfs.map_to_compiled(id, start, latest, 7), Some(6));
    assert_eq!(vfs.map_to_compiled(id, start, latest, 1), None);
    assert_eq!(vfs.map_to_current(id, start, FileRev(2), 11), None);
    let world = freeze(&vfs);
    world.source(id).unwrap();
    assert_eq!(vfs.validate_read_set(&*world, Failure).unwrap(), Valid);
    assert_eq!(vfs.map_to_current(id, start, latest, 11), Some(end));
    assert_eq!(vfs.validate_read_set(&*world, Success).unwrap(), Valid);
    assert_eq!(vfs.map_to_current(id, start, latest, 11), None);
    assert_eq!(vfs.map_to_current(id, latest, latest, end), Some(end));
}

#[test]
fn canonical_root_resolves_directory_and_preserves_not_found() -> io::Result<()> {
    let dir = tempdir()?;
    let child = dir.path().join("child");
    fs::create_dir(&child)?;
    let root = canonical_root(&child.join(".."))?;
    assert!(root.is_absolute() && root.is_dir());
    assert_eq!(root.canonicalize()?, dir.path().canonicalize()?);
    assert_eq!(root, canonical_root(dir.path())?);
    #[cfg(windows)]
    assert!(!root.to_string_lossy().starts_with(r"\\?\"));
    assert_eq!(
        canonical_root(&root.join("missing")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    Ok(())
}

#[test]
fn editor_inspection_bounds_utf8_sampling_and_rejects_binary()
-> Result<(), Box<dyn std::error::Error>> {
    use FileKindCheck::{Binary, Text};
    let (dir, vfs) = project("main");
    let path = dir.path().join("sample.txt");
    let check = |contents: &[u8], expected: FileKindCheck| -> Result<(), VfsError> {
        fs::write(&path, contents)?;
        assert_eq!(vfs.inspect_for_editor(&path, 9000)?, expected);
        Ok(())
    };
    check(b"", Text { bytes: 0 })?;
    check("文本".as_bytes(), Text { bytes: 6 })?;
    check(b"ok\0end", Binary { bytes: 6 })?;
    check(b"\xFFx", Binary { bytes: 2 })?;
    check(b"\xE4\xB8", Binary { bytes: 2 })?;
    for split in [1, 2] {
        let text = format!("{}中", "a".repeat(8192 - split));
        check(
            text.as_bytes(),
            Text {
                bytes: text.len() as u64,
            },
        )?;
        check(&text.as_bytes()[..8192], Binary { bytes: 8192 })?;
    }
    let mut data = vec![b'a'; 8193];
    data[8192] = 0;
    check(&data, Text { bytes: 8193 })?;
    data[8191] = 0xff;
    check(&data, Binary { bytes: 8193 })?;
    assert_eq!(vfs.inspect_for_editor("main.typ", 4)?, Text { bytes: 4 });
    assert!(vfs.inspect_for_editor(dir.path(), 10).is_err());
    assert!(vfs.inspect_for_editor("missing", 10).is_err());
    let outside = tempdir()?;
    let standalone = outside.path().join("outside.txt");
    fs::write(&standalone, "text")?;
    assert_eq!(inspect_path_for_editor(&standalone, 10)?, Text { bytes: 4 });
    assert!(vfs.inspect_for_editor(&standalone, 10).is_err());
    Ok(())
}

#[test]
fn editor_classifies_binary_before_text_limit_and_does_not_cache()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("main");
    let path = dir.path().join("asset.bin");
    for header in [
        b"PK\x03\x04".as_slice(),
        b"\x7fELF",
        b"%PDF-",
        b"\x89PNG",
        b"\xff\xd8\xff",
        b"\x1f\x8b",
        b"\x28\xb5\x2f\xfd",
        b"\x89HDF\r\n\x1a\n",
        b"SQLite format 3\0",
        b"MATLAB ",
        b"MZ\x01",
        b"RIFF",
        b"\0\0",
        b"\xff",
    ] {
        let mut data = [b'a'; 8193];
        data[..header.len()].copy_from_slice(header);
        fs::write(&path, data)?;
        assert_eq!(
            vfs.inspect_for_editor("asset.bin", 8192)?,
            FileKindCheck::Binary { bytes: 8193 }
        );
    }
    fs::write(&path, [b'a'; 8193])?;
    let id = virtual_id(VirtualRoot::Project, "asset.bin");
    assert_eq!(
        vfs.inspect_for_editor("asset.bin", 8192)?,
        FileKindCheck::TooLarge {
            bytes: 8193,
            limit: 8192
        }
    );
    assert_eq!(vfs.revision(id), None);
    assert!(!vfs.is_dependency(id));
    for (input, expected) in [
        (
            b"MZ ordinary text".as_slice(),
            FileKindCheck::Text { bytes: 16 },
        ),
        (b"\x01abcdefghi", FileKindCheck::Text { bytes: 10 }),
        (b"\x01\x02abcdefgh", FileKindCheck::Binary { bytes: 10 }),
        (b"\n\t\r\x0c", FileKindCheck::Text { bytes: 4 }),
    ] {
        fs::write(&path, input)?;
        assert_eq!(inspect_path_for_editor(&path, 100)?, expected);
    }
    Ok(())
}

#[test]
fn editor_limits_and_ignored_tree_dirs_do_not_restrict_world_reads()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("main");
    let asset = ".venv/data.bin";
    fs::create_dir(dir.path().join(".venv"))?;
    fs::write(dir.path().join(asset), b"a\0b")?;
    assert_eq!(
        vfs.inspect_for_editor(asset, 3)?,
        FileKindCheck::Binary { bytes: 3 }
    );
    assert_eq!(
        vfs.inspect_for_editor(asset, 2)?,
        FileKindCheck::Binary { bytes: 3 }
    );
    let id = virtual_id(VirtualRoot::Project, asset);
    let world = freeze(&vfs);
    assert_eq!(world.file(id)?.as_slice(), b"a\0b");
    assert_eq!(vfs.validate_read_set(world.as_ref(), Success)?, Valid);
    assert!(vfs.is_dependency(id));
    let tree = vfs.subscribe_tree();
    let builds = vfs.subscribe();
    let _guard = vfs.watch()?;
    fs::remove_file(dir.path().join(asset))?;
    builds.recv_timeout(Duration::from_secs(5))?;
    assert!(tree.is_empty());
    assert!(freeze(&vfs).file(id).is_err());
    Ok(())
}

fn custom_fonts() -> io::Result<(TempDir, ProjectConfig)> {
    let dir = tempdir()?;
    fs::create_dir(dir.path().join("fonts"))?;
    fs::write(dir.path().join("main.typ"), "Hello")?;
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    config.font_paths.push("fonts".into());
    Ok((dir, config))
}

fn embedded(family: &str) -> typst::text::Font {
    typst_kit::fonts::embedded()
        .find(|(_, info)| info.family == family)
        .expect("bundled test typeface")
        .0
}

#[test]
fn font_storage_respects_origin_and_generation() -> Result<(), Box<dyn std::error::Error>> {
    use resources::FontData;

    let (dir, _) = custom_fonts()?;
    let path = dir.path().join("fonts/face.otf");
    let face = embedded("Libertinus Serif");
    let bytes = face.data().as_slice();
    fs::write(&path, bytes)?;
    let digest = blake3::hash(bytes);
    let Some(FontData::Owned(copy)) = FontData::load(&path, Some(digest)) else {
        return Err("project font must have an owned snapshot".into());
    };
    assert!(matches!(
        FontData::load(&path, None),
        Some(FontData::Owned(_))
    ));
    fs::write(&path, b"replacement")?;
    assert_eq!(copy, bytes);
    assert!(FontData::load(&path, Some(digest)).is_none());

    // Minimal installations may only have embedded fonts.
    if let Some(real) = typst_kit::fonts::system()
        .filter_map(|(font, _)| font.path.canonicalize().ok())
        .find(|path| resources::os_font(path))
    {
        let expected = fs::read(&real)?;
        match FontData::load(&real, None).ok_or("system font missing")? {
            FontData::Mapped(map) => {
                eprintln!(
                    "Mapped {} bytes from {}",
                    map.as_ref().len(),
                    real.display()
                );
                assert_eq!(map.as_ref(), expected);
            }
            FontData::Owned(data) => {
                assert!(resources::MappedFont::open(&real).is_err());
                assert_eq!(data, expected);
            }
        }
        assert!(matches!(
            FontData::load(&real, Some(blake3::hash(&expected))),
            Some(FontData::Owned(_))
        ));
    }
    Ok(())
}

#[test]
fn replacing_custom_font_separates_overlapping_books_and_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, mut config) = custom_fonts()?;
    let path = dir.path().join("fonts/face.otf");
    let old = embedded("Libertinus Serif");
    let new = embedded("New Computer Modern Math");
    fs::write(&path, old.data().as_slice())?;
    let vfs = Vfs::with_system_fonts(config.clone(), false)?;
    let before = freeze(&vfs);
    let check = |world: &dyn FrozenWorld, expected: &typst::text::Font| {
        assert_eq!(
            world.book().info(0).expect("book entry").family,
            expected.info().family
        );
        let font = world.font(0).expect("loaded custom face");
        assert_eq!(font.info().family, expected.info().family);
        assert_eq!(font.data().as_slice(), expected.data().as_slice());
    };
    check(before.as_ref(), &old);
    fs::write(&path, new.data().as_slice())?;
    let after = freeze(&Vfs::with_system_fonts(config.clone(), false)?);
    check(after.as_ref(), &new);
    config.font_paths.push("extra".into());
    fs::create_dir(dir.path().join("extra"))?;
    fs::write(dir.path().join("extra/other.otf"), old.data().as_slice())?;
    let extended = freeze(&Vfs::with_system_fonts(config, false)?);
    check(extended.as_ref(), &new);
    assert!(std::ptr::eq(
        after.font(0).expect("new font").data().as_slice(),
        extended.font(0).expect("shared font").data().as_slice()
    ));
    vfs.reload_fonts();
    check(freeze(&vfs).as_ref(), &new);
    check(before.as_ref(), &old);
    Ok(())
}

#[test]
fn lazy_font_read_retries_missing_and_changed_files() -> Result<(), Box<dyn std::error::Error>> {
    let (dir, config) = custom_fonts()?;
    let path = dir.path().join("fonts/face.otf");
    let face = embedded("Libertinus Serif");
    fs::write(&path, face.data().as_slice())?;
    let world = freeze(&Vfs::with_system_fonts(config, false)?);
    fs::remove_file(&path)?;
    assert!(world.font(0).is_none());
    fs::write(
        &path,
        embedded("New Computer Modern Math").data().as_slice(),
    )?;
    assert!(world.font(0).is_none());
    fs::write(&path, face.data().as_slice())?;
    assert_eq!(world.font(0).ok_or("retry failed")?.data(), face.data());
    Ok(())
}

#[test]
fn collection_metadata_is_lazy_and_faces_share_one_read() -> Result<(), Box<dyn std::error::Error>>
{
    // Construct a portable two-face TTC from bundled SFNTs. Table
    // offsets in a collection are relative to the collection header.
    let mut data = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
    data.resize(20, 0);
    for (index, (font, _)) in typst_kit::fonts::embedded().take(2).enumerate() {
        let start = data.len().next_multiple_of(4);
        data.resize(start, 0);
        let offset = u32::try_from(start)?;
        data[12 + index * 4..16 + index * 4].copy_from_slice(&offset.to_be_bytes());
        data.extend_from_slice(font.data().as_slice());
        let count = u16::from_be_bytes(data[start + 4..start + 6].try_into()?);
        for i in 0..usize::from(count) {
            let pos = start + 12 + i * 16 + 8;
            let old = u32::from_be_bytes(data[pos..pos + 4].try_into()?);
            data[pos..pos + 4].copy_from_slice(&(old + offset).to_be_bytes());
        }
    }
    let (dir, config) = custom_fonts()?;
    let path = dir.path().join("fonts/faces.ttc");
    std::fs::write(&path, data)?;
    let world = freeze(&Vfs::with_system_fonts(config, false)?);
    let first = world.font(0).ok_or("missing first face")?;
    fs::remove_file(path)?;
    let second = world.font(1).ok_or("second face tried to reread file")?;
    assert_ne!(first.index(), second.index());
    assert!(std::ptr::eq(
        first.data().as_slice(),
        second.data().as_slice()
    ));
    Ok(())
}

#[test]
fn system_font_policy_separates_caches_and_survives_reload()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let custom = dir.path().join("fonts");
    fs::create_dir(&custom)?;
    let file = custom.join("custom.otf");
    let (face, _) = typst_kit::fonts::embedded()
        .next()
        .ok_or("no embedded fonts")?;
    fs::write(&file, face.data().as_slice())?;
    fs::write(dir.path().join("main.typ"), "Text and $x^2$")?;
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    config.font_paths.push("fonts".into());

    let default = Vfs::new(config.clone())?;
    let enabled = Vfs::with_system_fonts(config.clone(), true)?;
    let disabled = Vfs::with_system_fonts(config.clone(), false)?;
    let default_world = freeze(&default);
    let enabled_world = freeze(&enabled);
    let before = freeze(&disabled);
    assert!(std::ptr::eq(default_world.book(), enabled_world.book()));
    assert!(!std::ptr::eq(default_world.book(), before.book()));
    let embedded = typst_kit::fonts::embedded().count();
    let custom_faces = typst_kit::fonts::scan(&custom).count();
    assert!(custom_faces > 0);
    assert!(before.book().info(embedded + custom_faces - 1).is_some());
    assert!(before.book().info(embedded + custom_faces).is_none());
    assert_eq!(
        before.font(0).ok_or("custom font missing")?.data(),
        face.data()
    );

    fs::remove_file(file)?;
    disabled.reload_fonts();
    let after = freeze(&disabled);
    assert!(before.book().info(embedded).is_some());
    assert!(after.book().info(embedded - 1).is_some());
    assert!(after.book().info(embedded).is_none());
    assert!(
        typst::compile::<PagedDocument>(after.upcast())
            .output
            .is_ok()
    );
    let reopened = Vfs::with_system_fonts(config, false)?;
    assert!(std::ptr::eq(after.book(), freeze(&reopened).book()));
    Ok(())
}

#[test]
fn incremental_multibyte_and_batch_keep_frozen_bytes_and_revisions() {
    let (_dir, vfs) = project("x字🙂z");
    let id = vfs.main();
    let old = freeze(&vfs);
    assert!(matches!(
        vfs.apply_edit(txn(id, 0, 2..4, "a")),
        Err(VfsError::Edit(EditError::InvalidRange))
    ));
    assert!(vfs.apply_edit(txn(id, 0, 0..usize::MAX, "")).is_err());
    let rx = vfs.subscribe();
    vfs.apply_edit(txn(id, 0, 1..4, "汉")).unwrap();
    vfs.apply_batch(vec![txn(id, 1, 0..1, "前"), txn(id, 1, 8..9, "尾")])
        .unwrap();
    assert_eq!(vfs.build_id().r#gen, 2);
    assert_eq!(rx.len(), 1);
    assert_eq!(vfs.reparsed_ranges(id, FileRev(2)), None);
    let world = freeze(&vfs);
    assert_eq!(world.file(id).unwrap().as_slice(), "前汉🙂尾".as_bytes());
    assert_eq!(world.source(id).unwrap().text(), "前汉🙂尾");
    assert_eq!(world.source_map()[&id].rev, FileRev(2));
    assert_eq!(vfs.reparsed_ranges(id, FileRev(2)).unwrap().len(), 3);
    assert_eq!(old.file(id).unwrap().as_slice(), "x字🙂z".as_bytes());
    assert_eq!(old.source(id).unwrap().text(), "x字🙂z");
    assert_eq!(old.source_map()[&id].rev, FileRev(0));
    assert_eq!(
        vfs.validate_read_set(old.as_ref(), Success).unwrap(),
        Conflict(vfs.build_id())
    );
    assert!(matches!(
        vfs.freeze(old.build_id()),
        Err(ServiceError::Stale)
    ));
    assert!(
        vfs.apply_batch(vec![txn(id, 2, 0..6, ""), txn(id, 2, 3..6, "")])
            .is_err()
    );
}

#[test]
fn edit_limit_and_gap_use_utf8_safe_full_rope() {
    let (_dir, vfs) = project("一🙂");
    let id = vfs.main();
    for i in 0..64 {
        vfs.apply_edit(txn(id, i, 0..0, "a")).unwrap();
    }
    assert_eq!(vfs.0.current(id).pending_count(), Some(64));
    vfs.apply_edit(txn(id, 64, 0..0, "!")).unwrap();
    assert_eq!(vfs.0.current(id).pending_count(), None);
    assert_eq!(
        vfs.source(id).unwrap().1.text(),
        format!("!{}一🙂", "a".repeat(64))
    );
    let mut gap = txn(id, 70, 9999..9999, "ignored");
    assert!(matches!(
        vfs.apply_edit(gap.clone()),
        Err(VfsError::Edit(EditError::RevisionGap))
    ));
    gap.rope_snapshot = Some(Rope::from_str("乀🙂"));
    vfs.apply_edit(gap).unwrap();
    let (rev, source) = vfs.source(id).unwrap();
    assert_eq!(rev, FileRev(71));
    assert_eq!(source.text(), "乀🙂");
    let paste = "中".repeat(90_000);
    let mut edit = txn(id, 71, 0..3, &paste);
    edit.rope_snapshot = Some(Rope::from_str(&format!("{paste}🙂")));
    vfs.apply_edit(edit).unwrap();
    assert_eq!(vfs.0.current(id).pending_count(), None);
    assert_eq!(vfs.source(id).unwrap().1.text(), format!("{paste}🙂"));
}

#[test]
fn parsed_versions_replace_disk_bytes_and_edit_plans() -> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("");
    let original = "α\r\n正文🙂";
    fs::write(dir.path().join("chapter.typ"), original)?;
    let id = virtual_id(VirtualRoot::Project, "chapter.typ");
    let disk = freeze(&vfs);
    let version = vfs.0.current(id);
    assert!(!version.parsed_only());
    assert_eq!(disk.file(id)?.as_slice(), original.as_bytes());
    let check = |world: &dyn FrozenWorld, text: &str| -> FileResult<()> {
        let source = world.source(id)?;
        assert_eq!(source.text(), text);
        let data = world.file(id)?;
        assert_eq!(data.as_slice(), text.as_bytes());
        assert_eq!(data.as_slice().as_ptr(), source.text().as_ptr());
        Ok(())
    };
    check(disk.as_ref(), original)?;
    assert!(version.parsed_only());
    vfs.apply_edit(txn(id, 0, 0.."α".len(), "new"))?;
    let edited = vfs.0.current(id);
    assert_eq!(edited.pending_count(), Some(1));
    let next = freeze(&vfs);
    check(next.as_ref(), "new\r\n正文🙂")?;
    assert!(edited.parsed_only());
    assert_eq!(edited.pending_count(), None);
    check(disk.as_ref(), original)?;
    Ok(())
}

#[test]
fn active_binary_dependencies_are_bounded_and_reload_by_digest()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("");
    let world = freeze(&vfs);
    let mut ids = Vec::new();
    let mut payload = vec![0xff; 2 << 20];
    for i in 0..36 {
        let name = format!("{i}.pdf");
        let id = virtual_id(VirtualRoot::Project, &name);
        payload[1] = i;
        fs::write(dir.path().join(name), &payload)?;
        assert_eq!(world.file(id)?.as_slice(), payload);
        assert!(vfs.0.current(id).raw_asset());
        assert!(vfs.0.assets.lock().bytes <= assets::BUDGET);
        ids.push(id);
    }
    assert_eq!(vfs.validate_read_set(world.as_ref(), Success)?, Valid);
    assert!(ids.iter().all(|&id| vfs.is_dependency(id)));
    assert_eq!(vfs.0.assets.lock().bytes, assets::BUDGET);
    payload[1] = 0;
    assert!(vfs.0.assets.lock().get(blake3::hash(&payload)).is_none());
    assert_eq!(world.file(ids[0])?.as_slice(), payload);
    // Touch an older resident, then trim to a single file. Its bytes must
    // survive in preference to the file we just reloaded.
    payload[1] = 10;
    assert_eq!(world.file(ids[10])?.as_slice(), payload);
    vfs.evict_binary_assets(payload.len());
    assert_eq!(vfs.0.assets.lock().bytes, payload.len());
    assert!(vfs.0.assets.lock().get(blake3::hash(&payload)).is_some());
    vfs.evict_binary_assets(0);
    assert_eq!(vfs.0.assets.lock().bytes, 0);
    for (i, &id) in ids.iter().enumerate() {
        payload[1] = i as u8;
        assert_eq!(world.file(id)?.as_slice(), payload);
    }
    assert_eq!(vfs.validate_read_set(world.as_ref(), Success)?, Valid);
    fs::write(dir.path().join("0.pdf"), b"replaced")?;
    assert!(world.file(ids[0]).is_err());
    assert_eq!(
        vfs.validate_read_set(world.as_ref(), Failure)?,
        Conflict(vfs.build_id())
    );
    let current = freeze(&vfs);
    assert_eq!(current.file(ids[0])?.as_slice(), b"replaced");
    fs::write(dir.path().join("0.pdf"), b"changed after cache hit")?;
    assert_eq!(
        vfs.validate_read_set(current.as_ref(), Success)?,
        Conflict(vfs.build_id())
    );
    Ok(())
}

#[test]
fn oversized_asset_bypasses_cache_and_reverted_miss_conflicts()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("");
    let path = dir.path().join("large.bin");
    let data = vec![0xff; assets::FILE_LIMIT + 1];
    fs::write(&path, &data)?;
    let id = virtual_id(VirtualRoot::Project, "large.bin");
    let world = freeze(&vfs);
    assert_eq!(world.file(id)?.as_slice(), data);
    assert_eq!(world.file(id)?.as_slice(), data);
    assert_eq!(vfs.0.assets.lock().bytes, 0);
    assert_eq!(vfs.validate_read_set(world.as_ref(), Success)?, Valid);
    fs::write(&path, b"changed")?;
    assert!(world.file(id).is_err());
    fs::write(&path, &data)?;
    assert_eq!(
        vfs.validate_read_set(world.as_ref(), Failure)?,
        Conflict(vfs.build_id())
    );
    assert_eq!(freeze(&vfs).file(id)?.as_slice(), data);
    assert_eq!(vfs.0.assets.lock().bytes, 0);
    Ok(())
}

#[test]
fn success_releases_unread_assets_after_frozen_leases_drain()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("main");
    assert!(std::ptr::eq(
        freeze(&vfs).book(),
        shared_font_store().book()
    ));
    fs::write(dir.path().join("image.png"), [0xff, 1, 2])?;
    fs::write(dir.path().join("notes.txt"), "keep")?;
    let image = vfs.file_id("image.png")?;
    let notes = vfs.file_id("notes.txt")?;
    vfs.source(notes)?;
    let old = Arc::downgrade(&vfs.0.current(image));
    let first = freeze(&vfs);
    first.file(image)?;
    assert_eq!(vfs.validate_read_set(first.as_ref(), Success)?, Valid);
    assert_eq!(
        vfs.validate_read_set(freeze(&vfs).as_ref(), Failure)?,
        Valid
    );
    assert!(vfs.is_dependency(image));
    let next = freeze(&vfs);
    assert_eq!(vfs.validate_read_set(next.as_ref(), Success)?, Valid);
    assert_eq!(vfs.revision(image), None);
    assert_eq!(vfs.revision(notes), Some(FileRev(0)));
    assert!(!vfs.0.state.lock().records.contains_key(&image));
    fs::write(dir.path().join("image.png"), [0xff, 4])?;
    assert_eq!(first.file(image)?.as_slice(), &[0xff, 1, 2]);
    assert_eq!(next.file(image)?.as_slice(), &[0xff, 1, 2]);
    drop((first, next));
    assert!(old.upgrade().is_none());
    assert_eq!(freeze(&vfs).file(image)?.as_slice(), &[0xff, 4]);
    assert_eq!(vfs.revision(image), Some(FileRev(1)));
    Ok(())
}

#[test]
fn success_replaces_failure_unions_and_unrelated_changes_are_quiet() {
    let (dir, vfs) = project("a");
    fs::write(dir.path().join("a.typ"), "x").unwrap();
    let a = vfs.file_id("a.typ").unwrap();
    let b = vfs.file_id("b.typ").unwrap();
    let first = freeze(&vfs);
    first.source(a).unwrap();
    assert_eq!(
        vfs.validate_read_set(first.as_ref(), Success).unwrap(),
        Valid
    );
    let second = freeze(&vfs);
    assert!(second.file(b).is_err());
    assert_eq!(
        vfs.validate_read_set(second.as_ref(), Failure).unwrap(),
        Valid
    );
    assert!(vfs.is_dependency(a) && vfs.is_dependency(b));
    fs::write(dir.path().join("b.typ"), "new").unwrap();
    let next = vfs.refresh_paths(["b.typ"]);
    assert_eq!(next.r#gen, 1);
    assert!(second.source(b).is_err());
    let third = freeze(&vfs);
    assert_eq!(third.source(b).unwrap().text(), "new");
    assert_eq!(
        vfs.validate_read_set(third.as_ref(), Success).unwrap(),
        Valid
    );
    assert!(!vfs.is_dependency(a));
    fs::write(dir.path().join("a.typ"), "other").unwrap();
    assert_eq!(vfs.refresh_paths(["a.typ"]), next);
    assert_eq!(vfs.source(a).unwrap().1.text(), "other");
    assert_eq!(vfs.apply_edit(txn(a, 1, 0..0, "!")).unwrap(), next);
}

#[test]
fn failed_read_creation_conflicts_before_first_dependency_commit() {
    let (dir, vfs) = project("");
    let id = virtual_id(VirtualRoot::Project, "missing/data.bin");
    let world = freeze(&vfs);
    assert!(matches!(world.file(id), Err(FileError::NotFound(_))));
    fs::create_dir(dir.path().join("missing")).unwrap();
    fs::write(dir.path().join("missing/data.bin"), [0xff, 1, 2]).unwrap();
    assert!(world.file(id).is_err());
    let result = vfs.validate_read_set(world.as_ref(), Failure).unwrap();
    assert_eq!(result, Conflict(vfs.build_id()));
    assert_eq!(vfs.build_id().r#gen, 1);
    assert!(!vfs.is_dependency(id));
    let current = freeze(&vfs);
    assert_eq!(current.file(id).unwrap().as_slice(), &[0xff, 1, 2]);
    assert!(matches!(current.source(id), Err(FileError::InvalidUtf8)));
    assert_eq!(
        vfs.validate_read_set(current.as_ref(), Failure).unwrap(),
        Valid
    );
    assert!(vfs.is_dependency(id));
}

#[test]
fn rename_both_ends_delete_and_rescan_restore_binary() {
    let (dir, vfs) = project("");
    fs::write(dir.path().join("old.bin"), [0xff]).unwrap();
    let a = vfs.file_id("old.bin").unwrap();
    let b = vfs.file_id("new.bin").unwrap();
    let world = freeze(&vfs);
    world.file(a).unwrap();
    assert!(world.file(b).is_err());
    vfs.validate_read_set(world.as_ref(), Failure).unwrap();
    fs::rename(dir.path().join("old.bin"), dir.path().join("new.bin")).unwrap();
    assert_eq!(vfs.refresh_paths(["old.bin", "new.bin"]).r#gen, 1);
    let changed = freeze(&vfs);
    assert!(changed.file(a).is_err());
    assert_eq!(changed.file(b).unwrap().as_slice(), &[0xff]);
    fs::remove_file(dir.path().join("new.bin")).unwrap();
    assert_eq!(vfs.rescan().r#gen, 2);
    fs::write(dir.path().join("new.bin"), [0xaa]).unwrap();
    assert_eq!(vfs.rescan().r#gen, 3);
    assert_eq!(vfs.rescan().r#gen, 3);
}

#[test]
fn clean_snapshot_pins_verified_text_without_disk_access() -> Result<(), VfsError> {
    let (dir, vfs) = project("old");
    let id = vfs.main();
    let path = dir.path().join("main.typ");
    let expected = ReloadedFile {
        rev: FileRev(0),
        text: "old".into(),
        digest: *blake3::hash(b"old").as_bytes(),
    };
    fs::write(&path, "new")?;
    assert_eq!(vfs.current_clean_snapshot(id), Some(expected.clone()));
    fs::remove_file(&path)?;
    vfs.0.state.lock().records.get_mut(&id).unwrap().stable = false;
    assert_eq!(vfs.current_clean_snapshot(id), Some(expected));

    vfs.rescan();
    assert!(vfs.current_clean_snapshot(id).is_none());
    fs::write(&path, [0xff])?;
    vfs.rescan();
    assert!(vfs.current_clean_snapshot(id).is_none());

    let unopened = virtual_id(VirtualRoot::Project, "unopened.typ");
    fs::write(dir.path().join("unopened.typ"), "on disk")?;
    assert!(vfs.current_clean_snapshot(unopened).is_none());
    assert!(vfs.revision(unopened).is_none());
    Ok(())
}

#[test]
fn rescan_recovers_same_length_missed_event_once() -> Result<(), VfsError> {
    let (dir, vfs) = project("old");
    let id = vfs.main();
    let build = vfs.build_id();
    let file_signals = vfs.subscribe_file_state();
    let build_signals = vfs.subscribe();
    fs::write(dir.path().join("main.typ"), "new")?;
    let rescanned = vfs.rescan();
    assert_eq!(rescanned.r#gen, build.r#gen + 1);
    assert_eq!(
        vfs.current_clean_snapshot(id),
        Some(ReloadedFile {
            rev: FileRev(1),
            text: "new".into(),
            digest: *blake3::hash(b"new").as_bytes(),
        })
    );
    assert_eq!(file_signals.try_recv(), Ok(()));
    assert_eq!(build_signals.try_recv(), Ok(()));
    assert_eq!(vfs.rescan(), rescanned);
    assert_eq!(vfs.revision(id), Some(FileRev(1)));
    assert!(file_signals.is_empty());
    assert!(build_signals.is_empty());
    vfs.apply_edit(txn(id, 1, 0..0, "edited "))?;
    assert!(vfs.current_clean_snapshot(id).is_none());
    Ok(())
}

#[test]
fn refreshed_non_typ_text_survives_asset_eviction_and_accepts_edits() -> Result<(), VfsError> {
    let (dir, vfs) = project("");
    let path = dir.path().join("notes.txt");
    fs::write(&path, "old")?;
    let id = vfs.file_id("notes.txt")?;
    vfs.evict_binary_assets(0);
    assert!(vfs.current_clean_snapshot(id).is_none());
    assert_eq!(vfs.0.assets.lock().bytes, 0);
    assert_eq!(vfs.source(id)?.1.text(), "old");

    fs::write(&path, "新")?;
    let build = vfs.build_id();
    let file_signals = vfs.subscribe_file_state();
    assert_eq!(vfs.rescan(), build);
    assert_eq!(file_signals.try_recv(), Ok(()));
    vfs.evict_binary_assets(0);
    fs::remove_file(path)?;
    assert_eq!(
        vfs.current_clean_snapshot(id),
        Some(ReloadedFile {
            rev: FileRev(1),
            text: "新".into(),
            digest: *blake3::hash("新".as_bytes()).as_bytes(),
        })
    );
    assert_eq!(vfs.apply_edit(txn(id, 1, 3..3, "!"))?, build);
    assert_eq!(vfs.source(id)?.1.text(), "新!");
    Ok(())
}

#[test]
fn rescan_restores_previously_open_text_after_confirmed_deletion() -> Result<(), VfsError> {
    let (dir, vfs) = project("");
    let path = dir.path().join("notes.txt");
    fs::write(&path, "old")?;
    let id = vfs.file_id("notes.txt")?;
    assert_eq!(vfs.source(id)?.1.text(), "old");

    fs::remove_file(&path)?;
    let build = vfs.build_id();
    assert_eq!(vfs.rescan(), build);
    assert_eq!(vfs.revision(id), Some(FileRev(1)));
    assert!(vfs.current_clean_snapshot(id).is_none());
    assert!(vfs.0.current(id).was_text());
    assert!(!vfs.0.current(id).has_text());

    fs::write(&path, "restored")?;
    assert_eq!(vfs.rescan(), build);
    vfs.evict_binary_assets(0);
    assert_eq!(
        vfs.current_clean_snapshot(id),
        Some(ReloadedFile {
            rev: FileRev(2),
            text: "restored".into(),
            digest: *blake3::hash(b"restored").as_bytes(),
        })
    );
    assert_eq!(vfs.apply_edit(txn(id, 2, 8..8, "!"))?, build);
    assert_eq!(vfs.source(id)?.1.text(), "restored!");
    Ok(())
}

#[test]
fn rescan_caches_binary_replacing_previously_open_text_as_an_asset() -> Result<(), VfsError> {
    let (dir, vfs) = project("");
    let path = dir.path().join("notes.txt");
    fs::write(&path, "old")?;
    let id = vfs.file_id("notes.txt")?;
    assert_eq!(vfs.source(id)?.1.text(), "old");
    vfs.evict_binary_assets(0);

    // A recognizably binary payload may still be entirely valid UTF-8.
    let binary = b"%PDF-1.7\n";
    fs::write(&path, binary)?;
    vfs.rescan();
    assert!(vfs.0.current(id).raw_asset());
    assert!(vfs.current_clean_snapshot(id).is_none());
    let digest = blake3::hash(binary);
    assert_eq!(
        vfs.0
            .assets
            .lock()
            .peek(digest)
            .as_ref()
            .map(Bytes::as_slice),
        Some(binary.as_slice())
    );
    vfs.evict_binary_assets(0);
    assert!(vfs.0.assets.lock().peek(digest).is_none());
    assert!(vfs.current_clean_snapshot(id).is_none());
    Ok(())
}

#[test]
fn rescan_leaves_a_restored_unopened_binary_detached() -> Result<(), VfsError> {
    let (dir, vfs) = project("");
    let id = vfs.file_id("asset.bin")?;
    assert!(!vfs.0.current(id).has_text());
    assert!(!vfs.0.current(id).was_text());
    let payload = [0xff, 0, 0xff];
    fs::write(dir.path().join("asset.bin"), payload)?;
    vfs.rescan();
    assert!(vfs.0.current(id).raw_asset());
    vfs.evict_binary_assets(0);
    assert!(vfs.current_clean_snapshot(id).is_none());
    assert_eq!(freeze(&vfs).file(id)?.as_slice(), &payload);
    Ok(())
}

#[test]
fn explicit_reload_publishes_clean_text_and_bumps_build_outside_read_set() -> Result<(), VfsError> {
    let (dir, vfs) = project("");
    let path = dir.path().join("notes.txt");
    fs::write(&path, "old")?;
    let id = vfs.file_id("notes.txt")?;
    vfs.source(id)?;
    let build = vfs.apply_edit(txn(id, 0, 0..3, "mine"))?;
    fs::write(&path, "\u{feff}新\r\n")?;
    assert_eq!(vfs.rescan(), build);
    assert!(vfs.has_conflict(id));
    let files = vfs.subscribe_file_state();
    let builds = vfs.subscribe();
    let reloaded = vfs.reload_from_disk(id)?;
    assert_eq!(
        reloaded,
        ReloadedFile {
            rev: FileRev(2),
            text: "\u{feff}新\r\n".into(),
            digest: *blake3::hash("\u{feff}新\r\n".as_bytes()).as_bytes(),
        }
    );
    assert_eq!(vfs.current_clean_snapshot(id), Some(reloaded));
    assert!(!vfs.is_dirty(id));
    assert!(!vfs.has_conflict(id));
    assert_eq!(vfs.build_id().r#gen, build.r#gen + 1);
    assert_eq!(files.try_recv(), Ok(()));
    assert_eq!(builds.try_recv(), Ok(()));
    assert!(files.is_empty());
    assert!(builds.is_empty());
    vfs.apply_edit(txn(id, 2, 0..0, "edited "))?;
    Ok(())
}

#[test]
fn failed_explicit_reload_preserves_dirty_conflict_and_signals() -> Result<(), VfsError> {
    let (dir, vfs) = project("old");
    let id = vfs.main();
    let path = dir.path().join("main.typ");
    let build = vfs.apply_edit(txn(id, 0, 0..3, "mine"))?;
    fs::remove_file(&path)?;
    vfs.rescan();
    let files = vfs.subscribe_file_state();
    let builds = vfs.subscribe();
    assert!(matches!(
        vfs.reload_from_disk(id),
        Err(VfsError::File(FileError::NotFound(_)))
    ));
    fs::write(&path, [0xff])?;
    assert!(matches!(
        vfs.reload_from_disk(id),
        Err(VfsError::File(FileError::InvalidUtf8))
    ));
    assert!(vfs.is_dirty(id));
    assert!(vfs.has_conflict(id));
    assert_eq!(vfs.revision(id), Some(FileRev(1)));
    assert_eq!(vfs.source(id)?.1.text(), "mine");
    assert_eq!(vfs.build_id(), build);
    assert!(files.is_empty());
    assert!(builds.is_empty());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn explicit_reload_rejects_retargeting_into_another_tracked_alias_group() -> Result<(), VfsError> {
    let (dir, vfs) = project("");
    let root = dir.path();
    fs::create_dir(root.join("first"))?;
    fs::create_dir(root.join("second"))?;
    fs::write(root.join("first/notes.typ"), "old")?;
    fs::write(root.join("second/notes.typ"), "new")?;
    directory_link(root, Path::new("alias"), Path::new("first"))?;
    let id = vfs.file_id("alias/notes.typ")?;
    let target = vfs.file_id("second/notes.typ")?;
    vfs.apply_edit(txn(id, 0, 0..3, "keep first"))?;
    let build = vfs.apply_edit(txn(target, 0, 0..3, "keep second"))?;
    let files = vfs.subscribe_file_state();
    #[cfg(unix)]
    fs::remove_file(root.join("alias"))?;
    #[cfg(windows)]
    fs::remove_dir(root.join("alias"))?;
    directory_link(root, Path::new("alias"), Path::new("second"))?;
    assert!(matches!(vfs.reload_from_disk(id), Err(VfsError::Conflict)));
    assert_eq!(vfs.build_id(), build);
    assert_eq!(vfs.revision(id), Some(FileRev(1)));
    assert_eq!(vfs.revision(target), Some(FileRev(1)));
    assert_eq!(vfs.source(id)?.1.text(), "keep first");
    assert_eq!(vfs.source(target)?.1.text(), "keep second");
    assert!(vfs.is_dirty(id));
    assert!(vfs.is_dirty(target));
    assert!(files.is_empty());
    Ok(())
}

#[test]
fn dirty_disk_conflict_blocks_save_and_discard_restores_disk() {
    let (dir, vfs) = project("old");
    let id = vfs.main();
    let build = vfs.apply_edit(txn(id, 0, 0..3, "mine")).unwrap();
    fs::write(dir.path().join("main.typ"), "external").unwrap();
    assert_eq!(vfs.rescan(), build);
    assert!(vfs.has_conflict(id) && vfs.is_dirty(id));
    assert_eq!(freeze(&vfs).source(id).unwrap().text(), "mine");
    assert!(matches!(
        vfs.save_async(id).unwrap().recv().unwrap(),
        Err(VfsError::Conflict)
    ));
    assert!(vfs.discard(id, FileRev(0)).is_err());
    assert_eq!(vfs.discard(id, FileRev(1)).unwrap().r#gen, 2);
    assert_eq!(vfs.source(id).unwrap().1.text(), "external");
    assert!(!vfs.has_conflict(id) && !vfs.is_dirty(id));
}

#[test]
fn self_save_does_not_bump_revision_or_build() {
    let (dir, vfs) = project("abc");
    let id = vfs.main();
    let build = vfs.apply_edit(txn(id, 0, 0..0, "新")).unwrap();
    let world = freeze(&vfs);
    world.source(id).unwrap();
    assert_eq!(
        vfs.save_async(id)
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap(),
        FileRev(1)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("main.typ")).unwrap(),
        "新abc"
    );
    assert_eq!(vfs.refresh_paths(["main.typ"]), build);
    assert!(!vfs.is_dirty(id));
    assert_eq!(vfs.revision(id), Some(FileRev(1)));
    assert_eq!(
        vfs.validate_read_set(world.as_ref(), Success).unwrap(),
        Valid
    );
}

#[test]
fn native_watcher_recovers_a_missing_main() {
    let dir = tempdir().unwrap();
    let vfs = Vfs::new(ProjectConfig::new(dir.path(), "main.typ")).unwrap();
    let _guard = vfs.watch().unwrap();
    let rx = vfs.subscribe();
    assert!(freeze(&vfs).source(vfs.main()).is_err());
    fs::write(dir.path().join("main.typ"), "created").unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(vfs.source(vfs.main()).unwrap().1.text(), "created");
}

#[test]
fn real_multifile_compile_uses_unsaved_source_inputs_and_embedded_fonts() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.typ"),
        "#sys.inputs.title\n#include \"chapter.typ\"",
    )
    .unwrap();
    fs::write(dir.path().join("chapter.typ"), "hello").unwrap();
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    config.inputs.insert("title".into(), "Book".into());
    let vfs = Vfs::new(config).unwrap();
    let world = freeze(&vfs);
    assert!(world.font(usize::MAX).is_none());
    assert!(world.today(None).is_some());
    let first = typst::compile::<PagedDocument>(world.upcast())
        .output
        .unwrap();
    assert_eq!(first.pages().len(), 1);
    assert_eq!(
        vfs.validate_read_set(world.as_ref(), Success).unwrap(),
        Valid
    );
    let chapter = vfs.file_id("chapter.typ").unwrap();
    assert!(vfs.is_dependency(chapter));
    vfs.apply_edit(txn(chapter, 0, 5..5, "\n#pagebreak()\nWorld"))
        .unwrap();
    let second = freeze(&vfs);
    assert_eq!(world.main(), second.main());
    let doc = typst::compile::<PagedDocument>(second.upcast())
        .output
        .unwrap();
    assert_eq!(doc.pages().len(), 2);
    assert_eq!(second.source_map()[&chapter].rev, FileRev(1));
    assert_eq!(world.source(chapter).unwrap().text(), "hello");
    assert_eq!(
        vfs.validate_read_set(second.as_ref(), Success).unwrap(),
        Valid
    );
}

#[test]
fn package_and_project_files_stay_distinct_and_epochs_are_isolated() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.typ"), "project").unwrap();
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    let data = dir.path().join("data");
    let package = data.join("preview/sample/1.0.0");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("main.typ"), "package").unwrap();
    config.package_path = Some(data);
    let vfs = Vfs::new(config.clone()).unwrap();
    let id = virtual_id(
        VirtualRoot::Package("@preview/sample:1.0.0".parse().unwrap()),
        "main.typ",
    );
    let world = freeze(&vfs);
    assert_eq!(world.source(id).unwrap().text(), "package");
    assert_eq!(world.source(world.main()).unwrap().text(), "project");
    assert!(vfs.apply_edit(txn(id, 0, 0..0, "x")).is_err());
    let second = Vfs::new(config).unwrap();
    assert_ne!(
        vfs.build_id().project_epoch,
        second.build_id().project_epoch
    );
    assert!(matches!(
        second.validate_read_set(world.as_ref(), Success),
        Err(ServiceError::Stale)
    ));
    assert!(vfs.file_id("../escape.typ").is_err());
}

#[test]
fn offline_missing_local_package_recovers_on_install() {
    let dir = tempdir().unwrap();
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    config.package_path = Some(dir.path().join("data"));
    let vfs = Vfs::new(config).unwrap();
    let id = virtual_id(
        VirtualRoot::Package("@local/book:1.0.0".parse().unwrap()),
        "typst.toml",
    );
    let world = freeze(&vfs);
    assert!(matches!(world.file(id), Err(FileError::Package(_))));
    assert_eq!(
        vfs.validate_read_set(world.as_ref(), Failure).unwrap(),
        Valid
    );
    let package = dir.path().join("data/local/book/1.0.0");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("typst.toml"), "installed").unwrap();
    assert_eq!(vfs.refresh_paths([&package]).r#gen, 1);
    assert_eq!(freeze(&vfs).file(id).unwrap().as_slice(), b"installed");
    assert!(world.file(id).is_err());
}

#[test]
fn preview_download_is_deduplicated_nonblocking_and_invalidates_failure() {
    struct Controlled {
        started: Sender<()>,
        release: Receiver<()>,
    }
    impl typst_kit::downloader::Downloader for Controlled {
        fn stream(
            &self,
            _: &dyn std::any::Any,
            _: &str,
        ) -> io::Result<(Option<usize>, Box<dyn io::Read>)> {
            self.started.send(()).map_err(io::Error::other)?;
            self.release
                .recv_timeout(Duration::from_secs(5))
                .map_err(io::Error::other)?;
            // Gzip-compressed USTAR fixture, single main.typ containing "installed".
            let archive: Vec<u8> = vec![
                31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 237, 207, 49, 10, 131, 64, 16, 5, 208, 57, 74,
                78, 32, 187, 176, 184, 231, 17, 146, 66, 80, 9, 137, 41, 114, 251, 44, 54, 1, 123,
                3, 193, 247, 154, 63, 252, 230, 51, 243, 48, 46, 221, 250, 190, 199, 129, 82, 211,
                151, 178, 101, 179, 207, 148, 114, 254, 222, 91, 95, 75, 174, 113, 73, 241, 3, 175,
                231, 58, 60, 218, 100, 156, 211, 184, 180, 255, 167, 233, 118, 13, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 254, 201, 7, 173, 61, 134, 63, 0, 40, 0, 0,
            ];
            Ok((Some(archive.len()), Box::new(io::Cursor::new(archive))))
        }
    }

    let dir = tempdir().unwrap();
    let mut config = ProjectConfig::new(dir.path(), "main.typ");
    config.package_path = Some(dir.path().join("packages"));
    config.package_cache_path = Some(dir.path().join("cache"));
    let (started, calls) = bounded(2);
    let (finish, release) = bounded(1);
    let vfs = Vfs::with_downloader(config, Controlled { started, release }).unwrap();
    let wake = vfs.subscribe();
    let package = VirtualRoot::Package("@preview/book:1.0.0".parse().unwrap());
    let main = virtual_id(package.clone(), "main.typ");
    let manifest = virtual_id(package, "typst.toml");
    let old = freeze(&vfs);
    assert!(matches!(old.source(main), Err(FileError::Package(_))));
    calls.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(old.file(manifest).is_err());
    assert_eq!(vfs.validate_read_set(old.as_ref(), Failure).unwrap(), Valid);
    finish.send(()).unwrap();
    wake.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(vfs.build_id().r#gen, 1);
    assert_eq!(freeze(&vfs).source(main).unwrap().text(), "installed");
    assert!(old.file(main).is_err());
    assert!(calls.is_empty());
}

#[test]
fn unrelated_edit_before_a_lazy_read_does_not_invalidate_the_build() {
    let (dir, vfs) = project("main");
    fs::write(dir.path().join("notes.typ"), "a").unwrap();
    fs::write(dir.path().join("chapter.typ"), "b").unwrap();
    let notes = vfs.file_id("notes.typ").unwrap();
    let world = freeze(&vfs);
    let chapter = virtual_id(VirtualRoot::Project, "chapter.typ");
    let build = vfs.apply_edit(txn(notes, 0, 0..1, "unrelated")).unwrap();
    assert_eq!(world.build_id(), build);
    assert_eq!(world.source(chapter).unwrap().text(), "b");
    assert_eq!(
        vfs.validate_read_set(world.as_ref(), Success).unwrap(),
        Valid
    );
    assert!(vfs.is_dependency(chapter));
}

#[test]
fn watcher_follows_missing_external_package_parent() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let packages = tempdir()?;
    check_external_package_watch(dir.path(), packages.path())
}

fn check_external_package_watch(
    project_root: &Path,
    configured_parent: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut config = ProjectConfig::new(project_root, "main.typ");
    let root = Path::new("missing/packages");
    config.package_path = Some(configured_parent.join(root));
    let vfs = Vfs::with_system_fonts(config, false)?;
    let root = canonical_root(configured_parent)?.join(root);
    assert_eq!(vfs.0.packages.directories().next(), Some(root.as_path()));
    let _watch = vfs.watch()?;
    let id = virtual_id(
        VirtualRoot::Package(
            "@local/sample:1.0.0"
                .parse()
                .expect("valid test package spec"),
        ),
        "lib.typ",
    );
    let world = freeze(&vfs);
    assert!(matches!(world.source(id), Err(FileError::Package(_))));
    assert_eq!(vfs.validate_read_set(world.as_ref(), Failure)?, Valid);
    let rx = vfs.subscribe();
    let package = root.join("local/sample/1.0.0");
    fs::create_dir_all(&package)?;
    let source = package.join("lib.typ");
    fs::write(&source, "created")?;
    rx.recv_timeout(Duration::from_secs(5))?;
    let installed = freeze(&vfs);
    assert_eq!(installed.source(id)?.text(), "created");
    assert_eq!(vfs.validate_read_set(installed.as_ref(), Success)?, Valid);

    fs::write(&source, "updated package")?;
    rx.recv_timeout(Duration::from_secs(5))?;
    assert_eq!(freeze(&vfs).source(id)?.text(), "updated package");
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn project_paths_accept_an_aliased_parent() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let base = canonical_root(dir.path())?;
    let parent = base.join("workspace");
    fs::create_dir(&parent)?;
    directory_link(&base, Path::new("alias"), Path::new("workspace"))?;
    check_project_paths_through_alias(&parent, &base.join("alias"))
}

#[cfg(windows)]
#[test]
fn project_paths_accept_a_windows_short_parent() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::windows::process::CommandExt;

    let dir = tempdir()?;
    let base = canonical_root(dir.path())?;
    let long_name = "TypeditorLongWorkspace";
    let parent = base.join(long_name);
    fs::create_dir(&parent)?;
    let output = std::process::Command::new("cmd.exe")
        .current_dir(&parent)
        .args(["/D", "/C"])
        .raw_arg("for %I in (.) do @echo %~snxI")
        .creation_flags(0x0800_0000)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let short_name = std::str::from_utf8(&output.stdout)?.trim();
    if short_name.eq_ignore_ascii_case(long_name) {
        eprintln!("8.3 names are disabled for {}", parent.display());
        return Ok(());
    }
    assert!(short_name.is_ascii() && (1..=8).contains(&short_name.len()));
    let alias = base.join(short_name);
    eprintln!(
        "Windows 8.3 alias {} resolves to {}",
        alias.display(),
        parent.display()
    );
    check_project_paths_through_alias(&parent, &alias)
}

#[cfg(any(unix, windows))]
fn check_project_paths_through_alias(
    parent: &Path,
    alias_parent: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let project = parent.join("project");
    let aliased_project = alias_parent.join("project");
    assert_ne!(project, aliased_project);
    fs::create_dir_all(project.join("chapters"))?;
    assert_eq!(canonical_root(&aliased_project)?, project);
    fs::create_dir(parent.join("external"))?;
    directory_link(parent, Path::new("project/escape"), Path::new("external"))?;
    directory_link(
        parent,
        Path::new("project/legal"),
        Path::new("project/chapters"),
    )?;
    fs::write(project.join("main.typ"), "main")?;
    fs::write(project.join("notes.typ"), "original")?;
    fs::write(project.join("chapters/intro.typ"), "intro")?;
    fs::write(parent.join("external/secret.typ"), "external")?;
    let config = ProjectConfig::new(&project, "main.typ");
    let vfs = Vfs::with_system_fonts(config, false)?;

    assert_eq!(
        vfs.inspect_for_editor(aliased_project.join("main.typ"), 4)?,
        FileKindCheck::Text { bytes: 4 }
    );
    assert_eq!(vfs.file_id(aliased_project.join("main.typ"))?, vfs.main());
    #[cfg(windows)]
    assert_eq!(
        vfs.file_id(aliased_project.join("main.typ").canonicalize()?)?,
        vfs.main()
    );
    for relative in [
        "missing/nested/new.typ",
        "legal/intro.typ",
        "legal/missing/new.typ",
    ] {
        let id = virtual_id(VirtualRoot::Project, relative);
        assert_eq!(vfs.file_id(relative)?, id);
        assert_eq!(vfs.file_id(aliased_project.join(relative))?, id);
    }
    let legal = vfs.file_id(aliased_project.join("legal/intro.typ"))?;
    assert_eq!(vfs.source(legal)?.1.text(), "intro");
    #[cfg(unix)]
    fs::remove_file(project.join("legal"))?;
    #[cfg(windows)]
    fs::remove_dir(project.join("legal"))?;
    directory_link(parent, Path::new("project/legal"), Path::new("external"))?;
    vfs.refresh_paths([aliased_project.join("legal")]);
    assert!(matches!(vfs.source(legal), Err(FileError::AccessDenied)));
    for relative in ["escape/secret.typ", "escape/missing/new.typ"] {
        let path = aliased_project.join(relative);
        assert!(matches!(
            vfs.inspect_for_editor(&path, 64),
            Err(VfsError::InvalidPath(_))
        ));
        assert!(matches!(vfs.file_id(&path), Err(VfsError::InvalidPath(_))));
    }

    let notes = vfs.file_id("notes.typ")?;
    let main = vfs.main();
    assert_eq!(vfs.source(main)?.1.text(), "main");
    let builds = vfs.subscribe();
    let files = vfs.subscribe_file_state();
    let build = vfs.build_id();
    let notes_path = project.join("notes.typ");
    let aliased_notes = aliased_project.join("notes.typ");
    fs::write(project.join("main.typ"), "changed dependency")?;
    fs::write(&notes_path, "updated notes")?;
    assert_eq!(vfs.refresh_paths([&aliased_notes]), build);
    files.try_recv()?;
    assert!(builds.is_empty());
    let (rev, source) = vfs.source(notes)?;
    assert_eq!(source.text(), "updated notes");
    assert_eq!(vfs.source(main)?.1.text(), "main");

    assert_eq!(
        vfs.apply_edit(txn(notes, rev.0, 0..source.text().len(), "mine"))?,
        build
    );
    for disk in ["external change", "updated notes"] {
        fs::write(&notes_path, disk)?;
        assert_eq!(vfs.refresh_paths([&aliased_notes]), build);
        files.try_recv()?;
        assert!(builds.is_empty());
        assert_eq!(vfs.has_conflict(notes), disk != "updated notes");
        assert_eq!(vfs.source(notes)?.1.text(), "mine");
    }
    assert_eq!(
        vfs.refresh_paths([aliased_project.join("main.typ")]).r#gen,
        build.r#gen + 1
    );
    assert_eq!(vfs.source(main)?.1.text(), "changed dependency");
    drop(vfs);

    check_external_package_watch(&project, alias_parent)
}

#[cfg(unix)]
#[test]
fn symlink_alias_overlay_and_external_escape_are_distinct() {
    use std::os::unix::fs::symlink;
    let (dir, vfs) = project("x");
    let other = tempdir().unwrap();
    symlink("main.typ", dir.path().join("alias.typ")).unwrap();
    symlink(other.path(), dir.path().join("outside")).unwrap();
    fs::write(other.path().join("external.typ"), "external").unwrap();
    assert!(vfs.inspect_for_editor("outside/external.typ", 64).is_err());
    assert_eq!(
        vfs.inspect_for_editor("alias.typ", 1).unwrap(),
        FileKindCheck::Text { bytes: 1 }
    );
    let alias = vfs.file_id("alias.typ").unwrap();
    let next = vfs.apply_edit(txn(alias, 0, 0..1, "x2")).unwrap();
    assert_eq!(next.r#gen, 1);
    assert_eq!(freeze(&vfs).source(vfs.main()).unwrap().text(), "x2");
    assert!(vfs.file_id("outside/missing.typ").is_err());
    let escape = virtual_id(VirtualRoot::Project, "outside/missing.typ");
    assert!(matches!(
        freeze(&vfs).file(escape),
        Err(FileError::AccessDenied)
    ));
}

#[test]
fn new_file_overlay_can_save_without_changing_generation() {
    let (dir, vfs) = project("main");
    let new = vfs.file_id("new.typ").unwrap();
    let initial = freeze(&vfs);
    assert!(initial.source(new).is_err());
    vfs.validate_read_set(initial.as_ref(), Failure).unwrap();
    let target = vfs.apply_edit(txn(new, 0, 0..0, "created")).unwrap();
    assert_eq!(freeze(&vfs).source(new).unwrap().text(), "created");
    vfs.save_async(new).unwrap().recv().unwrap().unwrap();
    assert_eq!(vfs.rescan(), target);
    assert_eq!(
        fs::read_to_string(dir.path().join("new.typ")).unwrap(),
        "created"
    );
    assert!(initial.source(new).is_err());
}

#[test]
fn newly_discovered_alias_cannot_overwrite_a_dirty_disk_conflict() {
    let (dir, vfs) = project("old");
    let id = vfs.main();
    vfs.apply_edit(txn(id, 0, 0..3, "mine")).unwrap();
    let path = dir.path().join("main.typ");
    fs::write(&path, "external").unwrap();
    let alias = FileId::unique(id.get().clone());
    assert_eq!(vfs.source(alias).unwrap().1.text(), "mine");
    assert!(vfs.has_conflict(alias));
    assert!(matches!(
        vfs.save_async(alias).unwrap().recv().unwrap(),
        Err(VfsError::Conflict)
    ));
    assert_eq!(fs::read_to_string(path).unwrap(), "external");
}

#[test]
fn frozen_date_handles_offsets_and_bounds_without_changing_local_time() {
    let (_dir, vfs) = project("");
    let world = freeze(&vfs);
    let local = world.today(None).unwrap();
    for hours in [-23, -8, 0, 8, 23] {
        let offset = Some(time::Duration::hours(hours).into());
        let date = world.today(offset).unwrap();
        assert_eq!(world.today(offset), Some(date));
    }
    assert!(
        world
            .today(Some(time::Duration::hours(24).into()))
            .is_none()
    );
    assert!(
        world
            .today(Some(time::Duration::hours(-24).into()))
            .is_none()
    );
    assert_eq!(world.today(None), Some(local));
}

#[test]
fn open_non_dependency_disk_writes_wake_only_file_state() -> Result<(), Box<dyn std::error::Error>>
{
    let (dir, vfs) = project("Main");
    let path = dir.path().join("notes.typ");
    fs::write(&path, "old")?;
    let id = vfs.file_id("notes.typ")?;
    let _guard = vfs.watch()?;
    let builds = vfs.subscribe();
    let files = vfs.subscribe_file_state();
    let slow = vfs.subscribe_file_state();
    let build = vfs.build_id();
    assert_eq!(slow.capacity(), Some(1));
    fs::write(&path, "first update")?;
    files.recv_timeout(Duration::from_secs(5))?;
    let (rev, source) = vfs.source(id)?;
    assert_eq!(source.text(), "first update");
    assert!(rev > FileRev(0));
    fs::write(&path, "second update")?;
    files.recv_timeout(Duration::from_secs(5))?;
    assert_eq!(vfs.source(id)?.1.text(), "second update");
    assert_eq!(slow.len(), 1);
    assert_eq!(vfs.build_id(), build);
    assert!(builds.is_empty());
    Ok(())
}

#[test]
fn dirty_conflicts_signal_distinct_disk_versions_and_restoration()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("Main");
    let path = dir.path().join("notes.typ");
    fs::write(&path, "original")?;
    let id = vfs.file_id("notes.typ")?;
    let build = vfs.apply_edit(txn(id, 0, 0..8, "mine"))?;
    let files = vfs.subscribe_file_state();
    let builds = vfs.subscribe();
    for disk in ["external", "another", "original"] {
        fs::write(&path, disk)?;
        assert_eq!(vfs.refresh_paths([&path]), build);
        files.try_recv()?;
        assert!(builds.is_empty());
        assert_eq!(vfs.has_conflict(id), disk != "original");
        assert_eq!(vfs.source(id)?.1.text(), "mine");
        vfs.refresh_paths([&path]);
        assert!(files.is_empty());
    }
    Ok(())
}

#[test]
fn closing_clean_tab_drops_payload_preserves_pins_and_fences_old_revisions()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, vfs) = project("Main");
    let path = dir.path().join("notes.typ");
    fs::write(&path, "first")?;
    let notes = vfs.file_id("notes.typ")?;
    let build = vfs.build_id();
    let old = Arc::downgrade(&vfs.0.current(notes));
    let world = freeze(&vfs);
    vfs.release_clean(notes);
    vfs.release_clean(vfs.main());
    assert_eq!(vfs.revision(notes), None);
    assert_eq!(vfs.revision(vfs.main()), Some(FileRev(0)));
    assert_eq!(vfs.build_id(), build);
    fs::write(&path, "second")?;
    assert_eq!(world.source(notes)?.text(), "first");
    drop(world);
    assert!(old.upgrade().is_none());
    let (rev, source) = vfs.source(notes)?;
    assert!(rev > FileRev(0));
    assert_eq!(source.text(), "second");
    assert!(vfs.apply_edit(txn(notes, 0, 0..0, "stale")).is_err());
    vfs.apply_edit(txn(notes, rev.0, 0..6, "mine"))?;
    vfs.release_clean(notes);
    assert!(vfs.is_dirty(notes));
    assert_eq!(vfs.source(notes)?.1.text(), "mine");
    Ok(())
}
