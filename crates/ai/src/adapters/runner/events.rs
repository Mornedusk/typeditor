//! A raw byte stream and a line-delimited protocol have different framing.
//! The caller selects one before the child starts.
use super::{ChatEvent, EventSink, OutputCodec, TurnError, TurnResult, io, rpc};
use serde_json::Value;
use std::time::{Duration, Instant};

const MAX_LINE: usize = 4 * 1024 * 1024;
const TEXT_BATCH: usize = 8192;
const MAX_LATENCY: Duration = Duration::from_millis(5);

pub(super) struct Stream<'a> {
    sink: &'a EventSink,
    codec: OutputCodec,
    // At most three incomplete bytes in RawText, one partial frame otherwise.
    pending: Vec<u8>,
    text: String,
    last_flush: Instant,
    session: Option<String>,
    has_text: bool,
    has_output: bool,
}

impl<'a> Stream<'a> {
    pub(super) fn new(sink: &'a EventSink, codec: OutputCodec, session: Option<String>) -> Self {
        Self {
            sink,
            codec,
            session,
            pending: vec![],
            text: String::new(),
            last_flush: Instant::now(),
            has_text: false,
            has_output: false,
        }
    }

    pub(super) fn stopped(&self) -> bool {
        self.sink.stopped()
    }

    pub(super) fn push(&mut self, bytes: &[u8], rpc: &mut Option<rpc::Session>) -> TurnResult<()> {
        if self.codec == OutputCodec::RawText {
            self.pending.extend_from_slice(bytes);
            let text = match String::from_utf8(std::mem::take(&mut self.pending)) {
                Ok(text) => text,
                Err(e) if e.utf8_error().error_len().is_none() => {
                    let end = e.utf8_error().valid_up_to();
                    let mut prefix = e.into_bytes();
                    self.pending = prefix.split_off(end);
                    String::from_utf8(prefix).map_err(|_| invalid_utf8())?
                }
                Err(_) => return Err(invalid_utf8()),
            };
            self.append(text)?;
        } else {
            for part in bytes.split_inclusive(|&b| b == b'\n') {
                if self.pending.len() + part.len() > MAX_LINE {
                    return Err(TurnError("助手返回的单行消息过长。"));
                }
                self.pending.extend_from_slice(part);
                if part.ends_with(b"\n") {
                    self.flush(rpc)?;
                }
            }
        }
        if self.last_flush.elapsed() >= MAX_LATENCY {
            self.flush_text()?;
        }
        Ok(())
    }

    // Only adjacent text can share an event. Reasoning, tools and edit
    // proposals are ordering barriers, as are idle pipes and the final frame.
    fn append(&mut self, chunk: String) -> TurnResult<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.has_text = true;
        self.has_output = true;
        if self.text.len() + chunk.len() > TEXT_BATCH {
            self.flush_text()?;
        }
        // A single NDJSON result can contain the entire answer. Bound the
        // per-event payload as well as the number of queued events.
        if chunk.len() > TEXT_BATCH {
            let mut rest = chunk.as_str();
            while rest.len() > TEXT_BATCH {
                let end = rest.floor_char_boundary(TEXT_BATCH);
                self.sink
                    .send(ChatEvent::TextDelta(rest[..end].to_owned()))?;
                rest = &rest[end..];
            }
            self.text.push_str(rest);
            return Ok(());
        }
        if self.text.is_empty() {
            self.text = chunk;
        } else {
            self.text.push_str(&chunk);
        }
        if self.text.len() >= TEXT_BATCH {
            self.flush_text()?;
        }
        Ok(())
    }

    pub(super) fn flush_text(&mut self) -> TurnResult<()> {
        if !self.text.is_empty() {
            self.sink
                .send(ChatEvent::TextDelta(std::mem::take(&mut self.text)))?;
            self.last_flush = Instant::now();
        }
        Ok(())
    }

    pub(super) fn flush(&mut self, rpc: &mut Option<rpc::Session>) -> TurnResult<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if self.codec == OutputCodec::RawText {
            return Err(invalid_utf8());
        }
        if self.pending.iter().all(u8::is_ascii_whitespace) {
            self.pending.clear();
            return Ok(());
        }
        let v: Value = serde_json::from_slice(&self.pending)
            .map_err(|_| TurnError("助手返回的 JSON 消息格式不正确。"))?;
        self.pending.clear();
        if let Some(server) = rpc
            && !server.receive(&v, &mut self.session)?
        {
            return Ok(());
        }
        let frame = self.frame(&v);
        match frame {
            Ok(Some(ChatEvent::TextDelta(text))) => self.append(text),
            Ok(Some(event)) => {
                self.flush_text()?;
                self.has_output |= matches!(event, ChatEvent::ProposedEdit { .. });
                self.sink.send(event)?;
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(e) => {
                self.flush_text()?;
                Err(e)
            }
        }
    }

    fn frame(&mut self, v: &Value) -> TurnResult<Option<ChatEvent>> {
        use OutputCodec::*;
        let id = match self.codec {
            CodexJsonl => v["thread_id"].as_str(),
            DshJsonl => v["sessionId"].as_str(),
            AgyStreamJson => conversation(v),
            CustomStreamJson => field(v, &["session_id", "sessionId"]).or_else(|| conversation(v)),
            AcpRpc | AppServerRpc | RawText => None,
        };
        if let Some(id) = id {
            self.session = Some(id.into());
        }
        match self.codec {
            CodexJsonl => {
                self.has_output |= v["type"] == "turn.completed";
                codex(v)
            }
            DshJsonl => dsh(v, self.has_text),
            AgyStreamJson => agy(v, self.has_text),
            CustomStreamJson => {
                self.has_output |= v["type"] == "completed";
                custom(v, self.has_text)
            }
            AcpRpc => Ok(acp(v)),
            AppServerRpc => Ok(app_server(v)),
            RawText => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub(super) fn finish(&mut self) -> TurnResult<ChatEvent> {
        self.flush_text()?;
        if !self.has_output {
            return Err(TurnError("助手未返回有效回复。"));
        }
        Ok(ChatEvent::Completed {
            session_id: self.session.take(),
        })
    }
}

fn invalid_utf8() -> TurnError {
    TurnError("助手输出不是有效的 UTF-8 文本。")
}

fn conversation(v: &Value) -> Option<&str> {
    v["conversation_id"]
        .as_str()
        .or_else(|| v["result"]["conversation_id"].as_str())
}

fn field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v[*k].as_str())
}

