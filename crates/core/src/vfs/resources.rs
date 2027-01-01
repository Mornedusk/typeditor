use super::*;
use std::fs;
use std::sync::{LazyLock, Weak};
use std::time::{Duration, Instant};
use typst::{
    diag::PackageError,
    text::{Font, FontInfo},
};
use typst_kit::{
    downloader::Downloader,
    fonts::{self, FontPath, FontSource},
    packages::{FsPackages, SystemPackages, UniversePackages},
};

pub(super) struct MappedFont(memmap2::Mmap);

impl MappedFont {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let real = path.canonicalize()?;
        if !os_font(&real) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let file = fs::File::open(real)?;
        // SAFETY: Only immutable OS-managed font files are mapped. We
        // rely on OS updates replacing files rather than truncating or
        // rewriting the mapped inode. Project fonts use owned bytes even
        // when their search paths overlap system discovery.
        unsafe { memmap2::MmapOptions::new().map(&file) }.map(Self)
    }
}

impl AsRef<[u8]> for MappedFont {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

// System discovery also finds user-installed and Adobe fonts. Resolve links
// before deciding whether a file belongs to an OS-managed directory.
pub(super) fn os_font(path: &Path) -> bool {
    #[cfg(windows)]
    {
        std::env::var_os("SystemRoot").is_some_and(|root| {
            disk::key(path).starts_with(disk::key(&PathBuf::from(root).join("Fonts")))
        })
    }
    #[cfg(not(windows))]
    {
        path.starts_with("/usr/share/fonts") || path.starts_with("/System/Library/Fonts")
    }
}

pub(super) enum FontData {
    Mapped(MappedFont),
    Owned(Vec<u8>),
}

impl FontData {
    pub(super) fn load(path: &Path, fingerprint: Option<blake3::Hash>) -> Option<Self> {
        if let Some(expected) = fingerprint {
            let data = fs::read(path).ok()?;
            return (blake3::hash(&data) == expected).then_some(Self::Owned(data));
        }
        if let Ok(map) = MappedFont::open(path) {
            return Some(Self::Mapped(map));
        }
        fs::read(path).ok().map(Self::Owned)
    }

