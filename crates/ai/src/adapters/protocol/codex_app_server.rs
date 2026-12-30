//! Codex v2 app-server stdio. Model and skill choices come from this process.
use super::{
    Cmd, Event, Fault, INVALID, Result, Thinking, compose,
    jsonrpc::*,
    tools::{self, ToolCalls},
};
use crate::{
    ApprovalKind, ApprovalOption, ApprovalRequest, CommandKind, ConfigCategory as Cat,
    ConfigOption, QuestionOption, QuestionRequest, SessionCapabilities, SlashCommand,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

type Wire<'a> = Rpc<'a, Pending>;
pub(super) enum Pending {
    Init,
    Models,
    Skills,
    Open(String),
    List,
    Start,
    Policy,
    Interrupt,
}
struct Questions {
    handles: HashMap<String, String>,
    answers: Value,
}
#[derive(Default)]
pub(super) struct Codex {
    sid: String,
    turn: Option<String>,
    starting: bool,
    cancelling: bool,
    models: Vec<Value>,
    options: Vec<ConfigOption>,
    model: String,
    effort: String,
    tier: String,
    mode: String,
    allowed_modes: Vec<crate::ConfigChoice>,
    skills: HashMap<String, String>,
    commands: Option<Vec<SlashCommand>>,
    approvals: HashMap<String, (RpcId, Option<Value>)>,
    questions: HashMap<RpcId, Questions>,
    tools: ToolCalls,
    thinking: Thinking,
}

impl Codex {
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
            return Err(Fault::Local("无法建立 Codex 会话。"));
        }
        self.sid = previous;
        r.ui.emit(Event::SessionSwitchFailed("Codex 无法切换会话。".into()))
    }
    fn skills(&self, r: &mut Wire, reload: bool) -> Result<()> {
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
        self.models
            .iter()
            .find(|v| v["model"] == self.model || v["id"] == self.model)
    }
    fn configs(&mut self, r: &mut Wire) -> Result<()> {
        if self.sid.is_empty() {
            return Ok(());
        }
        if self.model.is_empty()
            && let Some(model) = self.models.iter().find(|v| v["isDefault"] == true)
        {
            self.model = model_key(model).into();
        }
        let mut options = vec![];
        if !self.models.is_empty() {
            options.push(ConfigOption {
                id: "model".into(),
                name: "模型".into(),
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
                    name: "思考等级".into(),
                    category: Cat::ThoughtLevel,
                    current_value: self.effort.clone(),
                    choices,
                });
            }
            if let Some(fast) = fast {
                options.push(ConfigOption {
                    id: "fast_mode".into(),
                    name: "快速模式".into(),
                    category: Cat::FastMode,
                    current_value: if self.tier == fast {
                        fast.clone()
                    } else {
                        "default".into()
                    },
                    choices: vec![choice("default", "标准"), choice(&fast, "快速")],
                });
            }
        }
        if !self.allowed_modes.is_empty() {
            options.push(ConfigOption {
                id: "mode".into(),
                name: "执行模式".into(),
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
    fn start(
        &mut self,
        r: &mut Wire,
        prompt: String,
        prior_context: Option<String>,
        contexts: Vec<crate::ChatContextItem>,
        quotes: Vec<crate::QuoteAnchor>,
    ) -> Result<()> {
        self.starting = true;
        let mut input = self.skill_inputs(&prompt);
        let text = compose(prompt, prior_context, contexts, quotes);
        input.push(json!({"type":"text","text":text}));
        let mut params = json!({"threadId":self.sid,"input":input});
        // Inherit managed policy unless the server listed this exact mode.
        if valid(&self.options, "mode", &self.mode)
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
        r.call("turn/start", params, Pending::Start)
    }
    fn started(&mut self, r: &mut Wire, turn: &Value) -> Result<()> {
        let id = required(turn, "id")?;
        if self.turn.is_some() {
            return Ok(());
        }
        self.starting = false;
        self.turn = Some(id.clone());
        r.ui.emit(Event::TurnStarted { turn_id: Some(id) })?;
        if self.cancelling {
            self.interrupt(r)?;
        }
        Ok(())
    }
    fn interrupt(&self, r: &mut Wire) -> Result<()> {
        if let Some(id) = &self.turn {
            r.call(
                "turn/interrupt",
                json!({"threadId":self.sid,"turnId":id}),
                Pending::Interrupt,
            )?;
        }
        Ok(())
    }
    fn reset_turn(&mut self) {
        self.turn = None;
        self.starting = false;
        self.cancelling = false;
        self.approvals.clear();
        self.questions.clear();
        self.tools = ToolCalls::default();
        self.thinking = Thinking::default();
    }
    fn approval(&mut self, r: &mut Wire, id: &RpcId, p: &Value, kind: ApprovalKind) -> Result<()> {
        let request_id = r.handle();
        if self.approvals.values().any(|(pending, _)| pending == id) || self.approvals.len() >= 64 {
            return r.reject(id);
        }
        let permissions = (kind == ApprovalKind::Permission).then(|| p["permissions"].clone());
        let title = match kind {
            ApprovalKind::Command => "执行命令",
            ApprovalKind::FileChange => "修改文件",
            ApprovalKind::Permission => "授予本轮权限",
        };
        let mut details = Vec::new();
        for k in ["command", "cwd", "grantRoot", "reason"] {
            if let Some(text) = p[k].as_str() {
                details.push(text.to_owned())
            }
        }
        if let Some(grants) = &permissions {
            details.push(grants.to_string());
        }
        self.approvals
            .insert(request_id.clone(), (id.clone(), permissions));
        let options = [("accept", "允许", true), ("decline", "拒绝", false)]
            .into_iter()
            .map(|(id, label, allow)| ApprovalOption {
                id: id.into(),
                label: label.into(),
                allow,
            })
            .collect();
        r.ui.emit(Event::ApprovalRequested(ApprovalRequest {
            request_id,
            kind,
            title: title.into(),
            detail: details.join("\n"),
            options,
        }))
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
        multi_select: false,
    }))
}

