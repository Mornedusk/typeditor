//! One local, sequential request/response stream. Compilation is a barrier:
//! later queries see the publication requested by the previous command.
use super::*;
mod commands;
use serde::Deserialize;
mod response;
use response::*;
use serde_json::Value;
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
        path: PathBuf,
    },
    EditFile {
        path: PathBuf,
        start: usize,
        end: usize,
        text: String,
        #[serde(default)]
        base_rev: Option<u64>,
    },
    SaveFile {
        path: PathBuf,
    },
    JumpFromClick {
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

struct Session {
    builds: crossbeam_channel::Receiver<()>,
    edits: crossbeam_channel::Receiver<()>,
    engine: project::Engine,
    query_id: u64,
    profiles: Vec<typeditor_ai::HarnessProfile>,
}

impl Session {
    fn open(config: ProjectConfig, settings: &Settings) -> gpui::Result<Self> {
        let engine = project::Engine::open(config, settings)?;
        Ok(Self {
            builds: engine.compiler.subscribe(),
            edits: engine.vfs.subscribe(),
            engine,
            query_id: 0,
            profiles: settings.profiles().to_vec(),
        })
    }
    fn current(&self) -> Option<Arc<BuildPublication>> {
        self.engine
            .compiler
            .latest()
            .filter(|p| p.id == self.engine.vfs.build_id())
    }

    fn status(&self) -> Payload {
        let vfs = &self.engine.vfs;
        let compiler = &self.engine.compiler;
        let status = compiler.status();
        let current = self.current();
        let outcome = current.as_ref().map(|p| match p.outcome {
            CompileOutcome::Success => "success",
            CompileOutcome::Failure => "failure",
        });
        Payload::Status {
            root: vfs.config().root.clone(),
            main: vfs.config().main.clone(),
            build_id: vfs.build_id(),
            sequence: current.as_ref().map(|p| p.sequence),
            outcome,
            running: status.running,
            pending: status.pending,
            pages: current
                .as_ref()
                .and_then(|p| p.last_success.as_ref())
                .map(|s| s.pages.len()),
            diagnostic_count: current.as_ref().map(|p| p.diagnostics.len()),
            compile_ms: current.as_ref().map(|p| p.compile_ms),
            memory: compiler.memory_status().into(),
        }
    }

    fn compile(&self, trigger: BuildTrigger) -> gpui::Result<()> {
        let compiler = &self.engine.compiler;
        let vfs = &self.engine.vfs;
        let (builds, edits) = (&self.builds, &self.edits);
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

    fn execute(&mut self, request: Request) -> gpui::Result<Payload> {
        let vfs = &self.engine.vfs;
        let compiler = &self.engine.compiler;
        Ok(match request {
            Request::Status => self.status(),
            Request::Compile => {
                self.compile(BuildTrigger::Refresh)?;
                self.status()
            }
            Request::Memory => Payload::Memory(compiler.memory_status().into()),
            Request::InspectFile { path } => {
                let path = project::canonical_or_clean(&vfs.config().root.join(path))?;
                vfs.inspect_for_editor(path, media::TEXT_LIMIT)?.into()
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
                        Problem {
                            severity,
                            file: d.file_path.clone(),
                            line: d.line,
                            column: d.col,
                            range: d.byte_range.clone(),
                            message: d.message.clone(),
                            hints: d.hints.iter().map(|hint| hint.message.clone()).collect(),
                        }
                    })
                    .collect();
                Payload::Diagnostics {
                    build_id: p.id,
                    diagnostics: items,
                }
            }
            Request::Outline => {
                let p = self.current().ok_or(ServiceError::NotReady)?;
                let snapshot = project::current_success(&p).ok_or(ServiceError::NotReady)?;
                let entries = snapshot
                    .outline
                    .iter()
                    .map(|o| {
                        let kind = match o.kind {
                            OutlineKind::Heading => "heading",
                            OutlineKind::Figure => "figure",
                            OutlineKind::Table => "table",
                            OutlineKind::Equation => "equation",
                            OutlineKind::Label => "label",
                        };
                        OutlineRow {
                            kind,
                            level: o.level,
                            title: o.title.clone(),
                            page: o.page,
                            file: snapshot.source_map.get(&o.file_id).map(|s| s.path.clone()),
                            offset: o.byte_offset,
                        }
                    })
                    .collect();
                Payload::Outline {
                    build_id: p.id,
                    outline: entries,
                }
            }
            Request::JumpFromCursor { file, offset } => {
                let p = self.current().ok_or(ServiceError::NotReady)?;
                let file = project::canonical_or_clean(&vfs.config().root.join(file))?;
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
                    .map(|p| CursorPosition {
                        page: p.page_1based,
                        x_pt: p.x_pt,
                        y_pt: p.y_pt,
                    })
                    .collect();
                Payload::Positions {
                    build_id: p.id,
                    positions,
                }
            }
            Request::Dependencies => self.dependencies()?,
            Request::ListDir {
                rel_dir,
                include_ignored,
            } => {
                let entries = vfs
                    .list_dir(rel_dir, include_ignored)?
                    .into_iter()
                    .map(|e| Entry {
                        path: e.relative,
                        name: e.name,
                        is_dir: e.is_dir,
                        bytes: e.bytes,
                        ignored: e.ignored,
                    })
                    .collect();
                Payload::Listing { entries }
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
            Request::Quit => Payload::Quit {},
        })
    }
}

pub(super) fn serve(
    config: ProjectConfig,
    settings: &Settings,
    input: impl BufRead,
    mut output: impl Write,
) -> gpui::Result<()> {
    let mut session = Session::open(config, settings)?;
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
        let reply = Response::encode(cmd.as_deref(), result)?;
        writeln!(output, "{reply}")?;
        output.flush()?;
        if quit {
            break;
        }
    }
    Ok(())
}

