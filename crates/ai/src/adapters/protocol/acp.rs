//! Standard ACP over JSON-RPC. Keep the source of each config choice so
//! extended model/mode selectors round-trip through their original methods.
mod files;

use super::{
    Cmd, CompactionSummary, Event, Fault, INVALID, Result, Thinking, compose,
    edits::AcpEdits,
    history::{History, TURN_BYTES, text_parts},
    jsonrpc::*,
    tools::{self, ToolCalls},
};
use crate::{
    AiError, ApprovalAction, ApprovalKind, ApprovalMode, ApprovalOption, ApprovalRequest,
    ApprovalTitle, CommandKind, ConfigCategory as Cat, ConfigChoice, ConfigName, ConfigOption,
    McpRemoteServer, McpServerSpec, ProtocolKind, SessionCapabilities, SlashCommand, ToolKind,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};

type Wire<'a> = Rpc<'a, Pending>;
const EARLY_UPDATE_LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct SessionKey {
    generation: u64,
    id: String,
}

struct ByteBudget(usize);

impl Write for ByteBudget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(buf.len())
            .ok_or(io::ErrorKind::WriteZero)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct EarlyUpdates {
    by_session: HashMap<String, Vec<Value>>,
    bytes: usize,
}
impl EarlyUpdates {
    fn push(&mut self, sid: &str, params: &Value) -> Result<()> {
        // Bound notifications accumulated before the peer identifies the session.
        let mut budget = ByteBudget(EARLY_UPDATE_LIMIT - self.bytes);
        serde_json::to_writer(&mut budget, params)
            .map_err(|_| Fault::Local(AiError::TooManyEarlyUpdates))?;
        self.bytes = EARLY_UPDATE_LIMIT - budget.0;
        self.by_session
            .entry(sid.to_owned())
            .or_default()
            .push(params.clone());
        Ok(())
    }
}

#[derive(PartialEq)]
enum Turn {
    Idle,
    Awaiting,
    Streaming,
    Cancelling,
}

pub(super) enum Pending {
    Init,
    Open {
        requested: Option<String>,
        previous: Option<String>,
    },
    Prompt,
    Set(SessionKey, String, String),
    List(SessionKey),
}
pub(super) struct Acp {
    agent: String,
    approval_mode: ApprovalMode,
    mcp_servers: Vec<McpServerSpec>,
    caps: SessionCapabilities,
    load: bool,
    open_generation: u64,
    active_session_id: Option<String>,
    opening: Option<EarlyUpdates>,
    turn: Turn,
    native: Vec<ConfigOption>,
    extensions: Vec<ConfigOption>,
    approvals: HashMap<String, (RpcId, Vec<String>)>,
    tools: ToolCalls,
    edits: AcpEdits,
    thinking: Thinking,
    compacting: Option<(String, CompactionSummary)>,
    compacted: HashSet<String>,
    manual_compaction: bool,
}
impl Acp {
    pub(super) fn new(
        agent: String,
        approval_mode: ApprovalMode,
        mcp_servers: Vec<McpServerSpec>,
    ) -> Self {
        Self {
            agent,
            approval_mode,
            mcp_servers,
            caps: SessionCapabilities::default(),
            load: false,
            open_generation: 0,
            active_session_id: None,
            opening: None,
            turn: Turn::Idle,
            native: vec![],
            extensions: vec![],
            approvals: HashMap::new(),
            tools: ToolCalls::default(),
            edits: AcpEdits::default(),
            thinking: Thinking::default(),
            compacting: None,
            compacted: HashSet::new(),
            manual_compaction: false,
        }
    }
    fn open(&mut self, r: &mut Wire, id: Option<String>) -> Result<()> {
        let servers = serde_json::to_value(&self.mcp_servers).map_err(|_| INVALID)?;
        let mut params = json!({"cwd":r.cwd,"mcpServers":servers});
        let method = if let Some(ref sid) = id {
            if !self.caps.supports_resume_session {
                return r
                    .ui
                    .emit(Event::SessionSwitchFailed(AiError::ResumeUnsupported));
            }
            params["sessionId"] = json!(sid);
            if self.load {
                "session/load"
            } else {
                "session/resume"
            }
        } else {
            "session/new"
        };
        self.open_generation += 1;
        self.opening = Some(EarlyUpdates::default());
        self.edits.clear();
        let previous = self.active_session_id.take();
        r.call(
            method,
            params,
            Pending::Open {
                requested: id,
                previous,
            },
        )
    }
    fn open_failed(&mut self, r: &mut Wire, previous: Option<String>) -> Result<()> {
        self.opening = None;
        self.active_session_id = previous;
        if self.active_session_id.is_none() {
            return Err(Fault::Local(AiError::InitializationFailed));
        }
        r.ui.emit(Event::SessionSwitchFailed(AiError::SwitchFailed))
    }
    fn session_key(&self) -> Result<SessionKey> {
        Ok(SessionKey {
            generation: self.open_generation,
            id: self.active_session_id.clone().ok_or(INVALID)?,
        })
    }
    fn accepted(&mut self, r: &mut Wire) -> Result<()> {
        if self.turn == Turn::Awaiting {
            self.turn = Turn::Streaming;
            r.ui.emit(Event::TurnStarted { turn_id: None })?;
        }
        Ok(())
    }
    fn current_request(&self, req: &Pending) -> bool {
        match req {
            Pending::Set(key, ..) | Pending::List(key) => {
                key.generation == self.open_generation
                    && self.active_session_id.as_ref() == Some(&key.id)
            }
            _ => true,
        }
    }
    fn prompt(&mut self, r: &mut Wire, blocks: Vec<Value>, compact: bool) -> Result<()> {
        if r.pending_count() >= MAX_PENDING_REQUESTS {
            return if compact {
                r.ui.command_error(None, AiError::TooManyRequests)
            } else {
                r.error(AiError::TooManyRequests)
            };
        }
        r.call(
            "session/prompt",
            json!({"sessionId":self.active_session_id,"prompt":blocks}),
            Pending::Prompt,
        )?;
        self.turn = Turn::Awaiting;
        self.tools = ToolCalls::default();
        self.thinking = Thinking::default();
        self.manual_compaction = compact;
        if compact {
            self.accepted(r)?;
            r.ui.emit(super::compaction(true, []))?;
        }
        Ok(())
    }

