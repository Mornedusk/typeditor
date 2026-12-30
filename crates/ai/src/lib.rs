//! UI-independent contracts for local AI harnesses and streaming chat.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
};

pub mod adapters;
pub use adapters::HarnessRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProtocolKind {
    Acp,
    AppServerJsonl,
    StreamJson,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThinkingEffort {
    Low,
    Medium,
    High,
    XHigh,
}

/// Static adapter capabilities, independent of any particular installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCapabilities {
    /// Protocol choices offered by this adapter, including its default.
    pub supported_protocols: Vec<ProtocolKind>,
    pub supports_acp: bool,
    pub supports_thinking_effort: bool,
    pub supported_efforts: Vec<ThinkingEffort>,
    pub supports_fast_mode: bool,
    /// Whether the adapter can pass the selected model to the harness.
    pub supports_model_selection: bool,
}

/// A model and its capabilities reported by the local harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    pub display_name: String,
    pub supported_efforts: Vec<ThinkingEffort>,
    pub default_effort: Option<ThinkingEffort>,
    pub supports_fast_mode: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredCatalog {
    pub models: Vec<DiscoveredModel>,
    pub default_model: Option<String>,
    pub note: Option<String>,
}

/// Multiple named profiles can share the same adapter implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessProfile {
    pub id: String,
    pub adapter_id: String,
    pub display_name: String,
    pub icon_id: String,
    pub protocol: ProtocolKind,
    pub executable_path: Option<PathBuf>,
    pub working_dir: Option<PathBuf>,
    /// Each entry is one argument, including any embedded spaces.
    pub extra_args: Vec<String>,
    pub default_model: String,
    pub effort: ThinkingEffort,
    pub fast_mode: bool,
    pub enabled: bool,
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedInstallation {
    pub executable_path: PathBuf,
    pub version: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub available: bool,
    pub resolved_path: Option<PathBuf>,
    pub version: Option<String>,
    pub message: String,
}

/// Context captured at send time. Preserve the selected text and line endings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatContextItem {
    pub path: Option<PathBuf>,
    pub label: String,
    /// One-based, inclusive source lines for display.
    pub line_range: Option<(u32, u32)>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurnRequest {
    pub prompt: String,
    pub contexts: Vec<ChatContextItem>,
    pub project_root: PathBuf,
    pub model: String,
    pub effort: ThinkingEffort,
    pub fast_mode: bool,
    pub session_id: Option<String>,
}

/// Ordered events for one turn. Completed, Failed and Cancelled are terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    Started {
        session_id: Option<String>,
    },
    /// Only the public progress summary exposed by the harness.
    ThinkingDelta(String),
    TextDelta(String),
    /// Within a turn, updates with the same call ID describe one tool invocation.
    ToolActivity {
        call_id: Option<String>,
        name: String,
        detail: String,
        done: bool,
    },
    /// Proposed changes require review. Byte ranges are half-open UTF-8 offsets.
    ProposedEdit {
        file: PathBuf,
        start_utf8: Option<usize>,
        end_utf8: Option<usize>,
        replacement: String,
    },
    Completed {
        session_id: Option<String>,
    },
    Failed(String),
    Cancelled,
}

pub struct RunningTurn {
    pub events: Receiver<ChatEvent>,
    cancel: Arc<AtomicBool>,
}

impl RunningTurn {
    pub fn new(events: Receiver<ChatEvent>, cancel: Arc<AtomicBool>) -> Self {
        Self { events, cancel }
    }

    /// Request cancellation without blocking the caller on process shutdown.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// Metadata must be available without I/O. Run detection and probing on a
/// background worker, without sending project contents to the harness.
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn icon_id(&self) -> &'static str;
    fn protocol(&self) -> ProtocolKind;
    fn capabilities(&self) -> HarnessCapabilities;
    fn default_profile(&self) -> HarnessProfile;
    fn detect(&self) -> Option<DetectedInstallation>;
    fn probe(&self, profile: &HarnessProfile) -> ProbeReport;
    /// Discover real available models and per-model capabilities from the
    /// locally installed harness CLI or configuration files. Run on a worker.
    fn discover_catalog(&self, _profile: &HarnessProfile) -> DiscoveredCatalog {
        DiscoveredCatalog::default()
    }

    /// Launch on a worker. Report launch errors here and stream subsequent events.
    fn start_turn(
        &self,
        profile: &HarnessProfile,
        request: ChatTurnRequest,
    ) -> Result<RunningTurn, String>;
}

#[cfg(test)]
mod contracts {
    use super::*;

    #[test]
    fn adapters_can_be_shared_across_workers() {
        fn assert_shared<T: ?Sized + Send + Sync>() {}
        assert_shared::<dyn HarnessAdapter>();
        assert_shared::<HarnessRegistry>();
    }

    #[test]
    fn discovered_catalog_round_trips_model_capabilities() -> serde_json::Result<()> {
        let catalog = DiscoveredCatalog {
            models: vec![DiscoveredModel {
                id: "local".into(),
                display_name: "本地模型".into(),
                supported_efforts: vec![ThinkingEffort::Low, ThinkingEffort::High],
                default_effort: Some(ThinkingEffort::High),
                supports_fast_mode: true,
            }],
            default_model: Some("local".into()),
            note: Some("来自本地配置".into()),
        };
        let encoded = serde_json::to_vec(&catalog)?;
        assert_eq!(
            serde_json::from_slice::<DiscoveredCatalog>(&encoded)?,
            catalog
        );
        Ok(())
    }

    #[test]
    fn default_discovery_returns_no_invented_models() {
        let adapter: &dyn HarnessAdapter = &adapters::CustomHarness;
        let profile = adapter.default_profile();
        assert_eq!(
            adapter.discover_catalog(&profile),
            DiscoveredCatalog::default()
        );
    }

    #[test]
    fn cancellation_signals_the_worker_and_keeps_the_event_channel_open() {
        let (sender, events) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let turn = RunningTurn::new(events, Arc::clone(&cancel));
        assert!(!cancel.load(Ordering::SeqCst));
        turn.cancel();
        turn.cancel();
        assert!(cancel.load(Ordering::SeqCst));
        sender.send(ChatEvent::Cancelled).unwrap();
        assert_eq!(turn.events.try_recv(), Ok(ChatEvent::Cancelled));
    }

    #[test]
    fn profile_preserves_protocol_effort_paths_and_argument_boundaries() {
        let json = serde_json::json!({
            "id": "writing",
            "adapter_id": "local",
            "display_name": "写作助手",
            "icon_id": "assistant",
            "protocol": "AppServerJsonl",
            "executable_path": "Tools With Spaces/agent",
            "working_dir": null,
            "extra_args": ["--profile", "long document"],
            "default_model": "local-model",
            "effort": "XHigh",
            "fast_mode": false,
            "enabled": true,
            "builtin": false
        });
        let profile: HarnessProfile = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(profile.protocol, ProtocolKind::AppServerJsonl);
        assert_eq!(profile.effort, ThinkingEffort::XHigh);
        assert_eq!(profile.extra_args, ["--profile", "long document"]);
        assert_eq!(serde_json::to_value(profile).unwrap(), json);
    }
}
