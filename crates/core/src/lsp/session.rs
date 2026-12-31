use super::*;
use crate::paths::key;
use crossbeam_channel::{never, select_biased};
use std::collections::HashMap;
use transport::Transport;

mod queries;
mod rpc;
mod sync;
use sync::SyncKind;

pub(super) struct Document {
    pub path: PathBuf,
    pub text: Rope,
    pub version: i64,
}

struct Flight {
    query: Query,
    requests: Requests,
}

enum Requests {
    Single(u64),
    Types {
        pending: HashMap<u64, (usize, String)>,
        inferred: Vec<LspInlayHint>,
    },
}

pub(super) struct Session {
    root: PathBuf,
    main: Option<PathBuf>,
    config: LspConfig,
    state: Arc<State>,
    commands: Receiver<Command>,
    stop: Receiver<()>,
    wake: Receiver<()>,
    docs: HashMap<PathBuf, Document>,
    encoding: Encoding,
    sync: SyncKind,
    next_id: u64,
    pending: Vec<Flight>,
}

impl Session {
    pub fn new(
        root: PathBuf,
        config: LspConfig,
        state: Arc<State>,
        commands: Receiver<Command>,
        stop: Receiver<()>,
        wake: Receiver<()>,
    ) -> Self {
        Self {
            root: crate::paths::normal(&root),
            config,
            state,
            commands,
            stop,
            wake,
            main: None,
            docs: HashMap::new(),
            encoding: Encoding::default(),
            sync: SyncKind::None,
            next_id: 0,
            pending: vec![],
        }
    }

    pub fn run(mut self) {
        loop {
            let status = if self.config.enabled {
                self.state.set(LspStatus::Starting);
                match self.connect() {
                    Ok(true) => break,
                    Ok(false) => continue,
                    Err(status) => status,
                }
            } else {
                LspStatus::Stopped
            };
            self.state.set(status);
            // Keep snapshots while disabled or failed until an explicit retry.
            loop {
                select_biased! {
                    recv(self.stop) -> _ => return self.state.set(LspStatus::Stopped),
                    recv(self.commands) -> cmd => match cmd {
                        Err(_) => return,
                        Ok(Command::Config(config)) => {
                            self.configure(config);
                            break;
                        }
                        Ok(Command::Restart) => {
                            self.restart();
                            break;
                        }
                        Ok(Command::Query(q)) => (q.finish)(Err(LspError::Stopped)),
                        Ok(cmd) => { let _ = self.document(cmd, None); }
                    },
                }
            }
        }
        self.state.set(LspStatus::Stopped);
    }

    fn configure(&mut self, config: LspConfig) {
        self.config = config;
        self.state.log(
            LspLogLevel::Notification,
            "workspace/didChangeConfiguration",
            &format!(
                "enabled={}, systemFonts={}, fontPaths={}",
                self.config.enabled,
                self.config.system_fonts,
                self.config.font_paths.len()
            ),
        );
    }

    fn restart(&self) {
        let detail = if self.config.enabled {
            self.state.set(LspStatus::Starting);
            "Restarting Tinymist"
        } else {
            "Tinymist disabled"
        };
        self.state.log(LspLogLevel::Lifecycle, "restart", detail);
    }

    fn connect(&mut self) -> std::result::Result<bool, LspStatus> {
        let path = locate::locate(&self.config)?;
        let (process, io) =
            transport::start(&path, &self.root, self.state.clone()).map_err(|e| {
                LspStatus::Unavailable {
                    reason: format!("{}: {e}", path.display()),
                }
            })?;
        self.serve_child(process, &io)
    }

    fn serve_child(
        &mut self,
        process: process::Process,
        io: &Transport,
    ) -> std::result::Result<bool, LspStatus> {
        self.state.process(Some(process.child.id()));
        let result = self.serve(io);
        drop(process);
        self.state.process(None);
        for f in self.pending.drain(..) {
            (f.query.finish)(Err(LspError::Stopped));
        }
        result
    }

    fn serve(&mut self, io: &Transport) -> std::result::Result<bool, LspStatus> {
        let failed = |e: LspError| LspStatus::Failed {
            message: e.to_string(),
        };
        let init = match self.initialize(io) {
            Ok(init) => init,
            Err(LspError::Stopped) => return Ok(true),
            Err(e) => return Err(failed(e)),
        };
        let info = &init["serverInfo"];
        let version = info["version"].as_str().unwrap_or_default();
        let (compatible, expected) = if locate::explicit_path(&self.config).is_some() {
            let patch = version.strip_prefix("0.15.");
            (patch.is_some_and(|n| n.parse::<u32>().is_ok()), "0.15.x")
        } else {
            (
                version == BUNDLED_TINYMIST_VERSION,
                BUNDLED_TINYMIST_VERSION,
            )
        };
        if info["name"] != "tinymist" || !compatible {
            self.shutdown(io);
            return Err(LspStatus::Unavailable {
                reason: format!("Expected Tinymist {expected}, received {info}"),
            });
        }
        let capabilities = &init["capabilities"];
        self.sync = SyncKind::parse(&capabilities["textDocumentSync"]);
        self.encoding = match capabilities["positionEncoding"].as_str() {
            Some("utf-8") => Encoding::Utf8,
            None | Some("utf-16") => Encoding::Utf16,
            Some(s) => {
                return Err(failed(protocol(format!(
                    "Unsupported position encoding {s}"
                ))));
            }
        };
        io.notify("initialized", json!({})).map_err(failed)?;
        // Tinymist may resolve imports as soon as it sees the main file.
        // Install unsaved dependencies first, independent of HashMap order.
        let main = self.main.as_deref().map(key);
        for (path, doc) in &self.docs {
            if Some(path) == main.as_ref() {
                continue;
            }
            io.open(doc, &self.state).map_err(failed)?;
        }
        if let Some(doc) = main.as_ref().and_then(|path| self.docs.get(path)) {
            io.open(doc, &self.state).map_err(failed)?;
        }
        if self.main.is_some() {
            self.pin(io).map_err(failed)?;
        }
        self.state.set(LspStatus::Ready {
            version: version.to_owned(),
        });
        let stop = self.dispatch(io).map_err(failed)?;
        self.shutdown(io);
        Ok(stop)
    }

