use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, DiscoveredCatalog, HarnessAdapter, HarnessCapabilities,
    HarnessProfile, ProbeReport, ProtocolKind, RunningTurn,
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

    fn discover_catalog(&self, profile: &HarnessProfile) -> DiscoveredCatalog {
        probe::catalog_stdout(self, profile, &["models"])
            .map(|stdout| catalog(&stdout))
            .unwrap_or_default()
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

pub(super) fn configure(
    cmd: &mut Command,
    profile: &HarnessProfile,
    request: &ChatTurnRequest,
) -> Result<(), String> {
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
    Ok(())
}

pub(super) fn catalog(stdout: &str) -> DiscoveredCatalog {
    let mut seen = std::collections::HashSet::new();
    let models = stdout
        .lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            let (id, label) = (id.trim(), label.trim());
            if !id.starts_with(|c: char| c.is_ascii_alphanumeric())
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
                || label.is_empty()
                || label.chars().any(char::is_control)
                || !seen.insert(id)
            {
                return None;
            }
            let default_effort = id
                .rsplit_once('-')
                .and_then(|(_, e)| super::parse_effort(e));
            Some(crate::DiscoveredModel {
                id: id.into(),
                display_name: label.into(),
                supported_efforts: super::EFFORTS.to_vec(),
                default_effort,
                supports_fast_mode: false,
            })
        })
        .collect();
    DiscoveredCatalog {
        models,
        ..Default::default()
    }
}
