use super::{
    Project, Result, Variant, Workload, lock_digest, output,
    stats::{Timings, sample_rss},
    validate,
};
use clap::Args;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use typeditor_core::contracts::*;
use typeditor_preview::layout::{RenderEngine, Viewport};

fn parse_scale(text: &str) -> Result<f64> {
    let scale = text.parse::<f64>()?;
    let density = (Viewport::default().scale() * scale) as f32;
    if !density.is_finite() || density <= 0. {
        return Err("window scale must yield a finite positive pixel density".into());
    }
    Ok(scale)
}

#[derive(Args, Debug)]
pub struct Headless {
    #[command(flatten)]
    workload: Workload,
    /// Verify and read an existing generated project. Otherwise use a temporary fixture.
    #[arg(long)]
    input: Option<PathBuf>,
    /// Measured edit rounds per target after two warm-up rounds.
    #[arg(long, default_value_t=1, value_parser=clap::value_parser!(u32).range(1..))]
    rounds: u32,
    /// Physical pixels per logical pixel, including fractional display scales.
    #[arg(long, default_value_t=1.25, value_parser=parse_scale)]
    window_scale: f64,
    /// Deadline for each compiler, preview or export wait.
    #[arg(long, default_value_t=600_000, value_parser=clap::value_parser!(u64).range(1..))]
    timeout_ms: u64,
}

impl Headless {
    fn targets(&self) -> Vec<u32> {
        let pages = self.workload.pages;
        let mut targets = vec![
            1,
            if pages >= 1428 {
                1428
            } else {
                pages.div_ceil(2)
            },
            pages,
        ];
        targets.dedup();
        targets
    }

    fn plan(&self) -> Timings {
        let mut timings = Timings::default();
        timings.plan("viewport_geometry", super::cadence::STEPS);
        for name in [
            "vfs_open",
            "cold_compile",
            "cold_publication",
            "cold_diff_index",
            "warmup",
            "export_pdf",
            "export_png",
            "export_svg",
        ] {
            timings.plan(name, 1);
        }
        if self.workload.workflow() {
            timings.plan("inject_diagnostics", 1);
            timings.plan("repair", 1);
        }
        let targets = self.targets();
        for name in [
            "edit_to_publication",
            "incremental_compile",
            "visual_diff",
            "raster",
            "demand_to_bgra",
            "search_first_batch",
        ] {
            timings.plan(name, u64::from(self.rounds) * targets.len() as u64);
        }
        for target in targets {
            timings.plan(&format!("compile_page_{target}"), u64::from(self.rounds));
        }
        timings
    }
}

fn edit(project: &Project, id: FileId, start: usize, length: usize, text: &str) -> Result<BuildId> {
    let base_rev = project.vfs.revision(id).ok_or("missing revision")?;
    let new_rev = FileRev(base_rev.0.checked_add(1).ok_or("revision overflow")?);
    let old = project.vfs.build_id();
    let build = project.vfs.apply_edit(EditTxn {
        id,
        base_rev,
        new_rev,
        range_utf8: start..start + length,
        inserted: text.into(),
        rope_snapshot: None,
    })?;
    if build <= old {
        return Err("editing a dependency did not advance the build".into());
    }
    tracing::debug!(?build, ?new_rev, ?id, "applied unsaved edit");
    Ok(build)
}

fn replace_reading(
    project: &Project,
    workload: Workload,
    target: u32,
    input: u64,
) -> Result<Arc<PreviewSnapshot>> {
    let id = project.vfs.file_id(workload.path_for_page(target))?;
    let (_, source) = project.vfs.source(id)?;
    let marker = format!("Station {target} / reading ");
    let start = source.text().find(&marker).ok_or("missing edit target")? + marker.len();
    let replacement = format!("{:010}", input % 10_000_000_000);
    let build = edit(project, id, start, 10, &replacement)?;
    let snapshot = project.build(BuildTrigger::Edit)?;
    if snapshot.id != build
        || !snapshot.is_incremental
        || snapshot.source_map.get(&id).map(|v| v.rev) != project.vfs.revision(id)
    {
        return Err("edit publication has a stale source or build ID".into());
    }
    Ok(snapshot)
}