    fn into_bytes(self) -> Bytes {
        match self {
            Self::Mapped(data) => Bytes::new(data),
            Self::Owned(data) => Bytes::new(data),
        }
    }
}

struct FontFile {
    path: PathBuf,
    fingerprint: Option<blake3::Hash>,
    bytes: Mutex<Option<Bytes>>,
}

impl FontFile {
    // Serialize the first read across collection faces. A failed read or
    // a replacement between discovery and load leaves the cell empty.
    fn read(&self) -> Option<Bytes> {
        let mut bytes = self.bytes.lock();
        if let Some(data) = &*bytes {
            return Some(data.clone());
        }
        let data = FontData::load(&self.path, self.fingerprint)?;
        Some(bytes.insert(data.into_bytes()).clone())
    }
}

struct Face {
    file: Arc<FontFile>,
    index: u32,
}

impl FontSource for Face {
    fn load(&self) -> Option<Font> {
        Font::new(self.file.read()?, self.index)
    }
}

// FontStore also memoizes None in each face slot. Retry through its source
// so a transient failure never hides a subsequently available collection.
pub(super) fn font(store: &FontStore, index: usize) -> Option<Font> {
    store.font(index).or_else(|| store.source(index)?.load())
}

type Generation = (PathBuf, blake3::Hash);

#[derive(Default)]
struct FontCache {
    stores: HashMap<(Vec<Generation>, bool), Weak<FontStore>>,
    files: HashMap<Generation, Weak<FontFile>>,
}

// Derive face indices, metadata and fingerprint from a single snapshot.
// Drop the temporary bytes after each file, before taking the cache lock.
struct ScannedFile {
    path: PathBuf,
    fingerprint: blake3::Hash,
    faces: Vec<(u32, FontInfo)>,
}

fn scan(path: &Path) -> impl Iterator<Item = ScannedFile> {
    ignore::WalkBuilder::new(path)
        .standard_filters(false)
        .follow_links(true)
        .build()
        .flatten()
        .filter_map(|entry| {
            let path = entry.into_path();
            let ext = path.extension()?.to_str()?;
            if !["otf", "ttf", "otc", "ttc"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
                || !path.is_file()
            {
                return None;
            }
            let data = std::fs::read(&path).ok()?;
            let fingerprint = blake3::hash(&data);
            let faces = Font::iter(Bytes::new(data))
                .map(|font| (font.index(), font.info().clone()))
                .collect();
            Some(ScannedFile {
                path,
                fingerprint,
                faces,
            })
        })
}

static FONTS: LazyLock<Mutex<FontCache>> = LazyLock::new(Mutex::default);
static SYSTEM: LazyLock<Arc<FontStore>> = LazyLock::new(|| {
    // System discovery is process-wide. Its lazy files never participate
    // in custom path rescans, even if the paths happen to overlap.
    let mut store = FontStore::new();
    let mut files = HashMap::new();
    for (FontPath { path, index }, info) in fonts::system() {
        let file = files.entry(disk::key(&path)).or_insert_with(|| {
            Arc::new(FontFile {
                path,
                fingerprint: None,
                bytes: Mutex::default(),
            })
        });
        store.push((
            Face {
                file: file.clone(),
                index,
            },
            info,
        ));
    }
    store.extend(fonts::embedded());
    Arc::new(store)
});

/// Process-wide system and embedded fonts for background consumers such as
/// the minimap. The first call discovers metadata. Load faces on workers.
pub fn shared_font_store() -> &'static FontStore {
    &SYSTEM
}

// Custom paths precede the default book without repeating discovery or
// constructing another set of system faces.
struct SystemFace(usize);

impl FontSource for SystemFace {
    fn load(&self) -> Option<Font> {
        font(shared_font_store(), self.0)
    }
}

pub(super) fn fonts(paths: &[PathBuf], scan_system_fonts: bool, reload: bool) -> Arc<FontStore> {
    let system = scan_system_fonts.then(|| LazyLock::force(&SYSTEM));
    if paths.is_empty()
        && let Some(system) = system
    {
        return system.clone();
    }
    let scanned: Vec<_> = paths.iter().flat_map(|path| scan(path)).collect();
    let generations: Vec<_> = scanned
        .iter()
        .map(|file| (disk::key(&file.path), file.fingerprint))
        .collect();
    let key = (generations, scan_system_fonts);
    let mut cache = FONTS.lock();
    if !reload && let Some(found) = cache.stores.get(&key).and_then(Weak::upgrade) {
        return found;
    }
    cache.files.retain(|_, value| value.strong_count() > 0);
    let mut store = FontStore::new();
    for (generation, scanned) in key.0.iter().zip(scanned) {
        let entry = cache.files.entry(generation.clone()).or_default();
        let file = entry.upgrade().unwrap_or_else(|| {
            let file = Arc::new(FontFile {
                path: scanned.path,
                fingerprint: Some(scanned.fingerprint),
                bytes: Mutex::default(),
            });
            *entry = Arc::downgrade(&file);
            file
        });
        for (index, info) in scanned.faces {
            store.push((
                Face {
                    file: file.clone(),
                    index,
                },
                info,
            ));
        }
    }
    if let Some(system) = system {
        let mut index = 0;
        while let Some(info) = system.book().info(index) {
            store.push((SystemFace(index), info.clone()));
            index += 1;
        }
    } else {
        store.extend(fonts::embedded());
    }
    let store = Arc::new(store);
    cache.stores.retain(|_, value| value.strong_count() > 0);
    cache.stores.insert(key, Arc::downgrade(&store));
    store
}

pub(super) struct Packages {
    store: Arc<SystemPackages>,
    directories: [Option<PathBuf>; 2],
    requests: Sender<PackageSpec>,
    inflight: Mutex<HashSet<PackageSpec>>,
    failed: Mutex<HashMap<PackageSpec, Instant>>,
}

impl Packages {
    pub fn new(
        config: &ProjectConfig,
        downloader: impl Downloader,
    ) -> (Self, Receiver<PackageSpec>) {
        let data = config
            .package_path
            .as_ref()
            .map(FsPackages::new)
            .or_else(FsPackages::system_data);
        let cache = config
            .package_cache_path
            .as_ref()
            .map(FsPackages::new)
            .or_else(FsPackages::system_cache);
        // Share the watch paths with the index and keep store resolution live.
        let directories = [data.as_ref(), cache.as_ref()].map(|store| {
            let path = store?.path();
            Some(match disk::canonical_missing(path) {
                Ok(path) => path,
                Err(error) => {
                    tracing::warn!(?path, %error, "could not canonicalize package directory");
                    disk::normal(path)
                }
            })
        });
        let universe = UniversePackages::new(downloader);
        let (requests, rx) = crossbeam_channel::bounded(64);
        (
            Self {
                store: Arc::new(SystemPackages::from_parts(data, cache, universe)),
                directories,
                requests,
                inflight: Mutex::default(),
                failed: Mutex::default(),
            },
            rx,
        )
    }