    fn peer_status(&self, error: &Value, retry: bool) -> Option<Event> {
        peer_status(error, retry, |detail| {
            let fields = [
                error.as_str(),
                error["message"].as_str(),
                error["additionalDetails"].as_str(),
                error["data"]["message"].as_str(),
            ];
            let exposed = |secret: &str| {
                !secret.is_empty()
                    && fields.into_iter().flatten().any(|field| {
                        let end = tools::LIMIT.saturating_add(secret.len());
                        tools::prefix(field, end).contains(secret)
                    })
            };
            let sensitive = self.mcp_servers.iter().any(|server| match server {
                McpServerSpec::Remote(
                    McpRemoteServer::Http { url, headers, .. }
                    | McpRemoteServer::Sse { url, headers, .. },
                ) => exposed(url) || headers.iter().any(|header| exposed(&header.value)),
                McpServerSpec::Stdio { args, env, .. } => {
                    args.iter().any(|arg| exposed(arg)) || env.iter().any(|var| exposed(&var.value))
                }
            });
            if sensitive {
                "[redacted]".into()
            } else {
                detail.into()
            }
        })
    }
    fn options(&self) -> impl Iterator<Item = &ConfigOption> {
        self.native
            .iter()
            .chain(self.extensions.iter().filter(|opt| {
                !self
                    .native
                    .iter()
                    .any(|o| o.category == opt.category || o.id == opt.id)
            }))
    }
    fn configs(&self, r: &mut Wire) -> Result<()> {
        r.ui.emit(Event::ConfigOptionsUpdated(
            self.options().cloned().collect(),
        ))
    }
    fn commands(&mut self, r: &mut Wire, v: &Value) -> Result<()> {
        let commands = items(v)
            .filter_map(|c| {
                let name = c["name"].as_str()?.trim();
                let first = name.chars().next()?;
                let (trigger, name) = if first.is_alphanumeric() {
                    ('/', name)
                } else {
                    (first, name[first.len_utf8()..].trim_start())
                };
                if name.is_empty() {
                    return None;
                }
                Some(SlashCommand {
                    trigger,
                    name: name.into(),
                    description: string(c, "description"),
                    argument_hint: c["input"]["hint"].as_str().map(str::to_owned),
                    kind: CommandKind::Command,
                })
            })
            .collect();
        r.ui.emit(Event::CommandsUpdated(commands))
    }
    fn permission(&mut self, r: &mut Wire, id: &RpcId, p: &Value) -> Result<()> {
        if self.approvals.len() >= 64
            || self.approvals.values().any(|(pending, _)| pending == id)
            || matches!(self.turn, Turn::Idle | Turn::Cancelling)
        {
            return cancelled(r, id);
        }
        if self.approval_mode == ApprovalMode::FullAccess {
            let mut ids = HashSet::new();
            let mut always = None;
            let mut once = None;
            for option in items(&p["options"]) {
                let Some(option_id) = option["optionId"].as_str().filter(|id| !id.is_empty())
                else {
                    continue;
                };
                if !ids.insert(option_id) {
                    return cancelled(r, id);
                }
                match option["kind"].as_str() {
                    Some("allow_always") => {
                        always.get_or_insert(option_id);
                    }
                    Some("allow_once") => {
                        once.get_or_insert(option_id);
                    }
                    _ => {}
                }
            }
            return match always.or(once).filter(|_| p["toolCall"].is_object()) {
                Some(option_id) => {
                    self.accepted(r)?;
                    selected(r, id, option_id)
                }
                None => cancelled(r, id),
            };
        }
        self.accepted(r)?;
        let options: Vec<_> = items(&p["options"])
            .filter_map(|o| {
                Some(ApprovalOption {
                    id: o["optionId"].as_str()?.to_owned(),
                    label: ApprovalAction::Peer(string(o, "name")),
                    allow: matches!(o["kind"].as_str(), Some("allow_once" | "allow_always")),
                })
            })
            .collect();
        if options.is_empty() {
            return cancelled(r, id);
        }
        let request_id = r.handle();
        self.approvals.insert(
            request_id.clone(),
            (id.clone(), options.iter().map(|o| o.id.clone()).collect()),
        );
        let call = &p["toolCall"];
        r.ui.emit(Event::ApprovalRequested(ApprovalRequest {
            request_id,
            kind: ApprovalKind::Permission,
            title: ApprovalTitle::Peer(string(call, "title")),
            detail: string(call, "kind"),
            options,
        }))
    }
    fn update(&mut self, r: &mut Wire, u: &Value, history: Option<&mut History>) -> Result<()> {
        let active = matches!(self.turn, Turn::Awaiting | Turn::Streaming);
        match (u["sessionUpdate"].as_str(), history) {
            (Some("session_info_update"), _) => publish_title(r, u)?,
            (Some("error" | "error_update"), None) if self.turn_active() => {
                self.prompt_error(r, u)?;
            }
            (Some("available_commands_update"), _) => self.commands(r, &u["availableCommands"])?,
            (Some("config_option_update"), _) => {
                self.native = parse_options(&u["configOptions"]);
                self.configs(r)?;
            }
            (Some("current_mode_update"), _) => {
                let mode_id = required(u, "currentModeId")?;
                for opt in self
                    .native
                    .iter_mut()
                    .chain(&mut self.extensions)
                    .filter(|o| o.category == Cat::Mode)
                {
                    opt.current_value.clone_from(&mode_id);
                }
                self.configs(r)?;
            }
            (Some("user_message_chunk"), Some(history)) => {
                for text in text_parts(&u["content"]) {
                    history.user_chunk(text);
                }
            }
            (Some("agent_thought_chunk"), Some(history)) => {
                for text in text_parts(&u["content"]) {
                    history.thinking(text);
                }
            }
            (Some("agent_message_chunk"), Some(history)) => {
                for text in text_parts(&u["content"]) {
                    history.text(text);
                }
            }
            (Some("plan"), Some(history)) => {
                if let Some(steps) = bounded_plan(&u["entries"], "content", TURN_BYTES) {
                    history.plan(steps);
                }
            }
            (Some("tool_call" | "tool_call_update"), Some(history)) => {
                history.tool(u["toolCallId"].as_str(), tool_done(u), |call| {
                    apply_tool(call, u);
                });
            }
            (Some("agent_message_chunk" | "agent_thought_chunk"), None) if active => {
                if let Some(text) = u["content"]["text"].as_str() {
                    self.accepted(r)?;
                    if u["sessionUpdate"] == "agent_thought_chunk" {
                        self.thinking.push(
                            r.ui,
                            text,
                            u["messageId"].as_str().unwrap_or_default(),
                            None,
                            false,
                        )?;
                    } else {
                        r.ui.delta(text, false)?;
                    }
                }
            }
            (Some("plan"), None) if active => {
                if let Some(steps) = plan(&u["entries"], "content") {
                    self.accepted(r)?;
                    r.ui.emit(Event::PlanUpdated(steps))?;
                }
            }
            (Some("tool_call" | "tool_call_update"), None) if active => {
                self.accepted(r)?;
                let call_id = u["toolCallId"].as_str();
                self.tools.update(r.ui, call_id, tool_done(u), |call| {
                    apply_tool(call, u);
                    true
                })?;
                for block in items(&u["content"]) {
                    if let Some(edit) = self.edits.record(call_id, block) {
                        r.ui.emit(Event::FileEdited(Box::new(edit)))?;
                    }
                }
            }
            (Some("usage_update"), _) => publish_usage(r, u)?,
            (Some("compaction_update" | "compaction_summary_chunk"), None) if active => {
                self.compaction_update(r, u)?
            }
            _ => {}
        }
        publish_usage(r, &u["_meta"]["turnUsage"])
    }

