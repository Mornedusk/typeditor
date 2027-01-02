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
pub(super) const MAX_FILE_TEXT_BYTES: usize = 16 * 1024 * 1024;
const FILE_WRITE_METHOD: &str = "fs/write_text_file";
// A one-byte control character may arrive as six bytes of JSON escape.
// Admit one extra decoded byte for the handler's size error and reserve the
// ordinary frame budget for the JSON envelope, including the path and IDs.
const MAX_FILE_WRITE_FRAME_BYTES: usize = 6 * (MAX_FILE_TEXT_BYTES + 1) + MAX_FRAME_BYTES;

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
    fn response_error(
        &mut self,
        r: &mut Rpc<Self::Pending>,
        pending: Self::Pending,
        error: &Value,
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
    pub fn reply_approval(&self, id: &RpcId, result: Value) -> Result<()> {
        if self.ui.dropped.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Fault::Stop);
        }
        self.reply(id, result)
    }
    pub fn reject(&self, id: &RpcId) -> Result<()> {
        self.reject_with(id, -32601, "Method not supported")
    }
    pub fn reject_params(&self, id: &RpcId) -> Result<()> {
        self.reject_with(id, -32602, "Invalid params")
    }
    pub fn reject_file(&self, id: &RpcId) -> Result<()> {
        self.reject_with(id, -32000, "File operation failed")
    }
    fn reject_with(&self, id: &RpcId, code: i32, message: &'static str) -> Result<()> {
        self.write(json!({"id":id,"error":{"code":code,"message":message}}))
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
            if v["error"].is_null() {
                c.response(self, req, v.get("result"))?;
            } else {
                c.response_error(self, req, &v["error"])?;
            }
        }
        Ok(())
    }
}

pub(super) fn peer_status(
    error: &Value,
    will_retry: bool,
    display: impl FnOnce(&str) -> String,
) -> Option<Event> {
    use super::tools::{LIMIT, REDACTED, credential_key, lines};

    let data = &error["data"];
    let codex = &error["codexErrorInfo"];
    let message = error.as_str().or_else(|| error["message"].as_str());
    let extra = error["additionalDetails"]
        .as_str()
        .or_else(|| data["message"].as_str());
    let rate_limited = [
        &error["code"],
        &data["code"],
        &data["status"],
        &error["status"],
        &error["httpStatusCode"],
        &data["httpStatusCode"],
    ]
    .into_iter()
    .chain(
        codex
            .as_object()
            .into_iter()
            .flat_map(|variants| variants.values())
            .map(|variant| &variant["httpStatusCode"]),
    )
    .any(|v| v.as_u64() == Some(429) || v.as_str() == Some("429"))
        || [codex, &error["code"], &data["code"]]
            .into_iter()
            .filter_map(Value::as_str)
            .chain(
                codex
                    .as_object()
                    .into_iter()
                    .flat_map(|variants| variants.keys())
                    .map(String::as_str),
            )
            .chain(message)
            .chain(extra)
            .any(|s| {
                let key: String = s
                    .chars()
                    .take(LIMIT)
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                [
                    "ratelimit",
                    "toomanyrequests",
                    "usagelimit",
                    "resourceexhausted",
                    "quotaexceeded",
                    "http429",
                    "status429",
                ]
                .iter()
                .any(|kind| key.contains(kind))
            });
    // A diagnostic carrying credential fields can repeat them in free text.
    let sensitive = data
        .as_object()
        .is_some_and(|data| data.keys().any(|key| credential_key(key)));
    let detail = if sensitive {
        String::new()
    } else {
        lines(
            [message, extra]
                .into_iter()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        )
        .filter(|detail| detail.lines().any(|line| line != REDACTED))
        .map_or_else(String::new, |detail| display(&detail))
    };
    (rate_limited || will_retry || !detail.is_empty()).then_some(Event::PeerStatus {
        detail,
        rate_limited,
        will_retry,
    })
}

pub(super) fn publish_title<T>(r: &mut Rpc<'_, T>, value: &Value) -> Result<()> {
    if let Some(title) = ["title", "name", "threadName"]
        .into_iter()
        .filter_map(|key| value.get(key))
        .find_map(|title| {
            if title.is_null() {
                Some("")
            } else {
                title.as_str()
            }
        })
    {
        r.ui.emit(Event::TitleUpdated(
            super::tools::lines([title]).unwrap_or_default(),
        ))?;
    }
    Ok(())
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
    with_process(cmd, ui.pid.clone(), ui.dropped.clone(), |pipes| {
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
                append_frame_part(&mut line, part, C::ACP)?;
                if part.ends_with(b"\n")
                    && let Some(frame) = take_frame(&mut line)?
                {
                    r.route(&mut client, &frame)?;
                    drop(frame);
                    while let Some(cmd) = r.ui.deliver(Some(&mut r.pipes), client.turn_active())? {
                        client.command(&mut r, cmd)?;
                    }
                }
            }
        }
    })
}

fn append_frame_part(line: &mut Vec<u8>, part: &[u8], acp: bool) -> Result<()> {
    let len = line.len() + part.len();
    let limit = if acp && len > MAX_FRAME_BYTES {
        MAX_FILE_WRITE_FRAME_BYTES
    } else {
        MAX_FRAME_BYTES
    };
    if len > limit {
        return Err(Fault::Local(AiError::FrameTooLarge));
    }
    if len > line.capacity() {
        let capacity = len.max(line.capacity().saturating_mul(2)).min(limit);
        line.reserve_exact(capacity - line.len());
    }
    line.extend_from_slice(part);
    Ok(())
}

