//! Newline-delimited JSON-RPC. Client and server IDs have independent namespaces.
use super::{
    Cmd, Command, Dispatch, Event, Fault, INVALID, Output, PathBuf, Pipes, Result, Ui, with_process,
};
use crate::{AiError, ChoiceLabel, ConfigChoice, ConfigOption, ContextUsage, SessionSummary};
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
        bytes.push(b'\n');
        self.pipes.write(bytes)
    }
    pub fn call(&mut self, method: &str, params: Value, state: T) -> Result<()> {
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return Err(Fault::Local(AiError::TooManyRequests));
        }
        self.next += 1;
        self.write(json!({"method":method,"id":self.next,"params":params}))?;
        self.pending.insert(self.next, state);
        Ok(())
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
