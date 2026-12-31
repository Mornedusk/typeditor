use super::{
    RowKind,
    index::{self, Node},
};
use gpui::private::serde::Deserialize;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use typst_kit::{
    downloader::{Downloader, SystemDownloader},
    packages::FsPackages,
};
use typst_syntax::{
    LinkedNode, Source,
    ast::{Expr, ModuleImport},
    package::{PackageSpec, PackageVersion},
};

#[derive(Debug, Clone)]
pub struct PackagePaths {
    pub data: Option<PathBuf>,
    pub cache: Option<PathBuf>,
}

impl Default for PackagePaths {
    fn default() -> Self {
        Self {
            data: FsPackages::system_data().map(|d| d.path().to_owned()),
            cache: FsPackages::system_cache().map(|d| d.path().to_owned()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PackageRow {
    name: String,
    versions: Vec<(PackageVersion, bool)>,
    selected: usize,
    explicit: bool,
}

impl PackageRow {
    pub fn version(&self) -> PackageVersion {
        self.versions[self.selected].0
    }
    pub fn cached(&self) -> bool {
        self.versions[self.selected].1
    }
    pub fn cycle(&mut self) {
        self.selected = (self.selected + 1) % self.versions.len();
        self.explicit = true;
    }
    pub(super) fn retain_choice(&mut self, old: &PackageRow) {
        if old.explicit
            && let Some(i) = self.versions.iter().position(|(v, _)| *v == old.version())
        {
            self.selected = i;
            self.explicit = true;
        }
    }
    pub fn import(&self) -> String {
        format!("#import \"{}:{}\"", self.name, self.version())
    }
}

#[derive(Default, Debug, Clone)]
pub struct PackageCatalog(BTreeMap<String, BTreeMap<PackageVersion, bool>>);

// Only the import coordinates are displayed. Borrow unescaped strings from
// the response and let the deserializer skip all other registry metadata.
#[derive(Deserialize)]
#[serde(crate = "gpui::private::serde")]
struct IndexEntry<'a> {
    #[serde(borrow, default)]
    name: Cow<'a, str>,
    #[serde(borrow, default)]
    version: Cow<'a, str>,
}

fn dirs(path: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
}

impl PackageCatalog {
    fn add(&mut self, spec: PackageSpec, cached: bool) {
        let key = format!("@{}/{}", spec.namespace, spec.name);
        *self
            .0
            .entry(key)
            .or_default()
            .entry(spec.version)
            .or_default() |= cached;
    }
    /// Reads installed packages and local registry metadata without a network
    /// call. Use on a background executor.
    pub fn local(paths: &PackagePaths) -> Self {
        let mut this = Self::default();
        for base in [&paths.data, &paths.cache].into_iter().flatten() {
            for ns in dirs(base) {
                for name in dirs(&ns.path()) {
                    for version in dirs(&name.path()) {
                        if !version.path().join("typst.toml").is_file() {
                            continue;
                        }
                        let spec = format!(
                            "@{}/{}:{}",
                            ns.file_name().to_string_lossy(),
                            name.file_name().to_string_lossy(),
                            version.file_name().to_string_lossy()
                        );
                        if let Ok(spec) = spec.parse() {
                            this.add(spec, true);
                        }
                    }
                }
            }
            for file in ["preview/index.json", "typeditor-preview-index.json"] {
                if let Ok(data) = fs::read(base.join(file)) {
                    let _ = this.merge_index(&data);
                }
            }
        }
        this
    }

    pub fn merge_index(&mut self, bytes: &[u8]) -> serde_json::Result<()> {
        let items: Vec<IndexEntry<'_>> = serde_json::from_slice(bytes)?;
        for IndexEntry { name, version } in items {
            if let Ok(spec) = format!("@preview/{name}:{version}").parse() {
                self.add(spec, false);
            }
        }
        Ok(())
    }

    pub(super) fn refresh(&mut self, paths: &PackagePaths) -> io::Result<()> {
        let downloader = SystemDownloader::new(concat!("typeditor/", env!("CARGO_PKG_VERSION")));
        let (_, stream) = downloader.stream(
            &"package index",
            "https://packages.typst.org/preview/index.json",
        )?;
        let mut bytes = vec![];
        stream.take(16 * 1024 * 1024).read_to_end(&mut bytes)?;
        self.merge_index(&bytes)?;
        if let Some(root) = &paths.cache
            && fs::create_dir_all(root).is_ok()
        {
            let tmp = root.join(format!(
                "typeditor-preview-index-{}.tmp",
                std::process::id()
            ));
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(tmp, root.join("typeditor-preview-index.json"));
            }
        }
        Ok(())
    }

    pub(super) fn rows(&self, registry: bool) -> Vec<Node> {
        self.0
            .iter()
            .filter_map(|(name, versions)| {
                if registry && !name.starts_with("@preview/") {
                    return None;
                }
                let versions: Vec<_> = versions
                    .iter()
                    .rev()
                    .filter(|(_, cached)| registry || **cached)
                    .map(|(&v, &c)| (v, c))
                    .collect();
                if versions.is_empty() {
                    return None;
                }
                let pkg = PackageRow {
                    name: name.clone(),
                    versions,
                    selected: 0,
                    explicit: false,
                };
                Some(Node::new(
                    index::id(name),
                    name.clone(),
                    RowKind::Package(pkg),
                    None,
                    0,
                ))
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportEdit {
    Locate(usize),
    Insert { byte_offset: usize, text: String },
}

/// Apply to the active editor's current VFS source when routing InsertImport.
/// Only direct markup imports count. Comments, raw examples and local scopes
/// never suppress a top-level import.
pub fn plan_import(source: &Source, statement: &str) -> Option<ImportEdit> {
    let spec = statement
        .strip_prefix("#import \"")?
        .strip_suffix('"')?
        .parse::<PackageSpec>()
        .ok()?;
    let text = source.text();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut end = 0;
    for node in LinkedNode::new(source.root()).children() {
        let Some(import) = node.cast::<ModuleImport>() else {
            continue;
        };
        if let Expr::Str(path) = import.source()
            && path.get().as_str() == spec.to_string()
        {
            return Some(ImportEdit::Locate(node.offset().saturating_sub(1)));
        }
        let after = node.range().end;
        end = text[after..]
            .find('\n')
            .map_or(text.len(), |i| after + i + 1);
    }
    let prefix = if end > 0 && !text[..end].ends_with('\n') {
        newline
    } else {
        ""
    };
    Some(ImportEdit::Insert {
        byte_offset: end,
        text: format!("{prefix}{statement}{newline}"),
    })
}