#[derive(serde::Deserialize)]
struct RequestHeader {
    method: String,
    id: Option<serde::de::IgnoredAny>,
}

fn take_frame(line: &mut Vec<u8>) -> Result<Option<Value>> {
    if line.len() > MAX_FRAME_BYTES {
        // Skip unrelated large frames before building a JSON value tree.
        // The header can occur anywhere in the object, even after params.
        let large = std::mem::take(line);
        let header: RequestHeader =
            serde_json::from_slice(&large).map_err(|_| Fault::Local(AiError::FrameTooLarge))?;
        if header.method != FILE_WRITE_METHOD || header.id.is_none() {
            return Err(Fault::Local(AiError::FrameTooLarge));
        }
        return serde_json::from_slice(&large)
            .map(Some)
            .map_err(|_| INVALID);
    }
    let frame = if line.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        Some(serde_json::from_slice(line).map_err(|_| INVALID)?)
    };
    line.clear();
    Ok(frame)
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
    pub(super) fn parse(id: &Value) -> Result<Self> {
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
    fn peer_status_bounds_utf8_and_keeps_rate_signals_without_sensitive_detail() {
        let limit = super::super::tools::LIMIT;
        let text = "界".repeat(limit);
        assert_eq!(
            peer_status(&json!({"message":text}), false, str::to_owned),
            Some(Event::PeerStatus {
                detail: "界".repeat(limit / "界".len()),
                rate_limited: false,
                will_retry: false,
            })
        );
        let error = json!({
            "message": "Bearer secret",
            "codexErrorInfo": {"httpConnectionFailed": {"httpStatusCode": 429}}
        });
        assert_eq!(
            peer_status(&error, true, str::to_owned),
            Some(Event::PeerStatus {
                detail: String::new(),
                rate_limited: true,
                will_retry: true,
            })
        );
        assert_eq!(
            peer_status(&json!({"message":"token=secret"}), false, str::to_owned),
            None
        );
    }

    #[test]
    fn ordinary_frames_keep_their_exact_limit() -> Result<()> {
        let mut line = br#"{"id":1,"method":"session/update"}"#.to_vec();
        line.resize(MAX_FRAME_BYTES - 1, b' ');
        append_frame_part(&mut line, b"\n", false)?;
        assert_eq!(take_frame(&mut line)?.expect("ordinary frame")["id"], 1);

        line.extend_from_slice(br#"{"id":1,"method":"session/update"}"#);
        line.resize(MAX_FRAME_BYTES, b' ');
        assert!(matches!(
            append_frame_part(&mut line, b"\n", false),
            Err(Fault::Local(AiError::FrameTooLarge))
        ));
        append_frame_part(&mut line, b"\n", true)?;
        assert!(matches!(
            take_frame(&mut line),
            Err(Fault::Local(AiError::FrameTooLarge))
        ));
        assert_eq!(line.capacity(), 0);
        Ok(())
    }

    #[test]
    fn oversized_write_frames_decode_full_utf8_and_release_wire_storage() -> Result<()> {
        const ESCAPES_PER_CHUNK: usize = 1024;
        let prefix = br#"{"params":{"path":"/project/doc.typ","sessionId":"s","content":""#;
        let suffix = b"\"},\"id\":7,\"method\":\"fs/write_text_file\",\"jsonrpc\":\"2.0\"}";
        let escaped = br"\u0000".repeat(ESCAPES_PER_CHUNK);
        let spaces = [b' '; 8192];
        let padding = MAX_FRAME_BYTES - prefix.len() - suffix.len() - 1;
        let mut line = Vec::new();

        for extra in [0, 1] {
            append_frame_part(&mut line, prefix, true)?;
            for _ in 0..MAX_FILE_TEXT_BYTES / ESCAPES_PER_CHUNK {
                append_frame_part(&mut line, &escaped, true)?;
            }
            append_frame_part(&mut line, &escaped[..6 * extra], true)?;
            append_frame_part(&mut line, suffix, true)?;
            for _ in 0..padding / spaces.len() {
                append_frame_part(&mut line, &spaces, true)?;
            }
            append_frame_part(&mut line, &spaces[..padding % spaces.len()], true)?;
            append_frame_part(&mut line, b"\n", true)?;
            if extra == 1 {
                assert_eq!(line.len(), MAX_FILE_WRITE_FRAME_BYTES);
                assert!(matches!(
                    append_frame_part(&mut line, b"x", true),
                    Err(Fault::Local(AiError::FrameTooLarge))
                ));
            }
            let frame = take_frame(&mut line)?.expect("ACP write");
            let content = frame["params"]["content"].as_str().expect("file text");
            assert_eq!(content.len(), MAX_FILE_TEXT_BYTES + extra);
            assert!(content.bytes().all(|byte| byte == 0));
            assert_eq!(line.capacity(), 0);
        }
        append_frame_part(&mut line, b"{\"id\":1}\n", true)?;
        assert_eq!(take_frame(&mut line)?.expect("next frame")["id"], 1);
        Ok(())
    }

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