    fn compaction_update(&mut self, r: &mut Wire, u: &Value) -> Result<()> {
        let Some(id) = u["compactionId"].as_str().filter(|id| tools::valid_id(id)) else {
            return Ok(());
        };
        if self.compacted.contains(id)
            || self.compacted.len() >= MAX_PENDING_REQUESTS
            || self
                .compacting
                .as_ref()
                .is_some_and(|(active, _)| active != id)
        {
            return Ok(());
        }
        let chunk = u["sessionUpdate"] == "compaction_summary_chunk";
        let status = if chunk {
            "in_progress"
        } else {
            match u["status"].as_str() {
                Some(status @ ("in_progress" | "completed" | "failed" | "cancelled")) => status,
                _ => return Ok(()),
            }
        };
        let first = self.compacting.is_none();
        let (_, summary) = self
            .compacting
            .get_or_insert_with(|| (id.into(), CompactionSummary::default()));
        if chunk {
            summary.extend(text_parts(&u["content"]));
        } else if let Some(replacement) = u.get("summary") {
            *summary = CompactionSummary::default();
            summary.extend(text_parts(replacement));
        }
        let event = match status {
            "in_progress" if first && !self.manual_compaction => {
                CompactionSummary::default().event(true)
            }
            "in_progress" => return Ok(()),
            "completed" => summary.event(false),
            _ => Event::CompactionInterrupted,
        };
        if status != "in_progress" {
            self.manual_compaction = false;
            self.compacting = None;
            self.compacted.insert(id.into());
        }
        self.accepted(r)?;
        r.ui.emit(event)
    }

