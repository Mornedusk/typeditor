use super::disk;
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use typst_kit::{
    downloader::{Downloader, SystemDownloader},
    packages::{FsPackages, SystemPackages, UniversePackages},
};
use typst_syntax::package::{PackageSpec, PackageVersion};

const INDEX_URL: &str = "https://packages.typst.org/preview/index.json";
const INDEX_FILE: &str = "typeditor-preview-index.json";
const INDEX_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniverseTemplate {
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub categories: Vec<String>,
    pub disciplines: Vec<String>,
    pub template_path: String,
    pub entrypoint: String,
    pub updated_at: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum UniverseError {
    #[error("invalid project name: {0:?}")]
    InvalidProjectName(String),
    #[error("project destination already exists and is not an empty directory: {}", .0.display())]
    DirectoryNotEmpty(PathBuf),
    #[error("invalid template path: {0:?}")]
    InvalidTemplatePath(String),
    #[error("template entrypoint is missing or is not a file: {}", .0.display())]
    EntrypointMissing(PathBuf),
    #[error("could not download the Typst Universe index: {0}")]
    Download(String),
    #[error("could not obtain the Typst Universe package: {0}")]
    Package(String),
    #[error("could not parse the Typst Universe index: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexEntry {
    name: String,
    version: String,
    description: Option<String>,
    authors: Option<Vec<String>>,
    categories: Option<Vec<String>>,
    disciplines: Option<Vec<String>>,
    template: Option<IndexTemplate>,
    updated_at: Option<i64>,
}

#[derive(Deserialize)]
struct IndexTemplate {
    path: String,
    entrypoint: String,
}

/// Parses registry JSON and selects the newest template version per package.
pub fn parse_universe_templates(bytes: &[u8]) -> Result<Vec<UniverseTemplate>, UniverseError> {
    let entries: Vec<IndexEntry> = serde_json::from_slice(bytes)?;
    let mut latest = HashMap::<_, (PackageVersion, _, _)>::new();
    for mut entry in entries {
        let Some(template) = entry.template.take() else {
            continue;
        };
        let Ok(version) = entry.version.parse::<PackageVersion>() else {
            continue;
        };
        if latest
            .get(entry.name.as_str())
            .is_some_and(|(old, _, _)| *old >= version)
        {
            continue;
        }
        latest.insert(std::mem::take(&mut entry.name), (version, entry, template));
    }
    let mut templates: Vec<_> = latest
        .into_iter()
        .map(|(name, (_, entry, template))| UniverseTemplate {
            name,
            version: entry.version,
            description: entry.description,
            authors: entry.authors.unwrap_or_default(),
            categories: entry.categories.unwrap_or_default(),
            disciplines: entry.disciplines.unwrap_or_default(),
            template_path: template.path,
            entrypoint: template.entrypoint,
            updated_at: entry.updated_at,
        })
        .collect();
    templates.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(templates)
}

fn read_index(mut reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.by_ref().take(INDEX_LIMIT).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != INDEX_LIMIT {
        return Ok(bytes);
    }
    match reader.read_exact(&mut [0]) {
        Ok(()) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "package index exceeds 16 MiB",
        )),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(bytes),
        Err(error) => Err(error),
    }
}

/// Loads a local registry snapshot on a blocking worker.
pub fn load_cached_universe_templates(cache_dir: &Path) -> Vec<UniverseTemplate> {
    for path in [
        cache_dir.join(INDEX_FILE),
        cache_dir.join("preview").join("index.json"),
    ] {
        match File::open(&path)
            .and_then(read_index)
            .map_err(UniverseError::from)
            .and_then(|bytes| parse_universe_templates(&bytes))
        {
            Ok(templates) => return templates,
            Err(UniverseError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => tracing::debug!(?path, %error, "could not read cached package index"),
        }
    }
    Vec::new()
}

fn downloader() -> SystemDownloader {
    SystemDownloader::new(concat!("typeditor/", env!("CARGO_PKG_VERSION")))
}

/// Downloads and atomically replaces the local registry snapshot on a blocking worker.
pub fn fetch_universe_templates(cache_dir: &Path) -> Result<Vec<UniverseTemplate>, UniverseError> {
    let (_, stream) = downloader()
        .stream(&"package index", INDEX_URL)
        .map_err(|error| UniverseError::Download(error.to_string()))?;
    let bytes = read_index(stream).map_err(|error| UniverseError::Download(error.to_string()))?;
    let templates = parse_universe_templates(&bytes)?;
    fs::create_dir_all(cache_dir)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(&format!("typeditor-universe-index-{}-", std::process::id()))
        .tempfile_in(cache_dir)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(cache_dir.join(INDEX_FILE))
        .map_err(|error| error.error)?;
    Ok(templates)
}

fn valid_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || "/\\:<>\"|?*".contains(c))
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

