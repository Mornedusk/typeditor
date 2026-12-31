//! UI-independent contracts for local AI harnesses and persistent sessions.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::{Receiver, SyncSender, TrySendError},
};

pub mod adapters;
pub use adapters::HarnessRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProtocolKind {
    #[serde(alias = "StreamJson")]
    Acp,
    AppServerJsonl,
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
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub default_model: String,
    pub effort: ThinkingEffort,
    #[serde(default)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CommandKind {
    Command,
    Skill,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommand {
    /// Harness-provided prefix used to invoke this command or skill.
    #[serde(default = "default_command_trigger")]
    pub trigger: char,
    pub name: String,
    pub description: String,
    pub argument_hint: Option<String>,
    pub kind: CommandKind,
}

fn default_command_trigger() -> char {
    '/'
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConfigCategory {
    Model,
    ThoughtLevel,
    Mode,
    FastMode,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChoice {
    pub value: String,
    pub label: String,
    pub group: Option<String>,
    pub description: Option<String>,
}

/// Live selection and available choices reported by the active harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    pub category: ConfigCategory,
    pub current_value: String,
    pub choices: Vec<ConfigChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used_tokens: u64,
    pub max_tokens: u64,
    pub percent: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: String,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalKind {
    Command,
    FileChange,
    Permission,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalOption {
    pub id: String,
    pub label: String,
    pub allow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub request_id: String,
    pub kind: ApprovalKind,
    pub title: String,
    pub detail: String,
    pub options: Vec<ApprovalOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub request_id: String,
    pub prompt: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
    pub allow_custom: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuoteRole {
    User,
    Assistant,
    Diff,
}

/// A quoted passage or inline review comment attached to a specific excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteAnchor {
    pub turn_index: usize,
    pub role: QuoteRole,
    pub excerpt: String,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCapabilities {
    pub supports_list_sessions: bool,
    pub supports_resume_session: bool,
    pub supports_images: bool,
    pub supports_cancel: bool,
}

/// One connection may deliver many turns before disconnection.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Connected {
        session_id: String,
        agent_name: String,
        capabilities: SessionCapabilities,
    },
    ConfigOptionsUpdated(Vec<ConfigOption>),
    CommandsUpdated(Vec<SlashCommand>),
    SessionsListed(Vec<SessionSummary>),
    UsageUpdated(ContextUsage),
    TurnStarted {
        turn_id: Option<String>,
    },
    /// Markdown progress or reasoning text explicitly streamed by the harness.
    ThinkingDelta(String),
    TextDelta(String),
    /// Replacement snapshot keyed by call ID within a turn. Output includes
    /// streamed data so far, superseded by the peer's final aggregate if present.
    /// Display snippets are redacted and limited to 16 KiB each. Never execute
    /// or apply them as edits.
    ToolActivity {
        call_id: Option<String>,
        name: String,
        detail: String,
        done: bool,
        status: Option<String>,
        input: Option<String>,
        output: Option<String>,
        exit_code: Option<i32>,
    },
    /// Proposed changes require review. Byte ranges are half-open UTF-8 offsets.
    ProposedEdit {
        file: PathBuf,
        /// Exact pre-edit text, when supplied, for matching against the frozen revision.
        old_text: Option<String>,
        start_utf8: Option<usize>,
        end_utf8: Option<usize>,
        replacement: String,
    },
    ApprovalRequested(ApprovalRequest),
    QuestionRequested(QuestionRequest),
    TurnCompleted {
        session_id: Option<String>,
    },
    TurnCancelled,
    /// Non-terminal auxiliary command failure. Keep the active turn and open
    /// requests intact. Only a failed configuration change carries an option ID.
    CommandError {
        option_id: Option<String>,
        message: String,
    },
    /// The harness rejected `NewSession` or `ResumeSession`. Keep the previous
    /// session active and clear the pending switch.
    SessionSwitchFailed(String),
    /// Terminal turn or session failure. Adapters must sanitize errors before
    /// publication and omit raw stderr and secrets.
    Error(String),
    Disconnected(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    SendPrompt {
        /// Current user input. Adapters MUST parse slash commands and skill
        /// triggers exclusively from `prompt`, never from `prior_context`.
        prompt: String,
        /// Conversation history carried over from another harness, if any.
        prior_context: Option<String>,
        contexts: Vec<ChatContextItem>,
        quotes: Vec<QuoteAnchor>,
    },
    CancelTurn,
    SetConfigOption {
        option_id: String,
        value: String,
    },
    RespondApproval {
        request_id: String,
        option_id: String,
    },
    RespondQuestion {
        request_id: String,
        answers: Vec<String>,
    },
    NewSession,
    ResumeSession {
        session_id: String,
    },
    ListSessions,
    Shutdown,
}

/// A single consumer owns the event stream. Workers must also handle command
/// channel closure as shutdown if the queue was full during drop.
pub struct LiveSession {
    commands: SyncSender<SessionCommand>,
    pub events: Receiver<SessionEvent>,
    cancel_flag: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
}

impl LiveSession {
    pub fn new(
        commands: SyncSender<SessionCommand>,
        events: Receiver<SessionEvent>,
        cancel_flag: Arc<AtomicBool>,
    ) -> Self {
        Self {
            commands,
            events,
            cancel_flag,
            pid: Arc::default(),
        }
    }

    /// Direct child of this session, if spawned and still running. Persistent
    /// transports keep their PID across turns. Raw CLI runs one child per turn.
    pub fn pid(&self) -> Option<u32> {
        std::num::NonZeroU32::new(self.pid.load(Ordering::Relaxed)).map(Into::into)
    }

    /// Enqueue without blocking the UI or leaking command contents on failure.
    pub fn send(&self, cmd: SessionCommand) -> Result<(), String> {
        self.commands.try_send(cmd).map_err(|error| match error {
            TrySendError::Full(_) => "Session command queue is full".into(),
            TrySendError::Disconnected(_) => "Session disconnected".into(),
        })
    }

    pub fn cancel_turn(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        let _ = self.commands.try_send(SessionCommand::CancelTurn);
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        let _ = self.commands.try_send(SessionCommand::Shutdown);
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
    /// Open a persistent bidirectional session for this profile and workspace.
    /// The returned [LiveSession::pid] tracks this session's child independently
    /// of any other sessions opened through the same adapter.
    /// Run on a worker thread to keep the UI responsive.
    fn open_session(
        &self,
        profile: &HarnessProfile,
        project_root: PathBuf,
    ) -> Result<LiveSession, String>;
}

#[cfg(test)]
mod contracts {
    use super::*;

    #[test]
    fn adapters_and_messages_are_shareable_across_workers() {
        fn assert_shared<T: ?Sized + Send + Sync>() {}
        fn assert_send<T: Send>() {}
        assert_shared::<dyn HarnessAdapter>();
        assert_shared::<HarnessRegistry>();
        assert_shared::<SessionCommand>();
        assert_shared::<SessionEvent>();
        // The event receiver moves with its sole consumer.
        assert_send::<LiveSession>();
    }

    #[test]
    fn missing_command_trigger_defaults_to_slash() -> serde_json::Result<()> {
        let command: SlashCommand =
            serde_json::from_str(r#"{"name":"review","description":"Review","kind":"Skill"}"#)?;
        assert_eq!(command.trigger, '/');
        Ok(())
    }

    #[test]
    fn session_metadata_and_quotes_round_trip() -> serde_json::Result<()> {
        let option = ConfigOption {
            id: "mode".into(),
            name: "执行模式".into(),
            category: ConfigCategory::Mode,
            current_value: "review".into(),
            choices: vec![ConfigChoice {
                value: "review".into(),
                label: "审阅".into(),
                group: Some("workspace".into()),
                description: None,
            }],
        };
        let command = SlashCommand {
            trigger: '$',
            name: "review".into(),
            description: "审阅选区".into(),
            argument_hint: Some("file".into()),
            kind: CommandKind::Skill,
        };
        let quote = QuoteAnchor {
            turn_index: 3,
            role: QuoteRole::Diff,
            excerpt: "一\n二".into(),
            comment: Some("保留换行".into()),
        };
        let payload = (option, command, quote);
        let encoded = serde_json::to_vec(&payload)?;
        assert_eq!(
            serde_json::from_slice::<(ConfigOption, SlashCommand, QuoteAnchor)>(&encoded)?,
            payload
        );
        Ok(())
    }

    #[test]
    fn dropping_session_signals_shutdown() {
        let (commands, incoming) = std::sync::mpsc::sync_channel(1);
        let (_sender, events) = std::sync::mpsc::channel();
        let flag = Arc::new(AtomicBool::new(false));
        let session = LiveSession::new(commands, events, flag.clone());
        assert!(!flag.load(Ordering::SeqCst));
        drop(session);
        assert!(flag.load(Ordering::SeqCst));
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::Shutdown));
    }

    #[test]
    fn cancellation_keeps_the_session_available_for_later_turns() {
        let (commands, incoming) = std::sync::mpsc::sync_channel(1);
        let (sender, events) = std::sync::mpsc::channel();
        let flag = Arc::new(AtomicBool::new(false));
        let session = LiveSession::new(commands, events, flag.clone());
        session.cancel_turn();
        assert!(flag.swap(false, Ordering::SeqCst));
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::CancelTurn));
        sender.send(SessionEvent::TurnCancelled).unwrap();
        assert_eq!(session.events.try_recv(), Ok(SessionEvent::TurnCancelled));
        session.send(SessionCommand::NewSession).unwrap();
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::NewSession));
    }

    #[test]
    fn full_queue_does_not_block_cancellation_or_shutdown() {
        let (commands, incoming) = std::sync::mpsc::sync_channel(1);
        let (_sender, events) = std::sync::mpsc::channel();
        let flag = Arc::new(AtomicBool::new(false));
        let session = LiveSession::new(commands, events, flag.clone());
        session.send(SessionCommand::ListSessions).unwrap();
        assert!(session.send(SessionCommand::NewSession).is_err());
        session.cancel_turn();
        assert!(flag.swap(false, Ordering::SeqCst));
        drop(session);
        assert!(flag.load(Ordering::SeqCst));
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::ListSessions));
        assert_eq!(
            incoming.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
    }

    #[test]
    fn legacy_stream_json_round_trips_as_acp() -> serde_json::Result<()> {
        let protocol: ProtocolKind = serde_json::from_str(r#""StreamJson""#)?;
        assert_eq!(protocol, ProtocolKind::Acp);
        assert_eq!(serde_json::to_string(&protocol)?, r#""Acp""#);
        Ok(())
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
