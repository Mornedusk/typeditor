//! Only the worker owns a session's subprocess and mutable protocol state.
mod acp;
mod codex_app_server;
mod edits;
mod jsonrpc;
mod raw_cli;
mod tools;

use super::{probe, process};
use crate::{
    ChatContextItem, HarnessAdapter, HarnessProfile, LiveSession, ProtocolKind, QuoteAnchor,
    QuoteRole, SessionCommand as Cmd, SessionEvent as Event,
};
use std::{
    collections::VecDeque,
    fmt::Write as _,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_millis(8);
const CHUNK: usize = 8192;

#[derive(Debug)]
enum Fault {
    Stop,
    Exit(ExitStatus),
    Local(&'static str),
}
impl From<io::Error> for Fault {
    fn from(_: io::Error) -> Self {
        Self::Local("助手通信中断。")
    }
}
type Result<T> = std::result::Result<T, Fault>;
const INVALID: Fault = Fault::Local("助手协议响应无效。");

pub(super) fn open(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
    root: PathBuf,
    args: &[&str],
) -> std::result::Result<LiveSession, String> {
    if !profile.enabled {
        return Err("助手已禁用。".into());
    }
    if !adapter
        .capabilities()
        .supported_protocols
        .contains(&profile.protocol)
    {
        return Err("此助手不支持所选协议。".into());
    }
    let path = probe::resolve_executable(adapter, profile).ok_or("找不到助手程序。")?;
    let root = std::path::absolute(&root).map_err(|_| "项目目录无效。")?;
    let cwd = profile.working_dir.as_ref().unwrap_or(&root);
    if !cwd.is_dir() || !root.is_dir() {
        return Err("工作目录不存在。".into());
    }
    let mut cmd = Command::new(path);
    cmd.args(args)
        .args(&profile.extra_args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let kind = profile.protocol;
    let name = profile.display_name.clone();
    let (commands, incoming) = mpsc::sync_channel(32);
    let (events, receiver) = mpsc::sync_channel(128);
    let flag = Arc::new(AtomicBool::new(false));
    let session = LiveSession::new(commands, receiver, flag.clone());
    let mut ui = Ui {
        incoming,
        events,
        flag,
        pid: session.pid.clone(),
        queued: VecDeque::new(),
        batch: None,
        last: Instant::now(),
    };
    thread::Builder::new()
        .name("harness-session".into())
        .spawn(move || {
            let result = match kind {
                ProtocolKind::Cli => raw_cli::run(&mut cmd, &mut ui, name),
                ProtocolKind::Acp => jsonrpc::run(&mut cmd, &mut ui, root, acp::Acp::new(name)),
                ProtocolKind::AppServerJsonl => {
                    jsonrpc::run(&mut cmd, &mut ui, root, codex_app_server::Codex::default())
                }
            };
            if let Err(fault) = result {
                let _ = ui.report(fault);
            }
            let _ = ui.events.try_send(Event::Disconnected(None));
        })
        .map_err(|_| "无法启动助手会话线程。")?;
    Ok(session)
}

struct Ui {
    incoming: Receiver<Cmd>,
    events: SyncSender<Event>,
    flag: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
    queued: VecDeque<Cmd>,
    batch: Option<Event>,
    last: Instant,
}
impl Ui {
    fn command_error(&mut self, option_id: Option<String>, message: &'static str) -> Result<()> {
        self.emit(Event::CommandError {
            option_id,
            message: message.into(),
        })
    }
    fn rejected(&mut self, cmd: Cmd, message: &'static str) -> Result<()> {
        let option_id = match cmd {
            Cmd::SetConfigOption { option_id, .. } => Some(option_id),
            _ => None,
        };
        self.command_error(option_id, message)
    }
    fn report(&mut self, fault: Fault) -> Result<()> {
        let message = match fault {
            Fault::Stop => return Err(Fault::Stop),
            Fault::Local(reason) => reason.into(),
            Fault::Exit(exit) => match exit.code() {
                Some(code) => format!("助手进程退出（退出码 {code}）。"),
                None => "助手进程异常终止。".into(),
            },
        };
        self.emit(Event::Error(message))
    }

    fn receive(&mut self) -> Result<Option<Cmd>> {
        match self.incoming.try_recv() {
            Ok(Cmd::Shutdown) | Err(TryRecvError::Disconnected) => Err(Fault::Stop),
            Ok(Cmd::CancelTurn) => {
                self.flag.store(false, Ordering::SeqCst);
                Ok(Some(Cmd::CancelTurn))
            }
            Ok(cmd) => Ok(Some(cmd)),
            Err(TryRecvError::Empty) => Ok(self
                .flag
                .swap(false, Ordering::SeqCst)
                .then_some(Cmd::CancelTurn)),
        }
    }
    fn next(&mut self) -> Result<Option<Cmd>> {
        if let Some(cmd) = self.queued.pop_front() {
            Ok(Some(cmd))
        } else {
            self.receive()
        }
    }
    // While backpressured keep polling the control plane, including explicit
    // Shutdown. Never let UI commands grow into a second unbounded queue.
    fn send(&mut self, mut event: Event) -> Result<()> {
        loop {
            match self.events.try_send(event) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(Fault::Stop),
                Err(TrySendError::Full(e)) => event = e,
            }
            if let Some(cmd) = self.receive()? {
                if self.queued.len() >= 32 {
                    return Err(Fault::Stop);
                }
                self.queued.push_back(cmd);
            }
            if self.queued.contains(&Cmd::CancelTurn)
                && matches!(
                    event,
                    Event::TextDelta(_)
                        | Event::ThinkingDelta(_)
                        | Event::ToolActivity { .. }
                        | Event::UsageUpdated(_)
                )
            {
                return Ok(());
            }
            thread::sleep(TICK);
        }
    }
    fn emit(&mut self, event: Event) -> Result<()> {
        self.flush()?;
        self.send(event)
    }
    fn flush(&mut self) -> Result<()> {
        if let Some(event) = self.batch.take() {
            self.send(event)?;
        }
        self.last = Instant::now();
        Ok(())
    }
    fn delta(&mut self, mut text: &str, thinking: bool) -> Result<()> {
        while !text.is_empty() {
            let n = text.floor_char_boundary(CHUNK.min(text.len()));
            let part = &text[..n];
            match &mut self.batch {
                Some(Event::TextDelta(s)) if !thinking && s.len() + n <= CHUNK => s.push_str(part),
                Some(Event::ThinkingDelta(s)) if thinking && s.len() + n <= CHUNK => {
                    s.push_str(part)
                }
                _ => {
                    self.flush()?;
                    self.batch = Some(if thinking {
                        Event::ThinkingDelta(part.into())
                    } else {
                        Event::TextDelta(part.into())
                    });
                }
            }
            text = &text[n..];
            if self.last.elapsed() >= TICK {
                self.flush()?
            }
        }
        Ok(())
    }
}

/// Deltas can split words and blank lines anywhere. Only introduce a paragraph
/// break between distinct reasoning parts, preserving peer-supplied whitespace.
#[derive(Default)]
struct Thinking {
    part: Option<(String, Option<i64>, bool)>,
    trailing: usize,
    interrupted: bool,
}

impl Thinking {
    fn push(
        &mut self,
        ui: &mut Ui,
        text: &str,
        id: &str,
        index: Option<i64>,
        summary: bool,
    ) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let id = &id[..id.floor_char_boundary(512.min(id.len()))];
        if self.interrupted
            || !matches!(&self.part, Some((i, n, s)) if i == id && *n == index && *s == summary)
        {
            if self.part.is_some() {
                // Leading line endings can arrive one at a time. Wait for
                // the first non-break before supplying any missing newline.
                let body = text.trim_start_matches(['\r', '\n']);
                let leading = text[..text.len() - body.len()]
                    .bytes()
                    .filter(|b| *b == b'\n')
                    .count();
                let breaks = (self.trailing + leading).min(2);
                if body.is_empty() {
                    self.interrupted = true;
                    self.trailing = breaks;
                    return ui.delta(text, true);
                }
                ui.delta(&"\n\n"[breaks..], true)?;
            }
            self.part = Some((id.into(), index, summary));
            self.interrupted = false;
        }
        let suffix = text.trim_end_matches(['\r', '\n']).len();
        let breaks = text[suffix..].bytes().filter(|b| *b == b'\n').count();
        self.trailing = (if suffix == 0 { self.trailing } else { 0 } + breaks).min(2);
        ui.delta(text, true)
    }
}

struct Pipes {
    input: Option<SyncSender<Vec<u8>>>,
    output: Receiver<io::Result<Vec<u8>>>,
    process: process::Process,
    pid: Arc<AtomicU32>,
}
impl Drop for Pipes {
    fn drop(&mut self) {
        // Cancellation and transport errors can bypass the normal EOF path.
        self.pid.store(0, Ordering::Relaxed);
    }
}
impl Pipes {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.process.child.try_wait()?;
        if status.is_some() {
            self.pid.store(0, Ordering::Relaxed);
        }
        Ok(status)
    }
    fn write(&self, data: Vec<u8>) -> Result<()> {
        self.input
            .as_ref()
            .ok_or(INVALID)?
            .try_send(data)
            .map_err(|_| Fault::Local("助手输入队列不可用。"))
    }
    fn closed(&mut self) -> Fault {
        // EOF may precede process exit briefly. Never wait indefinitely for a
        // child that closed stdout but continued running.
        self.input.take();
        for _ in 0..20 {
            if let Ok(Some(status)) = self.try_wait() {
                return Fault::Exit(status);
            }
            thread::sleep(TICK);
        }
        Fault::Local("助手已关闭输出。")
    }
    fn read(&mut self) -> Result<Option<Vec<u8>>> {
        match self.output.recv_timeout(TICK) {
            Ok(bytes) => Ok(Some(bytes?)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(status) = self.try_wait()? {
                    // Reap inherited pipe holders; the reader still drains buffered data.
                    self.process.terminate_descendants();
                    if !status.success() {
                        return Err(Fault::Exit(status));
                    }
                }
                Ok(None)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(status) = self.try_wait()? {
                    Err(Fault::Exit(status))
                } else {
                    Err(Fault::Local("助手已关闭输出。"))
                }
            }
        }
    }
}

