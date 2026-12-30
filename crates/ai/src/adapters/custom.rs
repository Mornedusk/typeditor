use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile,
    ProbeReport, ProtocolKind, RunningTurn,
};
use std::process::Command;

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
        ProtocolKind::Cli
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![
                ProtocolKind::Cli,
                ProtocolKind::Acp,
                ProtocolKind::AppServerJsonl,
                ProtocolKind::StreamJson,
            ],
            supports_acp: true,
            supports_thinking_effort: false,
            supported_efforts: vec![],
            supports_model_selection: false,
            supports_fast_mode: false,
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

    fn start_turn(
        &self,
        profile: &HarnessProfile,
        request: ChatTurnRequest,
    ) -> Result<RunningTurn, String> {
        use runner::OutputCodec;
        let codec = match profile.protocol {
            ProtocolKind::Cli => OutputCodec::RawText,
            ProtocolKind::StreamJson => OutputCodec::CustomStreamJson,
            ProtocolKind::Acp => OutputCodec::AcpRpc,
            ProtocolKind::AppServerJsonl => OutputCodec::AppServerRpc,
        };
        runner::start(self, profile, request, codec, configure)
    }
}

pub(super) fn configure(cmd: &mut Command, profile: &HarnessProfile, _: &ChatTurnRequest) {
    cmd.args(&profile.extra_args);
}
