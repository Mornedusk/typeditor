//! Harness plug-ins. Registration and profile reconciliation perform no I/O.
//! Run detection and probing on a background worker.

pub mod agy;
pub mod codex;
pub mod custom;
pub mod dsh;
pub mod probe;
mod process;
mod protocol;

pub use agy::AgyHarness;
pub use codex::CodexHarness;
pub use custom::CustomHarness;
pub use dsh::DshHarness;
pub use protocol::valid_session_id;

use crate::{
    AiError, HarnessAdapter, HarnessProfile, LiveSession, ProbeCode, ProbeReport, ThinkingEffort,
};
use std::{collections::HashSet, path::PathBuf, sync::Arc};

const EFFORTS: [ThinkingEffort; 4] = [
    ThinkingEffort::Low,
    ThinkingEffort::Medium,
    ThinkingEffort::High,
    ThinkingEffort::XHigh,
];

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
        mcp_servers: Vec::new(),
        default_model: String::new(),
        effort: ThinkingEffort::High,
        fast_mode: false,
        approval_mode: Default::default(),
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
            return probe::unavailable(ProbeCode::Disabled);
        }
        match self.get(&profile.adapter_id) {
            Some(adapter) => adapter.probe(profile),
            None => probe::unavailable(ProbeCode::UnknownAdapter),
        }
    }

    pub fn open_session(
        &self,
        profile: &HarnessProfile,
        project_root: PathBuf,
    ) -> Result<LiveSession, AiError> {
        if !profile.enabled {
            return Err(AiError::Disabled);
        }
        self.get(&profile.adapter_id)
            .ok_or(AiError::UnknownAdapter)?
            .open_session(profile, project_root)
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
                profile.protocol = default.protocol;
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
