use super::{probe, profile_for, protocol};
use crate::{
    AiError, DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile,
    LiveSession, ProbeReport, ProtocolKind,
};
use std::path::PathBuf;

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
        ProtocolKind::Acp
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![self.protocol()],
            supports_acp: true,
            supports_thinking_effort: true,
            supported_efforts: super::EFFORTS.to_vec(),
            supports_model_selection: true,
            supports_fast_mode: false,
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

    fn open_session(
        &self,
        profile: &HarnessProfile,
        project_root: PathBuf,
    ) -> Result<LiveSession, AiError> {
        protocol::open(self, profile, project_root, &["--profile", "acp"])
    }
}