/// Start with a clean snapshot. Syntax failures in the in-memory entry must
/// retain that lease and must disappear on an exact inverse transaction.
fn exercise_errors(
    project: &Project,
    snapshot: &PreviewSnapshot,
    times: &mut Timings,
) -> Result<usize> {
    let id = project.vfs.main();
    let invalid = "#let = 0\n".repeat(1000);
    let failed = times.measure("inject_diagnostics", || {
        edit(project, id, 0, 0, &invalid)?;
        project.request(BuildTrigger::Edit)
    })?;
    let errors = failed
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    if failed.outcome != CompileOutcome::Failure
        || errors < 1000
        || failed.last_success.as_ref().map(|s| (s.id, s.sequence))
            != Some((snapshot.id, snapshot.sequence))
    {
        return Err(format!(
            "bad failure publication ({errors} errors, expected at least 1000 and retained success)"
        )
        .into());
    }
    let repaired = times.measure("repair", || {
        edit(project, id, 0, invalid.len(), "")?;
        project.build(BuildTrigger::Edit)
    })?;
    if repaired.pages.len() != snapshot.pages.len()
        || repaired
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    {
        return Err("repair did not restore baseline layout".into());
    }
    Ok(errors)
}

fn page_for(snapshot: &PreviewSnapshot, target: u32) -> Result<u32> {
    let label = format!("page-{target}");
    snapshot
        .outline
        .iter()
        .find(|e| e.kind == OutlineKind::Label && e.title == label && e.page.is_some())
        .and_then(|e| e.page)
        .ok_or_else(|| format!("missing target {label}").into())
}

