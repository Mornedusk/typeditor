//! Headless workload names and per-metric sample accounting for JSON reports.
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum WorkloadProfile {
    Mixed,
    Workflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementSource {
    Presented,
    SubmissionProxy,
    Process,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSummary {
    pub source: MeasurementSource,
    pub samples: u64,
    pub timeouts: u64,
    pub missing: u64,
    pub p50_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub max_ms: Option<f64>,
}

#[cfg(feature = "window")]
pub use typeditor_app::contracts::{FrameStage, ReplayAction, ReplayDriver, ReplayEvent};
