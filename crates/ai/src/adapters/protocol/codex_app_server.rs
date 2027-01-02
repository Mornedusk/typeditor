//! Codex v2 app-server stdio. Model and skill choices come from this process.
use super::{
    Cmd, Event, Fault, INVALID, Result, Thinking, Ui, compaction, compose,
    history::{History, TURN_BYTES, text_parts},
    jsonrpc::*,
    tools::{self, ToolCalls},
};
use crate::{
    AiError, ApprovalAction, ApprovalKind, ApprovalMode, ApprovalOption, ApprovalRequest,
    ApprovalTitle, ChatContextItem, ChoiceLabel, CommandKind, ConfigCategory as Cat, ConfigChoice,
    ConfigName, ConfigOption, FileEditRecord, ImageAttachment, PlanStep, PlanStepStatus,
    ProtocolKind, QuestionOption, QuestionRequest, QuoteAnchor, SessionCapabilities, SlashCommand,
    ToolKind,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

type Wire<'a> = Rpc<'a, Pending>;

struct EarlyFrame {
    payload: Box<[u8]>,
    id: Option<RpcId>,
    bytes: usize,
    terminal: bool,
    approval_turn: Option<Box<str>>,
}

#[derive(Default)]
struct EarlyFrames {
    frames: Vec<EarlyFrame>,
    bytes: usize,
}

impl EarlyFrames {
    fn push(&mut self, method: &str, params: &Value, id: Option<&RpcId>) -> Result<()> {
        let overflow = Fault::Local(AiError::TooManyEarlyUpdates);
        if self.frames.len() == MAX_PENDING_REQUESTS {
            return Err(overflow);
        }
        let payload = serde_json::to_vec(&(method, params)).map_err(|_| INVALID)?;
        let id_bytes = match id {
            Some(RpcId::Str(id)) => id.len(),
            Some(RpcId::Num(_)) => size_of::<i64>(),
            None => 0,
        };
        let approval_turn = if id.is_some() && is_approval(method) {
            params["turnId"].as_str()
        } else {
            None
        };
        let bytes = payload.len() + id_bytes + approval_turn.map_or(0, str::len);
        if bytes > MAX_FRAME_BYTES - self.bytes {
            return Err(overflow);
        }
        self.bytes += bytes;
        self.frames.push(EarlyFrame {
            payload: payload.into_boxed_slice(),
            id: id.cloned(),
            bytes,
            terminal: id.is_none() && is_terminal(method, params),
            approval_turn: approval_turn.map(Into::into),
        });
        Ok(())
    }

    fn discard(&mut self, r: &Wire, keep_terminals: bool) -> Result<()> {
        for frame in self
            .frames
            .extract_if(.., |f| !keep_terminals || !f.terminal)
        {
            self.bytes -= frame.bytes;
            if let Some(id) = frame.id {
                r.reject(&id)?;
            }
        }
        Ok(())
    }

    fn reject_approvals(&mut self, r: &Wire, turn_id: &str) -> Result<()> {
        for frame in self
            .frames
            .extract_if(.., |frame| frame.approval_turn.as_deref() == Some(turn_id))
        {
            self.bytes -= frame.bytes;
            if let Some(id) = frame.id {
                r.reject(&id)?;
            }
        }
        Ok(())
    }

    fn resolve(&mut self, id: &RpcId) {
        self.frames.retain(|frame| {
            if frame.approval_turn.is_some() && frame.id.as_ref() == Some(id) {
                self.bytes -= frame.bytes;
                false
            } else {
                true
            }
        });
    }
}

fn is_approval(method: &str) -> bool {
    matches!(
        method,
        "item/commandExecution/requestApproval"
            | "item/fileChange/requestApproval"
            | "item/permissions/requestApproval"
    )
}

fn is_terminal(method: &str, params: &Value) -> bool {
    match method {
        "turn/completed" => params["turn"]["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "error" => params["willRetry"] != true,
        _ => false,
    }
}

fn terminal_turn(turn: &Value) -> bool {
    matches!(
        turn["status"].as_str(),
        Some("completed" | "failed" | "interrupted" | "cancelled")
    )
}

fn interrupt_target_gone(error: &Value) -> bool {
    error["message"].as_str().is_some_and(|message| {
        let message = message.to_ascii_lowercase();
        [
            "no active turn",
            "unknown turn",
            "turn not found",
            "turn is not active",
            "turn already gone",
            "turn already completed",
            "turn already finished",
            "turn is already completed",
            "turn has already completed",
            "turn has already finished",
        ]
        .iter()
        .any(|prefix| {
            message
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', ':', '.', ';']))
        })
    })
}

pub(super) enum Pending {
    Init,
    Models,
    Skills,
    Open(String),
    List,
    Start,
    Compact,
    Steer(u64),
    Policy,
    Interrupt(u64),
}

#[derive(Default)]
enum CodexTurn {
    #[default]
    Idle,
    Starting {
        cancelling: bool,
        early: EarlyFrames,
    },
    Active {
        id: String,
        cancelling: bool,
    },
    Compacting {
        state: CompactionState,
        cancelling: bool,
        summary: super::CompactionSummary,
    },
}

enum CompactionState {
    AwaitingAck(EarlyCompaction),
    UnboundAfterEmptyAck,
    Bound(CompactionTarget),
}

struct CompactionTarget {
    id: String,
    provisional: bool,
}

fn definitive_compaction(method: &str, params: &Value) -> bool {
    method == "thread/compacted"
        || (matches!(method, "item/started" | "item/completed")
            && params["item"]["type"] == "contextCompaction")
}

fn notification_turn_id(params: &Value) -> Option<&str> {
    params["turnId"].as_str().or(params["turn"]["id"].as_str())
}

#[derive(Default)]
struct EarlyCompaction {
    frames: Vec<CompactionFrame>,
    bytes: usize,
}

struct CompactionFrame {
    id: Option<Box<str>>,
    update: CompactionUpdate,
    terminal: bool,
}

impl CompactionFrame {
    fn candidate(&self) -> Option<&str> {
        self.id
            .as_deref()
            .filter(|id| !id.is_empty() && self.update.definitive())
    }

    fn bytes(&self) -> usize {
        size_of::<Self>() + self.id.as_deref().map_or(0, str::len) + self.update.heap_bytes()
    }
}

impl EarlyCompaction {
    fn push(&mut self, method: &str, params: &Value) {
        if method == "turn/started" {
            return;
        }
        let id = notification_turn_id(params);
        let terminal = method == "thread/compacted" || is_terminal(method, params);
        let candidate =
            definitive_compaction(method, params) && id.is_some_and(|id| !id.is_empty());
        let first = self
            .frames
            .iter()
            .position(|frame| frame.candidate().is_some());
        let can_evict = terminal || (candidate && first.is_none());
        if id.is_some_and(|id| id.len() > MAX_FRAME_BYTES - size_of::<CompactionFrame>())
            || (!can_evict && self.frames.len() == MAX_PENDING_REQUESTS)
        {
            return;
        }
        let Some(update) = CompactionUpdate::from_notification(method, params) else {
            return;
        };
        let bytes = size_of::<CompactionFrame>() + id.map_or(0, str::len) + update.heap_bytes();
        if bytes > MAX_FRAME_BYTES {
            return;
        }
        let room = MAX_FRAME_BYTES - bytes;
        if !can_evict && self.bytes > room {
            return;
        }

        while self.frames.len() == MAX_PENDING_REQUESTS || self.bytes > room {
            let first = self
                .frames
                .iter()
                .position(|frame| frame.candidate().is_some());
            // Keep the first candidate whenever the two events can coexist.
            let index = if let Some(index) = first
                && self.frames[index].bytes() > room
            {
                index
            } else {
                let mut evictable = self
                    .frames
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| Some(*index) != first);
                let Some((index, _)) = evictable
                    .clone()
                    .rfind(|(_, frame)| !frame.terminal)
                    .or_else(|| {
                        evictable
                            .clone()
                            .find(|(_, frame)| !candidate || frame.candidate().is_none())
                    })
                    .or_else(|| evictable.next())
                else {
                    return;
                };
                index
            };
            self.bytes -= self.frames.remove(index).bytes();
        }
        self.bytes += bytes;
        self.frames.push(CompactionFrame {
            id: id.map(Into::into),
            update,
            terminal,
        });
    }
}

enum CompactionUpdate {
    Started,
    ItemStarted,
    ItemCompleted(Option<super::CompactionSummary>),
    Compacted(Option<super::CompactionSummary>),
    Completed(Option<super::CompactionSummary>, TurnOutcome),
    Error {
        retry: bool,
        status: Option<PeerDiagnostic>,
    },
}

impl CompactionUpdate {
    fn from_notification(method: &str, params: &Value) -> Option<Self> {
        Some(match method {
            "turn/started" => Self::Started,
            "item/started" => Self::ItemStarted,
            "item/completed" => Self::ItemCompleted(read_compaction_summary(&params["item"])),
            "thread/compacted" => Self::Compacted(read_compaction_summary(params)),
            "turn/completed" => {
                let turn = &params["turn"];
                Self::Completed(read_compaction_summary(turn), TurnOutcome::from_turn(turn))
            }
            "error" => {
                let retry = !is_terminal(method, params);
                Self::Error {
                    retry,
                    status: turn_peer_status(params, retry),
                }
            }
            _ => return None,
        })
    }

    fn heap_bytes(&self) -> usize {
        let summary = match self {
            Self::ItemCompleted(summary)
            | Self::Compacted(summary)
            | Self::Completed(summary, _) => summary.as_ref(),
            _ => None,
        };
        let diagnostic = match self {
            Self::Completed(_, TurnOutcome::Failed(status)) | Self::Error { status, .. } => {
                status.as_ref()
            }
            _ => None,
        };
        summary.map_or(0, |summary| summary.text.capacity())
            + diagnostic.map_or(0, |diagnostic| diagnostic.detail.capacity())
    }

    fn definitive(&self) -> bool {
        matches!(
            self,
            Self::ItemStarted | Self::ItemCompleted(_) | Self::Compacted(_)
        )
    }
}

enum TurnOutcome {
    Completed,
    Cancelled,
    Failed(Option<PeerDiagnostic>),
}

impl TurnOutcome {
    fn from_turn(turn: &Value) -> Self {
        match turn["status"].as_str() {
            Some("completed") => Self::Completed,
            Some("interrupted" | "cancelled") => Self::Cancelled,
            _ => Self::Failed(turn_peer_status(turn, false)),
        }
    }
}

fn read_compaction_summary(value: &Value) -> Option<super::CompactionSummary> {
    let text = value["summary"].as_str()?;
    let mut summary = super::CompactionSummary::default();
    summary.extend([text]);
    Some(summary)
}

struct PeerDiagnostic {
    detail: String,
    rate_limited: bool,
}

impl PeerDiagnostic {
    fn event(self, will_retry: bool) -> Event {
        Event::PeerStatus {
            detail: self.detail,
            rate_limited: self.rate_limited,
            will_retry,
        }
    }
}

fn turn_peer_status(value: &Value, retry: bool) -> Option<PeerDiagnostic> {
    let Event::PeerStatus {
        detail,
        rate_limited,
        ..
    } = peer_status(
        value.get("error").filter(|v| !v.is_null()).unwrap_or(value),
        retry,
        str::to_owned,
    )?
    else {
        return None;
    };
    Some(PeerDiagnostic {
        detail,
        rate_limited,
    })
}

impl CodexTurn {
    fn target(&self) -> Option<(&str, bool)> {
        match self {
            Self::Active { id, cancelling } => Some((id, *cancelling)),
            Self::Compacting {
                state: CompactionState::Bound(target),
                cancelling,
                ..
            } => Some((&target.id, *cancelling)),
            _ => None,
        }
    }

    fn steer_id(&self) -> Option<&str> {
        self.target()
            .and_then(|(id, cancelling)| (!cancelling).then_some(id))
    }

    fn cancelling(&mut self) -> Option<&mut bool> {
        match self {
            Self::Starting { cancelling, .. }
            | Self::Active { cancelling, .. }
            | Self::Compacting { cancelling, .. } => Some(cancelling),
            Self::Idle => None,
        }
    }

    fn cancel(&mut self) -> bool {
        self.cancelling()
            .is_some_and(|cancelling| !std::mem::replace(cancelling, true))
    }
}

#[derive(Default)]
struct FinishedTurns {
    ids: VecDeque<String>,
    bytes: usize,
}

impl FinishedTurns {
    fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|finished| finished == id)
    }

    fn remember(&mut self, id: String) {
        if id.len() > MAX_FRAME_BYTES || self.contains(&id) {
            return;
        }
        // Use the same count and byte budgets as the early lifecycle frames.
        while self.ids.len() == MAX_PENDING_REQUESTS || self.bytes + id.len() > MAX_FRAME_BYTES {
            if let Some(oldest) = self.ids.pop_front() {
                self.bytes -= oldest.len();
            }
        }
        self.bytes += id.len();
        self.ids.push_back(id);
    }

    fn remember_history(&mut self, turns: &Value) {
        for turn in items(turns).filter(|turn| terminal_turn(turn)) {
            if let Ok(id) = required(turn, "id") {
                self.remember(id);
            }
        }
    }
}

