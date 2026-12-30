//! Standard ACP over JSON-RPC. Keep the source of each config choice so
//! extended model/mode selectors round-trip through their original methods.
use super::{
    Cmd, Event, Fault, INVALID, Result, Thinking, compose,
    jsonrpc::*,
    tools::{self, ToolCalls},
};
use crate::{
    ApprovalKind, ApprovalOption, ApprovalRequest, CommandKind, ConfigCategory as Cat,
    ConfigChoice, ConfigOption, SessionCapabilities, SlashCommand,
};
use serde_json::{Value, json};
use std::collections::HashMap;

type Wire<'a> = Rpc<'a, Pending>;
pub(super) struct SessionKey {
    generation: u64,
    id: String,
}

#[derive(Default)]
struct EarlyUpdates {
    by_session: HashMap<String, Vec<Value>>,
    bytes: usize,
}
impl EarlyUpdates {
    fn push(&mut self, sid: &str, params: &Value) -> Result<()> {
        // Bound notifications accumulated before the peer identifies the session.
        self.bytes += params.to_string().len();
        if self.bytes > 16 * 1024 * 1024 {
            return Err(Fault::Local("助手在会话建立前发送了过多消息。"));
        }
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
    thinking: Thinking,
}
impl Acp {
    pub(super) fn new(agent: String) -> Self {
        Self {
            agent,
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
            thinking: Thinking::default(),
        }
    }
    fn open(&mut self, r: &mut Wire, id: Option<String>) -> Result<()> {
        let mut params = json!({"cwd":r.cwd,"mcpServers":[]});
        let method = if let Some(ref sid) = id {
            if !self.caps.supports_resume_session {
                return r
                    .ui
                    .emit(Event::SessionSwitchFailed("助手不支持恢复会话。".into()));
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
            return Err(Fault::Local("助手会话初始化失败。"));
        }
        r.ui.emit(Event::SessionSwitchFailed("助手无法切换会话。".into()))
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
    fn options(&self) -> Vec<ConfigOption> {
        let mut all = self.native.clone();
        for opt in &self.extensions {
            if !all
                .iter()
                .any(|o| o.category == opt.category || o.id == opt.id)
            {
                all.push(opt.clone())
            }
        }
        all
    }
    fn configs(&self, r: &mut Wire) -> Result<()> {
        r.ui.emit(Event::ConfigOptionsUpdated(self.options()))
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
        let request_id = r.handle();
        if self.approvals.len() >= 64
            || self.approvals.values().any(|(pending, _)| pending == id)
            || matches!(self.turn, Turn::Idle | Turn::Cancelling)
        {
            return cancelled(r, id);
        }
        self.accepted(r)?;
        let options: Vec<_> = items(&p["options"])
            .filter_map(|o| {
                Some(ApprovalOption {
                    id: o["optionId"].as_str()?.to_owned(),
                    label: string(o, "name"),
                    allow: matches!(o["kind"].as_str(), Some("allow_once" | "allow_always")),
                })
            })
            .collect();
        if options.is_empty() {
            return cancelled(r, id);
        }
        self.approvals.insert(
            request_id.clone(),
            (id.clone(), options.iter().map(|o| o.id.clone()).collect()),
        );
        let call = &p["toolCall"];
        r.ui.emit(Event::ApprovalRequested(ApprovalRequest {
            request_id,
            kind: ApprovalKind::Permission,
            title: string(call, "title"),
            detail: string(call, "kind"),
            options,
        }))
    }
    fn update(&mut self, r: &mut Wire, u: &Value) -> Result<()> {
        match u["sessionUpdate"].as_str() {
            Some("available_commands_update") => self.commands(r, &u["availableCommands"])?,
            Some("config_option_update") => {
                self.native = parse_options(&u["configOptions"]);
                self.configs(r)?;
            }
            Some("current_mode_update") => {
                for opt in self
                    .native
                    .iter_mut()
                    .chain(&mut self.extensions)
                    .filter(|o| o.category == Cat::Mode)
                {
                    opt.current_value = required(u, "currentModeId")?;
                }
                self.configs(r)?;
            }
            Some("agent_message_chunk" | "agent_thought_chunk")
                if self.turn != Turn::Cancelling =>
            {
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
                        self.thinking.interrupted = true;
                        r.ui.delta(text, false)?;
                    }
                }
            }
            Some("tool_call" | "tool_call_update") if self.turn != Turn::Cancelling => {
                self.accepted(r)?;
                self.thinking.interrupted = true;
                tool_update(&mut self.tools, r.ui, u)?;
                if self.turn == Turn::Streaming && super::edits::unapplied(u) {
                    for diff in items(&u["content"]).filter(|c| c["type"] == "diff") {
                        super::edits::publish(r.ui, diff)?;
                    }
                }
            }
            Some("usage_update") => publish_usage(r, u)?,
            _ => {}
        }
        publish_usage(r, &u["_meta"]["turnUsage"])
    }
}

fn tool_update(tools: &mut ToolCalls, ui: &mut super::Ui, u: &Value) -> Result<()> {
    let status = u["status"].as_str();
    let done = matches!(status, Some("completed" | "failed" | "cancelled"));
    tools.update(ui, u["toolCallId"].as_str(), done, |call| {
        if let Some(name) = u["title"].as_str().or_else(|| u["name"].as_str()) {
            call.name = tools::header(name);
        }
        if let Some(status) = status {
            call.status = Some(tools::header(status));
        }
        let input = &u["rawInput"];
        let output = &u["rawOutput"];
        if !input.is_null() {
            call.input = tools::snippet(input);
        }
        if !output.is_null() {
            call.output = tools::snippet(output);
        }
        if u["locations"].is_array() {
            call.locations = tools::snippet(&u["locations"]);
        }
        if u["content"].is_array() {
            call.content =
                tools::lines(items(&u["content"]).filter_map(
                    |block| match block["type"].as_str()? {
                        "content" => block["content"]["text"].as_str(),
                        "text" => block["text"].as_str(),
                        "terminal" => block["output"].as_str().or_else(|| block["text"].as_str()),
                        "diff" => block["path"].as_str(),
                        _ => None,
                    },
                ));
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
        if let Some(code) = tools::exit_code(&output["exitCode"])
            .or_else(|| tools::exit_code(&output["exit_code"]))
            .or_else(|| tools::exit_code(&output["exitStatus"]["exitCode"]))
            .or_else(|| {
                items(&u["content"])
                    .filter(|b| b["type"] == "terminal")
                    .find_map(|b| {
                        tools::exit_code(&b["exitStatus"]["exitCode"])
                            .or_else(|| tools::exit_code(&b["exitCode"]))
                    })
            })
        {
            call.exit_code = Some(code);
        }
        true
    })
}

fn cancelled(r: &Wire, id: &RpcId) -> Result<()> {
    r.reply(id, json!({"outcome":{"outcome":"cancelled"}}))
}
impl Client for Acp {
    type Pending = Pending;
    const ACP: bool = true;
    fn init(&mut self, r: &mut Wire) -> Result<()> {
        r.call("initialize",json!({"protocolVersion":1,"clientInfo":{"name":"typeditor","version":env!("CARGO_PKG_VERSION")},"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}),Pending::Init)
    }
    fn command(&mut self, r: &mut Wire, cmd: Cmd) -> Result<()> {
        match cmd {
            Cmd::Shutdown => Err(Fault::Stop),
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
                    return r.ui.command_error(None, "审批请求已失效。");
                };
                if !ids.contains(&option_id) {
                    return cancelled(r, &id);
                }
                r.reply(
                    &id,
                    json!({"outcome":{"outcome":"selected","optionId":option_id}}),
                )
            }
            Cmd::NewSession | Cmd::ResumeSession { .. }
                if self.active_session_id.is_none() || self.turn != Turn::Idle =>
            {
                r.ui.emit(Event::SessionSwitchFailed(
                    "请等待助手空闲后再切换会话。".into(),
                ))
            }
            cmd if self.active_session_id.is_none() => r.ui.rejected(cmd, "助手会话尚未就绪。"),
            Cmd::ListSessions if self.caps.supports_list_sessions => r.call(
                "session/list",
                json!({"cwd":r.cwd}),
                Pending::List(self.session_key()?),
            ),
            cmd if self.turn != Turn::Idle => r.ui.rejected(cmd, "请等待本轮结束。"),
            Cmd::NewSession => self.open(r, None),
            Cmd::ResumeSession { session_id } => self.open(r, Some(session_id)),
            Cmd::SendPrompt {
                prompt,
                prior_context,
                contexts,
                quotes,
            } => {
                let text = compose(prompt, prior_context, contexts, quotes);
                r.call(
                    "session/prompt",
                    json!({"sessionId":self.active_session_id,"prompt":[{"type":"text","text":text}]}),
                    Pending::Prompt,
                )?;
                self.turn = Turn::Awaiting;
                self.tools = ToolCalls::default();
                self.thinking = Thinking::default();
                Ok(())
            }
            Cmd::SetConfigOption {
                option_id: id,
                value,
            } => {
                if !valid(&self.options(), &id, &value) {
                    return r.ui.command_error(Some(id), "助手未提供此配置选项。");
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
            cmd => r.ui.rejected(cmd, "此助手不支持该操作。"),
        }
    }
    fn response(&mut self, r: &mut Wire, req: Pending, result: Option<&Value>) -> Result<()> {
        if let Pending::Set(key, ..) | Pending::List(key) = &req
            && (key.generation != self.open_generation
                || self.active_session_id.as_ref() != Some(&key.id))
        {
            return Ok(());
        }
        if matches!(req, Pending::Prompt) {
            self.approvals.clear();
            self.tools = ToolCalls::default();
            self.thinking = Thinking::default();
            let cancelled = self.turn == Turn::Cancelling
                || result.is_some_and(|v| v["stopReason"] == "cancelled");
            if result.is_some() && !cancelled {
                self.accepted(r)?;
            }
            self.turn = Turn::Idle;
            if let Some(v) = result {
                publish_usage(r, &v["_meta"]["turnUsage"])?;
            }
            return if cancelled {
                r.ui.emit(Event::TurnCancelled)
            } else if result.is_none() {
                r.error("助手未能完成本轮请求。")
            } else {
                r.ui.emit(Event::TurnCompleted {
                    session_id: self.active_session_id.clone(),
                })
            };
        }
        let Some(v) = result else {
            return match req {
                Pending::Init => Err(Fault::Local("助手会话初始化失败。")),
                Pending::Open { previous, .. } => self.open_failed(r, previous),
                Pending::Set(_, id, _) => r.ui.command_error(Some(id), "助手拒绝了配置更改。"),
                _ => r.ui.command_error(None, "助手拒绝了协议请求。"),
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
                let mut early = self.opening.take().ok_or(INVALID)?;
                let buffered = early.by_session.remove(&sid).unwrap_or_default();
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
                self.configs(r)?;
                if v["availableCommands"].is_array()
                    || !buffered
                        .iter()
                        .any(|p| p["update"]["sessionUpdate"] == "available_commands_update")
                {
                    self.commands(r, &v["availableCommands"])?;
                }
                for params in buffered {
                    self.update(r, &params["update"])?;
                    publish_usage(r, &params["_meta"]["turnUsage"])?;
                }
                Ok(())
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
            return if method == "session/request_permission" && matches {
                self.permission(r, id, p)
            } else {
                r.reject(id)
            };
        }
        if method == "session/update"
            && let Some(sid) = sid
        {
            if let Some(buffer) = &mut self.opening {
                return buffer.push(sid, p);
            }
            if matches {
                self.update(r, &p["update"])?;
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
            let id = required(o, "id").ok()?;
            let category = match o["category"].as_str().unwrap_or(&id) {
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
                id,
                name: string(o, "name"),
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
            "模型",
            Cat::Model,
            "models",
            "availableModels",
            "currentModelId",
            "modelId",
        ),
        (
            "mode",
            "执行模式",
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
            name: name.into(),
            category,
            current_value: string(&v[section], current),
            choices,
        })
    })
    .collect()
}
