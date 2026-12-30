//! Non-blocking Tinymist client. The session owns process, protocol and
//! document state. Callers enqueue immutable Rope snapshots and await typed
//! requests. Dropping a request cancels it. Dropping the last handle stops
//! the session. Check status() for startup and asynchronous transport errors.
mod decode;
mod locate;
mod position;
mod process;
mod request;
mod session;
#[cfg(test)]
mod tests;
mod transport;
mod uri;

pub use crate::contracts::lsp::*;
use crossbeam_channel::{Receiver, Sender, bounded};
use position::Encoding;
pub use request::LspRequest;
use ropey::Rope;
use serde_json::{Value, json};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use uri::uri;

type Result<T> = std::result::Result<T, LspError>;
fn protocol(err: impl ToString) -> LspError {
    LspError::Protocol(err.to_string())
}
fn index(v: &Value) -> Option<usize> {
    v.as_u64()?.try_into().ok()
}

#[derive(Default)]
struct State {
    status: Mutex<LspStatus>,
    pid: AtomicU32,
}
impl State {
    fn set(&self, status: LspStatus) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }
}

#[derive(Clone)]
pub struct LspClient {
    state: Arc<State>,
    commands: Sender<Command>,
    stop: Sender<()>,
    wake: Sender<()>,
}

enum Command {
    Open(PathBuf, Rope),
    Change(PathBuf, Rope),
    Save(PathBuf),
    Close(PathBuf),
    Main(Option<PathBuf>),
    Config(LspConfig),
    Query(Query),
}

enum Scope {
    Cursor(usize),
    Range(Range<usize>),
    Rename(usize, String),
}

type Finish = Box<dyn FnOnce(Result<decode::Reply<'_>>) + Send>;
struct Query {
    method: &'static str,
    path: PathBuf,
    scope: Scope,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
    finish: Finish,
}

impl LspClient {
    /// Spawn off-thread. The workspace root and all document paths must be absolute.
    pub fn start(root: impl Into<PathBuf>, config: LspConfig) -> Self {
        let state = Arc::new(State::default());
        state.set(if config.enabled {
            LspStatus::Starting
        } else {
            LspStatus::Stopped
        });
        let (commands, rx) = bounded(128);
        let (stop, shutdown) = bounded(1);
        let (wake, cancel) = bounded(1);
        let session =
            session::Session::new(root.into(), config, state.clone(), rx, shutdown, cancel);
        if let Err(e) = std::thread::Builder::new()
            .name("tinymist-session".into())
            .spawn(move || session.run())
        {
            state.set(LspStatus::Failed {
                message: e.to_string(),
            });
        }
        Self {
            state,
            commands,
            stop,
            wake,
        }
    }

    pub fn status(&self) -> LspStatus {
        self.state
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn process_id(&self) -> Option<u32> {
        let pid = self.state.pid.load(Ordering::Acquire);
        (pid != 0).then_some(pid)
    }

    fn send(&self, cmd: Command) -> Result<()> {
        self.commands.try_send(cmd).map_err(|e| {
            if e.is_full() {
                LspError::Busy
            } else {
                LspError::Stopped
            }
        })
    }

    pub fn open_document(&self, path: impl Into<PathBuf>, text: impl Into<Rope>) -> Result<()> {
        self.send(Command::Open(path.into(), text.into()))
    }
    /// Full snapshots make it safe to retry with just the latest text on Busy.
    pub fn change_document(&self, path: impl Into<PathBuf>, text: impl Into<Rope>) -> Result<()> {
        self.send(Command::Change(path.into(), text.into()))
    }
    pub fn save_document(&self, path: impl Into<PathBuf>) -> Result<()> {
        self.send(Command::Save(path.into()))
    }
    pub fn close_document(&self, path: impl Into<PathBuf>) -> Result<()> {
        self.send(Command::Close(path.into()))
    }
    pub fn set_main_file(&self, path: Option<PathBuf>) -> Result<()> {
        self.send(Command::Main(path))
    }
    /// Changing executable or re-enabling replays the latest open documents.
    pub fn update_config(&self, config: LspConfig) -> Result<()> {
        self.send(Command::Config(config))
    }
    /// Request a bounded graceful shutdown. Stopped is published after reaping.
    pub fn shutdown(&self) {
        let _ = self.stop.try_send(());
    }

    fn query<T: Send + 'static>(
        &self,
        method: &'static str,
        path: &Path,
        scope: Scope,
        decode: fn(decode::Reply<'_>) -> Result<T>,
    ) -> LspRequest<T> {
        let (request, reply) = request::pair(self.wake.clone());
        let query = Query {
            method,
            path: path.into(),
            scope,
            cancelled: request.cancelled.clone(),
            deadline: Instant::now() + Duration::from_secs(10),
            finish: Box::new(move |result| reply.send(result.and_then(decode))),
        };
        if let Err(error) = self.commands.try_send(Command::Query(query)) {
            let reason = if error.is_full() {
                LspError::Busy
            } else {
                LspError::Stopped
            };
            if let Command::Query(q) = error.into_inner() {
                (q.finish)(Err(reason));
            }
        }
        request
    }
    pub fn complete(&self, path: &Path, byte: usize) -> LspRequest<Vec<LspCompletionItem>> {
        self.query(
            "textDocument/completion",
            path,
            Scope::Cursor(byte),
            decode::completion,
        )
    }
    pub fn hover(&self, path: &Path, byte: usize) -> LspRequest<Option<LspHover>> {
        self.query(
            "textDocument/hover",
            path,
            Scope::Cursor(byte),
            decode::hover,
        )
    }
    pub fn signature_help(&self, path: &Path, byte: usize) -> LspRequest<Option<LspSignatureHelp>> {
        self.query(
            "textDocument/signatureHelp",
            path,
            Scope::Cursor(byte),
            decode::signature,
        )
    }
    /// Request only the visible range. Hints are sorted by byte offset.
    pub fn inlay_hints(&self, path: &Path, range: Range<usize>) -> LspRequest<Vec<LspInlayHint>> {
        self.query(
            "textDocument/inlayHint",
            path,
            Scope::Range(range),
            decode::hints,
        )
    }
    pub fn goto_definition(&self, path: &Path, byte: usize) -> LspRequest<Vec<LspLocation>> {
        self.query(
            "textDocument/definition",
            path,
            Scope::Cursor(byte),
            decode::locations,
        )
    }
    pub fn find_references(&self, path: &Path, byte: usize) -> LspRequest<Vec<LspLocation>> {
        self.query(
            "textDocument/references",
            path,
            Scope::Cursor(byte),
            decode::locations,
        )
    }
    pub fn prepare_rename(&self, path: &Path, byte: usize) -> LspRequest<Option<Range<usize>>> {
        self.query(
            "textDocument/prepareRename",
            path,
            Scope::Cursor(byte),
            decode::prepare,
        )
    }
    pub fn rename(
        &self,
        path: &Path,
        byte: usize,
        name: impl Into<String>,
    ) -> LspRequest<LspWorkspaceEdit> {
        self.query(
            "textDocument/rename",
            path,
            Scope::Rename(byte, name.into()),
            decode::rename,
        )
    }
    pub fn code_actions(&self, path: &Path, range: Range<usize>) -> LspRequest<Vec<LspCodeAction>> {
        self.query(
            "textDocument/codeAction",
            path,
            Scope::Range(range),
            decode::actions,
        )
    }
}
