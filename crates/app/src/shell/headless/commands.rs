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
    ) -> gpui::Result<Payload> {
        let vfs = &self.engine.vfs;
        let path = project::canonical_or_clean(&vfs.config().root.join(path))?;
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
            Ok(Payload::Edited {
                rev: next.0,
                build_id,
            })
        } else if save {
            let saved = vfs.save_async(id)?.recv()??;
            Ok(Payload::Saved { rev: saved.0 })
        } else {
            Ok(Payload::Read {
                rev: rev.0,
                text: src.text().to_owned(),
            })
        }
    }
    pub(super) fn dependencies(&self) -> gpui::Result<Payload> {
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
            .map(|(id, n)| Node {
                id,
                path: n.path.clone(),
                is_main: n.is_main,
            })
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
                Edge {
                    from: ids.get(&e.from).copied(),
                    to: ids.get(&e.to).copied(),
                    kind,
                }
            })
            .collect::<Vec<_>>();
        Ok(Payload::Dependencies {
            build_id: graph.build_id,
            main: graph.main.and_then(|id| ids.get(&id).copied()),
            nodes,
            edges,
        })
    }
    pub(super) fn click(
        &mut self,
        page_1based: u32,
        x_pt: f64,
        y_pt: f64,
    ) -> gpui::Result<Payload> {
        let current = self.current().ok_or(ServiceError::NotReady)?;
        let build_id = current.id;
        let sequence = current
            .last_success
            .as_ref()
            .filter(|snapshot| snapshot.id == build_id)
            .ok_or(ServiceError::NotReady)?
            .sequence;
        self.query_id += 1;
        let target = self.engine.compiler.jump_from_click(ClickQuery {
            build_id,
            sequence,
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
            } => Some(Target::File {
                file: path,
                offset: byte_offset,
                line,
                column: col,
            }),
            JumpTarget::Page {
                page_1based,
                x_pt,
                y_pt,
            } => Some(Target::Page {
                page: page_1based,
                x_pt,
                y_pt,
            }),
            JumpTarget::Url(url) => Some(Target::Url { url }),
            JumpTarget::None => None,
        };
        Ok(Payload::Jump { build_id, target })
    }
    pub(super) fn export(&self, format: &str, output: PathBuf) -> gpui::Result<Payload> {
        let p = self.current().ok_or(ServiceError::NotReady)?;
        let snapshot = project::current_success(&p).ok_or(ServiceError::NotReady)?;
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
            version: ExportVersion::Current {
                id: p.id,
                sequence: p.sequence,
            },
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
            ExportOutcome::Completed { files } => Ok(Payload::Export {
                build_id: p.id,
                files,
            }),
            outcome => Err(invalid(&format!("{outcome:?}")).into()),
        }
    }
    pub(super) fn harnesses(&self, detect: bool) -> Payload {
        let registry = typeditor_ai::HarnessRegistry::with_builtins();
        let rows = self
            .profiles
            .iter()
            .map(|p| {
                let installation = registry
                    .get(&p.adapter_id)
                    .filter(|_| detect && p.enabled)
                    .and_then(|adapter| adapter.detect())
                    .map(|entry| Installation {
                        executable_path: entry.executable_path,
                        version: entry.version,
                        source: crate::shell::chat::ai_text::installation_source(
                            true,
                            entry.source,
                        )
                        .to_owned(),
                    });
                Harness {
                    id: p.id.clone(),
                    name: p.display_name.clone(),
                    adapter: p.adapter_id.clone(),
                    protocol: p.protocol,
                    model: p.default_model.clone(),
                    enabled: p.enabled,
                    effort: p.effort,
                    fast: p.fast_mode,
                    installation,
                }
            })
            .collect();
        Payload::Harnesses { harnesses: rows }
    }
}