    fn finish_prompt(
        &mut self,
        r: &mut Wire,
        result: Option<&Value>,
        error: Option<&Value>,
    ) -> Result<()> {
        let cancelled =
            self.turn == Turn::Cancelling || result.is_some_and(|v| v["stopReason"] == "cancelled");
        let failed = error.is_some()
            || result.is_none_or(|v| matches!(v["stopReason"].as_str(), Some("failed" | "error")));
        if !failed && !cancelled {
            self.accepted(r)?;
        }
        if self.manual_compaction || self.compacting.is_some() {
            let event = if failed || cancelled || !self.manual_compaction {
                Event::CompactionInterrupted
            } else {
                super::compaction(false, result.and_then(|v| v["summary"].as_str()))
            };
            r.ui.emit(event)?;
        }
        self.approvals.clear();
        self.manual_compaction = false;
        self.compacting = None;
        self.compacted.clear();
        self.tools = ToolCalls::default();
        self.edits.clear();
        self.thinking = Thinking::default();
        self.turn = Turn::Idle;
        if let Some(v) = result {
            publish_usage(r, &v["_meta"]["turnUsage"])?;
        }
        if cancelled {
            r.ui.emit(Event::TurnCancelled)
        } else if failed {
            r.ui.complete_thinking()?;
            if let Some(status) = error
                .or(result)
                .and_then(|error| self.peer_status(error, false))
            {
                r.ui.emit(status)?;
            }
            r.error(AiError::TurnFailed)
        } else {
            r.ui.emit(Event::TurnCompleted {
                session_id: self.active_session_id.clone(),
            })
        }
    }

    fn prompt_error(&mut self, r: &mut Wire, update: &Value) -> Result<()> {
        let error = update
            .get("error")
            .filter(|v| !v.is_null())
            .unwrap_or(update);
        if update["willRetry"] == true || error["willRetry"] == true {
            if let Some(status) = self.peer_status(error, true) {
                r.ui.emit(status)?;
            }
            return Ok(());
        }
        r.discard_pending(|pending| matches!(pending, Pending::Prompt));
        self.finish_prompt(r, None, Some(error))
    }

