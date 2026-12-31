use super::*;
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

struct FontFile {
    path: PathBuf,
    bytes: OnceLock<Option<Bytes>>,
}

struct Face {
    file: Arc<FontFile>,
    index: u32,
}

impl FontSource for Face {
    fn load(&self) -> Option<Font> {
        let bytes = self
            .file
            .bytes
            .get_or_init(|| std::fs::read(&self.file.path).ok().map(Bytes::new));
        Font::new(bytes.clone()?, self.index)
    }
}

// Each face still has its own lazy FontStore slot. Only the file allocation
// is shared. Weak entries let project-only paths go with their last world.
#[derive(Default)]
struct FontCache {
    stores: HashMap<(Vec<PathBuf>, bool), Weak<FontStore>>,
    files: HashMap<PathBuf, Weak<FontFile>>,
}

impl FontCache {
    fn index(&mut self, store: &mut FontStore, faces: impl Iterator<Item = (FontPath, FontInfo)>) {
        for (FontPath { path, index }, info) in faces {
            let entry = self.files.entry(disk::key(&path)).or_default();
            let file = entry.upgrade().unwrap_or_else(|| {
                let file = Arc::new(FontFile {
                    path,
                    bytes: OnceLock::new(),
                });
                *entry = Arc::downgrade(&file);
                file
            });
            store.push((Face { file, index }, info));
        }
    }
}

static FONTS: LazyLock<Mutex<FontCache>> = LazyLock::new(Mutex::default);
static SYSTEM: LazyLock<Arc<FontStore>> = LazyLock::new(|| {
    let mut store = FontStore::new();
    FONTS.lock().index(&mut store, fonts::system());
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
        shared_font_store().font(self.0)
    }
}

pub(super) fn fonts(paths: &[PathBuf], scan_system_fonts: bool, reload: bool) -> Arc<FontStore> {
    // Initialize outside the cache lock, which discovery itself needs.
    let system = scan_system_fonts.then(|| LazyLock::force(&SYSTEM));
    if paths.is_empty()
        && let Some(system) = system
    {
        return system.clone();
    }
    let key = (paths.to_vec(), scan_system_fonts);
    let mut cache = FONTS.lock();
    if !reload && let Some(found) = cache.stores.get(&key).and_then(Weak::upgrade) {
        return found;
    }
    cache.files.retain(|_, value| value.strong_count() > 0);
    let mut store = FontStore::new();
    for path in paths {
        cache.index(&mut store, fonts::scan(path));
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
        let universe = UniversePackages::new(downloader);
        let (requests, rx) = crossbeam_channel::bounded(64);
        (
            Self {
                store: Arc::new(SystemPackages::from_parts(data, cache, universe)),
                requests,
                inflight: Mutex::default(),
                failed: Mutex::default(),
            },
            rx,
        )
    }

    pub fn directories(&self) -> impl Iterator<Item = &Path> {
        [self.store.data(), self.store.cache()]
            .into_iter()
            .flatten()
            .map(FsPackages::path)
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

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn collection_metadata_is_lazy_and_faces_share_one_read()
    -> Result<(), Box<dyn std::error::Error>> {
        // Construct a portable two-face TTC from bundled SFNTs. Table
        // offsets in a collection are relative to the collection header.
        let mut data = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        data.resize(20, 0);
        for (index, (font, _)) in fonts::embedded().take(2).enumerate() {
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
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("faces.ttc");
        std::fs::write(&path, data)?;
        let mut store = FontStore::new();
        let mut cache = FontCache::default();
        cache.index(
            &mut store,
            fonts::scan(dir.path()).map(|(path, mut info)| {
                info.family = "Microsoft YaHei".into();
                (path, info)
            }),
        );
        assert_eq!(store.book().select_family("microsoft yahei").count(), 2);
        assert_eq!(cache.files.len(), 1);
        let file = cache
            .files
            .values()
            .next()
            .and_then(Weak::upgrade)
            .ok_or("missing file")?;
        assert!(file.bytes.get().is_none());
        let first = store.font(0).ok_or("missing first face")?;
        std::fs::remove_file(path)?;
        let second = store.font(1).ok_or("second face tried to reread file")?;
        assert_ne!(first.index(), second.index());
        assert_eq!(
            first.data().as_slice().as_ptr(),
            second.data().as_slice().as_ptr()
        );
        Ok(())
    }
}
