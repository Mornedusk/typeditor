use crate::LatexExportRequest;
use crate::engine::{ExportError, ExportPreview, checkpoint, output::error};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub(super) struct Plan {
    pub preview: ExportPreview,
    pub bib_inputs: Vec<PathBuf>,
    pub bib_name: Option<String>,
    pub images: BTreeMap<String, PathBuf>,
}

fn portable_name(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|ch| ch.is_control() || "/\\:<>\"|?*".contains(ch))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn bundle_name(name: &str) -> bool {
    // The tilde is active in TeX and also appears in generated DOS aliases.
    portable_name(name) && !name.contains(['%', '#', '$', '&', '{', '}', '^', '~'])
}

fn check_absolute(path: &Path) -> Result<(), ExportError> {
    if !path.is_absolute() {
        return Err(error(path, "expected a fully qualified path"));
    }
    for part in path.components() {
        match part {
            Component::ParentDir => return Err(error(path, "parent traversal in absolute path")),
            #[cfg(windows)]
            Component::Prefix(prefix) => match prefix.kind() {
                std::path::Prefix::Disk(_)
                | std::path::Prefix::VerbatimDisk(_)
                | std::path::Prefix::UNC(_, _)
                | std::path::Prefix::VerbatimUNC(_, _) => {}
                _ => return Err(error(path, "unsupported Windows path prefix")),
            },
            #[cfg(windows)]
            Component::Normal(name) if !name.to_str().is_some_and(portable_name) => {
                return Err(error(path, "invalid Windows path component"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn checked_metadata(path: &Path) -> Result<Option<Metadata>, ExportError> {
    match path.symlink_metadata() {
        Ok(metadata) => {
            #[cfg(windows)]
            let is_link = {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            };
            #[cfg(not(windows))]
            let is_link = metadata.is_symlink();
            if is_link {
                #[cfg(target_os = "macos")]
                if path == Path::new("/tmp") || path == Path::new("/var") {
                    let expected = Path::new("/private")
                        .join(path.strip_prefix("/").map_err(|err| error(path, err))?);
                    let target = path.read_link().map_err(|err| error(path, err))?;
                    if target == expected
                        || target == expected.strip_prefix("/").map_err(|err| error(path, err))?
                    {
                        walk(&expected, true, Missing::Reject)?;
                        return checked_metadata(&expected);
                    }
                }
                return Err(error(
                    path,
                    "symbolic links and reparse points are forbidden",
                ));
            }
            Ok(Some(metadata))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(error(path, err)),
    }
}

#[derive(Clone, Copy)]
enum Missing {
    Reject,
    Allow,
    CreateDirectories,
}

// Returns the deepest existing component, plus metadata if the full path exists.
fn walk(
    path: &Path,
    directory: bool,
    missing: Missing,
) -> Result<(PathBuf, Option<Metadata>), ExportError> {
    check_absolute(path)?;
    let mut parts = path.components().peekable();
    let mut current = PathBuf::new();
    while let Some(part) = parts.next() {
        current.push(part);
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let last = parts.peek().is_none();
        let is_dir = directory || !last;
        let mut metadata = checked_metadata(&current)?;
        if metadata.is_none() && is_dir && matches!(missing, Missing::CreateDirectories) {
            match fs::create_dir(&current) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                Err(err) => return Err(error(&current, err)),
            }
            metadata = checked_metadata(&current)?;
            if metadata.is_none() {
                return Err(error(&current, "directory disappeared during creation"));
            }
        }
        match metadata {
            Some(meta) if (is_dir && meta.is_dir()) || (!is_dir && meta.is_file()) => {
                if last {
                    return Ok((current, Some(meta)));
                }
            }
            Some(_) => {
                let reason = if is_dir {
                    "expected a directory"
                } else {
                    "expected a regular file"
                };
                return Err(error(&current, reason));
            }
            None if matches!(missing, Missing::Allow)
                || matches!(missing, Missing::CreateDirectories) && !is_dir =>
            {
                current.pop();
                return Ok((current, None));
            }
            None => return Err(error(&current, "path does not exist")),
        }
    }
    Err(error(path, "missing root directory"))
}

fn key(path: &Path) -> PathBuf {
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(name) = path.to_str() {
        return PathBuf::from(name.to_lowercase().to_uppercase());
    }
    path.to_owned()
}

fn canonical_with_missing(path: &Path, existing: &Path) -> Result<PathBuf, ExportError> {
    let mut canonical = existing
        .canonicalize()
        .map_err(|err| error(existing, err))?;
    let tail = path
        .strip_prefix(existing)
        .map_err(|err| error(path, err))?;
    if !tail.as_os_str().is_empty() {
        canonical.push(tail);
    }
    Ok(canonical)
}

#[cfg(unix)]
type FileId = (u64, u64);

#[cfg(unix)]
fn file_id(_path: &Path, metadata: &Metadata) -> Result<FileId, ExportError> {
    use std::os::unix::fs::MetadataExt;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
type FileId = (u64, [u8; 16]);

#[cfg(windows)]
fn file_id(path: &Path, _metadata: &Metadata) -> Result<FileId, ExportError> {
    use std::ffi::c_void;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};

    #[repr(C)]
    struct FileIdInfo {
        volume: u64,
        id: [u8; 16],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
    }

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ID_INFO_CLASS: i32 = 18;
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|err| error(path, err))?;
    let mut info = FileIdInfo {
        volume: 0,
        id: [0; 16],
    };
    // The handle stays open and info has the Win32 FILE_ID_INFO layout and size.
    let success = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            (&raw mut info).cast(),
            size_of::<FileIdInfo>() as u32,
        )
    };
    if success == 0 {
        return Err(error(path, std::io::Error::last_os_error()));
    }
    Ok((info.volume, info.id))
}

#[derive(Default)]
struct Paths {
    names: BTreeSet<PathBuf>,
    files: BTreeSet<FileId>,
}

impl Paths {
    fn overlaps(&self, name: &Path, id: Option<FileId>) -> bool {
        name.ancestors().any(|path| self.names.contains(path))
            || self
                .names
                .range(name.to_owned()..)
                .next()
                .is_some_and(|next| next.starts_with(name))
            || id.is_some_and(|id| self.files.contains(&id))
    }

    fn insert(&mut self, name: PathBuf, id: Option<FileId>) {
        self.names.insert(name);
        self.files.extend(id);
    }
}

fn identity(path: &Path, missing: Missing) -> Result<(PathBuf, Option<FileId>), ExportError> {
    let (existing, metadata) = walk(path, false, missing)?;
    let name = key(&canonical_with_missing(path, &existing)?);
    let id = metadata
        .as_ref()
        .map(|meta| file_id(path, meta))
        .transpose()?;
    Ok((name, id))
}

fn source_path(root: &Path, relative: &Path) -> Result<PathBuf, ExportError> {
    if relative.as_os_str().is_empty()
        || relative.components().any(|part| {
            !matches!(part, Component::Normal(name) if name.to_str().is_some_and(bundle_name))
        })
    {
        return Err(error(relative, "expected a normalized portable bundle path"));
    }
    Ok(root.join(relative))
}

fn source_missing(overridden: bool) -> Missing {
    if overridden {
        Missing::Allow
    } else {
        Missing::Reject
    }
}

fn register_input(
    root: &Path,
    relative: &Path,
    overridden: bool,
    aliases: &mut BTreeMap<PathBuf, PathBuf>,
    inputs: &mut Paths,
) -> Result<(), ExportError> {
    let source = source_path(root, relative)?;
    let (name, id) = identity(&source, source_missing(overridden))?;
    match aliases.entry(name.clone()) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(relative.to_owned());
        }
        std::collections::btree_map::Entry::Occupied(entry) if entry.get() != relative => {
            return Err(error(
                &source,
                "bundle references use different spellings for one source",
            ));
        }
        std::collections::btree_map::Entry::Occupied(_) => {}
    }
    inputs.insert(name, id);
    Ok(())
}

pub(super) fn check_input(
    request: &LatexExportRequest,
    relative: &Path,
    overridden: bool,
) -> Result<PathBuf, ExportError> {
    walk(&request.source_root, true, Missing::Reject)?;
    let source = source_path(&request.source_root, relative)?;
    walk(&source, false, source_missing(overridden))?;
    Ok(source)
}

fn reference(
    root: &Path,
    parent: &Path,
    raw: &str,
    cancelled: &AtomicBool,
) -> Result<PathBuf, ExportError> {
    let mut relative = parent.to_owned();
    let mut parts = raw.split('/').peekable();
    while let Some(part) = parts.next() {
        checkpoint(cancelled)?;
        match part {
            "." if parts.peek().is_some() => {}
            ".." if parts.peek().is_some() => {
                if relative.as_os_str().is_empty() {
                    return Err(error(Path::new(raw), "bundle path escapes the project"));
                }
                // Collapse traversal only after rejecting links or non-directories
                // in the component that would otherwise disappear from the walk.
                walk(&root.join(&relative), true, Missing::Allow)?;
                relative.pop();
            }
            name if bundle_name(name) => relative.push(name),
            _ => return Err(error(Path::new(raw), "invalid portable bundle path")),
        }
    }
    Ok(relative)
}

pub(super) fn plan(
    request: &LatexExportRequest,
    bibliographies: &[String],
    images: &[String],
    cancelled: &AtomicBool,
) -> Result<Plan, ExportError> {
    checkpoint(cancelled)?;
    let root = &request.source_root;
    walk(root, true, Missing::Reject)?;
    let main = if request.main_path.is_absolute() {
        request.main_path.clone()
    } else {
        if request.main_path.as_os_str().is_empty()
            || request.main_path.components().any(|part| {
                !matches!(part, Component::CurDir)
                    && !matches!(part, Component::Normal(name) if name.to_str().is_some_and(portable_name))
            })
        {
            return Err(error(&request.main_path, "invalid project main path"));
        }
        root.join(&request.main_path)
    };
    let (existing, metadata) = walk(&main, false, Missing::Allow)?;
    let canonical_main = canonical_with_missing(&main, &existing)?;
    let canonical_root = root.canonicalize().map_err(|err| error(root, err))?;
    let canonical_main_key = key(&canonical_main);
    let root_key = key(&canonical_root);
    let main_relative = if let Ok(relative) = main.strip_prefix(root) {
        relative.to_owned()
    } else if canonical_main_key.starts_with(&root_key) {
        canonical_main
            .components()
            .skip(root_key.components().count())
            .collect()
    } else {
        return Err(error(&main, "main file is outside the project"));
    };
    let main_parent = main_relative
        .parent()
        .ok_or_else(|| error(&main, "main file is outside the project"))?;
    let main_id = metadata
        .as_ref()
        .map(|meta| file_id(&main, meta))
        .transpose()?;
    let mut inputs = Paths::default();
    let mut aliases = BTreeMap::new();
    inputs.insert(canonical_main_key, main_id);

    let tex = &request.output_path;
    let tex_dir = tex
        .parent()
        .ok_or_else(|| error(tex, "missing TeX output directory"))?;
    walk(tex_dir, true, Missing::Reject)?;
    let stem = tex
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| bundle_name(name))
        .filter(|name| {
            tex.as_os_str()
                .as_encoded_bytes()
                .ends_with(name.as_bytes())
        })
        .and_then(|name| name.rsplit_once('.'))
        .filter(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("tex"))
        .map(|(stem, _)| stem)
        .ok_or_else(|| error(tex, "expected a portable .tex filename"))?;

    let mut bib_inputs = Vec::new();
    let mut files = vec![tex.clone()];
    let mut bib_name = None;
    if request.options.bundle_slim_bib && !bibliographies.is_empty() {
        let mut seen = BTreeSet::new();
        for raw in bibliographies {
            let relative = reference(root, main_parent, raw, cancelled)?;
            if !relative
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("bib"))
            {
                return Err(error(
                    &relative,
                    "a slim bibliography requires a .bib source",
                ));
            }
            if seen.insert(relative.clone()) {
                let overridden = request.bibliography_sources.contains_key(&relative);
                register_input(root, &relative, overridden, &mut aliases, &mut inputs)?;
                bib_inputs.push(relative);
            }
        }
        let bib_stem = stem.replace(|ch: char| ch.is_whitespace() || ch == ',', "_");
        let name = format!("{bib_stem}-slim");
        files.push(tex_dir.join(format!("{name}.bib")));
        bib_name = Some(name);
    }

    let mut bundled_images = BTreeMap::new();
    if request.options.bundle_assets {
        let mut image_paths = BTreeSet::new();
        for raw in images {
            let relative = reference(root, main_parent, raw, cancelled)?;
            if image_paths.insert(relative.clone()) {
                let overridden = request.asset_sources.contains_key(&relative);
                register_input(root, &relative, overridden, &mut aliases, &mut inputs)?;
            }
            bundled_images.insert(raw.clone(), relative);
        }
        for path in image_paths {
            checkpoint(cancelled)?;
            files.push(tex_dir.join(path));
        }
    }

    let mut outputs = Paths::default();
    let mut conflicts = Vec::new();
    for path in &files {
        checkpoint(cancelled)?;
        let (name, id) = identity(path, Missing::Allow)?;
        if inputs.overlaps(&name, id) {
            return Err(error(path, "export target overlaps a source file"));
        }
        if outputs.overlaps(&name, id) {
            return Err(error(path, "export targets collide"));
        }
        if id.is_some() {
            conflicts.push(path.clone());
        }
        outputs.insert(name, id);
    }
    checkpoint(cancelled)?;
    Ok(Plan {
        preview: ExportPreview { files, conflicts },
        bib_inputs,
        bib_name,
        images: bundled_images,
    })
}

