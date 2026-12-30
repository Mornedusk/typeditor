//! Optional stdio transports for user-configured servers. Only negotiate,
//! open one session and send the prompt. Never execute or approve tools.
use super::{ChatTurnRequest, OutputCodec, Path, SyncSender, io, prompt};
use serde_json::{Value, json};

pub(super) struct Session {
    feed: SyncSender<String>,
    acp: bool,
    next: u64,
    cwd: String,
    text: String,
    resume: Option<String>,
    turn: Option<String>,
    pub(super) done: bool,
}

fn send(feed: &SyncSender<String>, frame: Value) -> io::Result<()> {
    feed.try_send(format!("{frame}\n"))
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}

impl Session {
    pub(super) fn start(
        protocol: OutputCodec,
        request: &ChatTurnRequest,
        cwd: &Path,
        feed: SyncSender<String>,
    ) -> io::Result<Option<Self>> {
        let text = prompt(request);
        match protocol {
            OutputCodec::RawText | OutputCodec::CodexJsonl | OutputCodec::DshJsonl => {
                feed.try_send(text).map_err(|_| io::ErrorKind::BrokenPipe)?;
                return Ok(None);
            }
            OutputCodec::AgyStreamJson | OutputCodec::CustomStreamJson => {
                send(&feed, json!({"event":"user","message":{"content":text}}))?;
                return Ok(None);
            }
            OutputCodec::AcpRpc | OutputCodec::AppServerRpc => {}
        }
        let acp = protocol == OutputCodec::AcpRpc;
        let mut session = Self {
            feed,
            acp,
            next: 0,
            cwd: cwd.to_str().ok_or(io::ErrorKind::InvalidData)?.into(),
            text,
            resume: request.session_id.clone(),
            turn: None,
            done: false,
        };
        let info = json!({"name":"typeditor","version":env!("CARGO_PKG_VERSION")});
        session.call(
            "initialize",
            if acp {
                json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":info})
            } else {
                json!({"clientInfo":info,"capabilities":{}})
            },
        )?;
        Ok(Some(session))
    }

    fn call(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.next += 1;
        let mut frame = json!({"method":method,"id":self.next,"params":params});
        if self.acp {
            frame["jsonrpc"] = json!("2.0");
        }
        send(&self.feed, frame)
    }

