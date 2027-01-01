//! Newline-delimited JSON-RPC. Client and server IDs have independent namespaces.
use super::{
    Cmd, Command, Dispatch, Event, Fault, INVALID, Output, PathBuf, Pipes, Result, Ui, with_process,
};
use crate::{
    AiError, ChoiceLabel, ConfigChoice, ConfigOption, ContextUsage, PlanStep, PlanStepStatus,
    SessionSummary,
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) const MAX_PENDING_REQUESTS: usize = 128;
pub(super) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub(super) trait Client {
    type Pending;
    const ACP: bool;
    fn turn_active(&self) -> bool;
    fn init(&mut self, r: &mut Rpc<Self::Pending>) -> Result<()>;
    fn command(&mut self, r: &mut Rpc<Self::Pending>, cmd: Cmd) -> Result<()>;
    fn response(
        &mut self,
        r: &mut Rpc<Self::Pending>,
        pending: Self::Pending,
        result: Option<&Value>,
    ) -> Result<()>;
    fn incoming(
        &mut self,
        r: &mut Rpc<Self::Pending>,
        method: &str,
        p: &Value,
        id: Option<&RpcId>,
    ) -> Result<()>;
}
pub(super) struct Rpc<'a, T> {
    pub ui: &'a mut Ui,
    pub cwd: &'a str,
    pipes: Pipes,
    next: u64,
    handle: u64,
    pending: HashMap<u64, T>,
    acp: bool,
}
impl<T> Rpc<'_, T> {
    fn write(&self, mut frame: Value) -> Result<()> {
        if self.acp {
            frame["jsonrpc"] = json!("2.0")
        }
        let mut bytes = serde_json::to_vec(&frame).map_err(|_| INVALID)?;
        drop(frame);
        bytes.push(b'\n');
        self.pipes.write(bytes)
    }
    pub fn call(&mut self, method: &str, params: Value, state: T) -> Result<()> {
        if self.pending_count() >= MAX_PENDING_REQUESTS {
            return Err(Fault::Local(AiError::TooManyRequests));
        }
        self.next += 1;
        let mut frame = json!({"method":method,"id":self.next});
        frame["params"] = params;
        self.write(frame)?;
        self.pending.insert(self.next, state);
        Ok(())
    }
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
    pub fn discard_pending(&mut self, obsolete: impl Fn(&T) -> bool) {
        self.pending.retain(|_, state| !obsolete(state));
    }
    pub fn notify(&self, method: &str, params: Value) -> Result<()> {
        let mut frame = json!({"method":method});
        if !params.is_null() {
            frame["params"] = params;
        }
        self.write(frame)
    }
    // Handles are unique even if the peer reuses an ID in a later turn.
    pub fn handle(&mut self) -> String {
        self.handle += 1;
        format!("request-{}", self.handle)
    }
    pub fn reply(&self, id: &RpcId, result: Value) -> Result<()> {
        self.write(json!({"id":id,"result":result}))
    }
    pub fn reject(&self, id: &RpcId) -> Result<()> {
        self.write(json!({"id":id,"error":{"code":-32601,"message":"Method not supported"}}))
    }
    pub fn error(&mut self, message: AiError) -> Result<()> {
        self.ui.emit(Event::Error(message))
    }
    fn route(&mut self, c: &mut impl Client<Pending = T>, v: &Value) -> Result<()> {
        if let Some(method) = v["method"].as_str() {
            return c.incoming(
                self,
                method,
                &v["params"],
                v.get("id")
                    .filter(|id| !id.is_null())
                    .map(RpcId::parse)
                    .transpose()?
                    .as_ref(),
            );
        }
        let id = v["id"].as_u64().ok_or(INVALID)?;
        if let Some(req) = self.pending.remove(&id) {
            let result = if v["error"].is_null() {
                v.get("result")
            } else {
                None
            };
            c.response(self, req, result)?;
        }
        Ok(())
    }
}

