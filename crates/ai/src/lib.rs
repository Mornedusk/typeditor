//! UI-independent contracts for local AI harnesses and persistent sessions.

use crossbeam_channel::{Receiver, Sender, TrySendError};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

pub mod adapters;
mod images;

pub use adapters::{HarnessRegistry, valid_session_id};
pub use images::ImageAttachment;

/// A local harness failure without raw process output or peer error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiError {
    Disabled,
    UnknownAdapter,
    UnsupportedProtocol,
    ExecutableNotFound,
    InvalidProjectRoot,
    InvalidWorkingDirectory,
    ThreadSpawn,
    QueueFull,
    Disconnected,
    Communication,
    InvalidResponse,
    ProcessExit(Option<i32>),
    InputUnavailable,
    OutputClosed,
    ProcessSpawn,
    TooManyRequests,
    InvalidProjectEncoding,
    FrameTooLarge,
    UnsupportedCommand,
    ImagesUnsupported,
    InvalidImage,
    TurnBusy,
    TurnNotActive,
    InvalidUtf8,
    TooManyTools,
    TooManyEarlyUpdates,
    ResumeUnsupported,
    InitializationFailed,
    SwitchFailed,
    ApprovalExpired,
    QuestionExpired,
    SwitchBusy,
    NotReady,
    UnknownOption,
    TurnFailed,
    ConfigRejected,
    RequestFailed,
    TurnStartFailed,
    PeerError,
}

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disabled => "Harness is disabled",
            Self::UnknownAdapter => "Unknown harness adapter",
            Self::UnsupportedProtocol => "Unsupported harness protocol",
            Self::ExecutableNotFound => "Harness executable not found",
            Self::InvalidProjectRoot => "Invalid project root",
            Self::InvalidWorkingDirectory => "Invalid working directory",
            Self::ThreadSpawn => "Could not start the session worker",
            Self::QueueFull => "Session command queue is full",
            Self::Disconnected => "Session disconnected",
            Self::Communication => "Harness communication failed",
            Self::InvalidResponse => "Invalid harness response",
            Self::ProcessExit(Some(code)) => return write!(f, "Harness exited with code {code}"),
            Self::ProcessExit(None) => "Harness exited without a status code",
            Self::InputUnavailable => "Harness input is unavailable",
            Self::OutputClosed => "Harness output closed",
            Self::ProcessSpawn => "Could not start the harness process",
            Self::TooManyRequests => "Too many pending harness requests",
            Self::InvalidProjectEncoding => "Project path is not valid UTF-8",
            Self::FrameTooLarge => "Harness message exceeds the size limit",
            Self::UnsupportedCommand => "Unsupported session command",
            Self::ImagesUnsupported => "The harness does not support image attachments",
            Self::InvalidImage => {
                "Image attachments must be PNG, JPEG, WebP, or GIF and contain 1 byte to 10 MiB"
            }
            Self::TurnBusy => "A turn is already active",
            Self::TurnNotActive => "No turn is active",
            Self::InvalidUtf8 => "Harness output is not valid UTF-8",
            Self::TooManyTools => "Too many tool calls",
            Self::TooManyEarlyUpdates => "Too many updates before session initialization",
            Self::ResumeUnsupported => "The harness does not support resuming sessions",
            Self::InitializationFailed => "Could not initialize the session",
            Self::SwitchFailed => "Could not switch sessions",
            Self::ApprovalExpired => "The approval request has expired",
            Self::QuestionExpired => "The question has expired",
            Self::SwitchBusy => "Wait until the session is idle before switching",
            Self::NotReady => "Session is not ready",
            Self::UnknownOption => "Unknown configuration option",
            Self::TurnFailed => "Turn failed",
            Self::ConfigRejected => "The harness rejected the configuration change",
            Self::RequestFailed => "Harness request failed",
            Self::TurnStartFailed => "Could not start the turn",
            Self::PeerError => "The harness reported an error",
        })
    }
}

impl std::error::Error for AiError {}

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

/// Controls how a live harness session handles approval requests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalMode {
    #[default]
    FullAccess,
    Ask,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerSpec>,
    #[serde(default)]
    pub default_model: String,
    pub effort: ThinkingEffort,
    #[serde(default)]
    pub fast_mode: bool,
    #[serde(skip)]
    pub approval_mode: ApprovalMode,
    pub enabled: bool,
    pub builtin: bool,
}

