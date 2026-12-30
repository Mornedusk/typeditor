use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile,
    ProbeReport, ProtocolKind, RunningTurn, ThinkingEffort,
};
use std::process::Command;

#[derive(Debug, Default)]
pub struct AgyHarness;

impl HarnessAdapter for AgyHarness {
    fn id(&self) -> &'static str {
        "agy"
    }

    fn display_name(&self) -> &'static str {
        "Antigravity (AGY)"
    }

    fn icon_id(&self) -> &'static str {
        "harness-agy"
    }

    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::StreamJson
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![self.protocol()],
            supports_acp: false,
            supports_thinking_effort: true,
            supported_efforts: vec![
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High,
                ThinkingEffort::XHigh,
            ],
            supports_model_selection: true,
            supports_fast_mode: false,
            default_models: vec![
                "gemini-4-neon".into(),
                "gemini-3.5-pro".into(),
                "gemini-3.5-flash".into(),
            ],
        }
    }

    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, true)
    }

    fn detect(&self) -> Option<DetectedInstallation> {
        probe::detect(
            &["agy", "antigravity"],
            [
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "Programs/Antigravity/bin/agy.cmd"),
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "Programs/Antigravity/agy.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".antigravity/bin/agy.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".local/bin/agy.exe"),
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "agy/bin/agy.exe"),
                #[cfg(unix)]
                probe::under("HOME", ".local/bin/agy"),
                #[cfg(target_os = "macos")]
                Some("/Applications/Antigravity.app/Contents/Resources/app/bin/agy".into()),
            ],
        )
    }

    fn probe(&self, profile: &HarnessProfile) -> ProbeReport {
        probe::check(self, profile, probe::Check::Version)
    }

    fn start_turn(
        &self,
        profile: &HarnessProfile,
        request: ChatTurnRequest,
    ) -> Result<RunningTurn, String> {
        runner::start(
            self,
            profile,
            request,
            runner::OutputCodec::AgyStreamJson,
            configure,
        )
    }
}

pub(super) fn configure(cmd: &mut Command, profile: &HarnessProfile, request: &ChatTurnRequest) {
    cmd.args([
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--mode",
        "plan",
        "--effort",
        runner::effort(request.effort),
    ]);
    runner::model(cmd, profile, request);
    if let Some(session) = &request.session_id {
        cmd.arg("--conversation").arg(session);
    }
    cmd.args(&profile.extra_args);
}