pub(super) fn run<C: Client>(
    cmd: &mut Command,
    ui: &mut Ui,
    root: PathBuf,
    mut client: C,
) -> Result<()> {
    let cwd = root
        .to_str()
        .ok_or(Fault::Local(AiError::InvalidProjectEncoding))?;
    with_process(cmd, ui.pid.clone(), |pipes| {
        let mut r = Rpc {
            ui,
            cwd,
            pipes,
            next: 0,
            handle: 0,
            pending: HashMap::new(),
            acp: C::ACP,
        };
        client.init(&mut r)?;
        let mut line = Vec::new();
        loop {
            let active = client.turn_active();
            let bytes = match r.ui.step(Some(&mut r.pipes), active)? {
                Dispatch::Command(cmd) => {
                    client.command(&mut r, cmd)?;
                    continue;
                }
                Dispatch::Output(Output::Eof) => {
                    r.pipes.eof()?;
                    continue;
                }
                Dispatch::Output(Output::ReadFailed | Output::WriteFailed) => {
                    return Err(Fault::Local(AiError::Communication));
                }
                Dispatch::Output(Output::Bytes(bytes)) => bytes,
                Dispatch::Timer => continue,
            };
            for part in bytes.split_inclusive(|&x| x == b'\n') {
                if line.len() + part.len() > MAX_FRAME_BYTES {
                    return Err(Fault::Local(AiError::FrameTooLarge));
                }
                line.extend_from_slice(part);
                if part.ends_with(b"\n") {
                    if !line.iter().all(u8::is_ascii_whitespace) {
                        let frame = serde_json::from_slice(&line).map_err(|_| INVALID)?;
                        r.route(&mut client, &frame)?;
                        while let Some(cmd) =
                            r.ui.deliver(Some(&mut r.pipes), client.turn_active())?
                        {
                            client.command(&mut r, cmd)?;
                        }
                    }
                    line.clear();
                }
            }
        }
    })
}

pub(super) fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
pub(super) fn plan(entries: &Value, key: &str) -> Option<Vec<PlanStep>> {
    plan_steps(entries, key)?.collect()
}

pub(super) fn bounded_plan(entries: &Value, key: &str, budget: usize) -> Option<Vec<PlanStep>> {
    let entries = plan_steps(entries, key)?;
    let storage = entries.len().checked_mul(size_of::<PlanStep>())?;
    let mut remaining = budget.checked_sub(storage)?;
    let mut steps = Vec::with_capacity(entries.len());
    for step in entries {
        let step = step?;
        remaining = remaining.checked_sub(step.content.capacity())?;
        steps.push(step);
    }
    Some(steps)
}