/// An MCP server supplied to an ACP session.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpServerSpec {
    Remote(McpRemoteServer),
    Stdio {
        name: String,
        command: PathBuf,
        args: Vec<String>,
        env: Vec<McpServerVariable>,
    },
}

impl fmt::Debug for McpServerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("McpServerSpec([redacted])")
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpRemoteServer {
    Http {
        name: String,
        url: String,
        headers: Vec<McpServerVariable>,
    },
    Sse {
        name: String,
        url: String,
        headers: Vec<McpServerVariable>,
    },
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct McpServerVariable {
    pub name: String,
    pub value: String,
}

/// Where installation detection located a harness executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallationSource {
    Path,
    CommonLocation,
}

impl fmt::Display for InstallationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Path => "PATH",
            Self::CommonLocation => "Common install location",
        })
    }
}

/// A harness installation discovered on the local system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedInstallation {
    pub executable_path: PathBuf,
    pub version: Option<String>,
    pub source: InstallationSource,
}

/// Outcome of checking whether a profile can launch its harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProbeCode {
    Disabled,
    UnknownAdapter,
    ExecutableNotFound,
    EmptyPath,
    PathIsDirectory,
    NotExecutable,
    InvalidWorkingDirectory,
    UnresolvedPath,
    HelpAvailable,
    Available,
    Timeout,
    PermissionDenied,
    Io,
    Exit(Option<i32>),
}

impl fmt::Display for ProbeCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disabled => "Harness is disabled",
            Self::UnknownAdapter => "Unknown harness adapter",
            Self::ExecutableNotFound => "Harness executable not found",
            Self::EmptyPath => "Executable path is empty",
            Self::PathIsDirectory => "Executable path is a directory",
            Self::NotExecutable => "File is not executable",
            Self::InvalidWorkingDirectory => "Invalid working directory",
            Self::UnresolvedPath => "Could not resolve the executable path",
            Self::HelpAvailable => "Harness help is available, version unknown",
            Self::Available => "Harness is available",
            Self::Timeout => "Harness probe timed out",
            Self::PermissionDenied => "Permission denied",
            Self::Io => "Harness probe encountered an I/O error",
            Self::Exit(Some(code)) => return write!(f, "Harness probe exited with code {code}"),
            Self::Exit(None) => "Harness probe exited without a status code",
        })
    }
}

/// Availability and any installation metadata obtained during probing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub available: bool,
    pub resolved_path: Option<PathBuf>,
    pub version: Option<String>,
    pub code: ProbeCode,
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

/// Built-in configuration names and verbatim names supplied by the harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigName {
    Model,
    ThoughtLevel,
    FastMode,
    Mode,
    Peer(String),
}

impl fmt::Display for ConfigName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Model => "Model",
            Self::ThoughtLevel => "Thinking effort",
            Self::FastMode => "Fast mode",
            Self::Mode => "Mode",
            Self::Peer(name) => name,
        })
    }
}

/// Display label for a built-in or harness-supplied configuration choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChoiceLabel {
    Standard,
    Fast,
    Peer(String),
}

impl fmt::Display for ChoiceLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Standard => "Standard",
            Self::Fast => "Fast",
            Self::Peer(label) => label,
        })
    }
}

/// Selectable configuration value, with its display label and optional metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChoice {
    pub value: String,
    pub label: ChoiceLabel,
    pub group: Option<String>,
    pub description: Option<String>,
}

/// Live selection and available choices reported by the active harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigOption {
    pub id: String,
    pub name: ConfigName,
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

/// Display title for an approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalTitle {
    Command,
    FileChange,
    Permission,
    Peer(String),
}

impl fmt::Display for ApprovalTitle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Command => "Command approval",
            Self::FileChange => "File change approval",
            Self::Permission => "Grant permissions for this turn",
            Self::Peer(title) => title,
        })
    }
}

/// Display label for a built-in or harness-supplied approval action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalAction {
    Allow,
    Deny,
    Peer(String),
}

impl fmt::Display for ApprovalAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "Allow",
            Self::Deny => "Deny",
            Self::Peer(label) => label,
        })
    }
}