    fn dispatch(&mut self, io: &Transport) -> Result<bool> {
        loop {
            self.cancel(io, |_| false)?;
            let timeout = self
                .pending
                .iter()
                .map(|f| f.query.deadline)
                .min()
                .map(crossbeam_channel::at)
                .unwrap_or_else(never);
            select_biased! {
                recv(self.stop) -> _ => return Ok(true),
                recv(timeout) -> _ => continue,
                recv(self.wake) -> _ => continue,
                recv(self.commands) -> cmd => match cmd {
                    Err(_) => return Ok(true),
                    Ok(Command::Query(q)) => self.submit(io, q)?,
                    Ok(Command::Restart) => {
                        self.restart();
                        return Ok(false);
                    }
                    Ok(Command::Config(config)) => {
                        let restart = !config.enabled || self.config.override_path != config.override_path;
                        self.configure(config);
                        if restart { return Ok(false); }
                        self.cancel(io, |_| true)?;
                        io.notify("workspace/didChangeConfiguration",
                            json!({"settings": {"tinymist": self.options()}}))?;
                    }
                    Ok(cmd) => {
                        match &cmd {
                            Command::Open(path, _) | Command::Change(path, _) | Command::Close(path) => {
                                let path = key(path);
                                self.cancel(io, |q| q.path == path)?;
                            }
                            Command::Main(_) => self.cancel(io, |_| true)?,
                            _ => {}
                        }
                        self.document(cmd, Some(io))?;
                    }
                },
                recv(io.incoming) -> frame => {
                    let msg = frame.map_err(protocol)?.map_err(protocol)?;
                    if let Some(id) = self.response_id(io, &msg)? {
                        self.resolve(id, msg);
                    }
                },
            }
        }
    }

    fn document(&mut self, cmd: Command, io: Option<&Transport>) -> Result<()> {
        match cmd {
            Command::Open(path, text) | Command::Change(path, text) => {
                let k = key(&path);
                if let Some(doc) = self.docs.get_mut(&k) {
                    // Retain the latest snapshot even if enqueueing fails. A
                    // reconnect replays it with didOpen before the next edit.
                    let previous = std::mem::replace(&mut doc.text, text);
                    if let Some(io) = io
                        && let Some(change) = self.sync.change(&previous, &doc.text, self.encoding)
                    {
                        // Versioned workspace edits must match the last
                        // notification, including after a duplicate snapshot.
                        doc.version += 1;
                        let mut params = json!({
                            "textDocument":{"uri":uri(&doc.path)?,"version":doc.version}
                        });
                        params["contentChanges"] = Value::Array(vec![change]);
                        io.notify("textDocument/didChange", params)?;
                    }
                } else {
                    let count = self.docs.len() + 1;
                    let doc = self.docs.entry(k).or_insert(Document {
                        path: crate::paths::normal(&path),
                        text,
                        version: 1,
                    });
                    self.state.documents(count, &self.main);
                    if let Some(io) = io {
                        io.open(doc, &self.state)?;
                    }
                }
            }
            Command::Close(path) => {
                if let Some(doc) = self.docs.remove(&key(&path)) {
                    self.state.documents(self.docs.len(), &self.main);
                    let Some(io) = io else { return Ok(()) };
                    io.notify(
                        "textDocument/didClose",
                        json!({"textDocument":{"uri":uri(&doc.path)?}}),
                    )?;
                    self.state.log(
                        LspLogLevel::Notification,
                        "textDocument/didClose",
                        &doc.path.to_string_lossy(),
                    );
                }
            }
            Command::Save(path) => {
                if let Some(io) = io
                    && let Some(doc) = self.docs.get(&key(&path))
                {
                    io.notify(
                        "textDocument/didSave",
                        json!({"textDocument":{"uri":uri(&doc.path)?}}),
                    )?;
                    self.state.log(
                        LspLogLevel::Notification,
                        "textDocument/didSave",
                        &doc.path.to_string_lossy(),
                    );
                }
            }
            Command::Main(path) => {
                self.main = path.as_deref().map(crate::paths::normal);
                self.state.documents(self.docs.len(), &self.main);
                if let Some(io) = io {
                    self.pin(io)?;
                }
            }
            Command::Config(_) | Command::Query(_) | Command::Restart => unreachable!(),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
