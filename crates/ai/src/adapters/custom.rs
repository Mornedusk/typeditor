use super::{probe, profile_for};
use crate::{
    DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile, ProbeReport,
    ProtocolKind, ThinkingEffort,
};

#[derive(Debug, Default)]
pub struct CustomHarness;

impl HarnessAdapter for CustomHarness {
    fn id(&self) -> &'static str {
        "custom"
    }

    fn display_name(&self) -> &'static str {
        "自定义 Harness"
    }

    fn icon_id(&self) -> &'static str {
        "harness-custom"
    }

    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Acp
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supports_acp: true,
            supports_thinking_effort: true,
            supported_efforts: vec![
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High,
                ThinkingEffort::XHigh,
            ],
            supports_fast_mode: true,
            default_models: vec![],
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
}
