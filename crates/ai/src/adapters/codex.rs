use super::{probe, profile_for};
use crate::{
    DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile, ProbeReport,
    ProtocolKind, ThinkingEffort,
};

#[derive(Debug, Default)]
pub struct CodexHarness;

impl HarnessAdapter for CodexHarness {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn display_name(&self) -> &'static str {
        "Codex"
    }

    fn icon_id(&self) -> &'static str {
        "harness-codex"
    }

    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::AppServerJsonl
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supports_acp: false,
            supports_thinking_effort: true,
            supported_efforts: vec![
                ThinkingEffort::Low,
                ThinkingEffort::Medium,
                ThinkingEffort::High,
                ThinkingEffort::XHigh,
            ],
            supports_fast_mode: true,
            default_models: vec!["gpt-5.4".into(), "gpt-5.3-codex".into(), "o3".into()],
        }
    }

    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, true)
    }

    fn detect(&self) -> Option<DetectedInstallation> {
        probe::detect(
            &["codex"],
            [
                #[cfg(windows)]
                probe::under("APPDATA", "npm/codex.cmd"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".codex/bin/codex.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".local/bin/codex.exe"),
                #[cfg(unix)]
                probe::under("HOME", ".local/bin/codex"),
                #[cfg(unix)]
                Some("/opt/homebrew/bin/codex".into()),
                #[cfg(unix)]
                Some("/usr/local/bin/codex".into()),
            ],
        )
    }

    fn probe(&self, profile: &HarnessProfile) -> ProbeReport {
        probe::check(self, profile, probe::Check::Version)
    }
}