fn run(args: &Headless, times: &mut Timings, report: &mut Value) -> Result<()> {
    let temporary;
    let root = if let Some(path) = &args.input {
        path.as_path()
    } else {
        temporary = tempfile::tempdir()?;
        temporary.path()
    };
    let w = args.workload;
    report["inputs"] = json!(w.materialize(root, args.input.is_some())?);
    let timeout = Duration::from_millis(args.timeout_ms);
    let project = times.measure("vfs_open", || Project::open(root, timeout))?;
    report["compile_threads"] = json!(project.compiler.status().compile_threads);
    let mut snapshot =
        times.measure("cold_publication", || project.build(BuildTrigger::Initial))?;
    times.record("cold_compile", snapshot.compile_ms);
    report["validation"] = json!(validate::check(&snapshot, w)?);
    report["geometry_sweep"] =
        w.hz.sweep(snapshot.pages.clone(), args.window_scale, times)?;
    if w.workflow() {
        report["injected_errors"] = json!(exercise_errors(&project, &snapshot, times)?);
    }
    let mut engine = RenderEngine::new(256)?;
    let mut digests = times.measure("cold_diff_index", || {
        output::index(&mut engine, &snapshot, timeout)
    })?;
    let targets = args.targets();
    let mut input = 0u64;
    let mut slowest = None;
    let mut max_changed = 0;
    let mut verified_samples = 0u64;
    let mut verified_pixels = 0u64;
    let mut native_tiles = 0usize;
    let mut run_round = |round: u64, measurements: &mut Timings| -> Result<()> {
        for &target in &targets {
            input += 1;
            let _span = tracing::info_span!("edit", input_id = input, round, target).entered();
            snapshot = measurements.measure("edit_to_publication", || {
                replace_reading(&project, w, target, input)
            })?;
            measurements.record("incremental_compile", snapshot.compile_ms);
            measurements.record(&format!("compile_page_{target}"), snapshot.compile_ms);
            let physical = page_for(&snapshot, target)?;
            let changed = measurements.measure("visual_diff", || {
                let next = output::index(&mut engine, &snapshot, timeout)?;
                let changed = output::diff(&digests, &next);
                digests = next;
                Ok(changed)
            })?;
            if changed.is_empty() || (w.variant != Variant::Flow && changed != [target]) {
                return Err(
                    format!("edit on {target} changed unexpected pages {changed:?}").into(),
                );
            }
            let raster = measurements.measure("demand_to_bgra", || {
                output::render(&mut engine, &snapshot, physical, args.window_scale, timeout)
            })?;
            measurements.record("raster", raster.ms);
            if round >= 2 {
                verified_samples += 1;
                verified_pixels += raster.pixels;
                native_tiles += raster.tiles;
            }
            let index = project.compiler.search_index(snapshot.id)?;
            let needle = if w.workflow() {
                format!("@study-{:05}", w.bibliography())
            } else {
                format!("#River survey {target}")
            };
            let hits = measurements.measure("search_first_batch", || {
                Ok(index.search_cursor(&needle, true, 0, 100).0)
            })?;
            if hits.is_empty() || hits.len() > 100 {
                return Err("invalid search batch".into());
            }
            if round >= 2 {
                max_changed = max_changed.max(changed.len());
                if slowest
                    .as_ref()
                    .is_none_or(|(ms, _)| snapshot.compile_ms > *ms)
                {
                    slowest = Some((
                        snapshot.compile_ms,
                        json!({
                            "input_id":input,"build_id":snapshot.id,"target":target,
                            "compile_ms":snapshot.compile_ms,"changed_pages":changed,
                        }),
                    ));
                }
            }
        }
        Ok(())
    };
    times.measure("warmup", || {
        let mut warmup = Timings::default();
        run_round(0, &mut warmup)?;
        run_round(1, &mut warmup)
    })?;
    for round in 2..u64::from(args.rounds) + 2 {
        run_round(round, times)?;
    }
    report["slowest_compile"] = json!(slowest.map(|(_, value)| value));
    report["max_changed_pages"] = json!(max_changed);
    report["raster_density"] = json!({
        "window_scale": args.window_scale,
        "pixels_per_point": (Viewport::default().scale() * args.window_scale) as f32,
        "verified_samples": verified_samples,
        "verified_pixels": verified_pixels,
        "native_tiles": native_tiles,
    });
    report["stale_raster_drops"] = json!(engine.stats().stale_drops);
    if !project.compiler.memory_status().allow_export() {
        return Err("export paused under critical memory pressure".into());
    }
    let page = page_for(&snapshot, targets[targets.len() / 2])?;
    let mut sizes = BTreeMap::new();
    for ext in ["pdf", "png", "svg"] {
        let bytes = times.measure(&format!("export_{ext}"), || {
            output::export(&snapshot, page, ext, timeout)
        })?;
        sizes.insert(ext, bytes);
    }
    report["export_bytes"] = json!(sizes);
    Ok(())
}

/// Always return a report, even if later stages could not run.
pub fn headless(args: Headless) -> Value {
    let mut times = args.plan();
    let mut report = json!({
        "mode":"headless","platform":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "debug_assertions":cfg!(debug_assertions),"logical_cpus":std::thread::available_parallelism().ok().map(|n|n.get()),
        "cargo_lock_blake3":lock_digest(),"workload":args.workload,"rounds":args.rounds,
        "timeout_ms":args.timeout_ms,"targets":args.targets(),"warmup_rounds":2,
        "unverified":["presentation_latency","gpu_atlas","dropped_frames","ime","window_replay","gpu_tile_presentation"]
    });
    args.workload.hz.describe(&mut report);
    let (result, rss) = sample_rss(|| run(&args, &mut times, &mut report));
    report["rss"] = json!(rss);
    report["metrics"] = json!(times.finish());
    report["success"] = json!(result.is_ok());
    if let Err(error) = result {
        report["error"] = json!(error.to_string());
    }
    report
}
