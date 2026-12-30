use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, DiscoveredCatalog, HarnessAdapter, HarnessCapabilities,
    HarnessProfile, ProbeReport, ProtocolKind, RunningTurn,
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

    fn discover_catalog(&self, _: &HarnessProfile) -> DiscoveredCatalog {
        DiscoveredCatalog::default()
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

pub(super) fn configure(
    cmd: &mut Command,
    profile: &HarnessProfile,
    request: &ChatTurnRequest,
) -> Result<(), String> {
    // Custom programs choose their own flag names. Only a standalone
    // {model} argument opts in to substitution, never shell interpolation.
    for arg in &profile.extra_args {
        if arg == "{model}" {
            let selected = runner::selected_model(profile, request);
            if selected.is_empty() {
                return Err("自定义助手参数需要模型名称。".into());
            }
            cmd.arg(selected);
        } else {
            cmd.arg(arg);
        }
    }
    Ok(())
}
