use super::{probe, profile_for};
use crate::{
    DetectedInstallation, HarnessAdapter, HarnessCapabilities, HarnessProfile, ProbeReport,
    ProtocolKind, ThinkingEffort,
};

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
}