fn kind(v: &Value) -> &str {
    v["type"].as_str().unwrap_or_default()
}

// A tool name is not an invocation identity. Do not synthesize IDs for
// anonymous events, or use the enclosing JSON-RPC request ID.
fn tool(v: &Value, id_keys: &[&str], completed: bool) -> ChatEvent {
    let call_id = id_keys.iter().find_map(|key| match &v[*key] {
        Value::String(id) if !id.trim().is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    });
    let done = completed
        || v["done"] == true
        || field(v, &["status", "state"]).is_some_and(|status| {
            [
                "completed",
                "done",
                "success",
                "succeeded",
                "failed",
                "error",
                "cancelled",
                "canceled",
                "declined",
            ]
            .iter()
            .any(|terminal| status.eq_ignore_ascii_case(terminal))
        });
    ChatEvent::ToolActivity {
        call_id,
        done,
        name: field(v, &["tool_name", "tool", "name", "title", "type"])
            .unwrap_or("工具")
            .into(),
        detail: field(v, &["detail", "status", "state", "command"])
            .unwrap_or_default()
            .into(),
    }
}

fn edit(v: &Value) -> TurnResult<ChatEvent> {
    let invalid = || TurnError("助手返回的修改提案不完整。");
    let file = field(v, &["file", "path"])
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)?;
    let replacement = v["replacement"].as_str().ok_or_else(invalid)?;
    let range = |key: &str| {
        if v[key].is_null() {
            return Ok(None);
        }
        v[key]
            .as_u64()
            .and_then(|x| usize::try_from(x).ok())
            .map(Some)
            .ok_or_else(invalid)
    };
    let (start_utf8, end_utf8) = (range("start_utf8")?, range("end_utf8")?);
    if start_utf8.is_some() != end_utf8.is_some() || start_utf8 > end_utf8 || v["truncated"] == true
    {
        return Err(invalid());
    }
    Ok(ChatEvent::ProposedEdit {
        file: file.into(),
        start_utf8,
        end_utf8,
        replacement: replacement.into(),
    })
}

const REQUEST_FAILED: TurnError = TurnError("助手报告请求失败。");

fn text(s: &str) -> ChatEvent {
    ChatEvent::TextDelta(s.to_owned())
}
fn summary(s: &str) -> ChatEvent {
    ChatEvent::ThinkingDelta(s.to_owned())
}

fn codex(v: &Value) -> TurnResult<Option<ChatEvent>> {
    let item = &v["item"];
    Ok(match kind(v) {
        "error" | "turn.failed" => return Err(REQUEST_FAILED),
        "item.completed" if item["type"] == "agent_message" => item["text"].as_str().map(text),
        "item.completed" if item["type"] == "reasoning" => {
            field(item, &["summary", "text"]).map(summary)
        }
        "item.completed" | "item.started"
            if matches!(
                kind(item),
                "command_execution" | "mcp_tool_call" | "file_change" | "web_search"
            ) =>
        {
            Some(tool(item, &["id"], kind(v) == "item.completed"))
        }
        _ => None,
    })
}