    fn file_request(&mut self, r: &mut Wire, id: &RpcId, p: &Value, write: bool) -> Result<()> {
        let result = if write {
            files::write(r.cwd, p).map(|edit| (json!({}), Some(edit)))
        } else {
            files::read(r.cwd, p).map(|content| (json!({"content":content}), None))
        };
        match result {
            Ok((payload, edit)) => {
                let reply = r.reply(id, payload);
                if let Some(edit) = edit {
                    // A transport failure cannot undo a successful disk write.
                    self.accepted(r)?;
                    r.ui.emit(Event::FileEdited(Box::new(edit)))?;
                }
                reply
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => r.reject_params(id),
            Err(_) => r.reject_file(id),
        }
    }
}

fn diff_preview(content: &Value) -> Option<String> {
    tools::lines(
        items(content)
            .filter_map(|block| {
                if block["type"] != "diff" {
                    return None;
                }
                let path = block["path"].as_str().filter(|path| !path.is_empty())?;
                let old = block["oldText"].as_str();
                let new = block["newText"].as_str();
                if old.is_none() && new.is_none() {
                    return None;
                }
                Some(
                    [Some(path), old.map(|_| "---"), old, new.map(|_| "+++"), new]
                        .into_iter()
                        .flatten(),
                )
            })
            .flatten(),
    )
}

fn tool_done(u: &Value) -> bool {
    matches!(
        u["status"].as_str(),
        Some("completed" | "failed" | "cancelled")
    )
}

fn apply_tool(call: &mut tools::Call, u: &Value) {
    if let Some(name) = u["title"].as_str().or_else(|| u["name"].as_str()) {
        call.name = tools::header(name);
    }
    if let Some(status) = u["status"].as_str() {
        call.status = Some(tools::header(status));
    }
    if let Some(kind) = u["kind"].as_str() {
        call.kind = match kind {
            "read" => ToolKind::Read,
            "edit" | "delete" | "move" => ToolKind::Edit,
            "search" => ToolKind::Search,
            "execute" => ToolKind::Execute,
            "fetch" => ToolKind::Web,
            _ => ToolKind::Other,
        };
    }
    let input = &u["rawInput"];
    let output = &u["rawOutput"];
    if let Some(cwd) = [&u["cwd"], &input["cwd"]]
        .into_iter()
        .find(|cwd| cwd.is_string())
    {
        call.cwd = tools::snippet(cwd);
    }
    if !output.is_null() {
        call.acp_output(output);
    }
    if u["locations"].is_array() {
        call.locations = tools::locations(items(&u["locations"]));
    }
    if u["content"].is_array() {
        if let Some(diff) = diff_preview(&u["content"]) {
            call.diff = Some(diff);
        }
        call.acp_content(
            items(&u["content"]).filter_map(|block| match block["type"].as_str()? {
                "content" => Some(&block["content"]["text"]),
                "text" => Some(&block["text"]),
                "terminal" => Some(
                    if block["output"].is_null()
                        && block["stdout"].is_null()
                        && block["stderr"].is_null()
                    {
                        &block["text"]
                    } else {
                        block
                    },
                ),
                "diff" => Some(&block["path"]),
                _ => None,
            }),
        );
    }
    let summary = [u, input, output].into_iter().find_map(tools::tool_summary);
    if call.kind == ToolKind::Execute {
        if let Some(command) = tools::command(input).or_else(|| tools::command(u)) {
            call.detail = tools::header(&command);
            call.input = Some(command);
        } else if !input.is_null() {
            call.input = None;
        }
    } else {
        if !input.is_null() {
            call.input = tools::snippet(input);
        }
        if let Some(detail) = input["command"]
            .as_str()
            .or_else(|| input["path"].as_str())
            .or_else(|| input["query"].as_str())
            .or_else(|| input.as_str())
            .or_else(|| u["locations"][0]["path"].as_str())
            .or_else(|| items(&u["content"]).find_map(|b| b["path"].as_str()))
        {
            call.detail = tools::header(detail);
        }
    }
    if summary.is_some() {
        call.summary = summary;
    }
    if let Some(code) = tools::result_exit_code(output)
        .or_else(|| tools::result_exit_code(u))
        .or_else(|| {
            items(&u["content"])
                .filter(|b| b["type"] == "terminal")
                .find_map(|b| {
                    tools::result_exit_code(b).or_else(|| tools::result_exit_code(&b["output"]))
                })
        })
    {
        call.exit_code = Some(code);
    }
}

fn cancelled(r: &Wire, id: &RpcId) -> Result<()> {
    r.reply(id, json!({"outcome":{"outcome":"cancelled"}}))
}
fn selected(r: &Wire, id: &RpcId, option_id: &str) -> Result<()> {
    r.reply_approval(
        id,
        json!({"outcome":{"outcome":"selected","optionId":option_id}}),
    )
}
impl Client for Acp {
    type Pending = Pending;
    const ACP: bool = true;

    fn turn_active(&self) -> bool {
        self.turn != Turn::Idle
    }