/// One response offered for an approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalOption {
    pub id: String,
    pub label: ApprovalAction,
    pub allow: bool,
}

/// A harness action awaiting the user's approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub request_id: String,
    pub kind: ApprovalKind,
    pub title: ApprovalTitle,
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
    /// Whether the harness accepts additional input during an active turn.
    #[serde(default)]
    pub supports_steer: bool,
}

/// Category of a tool call reported by the harness.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolKind {
    Read,
    Edit,
    Execute,
    Search,
    Mcp,
    Web,
    Agent,
    Image,
    #[default]
    Other,
}

/// A source location referenced by a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLocation {
    pub path: String,
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub content: String,
    pub status: PlanStepStatus,
}

/// A display-only tool snapshot from a loaded transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryToolCall {
    pub call_id: Option<String>,
    pub name: String,
    pub detail: String,
    pub status: Option<String>,
    pub input: Option<String>,
    pub output: Option<String>,
    pub exit_code: Option<i32>,
    pub kind: ToolKind,
    pub cwd: Option<String>,
    pub locations: Vec<ToolLocation>,
    pub diff: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistorySegment {
    Thinking(String),
    Tool(Box<HistoryToolCall>),
    Plan(Vec<PlanStep>),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryTurn {
    pub prompt: String,
    pub segments: Vec<HistorySegment>,
}

/// Exact source data for a recorded file change. Tool display snippets use a
/// separate event and may be redacted or truncated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEditRecord {
    /// Path associated with the change.
    pub path: String,
    /// Exact complete file before the change, when available.
    pub old_text: Option<String>,
    /// Exact complete file after the change, when available.
    pub new_text: Option<String>,
    /// Exact unified diff supplied by the harness, when available.
    pub unified_diff: Option<String>,
    /// The change created the file.
    pub created: bool,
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
    /// One replay snapshot in transcript order, emitted only for nonempty history.
    HistoryLoaded(Vec<HistoryTurn>),
    TitleUpdated(String),
    UsageUpdated(ContextUsage),
    Compaction {
        in_progress: bool,
        summary: Option<String>,
    },
    CompactionInterrupted,
    TurnStarted {
        turn_id: Option<String>,
    },
    /// Markdown progress or reasoning text explicitly streamed by the harness.
    ThinkingDelta(String),
    /// The client observed the end of a streamed reasoning phase.
    ThinkingCompleted,
    TextDelta(String),
    /// Replacement snapshot of the plan reported for the active turn.
    PlanUpdated(Vec<PlanStep>),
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
        kind: ToolKind,
        cwd: Option<String>,
        locations: Vec<ToolLocation>,
        /// Display-only diff reported by the tool.
        diff: Option<String>,
    },
    /// Source data for a file change reported by the adapter.
    FileEdited(Box<FileEditRecord>),
    ApprovalRequested(ApprovalRequest),
    ApprovalResolved {
        request_id: String,
    },
    QuestionRequested(QuestionRequest),
    TurnCompleted {
        session_id: Option<String>,
    },
    TurnCancelled,
    /// The harness accepted additional input for this turn.
    SteerAccepted {
        turn_id: String,
    },
    /// Non-terminal failure to add input to the active turn.
    SteerRejected(AiError),
    /// Non-terminal auxiliary command failure. Keep the active turn and open
    /// requests intact. Only a failed configuration change carries an option ID.
    CommandError {
        option_id: Option<String>,
        message: AiError,
    },
    /// The harness rejected `NewSession` or `ResumeSession`. Keep the previous
    /// session active and clear the pending switch.
    SessionSwitchFailed(AiError),
    /// The harness rejected an interrupt and the active turn can continue.
    InterruptRejected(AiError),
    /// Bounded display detail from the harness. A retry leaves the turn active.
    PeerStatus {
        detail: String,
        rate_limited: bool,
        will_retry: bool,
    },
    /// Terminal turn or session failure.
    Error(AiError),
    /// The connection closed, with a cause when one is known.
    Disconnected(Option<AiError>),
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
        images: Vec<ImageAttachment>,
    },
    /// Send additional input to the active turn.
    SteerTurn {
        prompt: String,
        contexts: Vec<ChatContextItem>,
        quotes: Vec<QuoteAnchor>,
        images: Vec<ImageAttachment>,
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
    CompactSession,
    Shutdown,
}