/// Checks a single portable project directory name and returns its trimmed form.
pub fn validate_project_name(name: &str) -> Result<&str, UniverseError> {
    let trimmed = name.trim();
    if name.ends_with([' ', '.']) || name.chars().any(char::is_control) || !valid_component(trimmed)
    {
        return Err(UniverseError::InvalidProjectName(name.to_owned()));
    }
    Ok(trimmed)
}

fn relative_path(raw: &str) -> Result<PathBuf, UniverseError> {
    let mut path = PathBuf::new();
    for component in raw.split(['/', '\\']) {
        if !valid_component(component) {
            return Err(UniverseError::InvalidTemplatePath(raw.to_owned()));
        }
        path.push(component);
    }
    Ok(path)
}

fn template_directory(raw: &str) -> Result<PathBuf, UniverseError> {
    relative_path(raw.strip_suffix('/').unwrap_or(raw))
        .map_err(|_| UniverseError::InvalidTemplatePath(raw.to_owned()))
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn invalid_path(path: &Path) -> UniverseError {
    UniverseError::InvalidTemplatePath(path.display().to_string())
}

fn source_dir(root: &Path, relative: &Path) -> Result<PathBuf, UniverseError> {
    let mut path: PathBuf = root.components().collect();
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(invalid_path(&path));
    }
    path = disk::canonical_root(&path)?;
    for component in relative {
        path.push(component);
        let metadata = path.symlink_metadata()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(invalid_path(&path));
        }
    }
    Ok(path)
}

