//! Deterministic real-world Typst fixtures and headless measurements.
mod cadence;
mod fixture;
mod headless;
mod output;
mod stats;
mod validate;

pub use cadence::Cadence;
use crossbeam_channel::Receiver;
pub use fixture::{Variant, Workload};
pub use headless::{Headless, headless};
use std::{
    fs, io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use typeditor_core::{compiler::Compiler, contracts::*, vfs::Vfs};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Project {
    vfs: Vfs,
    compiler: Compiler,
    wake: Receiver<()>,
    timeout: Duration,
}

impl Project {
    fn open(root: &Path, timeout: Duration) -> Result<Self> {
        let vfs = Vfs::new(ProjectConfig::new(root.canonicalize()?, "main.typ"))?;
        let compiler = Compiler::new(Arc::new(vfs.clone()))?;
        let wake = compiler.subscribe();
        Ok(Self {
            vfs,
            compiler,
            wake,
            timeout,
        })
    }

    fn request(&self, trigger: BuildTrigger) -> Result<Arc<BuildPublication>> {
        let start = Instant::now();
        let id = self.vfs.build_id();
        let previous = self.compiler.latest().map_or(0, |p| p.sequence);
        self.compiler.request(id, trigger)?;
        loop {
            if let Some(p) = self.compiler.latest() {
                if p.id == id && p.sequence > previous {
                    return Ok(p);
                }
                if p.id > id {
                    return Err(format!("build {id:?} superseded by {:?}", p.id).into());
                }
            }
            self.wake
                .recv_timeout(self.timeout.saturating_sub(start.elapsed()))?;
        }
    }

    fn build(&self, trigger: BuildTrigger) -> Result<Arc<PreviewSnapshot>> {
        let p = self.request(trigger)?;
        if p.outcome == CompileOutcome::Success
            && let Some(snapshot) = &p.last_success
            && snapshot.id == p.id
            && snapshot.sequence == p.sequence
        {
            return Ok(snapshot.clone());
        }
        Err(format!("build {:?} failed: {:?}", p.id, p.diagnostics.first()).into())
    }
}

pub fn generate(workload: Workload, root: &Path, timeout: Duration) -> Result<serde_json::Value> {
    let manifest = root.join("manifest.json");
    let existing = manifest.is_file();
    let inputs = workload.materialize(root, existing)?;
    let project = Project::open(root, timeout)?;
    let snapshot = project.build(BuildTrigger::Initial)?;
    let validation = validate::check(&snapshot, workload)?;
    let report = serde_json::json!({
        "inputs": inputs, "validation": validation,
        "cargo_lock_blake3": lock_digest(),
    });
    let data = serde_json::to_vec_pretty(&report)?;
    if existing {
        if fs::read(&manifest)? != data {
            return Err(
                "validation differs from existing manifest, choose a fresh output directory".into(),
            );
        }
    } else {
        io::Write::write_all(&mut fs::File::create_new(manifest)?, &data)?;
    }
    let mut summary =
        serde_json::json!({"directory": root, "compile_ms":snapshot.compile_ms,"manifest":report});
    workload.hz.describe(&mut summary);
    Ok(summary)
}

fn lock_digest() -> String {
    blake3::hash(include_bytes!("../../../../Cargo.lock"))
        .to_hex()
        .to_string()
}
