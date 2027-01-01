//! A fresh read tracker for each formula. This never commits dependencies to
//! the provider, which would replace the project compiler's reverse index.
use parking_lot::Mutex;
use std::sync::{Arc, LazyLock};
use typeditor_core::contracts::{BuildId, FrozenWorld, WorldProvider};
use typeditor_core::vfs::shared_font_store;
use typst::{
    Library, LibraryExt, World,
    diag::{FileError, FileResult},
    foundations::{Bytes, Datetime, Duration, Value},
    text::{Font, FontBook},
    utils::{LazyHash, hash128},
};
use typst_syntax::{FileId, Source};

static LIBRARY: LazyLock<LazyHash<Library>> = LazyLock::new(|| Library::default().into());

impl super::Compiler {
    pub(in crate::view) fn native_math_value(path: &str) -> Option<Value> {
        let mut names = path.split('.');
        let mut value = LIBRARY.math.scope().get(names.next()?)?.read().clone();
        for name in names {
            value = value.field(name, ()).ok()?;
        }
        Some(value)
    }
}

#[derive(Default)]
pub(super) struct Verification {
    // Independently edited Sources can have different span numbers. Compare
    // their strings once per distinct pair, never per formula.
    matched: Option<(u128, u128)>,
}

impl Verification {
    pub(super) fn freeze(
        &mut self,
        provider: Option<&dyn WorldProvider>,
        build: BuildId,
        source: &Source,
    ) -> Option<Environment> {
        let Some(provider) = provider else {
            return Some(Environment(None));
        };
        let world = provider.freeze(build).ok()?;
        if world.build_id() != build {
            return None;
        }
        let current = world.source(source.id()).ok()?;
        let pair = (hash128(source), hash128(&current));
        if self.matched != Some(pair) {
            if current.id() != source.id() || current.text() != source.text() {
                return None;
            }
            self.matched = Some(pair);
        }
        Some(Environment(Some(world)))
    }
}

pub(super) struct Environment(Option<Arc<dyn FrozenWorld>>);

impl Environment {
    fn project(&self) -> FileResult<&dyn FrozenWorld> {
        self.0.as_deref().ok_or(FileError::AccessDenied)
    }

    fn library(&self) -> &LazyHash<Library> {
        self.0
            .as_ref()
            .map_or_else(|| &*LIBRARY, |world| world.library())
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.0
            .as_ref()
            .map_or_else(|| shared_font_store().book(), |world| world.book())
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.0.as_ref().map_or_else(
            || shared_font_store().font(index),
            |world| world.font(index),
        )
    }

    pub(super) fn identity(&self, id: FileId) -> u128 {
        let epoch = self.0.as_ref().map(|world| world.build_id().project_epoch);
        hash128(&(id, epoch, self.library(), self.book()))
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Input {
    Source(FileId),
    File(FileId),
    Font(usize),
}

pub(super) struct Dependencies {
    inputs: Box<[Input]>,
    digest: blake3::Hash,
}

impl Dependencies {
    fn digest(inputs: &[Input], env: &Environment) -> Option<blake3::Hash> {
        let mut hasher = blake3::Hasher::new_derive_key("typeditor.math.inputs.v1");
        for &input in inputs {
            hasher.update(&hash128(&input).to_le_bytes());
            match input {
                Input::Source(id) => {
                    let source = env.project().ok()?.source(id).ok()?;
                    hasher.update(blake3::hash(source.text().as_bytes()).as_bytes());
                }
                Input::File(id) => {
                    let bytes = env.project().ok()?.file(id).ok()?;
                    hasher.update(blake3::hash(bytes.as_slice()).as_bytes());
                }
                Input::Font(index) => {
                    // Font hashes include lazy-hashed bytes and the face index.
                    hasher.update(&hash128(&env.font(index)).to_le_bytes());
                }
            }
        }
        Some(hasher.finalize())
    }

    pub(super) fn valid(&self, env: &Environment) -> bool {
        Self::digest(&self.inputs, env) == Some(self.digest)
    }

    pub(super) fn bytes(&self) -> usize {
        size_of_val(self.inputs.as_ref())
    }
}

pub(super) struct MicroWorld<'a> {
    source: Source,
    env: &'a Environment,
    reads: Mutex<Option<Vec<Input>>>,
}

impl super::Compiler {
    /// Bootstrap a bundled library from trusted static metadata in the same
    /// isolated environment as standalone formulas, without mounting a VFS.
    pub(in crate::view) fn embedded_metadata(
        program: &'static str,
    ) -> Option<typst::foundations::Value> {
        let world = MicroWorld::new(Source::detached(program), &Environment(None));
        let doc = typst::compile::<typeditor_core::contracts::PagedDocument>(&world)
            .output
            .ok()?;
        doc.introspector().elements().all().find_map(|elem| {
            Some(
                elem.to_packed::<typst::introspection::MetadataElem>()?
                    .value
                    .clone(),
            )
        })
    }
}

impl<'a> MicroWorld<'a> {
    pub(super) fn new(source: Source, env: &'a Environment) -> Self {
        Self {
            source,
            env,
            reads: Mutex::new(Some(Vec::new())),
        }
    }

    fn record(&self, input: Input) -> FileResult<()> {
        let mut reads = self.reads.lock();
        let inputs = reads.as_mut().ok_or(FileError::AccessDenied)?;
        if !inputs.contains(&input) {
            if inputs.len() >= 128 {
                *reads = None;
                return Err(FileError::AccessDenied);
            }
            inputs.push(input);
        }
        Ok(())
    }

    pub(super) fn dependencies(self) -> Option<Dependencies> {
        let inputs = self.reads.into_inner()?.into_boxed_slice();
        let digest = Dependencies::digest(&inputs, self.env)?;
        Some(Dependencies { inputs, digest })
    }
}

impl World for MicroWorld<'_> {
    fn library(&self) -> &LazyHash<Library> {
        self.env.library()
    }
    fn book(&self) -> &LazyHash<FontBook> {
        self.env.book()
    }
    fn main(&self) -> FileId {
        self.source.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main() {
            return Ok(self.source.clone());
        }
        // Immutable embedded modules need no project read tracking. Never
        // shadow a project file with a standalone snippet dependency.
        if self.env.0.is_none() {
            return super::super::math_service::embedded_source(id).ok_or(FileError::AccessDenied);
        }
        self.record(Input::Source(id))?;
        self.env.project()?.source(id)
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main() {
            return Ok(Bytes::from_string(self.source.clone()));
        }
        self.record(Input::File(id))?;
        self.env.project()?.file(id)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.record(Input::Font(index)).ok()?;
        self.env.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        // A calendar-dependent document has no stable cache key.
        *self.reads.lock() = None;
        self.env.0.as_ref()?.today(offset)
    }
}