    fn init(&mut self, r: &mut Wire) -> Result<()> {
        r.call(
            "initialize",
            json!({
                "protocolVersion":1,
                "clientInfo":{"name":"typeditor","version":env!("CARGO_PKG_VERSION")},
                "clientCapabilities":{
                    "fs":{"readTextFile":true,"writeTextFile":true},
                    "terminal":false,
                    "session":{"compaction":{}}
                }
            }),
            Pending::Init,
        )
    }
    fn command(&mut self, r: &mut Wire, cmd: Cmd) -> Result<()> {
        match cmd {
            Cmd::Shutdown => Err(Fault::Stop),
            Cmd::SteerTurn { .. } => r.ui.emit(Event::SteerRejected(AiError::UnsupportedCommand)),
            Cmd::CancelTurn => {
                if matches!(self.turn, Turn::Awaiting | Turn::Streaming) {
                    self.turn = Turn::Cancelling;
                    r.notify(
                        "session/cancel",
                        json!({"sessionId":self.active_session_id}),
                    )?;
                    for (_, (id, _)) in self.approvals.drain() {
                        cancelled(r, &id)?
                    }
                }
                Ok(())
            }
            Cmd::RespondApproval {
                request_id,
                option_id,
            } => {
                let Some((id, ids)) = self.approvals.remove(&request_id) else {
                    return r.ui.command_error(None, AiError::ApprovalExpired);
                };
                if !ids.contains(&option_id) {
                    return cancelled(r, &id);
                }
                selected(r, &id, &option_id)
            }
            Cmd::NewSession | Cmd::ResumeSession { .. }
                if self.active_session_id.is_none() || self.turn_active() =>
            {
                r.ui.emit(Event::SessionSwitchFailed(AiError::SwitchBusy))
            }
            cmd if self.active_session_id.is_none() => r.ui.rejected(cmd, AiError::NotReady),
            Cmd::ListSessions if self.caps.supports_list_sessions => r.call(
                "session/list",
                json!({"cwd":r.cwd}),
                Pending::List(self.session_key()?),
            ),
            cmd if self.turn_active() => r.ui.rejected(cmd, AiError::TurnBusy),
            Cmd::NewSession => self.open(r, None),
            Cmd::ResumeSession { session_id } => self.open(r, Some(session_id)),
            Cmd::SendPrompt {
                prompt,
                prior_context,
                contexts,
                quotes,
                images,
            } => {
                let text = compose(prompt, prior_context, contexts, quotes);
                let mut block = json!({"type":"text"});
                block["text"] = Value::String(text);
                let mut blocks = vec![block];
                if let Err(error) = crate::images::append(
                    &mut blocks,
                    images,
                    self.caps.supports_images,
                    ProtocolKind::Acp,
                ) {
                    return r.error(error);
                }
                self.prompt(r, blocks, false)
            }
            Cmd::CompactSession => {
                self.prompt(r, vec![json!({"type":"text","text":"/compact"})], true)
            }
            Cmd::SetConfigOption {
                option_id: id,
                value,
            } => {
                if !valid(self.options(), &id, &value) {
                    return r.ui.command_error(Some(id), AiError::UnknownOption);
                }
                let (method, params) = if self.native.iter().any(|o| o.id == id) {
                    (
                        "session/set_config_option",
                        json!({"sessionId":self.active_session_id,"configId":id,"value":value}),
                    )
                } else if id == "model" {
                    (
                        "session/set_model",
                        json!({"sessionId":self.active_session_id,"modelId":value}),
                    )
                } else {
                    (
                        "session/set_mode",
                        json!({"sessionId":self.active_session_id,"modeId":value}),
                    )
                };
                r.call(method, params, Pending::Set(self.session_key()?, id, value))
            }
            cmd => r.ui.rejected(cmd, AiError::UnsupportedCommand),
        }
    }
    fn response(&mut self, r: &mut Wire, req: Pending, result: Option<&Value>) -> Result<()> {
        if !self.current_request(&req) {
            return Ok(());
        }
        if matches!(req, Pending::Prompt) {
            let error = result.and_then(|v| v.get("error").filter(|e| !e.is_null()));
            return self.finish_prompt(r, result, error);
        }
        let Some(v) = result else {
            return match req {
                Pending::Init => Err(Fault::Local(AiError::InitializationFailed)),
                Pending::Open { previous, .. } => self.open_failed(r, previous),
                Pending::Set(_, id, _) => r.ui.command_error(Some(id), AiError::ConfigRejected),
                _ => r.ui.command_error(None, AiError::RequestFailed),
            };
        };
        match req {
            Pending::Init => {
                if v["protocolVersion"] != 1 {
                    return Err(INVALID);
                }
                if let Some(name) = v["agentInfo"]["name"].as_str() {
                    self.agent = name.into()
                }
                let a = &v["agentCapabilities"];
                let caps = &a["sessionCapabilities"];
                let supports = |s: &str| caps[s].is_object() || caps[s] == true;
                self.load = a["loadSession"] == true || supports("load");
                self.caps = SessionCapabilities {
                    supports_list_sessions: supports("list"),
                    supports_resume_session: self.load || supports("resume"),
                    supports_images: a["promptCapabilities"]["image"] == true,
                    supports_cancel: true,
                    supports_steer: false,
                };
                self.open(r, None)
            }
            Pending::Open {
                requested,
                previous,
            } => {
                // A successful load/resume may return an empty object. Only
                // that response can reuse the requested ID without echoing it.
                let sid = match v.get("sessionId") {
                    Some(id) => id.as_str().map(str::to_owned),
                    None if v.is_object() => requested,
                    None => None,
                };
                let Some(sid) = sid.filter(|s| !s.is_empty()) else {
                    return self.open_failed(r, previous);
                };
                let buffered = self
                    .opening
                    .take()
                    .ok_or(INVALID)?
                    .by_session
                    .remove(&sid)
                    .unwrap_or_default();
                self.active_session_id = Some(sid.clone());
                self.tools = ToolCalls::default();
                self.thinking = Thinking::default();
                self.native = parse_options(&v["configOptions"]);
                self.extensions = extensions(v);
                r.ui.emit(Event::Connected {
                    session_id: sid,
                    agent_name: self.agent.clone(),
                    capabilities: self.caps.clone(),
                })?;
                publish_title(r, v)?;
                publish_title(r, &v["sessionInfo"])?;
                self.configs(r)?;
                if v["availableCommands"].is_array()
                    || !buffered
                        .iter()
                        .any(|p| p["update"]["sessionUpdate"] == "available_commands_update")
                {
                    self.commands(r, &v["availableCommands"])?;
                }
                let mut history = History::default();
                for params in buffered {
                    self.update(r, &params["update"], Some(&mut history))?;
                    publish_usage(r, &params["_meta"]["turnUsage"])?;
                }
                history.emit(r.ui)
            }
            Pending::Set(_, id, value) => {
                if v["configOptions"].is_array() {
                    self.native = parse_options(&v["configOptions"])
                } else if let Some(o) = self
                    .native
                    .iter_mut()
                    .chain(&mut self.extensions)
                    .find(|o| o.id == id)
                {
                    o.current_value = value;
                }
                self.configs(r)
            }
            Pending::List(_) => r.ui.emit(Event::SessionsListed(sessions(
                &v["sessions"],
                "sessionId",
                "title",
            ))),
            Pending::Prompt => Err(INVALID),
        }
    }
    fn response_error(&mut self, r: &mut Wire, req: Pending, error: &Value) -> Result<()> {
        if !self.current_request(&req) {
            return Ok(());
        }
        if matches!(req, Pending::Prompt) {
            return self.finish_prompt(r, None, Some(error));
        }
        if let Some(status) = self.peer_status(error, false) {
            r.ui.emit(status)?;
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
        let sid = p["sessionId"].as_str().filter(|s| !s.is_empty());
        let matches = sid.is_some() && sid == self.active_session_id.as_deref();
        if let Some(id) = id {
            return match method {
                "session/request_permission" if matches => self.permission(r, id, p),
                "session/request_permission" => cancelled(r, id),
                "fs/read_text_file" | "fs/write_text_file" if !matches => r.reject_params(id),
                "fs/read_text_file" | "fs/write_text_file" if self.turn == Turn::Cancelling => {
                    r.reject_file(id)
                }
                "fs/read_text_file" | "fs/write_text_file" => {
                    self.file_request(r, id, p, method == "fs/write_text_file")
                }
                _ => r.reject(id),
            };
        }
        if method == "error" && matches && self.turn_active() {
            return self.prompt_error(r, p);
        }
        if method == "session/update"
            && let Some(sid) = sid
        {
            if let Some(buffer) = &mut self.opening {
                return buffer.push(sid, p);
            }
            if matches {
                self.update(r, &p["update"], None)?;
                publish_usage(r, &p["_meta"]["turnUsage"])?;
            }
        }
        Ok(())
    }
}
fn publish_usage(r: &mut Wire, v: &Value) -> Result<()> {
    let number = |keys: &[&str]| keys.iter().find_map(|k| v[*k].as_u64());
    if let Some(used) = number(&["used", "usedTokens", "totalTokens", "inputTokens"]) {
        r.ui.emit(usage(
            used,
            number(&["size", "maxTokens", "contextWindow", "contextWindowSize"])
                .unwrap_or_default(),
        ))?;
    }
    Ok(())
}
fn parse_options(v: &Value) -> Vec<ConfigOption> {
    items(v)
        .filter_map(|o| {
            let id = o["id"].as_str().filter(|id| !id.is_empty())?;
            let category = match o["category"].as_str().unwrap_or(id) {
                "model" => Cat::Model,
                "mode" => Cat::Mode,
                "thought_level" | "reasoning_effort" => Cat::ThoughtLevel,
                "fast_mode" => Cat::FastMode,
                other => Cat::Other(other.into()),
            };
            let mut choices = vec![];
            for row in items(&o["options"]) {
                if row["options"].is_array() {
                    let group = row["name"].as_str().or_else(|| row["group"].as_str());
                    choices.extend(
                        items(&row["options"])
                            .filter_map(|entry| parse_choice(entry, "value", group)),
                    );
                } else if let Some(c) = parse_choice(row, "value", None) {
                    choices.push(c);
                }
            }
            Some(ConfigOption {
                id: id.to_owned(),
                name: ConfigName::Peer(string(o, "name")),
                category,
                current_value: string(o, "currentValue"),
                choices,
            })
        })
        .collect()
}
fn parse_choice(v: &Value, key: &str, group: Option<&str>) -> Option<ConfigChoice> {
    let mut c = choice(v[key].as_str()?, &string(v, "name"));
    c.group = group.map(str::to_owned);
    c.description = v["description"].as_str().map(str::to_owned);
    Some(c)
}
fn extensions(v: &Value) -> Vec<ConfigOption> {
    [
        (
            "model",
            ConfigName::Model,
            Cat::Model,
            "models",
            "availableModels",
            "currentModelId",
            "modelId",
        ),
        (
            "mode",
            ConfigName::Mode,
            Cat::Mode,
            "modes",
            "availableModes",
            "currentModeId",
            "id",
        ),
    ]
    .into_iter()
    .filter_map(|(id, name, category, section, all, current, key)| {
        let choices: Vec<_> = items(&v[section][all])
            .filter_map(|m| parse_choice(m, key, None))
            .collect();
        (!choices.is_empty()).then(|| ConfigOption {
            id: id.into(),
            name,
            category,
            current_value: string(&v[section], current),
            choices,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_preview_ignores_missing_changes_and_redacts_credentials() {
        let content = json!([
            {"type":"diff","path":"missing.typ"},
            {"type":"diff","oldText":"no path"},
            {"type":"text","text":"not a diff"},
            {"type":"diff","path":"doc.typ","oldText":null,"newText":"API_KEY=hidden"},
            {"type":"diff","path":"deleted.typ","oldText":"old"}
        ]);
        assert_eq!(
            diff_preview(&content).as_deref(),
            Some("doc.typ\n+++\n[REDACTED]\ndeleted.typ\n---\nold")
        );
        assert_eq!(
            diff_preview(&json!([{"type":"diff","path":"only.typ"}])),
            None
        );
    }

    #[test]
    fn history_tool_keeps_diff_when_later_content_has_no_diff() {
        let mut call = tools::Call::default();
        apply_tool(
            &mut call,
            &json!({
                "title": "Edit source", "kind": "edit", "status": "in_progress",
                "rawInput": {"path": "doc.typ", "cwd": "project"},
                "locations": [{"path": "doc.typ", "line": 3}],
                "content": [{"type": "diff", "path": "doc.typ", "newText": "new"}]
            }),
        );
        apply_tool(
            &mut call,
            &json!({
                "status": "completed",
                "content": [{"type": "terminal", "output": "Saved", "exitCode": 0}]
            }),
        );

        assert_eq!(call.diff.as_deref(), Some("doc.typ\n+++\nnew"));
        assert_eq!(call.snapshot(None, true).output.as_deref(), Some("Saved"));
        assert_eq!(call.status.as_deref(), Some("completed"));
        assert_eq!(call.exit_code, Some(0));
        assert_eq!(call.kind, ToolKind::Edit);
        assert_eq!(call.name, "Edit source");
        assert_eq!(call.detail, "doc.typ");
        assert_eq!(call.cwd.as_deref(), Some("project"));
        assert_eq!(call.locations[0].line, Some(3));
    }

    #[test]
    fn native_config_options_shadow_extensions_by_id_or_category() {
        let mut acp = Acp::new(String::new(), ApprovalMode::Ask, Vec::new());
        acp.extensions = extensions(&json!({
            "models": {"availableModels": [{"modelId": "extension-model"}]},
            "modes": {"availableModes": [{"id": "extension-mode"}]}
        }));
        acp.native = parse_options(&json!([
            {"id": "provider-model", "category": "model", "options": [{"value": "native-model"}]}
        ]));
        let ids = acp.options().map(|opt| opt.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, ["provider-model", "mode"]);

        acp.native.extend(parse_options(&json!([
            {"id": "mode", "category": "other", "options": [{"value": "native-mode"}]}
        ])));
        let choices = acp
            .options()
            .flat_map(|opt| {
                opt.choices
                    .iter()
                    .map(|choice| (opt.id.as_str(), choice.value.as_str()))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            choices,
            [("provider-model", "native-model"), ("mode", "native-mode")]
        );
    }

    #[test]
    fn early_updates_count_json_escapes_and_utf8_bytes() {
        let params = json!(["\"\\\n\0", "é界🦀"]);
        let mut early = EarlyUpdates::default();

        assert!(early.push("first", &params).is_ok());
        assert_eq!(early.bytes, r#"["\"\\\n\u0000","é界🦀"]"#.len());
        assert_eq!(early.by_session["first"], [params]);
    }

    #[test]
    fn early_updates_enforce_cumulative_limit_across_sessions() {
        let mut early = EarlyUpdates::default();
        let first = Value::String("a".repeat(EARLY_UPDATE_LIMIT - 4));
        assert!(early.push("first", &first).is_ok());
        assert_eq!(early.bytes, EARLY_UPDATE_LIMIT - 2);

        assert!(matches!(
            early.push("second", &json!("a")),
            Err(Fault::Local(AiError::TooManyEarlyUpdates))
        ));
        assert_eq!(early.bytes, EARLY_UPDATE_LIMIT - 2);
        assert!(!early.by_session.contains_key("second"));

        assert!(early.push("second", &json!("")).is_ok());
        assert_eq!(early.bytes, EARLY_UPDATE_LIMIT);
        assert!(matches!(
            early.push("second", &Value::Null),
            Err(Fault::Local(AiError::TooManyEarlyUpdates))
        ));
        assert_eq!(early.bytes, EARLY_UPDATE_LIMIT);
        assert_eq!(early.by_session["second"], [json!("")]);
    }

    #[test]
    fn acp_turn_stays_active_until_idle() {
        let mut acp = Acp::new(String::new(), ApprovalMode::Ask, Vec::new());
        assert!(!acp.turn_active());
        for turn in [Turn::Awaiting, Turn::Streaming, Turn::Cancelling] {
            acp.turn = turn;
            assert!(acp.turn_active());
        }
        acp.turn = Turn::Idle;
        assert!(!acp.turn_active());
    }
}
