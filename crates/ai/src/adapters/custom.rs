use super::{probe, profile_for, protocol};
use crate::{
    AiError, DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile,
    LiveSession, ProbeReport, ProtocolKind,
};
use std::path::PathBuf;

#[derive(Debug, Default)]
pub struct CustomHarness;

impl HarnessAdapter for CustomHarness {
    fn id(&self) -> &'static str {
        "custom"
    }

    fn display_name(&self) -> &'static str {
        "Custom Harness"
    }

    fn icon_id(&self) -> &'static str {
        "harness-custom"
    }

    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Cli
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![
                ProtocolKind::Cli,
                ProtocolKind::Acp,
                ProtocolKind::AppServerJsonl,
            ],
            supports_acp: true,
            supports_thinking_effort: false,
            supported_efforts: vec![],
            supports_model_selection: true,
            supports_fast_mode: false,
        }
    }

    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, false)
    }

    fn detect(&self) -> Option<DetectedInstallation> {
        None
    }

    fn probe(&self, profile: &HarnessProfile) -> ProbeReport {
        probe::check(self, profile, probe::Check::Version)
    }

    fn open_session(
        &self,
        profile: &HarnessProfile,
        project_root: PathBuf,
    ) -> Result<LiveSession, AiError> {
        protocol::open(self, profile, project_root, &[])
    }
}
