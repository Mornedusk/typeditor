//! One local, sequential request/response stream. Compilation is a barrier:
//! later queries see the publication requested by the previous command.
use super::*;
mod commands;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use typeditor_core::vfs::FileKindCheck;

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    Compile,
    Outline,
    Diagnostics,
    Memory,
    InspectFile {
        path: PathBuf,
    },
    JumpFromCursor {
        file: PathBuf,
        offset: usize,
    },
    Dependencies,
    ListDir {
        #[serde(default)]
        rel_dir: PathBuf,
        #[serde(default)]
        include_ignored: bool,
    },
    ReadFile {
        #[serde(alias = "file")]
        path: PathBuf,
    },
    EditFile {
        #[serde(alias = "file")]
        path: PathBuf,
        start: usize,
        end: usize,
        #[serde(alias = "inserted")]
        text: String,
        #[serde(default)]
        base_rev: Option<u64>,
    },
    SaveFile {
        #[serde(alias = "file")]
        path: PathBuf,
    },
    JumpFromClick {
        #[serde(alias = "page_1based")]
        page: u32,
        x_pt: f64,
        y_pt: f64,
    },
    Export {
        format: String,
        output: PathBuf,
    },
    Harnesses {
        #[serde(default)]
        detect: bool,
    },
    Quit,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn memory(m: MemoryStatus) -> Value {
    json!({"rss_bytes":m.rss_bytes,"pressure":match m.pressure {
        Pressure::Normal=>"normal",Pressure::Warning=>"warning",Pressure::Critical=>"critical",
    },"compile_paused":m.compile_paused,"allow_export":m.allow_export()})
}

fn describe(check: FileKindCheck) -> Value {
    match check {
        FileKindCheck::Text { bytes } => json!({"kind":"text","bytes":bytes}),
        FileKindCheck::Binary { bytes } => json!({"kind":"binary","bytes":bytes}),
        FileKindCheck::TooLarge { bytes, limit } => {
            json!({"kind":"too_large","bytes":bytes,"limit":limit})
        }
    }
}

struct Session {
    engine: project::Engine,
    query_id: u64,
    profiles: Vec<typeditor_ai::HarnessProfile>,
}

impl Session {
    fn current(&self) -> Option<Arc<BuildPublication>> {
        self.engine
            .compiler
            .latest()
            .filter(|p| p.id == self.engine.vfs.build_id())
    }

    fn status(&self) -> Value {
        let vfs = &self.engine.vfs;
        let compiler = &self.engine.compiler;
        let status = compiler.status();
        let current = self.current();
        let outcome = current.as_ref().map(|p| match p.outcome {
            CompileOutcome::Success => "success",
            CompileOutcome::Failure => "failure",
        });
        json!({
            "root":vfs.config().root.to_string_lossy(),"main":vfs.config().main.to_string_lossy(),
            "build_id":vfs.build_id(),"sequence":current.as_ref().map(|p|p.sequence),
            "outcome":outcome,"running":status.running,"pending":status.pending,
            "pages":current.as_ref().and_then(|p|p.last_success.as_ref()).map(|s|s.pages.len()),
            "diagnostic_count":current.as_ref().map(|p|p.diagnostics.len()),
            "compile_ms":current.as_ref().map(|p|p.compile_ms),
            "memory":memory(compiler.memory_status())
        })
    }

    fn compile(&self, trigger: BuildTrigger) -> gpui::Result<()> {
        let compiler = &self.engine.compiler;
        let vfs = &self.engine.vfs;
        let builds = compiler.subscribe();
        let edits = vfs.subscribe();
        let deadline = Instant::now() + Duration::from_secs(120);
        // The native watcher batches events. Reconcile known sources before
        // explicit builds so a write followed immediately by compile is atomic
        // from the client's perspective.
        let mut id = if trigger == BuildTrigger::Refresh {
            vfs.rescan()
        } else {
            vfs.build_id()
        };
        let previous = compiler.latest().map_or(0, |p| p.sequence);
        compiler.request(id, trigger)?;
        loop {
            let wanted = vfs.build_id();
            if wanted != id {
                id = wanted;
                compiler.request(id, trigger)?;
            }
            if compiler
                .latest()
                .is_some_and(|p| p.id == id && p.sequence > previous)
            {
                return Ok(());
            }
            // A paused initial build must leave the control channel available
            // for memory, status and explicit one-shot Refresh requests.
            if trigger != BuildTrigger::Refresh
                && compiler.memory_status().compile_paused
                && compiler.status().running.is_none()
            {
                return Ok(());
            }
            let wait = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
            crossbeam_channel::select! {
                recv(builds)->r=>r?,
                recv(edits)->r=>r?,
                default(wait)=>return Err(io::Error::from(io::ErrorKind::TimedOut).into()),
            }
        }
    }

