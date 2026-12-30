#![cfg(feature = "headless")]

use bench::harness::Result;
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn bench() -> Command {
    Command::new(env!("CARGO_BIN_EXE_bench"))
}

fn generate(root: &Path, profile: &str, pages: &str) -> Result<Value> {
    let out = bench()
        .args([
            "generate",
            "--seed",
            "1428",
            "--pages",
            pages,
            "--profile",
            profile,
            "--out",
        ])
        .arg(root)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

#[test]
fn mixed_validates_chapter_and_landscape_boundary_without_clobbering() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let out = generate(root, "mixed", "31")?;
    assert_eq!(out["hz"], 240);
    assert_eq!(out["frame_period_ms"], 1000. / 240.);
    assert_eq!(out["work_budget_ms"], 3.5);
    assert_eq!(out["ui_performance"], "unverified");
    let repeat = bench()
        .args(["generate", "--hz", "120", "--pages", "31", "--out"])
        .arg(root)
        .output()?;
    assert!(repeat.status.success());
    let other: Value = serde_json::from_slice(&repeat.stdout)?;
    assert_eq!(other["hz"], 120);
    assert_eq!(other["work_budget_ms"], 7.8);
    assert_eq!(other["manifest"], out["manifest"]);
    let manifest = &out["manifest"];
    assert_eq!(manifest["inputs"]["chapter_files"], 2);
    assert_eq!(manifest["validation"]["pages"], 31);
    assert_eq!(manifest["validation"]["anchors"], 31);
    assert_eq!(manifest["validation"]["landscape_pages"], 1);
    let first = fs::read_to_string(root.join("chapters/001.typ"))?;
    assert_eq!(first.matches("#figure(").count(), 3);
    assert_eq!(first.matches("#table(").count(), 6);
    assert_eq!(first.matches("$ integral").count(), 6);
    assert_eq!(first.matches("#pagebreak(").count(), 29);
    assert_eq!(
        *manifest,
        serde_json::from_slice::<Value>(&fs::read(root.join("manifest.json"))?)?
    );
    fs::write(root.join("main.typ"), "Custom document")?;
    let retry = bench()
        .args(["generate", "--pages", "31", "--out"])
        .arg(root)
        .output()?;
    assert!(!retry.status.success());
    assert_eq!(
        fs::read_to_string(root.join("main.typ"))?,
        "Custom document"
    );
    Ok(())
}

#[test]
fn workflow_pipeline_repairs_diagnostics_diffs_and_exports_unsaved_input() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let generated = generate(root, "workflow", "11")?;
    let file = root.join("chapters/002.typ");
    let before = fs::read(&file)?;
    let run = bench()
        .args([
            "headless",
            "--hz",
            "120",
            "--window-scale",
            "1.75",
            "--profile",
            "workflow",
            "--pages",
            "11",
            "--rounds",
            "1",
            "--input",
        ])
        .arg(root)
        .output()?;
    assert!(
        run.status.success(),
        "{} {}",
        String::from_utf8_lossy(&run.stderr),
        String::from_utf8_lossy(&run.stdout)
    );
    let report: Value = serde_json::from_slice(&run.stdout)?;
    assert_eq!(report["hz"], 120);
    assert_eq!(report["frame_period_ms"], 1000. / 120.);
    assert_eq!(report["work_budget_ms"], 7.8);
    assert_eq!(report["ui_performance"], "unverified");
    assert_eq!(report["geometry_sweep"]["distinct_pages"], 11);
    assert_eq!(report["metrics"]["viewport_geometry"]["samples"], 10_000);
    assert_eq!(report["inputs"], generated["manifest"]["inputs"]);
    assert_eq!(report["validation"]["headings"], 44);
    assert_eq!(report["validation"]["labels"], 44);
    assert_eq!(report["validation"]["bibliography_entries"], 184);
    assert_eq!(report["injected_errors"], 1000);
    assert_eq!(report["max_changed_pages"], 1);
    let density = &report["raster_density"];
    assert_eq!(density["window_scale"], 1.75);
    assert_eq!(
        density["pixels_per_point"].as_f64().unwrap() as f32,
        (4. / 3. * 1.75) as f32
    );
    assert_eq!(density["verified_samples"], 3);
    assert!(density["verified_pixels"].as_u64().unwrap() > 0);
    assert!(density["native_tiles"].as_u64().unwrap() >= 3);
    assert_eq!(report["rss"]["source"], "process");
    for metric in [
        "incremental_compile",
        "visual_diff",
        "raster",
        "edit_to_publication",
    ] {
        let result = &report["metrics"][metric];
        assert_eq!(result["source"], "internal");
        assert_eq!(result["samples"], 3);
        assert_eq!(result["timeouts"], 0);
        assert_eq!(result["missing"], 0);
        assert!(result["p50_ms"].is_number() && result["p99_ms"].is_number());
    }
    for ext in ["pdf", "svg", "png"] {
        assert!(report["export_bytes"][ext].as_u64().is_some_and(|n| n > 0));
    }
    assert_eq!(before, fs::read(file)?);
    assert!(
        !report["unverified"]
            .as_array()
            .ok_or("unverified metrics missing")?
            .is_empty()
    );
    Ok(())
}

#[test]
fn bad_input_reports_failure_and_missing_samples() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let result = bench()
        .args(["headless", "--pages", "1", "--input"])
        .arg(dir.path())
        .output()?;
    assert!(!result.status.success());
    let report: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(report["success"], false);
    assert_eq!(report["hz"], 240);
    assert_eq!(report["metrics"]["cold_compile"]["missing"], 1);
    assert_eq!(report["metrics"]["cold_compile"]["p99_ms"], Value::Null);
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[test]
fn unsupported_cadence_is_rejected() -> Result<()> {
    for command in ["headless", "generate"] {
        let out = bench().args([command, "--hz", "60"]).output()?;
        assert_eq!(out.status.code(), Some(2));
    }
    Ok(())
}