// The scoped I/O workers never hold the process guard. Dropping Pipes closes
// both queues and kills the complete tree before either worker is joined.
fn with_process(
    cmd: &mut Command,
    pid: Arc<AtomicU32>,
    run: impl FnOnce(Pipes) -> Result<()>,
) -> Result<()> {
    let mut process = process::spawn(cmd, Instant::now() + Duration::from_secs(15))
        .map_err(|_| Fault::Local("无法启动助手进程。"))?;
    let mut stdin = process.child.stdin.take().ok_or(INVALID)?;
    let mut stdout = process.child.stdout.take().ok_or(INVALID)?;
    let (input, writes) = mpsc::sync_channel::<Vec<u8>>(16);
    let (reads, output) = mpsc::sync_channel(8);
    thread::scope(move |scope| {
        let pipes = Pipes {
            input: Some(input),
            output,
            process,
            pid,
        };
        pipes.pid.store(pipes.process.child.id(), Ordering::Relaxed);
        let errors = reads.clone();
        thread::Builder::new()
            .name("harness-writer".into())
            .spawn_scoped(scope, move || {
                for data in writes {
                    if let Err(e) = stdin.write_all(&data).and_then(|_| stdin.flush()) {
                        let _ = errors.send(Err(e));
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("harness-reader".into())
            .spawn_scoped(scope, move || {
                let mut buf = [0; CHUNK];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => {
                            let _ = reads.send(Ok(Vec::new()));
                            break;
                        }
                        Ok(n) => {
                            if reads.send(Ok(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            let _ = reads.send(Err(e));
                            break;
                        }
                    }
                }
            })?;
        run(pipes)
    })
}

fn compose(
    prompt: String,
    prior_context: Option<String>,
    contexts: Vec<ChatContextItem>,
    quotes: Vec<QuoteAnchor>,
) -> String {
    let mut prompt = match prior_context {
        Some(mut history) if !history.trim().is_empty() => {
            history.push_str("\n\n");
            history.push_str(&prompt);
            history
        }
        _ => prompt,
    };
    for item in contexts {
        let _ = write!(prompt, "\n\n引用 · {}", item.label);
        if let Some(path) = item.path {
            let _ = write!(prompt, " · {}", path.display());
        }
        if let Some((a, b)) = item.line_range {
            let _ = write!(prompt, ":L{a}-{b}");
        }
        if !item.content.is_empty() {
            let _ = write!(prompt, "\n「{}」", item.content);
        }
    }
    for q in quotes {
        let role = match q.role {
            QuoteRole::User => "用户",
            QuoteRole::Assistant => "助手",
            QuoteRole::Diff => "修改建议",
        };
        let _ = write!(
            prompt,
            "\n\n引用 · {role} · #{}\n「{}」",
            q.turn_index, q.excerpt
        );
        if let Some(c) = q.comment {
            let _ = write!(prompt, "\n批注：{c}");
        }
    }
    prompt
}