struct Questions {
    handles: HashMap<String, String>,
    answers: Value,
}

struct PendingApproval {
    id: RpcId,
    permissions: Option<Value>,
    decisions: Vec<&'static str>,
}

struct StartedChanges {
    records: Vec<FileEditRecord>,
    bytes: usize,
}

#[derive(Default)]
struct FileChanges {
    // Completed IDs stay in the map until reset so repeated completions cannot replay edits.
    items: HashMap<String, Option<StartedChanges>>,
    // Limit retained entries and source buffers to one wire frame's byte budget.
    bytes: usize,
}

impl FileChanges {
    fn update(&mut self, ui: &mut Ui, item: &Value, done: bool) -> Result<()> {
        let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let prior = self.items.get(id);
        if matches!(prior, Some(None)) || (!done && prior.is_some()) {
            return Ok(());
        }
        let entry_bytes = if prior.is_none() {
            size_of::<(String, Option<StartedChanges>)>() + id.len()
        } else {
            0
        };
        let changes = &item["changes"];
        if !done {
            let records: Vec<_> = items(changes).filter_map(file_edit_record).collect();
            if records.is_empty() {
                return Ok(());
            }
            let bytes = records.capacity() * size_of::<FileEditRecord>()
                + records
                    .iter()
                    .map(|record| {
                        record.path.capacity()
                            + record.unified_diff.as_ref().map_or(0, String::capacity)
                    })
                    .sum::<usize>();
            if entry_bytes + bytes > MAX_FRAME_BYTES - self.bytes {
                return Err(Fault::Local(AiError::TooManyTools));
            }
            self.bytes += entry_bytes + bytes;
            self.items
                .insert(id.into(), Some(StartedChanges { records, bytes }));
            return Ok(());
        }
        if entry_bytes > MAX_FRAME_BYTES - self.bytes {
            return Err(Fault::Local(AiError::TooManyTools));
        }
        self.bytes += entry_bytes;
        let started = self.items.insert(id.into(), None).flatten();
        if let Some(started) = &started {
            self.bytes -= started.bytes;
        }
        if item
            .get("status")
            .is_some_and(|status| status != "completed")
        {
            return Ok(());
        }
        if changes.is_null() || changes.as_array().is_some_and(Vec::is_empty) {
            for record in started.into_iter().flat_map(|started| started.records) {
                ui.emit(Event::FileEdited(Box::new(record)))?;
            }
        } else {
            for record in items(changes).filter_map(file_edit_record) {
                ui.emit(Event::FileEdited(Box::new(record)))?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Codex {
    sid: String,
    approval_mode: ApprovalMode,
    unrestricted: bool,
    managed_sandbox: bool,
    auto_approve: bool,
    turn: CodexTurn,
    finished_turns: FinishedTurns,
    // Steering and interrupt replies can outlive their turns.
    turn_generation: u64,
    models: Vec<Value>,
    options: Vec<ConfigOption>,
    model: String,
    effort: String,
    tier: String,
    mode: String,
    allowed_modes: Vec<ConfigChoice>,
    skills: HashMap<String, String>,
    commands: Option<Vec<SlashCommand>>,
    approvals: HashMap<String, PendingApproval>,
    questions: HashMap<RpcId, Questions>,
    tools: ToolCalls,
    file_changes: FileChanges,
    thinking: Thinking,
    compactions: HashMap<String, bool>,
}

impl Codex {
    pub(super) fn new(approval_mode: ApprovalMode) -> Self {
        Self {
            approval_mode,
            ..Self::default()
        }
    }

    fn open(&mut self, r: &mut Wire, resume: Option<String>) -> Result<()> {
        let previous = std::mem::take(&mut self.sid);
        let mut p = json!({"cwd":r.cwd});
        let method = if let Some(id) = resume {
            p["threadId"] = json!(id);
            "thread/resume"
        } else {
            "thread/start"
        };
        r.call(method, p, Pending::Open(previous))
    }
    fn open_failed(&mut self, r: &mut Wire, previous: String) -> Result<()> {
        if previous.is_empty() {
            return Err(Fault::Local(AiError::InitializationFailed));
        }
        self.sid = previous;
        r.ui.emit(Event::SessionSwitchFailed(AiError::SwitchFailed))
    }
    fn skills(&self, r: &mut Wire, reload: bool) -> Result<()> {
        if r.pending_count() >= MAX_PENDING_REQUESTS - usize::from(self.turn_active()) {
            return r.ui.command_error(None, AiError::TooManyRequests);
        }
        r.call(
            "skills/list",
            json!({"cwds":[r.cwd],"forceReload":reload}),
            Pending::Skills,
        )
    }
    fn commands(&mut self, r: &mut Wire, data: &Value) -> Result<()> {
        let mut commands = vec![];
        self.skills.clear();
        for cmd in items(&data["availableCommands"]) {
            if let Some(name) = cmd["name"].as_str().filter(|s| !s.is_empty())
                && cmd["enabled"] != false
            {
                commands.push(SlashCommand {
                    trigger: '/',
                    name: name.trim_start_matches('/').into(),
                    description: string(cmd, "description"),
                    argument_hint: cmd["argumentHint"].as_str().map(str::to_owned),
                    kind: CommandKind::Command,
                });
            }
        }
        for skill in items(&data["data"]).flat_map(|entry| items(&entry["skills"])) {
            let Some(name) = skill["name"].as_str() else {
                continue;
            };
            let name = name.strip_prefix('$').unwrap_or(name);
            if skill["enabled"] != true || name.is_empty() || self.skills.contains_key(name) {
                continue;
            }
            self.skills.insert(name.into(), string(skill, "path"));
            commands.push(SlashCommand {
                trigger: '$',
                name: name.into(),
                description: string(skill, "description"),
                argument_hint: None,
                kind: CommandKind::Skill,
            });
        }
        self.commands = Some(commands);
        self.publish_commands(r)
    }
    fn publish_commands(&self, r: &mut Wire) -> Result<()> {
        if !self.sid.is_empty()
            && let Some(commands) = &self.commands
        {
            r.ui.emit(Event::CommandsUpdated(commands.clone()))?;
        }
        Ok(())
    }
    fn selected(&self) -> Option<&Value> {
        self.models.iter().find(|v| {
            if self.model.is_empty() {
                v["isDefault"] == true
            } else {
                v["model"] == self.model || v["id"] == self.model
            }
        })
    }
    fn supports_images(&self) -> bool {
        self.selected()
            .is_some_and(|model| items(&model["inputModalities"]).any(|m| m == "image"))
    }
    fn configs(&mut self, r: &mut Wire) -> Result<()> {
        if self.sid.is_empty() {
            return Ok(());
        }
        if self.model.is_empty()
            && let Some(model) = self.selected()
        {
            self.model = model_key(model).into();
        }
        let mut options = vec![];
        if !self.models.is_empty() {
            options.push(ConfigOption {
                id: "model".into(),
                name: ConfigName::Model,
                category: Cat::Model,
                current_value: self.model.clone(),
                choices: self
                    .models
                    .iter()
                    .map(|v| choice(model_key(v), &string(v, "displayName")))
                    .collect(),
            });
        }
        if let Some(model) = self.selected() {
            let choices: Vec<_> = items(&model["supportedReasoningEfforts"])
                .filter_map(|level| {
                    let name = level["reasoningEffort"].as_str()?;
                    let mut c = choice(name, name);
                    c.description = level["description"].as_str().map(str::to_owned);
                    Some(c)
                })
                .collect();
            let default = string(model, "defaultReasoningEffort");
            let fast = items(&model["serviceTiers"])
                .find(|t| t["id"] == "fast" || t["id"] == "priority" || t["name"] == "Fast")
                .and_then(|t| t["id"].as_str())
                .or_else(|| {
                    items(&model["additionalSpeedTiers"])
                        .any(|t| t == "fast")
                        .then_some("fast")
                })
                .map(str::to_owned);
            if !choices.iter().any(|c| c.value == self.effort) {
                self.effort = if choices.iter().any(|c| c.value == default) {
                    default
                } else {
                    String::new()
                };
            }
            if !choices.is_empty() {
                options.push(ConfigOption {
                    id: "effort".into(),
                    name: ConfigName::ThoughtLevel,
                    category: Cat::ThoughtLevel,
                    current_value: self.effort.clone(),
                    choices,
                });
            }
            if let Some(fast) = fast {
                options.push(ConfigOption {
                    id: "fast_mode".into(),
                    name: ConfigName::FastMode,
                    category: Cat::FastMode,
                    current_value: if self.tier == fast {
                        fast.clone()
                    } else {
                        "default".into()
                    },
                    choices: [
                        ("default".into(), ChoiceLabel::Standard),
                        (fast, ChoiceLabel::Fast),
                    ]
                    .into_iter()
                    .map(|(value, label)| ConfigChoice {
                        value,
                        label,
                        group: None,
                        description: None,
                    })
                    .collect(),
                });
            }
        }
        if !self.allowed_modes.is_empty() {
            options.push(ConfigOption {
                id: "mode".into(),
                name: ConfigName::Mode,
                category: Cat::Mode,
                current_value: self.mode.clone(),
                choices: self.allowed_modes.clone(),
            });
        }
        self.options = options;
        r.ui.emit(Event::ConfigOptionsUpdated(self.options.clone()))
    }
    // Only explicit mentions in the user's prompt can invoke skills. Quoted
    // passages, file contexts and path components are never scanned.
    fn skill_inputs(&self, prompt: &str) -> Vec<Value> {
        let prompt = prompt.trim_start();
        let mut seen = HashSet::new();
        let mut input = Vec::new();
        for (index, marker) in prompt.match_indices(['$', '/']) {
            if index != 0
                && (marker == "/"
                    || prompt[..index].ends_with(|c: char| {
                        c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\' | '$' | '~')
                    }))
            {
                continue;
            }
            let rest = &prompt[index + 1..];
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '.'))
                .unwrap_or(rest.len());
            let name = rest[..end].trim_end_matches('.');
            if rest[end..].starts_with(['/', '\\']) {
                continue;
            }
            if let Some(path) = self.skills.get(name).filter(|p| !p.is_empty())
                && seen.insert(name)
            {
                input.push(json!({"type":"skill","name":name,"path":path}));
            }
        }
        input
    }
    fn input(
        &self,
        prompt: String,
        prior_context: Option<String>,
        contexts: Vec<ChatContextItem>,
        quotes: Vec<QuoteAnchor>,
        images: Vec<ImageAttachment>,
    ) -> std::result::Result<Value, AiError> {
        let mut input = self.skill_inputs(&prompt);
        let mut text = json!({"type":"text"});
        text["text"] = Value::String(compose(prompt, prior_context, contexts, quotes));
        input.push(text);
        crate::images::append(
            &mut input,
            images,
            self.supports_images(),
            ProtocolKind::AppServerJsonl,
        )?;
        Ok(Value::Array(input))
    }
    fn start(&mut self, r: &mut Wire, input: Value) -> Result<()> {
        if r.pending_count() >= MAX_PENDING_REQUESTS {
            return r.error(AiError::TooManyRequests);
        }
        let mut params = json!({"threadId":self.sid});
        params["input"] = input;
        let auto_approve = self.approval_mode == ApprovalMode::FullAccess && self.unrestricted;
        if auto_approve {
            params["approvalPolicy"] = json!("never");
            params["sandboxPolicy"] = json!({"type":"dangerFullAccess"});
        } else if !self.managed_sandbox
            && valid(&self.options, "mode", &self.mode)
            && let Some(sandbox) = sandbox_type(&self.mode)
        {
            params["sandboxPolicy"] = json!({"type":sandbox});
        }
        for (key, value) in [
            ("model", &self.model),
            ("effort", &self.effort),
            ("serviceTier", &self.tier),
        ] {
            if !value.is_empty() {
                params[key] = json!(value)
            }
        }
        r.call("turn/start", params, Pending::Start)?;
        // An in-flight requirements response cannot change this turn's policy.
        self.auto_approve = auto_approve;
        self.turn_generation += 1;
        self.turn = CodexTurn::Starting {
            cancelling: false,
            early: EarlyFrames::default(),
        };
        Ok(())
    }
    fn compact(&mut self, r: &mut Wire) -> Result<()> {
        // Leave room for an interrupt once the peer acknowledges the compaction.
        if r.pending_count() >= MAX_PENDING_REQUESTS - 1 {
            return r.ui.command_error(None, AiError::TooManyRequests);
        }
        r.call(
            "thread/compact/start",
            json!({"threadId":self.sid}),
            Pending::Compact,
        )?;
        self.turn_generation += 1;
        self.turn = CodexTurn::Compacting {
            state: CompactionState::AwaitingAck(EarlyCompaction::default()),
            cancelling: false,
            summary: super::CompactionSummary::default(),
        };
        r.ui.emit(Event::TurnStarted { turn_id: None })?;
        r.ui.emit(compaction(true, []))
    }

    fn compact_response(&mut self, r: &mut Wire, result: &Value) -> Result<()> {
        let CodexTurn::Compacting { state, .. } = &mut self.turn else {
            return Ok(());
        };
        let CompactionState::AwaitingAck(early) = state else {
            return Ok(());
        };
        let turn = result
            .get("turn")
            .filter(|turn| turn.is_object())
            .unwrap_or(result);
        let top_id = result["turnId"].as_str().filter(|id| !id.is_empty());
        let nested_id = turn["id"].as_str().filter(|id| !id.is_empty());
        let id = nested_id.or(top_id);
        if matches!((top_id, nested_id), (Some(top), Some(nested)) if top != nested)
            || [result, turn]
                .iter()
                .any(|v| v["threadId"].as_str().is_some_and(|id| id != self.sid))
            || id.is_some_and(|id| self.finished_turns.contains(id))
        {
            return self.response(r, Pending::Compact, None);
        }

        let early = std::mem::take(early);
        let mut confirmed = id.map(str::to_owned);
        if confirmed.is_none() {
            // Select the target before replay so an earlier error for another turn cannot close it.
            confirmed = early
                .frames
                .iter()
                .filter_map(CompactionFrame::candidate)
                .find(|id| !self.finished_turns.contains(id))
                .map(str::to_owned);
        }
        *state = confirmed.map_or(CompactionState::UnboundAfterEmptyAck, |id| {
            CompactionState::Bound(CompactionTarget {
                id,
                provisional: false,
            })
        });
        for frame in early.frames {
            if !self.turn_active() {
                break;
            }
            self.compaction_update(r, frame.id.as_deref(), frame.update)?;
        }
        if self.turn_active() && terminal_turn(turn) {
            self.set_compaction_summary(read_compaction_summary(turn));
            return self.turn_completed(r, TurnOutcome::from_turn(turn));
        }
        if self.turn.target().is_some_and(|(_, cancelling)| cancelling) {
            self.interrupt(r)?;
        }
        Ok(())
    }

    // Reports a new running target. ACK replay defers its interrupt until the batch ends.
    fn compaction_update(
        &mut self,
        r: &mut Wire,
        id: Option<&str>,
        update: CompactionUpdate,
    ) -> Result<bool> {
        let CodexTurn::Compacting {
            state, cancelling, ..
        } = &mut self.turn
        else {
            return Ok(false);
        };
        if matches!(update, CompactionUpdate::Error { retry: true, .. })
            && (*cancelling || !matches!(state, CompactionState::Bound(_)))
        {
            return Ok(false);
        }
        let was_unbound = matches!(state, CompactionState::UnboundAfterEmptyAck);
        let cancelling = *cancelling;
        let definitive = update.definitive();
        let mut bound = false;
        if let Some(id) = id {
            match state {
                CompactionState::AwaitingAck(_) => return Ok(false),
                CompactionState::UnboundAfterEmptyAck => {
                    *state = CompactionState::Bound(CompactionTarget {
                        id: id.into(),
                        provisional: matches!(update, CompactionUpdate::Started),
                    });
                    bound = true;
                }
                CompactionState::Bound(target) if target.id == id => {
                    if definitive {
                        target.provisional = false;
                    }
                }
                CompactionState::Bound(target) if target.provisional && definitive => {
                    self.finished_turns
                        .remember(std::mem::replace(&mut target.id, id.into()));
                    target.provisional = false;
                    r.discard_pending(|pending| matches!(pending, Pending::Interrupt(_)));
                    bound = true;
                }
                CompactionState::Bound(_) => return Ok(false),
            }
        }
        match update {
            CompactionUpdate::ItemCompleted(summary) => self.set_compaction_summary(summary),
            CompactionUpdate::Compacted(summary) => {
                // A scoped terminal in ACK replay already has a target from the pre-scan.
                if was_unbound && bound && cancelling {
                    self.interrupt(r)?;
                }
                self.set_compaction_summary(summary);
                self.close_compaction(r, true)?;
                self.finish_turn(r);
                r.ui.emit(Event::TurnCompleted {
                    session_id: Some(self.sid.clone()),
                })?;
                return Ok(false);
            }
            CompactionUpdate::Completed(summary, outcome) => {
                self.set_compaction_summary(summary);
                self.turn_completed(r, outcome)?;
                return Ok(false);
            }
            CompactionUpdate::Error { retry, status } => {
                self.turn_error(r, retry, status)?;
                return Ok(false);
            }
            _ => {}
        }
        Ok(bound)
    }

    fn close_compaction(&mut self, r: &mut Wire, success: bool) -> Result<()> {
        if let CodexTurn::Compacting { summary, .. } = &self.turn {
            r.ui.emit(if success {
                summary.event(false)
            } else {
                Event::CompactionInterrupted
            })?;
        } else if self.compactions.values().any(|done| !done) {
            r.ui.emit(Event::CompactionInterrupted)?;
        }
        Ok(())
    }

    fn set_compaction_summary(&mut self, update: Option<super::CompactionSummary>) {
        if let CodexTurn::Compacting { summary, .. } = &mut self.turn
            && let Some(update) = update
        {
            *summary = update;
        }
    }

    fn peer_status(r: &mut Wire, error: &Value, retry: bool) -> Result<()> {
        Self::emit_peer_status(r, retry, peer_status(error, retry, str::to_owned))
    }

    fn emit_peer_status(r: &mut Wire, retry: bool, status: Option<Event>) -> Result<()> {
        if !retry {
            r.ui.complete_thinking()?;
        }
        if let Some(status) = status {
            r.ui.emit(status)?;
        }
        Ok(())
    }

    fn turn_error(
        &mut self,
        r: &mut Wire,
        retry: bool,
        status: Option<PeerDiagnostic>,
    ) -> Result<()> {
        if !retry {
            self.close_compaction(r, false)?;
            self.finish_turn(r);
        }
        Self::emit_peer_status(r, retry, status.map(|status| status.event(retry)))?;
        if retry {
            Ok(())
        } else {
            r.error(AiError::PeerError)
        }
    }

    fn turn_completed(&mut self, r: &mut Wire, outcome: TurnOutcome) -> Result<()> {
        self.close_compaction(r, matches!(outcome, TurnOutcome::Completed))?;
        self.finish_turn(r);
        match outcome {
            TurnOutcome::Completed => r.ui.emit(Event::TurnCompleted {
                session_id: Some(self.sid.clone()),
            }),
            TurnOutcome::Cancelled => r.ui.emit(Event::TurnCancelled),
            TurnOutcome::Failed(status) => {
                Self::emit_peer_status(r, false, status.map(|status| status.event(false)))?;
                r.error(AiError::TurnFailed)
            }
        }
    }

    fn cancel_finished(&mut self, r: &mut Wire) -> Result<()> {
        self.close_compaction(r, false)?;
        self.finish_turn(r);
        r.ui.emit(Event::TurnCancelled)
    }
    fn steer(
        &self,
        r: &mut Wire,
        prompt: String,
        contexts: Vec<ChatContextItem>,
        quotes: Vec<QuoteAnchor>,
        images: Vec<ImageAttachment>,
    ) -> Result<()> {
        let CodexTurn::Active {
            id,
            cancelling: false,
        } = &self.turn
        else {
            return r.ui.emit(Event::SteerRejected(AiError::TurnNotActive));
        };
        // An interrupt must still fit if the peer leaves every steering request pending.
        if r.pending_count() >= MAX_PENDING_REQUESTS - 1 {
            return r.ui.emit(Event::SteerRejected(AiError::TooManyRequests));
        }
        let input = match self.input(prompt, None, contexts, quotes, images) {
            Ok(input) => input,
            Err(error) => return r.ui.emit(Event::SteerRejected(error)),
        };
        let mut params = json!({"threadId":self.sid,"expectedTurnId":id});
        params["input"] = input;
        r.call("turn/steer", params, Pending::Steer(self.turn_generation))
    }
    fn steer_response(&self, generation: u64, result: Option<&Value>) -> Option<Event> {
        let CodexTurn::Active { id, .. } = &self.turn else {
            return None;
        };
        if generation != self.turn_generation {
            return None;
        }
        Some(
            if result.and_then(|v| v["turnId"].as_str()) == Some(id.as_str()) {
                Event::SteerAccepted {
                    turn_id: id.clone(),
                }
            } else {
                Event::SteerRejected(AiError::RequestFailed)
            },
        )
    }
    fn start_response(&mut self, r: &mut Wire, result: Option<&Value>) -> Result<()> {
        let CodexTurn::Starting { cancelling, early } = &mut self.turn else {
            return Ok(());
        };
        let (cancelling, mut early) = (*cancelling, std::mem::take(early));
        // Codex v2 returns the initial turn independently of subsequent approvals.
        let turn = &result.unwrap_or(&Value::Null)["turn"];
        let Ok(id) = required(turn, "id") else {
            self.finish_turn(r);
            early.discard(r, false)?;
            return r.error(AiError::TurnStartFailed);
        };
        self.turn = CodexTurn::Active {
            id: id.clone(),
            cancelling,
        };
        r.ui.emit(Event::TurnStarted { turn_id: Some(id) })?;
        if cancelling {
            self.interrupt(r)?;
        }
        self.replay_early(r, early)?;
        if self.turn_active() && terminal_turn(turn) {
            self.turn_completed(r, TurnOutcome::from_turn(turn))?;
        }
        Ok(())
    }
    fn replay_early(&mut self, r: &mut Wire, early: EarlyFrames) -> Result<()> {
        for frame in early.frames {
            if self.turn_active() {
                let (method, params): (String, Value) =
                    serde_json::from_slice(&frame.payload).map_err(|_| INVALID)?;
                self.incoming(r, &method, &params, frame.id.as_ref())?;
            } else if let Some(id) = frame.id {
                r.reject(&id)?;
            }
        }
        Ok(())
    }
    fn interrupt(&self, r: &mut Wire) -> Result<()> {
        if let Some((id, _)) = self.turn.target() {
            r.call(
                "turn/interrupt",
                json!({"threadId":self.sid,"turnId":id}),
                Pending::Interrupt(self.turn_generation),
            )?;
        }
        Ok(())
    }
    fn reset_turn(&mut self) {
        self.auto_approve = false;
        self.compactions.clear();
        self.turn = CodexTurn::Idle;
        self.approvals.clear();
        self.questions.clear();
        self.tools = ToolCalls::default();
        self.file_changes = FileChanges::default();
        self.thinking = Thinking::default();
    }
    fn finish_turn(&mut self, r: &mut Wire) {
        r.discard_pending(|pending| {
            matches!(
                pending,
                Pending::Steer(_) | Pending::Interrupt(_) | Pending::Compact
            )
        });
        match std::mem::take(&mut self.turn) {
            CodexTurn::Active { id, .. }
            | CodexTurn::Compacting {
                state: CompactionState::Bound(CompactionTarget { id, .. }),
                ..
            } => self.finished_turns.remember(id),
            _ => {}
        }
        self.reset_turn();
    }
    fn interrupt_response(&mut self, generation: u64, result: Option<&Value>) -> Option<AiError> {
        if !self.interrupt_is_current(generation) {
            return None;
        }
        if result.is_some() {
            self.approvals.clear();
            self.questions.clear();
            None
        } else if let Some(cancelling) = self.turn.cancelling() {
            *cancelling = false;
            Some(AiError::RequestFailed)
        } else {
            None
        }
    }
    fn interrupt_is_current(&self, generation: u64) -> bool {
        generation == self.turn_generation
            && self.turn.target().is_some_and(|(_, cancelling)| cancelling)
    }
    fn approval(&mut self, r: &mut Wire, id: &RpcId, p: &Value, kind: ApprovalKind) -> Result<()> {
        if self.approvals.values().any(|pending| &pending.id == id) || self.approvals.len() >= 64 {
            return r.reject(id);
        }
        let permissions = if kind == ApprovalKind::Permission {
            if !p["permissions"].is_object() {
                return r.reject_params(id);
            }
            Some(&p["permissions"])
        } else {
            None
        };
        let offered = &p["availableDecisions"];
        let offered_decision = |decision: &str| {
            permissions.is_some() || offered.is_null() || items(offered).any(|v| v == decision)
        };
        if self.auto_approve {
            let decision = if offered_decision("accept") {
                "accept"
            } else if offered_decision("decline") {
                "decline"
            } else {
                return r.reject(id);
            };
            return r.reply_approval(id, approval_result(decision, permissions));
        }
        let options: Vec<_> = [
            ("accept", ApprovalAction::Allow),
            ("decline", ApprovalAction::Deny),
        ]
        .into_iter()
        .filter(|(id, _)| offered_decision(id))
        .collect();
        if options.is_empty() {
            return r.reject(id);
        }
        let title = match kind {
            ApprovalKind::Command => ApprovalTitle::Command,
            ApprovalKind::FileChange => ApprovalTitle::FileChange,
            ApprovalKind::Permission => ApprovalTitle::Permission,
        };
        let mut details = Vec::new();
        for k in ["command", "cwd", "grantRoot", "reason"] {
            if p[k].is_string()
                && let Some(text) = tools::snippet(&p[k])
            {
                details.push(text);
            }
        }
        if let Some(grants) = permissions.and_then(tools::snippet) {
            details.push(grants);
        }
        let request_id = r.handle();
        self.approvals.insert(
            request_id.clone(),
            PendingApproval {
                id: id.clone(),
                permissions: permissions.cloned(),
                decisions: options.iter().map(|(id, _)| *id).collect(),
            },
        );
        let options = options
            .into_iter()
            .map(|(id, label)| ApprovalOption {
                id: id.into(),
                label,
                allow: id == "accept",
            })
            .collect();
        r.ui.emit(Event::ApprovalRequested(ApprovalRequest {
            request_id,
            kind,
            title,
            detail: details.join("\n"),
            options,
        }))
    }
    fn compaction_item(&mut self, r: &mut Wire, item: &Value, done: bool) -> Result<()> {
        let Some(id) = item["id"].as_str().filter(|id| tools::valid_id(id)) else {
            return Ok(());
        };
        if let Some(completed) = self.compactions.get_mut(id) {
            if *completed || !done {
                return Ok(());
            }
            *completed = true;
        } else if self.compactions.len() < MAX_PENDING_REQUESTS {
            self.compactions.insert(id.into(), done);
        } else {
            return Ok(());
        }
        r.ui.emit(compaction(!done, item["summary"].as_str()))
    }

    fn ask(&mut self, r: &mut Wire, id: &RpcId, p: &Value) -> Result<()> {
        let mut ids = HashSet::new();
        let questions = items(&p["questions"]).collect::<Vec<_>>();
        if questions.is_empty()
            || self.questions.len() >= 64
            || self.questions.contains_key(id)
            || questions.iter().any(|q| {
                q["isSecret"] == true
                    || !q["question"].is_string()
                    || !q["id"]
                        .as_str()
                        .is_some_and(|key| !key.is_empty() && ids.insert(key))
            })
        {
            return r.reject(id);
        }
        let mut handles = HashMap::new();
        for question in questions {
            let handle = r.handle();
            handles.insert(handle.clone(), required(question, "id")?);
            show_question(r, handle, question)?;
        }
        self.questions.insert(
            id.clone(),
            Questions {
                handles,
                answers: json!({}),
            },
        );
        Ok(())
    }
}
fn approval_result(decision: &str, permissions: Option<&Value>) -> Value {
    match permissions {
        Some(grants) if decision == "accept" => json!({"permissions":grants,"scope":"turn"}),
        Some(_) => json!({"permissions":{},"scope":"turn"}),
        None => json!({"decision":decision}),
    }
}

fn allows(list: &Value, value: &str) -> bool {
    list.is_null() || items(list).any(|entry| entry == value)
}

fn sandbox_type(mode: &str) -> Option<&'static str> {
    match mode {
        "read-only" => Some("readOnly"),
        "workspace-write" => Some("workspaceWrite"),
        "danger-full-access" => Some("dangerFullAccess"),
        _ => None,
    }
}
fn model_key(model: &Value) -> &str {
    model["model"]
        .as_str()
        .or_else(|| model["id"].as_str())
        .unwrap_or_default()
}
fn show_question(r: &mut Wire, request_id: String, q: &Value) -> Result<()> {
    let options: Vec<_> = items(&q["options"])
        .filter_map(|o| {
            let label = o["label"].as_str()?.to_owned();
            Some(QuestionOption {
                value: label.clone(),
                label,
                description: o["description"].as_str().map(str::to_owned),
            })
        })
        .collect();
    r.ui.emit(Event::QuestionRequested(QuestionRequest {
        request_id,
        prompt: required(q, "question")?,
        allow_custom: options.is_empty() || q["isOther"] == true,
        options,
        multi_select: q["multiSelect"]
            .as_bool()
            .or_else(|| q["isMultiSelect"].as_bool())
            .unwrap_or(false),
    }))
}

impl Client for Codex {
    type Pending = Pending;
    const ACP: bool = false;
    fn turn_active(&self) -> bool {
        !matches!(self.turn, CodexTurn::Idle)
    }
    fn init(&mut self, r: &mut Wire) -> Result<()> {
        r.call("initialize",json!({"clientInfo":{"name":"typeditor","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}),Pending::Init)
    }
    fn command(&mut self, r: &mut Wire, cmd: Cmd) -> Result<()> {
        match cmd {
            Cmd::Shutdown => Err(Fault::Stop),
            Cmd::CancelTurn => {
                if self.turn.cancel() {
                    if let CodexTurn::Starting { early, .. } = &mut self.turn {
                        early.discard(r, true)?;
                    } else {
                        self.interrupt(r)?;
                    }
                }
                Ok(())
            }
            Cmd::RespondApproval {
                request_id,
                option_id,
            } => {
                let Some(pending) = self.approvals.get(&request_id) else {
                    return r.ui.command_error(None, AiError::ApprovalExpired);
                };
                if self.turn.steer_id().is_none() {
                    return r.ui.command_error(None, AiError::ApprovalExpired);
                }
                if !pending.decisions.contains(&option_id.as_str()) {
                    return r.ui.command_error(None, AiError::UnknownOption);
                }
                let pending = self.approvals.remove(&request_id).ok_or(INVALID)?;
                r.reply_approval(
                    &pending.id,
                    approval_result(&option_id, pending.permissions.as_ref()),
                )
            }
            Cmd::RespondQuestion {
                request_id,
                answers,
            } => {
                let Some((id, group, key)) = self.questions.iter_mut().find_map(|(id, group)| {
                    let key = group.handles.remove(&request_id)?;
                    Some((id, group, key))
                }) else {
                    return r.ui.command_error(None, AiError::QuestionExpired);
                };
                group.answers[key] = json!({"answers":answers});
                if group.handles.is_empty() {
                    let id = id.clone();
                    let group = self.questions.remove(&id).ok_or(INVALID)?;
                    r.reply(&id, json!({"answers":group.answers}))?;
                }
                Ok(())
            }
            Cmd::SteerTurn {
                prompt,
                contexts,
                quotes,
                images,
            } => self.steer(r, prompt, contexts, quotes, images),
            Cmd::NewSession | Cmd::ResumeSession { .. }
                if self.sid.is_empty() || self.turn_active() =>
            {
                r.ui.emit(Event::SessionSwitchFailed(AiError::SwitchBusy))
            }
            cmd if self.sid.is_empty() => r.ui.rejected(cmd, AiError::NotReady),
            Cmd::ListSessions
                if r.pending_count() >= MAX_PENDING_REQUESTS - usize::from(self.turn_active()) =>
            {
                r.ui.command_error(None, AiError::TooManyRequests)
            }
            Cmd::ListSessions => r.call("thread/list", json!({"cwd":r.cwd}), Pending::List),
            cmd if self.turn_active() => r.ui.rejected(cmd, AiError::TurnBusy),
            Cmd::NewSession | Cmd::ResumeSession { .. }
                if r.pending_count() >= MAX_PENDING_REQUESTS =>
            {
                r.ui.emit(Event::SessionSwitchFailed(AiError::TooManyRequests))
            }
            Cmd::NewSession => self.open(r, None),
            Cmd::ResumeSession { session_id } => self.open(r, Some(session_id)),
            Cmd::CompactSession => self.compact(r),
            Cmd::SetConfigOption { option_id, value } => {
                if !valid(&self.options, &option_id, &value) {
                    return r.ui.command_error(Some(option_id), AiError::UnknownOption);
                }
                match option_id.as_str() {
                    "model" => {
                        self.model = value;
                        self.effort.clear();
                        self.tier.clear();
                    }
                    "effort" => self.effort = value,
                    "mode" => self.mode = value,
                    "fast_mode" => self.tier = value,
                    _ => return Err(INVALID),
                }
                self.configs(r)
            }
            Cmd::SendPrompt {
                prompt,
                prior_context,
                contexts,
                quotes,
                images,
            } => match self.input(prompt, prior_context, contexts, quotes, images) {
                Ok(input) => self.start(r, input),
                Err(error) => r.error(error),
            },
        }
    }
    fn response(&mut self, r: &mut Wire, req: Pending, result: Option<&Value>) -> Result<()> {
        match (req, result) {
            (Pending::Start, result) => self.start_response(r, result),
            (Pending::Compact, Some(v)) => self.compact_response(r, v),
            (Pending::Compact, None) => {
                self.close_compaction(r, false)?;
                self.finish_turn(r);
                r.error(AiError::TurnStartFailed)
            }
            (Pending::Init, None) => Err(Fault::Local(AiError::InitializationFailed)),
            (Pending::Open(previous), None) => self.open_failed(r, previous),
            (Pending::Steer(generation), result) => self
                .steer_response(generation, result)
                .map_or(Ok(()), |event| r.ui.emit(event)),
            (Pending::Interrupt(generation), result) => {
                if let Some(error) = self.interrupt_response(generation, result) {
                    r.ui.emit(Event::InterruptRejected(error))
                } else {
                    Ok(())
                }
            }
            (_, None) => r.ui.command_error(None, AiError::RequestFailed),
            (Pending::Init, Some(_)) => {
                r.notify("initialized", Value::Null)?;
                r.call("model/list", json!({}), Pending::Models)?;
                self.skills(r, false)?;
                self.open(r, None)?;
                r.call("configRequirements/read", Value::Null, Pending::Policy)
            }
            (Pending::Models, Some(v)) => {
                self.models.extend(
                    items(&v["data"])
                        .filter(|m| m["hidden"] != true && !model_key(m).is_empty())
                        .cloned(),
                );
                if let Some(cursor) = v["nextCursor"].as_str().filter(|s| !s.is_empty()) {
                    r.call("model/list", json!({"cursor":cursor}), Pending::Models)?;
                }
                self.configs(r)
            }
            (Pending::Skills, Some(v)) => self.commands(r, v),
            (Pending::Policy, Some(v)) => {
                let requirements = &v["requirements"];
                let sandbox_modes = &requirements["allowedSandboxModes"];
                self.managed_sandbox =
                    ["allowedPermissionProfiles", "defaultPermissions", "network"]
                        .iter()
                        .any(|key| !requirements[*key].is_null());
                self.unrestricted = v.is_object()
                    && (requirements.is_null() || requirements.is_object())
                    && !self.managed_sandbox
                    && requirements["autoReview"].is_null()
                    && allows(sandbox_modes, "danger-full-access")
                    && allows(&requirements["allowedApprovalPolicies"], "never");
                self.allowed_modes = items(sandbox_modes)
                    .filter_map(|value| {
                        let mode = value.as_str()?;
                        sandbox_type(mode)?;
                        Some(choice(mode, mode))
                    })
                    .collect();
                if self.allowed_modes.is_empty() {
                    Ok(())
                } else {
                    self.configs(r)
                }
            }
            (Pending::Open(previous), Some(v)) => {
                let Ok(sid) = required(&v["thread"], "id") else {
                    return self.open_failed(r, previous);
                };
                if sid != previous {
                    self.finished_turns = FinishedTurns::default();
                }
                self.finished_turns.remember_history(&v["thread"]["turns"]);
                self.sid = sid;
                self.mode = match v["sandbox"]["type"].as_str() {
                    Some("readOnly") => "read-only",
                    Some("workspaceWrite") => "workspace-write",
                    Some("dangerFullAccess") => "danger-full-access",
                    _ => "",
                }
                .into();
                self.model = string(v, "model");
                self.effort = string(v, "reasoningEffort");
                self.tier = string(v, "serviceTier");
                r.ui.emit(Event::Connected {
                    session_id: self.sid.clone(),
                    agent_name: "Codex".into(),
                    capabilities: SessionCapabilities {
                        supports_list_sessions: true,
                        supports_resume_session: true,
                        supports_images: self.supports_images(),
                        supports_cancel: true,
                        supports_steer: true,
                    },
                })?;
                publish_title(r, &v["thread"])?;
                self.configs(r)?;
                self.publish_commands(r)?;
                thread_history(&v["thread"]["turns"]).emit(r.ui)
            }
            (Pending::List, Some(v)) => {
                r.ui.emit(Event::SessionsListed(sessions(&v["data"], "id", "name")))
            }
        }
    }
    fn response_error(&mut self, r: &mut Wire, req: Pending, error: &Value) -> Result<()> {
        if matches!(req, Pending::Policy) && error["code"].as_i64() == Some(-32601) {
            self.unrestricted = true;
            return Ok(());
        }
        if matches!(req, Pending::Compact) {
            self.close_compaction(r, false)?;
            self.finish_turn(r);
            Self::peer_status(r, error, false)?;
            return r.error(AiError::TurnStartFailed);
        }
        if let Pending::Interrupt(generation) = req
            && interrupt_target_gone(error)
        {
            return if self.interrupt_is_current(generation) {
                self.cancel_finished(r)
            } else {
                Ok(())
            };
        }
        if !matches!(&req, Pending::Steer(generation) | Pending::Interrupt(generation)
            if *generation != self.turn_generation || !self.turn_active())
        {
            if matches!(req, Pending::Start) {
                Self::peer_status(r, error, false)?;
            } else if let Some(status) = peer_status(error, false, str::to_owned) {
                r.ui.emit(status)?;
            }
        }
        self.response(r, req, None)
    }
    fn incoming(
        &mut self,
        r: &mut Wire,
        method: &str,
        p: &Value,
        id: Option<&RpcId>,
    ) -> Result<()> {
        let thread_id = p["threadId"].as_str();
        let top_id = p["turnId"].as_str();
        let nested_id = p["turn"]["id"].as_str();
        let turn_id = notification_turn_id(p);
        let thread_matches = !self.sid.is_empty() && thread_id == Some(self.sid.as_str());
        if method == "thread/name/updated" && id.is_none() && thread_matches {
            return publish_title(r, p);
        }
        let foreign = thread_id.is_some_and(|id| id != self.sid)
            || matches!((top_id, nested_id), (Some(top), Some(nested)) if top != nested);
        if foreign
            || (matches!(self.turn, CodexTurn::Compacting { .. })
                && turn_id.is_some_and(|id| self.finished_turns.contains(id)))
        {
            return id.map_or(Ok(()), |id| r.reject(id));
        }
        let thread_compaction = method == "thread/compacted"
            && id.is_none()
            && thread_matches
            && p["turnId"].is_null()
            && nested_id.is_none();
        if let CodexTurn::Compacting { state, .. } = &mut self.turn
            && id.is_none()
            && (matches!(method, "turn/started" | "turn/completed" | "error")
                || definitive_compaction(method, p))
        {
            let valid_scope = match method {
                "turn/started" | "turn/completed" => nested_id.is_some_and(|id| !id.is_empty()),
                "thread/compacted" | "error" => {
                    turn_id.is_some_and(|id| !id.is_empty())
                        || (p["turnId"].is_null() && p["turn"]["id"].is_null())
                }
                _ => {
                    top_id.is_some_and(|id| !id.is_empty())
                        || (p["turnId"].is_null() && p["turn"]["id"].is_null())
                }
            };
            if !thread_matches
                || !valid_scope
                || p["turn"]["threadId"]
                    .as_str()
                    .is_some_and(|id| id != self.sid)
            {
                return Ok(());
            }
            if let CompactionState::AwaitingAck(early) = state {
                early.push(method, p);
                return Ok(());
            }
            if let Some(update) = CompactionUpdate::from_notification(method, p)
                && self.compaction_update(r, turn_id, update)?
                && self.turn.target().is_some_and(|(_, cancelling)| cancelling)
            {
                self.interrupt(r)?;
            }
            return Ok(());
        }
        if method == "error"
            && id.is_none()
            && thread_matches
            && is_terminal(method, p)
            && let CodexTurn::Starting { early, .. } = &mut self.turn
            && let Some(turn_id) = turn_id.filter(|id| !id.is_empty())
        {
            if self.finished_turns.contains(turn_id)
                || p["turn"]["threadId"]
                    .as_str()
                    .is_some_and(|id| id != self.sid)
            {
                return Ok(());
            }
            // A peer may wait for us to resolve these approvals before replying to turn/start.
            early.reject_approvals(r, turn_id)?;
            return early.push(method, p, None);
        }
        if method == "serverRequest/resolved" && id.is_none() && thread_matches && turn_id.is_none()
        {
            if let Ok(resolved) = RpcId::parse(&p["requestId"]) {
                if let CodexTurn::Starting { early, .. } = &mut self.turn {
                    early.resolve(&resolved);
                }
                let removed = self
                    .approvals
                    .extract_if(|_, pending| pending.id == resolved)
                    .next();
                if let Some((request_id, _)) = removed {
                    return r.ui.emit(Event::ApprovalResolved { request_id });
                }
            }
            return Ok(());
        }
        if let Some(id) = id
            && is_approval(method)
            && (!thread_matches || top_id.is_none_or(str::is_empty))
        {
            return r.reject(id);
        }
        let allowed = match &mut self.turn {
            CodexTurn::Starting { cancelling, early }
                if thread_compaction || turn_id.is_some_and(|id| !id.is_empty()) =>
            {
                // Cancellation keeps only lifecycle events that can end the turn.
                let defer = if *cancelling {
                    id.is_none() && is_terminal(method, p)
                } else {
                    method != "turn/started" || id.is_some()
                };
                if defer {
                    return early.push(method, p, id);
                }
                false
            }
            CodexTurn::Starting { .. } => {
                turn_id.is_none()
                    && matches!(method, "skills/changed" | "thread/tokenUsage/updated")
            }
            CodexTurn::Compacting { state, .. } => match state {
                CompactionState::Bound(target) => turn_id.is_none_or(|id| id == target.id),
                _ => {
                    turn_id.is_none()
                        && matches!(method, "skills/changed" | "thread/tokenUsage/updated")
                }
            },
            CodexTurn::Active { id, .. } => turn_id.is_none_or(|incoming| incoming == id),
            CodexTurn::Idle => true,
        };
        if !allowed {
            return id.map_or(Ok(()), |id| r.reject(id));
        }
        let streaming = self.turn.steer_id().is_some();
        if let Some(id) = id {
            if !streaming {
                return r.reject(id);
            }
            return match method {
                "item/commandExecution/requestApproval" => {
                    self.approval(r, id, p, ApprovalKind::Command)
                }
                "item/fileChange/requestApproval" => {
                    self.approval(r, id, p, ApprovalKind::FileChange)
                }
                "item/permissions/requestApproval" => {
                    self.approval(r, id, p, ApprovalKind::Permission)
                }
                "item/tool/requestUserInput" => self.ask(r, id, p),
                _ => r.reject(id),
            };
        }
        match method {
            "thread/compacted"
                if streaming
                    && thread_matches
                    && (thread_compaction || top_id == self.turn.steer_id()) =>
            {
                r.ui.emit(compaction(false, p["summary"].as_str()))
            }
            "skills/changed" => self.skills(r, true),
            "turn/completed" if thread_matches && self.turn_active() && is_terminal(method, p) => {
                self.turn_completed(r, TurnOutcome::from_turn(&p["turn"]))
            }
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
                if streaming =>
            {
                if let Some(text) = p["delta"].as_str() {
                    if method == "item/agentMessage/delta" {
                        return r.ui.delta(text, false);
                    }
                    let summary = method == "item/reasoning/summaryTextDelta";
                    let index = p[if summary {
                        "summaryIndex"
                    } else {
                        "contentIndex"
                    }]
                    .as_i64();
                    self.thinking.push(
                        r.ui,
                        text,
                        p["itemId"].as_str().unwrap_or_default(),
                        index,
                        summary,
                    )?;
                }
                Ok(())
            }
            "turn/plan/updated" if streaming && turn_id.is_some() => {
                if let Some(steps) = plan(&p["plan"], "step") {
                    r.ui.emit(Event::PlanUpdated(steps))?;
                }
                Ok(())
            }
            "item/commandExecution/outputDelta" if streaming => {
                let (Some(id), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str()) else {
                    return Ok(());
                };
                self.tools.command_delta(r.ui, id, delta)
            }
            "item/fileChange/patchUpdated" if streaming => {
                self.tool_item(r.ui, "fileChange", p["itemId"].as_str(), p, false)
            }
            "item/started" | "item/completed" if streaming => {
                let item = &p["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                if kind == "contextCompaction" && thread_matches && top_id == self.turn.steer_id() {
                    return self.compaction_item(r, item, method == "item/completed");
                }
                if !is_tool_item(kind) {
                    return Ok(());
                }
                let done = method == "item/completed";
                self.tool_item(r.ui, kind, item["id"].as_str(), item, done)?;
                if kind == "fileChange" && thread_id.is_some() && turn_id.is_some() {
                    self.file_changes.update(r.ui, item, done)?;
                }
                Ok(())
            }
            "thread/tokenUsage/updated" => {
                let usage_data = &p["tokenUsage"];
                if let Some(used) = usage_data["last"]["totalTokens"]
                    .as_u64()
                    .or_else(|| usage_data["total"]["totalTokens"].as_u64())
                {
                    r.ui.emit(usage(
                        used,
                        usage_data["modelContextWindow"]
                            .as_u64()
                            .unwrap_or_default(),
                    ))?;
                }
                Ok(())
            }
            "error"
                if thread_matches
                    && matches!(&self.turn, CodexTurn::Active { id, .. } if turn_id == Some(id.as_str())) =>
            {
                let retry = !is_terminal(method, p);
                self.turn_error(r, retry, turn_peer_status(p, retry))
            }
            _ => Ok(()),
        }
    }
}

fn is_tool_item(kind: &str) -> bool {
    matches!(
        kind,
        "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "webSearch"
            | "dynamicToolCall"
            | "collabAgentToolCall"
            | "collabToolCall"
            | "imageView"
            | "imageGeneration"
    )
}

fn thread_history(turns: &Value) -> History {
    let mut history = History::default();
    for turn in items(turns) {
        history.next_turn();
        for item in items(&turn["items"]) {
            let Some(kind) = item["type"].as_str() else {
                continue;
            };
            match kind {
                "userMessage" => user_history(&mut history, item),
                "agentMessage" => {
                    if let Some(text) = item["text"].as_str().filter(|text| !text.is_empty()) {
                        history.text(text);
                    } else {
                        for text in text_parts(&item["content"]) {
                            history.text(text);
                        }
                    }
                }
                "reasoning" => reasoning_history(&mut history, item),
                "plan" => {
                    if let Some(entries) = item.get("plan").or_else(|| item.get("steps")) {
                        if let Some(steps) = bounded_plan(entries, "step", TURN_BYTES) {
                            history.plan(steps);
                        }
                    } else if item["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty())
                        && let Some(content) = tools::snippet(&item["text"])
                    {
                        history.plan(vec![PlanStep {
                            content,
                            status: PlanStepStatus::Pending,
                        }]);
                    }
                }
                kind if is_tool_item(kind) => {
                    let done = !matches!(
                        item["status"].as_str(),
                        Some("inProgress" | "in_progress" | "pending")
                    );
                    history.tool(item["id"].as_str(), done, |call| {
                        apply_tool(call, kind, item)
                    });
                }
                _ => {}
            }
        }
    }
    history
}

fn user_history(history: &mut History, item: &Value) {
    let mut parts = text_parts(&item["content"])
        .filter(|part| !part.is_empty())
        .peekable();
    if parts.peek().is_some() {
        history.user_message_parts(parts);
    } else {
        history.user_message_parts(item["text"].as_str().into_iter());
    }
}

fn reasoning_history(history: &mut History, item: &Value) {
    let mut previous: Option<&str> = None;
    for part in text_parts(&item["summary"])
        .chain(text_parts(&item["content"]))
        .filter(|part| !part.is_empty())
    {
        if let Some(previous) = previous {
            let breaks = previous
                .bytes()
                .rev()
                .take_while(|b| matches!(b, b'\r' | b'\n'))
                .chain(part.bytes().take_while(|b| matches!(b, b'\r' | b'\n')))
                .filter(|b| *b == b'\n')
                .take(2)
                .count();
            history.thinking(&"\n\n"[breaks..]);
        }
        history.thinking(part);
        previous = Some(part);
    }
}

impl Codex {
    fn tool_item(
        &mut self,
        ui: &mut Ui,
        kind: &str,
        id: Option<&str>,
        item: &Value,
        done: bool,
    ) -> Result<()> {
        if !done
            && kind == "fileChange"
            && id.is_some_and(|id| matches!(self.file_changes.items.get(id), Some(None)))
        {
            return Ok(());
        }
        self.tools.update(ui, id, done, |call| {
            apply_tool(call, kind, item);
            true
        })
    }
}

fn apply_tool(call: &mut tools::Call, kind: &str, item: &Value) {
    if let Some(tool) = item["tool"].as_str() {
        call.name = tools::header(tool);
    } else if call.name.is_empty() {
        call.name = kind.into();
    }
    if let Some(status) = item["status"].as_str() {
        call.status = Some(tools::header(status));
    }
    let (detail, input, output) = match kind {
        "commandExecution" => {
            call.kind = ToolKind::Execute;
            let command = tools::command(item);
            if item["cwd"].is_string() {
                call.cwd = tools::snippet(&item["cwd"]);
            }
            if let Some(code) = tools::result_exit_code(item)
                .or_else(|| tools::result_exit_code(&item["aggregatedOutput"]))
                .or_else(|| tools::result_exit_code(&item["output"]))
            {
                call.exit_code = Some(code);
            }
            if let Some(command) = &command {
                call.detail = tools::header(command);
            }
            call.command_output(item);
            (None, command, None)
        }
        "mcpToolCall" => {
            call.kind = ToolKind::Mcp;
            (
                item["server"].as_str(),
                tools::snippet(&item["arguments"]),
                tools::snippet(&item["error"]).or_else(|| tools::snippet(&item["result"])),
            )
        }
        "dynamicToolCall" => {
            call.kind = ToolKind::Other;
            (
                item["namespace"].as_str(),
                tools::snippet(&item["arguments"]),
                tools::snippet(&item["contentItems"]),
            )
        }
        "webSearch" => {
            call.kind = ToolKind::Web;
            (
                item["query"].as_str(),
                tools::snippet(&item["query"]),
                tools::snippet(&item["results"]),
            )
        }
        "fileChange" => {
            call.kind = ToolKind::Edit;
            let changes = &item["changes"];
            let direct = changes.is_null() && item["path"].is_string();
            let entries = || items(changes).chain(direct.then_some(item));
            if changes.is_array() || direct {
                call.locations = tools::locations(entries());
                call.diff = tools::lines(
                    entries().filter_map(|c| c["diff"].as_str().or_else(|| c["patch"].as_str())),
                );
            }
            (
                entries().next().and_then(|c| c["path"].as_str()),
                None,
                tools::snippet(changes),
            )
        }
        "collabAgentToolCall" | "collabToolCall" => {
            call.kind = ToolKind::Agent;
            (None, None, None)
        }
        "imageView" => {
            call.kind = ToolKind::Image;
            (item["path"].as_str(), tools::snippet(&item["path"]), None)
        }
        "imageGeneration" => {
            call.kind = ToolKind::Image;
            (None, None, None)
        }
        _ => (None, None, None),
    };
    if let Some(summary) = tools::tool_summary(item)
        .or_else(|| tools::tool_summary(&item["command"]))
        .or_else(|| tools::tool_summary(&item["aggregatedOutput"]))
        .or_else(|| tools::tool_summary(&item["output"]))
    {
        call.summary = Some(summary);
    } else if let Some(detail) = detail {
        call.detail = tools::header(detail);
    }
    if input.is_some() {
        call.input = input;
    }
    if output.is_some() {
        call.output = output;
    }
}

fn file_edit_record(change: &Value) -> Option<FileEditRecord> {
    use super::edits::FIELD_LIMIT;

    let path = change["path"].as_str()?;
    let diff = change["diff"].as_str()?;
    if path.is_empty() || path.len() > FIELD_LIMIT || diff.len() > FIELD_LIMIT {
        return None;
    }
    let kind = &change["kind"];
    Some(FileEditRecord {
        path: path.into(),
        old_text: None,
        new_text: None,
        unified_diff: Some(diff.into()),
        created: kind.as_str().or_else(|| kind["type"].as_str()) == Some("add"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_file_changes_win_and_emit_exact_entries_once() -> Result<()> {
        let (_commands, _overflow, mut ui, receiver) = super::super::tests::ui();
        let mut codex = Codex::default();
        let started = json!({"id":"edit", "changes":[{"path":"fallback.typ", "diff":"discard"}]});
        codex.file_changes.update(&mut ui, &started, false)?;
        assert!(receiver.is_empty());

        let diff = "-token=old\r\n+token=甲\r\n";
        let completed = json!({
            "id":"edit", "status":"completed", "changes":[
                {"path":"metadata.typ", "diff":null},
                {"path":"  圖.typ", "diff":diff, "kind":{"type":"add"}, "oldText":"ignore"},
                {"path":"blank.typ", "diff":"", "kind":"update"},
                {"path":"new.typ", "diff":"new", "kind":"add"},
                {"path":"", "diff":"invalid"}
            ]
        });
        codex.file_changes.update(&mut ui, &completed, true)?;
        codex.file_changes.update(&mut ui, &completed, true)?;
        codex.file_changes.update(&mut ui, &started, false)?;
        for (index, (path, diff, created)) in [
            ("  圖.typ", diff, true),
            ("blank.typ", "", false),
            ("new.typ", "new", true),
        ]
        .into_iter()
        .enumerate()
        {
            let event = if index == 0 {
                receiver.try_recv().expect("first record on the channel")
            } else {
                ui.delivery.pop_front().expect("queued record")
            };
            assert_eq!(
                event,
                Event::FileEdited(Box::new(FileEditRecord {
                    path: path.into(),
                    old_text: None,
                    new_text: None,
                    unified_diff: Some(diff.into()),
                    created,
                }))
            );
        }
        assert!(receiver.is_empty());
        assert_eq!(ui.delivery.pop_front(), None);
        Ok(())
    }

    #[test]
    fn started_changes_only_fill_missing_or_empty_successful_completions() -> Result<()> {
        let (_commands, _overflow, mut ui, receiver) = super::super::tests::ui();
        let mut codex = Codex::default();
        let started = json!({"id":"edit", "changes":[{"path":"fallback.typ", "diff":"exact"}]});
        for completed in [
            json!({"id":"edit", "status":"failed"}),
            json!({"id":"edit", "status":"declined"}),
            json!({"id":"edit", "status":"cancelled"}),
            json!({"id":"edit", "changes":[{"path":"invalid"}]}),
            json!({"id":"edit", "changes":{}}),
        ] {
            codex.file_changes.update(&mut ui, &started, false)?;
            codex.file_changes.update(&mut ui, &completed, true)?;
            codex
                .file_changes
                .update(&mut ui, &json!({"id":"edit"}), true)?;
            assert!(receiver.is_empty());
            codex.reset_turn();
        }
        for completed in [
            json!({"id":"edit"}),
            json!({"id":"edit", "changes":null}),
            json!({"id":"edit", "changes":[]}),
        ] {
            codex.file_changes.update(&mut ui, &started, false)?;
            codex.file_changes.update(&mut ui, &completed, true)?;
            let Event::FileEdited(record) = receiver.try_recv().expect("fallback edit") else {
                panic!("expected a file edit");
            };
            assert_eq!(record.path, "fallback.typ");
            assert_eq!(record.unified_diff.as_deref(), Some("exact"));
            codex.reset_turn();
        }

        codex.file_changes.update(&mut ui, &started, false)?;
        codex.reset_turn();
        codex
            .file_changes
            .update(&mut ui, &json!({"id":"edit"}), true)?;
        assert!(receiver.is_empty());
        Ok(())
    }

    #[test]
    fn late_file_change_updates_do_not_reopen_tool_activity() -> Result<()> {
        let (_commands, _overflow, mut ui, receiver) = super::super::tests::ui();
        let mut codex = Codex::default();
        let started = json!({"id":"edit", "type":"fileChange"});
        let patch = json!({"itemId":"edit", "changes":[{"path":"doc.typ", "diff":"late"}]});
        let completed = json!({"id":"edit", "type":"fileChange", "status":"completed"});
        codex.tool_item(
            &mut ui,
            "fileChange",
            started["id"].as_str(),
            &started,
            false,
        )?;
        assert!(matches!(
            receiver.try_recv(),
            Ok(Event::ToolActivity { done: false, .. })
        ));
        codex.tool_item(
            &mut ui,
            "fileChange",
            completed["id"].as_str(),
            &completed,
            true,
        )?;
        codex.file_changes.update(&mut ui, &completed, true)?;
        assert!(matches!(
            receiver.try_recv(),
            Ok(Event::ToolActivity { done: true, .. })
        ));

        codex.tool_item(
            &mut ui,
            "fileChange",
            patch["itemId"].as_str(),
            &patch,
            false,
        )?;
        codex.tool_item(
            &mut ui,
            "fileChange",
            started["id"].as_str(),
            &started,
            false,
        )?;
        assert!(receiver.is_empty());
        assert_eq!(ui.delivery.pop_front(), None);

        codex.reset_turn();
        codex.tool_item(
            &mut ui,
            "fileChange",
            started["id"].as_str(),
            &started,
            false,
        )?;
        assert!(matches!(
            receiver.try_recv(),
            Ok(Event::ToolActivity { done: false, .. })
        ));
        Ok(())
    }

    #[test]
    fn file_change_fields_are_bounded_in_utf8_bytes() {
        let limit = super::super::edits::FIELD_LIMIT;
        let exact = "é".repeat(limit / 2);
        let mut change = json!({"path":exact, "diff":exact});
        let record = file_edit_record(&change).expect("both fields at the limit");
        assert_eq!(record.path.len(), limit);
        assert_eq!(record.unified_diff.as_ref().map(String::len), Some(limit));
        for field in ["path", "diff"] {
            change[field] = json!(format!("{exact}x"));
            assert!(file_edit_record(&change).is_none());
            change[field] = json!(exact);
        }
    }

    #[test]
    fn history_reads_mixed_blocks_and_secondary_tool_items() {
        use crate::HistorySegment;

        let turns = json!([
            {"items": null},
            {"items": [
                {"type": "userMessage", "content": [
                    {"type": "text", "text": ""},
                    {"type": "image", "text": "ignore image text"}
                ], "text": "First"},
                {"type": "reasoning", "summary": "First paragraph\n", "content": [
                    {"type": "reasoning_text", "text": "\nSecond paragraph"},
                    "Third paragraph "
                ]},
                {"type": "userMessage", "content": ["Second", {"type": "text", "text": " prompt"}]},
                {"type": "agentMessage", "text": "", "content": [
                    {"type": "output_text", "text": "Here "}, "it is."
                ]},
                {"type": "mcpToolCall", "tool": "lookup", "server": "local"},
                {"type": "dynamicToolCall", "tool": "measure", "namespace": "local"},
                {"type": "collabAgentToolCall"},
                {"type": "collabToolCall"},
                {"type": "imageView", "path": "preview.png"},
                {"type": "imageGeneration"},
                {"type": "unknown", "text": "ignore unsupported item"},
                {"type": "agentMessage", "text": {"invalid": true}},
                42
            ]},
            {"items": [{"type": "userMessage", "content": []}]}
        ]);
        let (_commands, _overflow, mut ui, receiver) = super::super::tests::ui();
        assert!(thread_history(&turns).emit(&mut ui).is_ok());
        let Event::HistoryLoaded(turns) = receiver.try_recv().expect("history event") else {
            panic!("expected history");
        };
        let [turn] = turns.as_slice() else {
            panic!("expected one populated turn");
        };
        assert_eq!(turn.prompt, "First\nSecond prompt");
        let [
            HistorySegment::Thinking(reasoning),
            HistorySegment::Text(text),
            tools @ ..,
        ] = turn.segments.as_slice()
        else {
            panic!("expected reasoning and reply before tools");
        };
        assert_eq!(
            reasoning,
            "First paragraph\n\nSecond paragraph\n\nThird paragraph "
        );
        assert_eq!(text, "Here it is.");
        let expected = [
            ("lookup", ToolKind::Mcp, "local"),
            ("measure", ToolKind::Other, "local"),
            ("collabAgentToolCall", ToolKind::Agent, ""),
            ("collabToolCall", ToolKind::Agent, ""),
            ("imageView", ToolKind::Image, "preview.png"),
            ("imageGeneration", ToolKind::Image, ""),
        ];
        assert!(
            tools
                .iter()
                .map(|segment| {
                    let HistorySegment::Tool(tool) = segment else {
                        panic!("expected tool");
                    };
                    (tool.name.as_str(), tool.kind, tool.detail.as_str())
                })
                .eq(expected)
        );
    }

    #[test]
    fn steering_requires_a_confirmed_turn_without_cancellation() {
        let mut turn = CodexTurn::Idle;
        assert_eq!(turn.steer_id(), None);
        turn = CodexTurn::Starting {
            cancelling: false,
            early: EarlyFrames::default(),
        };
        assert_eq!(turn.steer_id(), None);
        turn = CodexTurn::Active {
            id: "turn".into(),
            cancelling: false,
        };
        assert_eq!(turn.steer_id(), Some("turn"));
        assert!(turn.cancel());
        assert_eq!(turn.steer_id(), None);
    }

    #[test]
    fn steering_acknowledgements_require_the_current_generation_and_turn_id() {
        let mut codex = Codex {
            turn: CodexTurn::Active {
                id: "reused".into(),
                cancelling: false,
            },
            turn_generation: 2,
            ..Default::default()
        };
        let matching = json!({"turnId":"reused"});
        let foreign = json!({"turnId":"other"});
        assert_eq!(codex.steer_response(1, Some(&matching)), None);
        assert_eq!(codex.steer_response(1, None), None);
        for result in [None, Some(&Value::Null), Some(&foreign)] {
            assert_eq!(
                codex.steer_response(2, result),
                Some(Event::SteerRejected(AiError::RequestFailed))
            );
        }
        assert_eq!(
            codex.steer_response(2, Some(&matching)),
            Some(Event::SteerAccepted {
                turn_id: "reused".into(),
            })
        );
        codex.reset_turn();
        assert_eq!(codex.steer_response(2, Some(&matching)), None);
    }

    #[test]
    fn image_input_uses_the_selected_model_or_the_reported_default() {
        let mut codex = Codex {
            models: vec![
                json!({"id":"vision-id","model":"vision","isDefault":true,"inputModalities":["text","image"]}),
                json!({"id":"text-id","model":"text","inputModalities":["text"]}),
            ],
            ..Default::default()
        };
        let image = || ImageAttachment {
            mime_type: "image/png".into(),
            bytes: vec![1],
            name: None,
            local_path: None,
        };
        let input = |codex: &Codex, image| {
            codex.input("prompt".into(), None, Vec::new(), Vec::new(), vec![image])
        };
        let built = input(&codex, image()).expect("the advertised default supports images");
        assert_eq!(built[1]["type"], "image");

        let mut invalid = image();
        invalid.bytes.clear();
        assert_eq!(input(&codex, invalid), Err(AiError::InvalidImage));
        assert!(!codex.turn_active());

        for model in ["text-id", "missing"] {
            codex.model = model.into();
            assert_eq!(input(&codex, image()), Err(AiError::ImagesUnsupported));
        }
        codex.model = "vision-id".into();
        assert!(input(&codex, image()).is_ok());
    }

    #[test]
    fn starting_cancel_latches_without_a_turn_id() {
        let mut codex = Codex {
            turn: CodexTurn::Starting {
                cancelling: false,
                early: EarlyFrames::default(),
            },
            ..Default::default()
        };
        assert!(codex.turn_active());
        assert!(codex.turn.cancel());
        assert!(!codex.turn.cancel());
        assert!(codex.turn_active());
    }

    #[test]
    fn finished_turns_evict_oldest_at_count_and_byte_limits() {
        let mut finished = FinishedTurns::default();
        for index in 0..MAX_PENDING_REQUESTS {
            finished.remember(index.to_string());
        }
        assert_eq!(finished.ids.len(), MAX_PENDING_REQUESTS);
        assert!(finished.contains("0"));
        finished.remember("0".into());
        let latest = MAX_PENDING_REQUESTS.to_string();
        finished.remember(latest.clone());
        assert_eq!(finished.ids.len(), MAX_PENDING_REQUESTS);
        assert!(!finished.contains("0"));
        assert!(finished.contains("1"));
        assert!(finished.contains(&latest));

        let mut finished = FinishedTurns::default();
        finished.remember("a".repeat(MAX_FRAME_BYTES - 1));
        finished.remember("b".into());
        assert_eq!(finished.bytes, MAX_FRAME_BYTES);
        assert_eq!(finished.ids.len(), 2);
        finished.remember("c".into());
        assert_eq!(finished.ids, ["b", "c"]);
        assert_eq!(finished.bytes, 2);
    }

    #[test]
    fn resume_history_retires_only_identified_terminal_turns() {
        let mut finished = FinishedTurns::default();
        finished.remember_history(&json!([
            {"id":"done","status":"completed"},
            {"id":"failed","status":"failed"},
            {"id":"stopped","status":"interrupted"},
            {"id":"cancelled","status":"cancelled"},
            {"id":"running","status":"inProgress"},
            {"id":"missing-status"},
            {"id":"","status":"completed"},
        ]));
        assert_eq!(finished.ids, ["done", "failed", "stopped", "cancelled"]);
    }

    #[test]
    fn unknown_interrupt_targets_are_recognized_separately_from_generic_errors() {
        for message in [
            "Unknown turn: run",
            "No active turn to interrupt",
            "Turn not found",
            "Turn already gone",
            "Turn is already completed",
        ] {
            assert!(interrupt_target_gone(&json!({"message":message})));
        }
        for message in [
            "Unknown turnover code",
            "Interrupt failed",
            "Turn ID mismatch",
        ] {
            assert!(!interrupt_target_gone(&json!({"message":message})));
        }
    }

    #[test]
    fn compaction_interrupt_is_current_only_after_binding_and_until_rejected_or_finished() {
        let mut codex = Codex {
            turn: CodexTurn::Compacting {
                state: CompactionState::AwaitingAck(EarlyCompaction::default()),
                cancelling: false,
                summary: Default::default(),
            },
            turn_generation: 2,
            ..Default::default()
        };
        assert!(codex.turn.cancel());
        assert!(!codex.turn.cancel());
        assert!(!codex.interrupt_is_current(2));
        assert!(codex.turn_active());
        let CodexTurn::Compacting { state, .. } = &mut codex.turn else {
            panic!("expected compaction");
        };
        *state = CompactionState::UnboundAfterEmptyAck;
        assert!(!codex.interrupt_is_current(2));
        let CodexTurn::Compacting { state, .. } = &mut codex.turn else {
            panic!("expected compaction");
        };
        *state = CompactionState::Bound(CompactionTarget {
            id: "run".into(),
            provisional: true,
        });
        assert!(!codex.interrupt_is_current(1));
        assert!(codex.interrupt_is_current(2));
        assert_eq!(
            codex.interrupt_response(2, None),
            Some(AiError::RequestFailed)
        );
        assert!(!codex.interrupt_is_current(2));
        assert!(codex.turn_active());
        assert!(codex.turn.cancel());
        assert!(codex.interrupt_is_current(2));
        codex.reset_turn();
        assert!(!codex.interrupt_is_current(2));
    }

    #[test]
    fn interrupt_responses_only_affect_the_current_cancellation() {
        let question_id = RpcId::Num(2);
        let answers = json!({"first":{"answers":["yes"]}});
        let mut codex = Codex {
            turn: CodexTurn::Active {
                id: "second".into(),
                cancelling: false,
            },
            turn_generation: 2,
            approvals: HashMap::from([(
                "approval".into(),
                PendingApproval {
                    id: RpcId::Num(1),
                    permissions: None,
                    decisions: vec!["accept"],
                },
            )]),
            questions: HashMap::from([(
                question_id.clone(),
                Questions {
                    handles: HashMap::from([("question".into(), "second".into())]),
                    answers: answers.clone(),
                },
            )]),
            ..Default::default()
        };
        let assert_pending = |codex: &Codex| {
            assert_eq!(
                codex.approvals.get("approval").map(|pending| &pending.id),
                Some(&RpcId::Num(1))
            );
            let group = &codex.questions[&question_id];
            assert_eq!(
                group.handles.get("question").map(String::as_str),
                Some("second")
            );
            assert_eq!(group.answers, answers);
        };
        let success = Some(&Value::Null);

        assert!(codex.turn.cancel());
        assert_eq!(codex.interrupt_response(1, None), None);
        assert_eq!(codex.interrupt_response(1, success), None);
        assert!(!codex.turn.cancel());
        assert_pending(&codex);

        assert_eq!(
            codex.interrupt_response(2, None),
            Some(AiError::RequestFailed)
        );
        assert_eq!(codex.interrupt_response(2, None), None);
        assert_eq!(codex.interrupt_response(2, success), None);
        assert_pending(&codex);

        assert!(codex.turn.cancel());
        assert_eq!(codex.interrupt_response(2, success), None);
        assert!(codex.approvals.is_empty());
        assert!(codex.questions.is_empty());
        assert!(!codex.turn.cancel());
        codex.reset_turn();
        assert_eq!(codex.interrupt_response(2, None), None);
        assert!(!codex.turn.cancel());
    }

    #[test]
    fn early_frames_keep_requests_and_notifications_in_wire_order() -> Result<()> {
        let mut early = EarlyFrames::default();
        let delta = json!({"turnId":"current","delta":"hello\n猫"});
        let params = json!({"turnId":"current"});
        let completed = json!({"turn":{"id":"current","status":"completed"}});
        let frames = [
            ("delta", &delta, None),
            ("approval", &params, Some(RpcId::Num(7))),
            ("turn/completed", &completed, None),
            ("question", &params, Some(RpcId::Str("7".into()))),
        ];
        for (method, params, id) in &frames {
            early.push(method, params, id.as_ref())?;
        }
        assert_eq!(early.frames.len(), frames.len());
        for (index, (frame, (method, params, id))) in
            early.frames.into_iter().zip(frames).enumerate()
        {
            let (decoded_method, decoded_params): (String, Value) =
                serde_json::from_slice(&frame.payload).map_err(|_| INVALID)?;
            assert_eq!(decoded_method, method);
            assert_eq!(&decoded_params, params);
            assert_eq!(frame.id, id);
            assert_eq!(frame.terminal, index == 2);
        }
        Ok(())
    }

    #[test]
    fn cancellation_retention_recognizes_only_terminal_notifications() {
        assert!(!is_terminal("turn/completed", &json!({"turn":{"id":""}})));
        assert!(is_terminal("turn/completed", &json!({"turn":{"id":"a"}})));
        assert!(!is_terminal(
            "error",
            &json!({"turnId":"a","willRetry":true})
        ));
        assert!(is_terminal(
            "error",
            &json!({"turnId":"a","willRetry":false})
        ));
    }

    #[test]
    fn early_frame_count_limit_applies_to_mixed_traffic() -> Result<()> {
        let mut early = EarlyFrames::default();
        let id = RpcId::Num(1);
        for index in 0..MAX_PENDING_REQUESTS {
            early.push("item", &Value::Null, (index % 2 == 0).then_some(&id))?;
        }
        assert!(matches!(
            early.push("item", &Value::Null, None),
            Err(Fault::Local(AiError::TooManyEarlyUpdates))
        ));
        assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);
        Ok(())
    }

    fn assert_compaction_budget(early: &EarlyCompaction) {
        assert!(early.frames.len() <= MAX_PENDING_REQUESTS);
        assert!(early.bytes <= MAX_FRAME_BYTES);
        assert_eq!(
            early.bytes,
            early
                .frames
                .iter()
                .map(CompactionFrame::bytes)
                .sum::<usize>()
        );
    }

    #[test]
    fn compaction_buffer_skips_bare_starts_and_retains_terminal_frames_at_capacity() {
        let mut early = EarlyCompaction::default();
        let stale = json!({"threadId":"thread","turn":{"id":"stale"}});
        for _ in 0..=MAX_PENDING_REQUESTS {
            early.push("turn/started", &stale);
        }
        assert!(early.frames.is_empty());
        assert_eq!(early.bytes, 0);

        for index in 0..MAX_PENDING_REQUESTS {
            early.push(
                "error",
                &json!({"turnId":index.to_string(),"willRetry":true}),
            );
        }
        assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);
        let bytes_before_overflow = early.bytes;
        early.push("error", &json!({"turnId":"extra","willRetry":true}));
        assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);
        assert_eq!(early.bytes, bytes_before_overflow);

        let completed = json!({"turn":{"id":"correct","status":"completed"}});
        let compacted = json!({"turnId":"correct","summary":"Retained"});
        early.push("turn/completed", &completed);
        early.push("thread/compacted", &compacted);
        assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);
        assert_compaction_budget(&early);

        let (running, terminal) = early.frames.split_at(MAX_PENDING_REQUESTS - 2);
        for (index, frame) in running.iter().enumerate() {
            assert_eq!(frame.id.as_deref(), Some(index.to_string().as_str()));
            assert!(matches!(
                frame.update,
                CompactionUpdate::Error { retry: true, .. }
            ));
            assert!(frame.candidate().is_none());
            assert!(!frame.terminal);
        }
        assert_eq!(terminal[0].id.as_deref(), Some("correct"));
        assert!(terminal[0].candidate().is_none());
        assert!(matches!(
            terminal[0].update,
            CompactionUpdate::Completed(None, TurnOutcome::Completed)
        ));
        assert_eq!(terminal[1].candidate(), Some("correct"));
        assert!(
            matches!(&terminal[1].update, CompactionUpdate::Compacted(Some(summary)) if summary.text == "Retained")
        );
        assert!(terminal.iter().all(|frame| frame.terminal));

        for index in 1..MAX_PENDING_REQUESTS {
            early.push("thread/compacted", &json!({"turnId":index.to_string()}));
        }
        assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);
        assert_compaction_budget(&early);
        for (index, frame) in early.frames.iter().enumerate() {
            if index == 0 {
                assert_eq!(frame.candidate(), Some("correct"));
                assert!(
                    matches!(&frame.update, CompactionUpdate::Compacted(Some(summary)) if summary.text == "Retained")
                );
            } else {
                assert_eq!(frame.candidate(), Some(index.to_string().as_str()));
                assert!(matches!(frame.update, CompactionUpdate::Compacted(None)));
            }
            assert!(frame.terminal);
        }
    }

    #[test]
    fn first_compaction_candidate_survives_terminal_error_saturation() {
        for stale_count in [MAX_PENDING_REQUESTS - 1, MAX_PENDING_REQUESTS] {
            let mut early = EarlyCompaction::default();
            for index in 0..stale_count {
                early.push("error", &json!({"turnId":index.to_string()}));
            }
            let update = json!({"turnId":"correct","item":{"type":"contextCompaction"}});
            early.push("item/started", &update);
            assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);

            early.push("error", &json!({"turnId":"latest"}));
            assert_eq!(early.frames.len(), MAX_PENDING_REQUESTS);
            assert_compaction_budget(&early);
            let retained = &early.frames[MAX_PENDING_REQUESTS - 2..];
            assert_eq!(retained[0].candidate(), Some("correct"));
            assert!(matches!(retained[0].update, CompactionUpdate::ItemStarted));
            assert!(!retained[0].terminal);
            assert_eq!(retained[1].id.as_deref(), Some("latest"));
            assert!(matches!(
                retained[1].update,
                CompactionUpdate::Error {
                    retry: false,
                    status: None
                }
            ));
            assert!(retained[1].terminal);
        }
    }

    #[test]
    fn compaction_buffer_caps_exact_ids_and_admits_newest_terminal() {
        let mut early = EarlyCompaction::default();
        let method = "thread/compacted";
        let overhead = size_of::<CompactionFrame>();
        let half = MAX_FRAME_BYTES / 2 - overhead;
        let oldest = json!({"turnId":"a".repeat(half)});
        early.push(method, &oldest);
        early.push("error", &json!({"turnId":"pending","willRetry":true}));

        let fitting = json!({"turnId":"b".repeat(half)});
        early.push(method, &fitting);
        assert_eq!(early.frames.len(), 2);
        assert_eq!(early.bytes, MAX_FRAME_BYTES);
        assert_compaction_budget(&early);
        assert_eq!(early.frames[0].candidate(), oldest["turnId"].as_str());
        assert_eq!(early.frames[1].candidate(), fitting["turnId"].as_str());

        let conflict = json!({"turnId":format!("{}x", "a".repeat(half))});
        early.push(method, &conflict);
        assert_eq!(early.frames.len(), 1);
        assert_compaction_budget(&early);
        assert_eq!(early.frames[0].candidate(), conflict["turnId"].as_str());
        assert_ne!(early.frames[0].candidate(), oldest["turnId"].as_str());
        assert!(early.frames[0].terminal);

        let mut limit =
            json!({"turn":{"id":"c".repeat(MAX_FRAME_BYTES - overhead + 1),"status":"completed"}});
        early.push("turn/completed", &limit);
        assert_eq!(early.frames.len(), 1);
        assert_eq!(early.frames[0].candidate(), conflict["turnId"].as_str());
        let Value::String(id) = &mut limit["turn"]["id"] else {
            panic!("expected turn ID");
        };
        id.truncate(id.len() - 1);
        early.push("turn/completed", &limit);
        assert_eq!(early.frames.len(), 1);
        assert_eq!(early.bytes, MAX_FRAME_BYTES);
        assert_compaction_budget(&early);
        assert_eq!(early.frames[0].id.as_deref(), limit["turn"]["id"].as_str());
        assert!(matches!(
            early.frames[0].update,
            CompactionUpdate::Completed(None, TurnOutcome::Completed)
        ));
    }

    #[test]
    fn compaction_projection_drops_padding_and_preserves_summary_budget() {
        let method = "item/completed";
        let plain = json!({
            "turnId":"run",
            "item": {"type":"contextCompaction", "summary":"界".repeat(tools::LIMIT)}
        });
        let mut early = EarlyCompaction::default();
        early.push(method, &plain);
        let projected_bytes = early.bytes;
        let mut padded = plain;
        padded["item"]["padding"] = Value::String("x".repeat(MAX_FRAME_BYTES));
        early.push(method, &padded);

        assert_eq!(early.frames.len(), 2);
        assert_eq!(early.bytes, projected_bytes * 2);
        assert_compaction_budget(&early);
        let displayed = "界".repeat(tools::LIMIT / "界".len());
        for frame in early.frames {
            assert_eq!(frame.candidate(), Some("run"));
            let CompactionUpdate::ItemCompleted(Some(summary)) = frame.update else {
                panic!("expected compaction summary");
            };
            assert_eq!(summary.text, displayed);
            assert!(summary.truncated);
            assert_eq!(
                summary.event(false),
                compaction(false, [displayed.as_str()])
            );
        }
    }

    #[test]
    fn compaction_projection_preserves_error_and_completion_semantics() {
        let mut early = EarlyCompaction::default();
        early.push(
            "error",
            &json!({
                "turnId":"run",
                "willRetry": true,
                "error": {
                    "message": "Bearer secret",
                    "codexErrorInfo": {"httpConnectionFailed": {"httpStatusCode":429}}
                },
                "message":"Ignored"
            }),
        );
        early.push(
            "error",
            &json!({"message":"fallback","error":null,"willRetry":"true"}),
        );
        early.push(
            "turn/completed",
            &json!({"turn":{
                "id":"run", "status":"failed", "error":{"message":"界".repeat(tools::LIMIT)}
            }}),
        );
        for status in ["interrupted", "cancelled"] {
            early.push(
                "turn/completed",
                &json!({"turn":{"id":"run","status":status}}),
            );
        }

        assert_compaction_budget(&early);
        let [retry, fallback, failed, interrupted, cancelled] = early.frames.as_slice() else {
            panic!("expected five projected notifications");
        };
        assert!(!retry.terminal);
        assert_eq!(retry.id.as_deref(), Some("run"));
        assert!(matches!(
            &retry.update,
            CompactionUpdate::Error {
                retry: true,
                status: Some(PeerDiagnostic { detail, rate_limited: true }),
            } if detail.is_empty()
        ));
        assert!(fallback.terminal);
        assert!(fallback.id.is_none());
        assert!(matches!(
            &fallback.update,
            CompactionUpdate::Error {
                retry: false,
                status: Some(PeerDiagnostic { detail, rate_limited: false }),
            } if detail == "fallback"
        ));
        assert!(failed.terminal);
        assert_eq!(failed.id.as_deref(), Some("run"));
        assert!(matches!(
            &failed.update,
            CompactionUpdate::Completed(None, TurnOutcome::Failed(Some(PeerDiagnostic {
                detail, rate_limited: false,
            }))) if detail == &"界".repeat(tools::LIMIT / "界".len())
        ));
        for frame in [interrupted, cancelled] {
            assert!(frame.terminal);
            assert!(matches!(
                frame.update,
                CompactionUpdate::Completed(None, TurnOutcome::Cancelled)
            ));
        }
    }

    #[test]
    fn early_frame_byte_limit_counts_encoded_payload_and_retained_id() -> Result<()> {
        let mut early = EarlyFrames::default();
        let payload = Value::String("\n".repeat(MAX_FRAME_BYTES / 4));
        early.push("item", &payload, None)?;
        assert!(early.bytes > MAX_FRAME_BYTES / 2);
        let room = MAX_FRAME_BYTES - early.bytes;
        let payload_size = serde_json::to_vec(&("request", Value::Null))
            .map_err(|_| INVALID)?
            .len();
        let too_large = RpcId::Str("x".repeat(room - payload_size + 1));
        assert!(matches!(
            early.push("request", &Value::Null, Some(&too_large)),
            Err(Fault::Local(AiError::TooManyEarlyUpdates))
        ));
        assert_eq!(early.frames.len(), 1);
        assert_eq!(early.bytes, MAX_FRAME_BYTES - room);
        let fits = RpcId::Str("x".repeat(room - payload_size));
        early.push("request", &Value::Null, Some(&fits))?;
        assert_eq!(early.bytes, MAX_FRAME_BYTES);
        Ok(())
    }

    #[test]
    fn reset_clears_turn_local_state() -> Result<()> {
        let mut early = EarlyFrames::default();
        early.push("error", &json!({"turnId":"first"}), None)?;
        let mut codex = Codex {
            turn: CodexTurn::Starting {
                cancelling: true,
                early,
            },
            approvals: HashMap::from([(
                "approval".into(),
                PendingApproval {
                    id: RpcId::Num(1),
                    permissions: None,
                    decisions: vec!["accept"],
                },
            )]),
            questions: HashMap::from([(
                RpcId::Num(2),
                Questions {
                    handles: HashMap::new(),
                    answers: json!({}),
                },
            )]),
            ..Default::default()
        };
        codex.thinking.interrupted = true;
        codex.reset_turn();
        assert!(!codex.turn_active());
        assert!(codex.approvals.is_empty());
        assert!(codex.questions.is_empty());
        assert!(!codex.thinking.interrupted);
        Ok(())
    }

    #[test]
    fn skill_mentions_are_complete_ordered_tokens_outside_paths() {
        let codex = Codex {
            skills: [("a", "a.md"), ("b-c", "b.md"), ("x_y", "x.md")]
                .into_iter()
                .map(|(name, path)| (name.to_owned(), path.to_owned()))
                .collect(),
            ..Default::default()
        };
        assert!(
            codex
                .skill_inputs(
                    r"dir/$a C:\$b-c \$a $a/file $b-c\file $x_y.typ foo$a $$a /b-c $a-more $unknown"
                )
                .is_empty()
        );
        let a = json!({"type":"skill","name":"a","path":"a.md"});
        let b = json!({"type":"skill","name":"b-c","path":"b.md"});
        let x = json!({"type":"skill","name":"x_y","path":"x.md"});
        assert_eq!(
            codex.skill_inputs("$b-c 然后（$x_y），$a. $x_y"),
            [b.clone(), x, a.clone()]
        );
        assert_eq!(codex.skill_inputs("  /a and $b-c $a"), [a, b]);
    }
}