#[::core::prelude::v1::test]
fn rejects_legacy_request_fields() {
    for line in [
        r#"{"cmd":"read_file","file":"main.typ"}"#,
        r#"{"cmd":"save_file","file":"main.typ"}"#,
        r#"{"cmd":"edit_file","file":"main.typ","start":0,"end":0,"text":""}"#,
        r#"{"cmd":"edit_file","path":"main.typ","start":0,"end":0,"inserted":""}"#,
        r#"{"cmd":"jump_from_click","page_1based":1,"x_pt":10,"y_pt":20}"#,
    ] {
        assert!(serde_json::from_str::<Request>(line).is_err(), "{line}");
    }
}

#[::core::prelude::v1::test]
fn repeated_compiles_reuse_the_same_bounded_receivers() -> gpui::Result<()> {
    let _guard = super::tests::WORKFLOW.lock();
    let temp = super::tests::Temp::new();
    std::fs::write(temp.0.join("main.typ"), "hello")?;
    let session = Session::open(
        ProjectConfig::new(&temp.0, "main.typ"),
        &Settings::default(),
    )?;
    let builds = session.builds.clone();
    let edits = session.edits.clone();
    let mut sequence = 0;
    for _ in 0..6 {
        session.compile(BuildTrigger::Refresh)?;
        let latest = session.current().ok_or(ServiceError::NotReady)?;
        assert!(latest.sequence > sequence);
        sequence = latest.sequence;
        assert!(builds.same_channel(&session.builds) && edits.same_channel(&session.edits));
        assert_eq!((builds.capacity(), edits.capacity()), (Some(1), Some(1)));
    }
    Ok(())
}

#[cfg(any(unix, windows))]
#[::core::prelude::v1::test]
fn invalid_file_identity_fails_only_the_listing_request() -> gpui::Result<()> {
    let _guard = super::tests::WORKFLOW.lock();
    let temp = super::tests::Temp::new();
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    std::fs::write(temp.0.join("main.typ"), "hello")?;
    std::fs::write(temp.0.join("\u{fffd}"), "literal")?;
    let mut session = Session::open(
        ProjectConfig::new(&temp.0, "main.typ"),
        &Settings::default(),
    )?;
    let mut listing = session.execute(Request::ListDir {
        rel_dir: PathBuf::new(),
        include_ignored: false,
    })?;
    // APFS rejects malformed UTF-8 filenames at creation. Exercise the native
    // path serializer alongside a real U+FFFD entry without requiring one on disk.
    let Payload::Listing { entries } = &mut listing else {
        panic!("expected a directory listing");
    };
    entries.push(Entry {
        path: name.into(),
        name: "\u{fffd}".into(),
        is_dir: false,
        bytes: 0,
        ignored: false,
    });
    let replies: [Value; 2] = [
        serde_json::from_str(&Response::encode(Some("list_dir"), Ok(listing))?)?,
        serde_json::from_str(&Response::encode(
            Some("status"),
            session.execute(Request::Status),
        )?)?,
    ];
    assert_eq!(replies[0]["cmd"], "list_dir");
    assert_eq!(replies[0]["ok"], false);
    assert!(
        replies[0]["error"]
            .as_str()
            .is_some_and(|s| s.contains("UTF-8"))
    );
    assert!(replies[0].get("entries").is_none());
    assert_eq!(replies[1]["cmd"], "status");
    assert_eq!(replies[1]["ok"], true);
    Ok(())
}
