//! Only the worker owns a session's subprocess and mutable protocol state.
mod acp;
mod codex_app_server;
mod edits;
mod jsonrpc;
mod raw_cli;
mod tools;

use super::probe;
use crate::{
    AiError, ChatContextItem, HarnessAdapter, HarnessProfile, LiveSession, ProtocolKind,
    QuoteAnchor, QuoteRole, SessionCommand as Cmd, SessionEvent as Event,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, at, bounded, never, select_biased};
use std::{
    collections::VecDeque,
    fmt::Write as _,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use typeditor_process::ProcessTree;

const BATCH_INTERVAL: Duration = Duration::from_millis(8);
// Retain the former 8 ms process check only while work or EOF is pending.
const REAP_INTERVAL: Duration = Duration::from_millis(8);
const EXIT_GRACE: Duration = Duration::from_millis(160);
const COMMAND_CAPACITY: usize = 32;
const CHUNK: usize = 8192;

#[derive(Debug)]
enum Fault {
    Stop,
    Exit(ExitStatus),
    Local(AiError),
}
impl Fault {
    fn error(self) -> Option<AiError> {
        match self {
            Self::Stop => None,
            Self::Local(reason) => Some(reason),
            Self::Exit(status) => Some(AiError::ProcessExit(status.code())),
        }
    }
}
impl From<io::Error> for Fault {
    fn from(_: io::Error) -> Self {
        Self::Local(AiError::Communication)
    }
}
type Result<T> = std::result::Result<T, Fault>;
const INVALID: Fault = Fault::Local(AiError::InvalidResponse);

pub(super) fn open(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
    root: PathBuf,
    args: &[&str],
) -> std::result::Result<LiveSession, AiError> {
    if !profile.enabled {
        return Err(AiError::Disabled);
    }
    if !adapter
        .capabilities()
        .supported_protocols
        .contains(&profile.protocol)
    {
        return Err(AiError::UnsupportedProtocol);
    }
    let path = probe::resolve_executable(adapter, profile).ok_or(AiError::ExecutableNotFound)?;
    let root = std::path::absolute(&root).map_err(|_| AiError::InvalidProjectRoot)?;
    let cwd = profile.working_dir.as_ref().unwrap_or(&root);
    if !root.is_dir() {
        return Err(AiError::InvalidProjectRoot);
    }
    if !cwd.is_dir() {
        return Err(AiError::InvalidWorkingDirectory);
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
    let (commands, incoming) = bounded(COMMAND_CAPACITY);
    let (events, receiver) = bounded(128);
    let (overflow, cancel) = bounded(1);
    let session = LiveSession::new(commands, receiver, overflow);
    let mut ui = Ui {
        incoming,
        events,
        cancel,
        pid: session.pid.clone(),
        queued: VecDeque::new(),
        batch: None,
        overflow_pending: false,
        prefer_output: false,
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
            ui.finish(result);
        })
        .map_err(|_| AiError::ThreadSpawn)?;
    Ok(session)
}

enum Dispatch {
    Command(Cmd),
    Output(Output),
    Timer,
}

enum Output {
    Bytes(Vec<u8>),
    Eof,
    ReadFailed,
    WriteFailed,
}

fn timer(deadline: Option<Instant>) -> Receiver<Instant> {
    deadline.map(at).unwrap_or_else(never)
}

struct Ui {
    incoming: Receiver<Cmd>,
    events: Sender<Event>,
    cancel: Receiver<()>,
    pid: Arc<AtomicU32>,
    queued: VecDeque<Cmd>,
    batch: Option<(Instant, Event)>,
    overflow_pending: bool,
    prefer_output: bool,
}
impl Ui {
    fn command_error(&mut self, option_id: Option<String>, message: AiError) -> Result<()> {
        self.emit(Event::CommandError { option_id, message })
    }

    fn rejected(&mut self, cmd: Cmd, message: AiError) -> Result<()> {
        let option_id = match cmd {
            Cmd::SetConfigOption { option_id, .. } => Some(option_id),
            _ => None,
        };
        self.command_error(option_id, message)
    }

    fn report(&mut self, fault: Fault) -> Result<()> {
        match fault.error() {
            Some(error) => self.emit(Event::Error(error)),
            None => Err(Fault::Stop),
        }
    }

    fn finish(&mut self, result: Result<()>) {
        if let Some((_, event)) = self.batch.take() {
            self.send_terminal(event);
        }
        if let Some(error) = result.err().and_then(Fault::error) {
            self.send_terminal(Event::Error(error));
        }
        self.send_terminal(Event::Disconnected(None));
    }

    fn send_terminal(&self, event: Event) {
        // The process is already gone. Preserve FIFO delivery if the consumer
        // resumes, and exit if LiveSession drops its command sender.
        loop {
            select_biased! {
                send(self.events, event) -> result => {
                    // A dropped event receiver ends delivery.
                    drop(result);
                    return;
                },
                recv(self.cancel) -> signal => {
                    if signal.is_err() {
                        return;
                    }
                },
                recv(self.incoming) -> cmd => {
                    if cmd.is_err() {
                        return;
                    }
                }
            }
        }
    }

    fn command(
        &mut self,
        cmd: std::result::Result<Cmd, crossbeam_channel::RecvError>,
    ) -> Result<Dispatch> {
        match cmd {
            Ok(Cmd::Shutdown) | Err(_) => Err(Fault::Stop),
            Ok(cmd) => {
                self.prefer_output = true;
                Ok(Dispatch::Command(cmd))
            }
        }
    }

    fn step(&mut self, mut pipes: Option<&mut Pipes>, active: bool) -> Result<Dispatch> {
        let batch = timer(self.batch.as_ref().map(|(deadline, _)| *deadline));
        let reap = timer(pipes.as_deref_mut().and_then(|pipes| pipes.reap_at(active)));
        if batch.try_recv().is_ok() {
            self.flush()?;
            return Ok(Dispatch::Timer);
        }
        if reap.try_recv().is_ok() {
            if let Some(pipes) = pipes {
                pipes.reap()?;
            }
            return Ok(Dispatch::Timer);
        }

        let disabled = never();
        let output = pipes
            .as_deref()
            .filter(|pipes| pipes.eof_until.is_none())
            .map_or(&disabled, |pipes| &pipes.output);
        // Give ready output a turn between commands, including those staged
        // while a previous event was blocked on the UI.
        if std::mem::take(&mut self.prefer_output) {
            match output.try_recv() {
                Ok(message) => return Ok(Dispatch::Output(message)),
                Err(TryRecvError::Disconnected) => {
                    return Err(Fault::Local(AiError::OutputClosed));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if active {
            if std::mem::take(&mut self.overflow_pending) {
                return self.command(Ok(Cmd::CancelTurn));
            }
            match self.cancel.try_recv() {
                Ok(()) => return self.command(Ok(Cmd::CancelTurn)),
                Err(TryRecvError::Disconnected) => return Err(Fault::Stop),
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(cmd) = self.queued.pop_front() {
            return self.command(Ok(cmd));
        }
        match self.incoming.try_recv() {
            Ok(cmd) => return self.command(Ok(cmd)),
            Err(TryRecvError::Disconnected) => return Err(Fault::Stop),
            Err(TryRecvError::Empty) => {}
        }
        if std::mem::take(&mut self.overflow_pending) {
            return self.command(Ok(Cmd::CancelTurn));
        }

        // Overflow interrupts an active turn. Idle dispatch gives queued
        // commands priority so a preceding prompt can start first.
        let disabled_cancel = never();
        let (active_cancel, idle_cancel) = if active {
            (&self.cancel, &disabled_cancel)
        } else {
            (&disabled_cancel, &self.cancel)
        };
        select_biased! {
            recv(batch) -> _ => {
                self.flush()?;
                Ok(Dispatch::Timer)
            },
            recv(reap) -> _ => {
                if let Some(pipes) = pipes {
                    pipes.reap()?;
                }
                Ok(Dispatch::Timer)
            },
            recv(active_cancel) -> signal => self.command(signal.map(|()| Cmd::CancelTurn)),
            recv(self.incoming) -> cmd => self.command(cmd),
            recv(idle_cancel) -> signal => self.command(signal.map(|()| Cmd::CancelTurn)),
            recv(output) -> message => {
                message.map(Dispatch::Output).map_err(|_| Fault::Local(AiError::OutputClosed))
            },
        }
    }

    fn send(&mut self, event: Event) -> Result<()> {
        let streaming = matches!(
            event,
            Event::TextDelta(_)
                | Event::ThinkingDelta(_)
                | Event::ToolActivity { .. }
                | Event::UsageUpdated(_)
        );
        loop {
            if streaming && (self.overflow_pending || self.queued.contains(&Cmd::CancelTurn)) {
                return Ok(());
            }
            select_biased! {
                send(self.events, event) -> result => return result.map_err(|_| Fault::Stop),
                recv(self.cancel) -> signal => {
                    signal.map_err(|_| Fault::Stop)?;
                    self.overflow_pending = true;
                },
                recv(self.incoming) -> cmd => {
                    match cmd {
                        Ok(Cmd::Shutdown) | Err(_) => return Err(Fault::Stop),
                        Ok(cmd) => {
                            // Keep a slot for an ordered cancel even if all
                            // staging slots for ordinary commands are full.
                            let capacity = COMMAND_CAPACITY + usize::from(cmd == Cmd::CancelTurn);
                            if self.queued.len() >= capacity {
                                return Err(Fault::Local(AiError::QueueFull));
                            }
                            self.queued.push_back(cmd);
                        }
                    }
                },
            }
        }
    }

    fn emit(&mut self, event: Event) -> Result<()> {
        self.flush()?;
        self.send(event)
    }

    fn flush(&mut self) -> Result<()> {
        if let Some((_, event)) = self.batch.take() {
            self.send(event)?;
        }
        Ok(())
    }

    fn delta(&mut self, mut text: &str, thinking: bool) -> Result<()> {
        while !text.is_empty() {
            let n = text.floor_char_boundary(CHUNK.min(text.len()));
            let part = &text[..n];
            match &mut self.batch {
                Some((_, Event::TextDelta(s))) if !thinking && s.len() + n <= CHUNK => {
                    s.push_str(part)
                }
                Some((_, Event::ThinkingDelta(s))) if thinking && s.len() + n <= CHUNK => {
                    s.push_str(part)
                }
                _ => {
                    self.flush()?;
                    let event = if thinking {
                        Event::ThinkingDelta(part.into())
                    } else {
                        Event::TextDelta(part.into())
                    };
                    self.batch = Some((Instant::now() + BATCH_INTERVAL, event));
                }
            }
            text = &text[n..];
            if self
                .batch
                .as_ref()
                .is_some_and(|(deadline, _)| Instant::now() >= *deadline)
            {
                self.flush()?;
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
    input: Option<Sender<Vec<u8>>>,
    output: Receiver<Output>,
    process: ProcessTree,
    pid: Arc<AtomicU32>,
    status: Option<ExitStatus>,
    eof_until: Option<Instant>,
    next_reap: Option<Instant>,
}
impl Drop for Pipes {
    fn drop(&mut self) {
        self.pid.store(0, Ordering::Relaxed);
    }
}
impl Pipes {
    fn write(&self, data: Vec<u8>) -> Result<()> {
        self.input
            .as_ref()
            .ok_or(Fault::Local(AiError::InputUnavailable))?
            .try_send(data)
            .map_err(|_| Fault::Local(AiError::InputUnavailable))
    }

    fn reap_at(&mut self, active: bool) -> Option<Instant> {
        if self.status.is_some() || (!active && self.eof_until.is_none()) {
            self.next_reap = None;
            return None;
        }
        Some(*self.next_reap.get_or_insert_with(|| {
            let next = Instant::now() + REAP_INTERVAL;
            self.eof_until.map_or(next, |until| next.min(until))
        }))
    }

    fn eof(&mut self) -> Result<()> {
        // The child can close stdout before exiting. Close stdin and give
        // its exit status the same bounded grace period as the old EOF loop.
        drop(self.input.take());
        self.eof_until = Some(Instant::now() + EXIT_GRACE);
        self.reap()
    }

    fn reap(&mut self) -> Result<()> {
        self.next_reap = None;
        if self.status.is_none()
            && let Some(status) = self.process.child.try_wait()?
        {
            self.process.terminate_descendants();
            self.pid.store(0, Ordering::Relaxed);
            self.status = Some(status);
        }
        if let Some(until) = self.eof_until {
            if let Some(status) = self.status {
                return Err(Fault::Exit(status));
            }
            if Instant::now() >= until {
                return Err(Fault::Local(AiError::OutputClosed));
            }
        }
        Ok(())
    }
}

// Closing both queues and terminating the tree unblocks the scoped workers
// before the scope joins them, including inherited pipes in the process group.
fn with_process(
    cmd: &mut Command,
    pid: Arc<AtomicU32>,
    run: impl FnOnce(Pipes) -> Result<()>,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut process =
        ProcessTree::spawn(cmd, Some(deadline)).map_err(|_| Fault::Local(AiError::ProcessSpawn))?;
    let mut stdin = process.child.stdin.take().ok_or(INVALID)?;
    let mut stdout = process.child.stdout.take().ok_or(INVALID)?;
    let (input, writes) = bounded::<Vec<u8>>(16);
    let (reads, output) = bounded(8);
    thread::scope(move |scope| {
        let pipes = Pipes {
            input: Some(input),
            output,
            process,
            pid,
            status: None,
            eof_until: None,
            next_reap: None,
        };
        pipes.pid.store(pipes.process.child.id(), Ordering::Relaxed);
        let errors = reads.clone();
        thread::Builder::new()
            .name("harness-writer".into())
            .spawn_scoped(scope, move || {
                for data in writes {
                    if stdin.write_all(&data).and_then(|_| stdin.flush()).is_err() {
                        return errors.send(Output::WriteFailed);
                    }
                }
                Ok(())
            })
            .map_err(|_| Fault::Local(AiError::ThreadSpawn))?;
        thread::Builder::new()
            .name("harness-reader".into())
            .spawn_scoped(scope, move || {
                let mut buf = [0; CHUNK];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => return reads.send(Output::Eof),
                        Ok(n) => reads.send(Output::Bytes(buf[..n].to_vec()))?,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => return reads.send(Output::ReadFailed),
                    }
                }
            })
            .map_err(|_| Fault::Local(AiError::ThreadSpawn))?;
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
        prompt.push_str("\n\n**Context** ");
        prompt.push_str(&item.label);
        if let Some(path) = item.path {
            prompt.push_str(" · ");
            prompt.push_str(&path.to_string_lossy());
        }
        if let Some((a, b)) = item.line_range {
            write!(prompt, ":L{a}-{b}").expect("writing to String cannot fail");
        }
        if !item.content.is_empty() {
            prompt.push('\n');
            prompt.push_str(&item.content);
        }
    }
    for q in quotes {
        let role = match q.role {
            QuoteRole::User => "User",
            QuoteRole::Assistant => "Assistant",
            QuoteRole::Diff => "Diff",
        };
        write!(prompt, "\n\n**Quote** · {role} · #{}\n", q.turn_index)
            .expect("writing to String cannot fail");
        prompt.push_str(&q.excerpt);
        if let Some(comment) = q.comment {
            prompt.push_str("\n**Comment** ");
            prompt.push_str(&comment);
        }
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(2);

    fn ui() -> (Sender<Cmd>, Sender<()>, Ui, Receiver<Event>) {
        let (commands, incoming) = bounded(COMMAND_CAPACITY);
        let (events, receiver) = bounded(1);
        let (overflow, cancel) = bounded(1);
        (
            commands,
            overflow,
            Ui {
                incoming,
                events,
                cancel,
                pid: Arc::default(),
                queued: VecDeque::new(),
                batch: None,
                overflow_pending: false,
                prefer_output: false,
            },
            receiver,
        )
    }

    #[test]
    fn idle_dispatch_disables_the_timer_and_wakes_on_command() {
        assert_eq!(timer(None).try_recv(), Err(TryRecvError::Empty));
        assert!(timer(Some(Instant::now())).try_recv().is_ok());

        let (commands, _overflow, mut ui, _events) = ui();
        let (done, result) = bounded(1);
        thread::scope(move |scope| {
            scope.spawn(move || done.send(ui.step(None, false)));
            commands.send(Cmd::ListSessions).expect("send command");
            assert!(matches!(
                result.recv_timeout(WAIT),
                Ok(Ok(Dispatch::Command(Cmd::ListSessions)))
            ));
        });
    }

    #[test]
    fn full_event_queue_still_accepts_cancel_in_command_order() {
        let (commands, _overflow, mut ui, events) = ui();
        ui.events
            .send(Event::TurnCancelled)
            .expect("fill event queue");
        commands.send(Cmd::ListSessions).expect("stage command");
        commands.send(Cmd::CancelTurn).expect("send cancellation");

        let (done, result) = bounded(1);
        thread::scope(move |scope| {
            scope.spawn(move || {
                ui.send(Event::TextDelta("pending".into()))
                    .expect("cancel blocked delta");
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::ListSessions))
                ));
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::CancelTurn))
                ));
                done.send(()).expect("worker completed");
            });
            result
                .recv_timeout(WAIT)
                .expect("cancel woke blocked worker");
            assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
            assert!(events.try_recv().is_err());
            drop(commands);
        });
    }

    #[test]
    fn overflow_cancel_wakes_blocked_event_send_and_preempts_active_queue() {
        let (commands, overflow, mut ui, events) = ui();
        for _ in 0..COMMAND_CAPACITY {
            commands
                .send(Cmd::ListSessions)
                .expect("fill command queue");
        }
        ui.events
            .send(Event::TurnCancelled)
            .expect("fill event queue");
        overflow.send(()).expect("signal overflow");

        let (done, result) = bounded(1);
        thread::scope(move |scope| {
            scope.spawn(move || {
                ui.send(Event::TextDelta("pending".into()))
                    .expect("cancel blocked delta");
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::CancelTurn))
                ));
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::ListSessions))
                ));
                done.send(()).expect("worker completed");
            });
            result
                .recv_timeout(WAIT)
                .expect("overflow woke blocked worker");
            assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
            drop((commands, overflow));
        });
    }

    #[test]
    fn idle_overflow_cancel_keeps_preceding_prompt_first() {
        let (commands, overflow, mut ui, _events) = ui();
        commands
            .send(Cmd::SendPrompt {
                prompt: String::new(),
                prior_context: None,
                contexts: Vec::new(),
                quotes: Vec::new(),
            })
            .expect("send earlier prompt");
        overflow.send(()).expect("signal overflow");
        assert!(matches!(
            ui.step(None, false),
            Ok(Dispatch::Command(Cmd::SendPrompt { .. }))
        ));
        assert!(matches!(
            ui.step(None, true),
            Ok(Dispatch::Command(Cmd::CancelTurn))
        ));
    }

    #[test]
    fn pending_delta_flushes_on_its_deadline() {
        let (_commands, _overflow, mut ui, events) = ui();
        ui.batch = Some((Instant::now(), Event::TextDelta("batched".into())));
        assert!(matches!(ui.step(None, false), Ok(Dispatch::Timer)));
        assert_eq!(events.try_recv(), Ok(Event::TextDelta("batched".into())));
        assert!(ui.batch.is_none());
    }

    #[test]
    fn explicit_shutdown_delivers_terminal_event_after_backpressure() {
        let (commands, _overflow, mut ui, events) = ui();
        ui.events
            .send(Event::TurnCancelled)
            .expect("fill event queue");
        ui.batch = Some((Instant::now(), Event::TextDelta("batched".into())));
        commands.send(Cmd::Shutdown).expect("send shutdown");

        let (stopped, acknowledged) = bounded(1);
        thread::scope(move |scope| {
            scope.spawn(move || {
                let result = ui.send(Event::SessionsListed(Vec::new()));
                assert!(matches!(result, Err(Fault::Stop)));
                stopped.send(()).expect("acknowledge shutdown");
                ui.finish(result);
            });
            acknowledged
                .recv_timeout(WAIT)
                .expect("worker received shutdown");
            assert_eq!(events.recv_timeout(WAIT), Ok(Event::TurnCancelled));
            assert_eq!(
                events.recv_timeout(WAIT),
                Ok(Event::TextDelta("batched".into()))
            );
            assert_eq!(events.recv_timeout(WAIT), Ok(Event::Disconnected(None)));
            drop(commands);
        });
    }

    #[test]
    fn dropping_cancel_sender_unblocks_terminal_send_with_retained_event_receiver() {
        let (_commands, overflow, mut ui, events) = ui();
        ui.events
            .send(Event::TurnCancelled)
            .expect("fill event queue");
        let (done, result) = bounded(1);
        thread::scope(|scope| {
            scope.spawn(move || {
                ui.finish(Err(Fault::Stop));
                done.send(()).expect("worker completed");
            });
            drop(overflow);
            result
                .recv_timeout(WAIT)
                .expect("worker released full event queue");
            assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
        });
    }
}
