use super::*;

impl Transport {
    pub(super) fn send(&self, value: Value) -> Result<()> {
        self.outgoing
            .try_send(value)
            .map_err(|e| protocol(format!("Tinymist writer unavailable: {e}")))
    }
    pub(super) fn notify(&self, method: &str, params: Value) -> Result<()> {
        // Move potentially large document changes into the outgoing frame.
        let mut message = json!({"jsonrpc":"2.0","method":method});
        message["params"] = params;
        self.send(message)
    }
    pub(super) fn open(&self, doc: &Document, state: &State) -> Result<()> {
        self.notify("textDocument/didOpen", json!({"textDocument":{
            "uri":uri(&doc.path)?,"languageId":"typst","version":doc.version,"text":doc.text.to_string()
        }}))?;
        state.log(
            LspLogLevel::Notification,
            "textDocument/didOpen",
            &doc.path.to_string_lossy(),
        );
        Ok(())
    }
}

impl Session {
    pub(super) fn request(&mut self, io: &Transport, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        io.send(json!({"jsonrpc":"2.0","id":self.next_id,"method":method,"params":params}))?;
        Ok(self.next_id)
    }
    pub(super) fn pin(&mut self, io: &Transport) -> Result<()> {
        self.request(
            io,
            "workspace/executeCommand",
            json!({"command":"tinymist.pinMain","arguments":[self.main]}),
        )?;
        self.state.log(
            LspLogLevel::Request,
            "setMain",
            &self
                .main
                .as_deref()
                .map(|p| p.to_string_lossy())
                .unwrap_or("unpin".into()),
        );
        Ok(())
    }

    pub(super) fn options(&self) -> Value {
        json!({"exportPdf":"never","formatterMode":"disable","compileStatus":"disable",
            "semanticTokens":"disable","lint":{"enabled":false},
            "rootPath":self.root,"fontPaths":self.config.font_paths,"systemFonts":self.config.system_fonts})
    }

    pub(super) fn initialize(&mut self, io: &Transport) -> Result<Value> {
        let root = uri(&self.root)?;
        let id = self.request(io, "initialize", json!({
            "processId":std::process::id(),"clientInfo":{"name":"Typeditor","version":env!("CARGO_PKG_VERSION")},
            "rootUri":root,"workspaceFolders":[{"name":"Typeditor","uri":root}],
            "capabilities":{
                "general":{"positionEncodings":["utf-8","utf-16"]},
                "workspace":{"configuration":true,"workspaceEdit":{"documentChanges":true}},
                "textDocument":{
                    "completion":{"completionItem":{"snippetSupport":true,"insertReplaceSupport":true,"documentationFormat":["markdown","plaintext"]}},
                    "hover":{"contentFormat":["markdown","plaintext"]},
                    "rename":{"prepareSupport":true},
                    "signatureHelp":{"signatureInformation":{"documentationFormat":["markdown","plaintext"],"parameterInformation":{"labelOffsetSupport":true}}},
                    "codeAction":{"codeActionLiteralSupport":{"codeActionKind":{"valueSet":["quickfix","refactor","source"]}}}
                }
            },"initializationOptions":self.options()
        }))?;
        let deadline = crossbeam_channel::after(Duration::from_secs(15));
        loop {
            select_biased! {
                recv(self.stop) -> _ => return Err(LspError::Stopped),
                recv(deadline) -> _ => return Err(LspError::Timeout),
                recv(io.incoming) -> frame => {
                    let mut msg = frame.map_err(protocol)?.map_err(protocol)?;
                    if self.response_id(io, &msg)? == Some(id) {
                        return rpc::result(&mut msg);
                    }
                },
            }
        }
    }

    /// Service server requests even during startup. Never apply edits or
    /// execute commands on behalf of the server.
    pub(super) fn response_id(&self, io: &Transport, msg: &Value) -> Result<Option<u64>> {
        let Some(id) = msg.get("id") else {
            if msg["method"] == "window/logMessage"
                && let Some(message) = msg["params"]["message"].as_str()
            {
                let level = match msg["params"]["type"].as_u64() {
                    Some(1) => LspLogLevel::Error,
                    Some(2) => LspLogLevel::Warning,
                    _ => LspLogLevel::Notification,
                };
                for line in message.lines().take(telemetry::HISTORY) {
                    self.state.log(level, "window/logMessage", line);
                }
            }
            return Ok(None);
        };
        let Some(method) = msg["method"].as_str() else {
            return Ok(id.as_u64());
        };
        let mut reply = json!({"jsonrpc":"2.0","id":id});
        match method {
            "workspace/configuration" => {
                let options = self.options();
                reply["result"] = Value::Array(
                    msg["params"]["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|item| match item["section"].as_str() {
                            None | Some("") => json!({"tinymist":options}),
                            Some("tinymist") => options.clone(),
                            Some(name) => {
                                options[name.strip_prefix("tinymist.").unwrap_or(name)].clone()
                            }
                        })
                        .collect(),
                );
            }
            "workspace/workspaceFolders" => {
                reply["result"] = json!([{"name":"Typeditor","uri":uri(&self.root)?}])
            }
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create"
            | "window/showMessageRequest"
            | "workspace/semanticTokens/refresh"
            | "workspace/inlayHint/refresh"
            | "workspace/codeLens/refresh"
            | "workspace/diagnostic/refresh" => reply["result"] = Value::Null,
            _ => reply["error"] = json!({"code":-32601,"message":"Method not supported"}),
        }
        io.send(reply)?;
        Ok(None)
    }

    pub(super) fn shutdown(&mut self, io: &Transport) {
        let Ok(id) = self.request(io, "shutdown", Value::Null) else {
            return;
        };
        let deadline = Instant::now() + Duration::from_millis(900);
        while let Ok(Ok(msg)) = io.incoming.recv_deadline(deadline) {
            if self.response_id(io, &msg) == Ok(Some(id)) {
                let _ = io.notify("exit", Value::Null);
                while let Ok(Ok(_)) = io.incoming.recv_deadline(deadline) {}
                break;
            }
        }
    }
}

pub(super) fn result(msg: &mut Value) -> Result<Value> {
    if let Some(e) = msg.get("error") {
        return Err(protocol(e));
    }
    msg.get_mut("result")
        .map(Value::take)
        .ok_or_else(|| protocol("Missing JSON-RPC result"))
}
