use super::*;

impl Query {
    fn cancellation(&self, now: Instant, replaced: bool) -> Option<LspError> {
        if replaced || self.cancelled.load(Ordering::Acquire) {
            Some(LspError::Cancelled)
        } else if self.deadline <= now {
            Some(LspError::Timeout)
        } else {
            None
        }
    }
}

impl Session {
    pub(super) fn cancel(
        &mut self,
        io: &Transport,
        replace: impl Fn(&Query) -> bool,
    ) -> Result<()> {
        let now = Instant::now();
        for i in (0..self.pending.len()).rev() {
            let query = &self.pending[i].query;
            let Some(reason) = query.cancellation(now, replace(query)) else {
                continue;
            };
            let f = self.pending.swap_remove(i);
            (f.query.finish)(Err(reason));
            for id in f
                .types
                .into_keys()
                .chain(f.result.is_none().then_some(f.id))
            {
                io.notify("$/cancelRequest", json!({"id":id}))?;
            }
        }
        Ok(())
    }

    pub(super) fn submit(&mut self, io: &Transport, query: Query) -> Result<()> {
        if let Some(reason) = query.cancellation(Instant::now(), false) {
            (query.finish)(Err(reason));
            return Ok(());
        }
        let (params, targets) = match self.params(&query) {
            Ok(p) => p,
            Err(e) => {
                (query.finish)(Err(e));
                return Ok(());
            }
        };
        let mut types = HashMap::new();
        let sent = (|| {
            self.cancel(io, |q| q.method == query.method)?;
            let id = self.request(io, query.method, params)?;
            for (offset, name, params) in targets {
                let child = self.request(io, "textDocument/hover", params)?;
                types.insert(child, (offset, name));
            }
            Ok::<_, LspError>(id)
        })();
        let id = match sent {
            Ok(id) => id,
            Err(e) => {
                (query.finish)(Err(e.clone()));
                return Err(e);
            }
        };
        self.state.log(
            LspLogLevel::Request,
            query.method,
            &query.path.to_string_lossy(),
        );
        self.pending.push(Flight {
            query,
            id,
            result: None,
            types,
            inferred: vec![],
        });
        Ok(())
    }

    fn params(&self, q: &Query) -> Result<(Value, Vec<TypeTarget>)> {
        let doc = self
            .docs
            .get(&key(&q.path))
            .ok_or_else(|| protocol("Document is not open"))?;
        let mut params = json!({"textDocument":{"uri":uri(&doc.path)?}});
        let pos = |byte| self.encoding.position(&doc.text, byte);
        let mut targets = vec![];
        match &q.scope {
            Scope::Cursor(byte) | Scope::Rename(byte, _) => params["position"] = pos(*byte)?,
            Scope::Range(range) => {
                if range.start > range.end {
                    return Err(LspError::InvalidRange);
                }
                params["range"] = json!({"start":pos(range.start)?,"end":pos(range.end)?});
                if q.method == "textDocument/inlayHint" && self.config.inlay_type_hints {
                    targets = type_targets(&doc.text, range, &params["textDocument"], pos)?;
                }
            }
        }
        match q.method {
            "textDocument/completion" => params["context"] = json!({"triggerKind":1}),
            "textDocument/references" => params["context"] = json!({"includeDeclaration":true}),
            "textDocument/codeAction" => params["context"] = json!({"diagnostics":[]}),
            _ => {}
        }
        if let Scope::Rename(_, name) = &q.scope {
            params["newName"] = json!(name);
        }
        Ok((params, targets))
    }

    pub(super) fn resolve(&mut self, id: u64, mut msg: Value) {
        let Some(i) = self
            .pending
            .iter()
            .position(|f| f.id == id || f.types.contains_key(&id))
        else {
            return;
        };
        let f = &mut self.pending[i];
        if id == f.id {
            match rpc::result(&mut msg) {
                Ok(value) => f.result = Some(value),
                Err(e) => {
                    let f = self.pending.swap_remove(i);
                    (f.query.finish)(Err(e));
                    return;
                }
            }
        } else if let Some((byte_offset, name)) = f.types.remove(&id)
            && let Some(markdown) = decode::markdown(&msg["result"]["contents"])
            && let Some(signature) = decode::signature_block(&markdown)
            && let Some(ty) = signature
                .strip_prefix(&format!("let {name} = "))
                .and_then(|s| s.strip_suffix(';'))
            && !ty.is_empty()
        {
            f.inferred.push(LspInlayHint {
                byte_offset,
                label: format!(": {ty}"),
                kind: LspInlayKind::Type,
                padding_left: false,
                padding_right: false,
                tooltip: Some(markdown),
            });
        }
        if !f.types.is_empty() {
            return;
        }
        let Some(value) = f.result.take() else { return };
        let f = self.pending.swap_remove(i);
        let result = if let Some(reason) = f.query.cancellation(Instant::now(), false) {
            Err(reason)
        } else if let Some(doc) = self.docs.get(&key(&f.query.path)) {
            Ok(decode::Reply {
                value,
                text: &doc.text,
                encoding: self.encoding,
                docs: &self.docs,
                config: &self.config,
                inferred: f.inferred,
            })
        } else {
            Err(LspError::Cancelled)
        };
        (f.query.finish)(result);
    }
}

// 0.15.14's inlayHint provider emits parameters and package versions only.
// Use its inferred hover signatures for visible let declarations. Bound
// parsing and fan-out even if a caller submits an entire book.
type TypeTarget = (usize, String, Value);
fn type_targets(
    text: &Rope,
    range: &Range<usize>,
    doc: &Value,
    pos: impl Fn(usize) -> Result<Value>,
) -> Result<Vec<TypeTarget>> {
    use typst_syntax::{LinkedNode, SyntaxKind};
    let mut end = range.end.min(range.start.saturating_add(64 * 1024));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let syntax = typst_syntax::parse(&text.slice(range.start..end).to_string());
    let mut stack = vec![LinkedNode::new(&syntax)];
    let mut targets = vec![];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::LetBinding
            && let Some(ident) = node.children().find(|n| n.kind() == SyntaxKind::Ident)
        {
            let byte = range.start + ident.offset();
            let name = ident.get().leaf_text().to_string();
            targets.push((
                byte + name.len(),
                name,
                json!({"textDocument":doc,"position":pos(byte)?}),
            ));
            if targets.len() == 24 {
                break;
            }
        }
        stack.extend(node.children().rev());
    }
    Ok(targets)
}