/// A single consumer owns the event stream. Closing either worker input
/// channel signals shutdown, even if the command queue was full during drop.
pub struct LiveSession {
    commands: Sender<SessionCommand>,
    events: Option<Receiver<SessionEvent>>,
    cancel: Sender<()>,
    pid: Arc<AtomicU32>,
    dropped: Arc<AtomicBool>,
}

impl LiveSession {
    /// Create a client handle with a bounded(1) overflow wakeup sender for
    /// cancellation. The worker treats closure of either input as shutdown;
    /// losing the event receiver ends delivery.
    pub fn new(
        commands: Sender<SessionCommand>,
        events: Receiver<SessionEvent>,
        cancel: Sender<()>,
    ) -> Self {
        Self {
            commands,
            events: Some(events),
            cancel,
            pid: Arc::default(),
            dropped: Arc::default(),
        }
    }

    /// Transfer ownership of the event receiver to its sole consumer once.
    pub fn take_events(&mut self) -> Option<Receiver<SessionEvent>> {
        self.events.take()
    }

    /// Direct child of this session, if spawned and still running. Persistent
    /// transports keep their PID across turns. Raw CLI runs one child per turn.
    pub fn pid(&self) -> Option<u32> {
        std::num::NonZeroU32::new(self.pid.load(Ordering::Relaxed)).map(Into::into)
    }

    /// Enqueue without blocking the UI or leaking command contents on failure.
    pub fn send(&self, cmd: SessionCommand) -> Result<(), AiError> {
        self.commands.try_send(cmd).map_err(|error| match error {
            TrySendError::Full(_) => AiError::QueueFull,
            TrySendError::Disconnected(_) => AiError::Disconnected,
        })
    }

