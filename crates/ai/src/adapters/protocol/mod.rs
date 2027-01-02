//! Only the worker owns a session's subprocess and mutable protocol state.
mod acp;
mod codex_app_server;
mod edits;
mod history;
mod jsonrpc;
mod raw_cli;
mod tools;

pub use tools::valid_id as valid_session_id;

use super::probe;
use crate::{
    AiError, ApprovalAction, ApprovalTitle, ChatContextItem, ChoiceLabel, ConfigCategory,
    ConfigName, FileEditRecord, HarnessAdapter, HarnessProfile, HistorySegment, HistoryToolCall,
    HistoryTurn, LiveSession, PlanStep, ProtocolKind, QuoteAnchor, QuoteRole,
    SessionCommand as Cmd, SessionEvent as Event,
};
use crossbeam_channel::{
    Receiver, Sender, TryRecvError, TrySendError, at, bounded, never, select_biased,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fmt::Write as _,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use typeditor_process::ProcessTree;

const BATCH_INTERVAL: Duration = Duration::from_millis(8);
// Retain the former 8 ms process check only while work or EOF is pending.
const REAP_INTERVAL: Duration = Duration::from_millis(8);
const EXIT_GRACE: Duration = Duration::from_millis(160);
// Match the local-peer responsiveness budget in adapters/probe.rs. The
// deadline covers one full-queue write and stays fixed as stdout arrives:
// readable stdout alone does not prove the peer has resumed reading stdin.
const INPUT_STALL_LIMIT: Duration = Duration::from_secs(2);
const COMMAND_CAPACITY: usize = 32;
const CHUNK: usize = 8192;
const SPILL_CHUNKS: usize = jsonrpc::MAX_FRAME_BYTES / CHUNK;
// A full UTF-8 frame, the previous batch, separator, reasoning completion,
// start and usage events, and up to two command-channel batches during one stall.
const DELIVERY_EVENTS: usize = jsonrpc::MAX_FRAME_BYTES
    .div_ceil(CHUNK - (char::MAX.len_utf8() - 1))
    + 5
    + 2 * COMMAND_CAPACITY;
// One full frame plus the previous delta batch with String growth.
const DELIVERY_BYTES: usize = jsonrpc::MAX_FRAME_BYTES + 2 * CHUNK;
// A write can contribute two full snapshots and a path from the RPC envelope.
// Charge each file record for its heap data and queue slot independently of
// the ordinary event count and byte limits.
const DELIVERY_SLOT_BYTES: usize = size_of::<(Event, usize)>();
const FILE_DELIVERY_BYTES: usize = 2 * jsonrpc::MAX_FILE_TEXT_BYTES
    + jsonrpc::MAX_FRAME_BYTES
    + size_of::<FileEditRecord>()
    + DELIVERY_SLOT_BYTES;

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
    let approval_mode = profile.approval_mode;
    let mcp_servers = if kind == ProtocolKind::Acp {
        profile.mcp_servers.clone()
    } else {
        Vec::new()
    };
    let (commands, incoming) = bounded(COMMAND_CAPACITY);
    let (events, receiver) = bounded(128);
    let (overflow, cancel) = bounded(1);
    let session = LiveSession::new(commands, receiver, overflow);
    let mut ui = Ui {
        incoming,
        events,
        cancel,
        pid: session.pid.clone(),
        dropped: session.dropped.clone(),
        queued: VecDeque::new(),
        batch: None,
        thinking_open: false,
        delivery: Delivery::default(),
        delivery_budget: Some(COMMAND_CAPACITY),
        overflow_pending: false,
        prefer_output: false,
    };
    thread::Builder::new()
        .name("harness-session".into())
        .spawn(move || {
            let result = match kind {
                ProtocolKind::Cli => raw_cli::run(&mut cmd, &mut ui, name),
                ProtocolKind::Acp => jsonrpc::run(
                    &mut cmd,
                    &mut ui,
                    root,
                    acp::Acp::new(name, approval_mode, mcp_servers),
                ),
                ProtocolKind::AppServerJsonl => jsonrpc::run(
                    &mut cmd,
                    &mut ui,
                    root,
                    codex_app_server::Codex::new(approval_mode),
                ),
            };
            ui.finish(result);
        })
        .map_err(|_| AiError::ThreadSpawn)?;
    Ok(session)
}

fn compaction<'a>(in_progress: bool, parts: impl IntoIterator<Item = &'a str>) -> Event {
    let mut summary = CompactionSummary::default();
    summary.extend(parts);
    summary.event(in_progress)
}

#[derive(Default)]
struct CompactionSummary {
    text: String,
    truncated: bool,
}

