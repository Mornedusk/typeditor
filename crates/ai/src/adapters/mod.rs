//! Harness plug-ins. Registration and profile reconciliation perform no I/O.
//! Run detection and probing on a background worker.

pub mod agy;
pub mod codex;
pub mod custom;
pub mod dsh;
pub mod probe;
mod process;
mod runner;

pub use agy::AgyHarness;
pub use codex::CodexHarness;
pub use custom::CustomHarness;
pub use dsh::DshHarness;

use crate::{
    ChatTurnRequest, DiscoveredCatalog, HarnessAdapter, HarnessProfile, ProbeReport, RunningTurn,
    ThinkingEffort,
};
use std::{collections::HashSet, sync::Arc};

const EFFORTS: [ThinkingEffort; 4] = [
    ThinkingEffort::Low,
    ThinkingEffort::Medium,
    ThinkingEffort::High,
    ThinkingEffort::XHigh,
];

fn parse_effort(value: &str) -> Option<ThinkingEffort> {
    EFFORTS.into_iter().find(|&e| runner::effort(e) == value)
}

fn profile_for(adapter: &dyn HarnessAdapter, builtin: bool) -> HarnessProfile {
    HarnessProfile {
        id: adapter.id().into(),
        adapter_id: adapter.id().into(),
        display_name: adapter.display_name().into(),
        icon_id: adapter.icon_id().into(),
        protocol: adapter.protocol(),
        executable_path: None,
        working_dir: None,
        extra_args: Vec::new(),
        default_model: String::new(),
        effort: ThinkingEffort::High,
        fast_mode: false,
        enabled: true,
        builtin,
    }
}

#[derive(Clone, Default)]
pub struct HarnessRegistry {
    adapters: Vec<Arc<dyn HarnessAdapter>>,
}

impl HarnessRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(CodexHarness));
        registry.register(Arc::new(DshHarness));
        registry.register(Arc::new(AgyHarness));
        registry.register(Arc::new(CustomHarness));
        registry
    }

    /// Re-registering an ID replaces its implementation without reordering the UI.
    pub fn register(&mut self, adapter: Arc<dyn HarnessAdapter>) {
        if let Some(slot) = self.adapters.iter_mut().find(|a| a.id() == adapter.id()) {
            *slot = adapter;
        } else {
            self.adapters.push(adapter);
        }
    }

    pub fn adapters(&self) -> &[Arc<dyn HarnessAdapter>] {
        &self.adapters
    }

    pub fn get(&self, adapter_id: &str) -> Option<&Arc<dyn HarnessAdapter>> {
        self.adapters.iter().find(|a| a.id() == adapter_id)
    }

    /// Only adapters declaring a built-in profile get a permanent settings row.
    pub fn default_profiles(&self) -> Vec<HarnessProfile> {
        self.adapters
            .iter()
            .map(|a| a.default_profile())
            .filter(|p| p.builtin)
            .collect()
    }

    pub fn probe_profile(&self, profile: &HarnessProfile) -> ProbeReport {
        // Enforce the policy before dispatch, including for external adapters.
        if !profile.enabled {
            return probe::disabled();
        }
        match self.get(&profile.adapter_id) {
            Some(adapter) => adapter.probe(profile),
            None => probe::unavailable("未注册此助手，请检查配置。"),
        }
    }

    /// Reads local metadata or invokes the adapter's read-only discovery command.
    pub fn discover_catalog(&self, profile: &HarnessProfile) -> DiscoveredCatalog {
        if !profile.enabled {
            return DiscoveredCatalog::default();
        }
        self.get(&profile.adapter_id)
            .map(|adapter| adapter.discover_catalog(profile))
            .unwrap_or_default()
    }

    pub fn start_turn(
        &self,
        profile: &HarnessProfile,
        request: ChatTurnRequest,
    ) -> Result<RunningTurn, String> {
        if !profile.enabled {
            return Err("助手已禁用，未启动程序。".into());
        }
        self.get(&profile.adapter_id)
            .ok_or("未注册此助手，请检查配置。")?
            .start_turn(profile, request)
    }

    pub fn new_custom_profile(&self, id: String, display_name: String) -> HarnessProfile {
        let template = self.get(CustomHarness.id()).map_or_else(
            || CustomHarness.default_profile(),
            |adapter| adapter.default_profile(),
        );
        HarnessProfile {
            id,
            display_name,
            builtin: false,
            ..template
        }
    }

    /// Preserve saved order and user settings. Reserve built-in IDs for their
    /// owning adapters, keep the first valid row, then append missing defaults.
    pub fn reconcile_profiles(&self, saved: Vec<HarnessProfile>) -> Vec<HarnessProfile> {
        let defaults = self.default_profiles();
        let mut seen = HashSet::new();
        let mut profiles = Vec::with_capacity(saved.len().max(defaults.len()));
        for mut profile in saved {
            if profile.id.trim().is_empty() {
                continue;
            }
            if let Some(default) = defaults.iter().find(|p| p.id == profile.id) {
                if default.adapter_id != profile.adapter_id {
                    continue;
                }
                profile.icon_id.clone_from(&default.icon_id);
                profile.builtin = true;
            } else {
                profile.builtin = false;
            }
            if seen.insert(profile.id.clone()) {
                profiles.push(profile);
            }
        }
        profiles.extend(defaults.into_iter().filter(|p| !seen.contains(&p.id)));
        profiles
    }
}

#[cfg(test)]
mod tests;