    fn execute(&mut self, request: Request) -> gpui::Result<Value> {
        let vfs = &self.engine.vfs;
        let compiler = &self.engine.compiler;
        Ok(match request {
            Request::Status => self.status(),
            Request::Compile => {
                self.compile(BuildTrigger::Refresh)?;
                self.status()
            }
            Request::Memory => memory(compiler.memory_status()),
            Request::InspectFile { path } => {
                describe(vfs.inspect_for_editor(path, media::TEXT_LIMIT)?)
            }
            Request::Diagnostics => {
                let p = self.current().ok_or(ServiceError::NotReady)?;
                let items = p
                    .diagnostics
                    .iter()
                    .map(|d| {
                        let severity = match d.severity {
                            Severity::Error => "error",
                            Severity::Warning => "warning",
                            Severity::Info => "info",
                        };
                        json!({
                            "severity": severity,
                            "file": d.file_path.as_ref().map(|path| path.to_string_lossy()),
                            "line": d.line, "column": d.col, "range": d.byte_range,
                            "message": d.message,
                            "hints": d.hints.iter().map(|hint| &hint.message).collect::<Vec<_>>()
                        })
                    })
                    .collect::<Vec<_>>();
                json!({"build_id":p.id,"diagnostics":items})
            }
            Request::Outline => {
                let p = self.current().ok_or(ServiceError::NotReady)?;
                let snapshot = p
                    .last_success
                    .as_ref()
                    .filter(|s| s.id == p.id)
                    .ok_or(ServiceError::NotReady)?;
                let entries = snapshot.outline.iter().map(|o| {
                    let kind = match o.kind {
                        OutlineKind::Heading => "heading",
                        OutlineKind::Figure => "figure",
                        OutlineKind::Table => "table",
                        OutlineKind::Equation => "equation",
                        OutlineKind::Label => "label",
                    };
                    json!({
                        "kind": kind, "level": o.level, "title": o.title, "page": o.page,
                        "file": snapshot.source_map.get(&o.file_id).map(|s| s.path.to_string_lossy()),
                        "offset": o.byte_offset
                    })
                }).collect::<Vec<_>>();
                json!({"build_id":p.id,"outline":entries})
            }
            Request::JumpFromCursor { file, offset } => {
                let p = self.current().ok_or(ServiceError::NotReady)?;
                if !matches!(
                    vfs.inspect_for_editor(&file, media::TEXT_LIMIT)?,
                    FileKindCheck::Text { .. }
                ) {
                    return Err(
                        invalid("expected a text source within the editor size limit").into(),
                    );
                }
                let file_id = vfs.file_id(file)?;
                let (rev, source) = vfs.source(file_id)?;
                if !source.text().is_char_boundary(offset) {
                    return Err(invalid("offset must be a valid UTF-8 byte boundary").into());
                }
                self.query_id += 1;
                let positions = compiler.jump_from_cursor(CursorQuery {
                    build_id: p.id,
                    query_id: self.query_id,
                    file_id,
                    rev,
                    byte_offset: offset,
                })?;
                if vfs.build_id() != p.id || vfs.revision(file_id) != Some(rev) {
                    return Err(ServiceError::Stale.into());
                }
                let positions = positions
                    .iter()
                    .map(|pos| {
                        json!({
                            "page":pos.page_1based,"x_pt":pos.x_pt,"y_pt":pos.y_pt
                        })
                    })
                    .collect::<Vec<_>>();
                json!({"build_id":p.id,"positions":positions})
            }
            Request::Dependencies => self.dependencies()?,
            Request::ListDir {
                rel_dir,
                include_ignored,
            } => {
                let entries=vfs.list_dir(rel_dir,include_ignored)?.into_iter().map(|e|json!({"path":e.relative,"name":e.name,"is_dir":e.is_dir,"bytes":e.bytes,"ignored":e.ignored})).collect::<Vec<_>>();
                json!({"entries":entries})
            }
            Request::ReadFile { path } => self.document(path, None, false)?,
            Request::EditFile {
                path,
                start,
                end,
                text,
                base_rev,
            } => self.document(path, Some((start..end, text, base_rev)), false)?,
            Request::SaveFile { path } => self.document(path, None, true)?,
            Request::JumpFromClick { page, x_pt, y_pt } => self.click(page, x_pt, y_pt)?,
            Request::Export { format, output } => self.export(&format, output)?,
            Request::Harnesses { detect } => self.harnesses(detect),
            Request::Quit => json!({}),
        })
    }
}

pub(super) fn serve(
    config: ProjectConfig,
    settings: &Settings,
    input: impl BufRead,
    mut output: impl Write,
) -> gpui::Result<()> {
    let session = project::Engine::open(config, settings)?;
    let mut session = Session {
        engine: session,
        query_id: 0,
        profiles: settings.profiles().to_vec(),
    };
    session.compile(BuildTrigger::Initial)?;
    for line in input.lines() {
        let line = line?;
        let line = line.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(line);
        let cmd = parsed
            .as_ref()
            .ok()
            .and_then(|v| v.get("cmd"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut quit = false;
        let result = match parsed.and_then(serde_json::from_value::<Request>) {
            Ok(request) => {
                quit = matches!(request, Request::Quit);
                session.execute(request)
            }
            Err(e) => Err(e.into()),
        };
        let mut reply = match result {
            Ok(mut value) => {
                value["ok"] = true.into();
                value
            }
            Err(error) => json!({"ok":false,"error":error.to_string()}),
        };
        reply["cmd"] = json!(cmd);
        serde_json::to_writer(&mut output, &reply)?;
        output.write_all(b"\n")?;
        output.flush()?;
        if quit {
            break;
        }
    }
    Ok(())
}