    pub fn directories(&self) -> impl Iterator<Item = &Path> {
        self.directories.iter().flatten().map(PathBuf::as_path)
    }

    // PackageSpec fields are public. Recheck manually constructed specs as
    // well as parser-generated ones before handing them to the filesystem.
    fn valid(spec: &PackageSpec) -> bool {
        spec.to_string().parse::<PackageSpec>().as_ref() == Ok(spec)
    }

    pub fn resolve(&self, spec: &PackageSpec) -> FileResult<PathBuf> {
        if !Self::valid(spec) {
            return Err(FileError::AccessDenied);
        }
        for base in [self.store.data(), self.store.cache()]
            .into_iter()
            .flatten()
        {
            if let Some(root) = base.obtain(spec) {
                let dir = base
                    .path()
                    .canonicalize()
                    .map_err(|e| FileError::from_io(e, base.path()))?;
                return disk::contained(&disk::normal(&dir), root.path());
            }
        }
        Err(PackageError::NotFound(spec.clone()).into())
    }

    pub fn request(&self, spec: &PackageSpec) {
        if spec.namespace != UniversePackages::NAMESPACE
            || self.store.cache().is_none()
            || !Self::valid(spec)
            || self
                .failed
                .lock()
                .get(spec)
                .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        let mut active = self.inflight.lock();
        if active.insert(spec.clone()) && self.requests.try_send(spec.clone()).is_err() {
            active.remove(spec);
        }
    }

    pub fn start(&self, owner: Weak<Inner>, rx: Receiver<PackageSpec>) -> io::Result<()> {
        let store = self.store.clone();
        std::thread::Builder::new()
            .name("typeditor-packages".into())
            .spawn(move || {
                for spec in rx {
                    if owner.strong_count() == 0 {
                        break;
                    }
                    let result = store.obtain(&spec);
                    let Some(inner) = owner.upgrade() else { break };
                    match result {
                        Ok(_) => {
                            inner.packages.failed.lock().remove(&spec);
                            let _serial = inner.io.lock();
                            let ids = inner.state.lock().watched.package_inputs(&spec);
                            inner.refresh(ids, Refresh::Force);
                        }
                        Err(error) => {
                            tracing::warn!(%spec, %error, "package download failed");
                            inner
                                .packages
                                .failed
                                .lock()
                                .insert(spec.clone(), Instant::now());
                        }
                    }
                    inner.packages.inflight.lock().remove(&spec);
                }
            })?;
        Ok(())
    }
}