impl Client for Codex {
    type Pending = Pending;
    const ACP: bool = false;
    fn init(&mut self, r: &mut Wire) -> Result<()> {
        r.call("initialize",json!({"clientInfo":{"name":"typeditor","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}),Pending::Init)
    }
    fn command(&mut self, r: &mut Wire, cmd: Cmd) -> Result<()> {
        match cmd {
            Cmd::Shutdown => Err(Fault::Stop),
            Cmd::CancelTurn => {
                if !self.cancelling && (self.starting || self.turn.is_some()) {
                    self.cancelling = true;
                    self.questions.clear();
                    self.approvals.clear();
                    self.interrupt(r)?;
                }
                Ok(())
            }
            Cmd::RespondApproval {
                request_id,
                option_id,
            } => {
                let Some((id, permissions)) = self.approvals.remove(&request_id) else {
                    return r.ui.command_error(None, "审批请求已失效。");
                };
                let accept = option_id == "accept";
                let result = if let Some(grants) = permissions {
                    json!({"permissions":if accept{grants}else{json!({})},"scope":"turn"})
                } else {
                    json!({"decision":if accept{"accept"}else{"decline"}})
                };
                r.reply(&id, result)
            }
            Cmd::RespondQuestion {
                request_id,
                answers,
            } => {
                let Some((id, group, key)) = self.questions.iter_mut().find_map(|(id, group)| {
                    let key = group.handles.remove(&request_id)?;
                    Some((id, group, key))
                }) else {
                    return r.ui.command_error(None, "提问已失效。");
                };
                group.answers[key] = json!({"answers":answers});
                if group.handles.is_empty() {
                    let id = id.clone();
                    let group = self.questions.remove(&id).ok_or(INVALID)?;
                    r.reply(&id, json!({"answers":group.answers}))?;
                }
                Ok(())
            }
            Cmd::NewSession | Cmd::ResumeSession { .. }
                if self.sid.is_empty() || self.turn.is_some() || self.starting =>
            {
                r.ui.emit(Event::SessionSwitchFailed(
                    "请等待助手空闲后再切换会话。".into(),
                ))
            }
            cmd if self.sid.is_empty() => r.ui.rejected(cmd, "助手会话尚未就绪。"),
            Cmd::ListSessions => r.call("thread/list", json!({"cwd":r.cwd}), Pending::List),
            cmd if self.turn.is_some() || self.starting => r.ui.rejected(cmd, "请等待本轮结束。"),
            Cmd::NewSession => self.open(r, None),
            Cmd::ResumeSession { session_id } => self.open(r, Some(session_id)),
            Cmd::SetConfigOption { option_id, value } => {
                if !valid(&self.options, &option_id, &value) {
                    return r.ui.command_error(Some(option_id), "助手未提供此选项。");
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
            } => self.start(r, prompt, prior_context, contexts, quotes),
        }
    }
    fn response(&mut self, r: &mut Wire, req: Pending, result: Option<&Value>) -> Result<()> {
        let Some(v) = result else {
            match req {
                Pending::Init => return Err(Fault::Local("无法建立 Codex 会话。")),
                Pending::Open(previous) => return self.open_failed(r, previous),
                Pending::Start => {
                    self.reset_turn();
                    return r.error("Codex 未能启动本轮请求。");
                }
                Pending::Interrupt => self.cancelling = false,
                _ => {}
            }
            return r.ui.command_error(None, "Codex 协议请求失败。");
        };
        match req {
            Pending::Init => {
                r.notify("initialized", Value::Null)?;
                r.call("model/list", json!({}), Pending::Models)?;
                self.skills(r, false)?;
                self.open(r, None)?;
                r.call("configRequirements/read", Value::Null, Pending::Policy)
            }
            Pending::Models => {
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
            Pending::Skills => self.commands(r, v),
            Pending::Policy => {
                self.allowed_modes = items(&v["requirements"]["allowedSandboxModes"])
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
            Pending::Open(previous) => {
                let Ok(sid) = required(&v["thread"], "id") else {
                    return self.open_failed(r, previous);
                };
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
                let supports_images = self
                    .selected()
                    .is_some_and(|m| items(&m["inputModalities"]).any(|i| i == "image"));
                r.ui.emit(Event::Connected {
                    session_id: self.sid.clone(),
                    agent_name: "Codex".into(),
                    capabilities: SessionCapabilities {
                        supports_list_sessions: true,
                        supports_resume_session: true,
                        supports_images,
                        supports_cancel: true,
                    },
                })?;
                self.configs(r)?;
                self.publish_commands(r)
            }
            Pending::Start if self.starting => self.started(r, &v["turn"]),
            Pending::List => {
                r.ui.emit(Event::SessionsListed(sessions(&v["data"], "id", "name")))
            }
            Pending::Start | Pending::Interrupt => Ok(()),
        }
    }
    fn incoming(
        &mut self,
        r: &mut Wire,
        method: &str,
        p: &Value,
        id: Option<&RpcId>,
    ) -> Result<()> {
        let foreign = p["threadId"].as_str().is_some_and(|s| s != self.sid)
            || self
                .turn
                .as_ref()
                .is_some_and(|id| p["turnId"].as_str().is_some_and(|s| s != id));
        let live = self.turn.is_some() || self.starting;
        if let Some(id) = id {
            if foreign || self.cancelling || self.sid.is_empty() || !live {
                return r.reject(id);
            }
            return match method {
                "item/commandExecution/requestApproval" => {
                    self.approval(r, id, p, ApprovalKind::Command)
                }
                "item/fileChange/requestApproval" => {
                    file_changes(r, p)?;
                    self.approval(r, id, p, ApprovalKind::FileChange)
                }
                "item/permissions/requestApproval" => {
                    self.approval(r, id, p, ApprovalKind::Permission)
                }
                "item/tool/requestUserInput" => self.ask(r, id, p),
                _ => r.reject(id),
            };
        }
        if foreign {
            return Ok(());
        }
        match method {
            "skills/changed" => self.skills(r, true),
            "turn/started" => self.started(r, &p["turn"]),
            "turn/completed" => {
                let t = &p["turn"];
                if self.turn.as_deref() != t["id"].as_str() && !self.starting {
                    return Ok(());
                }
                self.reset_turn();
                match t["status"].as_str() {
                    Some("completed") => r.ui.emit(Event::TurnCompleted {
                        session_id: Some(self.sid.clone()),
                    }),
                    Some("interrupted" | "cancelled") => r.ui.emit(Event::TurnCancelled),
                    _ => r.error("Codex 未能完成本轮请求。"),
                }
            }
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
                if live && !self.cancelling =>
            {
                if let Some(text) = p["delta"].as_str() {
                    if method == "item/agentMessage/delta" {
                        self.thinking.interrupted = true;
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
            "item/commandExecution/outputDelta" if live && !self.cancelling => {
                let (Some(id), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str()) else {
                    return Ok(());
                };
                self.tools.command_delta(r.ui, id, delta)
            }
            "item/fileChange/patchUpdated"
                if live && !self.cancelling && super::edits::unapplied(p) =>
            {
                self.tool_item(r.ui, "fileChange", p["itemId"].as_str(), p, false)?;
                file_changes(r, p)
            }
            "item/started" | "item/completed" if live && !self.cancelling => {
                let item = &p["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                if !matches!(
                    kind,
                    "commandExecution"
                        | "fileChange"
                        | "mcpToolCall"
                        | "webSearch"
                        | "dynamicToolCall"
                        | "collabAgentToolCall"
                        | "imageView"
                        | "imageGeneration"
                ) {
                    return Ok(());
                }
                self.tool_item(
                    r.ui,
                    kind,
                    item["id"].as_str(),
                    item,
                    method == "item/completed",
                )?;
                if method == "item/started" && kind == "fileChange" {
                    file_changes(r, item)?;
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
            "error" if p["willRetry"] != true && live => {
                self.reset_turn();
                r.error("Codex 报告请求错误。")
            }
            _ => Ok(()),
        }
    }
}

impl Codex {
    fn tool_item(
        &mut self,
        ui: &mut super::Ui,
        kind: &str,
        id: Option<&str>,
        item: &Value,
        done: bool,
    ) -> Result<()> {
        self.thinking.interrupted = true;
        self.tools.update(ui, id, done, |call| {
            if let Some(tool) = item["tool"].as_str() {
                call.name = tools::header(tool);
            } else if call.name.is_empty() {
                call.name = kind.into();
            }
            if done || item["status"].is_string() {
                call.status = item["status"].as_str().map(tools::header);
            }
            let (detail, input, output) = match kind {
                "commandExecution" => {
                    let command = item["command"].as_str();
                    let cwd = item["cwd"].as_str();
                    if let Some(code) = tools::exit_code(&item["exitCode"]) {
                        call.exit_code = Some(code);
                    }
                    (
                        command,
                        tools::lines(command.into_iter().chain(cwd)),
                        tools::snippet(&item["aggregatedOutput"]),
                    )
                }
                "mcpToolCall" => (
                    item["server"].as_str(),
                    tools::snippet(&item["arguments"]),
                    tools::snippet(&item["error"]).or_else(|| tools::snippet(&item["result"])),
                ),
                "dynamicToolCall" => (
                    item["namespace"].as_str(),
                    tools::snippet(&item["arguments"]),
                    tools::snippet(&item["contentItems"]),
                ),
                "webSearch" => (
                    item["query"].as_str(),
                    tools::snippet(&item["query"]),
                    tools::snippet(&item["results"]),
                ),
                "fileChange" => {
                    let changes = &item["changes"];
                    let paths = items(changes).filter_map(|c| c["path"].as_str());
                    (
                        changes[0]["path"].as_str(),
                        tools::lines(paths),
                        tools::snippet(changes),
                    )
                }
                "imageView" => (item["path"].as_str(), tools::snippet(&item["path"]), None),
                _ => (None, None, None),
            };
            if let Some(detail) = detail {
                call.detail = tools::header(detail);
            }
            if input.is_some() {
                call.input = input;
            }
            if output.is_some() {
                call.output = output;
            }
            true
        })
    }
}

fn file_changes(r: &mut Wire, payload: &Value) -> Result<()> {
    if !super::edits::unapplied(payload) {
        return Ok(());
    }
    if payload["changes"].is_array() {
        for change in items(&payload["changes"]) {
            super::edits::publish(r.ui, change)?;
        }
        Ok(())
    } else {
        super::edits::publish(r.ui, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