pub(super) fn prepare_output(path: &Path) -> Result<(), ExportError> {
    walk(path, false, Missing::CreateDirectories)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::{TempDir, tempdir};

    fn fixture() -> (TempDir, LatexExportRequest) {
        let temp = tempdir().expect("temporary directory");
        let source_root = temp.path().join("project");
        let output_dir = temp.path().join("output");
        fs::create_dir_all(source_root.join("chapters")).expect("project directories");
        fs::create_dir(&output_dir).expect("output directory");
        let mut request = LatexExportRequest {
            source_root,
            main_path: "chapters/main.typ".into(),
            output_path: output_dir.join("book.tex"),
            ..Default::default()
        };
        request.options.bundle_assets = true;
        request.options.bundle_slim_bib = true;
        (temp, request)
    }

    #[test]
    fn plans_sorted_assets_and_bibliography_without_creating_directories() {
        let (_temp, mut request) = fixture();
        let output = request.output_path.parent().expect("output parent");
        fs::write(&request.output_path, b"old TeX").expect("existing output");
        Arc::make_mut(&mut request.bibliography_sources)
            .insert("refs.bib".into(), Arc::from("in-memory bibliography"));
        for path in ["chapters/plots/圖 2.png", "artwork/cover.png"] {
            Arc::make_mut(&mut request.asset_sources).insert(path.into(), Arc::from([0_u8]));
        }
        let planned = plan(
            &request,
            &["../refs.bib".into(), ".././refs.bib".into()],
            &[
                "plots/圖 2.png".into(),
                "../artwork/cover.png".into(),
                "./plots/圖 2.png".into(),
            ],
            &AtomicBool::new(false),
        )
        .expect("valid bundle");
        assert_eq!(planned.bib_inputs, [PathBuf::from("refs.bib")]);
        assert_eq!(planned.bib_name.as_deref(), Some("book-slim"));
        assert_eq!(
            planned.images["plots/圖 2.png"],
            Path::new("chapters/plots/圖 2.png")
        );
        assert_eq!(
            planned.images["../artwork/cover.png"],
            Path::new("artwork/cover.png")
        );
        assert_eq!(planned.preview.conflicts, [request.output_path.clone()]);
        assert_eq!(
            planned.preview.files,
            [
                request.output_path.clone(),
                output.join("book-slim.bib"),
                output.join("artwork/cover.png"),
                output.join("chapters/plots/圖 2.png"),
            ]
        );
        assert!(!output.join("chapters").exists());
        prepare_output(&planned.preview.files[3]).expect("create asset directories");
        assert!(output.join("chapters/plots").is_dir());
        assert!(!planned.preview.files[3].exists());
    }

    #[test]
    fn preserves_bibliography_order_and_sanitizes_the_bib_filename() {
        let (_temp, mut request) = fixture();
        request.output_path.set_file_name("book, draft.tex");
        for path in ["chapters/z-macros.bib", "chapters/a-entries.bib"] {
            Arc::make_mut(&mut request.bibliography_sources)
                .insert(path.into(), Arc::from("bibliography"));
        }
        let planned = plan(
            &request,
            &[
                "z-macros.bib".into(),
                "a-entries.bib".into(),
                "./z-macros.bib".into(),
            ],
            &[],
            &AtomicBool::new(false),
        )
        .expect("valid bibliography bundle");

        assert_eq!(
            planned.bib_inputs,
            [
                PathBuf::from("chapters/z-macros.bib"),
                PathBuf::from("chapters/a-entries.bib")
            ]
        );
        assert_eq!(planned.bib_name.as_deref(), Some("book__draft-slim"));
        assert_eq!(
            planned.preview.files,
            [
                request.output_path.clone(),
                request.output_path.with_file_name("book__draft-slim.bib")
            ]
        );
    }

    #[test]
    fn rejects_unsafe_references_and_ignores_disabled_bundles() {
        let (temp, mut request) = fixture();
        let cancelled = AtomicBool::new(false);
        fs::write(temp.path().join("escaped.png"), [0_u8]).expect("file outside source root");
        request.main_path = "main.typ".into();
        assert!(matches!(
            plan(&request, &[], &["../escaped.png".into()], &cancelled),
            Err(ExportError::Output { path, message })
                if path == Path::new("../escaped.png") && message.contains("escapes the project")
        ));
        for raw in [
            "../../escaped.png",
            "/abs.png",
            "C:/drive.png",
            "C:relative.png",
            r"\\server\share\x.png",
            r"\rooted.png",
            r"\\?\C:\file.png",
            "name.png:stream",
            "NUL.png",
            "LPT².png",
            "trail.png.",
            "bad%name.png",
            "{command}.png",
            "foo^^61.png",
            "IMAGE~1.PNG",
            "dir//image.png",
            "image.png/",
        ] {
            assert!(
                plan(&request, &[], &[raw.into()], &cancelled).is_err(),
                "{raw}"
            );
        }
        assert!(plan(&request, &["refs.yaml".into()], &[], &cancelled).is_err());
        assert!(check_input(&request, Path::new("missing.png"), false).is_err());
        assert!(check_input(&request, Path::new("new/missing.png"), true).is_ok());
        assert!(check_input(&request, Path::new("chapters"), true).is_err());
        request.options.bundle_assets = false;
        request.options.bundle_slim_bib = false;
        let planned = plan(
            &request,
            &["../../invalid".into()],
            &["C:invalid".into()],
            &cancelled,
        )
        .expect("disabled bundles ignore their inputs");
        assert_eq!(planned.preview.files, [request.output_path.clone()]);
        assert!(planned.bib_inputs.is_empty() && planned.images.is_empty());
        assert!(matches!(
            plan(&request, &[], &[], &AtomicBool::new(true)),
            Err(ExportError::Cancelled)
        ));
    }

    #[test]
    fn rejects_self_copy_cross_input_hard_links_and_missing_overrides() {
        let (_temp, mut request) = fixture();
        let cancelled = AtomicBool::new(false);
        request.output_path = request.source_root.join("book.tex");
        let asset = request.source_root.join("chapters/image.png");
        fs::write(&asset, [0_u8]).expect("input image");
        request.overwrite = Arc::from([asset.clone()]);
        assert!(plan(&request, &[], &["image.png".into()], &cancelled).is_err());

        let output = request.source_root.join("export");
        fs::create_dir(&output).expect("output directory");
        request.output_path = output.join("book.tex");
        let bib = request.source_root.join("refs.bib");
        fs::write(&bib, b"bibliography").expect("source bibliography");
        let hard_link = output.join("chapters/image.png");
        fs::create_dir(hard_link.parent().expect("hard link parent")).expect("asset directory");
        fs::hard_link(&bib, &hard_link).expect("hard link to another input");
        request.overwrite = Arc::from([hard_link]);
        assert!(
            plan(
                &request,
                &["../refs.bib".into()],
                &["image.png".into()],
                &cancelled
            )
            .is_err()
        );

        request.output_path = request.source_root.join("book.tex");
        Arc::make_mut(&mut request.asset_sources).insert("missing.png".into(), Arc::from([0_u8]));
        assert!(plan(&request, &[], &["../missing.png".into()], &cancelled).is_err());
    }

    #[test]
    fn rejects_output_name_and_file_directory_collisions() {
        let (_temp, mut request) = fixture();
        let cancelled = AtomicBool::new(false);
        Arc::make_mut(&mut request.bibliography_sources)
            .insert("refs.bib".into(), Arc::from("bibliography"));
        for path in ["book.tex", "book.tex/nested.png", "book-slim.bib"] {
            Arc::make_mut(&mut request.asset_sources).insert(path.into(), Arc::from([0_u8]));
            let raw = format!("../{path}");
            assert!(
                plan(&request, &["../refs.bib".into()], &[raw], &cancelled).is_err(),
                "{path}"
            );
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            Arc::make_mut(&mut request.asset_sources).insert("BOOK.TEX".into(), Arc::from([0_u8]));
            assert!(plan(&request, &[], &["../BOOK.TEX".into()], &cancelled).is_err());
        }
    }

    #[test]
    fn rejects_link_ancestors_of_missing_files_and_traversal() {
        let (temp, mut request) = fixture();
        let target = temp.path().join("outside");
        fs::create_dir(&target).expect("link target");
        let link = request.source_root.join("chapters").join("linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).expect("directory symlink");
        #[cfg(windows)]
        {
            let output = std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&target)
                .output()
                .expect("run junction command");
            assert!(output.status.success(), "{output:?}");
        }
        assert!(check_input(&request, Path::new("chapters/linked/missing.png"), true).is_err());
        assert!(prepare_output(&link.join("nested/image.png")).is_err());
        assert!(!target.join("nested").exists());
        Arc::make_mut(&mut request.asset_sources)
            .insert("chapters/missing.png".into(), Arc::from([0_u8]));
        assert!(
            plan(
                &request,
                &[],
                &["linked/../missing.png".into()],
                &AtomicBool::new(false)
            )
            .is_err()
        );
        request.output_path = link.join("book.tex");
        assert!(plan(&request, &[], &[], &AtomicBool::new(false)).is_err());
    }
}
