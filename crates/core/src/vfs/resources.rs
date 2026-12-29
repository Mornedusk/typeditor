use super::*;
use std::sync::{LazyLock, Weak};
use std::time::{Duration, Instant};
use typst::diag::PackageError;
use typst_kit::{
    downloader::Downloader,
    fonts::{self, FontStore},
    packages::{FsPackages, SystemPackages, UniversePackages},
};

type FontCache = HashMap<(Vec<PathBuf>, bool), Weak<FontStore>>;
static FONTS: LazyLock<Mutex<FontCache>> = LazyLock::new(Mutex::default);

pub(super) fn fonts(paths: &[PathBuf], scan_system_fonts: bool, reload: bool) -> Arc<FontStore> {
    let key = (paths.to_vec(), scan_system_fonts);
    let mut cache = FONTS.lock();
    if !reload && let Some(found) = cache.get(&key).and_then(Weak::upgrade) {
        return found;
    }
    let mut store = FontStore::new();
    for path in paths {
        store.extend(fonts::scan(path));
    }
    if scan_system_fonts {
        store.extend(fonts::system());
    }
    store.extend(fonts::embedded());
    for family in [
        "libertinus serif",
        "new computer modern",
        "dejavu sans mono",
        "microsoft yahei",
        "simsun",
        "noto serif cjk sc",
        "pingfang sc",
    ] {
        if let Some(index) = store.book().select(family, Default::default()) {
            store.font(index);
        }
    }
    let store = Arc::new(store);
    cache.retain(|_, value| value.strong_count() > 0);
    cache.insert(key, Arc::downgrade(&store));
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
                            let ids = inner
                                .state
                                .lock()
                                .records
                                .keys()
                                .copied()
                                .filter(|&id| package(id) == Some(&spec))
                                .collect::<Vec<_>>();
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