    /// Preserve command order when possible and coalesce overflow cancellation.
    pub fn cancel_turn(&self) {
        if let Err(TrySendError::Full(_)) = self.commands.try_send(SessionCommand::CancelTurn) {
            // Full means a wakeup is already pending; disconnected means the worker exited.
            let _wake = self.cancel.try_send(());
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
        // Closing both senders on drop also wakes a backpressured worker.
        drop(self.commands.try_send(SessionCommand::Shutdown));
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
    ) -> Result<LiveSession, AiError>;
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
    fn missing_steering_capability_defaults_to_false() -> serde_json::Result<()> {
        let capabilities: SessionCapabilities = serde_json::from_value(serde_json::json!({
            "supports_list_sessions": false,
            "supports_resume_session": false,
            "supports_images": false,
            "supports_cancel": true,
        }))?;
        assert!(!capabilities.supports_steer);
        assert!(capabilities.supports_cancel);
        Ok(())
    }

    #[test]
    fn session_metadata_and_quotes_round_trip() -> serde_json::Result<()> {
        let option = ConfigOption {
            id: "mode".into(),
            name: ConfigName::Peer("执行模式".into()),
            category: ConfigCategory::Mode,
            current_value: "review".into(),
            choices: vec![ConfigChoice {
                value: "review".into(),
                label: ChoiceLabel::Peer("审阅".into()),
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
    fn approval_labels_preserve_peer_text_and_built_in_actions() -> serde_json::Result<()> {
        let request = ApprovalRequest {
            request_id: "request".into(),
            kind: ApprovalKind::Command,
            title: ApprovalTitle::Peer("运行命令".into()),
            detail: "Review command".into(),
            options: vec![
                ApprovalOption {
                    id: "once".into(),
                    label: ApprovalAction::Peer("仅允许一次".into()),
                    allow: true,
                },
                ApprovalOption {
                    id: "deny".into(),
                    label: ApprovalAction::Deny,
                    allow: false,
                },
            ],
        };
        let encoded = serde_json::to_vec(&request)?;
        assert_eq!(
            serde_json::from_slice::<ApprovalRequest>(&encoded)?,
            request
        );
        assert_eq!(request.title.to_string(), "运行命令");
        assert_eq!(request.options[0].label.to_string(), "仅允许一次");
        assert_eq!(request.options[1].label.to_string(), "Deny");
        Ok(())
    }

    #[test]
    fn typed_codes_preserve_exit_status_and_installation_source() -> serde_json::Result<()> {
        let error = AiError::ProcessExit(Some(7));
        let report = ProbeReport {
            available: false,
            resolved_path: None,
            version: None,
            code: ProbeCode::Exit(None),
        };
        let installation = DetectedInstallation {
            executable_path: "agent".into(),
            version: Some("1.2".into()),
            source: InstallationSource::Path,
        };
        let payload = (error, report, installation);
        let encoded = serde_json::to_vec(&payload)?;
        assert_eq!(
            serde_json::from_slice::<(AiError, ProbeReport, DetectedInstallation)>(&encoded)?,
            payload
        );
        assert_eq!(error.to_string(), "Harness exited with code 7");
        assert_eq!(
            payload.1.code.to_string(),
            "Harness probe exited without a status code"
        );
        Ok(())
    }

    #[test]
    fn dropping_session_signals_shutdown_and_closes_cancel_channel() {
        let (commands, incoming) = crossbeam_channel::bounded(1);
        let (_sender, events) = crossbeam_channel::bounded(1);
        let (cancel, overflow) = crossbeam_channel::bounded(1);
        let session = LiveSession::new(commands, events, cancel);
        drop(session);
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::Shutdown));
        assert_eq!(
            overflow.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        );
    }

    #[test]
    fn cancellation_keeps_normal_command_order_without_overflow_signal() {
        let (commands, incoming) = crossbeam_channel::bounded(3);
        let (_sender, events) = crossbeam_channel::bounded(1);
        let (cancel, overflow) = crossbeam_channel::bounded(1);
        let session = LiveSession::new(commands, events, cancel);
        assert_eq!(session.send(SessionCommand::ListSessions), Ok(()));
        session.cancel_turn();
        assert_eq!(session.send(SessionCommand::NewSession), Ok(()));
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::ListSessions));
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::CancelTurn));
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::NewSession));
        assert_eq!(
            overflow.try_recv(),
            Err(crossbeam_channel::TryRecvError::Empty)
        );
    }

    #[test]
    fn event_receiver_can_be_taken_once() {
        let (commands, _incoming) = crossbeam_channel::bounded(1);
        let (sender, events) = crossbeam_channel::bounded(1);
        let (cancel, _overflow) = crossbeam_channel::bounded(1);
        let mut session = LiveSession::new(commands, events, cancel);
        let events = session.take_events().expect("session event receiver");
        assert!(session.take_events().is_none());
        assert_eq!(
            sender.try_send(SessionEvent::Error(AiError::TurnFailed)),
            Ok(())
        );
        assert_eq!(
            events.try_recv(),
            Ok(SessionEvent::Error(AiError::TurnFailed))
        );
    }

    #[test]
    fn closed_command_queue_reports_disconnection() {
        let (commands, incoming) = crossbeam_channel::bounded(1);
        let (_sender, events) = crossbeam_channel::bounded(1);
        let (cancel, overflow) = crossbeam_channel::bounded(1);
        let session = LiveSession::new(commands, events, cancel);
        drop(incoming);
        assert_eq!(
            session.send(SessionCommand::NewSession),
            Err(AiError::Disconnected)
        );
        session.cancel_turn();
        assert_eq!(
            overflow.try_recv(),
            Err(crossbeam_channel::TryRecvError::Empty)
        );
    }

    #[test]
    fn full_queue_coalesces_overflow_cancellation_and_closes_on_drop() {
        let (commands, incoming) = crossbeam_channel::bounded(1);
        let (_sender, events) = crossbeam_channel::bounded(1);
        let (cancel, overflow) = crossbeam_channel::bounded(1);
        let session = LiveSession::new(commands, events, cancel);
        assert_eq!(session.send(SessionCommand::ListSessions), Ok(()));
        assert_eq!(
            session.send(SessionCommand::NewSession),
            Err(AiError::QueueFull)
        );
        session.cancel_turn();
        session.cancel_turn();
        drop(session);
        assert_eq!(overflow.try_recv(), Ok(()));
        assert_eq!(
            overflow.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        );
        assert_eq!(incoming.try_recv(), Ok(SessionCommand::ListSessions));
        assert_eq!(
            incoming.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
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
