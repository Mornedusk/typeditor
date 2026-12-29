use super::*;
use typeditor_core::compiler::DependencyKind;
use typeditor_export::engine::ExportEngine;

type Change = (std::ops::Range<usize>, String, Option<u64>);

impl Session {
    pub(super) fn document(
        &self,
        path: PathBuf,
        change: Option<Change>,
        save: bool,
    ) -> gpui::Result<Value> {
        let vfs = &self.engine.vfs;
        if !matches!(
            vfs.inspect_for_editor(&path, media::TEXT_LIMIT)?,
            FileKindCheck::Text { .. }
        ) {
            return Err(invalid("expected editable UTF-8 text").into());
        }
        let id = vfs.file_id(path)?;
        let (rev, src) = vfs.source(id)?;
        if let Some((range, text, expected)) = change {
            if expected.is_some_and(|r| rev.0 != r) {
                return Err(ServiceError::Stale.into());
            }
            if src.text().get(range.clone()).is_none()
                || src
                    .text()
                    .len()
                    .saturating_sub(range.len())
                    .saturating_add(text.len()) as u64
                    > media::TEXT_LIMIT
            {
                return Err(invalid("invalid UTF-8 edit or file too large").into());
            }
            let next = FileRev(rev.0.checked_add(1).ok_or(ServiceError::Stale)?);
            let build_id = vfs.apply_edit(EditTxn {
                id,
                base_rev: rev,
                new_rev: next,
                range_utf8: range,
                inserted: text.into(),
                rope_snapshot: None,
            })?;
            Ok(json!({"rev":next.0,"build_id":build_id}))
        } else if save {
            let saved = vfs.save_async(id)?.recv()??;
            Ok(json!({"rev":saved.0}))
        } else {
            Ok(json!({"rev":rev.0,"text":src.text()}))
        }
    }
    pub(super) fn dependencies(&self) -> gpui::Result<Value> {
        let graph = self
            .engine
            .compiler
            .dependency_graph(self.engine.vfs.build_id())?;
        let ids: HashMap<_, _> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let nodes = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(id, n)| json!({"id":id,"path":n.path,"is_main":n.is_main}))
            .collect::<Vec<_>>();
        let edges = graph
            .edges
            .iter()
            .map(|e| {
                let kind = match e.kind {
                    DependencyKind::Import => "import",
                    DependencyKind::Include => "include",
                    DependencyKind::Bibliography => "bibliography",
                    DependencyKind::Image => "image",
                    DependencyKind::Asset => "asset",
                };
                json!({"from":ids.get(&e.from),"to":ids.get(&e.to),"kind":kind})
            })
            .collect::<Vec<_>>();
        Ok(
            json!({"build_id":graph.build_id,"main":graph.main.and_then(|id|ids.get(&id)),"nodes":nodes,"edges":edges}),
        )
    }
    pub(super) fn click(&mut self, page_1based: u32, x_pt: f64, y_pt: f64) -> gpui::Result<Value> {
        let build_id = self.current().ok_or(ServiceError::NotReady)?.id;
        self.query_id += 1;
        let target = self.engine.compiler.jump_from_click(ClickQuery {
            build_id,
            query_id: self.query_id,
            view_epoch: ViewEpoch(0),
            position: PagePosition {
                page_1based,
                x_pt,
                y_pt,
            },
        })?;
        let target = match target {
            JumpTarget::File {
                path,
                byte_offset,
                line,
                col,
                ..
            } => json!({"kind":"file","file":path,"offset":byte_offset,"line":line,"column":col}),
            JumpTarget::Page {
                page_1based,
                x_pt,
                y_pt,
            } => json!({"kind":"page","page":page_1based,"x_pt":x_pt,"y_pt":y_pt}),
            JumpTarget::Url(url) => json!({"kind":"url","url":url}),
            JumpTarget::None => Value::Null,
        };
        Ok(json!({"build_id":build_id,"target":target}))
    }
    pub(super) fn export(&self, format: &str, output: PathBuf) -> gpui::Result<Value> {
        let p = self.current().ok_or(ServiceError::NotReady)?;
        let snapshot = p
            .last_success
            .as_ref()
            .filter(|s| s.id == p.id)
            .ok_or(ServiceError::NotReady)?;
        if !self.engine.compiler.memory_status().allow_export() {
            return Err(invalid("export paused").into());
        }
        let format = match format {
            "pdf" => ExportFormat::default(),
            "svg" => ExportFormat::Svg,
            "png" => ExportFormat::Png { dpi: 144 },
            _ => return Err(invalid("unsupported export format").into()),
        };
        let request = ExportJobRequest {
            job_id: 1,
            snapshot: snapshot.clone(),
            version: ExportVersion::Current(p.id),
            format,
            range: PageRangeSpec::All,
            output_path: self.engine.vfs.config().root.join(output),
            overwrite: Arc::from([]),
        };
        let engine = ExportEngine::new();
        if !engine.preflight(&request)?.conflicts.is_empty() {
            return Err(invalid("destination exists").into());
        }
        match engine.submit(&request)?.result.recv()? {
            ExportOutcome::Completed { files } => Ok(json!({"files":files,"build_id":p.id})),
            outcome => Err(invalid(&format!("{outcome:?}")).into()),
        }
    }
    pub(super) fn harnesses(&self, detect: bool) -> Value {
        let installations =
            detect.then(|| typeditor_ai::HarnessRegistry::with_builtins().detect_all());
        let rows = self
            .profiles
            .iter()
            .map(|p| {
                let installation = installations
                    .as_ref()
                    .and_then(|v| v.iter().find(|(id, _)| *id == p.adapter_id))
                    .and_then(|(_, entry)| entry.as_ref());
                json!({
                "id":p.id,"name":p.display_name,"adapter":p.adapter_id,"protocol":p.protocol,
                "model":p.default_model,"enabled":p.enabled,"effort":p.effort,"fast":p.fast_mode,
                "installation":installation
                })
            })
            .collect::<Vec<_>>();
        json!({"harnesses":rows})
    }
}
