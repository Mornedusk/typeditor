use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile,
    ProbeReport, ProtocolKind, RunningTurn,
};
use std::process::Command;

#[derive(Debug, Default)]
pub struct DshHarness;

impl HarnessAdapter for DshHarness {
    fn id(&self) -> &'static str {
        "dsh"
    }

    fn display_name(&self) -> &'static str {
        "DSH"
    }

    fn icon_id(&self) -> &'static str {
        "harness-dsh"
    }

    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Cli
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![self.protocol()],
            supports_acp: false,
            supports_thinking_effort: false,
            supported_efforts: vec![],
            supports_model_selection: false,
            supports_fast_mode: false,
            default_models: vec!["default".into()],
        }
    }

    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, true)
    }

    fn detect(&self) -> Option<DetectedInstallation> {
        probe::detect(
            &["dsh"],
            [
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "Programs/dsh/dsh.exe"),
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "dsh/dsh.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".dsh/bin/dsh.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".local/bin/dsh.exe"),
                #[cfg(windows)]
                probe::under(
                    "LOCALAPPDATA",
                    "Programs/DeepSeek Harness/resources/runtime/cli/bin/dsh.cmd",
                ),
                #[cfg(unix)]
                probe::under("HOME", ".local/bin/dsh"),
                #[cfg(target_os = "macos")]
                Some("/Applications/DSH.app/Contents/MacOS/dsh".into()),
            ],
        )
    }

    fn probe(&self, profile: &HarnessProfile) -> ProbeReport {
        probe::check(self, profile, probe::Check::VersionOrHelp)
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
            runner::OutputCodec::DshJsonl,
            configure,
        )
    }
}

pub(super) fn configure(cmd: &mut Command, profile: &HarnessProfile, request: &ChatTurnRequest) {
    cmd.args(["--profile", "headless", "--json"]);
    if let Some(session) = &request.session_id {
        cmd.arg("--session-id").arg(session);
    }
    cmd.args(&profile.extra_args).arg("-");
}