fn check_entrypoint(root: &Path, relative: &Path, reported: &Path) -> Result<(), UniverseError> {
    let mut path = root.to_owned();
    let mut components = relative.iter().peekable();
    while let Some(component) = components.next() {
        path.push(component);
        let last = components.peek().is_none();
        match path.symlink_metadata() {
            Ok(metadata) if is_link(&metadata) => return Err(invalid_path(&path)),
            Ok(metadata) if (last && metadata.is_file()) || (!last && metadata.is_dir()) => {}
            Ok(_) => return Err(UniverseError::EntrypointMissing(reported.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(UniverseError::EntrypointMissing(reported.to_owned()));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn vacant_destination(path: &Path) -> Result<Option<Metadata>, UniverseError> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => {
            if fs::read_dir(path)?.next().transpose()?.is_some() {
                return Err(UniverseError::DirectoryNotEmpty(path.to_owned()));
            }
            Ok(Some(metadata))
        }
        Ok(_) => Err(UniverseError::DirectoryNotEmpty(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn same_entry(first: &Metadata, second: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (first.dev(), first.ino()) == (second.dev(), second.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Stable Rust exposes creation time here as a best-effort change detector.
        first.creation_time() == second.creation_time()
    }
}

fn checked_entry(path: &Path) -> Result<Metadata, UniverseError> {
    let metadata = path.symlink_metadata()?;
    if is_link(&metadata) || disk::key(&disk::canonical_root(path)?) != disk::key(path) {
        return Err(invalid_path(path));
    }
    Ok(metadata)
}

#[derive(Default)]
struct CreatedEntries(Vec<(PathBuf, Metadata)>);

impl CreatedEntries {
    fn directory(&mut self, path: &Path) -> io::Result<Metadata> {
        fs::create_dir(path)?;
        let metadata = path.symlink_metadata()?;
        self.0.push((path.to_owned(), metadata.clone()));
        Ok(metadata)
    }

    fn file(&mut self, path: &Path) -> io::Result<File> {
        let file = File::create_new(path)?;
        self.0.push((path.to_owned(), file.metadata()?));
        Ok(file)
    }

    fn rollback(self, cause: UniverseError) -> UniverseError {
        let mut failure = None;
        for (path, original) in self.0.into_iter().rev() {
            let removed = (|| {
                let current = checked_entry(&path)?;
                if !same_entry(&original, &current) || original.file_type() != current.file_type() {
                    return Err(invalid_path(&path));
                }
                if original.is_dir() {
                    fs::remove_dir(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
                Ok(())
            })();
            match removed {
                Ok(()) => {}
                Err(UniverseError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    failure.get_or_insert_with(|| format!("{}: {error}", path.display()));
                }
            }
        }
        match failure {
            Some(error) => io::Error::other(format!(
                "{cause}; could not fully roll back project creation: {error}"
            ))
            .into(),
            None => cause,
        }
    }
}

fn populate_destination(
    path: &Path,
    populate: impl FnOnce(&mut CreatedEntries, &Path, Metadata) -> Result<(), UniverseError>,
) -> Result<(), UniverseError> {
    let mut created = CreatedEntries::default();
    let result = (|| {
        let metadata = match created.directory(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                vacant_destination(path)?.ok_or(error)?
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(UniverseError::DirectoryNotEmpty(path.to_owned()));
        }
        let resolved = disk::canonical_root(path)?;
        if !same_entry(&metadata, &checked_entry(&resolved)?) {
            return Err(UniverseError::DirectoryNotEmpty(path.to_owned()));
        }
        // Use the filesystem's spelling for a newly created target on Windows.
        if let Some((created_path, _)) = created.0.first_mut() {
            created_path.clone_from(&resolved);
        }
        populate(&mut created, &resolved, metadata)
    })();
    result.map_err(|error| created.rollback(error))
}

/// Creates an empty `main.typ` on a blocking worker and returns its path.
pub fn create_empty_project(
    parent_dir: &Path,
    project_name: &str,
) -> Result<PathBuf, UniverseError> {
    let name = validate_project_name(project_name)?;
    let dest = parent_dir.join(name);
    let resolved = canonical_parent(parent_dir)?.join(name);
    populate_destination(&resolved, |created, resolved, original| {
        verify_directory(resolved, &original)?;
        created.file(&resolved.join("main.typ"))?.sync_all()?;
        Ok(())
    })?;
    Ok(dest.join("main.typ"))
}

fn canonical_parent(path: &Path) -> io::Result<PathBuf> {
    disk::canonical_root(if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    })
}

fn verify_directory(path: &Path, original: &Metadata) -> Result<(), UniverseError> {
    let current = checked_entry(path)?;
    if !current.is_dir() || !same_entry(original, &current) {
        return Err(invalid_path(path));
    }
    Ok(())
}

/// Copies a local package template on a blocking worker and returns the entrypoint.
/// Keep the source and destination under exclusive control while copying. Path
/// checks cannot guard against concurrent untrusted directory replacements.
pub fn scaffold_template_from_dir(
    pkg_root: &Path,
    template_path: &str,
    entrypoint: &str,
    dest_dir: &Path,
) -> Result<PathBuf, UniverseError> {
    let template_path = template_directory(template_path)?;
    let entrypoint = relative_path(entrypoint)?;
    let source = source_dir(pkg_root, &template_path)?;
    let dest_name = dest_dir.file_name().ok_or_else(|| invalid_path(dest_dir))?;
    let dest_parent = dest_dir.parent().ok_or_else(|| invalid_path(dest_dir))?;
    let dest = canonical_parent(dest_parent)?.join(dest_name);
    let source = disk::canonical_root(&source)?;
    let source_key = disk::key(&source);
    if disk::key(&dest).starts_with(&source_key) {
        return Err(invalid_path(dest_dir));
    }
    let reported = dest_dir.join(&entrypoint);
    check_entrypoint(&source, &entrypoint, &reported)?;
    let source_metadata = checked_entry(&source)?;
    populate_destination(&dest, |created, dest, dest_metadata| {
        let dest_key = disk::key(dest);
        if dest_key.starts_with(&source_key) {
            return Err(invalid_path(dest_dir));
        }
        let mut directories = vec![(
            source,
            source_metadata,
            dest.to_owned(),
            dest_metadata.clone(),
        )];
        while let Some((from_dir, from_original, to_dir, to_original)) = directories.pop() {
            verify_directory(&from_dir, &from_original)?;
            for entry in fs::read_dir(&from_dir)? {
                let entry = entry?;
                verify_directory(&from_dir, &from_original)?;
                verify_directory(&to_dir, &to_original)?;
                let from = entry.path();
                let metadata = from.symlink_metadata()?;
                if is_link(&metadata) {
                    return Err(invalid_path(&from));
                }
                let to = to_dir.join(entry.file_name());
                if metadata.is_dir() {
                    let to_metadata = created.directory(&to)?;
                    directories.push((from, metadata, to, to_metadata));
                } else if metadata.is_file() {
                    let mut input = File::open(&from)?;
                    let opened = input.metadata()?;
                    if !opened.is_file() || !same_entry(&opened, &checked_entry(&from)?) {
                        return Err(invalid_path(&from));
                    }
                    verify_directory(&to_dir, &to_original)?;
                    io::copy(&mut input, &mut created.file(&to)?)?;
                } else {
                    return Err(invalid_path(&from));
                }
            }
        }
        verify_directory(dest, &dest_metadata)?;
        check_entrypoint(dest, &entrypoint, &reported)?;
        if !disk::key(&disk::canonical_root(&dest.join(&entrypoint))?).starts_with(dest_key) {
            return Err(invalid_path(&reported));
        }
        Ok(())
    })?;
    Ok(reported)
}

/// Obtains and scaffolds a Universe template. Run on a blocking worker for disk and network I/O.
pub fn init_universe_template(
    parent_dir: &Path,
    project_name: &str,
    template: &UniverseTemplate,
    data_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
) -> Result<PathBuf, UniverseError> {
    let name = validate_project_name(project_name)?;
    let dest = parent_dir.join(name);
    template_directory(&template.template_path)?;
    relative_path(&template.entrypoint)?;
    let spec = format!("@preview/{}:{}", template.name, template.version)
        .parse::<PackageSpec>()
        .map_err(|error| UniverseError::Package(error.to_string()))?;
    if !valid_component(&spec.name) {
        return Err(UniverseError::Package(format!(
            "invalid package name: {}",
            spec.name
        )));
    }
    vacant_destination(&dest)?;
    let store = SystemPackages::from_parts(
        data_dir
            .map(FsPackages::new)
            .or_else(FsPackages::system_data),
        cache_dir
            .map(FsPackages::new)
            .or_else(FsPackages::system_cache),
        UniversePackages::new(downloader()),
    );
    let root = store
        .obtain(&spec)
        .map_err(|error| UniverseError::Package(error.to_string()))?;
    let coordinates = Path::new(spec.namespace.as_str())
        .join(spec.name.as_str())
        .join(spec.version.to_string());
    for base in [store.data(), store.cache()].into_iter().flatten() {
        if root.path() == base.path().join(&coordinates) {
            // The configured base can be an alias. Package coordinates below it cannot.
            source_dir(&disk::canonical_root(base.path())?, &coordinates)?;
            break;
        }
    }
    scaffold_template_from_dir(
        root.path(),
        &template.template_path,
        &template.entrypoint,
        &dest,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &[u8] = br#"[
        {"name":"zeta","version":"0.2.0","updatedAt":200,"template":{"path":"old","entrypoint":"old.typ"}},
        {"name":"alpha","version":"0.1.0","updatedAt":-1,"template":{"path":"src/template/","entrypoint":"main.typ"}},
        {"name":"zeta","version":"0.10.0","updatedAt":-1,"description":"Example","authors":["A"],"categories":["report"],"disciplines":["math"],"template":{"path":"src","entrypoint":"nested/main.typ","thumbnail":"sample.png"}},
        {"name":"zeta","version":"9.0.0","updatedAt":300},
        {"name":"zeta","version":"broken","template":{"path":"bad","entrypoint":"bad.typ"}},
        {"name":"untimed","version":"1.0.0","template":{"path":"src","entrypoint":"main.typ"}},
        {"name":"early","version":"1.0.0","updatedAt":0,"template":{"path":"src","entrypoint":"main.typ"}},
        {"name":"ordinary","version":"1.0.0","template":null}
    ]"#;

    #[test]
    fn catalog_selects_numeric_template_versions_then_orders_metadata() -> Result<(), UniverseError>
    {
        let templates = parse_universe_templates(INDEX)?;
        let names: Vec<_> = templates
            .iter()
            .map(|template| template.name.as_str())
            .collect();
        assert_eq!(names, ["early", "alpha", "zeta", "untimed"]);
        assert_eq!(templates[1].template_path, "src/template/");
        assert_eq!(
            templates[2],
            UniverseTemplate {
                name: "zeta".into(),
                version: "0.10.0".into(),
                description: Some("Example".into()),
                authors: vec!["A".into()],
                categories: vec!["report".into()],
                disciplines: vec!["math".into()],
                template_path: "src".into(),
                entrypoint: "nested/main.typ".into(),
                updated_at: Some(-1),
            }
        );
        let untimed = &templates[3];
        assert_eq!(untimed.updated_at, None);
        assert_eq!(untimed.description, None);
        assert!(
            untimed.authors.is_empty()
                && untimed.categories.is_empty()
                && untimed.disciplines.is_empty()
        );
        Ok(())
    }

    #[test]
    fn cache_prefers_primary_and_falls_back_on_missing_corrupt_or_oversized()
    -> Result<(), UniverseError> {
        let directory = tempfile::tempdir()?;
        let primary = directory.path().join(INDEX_FILE);
        let preview = directory.path().join("preview");
        fs::create_dir(&preview)?;
        let fallback = preview.join("index.json");
        fs::write(&fallback, INDEX)?;
        let templates = parse_universe_templates(INDEX)?;
        assert_eq!(load_cached_universe_templates(directory.path()), templates);
        fs::write(&primary, b"{")?;
        assert_eq!(load_cached_universe_templates(directory.path()), templates);
        let oversized = File::create(&primary)?;
        oversized.set_len(INDEX_LIMIT + 1)?;
        drop(oversized);
        assert_eq!(load_cached_universe_templates(directory.path()), templates);
        fs::write(&primary, b"[]")?;
        assert!(load_cached_universe_templates(directory.path()).is_empty());
        fs::remove_file(&primary)?;
        fs::write(&fallback, b"{")?;
        assert!(load_cached_universe_templates(directory.path()).is_empty());
        Ok(())
    }

    #[test]
    fn bounded_reader_probes_one_byte_past_the_limit() -> io::Result<()> {
        let exact = read_index(io::repeat(b' ').take(INDEX_LIMIT))?;
        assert_eq!(exact.len() as u64, INDEX_LIMIT);
        let mut oversized = io::repeat(b' ').take(INDEX_LIMIT + 2);
        assert_eq!(
            read_index(&mut oversized).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(oversized.limit(), 1);
        Ok(())
    }

    #[test]
    fn project_names_are_portable() {
        for bad in [
            "",
            " ",
            ".",
            "..",
            "/",
            "\\",
            "a/b",
            "a\\b",
            "C:proj",
            "a:stream",
            "a.",
            "a ",
            "a\n",
            "\ta",
            "a\0b",
            "a\u{7f}b",
            "a\u{85}b",
            "a<b",
            "a>b",
            "a|b",
            "a*b",
            "a?b",
            "a\"b",
            "CON",
            "pRn.txt",
            "AuX",
            "NUL.tar.gz",
            "COM1",
            "com9.txt",
            "LPT1",
            "lpt9",
            "COM²",
            "CON .txt",
            "CONOUT$",
        ] {
            assert!(
                matches!(
                    validate_project_name(bad),
                    Err(UniverseError::InvalidProjectName(_))
                ),
                "{bad:?}"
            );
        }
        for (input, expected) in [
            (" Project 1", "Project 1"),
            ("论文", "论文"),
            ("COM10", "COM10"),
            ("draft.typ", "draft.typ"),
        ] {
            assert_eq!(validate_project_name(input).unwrap(), expected);
        }
    }

    #[test]
    fn empty_project_creates_once_and_accepts_existing_empty_directory() -> Result<(), UniverseError>
    {
        let dir = tempfile::tempdir()?;
        for name in ["created", "论文"] {
            if name == "论文" {
                fs::create_dir(dir.path().join(name))?;
            }
            let path = create_empty_project(dir.path(), name)?;
            assert_eq!(path, dir.path().join(name).join("main.typ"));
            assert_eq!(fs::metadata(&path)?.len(), 0);
            fs::write(&path, b"preserve")?;
            assert!(matches!(
                create_empty_project(dir.path(), name),
                Err(UniverseError::DirectoryNotEmpty(_))
            ));
            assert_eq!(fs::read(&path)?, b"preserve");
        }
        fs::write(dir.path().join("file"), b"preserve")?;
        assert!(matches!(
            create_empty_project(dir.path(), "file"),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));
        Ok(())
    }

    fn make_template(root: &Path) -> io::Result<()> {
        let template = root.join("src").join("template");
        fs::create_dir_all(template.join("nested").join("empty"))?;
        fs::write(template.join("main.typ"), b"root")?;
        fs::write(template.join("nested").join("main.typ"), b"nested")
    }

    #[test]
    fn scaffolds_nested_files_and_empty_directories() -> Result<(), UniverseError> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("package");
        make_template(&root)?;
        let dest = dir.path().join("existing");
        fs::create_dir(&dest)?;
        let entry = scaffold_template_from_dir(&root, "src/template/", r"nested\main.typ", &dest)?;
        assert_eq!(entry, dest.join("nested").join("main.typ"));
        assert_eq!(fs::read(entry)?, b"nested");
        assert_eq!(fs::read(dest.join("main.typ"))?, b"root");
        assert!(
            fs::read_dir(dest.join("nested").join("empty"))?
                .next()
                .is_none()
        );
        assert!(matches!(
            scaffold_template_from_dir(&root, "src/template", "main.typ", &dest),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));
        assert_eq!(fs::read(dest.join("main.typ"))?, b"root");
        Ok(())
    }

    #[test]
    fn validates_both_paths_before_scaffolding_and_rejects_source_overlap()
    -> Result<(), UniverseError> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("package");
        make_template(&root)?;
        let dest = dir.path().join("new");
        for bad in [
            "",
            ".",
            "..",
            "a/./b",
            "a/../b",
            r"a\.\b",
            r"a\..\b",
            "/a",
            r"\a",
            r"\\host\share",
            "C:a",
            "C:/a",
            "a//b",
            "a//",
            "a/aux.txt",
            "a/asset:stream",
            "a/foo.",
        ] {
            for (template, entry) in [(bad, "main.typ"), ("src/template", bad)] {
                assert!(
                    matches!(
                        scaffold_template_from_dir(&root, template, entry, &dest),
                        Err(UniverseError::InvalidTemplatePath(_))
                    ),
                    "{template:?} {entry:?}"
                );
            }
        }
        assert!(matches!(
            scaffold_template_from_dir(&root, "src/template", "main.typ/", &dest),
            Err(UniverseError::InvalidTemplatePath(_))
        ));
        assert!(!dest.try_exists()?);
        let source = root.join("src").join("template");
        for dest in [
            source.clone(),
            source.join("child"),
            source.join("nested").join("empty"),
        ] {
            assert!(matches!(
                scaffold_template_from_dir(&root, "src/template", "main.typ", &dest),
                Err(UniverseError::InvalidTemplatePath(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn missing_or_nonfile_entrypoint_leaves_destination_untouched() -> Result<(), UniverseError> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("package");
        make_template(&root)?;
        let new = dir.path().join("new");
        let existing = dir.path().join("existing");
        fs::create_dir(&existing)?;
        for entry in ["absent.typ", "nested", "main.typ/child.typ"] {
            for dest in [&new, &existing] {
                assert!(
                    matches!(scaffold_template_from_dir(&root, "src/template", entry, dest), Err(UniverseError::EntrypointMissing(path)) if path == dest.join(entry))
                );
            }
        }
        assert!(!new.try_exists()?);
        assert!(fs::read_dir(existing)?.next().is_none());
        Ok(())
    }

    #[test]
    fn rollback_preserves_another_writers_file_and_never_overwrites() -> Result<(), UniverseError> {
        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("existing");
        fs::create_dir(&dest)?;
        let result = populate_destination(&dest, |created, dest, _| {
            created.file(&dest.join("ours"))?;
            fs::write(dest.join("theirs"), b"keep me")?;
            created.file(&dest.join("theirs"))?;
            Ok(())
        });
        assert!(
            matches!(result, Err(UniverseError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
        );
        assert!(!dest.join("ours").try_exists()?);
        assert_eq!(fs::read(dest.join("theirs"))?, b"keep me");
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rollback_refuses_a_redirected_ancestor() -> Result<(), UniverseError> {
        use super::super::tests::directory_link;

        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("existing");
        let other = dir.path().join("other");
        fs::create_dir(&dest)?;
        fs::create_dir(&other)?;
        fs::write(other.join("main.typ"), b"keep me")?;
        let result = populate_destination(&dest, |created, dest, _| {
            let nested = dest.join("nested");
            created.directory(&nested)?;
            created.file(&nested.join("main.typ"))?;
            fs::rename(nested, dest.join("moved"))?;
            directory_link(dir.path(), Path::new("existing/nested"), Path::new("other"))?;
            Err(UniverseError::InvalidTemplatePath("interrupted".into()))
        });
        assert!(matches!(result, Err(UniverseError::Io(_))));
        assert_eq!(fs::read(other.join("main.typ"))?, b"keep me");
        assert!(dest.join("moved").join("main.typ").is_file());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_special_files_and_symlink_entrypoints() -> Result<(), UniverseError> {
        use std::os::unix::{fs::symlink, net::UnixListener};

        let dir = tempfile::tempdir()?;
        let root = dir.path().join("pkg");
        make_template(&root)?;
        let dest = dir.path().join("new");
        let template = root.join("src").join("template");
        symlink("main.typ", template.join("alias.typ"))?;
        assert!(matches!(
            scaffold_template_from_dir(&root, "src/template", "alias.typ", &dest),
            Err(UniverseError::InvalidTemplatePath(_))
        ));
        fs::remove_file(template.join("alias.typ"))?;
        let _socket = UnixListener::bind(template.join("s"))?;
        assert!(matches!(
            scaffold_template_from_dir(&root, "src/template", "main.typ", &dest),
            Err(UniverseError::InvalidTemplatePath(_))
        ));
        assert!(!dest.try_exists()?);
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rejects_links_at_source_and_destination_and_rolls_back_partial_copy()
    -> Result<(), UniverseError> {
        use super::super::tests::directory_link;

        let dir = tempfile::tempdir()?;
        let root = dir.path().join("package");
        make_template(&root)?;
        fs::create_dir(dir.path().join("empty"))?;
        directory_link(dir.path(), Path::new("alias"), Path::new("package"))?;
        directory_link(dir.path(), Path::new("dest-link"), Path::new("empty"))?;
        directory_link(&root, Path::new("hop"), Path::new("src"))?;
        directory_link(&root, Path::new("leaf"), Path::new("src/template"))?;
        let fresh = dir.path().join("new");
        for (package, template) in [
            (dir.path().join("alias"), "src/template"),
            (root.clone(), "hop/template"),
            (root.clone(), "leaf"),
        ] {
            assert!(matches!(
                scaffold_template_from_dir(&package, template, "main.typ", &fresh),
                Err(UniverseError::InvalidTemplatePath(_))
            ));
        }
        let link = dir.path().join("dest-link");
        assert!(matches!(
            scaffold_template_from_dir(&root, "src/template", "main.typ", &link),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));
        assert!(matches!(
            create_empty_project(dir.path(), "dest-link"),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));
        fs::remove_dir(dir.path().join("empty"))?;
        assert!(matches!(
            scaffold_template_from_dir(&root, "src/template", "main.typ", &link),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));
        assert!(matches!(
            create_empty_project(dir.path(), "dest-link"),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));

        directory_link(
            &root,
            Path::new("src/template/nested/link"),
            Path::new("src/template/nested/empty"),
        )?;
        let existing = dir.path().join("existing");
        fs::create_dir(&existing)?;
        for dest in [&fresh, &existing] {
            assert!(
                matches!(scaffold_template_from_dir(&root, "src/template", "main.typ", dest), Err(UniverseError::InvalidTemplatePath(path)) if path.ends_with("link"))
            );
        }
        assert!(!fresh.try_exists()?);
        assert!(fs::read_dir(existing)?.next().is_none());
        Ok(())
    }

    #[test]
    fn init_uses_explicit_local_data_before_cache() -> Result<(), UniverseError> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        for (base, name, payload) in [
            (&data, "local-data", b"data" as &[u8]),
            (&cache, "local-data", b"shadowed"),
            (&cache, "local-cache", b"cache"),
        ] {
            let pkg = base.join("preview").join(name).join("1.0.0");
            make_template(&pkg)?;
            fs::write(pkg.join("src").join("template").join("main.typ"), payload)?;
        }
        let mut template = parse_universe_templates(INDEX)?.remove(0);
        template.template_path = "src/template/".into();
        for (name, payload) in [("local-data", b"data" as &[u8]), ("local-cache", b"cache")] {
            template.name = name.into();
            let entry = init_universe_template(
                dir.path(),
                name,
                &template,
                Some(data.clone()),
                Some(cache.clone()),
            )?;
            assert_eq!(entry, dir.path().join(name).join("main.typ"));
            assert_eq!(fs::read(entry)?, payload);
        }
        Ok(())
    }
}
