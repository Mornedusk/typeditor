use super::*;

enum Plan {
    Single(Value),
    Types(Vec<TypeTarget>),
}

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
            let cancel = |id| io.notify("$/cancelRequest", json!({"id":id}));
            match f.requests {
                Requests::Single(id) => cancel(id)?,
                Requests::Types { pending, .. } => pending.into_keys().try_for_each(cancel)?,
            }
        }
        Ok(())
    }

    pub(super) fn submit(&mut self, io: &Transport, mut query: Query) -> Result<()> {
        if let Some(reason) = query.cancellation(Instant::now(), false) {
            (query.finish)(Err(reason));
            return Ok(());
        }
        query.path = key(&query.path);
        let plan = match self.params(&query) {
            Ok(p) => p,
            Err(e) => {
                (query.finish)(Err(e));
                return Ok(());
            }
        };
        match self.dispatch_plan(io, &query, plan) {
            Ok(Some(requests)) => self.pending.push(Flight { query, requests }),
            Ok(None) => self.finish(query, Value::Null, vec![]),
            Err(error) => {
                (query.finish)(Err(error.clone()));
                return Err(error);
            }
        }
        Ok(())
    }

    fn dispatch_plan(
        &mut self,
        io: &Transport,
        query: &Query,
        plan: Plan,
    ) -> Result<Option<Requests>> {
        self.cancel(io, |q| q.method == query.method && q.path == query.path)?;
        self.state.log(
            LspLogLevel::Request,
            query.method,
            &query.path.to_string_lossy(),
        );
        let requests = match plan {
            Plan::Single(params) => Requests::Single(self.request(io, query.method, params)?),
            Plan::Types(targets) => {
                if targets.is_empty() {
                    return Ok(None);
                }
                let mut pending = HashMap::with_capacity(targets.len());
                for (offset, name, params) in targets {
                    let id = self.request(io, "textDocument/hover", params)?;
                    pending.insert(id, (offset, name));
                }
                Requests::Types {
                    pending,
                    inferred: vec![],
                }
            }
        };
        Ok(Some(requests))
    }

    fn params(&self, q: &Query) -> Result<Plan> {
        let doc = self
            .docs
            .get(&q.path)
            .ok_or_else(|| protocol("Document is not open"))?;
        let mut params = json!({"textDocument":{"uri":uri(&doc.path)?}});
        let pos = |byte| self.encoding.position(&doc.text, byte);
        match &q.scope {
            Scope::Cursor(byte) | Scope::Rename(byte, _) => params["position"] = pos(*byte)?,
            Scope::Range(range) => {
                if range.start > range.end {
                    return Err(LspError::InvalidRange);
                }
                params["range"] = json!({"start":pos(range.start)?,"end":pos(range.end)?});
                if q.method == INFERRED_TYPES {
                    return Ok(Plan::Types(if self.config.inlay_type_hints {
                        type_targets(&doc.text, range, &params["textDocument"], pos)?
                    } else {
                        vec![]
                    }));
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
        Ok(Plan::Single(params))
    }

    pub(super) fn resolve(&mut self, id: u64, mut msg: Value) {
        let Some(i) = self.pending.iter().position(|f| match &f.requests {
            Requests::Single(request) => *request == id,
            Requests::Types { pending, .. } => pending.contains_key(&id),
        }) else {
            return;
        };
        if let Requests::Types { pending, inferred } = &mut self.pending[i].requests {
            if let Some((byte_offset, name)) = pending.remove(&id)
                && let Some(markdown) = decode::markdown(&msg["result"]["contents"])
                && let Some(signature) = decode::signature_block(&markdown)
                && let Some(ty) = signature
                    .strip_prefix(&format!("let {name} = "))
                    .and_then(|s| s.strip_suffix(';'))
                && !ty.is_empty()
            {
                inferred.push(LspInlayHint {
                    byte_offset,
                    label: format!(": {ty}"),
                    kind: LspInlayKind::Type,
                    padding_left: false,
                    padding_right: false,
                    tooltip: Some(markdown),
                });
            }
            if !pending.is_empty() {
                return;
            }
        }
        let Flight { query, requests } = self.pending.swap_remove(i);
        match requests {
            Requests::Single(_) => match rpc::result(&mut msg) {
                Ok(value) => self.finish(query, value, vec![]),
                Err(error) => (query.finish)(Err(error)),
            },
            Requests::Types { inferred, .. } => self.finish(query, Value::Null, inferred),
        }
    }

    fn finish(&self, query: Query, value: Value, inferred: Vec<LspInlayHint>) {
        let result = if let Some(reason) = query.cancellation(Instant::now(), false) {
            Err(reason)
        } else if let Some(doc) = self.docs.get(&query.path) {
            Ok(decode::Reply {
                value,
                text: &doc.text,
                encoding: self.encoding,
                docs: &self.docs,
                config: &self.config,
                inferred,
            })
        } else {
            Err(LspError::Cancelled)
        };
        (query.finish)(result);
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