    /// True delegates a notification to the event decoder.
    pub(super) fn receive(
        &mut self,
        frame: &Value,
        session: &mut Option<String>,
    ) -> io::Result<bool> {
        if let Some(method) = frame["method"].as_str() {
            if frame.get("id").is_some() {
                return Err(io::Error::other("助手请求客户端操作，未授权执行。"));
            }
            if self.next < 3 {
                return Ok(false);
            }
            let params = &frame["params"];
            if let Some(id) = params[if self.acp { "sessionId" } else { "threadId" }].as_str()
                && Some(id) != session.as_deref()
            {
                return Ok(false);
            }
            if let Some(id) = &self.turn
                && params["turnId"].as_str().is_some_and(|v| v != id)
            {
                return Ok(false);
            }
            if !self.acp && method == "turn/completed" {
                let turn = &params["turn"];
                if self.turn.as_deref() != turn["id"].as_str() {
                    return Ok(false);
                }
                if turn["status"] != "completed" {
                    return Err(io::Error::other("助手未能完成本轮请求。"));
                }
                self.done = true;
            }
            return Ok(true);
        }
        if frame["id"].as_u64() != Some(self.next) {
            return Ok(false);
        }
        if let Some(error) = frame.get("error") {
            return Err(io::Error::other(
                error["message"]
                    .as_str()
                    .unwrap_or("助手协议错误。")
                    .to_owned(),
            ));
        }
        let result = &frame["result"];
        match self.next {
            1 if self.acp => {
                if result["protocolVersion"] != 1 {
                    return Err(io::Error::other("ACP 协议版本不匹配。"));
                }
                if let Some(id) = &self.resume {
                    if result["agentCapabilities"]["loadSession"] != true {
                        return Err(io::Error::other("助手不支持载入此会话。"));
                    }
                    self.call(
                        "session/load",
                        json!({"sessionId":id,"cwd":self.cwd,"mcpServers":[]}),
                    )?;
                } else {
                    self.call("session/new", json!({"cwd":self.cwd,"mcpServers":[]}))?;
                }
            }
            1 => {
                send(&self.feed, json!({"method":"initialized"}))?;
                let mut params =
                    json!({"cwd":self.cwd,"sandbox":"read-only","approvalPolicy":"never"});
                if let Some(id) = &self.resume {
                    params["threadId"] = json!(id);
                }
                self.call(
                    if self.resume.is_some() {
                        "thread/resume"
                    } else {
                        "thread/start"
                    },
                    params,
                )?;
            }
            2 => {
                let id = if self.acp {
                    result["sessionId"].as_str().or(self.resume.as_deref())
                } else {
                    result["thread"]["id"].as_str()
                }
                .ok_or(io::ErrorKind::InvalidData)?;
                *session = Some(id.to_owned());
                let input = json!([{"type":"text","text":self.text}]);
                if self.acp {
                    self.call("session/prompt", json!({"sessionId":id,"prompt":input}))?;
                } else {
                    self.call("turn/start", json!({"threadId":id,"input":input}))?;
                }
            }
            3 if self.acp => {
                if result["stopReason"] != "end_turn" {
                    return Err(io::Error::other("ACP 会话提前结束。"));
                }
                self.done = true;
            }
            3 => {
                self.turn = Some(
                    result["turn"]["id"]
                        .as_str()
                        .ok_or(io::ErrorKind::InvalidData)?
                        .to_owned(),
                )
            }
            _ => return Err(io::Error::other("助手协议响应顺序异常。")),
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ThinkingEffort, adapters::tests::TempDir};
    use std::sync::mpsc;

    #[test]
    fn custom_rpc_negotiates_only_the_requested_session_and_turn() -> io::Result<()> {
        let dir = TempDir::new()?;
        let request = ChatTurnRequest {
            prompt: "保留文本\r\n甲".into(),
            contexts: vec![],
            project_root: dir.0.clone(),
            model: String::new(),
            effort: ThinkingEffort::High,
            fast_mode: false,
            session_id: None,
        };
        for protocol in [OutputCodec::AcpRpc, OutputCodec::AppServerRpc] {
            let acp = protocol == OutputCodec::AcpRpc;
            let (tx, rx) = mpsc::sync_channel(4);
            let mut server = Session::start(protocol, &request, &dir.0, tx)?
                .ok_or(io::ErrorKind::InvalidData)?;
            let next = || -> io::Result<Value> {
                let frame = rx.try_recv().map_err(io::Error::other)?;
                assert_eq!(frame.lines().count(), 1);
                Ok(serde_json::from_str(&frame)?)
            };
            let mut session = None;
            assert_eq!(next()?["method"], "initialize");
            server.receive(
                &json!({"id":1,"result":{"protocolVersion":1}}),
                &mut session,
            )?;
            if !acp {
                assert_eq!(next()?["method"], "initialized");
            }
            let open = next()?;
            assert_eq!(
                open["method"],
                if acp { "session/new" } else { "thread/start" }
            );
            assert_eq!(open["params"]["cwd"], dir.0.to_string_lossy().as_ref());
            server.receive(
                &json!({"id":2,"result":{"sessionId":"s","thread":{"id":"s"}}}),
                &mut session,
            )?;
            assert_eq!(session.as_deref(), Some("s"));
            let turn = next()?;
            assert_eq!(
                turn["method"],
                if acp { "session/prompt" } else { "turn/start" }
            );
            assert_eq!(
                turn["params"][if acp { "prompt" } else { "input" }][0]["text"],
                request.prompt
            );
            assert!(!server.receive(&json!({"method":"session/update","params":{"sessionId":"alien","threadId":"alien"}}), &mut session)?);
            assert!(
                server
                    .receive(&json!({"method":"permission","id":99}), &mut session)
                    .is_err()
            );
            assert!(rx.try_recv().is_err());
            if acp {
                server.receive(
                    &json!({"id":3,"result":{"stopReason":"end_turn"}}),
                    &mut session,
                )?;
            } else {
                server.receive(&json!({"id":3,"result":{"turn":{"id":"t"}}}), &mut session)?;
                assert!(!server.done);
                server.receive(&json!({"method":"turn/completed","params":{"threadId":"s","turn":{"id":"t","status":"completed"}}}), &mut session)?;
            }
            assert!(server.done);
        }
        Ok(())
    }
}
