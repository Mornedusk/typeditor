//! UI-independent contracts for discovering and configuring local AI harnesses.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod adapters;
pub use adapters::HarnessRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProtocolKind {
    Acp,
    AppServerJsonl,
    StreamJson,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThinkingEffort {
    Low,
    Medium,
    High,
    XHigh,
}

/// Static adapter capabilities, independent of any particular installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCapabilities {
    pub supports_acp: bool,
    pub supports_thinking_effort: bool,
    pub supported_efforts: Vec<ThinkingEffort>,
    pub supports_fast_mode: bool,
    pub default_models: Vec<String>,
}

/// Multiple named profiles can share the same adapter implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessProfile {
    pub id: String,
    pub adapter_id: String,
    pub display_name: String,
    pub icon_id: String,
    pub protocol: ProtocolKind,
    pub executable_path: Option<PathBuf>,
    pub working_dir: Option<PathBuf>,
    /// Each entry is one argument, including any embedded spaces.
    pub extra_args: Vec<String>,
    pub default_model: String,
    pub effort: ThinkingEffort,
    pub fast_mode: bool,
    pub enabled: bool,
    pub builtin: bool,
}

/// A malformed profile may contain private arguments. Report its location
/// without echoing the offending JSON value into diagnostics or logs.
#[derive(Debug, thiserror::Error)]
#[error("invalid harness profile at line {line}, column {column}")]
pub struct ProfileDecodeError {
    pub line: usize,
    pub column: usize,
}

impl HarnessProfile {
    pub fn from_json(json: &str) -> Result<Self, ProfileDecodeError> {
        serde_json::from_str(json).map_err(|error| {
            let line = error.line();
            let column = error.column();
            tracing::debug!(line, column, "failed to decode harness profile");
            ProfileDecodeError { line, column }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedInstallation {
    pub executable_path: PathBuf,
    pub version: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub available: bool,
    pub resolved_path: Option<PathBuf>,
    pub version: Option<String>,
    pub message: String,
}

/// Metadata must be available without I/O. Run detection and probing on a
/// background worker, without sending project contents to the harness.
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn icon_id(&self) -> &'static str;
    fn protocol(&self) -> ProtocolKind;
    fn capabilities(&self) -> HarnessCapabilities;
    fn default_profile(&self) -> HarnessProfile;
    fn detect(&self) -> Option<DetectedInstallation>;
    fn probe(&self, profile: &HarnessProfile) -> ProbeReport;
}

#[cfg(test)]
mod contracts {
    use super::*;

    #[test]
    fn adapters_can_be_shared_across_workers() {
        fn assert_shared<T: ?Sized + Send + Sync>() {}
        assert_shared::<dyn HarnessAdapter>();
        assert_shared::<HarnessRegistry>();
    }

    #[test]
    fn profile_preserves_protocol_effort_paths_and_argument_boundaries() {
        let json = serde_json::json!({
            "id": "writing",
            "adapter_id": "local",
            "display_name": "写作助手",
            "icon_id": "assistant",
            "protocol": "AppServerJsonl",
            "executable_path": "Tools With Spaces/agent",
            "working_dir": null,
            "extra_args": ["--profile", "long document"],
            "default_model": "local-model",
            "effort": "XHigh",
            "fast_mode": false,
            "enabled": true,
            "builtin": false
        });
        let profile = HarnessProfile::from_json(&json.to_string()).unwrap();
        assert_eq!(profile.protocol, ProtocolKind::AppServerJsonl);
        assert_eq!(profile.effort, ThinkingEffort::XHigh);
        assert_eq!(profile.extra_args, ["--profile", "long document"]);
        assert_eq!(serde_json::to_value(profile).unwrap(), json);
    }

    #[test]
    fn invalid_profile_diagnostics_do_not_echo_argument_values() {
        let error = HarnessProfile::from_json(r#"{"extra_args":"private-value"}"#).unwrap_err();
        assert_eq!(error.line, 1);
        assert!(!error.to_string().contains("private-value"));
        assert!(!format!("{error:?}").contains("private-value"));
    }
}