fn plan_steps<'a>(
    entries: &'a Value,
    key: &'a str,
) -> Option<impl ExactSizeIterator<Item = Option<PlanStep>> + 'a> {
    let in_progress = match key {
        "content" => "in_progress",
        "step" => "inProgress",
        _ => return None,
    };
    Some(entries.as_array()?.iter().map(move |entry| {
        let content = entry.get(key)?;
        if content.as_str()?.trim().is_empty() {
            return None;
        }
        let status = match entry["status"].as_str()? {
            "pending" => PlanStepStatus::Pending,
            "completed" => PlanStepStatus::Completed,
            status if status == in_progress => PlanStepStatus::InProgress,
            _ => return None,
        };
        Some(PlanStep {
            content: super::tools::snippet(content)?,
            status,
        })
    }))
}
pub(super) fn string(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}
pub(super) fn required(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(INVALID)
}
#[derive(Clone, Debug, Hash, PartialEq, Eq, serde::Serialize)]
#[serde(untagged)]
pub(super) enum RpcId {
    Num(i64),
    Str(String),
}
impl RpcId {
    fn parse(id: &Value) -> Result<Self> {
        match id {
            Value::String(s) => Ok(Self::Str(s.clone())),
            Value::Number(n) => n.as_i64().map(Self::Num).ok_or(INVALID),
            _ => Err(INVALID),
        }
    }
}
pub(super) fn choice(value: &str, label: &str) -> ConfigChoice {
    ConfigChoice {
        value: value.into(),
        label: ChoiceLabel::Peer(if label.is_empty() { value } else { label }.into()),
        group: None,
        description: None,
    }
}
pub(super) fn valid<'a>(
    options: impl IntoIterator<Item = &'a ConfigOption>,
    id: &str,
    value: &str,
) -> bool {
    options
        .into_iter()
        .any(|o| o.id == id && o.choices.iter().any(|c| c.value == value))
}
pub(super) fn usage(used: u64, max: u64) -> Event {
    Event::UsageUpdated(ContextUsage {
        used_tokens: used,
        max_tokens: max,
        percent: if max == 0 {
            None
        } else {
            Some(100.0 * used as f32 / max as f32)
        },
    })
}
pub(super) fn sessions(v: &Value, id: &str, name: &str) -> Vec<SessionSummary> {
    items(v)
        .filter_map(|s| {
            let session_id = s[id].as_str()?.to_owned();
            let title = s[name]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| s["preview"].as_str())
                .unwrap_or(&session_id)
                .to_owned();
            let updated_at = match &s["updatedAt"] {
                Value::String(t) => Some(t.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            Some(SessionSummary {
                session_id,
                title,
                updated_at,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_parse_atomically_and_only_an_explicit_empty_array_clears() {
        for (key, active, wrong_case) in [
            ("content", "in_progress", "inProgress"),
            ("step", "inProgress", "in_progress"),
        ] {
            let entries = json!([
                {(key): "Prepare", "status": "pending"},
                {(key): "Run", "status": active},
                {(key): "Verify", "status": "completed"}
            ]);
            assert_eq!(
                plan(&entries, key),
                Some(vec![
                    PlanStep {
                        content: "Prepare".into(),
                        status: PlanStepStatus::Pending
                    },
                    PlanStep {
                        content: "Run".into(),
                        status: PlanStepStatus::InProgress
                    },
                    PlanStep {
                        content: "Verify".into(),
                        status: PlanStepStatus::Completed
                    },
                ])
            );
            assert_eq!(plan(&json!([]), key), Some(Vec::new()));
            for invalid in [
                Value::Null,
                json!({}),
                json!([{"status": "pending"}]),
                json!([{(key): 7, "status": "pending"}]),
                json!([{(key): " ", "status": "pending"}]),
                json!([{(key): "Run"}]),
                json!([{(key): "Run", "status": false}]),
                json!([{(key): "Run", "status": wrong_case}]),
                json!([{(key): "Prepare", "status": "pending"}, {(key): "Run", "status": "unknown"}]),
            ] {
                assert_eq!(plan(&invalid, key), None, "{invalid}");
            }
        }
    }

    #[test]
    fn plans_bound_and_redact_display_content() {
        let text = "𐀀".repeat(16 * 1024);
        let entries = json!([
            {"step": text, "status": "pending"},
            {"step": "https://user:password@example.org", "status": "pending"}
        ]);
        let steps = plan(&entries, "step").expect("parse plan");
        assert!(steps[0].content.len() <= 16 * 1024);
        assert!(text.starts_with(&steps[0].content));
        assert!(!steps[1].content.contains("password"));
    }

    #[test]
    fn history_plan_budget_rejects_oversized_and_malformed_plans_atomically() {
        use super::super::{history::TURN_BYTES, plan_heap_bytes, tools::LIMIT};

        let count = TURN_BYTES.div_ceil(LIMIT + size_of::<PlanStep>());
        let content_bytes = TURN_BYTES - count * size_of::<PlanStep>();
        let mut entries = Value::Array(
            (0..count)
                .map(|index| {
                    let len = content_bytes / count + usize::from(index < content_bytes % count);
                    json!({"step": "x".repeat(len), "status": "pending"})
                })
                .collect(),
        );
        let steps = bounded_plan(&entries, "step", TURN_BYTES).expect("exact-fit plan");
        assert_eq!(plan_heap_bytes(&steps), TURN_BYTES);
        let mut one_byte_larger = entries[0]["step"].as_str().expect("plan text").to_owned();
        one_byte_larger.push('x');
        entries[0]["step"] = json!(one_byte_larger);
        assert!(bounded_plan(&entries, "step", TURN_BYTES).is_none());

        let mut entries = json!([
            {"step": "valid", "status": "completed"},
            {"step": "malformed", "status": "unknown"}
        ]);
        assert!(bounded_plan(&entries, "step", TURN_BYTES).is_none());
        entries[1]["status"] = json!("pending");
        assert!(bounded_plan(&entries, "step", 2 * size_of::<PlanStep>() - 1).is_none());
    }
}