impl CompactionSummary {
    fn extend<'a>(&mut self, parts: impl IntoIterator<Item = &'a str>) {
        for part in parts {
            if self.truncated {
                break;
            }
            let prefix = tools::prefix(part, tools::LIMIT - self.text.len());
            self.text.push_str(prefix);
            self.truncated = prefix.len() < part.len();
        }
    }

    fn event(&self, in_progress: bool) -> Event {
        Event::Compaction {
            in_progress,
            summary: (!self.text.trim().is_empty())
                .then(|| tools::replay_text(&self.text, self.truncated).into()),
        }
    }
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
    dropped: Arc<AtomicBool>,
    queued: VecDeque<Cmd>,
    batch: Option<(Instant, Event)>,
    thinking_open: bool,
    delivery: Delivery,
    delivery_budget: Option<usize>,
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
            Cmd::SteerTurn { .. } => return self.emit(Event::SteerRejected(message)),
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
        while let Some(event) = self.delivery.pop_front() {
            self.send_terminal(event);
        }
        if let Some((_, event)) = self.batch.take() {
            self.send_terminal(event);
        }
        if std::mem::take(&mut self.thinking_open) {
            self.send_terminal(Event::ThinkingCompleted);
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
        if let Some(cmd) = self.deliver(pipes.as_deref_mut(), active)? {
            return self.command(Ok(cmd));
        }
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
        let readable = pipes.as_deref().filter(|pipes| pipes.eof_until.is_none());
        let output = readable.map_or(&disabled, |pipes| &pipes.output);
        let pop_spill = || readable.and_then(|pipes| pipes.spill.borrow_mut().pop());
        // Give ready output a turn between commands, including those staged
        // while a previous event was blocked on the UI.
        if std::mem::take(&mut self.prefer_output) {
            if let Some(message) = pop_spill() {
                return Ok(Dispatch::Output(message));
            }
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
        if let Some(message) = pop_spill() {
            return Ok(Dispatch::Output(message));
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

    // Stage at most one output handler's events plus the bounded command
    // prefix handled during the stall. Multi-event handlers are bounded by
    // their frame and protocol replay limits. Wait before the next frame
    // with the client available to dispatch commands.
    fn send(&mut self, event: Event) -> Result<()> {
        let event = if self.delivery.events.is_empty() {
            match self.events.try_send(event) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(Fault::Stop),
                Err(TrySendError::Full(event)) => event,
            }
        } else {
            event
        };
        self.delivery.push(event)
    }

    fn deliver(&mut self, mut pipes: Option<&mut Pipes>, active: bool) -> Result<Option<Cmd>> {
        while let Some((event, bytes)) = self.delivery.events.pop_front() {
            let file_edit = matches!(&event, Event::FileEdited(_));
            match self.events.try_send(event) {
                Ok(()) => {
                    self.delivery.release(file_edit, bytes);
                    continue;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.delivery.release(file_edit, bytes);
                    return Err(Fault::Stop);
                }
                Err(TrySendError::Full(event)) => self.delivery.events.push_front((event, bytes)),
            }
            if self.delivery_budget.is_some()
                && active
                && pipes.as_deref().is_none_or(|pipes| pipes.status.is_none())
            {
                match self.cancel.try_recv() {
                    Ok(()) => self.overflow_pending = true,
                    Err(TryRecvError::Disconnected) => return Err(Fault::Stop),
                    Err(TryRecvError::Empty) => {}
                }
                // Bound ordinary commands during one stall, with one FIFO
                // escape through an already staged cancel and its prefix.
                let command = if std::mem::take(&mut self.overflow_pending) {
                    Some(Cmd::CancelTurn)
                } else if self.delivery_budget.is_some_and(|budget| budget > 0)
                    || self.queued.contains(&Cmd::CancelTurn)
                {
                    self.queued.pop_front()
                } else {
                    None
                };
                if let Some(cmd) = command {
                    if cmd == Cmd::CancelTurn {
                        self.delivery_budget = None;
                        self.delivery.discard_deltas();
                        if matches!(self.batch, Some((_, Event::TextDelta(_)))) {
                            self.batch = None;
                        }
                    } else if let Some(budget) = &mut self.delivery_budget {
                        *budget = budget.saturating_sub(1);
                    }
                    return Ok(Some(cmd));
                }
            }

            let reap = timer(pipes.as_deref_mut().and_then(|pipes| pipes.reap_at(true)));
            select_biased! {
                recv(reap) -> _ => {
                    if let Some(pipes) = pipes.as_deref_mut() {
                        pipes.reap()?;
                    }
                },
                send(self.events, self.delivery.pop_front().expect("pending event")) -> result => {
                    result.map_err(|_| Fault::Stop)?;
                },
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
        self.delivery.events.shrink_to(COMMAND_CAPACITY);
        self.delivery_budget = Some(COMMAND_CAPACITY);
        Ok(None)
    }

    fn emit(&mut self, event: Event) -> Result<()> {
        match event {
            Event::ThinkingCompleted => return self.complete_thinking(),
            Event::TextDelta(_)
            | Event::ToolActivity { .. }
            | Event::Compaction { .. }
            | Event::CompactionInterrupted
            | Event::ApprovalRequested(_)
            | Event::QuestionRequested(_)
            | Event::TurnStarted { .. }
            | Event::TurnCompleted { .. }
            | Event::TurnCancelled
            | Event::Error(_)
            | Event::Disconnected(_) => self.complete_thinking()?,
            _ => {}
        }
        self.flush()?;
        self.send(event)
    }

    fn complete_thinking(&mut self) -> Result<()> {
        if self.thinking_open {
            self.flush()?;
            self.send(Event::ThinkingCompleted)?;
            self.thinking_open = false;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if let Some((_, event)) = self.batch.take() {
            self.send(event)?;
        }
        Ok(())
    }

    fn delta(&mut self, mut text: &str, thinking: bool) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if !thinking {
            self.complete_thinking()?;
        }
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
                    self.thinking_open |= thinking;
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

#[derive(Default)]
struct Delivery {
    events: VecDeque<(Event, usize)>,
    ordinary_count: usize,
    bytes: usize,
    file_bytes: usize,
}

impl Delivery {
    fn release(&mut self, file_edit: bool, bytes: usize) {
        if file_edit {
            self.file_bytes -= bytes;
        } else {
            self.ordinary_count -= 1;
            self.bytes -= bytes;
        }
    }

    fn push(&mut self, event: Event) -> Result<()> {
        let mut bytes = event_heap_bytes(&event);
        if matches!(&event, Event::FileEdited(_)) {
            bytes += DELIVERY_SLOT_BYTES;
            if bytes > FILE_DELIVERY_BYTES - self.file_bytes {
                return Err(Fault::Local(AiError::QueueFull));
            }
            self.file_bytes += bytes;
        } else {
            if self.ordinary_count == DELIVERY_EVENTS || bytes > DELIVERY_BYTES - self.bytes {
                return Err(Fault::Local(AiError::QueueFull));
            }
            self.ordinary_count += 1;
            self.bytes += bytes;
        }
        self.events.push_back((event, bytes));
        Ok(())
    }

    fn pop_front(&mut self) -> Option<Event> {
        let (event, bytes) = self.events.pop_front()?;
        self.release(matches!(&event, Event::FileEdited(_)), bytes);
        Some(event)
    }

    fn discard_deltas(&mut self) {
        // Keep reasoning deltas paired with their completion, including
        // phases whose earlier chunks may already be visible. File edits
        // survive cancellation because they record changes already made.
        self.events.retain(|(event, bytes)| {
            if matches!(
                event,
                Event::TextDelta(_)
                    | Event::ToolActivity { .. }
                    | Event::UsageUpdated(_)
                    | Event::PlanUpdated(_)
            ) {
                self.ordinary_count -= 1;
                self.bytes -= bytes;
                false
            } else {
                true
            }
        });
    }
}

fn optional(value: &Option<String>) -> usize {
    value.as_ref().map_or(0, String::capacity)
}

fn array<T>(items: &Vec<T>, heap_bytes: impl FnMut(&T) -> usize) -> usize {
    items.capacity() * size_of::<T>() + items.iter().map(heap_bytes).sum::<usize>()
}

fn plan_heap_bytes(steps: &Vec<PlanStep>) -> usize {
    array(steps, |step| step.content.capacity())
}

fn history_turn_heap_bytes(turn: &HistoryTurn) -> usize {
    turn.prompt.capacity()
        + array(&turn.segments, |segment| match segment {
            HistorySegment::Thinking(text) | HistorySegment::Text(text) => text.capacity(),
            HistorySegment::Plan(steps) => plan_heap_bytes(steps),
            HistorySegment::Tool(call) => {
                size_of::<HistoryToolCall>()
                    + call.name.capacity()
                    + call.detail.capacity()
                    + [
                        &call.call_id,
                        &call.status,
                        &call.input,
                        &call.output,
                        &call.cwd,
                        &call.diff,
                    ]
                    .into_iter()
                    .map(optional)
                    .sum::<usize>()
                    + tools::locations_heap_bytes(&call.locations)
            }
        })
}

fn event_heap_bytes(event: &Event) -> usize {
    match event {
        Event::Connected {
            session_id,
            agent_name,
            ..
        } => session_id.capacity() + agent_name.capacity(),
        Event::ConfigOptionsUpdated(options) => array(options, |option| {
            let name = match &option.name {
                ConfigName::Peer(name) => name.capacity(),
                _ => 0,
            };
            let category = match &option.category {
                ConfigCategory::Other(category) => category.capacity(),
                _ => 0,
            };
            option.id.capacity()
                + option.current_value.capacity()
                + name
                + category
                + array(&option.choices, |choice| {
                    let label = match &choice.label {
                        ChoiceLabel::Peer(label) => label.capacity(),
                        _ => 0,
                    };
                    choice.value.capacity()
                        + label
                        + optional(&choice.group)
                        + optional(&choice.description)
                })
        }),
        Event::CommandsUpdated(commands) => array(commands, |command| {
            command.name.capacity()
                + command.description.capacity()
                + optional(&command.argument_hint)
        }),
        Event::SessionsListed(sessions) => array(sessions, |session| {
            session.session_id.capacity() + session.title.capacity() + optional(&session.updated_at)
        }),
        Event::HistoryLoaded(turns) => array(turns, history_turn_heap_bytes),
        Event::TitleUpdated(title) | Event::PeerStatus { detail: title, .. } => title.capacity(),
        Event::Compaction { summary, .. } => optional(summary),
        Event::TurnStarted { turn_id } => optional(turn_id),
        Event::TurnCompleted { session_id } => optional(session_id),
        Event::SteerAccepted { turn_id } => turn_id.capacity(),
        Event::ApprovalResolved { request_id } => request_id.capacity(),
        Event::CommandError { option_id, .. } => optional(option_id),
        Event::TextDelta(text) | Event::ThinkingDelta(text) => text.capacity(),
        Event::PlanUpdated(steps) => plan_heap_bytes(steps),
        Event::ToolActivity {
            call_id,
            name,
            detail,
            status,
            input,
            output,
            cwd,
            locations,
            diff,
            ..
        } => {
            optional(call_id)
                + name.capacity()
                + detail.capacity()
                + optional(status)
                + optional(input)
                + optional(output)
                + optional(cwd)
                + tools::locations_heap_bytes(locations)
                + optional(diff)
        }
        Event::FileEdited(record) => {
            size_of::<FileEditRecord>()
                + record.path.capacity()
                + optional(&record.old_text)
                + optional(&record.new_text)
                + optional(&record.unified_diff)
        }
        Event::ApprovalRequested(request) => {
            let title = match &request.title {
                ApprovalTitle::Peer(title) => title.capacity(),
                _ => 0,
            };
            request.request_id.capacity()
                + title
                + request.detail.capacity()
                + array(&request.options, |option| {
                    let label = match &option.label {
                        ApprovalAction::Peer(label) => label.capacity(),
                        _ => 0,
                    };
                    option.id.capacity() + label
                })
        }
        Event::QuestionRequested(request) => {
            request.request_id.capacity()
                + request.prompt.capacity()
                + array(&request.options, |option| {
                    option.value.capacity()
                        + option.label.capacity()
                        + optional(&option.description)
                })
        }
        Event::UsageUpdated(_)
        | Event::CompactionInterrupted
        | Event::ThinkingCompleted
        | Event::TurnCancelled
        | Event::SteerRejected(_)
        | Event::SessionSwitchFailed(_)
        | Event::InterruptRejected(_)
        | Event::Error(_)
        | Event::Disconnected(_) => 0,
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
        if !ui.thinking_open {
            *self = Self::default();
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
    spill: RefCell<OutputSpill>,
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
        let unavailable = || Fault::Local(AiError::InputUnavailable);
        let input = self.input.as_ref().ok_or_else(unavailable)?;
        let data = match input.try_send(data) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Disconnected(_)) => return Err(unavailable()),
            Err(TrySendError::Full(data)) => data,
        };

        let deadline = at(Instant::now() + INPUT_STALL_LIMIT);
        let disabled = never();
        let mut spill = self.spill.borrow_mut();
        loop {
            // A peer can finish writing a frame before it reads our queued
            // replies. Reserve room for a whole read so Ui::step can dispatch
            // those bytes in order once this handler returns.
            let output = if spill.terminal.is_none() && spill.chunks.len() < SPILL_CHUNKS {
                &self.output
            } else {
                &disabled
            };
            select_biased! {
                recv(deadline) -> _ => return Err(unavailable()),
                send(input, data) -> result => return result.map_err(|_| unavailable()),
                recv(output) -> message => {
                    spill.push(message.map_err(|_| Fault::Local(AiError::OutputClosed))?);
                },
            }
        }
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

#[derive(Default)]
struct OutputSpill {
    chunks: VecDeque<Vec<u8>>,
    terminal: Option<Output>,
}

impl OutputSpill {
    fn push(&mut self, message: Output) {
        match message {
            Output::Bytes(bytes) => {
                let mut tail = bytes.as_slice();
                if let Some(last) = self.chunks.back_mut() {
                    let n = (CHUNK - last.len()).min(tail.len());
                    last.extend_from_slice(&tail[..n]);
                    tail = &tail[n..];
                }
                if tail.len() == CHUNK {
                    self.chunks.push_back(bytes);
                } else if !tail.is_empty() {
                    let mut chunk = Vec::with_capacity(CHUNK);
                    chunk.extend_from_slice(tail);
                    self.chunks.push_back(chunk);
                }
            }
            terminal => self.terminal = Some(terminal),
        }
    }

    fn pop(&mut self) -> Option<Output> {
        if let Some(bytes) = self.chunks.pop_front() {
            if self.chunks.is_empty() {
                self.chunks = VecDeque::new();
            }
            return Some(Output::Bytes(bytes));
        }
        self.terminal.take()
    }
}

// Closing both queues and terminating the tree unblocks the scoped workers
// before the scope joins them, including inherited pipes in the process group.
fn with_process(
    cmd: &mut Command,
    pid: Arc<AtomicU32>,
    dropped: Arc<AtomicBool>,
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
            spill: RefCell::default(),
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
                    if dropped.load(Ordering::Acquire) {
                        break;
                    }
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

    #[test]
    fn stdout_spill_preserves_bytes_and_releases_its_drained_queue() {
        let mut spill = OutputSpill::default();
        let mut expected = Vec::new();
        for (value, len) in [(1, CHUNK), (2, 3), (3, CHUNK - 1), (4, CHUNK)] {
            let bytes = vec![value; len];
            expected.extend_from_slice(&bytes);
            spill.push(Output::Bytes(bytes));
        }
        spill.push(Output::Eof);

        for expected in expected.chunks(CHUNK) {
            assert!(matches!(spill.pop(), Some(Output::Bytes(bytes)) if bytes == expected));
        }
        assert_eq!(spill.chunks.capacity(), 0);
        assert!(matches!(spill.pop(), Some(Output::Eof)));
        assert!(spill.pop().is_none());
    }

    pub(super) fn ui() -> (Sender<Cmd>, Sender<()>, Ui, Receiver<Event>) {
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
                dropped: Arc::default(),
                queued: VecDeque::new(),
                batch: None,
                thinking_open: false,
                delivery: Delivery::default(),
                delivery_budget: Some(COMMAND_CAPACITY),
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
    fn compaction_bounds_utf8_and_charges_the_retained_event() {
        let prefix = "x".repeat(tools::LIMIT - 1);
        let event = compaction(false, [prefix.as_str(), "章"]);
        assert_eq!(event_heap_bytes(&event), prefix.len());
        assert_eq!(
            event,
            Event::Compaction {
                in_progress: false,
                summary: Some(prefix),
            }
        );
        assert_eq!(
            compaction(false, ["api", "Key=hidden"]),
            Event::Compaction {
                in_progress: false,
                summary: Some("[REDACTED]".into()),
            }
        );
    }

    #[test]
    fn full_event_queue_still_accepts_cancel_in_command_order() {
        let (commands, _overflow, mut ui, events) = ui();
        ui.events
            .send(Event::TurnCancelled)
            .expect("fill event queue");
        // The command prefix still dispatches when the ordinary budget
        // for this stall has already been spent.
        ui.delivery_budget = Some(0);
        commands.send(Cmd::ListSessions).expect("stage command");
        commands.send(Cmd::CancelTurn).expect("send cancellation");

        let (done, result) = bounded(1);
        thread::scope(move |scope| {
            scope.spawn(move || {
                ui.send(Event::TextDelta("pending".into()))
                    .expect("stage blocked delta");
                ui.emit(Event::CommandsUpdated(Vec::new()))
                    .expect("stage command snapshot");
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::ListSessions))
                ));
                ui.emit(Event::SessionsListed(Vec::new()))
                    .expect("publish preceding command result");
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::CancelTurn))
                ));
                done.send(()).expect("worker completed");
                assert!(matches!(ui.deliver(None, true), Ok(None)));
            });
            result
                .recv_timeout(WAIT)
                .expect("cancel woke blocked worker");
            assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
            assert_eq!(
                events.recv_timeout(WAIT),
                Ok(Event::CommandsUpdated(Vec::new()))
            );
            assert_eq!(
                events.recv_timeout(WAIT),
                Ok(Event::SessionsListed(Vec::new()))
            );
            drop(commands);
        });
    }

    #[test]
    fn deferred_delivery_caps_count_and_keeps_accepted_events() {
        let (_commands, _overflow, mut ui, _events) = ui();
        ui.events
            .send(Event::TurnStarted { turn_id: None })
            .expect("fill sink");
        for index in 0..DELIVERY_EVENTS {
            ui.send(Event::TurnStarted {
                turn_id: Some(index.to_string()),
            })
            .expect("stage bounded event");
        }
        assert!(matches!(
            ui.send(Event::TurnCancelled),
            Err(Fault::Local(AiError::QueueFull))
        ));
        for index in 0..DELIVERY_EVENTS {
            assert_eq!(
                ui.delivery.pop_front(),
                Some(Event::TurnStarted {
                    turn_id: Some(index.to_string())
                })
            );
        }
        assert_eq!(ui.delivery.pop_front(), None);
        assert_eq!(ui.delivery.bytes, 0);
    }

    #[test]
    fn full_utf8_frame_and_previous_batch_fit() {
        let (_commands, _overflow, mut ui, _events) = ui();
        ui.events.send(Event::TurnCancelled).expect("fill sink");
        ui.delta(&"x".repeat(CHUNK), false).expect("previous batch");
        let unit = "x𐀀";
        let text = unit.repeat((jsonrpc::MAX_FRAME_BYTES - 1) / unit.len());
        ui.delta(&text, false).expect("stage frame");
        ui.flush().expect("final text chunk");
        let mut delivered = 0;
        while let Some(Event::TextDelta(delta)) = ui.delivery.pop_front() {
            delivered += delta.len();
        }
        assert_eq!(delivered, CHUNK + text.len());
        assert_eq!(ui.delivery.bytes, 0);
    }

    #[test]
    fn staged_file_bytes_are_charged_separately_at_the_exact_boundary() -> Result<()> {
        let mut delivery = Delivery::default();
        let edit = Event::FileEdited(Box::new(FileEditRecord {
            path: String::with_capacity(1),
            old_text: Some(String::with_capacity(jsonrpc::MAX_FILE_TEXT_BYTES)),
            new_text: Some(String::with_capacity(jsonrpc::MAX_FILE_TEXT_BYTES)),
            unified_diff: Some(String::with_capacity(jsonrpc::MAX_FRAME_BYTES - 1)),
            created: false,
        }));
        assert_eq!(
            event_heap_bytes(&edit) + DELIVERY_SLOT_BYTES,
            FILE_DELIVERY_BYTES
        );
        delivery.push(edit)?;
        delivery.push(Event::TextDelta(String::with_capacity(DELIVERY_BYTES)))?;
        assert_eq!(delivery.file_bytes, FILE_DELIVERY_BYTES);
        assert_eq!(delivery.bytes, DELIVERY_BYTES);
        assert!(matches!(
            delivery.push(Event::TextDelta("x".into())),
            Err(Fault::Local(AiError::QueueFull))
        ));
        delivery.discard_deltas();
        assert_eq!(delivery.bytes, 0);
        assert_eq!(delivery.file_bytes, FILE_DELIVERY_BYTES);
        let Some(Event::FileEdited(mut record)) = delivery.pop_front() else {
            panic!("expected a file edit to survive cancellation");
        };
        assert_eq!(delivery.file_bytes, 0);
        record.path = String::with_capacity(2);
        assert!(matches!(
            delivery.push(Event::FileEdited(record)),
            Err(Fault::Local(AiError::QueueFull))
        ));
        assert!(delivery.events.is_empty());
        Ok(())
    }

    #[test]
    fn staged_file_edits_do_not_consume_ordinary_event_slots() -> Result<()> {
        let (_commands, _overflow, mut ui, events) = ui();
        ui.events.send(Event::TurnCancelled).expect("fill sink");
        for _ in 0..DELIVERY_EVENTS {
            ui.send(Event::TextDelta(String::new()))?;
        }
        for index in 0..=DELIVERY_EVENTS {
            ui.send(Event::FileEdited(Box::new(FileEditRecord {
                path: format!("doc-{index}.typ"),
                old_text: None,
                new_text: Some("a".into()),
                unified_diff: None,
                created: true,
            })))?;
        }
        assert_eq!(ui.delivery.events.len(), 2 * DELIVERY_EVENTS + 1);
        assert!(matches!(
            ui.send(Event::TurnCancelled),
            Err(Fault::Local(AiError::QueueFull))
        ));

        ui.delivery.discard_deltas();
        assert_eq!(ui.delivery.ordinary_count, 0);
        ui.send(Event::TurnCancelled)?;
        for index in 0..=DELIVERY_EVENTS {
            let Some(Event::FileEdited(record)) = ui.delivery.pop_front() else {
                panic!("expected a staged file edit");
            };
            assert_eq!(record.path, format!("doc-{index}.typ"));
        }
        assert_eq!(ui.delivery.file_bytes, 0);
        assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
        assert_eq!(ui.deliver(None, false)?, None);
        assert_eq!(ui.delivery.ordinary_count, 0);
        assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
        Ok(())
    }

    #[test]
    fn a_full_write_survives_cancel_and_reaches_a_backpressured_receiver() -> Result<()> {
        let (_commands, overflow, mut ui, events) = ui();
        ui.events.send(Event::TurnCancelled).expect("fill sink");
        let old_text = "\0".repeat(jsonrpc::MAX_FILE_TEXT_BYTES);
        let new_text = "𐀀".repeat(jsonrpc::MAX_FILE_TEXT_BYTES / '𐀀'.len_utf8());
        ui.emit(Event::FileEdited(Box::new(FileEditRecord {
            path: "doc.typ".into(),
            old_text: Some(old_text),
            new_text: Some(new_text),
            unified_diff: None,
            created: false,
        })))?;
        ui.emit(Event::TextDelta("staged text".into()))?;
        overflow.send(()).expect("signal cancel");
        assert_eq!(ui.deliver(None, true)?, Some(Cmd::CancelTurn));
        assert_eq!(ui.delivery.bytes, 0);
        assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
        assert_eq!(ui.deliver(None, true)?, None);
        assert_eq!(ui.delivery.file_bytes, 0);
        let Ok(Event::FileEdited(record)) = events.try_recv() else {
            panic!("expected staged file edit");
        };
        assert_eq!(record.path, "doc.typ");
        let old_text = record.old_text.expect("before snapshot");
        let new_text = record.new_text.expect("after snapshot");
        assert_eq!(old_text.len(), jsonrpc::MAX_FILE_TEXT_BYTES);
        assert!(old_text.bytes().all(|byte| byte == 0));
        assert_eq!(new_text.len(), jsonrpc::MAX_FILE_TEXT_BYTES);
        assert!(new_text.chars().all(|ch| ch == '𐀀'));
        assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
        Ok(())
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
                ui.delta("blocked delta", false).expect("stage batch");
                ui.emit(Event::CommandsUpdated(Vec::new()))
                    .expect("stage command snapshot");
                ui.delta("pending batch", false).expect("stage later batch");
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::CancelTurn))
                ));
                assert!(ui.batch.is_none());
                assert_eq!(ui.delivery.events.len(), 1);
                done.send(()).expect("worker dispatched cancellation");
                assert!(matches!(
                    ui.step(None, true),
                    Ok(Dispatch::Command(Cmd::ListSessions))
                ));
                done.send(()).expect("worker dispatched ordinary command");
            });
            result
                .recv_timeout(WAIT)
                .expect("overflow woke blocked worker");
            assert_eq!(events.try_recv(), Ok(Event::TurnCancelled));
            assert_eq!(
                events.recv_timeout(WAIT),
                Ok(Event::CommandsUpdated(Vec::new()))
            );
            result
                .recv_timeout(WAIT)
                .expect("ordinary command followed cancellation");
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
                images: Vec::new(),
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
    fn reasoning_stays_open_across_timer_flush_chunks_and_auxiliary_events() -> Result<()> {
        let (_commands, _overflow, mut ui, events) = ui();
        let mut thinking = Thinking::default();
        thinking.push(&mut ui, "first", "first", None, false)?;
        if let Some((deadline, _)) = &mut ui.batch {
            *deadline = Instant::now();
            assert!(matches!(ui.step(None, true), Ok(Dispatch::Timer)));
        }
        assert_eq!(events.try_recv(), Ok(Event::ThinkingDelta("first".into())));
        assert!(ui.batch.is_none());

        let chunk = "x".repeat(CHUNK);
        thinking.push(&mut ui, &chunk, "first", None, false)?;
        thinking.push(&mut ui, "tail", "first", None, false)?;
        ui.emit(Event::PlanUpdated(Vec::new()))?;
        ui.emit(Event::SteerRejected(AiError::RequestFailed))?;
        ui.emit(jsonrpc::usage(20, 100))?;
        ui.delta("", false)?;
        assert_eq!(events.try_recv(), Ok(Event::ThinkingDelta(chunk)));
        for event in [
            Event::ThinkingDelta("tail".into()),
            Event::PlanUpdated(Vec::new()),
            Event::SteerRejected(AiError::RequestFailed),
            jsonrpc::usage(20, 100),
        ] {
            assert_eq!(ui.delivery.pop_front(), Some(event));
        }
        assert_eq!(ui.delivery.pop_front(), None);

        ui.delta("answer", false)?;
        assert_eq!(events.try_recv(), Ok(Event::ThinkingCompleted));
        ui.flush()?;
        assert_eq!(events.try_recv(), Ok(Event::TextDelta("answer".into())));

        thinking.push(&mut ui, "second", "second", None, false)?;
        ui.emit(Event::TurnCompleted { session_id: None })?;
        assert_eq!(events.try_recv(), Ok(Event::ThinkingDelta("second".into())));
        assert_eq!(ui.delivery.pop_front(), Some(Event::ThinkingCompleted));
        assert_eq!(
            ui.delivery.pop_front(),
            Some(Event::TurnCompleted { session_id: None })
        );
        ui.emit(Event::ThinkingCompleted)?;
        assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
        Ok(())
    }

    #[test]
    fn blocked_cancel_preserves_pending_reasoning_and_its_completion() -> Result<()> {
        let (_commands, overflow, mut ui, events) = ui();
        let blocking_event = Event::CommandsUpdated(Vec::new());
        ui.events.send(blocking_event.clone()).expect("fill sink");
        ui.delta("first", true)?;
        let question = Event::QuestionRequested(crate::QuestionRequest {
            request_id: "question".into(),
            prompt: "Continue?".into(),
            options: Vec::new(),
            multi_select: false,
            allow_custom: true,
        });
        ui.emit(question.clone())?;
        ui.delta("second", true)?;
        overflow.send(()).expect("signal cancel");
        assert!(matches!(
            ui.step(None, true),
            Ok(Dispatch::Command(Cmd::CancelTurn))
        ));
        ui.emit(Event::TurnCancelled)?;

        assert_eq!(events.try_recv(), Ok(blocking_event));
        for event in [
            Event::ThinkingDelta("first".into()),
            Event::ThinkingCompleted,
            question,
            Event::ThinkingDelta("second".into()),
            Event::ThinkingCompleted,
            Event::TurnCancelled,
        ] {
            assert_eq!(ui.delivery.pop_front(), Some(event));
        }
        assert_eq!(ui.delivery.pop_front(), None);
        assert_eq!(ui.delivery.bytes, 0);
        Ok(())
    }

    #[test]
    fn delivery_charges_plan_tool_metadata_and_steer_ids() -> Result<()> {
        let mut steps = Vec::with_capacity(4);
        steps.push(crate::PlanStep {
            content: String::with_capacity(64),
            status: crate::PlanStepStatus::InProgress,
        });
        let plan_bytes =
            steps.capacity() * size_of::<crate::PlanStep>() + steps[0].content.capacity();
        let plan = Event::PlanUpdated(steps);
        assert_eq!(event_heap_bytes(&plan), plan_bytes);

        let mut locations = Vec::with_capacity(2);
        locations.push(crate::ToolLocation {
            path: String::with_capacity(32),
            line: Some(1),
        });
        let cwd = String::with_capacity(64);
        let diff = String::with_capacity(DELIVERY_BYTES);
        let tool_bytes = locations.capacity() * size_of::<crate::ToolLocation>()
            + locations[0].path.capacity()
            + cwd.capacity()
            + diff.capacity();
        let tool = Event::ToolActivity {
            call_id: None,
            name: String::new(),
            detail: String::new(),
            done: true,
            status: None,
            input: None,
            output: None,
            exit_code: None,
            kind: crate::ToolKind::Edit,
            cwd: Some(cwd),
            locations,
            diff: Some(diff),
        };
        assert_eq!(event_heap_bytes(&tool), tool_bytes);
        let turn_id = String::with_capacity(16);
        let steer_bytes = turn_id.capacity();
        let steer = Event::SteerAccepted { turn_id };
        let mut delivery = Delivery::default();
        delivery.push(steer)?;
        delivery.push(plan)?;
        assert_eq!(delivery.bytes, steer_bytes + plan_bytes);
        assert!(matches!(
            delivery.push(tool),
            Err(Fault::Local(AiError::QueueFull))
        ));
        delivery.discard_deltas();
        assert_eq!(delivery.bytes, steer_bytes);
        assert!(matches!(
            delivery.pop_front(),
            Some(Event::SteerAccepted { .. })
        ));
        assert_eq!(delivery.bytes, 0);
        Ok(())
    }

    #[test]
    fn explicit_shutdown_delivers_terminal_event_after_backpressure() {
        let (commands, _overflow, mut ui, events) = ui();
        ui.events
            .send(Event::TurnCancelled)
            .expect("fill event queue");
        commands.send(Cmd::Shutdown).expect("send shutdown");

        let (stopped, acknowledged) = bounded(1);
        thread::scope(move |scope| {
            scope.spawn(move || {
                ui.emit(Event::SessionsListed(Vec::new()))
                    .expect("stage critical event");
                ui.delta("batched", true).expect("stage reasoning");
                let result = ui.deliver(None, false).map(|_| ());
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
                Ok(Event::SessionsListed(Vec::new()))
            );
            assert_eq!(
                events.recv_timeout(WAIT),
                Ok(Event::ThinkingDelta("batched".into()))
            );
            assert_eq!(events.recv_timeout(WAIT), Ok(Event::ThinkingCompleted));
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