fn dsh(v: &Value, has_text: bool) -> TurnResult<Option<ChatEvent>> {
    Ok(match kind(v) {
        "error" | "failed" => return Err(REQUEST_FAILED),
        "final"
            if matches!(
                v["reason"].as_str(),
                Some("error" | "failed" | "cancelled" | "aborted")
            ) =>
        {
            return Err(REQUEST_FAILED);
        }
        "final" if !has_text => v["text"].as_str().map(text),
        // The DSH final frame supplies the full answer after truncated previews.
        "text" if v["truncated"] != true => v["text"].as_str().map(text),
        "thinking" => field(v, &["summary", "text"]).map(summary),
        "tool_call" | "tool_result" => Some(tool(
            v,
            &["id", "call_id", "callId", "toolCallId"],
            kind(v) == "tool_result",
        )),
        _ => None,
    })
}

fn agy(v: &Value, has_text: bool) -> TurnResult<Option<ChatEvent>> {
    let step = &v["step_update"];
    let result = &v["result"];
    Ok(match v["event"].as_str() {
        Some("step_update") if step["step_type"] == "agent_response" => {
            step["text_delta"].as_str().map(text)
        }
        Some("step_update")
            if matches!(
                step["step_type"].as_str(),
                Some("tool" | "tool_call" | "tool_result")
            ) =>
        {
            Some(tool(
                step,
                &["call_id", "id", "callId"],
                step["step_type"] == "tool_result",
            ))
        }
        Some(event @ ("tool_call" | "tool_result")) => {
            let data = v.get(event).filter(|data| data.is_object()).unwrap_or(v);
            Some(tool(
                data,
                &["call_id", "id", "callId"],
                event == "tool_result",
            ))
        }
        Some("result") if result["status"] != "SUCCESS" => {
            return Err(REQUEST_FAILED);
        }
        Some("result") if !has_text => result["response"].as_str().map(text),
        Some("error") => return Err(REQUEST_FAILED),
        _ => None,
    })
}

fn custom(v: &Value, has_text: bool) -> TurnResult<Option<ChatEvent>> {
    if v["event"].is_string() {
        return agy(v, has_text);
    }
    Ok(match kind(v) {
        "text" | "text_delta" | "message" | "agent_message" => {
            field(v, &["text", "delta", "content"]).map(text)
        }
        "thinking" | "thinking_delta" | "reasoning_summary" => {
            field(v, &["summary", "text", "delta"]).map(summary)
        }
        "tool" | "tool_activity" | "tool_call" | "tool_result" => Some(tool(
            v,
            &["call_id", "callId", "toolCallId", "id"],
            kind(v) == "tool_result",
        )),
        "proposed_edit" => Some(edit(v)?),
        "stream_event" if v["event"]["delta"]["type"] == "text_delta" => {
            v["event"]["delta"]["text"].as_str().map(text)
        }
        "result" if v["is_error"] == true => return Err(REQUEST_FAILED),
        "result" if !has_text => v["result"].as_str().map(text),
        "error" | "failed" | "final" => return dsh(v, has_text),
        _ => None,
    })
}

fn acp(v: &Value) -> Option<ChatEvent> {
    if v["method"] != "session/update" {
        return None;
    }
    let update = &v["params"]["update"];
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => update["content"]["text"].as_str().map(text),
        Some("tool_call" | "tool_call_update") => Some(tool(update, &["toolCallId"], false)),
        _ => None,
    }
}

fn app_server(v: &Value) -> Option<ChatEvent> {
    let params = &v["params"];
    match v["method"].as_str() {
        Some("item/agentMessage/delta") => params["delta"].as_str().map(text),
        Some("item/reasoning/summaryTextDelta") => params["delta"].as_str().map(summary),
        Some("item/started" | "item/completed")
            if matches!(
                kind(&params["item"]),
                "commandExecution" | "mcpToolCall" | "fileChange" | "webSearch"
            ) =>
        {
            Some(tool(
                &params["item"],
                &["id"],
                v["method"] == "item/completed",
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rpc_tools_use_only_call_identifiers_from_the_notification_payload() {
        for (method, update, done) in [
            ("item/started", "tool_call", false),
            ("item/completed", "tool_call_update", true),
        ] {
            let acp_event = acp(&json!({"method":"session/update","params":{
                "sessionId":"session", "update":{
                    "sessionUpdate":update, "toolCallId":"a",
                    "status":if done {"completed"} else {"in_progress"}
                }
            }}));
            let app_event = app_server(&json!({"method":method,"params":{
                "threadId":"thread", "turnId":"turn",
                "item":{"type":"commandExecution","id":"b"}
            }}));
            for (event, expected) in [(acp_event, "a"), (app_event, "b")] {
                assert!(matches!(event, Some(ChatEvent::ToolActivity {
                    call_id: Some(id), done: actual, ..
                }) if id == expected && actual == done));
            }
        }
        let anonymous = app_server(&json!({"id":37, "method":"item/completed","params":{
            "turnId":"turn","item":{"type":"commandExecution"}
        }}));
        assert!(matches!(
            anonymous,
            Some(ChatEvent::ToolActivity {
                call_id: None,
                done: true,
                ..
            })
        ));
    }
}
