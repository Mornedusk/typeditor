use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, DiscoveredCatalog, HarnessAdapter, HarnessCapabilities,
    HarnessProfile, ProbeReport, ProtocolKind, RunningTurn,
};
use std::process::Command;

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
        ProtocolKind::Cli
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![self.protocol()],
            supports_acp: false,
            supports_thinking_effort: true,
            supported_efforts: super::EFFORTS.to_vec(),
            supports_model_selection: true,
            supports_fast_mode: true,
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

    fn discover_catalog(&self, profile: &HarnessProfile) -> DiscoveredCatalog {
        if !profile.enabled {
            return DiscoveredCatalog::default();
        }
        probe::harness_home("CODEX_HOME", ".codex")
            .map(|home| catalog(&home))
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
            runner::OutputCodec::CodexJsonl,
            configure,
        )
    }
}

pub(super) fn configure(
    cmd: &mut Command,
    profile: &HarnessProfile,
    request: &ChatTurnRequest,
) -> Result<(), String> {
    cmd.arg("exec");
    if request.fast_mode {
        cmd.args(["--service-tier", "fast"]);
    }
    cmd.args(["--sandbox", "read-only"]);
    if request.session_id.is_some() {
        cmd.arg("resume");
    }
    cmd.args([
        "--json",
        "--skip-git-repo-check",
        "--effort",
        runner::effort(request.effort),
    ]);
    runner::model(cmd, profile, request);
    cmd.args(&profile.extra_args).arg("--");
    if let Some(session) = &request.session_id {
        cmd.arg(session);
    }
    cmd.arg("-");
    Ok(())
}

pub(super) fn catalog(home: &std::path::Path) -> DiscoveredCatalog {
    let default_model = std::fs::read_to_string(home.join("config.toml"))
        .ok()
        .and_then(|config| configured_model(&config));
    let cache = std::fs::File::open(home.join("models_cache.json"))
        .ok()
        .and_then(|f| {
            serde_json::from_reader::<_, serde_json::Value>(std::io::BufReader::new(f)).ok()
        });
    let mut entries: Vec<_> = cache
        .as_ref()
        .and_then(|c| c["models"].as_array())
        .into_iter()
        .flatten()
        .filter(|m| m.get("visibility").is_none_or(|v| v == "list"))
        .collect();
    entries.sort_by_key(|m| m["priority"].as_i64().unwrap_or(i64::MAX));
    let mut seen = std::collections::HashSet::new();
    let models = entries
        .into_iter()
        .filter_map(|m| {
            let id = m["slug"].as_str()?.trim();
            if id.is_empty() || !seen.insert(id) {
                return None;
            }
            let display_name = m["display_name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let mut supported_efforts = vec![];
            for level in m["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if let Some(e) = level["effort"].as_str().and_then(super::parse_effort)
                    && !supported_efforts.contains(&e)
                {
                    supported_efforts.push(e);
                }
            }
            let fast = m["additional_speed_tiers"]
                .as_array()
                .is_some_and(|tiers| tiers.iter().any(|v| v == "fast"))
                || m["service_tiers"].as_array().is_some_and(|tiers| {
                    tiers.iter().any(|v| {
                        matches!(v["id"].as_str(), Some("priority" | "fast")) || v["name"] == "Fast"
                    })
                });
            Some(crate::DiscoveredModel {
                id: id.into(),
                display_name: display_name.into(),
                supported_efforts,
                default_effort: m["default_reasoning_level"]
                    .as_str()
                    .and_then(super::parse_effort),
                supports_fast_mode: fast,
            })
        })
        .collect();
    DiscoveredCatalog {
        models,
        default_model,
        note: None,
    }
}

fn configured_model(config: &str) -> Option<String> {
    for line in config
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .take_while(|s| !s.starts_with('['))
    {
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "model" {
            continue;
        }
        let raw = raw.trim_start();
        let model = if let Some(literal) = raw.strip_prefix('\'') {
            literal.split_once('\'')?.0.to_owned()
        } else {
            serde_json::Deserializer::from_str(raw)
                .into_iter::<String>()
                .next()?
                .ok()?
        };
        return (!model.trim().is_empty()).then_some(model);
    }
    None
}
